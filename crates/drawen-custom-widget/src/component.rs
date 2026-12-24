use std::{any::Any, marker::PhantomData};

use drawen_core::WidgetId;
use drawen_ui::{
    Binding, Gem, GemContext, PlacedGem, Property, Signal, SlotInfo, SlotKey, SlotRef, Slots,
    Stratagem, StratagemError, Subscription, UiRuntime, Widget,
};

use crate::widget::CustomWidget;

/// Owns reactive handles (`Binding`, `Subscription`, or any `'static` guard)
/// created while placing a [`Component`].
///
/// Storing bindings inside the placed component ensures a `Property` slot
/// stays live for as long as the caller keeps the [`PlacedComponent`] alive,
/// instead of silently disconnecting when the recipe closure returns.
#[derive(Default)]
pub struct BindingBag {
    handles: Vec<Box<dyn Any>>,
}

impl BindingBag {
    /// Creates an empty bag.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            handles: Vec::new(),
        }
    }

    /// Stores a [`Binding`] until this bag is dropped.
    pub fn push_binding(&mut self, binding: Binding) {
        self.handles.push(Box::new(binding));
    }

    /// Stores a [`Subscription`] until this bag is dropped.
    pub fn push_subscription(&mut self, subscription: Subscription) {
        self.handles.push(Box::new(subscription));
    }

    /// Stores any `'static` RAII guard until this bag is dropped.
    pub fn push<T: 'static>(&mut self, handle: T) {
        self.handles.push(Box::new(handle));
    }

    /// Returns how many handles are kept alive by this bag.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.handles.len()
    }

    /// Returns whether no handles are stored.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.handles.is_empty()
    }
}

struct ComponentOutput<Out> {
    value: Out,
    bindings: BindingBag,
}

/// Builder for a typed [`Component<Out>`] backed by a standard [`Stratagem`].
///
/// Declare slots with [`Self::slot`], capture the returned typed
/// [`SlotKey`]s, and call [`Self::build`] with a recipe over
/// [`ComponentScope`]. Every `bind`, `bind_layout`, and `subscribe` call made
/// through the scope is kept alive automatically in the placed component's
/// [`BindingBag`].
pub struct ComponentBuilder<Out> {
    name: String,
    slots: Slots,
    _marker: PhantomData<fn() -> Out>,
}

impl<Out: 'static> ComponentBuilder<Out> {
    /// Creates a new builder named `name`.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            slots: Slots::new(),
            _marker: PhantomData,
        }
    }

    /// Declares a slot and returns its compile-time-checked [`SlotKey`].
    pub fn slot<T: 'static>(&mut self, name: impl Into<String>, default: T) -> SlotKey<T> {
        self.slots.add(name, default)
    }

    /// Finalizes the declaration into a reusable [`Component<Out>`].
    #[must_use]
    pub fn build(
        self,
        recipe: impl Fn(&mut ComponentScope<'_, '_>) -> Result<(WidgetId, Out), StratagemError>
        + 'static,
    ) -> Component<Out> {
        let stratagem = Stratagem::new(self.name, self.slots, move |ctx| {
            let mut bindings = BindingBag::new();
            let mut scope = ComponentScope {
                ctx,
                bindings: &mut bindings,
            };
            let (root, value) = recipe(&mut scope)?;
            ctx.set_output(ComponentOutput { value, bindings });
            Ok(root)
        });
        Component {
            stratagem,
            _marker: PhantomData,
        }
    }
}

/// A typed, reusable [`Stratagem`] wrapper that guarantees an output of type
/// `Out` and keeps all recipe-created bindings alive with each placed instance.
pub struct Component<Out> {
    stratagem: Stratagem,
    _marker: PhantomData<fn() -> Out>,
}

impl<Out: 'static> Component<Out> {
    /// Returns the component's name.
    #[must_use]
    pub fn name(&self) -> &str {
        self.stratagem.name()
    }

    /// Iterates the declared slots for tooling and diagnostics.
    pub fn slots(&self) -> impl Iterator<Item = SlotInfo<'_>> {
        self.stratagem.slots()
    }

    /// Returns the underlying [`Stratagem`] for interoperability.
    #[must_use]
    pub const fn as_stratagem(&self) -> &Stratagem {
        &self.stratagem
    }

    /// Returns a fresh, un-forked [`ComponentGem<Out>`].
    #[must_use]
    pub fn gem(&self) -> ComponentGem<Out> {
        ComponentGem {
            gem: self.stratagem.gem(),
            _marker: PhantomData,
        }
    }

    /// Places an un-forked instance under `parent`.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`UiRuntime::place`].
    pub fn place(
        &self,
        runtime: &mut UiRuntime,
        parent: WidgetId,
    ) -> Result<PlacedComponent<Out>, StratagemError> {
        self.gem().place(runtime, parent)
    }
}

impl<Out> Clone for Component<Out> {
    fn clone(&self) -> Self {
        Self {
            stratagem: self.stratagem.clone(),
            _marker: PhantomData,
        }
    }
}

/// A cheap, forkable placement handle for a [`Component<Out>`].
pub struct ComponentGem<Out> {
    gem: Gem,
    _marker: PhantomData<fn() -> Out>,
}

impl<Out: 'static> ComponentGem<Out> {
    /// Overrides a declared slot for this instance.
    #[allow(clippy::needless_pass_by_value)]
    #[must_use]
    pub fn fork<T: 'static>(mut self, slot: impl SlotRef<T>, value: T) -> Self {
        self.gem = self.gem.fork(slot, value);
        self
    }

    /// Returns the underlying untyped [`Gem`].
    #[must_use]
    pub fn into_gem(self) -> Gem {
        self.gem
    }

    /// Expands this gem under `parent` and returns the typed
    /// [`PlacedComponent<Out>`].
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`UiRuntime::place`].
    pub fn place(
        self,
        runtime: &mut UiRuntime,
        parent: WidgetId,
    ) -> Result<PlacedComponent<Out>, StratagemError> {
        let placed = runtime.place(parent, self.gem)?;
        Ok(PlacedComponent {
            placed,
            _marker: PhantomData,
        })
    }
}

impl<Out> Clone for ComponentGem<Out> {
    fn clone(&self) -> Self {
        Self {
            gem: self.gem.clone(),
            _marker: PhantomData,
        }
    }
}

/// Recipe scope passed to [`ComponentBuilder::build`].
///
/// Wraps [`GemContext`] and automatically stores reactive handles created via
/// [`Self::bind`], [`Self::bind_layout`], [`Self::subscribe`], and
/// [`Self::keep`] in the placed component's [`BindingBag`].
pub struct ComponentScope<'a, 'b> {
    ctx: &'a mut GemContext<'b>,
    bindings: &'a mut BindingBag,
}

impl ComponentScope<'_, '_> {
    /// Returns the underlying [`UiRuntime`].
    pub fn runtime(&mut self) -> &mut UiRuntime {
        self.ctx.runtime()
    }

    /// Returns the placement parent node.
    #[must_use]
    pub fn parent(&self) -> WidgetId {
        self.ctx.parent()
    }

    /// Reads a slot value as an owned clone.
    ///
    /// # Errors
    ///
    /// Returns [`StratagemError::UnknownSlot`] or [`StratagemError::SlotType`].
    #[allow(clippy::needless_pass_by_value)]
    pub fn slot<T: Clone + 'static>(&self, key: impl SlotRef<T>) -> Result<T, StratagemError> {
        self.ctx.slot(key)
    }

    /// Reads a slot value as a shared `Rc<T>` without cloning.
    ///
    /// # Errors
    ///
    /// Returns [`StratagemError::UnknownSlot`] or [`StratagemError::SlotType`].
    #[allow(clippy::needless_pass_by_value)]
    pub fn slot_rc<T: 'static>(
        &self,
        key: impl SlotRef<T>,
    ) -> Result<std::rc::Rc<T>, StratagemError> {
        self.ctx.slot_rc(key)
    }

    /// Appends a raw [`Widget`] under the placement parent.
    ///
    /// # Errors
    ///
    /// Returns [`StratagemError::Runtime`] when the runtime rejects the append.
    pub fn append(&mut self, widget: impl Widget + 'static) -> Result<WidgetId, StratagemError> {
        self.ctx.append(widget)
    }

    /// Appends a raw [`Widget`] under `parent`.
    ///
    /// # Errors
    ///
    /// Returns [`StratagemError::Runtime`] when the runtime rejects the append.
    pub fn append_to(
        &mut self,
        parent: WidgetId,
        widget: impl Widget + 'static,
    ) -> Result<WidgetId, StratagemError> {
        self.ctx.append_to(parent, widget)
    }

    /// Mounts a [`CustomWidget`] under the placement parent via
    /// [`crate::CustomWidgetHost`].
    ///
    /// # Errors
    ///
    /// Returns [`StratagemError::Runtime`] when the runtime rejects the append.
    pub fn append_custom(
        &mut self,
        widget: impl CustomWidget,
    ) -> Result<WidgetId, StratagemError> {
        self.ctx.append(widget.into_widget())
    }

    /// Mounts a [`CustomWidget`] under `parent` via [`crate::CustomWidgetHost`].
    ///
    /// # Errors
    ///
    /// Returns [`StratagemError::Runtime`] when the runtime rejects the append.
    pub fn append_custom_to(
        &mut self,
        parent: WidgetId,
        widget: impl CustomWidget,
    ) -> Result<WidgetId, StratagemError> {
        self.ctx.append_to(parent, widget.into_widget())
    }

    /// Places a nested untyped [`Gem`] under the placement parent.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`UiRuntime::place`].
    pub fn place(&mut self, gem: impl Into<Gem>) -> Result<PlacedGem, StratagemError> {
        self.ctx.place(gem)
    }

    /// Places a nested untyped [`Gem`] under `parent`.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`UiRuntime::place`].
    pub fn place_at(
        &mut self,
        parent: WidgetId,
        gem: impl Into<Gem>,
    ) -> Result<PlacedGem, StratagemError> {
        self.ctx.place_at(parent, gem)
    }

    /// Places a nested typed [`ComponentGem<T>`] under `parent`, keeping its
    /// bindings alive inside this scope's [`BindingBag`].
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`UiRuntime::place`].
    pub fn place_component<T: Clone + 'static>(
        &mut self,
        parent: WidgetId,
        gem: ComponentGem<T>,
    ) -> Result<(WidgetId, T), StratagemError> {
        let placed = gem.place(self.ctx.runtime(), parent)?;
        let root = placed.root();
        let output = placed.output().clone();
        self.bindings.push(placed);
        Ok((root, output))
    }

    /// Creates a one-way paint binding and stores the [`Binding`] guard so it
    /// stays alive with the placed component.
    pub fn bind<T: Clone + PartialEq + 'static>(
        &mut self,
        target: &Property<T>,
        source: &Property<T>,
    ) {
        let binding = self.ctx.runtime().bind(target, source);
        self.bindings.push_binding(binding);
    }

    /// Creates a one-way layout binding and stores the [`Binding`] guard so it
    /// stays alive with the placed component.
    pub fn bind_layout<T: Clone + PartialEq + 'static>(
        &mut self,
        target: &Property<T>,
        source: &Property<T>,
    ) {
        let binding = self.ctx.runtime().bind_layout(target, source);
        self.bindings.push_binding(binding);
    }

    /// Subscribes to `signal` and stores the [`Subscription`] guard so it stays
    /// alive with the placed component.
    pub fn subscribe<T: 'static>(
        &mut self,
        signal: &Signal<T>,
        listener: impl FnMut(&T) + 'static,
    ) {
        let subscription = signal.subscribe(listener);
        self.bindings.push_subscription(subscription);
    }

    /// Keeps any `'static` guard alive with the placed component.
    pub fn keep<T: 'static>(&mut self, handle: T) {
        self.bindings.push(handle);
    }
}

/// A placed [`Component<Out>`] owning its typed output and [`BindingBag`].
///
/// Keep this value alive for as long as the component's internal bindings and
/// subscriptions should remain connected.
pub struct PlacedComponent<Out> {
    placed: PlacedGem,
    _marker: PhantomData<fn() -> Out>,
}

impl<Out: 'static> PlacedComponent<Out> {
    /// Returns the root widget id of the expanded subtree.
    #[must_use]
    pub const fn root(&self) -> WidgetId {
        self.placed.root()
    }

    /// Returns the typed output produced by the recipe.
    #[allow(clippy::missing_panics_doc)]
    #[must_use]
    pub fn output(&self) -> &Out {
        &self
            .placed
            .output::<ComponentOutput<Out>>()
            .expect("Component recipe always stores ComponentOutput")
            .value
    }

    /// Returns the [`BindingBag`] kept alive by this placed component.
    #[allow(clippy::missing_panics_doc)]
    #[must_use]
    pub fn bindings(&self) -> &BindingBag {
        &self
            .placed
            .output::<ComponentOutput<Out>>()
            .expect("Component recipe always stores ComponentOutput")
            .bindings
    }
}
