use drawen_core::{Constraints, Point, Size};
use drawen_ui::{ChildLayout, LayoutContext, LayoutResult, StyleTarget, Widget};

/// A single-child container with optional explicit dimensions.
pub struct SizedBox {
    width: Option<f32>,
    height: Option<f32>,
}

impl SizedBox {
    /// Creates a box with optional non-negative dimensions.
    ///
    /// Negative or NaN values are ignored so the widget remains valid.
    #[must_use]
    pub fn new(width: Option<f32>, height: Option<f32>) -> Self {
        Self {
            width: width.filter(|value| value.is_finite() && *value >= 0.0),
            height: height.filter(|value| value.is_finite() && *value >= 0.0),
        }
    }
}

impl Widget for SizedBox {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("sized-box")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let max = constraints.max();
        // The box owns its dimensions: the child is measured against them, not
        // against the incoming constraints, so a fixed box never lets its child
        // overflow the declared size.
        let child_max = size(
            self.width.unwrap_or(max.width()),
            self.height.unwrap_or(max.height()),
        );
        let child_min = size(self.width.unwrap_or(0.0), self.height.unwrap_or(0.0));
        let child_constraints = Constraints::new(child_min, child_max)
            .unwrap_or_else(|_| Constraints::loose(child_max));
        let mut children = Vec::new();
        let child_size = if context.child_count() == 1 {
            let (id, layout) = context
                .layout_child(0, child_constraints)
                .expect("runtime child index is valid");
            children.push(ChildLayout::new(id, Point::ZERO));
            layout.size()
        } else {
            Size::ZERO
        };
        let target = constraints.constrain(size(
            self.width.unwrap_or(child_size.width()),
            self.height.unwrap_or(child_size.height()),
        ));
        LayoutResult::with_children(target, children)
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("sized box dimensions are valid")
}
