//! Shared procedural control glyphs.
//!
//! Checkmarks and chevrons are painted as rotated capsule segments — the same
//! technique the spinner uses — so they stay crisp at any size without font
//! glyphs or raster assets.

use drawen_core::{Affine, Color, Point, Rect, Size};
use drawen_render::PaintContext;

/// Paints a checkmark inside `bounds`.
///
/// The tick spans the middle of the box: a short arm descends to the elbow
/// and a long arm ascends from it, both rounded capsules of `thickness`.
pub(crate) fn paint_tick(
    context: &mut PaintContext<'_>,
    bounds: Rect,
    thickness: f32,
    color: Color,
) {
    let side = bounds.size.width().min(bounds.size.height());
    let origin = bounds.origin;
    let point = |x: f32, y: f32| Point::new(origin.x + x * side, origin.y + y * side);
    let quarter = std::f32::consts::FRAC_PI_4;
    // Short arm (0.24, 0.52) -> (0.42, 0.70); long arm continues up-right to
    // (0.79, 0.33). Midpoints carry the rotated capsules.
    segment(
        context,
        point(0.33, 0.61),
        0.26 * side,
        quarter,
        thickness,
        color,
    );
    segment(
        context,
        point(0.60, 0.52),
        0.52 * side,
        -quarter,
        thickness,
        color,
    );
}

/// Paints a chevron centered on `center`, opening downward unless `up`.
///
/// `width` is the horizontal span; the arms rise or drop by half of it.
pub(crate) fn paint_chevron(
    context: &mut PaintContext<'_>,
    center: Point,
    width: f32,
    thickness: f32,
    up: bool,
    color: Color,
) {
    let quarter = std::f32::consts::FRAC_PI_4;
    let arm = width * std::f32::consts::FRAC_1_SQRT_2;
    let (left, right) = if up {
        (-quarter, quarter)
    } else {
        (quarter, -quarter)
    };
    segment(
        context,
        Point::new(center.x - width / 4.0, center.y),
        arm,
        left,
        thickness,
        color,
    );
    segment(
        context,
        Point::new(center.x + width / 4.0, center.y),
        arm,
        right,
        thickness,
        color,
    );
}

/// Paints one rounded capsule centered on `center`, rotated by `angle`.
///
/// The capsule is the shared stroke primitive of the procedural glyphs: a
/// filled rounded rect of `length` × `thickness` with fully rounded ends,
/// recorded under a single composed transform.
pub(crate) fn segment(
    context: &mut PaintContext<'_>,
    center: Point,
    length: f32,
    angle: f32,
    thickness: f32,
    color: Color,
) {
    let rect = Rect::new(
        Point::new(-length / 2.0, -thickness / 2.0),
        Size::new(length, thickness).expect("glyph segments stay finite"),
    );
    let transform = Affine::rotate(angle).then(Affine::translate(center.x, center.y));
    context.with_transform(transform, |context| {
        context.fill_rounded_rect(rect, thickness / 2.0, color);
    });
}

#[cfg(test)]
mod tests {
    use drawen_core::{Point, Rect, Size};
    use drawen_render::{DisplayCommand, DisplayList, PaintContext};

    use super::{paint_chevron, paint_tick};

    fn commands(paint: impl FnOnce(&mut PaintContext<'_>)) -> DisplayList {
        let mut list = DisplayList::new();
        paint(&mut PaintContext::new(&mut list));
        list
    }

    #[test]
    fn tick_paints_two_rotated_capsules_inside_bounds() {
        let bounds = Rect::new(Point::new(10.0, 20.0), Size::new(18.0, 18.0).unwrap());
        let list = commands(|context| {
            paint_tick(context, bounds, 2.0, drawen_core::Color::WHITE);
        });
        let segments: Vec<_> = list
            .commands()
            .iter()
            .filter_map(|command| match command {
                DisplayCommand::FillRoundedRect { rect, corners, .. } => {
                    Some((*rect, corners.radii.top_left))
                }
                _ => None,
            })
            .collect();
        assert_eq!(segments.len(), 2, "tick is two capsule segments");
        let transforms: Vec<_> = list
            .commands()
            .iter()
            .filter_map(|command| match command {
                DisplayCommand::Transform { transform } => Some(*transform),
                _ => None,
            })
            .collect();
        assert_eq!(transforms.len(), 2);
        for ((rect, radius), transform) in segments.iter().zip(&transforms) {
            assert!((*radius - 1.0).abs() < f32::EPSILON, "capsule ends");
            for corner in [
                Point::new(rect.origin.x, rect.origin.y),
                Point::new(rect.right(), rect.bottom()),
            ] {
                let mapped = transform.transform_point(corner);
                assert!(
                    mapped.x >= bounds.origin.x - 1.0
                        && mapped.x <= bounds.right() + 1.0
                        && mapped.y >= bounds.origin.y - 1.0
                        && mapped.y <= bounds.bottom() + 1.0,
                    "tick stays inside the indicator"
                );
            }
        }
        assert!(
            list.commands()
                .iter()
                .filter(|command| matches!(command, DisplayCommand::Save))
                .count()
                == list
                    .commands()
                    .iter()
                    .filter(|command| matches!(command, DisplayCommand::Restore))
                    .count(),
            "transform scopes balance"
        );
    }

    #[test]
    fn chevron_mirrors_when_opening_up() {
        let center = Point::new(50.0, 50.0);
        let down = commands(|context| {
            paint_chevron(context, center, 8.0, 1.6, false, drawen_core::Color::WHITE);
        });
        let up = commands(|context| {
            paint_chevron(context, center, 8.0, 1.6, true, drawen_core::Color::WHITE);
        });
        let angles = |list: &DisplayList| -> Vec<f32> {
            list.commands()
                .iter()
                .filter_map(|command| match command {
                    DisplayCommand::Transform { transform } => {
                        Some(transform.xy.atan2(transform.xx))
                    }
                    _ => None,
                })
                .collect()
        };
        let down_angles = angles(&down);
        let up_angles = angles(&up);
        assert_eq!(down_angles.len(), 2);
        assert_eq!(up_angles.len(), 2);
        for (down, up) in down_angles.iter().zip(&up_angles) {
            assert!((down + up).abs() < 1e-5, "up chevron mirrors the down one");
        }
        assert!(down_angles[0] > 0.0, "left arm descends toward the elbow");
        assert!(down_angles[1] < 0.0, "right arm ascends from the elbow");
    }
}
