use drawen_core::{Constraints, Point, Size, WidgetId};
use drawen_ui::{ChildLayout, LayoutContext, LayoutResult, StyleTarget, Widget};

/// A container that places children in a fixed number of uniform columns.
///
/// Children flow row-major into `columns` cells. When the incoming width is
/// bounded, every cell shares the width left after the horizontal `spacing`
/// between columns; when it is unbounded, the cell width is the widest child's
/// natural width. Each row is as tall as its tallest child, and `run_spacing`
/// separates rows. Children are measured loosely inside their cell and aligned
/// to its top-left corner, so a small item keeps its natural size.
///
/// This is a non-virtualized grid: every child is laid out. For very large data
/// sets use [`crate::VirtualList`] or [`crate::VirtualTable`] instead.
pub struct Grid {
    columns: usize,
    spacing: f32,
    run_spacing: f32,
}

impl Grid {
    /// Creates a grid with at least one column and no spacing.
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

    /// Returns this grid with an explicit column count of at least one.
    #[must_use]
    pub fn with_columns(mut self, columns: usize) -> Self {
        self.columns = columns.max(1);
        self
    }

    /// Returns this grid with an explicit horizontal gap between columns.
    #[must_use]
    pub fn with_spacing(mut self, spacing: f32) -> Self {
        self.spacing = spacing.max(0.0);
        self
    }

    /// Returns this grid with an explicit vertical gap between rows.
    #[must_use]
    pub fn with_run_spacing(mut self, run_spacing: f32) -> Self {
        self.run_spacing = run_spacing.max(0.0);
        self
    }
}

impl Default for Grid {
    fn default() -> Self {
        Self::new(1)
    }
}

impl Widget for Grid {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("grid")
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
        let cell_width = if max_width.is_finite() {
            let cell_width = (max_width - spacing * (columns - 1) as f32).max(0.0) / columns as f32;
            for index in 0..count {
                let (id, layout) = context
                    .layout_child(index, Constraints::loose(size(cell_width, f32::INFINITY)))
                    .expect("runtime child index is valid");
                measured.push((id, layout.size()));
            }
            cell_width
        } else {
            for index in 0..count {
                let (id, layout) = context
                    .layout_child(index, Constraints::loose(constraints.max()))
                    .expect("runtime child index is valid");
                measured.push((id, layout.size()));
            }
            measured
                .iter()
                .fold(0.0_f32, |widest, (_, size)| widest.max(size.width()))
        };

        let rows = count.div_ceil(columns);
        let mut row_heights = vec![0.0_f32; rows];
        for (index, (_, child_size)) in measured.iter().enumerate() {
            let row = index / columns;
            row_heights[row] = row_heights[row].max(child_size.height());
        }

        let mut origins = vec![Point::ZERO; count];
        let mut y = 0.0_f32;
        for (row, &row_height) in row_heights.iter().enumerate() {
            for column in 0..columns {
                let index = row * columns + column;
                if index >= count {
                    break;
                }
                origins[index] = Point::new(column as f32 * (cell_width + spacing), y);
            }
            y += row_height + run_spacing;
        }
        let content_height = (y - run_spacing).max(0.0);
        let used_columns = columns.min(count);
        let content_width =
            used_columns as f32 * cell_width + spacing * used_columns.saturating_sub(1) as f32;

        let children = measured
            .iter()
            .enumerate()
            .map(|(index, (id, _))| ChildLayout::new(*id, origins[index]))
            .collect();
        LayoutResult::with_children(
            constraints.constrain(size(content_width, content_height)),
            children,
        )
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("grid layout sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use drawen_core::{Constraints, Point, Size};
    use drawen_ui::UiRuntime;

    use super::Grid;
    use crate::SizedBox;

    fn size(width: f32, height: f32) -> Size {
        Size::new(width, height).expect("valid test size")
    }

    fn runtime_with(items: &[(f32, f32)], grid: Grid) -> (UiRuntime, Vec<drawen_core::WidgetId>) {
        let mut runtime = UiRuntime::new(grid);
        let mut ids = Vec::new();
        for &(width, height) in items {
            ids.push(
                runtime
                    .append_child(runtime.root(), SizedBox::new(Some(width), Some(height)))
                    .expect("grid exists"),
            );
        }
        (runtime, ids)
    }

    #[test]
    fn divides_the_width_into_uniform_columns() {
        let (mut runtime, ids) = runtime_with(
            &[(10.0, 10.0), (10.0, 20.0), (10.0, 10.0)],
            Grid::new(2).with_spacing(10.0),
        );
        let result = runtime
            .layout(Constraints::loose(size(110.0, 200.0)))
            .expect("grid layout succeeds");
        // cell = (110 - 10) / 2 = 50; two rows (10 and 20 tall).
        assert_eq!(result.size(), size(110.0, 30.0));
        assert_eq!(
            runtime.bounds(ids[0]).expect("live").origin,
            Point::new(0.0, 0.0)
        );
        assert_eq!(
            runtime.bounds(ids[1]).expect("live").origin,
            Point::new(60.0, 0.0)
        );
        assert_eq!(
            runtime.bounds(ids[2]).expect("live").origin,
            Point::new(0.0, 20.0)
        );
    }

    #[test]
    fn uses_the_widest_child_when_width_is_unbounded() {
        let (mut runtime, ids) =
            runtime_with(&[(30.0, 10.0), (50.0, 10.0), (20.0, 10.0)], Grid::new(2));
        let result = runtime
            .layout(Constraints::UNBOUNDED)
            .expect("grid layout succeeds");
        assert_eq!(result.size(), size(100.0, 20.0));
        assert_eq!(
            runtime.bounds(ids[1]).expect("live").origin,
            Point::new(50.0, 0.0)
        );
        assert_eq!(
            runtime.bounds(ids[2]).expect("live").origin,
            Point::new(0.0, 10.0)
        );
    }

    #[test]
    fn run_spacing_separates_rows() {
        let (mut runtime, _) = runtime_with(
            &[(10.0, 10.0), (10.0, 10.0), (10.0, 10.0)],
            Grid::new(2).with_run_spacing(5.0),
        );
        let result = runtime
            .layout(Constraints::loose(size(100.0, 200.0)))
            .expect("grid layout succeeds");
        // cell = 50; last row has one item, but width still spans both columns.
        assert_eq!(result.size(), size(100.0, 25.0));
    }

    #[test]
    fn a_single_column_stacks_children() {
        let (mut runtime, ids) = runtime_with(
            &[(10.0, 10.0), (10.0, 10.0)],
            Grid::new(1).with_run_spacing(4.0),
        );
        let result = runtime
            .layout(Constraints::loose(size(40.0, 200.0)))
            .expect("grid layout succeeds");
        assert_eq!(result.size(), size(40.0, 24.0));
        assert_eq!(
            runtime.bounds(ids[1]).expect("live").origin,
            Point::new(0.0, 14.0)
        );
    }
}
