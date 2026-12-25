use std::{any::Any, time::Duration};

use drawen_core::{Affine, Constraints, InputEvent, Point, PointerId, Rect, Size};
use drawen_render::PaintContext;
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityRole, DragEnd, DragEvent, DragPayload,
    DropEffect, DssStyle, EventContext, EventStatus, FlexParams, FocusStyle, LayoutContext,
    LayoutResult, PropertyRegistration, StyleTarget, UiEnvironment, Widget,
};

use crate::context::{AnimationCtx, DeferredAction, EventCtx, LayoutCtx, PaintCtx, constrain_size};

/// A safer, focused trait for authoring custom Drawen widgets.
///
/// Mount any implementation into a [`drawen_ui::UiRuntime`] with
/// [`Self::into_widget`] (or [`CustomWidgetHost::new`]). The host enforces
/// runtime invariants automatically:
///
/// - `as_any` / `as_any_mut` expose [`CustomWidgetHost<Self>`], so
///   [`custom_widget_as`] / [`custom_widget_mut_as`] (or
///   `runtime.widget_as::<CustomWidgetHost<MyWidget>>(id)`) reach `Self` cleanly
///   while preserving layout invalidation on mutation.
/// - [`Self::register`] is wired to `Widget::register_properties`, so declared
///   `Property<T>` fields watch themselves automatically.
/// - [`Self::layout`] output dimensions are sanitized and constrained against
///   the incoming [`Constraints`].
/// - [`Self::paint`] receives a single [`PaintCtx`] bundling the display list,
///   environment, active theme, resolved DSS style, and widget bounds.
/// - Pointer captures acquired through [`EventCtx::capture_pointer`] are
///   automatically released on `PointerCancel` if the widget leaves them open.
/// - Callbacks queued through [`AnimationCtx::defer`] run in
///   `Widget::deliver_deferred` at the frame boundary, never inside
///   `advance_animation`, and keep `is_animating()` true until drained.
pub trait CustomWidget: 'static {
    /// Measures this widget and positions its direct runtime-owned children.
    fn layout(&mut self, ctx: &mut LayoutCtx<'_, '_>, constraints: Constraints) -> LayoutResult;

    /// Declares this widget's bindable properties for automatic watching.
    fn register(&self, _props: &PropertyRegistration<'_>) {}

    /// Returns the DSS selector target for this widget.
    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("custom-widget")
    }

    /// Paints this widget using its active theme, resolved DSS style, and
    /// bounds.
    fn paint(&self, _ctx: &mut PaintCtx<'_, '_>) {}

    /// Paints overlays above this widget's children, inside the same clip.
    ///
    /// Receives the node's resolved DSS style in [`PaintCtx::style`].
    fn paint_above(&self, _ctx: &mut PaintCtx<'_, '_>) {}

    /// Paints content above the entire widget tree and floating overlays.
    ///
    /// Override [`Self::paints_floating`] to return `true` alongside this hook
    /// so the runtime registers this widget in its floating paint pass. Note
    /// that `Widget::paint_floating` has no styled runtime hook, so
    /// [`PaintCtx::style`] is `DssStyle::default()` during this pass.
    fn paint_floating(&self, _ctx: &mut PaintCtx<'_, '_>) {}

    /// Returns whether this widget records anything in [`Self::paint_floating`].
    fn paints_floating(&self) -> bool {
        false
    }

    /// Returns whether this widget's floating paint covers window-space
    /// `position`.
    fn hit_test_floating(&self, _position: Point) -> bool {
        false
    }

    /// Returns the caret area for input-method composition in local coordinates.
    fn ime_cursor_area(&self) -> Option<Rect> {
        None
    }

    /// Handles an input event during capture, target, or bubble propagation.
    fn event(&mut self, _ctx: &mut EventCtx<'_, '_>, _event: &InputEvent) -> EventStatus {
        EventStatus::Ignored
    }

    /// Advances time-driven animation state.
    ///
    /// Return `true` when paint output changed. Never emit application signals
    /// directly here — queue them with [`AnimationCtx::defer`] instead.
    fn animate(&mut self, _ctx: &mut AnimationCtx<'_, Self>) -> bool
    where
        Self: Sized,
    {
        false
    }

    /// Returns whether this widget currently needs animation frames.
    fn is_animating(&self) -> bool {
        false
    }

    /// Returns how long until the next discrete visual change, or `None` for
    /// continuous frame cadence.
    fn next_animation_change_in(&self) -> Option<Duration> {
        None
    }

    /// Returns whether animation updates stay within this widget's bounds.
    fn local_animation_damage(&self) -> bool {
        false
    }

    /// Returns whether this widget must keep advancing while hidden.
    fn advances_while_hidden(&self) -> bool {
        false
    }

    /// Returns group opacity applied to this widget's entire subtree.
    fn subtree_opacity(&self) -> f32 {
        1.0
    }

    /// Returns a visual transform applied to this widget's entire subtree.
    fn subtree_transform(&self, _bounds: Rect) -> Affine {
        Affine::IDENTITY
    }

    /// Returns whether this widget can receive keyboard focus.
    fn accepts_focus(&self) -> bool {
        false
    }

    /// Returns an optional focus-indicator override.
    fn focus_style(&self) -> Option<FocusStyle> {
        None
    }

    /// Returns whether this widget participates in pointer hit testing.
    fn participates_in_hit_test(&self) -> bool {
        true
    }

    /// Returns whether descendants are clipped to this widget's bounds.
    fn clips_children(&self) -> bool {
        false
    }

    /// Returns this widget's flex parameters for `Row` / `Column` parents.
    fn flex_params(&self) -> FlexParams {
        FlexParams::NONE
    }

    /// Called while an internal drag hovers over this widget.
    fn on_drag_over(&mut self, _event: &DragEvent) -> DropEffect {
        DropEffect::None
    }

    /// Called when an internal drag leaves this widget without dropping.
    fn on_drag_leave(&mut self, _payload: &DragPayload) {}

    /// Called when an accepted internal drag drops on this widget.
    fn on_drop(&mut self, _event: &DragEvent) -> bool {
        false
    }

    /// Called on the drag source after an internal drag finishes.
    fn on_drag_end(&mut self, _result: DragEnd) {}

    /// Closes a light-dismissible overlay owned by this widget, if any.
    fn dismiss_overlay(&mut self) -> bool {
        false
    }

    /// Scrolls this widget so `child_bounds` is visible in `container_bounds`.
    fn scroll_into_view(&mut self, _child_bounds: Rect, _container_bounds: Rect) -> bool {
        false
    }

    /// Describes this widget to assistive technologies.
    fn accessibility(&self) -> Accessibility {
        Accessibility::new(AccessibilityRole::GenericContainer)
    }

    /// Returns plain text displayed by this widget, if any.
    fn accessible_text(&self) -> Option<String> {
        None
    }

    /// Returns this widget's position in sequential tab traversal.
    fn tab_index(&self) -> Option<i32> {
        None
    }

    /// Performs an assistive-technology action on this widget.
    fn accessibility_action(&mut self, _action: &AccessibilityAction) -> bool {
        false
    }

    /// Describes virtual items this widget paints itself as semantic child nodes.
    fn accessibility_children(&self) -> Vec<Accessibility> {
        Vec::new()
    }

    /// Performs an assistive-technology action on a synthetic child returned by
    /// [`Self::accessibility_children`].
    fn accessibility_child_action(&mut self, _index: usize, _action: &AccessibilityAction) -> bool {
        false
    }

    /// Wraps this custom widget in [`CustomWidgetHost`] so it can be mounted
    /// in a [`drawen_ui::UiRuntime`].
    #[must_use]
    fn into_widget(self) -> CustomWidgetHost<Self>
    where
        Self: Sized,
    {
        CustomWidgetHost::new(self)
    }
}

/// Runtime adapter that mounts a [`CustomWidget`] as a [`Widget`] while
/// enforcing Drawen's layout, pointer-capture, and deferred-signal invariants.
pub struct CustomWidgetHost<W> {
    widget: W,
    size: Size,
    captured_pointers: Vec<PointerId>,
    deferred: Vec<DeferredAction<W>>,
}

impl<W> CustomWidgetHost<W>
where
    W: CustomWidget,
{
    /// Wraps `widget` in a host enforcing Drawen's runtime invariants.
    #[must_use]
    pub const fn new(widget: W) -> Self {
        Self {
            widget,
            size: Size::ZERO,
            captured_pointers: Vec::new(),
            deferred: Vec::new(),
        }
    }

    /// Returns a shared reference to the inner custom widget.
    #[must_use]
    pub const fn inner(&self) -> &W {
        &self.widget
    }

    /// Returns a mutable reference to the inner custom widget.
    pub fn inner_mut(&mut self) -> &mut W {
        &mut self.widget
    }

    /// Unwraps the host and returns the inner custom widget.
    #[must_use]
    pub fn into_inner(self) -> W {
        self.widget
    }

    /// Returns the last laid-out size recorded by the host.
    #[must_use]
    pub const fn size(&self) -> Size {
        self.size
    }

    /// Returns all pointer ids currently tracked as captured by this host.
    #[must_use]
    pub fn captured_pointers(&self) -> &[PointerId] {
        &self.captured_pointers
    }

    /// Returns the number of deferred animation callbacks waiting to flush.
    #[must_use]
    pub const fn pending_deferred(&self) -> usize {
        self.deferred.len()
    }
}

/// Returns a shared reference to the inner [`CustomWidget`] mounted at `node`.
#[must_use]
pub fn custom_widget_as<W: CustomWidget>(
    runtime: &drawen_ui::UiRuntime,
    node: drawen_core::WidgetId,
) -> Option<&W> {
    runtime
        .widget_as::<CustomWidgetHost<W>>(node)
        .map(CustomWidgetHost::inner)
}

/// Returns a mutable reference to the inner [`CustomWidget`] mounted at `node`,
/// invalidating layout just like [`drawen_ui::UiRuntime::widget_mut_as`].
pub fn custom_widget_mut_as<W: CustomWidget>(
    runtime: &mut drawen_ui::UiRuntime,
    node: drawen_core::WidgetId,
) -> Option<&mut W> {
    runtime
        .widget_mut_as::<CustomWidgetHost<W>>(node)
        .map(CustomWidgetHost::inner_mut)
}

impl<W> Widget for CustomWidgetHost<W>
where
    W: CustomWidget,
{
    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let mut ctx = LayoutCtx::new(context);
        let result = self.widget.layout(&mut ctx, constraints);
        let raw_size = result.size();
        let safe = constrain_size(constraints, raw_size.width(), raw_size.height());
        self.size = safe;
        if safe == raw_size {
            result
        } else {
            LayoutResult::with_children(safe, result.children().to_vec())
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn style_target(&self) -> StyleTarget {
        self.widget.style_target()
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.paint_styled(context, environment, bounds, &DssStyle::default());
    }

    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        let mut ctx = PaintCtx::new(context, environment, bounds, style);
        self.widget.paint(&mut ctx);
    }

    fn paint_floating(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
    ) {
        let default_style = DssStyle::default();
        let mut ctx = PaintCtx::new(context, environment, bounds, &default_style);
        self.widget.paint_floating(&mut ctx);
    }

    fn paints_floating(&self) -> bool {
        self.widget.paints_floating()
    }

    fn hit_test_floating(&self, position: Point) -> bool {
        self.widget.hit_test_floating(position)
    }

    fn paint_above_children(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
    ) {
        self.paint_above_children_styled(context, environment, bounds, &DssStyle::default());
    }

    fn paint_above_children_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        let mut ctx = PaintCtx::new(context, environment, bounds, style);
        self.widget.paint_above(&mut ctx);
    }

    fn ime_cursor_area(&self) -> Option<Rect> {
        self.widget.ime_cursor_area()
    }

    fn advance_animation(&mut self, delta: Duration, settle: bool) -> bool {
        let mut ctx = AnimationCtx::new(delta, settle, &mut self.deferred);
        self.widget.animate(&mut ctx)
    }

    fn is_animating(&self) -> bool {
        !self.deferred.is_empty() || self.widget.is_animating()
    }

    fn next_animation_change_in(&self) -> Option<Duration> {
        if self.deferred.is_empty() {
            self.widget.next_animation_change_in()
        } else {
            Some(Duration::ZERO)
        }
    }

    fn local_animation_damage(&self) -> bool {
        self.widget.local_animation_damage()
    }

    fn subtree_opacity(&self) -> f32 {
        let opacity = self.widget.subtree_opacity();
        if opacity.is_finite() {
            opacity.clamp(0.0, 1.0)
        } else {
            1.0
        }
    }

    fn subtree_transform(&self, bounds: Rect) -> Affine {
        let transform = self.widget.subtree_transform(bounds);
        if transform.is_finite() {
            transform
        } else {
            Affine::IDENTITY
        }
    }

    fn advances_while_hidden(&self) -> bool {
        !self.deferred.is_empty() || self.widget.advances_while_hidden()
    }

    fn deliver_deferred(&mut self) {
        if self.deferred.is_empty() {
            return;
        }
        let actions = std::mem::take(&mut self.deferred);
        for action in actions {
            action(&mut self.widget);
        }
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        let status = {
            let mut ctx = EventCtx::new(context, self.size, &mut self.captured_pointers);
            self.widget.event(&mut ctx, event)
        };
        // Safety net: the runtime always drops pointer capture on PointerUp and
        // PointerCancel; mirror that here so `captured_pointers()` never
        // retains a stale id if a widget forgets to call `release_pointer`.
        if let InputEvent::PointerUp(pointer) | InputEvent::PointerCancel(pointer) = event
            && let Some(pos) = self
                .captured_pointers
                .iter()
                .position(|id| *id == pointer.pointer_id)
        {
            self.captured_pointers.swap_remove(pos);
            context.release_pointer(pointer.pointer_id);
        }
        status
    }

    fn on_drag_over(&mut self, event: &DragEvent) -> DropEffect {
        self.widget.on_drag_over(event)
    }

    fn on_drag_leave(&mut self, payload: &DragPayload) {
        self.widget.on_drag_leave(payload);
    }

    fn on_drop(&mut self, event: &DragEvent) -> bool {
        self.widget.on_drop(event)
    }

    fn on_drag_end(&mut self, result: DragEnd) {
        self.widget.on_drag_end(result);
    }

    fn dismiss_overlay(&mut self) -> bool {
        self.widget.dismiss_overlay()
    }

    fn scroll_into_view(&mut self, child_bounds: Rect, container_bounds: Rect) -> bool {
        self.widget.scroll_into_view(child_bounds, container_bounds)
    }

    fn accepts_focus(&self) -> bool {
        self.widget.accepts_focus()
    }

    fn focus_style(&self) -> Option<FocusStyle> {
        self.widget.focus_style()
    }

    fn accessibility(&self) -> Accessibility {
        self.widget.accessibility()
    }

    fn accessible_text(&self) -> Option<String> {
        self.widget.accessible_text()
    }

    fn tab_index(&self) -> Option<i32> {
        self.widget.tab_index()
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        self.widget.accessibility_action(action)
    }

    fn accessibility_children(&self) -> Vec<Accessibility> {
        self.widget.accessibility_children()
    }

    fn accessibility_child_action(&mut self, index: usize, action: &AccessibilityAction) -> bool {
        self.widget.accessibility_child_action(index, action)
    }

    fn participates_in_hit_test(&self) -> bool {
        self.widget.participates_in_hit_test()
    }

    fn clips_children(&self) -> bool {
        self.widget.clips_children()
    }

    fn flex_params(&self) -> FlexParams {
        self.widget.flex_params()
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        self.widget.register(properties);
    }
}
