use drawen_core::{Constraints, Point, Size};
use drawen_ui::{ChildLayout, LayoutContext, LayoutResult, StyleTarget, Widget};

/// A single-child container that forces its child to a fixed width/height ratio.
///
/// The ratio is `width / height` and must be finite and positive. The container
/// picks the largest size that honors the ratio inside the incoming constraints,
/// preferring to fill the available width first and falling back to the height
/// when the width is unbounded or the derived height would overflow. The child is
/// then laid out tightly to that size, so it always sees a definite box.
pub struct AspectRatio {
    ratio: f32,
}

impl AspectRatio {
    /// Creates an aspect-ratio container with the supplied `width / height` ratio.
    ///
    /// # Panics
    ///
    /// Panics when `ratio` is not finite or is not positive.
    #[must_use]
    pub fn new(ratio: f32) -> Self {
        assert!(
            ratio.is_finite() && ratio > 0.0,
            "aspect ratio must be finite and positive"
        );
        Self { ratio }
    }

    /// Returns the configured `width / height` ratio.
    #[must_use]
    pub const fn ratio(&self) -> f32 {
        self.ratio
    }
}

impl Widget for AspectRatio {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("aspect-ratio")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let mut children = Vec::new();
        if context.child_count() != 1 {
            return LayoutResult::with_children(constraints.constrain(Size::ZERO), children);
        }
        let max = constraints.max();
        let min = constraints.min();
        let (width, height) = if max.width().is_finite() {
            let width = max.width();
            let height = width / self.ratio;
            if height > max.height() {
                (max.height() * self.ratio, max.height())
            } else {
                (width, height)
            }
        } else if max.height().is_finite() {
            (max.height() * self.ratio, max.height())
        } else {
            // Both axes are unbounded: derive the box from the child's natural
            // width so the ratio still resolves to a definite size.
            let (_, natural) = context
                .layout_child(0, Constraints::loose(max))
                .expect("runtime child index is valid");
            let width = natural.size().width();
            (width, width / self.ratio)
        };
        let width = width.max(min.width());
        let height = height.max(min.height());
        let size = constraints.constrain(size(width, height));
        let (id, _) = context
            .layout_child(
                0,
                Constraints::tight(size).expect("aspect ratio size is finite"),
            )
            .expect("runtime child index is valid");
        children.push(ChildLayout::new(id, Point::ZERO));
        LayoutResult::with_children(size, children)
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("aspect ratio sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use drawen_core::{Constraints, Size};
    use drawen_ui::UiRuntime;

    use super::AspectRatio;
    use crate::SizedBox;

    fn size(width: f32, height: f32) -> Size {
        Size::new(width, height).expect("valid test size")
    }

    #[test]
    fn derives_height_from_the_available_width() {
        let mut runtime = UiRuntime::new(AspectRatio::new(2.0));
        runtime
            .append_child(runtime.root(), SizedBox::new(Some(10.0), Some(10.0)))
            .expect("aspect ratio exists");
        let result = runtime
            .layout(Constraints::loose(size(100.0, 100.0)))
            .expect("aspect ratio layout succeeds");
        assert_eq!(result.size(), size(100.0, 50.0));
    }

    #[test]
    fn falls_back_to_the_height_when_the_width_overflows() {
        let mut runtime = UiRuntime::new(AspectRatio::new(2.0));
        runtime
            .append_child(runtime.root(), SizedBox::new(Some(10.0), Some(10.0)))
            .expect("aspect ratio exists");
        let result = runtime
            .layout(Constraints::loose(size(100.0, 20.0)))
            .expect("aspect ratio layout succeeds");
        assert_eq!(result.size(), size(40.0, 20.0));
    }

    #[test]
    fn uses_the_child_width_when_both_axes_are_unbounded() {
        let mut runtime = UiRuntime::new(AspectRatio::new(2.0));
        runtime
            .append_child(runtime.root(), SizedBox::new(Some(30.0), Some(90.0)))
            .expect("aspect ratio exists");
        let result = runtime
            .layout(Constraints::UNBOUNDED)
            .expect("aspect ratio layout succeeds");
        assert_eq!(result.size(), size(30.0, 15.0));
    }

    #[test]
    #[should_panic(expected = "aspect ratio must be finite and positive")]
    fn rejects_a_non_positive_ratio() {
        let _ = AspectRatio::new(0.0);
    }
}
