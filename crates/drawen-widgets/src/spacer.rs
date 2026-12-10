use drawen_core::{Constraints, Size};
use drawen_ui::{
    Accessibility, AccessibilityRole, FlexParams, LayoutContext, LayoutResult, StyleTarget, Widget,
};

/// An empty leaf that stretches to fill the space its parent offers.
///
/// A spacer owns no children and paints nothing. On each axis it expands to the
/// maximum the incoming constraints allow when that maximum is finite, and
/// collapses to zero on an unbounded axis. Use [`Spacer::new`] inside a bounded
/// container (a [`crate::Stack`], [`crate::Center`], or a grid cell) to push
/// siblings apart, and [`Spacer::horizontal`] / [`Spacer::vertical`] for a fixed
/// gap along one axis inside a [`drawen_ui::Row`] or [`drawen_ui::Column`], whose
/// main axis is unbounded.
#[derive(Default)]
pub struct Spacer {
    width: Option<f32>,
    height: Option<f32>,
    expanded: bool,
}

impl Spacer {
    /// Creates a spacer that expands to fill the available bounded space.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            width: None,
            height: None,
            expanded: false,
        }
    }

    /// Creates a spacer that fills leftover main-axis space in a bounded
    /// [`drawen_ui::Row`] or [`drawen_ui::Column`] (`grow = 1`).
    ///
    /// Unlike [`Self::new`], which collapses on the unbounded main axis those
    /// containers offer by default, an expanded spacer declares a flex grow
    /// weight, so the container distributes the remainder into it and it pushes
    /// its siblings apart.
    #[must_use]
    pub const fn expanded() -> Self {
        Self {
            width: None,
            height: None,
            expanded: true,
        }
    }

    /// Creates a spacer with a fixed width that fills the available height.
    ///
    /// Negative or non-finite widths are treated as zero.
    #[must_use]
    pub fn horizontal(width: f32) -> Self {
        Self {
            width: Some(finite_extent(width)),
            height: None,
            expanded: false,
        }
    }

    /// Creates a spacer with a fixed height that fills the available width.
    ///
    /// Negative or non-finite heights are treated as zero.
    #[must_use]
    pub fn vertical(height: f32) -> Self {
        Self {
            width: None,
            height: Some(finite_extent(height)),
            expanded: false,
        }
    }

    /// Returns this spacer with an explicit width, filling the available height.
    #[must_use]
    pub fn with_width(mut self, width: f32) -> Self {
        self.width = Some(finite_extent(width));
        self
    }

    /// Returns this spacer with an explicit height, filling the available width.
    #[must_use]
    pub fn with_height(mut self, height: f32) -> Self {
        self.height = Some(finite_extent(height));
        self
    }
}

impl Widget for Spacer {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
        let max = constraints.max();
        let width = self.width.unwrap_or_else(|| bounded(max.width()));
        let height = self.height.unwrap_or_else(|| bounded(max.height()));
        LayoutResult::new(constraints.constrain(size(width, height)))
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("spacer")
    }

    fn flex_params(&self) -> FlexParams {
        if self.expanded {
            FlexParams::NONE.with_grow(1.0)
        } else {
            FlexParams::NONE
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }

    fn accessibility(&self) -> Accessibility {
        let mut accessibility = Accessibility::new(AccessibilityRole::GenericContainer);
        accessibility.hidden = true;
        accessibility
    }
}

fn bounded(extent: f32) -> f32 {
    if extent.is_finite() { extent } else { 0.0 }
}

fn finite_extent(extent: f32) -> f32 {
    if extent.is_finite() {
        extent.max(0.0)
    } else {
        0.0
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("spacer sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use drawen_core::{Constraints, Size};
    use drawen_ui::UiRuntime;

    use super::Spacer;

    fn size(width: f32, height: f32) -> Size {
        Size::new(width, height).expect("valid test size")
    }

    #[test]
    fn expands_to_fill_bounded_constraints() {
        let mut runtime = UiRuntime::new(Spacer::new());
        let result = runtime
            .layout(Constraints::loose(size(120.0, 40.0)))
            .expect("spacer layout succeeds");
        assert_eq!(result.size(), size(120.0, 40.0));
    }

    #[test]
    fn collapses_on_unbounded_axes() {
        let mut runtime = UiRuntime::new(Spacer::new());
        let result = runtime
            .layout(Constraints::UNBOUNDED)
            .expect("spacer layout succeeds");
        assert_eq!(result.size(), Size::ZERO);
    }

    #[test]
    fn horizontal_gap_keeps_its_width_and_fills_height() {
        let mut runtime = UiRuntime::new(Spacer::horizontal(8.0));
        let result = runtime
            .layout(Constraints::loose(size(f32::INFINITY, 24.0)))
            .expect("spacer layout succeeds");
        assert_eq!(result.size(), size(8.0, 24.0));
    }

    #[test]
    fn vertical_gap_keeps_its_height_and_fills_width() {
        let mut runtime = UiRuntime::new(Spacer::vertical(12.0));
        let result = runtime
            .layout(Constraints::loose(size(60.0, f32::INFINITY)))
            .expect("spacer layout succeeds");
        assert_eq!(result.size(), size(60.0, 12.0));
    }

    #[test]
    fn expanded_spacer_fills_the_remainder_in_a_row() {
        use drawen_ui::Row;

        use crate::SizedBox;

        let mut runtime = UiRuntime::new(Row::new());
        runtime
            .append_child(runtime.root(), SizedBox::new(Some(50.0), Some(20.0)))
            .expect("row exists");
        let gap = runtime
            .append_child(runtime.root(), Spacer::expanded())
            .expect("row exists");
        runtime
            .append_child(runtime.root(), SizedBox::new(Some(30.0), Some(20.0)))
            .expect("row exists");
        let result = runtime
            .layout(Constraints::loose(size(200.0, 100.0)))
            .expect("layout succeeds");
        assert_eq!(result.size().width(), 200.0);
        let bounds = runtime.bounds(gap).expect("spacer live");
        assert_eq!(bounds.origin, drawen_core::Point::new(50.0, 0.0));
        assert_eq!(bounds.size.width(), 120.0);
    }

    #[test]
    fn plain_spacer_still_collapses_in_an_unbounded_row() {
        use drawen_ui::Row;

        use crate::SizedBox;

        let mut runtime = UiRuntime::new(Row::new());
        runtime
            .append_child(runtime.root(), SizedBox::new(Some(50.0), Some(20.0)))
            .expect("row exists");
        runtime
            .append_child(runtime.root(), Spacer::new())
            .expect("row exists");
        let result = runtime
            .layout(Constraints::loose(size(200.0, 100.0)))
            .expect("layout succeeds");
        // A plain spacer declares no grow, so the row stays at the natural sum
        // along the main axis (the spacer collapses to zero width).
        assert_eq!(result.size().width(), 50.0);
    }
}
