use drawen_core::{Constraints, Point, Size, WidgetId};
use drawen_ui::{ChildLayout, LayoutContext, LayoutResult, StyleTarget, Widget};

use crate::Alignment;

/// A container that flows children left-to-right and wraps to a new line when
/// the available width is exceeded.
///
/// Children are measured against the incoming maximum width and an unbounded
/// height, so each item keeps its natural size. `spacing` separates items within
/// a line and `run_spacing` separates lines; both fall back to the DSS `gap` and
/// then to zero. `alignment` positions each line horizontally inside the widest
/// line, and `cross_alignment` positions items vertically inside their line.
/// When the incoming width is unbounded the children flow in a single line.
pub struct Wrap {
    spacing: f32,
    run_spacing: f32,
    alignment: Alignment,
    cross_alignment: Alignment,
}

impl Wrap {
    /// Creates a wrap with no spacing and start alignment on both axes.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            spacing: 0.0,
            run_spacing: 0.0,
            alignment: Alignment::Start,
            cross_alignment: Alignment::Start,
        }
    }

    /// Returns this wrap with an explicit horizontal gap between items.
    #[must_use]
    pub fn with_spacing(mut self, spacing: f32) -> Self {
        self.spacing = spacing.max(0.0);
        self
    }

    /// Returns this wrap with an explicit vertical gap between lines.
    #[must_use]
    pub fn with_run_spacing(mut self, run_spacing: f32) -> Self {
        self.run_spacing = run_spacing.max(0.0);
        self
    }

    /// Returns this wrap with an explicit horizontal alignment for each line.
    #[must_use]
    pub const fn with_alignment(mut self, alignment: Alignment) -> Self {
        self.alignment = alignment;
        self
    }

    /// Returns this wrap with an explicit vertical alignment for items in a line.
    #[must_use]
    pub const fn with_cross_alignment(mut self, alignment: Alignment) -> Self {
        self.cross_alignment = alignment;
        self
    }
}

impl Default for Wrap {
    fn default() -> Self {
        Self::new()
    }
}

struct Run {
    start: usize,
    width: f32,
    height: f32,
}

impl Widget for Wrap {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("wrap")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let count = context.child_count();
        if count == 0 {
            return LayoutResult::with_children(constraints.constrain(Size::ZERO), Vec::new());
        }
        let style = context.style();
        let spacing = style.spacing_or(self.spacing).max(0.0);
        let run_spacing = style.spacing_or(self.run_spacing).max(0.0);
        let max_width = constraints.max().width();
        let child_max = size(max_width, f32::INFINITY);

        let mut measured: Vec<(WidgetId, Size)> = Vec::with_capacity(count);
        let mut runs: Vec<Run> = Vec::new();
        let mut run_start = 0;
        let mut run_width = 0.0_f32;
        let mut run_height = 0.0_f32;
        for index in 0..count {
            let (id, layout) = context
                .layout_child(index, Constraints::loose(child_max))
                .expect("runtime child index is valid");
            let child_size = layout.size();
            let non_empty = index > run_start;
            let prospective = if non_empty {
                run_width + spacing + child_size.width()
            } else {
                child_size.width()
            };
            if non_empty && max_width.is_finite() && prospective > max_width {
                runs.push(Run {
                    start: run_start,
                    width: run_width,
                    height: run_height,
                });
                run_start = index;
                run_width = child_size.width();
                run_height = child_size.height();
            } else {
                run_width = prospective;
                run_height = run_height.max(child_size.height());
            }
            measured.push((id, child_size));
        }
        runs.push(Run {
            start: run_start,
            width: run_width,
            height: run_height,
        });

        let content_width = runs
            .iter()
            .fold(0.0_f32, |widest, run| widest.max(run.width));
        let mut origins = vec![Point::ZERO; count];
        let mut y = 0.0_f32;
        for (run_index, run) in runs.iter().enumerate() {
            let end = runs.get(run_index + 1).map_or(count, |next| next.start);
            let mut x = offset(content_width, run.width, self.alignment);
            for index in run.start..end {
                let child_size = measured[index].1;
                let y_in_run = offset(run.height, child_size.height(), self.cross_alignment);
                origins[index] = Point::new(x, y + y_in_run);
                x += child_size.width() + spacing;
            }
            y += run.height + run_spacing;
        }
        let content_height = (y - run_spacing).max(0.0);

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

fn offset(available: f32, content: f32, alignment: Alignment) -> f32 {
    match alignment {
        Alignment::Start => 0.0,
        Alignment::Center => ((available - content) / 2.0).max(0.0),
        Alignment::End => (available - content).max(0.0),
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("wrap layout sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use drawen_core::{Constraints, Point, Size};
    use drawen_ui::UiRuntime;

    use super::Wrap;
    use crate::{Alignment, SizedBox};

    fn size(width: f32, height: f32) -> Size {
        Size::new(width, height).expect("valid test size")
    }

    fn runtime_with(items: &[(f32, f32)], wrap: Wrap) -> (UiRuntime, Vec<drawen_core::WidgetId>) {
        let mut runtime = UiRuntime::new(wrap);
        let mut ids = Vec::new();
        for &(width, height) in items {
            ids.push(
                runtime
                    .append_child(runtime.root(), SizedBox::new(Some(width), Some(height)))
                    .expect("wrap exists"),
            );
        }
        (runtime, ids)
    }

    #[test]
    fn wraps_items_that_exceed_the_available_width() {
        let (mut runtime, ids) = runtime_with(
            &[(40.0, 10.0), (40.0, 10.0), (40.0, 10.0)],
            Wrap::new().with_spacing(10.0),
        );
        let result = runtime
            .layout(Constraints::loose(size(90.0, 200.0)))
            .expect("wrap layout succeeds");
        // Two items fit per line (40 + 10 + 40 = 90); the third wraps.
        assert_eq!(result.size(), size(90.0, 20.0));
        assert_eq!(
            runtime.bounds(ids[0]).expect("live").origin,
            Point::new(0.0, 0.0)
        );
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
    fn flows_in_a_single_line_when_width_is_unbounded() {
        let (mut runtime, ids) = runtime_with(
            &[(40.0, 10.0), (40.0, 10.0)],
            Wrap::new().with_spacing(10.0),
        );
        let result = runtime
            .layout(Constraints::UNBOUNDED)
            .expect("wrap layout succeeds");
        assert_eq!(result.size(), size(90.0, 10.0));
        assert_eq!(
            runtime.bounds(ids[1]).expect("live").origin,
            Point::new(50.0, 0.0)
        );
    }

    #[test]
    fn centers_short_lines_and_items_within_a_line() {
        let (mut runtime, ids) = runtime_with(
            &[(80.0, 20.0), (20.0, 10.0)],
            Wrap::new()
                .with_alignment(Alignment::Center)
                .with_cross_alignment(Alignment::Center),
        );
        let result = runtime
            .layout(Constraints::loose(size(80.0, 200.0)))
            .expect("wrap layout succeeds");
        assert_eq!(result.size(), size(80.0, 30.0));
        // Second line (20 wide) centers inside the 80-wide content box.
        assert_eq!(
            runtime.bounds(ids[1]).expect("live").origin,
            Point::new(30.0, 20.0)
        );
    }

    #[test]
    fn run_spacing_separates_the_lines() {
        let (mut runtime, _) = runtime_with(
            &[(40.0, 10.0), (40.0, 10.0)],
            Wrap::new().with_run_spacing(6.0),
        );
        let result = runtime
            .layout(Constraints::loose(size(40.0, 200.0)))
            .expect("wrap layout succeeds");
        assert_eq!(result.size(), size(40.0, 26.0));
    }
}
