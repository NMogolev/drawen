use drawen_core::{Constraints, Point, Size};
use drawen_ui::{ChildLayout, FlexParams, LayoutContext, LayoutResult, StyleTarget, Widget};

/// A single-child flex slot for a [`drawen_ui::Row`] or [`drawen_ui::Column`].
///
/// Append the real child inside the wrapper, then declare how the slot shares
/// the container's main axis: [`Self::grow`] takes a share of leftover space,
/// [`Self::shrink`] absorbs overflow, and [`Self::basis`] overrides the natural
/// starting size. The wrapper forwards its constraints to the child and reports
/// the child's size, so the container can re-measure the slot at its resolved
/// main size. [`Self::expanded`] is the common "fill the remainder" sugar
/// (`grow = 1`).
///
/// A wrapper with no parameters keeps the child's natural size, so adding one
/// never changes the default layout.
#[derive(Default)]
pub struct Flexible {
    params: FlexParams,
}

impl Flexible {
    /// Creates a flex slot that keeps its child's natural size.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            params: FlexParams::NONE,
        }
    }

    /// Creates a flex slot that fills all leftover main-axis space (`grow = 1`).
    ///
    /// This is the "stretch to the remainder" wrapper: place it between fixed
    /// siblings, or wrap a [`crate::Spacer`] to push them apart.
    #[must_use]
    pub fn expanded() -> Self {
        Self {
            params: FlexParams::NONE.with_grow(1.0),
        }
    }

    /// Returns this slot with a grow weight (negative/NaN become zero).
    #[must_use]
    pub fn grow(mut self, grow: f32) -> Self {
        self.params = self.params.with_grow(grow);
        self
    }

    /// Returns this slot with a shrink weight (negative/NaN become zero).
    #[must_use]
    pub fn shrink(mut self, shrink: f32) -> Self {
        self.params = self.params.with_shrink(shrink);
        self
    }

    /// Returns this slot with an explicit main-axis basis in logical pixels.
    #[must_use]
    pub fn basis(mut self, basis: f32) -> Self {
        self.params = self.params.with_basis(basis);
        self
    }

    /// Returns the flex parameters this slot declares.
    #[must_use]
    pub const fn params(&self) -> FlexParams {
        self.params
    }

    /// Replaces the grow weight. After mounting, call through
    /// `runtime.widget_mut_as::<Flexible>(id)` so the container relayouts.
    pub fn set_grow(&mut self, grow: f32) {
        self.params = self.params.with_grow(grow);
    }

    /// Replaces the shrink weight.
    pub fn set_shrink(&mut self, shrink: f32) {
        self.params = self.params.with_shrink(shrink);
    }

    /// Replaces the main-axis basis.
    pub fn set_basis(&mut self, basis: f32) {
        self.params = self.params.with_basis(basis);
    }
}

impl Widget for Flexible {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn flex_params(&self) -> FlexParams {
        self.params
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("flexible")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let mut children = Vec::new();
        let child_size = if context.child_count() == 1 {
            let (id, layout) = context
                .layout_child(0, constraints)
                .expect("runtime child index is valid");
            children.push(ChildLayout::new(id, Point::ZERO));
            layout.size()
        } else {
            Size::ZERO
        };
        LayoutResult::with_children(constraints.constrain(child_size), children)
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use drawen_core::{Constraints, Point, Size};
    use drawen_ui::{Row, UiRuntime};

    use super::Flexible;
    use crate::SizedBox;

    fn size(width: f32, height: f32) -> Size {
        Size::new(width, height).expect("valid test size")
    }

    #[test]
    fn expanded_fills_the_remainder() {
        let mut runtime = UiRuntime::new(Row::new());
        runtime
            .append_child(runtime.root(), SizedBox::new(Some(50.0), Some(20.0)))
            .expect("row exists");
        let slot = runtime
            .append_child(runtime.root(), Flexible::expanded())
            .expect("row exists");
        let inner = runtime
            .append_child(slot, SizedBox::new(Some(10.0), Some(10.0)))
            .expect("slot exists");
        runtime
            .append_child(runtime.root(), SizedBox::new(Some(30.0), Some(20.0)))
            .expect("row exists");
        let result = runtime
            .layout(Constraints::loose(size(200.0, 100.0)))
            .expect("layout succeeds");
        assert_eq!(result.size(), size(200.0, 20.0));
        let bounds = runtime.bounds(inner).expect("inner child live");
        assert_eq!(bounds.origin, Point::new(50.0, 0.0));
        assert_eq!(bounds.size.width(), 120.0);
    }

    #[test]
    fn no_parameters_keeps_the_natural_size() {
        let mut runtime = UiRuntime::new(Row::new());
        let slot = runtime
            .append_child(runtime.root(), Flexible::new())
            .expect("row exists");
        runtime
            .append_child(slot, SizedBox::new(Some(50.0), Some(20.0)))
            .expect("slot exists");
        let result = runtime
            .layout(Constraints::loose(size(200.0, 100.0)))
            .expect("layout succeeds");
        assert_eq!(result.size(), size(50.0, 20.0));
    }

    #[test]
    fn set_grow_after_mount_relayouts() {
        let mut runtime = UiRuntime::new(Row::new());
        let slot = runtime
            .append_child(runtime.root(), Flexible::new())
            .expect("row exists");
        let inner = runtime
            .append_child(slot, SizedBox::new(Some(10.0), Some(10.0)))
            .expect("slot exists");
        runtime
            .layout(Constraints::loose(size(200.0, 100.0)))
            .expect("layout succeeds");
        assert_eq!(runtime.bounds(inner).expect("live").size.width(), 10.0);
        runtime
            .widget_mut_as::<Flexible>(slot)
            .expect("slot is a Flexible")
            .set_grow(1.0);
        runtime
            .layout(Constraints::loose(size(200.0, 100.0)))
            .expect("layout succeeds");
        assert_eq!(runtime.bounds(inner).expect("live").size.width(), 200.0);
    }
}
