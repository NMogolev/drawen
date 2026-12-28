use drawen_core::{Color, Constraints, CornerRadii, Insets, Point, Rect, Size};
use drawen_render::PaintContext;
use drawen_ui::{
    ChildLayout, DssStyle, LayoutContext, LayoutResult, StyleTarget, SurfaceStyle, UiEnvironment,
    Widget, paint_glass_surface_with_tint, tint_surface,
};

const DEFAULT_ELEVATION: f32 = 6.0;

/// Locally overridable visual properties for a [`Card`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CardStyle {
    /// Surface fill, border, corner radius, and padding.
    pub surface: SurfaceStyle,
    /// Shadow elevation in logical pixels. Zero disables the shadow.
    pub elevation: f32,
    /// Base shadow color. Its alpha is scaled by each shadow layer.
    pub shadow_color: Option<Color>,
}

/// A raised single-child surface for grouping related content.
///
/// Cards combine a rounded surface, optional border, padding, and a soft
/// multi-layer shadow. They are decorative containers and do not receive
/// pointer input themselves.
pub struct Card {
    style: CardStyle,
}

impl Card {
    /// Creates a card with a soft shadow and twelve pixels of padding.
    #[must_use]
    pub fn new() -> Self {
        Self {
            style: CardStyle {
                surface: SurfaceStyle {
                    background: None,
                    border: None,
                    corner_radius: None,
                    padding: Some(Insets::all(12.0)),
                    backdrop_blur: None,
                },
                elevation: DEFAULT_ELEVATION,
                shadow_color: None,
            },
        }
    }

    /// Replaces the card's local visual style.
    pub fn set_style(&mut self, style: CardStyle) {
        self.style = style;
    }

    /// Returns the card's local visual style.
    #[must_use]
    pub const fn style(&self) -> CardStyle {
        self.style
    }

    /// Returns this card with `style` applied locally.
    #[must_use]
    pub fn with_style(mut self, style: CardStyle) -> Self {
        self.set_style(style);
        self
    }

    /// Returns this card with an explicit background color.
    #[must_use]
    pub const fn with_background(mut self, color: Color) -> Self {
        self.style.surface.background = Some(color);
        self
    }

    /// Returns this card with a border.
    #[must_use]
    pub const fn with_border(mut self, border: drawen_ui::Border) -> Self {
        self.style.surface.border = Some(border);
        self
    }

    /// Returns this card with rounded corners of `radius` logical pixels.
    #[must_use]
    pub const fn with_corner_radius(mut self, radius: f32) -> Self {
        self.style.surface.corner_radius = Some(radius);
        self
    }

    /// Returns this card with an inset between its edge and direct child.
    #[must_use]
    pub const fn with_padding(mut self, padding: Insets) -> Self {
        self.style.surface.padding = Some(padding);
        self
    }

    /// Returns this card with a Kawase backdrop blur of `radius` logical pixels
    /// behind its surface.
    #[must_use]
    pub const fn with_backdrop_blur(mut self, radius: f32) -> Self {
        self.style.surface.backdrop_blur = Some(radius.max(0.0));
        self
    }

    /// Returns this card with an explicit shadow elevation.
    #[must_use]
    pub const fn with_elevation(mut self, elevation: f32) -> Self {
        self.style.elevation = elevation.max(0.0);
        self
    }

    /// Returns this card with an explicit shadow color.
    #[must_use]
    pub const fn with_shadow_color(mut self, color: Color) -> Self {
        self.style.shadow_color = Some(color);
        self
    }
}

impl Default for Card {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for Card {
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
        let style = context.style();
        let padding = self
            .style
            .surface
            .padding
            .or(style.padding)
            .unwrap_or(Insets::all(12.0));
        let max = constraints.max();
        let child_max = size(
            (max.width() - padding.horizontal()).max(0.0),
            (max.height() - padding.vertical()).max(0.0),
        );
        let mut children = Vec::new();
        let child_size = if context.child_count() == 1 {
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
                child_size.width() + padding.horizontal(),
                child_size.height() + padding.vertical(),
            )),
            children,
        )
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("card")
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
            .surface
            .corner_radius
            .map(CornerRadii::all)
            .or(style.corner_radius)
            .unwrap_or_else(|| CornerRadii::all(theme.corner_radius()));
        let corners = crate::glass::style_corners(radius, style, theme);
        let elevation = self.style.elevation;
        let dss_gradient = self
            .style
            .surface
            .background
            .is_none()
            .then_some(style.background_gradient.as_ref())
            .flatten();
        if let Some(gradient) = dss_gradient {
            let shadow = self.style.shadow_color.unwrap_or_else(|| theme.shadow());
            context.draw_elevation(bounds, corners, elevation, shadow);
            if let Some(blur) = self.style.surface.backdrop_blur
                && blur > 0.0
            {
                context.backdrop_blur(bounds, corners, blur);
            }
            context.fill_rounded_gradient(bounds, corners, std::sync::Arc::clone(gradient));
            crate::glass::paint_surface_border(
                context,
                bounds,
                corners,
                self.style.surface.border,
                style,
            );
            return;
        }
        let background = self
            .style
            .surface
            .background
            .or(style.background)
            .unwrap_or_else(|| theme.raised_surface());
        let material = theme.glass_material();
        if material.is_glass() {
            let mut spec = material.with_elevation(elevation);
            if let Some(blur) = self.style.surface.backdrop_blur {
                spec = spec.with_blur_radius(blur);
            }
            if let Some(squircle) = style.corner_squircle {
                spec = spec.with_squircle(squircle);
            }
            paint_glass_surface_with_tint(context, bounds, corners, background, spec, theme);
            crate::glass::paint_surface_border(
                context,
                bounds,
                corners,
                self.style.surface.border,
                style,
            );
            return;
        }
        let shadow = self.style.shadow_color.unwrap_or_else(|| theme.shadow());
        context.draw_elevation(bounds, corners, elevation, shadow);
        if let Some(blur) = self.style.surface.backdrop_blur
            && blur > 0.0
        {
            context.backdrop_blur(bounds, corners, blur);
        }
        // Dark palettes tint raised surfaces with elevation so depth reads
        // even where the shadow falls on nothing; light palettes stay flat.
        let background = tint_surface(background, theme.elevation_tint(elevation));
        context.fill_rounded_rect(bounds, corners, background);
        crate::glass::paint_surface_border(
            context,
            bounds,
            corners,
            self.style.surface.border,
            style,
        );
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("card sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use drawen_render::{DisplayCommand, DisplayList};
    use drawen_ui::{DarkTheme, LightTheme, Theme, UiRuntime};

    use super::*;

    #[test]
    fn paints_shadow_layers_before_the_card_surface() {
        let mut runtime = UiRuntime::new(Card::new().with_elevation(4.0));
        let mut display_list = DisplayList::new();
        runtime
            .layout(Constraints::tight(size(80.0, 40.0)).expect("valid constraints"))
            .expect("card layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("card paint succeeds");

        let commands = display_list.commands();
        assert_eq!(commands.len(), 4, "three shadow layers, then the surface");
        assert!(
            commands[..3]
                .iter()
                .all(|command| matches!(command, DisplayCommand::Shadow { .. }))
        );
        assert!(matches!(
            commands.last(),
            Some(DisplayCommand::FillRoundedRect { .. })
        ));
    }

    #[test]
    fn elevation_tints_the_surface_only_where_the_theme_opts_in() {
        fn paint_background(theme: impl Theme + 'static, elevation: f32) -> Color {
            let mut runtime = UiRuntime::with_environment(
                Card::new().with_elevation(elevation),
                UiEnvironment::new(theme),
            );
            runtime
                .layout(Constraints::tight(size(80.0, 40.0)).expect("valid constraints"))
                .expect("card layout succeeds");
            let mut display_list = DisplayList::new();
            runtime
                .paint(&mut PaintContext::new(&mut display_list))
                .expect("card paint succeeds");
            let Some(DisplayCommand::FillRoundedRect { color, .. }) =
                display_list.commands().last()
            else {
                panic!("the card surface is painted");
            };
            *color
        }

        // The dark palette brightens the raised surface with elevation.
        let dark = paint_background(DarkTheme, 4.0);
        let expected = tint_surface(DarkTheme.raised_surface(), DarkTheme.elevation_tint(4.0));
        assert_eq!(dark, expected);
        assert_ne!(dark, DarkTheme.raised_surface());

        // The light palette keeps the surface untinted at every height.
        for elevation in [0.0, 4.0, 24.0] {
            assert_eq!(
                paint_background(LightTheme, elevation),
                LightTheme.raised_surface()
            );
        }
    }

    #[test]
    fn glass_theme_paints_frosted_card_while_dark_theme_stays_solid() {
        let bounds = Constraints::tight(size(120.0, 64.0)).expect("valid constraints");

        let mut solid_runtime =
            UiRuntime::with_environment(Card::new(), UiEnvironment::new(DarkTheme));
        solid_runtime.layout(bounds).expect("solid layout");
        let mut solid_list = DisplayList::new();
        solid_runtime
            .paint(&mut PaintContext::new(&mut solid_list))
            .expect("solid paint");
        assert!(!solid_list.commands().iter().any(|c| matches!(
            c,
            DisplayCommand::BackdropBlur { .. } | DisplayCommand::FillGradient { .. }
        )));

        let glass = drawen_ui::GlassTheme::frosted(DarkTheme);
        let mut glass_runtime = UiRuntime::with_environment(Card::new(), UiEnvironment::new(glass));
        glass_runtime.layout(bounds).expect("glass layout");
        let mut glass_list = DisplayList::new();
        glass_runtime
            .paint(&mut PaintContext::new(&mut glass_list))
            .expect("glass paint");
        assert!(
            glass_list
                .commands()
                .iter()
                .any(|c| matches!(c, DisplayCommand::BackdropBlur { radius, .. } if *radius > 0.0))
        );
        assert!(glass_list.commands().iter().any(|c| matches!(
            c,
            DisplayCommand::FillGradient { corners, gradient, .. }
                if corners.squircle > 2.0
                    && gradient.stops().iter().all(|stop| stop.color.alpha < 1.0)
        )));
    }
}
