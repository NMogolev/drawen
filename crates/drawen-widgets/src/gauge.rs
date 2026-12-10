//! A radial gauge: a value arc over a swept track with ticks and a needle.

use std::cell::RefCell;

use drawen_core::{Color, Constraints, Point, Rect, Size};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityRole, DssStyle, LayoutContext, LayoutResult, Property,
    PropertyRegistration, StyleTarget, UiEnvironment, Widget,
};

use crate::arc::{ArcCache, ArcKey, ArcSpec, quantize01, raster_side};
use crate::plot::{format_tick, paint_segment};

/// Default side when the offered space is unbounded.
const DEFAULT_SIDE: f32 = 200.0;
/// Default arc sweep in degrees; the remaining gap sits at the bottom.
const DEFAULT_SWEEP: f32 = 270.0;
/// Default number of tick marks, including both arc ends.
const DEFAULT_TICKS: usize = 5;
/// Upper bound for tick marks.
const MAX_TICKS: usize = 24;

/// Statistics for the gauge raster cache.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GaugeCacheStats {
    /// Paints that reused the cached raster.
    pub hits: u64,
    /// Paints that regenerated the raster.
    pub misses: u64,
    /// Bytes currently held by the cached raster.
    pub bytes: usize,
}

/// A passive radial gauge over a finite `min..=max` range.
///
/// The swept arc starts at the lower left, runs clockwise over the top, and
/// leaves a gap centered at the bottom; [`Self::with_sweep`] tunes the sweep
/// in degrees. The value is a clamped [`Property<f64>`]: every write including
/// bind copies normalizes into `min..=max`, so bind application state with
/// `runtime.bind(&gauge.value(), &state.temperature)`. The gauge is passive —
/// no user-interaction signal; the property's `changed` fires on every
/// changed write.
///
/// [`Self::with_ticks`] paints radial marks along the arc, [`Self::with_needle`]
/// a pointer from the hub, and [`Self::with_units`] appends a unit suffix to
/// the centered value readout. The readout is shaped in layout, so bind the
/// value with `bind_layout` when the text must follow every write.
///
/// The track and value arcs render into one procedural raster capped at 256
/// pixels per side (a 256 KiB byte budget) with replacement eviction keyed by
/// the quantized value, colors, sweep, thickness, and size; ticks and the
/// needle stay native rotated rects, sharp at any size. [`Self::cache_stats`]
/// reports hits, misses, and bytes.
pub struct Gauge {
    min: f64,
    max: f64,
    value: Property<f64>,
    sweep: f32,
    ticks: usize,
    needle: bool,
    units: Option<String>,
    color: Option<Color>,
    track_color: Option<Color>,
    label: Option<String>,
    size: Size,
    readout: Option<TextLayout>,
    cache: RefCell<ArcCache>,
}

impl Gauge {
    /// Creates a gauge over `min..=max`, starting at `min`.
    ///
    /// # Panics
    ///
    /// Panics when the bounds are non-finite or `min >= max`.
    #[must_use]
    pub fn new(min: f64, max: f64) -> Self {
        assert!(
            min.is_finite() && max.is_finite() && min < max,
            "gauge bounds must be finite and increasing"
        );
        Self {
            min,
            max,
            value: Property::normalized(min, move |value: f64| {
                if value.is_finite() {
                    value.clamp(min, max)
                } else {
                    min
                }
            }),
            sweep: DEFAULT_SWEEP,
            ticks: DEFAULT_TICKS,
            needle: true,
            units: None,
            color: None,
            track_color: None,
            label: None,
            size: Size::ZERO,
            readout: None,
            cache: RefCell::new(ArcCache::default()),
        }
    }

    /// Creates a gauge over `min..=max` showing `value`.
    ///
    /// # Panics
    ///
    /// Panics when the bounds are invalid or `value` is non-finite.
    #[must_use]
    pub fn with_value(min: f64, max: f64, value: f64) -> Self {
        let mut gauge = Self::new(min, max);
        gauge.set_value(value);
        gauge
    }

    /// Returns the value property shared with this gauge.
    ///
    /// Every write is clamped into `min..=max` before it is stored, including
    /// `UiRuntime::bind` copies; a non-finite write falls back to `min`. The
    /// property's `changed` signal fires on every changed write.
    pub fn value(&self) -> Property<f64> {
        self.value.clone()
    }

    /// Sets the value, clamping it into `min..=max`.
    ///
    /// # Panics
    ///
    /// Panics when `value` is non-finite.
    pub fn set_value(&mut self, value: f64) {
        assert!(value.is_finite(), "gauge value must be finite");
        self.value.set(value);
    }

    /// Returns the inclusive lower bound.
    #[must_use]
    pub const fn min(&self) -> f64 {
        self.min
    }

    /// Returns the inclusive upper bound.
    #[must_use]
    pub const fn max(&self) -> f64 {
        self.max
    }

    /// Returns this gauge with an arc sweep in degrees, clamped to
    /// `60.0..=360.0`; a non-finite sweep falls back to 270.
    #[must_use]
    pub fn with_sweep(mut self, degrees: f32) -> Self {
        self.sweep = if degrees.is_finite() {
            degrees.clamp(60.0, 360.0)
        } else {
            DEFAULT_SWEEP
        };
        self
    }

    /// Returns the arc sweep in degrees.
    #[must_use]
    pub const fn sweep(&self) -> f32 {
        self.sweep
    }

    /// Returns this gauge with `count` tick marks including both arc ends,
    /// clamped to `0..=24`. One tick sits at the arc start.
    #[must_use]
    pub fn with_ticks(mut self, count: usize) -> Self {
        self.ticks = count.min(MAX_TICKS);
        self
    }

    /// Returns the number of tick marks.
    #[must_use]
    pub const fn ticks(&self) -> usize {
        self.ticks
    }

    /// Returns this gauge with or without the needle pointer.
    #[must_use]
    pub const fn with_needle(mut self, enabled: bool) -> Self {
        self.needle = enabled;
        self
    }

    /// Returns this gauge appending `units` to the centered value readout.
    #[must_use]
    pub fn with_units(mut self, units: impl Into<String>) -> Self {
        self.units = Some(units.into());
        self
    }

    /// Returns this gauge with an explicit value-arc color.
    #[must_use]
    pub const fn with_color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }

    /// Returns this gauge with an explicit track color.
    #[must_use]
    pub const fn with_track_color(mut self, color: Color) -> Self {
        self.track_color = Some(color);
        self
    }

    /// Returns this gauge with an accessible name.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns statistics for the gauge raster cache.
    #[must_use]
    pub fn cache_stats(&self) -> GaugeCacheStats {
        let (hits, misses, bytes) = self.cache.borrow().stats();
        GaugeCacheStats {
            hits,
            misses,
            bytes,
        }
    }

    /// The value's normalized position in `0.0..=1.0`.
    fn fraction(&self) -> f32 {
        #[allow(clippy::cast_possible_truncation)]
        let fraction = ((self.value.get() - self.min) / (self.max - self.min)) as f32;
        fraction.clamp(0.0, 1.0)
    }

    /// The arc start as a fraction of a turn clockwise from twelve o'clock,
    /// centering the unswept gap at the bottom.
    fn start_fraction(&self) -> f32 {
        0.5 + (1.0 - self.sweep / 360.0) / 2.0
    }
}

impl Widget for Gauge {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.value);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("gauge")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width()
        } else {
            DEFAULT_SIDE
        };
        let height = if max.height().is_finite() {
            max.height()
        } else {
            DEFAULT_SIDE
        };
        let side = width.min(height);
        self.size = constraints.constrain(size(side, side));

        let style = context.style();
        let theme = context.environment().theme();
        let font = context.environment().font_for(&style);
        let text_style = TextStyle::new_with_font(font, style.foreground_or(theme.foreground()));
        let step = (self.max - self.min) / 100.0;
        let mut text = format_tick(self.value.get(), step);
        if let Some(units) = &self.units {
            text.push(' ');
            text.push_str(units);
        }
        self.readout = Some(
            context
                .environment()
                .text_shaper()
                .layout(&text, &text_style, None),
        );
        LayoutResult::new(self.size)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.paint_styled(context, environment, bounds, &DssStyle::default());
    }

    #[allow(clippy::too_many_lines)]
    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        let theme = environment.theme();
        let diameter = bounds.size.width().min(bounds.size.height()).max(0.0);
        if diameter <= 0.0 {
            return;
        }
        let thickness = (diameter * 0.10).clamp(1.5, (diameter / 3.0).max(1.5));
        let outer = diameter / 2.0;
        let center = Point::new(
            bounds.origin.x + bounds.size.width() / 2.0,
            bounds.origin.y + bounds.size.height() / 2.0,
        );
        let active = self
            .color
            .or(style.accent)
            .unwrap_or_else(|| theme.accent());
        let track_base = self
            .track_color
            .or(style.background)
            .unwrap_or_else(|| theme.control_background());
        let track = track_base.with_alpha(track_base.alpha * 0.35);

        let start = self.start_fraction();
        let sweep = self.sweep / 360.0;
        let arcs = [
            ArcSpec {
                start,
                sweep,
                color: track,
            },
            ArcSpec {
                start,
                sweep: sweep * self.fraction(),
                color: active,
            },
        ];
        let side = raster_side(diameter);
        let thickness_fraction = thickness / outer;
        let mut key = ArcKey::new();
        key.add(side);
        key.add(quantize01(f64::from(thickness_fraction)));
        for arc in &arcs {
            key.add_arc(arc);
        }
        let image = self
            .cache
            .borrow_mut()
            .raster(key.finish(), side, thickness_fraction, &arcs);
        let destination = Rect::new(
            Point::new(
                bounds.origin.x + (bounds.size.width() - diameter) / 2.0,
                bounds.origin.y + (bounds.size.height() - diameter) / 2.0,
            ),
            size(diameter, diameter),
        );
        context.draw_image(image, destination);

        let foreground = style.foreground_or(theme.foreground());
        let muted = foreground.with_alpha(foreground.alpha * 0.55);
        let inner_edge = outer - thickness;

        // Tick marks: short radial segments just inside the ring.
        if self.ticks > 0 && inner_edge > 10.0 {
            for index in 0..self.ticks {
                #[allow(clippy::cast_precision_loss)]
                let along = if self.ticks == 1 {
                    0.0
                } else {
                    index as f32 / (self.ticks - 1) as f32
                };
                let theta =
                    -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * (start + sweep * along);
                let (sin, cos) = theta.sin_cos();
                let a = Point::new(
                    center.x + cos * (inner_edge - 2.0),
                    center.y + sin * (inner_edge - 2.0),
                );
                let b = Point::new(
                    center.x + cos * (inner_edge - 7.0),
                    center.y + sin * (inner_edge - 7.0),
                );
                paint_segment(context, a, b, 1.5, muted);
            }
        }

        // Needle and hub.
        if self.needle && inner_edge > 10.0 {
            let theta = -std::f32::consts::FRAC_PI_2
                + std::f32::consts::TAU * (start + sweep * self.fraction());
            let (sin, cos) = theta.sin_cos();
            let tip = Point::new(
                center.x + cos * (inner_edge - 6.0),
                center.y + sin * (inner_edge - 6.0),
            );
            paint_segment(context, center, tip, 2.5, foreground);
            let hub = 7.0_f32.min(inner_edge / 2.0);
            context.fill_rounded_rect(
                Rect::new(
                    Point::new(center.x - hub / 2.0, center.y - hub / 2.0),
                    size(hub, hub),
                ),
                hub / 2.0,
                foreground,
            );
        }

        // Centered readout below the hub, inside the bottom gap.
        if let Some(layout) = &self.readout {
            let y = (center.y + outer * 0.45)
                .min(bounds.origin.y + bounds.size.height() - layout.size().height());
            context.draw_text(
                layout.clone(),
                Point::new(center.x - layout.size().width() / 2.0, y),
            );
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }

    fn accessibility(&self) -> Accessibility {
        let accessibility = Accessibility::new(AccessibilityRole::ProgressIndicator)
            .with_numeric_value(self.value.get(), self.min, self.max);
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility,
        }
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0)).expect("gauge sizes are non-negative and finite")
}

#[cfg(test)]
mod tests {
    use drawen_render::{DisplayCommand, DisplayList};
    use drawen_ui::UiRuntime;

    use super::*;

    fn viewport(side: f32) -> Constraints {
        Constraints::tight(size(side, side)).expect("valid viewport constraints")
    }

    fn painted(gauge: Gauge, side: f32) -> (UiRuntime, DisplayList) {
        let mut runtime = UiRuntime::new(gauge);
        runtime
            .layout(viewport(side))
            .expect("gauge layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("gauge paint succeeds");
        (runtime, list)
    }

    fn images(list: &DisplayList) -> Vec<std::sync::Arc<drawen_render::RasterImage>> {
        list.commands()
            .iter()
            .filter_map(|command| match command {
                DisplayCommand::DrawImage { image, .. } => Some(std::sync::Arc::clone(image)),
                _ => None,
            })
            .collect()
    }

    fn fills(list: &DisplayList) -> usize {
        list.commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::FillRoundedRect { .. }))
            .count()
    }

    #[test]
    fn paints_one_raster_plus_ticks_needle_and_hub() {
        let (_, list) = painted(Gauge::with_value(0.0, 100.0, 40.0), 200.0);
        assert_eq!(images(&list).len(), 1);
        // Five ticks, one needle, one hub.
        assert_eq!(fills(&list), 7);
        let labels = list
            .commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::DrawText { .. }))
            .count();
        assert_eq!(labels, 1, "the value readout");
    }

    #[test]
    fn values_clamp_into_the_range_on_every_write() {
        let mut gauge = Gauge::with_value(0.0, 10.0, 99.0);
        assert_eq!(gauge.value().get(), 10.0);
        gauge.set_value(-5.0);
        assert_eq!(gauge.value().get(), 0.0);
        gauge.value().set(f64::NAN);
        assert_eq!(gauge.value().get(), 0.0);
        gauge.set_value(4.5);
        assert_eq!(gauge.value().get(), 4.5);
    }

    #[test]
    fn bound_value_follows_state_and_clamps() {
        let state = Property::new(25.0_f64);
        let gauge = Gauge::new(0.0, 100.0);
        let value = gauge.value();
        let mut runtime = UiRuntime::new(gauge);
        let _binding = runtime.bind(&value, &state);
        runtime
            .layout(viewport(200.0))
            .expect("gauge layout succeeds");
        assert_eq!(value.get(), 25.0);
        state.set(500.0);
        assert_eq!(value.get(), 100.0);
    }

    #[test]
    fn sweep_and_ticks_clamp() {
        let gauge = Gauge::new(0.0, 1.0).with_sweep(720.0).with_ticks(99);
        assert_eq!(gauge.sweep(), 360.0);
        assert_eq!(gauge.ticks(), MAX_TICKS);
        let gauge = Gauge::new(0.0, 1.0).with_sweep(10.0);
        assert_eq!(gauge.sweep(), 60.0);
        let gauge = Gauge::new(0.0, 1.0).with_sweep(f32::NAN);
        assert_eq!(gauge.sweep(), DEFAULT_SWEEP);
    }

    #[test]
    fn needle_and_ticks_can_be_disabled() {
        let (_, plain) = painted(
            Gauge::with_value(0.0, 100.0, 40.0)
                .with_needle(false)
                .with_ticks(0),
            200.0,
        );
        assert_eq!(fills(&plain), 0);
        assert_eq!(images(&plain).len(), 1);
    }

    #[test]
    fn repaint_reuses_the_raster_until_the_value_changes() {
        let gauge = Gauge::with_value(0.0, 100.0, 40.0);
        let value = gauge.value();
        let (mut runtime, first) = painted(gauge, 200.0);
        let mut second = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut second))
            .expect("gauge repaint succeeds");
        assert!(std::sync::Arc::ptr_eq(
            &images(&first)[0],
            &images(&second)[0]
        ));
        value.set(80.0);
        runtime.invalidate_paint();
        let mut third = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut third))
            .expect("gauge repaint succeeds");
        assert!(!std::sync::Arc::ptr_eq(
            &images(&first)[0],
            &images(&third)[0]
        ));
    }

    #[test]
    fn large_gauges_stay_inside_the_byte_budget() {
        let (_, list) = painted(Gauge::with_value(0.0, 100.0, 40.0), 2000.0);
        let images = images(&list);
        assert_eq!(images.len(), 1);
        assert!(images[0].width() <= crate::arc::MAX_SIDE);
        assert!(images[0].pixels().len() <= crate::arc::BUDGET);
    }

    #[test]
    fn accessibility_reports_the_value_and_range() {
        let gauge = Gauge::with_value(-20.0, 80.0, 30.0).with_label("Temperature");
        let accessibility = gauge.accessibility();
        assert_eq!(accessibility.numeric_value, Some(30.0));
        assert_eq!(accessibility.min_numeric_value, Some(-20.0));
        assert_eq!(accessibility.max_numeric_value, Some(80.0));
        assert_eq!(accessibility.label.as_deref(), Some("Temperature"));
    }

    #[test]
    #[should_panic(expected = "gauge bounds must be finite and increasing")]
    fn invalid_bounds_panic() {
        let _ = Gauge::new(10.0, 10.0);
    }
}
