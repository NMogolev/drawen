use std::sync::Arc;

use drawen_core::{Affine, Color, Point, Rect, ShapeCorners, Size};

use crate::{
    DisplayCommand, DisplayList, Easing, FillRule, Gradient, ImageFilter, Path, RasterImage,
    StrokeStyle, TextLayout, TextureId,
};

/// A recording interface that appends paint operations to a [`DisplayList`].
pub struct PaintContext<'a> {
    display_list: &'a mut DisplayList,
    transition: PaintTransition,
}

/// Interaction progress supplied to a widget during paint.
///
/// The runtime advances these values as the pointer hovers, presses, or focuses
/// a control, and widgets blend their idle, hover, pressed, and focused colors
/// with them. The stored values are linear progress in `0.0..=1.0`; the
/// `hover`, `press`, and `focus` accessors ease them with the transition's
/// curve (the theme's motion curve), so widgets can mix colors directly.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PaintTransition {
    hover: f32,
    press: f32,
    focus: f32,
    curve: Easing,
}

impl PaintTransition {
    /// No interaction progress; all values are zero.
    pub const NONE: Self = Self {
        hover: 0.0,
        press: 0.0,
        focus: 0.0,
        curve: Easing::SMOOTH,
    };

    /// Creates a transition from linear `hover`, `press`, and `focus` progress.
    ///
    /// The values are eased with [`Easing::SMOOTH`] whenever they are read. To
    /// pass values that are already eased, combine this with [`Self::with_curve`]
    /// and [`Easing::LINEAR`], which returns them unchanged.
    #[must_use]
    pub const fn new(hover: f32, press: f32, focus: f32) -> Self {
        Self {
            hover,
            press,
            focus,
            curve: Easing::SMOOTH,
        }
    }

    /// Returns this transition with its progress eased by `curve`.
    #[must_use]
    pub const fn with_curve(self, curve: Easing) -> Self {
        Self { curve, ..self }
    }

    /// Returns the curve applied to the linear progress.
    #[must_use]
    pub const fn curve(self) -> Easing {
        self.curve
    }

    /// Returns the eased hover progress.
    #[must_use]
    pub fn hover(self) -> f32 {
        self.curve.at(self.hover)
    }

    /// Returns the eased press progress.
    #[must_use]
    pub fn press(self) -> f32 {
        self.curve.at(self.press)
    }

    /// Returns the eased focus progress.
    #[must_use]
    pub fn focus(self) -> f32 {
        self.curve.at(self.focus)
    }

    /// Blends an idle color through its hovered and pressed variants.
    ///
    /// Hover is applied first, then press, so a pressed control retains its
    /// hover tint while the press fades in and out.
    #[must_use]
    pub fn control_color(self, idle: Color, hover: Color, pressed: Color) -> Color {
        idle.mix(hover, self.hover()).mix(pressed, self.press())
    }

    /// Blends `idle` toward `focused` by the focus progress.
    #[must_use]
    pub fn focus_color(self, idle: Color, focused: Color) -> Color {
        idle.mix(focused, self.focus)
    }
}

impl<'a> PaintContext<'a> {
    /// Creates a context that records into `display_list`.
    pub fn new(display_list: &'a mut DisplayList) -> Self {
        Self {
            display_list,
            transition: PaintTransition::NONE,
        }
    }

    /// Replaces the interaction progress applied by widgets.
    ///
    /// `drawen_ui::UiRuntime` sets this before painting every node. Custom paint
    /// drivers can use it to preview or force a visual state.
    pub fn set_transition(&mut self, transition: PaintTransition) {
        self.transition = transition;
    }

    /// Returns the interaction progress for the widget currently being painted.
    #[must_use]
    pub const fn transition(&self) -> PaintTransition {
        self.transition
    }

    /// Returns the number of commands recorded in the target display list.
    #[must_use]
    pub fn command_count(&self) -> usize {
        self.display_list.len()
    }

    /// Appends previously recorded commands to this context in their original order.
    pub fn append_display_list(&mut self, display_list: &DisplayList) {
        self.display_list.extend_from(display_list);
    }

    /// Appends a contiguous slice of previously recorded commands in order.
    pub fn append_commands(&mut self, commands: &[DisplayCommand]) {
        self.display_list.extend_from_slice(commands);
    }

    /// Records a filled rectangle.
    pub fn fill_rect(&mut self, rect: Rect, color: Color) {
        self.display_list
            .push(DisplayCommand::FillRect { rect, color });
    }

    /// Records a filled rectangle with rounded corners.
    ///
    /// `corners` accepts a plain radius (uniform circular corners), a
    /// [`CornerRadii`](drawen_core::CornerRadii), or a
    /// [`ShapeCorners`](drawen_core::ShapeCorners) with a squircle exponent.
    pub fn fill_rounded_rect(
        &mut self,
        rect: Rect,
        corners: impl Into<ShapeCorners>,
        color: Color,
    ) {
        self.display_list.push(DisplayCommand::FillRoundedRect {
            rect,
            corners: corners.into(),
            color,
        });
    }

    /// Records a rectangle filled with a gradient.
    ///
    /// Accepts either an owned [`Gradient`] or an [`Arc<Gradient>`]; pass a
    /// shared gradient when the same background is repainted every frame.
    pub fn fill_gradient(&mut self, rect: Rect, gradient: impl Into<Arc<Gradient>>) {
        self.display_list.push(DisplayCommand::FillGradient {
            rect,
            corners: ShapeCorners::uniform(0.0),
            gradient: gradient.into(),
        });
    }

    /// Records a gradient-filled rectangle with rounded corners.
    ///
    /// Accepts either an owned [`Gradient`] or an [`Arc<Gradient>`]; pass a
    /// shared gradient when the same background is repainted every frame.
    /// `corners` accepts a plain radius or a [`ShapeCorners`].
    pub fn fill_rounded_gradient(
        &mut self,
        rect: Rect,
        corners: impl Into<ShapeCorners>,
        gradient: impl Into<Arc<Gradient>>,
    ) {
        self.display_list.push(DisplayCommand::FillGradient {
            rect,
            corners: corners.into(),
            gradient: gradient.into(),
        });
    }

    /// Records a soft drop shadow cast by a rounded rectangle.
    ///
    /// `elevation` is the shadow's visual height in logical pixels. It drives
    /// both the downward offset and the width of the soft falloff. Widgets draw
    /// the shadow before the surface it belongs to. `corners` accepts a plain
    /// radius or a [`ShapeCorners`].
    pub fn draw_shadow(
        &mut self,
        rect: Rect,
        corners: impl Into<ShapeCorners>,
        elevation: f32,
        color: Color,
    ) {
        if !elevation.is_finite() || elevation <= 0.0 || color.alpha <= 0.0 {
            return;
        }
        let offset = elevation * 0.35;
        self.display_list.push(DisplayCommand::Shadow {
            rect: Rect::new(Point::new(rect.origin.x, rect.origin.y + offset), rect.size),
            corners: corners.into(),
            blur: elevation,
            color,
        });
    }

    /// Records the three-layer elevation shadow of a raised surface.
    ///
    /// `elevation` is the surface's visual height in logical pixels. The
    /// shadow is made of an ambient halo, a penumbra, and an umbra core
    /// ([`crate::elevation_layers`]), each a cheap analytic shadow command
    /// whose alpha scales `color`. Layers are recorded back to front, before
    /// the surface that casts them. A zero, negative, or non-finite elevation
    /// and a transparent tint record nothing; a layer whose rect collapses
    /// under a negative spread is skipped. `corners` accepts a plain radius
    /// or a [`ShapeCorners`]; each layer's spread adjusts every corner.
    pub fn draw_elevation(
        &mut self,
        rect: Rect,
        corners: impl Into<ShapeCorners>,
        elevation: f32,
        color: Color,
    ) {
        if !elevation.is_finite() || elevation <= 0.0 || color.alpha <= 0.0 {
            return;
        }
        let corners = corners.into();
        for layer in crate::elevation_layers(elevation) {
            if layer.blur <= 0.0 || layer.alpha <= 0.0 {
                continue;
            }
            let width = rect.size.width() + 2.0 * layer.spread;
            let height = rect.size.height() + 2.0 * layer.spread;
            let Ok(size) = Size::new(width, height) else {
                continue;
            };
            if size.width() <= 0.0 || size.height() <= 0.0 {
                continue;
            }
            self.display_list.push(DisplayCommand::Shadow {
                rect: Rect::new(
                    Point::new(
                        rect.origin.x - layer.spread,
                        rect.origin.y - layer.spread + layer.offset_y,
                    ),
                    size,
                ),
                corners: ShapeCorners {
                    radii: corners.radii.expanded(layer.spread).floored(0.0),
                    squircle: corners.squircle,
                },
                blur: layer.blur,
                color: color.with_alpha(color.alpha * layer.alpha),
            });
        }
    }

    /// Records an outer box shadow with arbitrary `offset`, `blur`, `spread`,
    /// and `color`.
    ///
    /// A transparent color, non-finite/negative blur, or collapsed spread rect
    /// records nothing. When `blur == 0.0`, records a crisp rounded rectangle
    /// fill instead of a blurred shadow.
    pub fn draw_box_shadow(
        &mut self,
        rect: Rect,
        corners: impl Into<ShapeCorners>,
        offset: Point,
        blur: f32,
        spread: f32,
        color: Color,
    ) {
        if !blur.is_finite()
            || blur < 0.0
            || !spread.is_finite()
            || !offset.x.is_finite()
            || !offset.y.is_finite()
            || color.alpha <= 0.0
        {
            return;
        }
        let width = rect.size.width() + 2.0 * spread;
        let height = rect.size.height() + 2.0 * spread;
        let Ok(size) = Size::new(width, height) else {
            return;
        };
        if size.width() <= 0.0 || size.height() <= 0.0 {
            return;
        }
        let corners = corners.into();
        let shadow_rect = Rect::new(
            Point::new(
                rect.origin.x - spread + offset.x,
                rect.origin.y - spread + offset.y,
            ),
            size,
        );
        let shadow_corners = ShapeCorners {
            radii: corners.radii.expanded(spread).floored(0.0),
            squircle: corners.squircle,
        };
        if blur > 0.0 {
            self.display_list.push(DisplayCommand::Shadow {
                rect: shadow_rect,
                corners: shadow_corners,
                blur,
                color,
            });
        } else {
            self.display_list.push(DisplayCommand::FillRoundedRect {
                rect: shadow_rect,
                corners: shadow_corners,
                color,
            });
        }
    }

    /// Records an inner shadow clipped to the rounded shape of `rect` and
    /// `corners`.
    ///
    /// Positive `spread` shrinks the inner cutout (thickening the inner
    /// shadow); `offset` shifts the cutout inside the shape, so `(0.0, 1.0)`
    /// with `blur = 0.0` draws a crisp 1px top rim highlight following the
    /// shape's corners and squircle curve.
    pub fn draw_inset_shadow(
        &mut self,
        rect: Rect,
        corners: impl Into<ShapeCorners>,
        offset: Point,
        blur: f32,
        spread: f32,
        color: Color,
    ) {
        if !blur.is_finite()
            || blur < 0.0
            || !spread.is_finite()
            || !offset.x.is_finite()
            || !offset.y.is_finite()
            || color.alpha <= 0.0
            || rect.is_empty()
        {
            return;
        }
        if blur == 0.0 && spread <= 0.0 && offset.x == 0.0 && offset.y == 0.0 {
            return;
        }
        self.display_list
            .push(DisplayCommand::InsetShadow(Box::new(crate::InsetShadow {
                rect,
                corners: corners.into(),
                offset,
                blur,
                spread,
                color,
            })));
    }

    /// Records a rectangular border centered on the rectangle's edge.
    pub fn stroke_rect(&mut self, rect: Rect, width: f32, color: Color) {
        self.display_list
            .push(DisplayCommand::StrokeRect { rect, width, color });
    }

    /// Records a rounded rectangular border centered on the shape's edge.
    ///
    /// `corners` accepts a plain radius or a [`ShapeCorners`].
    pub fn stroke_rounded_rect(
        &mut self,
        rect: Rect,
        corners: impl Into<ShapeCorners>,
        width: f32,
        color: Color,
    ) {
        self.display_list.push(DisplayCommand::StrokeRoundedRect {
            rect,
            corners: corners.into(),
            width,
            color,
        });
    }

    /// Saves the current clip, transform, and opacity state.
    pub fn save(&mut self) {
        self.display_list.push(DisplayCommand::Save);
    }

    /// Restores the most recently saved clip, transform, and opacity state.
    pub fn restore(&mut self) {
        self.display_list.push(DisplayCommand::Restore);
    }

    /// Executes `paint` with an isolated clip, transform, and opacity state.
    ///
    /// The state is restored when `paint` returns, preventing an unbalanced
    /// scope from leaking into subsequent drawing operations.
    pub fn with_save(&mut self, paint: impl FnOnce(&mut Self)) {
        self.save();
        paint(self);
        self.restore();
    }

    /// Concatenates `transform` with the current transform.
    pub fn transform(&mut self, transform: Affine) {
        self.display_list
            .push(DisplayCommand::Transform { transform });
    }

    /// Translates all following operations in the current state scope.
    pub fn translate(&mut self, offset: Point) {
        self.transform(Affine::translate(offset.x, offset.y));
    }

    /// Starts a rectangular clip scope.
    pub fn push_clip(&mut self, rect: Rect) {
        self.save();
        self.clip_rect(rect);
    }

    /// Ends the most recently started clip scope.
    pub fn pop_clip(&mut self) {
        self.restore();
    }

    /// Intersects the current clip with `rect` in the current transform.
    pub fn clip_rect(&mut self, rect: Rect) {
        self.display_list.push(DisplayCommand::PushClip { rect });
    }

    /// Executes `paint` clipped to `rect` without leaking state afterward.
    pub fn with_clip(&mut self, rect: Rect, paint: impl FnOnce(&mut Self)) {
        self.with_save(|context| {
            context.clip_rect(rect);
            paint(context);
        });
    }

    /// Executes `paint` under `transform` without leaking state afterward.
    pub fn with_transform(&mut self, transform: Affine, paint: impl FnOnce(&mut Self)) {
        self.with_save(|context| {
            context.transform(transform);
            paint(context);
        });
    }

    /// Scales all following operations in the current state scope.
    pub fn scale(&mut self, sx: f32, sy: f32) {
        self.transform(Affine::scale(sx, sy));
    }

    /// Rotates all following operations by `radians` clockwise around the origin.
    pub fn rotate(&mut self, radians: f32) {
        self.transform(Affine::rotate(radians));
    }

    /// Executes `paint` translated by `offset` without leaking state afterward.
    pub fn with_translation(&mut self, offset: Point, paint: impl FnOnce(&mut Self)) {
        self.with_save(|context| {
            context.translate(offset);
            paint(context);
        });
    }

    /// Executes `paint` scaled by `(sx, sy)` without leaking state afterward.
    pub fn with_scale(&mut self, sx: f32, sy: f32, paint: impl FnOnce(&mut Self)) {
        self.with_save(|context| {
            context.scale(sx, sy);
            paint(context);
        });
    }

    /// Executes `paint` rotated by `radians` without leaking state afterward.
    pub fn with_rotation(&mut self, radians: f32, paint: impl FnOnce(&mut Self)) {
        self.with_save(|context| {
            context.rotate(radians);
            paint(context);
        });
    }

    /// Intersects the current clip with a rounded rectangle without creating an
    /// offscreen layer.
    pub fn clip_rounded_rect(&mut self, rect: Rect, corners: impl Into<ShapeCorners>) {
        self.display_list.push(DisplayCommand::PushRoundedClip {
            rect,
            corners: corners.into(),
        });
    }

    /// Executes `paint` clipped to a rounded rectangle without an offscreen layer.
    pub fn with_rounded_clip(
        &mut self,
        rect: Rect,
        corners: impl Into<ShapeCorners>,
        paint: impl FnOnce(&mut Self),
    ) {
        self.with_save(|context| {
            context.clip_rounded_rect(rect, corners);
            paint(context);
        });
    }

    /// Intersects the current clip with a vector path without an offscreen layer.
    pub fn clip_path(&mut self, path: Arc<Path>, rule: FillRule) {
        self.display_list
            .push(DisplayCommand::PushPathClip { path, rule });
    }

    /// Executes `paint` clipped to a vector path without an offscreen layer.
    pub fn with_path_clip(
        &mut self,
        path: Arc<Path>,
        rule: FillRule,
        paint: impl FnOnce(&mut Self),
    ) {
        self.with_save(|context| {
            context.clip_path(path, rule);
            paint(context);
        });
    }

    /// Draws a solid line segment from `from` to `to`.
    pub fn draw_line(&mut self, from: Point, to: Point, width: f32, color: Color) {
        self.draw_line_styled(from, to, StrokeStyle::new(width), color);
    }

    /// Draws a styled line segment (cap, join, dash pattern) from `from` to `to`.
    pub fn draw_line_styled(&mut self, from: Point, to: Point, stroke: StrokeStyle, color: Color) {
        self.display_list.push(DisplayCommand::DrawLine {
            from,
            to,
            stroke: Box::new(stroke),
            color,
        });
    }

    /// Fills a vector path using the non-zero winding rule.
    pub fn fill_path(&mut self, path: Arc<Path>, color: Color) {
        self.fill_path_with_rule(path, FillRule::NonZero, color);
    }

    /// Fills a vector path using an explicit [`FillRule`].
    pub fn fill_path_with_rule(&mut self, path: Arc<Path>, rule: FillRule, color: Color) {
        self.display_list
            .push(DisplayCommand::FillPath { path, rule, color });
    }

    /// Strokes a vector path using `stroke`.
    pub fn stroke_path(&mut self, path: Arc<Path>, stroke: StrokeStyle, color: Color) {
        self.display_list.push(DisplayCommand::StrokePath {
            path,
            stroke: Box::new(stroke),
            color,
        });
    }

    /// Fills a circle centered at `center` with `radius`.
    pub fn fill_circle(&mut self, center: Point, radius: f32, color: Color) {
        self.display_list.push(DisplayCommand::FillCircle {
            center,
            radius,
            color,
        });
    }

    /// Strokes a circle centered at `center` with `radius`.
    pub fn stroke_circle(&mut self, center: Point, radius: f32, stroke: StrokeStyle, color: Color) {
        self.display_list.push(DisplayCommand::StrokeCircle {
            center,
            radius,
            stroke: Box::new(stroke),
            color,
        });
    }

    /// Fills an axis-aligned ellipse inscribed in `rect`.
    pub fn fill_ellipse(&mut self, rect: Rect, color: Color) {
        self.display_list
            .push(DisplayCommand::FillEllipse { rect, color });
    }

    /// Strokes an axis-aligned ellipse inscribed in `rect`.
    pub fn stroke_ellipse(&mut self, rect: Rect, stroke: StrokeStyle, color: Color) {
        self.display_list.push(DisplayCommand::StrokeEllipse {
            rect,
            stroke: Box::new(stroke),
            color,
        });
    }

    /// Strokes a circular arc centered at `center`.
    pub fn stroke_arc(
        &mut self,
        center: Point,
        radius: f32,
        start_angle: f32,
        sweep_angle: f32,
        stroke: StrokeStyle,
        color: Color,
    ) {
        self.display_list.push(DisplayCommand::StrokeArc {
            center,
            radius,
            start_angle,
            sweep_angle,
            stroke: Box::new(stroke),
            color,
        });
    }

    /// Draws an optional sub-rectangle of `image` into `destination` with `filter`.
    pub fn draw_image_region(
        &mut self,
        image: Arc<RasterImage>,
        source: Option<Rect>,
        destination: Rect,
        filter: ImageFilter,
    ) {
        self.display_list.push(DisplayCommand::DrawImageRegion {
            image,
            source,
            destination,
            filter,
        });
    }

    /// Multiplies the alpha of every following draw command by `opacity`.
    ///
    /// Scopes nest multiplicatively. Prefer [`Self::with_opacity`], which
    /// restores the previous opacity when the scope ends.
    pub fn push_opacity(&mut self, opacity: f32) {
        self.display_list
            .push(DisplayCommand::PushOpacity { opacity });
    }

    /// Restores the opacity in effect before the most recent
    /// [`Self::push_opacity`].
    pub fn pop_opacity(&mut self) {
        self.display_list.push(DisplayCommand::PopOpacity);
    }

    /// Paints `paint` with every recorded command's alpha multiplied by `opacity`.
    ///
    /// Values >= 1 paint unchanged; values <= 0 paint nothing. The opacity is
    /// scoped: it cannot leak into commands recorded after `paint` returns.
    pub fn with_opacity(&mut self, opacity: f32, paint: impl FnOnce(&mut Self)) {
        if opacity >= 1.0 {
            paint(self);
            return;
        }
        if !opacity.is_finite() || opacity <= 0.0 {
            return;
        }
        self.push_opacity(opacity);
        paint(self);
        self.pop_opacity();
    }

    /// Starts an offscreen layer scope clipped to a rounded shape.
    ///
    /// Every command until [`Self::pop_layer`] paints into a layer covering
    /// `bounds`; the pop composites it once with `opacity`, clipped to
    /// `corners`. Unlike [`Self::push_opacity`], overlapping siblings inside
    /// the layer blend exactly once before the group fades. Prefer
    /// [`Self::with_layer`], which restores the previous state when the scope
    /// ends.
    pub fn push_layer(&mut self, bounds: Rect, corners: impl Into<ShapeCorners>, opacity: f32) {
        self.display_list.push(DisplayCommand::PushLayer {
            bounds,
            corners: corners.into(),
            opacity,
        });
    }

    /// Composites the most recently started layer scope.
    pub fn pop_layer(&mut self) {
        self.display_list.push(DisplayCommand::PopLayer);
    }

    /// Paints `paint` into an offscreen layer composited with `opacity` and
    /// clipped to `corners` over `bounds`.
    ///
    /// Values <= 0 paint nothing, like [`Self::with_opacity`]. The layer
    /// isolates state: transforms, clips, and opacity recorded inside cannot
    /// leak into commands recorded after `paint` returns. An opacity of at
    /// least one with square corners is a plain rectangular clip and costs no
    /// offscreen.
    pub fn with_layer(
        &mut self,
        bounds: Rect,
        corners: impl Into<ShapeCorners>,
        opacity: f32,
        paint: impl FnOnce(&mut Self),
    ) {
        if !opacity.is_finite() || opacity <= 0.0 {
            return;
        }
        self.push_layer(bounds, corners, opacity.min(1.0));
        paint(self);
        self.pop_layer();
    }

    /// Blurs the content painted so far beneath `bounds`, in place.
    ///
    /// Records a Kawase backdrop blur: the backend samples the current target
    /// within `bounds`, blurs the captured pixels with `radius` logical pixels,
    /// and composites the result back through the rounded shape `corners`
    /// describes. Commands recorded afterwards paint over the blurred content,
    /// which is how a scrim sits on a blurred backdrop. The effect isolates no
    /// state; backends expand the frame's repaint region to `bounds` so the
    /// sampled pixels are fresh. A radius of zero or less records nothing; a
    /// non-finite radius is recorded and reported by the backend as an error.
    pub fn backdrop_blur(&mut self, bounds: Rect, corners: impl Into<ShapeCorners>, radius: f32) {
        self.backdrop_glass(bounds, corners, radius, 0.0, 0.0);
    }

    /// Blurs the content painted so far beneath `bounds`, with optional liquid-glass
    /// edge refraction, microscopic chromatic aberration, and Fresnel rim sheen.
    ///
    /// - `radius` is the Kawase blur radius in logical pixels (`<= 0.0` records nothing).
    /// - `refraction` is the SDF-gradient lens UV displacement at the rim in logical
    ///   pixels (`0.0` disables refraction).
    /// - `chromatic` is the R/G/B channel separation along the rim normal in logical
    ///   pixels (`0.0` disables chromatic aberration).
    ///
    /// GPU backends (`drawen-wgpu`, `drawen-vulkan`) apply refraction, chromatic
    /// dispersion, and Fresnel sheen in the existing backdrop composite pass with
    /// zero extra texture allocations. The software reference (`drawen-software`)
    /// falls back to the Kawase blur plus a subtle rim highlight.
    pub fn backdrop_glass(
        &mut self,
        bounds: Rect,
        corners: impl Into<ShapeCorners>,
        radius: f32,
        refraction: f32,
        chromatic: f32,
    ) {
        if radius <= 0.0 {
            return;
        }
        self.backdrop_filter(
            bounds,
            corners,
            crate::BackdropFilter {
                blur: radius,
                saturation: 1.0,
                brightness: 1.0,
                refraction,
                chromatic,
            },
        );
    }

    /// Applies a [`BackdropFilter`](crate::BackdropFilter) (Kawase blur,
    /// linear-light saturation/brightness, and optional liquid-glass rim
    /// refraction/chromatic dispersion) to the content painted so far beneath
    /// `bounds`, clipped through `corners`.
    ///
    /// An identity filter records nothing. Non-finite parameters are recorded
    /// so backends report them as errors consistently.
    pub fn backdrop_filter(
        &mut self,
        bounds: Rect,
        corners: impl Into<ShapeCorners>,
        filter: crate::BackdropFilter,
    ) {
        if filter.is_identity() {
            return;
        }
        let clamp_non_negative = |value: f32| {
            if value.is_finite() {
                value.max(0.0)
            } else {
                value
            }
        };
        self.display_list.push(DisplayCommand::BackdropBlur {
            bounds,
            corners: corners.into(),
            radius: clamp_non_negative(filter.blur),
            refraction: clamp_non_negative(filter.refraction),
            chromatic: clamp_non_negative(filter.chromatic),
            saturation: clamp_non_negative(filter.saturation),
            brightness: clamp_non_negative(filter.brightness),
        });
    }

    /// Records a draw operation for already shaped and measured text.
    ///
    /// Accepts either an owned [`TextLayout`] or an [`Arc<TextLayout>`]; pass a
    /// shared layout when the same text is repainted every frame.
    pub fn draw_text(&mut self, layout: impl Into<Arc<TextLayout>>, origin: Point) {
        self.display_list.push(DisplayCommand::DrawText {
            layout: layout.into(),
            origin,
        });
    }

    /// Records a raster image scaled into `destination`.
    ///
    /// Accepts either an owned [`RasterImage`] or an [`Arc<RasterImage>`]; pass
    /// a shared image when the same pixels are repainted every frame.
    pub fn draw_image(&mut self, image: impl Into<Arc<RasterImage>>, destination: Rect) {
        self.display_list.push(DisplayCommand::DrawImage {
            image: image.into(),
            destination,
        });
    }

    /// Records a GPU texture scaled into `destination`.
    ///
    /// `texture` must have been registered with the GPU renderer before the
    /// display list is rendered. For UV crops, per-window opacity, buffer
    /// transforms, opaque overrides, or nearest/linear filtering, use
    /// [`Self::draw_texture_with`].
    pub fn draw_texture(&mut self, texture: TextureId, destination: Rect) {
        self.draw_texture_with(texture, destination, crate::TextureDrawOptions::default());
    }

    /// Records a GPU texture scaled into `destination` with extended per-draw
    /// options (`source` UV crop, `opacity`, `transform`, `opaque`, `filter`).
    pub fn draw_texture_with(
        &mut self,
        texture: TextureId,
        destination: Rect,
        options: crate::TextureDrawOptions,
    ) {
        self.display_list.push(DisplayCommand::DrawTexture {
            texture,
            destination,
            source: options.source,
            opacity: options.opacity,
            transform: options.transform,
            opaque: options.opaque,
            filter: options.filter,
        });
    }

    /// Appends all commands from `list` translated by `offset` (wrapped in
    /// `Save` / `Transform` / `Restore` when `offset` is non-zero).
    pub fn append_display_list_at(&mut self, list: &DisplayList, offset: Point) {
        self.display_list.append_translated(list, offset);
    }

    /// Records a `CubeX` scene rendered into `destination`.
    ///
    /// Accepts either an owned [`cubex::Scene`] or an [`Arc<cubex::Scene>`];
    /// pass a shared scene when the camera animates across frames so the mesh
    /// data is never copied into the display list.
    ///
    /// The GPU renderer rasterizes the scene with a 3D pipeline. The software
    /// renderer renders the same scene on the CPU, so headless tests and the
    /// deterministic backend keep working without a GPU.
    #[cfg(feature = "cubex")]
    pub fn draw_scene(
        &mut self,
        scene: impl Into<Arc<cubex::Scene>>,
        camera: cubex::Camera,
        destination: Rect,
    ) {
        self.display_list.push(DisplayCommand::DrawScene {
            scene: scene.into(),
            camera: Box::new(camera),
            destination,
        });
    }
}

#[cfg(test)]
mod tests {
    use drawen_core::{Affine, Color, Point, Rect, ShapeCorners, Size};

    use crate::{DisplayCommand, DisplayList, Easing, PaintContext, PaintTransition, TextureId};

    fn size(width: f32, height: f32) -> Size {
        Size::new(width, height).expect("valid test size")
    }

    #[test]
    fn records_paint_operations_in_order() {
        let rect = Rect::new(Point::new(1.0, 2.0), size(3.0, 4.0));
        let mut display_list = DisplayList::new();
        let mut paint = PaintContext::new(&mut display_list);

        paint.with_clip(rect, |context| context.fill_rect(rect, Color::BLACK));

        assert_eq!(
            display_list.commands(),
            &[
                DisplayCommand::Save,
                DisplayCommand::PushClip { rect },
                DisplayCommand::FillRect {
                    rect,
                    color: Color::BLACK,
                },
                DisplayCommand::Restore,
            ]
        );
    }

    #[test]
    fn records_gradients_with_a_shared_stop_list() {
        use crate::{Gradient, GradientStop};

        let rect = Rect::new(Point::new(1.0, 2.0), size(30.0, 40.0));
        let gradient = std::sync::Arc::new(Gradient::linear(
            90.0,
            GradientStop::even(&[Color::BLACK, Color::WHITE]),
        ));
        let mut display_list = DisplayList::new();
        let mut paint = PaintContext::new(&mut display_list);

        paint.fill_gradient(rect, gradient.clone());
        paint.fill_rounded_gradient(rect, 4.0, gradient.clone());

        let [
            DisplayCommand::FillGradient {
                rect: first,
                corners: first_corners,
                gradient: first_gradient,
            },
            DisplayCommand::FillGradient {
                rect: second,
                corners: second_corners,
                gradient: second_gradient,
            },
        ] = display_list.commands()
        else {
            panic!("expected two gradient commands");
        };
        assert_eq!(*first, rect);
        assert_eq!(*second, rect);
        assert_eq!(*first_corners, ShapeCorners::uniform(0.0));
        assert_eq!(*second_corners, ShapeCorners::uniform(4.0));
        assert!(std::sync::Arc::ptr_eq(first_gradient, &gradient));
        assert!(std::sync::Arc::ptr_eq(second_gradient, &gradient));
        assert_eq!(display_list.stats().gradients, 2);
        assert_eq!(display_list.bounds(), Some(rect));
    }

    #[test]
    fn records_shadows_with_a_soft_falloff() {
        let rect = Rect::new(Point::new(2.0, 4.0), size(10.0, 6.0));
        let mut display_list = DisplayList::new();

        PaintContext::new(&mut display_list).draw_shadow(rect, 3.0, 4.0, Color::BLACK);

        let [
            DisplayCommand::Shadow {
                rect: shadow,
                corners,
                blur,
                color,
            },
        ] = display_list.commands()
        else {
            panic!("expected one shadow command");
        };
        assert_eq!(*corners, ShapeCorners::uniform(3.0));
        assert!((*blur - 4.0).abs() < f32::EPSILON);
        assert_eq!(*color, Color::BLACK);
        assert!((shadow.origin.y - rect.origin.y - 1.4).abs() < 0.001);
    }

    #[test]
    fn ignores_empty_shadows() {
        let rect = Rect::new(Point::ZERO, size(10.0, 6.0));
        let mut display_list = DisplayList::new();
        let mut paint = PaintContext::new(&mut display_list);

        paint.draw_shadow(rect, 3.0, 0.0, Color::BLACK);
        paint.draw_shadow(rect, 3.0, 4.0, Color::TRANSPARENT);
        paint.draw_shadow(rect, 3.0, f32::NAN, Color::BLACK);

        assert!(display_list.is_empty());
    }

    #[test]
    fn records_elevation_as_three_layers_back_to_front() {
        let rect = Rect::new(Point::new(2.0, 4.0), size(40.0, 20.0));
        let tint = Color::rgba(0.0, 0.0, 0.0, 0.4);
        let mut display_list = DisplayList::new();

        PaintContext::new(&mut display_list).draw_elevation(rect, 6.0, 4.0, tint);

        let commands = display_list.commands();
        assert_eq!(commands.len(), 3);
        let layers: Vec<_> = commands
            .iter()
            .map(|command| {
                let DisplayCommand::Shadow {
                    rect,
                    corners,
                    blur,
                    color,
                } = command
                else {
                    panic!("every layer is an analytic shadow");
                };
                (rect, corners, blur, color)
            })
            .collect();
        // Ambient halo: no offset, no spread, the widest falloff, faintest.
        let (ambient, corners, blur, color) = layers[0];
        assert_eq!(*ambient, rect);
        assert_eq!(*corners, ShapeCorners::uniform(6.0));
        assert!((*blur - 6.0).abs() < f32::EPSILON);
        assert!((color.alpha - 0.4 * 0.3).abs() < f32::EPSILON);
        // Penumbra: still flush with the surface.
        assert_eq!(*layers[1].0, rect);
        assert!((*layers[1].2 - 4.0).abs() < f32::EPSILON);
        assert!((layers[1].3.alpha - 0.4 * 0.35).abs() < f32::EPSILON);
        // Umbra: inset by 2, shifted down by 2, radius follows the inset.
        let (umbra, corners, blur, color) = layers[2];
        assert!((umbra.origin.x - 4.0).abs() < f32::EPSILON);
        assert!((umbra.origin.y - 8.0).abs() < f32::EPSILON);
        assert!((umbra.size.width() - 36.0).abs() < f32::EPSILON);
        assert!((umbra.size.height() - 16.0).abs() < f32::EPSILON);
        assert_eq!(*corners, ShapeCorners::uniform(4.0));
        assert!((*blur - 4.0).abs() < f32::EPSILON);
        assert!((color.alpha - 0.4 * 0.5).abs() < f32::EPSILON);
        assert_eq!(display_list.stats().shadows, 3);
    }

    #[test]
    fn elevation_spreads_every_corner_and_keeps_the_curve() {
        use drawen_core::{CornerRadii, ShapeCorners};

        let rect = Rect::new(Point::ZERO, size(40.0, 20.0));
        let corners = ShapeCorners::new(CornerRadii::new(8.0, 6.0, 4.0, 2.0)).with_squircle(4.0);
        let mut display_list = DisplayList::new();
        PaintContext::new(&mut display_list).draw_elevation(rect, corners, 4.0, Color::BLACK);

        let layers: Vec<_> = display_list
            .commands()
            .iter()
            .map(|command| {
                let DisplayCommand::Shadow { corners, .. } = command else {
                    panic!("every layer is an analytic shadow");
                };
                *corners
            })
            .collect();
        // Ambient and penumbra carry no spread at 4 px; the umbra insets by 2.
        assert_eq!(layers[0].radii, CornerRadii::new(8.0, 6.0, 4.0, 2.0));
        assert_eq!(layers[1].radii, CornerRadii::new(8.0, 6.0, 4.0, 2.0));
        assert_eq!(layers[2].radii, CornerRadii::new(6.0, 4.0, 2.0, 0.0));
        for layer in layers {
            assert_eq!(layer.squircle, 4.0, "the corner curve survives the spread");
        }
    }

    #[test]
    fn elevation_skips_resting_heights_and_collapsed_layers() {
        let rect = Rect::new(Point::ZERO, size(10.0, 6.0));
        let mut display_list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut display_list);
            paint.draw_elevation(rect, 3.0, 0.0, Color::BLACK);
            paint.draw_elevation(rect, 3.0, -2.0, Color::BLACK);
            paint.draw_elevation(rect, 3.0, f32::NAN, Color::BLACK);
            paint.draw_elevation(rect, 3.0, 4.0, Color::TRANSPARENT);
        }
        assert!(display_list.is_empty());

        // A 2x2 surface at 24 px: the umbra's -7 spread collapses its rect,
        // so only the penumbra and ambient layers survive.
        let tiny = Rect::new(Point::ZERO, size(2.0, 2.0));
        PaintContext::new(&mut display_list).draw_elevation(tiny, 1.0, 24.0, Color::BLACK);
        assert_eq!(display_list.commands().len(), 2);
    }

    #[test]
    fn records_external_texture_draws() {
        let rect = Rect::new(Point::new(1.0, 2.0), size(3.0, 4.0));
        let texture = TextureId::new(9);
        let mut display_list = DisplayList::new();

        PaintContext::new(&mut display_list).draw_texture(texture, rect);

        assert_eq!(
            display_list.commands(),
            &[DisplayCommand::DrawTexture {
                texture,
                destination: rect,
                source: None,
                opacity: 1.0,
                transform: crate::BufferTransform::Normal,
                opaque: None,
                filter: None,
            }]
        );
    }

    #[test]
    fn appends_display_lists_with_translation_and_options() {
        let mut child = DisplayList::new();
        PaintContext::new(&mut child)
            .fill_rect(Rect::new(Point::ZERO, size(20.0, 10.0)), Color::WHITE);

        let mut frame = DisplayList::new();
        let mut paint = PaintContext::new(&mut frame);
        let opts = crate::TextureDrawOptions::default()
            .with_source_pixels(
                Rect::new(Point::new(10.0, 20.0), size(50.0, 40.0)),
                100.0,
                80.0,
            )
            .with_opacity(0.5)
            .with_transform(crate::BufferTransform::Rotate90)
            .with_opaque(true)
            .with_filter(crate::ImageFilter::Nearest);
        paint.draw_texture_with(
            TextureId::new(3),
            Rect::new(Point::ZERO, size(50.0, 40.0)),
            opts,
        );
        paint.append_display_list_at(&child, Point::new(100.0, 200.0));

        assert_eq!(frame.commands().len(), 5);
        assert!(matches!(
            frame.commands()[0],
            DisplayCommand::DrawTexture {
                opacity,
                transform: crate::BufferTransform::Rotate90,
                opaque: Some(true),
                filter: Some(crate::ImageFilter::Nearest),
                source: Some(src),
                ..
            } if (opacity - 0.5).abs() < 1e-6
                && (src.origin.x - 0.1).abs() < 1e-6
                && (src.origin.y - 0.25).abs() < 1e-6
                && (src.size.width() - 0.5).abs() < 1e-6
                && (src.size.height() - 0.5).abs() < 1e-6
        ));
        assert!(matches!(frame.commands()[1], DisplayCommand::Save));
        assert!(matches!(
            frame.commands()[2],
            DisplayCommand::Transform { .. }
        ));
        assert!(matches!(
            frame.commands()[3],
            DisplayCommand::FillRect { .. }
        ));
        assert!(matches!(frame.commands()[4], DisplayCommand::Restore));
    }

    #[test]
    #[cfg(feature = "cubex")]
    fn records_scene_draws_with_a_shared_scene() {
        let rect = Rect::new(Point::new(1.0, 2.0), size(3.0, 4.0));
        let scene = std::sync::Arc::new(cubex::Scene::new());
        let camera = cubex::Camera::default();
        let mut display_list = DisplayList::new();

        PaintContext::new(&mut display_list).draw_scene(scene.clone(), camera, rect);

        let [
            DisplayCommand::DrawScene {
                scene: recorded,
                camera: recorded_camera,
                destination,
            },
        ] = display_list.commands()
        else {
            panic!("expected one scene command");
        };
        assert!(std::sync::Arc::ptr_eq(recorded, &scene));
        assert_eq!(**recorded_camera, camera);
        assert_eq!(*destination, rect);
        assert_eq!(display_list.stats().scenes, 1);
    }

    #[test]
    fn scopes_restore_transforms_before_the_next_operation() {
        let rect = Rect::new(Point::ZERO, size(1.0, 1.0));
        let mut display_list = DisplayList::new();
        let mut paint = PaintContext::new(&mut display_list);

        paint.with_transform(Affine::translate(4.0, 5.0), |context| {
            context.fill_rect(rect, Color::BLACK);
        });
        paint.fill_rect(rect, Color::WHITE);

        assert!(matches!(
            display_list.commands(),
            [
                DisplayCommand::Save,
                DisplayCommand::Transform { .. },
                DisplayCommand::FillRect { .. },
                DisplayCommand::Restore,
                DisplayCommand::FillRect {
                    color: Color::WHITE,
                    ..
                },
            ]
        ));
    }

    #[test]
    fn backdrop_blur_records_only_positive_radii() {
        let rect = Rect::new(Point::ZERO, size(10.0, 10.0));
        let mut display_list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut display_list);
            paint.backdrop_blur(rect, 0.0, 0.0);
            paint.backdrop_blur(rect, 0.0, -4.0);
            paint.backdrop_blur(rect, 2.0, 8.0);
        }
        assert_eq!(display_list.len(), 1, "a non-positive radius is a no-op");
        assert_eq!(display_list.stats().backdrops, 1);
        assert!(matches!(
            display_list.commands(),
            [DisplayCommand::BackdropBlur { radius, .. }] if (*radius - 8.0).abs() < f32::EPSILON
        ));
    }

    #[test]
    fn with_opacity_records_a_push_and_pop_around_the_paint() {
        let rect = Rect::new(Point::ZERO, size(1.0, 1.0));
        let mut display_list = DisplayList::new();
        let mut paint = PaintContext::new(&mut display_list);

        paint.with_opacity(0.5, |context| context.fill_rect(rect, Color::BLACK));

        assert_eq!(
            display_list.commands(),
            &[
                DisplayCommand::PushOpacity { opacity: 0.5 },
                DisplayCommand::FillRect {
                    rect,
                    color: Color::BLACK,
                },
                DisplayCommand::PopOpacity,
            ]
        );
        // Opacity commands are state changes and contribute no bounds.
        assert_eq!(display_list.stats().state_changes, 2);
        assert_eq!(display_list.bounds(), Some(rect));
    }

    #[test]
    fn with_opacity_paints_unchanged_at_full_opacity_and_nothing_at_zero() {
        let rect = Rect::new(Point::ZERO, size(1.0, 1.0));
        let mut display_list = DisplayList::new();
        let mut paint = PaintContext::new(&mut display_list);

        paint.with_opacity(1.0, |context| context.fill_rect(rect, Color::BLACK));
        paint.with_opacity(2.0, |context| context.fill_rect(rect, Color::BLACK));
        paint.with_opacity(0.0, |context| context.fill_rect(rect, Color::WHITE));
        paint.with_opacity(-0.5, |context| context.fill_rect(rect, Color::WHITE));
        paint.with_opacity(f32::NAN, |context| {
            context.fill_rect(rect, Color::WHITE);
        });

        assert_eq!(
            display_list.commands(),
            &[
                DisplayCommand::FillRect {
                    rect,
                    color: Color::BLACK,
                },
                DisplayCommand::FillRect {
                    rect,
                    color: Color::BLACK,
                },
            ]
        );
    }

    #[test]
    fn blends_control_colors_through_hover_and_press() {
        let idle = Color::rgb(0.0, 0.0, 0.0);
        let hover = Color::rgb(0.5, 0.5, 0.5);
        let pressed = Color::rgb(1.0, 1.0, 1.0);
        let transition = PaintTransition::new(1.0, 0.5, 0.0).with_curve(Easing::LINEAR);

        let color = transition.control_color(idle, hover, pressed);

        assert!((color.red - 0.75).abs() < 0.001);
        assert_eq!(transition.focus_color(idle, pressed), idle);
    }

    #[test]
    fn paint_context_starts_without_transition_progress() {
        let mut display_list = DisplayList::new();
        let mut paint = PaintContext::new(&mut display_list);
        assert_eq!(paint.transition(), PaintTransition::NONE);

        paint.set_transition(PaintTransition::new(0.25, 0.5, 0.75).with_curve(Easing::LINEAR));

        assert!((paint.transition().hover() - 0.25).abs() < f32::EPSILON);
        assert!((paint.transition().press() - 0.5).abs() < f32::EPSILON);
        assert!((paint.transition().focus() - 0.75).abs() < f32::EPSILON);
    }

    #[test]
    fn transition_eases_linear_progress_with_its_curve() {
        // The default curve is the smoothstep the runtime applied by hand.
        let transition = PaintTransition::new(0.25, 0.5, 0.75);
        assert_eq!(transition.curve(), Easing::SMOOTH);
        assert!((transition.hover() - 0.156_25).abs() < 1e-6);
        assert!((transition.press() - 0.5).abs() < f32::EPSILON);
        assert!((transition.focus() - 0.843_75).abs() < 1e-6);

        let linear = transition.with_curve(Easing::LINEAR);
        assert_eq!(linear.curve(), Easing::LINEAR);
        assert!((linear.hover() - 0.25).abs() < f32::EPSILON);
        assert!((linear.focus() - 0.75).abs() < f32::EPSILON);
        assert_ne!(linear, transition);

        let eased_out = PaintTransition::new(0.25, 0.25, 0.25).with_curve(Easing::EASE_OUT);
        assert!((eased_out.hover() - Easing::EASE_OUT.at(0.25)).abs() < f32::EPSILON);
        // Ease-out starts faster than the smoothstep default.
        assert!(eased_out.hover() > transition.hover());
    }
}
