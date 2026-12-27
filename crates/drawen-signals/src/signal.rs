use std::{
    cell::RefCell,
    fmt,
    rc::{Rc, Weak},
};

use crate::Property;

type Listener<T> = Box<dyn FnMut(&T)>;
type ListenerSlot<T> = Rc<RefCell<Slot<T>>>;
type Listeners<T> = Rc<RefCell<Vec<Option<ListenerSlot<T>>>>>;

struct Slot<T> {
    callback: Option<Listener<T>>,
    connected: bool,
}

/// A drop-based connection to a [`Signal`].
///
/// Dropping the subscription disconnects its listener immediately, including
/// when this occurs from another listener during signal emission.
#[must_use = "dropping a subscription disconnects its listener immediately"]
pub struct Subscription {
    disconnect: Option<Box<dyn FnOnce()>>,
}

impl Subscription {
    /// Disconnects the listener now. Calling this more than once is harmless.
    pub fn unsubscribe(&mut self) {
        if let Some(disconnect) = self.disconnect.take() {
            disconnect();
        }
    }

    /// Combines two subscriptions so dropping either handle disconnects both.
    #[must_use = "dropping a subscription disconnects its listener immediately"]
    pub fn merge(mut self, mut other: Self) -> Self {
        let first = self.disconnect.take();
        let second = other.disconnect.take();
        Self {
            disconnect: Some(Box::new(move || {
                if let Some(disconnect) = first {
                    disconnect();
                }
                if let Some(disconnect) = second {
                    disconnect();
                }
            })),
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.unsubscribe();
    }
}

/// A collection of [`Subscription`]s and [`Binding`](crate::Binding)s
/// disconnected together on drop.
///
/// Store one group on an application or component struct instead of separate
/// `Vec<Binding>` and `Vec<Subscription>` fields. Calling [`Self::clear`] or
/// dropping the group disconnects every held handle immediately.
#[derive(Default)]
#[must_use = "dropping a subscription group disconnects all of its listeners immediately"]
pub struct SubscriptionGroup {
    subscriptions: Vec<Subscription>,
}

impl SubscriptionGroup {
    /// Creates an empty group.
    pub const fn new() -> Self {
        Self {
            subscriptions: Vec::new(),
        }
    }

    /// Adds a [`Subscription`] or [`Binding`](crate::Binding) to the group.
    pub fn push(&mut self, subscription: impl Into<Subscription>) {
        self.subscriptions.push(subscription.into());
    }

    /// Disconnects and removes every handle currently in the group.
    pub fn clear(&mut self) {
        self.subscriptions.clear();
    }

    /// Returns the number of handles stored in the group.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.subscriptions.len()
    }

    /// Returns whether the group holds no handles.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.subscriptions.is_empty()
    }
}

impl From<SubscriptionGroup> for Subscription {
    fn from(mut group: SubscriptionGroup) -> Self {
        let subscriptions = std::mem::take(&mut group.subscriptions);
        Self {
            disconnect: Some(Box::new(move || {
                drop(subscriptions);
            })),
        }
    }
}

impl<S: Into<Subscription>> Extend<S> for SubscriptionGroup {
    fn extend<I: IntoIterator<Item = S>>(&mut self, iter: I) {
        self.subscriptions
            .extend(iter.into_iter().map(Into::into));
    }
}

impl<S: Into<Subscription>> FromIterator<S> for SubscriptionGroup {
    fn from_iter<I: IntoIterator<Item = S>>(iter: I) -> Self {
        Self {
            subscriptions: iter.into_iter().map(Into::into).collect(),
        }
    }
}

impl fmt::Debug for SubscriptionGroup {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SubscriptionGroup")
            .field("len", &self.subscriptions.len())
            .finish()
    }
}

/// A typed synchronous notification channel owned by a widget or application model.
///
/// Cloning a signal creates another handle to the same listener list. Keep the
/// [`Subscription`] returned by [`Self::subscribe`] for as long as notifications
/// are wanted. Emission is safe when a callback subscribes, unsubscribes, or
/// emits the same signal again.
pub struct Signal<T> {
    listeners: Listeners<T>,
}

impl<T: 'static> Signal<T> {
    /// Creates a notification channel with no listeners.
    #[must_use]
    pub fn new() -> Self {
        Self {
            listeners: Rc::new(RefCell::new(Vec::new())),
        }
    }

    /// Adds a listener that receives each emitted value.
    pub fn subscribe(&self, listener: impl FnMut(&T) + 'static) -> Subscription {
        let slot = Rc::new(RefCell::new(Slot {
            callback: Some(Box::new(listener)),
            connected: true,
        }));
        let index = {
            let mut listeners = self.listeners.borrow_mut();
            if let Some(index) = listeners.iter().position(Option::is_none) {
                listeners[index] = Some(Rc::clone(&slot));
                index
            } else {
                listeners.push(Some(Rc::clone(&slot)));
                listeners.len() - 1
            }
        };
        let listeners = Rc::downgrade(&self.listeners);
        Subscription {
            disconnect: Some(Box::new(move || disconnect(&listeners, index, &slot))),
        }
    }

    /// Adds a listener that fires at most once and then disconnects automatically.
    pub fn subscribe_once(&self, listener: impl FnOnce(&T) + 'static) -> Subscription {
        let listener = Rc::new(RefCell::new(Some(listener)));
        let slot = Rc::new(RefCell::new(Slot {
            callback: None,
            connected: true,
        }));
        let listeners_weak = Rc::downgrade(&self.listeners);
        let slot_for_cb = Rc::clone(&slot);
        let index_holder = Rc::new(RefCell::new(0_usize));
        let index_for_cb = Rc::clone(&index_holder);

        slot.borrow_mut().callback = Some(Box::new(move |value: &T| {
            let index = *index_for_cb.borrow();
            disconnect(&listeners_weak, index, &slot_for_cb);
            if let Some(cb) = listener.borrow_mut().take() {
                cb(value);
            }
        }));

        let index = {
            let mut listeners = self.listeners.borrow_mut();
            if let Some(index) = listeners.iter().position(Option::is_none) {
                listeners[index] = Some(Rc::clone(&slot));
                index
            } else {
                listeners.push(Some(Rc::clone(&slot)));
                listeners.len() - 1
            }
        };
        *index_holder.borrow_mut() = index;

        let listeners = Rc::downgrade(&self.listeners);
        Subscription {
            disconnect: Some(Box::new(move || disconnect(&listeners, index, &slot))),
        }
    }

    /// Synchronously notifies all listeners registered when emission starts.
    pub fn emit(&self, value: &T) {
        let mut single: Option<ListenerSlot<T>> = None;
        let mut many: Option<Vec<ListenerSlot<T>>> = None;
        {
            let listeners = self.listeners.borrow();
            for slot in listeners.iter().flatten() {
                if let Some(list) = &mut many {
                    list.push(Rc::clone(slot));
                } else if let Some(first) = single.take() {
                    let mut list = Vec::with_capacity(listeners.len());
                    list.push(first);
                    list.push(Rc::clone(slot));
                    many = Some(list);
                } else {
                    single = Some(Rc::clone(slot));
                }
            }
        }
        if let Some(slot) = single {
            invoke_slot(&slot, value);
        } else if let Some(listeners) = many {
            for slot in listeners {
                invoke_slot(&slot, value);
            }
        }
    }

    /// Forwards every emitted value into `target`.
    ///
    /// Shorthand for `self.subscribe(move |value| { target.set(value.clone()); })`.
    /// Keep the returned [`Subscription`] alive for as long as forwarding is wanted.
    pub fn forward_to(&self, target: &Property<T>) -> Subscription
    where
        T: Clone + PartialEq,
    {
        let target = target.clone();
        self.subscribe(move |value| {
            target.set(value.clone());
        })
    }

    /// Maps each emitted value with `f` and stores the result in `target`.
    ///
    /// Keep the returned [`Subscription`] alive for as long as forwarding is wanted.
    pub fn forward_map<U: Clone + PartialEq + 'static>(
        &self,
        target: &Property<U>,
        mut f: impl FnMut(&T) -> U + 'static,
    ) -> Subscription {
        let target = target.clone();
        self.subscribe(move |value| {
            target.set(f(value));
        })
    }

    /// Creates a derived signal that emits `f(value)` whenever `self` emits.
    ///
    /// Keep the returned [`Subscription`] alive for as long as the derived
    /// signal should receive values.
    #[must_use = "keep the subscription alive to forward values to the derived signal"]
    pub fn map<U: 'static>(
        &self,
        mut f: impl FnMut(&T) -> U + 'static,
    ) -> (Signal<U>, Subscription) {
        let derived = Signal::new();
        let target = derived.clone();
        let subscription = self.subscribe(move |value| {
            target.emit(&f(value));
        });
        (derived, subscription)
    }

    /// Returns whether the channel has any connected listeners.
    #[must_use]
    pub fn has_listeners(&self) -> bool {
        self.listeners.borrow().iter().any(Option::is_some)
    }
}

fn invoke_slot<T>(slot: &ListenerSlot<T>, value: &T) {
    let callback = {
        let mut slot = slot.borrow_mut();
        if slot.connected {
            slot.callback.take()
        } else {
            None
        }
    };
    let Some(mut callback) = callback else {
        return;
    };
    callback(value);
    let mut slot = slot.borrow_mut();
    if slot.connected {
        slot.callback = Some(callback);
    }
}

fn disconnect<T>(
    listeners: &Weak<RefCell<Vec<Option<ListenerSlot<T>>>>>,
    index: usize,
    slot: &ListenerSlot<T>,
) {
    slot.borrow_mut().connected = false;
    let Some(listeners) = listeners.upgrade() else {
        return;
    };
    let mut listeners = listeners.borrow_mut();
    if listeners
        .get(index)
        .and_then(Option::as_ref)
        .is_some_and(|registered| Rc::ptr_eq(registered, slot))
    {
        listeners[index] = None;
    }
}

impl<T> Clone for Signal<T> {
    fn clone(&self) -> Self {
        Self {
            listeners: Rc::clone(&self.listeners),
        }
    }
}

impl<T: 'static> Default for Signal<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> core::fmt::Debug for Signal<T> {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("Signal")
            .field(
                "listener_count",
                &self
                    .listeners
                    .borrow()
                    .iter()
                    .filter(|slot| slot.is_some())
                    .count(),
            )
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };

    use super::Signal;

    #[test]
    fn cloned_handles_notify_the_same_listener_list() {
        let signal = Signal::new();
        let observed = Rc::new(Cell::new(0));
        let _subscription = signal.subscribe({
            let observed = Rc::clone(&observed);
            move |value: &u32| observed.set(observed.get() + value)
        });

        signal.clone().emit(&3);

        assert_eq!(observed.get(), 3);
    }

    #[test]
    fn dropping_a_subscription_disconnects_its_listener() {
        let signal = Signal::new();
        let observed = Rc::new(Cell::new(0));
        let subscription = signal.subscribe({
            let observed = Rc::clone(&observed);
            move |()| observed.set(observed.get() + 1)
        });

        assert!(signal.has_listeners());
        drop(subscription);
        signal.emit(&());

        assert!(!signal.has_listeners());
        assert_eq!(observed.get(), 0);
    }

    #[test]
    fn subscribe_once_fires_at_most_once_and_disconnects() {
        let signal = Signal::new();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = signal.subscribe_once({
            let observed = Rc::clone(&observed);
            move |value: &u32| observed.borrow_mut().push(*value)
        });

        assert!(signal.has_listeners());
        signal.emit(&1);
        assert!(!signal.has_listeners());
        signal.emit(&2);
        assert_eq!(*observed.borrow(), vec![1]);
    }

    #[test]
    fn subscriptions_can_change_during_emission() {
        let signal = Signal::new();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let late_subscription = Rc::new(RefCell::new(None));
        let _first = signal.subscribe({
            let signal = signal.clone();
            let observed = Rc::clone(&observed);
            let late_subscription = Rc::clone(&late_subscription);
            move |value: &u32| {
                observed.borrow_mut().push(*value);
                if late_subscription.borrow().is_none() {
                    let observed = Rc::clone(&observed);
                    *late_subscription.borrow_mut() = Some(
                        signal.subscribe(move |value| observed.borrow_mut().push(*value + 10)),
                    );
                }
            }
        });

        signal.emit(&1);
        signal.emit(&2);

        assert_eq!(*observed.borrow(), vec![1, 2, 12]);
    }

    #[test]
    fn dropping_a_later_subscription_during_emission_skips_its_callback() {
        let signal = Signal::new();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let later_subscription = Rc::new(RefCell::new(None));
        let _first = signal.subscribe({
            let observed = Rc::clone(&observed);
            let later_subscription = Rc::clone(&later_subscription);
            move |value: &u32| {
                observed.borrow_mut().push(*value);
                let _ = later_subscription.borrow_mut().take();
            }
        });
        *later_subscription.borrow_mut() = Some(signal.subscribe({
            let observed = Rc::clone(&observed);
            move |value| observed.borrow_mut().push(*value + 10)
        }));

        signal.emit(&1);

        assert_eq!(*observed.borrow(), vec![1]);
    }

    #[test]
    fn reentrant_emission_does_not_borrow_the_listener_list_or_callback() {
        let signal = Signal::new();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let emitting = Rc::new(Cell::new(false));
        let _first = signal.subscribe({
            let signal = signal.clone();
            let observed = Rc::clone(&observed);
            let emitting = Rc::clone(&emitting);
            move |value: &u32| {
                observed.borrow_mut().push(*value);
                if !emitting.replace(true) {
                    signal.emit(&(*value + 1));
                }
                emitting.set(false);
            }
        });
        let _second = signal.subscribe({
            let observed = Rc::clone(&observed);
            move |value| observed.borrow_mut().push(*value * 10)
        });

        signal.emit(&1);

        assert_eq!(*observed.borrow(), vec![1, 20, 10]);
    }

    #[test]
    fn forward_to_and_forward_map_write_into_properties() {
        let text_signal = Signal::new();
        let name = crate::Property::new(String::new());
        let len = crate::Property::new(0_usize);

        let sub_name = text_signal.forward_to(&name);
        let sub_len = text_signal.forward_map(&len, String::len);

        text_signal.emit(&String::from("drawen"));
        assert_eq!(name.get(), "drawen");
        assert_eq!(len.get(), 6);

        drop(sub_name);
        text_signal.emit(&String::from("ui"));
        assert_eq!(name.get(), "drawen");
        assert_eq!(len.get(), 2);

        drop(sub_len);
        assert!(!text_signal.has_listeners());
    }

    #[test]
    fn map_emits_transformed_values_until_subscription_drops() {
        let raw = Signal::new();
        let (doubled, sub) = raw.map(|value: &u32| value * 2);
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _observer = doubled.subscribe({
            let observed = Rc::clone(&observed);
            move |value| observed.borrow_mut().push(*value)
        });

        raw.emit(&3);
        raw.emit(&5);
        assert_eq!(*observed.borrow(), vec![6, 10]);

        drop(sub);
        raw.emit(&7);
        assert_eq!(*observed.borrow(), vec![6, 10]);
    }

    #[test]
    fn subscription_group_holds_subscriptions_and_bindings_and_disconnects_on_clear_or_drop() {
        use super::SubscriptionGroup;

        let signal = Signal::new();
        let target = crate::Property::new(0_u32);
        let binding = crate::Binding::new(signal.forward_to(&target));
        let observed = Rc::new(Cell::new(0_u32));
        let sub = signal.subscribe({
            let observed = Rc::clone(&observed);
            move |value: &u32| observed.set(observed.get() + *value)
        });

        let mut group = SubscriptionGroup::new();
        assert!(group.is_empty());
        group.push(sub);
        group.push(binding);
        assert_eq!(group.len(), 2);
        assert!(!group.is_empty());

        signal.emit(&4);
        assert_eq!(observed.get(), 4);
        assert_eq!(target.get(), 4);

        group.clear();
        assert!(group.is_empty());
        assert!(!signal.has_listeners());

        signal.emit(&9);
        assert_eq!(observed.get(), 4);
        assert_eq!(target.get(), 4);

        // Converting a group into a Subscription preserves drop semantics.
        let mut group = SubscriptionGroup::new();
        group.push(signal.forward_to(&target));
        let merged: super::Subscription = group.into();
        signal.emit(&11);
        assert_eq!(target.get(), 11);
        drop(merged);
        assert!(!signal.has_listeners());
    }
}
