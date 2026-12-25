//! A multi-column masonry layout container for variable-height cards.

use drawen_core::{Constraints, Point, Size, WidgetId};
use drawen_ui::{ChildLayout, LayoutContext, LayoutResult, StyleTarget, Widget};

/// A container that packs children into `columns` vertical columns by always
/// placing the next child in the shortest column.
///
/// When the incoming width is bounded, every column shares the width remaining
/// after the horizontal `spacing` between columns; when it is unbounded, each
/// column uses the widest child's natural width. Children are measured loosely
/// inside their column width and an unbounded height so each card keeps its
/// natural height. `run_spacing` separates cards vertically within a column.
/// Ties between equally short columns break left to right.
///
/// This is a non-virtualized container: every child is laid out.
pub struct Masonry {
    columns: usize,
    spacing: f32,
    run_spacing: f32,
}

impl Masonry {
    /// Creates a masonry layout with at least one column and no spacing.
    #[must_use]
    pub fn new(columns: usize) -> Self {
        Self {
            columns: columns.max(1),
            spacing: 0.0,
            run_spacing: 0.0,
        }
    }

    /// Returns the number of columns.
    #[must_use]
    pub const fn columns(&self) -> usize {
        self.columns
    }

    /// Returns the horizontal gap between columns.
    #[must_use]
    pub const fn spacing(&self) -> f32 {
        self.spacing
    }

    /// Returns the vertical gap between cards in a column.
    #[must_use]
    pub const fn run_spacing(&self) -> f32 {
        self.run_spacing
    }

    /// Returns this layout with an explicit column count of at least one.
    #[must_use]
    pub fn with_columns(mut self, columns: usize) -> Self {
        self.columns = columns.max(1);
        self
    }

    /// Returns this layout with an explicit horizontal gap between columns.
    #[must_use]
    pub fn with_spacing(mut self, spacing: f32) -> Self {
        self.spacing = spacing.max(0.0);
        self
    }

    /// Returns this layout with an explicit vertical gap between cards in a column.
    #[must_use]
    pub fn with_run_spacing(mut self, run_spacing: f32) -> Self {
        self.run_spacing = run_spacing.max(0.0);
        self
    }
}

impl Default for Masonry {
    fn default() -> Self {
        Self::new(2)
    }
}

impl Widget for Masonry {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("masonry")
    }

    #[allow(clippy::cast_precision_loss)]
    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let count = context.child_count();
        if count == 0 {
            return LayoutResult::with_children(constraints.constrain(Size::ZERO), Vec::new());
        }
        let columns = self.columns.max(1);
        let style = context.style();
        let spacing = style.spacing_or(self.spacing).max(0.0);
        let run_spacing = style.spacing_or(self.run_spacing).max(0.0);
        let max_width = constraints.max().width();

        let mut measured: Vec<(WidgetId, Size)> = Vec::with_capacity(count);
        let column_width = if max_width.is_finite() {
            let width = (max_width - spacing * (columns - 1) as f32).max(0.0) / columns as f32;
            for index in 0..count {
                let (id, layout) = context
                    .layout_child(index, Constraints::loose(size(width, f32::INFINITY)))
                    .expect("runtime child index is valid");
                measured.push((id, layout.size()));
            }
            width
        } else {
            for index in 0..count {
                let (id, layout) = context
                    .layout_child(index, Constraints::loose(constraints.max()))
                    .expect("runtime child index is valid");
                measured.push((id, layout.size()));
            }
            measured.iter().fold(0.0_f32, |widest, (_, child_size)| {
                widest.max(child_size.width())
            })
        };

        let mut column_heights = vec![0.0_f32; columns];
        let mut children = Vec::with_capacity(count);
        for (id, child_size) in measured {
            let target_col = shortest_column(&column_heights);
            let x = target_col as f32 * (column_width + spacing);
            let y = column_heights[target_col];
            children.push(ChildLayout::new(id, Point::new(x, y)));
            column_heights[target_col] = y + child_size.height() + run_spacing;
        }

        let content_height = column_heights
            .into_iter()
            .map(|h| (h - run_spacing).max(0.0))
            .fold(0.0_f32, f32::max);
        let used_columns = columns.min(count);
        let content_width =
            used_columns as f32 * column_width + spacing * used_columns.saturating_sub(1) as f32;

        LayoutResult::with_children(
            constraints.constrain(size(content_width, content_height)),
            children,
        )
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

fn shortest_column(heights: &[f32]) -> usize {
    let mut best_index = 0;
    let mut best_height = heights[0];
    for (index, &height) in heights.iter().enumerate().skip(1) {
        if height < best_height {
            best_height = height;
            best_index = index;
        }
    }
    best_index
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("masonry layout sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use drawen_core::{Constraints, Point, Size, WidgetId};
    use drawen_ui::UiRuntime;

    use super::Masonry;
    use crate::SizedBox;

    fn size(width: f32, height: f32) -> Size {
        Size::new(width, height).expect("valid test size")
    }

    fn runtime_with(items: &[(f32, f32)], masonry: Masonry) -> (UiRuntime, Vec<WidgetId>) {
        let mut runtime = UiRuntime::new(masonry);
        let mut ids = Vec::new();
        for &(width, height) in items {
            ids.push(
                runtime
                    .append_child(runtime.root(), SizedBox::new(Some(width), Some(height)))
                    .expect("masonry exists"),
            );
        }
        (runtime, ids)
    }

    fn origin(runtime: &UiRuntime, id: WidgetId) -> Point {
        runtime.bounds(id).expect("child laid out").origin
    }

    #[test]
    fn empty_masonry_measures_zero() {
        let (mut runtime, _) = runtime_with(&[], Masonry::new(3));
        runtime
            .layout(Constraints::loose(size(300.0, 200.0)))
            .expect("layout succeeds");
        assert_eq!(runtime.bounds(runtime.root()).unwrap().size, Size::ZERO);
    }

    #[test]
    fn packs_variable_height_cards_into_the_shortest_column() {
        let items = &[(100.0, 80.0), (100.0, 30.0), (100.0, 40.0), (100.0, 20.0)];
        let (mut runtime, ids) = runtime_with(
            items,
            Masonry::new(2).with_spacing(10.0).with_run_spacing(6.0),
        );
        runtime
            .layout(Constraints::loose(size(210.0, 500.0)))
            .expect("layout succeeds");

        // Column width = (210 - 10) / 2 = 100.
        // Card 0 -> col 0 at y = 0   (col0 = 86)
        // Card 1 -> col 1 at y = 0   (col1 = 36)
        // Card 2 -> col 1 at y = 36  (col1 = 82)
        // Card 3 -> col 1 at y = 82  (col1 = 108)
        assert_eq!(origin(&runtime, ids[0]), Point::new(0.0, 0.0));
        assert_eq!(origin(&runtime, ids[1]), Point::new(110.0, 0.0));
        assert_eq!(origin(&runtime, ids[2]), Point::new(110.0, 36.0));
        assert_eq!(origin(&runtime, ids[3]), Point::new(110.0, 82.0));

        let bounds = runtime.bounds(runtime.root()).unwrap();
        assert_eq!(bounds.size, size(210.0, 102.0));
    }

    #[test]
    fn unbounded_width_uses_widest_child() {
        let items = &[(60.0, 20.0), (90.0, 30.0)];
        let (mut runtime, ids) = runtime_with(items, Masonry::new(2).with_spacing(10.0));
        runtime
            .layout(Constraints::loose(size(f32::INFINITY, f32::INFINITY)))
            .expect("layout succeeds");
        assert_eq!(origin(&runtime, ids[0]), Point::new(0.0, 0.0));
        assert_eq!(origin(&runtime, ids[1]), Point::new(100.0, 0.0));
        assert_eq!(
            runtime.bounds(runtime.root()).unwrap().size,
            size(190.0, 30.0)
        );
    }

    #[test]
    fn zero_columns_clamps_to_one() {
        let masonry = Masonry::new(0);
        assert_eq!(masonry.columns(), 1);
    }
}
