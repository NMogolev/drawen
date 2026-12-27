use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    fmt,
    rc::{Rc, Weak},
};

use crate::{Signal, Subscription};

thread_local! {
    static BATCH_DEPTH: Cell<usize> = const { Cell::new(0) };
    static BATCH_PENDING: RefCell<Vec<PendingFlush>> = const { RefCell::new(Vec::new()) };
}

struct PendingFlush {
    key: usize,
    flush: Box<dyn FnOnce()>,
}

/// Runs `f` while deferring property watcher and change-signal notifications.
///
/// Nested batches coalesce into the outermost batch: each changed property
/// notifies its watchers and listeners once with its final value when `f`
/// returns.
pub fn batch<R>(f: impl FnOnce() -> R) -> R {
    BATCH_DEPTH.with(|depth| depth.set(depth.get() + 1));
    let result = f();
    let remaining = BATCH_DEPTH.with(|depth| {
        let next = depth.get().saturating_sub(1);
        depth.set(next);
        next
    });
    if remaining == 0 {
        loop {
            let pending = BATCH_PENDING.with(|queue| std::mem::take(&mut *queue.borrow_mut()));
            if pending.is_empty() {
                break;
            }
            for item in pending {
                (item.flush)();
            }
        }
    }
    result
}

fn enqueue_batch_flush(key: usize, flush: impl FnOnce() + 'static) -> bool {
    let in_batch = BATCH_DEPTH.with(|depth| depth.get() > 0);
    if !in_batch {
        return false;
    }
    BATCH_PENDING.with(|queue| {
        let mut queue = queue.borrow_mut();
        if !queue.iter().any(|item| item.key == key) {
            queue.push(PendingFlush {
                key,
                flush: Box::new(flush),
            });
        }
    });
    true
}

/// Shared invalidation flags a runtime drains after watched properties change.
///
/// A [`Property`] holds a weak handle to the flag installed by
/// [`Self::watch`]; a runtime owns the strong handle and converts raised flags
/// into its normal paint or layout invalidation. The flag never calls back
/// into widgets or the runtime: recording damage is two cell writes, so it is
/// safe inside signal emission.
#[derive(Debug, Default)]
pub struct PropertyDamage {
    paint: Cell<bool>,
    layout: Cell<bool>,
    paint_targets: RefCell<HashSet<u64>>,
    layout_targets: RefCell<HashSet<u64>>,
}

impl PropertyDamage {
    /// Creates a flag with neither paint nor layout damage raised.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records that retained paint output must be rebuilt.
    pub fn mark_paint(&self) {
        self.paint.set(true);
    }

    /// Records that retained layout and paint output must be rebuilt.
    pub fn mark_layout(&self) {
        self.layout.set(true);
    }

    /// Records paint-only damage for a specific opaque target (such as a packed
    /// `WidgetId`).
    pub fn mark_paint_target(&self, target: u64) {
        self.paint_targets.borrow_mut().insert(target);
    }

    /// Records layout and paint damage for a specific opaque target (such as a
    /// packed `WidgetId`).
    pub fn mark_layout_target(&self, target: u64) {
        self.layout_targets.borrow_mut().insert(target);
    }

    /// Clears and returns whether global paint damage was recorded.
    pub fn take_paint(&self) -> bool {
        self.paint.replace(false)
    }

    /// Clears and returns whether global layout damage was recorded.
    pub fn take_layout(&self) -> bool {
        self.layout.replace(false)
    }

    /// Clears and returns the opaque targets with recorded paint damage.
    pub fn take_paint_targets(&self) -> Vec<u64> {
        let mut targets = self.paint_targets.borrow_mut();
        if targets.is_empty() {
            return Vec::new();
        }
        targets.drain().collect()
    }

    /// Clears and returns the opaque targets with recorded layout damage.
    pub fn take_layout_targets(&self) -> Vec<u64> {
        let mut targets = self.layout_targets.borrow_mut();
        if targets.is_empty() {
            return Vec::new();
        }
        targets.drain().collect()
    }

    /// Returns whether any paint or layout damage is currently queued.
    #[must_use]
    pub fn has_pending(&self) -> bool {
        self.has_global()
            || !self.paint_targets.borrow().is_empty()
            || !self.layout_targets.borrow().is_empty()
    }

    /// Returns whether global (non-targeted) paint or layout damage is queued.
    #[must_use]
    pub fn has_global(&self) -> bool {
        self.paint.get() || self.layout.get()
    }

    /// Visits every opaque target currently queued for paint or layout damage.
    pub fn for_each_target(&self, mut visit: impl FnMut(u64)) {
        for &target in self.paint_targets.borrow().iter() {
            visit(target);
        }
        for &target in self.layout_targets.borrow().iter() {
            visit(target);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WatcherScope {
    Global,
    Fallback,
    /// Installed by [`Property::watch_fallback_auto`] when no widget has
    /// claimed the property yet: safely invalidates layout while unregistered,
    /// and yields to the widget's own `paint` vs `layout` declaration once
    /// [`Property::watch_target`] runs.
    FallbackAuto,
    Target(u64),
}

struct Watcher {
    damage: Weak<PropertyDamage>,
    scope: WatcherScope,
    layout: bool,
}

struct Inner<T> {
    value: RefCell<T>,
    changed: Signal<T>,
    watchers: RefCell<Vec<Watcher>>,
    normalize: Option<Box<dyn Fn(T) -> T>>,
}

/// A value-carrying property with a synchronous change signal.
///
/// A property is the addressable form of widget or application state: clones
/// share one value, [`Self::set`] stores a new value and emits
/// [`Self::changed`] only when the value actually differs, and equal writes
/// are silent. That deduplication is what keeps chained or cyclic bindings
/// convergent instead of looping.
///
/// Properties are UI-thread-local like [`Signal`]. A runtime can
/// [`watch`](Self::watch) a property so every change raises a
/// [`PropertyDamage`] flag the runtime drains into paint or layout
/// invalidation; `UiRuntime::watch` and `UiRuntime::bind` install that flag
/// for widget properties.
///
/// A property created with [`Self::normalized`] passes every write through a
/// normalizer before storing it, so a widget can keep its value inside a valid
/// domain (a slider clamps to its range) even when the write comes from a
/// binding, which copies the source value verbatim.
///
/// Deduplication is exact `PartialEq`. For floating-point values that means
/// `NaN` never equals itself (a `NaN` write always emits) and `0.0` equals
/// `-0.0` (such a write is silent). Distinct animation frames therefore still
/// emit, while repeated identical writes stay silent. Keep a float property's
/// domain sanitized with [`Self::normalized`] rather than relying on equality
/// to reject bad values.
#[must_use = "a property handle keeps its shared value alive"]
pub struct Property<T> {
    inner: Rc<Inner<T>>,
}

impl<T: Clone + PartialEq + 'static> Property<T> {
    /// Creates a property holding `value`.
    pub fn new(value: T) -> Self {
        Self::with_normalizer(value, None)
    }

    /// Creates a property that passes every write through `normalize` first.
    ///
    /// The initial value is normalized too, and [`Self::set`] normalizes before
    /// comparing, so equal-after-normalization writes are silent. Use this for
    /// widget properties that must stay inside a domain: a slider clamps to its
    /// range, so direct writes and `UiRuntime::bind` copies alike stay valid.
    /// The normalizer is a plain function applied on write; it adds no
    /// scheduling, dependency tracking, or validation errors.
    pub fn normalized(value: T, normalize: impl Fn(T) -> T + 'static) -> Self {
        Self::with_normalizer(value, Some(Box::new(normalize)))
    }

    fn with_normalizer(value: T, normalize: Option<Box<dyn Fn(T) -> T>>) -> Self {
        let value = match &normalize {
            Some(normalize) => normalize(value),
            None => value,
        };
        Self {
            inner: Rc::new(Inner {
                value: RefCell::new(value),
                changed: Signal::new(),
                watchers: RefCell::new(Vec::new()),
                normalize,
            }),
        }
    }

    /// Returns a clone of the current value.
    #[must_use]
    pub fn get(&self) -> T {
        self.inner.value.borrow().clone()
    }

    /// Runs `f` with a borrow of the current value, without cloning it.
    ///
    /// This is the allocation-free read path for large values such as text: a
    /// widget can compare the stored value against its own copy on every event
    /// without cloning, and only clone when they actually differ. The borrow is
    /// held for the duration of `f` and released when it returns.
    ///
    /// # Panics
    ///
    /// Panics if `f` writes to this property, directly or through a binding,
    /// because the value is already borrowed. Read the value inside `f`; write
    /// it after `with` returns.
    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        f(&self.inner.value.borrow())
    }

    /// Stores `value` and returns whether it differed from the current one.
    ///
    /// A property created with [`Self::normalized`] first passes `value`
    /// through its normalizer. A changed value notifies watched damage flags,
    /// then emits [`Self::changed`] with the stored (normalized) value. An
    /// equal value changes nothing and emits nothing, so bindings built on
    /// properties cannot ping-pong. A set from inside a running listener is
    /// stored, but that listener is not re-entered, matching [`Signal::emit`].
    pub fn set(&self, value: T) -> bool {
        let value = match &self.inner.normalize {
            Some(normalize) => normalize(value),
            None => value,
        };
        {
            let mut current = self.inner.value.borrow_mut();
            if *current == value {
                return false;
            }
            *current = value;
        }
        if BATCH_DEPTH.with(|depth| depth.get() > 0) {
            let key = Rc::as_ptr(&self.inner) as usize;
            let weak = Rc::downgrade(&self.inner);
            let _ = enqueue_batch_flush(key, move || {
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                let prop = Property { inner };
                prop.notify_watchers();
                if prop.inner.changed.has_listeners() {
                    let value = prop.inner.value.borrow().clone();
                    prop.inner.changed.emit(&value);
                }
            });
            return true;
        }
        self.notify_watchers();
        if self.inner.changed.has_listeners() {
            let value = self.inner.value.borrow().clone();
            self.inner.changed.emit(&value);
        }
        true
    }

    /// Mutates the stored value in place and notifies only if it changed.
    ///
    /// If the property has a normalizer, it runs after `f` returns.
    pub fn update(&self, f: impl FnOnce(&mut T)) -> bool {
        let mut next = self.get();
        f(&mut next);
        self.set(next)
    }

    /// Creates a derived property whose value is recomputed whenever `self` changes.
    ///
    /// Keep the returned [`Subscription`] alive for as long as the derived
    /// property should stay synchronized.
    #[must_use = "keep the subscription alive to update the derived property"]
    pub fn map<U: Clone + PartialEq + 'static>(
        &self,
        f: impl Fn(&T) -> U + 'static,
    ) -> (Property<U>, Subscription) {
        let derived = Property::new(self.with(&f));
        let target = derived.clone();
        let subscription = self.subscribe(move |value| {
            target.set(f(value));
        });
        (derived, subscription)
    }

    /// Creates a derived property computed from `self` and `other`.
    ///
    /// Keep the returned [`Subscription`] alive for as long as the derived
    /// property should stay synchronized.
    #[must_use = "keep the subscription alive to update the derived property"]
    pub fn combine<U: Clone + PartialEq + 'static, R: Clone + PartialEq + 'static>(
        &self,
        other: &Property<U>,
        f: impl Fn(&T, &U) -> R + 'static,
    ) -> (Property<R>, Subscription) {
        let combiner = Rc::new(f);
        let initial = {
            let a = self.inner.value.borrow();
            let b = other.inner.value.borrow();
            combiner(&a, &b)
        };
        let derived = Property::new(initial);
        let sub_a = {
            let other = other.clone();
            let target = derived.clone();
            let combiner = Rc::clone(&combiner);
            self.subscribe(move |a| {
                let b = other.inner.value.borrow();
                target.set(combiner(a, &b));
            })
        };
        let sub_b = {
            let first = self.clone();
            let target = derived.clone();
            other.subscribe(move |b| {
                let a = first.inner.value.borrow();
                target.set(combiner(&a, b));
            })
        };
        (derived, sub_a.merge(sub_b))
    }

    /// Removes the watcher registered for `damage`, if present.
    pub fn unwatch(&self, damage: &Rc<PropertyDamage>) -> bool {
        let target = Rc::downgrade(damage);
        let mut watchers = self.inner.watchers.borrow_mut();
        let before = watchers.len();
        watchers.retain(|watcher| !watcher.damage.ptr_eq(&target));
        watchers.len() != before
    }

    /// Returns the signal emitted with each changed value.
    #[must_use]
    pub fn changed(&self) -> Signal<T> {
        self.inner.changed.clone()
    }

    /// Adds a listener that receives each changed value.
    ///
    /// Shorthand for `self.changed().subscribe(listener)`; keep the returned
    /// [`Subscription`] alive for as long as notifications are wanted.
    pub fn subscribe(&self, listener: impl FnMut(&T) + 'static) -> Subscription {
        self.inner.changed.subscribe(listener)
    }

    /// Raises global `damage` whenever the stored value changes.
    ///
    /// `layout` selects layout damage (which implies paint damage) instead of
    /// paint-only damage. Watching the same flag twice keeps one watcher and
    /// upgrades it to layout damage when either request asks for it. The
    /// property keeps only a weak handle, so a dropped runtime leaves the
    /// property usable. `UiRuntime::watch` calls this; applications rarely need
    /// it directly.
    pub fn watch(&self, damage: &Rc<PropertyDamage>, layout: bool) {
        let mut watchers = self.inner.watchers.borrow_mut();
        let incoming = Rc::downgrade(damage);
        if let Some(existing) = watchers.iter_mut().find(|watcher| {
            watcher.damage.ptr_eq(&incoming)
                && matches!(
                    watcher.scope,
                    WatcherScope::Global | WatcherScope::Fallback | WatcherScope::FallbackAuto
                )
        }) {
            if existing.scope == WatcherScope::FallbackAuto {
                existing.layout = layout;
            } else {
                existing.layout |= layout;
            }
            existing.scope = WatcherScope::Global;
            return;
        }
        watchers.push(Watcher {
            damage: incoming,
            scope: WatcherScope::Global,
            layout,
        });
    }

    /// Raises targeted `damage` for `target` whenever the stored value changes.
    ///
    /// Used by `Widget::register_properties` so a change to a mounted widget's
    /// property records localized damage for that widget instead of invalidating
    /// the entire frame. If a fallback watch from an earlier `bind` exists for
    /// the same `damage`, it is refined into this targeted watch while
    /// preserving any layout upgrade.
    pub fn watch_target(&self, damage: &Rc<PropertyDamage>, target: u64, layout: bool) {
        let mut watchers = self.inner.watchers.borrow_mut();
        let incoming = Rc::downgrade(damage);
        let mut layout = layout;
        watchers.retain(|watcher| {
            if watcher.damage.ptr_eq(&incoming) {
                match watcher.scope {
                    WatcherScope::Fallback => {
                        layout |= watcher.layout;
                        false
                    }
                    WatcherScope::FallbackAuto => false,
                    WatcherScope::Global | WatcherScope::Target(_) => true,
                }
            } else {
                true
            }
        });
        if let Some(existing) = watchers.iter_mut().find(|watcher| {
            watcher.damage.ptr_eq(&incoming) && watcher.scope == WatcherScope::Target(target)
        }) {
            existing.layout |= layout;
            return;
        }
        watchers.push(Watcher {
            damage: incoming,
            scope: WatcherScope::Target(target),
            layout,
        });
    }

    /// Ensures `damage` is watched, preferring any existing targeted watch.
    ///
    /// Used by `UiRuntime::bind` and `UiRuntime::bind_layout`: if the target
    /// property is already registered for a mounted widget, its targeted
    /// watcher is kept (and upgraded to layout damage when `layout` is true) so
    /// bound updates stay localized. If no watcher exists yet, installs a
    /// fallback watcher that triggers global damage until a widget claims the
    /// property through [`Self::watch_target`].
    pub fn watch_fallback(&self, damage: &Rc<PropertyDamage>, layout: bool) {
        let mut watchers = self.inner.watchers.borrow_mut();
        let incoming = Rc::downgrade(damage);
        let mut found = false;
        for watcher in watchers.iter_mut() {
            if watcher.damage.ptr_eq(&incoming) {
                if watcher.scope == WatcherScope::FallbackAuto {
                    watcher.scope = WatcherScope::Fallback;
                    watcher.layout = layout;
                } else {
                    watcher.layout |= layout;
                }
                found = true;
            }
        }
        if !found {
            watchers.push(Watcher {
                damage: incoming,
                scope: WatcherScope::Fallback,
                layout,
            });
        }
    }

    /// Ensures `damage` is watched, preserving any existing watcher and
    /// defaulting unregistered properties to safe layout invalidation.
    ///
    /// Used by `UiRuntime::bind`:
    /// - If a mounted widget already registered this property via
    ///   [`Self::watch_target`], its declared `paint` vs `layout` scope is
    ///   preserved untouched (so paint-only properties stay localized paint
    ///   damage and layout properties stay localized layout damage).
    /// - If no watcher exists yet (unregistered custom widget property, or
    ///   bound before mounting), installs an automatic fallback that
    ///   invalidates layout so geometry never silently goes stale in release
    ///   builds; if a widget later claims the property via
    ///   [`Self::watch_target`], the widget's own declaration refines it.
    pub fn watch_fallback_auto(&self, damage: &Rc<PropertyDamage>) {
        let mut watchers = self.inner.watchers.borrow_mut();
        let incoming = Rc::downgrade(damage);
        if watchers
            .iter()
            .any(|watcher| watcher.damage.ptr_eq(&incoming))
        {
            return;
        }
        watchers.push(Watcher {
            damage: incoming,
            scope: WatcherScope::FallbackAuto,
            layout: true,
        });
    }

    fn notify_watchers(&self) {
        self.inner.watchers.borrow_mut().retain(|watcher| {
            let Some(damage) = watcher.damage.upgrade() else {
                return false;
            };
            match (watcher.scope, watcher.layout) {
                (
                    WatcherScope::Global | WatcherScope::Fallback | WatcherScope::FallbackAuto,
                    true,
                ) => damage.mark_layout(),
                (
                    WatcherScope::Global | WatcherScope::Fallback | WatcherScope::FallbackAuto,
                    false,
                ) => damage.mark_paint(),
                (WatcherScope::Target(target), true) => damage.mark_layout_target(target),
                (WatcherScope::Target(target), false) => damage.mark_paint_target(target),
            }
            true
        });
    }
}

impl<T> Clone for Property<T> {
    fn clone(&self) -> Self {
        Self {
            inner: Rc::clone(&self.inner),
        }
    }
}

impl<T> fmt::Debug for Property<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Property")
            .field("watcher_count", &self.inner.watchers.borrow().len())
            .finish_non_exhaustive()
    }
}

/// A drop-based property binding created by `UiRuntime::bind`.
///
/// The binding owns the subscription that copies each source change into the
/// target property. Dropping it disconnects the copy immediately, exactly
/// like dropping a [`Subscription`]; the target keeps its last value and any
/// damage watch installed for it.
#[must_use = "store this to keep the binding alive; dropping it disconnects the copy immediately"]
pub struct Binding {
    subscription: Subscription,
}

impl Binding {
    /// Wraps the subscription that drives a binding.
    pub fn new(subscription: Subscription) -> Self {
        Self { subscription }
    }

    /// Disconnects the binding now. Calling this more than once is harmless.
    pub fn unsubscribe(&mut self) {
        self.subscription.unsubscribe();
    }

    /// Combines two bindings so dropping the returned handle disconnects both.
    #[must_use = "store this to keep the binding alive; dropping it disconnects the copy immediately"]
    pub fn merge(self, other: Self) -> Self {
        Self {
            subscription: self.subscription.merge(other.subscription),
        }
    }
}

impl From<Binding> for Subscription {
    fn from(binding: Binding) -> Self {
        binding.subscription
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use super::{Property, PropertyDamage};

    #[test]
    fn set_deduplicates_equal_values() {
        let property = Property::new(1_u32);
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = property.subscribe({
            let observed = Rc::clone(&observed);
            move |value| observed.borrow_mut().push(*value)
        });

        assert!(property.set(2));
        assert!(!property.set(2));
        assert!(property.set(3));

        assert_eq!(property.get(), 3);
        assert_eq!(*observed.borrow(), vec![2, 3]);
    }

    #[test]
    fn clones_share_one_value() {
        let property = Property::new(String::from("idle"));
        let handle = property.clone();
        handle.set(String::from("busy"));
        assert_eq!(property.get(), "busy");
    }

    #[test]
    fn with_borrows_the_value_without_cloning() {
        let property = Property::new(String::from("hello"));
        let len = property.with(String::len);
        assert_eq!(len, 5);
        let upper = property.with(|text| text.to_uppercase());
        assert_eq!(upper, "HELLO");
        // The stored value is untouched by a read borrow.
        assert_eq!(property.get(), "hello");
    }

    #[test]
    #[should_panic(expected = "already borrowed")]
    fn with_panics_when_the_closure_writes_the_property() {
        let property = Property::new(0_u32);
        property.with(|_| {
            property.set(1);
        });
    }

    #[test]
    fn changed_emits_the_stored_value() {
        let property = Property::new(false);
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = property.changed().subscribe({
            let observed = Rc::clone(&observed);
            move |value| observed.borrow_mut().push(*value)
        });

        property.set(true);
        property.set(true);
        property.set(false);

        assert_eq!(*observed.borrow(), vec![true, false]);
    }

    #[test]
    fn reentrant_set_during_emission_stores_without_recursing() {
        let property = Property::new(0_u32);
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = property.subscribe({
            let property = property.clone();
            let observed = Rc::clone(&observed);
            move |value| {
                observed.borrow_mut().push(*value);
                if *value == 1 {
                    property.set(2);
                }
            }
        });

        property.set(1);

        // The running listener is not re-entered; the nested write is stored
        // and the next emission delivers normally.
        assert_eq!(property.get(), 2);
        assert_eq!(*observed.borrow(), vec![1]);
        property.set(3);
        assert_eq!(*observed.borrow(), vec![1, 3]);
    }

    #[test]
    fn watch_records_paint_or_layout_damage() {
        let property = Property::new(0_u32);
        let damage = Rc::new(PropertyDamage::new());
        property.watch(&damage, false);

        property.set(1);
        assert!(damage.take_paint());
        assert!(!damage.take_layout());
        assert!(!damage.take_paint());

        property.set(1);
        assert!(!damage.take_paint());
    }

    #[test]
    fn watching_one_flag_twice_upgrades_to_layout_damage() {
        let property = Property::new(0_u32);
        let damage = Rc::new(PropertyDamage::new());
        property.watch(&damage, false);
        property.watch(&damage, true);

        property.set(1);

        assert!(damage.take_layout());
        assert!(!damage.take_paint());
    }

    #[test]
    fn a_dropped_damage_flag_leaves_the_property_usable() {
        let property = Property::new(0_u32);
        {
            let damage = Rc::new(PropertyDamage::new());
            property.watch(&damage, false);
        }
        assert!(property.set(1));
        assert_eq!(property.get(), 1);
    }

    #[test]
    fn normalized_clamps_the_initial_value_and_every_write() {
        let property = Property::normalized(150_i32, |value| value.clamp(0, 100));
        assert_eq!(property.get(), 100);

        assert!(property.set(-20));
        assert_eq!(property.get(), 0);

        assert!(property.set(50));
        assert_eq!(property.get(), 50);
    }

    #[test]
    fn normalized_deduplicates_after_clamping() {
        let property = Property::normalized(100_i32, |value| value.clamp(0, 100));
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = property.subscribe({
            let observed = Rc::clone(&observed);
            move |value| observed.borrow_mut().push(*value)
        });

        // Both writes clamp to the stored 100, so neither emits.
        assert!(!property.set(150));
        assert!(!property.set(200));
        assert!(observed.borrow().is_empty());

        assert!(property.set(40));
        assert_eq!(*observed.borrow(), vec![40]);
    }

    #[test]
    fn update_map_combine_unwatch_and_batch_work_together() {
        use super::batch;

        let count = Property::new(1_i32);
        let enabled = Property::new(false);
        let damage = Rc::new(PropertyDamage::new());
        count.watch(&damage, false);

        let (label, _label_sub) = count.map(|value| format!("Count: {value}"));
        let (can_submit, _combine_sub) = count.combine(&enabled, |value, on| *on && *value > 0);

        assert_eq!(label.get(), "Count: 1");
        assert!(!can_submit.get());

        let observed = Rc::new(RefCell::new(Vec::new()));
        let _sub = count.subscribe({
            let observed = Rc::clone(&observed);
            move |value| observed.borrow_mut().push(*value)
        });

        batch(|| {
            count.update(|value| *value += 1);
            count.update(|value| *value += 3);
            enabled.set(true);
            assert!(observed.borrow().is_empty());
            assert!(!damage.take_paint());
        });

        assert_eq!(count.get(), 5);
        assert_eq!(*observed.borrow(), vec![5]);
        assert!(damage.take_paint());
        assert_eq!(label.get(), "Count: 5");
        assert!(can_submit.get());

        assert!(count.unwatch(&damage));
        assert!(!count.unwatch(&damage));
        count.set(6);
        assert!(!damage.take_paint());
    }

    #[test]
    fn normalized_emits_the_stored_value_not_the_raw_write() {
        let property = Property::normalized(0_i32, |value| value.clamp(0, 100));
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = property.subscribe({
            let observed = Rc::clone(&observed);
            move |value| observed.borrow_mut().push(*value)
        });

        property.set(500);

        assert_eq!(property.get(), 100);
        assert_eq!(*observed.borrow(), vec![100]);
    }

    #[test]
    fn binding_merge_disconnects_both_handles_on_drop() {
        use super::Binding;

        let a = Property::new(0_u32);
        let b = Property::new(0_u32);

        let forward = Binding::new(a.changed().forward_to(&b));
        let reverse = Binding::new(b.changed().forward_to(&a));
        let merged = forward.merge(reverse);

        a.set(5);
        assert_eq!(b.get(), 5);
        b.set(9);
        assert_eq!(a.get(), 9);

        drop(merged);
        a.set(12);
        assert_eq!(b.get(), 9);
        b.set(20);
        assert_eq!(a.get(), 12);
    }

    #[test]
    fn watch_target_records_deduplicated_targets_without_global_damage() {
        let property = Property::new(0_u32);
        let damage = Rc::new(PropertyDamage::new());
        property.watch_target(&damage, 42, false);

        property.set(1);
        property.set(2);

        assert!(!damage.take_paint());
        assert!(!damage.take_layout());
        assert_eq!(damage.take_paint_targets(), vec![42]);
        assert_eq!(damage.take_paint_targets(), Vec::<u64>::new());
        assert_eq!(damage.take_layout_targets(), Vec::<u64>::new());

        // Upgrading the same target to layout damage moves notifications to layout_targets.
        property.watch_target(&damage, 42, true);
        property.set(3);
        assert_eq!(damage.take_paint_targets(), Vec::<u64>::new());
        assert_eq!(damage.take_layout_targets(), vec![42]);
    }

    #[test]
    fn watch_fallback_preserves_targeted_watch_and_refines_on_later_watch_target() {
        // Case 1: target registered first, then bind (fallback) afterwards.
        let prop_a = Property::new(0_u32);
        let damage = Rc::new(PropertyDamage::new());
        prop_a.watch_target(&damage, 7, false);
        prop_a.watch_fallback(&damage, false);

        prop_a.set(1);
        assert!(!damage.take_paint());
        assert_eq!(damage.take_paint_targets(), vec![7]);

        // Layout fallback upgrades the targeted watcher instead of adding global damage.
        prop_a.watch_fallback(&damage, true);
        prop_a.set(2);
        assert!(!damage.take_layout());
        assert_eq!(damage.take_layout_targets(), vec![7]);

        // Case 2: bind (fallback) before mount, then watch_target refines it.
        let prop_b = Property::new(0_u32);
        prop_b.watch_fallback(&damage, true);
        prop_b.set(1);
        assert!(damage.take_layout());
        assert_eq!(damage.take_layout_targets(), Vec::<u64>::new());

        prop_b.watch_target(&damage, 99, false);
        prop_b.set(2);
        assert!(!damage.take_layout());
        assert!(!damage.take_paint());
        assert_eq!(damage.take_layout_targets(), vec![99]);
    }

    #[test]
    fn explicit_global_watch_stays_global_alongside_targeted_watch() {
        let property = Property::new(0_u32);
        let damage = Rc::new(PropertyDamage::new());
        property.watch_target(&damage, 11, false);
        property.watch(&damage, false);

        property.set(1);
        assert!(damage.take_paint());
        assert_eq!(damage.take_paint_targets(), vec![11]);
    }

    #[test]
    fn watch_fallback_auto_defaults_to_layout_and_yields_to_widget_registration() {
        let damage = Rc::new(PropertyDamage::new());

        // 1. Unregistered property safely invalidates layout.
        let unregistered = Property::new(0_u32);
        unregistered.watch_fallback_auto(&damage);
        unregistered.set(1);
        assert!(damage.take_layout());
        assert!(!damage.take_paint());

        // 2. When a widget claims it as paint-only later, it refines to targeted paint.
        unregistered.watch_target(&damage, 15, false);
        unregistered.set(2);
        assert!(!damage.take_layout());
        assert!(!damage.take_paint());
        assert_eq!(damage.take_paint_targets(), vec![15]);
        assert_eq!(damage.take_layout_targets(), Vec::<u64>::new());

        // 3. Already-registered paint or layout properties keep their declared scope.
        let paint_prop = Property::new(0_u32);
        paint_prop.watch_target(&damage, 21, false);
        paint_prop.watch_fallback_auto(&damage);
        paint_prop.set(1);
        assert_eq!(damage.take_paint_targets(), vec![21]);
        assert_eq!(damage.take_layout_targets(), Vec::<u64>::new());

        let layout_prop = Property::new(0_u32);
        layout_prop.watch_target(&damage, 22, true);
        layout_prop.watch_fallback_auto(&damage);
        layout_prop.set(1);
        assert_eq!(damage.take_paint_targets(), Vec::<u64>::new());
        assert_eq!(damage.take_layout_targets(), vec![22]);
    }

    #[test]
    fn set_does_not_clone_when_no_changed_listeners_are_connected() {
        struct CountedClone {
            value: u32,
            clones: Rc<std::cell::Cell<usize>>,
        }
        impl Clone for CountedClone {
            fn clone(&self) -> Self {
                self.clones.set(self.clones.get() + 1);
                Self {
                    value: self.value,
                    clones: Rc::clone(&self.clones),
                }
            }
        }
        impl PartialEq for CountedClone {
            fn eq(&self, other: &Self) -> bool {
                self.value == other.value
            }
        }

        let clones = Rc::new(std::cell::Cell::new(0));
        let prop = Property::new(CountedClone {
            value: 1,
            clones: Rc::clone(&clones),
        });
        assert!(!prop.changed().has_listeners());

        prop.set(CountedClone {
            value: 2,
            clones: Rc::clone(&clones),
        });
        assert_eq!(clones.get(), 0, "set without listeners must not clone");

        let sub = prop.changed().subscribe(|_| {});
        assert!(prop.changed().has_listeners());
        prop.set(CountedClone {
            value: 3,
            clones: Rc::clone(&clones),
        });
        assert_eq!(clones.get(), 1, "set with a listener clones once");
        drop(sub);
        assert!(!prop.changed().has_listeners());
    }
}
