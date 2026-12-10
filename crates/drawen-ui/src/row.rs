use drawen_core::Constraints;

use crate::flex::{Axis, layout_line};
use crate::{AlignItems, JustifyContent, LayoutContext, LayoutResult, Widget};

/// A container that positions its runtime-owned children left-to-right.
///
/// By default children receive an unbounded width and the row's maximum height,
/// and the row uses the sum of child widths and the largest child height — the
/// natural layout. Declaring flex parameters on a child (wrap it in a flex
/// wrapper), setting a [`JustifyContent`], an [`AlignItems`], or a gap opts the
/// row into free-space distribution along its bounded width: `grow` shares the
/// leftover, `shrink` absorbs overflow, and `justify` places the remainder. With
/// no opt-in the result is byte-for-byte the natural layout.
#[derive(Default)]
pub struct Row {
    justify: JustifyContent,
    align: AlignItems,
    gap: f32,
}

impl Row {
    /// Creates a row without children.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            justify: JustifyContent::Start,
            align: AlignItems::Start,
            gap: 0.0,
        }
    }

    /// Returns this row with a main-axis justification for leftover space.
    #[must_use]
    pub const fn with_justify(mut self, justify: JustifyContent) -> Self {
        self.justify = justify;
        self
    }

    /// Returns this row with a cross-axis alignment.
    #[must_use]
    pub const fn with_align(mut self, align: AlignItems) -> Self {
        self.align = align;
        self
    }

    /// Returns this row with a fixed gap between children in logical pixels.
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

impl Widget for Row {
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
            Axis::Horizontal,
            self.justify,
            self.align,
            gap,
        )
    }
}
