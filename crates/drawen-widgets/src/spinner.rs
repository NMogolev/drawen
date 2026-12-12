use std::{f32::consts::TAU, time::Duration};

use drawen_core::{Affine, Color, Constraints, Point, Rect, Size};
use drawen_render::PaintContext;
use drawen_ui::{
    Accessibility, AccessibilityRole, DssStyle, LayoutContext, LayoutResult, Property,
    PropertyRegistration, StyleTarget, UiEnvironment, Widget,
};

const DEFAULT_DIAMETER: f32 = 24.0;
const DEFAULT_SEGMENTS: usize = 8;
const MIN_SEGMENTS: usize = 2;
const TURN_SECONDS: f32 = 1.0;

/// A circular activity indicator for determinate or indeterminate progress.
///
/// The spinner paints a ring of short rounded segments. Determinate progress
/// highlights the completed portion of the ring and leaves a faint track;
/// indeterminate progress fades segments around the ring using [`Self::phase`]
/// as a normalized rotation.
///
/// An indeterminate spinner advances its own phase through
/// [`Widget::advance_animation`], so it spins while presented and freezes
/// while hidden, offscreen, or when animations are disabled (the reduced-motion
/// preference). [`Self::with_animated`] opts out for a static ring;
/// [`Self::advance_phase`] then drives the phase manually.
///
/// The progress is a clamped [`Property`]: bind application state to it with
/// `runtime.bind(&spinner.progress(), &state.fraction)`, where `None` means
/// indeterminate and `Some` is clamped to `0.0..=1.0`. The animation phase is
/// internal animation state, not a bindable property.
pub struct Spinner {
    diameter: f32,
    segments: usize,
    progress: Property<Option<f32>>,
    phase: f32,
    color: Option<Color>,
    track_color: Option<Color>,
    animated: bool,
    motion_enabled: bool,
}

impl Spinner {
    /// Creates an indeterminate spinner with the default diameter.
    #[must_use]
    pub fn new() -> Self {
        Self {
            diameter: DEFAULT_DIAMETER,
            segments: DEFAULT_SEGMENTS,
            progress: Property::normalized(None, |progress: Option<f32>| {
                progress.map(|value| {
                    if value.is_finite() {
                        value.clamp(0.0, 1.0)
                    } else {
                        0.0
                    }
                })
            }),
            phase: 0.0,
            color: None,
            track_color: None,
            animated: true,
            motion_enabled: true,
        }
    }

    /// Creates a spinner showing `progress` clamped to `0.0..=1.0`.
    ///
    /// # Panics
    ///
    /// Panics when `progress` is non-finite.
    #[must_use]
    pub fn with_progress(progress: f32) -> Self {
        let mut spinner = Self::new();
        spinner.set_progress(Some(progress));
        spinner
    }

    /// Returns the outer diameter in logical pixels.
    #[must_use]
    pub const fn diameter(&self) -> f32 {
        self.diameter
    }

    /// Returns the number of painted segments.
    #[must_use]
    pub const fn segments(&self) -> usize {
        self.segments
    }

    /// Returns the progress property shared with this spinner.
    ///
    /// The stored value is `None` for indeterminate progress, or `Some` fraction
    /// clamped to `0.0..=1.0`. Every write is normalized, including
    /// `UiRuntime::bind` copies; a non-finite `Some` falls back to `0.0`. Bind
    /// state with `runtime.bind(&spinner.progress(), &state.fraction)` and read
    /// the scalar with `spinner.progress().get()`. The property's `changed`
    /// signal fires on every write.
    pub fn progress(&self) -> Property<Option<f32>> {
        self.progress.clone()
    }

    /// Returns the normalized animation phase in `0.0..1.0`.
    #[must_use]
    pub const fn phase(&self) -> f32 {
        self.phase
    }

    /// Returns this spinner with an explicit outer diameter.
    #[must_use]
    pub fn with_diameter(mut self, diameter: f32) -> Self {
        self.diameter = diameter.max(0.0);
        self
    }

    /// Returns this spinner with at least two painted segments.
    #[must_use]
    pub fn with_segments(mut self, segments: usize) -> Self {
        self.segments = segments.max(MIN_SEGMENTS);
        self
    }

    /// Returns this spinner with an explicit segment color.
    #[must_use]
    pub const fn with_color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }

    /// Returns this spinner with an explicit inactive track color.
    #[must_use]
    pub const fn with_track_color(mut self, color: Color) -> Self {
        self.track_color = Some(color);
        self
    }

    /// Returns this spinner with self-animation enabled or disabled.
    ///
    /// The default is `true`: an indeterminate spinner advances its own phase
    /// every frame. With `false` the ring stays static until the application
    /// drives [`Self::advance_phase`] itself.
    #[must_use]
    pub const fn with_animated(mut self, animated: bool) -> Self {
        self.animated = animated;
        self
    }

    /// Enables or disables self-animation; see [`Self::with_animated`].
    pub const fn set_animated(&mut self, animated: bool) {
        self.animated = animated;
    }

    /// Makes the spinner determinate, or indeterminate when `progress` is `None`.
    ///
    /// Emits `progress().changed()` when the normalized value differs. When the
    /// property is watched or bound through the runtime, the change invalidates
    /// paint.
    ///
    /// # Panics
    ///
    /// Panics when `progress` is `Some` and non-finite.
    pub fn set_progress(&mut self, progress: Option<f32>) {
        if let Some(progress) = progress {
            assert!(progress.is_finite(), "spinner progress must be finite");
        }
        self.progress.set(progress);
    }

    /// Sets the normalized animation phase, wrapping it into `0.0..1.0`.
    ///
    /// # Panics
    ///
    /// Panics when `phase` is non-finite.
    pub fn set_phase(&mut self, phase: f32) {
        assert!(phase.is_finite(), "spinner phase must be finite");
        self.phase = phase.rem_euclid(1.0);
    }

    /// Advances the animation phase by `delta`, wrapping it into `0.0..1.0`.
    ///
    /// An animated indeterminate spinner advances its phase itself every
    /// frame; pair manual advancement with [`Self::with_animated`] set to
    /// `false` to keep full control.
    ///
    /// # Panics
    ///
    /// Panics when `delta` is non-finite.
    pub fn advance_phase(&mut self, delta: f32) {
        assert!(delta.is_finite(), "spinner phase delta must be finite");
        self.set_phase(self.phase + delta);
    }
}

impl Default for Spinner {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for Spinner {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.paint(&self.progress);
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        self.motion_enabled = context.environment().animations_enabled();
        LayoutResult::new(constraints.constrain(size(self.diameter, self.diameter)))
    }

    fn advance_animation(&mut self, delta: Duration, settle: bool) -> bool {
        if settle || !self.animated || !self.motion_enabled || self.progress.get().is_some() {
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
        self.animated && self.motion_enabled && self.progress.get().is_none()
    }

    fn local_animation_damage(&self) -> bool {
        true
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("spinner")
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
        let thickness = (diameter * 0.12).max(1.5).min((diameter / 3.0).max(1.5));
        let ring_radius = ((diameter - thickness) / 2.0).max(0.0);
        let segment_length = (diameter * 0.28).max(thickness).min(ring_radius);
        if segment_length <= 0.0 {
            return;
        }
        let center = Point::new(
            bounds.origin.x + bounds.size.width() / 2.0,
            bounds.origin.y + bounds.size.height() / 2.0,
        );
        let segment_radius = (thickness / 2.0).min(segment_length / 2.0);
        let active_color = self
            .color
            .or(style.accent)
            .unwrap_or_else(|| theme.accent());
        let track_color = self
            .track_color
            .or(style.background)
            .unwrap_or_else(|| theme.control_background());
        let count = self.segments.max(MIN_SEGMENTS);
        let count_f32 = usize_to_f32(count);

        for index in 0..count {
            let angle = TAU * usize_to_f32(index) / count_f32;
            let transform = Affine::rotate(angle).then(Affine::translate(center.x, center.y));
            let segment = Rect::new(
                Point::new(-thickness / 2.0, -ring_radius),
                size(thickness, segment_length),
            );

            if let Some(progress) = self.progress.get() {
                let coverage = (progress * count_f32 - usize_to_f32(index)).clamp(0.0, 1.0);
                let track = track_color.with_alpha(track_color.alpha * 0.35);
                context.with_transform(transform, |context| {
                    context.fill_rounded_rect(segment, segment_radius, track);
                });
                if coverage > 0.0 {
                    let color = active_color.with_alpha(active_color.alpha * coverage);
                    context.with_transform(transform, |context| {
                        context.fill_rounded_rect(segment, segment_radius, color);
                    });
                }
            } else {
                let offset = (usize_to_f32(index) / count_f32 - self.phase).rem_euclid(1.0);
                let intensity = 0.20 + 0.80 * (1.0 - offset).powi(2);
                let color = active_color.with_alpha(active_color.alpha * intensity);
                context.with_transform(transform, |context| {
                    context.fill_rounded_rect(segment, segment_radius, color);
                });
            }
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }

    fn accessibility(&self) -> Accessibility {
        let accessibility = Accessibility::new(AccessibilityRole::ProgressIndicator);
        match self.progress.get() {
            Some(progress) => accessibility.with_numeric_value(f64::from(progress), 0.0, 1.0),
            None => accessibility.with_states(drawen_ui::AccessibilityState::BUSY),
        }
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("spinner sizes are non-negative and not NaN")
}

fn usize_to_f32(value: usize) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    {
        value as f32
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_render::{DisplayCommand, DisplayList};
    use drawen_ui::{LightTheme, Theme, UiRuntime};

    use super::*;

    #[test]
    fn indeterminate_spinner_paints_one_segment_per_step() {
        let mut runtime = UiRuntime::new(Spinner::new().with_diameter(24.0).with_segments(5));
        let mut display_list = DisplayList::new();
        runtime
            .layout(Constraints::tight(size(24.0, 24.0)).expect("valid constraints"))
            .expect("spinner layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("spinner paint succeeds");

        let fills = display_list
            .commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::FillRoundedRect { .. }))
            .count();
        assert_eq!(fills, 5);
    }

    #[test]
    fn segments_orbit_the_spinner_center() {
        let diameter = 24.0;
        let mut runtime = UiRuntime::new(Spinner::new().with_diameter(diameter).with_segments(8));
        let mut display_list = DisplayList::new();
        runtime
            .layout(Constraints::tight(size(diameter, diameter)).expect("valid constraints"))
            .expect("spinner layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("spinner paint succeeds");

        let center = Point::new(diameter / 2.0, diameter / 2.0);
        let mut transform = Affine::IDENTITY;
        let mut saved = Vec::new();
        let mut offsets = Vec::new();
        for command in display_list.commands() {
            match command {
                DisplayCommand::Save => saved.push(transform),
                DisplayCommand::Restore => {
                    transform = saved.pop().expect("spinner balances save and restore");
                }
                DisplayCommand::Transform { transform: next } => {
                    transform = transform.then(*next);
                }
                DisplayCommand::FillRoundedRect { rect, .. } => {
                    let segment_center = transform.transform_point(Point::new(
                        rect.origin.x + rect.size.width() / 2.0,
                        rect.origin.y + rect.size.height() / 2.0,
                    ));
                    let dx = f64::from(segment_center.x - center.x);
                    let dy = f64::from(segment_center.y - center.y);
                    offsets.push(dx.hypot(dy));
                }
                _ => {}
            }
        }

        assert_eq!(offsets.len(), 8);
        let expected = offsets[0];
        assert!(expected > 0.0 && expected < f64::from(diameter / 2.0));
        for offset in offsets {
            assert!(
                (offset - expected).abs() < 0.001,
                "every segment must sit on the same orbit, got {offset} and {expected}"
            );
        }
    }

    #[test]
    fn determinate_spinner_draws_a_track_and_the_completed_arc() {
        let mut runtime = UiRuntime::new(Spinner::with_progress(0.5).with_segments(8));
        let mut display_list = DisplayList::new();
        runtime
            .layout(Constraints::tight(size(40.0, 40.0)).expect("valid constraints"))
            .expect("spinner layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("spinner paint succeeds");

        let active = display_list
            .commands()
            .iter()
            .filter(|command| {
                matches!(
                    command,
                    DisplayCommand::FillRoundedRect { color, .. }
                        if *color == LightTheme.accent()
                )
            })
            .count();
        let fills = display_list
            .commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::FillRoundedRect { .. }))
            .count();
        assert_eq!(active, 4);
        assert_eq!(fills, 8 + 4);
    }

    #[test]
    fn clamps_progress_and_wraps_the_phase() {
        let mut spinner = Spinner::with_progress(2.0);
        assert_eq!(spinner.progress().get(), Some(1.0));
        spinner.set_progress(Some(-0.5));
        assert_eq!(spinner.progress().get(), Some(0.0));
        spinner.set_phase(1.25);
        assert!((spinner.phase() - 0.25).abs() <= f32::EPSILON);
        spinner.advance_phase(0.5);
        assert!((spinner.phase() - 0.75).abs() <= f32::EPSILON);
    }

    #[test]
    fn bound_progress_is_clamped_and_none_is_indeterminate() {
        let fraction = Property::new(Some(0.25_f32));
        let spinner = Spinner::new();
        let progress = spinner.progress();
        let mut runtime = UiRuntime::new(spinner);
        let _binding = runtime.bind(&progress, &fraction);
        runtime
            .layout(Constraints::tight(size(24.0, 24.0)).expect("valid constraints"))
            .expect("spinner layout succeeds");
        assert_eq!(progress.get(), Some(0.25));

        // A binding copies the source verbatim; the property clamps it.
        fraction.set(Some(2.0));
        assert_eq!(progress.get(), Some(1.0));

        fraction.set(None);
        assert_eq!(progress.get(), None);
    }

    #[test]
    fn set_progress_emits_property_changed() {
        let spinner = Spinner::new();
        let progress = spinner.progress();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = progress.subscribe({
            let changes = Rc::clone(&changes);
            move |value| changes.borrow_mut().push(*value)
        });
        let mut runtime = UiRuntime::new(spinner);
        runtime
            .layout(Constraints::tight(size(24.0, 24.0)).expect("valid constraints"))
            .expect("spinner layout succeeds");

        progress.set(Some(0.5));
        assert_eq!(*changes.borrow(), vec![Some(0.5)]);

        // An equal write is silent.
        progress.set(Some(0.5));
        assert_eq!(changes.borrow().len(), 1);
    }

    #[test]
    fn indeterminate_spinner_advances_itself() {
        let mut spinner = Spinner::new();
        assert!(spinner.is_animating());
        assert!(spinner.advance_animation(Duration::from_millis(250), false));
        assert!((spinner.phase() - 0.25).abs() < 1e-3);
        assert!(spinner.advance_animation(Duration::from_millis(1000), false));
        assert!(spinner.phase() < 0.3, "the phase wraps around the turn");
        assert!(!spinner.advance_animation(Duration::from_millis(250), true));
    }

    #[test]
    fn determinate_and_static_spinners_do_not_animate() {
        let mut determinate = Spinner::with_progress(0.5);
        assert!(!determinate.is_animating());
        assert!(!determinate.advance_animation(Duration::from_millis(250), false));

        let mut static_ring = Spinner::new().with_animated(false);
        assert!(!static_ring.is_animating());
        assert!(!static_ring.advance_animation(Duration::from_millis(250), false));
    }

    #[test]
    fn indeterminate_spin_schedules_frames_until_determinate() {
        let spinner = Spinner::new();
        let progress = spinner.progress();
        let mut runtime = UiRuntime::new(spinner);
        runtime
            .layout(Constraints::tight(size(24.0, 24.0)).expect("valid constraints"))
            .expect("spinner layout succeeds");
        assert!(runtime.next_frame_in().is_some());

        progress.set(Some(0.5));
        assert_eq!(runtime.next_frame_in(), None);
        progress.set(None);
        assert!(runtime.next_frame_in().is_some());
    }

    #[test]
    fn reduced_motion_freezes_the_spin_and_schedules_no_frames() {
        let mut runtime = UiRuntime::new(Spinner::new());
        runtime.environment_mut().set_animations_enabled(false);
        runtime
            .layout(Constraints::tight(size(24.0, 24.0)).expect("valid constraints"))
            .expect("spinner layout succeeds");
        assert_eq!(runtime.next_frame_in(), None);
        runtime.advance_animations(Duration::from_millis(250));
        let spinner = runtime
            .widget_as::<Spinner>(runtime.root())
            .expect("root is a spinner");
        assert!(spinner.phase().abs() <= f32::EPSILON);
    }
}
