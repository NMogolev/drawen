use core::fmt;

use crate::Size;

/// A valid range of sizes a widget may occupy during layout.
///
/// Every instance preserves `0 <= min <= max` independently for width and
/// height. Maximum dimensions may be positive infinity to represent an
/// unbounded axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Constraints {
    min: Size,
    max: Size,
}

impl Constraints {
    /// Constraints that permit only zero size.
    pub const ZERO: Self = Self {
        min: Size::ZERO,
        max: Size::ZERO,
    };

    /// Constraints without upper bounds.
    pub const UNBOUNDED: Self = Self {
        min: Size::ZERO,
        max: Size::UNBOUNDED,
    };

    /// Builds validated constraints.
    ///
    /// # Errors
    ///
    /// Returns [`ConstraintError`] when a minimum is infinite or a minimum
    /// exceeds its maximum. [`Size`] rejects negative and NaN dimensions when
    /// it is constructed.
    pub fn new(min: Size, max: Size) -> Result<Self, ConstraintError> {
        if !min.width().is_finite() || !min.height().is_finite() {
            return Err(ConstraintError::InvalidMinimum);
        }

        if min.width() > max.width() || min.height() > max.height() {
            return Err(ConstraintError::MinimumExceedsMaximum);
        }

        Ok(Self { min, max })
    }

    /// Builds constraints whose lower bound is zero.
    #[must_use]
    pub const fn loose(max: Size) -> Self {
        Self {
            min: Size::ZERO,
            max,
        }
    }

    /// Builds constraints that require exactly `size`.
    ///
    /// # Errors
    ///
    /// Returns [`ConstraintError`] when `size` has an infinite dimension.
    pub fn tight(size: Size) -> Result<Self, ConstraintError> {
        Self::new(size, size)
    }

    /// Builds valid constraints without failing, clamping infinite minimum
    /// axes to `0.0` and raising any maximum axis below its minimum.
    #[must_use]
    pub fn new_clamped(min: Size, max: Size) -> Self {
        let min_w = if min.width().is_finite() {
            min.width()
        } else {
            0.0
        };
        let min_h = if min.height().is_finite() {
            min.height()
        } else {
            0.0
        };
        let max_w = max.width().max(min_w);
        let max_h = max.height().max(min_h);
        Self {
            min: Size::new_clamped(min_w, min_h),
            max: Size::new_clamped(max_w, max_h),
        }
    }

    /// Builds tight constraints for `size` without failing.
    ///
    /// Each finite axis is pinned to `min == max == extent`; any infinite axis
    /// falls back to `min = 0.0, max = +inf`.
    #[must_use]
    pub fn tight_clamped(size: Size) -> Self {
        Self::new_clamped(size, size)
    }

    /// Shorthand for `Constraints::tight_clamped(Size::wh(width, height))`.
    #[must_use]
    pub fn tight_wh(width: f32, height: f32) -> Self {
        Self::tight_clamped(Size::wh(width, height))
    }

    /// Returns the minimum permitted size.
    #[must_use]
    pub const fn min(self) -> Size {
        self.min
    }

    /// Returns the maximum permitted size.
    #[must_use]
    pub const fn max(self) -> Size {
        self.max
    }

    /// Clamps `size` into this range.
    #[must_use]
    pub fn constrain(self, size: Size) -> Size {
        size.clamp(self.min, self.max)
    }

    /// Returns the largest finite size permitted by these constraints.
    ///
    /// Each axis uses [`Self::max`] when finite and falls back to [`Self::min`]
    /// when unbounded, then clamps into `self`.
    #[must_use]
    pub fn available_size(self) -> Size {
        let width = if self.max.width().is_finite() {
            self.max.width()
        } else {
            self.min.width()
        };
        let height = if self.max.height().is_finite() {
            self.max.height()
        } else {
            self.min.height()
        };
        self.constrain(Size::new_clamped(width, height))
    }

    /// Returns whether `size` lies within this range.
    #[must_use]
    pub fn contains(self, size: Size) -> bool {
        size.width() >= self.min.width()
            && size.width() <= self.max.width()
            && size.height() >= self.min.height()
            && size.height() <= self.max.height()
    }
}

/// Why a [`Constraints`] constructor rejected its bounds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConstraintError {
    /// A minimum dimension was infinite.
    InvalidMinimum,
    /// A minimum dimension was greater than its corresponding maximum.
    MinimumExceedsMaximum,
}

impl fmt::Display for ConstraintError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidMinimum => "constraint minima must be finite",
            Self::MinimumExceedsMaximum => "constraint minimum cannot exceed maximum",
        })
    }
}

impl std::error::Error for ConstraintError {}

#[cfg(test)]
mod tests {
    use super::{ConstraintError, Constraints};
    use crate::Size;

    fn size(width: f32, height: f32) -> Size {
        Size::new(width, height).expect("valid test size")
    }

    #[test]
    fn accepts_unbounded_axes_and_preserves_bounds() {
        let constraints = Constraints::new(size(10.0, 20.0), size(f32::INFINITY, 100.0))
            .expect("valid constraints");

        assert_eq!(constraints.min(), size(10.0, 20.0));
        assert_eq!(constraints.max(), size(f32::INFINITY, 100.0));
        assert_eq!(constraints.constrain(size(5.0, 120.0)), size(10.0, 100.0));
        assert_eq!(constraints.available_size(), size(10.0, 100.0));
    }

    #[test]
    fn size_new_clamped_floors_negative_and_nan_extents() {
        assert_eq!(Size::new_clamped(-5.0, f32::NAN), Size::ZERO);
        assert_eq!(Size::new_clamped(40.0, 20.0), size(40.0, 20.0));
        assert_eq!(
            Constraints::UNBOUNDED.available_size(),
            Size::ZERO
        );
    }

    #[test]
    fn rejects_infinite_or_reversed_minima() {
        assert_eq!(
            Constraints::new(size(f32::INFINITY, 0.0), size(f32::INFINITY, 1.0)),
            Err(ConstraintError::InvalidMinimum)
        );
        assert_eq!(
            Constraints::new(size(2.0, 0.0), size(1.0, 1.0)),
            Err(ConstraintError::MinimumExceedsMaximum)
        );
    }

    #[test]
    fn infallible_size_wh_and_clamped_constraints_never_fail() {
        assert_eq!(Size::wh(320.0, 200.0), size(320.0, 200.0));
        assert_eq!(Size::wh(-10.0, f32::NAN), Size::ZERO);

        let tight = Constraints::tight_wh(100.0, 50.0);
        assert_eq!(tight.min(), size(100.0, 50.0));
        assert_eq!(tight.max(), size(100.0, 50.0));

        let unbounded_tight = Constraints::tight_clamped(Size::wh(f32::INFINITY, 40.0));
        assert_eq!(unbounded_tight.min(), size(0.0, 40.0));
        assert_eq!(unbounded_tight.max(), size(f32::INFINITY, 40.0));

        let clamped = Constraints::new_clamped(Size::wh(50.0, 20.0), Size::wh(10.0, 80.0));
        assert_eq!(clamped.min(), size(50.0, 20.0));
        assert_eq!(clamped.max(), size(50.0, 80.0));
    }
}
