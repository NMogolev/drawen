use drawen_core::Constraints;

use crate::flex::{Axis, layout_line};
use crate::{AlignItems, JustifyContent, LayoutContext, LayoutResult, Widget};

/// A container that positions its runtime-owned children top-to-bottom.
///
/// By default children receive the column's maximum width and an unbounded
/// height, and the column uses the largest child width and the sum of child
/// heights — the natural layout. Declaring flex parameters on a child, setting a
/// [`JustifyContent`], an [`AlignItems`], or a gap opts the column into
/// free-space distribution along its bounded height. With no opt-in the result
/// is byte-for-byte the natural layout.
#[derive(Default)]
pub struct Column {
    justify: JustifyContent,
    align: AlignItems,
    gap: f32,
}

impl Column {
    /// Creates a column without children.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            justify: JustifyContent::Start,
            align: AlignItems::Start,
            gap: 0.0,
        }
    }

    /// Returns this column with a main-axis justification for leftover space.
    #[must_use]
    pub const fn with_justify(mut self, justify: JustifyContent) -> Self {
        self.justify = justify;
        self
    }

    /// Returns this column with a cross-axis alignment.
    #[must_use]
    pub const fn with_align(mut self, align: AlignItems) -> Self {
        self.align = align;
        self
    }

    /// Returns this column with a fixed gap between children in logical pixels.
    ///
    /// DSS `spacing` overrides this when present. Negative/NaN become zero.
    #[must_use]
    pub fn with_gap(mut self, gap: f32) -> Self {
        self.gap = if gap.is_finite() { gap.max(0.0) } else { 0.0 };
        self
    }

    /// Returns the main-axis justification.
    #[must_use]
    pub const fn justify(&self) -> JustifyContent {
        self.justify
    }

    /// Returns the cross-axis alignment.
    #[must_use]
    pub const fn align(&self) -> AlignItems {
        self.align
    }

    /// Returns the gap between children.
    #[must_use]
    pub const fn gap(&self) -> f32 {
        self.gap
    }
}

impl Widget for Column {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let gap = context.style().spacing_or(self.gap);
        layout_line(
            context,
            constraints,
            Axis::Vertical,
            self.justify,
            self.align,
            gap,
        )
    }
}
