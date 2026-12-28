use drawen_core::{Color, Constraints, CornerRadii, Point, Rect, Size};
use drawen_render::PaintContext;
use drawen_ui::{
    ChildLayout, DssStyle, LayoutContext, LayoutResult, StyleTarget, SurfaceStyle, ThemeColor,
    UiEnvironment, Widget,
};

/// A single-child container similar to an HTML `div`.
///
/// Its child relationship is owned by [`drawen_ui::UiRuntime`]. Append at most
/// one child to this node. The child is placed at the top-left corner, inset by
/// the optional surface padding.
#[derive(Default)]
pub struct Container {
    style: SurfaceStyle,
    theme_background: Option<ThemeColor>,
}

/// Deprecated alias for [`Container`].
///
/// Prefer [`Container`] so `std::boxed::Box` is never shadowed.
#[deprecated(
    since = "1.0.0",
    note = "renamed to `Container` to avoid shadowing `std::boxed::Box`"
)]
pub type Box = Container;

impl Container {
    /// Creates an empty transparent box.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            style: SurfaceStyle {
                background: None,
                border: None,
                corner_radius: None,
                padding: None,
                backdrop_blur: None,
            },
            theme_background: None,
        }
    }

    /// Sets the optional background color, clearing any theme background token.
    pub fn set_background(&mut self, color: Option<Color>) {
        self.style.background = color;
        if color.is_some() {
            self.theme_background = None;
        }
    }

    /// Sets the optional theme background token resolved at paint time,
    /// clearing any explicit background color.
    ///
    /// Use this instead of `set_background(Some(theme.background()))` so the
    /// box follows live theme switches without manual updates.
    pub fn set_theme_background(&mut self, color: Option<ThemeColor>) {
        self.theme_background = color;
        if color.is_some() {
            self.style.background = None;
        }
    }

    /// Replaces the box's visual style.
    ///
    /// A style with an explicit `background` clears any theme background token.
    pub fn set_style(&mut self, style: SurfaceStyle) {
        self.style = style;
        if style.background.is_some() {
            self.theme_background = None;
        }
    }

    /// Returns the box's local visual style.
    #[must_use]
    pub const fn style(&self) -> SurfaceStyle {
        self.style
    }

    /// Returns this box with `color` as its background.
    #[must_use]
    pub fn with_background(mut self, color: Color) -> Self {
        self.style.background = Some(color);
        self.theme_background = None;
        self
    }

    /// Returns this box with its background resolved from the active theme at
    /// paint time.
    ///
    /// Unlike [`Self::with_background`], switching themes through
    /// `environment_mut().set_theme(...)` updates the painted fill
    /// automatically without rebuilding or manually mutating the box.
    #[must_use]
    pub const fn with_theme_background(mut self, color: ThemeColor) -> Self {
        self.theme_background = Some(color);
        self.style.background = None;
        self
    }

    /// Returns this box with a border.
    #[must_use]
    pub fn with_border(mut self, border: drawen_ui::Border) -> Self {
        self.style.border = Some(border);
        self
    }

    /// Returns this box with rounded corners of `radius` logical pixels.
    #[must_use]
    pub fn with_corner_radius(mut self, radius: f32) -> Self {
        self.style.corner_radius = Some(radius);
        self
    }

    /// Returns this box with an inset between its edge and direct child.
    #[must_use]
    pub fn with_padding(mut self, padding: drawen_core::Insets) -> Self {
        self.style.padding = Some(padding);
        self
    }

    /// Returns this box with a Kawase backdrop blur of `radius` logical pixels
    /// behind its surface.
    #[must_use]
    pub fn with_backdrop_blur(mut self, radius: f32) -> Self {
        self.style.backdrop_blur = Some(radius.max(0.0));
        self
    }
}

impl Widget for Container {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let padding = self
            .style
            .padding
            .or(context.style().padding)
            .unwrap_or(drawen_core::Insets::ZERO);
        let max = constraints.max();
        let child_max = size(
            (max.width() - padding.horizontal()).max(0.0),
            (max.height() - padding.vertical()).max(0.0),
        );
        let mut children = Vec::new();
        let content_size = if context.child_count() == 1 {
            let (id, layout) = context
                .layout_child(0, Constraints::loose(child_max))
                .expect("runtime child index is valid");
            children.push(ChildLayout::new(id, Point::new(padding.left, padding.top)));
            layout.size()
        } else {
            Size::ZERO
        };
        LayoutResult::with_children(
            constraints.constrain(size(
                content_size.width() + padding.horizontal(),
                content_size.height() + padding.vertical(),
            )),
            children,
        )
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("box")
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
        let theme = environment.theme();
        let radius = self
            .style
            .corner_radius
            .map(CornerRadii::all)
            .or(style.corner_radius)
            .unwrap_or(CornerRadii::ZERO);
        let corners = crate::glass::style_corners(radius, style, theme);
        let has_local_bg = self.style.background.is_some() || self.theme_background.is_some();
        let dss_gradient = (!has_local_bg)
            .then_some(style.background_gradient.as_ref())
            .flatten();
        if let Some(gradient) = dss_gradient {
            if let Some(blur) = self.style.backdrop_blur
                && blur > 0.0
            {
                context.backdrop_blur(bounds, corners, blur);
            }
            if radius == CornerRadii::ZERO {
                context.fill_gradient(bounds, std::sync::Arc::clone(gradient));
            } else {
                context.fill_rounded_gradient(bounds, corners, std::sync::Arc::clone(gradient));
            }
        } else {
            let background = self
                .style
                .background
                .or_else(|| self.theme_background.map(|token| token.resolve(theme)))
                .or(style.background);
            let is_window_bg = self.theme_background == Some(ThemeColor::Background);
            let painted_glass = if let Some(background) = background
                && !is_window_bg
            {
                crate::glass::try_paint_glass_panel_with_blur(
                    context,
                    bounds,
                    corners,
                    background,
                    self.style.backdrop_blur,
                    theme,
                )
            } else {
                false
            };
            if !painted_glass {
                if let Some(blur) = self.style.backdrop_blur
                    && blur > 0.0
                {
                    context.backdrop_blur(bounds, corners, blur);
                }
                if let Some(background) = background {
                    if radius == CornerRadii::ZERO {
                        context.fill_rect(bounds, background);
                    } else {
                        context.fill_rounded_rect(bounds, corners, background);
                    }
                }
            }
        }
        crate::glass::paint_surface_border(context, bounds, corners, self.style.border, style);
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("box layout sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use drawen_core::{Color, Constraints};
    use drawen_render::{DisplayCommand, DisplayList, PaintContext};
    use drawen_ui::{Border, DarkTheme, LightTheme, Theme, ThemeColor, UiEnvironment, UiRuntime};

    use super::Container;

    #[test]
    fn paints_a_rounded_surface_before_its_border() {
        let background = Color::rgba8(10, 20, 30, 255);
        let border = Border::new(2.0, Color::rgba8(40, 50, 60, 255));
        let mut runtime = UiRuntime::new(
            Container::new()
                .with_background(background)
                .with_corner_radius(6.0)
                .with_border(border),
        );
        let mut display_list = DisplayList::new();

        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("box layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("box paint succeeds");

        assert!(matches!(
            display_list.commands(),
            [
                DisplayCommand::FillRoundedRect {
                    corners,
                    color,
                    ..
                },
                DisplayCommand::StrokeRoundedRect {
                    corners: stroke_corners,
                    width: 2.0,
                    color: border_color,
                    ..
                }
            ] if corners.radii == drawen_core::CornerRadii::all(6.0)
                && stroke_corners.radii == drawen_core::CornerRadii::all(6.0)
                && *color == background
                && *border_color == border.color
        ));
    }

    #[test]
    fn theme_background_follows_live_theme_switches() {
        let mut runtime = UiRuntime::with_environment(
            Container::new().with_theme_background(ThemeColor::Background),
            UiEnvironment::new(LightTheme),
        );
        let size = Constraints::tight(drawen_core::Size::new(24.0, 24.0).expect("valid size"))
            .expect("valid constraints");
        runtime.layout(size).expect("box layout succeeds");

        let fill_color = |runtime: &mut UiRuntime| {
            let mut list = DisplayList::new();
            runtime
                .paint(&mut PaintContext::new(&mut list))
                .expect("box paint succeeds");
            list.commands()
                .iter()
                .find_map(|command| match command {
                    DisplayCommand::FillRect { color, .. } => Some(*color),
                    _ => None,
                })
                .expect("box paints a fill rect")
        };

        assert_eq!(fill_color(&mut runtime), LightTheme.background());
        runtime.environment_mut().set_theme(DarkTheme);
        runtime.layout(size).expect("relayout succeeds");
        assert_eq!(fill_color(&mut runtime), DarkTheme.background());
    }

    #[test]
    fn explicit_and_theme_backgrounds_replace_each_other() {
        let explicit = Color::rgba8(12, 34, 56, 255);
        let mut b = Container::new()
            .with_theme_background(ThemeColor::Surface)
            .with_background(explicit);
        assert_eq!(b.style().background, Some(explicit));
        assert_eq!(b.theme_background, None);

        b.set_theme_background(Some(ThemeColor::Accent));
        assert_eq!(b.style().background, None);
        assert_eq!(b.theme_background, Some(ThemeColor::Accent));

        b.set_background(Some(explicit));
        assert_eq!(b.style().background, Some(explicit));
        assert_eq!(b.theme_background, None);
    }

    #[test]
    fn backdrop_blur_records_before_fill_and_skips_when_zero() {
        let background = Color::rgba8(255, 255, 255, 128);
        let size = Constraints::tight(drawen_core::Size::new(32.0, 24.0).expect("valid size"))
            .expect("valid constraints");

        let mut runtime = UiRuntime::new(
            Container::new()
                .with_background(background)
                .with_corner_radius(8.0)
                .with_backdrop_blur(10.0),
        );
        let mut display_list = DisplayList::new();
        runtime.layout(size).expect("box layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("box paint succeeds");

        assert!(matches!(
            display_list.commands(),
            [
                DisplayCommand::BackdropBlur {
                    corners,
                    radius,
                    ..
                },
                DisplayCommand::FillRoundedRect { .. }
            ] if corners.radii == drawen_core::CornerRadii::all(8.0)
                && (*radius - 10.0).abs() <= f32::EPSILON
        ));

        let mut zero_runtime = UiRuntime::new(
            Container::new()
                .with_background(background)
                .with_backdrop_blur(0.0),
        );
        let mut zero_list = DisplayList::new();
        zero_runtime.layout(size).expect("box layout succeeds");
        zero_runtime
            .paint(&mut PaintContext::new(&mut zero_list))
            .expect("box paint succeeds");
        assert!(
            !zero_list
                .commands()
                .iter()
                .any(|command| matches!(command, DisplayCommand::BackdropBlur { .. }))
        );
    }

    #[test]
    fn dss_gradients_per_side_borders_box_shadow_squircle_and_glass_paint_in_order() {
        let sheet = drawen_ui::StyleSheet::parse(
            r"
                box {
                    background: linear-gradient(180deg in oklab, rgba(255, 255, 255, 0.2), rgba(0, 0, 0, 0.4));
                    border-radius: 14px;
                    border-squircle: 4;
                    border-top: 1px solid rgba(255, 255, 255, 0.35);
                    border-bottom: 1px solid rgba(0, 0, 0, 0.5);
                    backdrop-filter: blur(16px) saturate(1.4) brightness(1.05);
                    backdrop-refraction: 8px;
                    backdrop-chromatic: 1.5px;
                    box-shadow:
                        0 8px 20px rgba(0, 0, 0, 0.4),
                        inset 0 1px 0 rgba(255, 255, 255, 0.3);
                }
            ",
        )
        .expect("valid DSS");
        let mut env = UiEnvironment::default();
        env.set_stylesheet(Some(sheet));
        let mut runtime = UiRuntime::with_environment(Container::new(), env);
        let size = Constraints::tight(super::size(120.0, 60.0)).expect("valid constraints");
        let mut list = DisplayList::new();
        runtime.layout(size).expect("layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");

        let commands = list.commands();
        let is_squircle_4 = |sq: f32| (sq - 4.0).abs() < 1e-5;
        // Order: outer Shadow -> BackdropBlur -> FillGradient -> per-side clipped borders -> InsetShadow.
        let shadow_pos = commands
            .iter()
            .position(|c| matches!(c, DisplayCommand::Shadow { corners, blur, .. } if is_squircle_4(corners.squircle) && (*blur - 20.0).abs() < 1e-5))
            .expect("outer box-shadow");
        let backdrop_pos = commands
            .iter()
            .position(|c| matches!(c, DisplayCommand::BackdropBlur { corners, radius, refraction, chromatic, saturation, brightness, .. }
                if is_squircle_4(corners.squircle)
                    && (*radius - 16.0).abs() < 1e-5
                    && (*refraction - 8.0).abs() < 1e-5
                    && (*chromatic - 1.5).abs() < 1e-5
                    && (*saturation - 1.4).abs() < 1e-5
                    && (*brightness - 1.05).abs() < 1e-5))
            .expect("backdrop filter");
        let grad_pos = commands
            .iter()
            .position(|c| matches!(c, DisplayCommand::FillGradient { corners, gradient, .. }
                if is_squircle_4(corners.squircle) && gradient.space() == drawen_render::GradientSpace::Oklab))
            .expect("gradient fill");
        let border_strokes = commands
            .iter()
            .filter(|c| matches!(c, DisplayCommand::StrokeRoundedRect { corners, .. } if is_squircle_4(corners.squircle)))
            .count();
        let inset_pos = commands
            .iter()
            .position(|c| matches!(c, DisplayCommand::InsetShadow(s) if is_squircle_4(s.corners.squircle) && (s.offset.y - 1.0).abs() < 1e-5))
            .expect("inset shadow");

        assert!(shadow_pos < backdrop_pos);
        assert!(backdrop_pos < grad_pos);
        assert_eq!(
            border_strokes, 2,
            "top and bottom borders each emit one clipped stroke"
        );
        assert!(grad_pos < inset_pos);
    }
}
