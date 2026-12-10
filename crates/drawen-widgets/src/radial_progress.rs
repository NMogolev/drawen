//! A circular progress ring with determinate and indeterminate modes.

use std::cell::RefCell;
use std::time::Duration;

use drawen_core::{Color, Constraints, Point, Rect, Size};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityRole, AccessibilityState, DssStyle, LayoutContext, LayoutResult,
    Property, PropertyRegistration, StyleTarget, UiEnvironment, Widget,
};

use crate::arc::{ArcCache, ArcKey, ArcSpec, quantize01, raster_side};

/// Default diameter when the offered space is unbounded.
const DEFAULT_DIAMETER: f32 = 120.0;
/// The arc length of the indeterminate spinner, as a fraction of a turn.
const INDETERMINATE_SWEEP: f32 = 0.25;
/// Seconds per full indeterminate revolution.
const TURN_SECONDS: f32 = 1.2;

/// Statistics for the ring raster cache.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RadialProgressCacheStats {
    /// Paints that reused the cached raster.
    pub hits: u64,
    /// Paints that regenerated the raster.
    pub misses: u64,
    /// Bytes currently held by the cached raster.
    pub bytes: usize,
}

/// A circular progress indicator for determinate or indeterminate progress.
///
/// The ring paints a faint full track and an accent arc from twelve o'clock
/// clockwise. The progress is a clamped [`Property<Option<f32>>`]: `Some` is a
/// fraction normalized to `0.0..=1.0` on every write including bind copies,
/// and `None` means indeterminate — a rotating arc driven by
/// [`Widget::advance_animation`], so it freezes while hidden and schedules no
/// frames once determinate. Bind state with
/// `runtime.bind(&ring.value(), &state.fraction)`.
///
/// [`Self::with_percentage`] prints the rounded share in the center; the label
/// is shaped in layout, so bind the value with `bind_layout` when the text
/// must follow every write. The indicator is passive: no user-interaction
/// signal, and the property's `changed` fires on every write.
///
/// The display list has no path command, so the ring renders into one
/// procedural raster capped at 256 pixels per side (a 256 KiB byte budget)
/// with replacement eviction keyed by the quantized progress, colors,
/// thickness, and size; [`Self::cache_stats`] reports hits, misses, and bytes.
pub struct RadialProgress {
    progress: Property<Option<f32>>,
    thickness: Option<f32>,
    color: Option<Color>,
    track_color: Option<Color>,
    percentage: bool,
    label: Option<String>,
    phase: f32,
    size: Size,
    center_label: Option<TextLayout>,
    cache: RefCell<ArcCache>,
}

impl RadialProgress {
    /// Creates an indeterminate ring with the default diameter.
    #[must_use]
    pub fn new() -> Self {
        Self {
            progress: Property::normalized(None, |progress: Option<f32>| {
                progress.map(|value| {
                    if value.is_finite() {
                        value.clamp(0.0, 1.0)
                    } else {
                        0.0
                    }
                })
            }),
            thickness: None,
            color: None,
            track_color: None,
            percentage: false,
            label: None,
            phase: 0.0,
            size: Size::ZERO,
            center_label: None,
            cache: RefCell::new(ArcCache::default()),
        }
    }

    /// Creates a determinate ring showing `value` clamped to `0.0..=1.0`.
    ///
    /// # Panics
    ///
    /// Panics when `value` is non-finite.
    #[must_use]
    pub fn with_value(value: f32) -> Self {
        let mut ring = Self::new();
        ring.set_value(Some(value));
        ring
    }

    /// Returns the progress property shared with this ring.
    ///
    /// The stored value is `None` for indeterminate progress, or `Some`
    /// fraction clamped to `0.0..=1.0`. Every write is normalized, including
    /// `UiRuntime::bind` copies; a non-finite `Some` falls back to `0.0`. The
    /// property's `changed` signal fires on every changed write.
    pub fn value(&self) -> Property<Option<f32>> {
        self.progress.clone()
    }

    /// Sets the progress: `None` is indeterminate, `Some` clamps to
    /// `0.0..=1.0`.
    ///
    /// # Panics
    ///
    /// Panics when `value` is `Some` and non-finite.
    pub fn set_value(&mut self, value: Option<f32>) {
        if let Some(value) = value {
            assert!(value.is_finite(), "radial progress must be finite");
        }
        self.progress.set(value);
    }

    /// Returns this ring with an explicit thickness in logical pixels.
    /// The painted thickness clamps into `1.5..=diameter/3`.
    #[must_use]
    pub fn with_thickness(mut self, thickness: f32) -> Self {
        self.thickness = Some(thickness.max(0.0));
        self
    }

    /// Returns this ring with an explicit arc color.
    #[must_use]
    pub const fn with_color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }

    /// Returns this ring with an explicit track color.
    #[must_use]
    pub const fn with_track_color(mut self, color: Color) -> Self {
        self.track_color = Some(color);
        self
    }

    /// Returns this ring printing the rounded percentage in the center.
    #[must_use]
    pub const fn with_percentage(mut self, enabled: bool) -> Self {
        self.percentage = enabled;
        self
    }

    /// Returns this ring with an accessible name.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns the normalized indeterminate rotation phase in `0.0..1.0`.
    #[must_use]
    pub const fn phase(&self) -> f32 {
        self.phase
    }

    /// Returns statistics for the ring raster cache.
    #[must_use]
    pub fn cache_stats(&self) -> RadialProgressCacheStats {
        let (hits, misses, bytes) = self.cache.borrow().stats();
        RadialProgressCacheStats {
            hits,
            misses,
            bytes,
        }
    }
}

impl Default for RadialProgress {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for RadialProgress {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.progress);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("radial-progress")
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
            DEFAULT_DIAMETER
        };
        let height = if max.height().is_finite() {
            max.height()
        } else {
            DEFAULT_DIAMETER
        };
        let side = width.min(height);
        self.size = constraints.constrain(size(side, side));

        self.center_label = match self.progress.get() {
            Some(progress) if self.percentage => {
                let style = context.style();
                let theme = context.environment().theme();
                let font = context.environment().font_for(&style);
                let text_style =
                    TextStyle::new_with_font(font, style.foreground_or(theme.foreground()));
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let percent = (progress * 100.0).round() as u32;
                Some(context.environment().text_shaper().layout(
                    &format!("{percent}%"),
                    &text_style,
                    None,
                ))
            }
            _ => None,
        };
        LayoutResult::new(self.size)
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
        let diameter = bounds.size.width().min(bounds.size.height()).max(0.0);
        if diameter <= 0.0 {
            return;
        }
        let thickness = self
            .thickness
            .unwrap_or(diameter * 0.12)
            .clamp(1.5, (diameter / 3.0).max(1.5));
        let active = self
            .color
            .or(style.accent)
            .unwrap_or_else(|| theme.accent());
        let track_base = self
            .track_color
            .or(style.background)
            .unwrap_or_else(|| theme.control_background());
        let track = track_base.with_alpha(track_base.alpha * 0.35);

        let progress = self.progress.get();
        let arcs = match progress {
            Some(value) => vec![
                ArcSpec {
                    start: 0.0,
                    sweep: 1.0,
                    color: track,
                },
                ArcSpec {
                    start: 0.0,
                    sweep: value,
                    color: active,
                },
            ],
            None => vec![
                ArcSpec {
                    start: 0.0,
                    sweep: 1.0,
                    color: track,
                },
                ArcSpec {
                    start: self.phase,
                    sweep: INDETERMINATE_SWEEP,
                    color: active,
                },
            ],
        };
        let side = raster_side(diameter);
        let thickness_fraction = thickness / (diameter / 2.0);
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

        if let Some(layout) = &self.center_label {
            context.draw_text(
                layout.clone(),
                Point::new(
                    bounds.origin.x + (bounds.size.width() - layout.size().width()) / 2.0,
                    bounds.origin.y + (bounds.size.height() - layout.size().height()) / 2.0,
                ),
            );
        }
    }

    fn advance_animation(&mut self, delta: Duration, settle: bool) -> bool {
        if settle || self.progress.get().is_some() {
            return false;
        }
        let seconds = delta.as_secs_f32();
        if !seconds.is_finite() || seconds <= 0.0 {
            return false;
        }
        self.phase = (self.phase + seconds / TURN_SECONDS).rem_euclid(1.0);
        true
    }

    fn is_animating(&self) -> bool {
        self.progress.get().is_none()
    }

    fn local_animation_damage(&self) -> bool {
        true
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }

    fn accessibility(&self) -> Accessibility {
        let accessibility = Accessibility::new(AccessibilityRole::ProgressIndicator);
        let accessibility = match self.progress.get() {
            Some(progress) => accessibility.with_numeric_value(f64::from(progress), 0.0, 1.0),
            None => accessibility.with_states(AccessibilityState::BUSY),
        };
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility,
        }
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0)).expect("ring sizes are non-negative and finite")
}

#[cfg(test)]
mod tests {
    use drawen_render::{DisplayCommand, DisplayList};
    use drawen_ui::UiRuntime;

    use super::*;

    fn viewport(side: f32) -> Constraints {
        Constraints::tight(size(side, side)).expect("valid viewport constraints")
    }

    fn painted(ring: RadialProgress, side: f32) -> (UiRuntime, DisplayList) {
        let mut runtime = UiRuntime::new(ring);
        runtime
            .layout(viewport(side))
            .expect("ring layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("ring paint succeeds");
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

    #[test]
    fn determinate_paints_one_cached_raster() {
        let (mut runtime, list) = painted(RadialProgress::with_value(0.5), 120.0);
        assert_eq!(images(&list).len(), 1);
        let mut second = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut second))
            .expect("ring repaint succeeds");
        let again = images(&second);
        assert!(std::sync::Arc::ptr_eq(&images(&list)[0], &again[0]));
    }

    #[test]
    fn percentage_text_paints_only_when_enabled() {
        let (_, with) = painted(
            RadialProgress::with_value(0.42).with_percentage(true),
            120.0,
        );
        let labels = with
            .commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::DrawText { .. }))
            .count();
        assert_eq!(labels, 1);
        let (_, without) = painted(RadialProgress::with_value(0.42), 120.0);
        let labels = without
            .commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::DrawText { .. }))
            .count();
        assert_eq!(labels, 0);
    }

    #[test]
    fn values_clamp_on_every_write() {
        let mut ring = RadialProgress::with_value(2.0);
        assert_eq!(ring.value().get(), Some(1.0));
        ring.set_value(Some(-0.5));
        assert_eq!(ring.value().get(), Some(0.0));
        ring.value().set(Some(f32::NAN));
        assert_eq!(ring.value().get(), Some(0.0));
        ring.set_value(None);
        assert_eq!(ring.value().get(), None);
    }

    #[test]
    fn bound_value_follows_state_and_clamps() {
        let state = Property::new(Some(0.25_f32));
        let ring = RadialProgress::new();
        let value = ring.value();
        let mut runtime = UiRuntime::new(ring);
        let _binding = runtime.bind(&value, &state);
        runtime
            .layout(viewport(120.0))
            .expect("ring layout succeeds");
        assert_eq!(value.get(), Some(0.25));
        state.set(Some(3.0));
        assert_eq!(value.get(), Some(1.0));
        state.set(None);
        assert_eq!(value.get(), None);
    }

    #[test]
    fn indeterminate_animates_and_determinate_does_not() {
        let mut ring = RadialProgress::new();
        assert!(ring.is_animating());
        assert!(ring.advance_animation(Duration::from_millis(300), false));
        assert!((ring.phase() - 0.25).abs() < 1e-3);
        assert!(ring.advance_animation(Duration::from_millis(1200), false));
        assert!(ring.phase() < 0.3, "the phase wraps around the turn");
        assert!(!ring.advance_animation(Duration::from_millis(300), true));

        let mut determinate = RadialProgress::with_value(0.5);
        assert!(!determinate.is_animating());
        assert!(!determinate.advance_animation(Duration::from_millis(300), false));
    }

    #[test]
    fn value_changes_regenerate_the_raster() {
        let ring = RadialProgress::with_value(0.25);
        let value = ring.value();
        let (mut runtime, first) = painted(ring, 120.0);
        value.set(Some(0.75));
        runtime.invalidate_paint();
        let mut second = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut second))
            .expect("ring repaint succeeds");
        assert!(!std::sync::Arc::ptr_eq(
            &images(&first)[0],
            &images(&second)[0]
        ));
    }

    #[test]
    fn large_rings_stay_inside_the_byte_budget() {
        let (_, list) = painted(RadialProgress::with_value(0.5), 2000.0);
        let images = images(&list);
        assert_eq!(images.len(), 1);
        assert!(images[0].width() <= crate::arc::MAX_SIDE);
        assert!(images[0].pixels().len() <= crate::arc::BUDGET);
    }

    #[test]
    fn accessibility_reports_the_fraction_or_busy() {
        let ring = RadialProgress::with_value(0.5).with_label("Loading");
        let accessibility = ring.accessibility();
        assert_eq!(accessibility.numeric_value, Some(0.5));
        assert_eq!(accessibility.label.as_deref(), Some("Loading"));
        let busy = RadialProgress::new().accessibility();
        assert!(busy.states.contains(AccessibilityState::BUSY));
    }
}
