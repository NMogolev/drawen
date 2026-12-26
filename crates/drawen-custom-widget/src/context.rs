use std::{sync::Arc, time::Duration};

use drawen_core::{
    Color, Constraints, CornerRadii, CursorIcon, Insets, Point, PointerId, Rect, ShapeCorners,
    Size, WidgetId,
};
use drawen_render::{PaintContext, PaintTransition};
use drawen_ui::{
    ChildLayout, DragPayload, DragPreview, DssStyle, EventContext, EventPhase, GlassSpec,
    LayoutContext, LayoutResult, Theme, UiEnvironment, UiRuntimeError, WindowCommand,
    paint_glass_surface_with_tint,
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

/// Compact `Copy` snapshot of common theme tokens for use inside [`PaintCtx`]
/// without holding an immutable borrow across `&mut self` paint calls such as
/// [`PaintCtx::fill_surface`] or [`PaintCtx::paint`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaintTokens {
    /// Main application background color ([`Theme::background`]).
    pub background: Color,
    /// Primary surface color for panels and cards ([`Theme::surface`]).
    pub surface: Color,
    /// Raised surface color ([`Theme::raised_surface`]).
    pub raised_surface: Color,
    /// Default foreground color for text and icons ([`Theme::foreground`]).
    pub foreground: Color,
    /// Secondary foreground color ([`Theme::muted_foreground`]).
    pub muted_foreground: Color,
    /// Highlight accent color ([`Theme::accent`]).
    pub accent: Color,
    /// Foreground placed on top of [`Self::accent`] ([`Theme::accent_foreground`]).
    pub accent_foreground: Color,
    /// Default border outline color ([`Theme::border`]).
    pub border: Color,
    /// Neutral control background color ([`Theme::control_background`]).
    pub control_background: Color,
    /// Control background while hovered ([`Theme::control_hover_background`]).
    pub control_hover_background: Color,
    /// Control background while pressed ([`Theme::control_pressed_background`]).
    pub control_pressed_background: Color,
    /// Base spacing unit in logical pixels ([`Theme::spacing`]).
    pub spacing: f32,
    /// Base corner radius in logical pixels ([`Theme::corner_radius`]).
    pub corner_radius: f32,
    /// Base text size in logical pixels ([`Theme::font_size`]).
    pub font_size: f32,
    /// Whether the active theme uses a glass material.
    pub is_glass: bool,
}

impl PaintTokens {
    /// Captures the active token values from `theme`.
    #[must_use]
    pub fn from_theme(theme: &dyn Theme) -> Self {
        Self {
            background: theme.background(),
            surface: theme.surface(),
            raised_surface: theme.raised_surface(),
            foreground: theme.foreground(),
            muted_foreground: theme.muted_foreground(),
            accent: theme.accent(),
            accent_foreground: theme.accent_foreground(),
            border: theme.border(),
            control_background: theme.control_background(),
            control_hover_background: theme.control_hover_background(),
            control_pressed_background: theme.control_pressed_background(),
            spacing: theme.spacing(),
            corner_radius: theme.corner_radius(),
            font_size: theme.font_size(),
            is_glass: theme.glass_material().is_glass(),
        }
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

    /// Returns a `Copy` snapshot of common theme tokens so callers can invoke
    /// `&mut self` paint helpers (`fill_surface`, `fill_glass_*`, `paint`)
    /// without manually copying values into a tuple to drop the borrow on
    /// `self`.
    #[must_use]
    pub fn tokens(&self) -> PaintTokens {
        PaintTokens::from_theme(self.environment.theme())
    }

    /// Splits this context into disjoint borrows of the display-list recorder,
    /// runtime environment, and resolved DSS style so callers can read theme
    /// tokens or shape text while recording paint commands.
    #[must_use]
    pub fn split(&mut self) -> (&mut PaintContext<'b>, &UiEnvironment, &DssStyle) {
        (self.paint, self.environment, self.style)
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

    /// Returns the active theme's [`GlassSpec`] material.
    #[must_use]
    pub fn glass_material(&self) -> GlassSpec {
        self.theme().glass_material()
    }

    /// Reports whether the active theme opts into frosted or liquid glass.
    #[must_use]
    pub fn is_glass(&self) -> bool {
        self.glass_material().is_glass()
    }

    /// Upgrades `corners` with the active theme's glass squircle exponent when
    /// a glass material is active, leaving opaque themes untouched.
    #[must_use]
    pub fn glass_corners(&self, corners: impl Into<ShapeCorners>) -> ShapeCorners {
        let corners = corners.into();
        let material = self.glass_material();
        if material.is_glass() && material.squircle.is_finite() && material.squircle > 2.0 {
            corners.with_squircle(material.squircle)
        } else {
            corners
        }
    }

    /// Applies the active glass material's translucency to an inner sub-surface
    /// painted on top of an already blurred glass panel, leaving opaque themes
    /// unchanged.
    #[must_use]
    pub fn glass_tint(&self, color: Color) -> Color {
        let theme = self.theme();
        let material = theme.glass_material();
        if material.is_glass() {
            let alpha = theme.surface_alpha().min(material.tint_alpha);
            color.with_alpha(color.alpha.min(alpha))
        } else {
            color
        }
    }

    /// Paints the node's background and border using DSS style overrides with
    /// optional fallbacks.
    ///
    /// When the active theme opts into frosted or liquid glass
    /// (`self.is_glass()`), the background automatically paints as a flat glass
    /// panel and any border follows the glass squircle corners. On opaque
    /// themes (`GlassSpec::SOLID`) it records only the plain fill and stroke.
    pub fn fill_surface(&mut self, fallback_background: Option<Color>, fallback_radius: f32) {
        let radius = self
            .style
            .corner_radius
            .unwrap_or_else(|| CornerRadii::all(fallback_radius.max(0.0)));
        if let Some(background) = self.style.background.or(fallback_background) {
            self.fill_glass_panel(self.bounds, radius, background);
        }
        if let Some(border) = self.style.border {
            if radius == CornerRadii::ZERO {
                self.paint
                    .stroke_rect(self.bounds, border.width, border.color);
            } else {
                let corners = self.glass_corners(radius);
                self.paint
                    .stroke_rounded_rect(self.bounds, corners, border.width, border.color);
            }
        }
    }

    /// Paints an explicit glass surface inside `rect` with `base_color` and
    /// `spec`, regardless of whether the theme is globally glass.
    pub fn fill_glass_surface(
        &mut self,
        rect: Rect,
        corners: impl Into<ShapeCorners>,
        base_color: Color,
        spec: GlassSpec,
    ) {
        let theme = self.environment.theme();
        paint_glass_surface_with_tint(self.paint, rect, corners, base_color, spec, theme);
    }

    /// Paints a flat structural glass panel when `self.is_glass()` is true, or
    /// falls back to a plain solid fill on opaque themes.
    pub fn fill_glass_panel(
        &mut self,
        rect: Rect,
        corners: impl Into<ShapeCorners>,
        base_color: Color,
    ) {
        let corners = corners.into();
        let theme = self.environment.theme();
        let material = theme.glass_material();
        if material.is_glass() {
            let spec = material
                .with_elevation(0.0)
                .with_tint_alpha(theme.surface_alpha().min(material.tint_alpha));
            paint_glass_surface_with_tint(self.paint, rect, corners, base_color, spec, theme);
        } else if corners.radii == CornerRadii::ZERO {
            self.paint.fill_rect(rect, base_color);
        } else {
            self.paint.fill_rounded_rect(rect, corners, base_color);
        }
    }

    /// Paints a compact interactive glass control (button, input, chip, pill)
    /// when `self.is_glass()` is true, or falls back to a plain solid fill on
    /// opaque themes.
    pub fn fill_glass_control(
        &mut self,
        rect: Rect,
        corners: impl Into<ShapeCorners>,
        base_color: Color,
    ) {
        let corners = corners.into();
        let theme = self.environment.theme();
        let material = theme.glass_material();
        if material.is_glass() {
            let spec = material
                .with_elevation(0.0)
                .with_blur_radius(material.blur_radius * 0.5)
                .with_refraction(material.refraction * 0.65)
                .with_chromatic(material.chromatic * 0.65)
                .with_specular_alpha(material.specular_alpha * 0.85)
                .with_border_highlight(material.border_highlight * 0.9)
                .with_tint_alpha(material.tint_alpha.max(0.50));
            paint_glass_surface_with_tint(self.paint, rect, corners, base_color, spec, theme);
        } else if corners.radii == CornerRadii::ZERO {
            self.paint.fill_rect(rect, base_color);
        } else {
            self.paint.fill_rounded_rect(rect, corners, base_color);
        }
    }

    /// Paints a raised or floating glass surface with drop shadow `elevation`
    /// when `self.is_glass()` is true, or falls back to `draw_elevation` +
    /// solid fill on opaque themes.
    pub fn fill_glass_floating(
        &mut self,
        rect: Rect,
        corners: impl Into<ShapeCorners>,
        base_color: Color,
        elevation: f32,
    ) {
        let corners = corners.into();
        let theme = self.environment.theme();
        let material = theme.glass_material();
        if material.is_glass() {
            let spec = material.with_elevation(elevation);
            paint_glass_surface_with_tint(self.paint, rect, corners, base_color, spec, theme);
        } else {
            if elevation.is_finite() && elevation > 0.0 {
                self.paint
                    .draw_elevation(rect, corners, elevation, theme.shadow());
            }
            if corners.radii == CornerRadii::ZERO {
                self.paint.fill_rect(rect, base_color);
            } else {
                self.paint.fill_rounded_rect(rect, corners, base_color);
            }
        }
    }

    /// Records a raw liquid-glass backdrop blur pass (`blur_radius`, edge lens
    /// `refraction`, and micro `chromatic` dispersion in logical pixels).
    pub fn backdrop_glass(
        &mut self,
        rect: Rect,
        corners: impl Into<ShapeCorners>,
        blur_radius: f32,
        refraction: f32,
        chromatic: f32,
    ) {
        self.paint
            .backdrop_glass(rect, corners, blur_radius, refraction, chromatic);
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
