//! Reusable widget recipes: stratagems, gems, and forks.
//!
//! A [`Stratagem`] declares a composed widget once — a recipe closure plus
//! named slots declared through [`Slots`]. A [`Gem`] is a cheap, cloneable
//! value that holds the recipe together with per-instance `fork` overrides;
//! it is the "piece" an application passes around like a variable.
//! [`UiRuntime::place`] is the framework calling that piece: the recipe runs
//! once on the UI thread and appends ordinary widgets, so after placement the
//! subtree is indistinguishable from hand-built code. There is no second
//! widget tree, no per-frame cost, and no live re-templating.
//!
//! [`Slots::add`] returns a typed [`SlotKey`]; recipes capture the keys, and
//! reads and forks through a key are checked at compile time. String names
//! remain available as a dynamic escape hatch, validated at placement.
//!
//! ```ignore
//! let mut slots = Slots::new();
//! let label = slots.add("label", String::from("Save"));
//! let save = Stratagem::new("save-button", slots, move |context| {
//!     let label = context.slot(&label)?; // String, inferred from the key
//!     let button = context.append(Button::new())?;
//!     context.append_to(button, Text::styled(label, style))?;
//!     Ok(button)
//! });
//!
//! let gem = save.gem().fork(&label, String::from("Save as…"));
//! let placed = runtime.place(toolbar, gem)?;
//! ```
//!
//! Recipes expose per-instance handles (typically signals) through
//! [`GemContext::set_output`]; the application reads them back with
//! [`PlacedGem::output`]. Everything here is UI-thread-local: stratagems and
//! gems hold `Rc` data and are neither `Send` nor `Sync`.

use std::{
    any::{Any, type_name},
    fmt,
    marker::PhantomData,
    rc::Rc,
};

use drawen_core::WidgetId;

use crate::{UiRuntime, UiRuntimeError, Widget};

/// Maximum nested gem expansion depth.
///
/// A recipe that places a gem of its own stratagem (directly or through a
/// cycle of stratagems) would recurse forever; expansion stops with
/// [`StratagemError::ExpansionTooDeep`] instead. Ordinary nesting is far
/// below this bound.
pub const MAX_EXPANSION_DEPTH: u32 = 32;

/// Why a stratagem placement could not be completed.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum StratagemError {
    /// A fork or a slot read named a slot the stratagem does not declare.
    UnknownSlot(String),
    /// A slot value's type does not match the type the recipe reads, or a
    /// fork's type does not match the declared default.
    SlotType(String),
    /// Gem expansion nested beyond [`MAX_EXPANSION_DEPTH`], usually a recipe
    /// cycle.
    ExpansionTooDeep,
    /// The runtime rejected a tree operation during expansion.
    Runtime(UiRuntimeError),
}

impl fmt::Display for StratagemError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownSlot(name) => {
                write!(
                    formatter,
                    "stratagem does not declare a slot named `{name}`"
                )
            }
            Self::SlotType(name) => write!(
                formatter,
                "slot `{name}` holds a different type than the one requested"
            ),
            Self::ExpansionTooDeep => write!(
                formatter,
                "gem expansion nested beyond {MAX_EXPANSION_DEPTH} levels; check for a recipe cycle"
            ),
            Self::Runtime(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for StratagemError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Runtime(error) => Some(error),
            Self::UnknownSlot(_) | Self::SlotType(_) | Self::ExpansionTooDeep => None,
        }
    }
}

impl From<UiRuntimeError> for StratagemError {
    fn from(error: UiRuntimeError) -> Self {
        Self::Runtime(error)
    }
}

/// The recipe body: builds one instance's subtree and returns its root.
type Recipe = dyn Fn(&mut GemContext<'_>) -> Result<WidgetId, StratagemError>;

#[derive(Clone)]
struct SlotEntry {
    name: String,
    value: Rc<dyn Any>,
    type_name: &'static str,
}

/// A typed handle to a declared slot.
///
/// [`Slots::add`] returns a key carrying the slot's type, so reads and forks
/// through the key are checked at compile time: `context.slot(&label)` infers
/// `String` from the key, and `gem.fork(&label, 42_u32)` does not compile when
/// the slot holds a `String`. A key is plain metadata — a name plus a type
/// marker — and stays valid for any gem of the declaration that produced it.
/// Using it with a different stratagem fails at placement with
/// [`StratagemError::UnknownSlot`] unless that stratagem declares the same
/// name and type.
pub struct SlotKey<T> {
    name: String,
    _marker: PhantomData<fn() -> T>,
}

impl<T> SlotKey<T> {
    /// Returns the slot name this key references.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl<T> Clone for SlotKey<T> {
    fn clone(&self) -> Self {
        Self {
            name: self.name.clone(),
            _marker: PhantomData,
        }
    }
}

impl<T> fmt::Debug for SlotKey<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "SlotKey({})", self.name)
    }
}

/// Names a slot: a string for the dynamic path, or a typed [`SlotKey`] for
/// the compile-time-checked path.
///
/// `slot` and `fork` accept either. With a string, the slot type is inferred
/// from the read annotation or the fork value and validated at placement;
/// with a key, the type is pinned by the key and mismatches are compile
/// errors.
pub trait SlotRef<T> {
    /// Returns the slot name this reference resolves.
    fn slot_name(&self) -> &str;
}

impl<T> SlotRef<T> for &str {
    fn slot_name(&self) -> &str {
        self
    }
}

impl<T> SlotRef<T> for String {
    fn slot_name(&self) -> &str {
        self
    }
}

impl<T> SlotRef<T> for &SlotKey<T> {
    fn slot_name(&self) -> &str {
        &self.name
    }
}

/// A slot declaration set: named values with their types, built before the
/// recipe so the recipe can capture typed [`SlotKey`]s.
///
/// ```ignore
/// let mut slots = Slots::new();
/// let label = slots.add("label", String::from("Save"));
/// let icon = slots.add("icon", Arc::clone(&icon));
/// let stratagem = Stratagem::new("icon-button", slots, move |context| {
///     let label = context.slot(&label)?;
///     let icon = context.slot_rc(&icon)?;
///     // …
/// });
/// ```
///
/// The typical stratagem declares two to five slots; entries live in a flat
/// vector and resolve by linear scan, which beats hashing at that size.
#[derive(Default)]
pub struct Slots {
    entries: Vec<SlotEntry>,
}

impl Slots {
    /// Creates an empty declaration set.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Declares a slot and returns its typed key.
    ///
    /// The value's concrete type is the slot's type, recorded for
    /// introspection. Redeclaring a name replaces its value and type; keys
    /// returned earlier keep their old type and fail reads with
    /// [`StratagemError::SlotType`] if it no longer matches.
    ///
    /// Values are shared behind [`Rc`]. Reads through [`GemContext::slot`]
    /// clone the value out; reads through [`GemContext::slot_rc`] share the
    /// stored allocation without cloning, so heavy data needs no `Clone`
    /// bound and costs one pointer per read.
    ///
    /// A slot may hold a [`crate::Property`]. The recipe reads the property
    /// handle at expansion time; the widget follows the property only if the
    /// recipe binds it (`context.runtime().bind(...)`) and keeps the binding
    /// alive, typically in the instance output.
    pub fn add<T: 'static>(&mut self, name: impl Into<String>, value: T) -> SlotKey<T> {
        let name = name.into();
        let entry = SlotEntry {
            name: name.clone(),
            value: Rc::new(value),
            type_name: type_name::<T>(),
        };
        if let Some(existing) = self.entries.iter_mut().find(|slot| slot.name == name) {
            *existing = entry;
        } else {
            self.entries.push(entry);
        }
        SlotKey {
            name,
            _marker: PhantomData,
        }
    }

    /// Returns the number of declared slots.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns whether no slots are declared.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl fmt::Debug for Slots {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_list()
            .entries(
                self.entries
                    .iter()
                    .map(|slot| (slot.name.as_str(), slot.type_name)),
            )
            .finish()
    }
}

/// One declared slot's introspection record: its name and stored type.
#[derive(Clone, Copy, Debug)]
pub struct SlotInfo<'a> {
    name: &'a str,
    type_name: &'static str,
}

impl<'a> SlotInfo<'a> {
    /// Returns the slot name.
    #[must_use]
    pub const fn name(&self) -> &'a str {
        self.name
    }

    /// Returns the stored value's type name, as `std::any::type_name` reports
    /// it at declaration time.
    #[must_use]
    pub const fn type_name(&self) -> &'static str {
        self.type_name
    }
}

struct StratagemInner {
    name: String,
    slots: Vec<SlotEntry>,
    recipe: Rc<Recipe>,
}

/// A named, reusable widget recipe with declared slots.
///
/// The stratagem is the declaration ("strat"): it owns the recipe closure and
/// the slot values, and nothing live — no widgets or signals. Cloning a
/// stratagem shares one declaration behind [`Rc`]; place instances through
/// [`Self::gem`] and [`UiRuntime::place`].
///
/// Declare slots with [`Slots::add`] and capture the returned keys in the
/// recipe for compile-time-checked reads. Store heavy immutable data behind
/// [`Rc`] or `Arc` inside the slot value and read it with
/// [`GemContext::slot_rc`]; bindable state goes in as a [`crate::Property`]
/// the recipe binds per instance.
pub struct Stratagem {
    inner: Rc<StratagemInner>,
}

impl Stratagem {
    /// Declares a stratagem named `name` over `slots` whose recipe builds one
    /// instance.
    ///
    /// The recipe receives a [`GemContext`] with slot access and append
    /// helpers, appends ordinary widgets, and returns the root of the new
    /// subtree. The root must be a strict descendant of the placement parent.
    /// Expose per-instance signals with [`GemContext::set_output`].
    pub fn new(
        name: impl Into<String>,
        slots: Slots,
        recipe: impl Fn(&mut GemContext<'_>) -> Result<WidgetId, StratagemError> + 'static,
    ) -> Self {
        Self {
            inner: Rc::new(StratagemInner {
                name: name.into(),
                slots: slots.entries,
                recipe: Rc::new(recipe),
            }),
        }
    }

    /// Returns the stratagem's name, used in diagnostics.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.inner.name
    }

    /// Returns a typed key for a declared slot, validating name and type now
    /// rather than at placement.
    ///
    /// Useful when the recipe was written against string names, or when code
    /// receives a stratagem it did not declare.
    ///
    /// # Errors
    ///
    /// Returns [`StratagemError::UnknownSlot`] when no such slot is declared,
    /// and [`StratagemError::SlotType`] when the stored value is not a `T`.
    pub fn key<T: 'static>(&self, name: &str) -> Result<SlotKey<T>, StratagemError> {
        let entry = self
            .inner
            .slots
            .iter()
            .find(|slot| slot.name == name)
            .ok_or_else(|| StratagemError::UnknownSlot(name.to_owned()))?;
        if entry.value.as_ref().type_id() != std::any::TypeId::of::<T>() {
            return Err(StratagemError::SlotType(name.to_owned()));
        }
        Ok(SlotKey {
            name: name.to_owned(),
            _marker: PhantomData,
        })
    }

    /// Returns whether a slot with this name is declared.
    #[must_use]
    pub fn has_slot(&self, name: &str) -> bool {
        self.inner.slots.iter().any(|slot| slot.name == name)
    }

    /// Iterates the declared slots in declaration order for tools and
    /// debugging.
    pub fn slots(&self) -> impl Iterator<Item = SlotInfo<'_>> {
        self.inner.slots.iter().map(|slot| SlotInfo {
            name: &slot.name,
            type_name: slot.type_name,
        })
    }

    /// Returns a fresh [`Gem`] of this recipe with no fork overrides.
    #[must_use]
    pub fn gem(&self) -> Gem {
        Gem {
            stratagem: Rc::clone(&self.inner),
            forks: Vec::new(),
        }
    }
}

impl Clone for Stratagem {
    fn clone(&self) -> Self {
        Self {
            inner: Rc::clone(&self.inner),
        }
    }
}

impl fmt::Debug for Stratagem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Stratagem")
            .field("name", &self.inner.name)
            .field(
                "slots",
                &self
                    .inner
                    .slots
                    .iter()
                    .map(|slot| slot.name.as_str())
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

/// A placeable instance of a [`Stratagem`]: the recipe plus fork overrides.
///
/// A gem is the "piece" an application holds like a variable and hands to the
/// framework. It owns no widgets and no live state — only a shared reference
/// to the declaration and a small list of overrides — so cloning is cheap and
/// an un-forked gem allocates nothing beyond the reference.
///
/// [`UiRuntime::place`] expands the gem into ordinary widgets. `fork` replaces
/// a declared slot's value for this instance only; the stratagem and every
/// other gem keep their own values.
#[derive(Clone)]
pub struct Gem {
    stratagem: Rc<StratagemInner>,
    forks: Vec<(String, Rc<dyn Any>)>,
}

impl Gem {
    /// Overrides a declared slot for this instance at placement time.
    ///
    /// `name` is a typed [`SlotKey`] or a string. Through a key the value's
    /// type is checked at compile time; through a string the name and type
    /// are validated against the declaration before the recipe runs, failing
    /// with [`StratagemError`]. Forks apply in order, so the last fork of a
    /// name wins.
    // `SlotRef` is implemented for reference-like handles (`&str`,
    // `&SlotKey<T>`), so passing by value already passes a reference.
    #[allow(clippy::needless_pass_by_value)]
    #[must_use]
    pub fn fork<T: 'static>(mut self, name: impl SlotRef<T>, value: T) -> Self {
        self.forks
            .push((name.slot_name().to_owned(), Rc::new(value)));
        self
    }

    /// Returns the name of the stratagem this gem instantiates.
    #[must_use]
    pub fn stratagem_name(&self) -> &str {
        &self.stratagem.name
    }

    /// Expands this gem into a fresh subtree under `parent`.
    pub(crate) fn expand(
        self,
        runtime: &mut UiRuntime,
        parent: WidgetId,
    ) -> Result<PlacedGem, StratagemError> {
        if runtime.children(parent).is_none() {
            return Err(StratagemError::Runtime(UiRuntimeError::InvalidWidgetId));
        }
        for (name, value) in &self.forks {
            let Some(default) = self.stratagem.slots.iter().find(|slot| &slot.name == name) else {
                return Err(StratagemError::UnknownSlot(name.clone()));
            };
            if value.as_ref().type_id() != default.value.as_ref().type_id() {
                return Err(StratagemError::SlotType(name.clone()));
            }
        }
        runtime.begin_gem_expansion()?;
        let outcome = self.expand_inner(runtime, parent);
        runtime.end_gem_expansion();
        outcome
    }

    fn expand_inner(
        self,
        runtime: &mut UiRuntime,
        parent: WidgetId,
    ) -> Result<PlacedGem, StratagemError> {
        let recipe = Rc::clone(&self.stratagem.recipe);
        let mut context = GemContext {
            runtime,
            parent,
            stratagem: self.stratagem,
            forks: self.forks,
            output: None,
        };
        let root = recipe(&mut context)?;
        // The recipe must return a live node inside the placement parent, so
        // a placed gem always owns exactly the subtree it built.
        if !is_strict_descendant(context.runtime, parent, root) {
            return Err(StratagemError::Runtime(UiRuntimeError::InvalidWidgetId));
        }
        Ok(PlacedGem {
            root,
            output: context.output,
        })
    }
}

impl From<&Stratagem> for Gem {
    fn from(stratagem: &Stratagem) -> Self {
        stratagem.gem()
    }
}

impl fmt::Debug for Gem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Gem")
            .field("stratagem", &self.stratagem.name)
            .field(
                "forks",
                &self
                    .forks
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

/// Walks parent links from `node` looking for `ancestor`, excluding `node`
/// itself. Uses only public runtime accessors; a stale handle walks nowhere.
fn is_strict_descendant(runtime: &UiRuntime, ancestor: WidgetId, node: WidgetId) -> bool {
    let mut current = node;
    while let Some(parent) = runtime.parent(current) {
        if parent == ancestor {
            return true;
        }
        current = parent;
    }
    false
}

/// The recipe's view of one expansion: slot values, append helpers, and the
/// per-instance output slot.
///
/// The context borrows the runtime for the recipe's duration. Slot reads
/// return owned values or shared `Rc` handles, so reading a slot never
/// borrows the context and append calls stay free to follow.
pub struct GemContext<'a> {
    runtime: &'a mut UiRuntime,
    parent: WidgetId,
    stratagem: Rc<StratagemInner>,
    forks: Vec<(String, Rc<dyn Any>)>,
    output: Option<Rc<dyn Any>>,
}

impl GemContext<'_> {
    /// Returns the runtime driving this expansion.
    pub fn runtime(&mut self) -> &mut UiRuntime {
        self.runtime
    }

    /// Returns the placement parent: the node this gem was placed under.
    #[must_use]
    pub const fn parent(&self) -> WidgetId {
        self.parent
    }

    /// Appends `widget` under the placement parent.
    ///
    /// # Errors
    ///
    /// Returns [`StratagemError::Runtime`] when the runtime rejects the
    /// append.
    pub fn append(&mut self, widget: impl Widget + 'static) -> Result<WidgetId, StratagemError> {
        self.append_to(self.parent, widget)
    }

    /// Appends `widget` under `parent`, which is normally a node this recipe
    /// created earlier.
    ///
    /// # Errors
    ///
    /// Returns [`StratagemError::Runtime`] when `parent` is stale or the
    /// runtime rejects the append.
    pub fn append_to(
        &mut self,
        parent: WidgetId,
        widget: impl Widget + 'static,
    ) -> Result<WidgetId, StratagemError> {
        Ok(self.runtime.append_child(parent, widget)?)
    }

    /// Resolves a slot name to the stored value: the last matching fork, else
    /// the declared default.
    fn resolve(&self, name: &str) -> Result<Rc<dyn Any>, StratagemError> {
        self.forks
            .iter()
            .rev()
            .find(|(fork_name, _)| fork_name == name)
            .map(|(_, value)| Rc::clone(value))
            .or_else(|| {
                self.stratagem
                    .slots
                    .iter()
                    .find(|slot| slot.name == name)
                    .map(|slot| Rc::clone(&slot.value))
            })
            .ok_or_else(|| StratagemError::UnknownSlot(name.to_owned()))
    }

    /// Reads a slot's resolved value as an owned clone.
    ///
    /// `name` is a typed [`SlotKey`] (the type is inferred from the key) or a
    /// string (annotate the result or let usage infer the type). Cloning is
    /// the right read for small values such as `String`, `bool`, or colors;
    /// for heavy data use [`Self::slot_rc`], which shares the allocation
    /// instead of copying it.
    ///
    /// # Errors
    ///
    /// Returns [`StratagemError::UnknownSlot`] when the stratagem declares no
    /// such slot, and [`StratagemError::SlotType`] when the stored value is
    /// not a `T`.
    // `SlotRef` is implemented for reference-like handles (`&str`,
    // `&SlotKey<T>`), so passing by value already passes a reference.
    #[allow(clippy::needless_pass_by_value)]
    pub fn slot<T: Clone + 'static>(&self, name: impl SlotRef<T>) -> Result<T, StratagemError> {
        let name = name.slot_name();
        let value = self.resolve(name)?;
        value
            .downcast_ref::<T>()
            .cloned()
            .ok_or_else(|| StratagemError::SlotType(name.to_owned()))
    }

    /// Reads a slot's resolved value as a shared [`Rc<T>`] without cloning
    /// the value and without a `Clone` bound.
    ///
    /// This is the read for heavy slot data: the returned handle points at
    /// the declaration's (or the fork's) one allocation, so placing a hundred
    /// gems copies a pointer, not the bytes.
    ///
    /// # Errors
    ///
    /// Returns [`StratagemError::UnknownSlot`] when the stratagem declares no
    /// such slot, and [`StratagemError::SlotType`] when the stored value is
    /// not a `T`.
    // `SlotRef` is implemented for reference-like handles (`&str`,
    // `&SlotKey<T>`), so passing by value already passes a reference.
    #[allow(clippy::needless_pass_by_value)]
    pub fn slot_rc<T: 'static>(&self, name: impl SlotRef<T>) -> Result<Rc<T>, StratagemError> {
        let name = name.slot_name();
        let value = self.resolve(name)?;
        Rc::downcast::<T>(value).map_err(|_| StratagemError::SlotType(name.to_owned()))
    }

    /// Stores this instance's typed output, typically a struct of signals.
    ///
    /// The application reads it back with [`PlacedGem::output::<T>`]. Each
    /// expansion creates fresh signals, so instances never share intent
    /// channels. A second call replaces the first output.
    pub fn set_output<T: 'static>(&mut self, output: T) {
        self.output = Some(Rc::new(output));
    }

    /// Mounts `widget` under the placement parent and returns its
    /// [`crate::NodeScope`] for inline styling, child composition, and
    /// lifetime-scoped bindings.
    ///
    /// # Errors
    ///
    /// Returns [`StratagemError::Runtime`] when the runtime rejects the mount.
    pub fn mount<W: Widget + 'static>(
        &mut self,
        widget: W,
    ) -> Result<crate::NodeScope<'_, W>, StratagemError> {
        self.mount_at(self.parent, widget)
    }

    /// Mounts `widget` under `parent` and returns its [`crate::NodeScope`].
    ///
    /// # Errors
    ///
    /// Returns [`StratagemError::Runtime`] when `parent` is stale or the
    /// runtime rejects the mount.
    pub fn mount_at<W: Widget + 'static>(
        &mut self,
        parent: WidgetId,
        widget: W,
    ) -> Result<crate::NodeScope<'_, W>, StratagemError> {
        Ok(self.runtime.mount(parent, widget)?)
    }

    /// Mounts `widget` under the placement parent, runs `configure` on its
    /// [`crate::NodeScope`], and returns its [`WidgetId`].
    ///
    /// # Errors
    ///
    /// Returns [`StratagemError::Runtime`] when the runtime rejects the mount.
    pub fn append_with<W: Widget + 'static>(
        &mut self,
        widget: W,
        configure: impl FnOnce(&mut crate::NodeScope<'_, W>),
    ) -> Result<WidgetId, StratagemError> {
        self.append_to_with(self.parent, widget, configure)
    }

    /// Mounts `widget` under `parent`, runs `configure` on its
    /// [`crate::NodeScope`], and returns its [`WidgetId`].
    ///
    /// # Errors
    ///
    /// Returns [`StratagemError::Runtime`] when `parent` is stale or the
    /// runtime rejects the mount.
    pub fn append_to_with<W: Widget + 'static>(
        &mut self,
        parent: WidgetId,
        widget: W,
        configure: impl FnOnce(&mut crate::NodeScope<'_, W>),
    ) -> Result<WidgetId, StratagemError> {
        Ok(self.runtime.append_with(parent, widget, configure)?)
    }

    /// Places a nested gem under the placement parent.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`UiRuntime::place`], including
    /// [`StratagemError::ExpansionTooDeep`] for recipe cycles.
    pub fn place(&mut self, gem: impl Into<Gem>) -> Result<PlacedGem, StratagemError> {
        self.runtime.place(self.parent, gem)
    }

    /// Places a nested gem under `parent`, normally a node this recipe
    /// created earlier.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`UiRuntime::place`].
    pub fn place_at(
        &mut self,
        parent: WidgetId,
        gem: impl Into<Gem>,
    ) -> Result<PlacedGem, StratagemError> {
        self.runtime.place(parent, gem)
    }
}

/// The result of placing a gem: the expanded subtree's root and its output.
pub struct PlacedGem {
    root: WidgetId,
    output: Option<Rc<dyn Any>>,
}

impl PlacedGem {
    /// Returns the root of the expanded subtree, a direct child of the
    /// placement parent.
    #[must_use]
    pub const fn root(&self) -> WidgetId {
        self.root
    }

    /// Returns this instance's typed output, if the recipe stored one and it
    /// is a `T`.
    #[must_use]
    pub fn output<T: 'static>(&self) -> Option<&T> {
        self.output
            .as_deref()
            .and_then(|value| value.downcast_ref::<T>())
    }
}

impl fmt::Debug for PlacedGem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PlacedGem")
            .field("root", &self.root)
            .field("output", &self.output.as_ref().map(|_| "…"))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };

    use drawen_core::{Constraints, Size, WidgetId};

    use drawen_render::{DisplayList, PaintContext};

    use crate::{
        Column, LayoutContext, LayoutResult, Property, PropertyRegistration, Row, Signal, Slots,
        Stratagem, StratagemError, UiRuntime, UiRuntimeError, Widget,
    };

    struct Leaf;

    impl Widget for Leaf {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(Size::ZERO))
        }
    }

    struct Registered {
        value: Property<u32>,
    }

    impl Widget for Registered {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(Size::ZERO))
        }

        fn register_properties(&self, properties: &PropertyRegistration<'_>) {
            properties.paint(&self.value);
        }
    }

    fn runtime() -> UiRuntime {
        UiRuntime::new(Row::new())
    }

    /// A stratagem that records the resolved `label` slot and appends a leaf.
    /// The recipe reads through the typed key captured from the declaration.
    fn recording_stratagem(log: Rc<RefCell<Vec<String>>>) -> Stratagem {
        let mut slots = Slots::new();
        let label = slots.add("label", String::from("default"));
        Stratagem::new("record", slots, move |context| {
            let label = context.slot(&label)?;
            log.borrow_mut().push(label);
            context.append(Leaf)
        })
    }

    #[test]
    fn place_expands_defaults_into_ordinary_children() {
        let log = Rc::new(RefCell::new(Vec::new()));
        let stratagem = recording_stratagem(Rc::clone(&log));
        let mut runtime = runtime();
        let placed = runtime
            .place(runtime.root(), stratagem.gem())
            .expect("placement succeeds");
        assert_eq!(log.borrow().as_slice(), ["default"]);
        assert_eq!(runtime.parent(placed.root()), Some(runtime.root()));
        assert!(runtime.children(placed.root()).is_some());
    }

    #[test]
    fn fork_overrides_the_slot_for_one_instance() {
        let log = Rc::new(RefCell::new(Vec::new()));
        let stratagem = recording_stratagem(Rc::clone(&log));
        let mut runtime = runtime();
        runtime
            .place(
                runtime.root(),
                stratagem.gem().fork("label", String::from("forked")),
            )
            .expect("placement succeeds");
        runtime
            .place(runtime.root(), stratagem.gem())
            .expect("placement succeeds");
        assert_eq!(log.borrow().as_slice(), ["forked", "default"]);
    }

    #[test]
    fn typed_keys_fork_without_string_names() {
        let log = Rc::new(RefCell::new(Vec::new()));
        let mut slots = Slots::new();
        let label = slots.add("label", String::from("default"));
        let stratagem = Stratagem::new("typed", slots, {
            let log = Rc::clone(&log);
            let label = label.clone();
            move |context| {
                let value = context.slot(&label)?;
                log.borrow_mut().push(value);
                context.append(Leaf)
            }
        });
        let mut runtime = runtime();
        runtime
            .place(
                runtime.root(),
                stratagem.gem().fork(&label, String::from("forked")),
            )
            .expect("placement succeeds");
        assert_eq!(log.borrow().as_slice(), ["forked"]);
        assert_eq!(label.name(), "label");
    }

    #[test]
    fn the_last_fork_of_a_name_wins() {
        let log = Rc::new(RefCell::new(Vec::new()));
        let stratagem = recording_stratagem(Rc::clone(&log));
        let mut runtime = runtime();
        let gem = stratagem
            .gem()
            .fork("label", String::from("first"))
            .fork("label", String::from("second"));
        runtime
            .place(runtime.root(), gem)
            .expect("placement succeeds");
        assert_eq!(log.borrow().as_slice(), ["second"]);
    }

    #[test]
    fn cloning_a_gem_forks_independently() {
        let log = Rc::new(RefCell::new(Vec::new()));
        let stratagem = recording_stratagem(Rc::clone(&log));
        let mut runtime = runtime();
        let base = stratagem.gem();
        let forked = base.clone().fork("label", String::from("forked"));
        runtime
            .place(runtime.root(), forked)
            .expect("placement succeeds");
        runtime
            .place(runtime.root(), base)
            .expect("placement succeeds");
        assert_eq!(log.borrow().as_slice(), ["forked", "default"]);
    }

    #[test]
    fn a_stratagem_reference_places_without_an_explicit_gem() {
        let log = Rc::new(RefCell::new(Vec::new()));
        let stratagem = recording_stratagem(Rc::clone(&log));
        let mut runtime = runtime();
        let parent = runtime.root();
        runtime
            .place(parent, &stratagem)
            .expect("placement succeeds");
        assert_eq!(log.borrow().as_slice(), ["default"]);
    }

    #[test]
    fn reading_an_undeclared_slot_errors() {
        let stratagem = Stratagem::new("bad-read", Slots::new(), |context| {
            let _: String = context.slot("missing")?;
            context.append(Leaf)
        });
        let mut runtime = runtime();
        let error = runtime
            .place(runtime.root(), stratagem.gem())
            .expect_err("undeclared slot must fail");
        assert_eq!(error, StratagemError::UnknownSlot("missing".to_owned()));
    }

    #[test]
    fn forking_an_undeclared_slot_errors() {
        let log = Rc::new(RefCell::new(Vec::new()));
        let stratagem = recording_stratagem(Rc::clone(&log));
        let mut runtime = runtime();
        let error = runtime
            .place(runtime.root(), stratagem.gem().fork("typo", "value"))
            .expect_err("undeclared fork must fail");
        assert_eq!(error, StratagemError::UnknownSlot("typo".to_owned()));
        assert!(log.borrow().is_empty(), "the recipe must not run");
    }

    #[test]
    fn a_fork_type_mismatch_errors_before_the_recipe_runs() {
        let log = Rc::new(RefCell::new(Vec::new()));
        let stratagem = recording_stratagem(Rc::clone(&log));
        let mut runtime = runtime();
        let error = runtime
            .place(runtime.root(), stratagem.gem().fork("label", 42_u32))
            .expect_err("mistyped fork must fail");
        assert_eq!(error, StratagemError::SlotType("label".to_owned()));
        assert!(log.borrow().is_empty(), "the recipe must not run");
    }

    #[test]
    fn reading_a_slot_with_the_wrong_type_errors() {
        let mut slots = Slots::new();
        slots.add("label", "text");
        let stratagem = Stratagem::new("bad-type", slots, |context| {
            let _: u32 = context.slot("label")?;
            context.append(Leaf)
        });
        let mut runtime = runtime();
        let error = runtime
            .place(runtime.root(), stratagem.gem())
            .expect_err("mistyped read must fail");
        assert_eq!(error, StratagemError::SlotType("label".to_owned()));
    }

    #[test]
    fn keys_validate_name_and_type_eagerly() {
        let stratagem = recording_stratagem(Rc::new(RefCell::new(Vec::new())));
        let key = stratagem
            .key::<String>("label")
            .expect("declared String slot");
        assert_eq!(key.name(), "label");
        assert_eq!(
            stratagem.key::<u32>("label").expect_err("wrong type"),
            StratagemError::SlotType("label".to_owned())
        );
        assert_eq!(
            stratagem.key::<String>("labl").expect_err("typo"),
            StratagemError::UnknownSlot("labl".to_owned())
        );
    }

    #[test]
    fn slot_rc_shares_one_allocation_across_placements() {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let mut slots = Slots::new();
        let data = slots.add("data", vec![1_u8, 2, 3]);
        let stratagem = Stratagem::new("heavy", slots, {
            let seen = Rc::clone(&seen);
            move |context| {
                let first = context.slot_rc(&data)?;
                let second = context.slot_rc(&data)?;
                assert!(Rc::ptr_eq(&first, &second), "reads share, not copy");
                assert_eq!(first.as_slice(), [1, 2, 3]);
                seen.borrow_mut().push(Rc::as_ptr(&first) as usize);
                context.append(Leaf)
            }
        });
        let mut runtime = runtime();
        runtime
            .place(runtime.root(), stratagem.gem())
            .expect("placement succeeds");
        runtime
            .place(runtime.root(), stratagem.gem())
            .expect("placement succeeds");
        let seen = seen.borrow();
        assert_eq!(seen[0], seen[1], "every placement shares the declaration");
    }

    #[test]
    fn slot_rc_resolves_forks_too() {
        let mut slots = Slots::new();
        let data = slots.add("data", vec![1_u8]);
        let seen = Rc::new(RefCell::new(Vec::new()));
        let stratagem = Stratagem::new("forked-heavy", slots, {
            let seen = Rc::clone(&seen);
            let data = data.clone();
            move |context| {
                let value = context.slot_rc(&data)?;
                seen.borrow_mut().push(value.as_slice().to_vec());
                context.append(Leaf)
            }
        });
        let mut runtime = runtime();
        runtime
            .place(runtime.root(), stratagem.gem().fork(&data, vec![9_u8]))
            .expect("placement succeeds");
        assert_eq!(seen.borrow().as_slice(), [vec![9_u8]]);
    }

    #[test]
    fn slots_introspect_names_and_types() {
        let mut slots = Slots::new();
        slots.add("label", String::from("Save"));
        slots.add("count", 2_u32);
        assert_eq!(slots.len(), 2);
        let stratagem = Stratagem::new("introspect", slots, |context| context.append(Leaf));
        let info: Vec<_> = stratagem
            .slots()
            .map(|slot| (slot.name(), slot.type_name()))
            .collect();
        assert_eq!(info.len(), 2);
        assert_eq!(info[0].0, "label");
        assert!(info[0].1.ends_with("String"), "{}", info[0].1);
        assert_eq!(info[1], ("count", "u32"));
        assert!(stratagem.has_slot("label"));
        assert!(!stratagem.has_slot("labl"));
    }

    #[test]
    fn redeclaring_a_slot_replaces_the_default() {
        let mut slots = Slots::new();
        slots.add("label", String::from("first"));
        let label = slots.add("label", String::from("second"));
        assert_eq!(slots.len(), 1);
        let log = Rc::new(RefCell::new(Vec::new()));
        let stratagem = Stratagem::new("redeclared", slots, {
            let log = Rc::clone(&log);
            move |context| {
                let value = context.slot(&label)?;
                log.borrow_mut().push(value);
                context.append(Leaf)
            }
        });
        let mut runtime = runtime();
        runtime
            .place(runtime.root(), stratagem.gem())
            .expect("placement succeeds");
        assert_eq!(log.borrow().as_slice(), ["second"]);
    }

    #[test]
    fn outputs_carry_per_instance_signals() {
        let stratagem = Stratagem::new("signalled", Slots::new(), |context| {
            let root = context.append(Leaf)?;
            context.set_output(Signal::<()>::new());
            Ok(root)
        });
        let mut runtime = runtime();
        let first = runtime
            .place(runtime.root(), stratagem.gem())
            .expect("placement succeeds");
        let second = runtime
            .place(runtime.root(), stratagem.gem())
            .expect("placement succeeds");

        let first_hits = Rc::new(Cell::new(0_u32));
        let second_hits = Rc::new(Cell::new(0_u32));
        let _first_subscription = first
            .output::<Signal<()>>()
            .expect("recipe stored a signal")
            .subscribe({
                let hits = Rc::clone(&first_hits);
                move |()| hits.set(hits.get() + 1)
            });
        let _second_subscription = second
            .output::<Signal<()>>()
            .expect("recipe stored a signal")
            .subscribe({
                let hits = Rc::clone(&second_hits);
                move |()| hits.set(hits.get() + 1)
            });

        first.output::<Signal<()>>().unwrap().emit(&());
        assert_eq!(first_hits.get(), 1);
        assert_eq!(second_hits.get(), 0, "instances must not share signals");
        assert!(first.output::<u32>().is_none(), "output is typed");
    }

    #[test]
    fn nested_gems_expand_under_recipe_created_nodes() {
        let inner = Stratagem::new("inner", Slots::new(), |context| context.append(Leaf));
        let outer = Stratagem::new("outer", Slots::new(), move |context| {
            let row = context.append(Column::new())?;
            let placed = context.place_at(row, inner.gem())?;
            assert_eq!(context.runtime().parent(placed.root()), Some(row));
            Ok(row)
        });
        let mut runtime = runtime();
        let placed = runtime
            .place(runtime.root(), outer.gem())
            .expect("placement succeeds");
        let row = placed.root();
        let row_children = runtime.children(row).expect("row is live");
        assert_eq!(row_children.len(), 1);
    }

    #[test]
    fn recursive_expansion_is_bounded_and_depth_recovers() {
        let cell: Rc<RefCell<Option<Stratagem>>> = Rc::new(RefCell::new(None));
        let stratagem = Stratagem::new("cycle", Slots::new(), {
            let cell = Rc::clone(&cell);
            move |context| {
                let root = context.append(Leaf)?;
                if let Some(inner) = cell.borrow().as_ref() {
                    context.place_at(root, inner.gem())?;
                }
                Ok(root)
            }
        });
        *cell.borrow_mut() = Some(stratagem.clone());

        let mut runtime = runtime();
        let error = runtime
            .place(runtime.root(), stratagem.gem())
            .expect_err("a recipe cycle must be bounded");
        assert_eq!(error, StratagemError::ExpansionTooDeep);

        // The failed expansion must not leak depth: ordinary placement works.
        let simple = Stratagem::new("simple", Slots::new(), |context| context.append(Leaf));
        runtime
            .place(runtime.root(), simple.gem())
            .expect("depth recovered");
    }

    #[test]
    fn a_stale_parent_errors() {
        let stratagem = Stratagem::new("leaf", Slots::new(), |context| context.append(Leaf));
        let mut runtime = runtime();
        let stale = WidgetId::new(999, 0);
        let error = runtime
            .place(stale, stratagem.gem())
            .expect_err("stale parent must fail");
        assert_eq!(
            error,
            StratagemError::Runtime(UiRuntimeError::InvalidWidgetId)
        );
    }

    #[test]
    fn a_recipe_root_outside_the_parent_errors() {
        let stratagem = Stratagem::new("foreign-root", Slots::new(), |context| {
            context.append(Leaf)?;
            Ok(context.runtime().root())
        });
        let mut runtime = runtime();
        let error = runtime
            .place(runtime.root(), stratagem.gem())
            .expect_err("foreign root must fail");
        assert_eq!(
            error,
            StratagemError::Runtime(UiRuntimeError::InvalidWidgetId)
        );
    }

    #[test]
    fn property_slots_are_live_sources_read_at_expansion() {
        let property = Property::new(7_u32);
        let seen = Rc::new(RefCell::new(Vec::new()));
        let mut slots = Slots::new();
        let source = slots.add("source", property.clone());
        let stratagem = Stratagem::new("property", slots, {
            let seen = Rc::clone(&seen);
            move |context| {
                let source: Property<u32> = context.slot(&source)?;
                seen.borrow_mut().push(source.get());
                context.append(Leaf)
            }
        });
        let mut runtime = runtime();
        runtime
            .place(runtime.root(), stratagem.gem())
            .expect("placement succeeds");
        property.set(9);
        runtime
            .place(runtime.root(), stratagem.gem())
            .expect("placement succeeds");
        // Each expansion reads the property's current value. Following later
        // changes is the recipe's job: bind a widget property to the source
        // and keep the Binding alive (see the facade integration test).
        assert_eq!(seen.borrow().as_slice(), [7, 9]);
    }

    #[test]
    fn context_place_uses_the_placement_parent() {
        let inner = Stratagem::new("inner", Slots::new(), |context| context.append(Leaf));
        let outer = Stratagem::new("outer", Slots::new(), move |context| {
            let root = context.append(Column::new())?;
            let placed = context.place(inner.gem())?;
            // `place` targets the outer placement parent, not the new column.
            assert_eq!(
                context.runtime().parent(placed.root()),
                Some(context.parent())
            );
            Ok(root)
        });
        let mut runtime = runtime();
        runtime
            .place(runtime.root(), outer.gem())
            .expect("placement succeeds");
        let root_children = runtime.children(runtime.root()).expect("root is live");
        assert_eq!(root_children.len(), 2);
    }

    #[test]
    fn placement_registers_widget_properties() {
        let value = Property::new(1_u32);
        let stratagem = Stratagem::new("registered", Slots::new(), {
            let value = value.clone();
            move |context| {
                context.append(Registered {
                    value: value.clone(),
                })
            }
        });
        let mut runtime = runtime();
        runtime
            .place(runtime.root(), stratagem.gem())
            .expect("placement succeeds");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("initial paint succeeds");
        assert!(runtime.take_redraw_request());

        // Expansion appends through the ordinary path, so the placed widget's
        // registered property invalidates without an explicit watch or bind.
        value.set(2);
        assert!(runtime.take_redraw_request());
        assert!(!value.set(2));
        assert!(!runtime.take_redraw_request());
    }

    #[test]
    fn gem_names_the_stratagem() {
        let stratagem = Stratagem::new("named", Slots::new(), |context| context.append(Leaf));
        assert_eq!(stratagem.name(), "named");
        assert_eq!(stratagem.gem().stratagem_name(), "named");
    }

    #[test]
    fn gem_context_mount_and_node_scope_place_compose_cleanly() {
        let mut slots = Slots::new();
        let count = slots.add("count", 2_usize);
        let recipe = Stratagem::new("row-of-leaves", slots, {
            let count = count.clone();
            move |context| {
                let count = context.slot(&count)?;
                let mut row = context.mount(Row::new())?;
                row.add_class("from-recipe");
                for _ in 0..count {
                    row.add(Leaf);
                }
                let root = row.id();
                context.set_output(count);
                Ok(root)
            }
        });

        let mut placed_root = None;
        let mut placed_count = None;
        let runtime = UiRuntime::build(Column::new(), |root| {
            let placed = root
                .place(recipe.gem().fork(&count, 3))
                .expect("placement succeeds");
            placed_root = Some(placed.root());
            placed_count = placed.output::<usize>().copied();
        });

        let placed_root = placed_root.expect("placed_root set");
        assert_eq!(placed_count, Some(3));
        assert_eq!(
            runtime.children(runtime.root()).expect("root"),
            &[placed_root]
        );
        assert_eq!(runtime.children(placed_root).expect("placed").len(), 3);
    }
}
