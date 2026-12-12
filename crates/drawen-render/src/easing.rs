//! Easing curves, springs, and stepped progress for Drawen motion.
//!
//! [`Easing`] remaps linear progress onto a timing curve, [`Spring`] and
//! [`SpringMotion`] integrate a damped oscillator for motion that carries
//! momentum, and [`Progress`] advances a bounded value toward a target in
//! fixed steps. Everything here is plain data with no clocks, frames, or
//! scheduling, so callers stay in charge of when values move.

use std::time::Duration;

/// Longest spring integration step, in seconds: a quarter of a 60 Hz frame.
const SPRING_SUBSTEP: f32 = 1.0 / 240.0;

/// Most substeps one call integrates before it snaps to the target instead.
const SPRING_MAX_SUBSTEPS: f32 = 32.0;

/// Largest Newton error, in curve parameter space, accepted without bisection.
const BEZIER_TOLERANCE: f32 = 1e-5;

/// A normalized timing curve over linear progress `0.0..=1.0`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Easing {
    /// Constant speed: the progress is returned unchanged.
    Linear,
    /// Smoothstep `t * t * (3 - 2 * t)`, the default for micro-interactions.
    #[default]
    Smooth,
    /// A CSS-style cubic Bézier with control points `(x1, y1)` and
    /// `(x2, y2)`. The `y` coordinates may leave `0.0..=1.0` to overshoot.
    CubicBezier {
        /// Horizontal coordinate of the first control point, in `0.0..=1.0`.
        x1: f32,
        /// Vertical coordinate of the first control point.
        y1: f32,
        /// Horizontal coordinate of the second control point, in `0.0..=1.0`.
        x2: f32,
        /// Vertical coordinate of the second control point.
        y2: f32,
    },
}

impl Easing {
    /// Constant speed.
    pub const LINEAR: Self = Self::Linear;

    /// Smoothstep, the default curve for hover, press, focus, and fades.
    pub const SMOOTH: Self = Self::Smooth;

    /// CSS `ease`: a quick start that eases out long.
    pub const EASE: Self = Self::cubic_bezier(0.25, 0.1, 0.25, 1.0);

    /// CSS `ease-in`: a slow start that accelerates.
    pub const EASE_IN: Self = Self::cubic_bezier(0.42, 0.0, 1.0, 1.0);

    /// CSS `ease-out`: a fast start that decelerates.
    pub const EASE_OUT: Self = Self::cubic_bezier(0.0, 0.0, 0.58, 1.0);

    /// CSS `ease-in-out`: slow at both ends.
    pub const EASE_IN_OUT: Self = Self::cubic_bezier(0.42, 0.0, 0.58, 1.0);

    /// Micro-interactions: an alias of [`Self::SMOOTH`].
    pub const MICRO: Self = Self::SMOOTH;

    /// Entering surfaces: an alias of [`Self::EASE_OUT`].
    pub const ENTER: Self = Self::EASE_OUT;

    /// Leaving surfaces: an alias of [`Self::EASE_IN`].
    pub const EXIT: Self = Self::EASE_IN;

    /// Creates a cubic Bézier curve.
    ///
    /// `x1` and `x2` are clamped to `0.0..=1.0`; a non-finite `x` falls back
    /// to `0.25`, the `ease` control point, and a non-finite `y` to `0.0`, so
    /// every curve produces finite output.
    #[must_use]
    pub const fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32) -> Self {
        Self::CubicBezier {
            x1: unit_interval(x1, 0.25),
            y1: finite_or(y1, 0.0),
            x2: unit_interval(x2, 0.25),
            y2: finite_or(y2, 0.0),
        }
    }

    /// Returns the eased value for linear progress `t`.
    ///
    /// `t` is clamped to `0.0..=1.0` and a non-finite `t` reads as `0.0`. The
    /// endpoints are exact: every curve returns `0.0` at `t <= 0.0` and `1.0`
    /// at `t >= 1.0`, so a settled transition never leaves a residual value.
    #[must_use]
    pub fn at(self, t: f32) -> f32 {
        let t = unit_interval(t, 0.0);
        match self {
            Self::Linear => t,
            Self::Smooth => t * t * (3.0 - 2.0 * t),
            Self::CubicBezier { x1, y1, x2, y2 } => {
                if t <= 0.0 {
                    return 0.0;
                }
                if t >= 1.0 {
                    return 1.0;
                }
                let progress = solve_bezier_x(t, x1, x2);
                bezier(progress, y1, y2)
            }
        }
    }

    /// Returns whether the curve is [`Self::Linear`], so easing is a no-op.
    #[must_use]
    pub const fn is_linear(self) -> bool {
        matches!(self, Self::Linear)
    }
}

/// Clamps `value` to `0.0..=1.0`, mapping a non-finite value to `fallback`.
const fn unit_interval(value: f32, fallback: f32) -> f32 {
    if value < 0.0 {
        0.0
    } else if value > 1.0 {
        1.0
    } else if value >= 0.0 {
        value
    } else {
        fallback
    }
}

/// Returns `value`, or `fallback` when it is not finite.
const fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() { value } else { fallback }
}

/// Evaluates one coordinate of the unit cubic Bézier at parameter `t`.
fn bezier(t: f32, p1: f32, p2: f32) -> f32 {
    let one = 1.0 - t;
    3.0 * one * one * t * p1 + 3.0 * one * t * t * p2 + t * t * t
}

/// Returns the slope of [`bezier`] with respect to `t`.
fn bezier_slope(t: f32, p1: f32, p2: f32) -> f32 {
    let one = 1.0 - t;
    3.0 * one * one * p1 + 6.0 * one * t * (p2 - p1) + 3.0 * t * t * (1.0 - p2)
}

/// Solves the curve parameter whose horizontal coordinate is `x`.
///
/// Newton-Raphson starts from `t = x` and converges in a few steps wherever
/// the curve has a usable slope. Curves that start or end flat (`x1` or `x2`
/// at `0.0` or `1.0`) can stall there, so an imprecise result falls back to
/// bisection over the whole range, which always converges because the
/// horizontal coordinate is monotonic for control points in `0.0..=1.0`.
fn solve_bezier_x(x: f32, x1: f32, x2: f32) -> f32 {
    let mut t = x;
    for _ in 0..8 {
        let slope = bezier_slope(t, x1, x2);
        if slope.abs() < 1e-6 {
            break;
        }
        let next = t - (bezier(t, x1, x2) - x) / slope;
        if next < 0.0 || next > 1.0 || (next - t).abs() < 1e-7 {
            t = next.clamp(0.0, 1.0);
            break;
        }
        t = next;
    }
    if (bezier(t, x1, x2) - x).abs() <= BEZIER_TOLERANCE {
        return t;
    }
    let (mut low, mut high) = (0.0_f32, 1.0_f32);
    for _ in 0..24 {
        let middle = low.midpoint(high);
        if bezier(middle, x1, x2) < x {
            low = middle;
        } else {
            high = middle;
        }
    }
    low.midpoint(high)
}

/// A damped harmonic oscillator: the physical model behind a spring motion.
///
/// `stiffness` pulls the value toward its target, `damping` drains energy,
/// and `mass` makes the value resist changes of speed. See [`SpringMotion`]
/// for the integrator and [`Spring::STANDARD`] and its siblings for tuned
/// values.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring {
    /// How strongly the spring pulls toward the target, in force per unit.
    pub stiffness: f32,
    /// How quickly oscillation dies out, in force per unit of velocity.
    pub damping: f32,
    /// How much the value resists acceleration.
    pub mass: f32,
}

impl Spring {
    /// Slow and gentle, for large surfaces that should not feel urgent.
    pub const SOFT: Self = Self::new(120.0, 14.0, 1.0);
    /// The default: a prompt move with a barely visible overshoot.
    pub const STANDARD: Self = Self::new(200.0, 24.0, 1.0);
    /// Lightly damped, so the value visibly bounces past its target.
    pub const BOUNCY: Self = Self::new(280.0, 14.0, 1.0);

    /// Creates a spring from `stiffness`, `damping`, and `mass`.
    ///
    /// Each parameter must be finite and positive; anything else falls back to
    /// the matching [`Self::STANDARD`] value, so an invalid spring still
    /// settles instead of producing non-finite motion.
    #[must_use]
    pub const fn new(stiffness: f32, damping: f32, mass: f32) -> Self {
        Self {
            stiffness: positive_or(stiffness, 200.0),
            damping: positive_or(damping, 24.0),
            mass: positive_or(mass, 1.0),
        }
    }

    /// Creates a spring that returns to rest as fast as possible without
    /// oscillating.
    ///
    /// Invalid parameters fall back like [`Self::new`].
    #[must_use]
    pub fn critically_damped(stiffness: f32, mass: f32) -> Self {
        let base = Self::new(stiffness, 24.0, mass);
        Self::new(
            base.stiffness,
            2.0 * (base.stiffness * base.mass).sqrt(),
            base.mass,
        )
    }
}

/// Returns `value`, or `fallback` when it is not finite and positive.
const fn positive_or(value: f32, fallback: f32) -> f32 {
    if value > 0.0 && value < f32::INFINITY {
        value
    } else {
        fallback
    }
}

/// The position and velocity of a value driven by a [`Spring`].
///
/// The value is unitless: pass targets in whatever range the animated
/// quantity uses. Velocities are measured in that range per second.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SpringMotion {
    value: f32,
    velocity: f32,
}

impl SpringMotion {
    /// A motion at rest at `value`.
    #[must_use]
    pub const fn at(value: f32) -> Self {
        Self {
            value,
            velocity: 0.0,
        }
    }

    /// Creates a motion with an initial `value` and `velocity`.
    #[must_use]
    pub const fn new(value: f32, velocity: f32) -> Self {
        Self { value, velocity }
    }

    /// Returns the current value.
    #[must_use]
    pub const fn value(self) -> f32 {
        self.value
    }

    /// Returns the current velocity, in units per second.
    #[must_use]
    pub const fn velocity(self) -> f32 {
        self.velocity
    }

    /// Returns whether the value is within `epsilon` of `target` and the
    /// velocity is within `epsilon` of zero.
    #[must_use]
    pub fn is_at_rest(self, target: f32, epsilon: f32) -> bool {
        (self.value - target).abs() <= epsilon && self.velocity.abs() <= epsilon
    }

    /// Integrates the spring toward `target` for `delta` and returns whether
    /// the motion changed.
    ///
    /// The motion uses semi-implicit Euler in steps of at most 1/240 second,
    /// which stays stable for stiff springs at any frame rate. A `delta` of
    /// zero is a no-op. A `delta` longer than 32 steps (about 133
    /// milliseconds) would spend too much time integrating a lapse the user
    /// never saw, so the motion snaps to `target` at rest and returns `false`.
    /// A non-finite `target` is ignored.
    pub fn advance(&mut self, spring: Spring, target: f32, delta: Duration) -> bool {
        let seconds = delta.as_secs_f32();
        if seconds <= 0.0 || !target.is_finite() {
            return false;
        }
        let mut remaining = (seconds / SPRING_SUBSTEP).ceil();
        if !(1.0..=SPRING_MAX_SUBSTEPS).contains(&remaining) {
            self.value = target;
            self.velocity = 0.0;
            return false;
        }
        let step = seconds / remaining;
        let value = self.value;
        let velocity = self.velocity;
        // `remaining` is a small whole number, so counting down in ones is exact.
        while remaining > 0.0 {
            let force = -spring.stiffness * (self.value - target) - spring.damping * self.velocity;
            self.velocity += force / spring.mass * step;
            self.value += self.velocity * step;
            remaining -= 1.0;
        }
        // Exact comparisons are intentional: a motion at rest integrates to
        // identical values, so equality marks "nothing moved".
        #[allow(clippy::float_cmp)]
        {
            self.value != value || self.velocity != velocity
        }
    }
}

/// A value moving toward a target in `0.0..=1.0` by fixed steps.
///
/// The runtime and widgets advance progress once per frame with a step
/// derived from the frame time, then read it through [`Self::eased`] with a
/// timing curve. Keeping the value linear makes retargeting mid-flight
/// continuous: the next frame simply moves toward the new target.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Progress {
    value: f32,
    target: f32,
}

impl Progress {
    /// Creates a progress that rests at `value`.
    ///
    /// The value is clamped to `0.0..=1.0`; a non-finite value reads as `0.0`.
    #[must_use]
    pub const fn at(value: f32) -> Self {
        Self {
            value: unit_interval(value, 0.0),
            target: unit_interval(value, 0.0),
        }
    }

    /// Creates a progress at `value` heading for `target`.
    ///
    /// Both values are clamped to `0.0..=1.0`; a non-finite value reads as
    /// `0.0`.
    #[must_use]
    pub const fn toward(value: f32, target: f32) -> Self {
        Self {
            value: unit_interval(value, 0.0),
            target: unit_interval(target, 0.0),
        }
    }

    /// Sets the value the progress moves toward and returns whether it changed.
    ///
    /// The target is clamped to `0.0..=1.0`. A non-finite target is ignored.
    pub fn set_target(&mut self, target: f32) -> bool {
        let target = unit_interval(target, f32::NAN);
        if target.is_nan() {
            return false;
        }
        // Exact comparisons are intentional: an equal target needs no frame.
        #[allow(clippy::float_cmp)]
        if self.target == target {
            return false;
        }
        self.target = target;
        true
    }

    /// Moves the value toward the target by `step` and returns whether it moved.
    ///
    /// A `step` of `1.0` or more snaps to the target; the value never passes
    /// it. A settled progress or a step that is zero or not a positive number
    /// leaves the value unchanged and returns `false`.
    // Exact comparisons are intentional: values only move between exact
    // targets or by clamped arithmetic, so equality marks a settled progress.
    #[allow(clippy::float_cmp)]
    pub fn advance(&mut self, step: f32) -> bool {
        // A NaN step fails `step <= 0.0`, so it needs its own guard.
        if step.is_nan() || step <= 0.0 || self.value == self.target {
            return false;
        }
        let next = if step >= 1.0 {
            self.target
        } else if self.value < self.target {
            (self.value + step).min(self.target)
        } else {
            (self.value - step).max(self.target)
        };
        if next == self.value {
            return false;
        }
        self.value = next;
        true
    }

    /// Returns the current linear value in `0.0..=1.0`.
    #[must_use]
    pub const fn value(self) -> f32 {
        self.value
    }

    /// Returns the value the progress is moving toward.
    #[must_use]
    pub const fn target(self) -> f32 {
        self.target
    }

    /// Returns the value remapped through `curve`.
    #[must_use]
    pub fn eased(self, curve: Easing) -> f32 {
        if curve.is_linear() {
            self.value
        } else {
            curve.at(self.value)
        }
    }

    /// Returns whether the value has reached the target.
    #[must_use]
    pub const fn is_settled(self) -> bool {
        // Exact comparisons are intentional: values only ever land on the
        // target through clamped arithmetic, so equality marks "settled".
        #[allow(clippy::float_cmp)]
        {
            self.value == self.target
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Easing, Progress, Spring, SpringMotion};

    const PRESETS: [Easing; 9] = [
        Easing::LINEAR,
        Easing::SMOOTH,
        Easing::EASE,
        Easing::EASE_IN,
        Easing::EASE_OUT,
        Easing::EASE_IN_OUT,
        Easing::MICRO,
        Easing::ENTER,
        Easing::EXIT,
    ];

    fn close(left: f32, right: f64) -> bool {
        (f64::from(left) - right).abs() <= 0.000_1
    }

    /// Linear sample points across the unit interval, excluding the endpoints.
    #[allow(clippy::cast_precision_loss)]
    fn samples(count: u32) -> impl Iterator<Item = f32> {
        (1..count).map(move |index| index as f32 / count as f32)
    }

    /// Independent reference in double precision: dense bisection over the
    /// curve parameter. `f32` bisection cannot resolve a curve that is flat
    /// at a point, which is exactly where the solver needs checking.
    fn reference(curve: Easing, x: f32) -> f64 {
        let x = f64::from(x);
        match curve {
            Easing::Linear => x,
            Easing::Smooth => x * x * (3.0 - 2.0 * x),
            Easing::CubicBezier { x1, y1, x2, y2 } => {
                let (x1, y1, x2, y2) = (f64::from(x1), f64::from(y1), f64::from(x2), f64::from(y2));
                let axis = |t: f64, p1: f64, p2: f64| {
                    let one = 1.0 - t;
                    3.0 * one * one * t * p1 + 3.0 * one * t * t * p2 + t * t * t
                };
                let (mut low, mut high) = (0.0_f64, 1.0_f64);
                for _ in 0..60 {
                    let middle = low.midpoint(high);
                    if axis(middle, x1, x2) < x {
                        low = middle;
                    } else {
                        high = middle;
                    }
                }
                axis(low.midpoint(high), y1, y2)
            }
        }
    }

    #[test]
    fn presets_match_their_documented_values() {
        assert_eq!(Easing::MICRO, Easing::SMOOTH);
        assert_eq!(Easing::ENTER, Easing::EASE_OUT);
        assert_eq!(Easing::EXIT, Easing::EASE_IN);
        assert_eq!(Easing::EASE, Easing::cubic_bezier(0.25, 0.1, 0.25, 1.0));
        assert_eq!(Easing::EASE_IN, Easing::cubic_bezier(0.42, 0.0, 1.0, 1.0));
        assert_eq!(Easing::EASE_OUT, Easing::cubic_bezier(0.0, 0.0, 0.58, 1.0));
        assert_eq!(
            Easing::EASE_IN_OUT,
            Easing::cubic_bezier(0.42, 0.0, 0.58, 1.0)
        );
        assert_eq!(Easing::default(), Easing::SMOOTH);
        assert!(Easing::LINEAR.is_linear());
        assert!(!Easing::SMOOTH.is_linear());
    }

    #[test]
    fn linear_and_smooth_follow_their_formulas() {
        assert!(close(Easing::LINEAR.at(0.37), 0.37));
        let t = 0.25;
        assert!((Easing::SMOOTH.at(t) - t * t * (3.0 - 2.0 * t)).abs() < 1e-6);
        assert!(close(Easing::SMOOTH.at(0.5), 0.5));
        assert_eq!(Progress::at(t).eased(Easing::SMOOTH), Easing::SMOOTH.at(t));
    }

    #[test]
    fn easing_returns_exact_endpoints_and_tolerates_bad_input() {
        for curve in PRESETS {
            assert_eq!(curve.at(0.0), 0.0, "{curve:?}");
            assert_eq!(curve.at(1.0), 1.0, "{curve:?}");
            assert_eq!(curve.at(-1.0), 0.0, "{curve:?}");
            assert_eq!(curve.at(2.0), 1.0, "{curve:?}");
            assert_eq!(curve.at(f32::NAN), 0.0, "{curve:?}");
            assert_eq!(curve.at(f32::INFINITY), 1.0, "{curve:?}");
            assert_eq!(curve.at(f32::NEG_INFINITY), 0.0, "{curve:?}");
        }
    }

    #[test]
    fn cubic_bezier_presets_solve_within_tolerance() {
        for curve in PRESETS {
            for x in samples(100) {
                assert!(close(curve.at(x), reference(curve, x)), "{curve:?} at {x}");
            }
        }
    }

    #[test]
    fn cubic_bezier_overshoots_when_control_points_leave_the_unit_range() {
        let overshoot = Easing::cubic_bezier(0.0, 4.0, 1.0, 0.0);
        // The curve parameter is exactly 0.5 at x = 0.5 for these control
        // points, so the value is 3 * 0.25 * 0.5 * 4 + 0.125.
        assert!(close(overshoot.at(0.5), 1.625));
        assert_eq!(overshoot.at(0.0), 0.0);
        assert_eq!(overshoot.at(1.0), 1.0);

        let dip = Easing::cubic_bezier(1.0, 0.0, 0.0, -4.0);
        assert!(close(dip.at(0.5), -1.375));
        assert!(dip.at(0.5) < 0.0);
    }

    #[test]
    fn cubic_bezier_normalizes_invalid_control_points() {
        assert_eq!(
            Easing::cubic_bezier(-1.0, 0.5, 3.0, 0.5),
            Easing::CubicBezier {
                x1: 0.0,
                y1: 0.5,
                x2: 1.0,
                y2: 0.5
            }
        );
        assert_eq!(
            Easing::cubic_bezier(f32::NAN, f32::NAN, f32::NAN, f32::INFINITY),
            Easing::CubicBezier {
                x1: 0.25,
                y1: 0.0,
                x2: 0.25,
                y2: 0.0
            }
        );
        let clamped = Easing::cubic_bezier(f32::NEG_INFINITY, 1.0, f32::INFINITY, 1.0);
        assert_eq!(clamped.at(0.0), 0.0);
        assert_eq!(clamped.at(1.0), 1.0);
        assert!(clamped.at(0.5).is_finite());
    }

    #[test]
    fn flat_curves_fall_back_to_bisection() {
        // Control points on the diagonal make the slope vanish at both ends.
        let flat = Easing::cubic_bezier(1.0, 0.0, 0.0, 1.0);
        for x in samples(20) {
            assert!(close(flat.at(x), reference(flat, x)), "at {x}");
        }
    }

    #[test]
    fn spring_presets_settle_within_two_seconds_at_sixty_fps() {
        for spring in [Spring::SOFT, Spring::STANDARD, Spring::BOUNCY] {
            let mut motion = SpringMotion::at(0.0);
            for _ in 0..120 {
                motion.advance(spring, 1.0, Duration::from_millis(16));
            }
            assert!(
                motion.is_at_rest(1.0, 0.001),
                "{spring:?} rested at {} / {}",
                motion.value(),
                motion.velocity()
            );
        }
    }

    #[test]
    fn spring_motion_reports_rest_only_near_the_target() {
        let motion = SpringMotion::new(1.0, 0.0);
        assert!(motion.is_at_rest(1.0, 0.001));
        assert!(!motion.is_at_rest(1.01, 0.001));
        assert!(!SpringMotion::new(1.0, 0.01).is_at_rest(1.0, 0.001));
        assert!(!SpringMotion::new(f32::NAN, 0.0).is_at_rest(f32::NAN, 1.0));
    }

    #[test]
    fn a_motion_at_rest_does_not_move() {
        let mut motion = SpringMotion::at(3.0);
        assert!(!motion.advance(Spring::BOUNCY, 3.0, Duration::from_secs(1)));
        assert_eq!(motion, SpringMotion::at(3.0));
    }

    #[test]
    fn under_damped_springs_overshoot_the_target() {
        let mut motion = SpringMotion::at(0.0);
        let mut peak = 0.0_f32;
        for _ in 0..30 {
            motion.advance(Spring::BOUNCY, 1.0, Duration::from_millis(16));
            peak = peak.max(motion.value());
        }
        assert!(peak > 1.1, "bouncy peak was {peak}");

        // Critical damping returns without oscillating.
        let critical = Spring::critically_damped(280.0, 1.0);
        let mut motion = SpringMotion::at(0.0);
        let mut peak = 0.0_f32;
        for _ in 0..60 {
            motion.advance(critical, 1.0, Duration::from_millis(16));
            peak = peak.max(motion.value());
        }
        assert!(peak <= 1.0 + 1e-3, "critical peak was {peak}");
        assert!(motion.is_at_rest(1.0, 0.001));
    }

    #[test]
    fn retargeting_keeps_the_velocity_and_the_value_continuous() {
        let mut motion = SpringMotion::at(0.0);
        for _ in 0..6 {
            assert!(motion.advance(Spring::BOUNCY, 1.0, Duration::from_millis(16)));
        }
        let before = motion;
        assert!(before.value() > 0.0 && before.value() < 1.0);

        // Retargeting is just the next call with a new target: nothing jumps.
        assert!(!motion.advance(Spring::BOUNCY, 0.0, Duration::ZERO));
        assert_eq!(motion, before);
        assert!(motion.advance(Spring::BOUNCY, 0.0, Duration::from_millis(1)));
        assert!(
            motion.velocity() > 0.0,
            "momentum carries past the old heading"
        );
        assert!(motion.value() > before.value());
        assert!(
            motion.value() - before.value() < 0.05,
            "the value stays continuous"
        );

        for _ in 0..240 {
            motion.advance(Spring::BOUNCY, 0.0, Duration::from_millis(16));
        }
        assert!(motion.is_at_rest(0.0, 0.001));
    }

    #[test]
    fn long_deltas_snap_and_short_ones_integrate() {
        let mut motion = SpringMotion::at(0.0);
        assert!(!motion.advance(Spring::BOUNCY, 1.0, Duration::from_millis(200)));
        assert_eq!(motion, SpringMotion::at(1.0));

        let mut integrated = SpringMotion::at(0.0);
        assert!(integrated.advance(Spring::BOUNCY, 1.0, Duration::from_millis(130)));
        assert!(!integrated.is_at_rest(1.0, 0.001));
        assert!(integrated.velocity().abs() > 0.0);
    }

    #[test]
    fn zero_delta_and_invalid_targets_are_no_ops() {
        let mut motion = SpringMotion::new(0.25, 2.0);
        assert!(!motion.advance(Spring::STANDARD, 1.0, Duration::ZERO));
        assert_eq!(motion.value(), 0.25);
        assert_eq!(motion.velocity(), 2.0);
        assert!(!motion.advance(Spring::STANDARD, f32::NAN, Duration::from_secs(1)));
        assert_eq!(motion.value(), 0.25);
    }

    #[test]
    fn invalid_spring_parameters_fall_back_to_the_standard_values() {
        assert_eq!(
            Spring::new(0.0, f32::NAN, -5.0),
            Spring::new(200.0, 24.0, 1.0)
        );
        assert_eq!(Spring::new(300.0, 10.0, 2.0).mass, 2.0);
        assert_eq!(
            Spring::critically_damped(0.0, 0.0),
            Spring::critically_damped(200.0, 1.0)
        );
        let critical = Spring::critically_damped(100.0, 4.0);
        assert!((critical.damping - 40.0).abs() < 1e-3);
    }

    #[test]
    fn spring_energy_never_grows_at_thirty_frames_per_second() {
        for spring in [Spring::SOFT, Spring::STANDARD, Spring::BOUNCY] {
            let mut motion = SpringMotion::at(0.0);
            let initial = 0.5 * spring.stiffness;
            let mut peak = initial;
            let mut energy = initial;
            for _ in 0..60 {
                motion.advance(spring, 1.0, Duration::from_millis(33));
                energy = 0.5 * spring.mass * motion.velocity().powi(2)
                    + 0.5 * spring.stiffness * (motion.value() - 1.0).powi(2);
                assert!(
                    energy <= peak * (1.0 + 1e-4),
                    "{spring:?}: energy grew from {peak} to {energy}"
                );
                peak = peak.max(energy);
            }
            assert!(energy < initial * 0.01, "{spring:?}: energy must drain");
        }
    }

    #[test]
    fn progress_advances_by_steps_and_snaps_at_a_full_step() {
        let mut progress = Progress::toward(0.0, 1.0);
        assert!(progress.advance(0.25));
        assert_eq!(progress.value(), 0.25);
        assert!(!progress.is_settled());
        assert!(progress.advance(0.9));
        assert_eq!(progress.value(), 1.0);
        assert!(progress.is_settled());
        assert!(!progress.advance(0.5));

        let mut down = Progress::at(1.0);
        assert!(down.set_target(0.0));
        assert!(down.advance(0.3));
        assert!((down.value() - 0.7).abs() < 1e-6);
        assert!(down.advance(5.0));
        assert_eq!(down.value(), 0.0);
    }

    #[test]
    fn progress_ignores_non_finite_and_equal_targets() {
        let mut progress = Progress::at(0.4);
        assert!(!progress.set_target(f32::NAN));
        assert_eq!(progress.target(), 0.4);
        assert!(!progress.set_target(0.4));
        assert!(progress.set_target(7.0));
        assert_eq!(progress.target(), 1.0);
        assert!(progress.set_target(-3.0));
        assert_eq!(progress.target(), 0.0);
        assert_eq!(Progress::at(f32::NAN), Progress::default());
    }

    #[test]
    fn progress_treats_a_stalled_step_as_no_change() {
        let mut progress = Progress::toward(0.5, 1.0);
        assert!(!progress.advance(0.0));
        assert_eq!(progress.value(), 0.5);
        assert!(!progress.advance(-1.0));
        assert_eq!(progress.value(), 0.5);
    }

    #[test]
    fn progress_eases_through_a_curve() {
        let progress = Progress::at(0.25);
        assert_eq!(progress.eased(Easing::LINEAR), 0.25);
        assert_eq!(progress.eased(Easing::SMOOTH), Easing::SMOOTH.at(0.25));
        assert_eq!(Progress::at(1.0).eased(Easing::EASE_IN_OUT), 1.0);
    }
}
