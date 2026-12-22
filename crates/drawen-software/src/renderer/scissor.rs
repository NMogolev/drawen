//! Scissor clips on the GPU executors' rule.
//!
//! Both GPU executors turn every pushed clip into a rectangle of whole
//! physical pixels, intersect the stack, and then shade or skip pixels as a
//! whole. The software renderer keeps the same rectangles, so a clipped edge
//! lands on the same pixels, and it intersects them once instead of testing
//! the clip stack per pixel.

use std::sync::Arc;

use drawen_core::{Affine, Point, Rect, Size};

/// A half-open rectangle of physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Scissor {
    left: u32,
    top: u32,
    right: u32,
    bottom: u32,
}

impl Scissor {
    /// Returns `(left, top, right, bottom)` in physical pixels.
    pub(super) const fn bounds(self) -> (u32, u32, u32, u32) {
        (self.left, self.top, self.right, self.bottom)
    }

    /// An exact rectangle of physical pixels, used for the damage region.
    pub(super) const fn exact(left: u32, top: u32, right: u32, bottom: u32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    /// Converts a transformed logical rectangle to whole pixels the way the
    /// GPU executors do: every pixel the rectangle touches is in.
    pub(super) fn from_rect(
        rect: Rect,
        transform: Affine,
        scale_factor: f32,
        width: u32,
        height: u32,
    ) -> Self {
        let corners = [
            rect.origin,
            Point::new(rect.right(), rect.origin.y),
            Point::new(rect.origin.x, rect.bottom()),
            Point::new(rect.right(), rect.bottom()),
        ];
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for corner in corners {
            let point = transform.transform_point(corner);
            min_x = min_x.min(point.x);
            min_y = min_y.min(point.y);
            max_x = max_x.max(point.x);
            max_y = max_y.max(point.y);
        }
        Self {
            left: clamp_pixel((min_x * scale_factor).floor(), width),
            top: clamp_pixel((min_y * scale_factor).floor(), height),
            right: clamp_pixel((max_x * scale_factor).ceil(), width),
            bottom: clamp_pixel((max_y * scale_factor).ceil(), height),
        }
    }

    pub(super) fn intersect(self, other: Self) -> Self {
        Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }

    /// Moves the rectangle into a buffer whose origin is `(dx, dy)` physical
    /// pixels inside this one. Edges that fall before the new origin clip away.
    pub(super) fn translated(self, dx: u32, dy: u32) -> Self {
        Self {
            left: self.left.saturating_sub(dx),
            top: self.top.saturating_sub(dy),
            right: self.right.saturating_sub(dx),
            bottom: self.bottom.saturating_sub(dy),
        }
    }

    /// The pixel columns visible on row `y`, or `None` when the row is
    /// clipped out entirely.
    pub(super) fn row(self, y: u32) -> Option<(u32, u32)> {
        (self.top <= y && y < self.bottom && self.left < self.right)
            .then_some((self.left, self.right))
    }

    /// The scissor as a logical rectangle grown by one pixel on every side:
    /// anything outside it cannot paint a pixel inside the scissor.
    pub(super) fn logical_outset(self, scale_factor: f32) -> Rect {
        let (left, top, right, bottom) = (
            as_f32(self.left) - 1.0,
            as_f32(self.top) - 1.0,
            as_f32(self.right) + 1.0,
            as_f32(self.bottom) + 1.0,
        );
        Rect::new(
            Point::new(left / scale_factor, top / scale_factor),
            Size::new((right - left) / scale_factor, (bottom - top) / scale_factor)
                .expect("a scissor inside the target stays a valid rectangle"),
        )
    }
}

fn as_f32(value: u32) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    {
        value as f32
    }
}

/// Clamps a physical pixel coordinate into `0..limit`. A non-finite bound
/// comes from an overflowing transform and clips that edge away.
fn clamp_pixel(value: f32, limit: u32) -> u32 {
    if value.is_nan() || value <= 0.0 {
        0
    } else if value >= as_limit(limit) {
        limit
    } else {
        truncate(value, limit)
    }
}

fn as_limit(limit: u32) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    {
        limit as f32
    }
}

fn truncate(value: f32, limit: u32) -> u32 {
    debug_assert!(value < as_limit(limit));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        value as u32
    }
}

/// Persistent clip stack shared between saved states.
///
/// `Save` snapshots the whole render state, so a copying clip vector made
/// nested saves quadratic in clip depth. Here a snapshot only clones one
/// `Arc`: pushing allocates a single immutable node, and popping or
/// restoring moves pointers, even for unbalanced display lists. Each node
/// stores its clip already intersected with every clip below it.
#[derive(Clone, Default)]
pub(super) struct ClipStack {
    top: Option<Arc<ClipNode>>,
}

struct ClipNode {
    /// This clip intersected with every clip pushed before it.
    visible: Scissor,
    parent: Option<Arc<ClipNode>>,
    len: usize,
}

impl ClipStack {
    pub(super) fn push(&mut self, scissor: Scissor) {
        let parent = self.top.take();
        let visible = parent
            .as_ref()
            .map_or(scissor, |node| scissor.intersect(node.visible));
        let len = self.len() + 1;
        self.top = Some(Arc::new(ClipNode {
            visible,
            parent,
            len,
        }));
    }

    pub(super) fn pop(&mut self) {
        if let Some(top) = self.top.take() {
            self.top.clone_from(&top.parent);
        }
    }

    pub(super) fn len(&self) -> usize {
        self.top.as_ref().map_or(0, |node| node.len)
    }

    /// The rectangle of pixels visible through every clip, or `None` when
    /// nothing is clipped.
    pub(super) fn visible(&self) -> Option<Scissor> {
        self.top.as_ref().map(|node| node.visible)
    }
}

#[cfg(test)]
mod tests {
    use drawen_core::{Affine, Point, Rect, Size};

    use super::Scissor;

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect::new(
            Point::new(x, y),
            Size::new(width, height).expect("finite size"),
        )
    }

    #[test]
    fn clip_rectangles_cover_every_touched_pixel() {
        // A clip from 2.6 to 5.4 starts on pixel 2 and ends past pixel 5.
        assert_eq!(
            Scissor::from_rect(rect(2.6, 0.0, 2.8, 4.0), Affine::IDENTITY, 1.0, 10, 10),
            Scissor::exact(2, 0, 6, 4)
        );
        // A scale factor below one shrinks the rectangle before rounding.
        assert_eq!(
            Scissor::from_rect(rect(2.0, 2.0, 4.0, 4.0), Affine::IDENTITY, 0.5, 10, 10),
            Scissor::exact(1, 1, 3, 3)
        );
    }

    #[test]
    fn rows_outside_the_scissor_are_clipped_out() {
        let scissor = Scissor::exact(3, 4, 7, 6);
        assert_eq!(scissor.row(3), None);
        assert_eq!(scissor.row(4), Some((3, 7)));
        assert_eq!(scissor.row(5), Some((3, 7)));
        assert_eq!(scissor.row(6), None);
    }

    #[test]
    fn an_empty_scissor_hides_every_row() {
        assert_eq!(Scissor::exact(5, 0, 5, 9).row(0), None);
    }
}
