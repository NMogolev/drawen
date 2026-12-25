use std::{sync::Arc, time::Duration};

use drawen_core::{
    Color, Constraints, CornerRadii, CursorIcon, Insets, Point, PointerId, Rect, Size, WidgetId,
};
use drawen_render::{PaintContext, PaintTransition};
use drawen_ui::{
    ChildLayout, DragPayload, DragPreview, DssStyle, EventContext, EventPhase, LayoutContext,
    LayoutResult, Theme, UiEnvironment, UiRuntimeError, WindowCommand,
};

/// Sanitizes `width` and `height` so non-finite or negative values clamp to
/// `0.0`, preventing panics inside [`Size::new`].
#[must_use]
pub fn safe_size(width: f32, height: f32) -> Size {
    let w = if width.is_finite() && width > 0.0 {
        width
    } else {
        0.0
    };
    let h = if height.is_finite() && height > 0.0 {
        height
    } else {
        0.0
    };
    Size::new(w, h).unwrap_or(Size::ZERO)
}

/// Sanitizes `width` and `height` and constrains them to `constraints`.
#[must_use]
pub fn constrain_size(constraints: Constraints, width: f32, height: f32) -> Size {
    constraints.constrain(safe_size(width, height))
}

/// Curated layout context passed to [`crate::CustomWidget::layout`].
pub struct LayoutCtx<'a, 'b> {
    inner: &'a mut LayoutContext<'b>,
}

impl<'a, 'b> LayoutCtx<'a, 'b> {
    pub(crate) const fn new(inner: &'a mut LayoutContext<'b>) -> Self {
        Self { inner }
    }

    /// Returns the active runtime environment (theme, DPI, locale, shaper).
    #[must_use]
    pub fn environment(&self) -> &UiEnvironment {
        self.inner.environment()
    }

    /// Returns the active theme.
    #[must_use]
    pub fn theme(&self) -> &dyn Theme {
        self.inner.environment().theme()
    }

    /// Returns the resolved DSS style for this widget node.
    #[must_use]
    pub fn style(&self) -> Arc<DssStyle> {
        self.inner.style()
    }

    /// Returns the number of direct runtime-owned children.
    #[must_use]
    pub fn child_count(&self) -> usize {
        self.inner.child_count()
    }

    /// Measures direct child `index` with `constraints`.
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError`] when `index` is out of range or layout fails.
    pub fn layout_child(
        &mut self,
        index: usize,
        constraints: Constraints,
    ) -> Result<(WidgetId, LayoutResult), UiRuntimeError> {
        self.inner.layout_child(index, constraints)
    }

    /// Lays out a single optional child inset by `padding` (DSS `padding`
    /// overrides `fallback_padding`), constraining the resulting box to
    /// `constraints`.
    pub fn single_child(
        &mut self,
        constraints: Constraints,
        fallback_padding: Insets,
    ) -> LayoutResult {
        let padding = self.style().padding.unwrap_or(fallback_padding);
        let max = constraints.max();
        let child_max = safe_size(
            max.width() - padding.horizontal(),
            max.height() - padding.vertical(),
        );
        let mut children = Vec::new();
        let content_size = if self.inner.child_count() > 0
            && let Ok((id, child)) = self.inner.layout_child(0, Constraints::loose(child_max))
        {
            children.push(ChildLayout::new(id, Point::new(padding.left, padding.top)));
            child.size()
        } else {
            Size::ZERO
        };
        LayoutResult::with_children(
            constrain_size(
                constraints,
                content_size.width() + padding.horizontal(),
                content_size.height() + padding.vertical(),
            ),
            children,
        )
    }

    /// Exposes the underlying [`LayoutContext`] for advanced container logic.
    pub fn raw(&mut self) -> &mut LayoutContext<'b> {
        self.inner
    }
}

/// Curated paint context passed to [`crate::CustomWidget::paint`] and
/// [`crate::CustomWidget::paint_above`].
///
/// Bundles the display-list recorder, environment, active theme, resolved DSS
/// style, and widget bounds so custom widgets automatically participate in
/// theming and DSS without juggling four separate arguments.
pub struct PaintCtx<'a, 'b> {
    paint: &'a mut PaintContext<'b>,
    environment: &'a UiEnvironment,
    bounds: Rect,
    style: &'a DssStyle,
}

impl<'a, 'b> PaintCtx<'a, 'b> {
    pub(crate) const fn new(
        paint: &'a mut PaintContext<'b>,
        environment: &'a UiEnvironment,
        bounds: Rect,
        style: &'a DssStyle,
    ) -> Self {
        Self {
            paint,
            environment,
            bounds,
            style,
        }
    }

    /// Returns the display-list recorder.
    pub fn paint(&mut self) -> &mut PaintContext<'b> {
        self.paint
    }

    /// Returns the runtime environment.
    #[must_use]
    pub const fn environment(&self) -> &UiEnvironment {
        self.environment
    }

    /// Returns the active theme.
    #[must_use]
    pub fn theme(&self) -> &dyn Theme {
        self.environment.theme()
    }

    /// Returns the DSS style for this paint pass.
    ///
    /// [`crate::CustomWidget::paint`] and [`crate::CustomWidget::paint_above`]
    /// receive the node's resolved DSS style.
    /// [`crate::CustomWidget::paint_floating`] has no styled runtime hook and
    /// therefore receives `DssStyle::default()`.
    #[must_use]
    pub const fn style(&self) -> &DssStyle {
        self.style
    }

    /// Returns this widget's laid-out rectangle in parent/paint coordinates.
    #[must_use]
    pub const fn bounds(&self) -> Rect {
        self.bounds
    }

    /// Returns this widget's laid-out size.
    #[must_use]
    pub const fn size(&self) -> Size {
        self.bounds.size
    }

    /// Returns the active hover/press/focus color transition helper.
    #[must_use]
    pub fn transition(&self) -> PaintTransition {
        self.paint.transition()
    }

    /// Returns `bounds` inset by DSS `padding` or `fallback_padding`.
    #[must_use]
    pub fn content_rect(&self, fallback_padding: Insets) -> Rect {
        let padding = self.style.padding.unwrap_or(fallback_padding);
        let size = safe_size(
            self.bounds.size.width() - padding.horizontal(),
            self.bounds.size.height() - padding.vertical(),
        );
        Rect::new(
            Point::new(
                self.bounds.origin.x + padding.left,
                self.bounds.origin.y + padding.top,
            ),
            size,
        )
    }

    /// Paints the node's background and border using DSS style overrides with
    /// optional fallbacks.
    pub fn fill_surface(&mut self, fallback_background: Option<Color>, fallback_radius: f32) {
        let radius = self
            .style
            .corner_radius
            .unwrap_or_else(|| CornerRadii::all(fallback_radius.max(0.0)));
        if let Some(background) = self.style.background.or(fallback_background) {
            if radius == CornerRadii::ZERO {
                self.paint.fill_rect(self.bounds, background);
            } else {
                self.paint
                    .fill_rounded_rect(self.bounds, radius, background);
            }
        }
        if let Some(border) = self.style.border {
            if radius == CornerRadii::ZERO {
                self.paint
                    .stroke_rect(self.bounds, border.width, border.color);
            } else {
                self.paint
                    .stroke_rounded_rect(self.bounds, radius, border.width, border.color);
            }
        }
    }

    /// Clips commands recorded inside `f` to `rect`.
    pub fn with_clip(&mut self, rect: Rect, f: impl FnOnce(&mut PaintContext<'_>)) {
        self.paint.with_clip(rect, f);
    }
}

/// Curated event context passed to [`crate::CustomWidget::event`].
///
/// Tracks pointers captured during the handler so
/// [`crate::CustomWidgetHost`] can automatically release orphaned captures if a
/// `PointerCancel` arrives and the widget forgot to release them.
pub struct EventCtx<'a, 'b> {
    inner: &'a mut EventContext<'b>,
    size: Size,
    captures: &'a mut Vec<PointerId>,
}

impl<'a, 'b> EventCtx<'a, 'b> {
    pub(crate) const fn new(
        inner: &'a mut EventContext<'b>,
        size: Size,
        captures: &'a mut Vec<PointerId>,
    ) -> Self {
        Self {
            inner,
            size,
            captures,
        }
    }

    /// Returns the current propagation phase.
    #[must_use]
    pub const fn phase(&self) -> EventPhase {
        self.inner.phase()
    }

    /// Returns whether this widget is the direct target of the event.
    #[must_use]
    pub fn is_target(&self) -> bool {
        self.inner.phase() == EventPhase::Target
    }

    /// Returns the widget that originally received the event.
    #[must_use]
    pub const fn target(&self) -> WidgetId {
        self.inner.target()
    }

    /// Returns the widget whose handler is currently running.
    #[must_use]
    pub const fn current_target(&self) -> WidgetId {
        self.inner.current_target()
    }

    /// Returns the widget's last laid-out size.
    #[must_use]
    pub const fn size(&self) -> Size {
        self.size
    }

    /// Returns whether local coordinate `point` lies inside the widget's size.
    #[must_use]
    pub fn contains(&self, point: Point) -> bool {
        self.size.contains(point)
    }

    /// Stops propagation to subsequent widgets.
    pub fn stop_propagation(&mut self) {
        self.inner.stop_propagation();
    }

    /// Captures `pointer_id` and records it for automatic cleanup on cancel.
    pub fn capture_pointer(&mut self, pointer_id: PointerId) {
        if !self.captures.contains(&pointer_id) {
            self.captures.push(pointer_id);
        }
        self.inner.capture_pointer(pointer_id);
    }

    /// Releases `pointer_id` and removes it from the tracked capture list.
    pub fn release_pointer(&mut self, pointer_id: PointerId) {
        self.captures.retain(|id| *id != pointer_id);
        self.inner.release_pointer(pointer_id);
    }

    /// Returns all pointer ids currently tracked as captured by this host.
    #[must_use]
    pub fn captured_pointers(&self) -> &[PointerId] {
        self.captures
    }

    /// Requests keyboard focus for this widget.
    pub fn request_focus(&mut self) {
        self.inner.request_focus();
    }

    /// Requests keyboard focus for another widget.
    pub fn focus_widget(&mut self, id: WidgetId) {
        self.inner.focus_widget(id);
    }

    /// Clears keyboard focus when this widget owns it.
    pub fn clear_focus(&mut self) {
        self.inner.clear_focus();
    }

    /// Requests a redraw without relayout.
    pub fn request_redraw(&mut self) {
        self.inner.request_redraw();
    }

    /// Requests a localized repaint inside `rect` (local coordinates).
    pub fn request_redraw_in(&mut self, rect: Rect) {
        self.inner.request_redraw_in(rect);
    }

    /// Requests a layout pass and redraw.
    pub fn request_layout(&mut self) {
        self.inner.request_layout();
    }

    /// Requests closing the nearest enclosing light-dismissible overlay.
    pub fn request_overlay_dismiss(&mut self) {
        self.inner.request_overlay_dismiss();
    }

    /// Sends a backend-neutral window command to the host application.
    pub fn request_window_command(&mut self, command: WindowCommand) {
        self.inner.request_window_command(command);
    }

    /// Requests a cursor shape while the pointer is over this widget.
    pub fn request_cursor(&mut self, cursor: CursorIcon) {
        self.inner.request_cursor(cursor);
    }

    /// Reads plain text from the clipboard, if any.
    #[must_use]
    pub fn read_clipboard(&self) -> Option<String> {
        self.inner.read_clipboard()
    }

    /// Writes plain text to the clipboard.
    pub fn write_clipboard(&self, text: &str) {
        self.inner.write_clipboard(text);
    }

    /// Starts an internal widget-to-widget drag session.
    pub fn start_drag(&mut self, pointer_id: PointerId, payload: DragPayload) {
        self.inner.start_drag(pointer_id, payload);
    }

    /// Starts an internal drag session with a visual preview.
    pub fn start_drag_with_preview(
        &mut self,
        pointer_id: PointerId,
        payload: DragPayload,
        preview: DragPreview,
    ) {
        self.inner
            .start_drag_with_preview(pointer_id, payload, preview);
    }

    /// Cancels the active internal drag session, if any.
    pub fn cancel_drag(&mut self) {
        self.inner.cancel_drag();
    }

    /// Exposes the underlying [`EventContext`] for advanced routing logic.
    pub fn raw(&mut self) -> &mut EventContext<'b> {
        self.inner
    }
}

/// Deferred callback executed by [`crate::CustomWidgetHost`] during
/// `Widget::deliver_deferred`.
pub type DeferredAction<W> = Box<dyn FnOnce(&mut W)>;

/// Animation context passed to [`crate::CustomWidget::animate`].
///
/// Application signals must never be emitted inside `advance_animation`.
/// Queue emissions through [`Self::defer`]; [`crate::CustomWidgetHost`] keeps
/// `is_animating()` true until the queue flushes inside `deliver_deferred` at
/// the next frame boundary.
pub struct AnimationCtx<'a, W> {
    delta: Duration,
    settle: bool,
    deferred: &'a mut Vec<DeferredAction<W>>,
}

impl<'a, W> AnimationCtx<'a, W> {
    pub(crate) const fn new(
        delta: Duration,
        settle: bool,
        deferred: &'a mut Vec<DeferredAction<W>>,
    ) -> Self {
        Self {
            delta,
            settle,
            deferred,
        }
    }

    /// Elapsed time since the previous animation step.
    #[must_use]
    pub const fn delta(&self) -> Duration {
        self.delta
    }

    /// Whether the runtime requested an immediate jump to the settled state
    /// (for example when animations are disabled).
    #[must_use]
    pub const fn settle(&self) -> bool {
        self.settle
    }

    /// Queues a callback (typically a signal emission) to run safely inside
    /// `Widget::deliver_deferred` at the next frame boundary.
    pub fn defer(&mut self, action: impl FnOnce(&mut W) + 'static) {
        self.deferred.push(Box::new(action));
    }

    /// Returns whether any deferred callbacks are waiting to flush.
    #[must_use]
    pub const fn has_deferred(&self) -> bool {
        !self.deferred.is_empty()
    }
}
