use drawen_core::{Constraints, Point, Size};
use drawen_ui::{ChildLayout, LayoutContext, LayoutResult, StyleTarget, Widget};

/// A single-child container that centers its child and fills the available space.
///
/// Unlike [`crate::Align`], which shrink-wraps its child, a center expands to the
/// maximum bounded constraints on each axis and places the child in the middle of
/// that area. On an unbounded axis it falls back to the child's own extent, so a
/// center inside a [`drawen_ui::Row`] or [`drawen_ui::Column`] still sizes to its
/// content along the unbounded main axis.
#[derive(Default)]
pub struct Center;

impl Center {
    /// Creates an empty centering container.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl Widget for Center {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("center")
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
        let (id, layout) = context
            .layout_child(0, Constraints::loose(constraints.max()))
            .expect("runtime child index is valid");
        let child_size = layout.size();
        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width()
        } else {
            child_size.width()
        };
        let height = if max.height().is_finite() {
            max.height()
        } else {
            child_size.height()
        };
        let size = constraints.constrain(size(width, height));
        children.push(ChildLayout::new(
            id,
            Point::new(
                ((size.width() - child_size.width()) / 2.0).max(0.0),
                ((size.height() - child_size.height()) / 2.0).max(0.0),
            ),
        ));
        LayoutResult::with_children(size, children)
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("center layout sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use drawen_core::{Constraints, Point, Size};
    use drawen_ui::UiRuntime;

    use super::Center;
    use crate::SizedBox;

    fn size(width: f32, height: f32) -> Size {
        Size::new(width, height).expect("valid test size")
    }

    #[test]
    fn fills_the_available_area_and_centers_the_child() {
        let mut runtime = UiRuntime::new(Center::new());
        let child = runtime
            .append_child(runtime.root(), SizedBox::new(Some(20.0), Some(10.0)))
            .expect("center exists");
        let result = runtime
            .layout(Constraints::loose(size(100.0, 60.0)))
            .expect("center layout succeeds");
        assert_eq!(result.size(), size(100.0, 60.0));
        let bounds = runtime.bounds(child).expect("child remains live");
        assert_eq!(bounds.origin, Point::new(40.0, 25.0));
    }

    #[test]
    fn shrink_wraps_the_child_on_unbounded_axes() {
        let mut runtime = UiRuntime::new(Center::new());
        runtime
            .append_child(runtime.root(), SizedBox::new(Some(20.0), Some(10.0)))
            .expect("center exists");
        let result = runtime
            .layout(Constraints::UNBOUNDED)
            .expect("center layout succeeds");
        assert_eq!(result.size(), size(20.0, 10.0));
    }

    #[test]
    fn without_a_child_it_takes_no_space() {
        let mut runtime = UiRuntime::new(Center::new());
        let result = runtime
            .layout(Constraints::loose(size(100.0, 60.0)))
            .expect("center layout succeeds");
        assert_eq!(result.size(), Size::ZERO);
    }
}
