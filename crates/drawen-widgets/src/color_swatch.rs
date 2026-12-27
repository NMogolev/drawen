//! A small color preview surface with a checkerboard behind alpha.

use drawen_core::{Color, Constraints, CornerRadii, Rect, Size};
use drawen_render::PaintContext;
use drawen_ui::{
    Accessibility, AccessibilityRole, DssStyle, LayoutContext, LayoutResult, Property,
    PropertyRegistration, StyleTarget, UiEnvironment, Widget,
};

const DEFAULT_SIDE: f32 = 24.0;
const CHECKER_CELL: f32 = 6.0;
const CHECKER_GRAY: Color = Color::rgba(0.8, 0.8, 0.8, 1.0);

/// A compact square that previews a color, including its alpha.
///
/// A checkerboard shows through translucent colors so alpha is visible instead
/// of blending into whatever sits behind the widget. The color is a
/// [`Property`]: bind application state with
/// `runtime.bind(&swatch.color(), &state.tint)`; every write clamps components
/// into `0.0..=1.0`. The swatch is decorative and never takes focus.
pub struct ColorSwatch {
    color: Property<Color>,
    natural: Size,
    corner_radius: Option<f32>,
}

impl ColorSwatch {
    /// Creates a 24x24 swatch previewing `color`.
    #[must_use]
    pub fn new(color: Color) -> Self {
        Self {
            color: Property::normalized(color, normalize_color),
            natural: size(DEFAULT_SIDE, DEFAULT_SIDE),
            corner_radius: None,
        }
    }

    /// Returns this swatch with an explicit natural size.
    #[must_use]
    pub fn with_size(mut self, width: f32, height: f32) -> Self {
        self.natural = size(width.max(0.0), height.max(0.0));
        self
    }

    /// Returns this swatch with an explicit corner radius.
    #[must_use]
    pub const fn with_corner_radius(mut self, radius: f32) -> Self {
        self.corner_radius = Some(radius);
        self
    }

    /// Returns the color property shared with this swatch.
    ///
    /// Every write clamps components into `0.0..=1.0` (non-finite components
    /// become zero), including `UiRuntime::bind` copies. Bind state with
    /// `runtime.bind(&swatch.color(), &state.tint)` and read the scalar with
    /// `swatch.color().get()`.
    pub fn color(&self) -> Property<Color> {
        self.color.clone()
    }

    /// Replaces the previewed color, clamping its components.
    pub fn set_color(&mut self, color: Color) {
        self.color.set(color);
    }
}

impl Widget for ColorSwatch {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.paint(&self.color);
    }

    fn layout(
        &mut self,
        _context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        LayoutResult::new(constraints.constrain(self.natural))
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("color-swatch")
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
        let radius = style
            .corner_radius
            .or(self.corner_radius.map(CornerRadii::all))
            .unwrap_or(CornerRadii::all(2.0))
            .clamped(bounds.size.width().min(bounds.size.height()) / 2.0);
        let border = style.border.map_or(theme.border(), |border| border.color);
        if theme.glass_material().is_glass() {
            paint_checkerboard(context, bounds);
            let corners = crate::glass::glass_corners(radius, theme);
            crate::glass::try_paint_glass_control(
                context,
                bounds,
                corners,
                self.color.get(),
                theme,
            );
            context.stroke_rounded_rect(bounds, corners, 1.0, border);
        } else {
            paint_color_swatch(context, bounds, self.color.get(), radius, border);
        }
    }

    fn accessibility(&self) -> Accessibility {
        Accessibility::new(AccessibilityRole::Image).with_value(format_hex(self.color.get()))
    }
}

/// Paints a color over a checkerboard so translucent colors stay readable.
///
/// Shared by [`ColorSwatch`] and the color picker's preview surfaces. The
/// checkerboard is clipped to `rect`; the color and border follow `radius`.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
pub(crate) fn paint_color_swatch(
    context: &mut PaintContext<'_>,
    rect: Rect,
    color: Color,
    radius: CornerRadii,
    border: Color,
) {
    if rect.size.width() <= 0.0 || rect.size.height() <= 0.0 {
        return;
    }
    paint_checkerboard(context, rect);
    context.fill_rounded_rect(rect, radius, color);
    context.stroke_rounded_rect(rect, radius, 1.0, border);
}

/// Paints a white-and-gray checkerboard clipped to `rect`, the standard
/// backdrop that makes alpha visible.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
pub(crate) fn paint_checkerboard(context: &mut PaintContext<'_>, rect: Rect) {
    if rect.size.width() <= 0.0 || rect.size.height() <= 0.0 {
        return;
    }
    context.with_clip(rect, |context| {
        context.fill_rect(rect, Color::WHITE);
        let columns = (rect.size.width() / CHECKER_CELL).ceil() as usize;
        let rows = (rect.size.height() / CHECKER_CELL).ceil() as usize;
        for row in 0..rows {
            for column in 0..columns {
                if (row + column) % 2 == 1 {
                    let x = rect.origin.x + column as f32 * CHECKER_CELL;
                    let y = rect.origin.y + row as f32 * CHECKER_CELL;
                    let cell = Rect::new(
                        drawen_core::Point::new(x, y),
                        size(
                            CHECKER_CELL.min(rect.right() - x),
                            CHECKER_CELL.min(rect.bottom() - y),
                        ),
                    );
                    context.fill_rect(cell, CHECKER_GRAY);
                }
            }
        }
    });
}

/// Clamps color components into `0.0..=1.0`; non-finite components become zero.
pub(crate) fn normalize_color(color: Color) -> Color {
    Color::rgba(
        normalize_component(color.red),
        normalize_component(color.green),
        normalize_component(color.blue),
        normalize_component(color.alpha),
    )
}

fn normalize_component(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Formats a color as `#RRGGBBAA`.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn format_hex(color: Color) -> String {
    let color = normalize_color(color);
    format!(
        "#{:02X}{:02X}{:02X}{:02X}",
        (color.red * 255.0).round() as u8,
        (color.green * 255.0).round() as u8,
        (color.blue * 255.0).round() as u8,
        (color.alpha * 255.0).round() as u8,
    )
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("color swatch sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use drawen_render::{DisplayCommand, DisplayList};
    use drawen_ui::UiRuntime;

    use super::*;

    #[test]
    fn layout_defaults_to_a_square_and_respects_constraints() {
        let swatch = ColorSwatch::new(Color::BLACK);
        let mut runtime = UiRuntime::new(swatch);
        assert_eq!(
            runtime
                .layout(Constraints::UNBOUNDED)
                .expect("layout succeeds")
                .size(),
            size(24.0, 24.0)
        );

        let swatch = ColorSwatch::new(Color::BLACK).with_size(40.0, 16.0);
        let mut runtime = UiRuntime::new(swatch);
        assert_eq!(
            runtime
                .layout(Constraints::UNBOUNDED)
                .expect("layout succeeds")
                .size(),
            size(40.0, 16.0)
        );
    }

    #[test]
    fn bound_color_follows_application_state_and_normalizes() {
        let state = Property::new(Color::rgb(1.0, 0.0, 0.0));
        let swatch = ColorSwatch::new(Color::BLACK);
        let color = swatch.color();
        let mut runtime = UiRuntime::new(swatch);
        let _binding = runtime.bind(&color, &state);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        assert_eq!(color.get(), Color::rgb(1.0, 0.0, 0.0));

        state.set(Color::rgba(2.0, -1.0, f32::NAN, 0.5));
        assert_eq!(color.get(), Color::rgba(1.0, 0.0, 0.0, 0.5));
    }

    #[test]
    fn paint_records_the_checkerboard_and_the_color_fill() {
        let swatch = ColorSwatch::new(Color::rgba(1.0, 0.0, 0.0, 0.5));
        let mut runtime = UiRuntime::new(swatch);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        let fills = list
            .commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::FillRect { .. }))
            .count();
        // A 24x24 swatch holds a 4x4 checkerboard: white base plus 8 gray cells.
        assert_eq!(fills, 9);
        assert!(list.commands().iter().any(|command| matches!(
            command,
            DisplayCommand::FillRoundedRect { color, .. } if *color == Color::rgba(1.0, 0.0, 0.0, 0.5)
        )));
    }

    #[test]
    fn accessibility_reports_the_hex_value() {
        let swatch = ColorSwatch::new(Color::rgba8(0x12, 0x34, 0x56, 0x78));
        assert_eq!(swatch.accessibility().value.as_deref(), Some("#12345678"));
    }
}
