//! A discrete or gradient level meter with semantic warning/danger thresholds.

use drawen_core::{Color, Constraints, Point, Rect, Size};
use drawen_render::{Gradient, GradientStop, PaintContext};
use drawen_ui::{
    Accessibility, AccessibilityRole, DssStyle, LayoutContext, LayoutResult, Property,
    PropertyRegistration, StyleTarget, UiEnvironment, Widget,
};

const DEFAULT_WIDTH: f32 = 200.0;
const DEFAULT_HEIGHT: f32 = 10.0;
const DEFAULT_SEGMENTS: usize = 12;
const SEGMENT_GAP: f32 = 3.0;

/// A convenience alias for [`Meter`].
pub type LevelBar = Meter;

/// Visual style of a [`Meter`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MeterStyle {
    /// Continuous bar painted with a semantic gradient up to the current level.
    #[default]
    Gradient,
    /// Discrete segments filled up to the current level.
    Discrete,
}

/// A read-only level indicator for volume, CPU, memory, or disk usage with
/// configurable `warning` and `danger` thresholds (normalized to `0.0..=1.0`).
pub struct Meter {
    value: Property<f32>,
    style: MeterStyle,
    segments: usize,
    warning_threshold: f32,
    danger_threshold: f32,
    label: Option<String>,
    size: Size,
}

impl Meter {
    /// Creates a gradient meter initialized to `value` (clamped to `0.0..=1.0`).
    #[must_use]
    pub fn new(value: f32) -> Self {
        Self {
            value: Property::normalized(normalize_unit(value), normalize_unit),
            style: MeterStyle::Gradient,
            segments: DEFAULT_SEGMENTS,
            warning_threshold: 0.70,
            danger_threshold: 0.90,
            label: None,
            size: Size::ZERO,
        }
    }

    /// Selects continuous gradient or discrete segmented rendering.
    #[must_use]
    pub const fn with_style(mut self, style: MeterStyle) -> Self {
        self.style = style;
        self
    }

    /// Sets the number of discrete segments (used when style is [`MeterStyle::Discrete`]).
    #[must_use]
    pub fn with_segments(mut self, segments: usize) -> Self {
        self.segments = segments.max(2);
        self
    }

    /// Sets the normalized warning and danger thresholds in `0.0..=1.0`.
    #[must_use]
    pub fn with_thresholds(mut self, warning: f32, danger: f32) -> Self {
        let w = normalize_unit(warning);
        let d = normalize_unit(danger);
        self.warning_threshold = w.min(d);
        self.danger_threshold = w.max(d);
        self
    }

    /// Sets an accessible label.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns the shared normalized value property (`0.0..=1.0`).
    pub fn value(&self) -> Property<f32> {
        self.value.clone()
    }

    /// Replaces the normalized value (`0.0..=1.0`).
    pub fn set_value(&mut self, value: f32) {
        self.value.set(value);
    }

    /// Returns the warning threshold.
    #[must_use]
    pub const fn warning_threshold(&self) -> f32 {
        self.warning_threshold
    }

    /// Returns the danger threshold.
    #[must_use]
    pub const fn danger_threshold(&self) -> f32 {
        self.danger_threshold
    }

    /// Resolves the semantic color for a normalized level `t` in `0.0..=1.0`.
    #[must_use]
    pub fn color_for_level(&self, t: f32, theme: &dyn drawen_ui::Theme) -> Color {
        if t >= self.danger_threshold {
            theme.danger()
        } else if t >= self.warning_threshold {
            theme.warning()
        } else {
            theme.success()
        }
    }
}

impl Default for Meter {
    fn default() -> Self {
        Self::new(0.0)
    }
}

impl Widget for Meter {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.paint(&self.value);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("meter")
    }

    fn layout(
        &mut self,
        _context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width().min(DEFAULT_WIDTH)
        } else {
            DEFAULT_WIDTH
        };
        let height = if max.height().is_finite() {
            max.height().min(DEFAULT_HEIGHT)
        } else {
            DEFAULT_HEIGHT
        };
        self.size = constraints.constrain(size(width, height));
        LayoutResult::new(self.size)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.paint_styled(context, environment, bounds, &DssStyle::default());
    }

    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        let theme = environment.theme();
        let value = normalize_unit(self.value.get());
        let radius = style.corner_radius_or(bounds.size.height() / 2.0);
        let track_color = theme.border().with_alpha(0.45);

        match self.style {
            MeterStyle::Gradient => {
                if !crate::glass::try_paint_glass_control(
                    context,
                    bounds,
                    radius,
                    track_color,
                    theme,
                ) {
                    context.fill_rounded_rect(bounds, radius, track_color);
                }
                let fill_w = bounds.size.width() * value;
                if fill_w > 0.5 {
                    let clip = Rect::new(bounds.origin, size(fill_w, bounds.size.height()));
                    let stops = vec![
                        GradientStop::new(0.0, theme.success()),
                        GradientStop::new(self.warning_threshold, theme.warning()),
                        GradientStop::new(self.danger_threshold, theme.danger()),
                    ];
                    context.with_clip(clip, |context| {
                        context.fill_rounded_gradient(
                            bounds,
                            radius,
                            Gradient::linear(90.0, stops),
                        );
                    });
                }
            }
            MeterStyle::Discrete => {
                let count = self.segments.max(2);
                let total_gap = SEGMENT_GAP * (count - 1) as f32;
                let seg_w = ((bounds.size.width() - total_gap) / count as f32).max(1.0);
                let seg_radius = (seg_w / 2.0).min(bounds.size.height() / 2.0);
                let lit = (value * count as f32).round() as usize;
                for index in 0..count {
                    let x = bounds.origin.x + index as f32 * (seg_w + SEGMENT_GAP);
                    let seg_rect = Rect::new(
                        Point::new(x, bounds.origin.y),
                        size(seg_w, bounds.size.height()),
                    );
                    let level = (index + 1) as f32 / count as f32;
                    let color = if index < lit {
                        self.color_for_level(level, theme)
                    } else {
                        track_color
                    };
                    context.fill_rounded_rect(seg_rect, seg_radius, color);
                }
            }
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }

    fn accessibility(&self) -> Accessibility {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let percent = (self.value.get() * 100.0).round() as u32;
        let accessibility = Accessibility::new(AccessibilityRole::ProgressIndicator)
            .with_value(format!("{percent}%"));
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility,
        }
    }
}

fn normalize_unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0)).expect("meter sizes are non-negative and finite")
}

#[cfg(test)]
mod tests {
    use drawen_render::DisplayList;
    use drawen_ui::{DarkTheme, Theme, UiRuntime};

    use super::*;

    #[test]
    fn normalizes_values_and_resolves_threshold_colors() {
        let meter = Meter::new(1.5).with_thresholds(0.6, 0.85);
        assert!((meter.value().get() - 1.0).abs() < f32::EPSILON);
        let theme = DarkTheme;
        assert_eq!(meter.color_for_level(0.3, &theme), theme.success());
        assert_eq!(meter.color_for_level(0.65, &theme), theme.warning());
        assert_eq!(meter.color_for_level(0.9, &theme), theme.danger());
    }

    #[test]
    fn discrete_meter_paints_one_rect_per_segment() {
        let meter = Meter::new(0.5)
            .with_style(MeterStyle::Discrete)
            .with_segments(10);
        let mut runtime = UiRuntime::new(meter);
        runtime
            .layout(Constraints::loose(size(200.0, 20.0)))
            .expect("layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        assert_eq!(list.commands().len(), 10);
    }
}
