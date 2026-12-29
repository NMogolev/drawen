use std::{any::Any, rc::Rc, time::Duration};

use drawen_core::{Affine, Constraints, InputEvent, Point, Rect, WidgetId};
use drawen_render::PaintContext;

use crate::{
    Accessibility, AccessibilityAction, AccessibilityRole, AccessibilityState, DragEnd, DragEvent,
    DragPayload, DropEffect, DssStyle, EventContext, EventStatus, FlexParams, FocusStyle,
    LayoutContext, LayoutResult, Property, PropertyDamage, StyleTarget, UiEnvironment,
};

pub(crate) fn widget_id_to_target(id: WidgetId) -> u64 {
    (u64::from(id.generation()) << 32) | u64::from(id.index())
}

pub(crate) fn target_to_widget_id(target: u64) -> WidgetId {
    #[allow(clippy::cast_possible_truncation)]
    let index = target as u32;
    let generation = (target >> 32) as u32;
    WidgetId::new(index, generation)
}

/// Declares a widget's bindable properties for automatic watching.
///
/// The runtime hands this to [`Widget::register_properties`] once, when the
/// widget enters the tree. Registering a property installs a targeted damage
/// watch for the widget's [`WidgetId`], so every changed write to a registered
/// property produces localized paint or layout damage by itself — application
/// code can `set` a widget property without an explicit `watch` or `bind`, and
/// equal writes stay silent. Registration is idempotent and combines with later
/// `watch` and `bind` calls on the same property.
pub struct PropertyRegistration<'a> {
    damage: &'a Rc<PropertyDamage>,
    target: u64,
}

impl<'a> PropertyRegistration<'a> {
    pub(crate) fn new(damage: &'a Rc<PropertyDamage>, id: WidgetId) -> Self {
        Self {
            damage,
            target: widget_id_to_target(id),
        }
    }

    /// Declares a paint-only property: the widget reads it during paint or
    /// event handling, and a changed value never alters geometry.
    pub fn paint<T: Clone + PartialEq + 'static>(&self, property: &Property<T>) {
        property.watch_target(self.damage, self.target, false);
    }

    /// Declares a property the widget reads or reconciles during layout: a
    /// changed value invalidates layout and paint. Use this whenever the
    /// value affects size, position, or which children are laid out, or when
    /// the widget reconciles the property in its `layout` method.
    pub fn layout<T: Clone + PartialEq + 'static>(&self, property: &Property<T>) {
        property.watch_target(self.damage, self.target, true);
    }

    /// Returns the runtime damage handle for widget-owned invalidation.
    ///
    /// Widgets whose time-driven transitions change which children are laid
    /// out — an overlay exit completing, for example — store this clone and
    /// call [`PropertyDamage::mark_layout`] from [`Widget::advance_animation`].
    /// The runtime drains the mark at the frame boundary and re-lays out
    /// before recording, so the settled tree is what paints.
    #[must_use]
    pub fn damage(&self) -> Rc<PropertyDamage> {
        Rc::clone(self.damage)
    }
}

/// Low-level retained UI element trait consumed directly by [`crate::UiRuntime`].
///
/// A widget defines its own behavior. Its direct children are retained by
/// [`crate::UiRuntime`], and visible children can be measured through
/// [`LayoutContext`] during layout. Children omitted from the returned
/// [`LayoutResult`] remain retained but are excluded from painting, hit testing,
/// and focus traversal. This permits virtualized containers to measure only the
/// currently visible range.
///
/// # 1.0 API stability & `CustomWidget`
///
/// For application-defined custom widgets, prefer implementing
/// `drawen::custom_widget::CustomWidget` (mounted via `.into_widget()`): it
/// provides a compact, ergonomic surface that enforces layout sanitization,
/// balanced pointer-capture cleanup, property registration, and deferred
/// animation signal flushing automatically.
///
/// `Widget` is the lower-level engine trait used by built-in widgets,
/// wrappers, and `CustomWidgetHost`. Only [`Widget::layout`] is required; every
/// other hook has a safe default implementation. Throughout `1.x`, Drawen will
/// only add new capabilities to `Widget` as methods with default
/// implementations so existing `impl Widget` types remain source-compatible.
pub trait Widget: 'static {
    /// Lays out this widget and positions its direct runtime-owned children.
    fn layout(&mut self, context: &mut LayoutContext<'_>, constraints: Constraints)
    -> LayoutResult;

    /// Returns this widget as [`Any`] for wrapper-forwarding downcasts.
    ///
    /// Ordinary widgets mounted in [`crate::UiRuntime`] do **not** need to
    /// override this: [`crate::UiRuntime::widget_as`] automatically downcasts
    /// the concrete mounted type directly. Wrapper widgets such as
    /// [`crate::Styled`] and [`Box`] override it to forward downcasts to their
    /// inner widget; the default returns an empty dummy value because `Widget`
    /// is object-safe (`Self: ?Sized`).
    fn as_any(&self) -> &dyn Any {
        &()
    }

    /// Returns this widget as mutable [`Any`] for wrapper-forwarding downcasts.
    ///
    /// Ordinary widgets mounted in [`crate::UiRuntime`] do **not** need to
    /// override this; wrapper widgets override it to forward mutable downcasts
    /// to their inner widget. Prefer [`crate::UiRuntime::widget_mut_as`],
    /// which downcasts concrete mounted types directly and invalidates the
    /// retained layout.
    fn as_any_mut(&mut self) -> &mut dyn Any {
        &mut [] as &mut [(); 0]
    }

    /// Returns the style metadata used to resolve this node's DSS cascade.
    ///
    /// Widgets normally return a [`StyleTarget`] with their type name. The
    /// runtime adds interaction states it owns, such as `:hover` and `:focus`,
    /// before resolving the sheet. Wrap a widget in [`crate::Styled`] when an
    /// application needs to assign an id or classes.
    fn style_target(&self) -> StyleTarget {
        StyleTarget::empty()
    }

    /// Records this widget's own paint operations within its runtime-owned `bounds`.
    ///
    /// The runtime paints descendants after this method returns.
    fn paint(&self, _context: &mut PaintContext<'_>, _environment: &UiEnvironment, _bounds: Rect) {}

    /// Records paint operations that must appear above every normal tree node.
    ///
    /// The runtime calls this after the tree and floating overlay subtrees are
    /// painted, so content can extend beyond `bounds` without being clipped or
    /// covered by later siblings. Tooltips use this hook for their bubble; the
    /// painted region stays outside focus traversal and, unless the widget opts
    /// in through [`Widget::hit_test_floating`], outside hit testing.
    fn paint_floating(
        &self,
        _context: &mut PaintContext<'_>,
        _environment: &UiEnvironment,
        _bounds: Rect,
    ) {
    }

    /// Returns whether this widget records anything in [`Widget::paint_floating`].
    ///
    /// The runtime keeps a registry of widgets that answer `true` so it can call
    /// the floating hook without visiting every node in the tree each frame.
    /// Override this alongside `paint_floating`; the default `false` matches the
    /// no-op hook.
    fn paints_floating(&self) -> bool {
        false
    }

    /// Returns whether this widget's floating paint covers `position`.
    ///
    /// `position` is in window coordinates. The runtime consults this hook for
    /// widgets that paint floating, topmost first, before overlay and tree hit
    /// testing, so a viewport-anchored surface such as a toast card can receive
    /// pointer input even though its node is zero-sized. The default `false`
    /// keeps floating paint decorative and outside hit testing, like a tooltip
    /// bubble.
    fn hit_test_floating(&self, _position: Point) -> bool {
        false
    }

    /// Records paint operations above this node's children, within its clip.
    ///
    /// The runtime calls this after the node's descendants are painted and
    /// inside the same clip (and group opacity) they use, so an indicator such
    /// as a scrollbar sits above the content but below later siblings, floating
    /// overlays, and the focus ring. Unlike [`Widget::paint_floating`] the
    /// painted region stays inside `bounds` and the node's normal hit testing.
    fn paint_above_children(
        &self,
        _context: &mut PaintContext<'_>,
        _environment: &UiEnvironment,
        _bounds: Rect,
    ) {
    }

    /// Records paint operations above this node's children using the style
    /// resolved for this node.
    ///
    /// The default forwards to [`Widget::paint_above_children`], so existing
    /// widgets stay source-compatible. Styled widgets and wrappers override
    /// this hook when the above-children pass needs the resolved DSS style.
    fn paint_above_children_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        let _ = style;
        self.paint_above_children(context, environment, bounds);
    }

    /// Records paint operations using the style resolved for this node.
    ///
    /// The default forwards to [`Widget::paint`] for widgets that only use the
    /// semantic theme. Styled standard widgets override this method so a single
    /// node can consume its resolved `background`, `border`, `padding`,
    /// `border-radius`, and other typed values.
    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        let _ = style;
        self.paint(context, environment, bounds);
    }

    /// Advances widget-owned, time-driven content by `delta`.
    ///
    /// The runtime calls this before painting every frame. Widgets that play
    /// media, drive procedural effects, or otherwise change visually with time
    /// should update their state here and return whether paint output changed.
    /// `settle` is `true` when the host requested an immediate jump to the
    /// final state, such as when animations are disabled.
    ///
    /// Returning `true` invalidates the retained display list so the next
    /// paint reflects the new state. This method must not emit application
    /// signals; report user-driven changes from [`Widget::handle_event`].
    fn advance_animation(&mut self, _delta: Duration, _settle: bool) -> bool {
        false
    }

    /// Returns whether this widget needs continuous animation frames.
    ///
    /// Platform adapters use this through [`crate::UiRuntime::next_frame_in`]
    /// to schedule the next paint while media is playing.
    fn is_animating(&self) -> bool {
        false
    }

    /// Returns how long until this widget's animation next changes pixels.
    ///
    /// `None` (the default) means the widget animates continuously and needs
    /// the standard frame cadence. A widget whose animation changes only at
    /// discrete moments — a blinking caret, a pending debounce — returns the
    /// wait until its next change so [`crate::UiRuntime::next_frame_in`]
    /// schedules one frame then instead of a full frame loop. The wait is
    /// measured from the state [`Widget::advance_animation`] last left behind,
    /// and the runtime shortens it when another animation needs frames sooner.
    /// Only meaningful while [`Widget::is_animating`] is `true`.
    fn next_animation_change_in(&self) -> Option<Duration> {
        None
    }

    /// Returns whether animation changes stay inside this widget's bounds.
    ///
    /// When `true`, the runtime damages only the node's bounds plus the
    /// standard effect margin after [`Widget::advance_animation`] reports a
    /// change, so the backend can repaint a small region instead of the whole
    /// window. Keep the default `false` when the widget paints through
    /// [`Widget::paint_floating`], draws shadows or glows larger than the
    /// margin, or otherwise cannot bound its animated output; the runtime then
    /// falls back to full-frame damage, which is always correct.
    fn local_animation_damage(&self) -> bool {
        false
    }

    /// Returns the opacity the runtime applies to this widget's whole subtree.
    ///
    /// Values below 1 fade the widget and every descendant together — the
    /// enter and exit transition of floating surfaces. The default is fully
    /// opaque. This is a visual effect only: layout, hit testing, and focus
    /// keep using the unmodified bounds.
    fn subtree_opacity(&self) -> f32 {
        1.0
    }

    /// Returns the transform the runtime applies to this widget's whole subtree.
    ///
    /// `bounds` is the widget's laid-out rectangle, so effects such as a
    /// pressed scale can pivot on the widget center. The default is the
    /// identity. This is a visual effect only: layout, hit testing, and focus
    /// keep using the unmodified bounds.
    fn subtree_transform(&self, _bounds: Rect) -> Affine {
        Affine::IDENTITY
    }

    /// Returns whether this widget must keep advancing while it is not visible.
    ///
    /// The runtime freezes purely visual animations when the window cannot be
    /// presented or when the widget contributes no pixels: scrolled offscreen,
    /// clipped away by a scrolling ancestor, inside a collapsed subtree, or
    /// covered by a modal scrim.
    /// Media widgets return `true` so their audio clocks and session updates keep
    /// running, and stateful widgets such as toast queues return `true` so their
    /// lifetimes keep elapsing. A widget that only changes pixels should leave
    /// the default `false` and resume from the same state when it becomes
    /// visible again.
    fn advances_while_hidden(&self) -> bool {
        false
    }

    /// Delivers work queued by [`Widget::advance_animation`], such as deferred
    /// application signals.
    ///
    /// `advance_animation` must not emit application signals, so widgets that
    /// need to report time-driven changes (a debounced search query, a timer
    /// expiry) queue them there and flush them here. The runtime calls this at
    /// frame boundaries — at paint entry before advancing animations or
    /// recording the display list, and after [`crate::UiRuntime::tick`] and
    /// [`crate::UiRuntime::settle_animations`] advance — never while a display
    /// list is being recorded. Emitting application signals is safe here.
    ///
    /// A widget with pending delivery must keep [`Widget::is_animating`] true
    /// until the delivery flushes so the runtime keeps visiting it, and should
    /// return `true` from [`Widget::advances_while_hidden`] when the queue must
    /// drain while the window is hidden.
    fn deliver_deferred(&mut self) {}

    /// Returns the caret area for input-method composition, in local coordinates.
    ///
    /// Editable widgets return the caret rectangle so platform adapters can
    /// position the IME candidate window next to the insertion point. The
    /// runtime translates the rectangle to window coordinates for the focused
    /// widget; `None` leaves the candidate window at its previous position.
    fn ime_cursor_area(&self) -> Option<Rect> {
        None
    }

    /// Handles an input event during capture, target, or bubble propagation.
    fn handle_event(
        &mut self,
        _context: &mut EventContext<'_>,
        _event: &InputEvent,
    ) -> EventStatus {
        EventStatus::Ignored
    }

    /// Called while an active internal drag hovers over this widget.
    ///
    /// Return [`DropEffect::None`] to reject the payload, or another effect to
    /// accept it and receive [`Widget::on_drop`] when the pointer is released.
    fn on_drag_over(&mut self, _event: &DragEvent) -> DropEffect {
        DropEffect::None
    }

    /// Called when an active internal drag leaves this widget without dropping.
    fn on_drag_leave(&mut self, _payload: &DragPayload) {}

    /// Called when an accepted internal drag is released over this widget.
    ///
    /// Return `true` when the drop changed state and the runtime should
    /// invalidate layout and paint.
    fn on_drop(&mut self, _event: &DragEvent) -> bool {
        false
    }

    /// Called on the drag source widget after an internal drag finishes.
    fn on_drag_end(&mut self, _result: DragEnd) {}

    /// Closes a light-dismissible overlay owned by this widget.
    ///
    /// The runtime calls this when a primary click lands outside the overlay
    /// subtree and its anchor, or when Escape is pressed. Return `true` when
    /// the widget changed state and the runtime should rebuild layout and
    /// paint output.
    fn dismiss_overlay(&mut self) -> bool {
        false
    }

    /// Scrolls this container so `child_bounds` is visible inside `container_bounds`.
    ///
    /// Both rectangles are in window coordinates. `UiRuntime::ensure_visible`
    /// walks ancestors bottom-up and calls this hook on each one. Return `true`
    /// if the scroll position changed.
    fn scroll_into_view(&mut self, _child_bounds: Rect, _container_bounds: Rect) -> bool {
        false
    }

    /// Returns whether this widget may receive keyboard focus.
    fn accepts_focus(&self) -> bool {
        false
    }

    /// Returns the focus indicator this widget wants instead of the theme's.
    ///
    /// `None` leaves the choice to the DSS cascade and the theme. Widgets that
    /// paint their own focus state — a row cursor, a tinted input border —
    /// return `Some(FocusStyle::None)` so the runtime does not add a second
    /// indicator on top. An explicit DSS `focus-style` or
    /// [`crate::UiRuntime::set_focus_style`] still overrides this opinion.
    fn focus_style(&self) -> Option<FocusStyle> {
        None
    }

    /// Describes this widget to assistive technologies.
    ///
    /// The runtime adds focus state and absolute bounds. Widgets should report
    /// their role, accessible name, value, and interaction states. Returning
    /// the default [`AccessibilityRole::GenericContainer`] keeps the node in
    /// the tree as a structural container.
    fn accessibility(&self) -> Accessibility {
        Accessibility::new(AccessibilityRole::GenericContainer)
    }

    /// Returns this widget's semantic state bits (`DISABLED`, `CHECKED`,
    /// `MIXED`, `SELECTED`) without allocating a full [`Accessibility`] node.
    ///
    /// The runtime queries this during DSS style resolution only when the
    /// active stylesheet references `:disabled`, `:checked`, or `:selected`.
    /// The default delegates to `self.accessibility().states`.
    fn accessibility_states(&self) -> AccessibilityState {
        self.accessibility().states
    }

    /// Returns the plain text this widget displays, if any.
    ///
    /// The runtime names an unlabeled focusable control from its label
    /// children: a button whose label is a `Text` child takes that text as
    /// its accessible name. Widgets without displayed text return `None`.
    fn accessible_text(&self) -> Option<String> {
        None
    }

    /// Returns this widget's position in the sequential tab order.
    ///
    /// Positive values are visited before zero or unspecified values. A
    /// negative index removes the widget from Tab traversal while leaving it
    /// available to [`crate::UiRuntime::focus_widget`].
    fn tab_index(&self) -> Option<i32> {
        None
    }

    /// Performs an action requested by an assistive technology.
    ///
    /// The runtime validates focus requests itself. Returning `true` means the
    /// widget handled the action and the runtime should invalidate its layout
    /// and paint output.
    fn accessibility_action(&mut self, _action: &AccessibilityAction) -> bool {
        false
    }

    /// Describes items this widget paints itself as semantic child nodes.
    ///
    /// Data-driven surfaces (menus, virtual lists, tab bars, trees) keep their
    /// items as plain data instead of child widgets. Returning one
    /// [`Accessibility`] per visible item exposes those items to assistive
    /// technologies without materializing widgets. Use
    /// [`Accessibility::with_bounds`] for widget-local item bounds; children
    /// never join the tab order — the owning widget keeps keyboard focus.
    /// Actions on a child route to [`Self::accessibility_child_action`].
    fn accessibility_children(&self) -> Vec<Accessibility> {
        Vec::new()
    }

    /// Performs an action on a synthetic child from [`Self::accessibility_children`].
    ///
    /// `index` is the child's position in the most recent
    /// `accessibility_children` snapshot; implementations must bounds-check it
    /// because the data may have changed since the snapshot. Returning `true`
    /// invalidates layout and paint like [`Self::accessibility_action`].
    fn accessibility_child_action(&mut self, _index: usize, _action: &AccessibilityAction) -> bool {
        false
    }

    /// Returns whether this widget itself may be selected as a pointer hit-test target.
    ///
    /// Decorative widgets should return `false` so an interactive ancestor can
    /// receive pointer input while still owning the decoration as a child.
    fn participates_in_hit_test(&self) -> bool {
        true
    }

    /// Returns whether the runtime clips all descendant painting to this widget's bounds.
    fn clips_children(&self) -> bool {
        false
    }

    /// Returns this widget's flex parameters for a [`crate::Row`] or
    /// [`crate::Column`] parent.
    ///
    /// The default [`FlexParams::NONE`] keeps the child's natural size, so a
    /// container of ordinary widgets lays out exactly as before. Wrap a child in
    /// a flex wrapper (or override this) to declare grow/shrink/basis. The parent
    /// reads it through [`crate::LayoutContext::child_flex`].
    fn flex_params(&self) -> FlexParams {
        FlexParams::NONE
    }

    /// Declares this widget's bindable properties for automatic watching.
    ///
    /// The runtime calls this once when the widget enters the tree — through
    /// `append_child`, gem placement, or an overlay mount. Register every
    /// property a public accessor exposes: [`PropertyRegistration::paint`]
    /// when a changed value only alters appearance, and
    /// [`PropertyRegistration::layout`] when the widget reads or reconciles
    /// the value during [`Widget::layout`]. Registered properties invalidate
    /// by themselves on every changed write, so a direct `set` on a mounted
    /// widget's property wakes redraws without an explicit `watch` or `bind`;
    /// equal writes stay silent. Application state no widget declares stays
    /// explicit: watch it with [`crate::UiRuntime::watch`] or bind it into a
    /// widget property. The default registers nothing.
    fn register_properties(&self, _properties: &PropertyRegistration<'_>) {}
}

impl<W> Widget for Box<W>
where
    W: Widget + ?Sized,
{
    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        (**self).layout(context, constraints)
    }

    fn as_any(&self) -> &dyn Any {
        (**self).as_any()
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        (**self).as_any_mut()
    }

    fn style_target(&self) -> StyleTarget {
        (**self).style_target()
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        (**self).paint(context, environment, bounds);
    }

    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        (**self).paint_styled(context, environment, bounds, style);
    }

    fn paint_floating(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
    ) {
        (**self).paint_floating(context, environment, bounds);
    }

    fn paints_floating(&self) -> bool {
        (**self).paints_floating()
    }

    fn hit_test_floating(&self, position: Point) -> bool {
        (**self).hit_test_floating(position)
    }

    fn paint_above_children(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
    ) {
        (**self).paint_above_children(context, environment, bounds);
    }

    fn paint_above_children_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        (**self).paint_above_children_styled(context, environment, bounds, style);
    }

    fn advance_animation(&mut self, delta: Duration, settle: bool) -> bool {
        (**self).advance_animation(delta, settle)
    }

    fn is_animating(&self) -> bool {
        (**self).is_animating()
    }

    fn next_animation_change_in(&self) -> Option<Duration> {
        (**self).next_animation_change_in()
    }

    fn local_animation_damage(&self) -> bool {
        (**self).local_animation_damage()
    }

    fn subtree_opacity(&self) -> f32 {
        (**self).subtree_opacity()
    }

    fn subtree_transform(&self, bounds: Rect) -> Affine {
        (**self).subtree_transform(bounds)
    }

    fn advances_while_hidden(&self) -> bool {
        (**self).advances_while_hidden()
    }

    fn deliver_deferred(&mut self) {
        (**self).deliver_deferred();
    }

    fn ime_cursor_area(&self) -> Option<Rect> {
        (**self).ime_cursor_area()
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        (**self).handle_event(context, event)
    }

    fn on_drag_over(&mut self, event: &DragEvent) -> DropEffect {
        (**self).on_drag_over(event)
    }

    fn on_drag_leave(&mut self, payload: &DragPayload) {
        (**self).on_drag_leave(payload);
    }

    fn on_drop(&mut self, event: &DragEvent) -> bool {
        (**self).on_drop(event)
    }

    fn on_drag_end(&mut self, result: DragEnd) {
        (**self).on_drag_end(result);
    }

    fn dismiss_overlay(&mut self) -> bool {
        (**self).dismiss_overlay()
    }

    fn scroll_into_view(&mut self, child_bounds: Rect, container_bounds: Rect) -> bool {
        (**self).scroll_into_view(child_bounds, container_bounds)
    }

    fn accepts_focus(&self) -> bool {
        (**self).accepts_focus()
    }

    fn focus_style(&self) -> Option<FocusStyle> {
        (**self).focus_style()
    }

    fn accessibility(&self) -> Accessibility {
        (**self).accessibility()
    }

    fn accessibility_states(&self) -> AccessibilityState {
        (**self).accessibility_states()
    }

    fn accessible_text(&self) -> Option<String> {
        (**self).accessible_text()
    }

    fn tab_index(&self) -> Option<i32> {
        (**self).tab_index()
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        (**self).accessibility_action(action)
    }

    fn accessibility_children(&self) -> Vec<Accessibility> {
        (**self).accessibility_children()
    }

    fn accessibility_child_action(&mut self, index: usize, action: &AccessibilityAction) -> bool {
        (**self).accessibility_child_action(index, action)
    }

    fn participates_in_hit_test(&self) -> bool {
        (**self).participates_in_hit_test()
    }

    fn clips_children(&self) -> bool {
        (**self).clips_children()
    }

    fn flex_params(&self) -> FlexParams {
        (**self).flex_params()
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        (**self).register_properties(properties);
    }
}
