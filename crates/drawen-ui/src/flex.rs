//! The flex layout contract shared by [`crate::Row`] and [`crate::Column`].
//!
//! Free-space distribution is defined here once, not per container. A child
//! declares [`FlexParams`] through [`crate::Widget::flex_params`]; the container
//! reads them with [`crate::LayoutContext::child_flex`] and resolves the main
//! axis with [`layout_line`]. With no flex parameters, no gap, and the default
//! `Start` justification and alignment, the result is byte-for-byte the natural
//! sum/max layout the containers produced before flex existed.

use drawen_core::{Constraints, Point, Size};

use crate::{ChildLayout, LayoutContext, LayoutResult};

/// Per-child flex parameters read by a flex container along its main axis.
///
/// `grow` shares positive free space proportionally, `shrink` absorbs overflow
/// proportionally to `shrink * basis`, and `basis` overrides the natural main
/// size used as the starting point. All default to zero/`None`, so a child that
/// declares nothing keeps its natural size and the container stays unchanged.
///
/// `shrink` defaults to `0` (opt-in) rather than the CSS `1`: a container that
/// overflows keeps its children's natural sizes and clamps itself, exactly as
/// before, unless a child explicitly opts into shrinking.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlexParams {
    grow: f32,
    shrink: f32,
    basis: Option<f32>,
}

impl FlexParams {
    /// No grow, no shrink, natural basis: the child keeps its measured size.
    pub const NONE: Self = Self {
        grow: 0.0,
        shrink: 0.0,
        basis: None,
    };

    /// Creates parameters that keep the child's natural size.
    #[must_use]
    pub const fn new() -> Self {
        Self::NONE
    }

    /// Returns these parameters with a grow weight (negative/NaN become zero).
    #[must_use]
    pub fn with_grow(mut self, grow: f32) -> Self {
        self.grow = non_negative(grow);
        self
    }

    /// Returns these parameters with a shrink weight (negative/NaN become zero).
    #[must_use]
    pub fn with_shrink(mut self, shrink: f32) -> Self {
        self.shrink = non_negative(shrink);
        self
    }

    /// Returns these parameters with an explicit main-axis basis in logical
    /// pixels (negative/NaN become zero).
    #[must_use]
    pub fn with_basis(mut self, basis: f32) -> Self {
        self.basis = Some(non_negative(basis));
        self
    }

    /// Returns the grow weight.
    #[must_use]
    pub const fn grow(&self) -> f32 {
        self.grow
    }

    /// Returns the shrink weight.
    #[must_use]
    pub const fn shrink(&self) -> f32 {
        self.shrink
    }

    /// Returns the explicit basis, or `None` to use the natural main size.
    #[must_use]
    pub const fn basis(&self) -> Option<f32> {
        self.basis
    }

    /// Returns whether any parameter deviates from the natural-size default.
    #[must_use]
    pub const fn is_flex(&self) -> bool {
        self.grow > 0.0 || self.shrink > 0.0 || self.basis.is_some()
    }
}

impl Default for FlexParams {
    fn default() -> Self {
        Self::NONE
    }
}

/// How a flex container distributes leftover main-axis space when no child grows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum JustifyContent {
    /// Pack children at the start (the default, matching the natural layout).
    #[default]
    Start,
    /// Center the children as a group.
    Center,
    /// Pack children at the end.
    End,
    /// Equal space between children, none at the ends.
    SpaceBetween,
    /// Equal space around each child (half at the ends).
    SpaceAround,
    /// Equal space between children and at both ends.
    SpaceEvenly,
}

/// How a flex container aligns children on the cross axis.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AlignItems {
    /// Align children to the cross start (the default, matching the natural layout).
    #[default]
    Start,
    /// Center children on the cross axis.
    Center,
    /// Align children to the cross end.
    End,
    /// Stretch children to fill the bounded cross axis.
    Stretch,
}

/// The main-axis direction of a flex container.
#[derive(Clone, Copy)]
pub(crate) enum Axis {
    Horizontal,
    Vertical,
}

impl Axis {
    fn main(self, size: Size) -> f32 {
        match self {
            Self::Horizontal => size.width(),
            Self::Vertical => size.height(),
        }
    }

    fn cross(self, size: Size) -> f32 {
        match self {
            Self::Horizontal => size.height(),
            Self::Vertical => size.width(),
        }
    }

    fn size(self, main: f32, cross: f32) -> Size {
        match self {
            Self::Horizontal => size(main, cross),
            Self::Vertical => size(cross, main),
        }
    }

    fn point(self, main: f32, cross: f32) -> Point {
        match self {
            Self::Horizontal => Point::new(main, cross),
            Self::Vertical => Point::new(cross, main),
        }
    }
}

/// Lays out a flex container's children along `axis`.
///
/// This is the single implementation behind [`crate::Row`] and [`crate::Column`].
/// Children are first measured naturally (unbounded main axis), then flex
/// parameters resolve target main sizes, flexed children are re-measured, and
/// `justify`/`align` place them. With default parameters the natural measurement
/// is the final one and the result matches the pre-flex layout exactly.
pub(crate) fn layout_line(
    context: &mut LayoutContext<'_>,
    constraints: Constraints,
    axis: Axis,
    justify: JustifyContent,
    align: AlignItems,
    gap: f32,
) -> LayoutResult {
    let count = context.child_count();
    if count == 0 {
        return LayoutResult::with_children(constraints.constrain(Size::ZERO), Vec::new());
    }
    let max = constraints.max();
    let main_avail = axis.main(max);
    let cross_avail = axis.cross(max);
    let gap = gap.max(0.0);

    // Phase 1: natural measurement (unbounded main) and flex collection.
    let mut ids = Vec::with_capacity(count);
    let mut natural = Vec::with_capacity(count);
    let mut params = Vec::with_capacity(count);
    let mut bases = Vec::with_capacity(count);
    for index in 0..count {
        let flex = context.child_flex(index);
        let (id, result) = context
            .layout_child(
                index,
                Constraints::loose(axis.size(f32::INFINITY, cross_avail)),
            )
            .expect("runtime child index is valid");
        let child_size = result.size();
        ids.push(id);
        bases.push(flex.basis().unwrap_or(axis.main(child_size)));
        natural.push(child_size);
        params.push(flex);
    }

    let any_grow = params.iter().any(|p| p.grow() > 0.0);
    let any_shrink = params.iter().any(|p| p.shrink() > 0.0);
    let finite = main_avail.is_finite();
    let distribute = finite && (any_grow || any_shrink);
    let fill = finite && (any_grow || any_shrink || justify != JustifyContent::Start);

    // Phase 2: target main sizes from grow/shrink.
    let targets = resolve_targets(main_avail, &bases, &params, gap, distribute);

    // Phase 3: re-measure children whose main size changed or that stretch.
    let stretch = align == AlignItems::Stretch && cross_avail.is_finite();
    let mut finals = Vec::with_capacity(count);
    let mut crosses = Vec::with_capacity(count);
    for index in 0..count {
        let target_main = targets[index];
        let natural_cross = axis.cross(natural[index]);
        let target_cross = if stretch { cross_avail } else { natural_cross };
        let changed = (target_main - axis.main(natural[index])).abs() > MAIN_EPSILON
            || (target_cross - natural_cross).abs() > MAIN_EPSILON;
        let child_size = if changed {
            let min = axis.size(target_main, if stretch { target_cross } else { 0.0 });
            let child_max = axis.size(target_main, target_cross);
            let child_constraints =
                Constraints::new(min, child_max).unwrap_or_else(|_| Constraints::loose(child_max));
            let (_, result) = context
                .layout_child(index, child_constraints)
                .expect("runtime child index is valid");
            result.size()
        } else {
            natural[index]
        };
        crosses.push(axis.cross(child_size));
        finals.push(child_size);
    }

    let final_mains: Vec<f32> = finals.iter().map(|&s| axis.main(s)).collect();
    let content_main = sum_with_gaps(&final_mains, gap);
    let container_main = if fill { main_avail } else { content_main };
    let container_cross = if stretch {
        cross_avail
    } else {
        crosses.iter().copied().fold(0.0_f32, f32::max)
    };

    // Phase 4: justify leftover space and align on the cross axis.
    let leftover = (container_main - content_main).max(0.0);
    let origins = justify_origins(&final_mains, gap, justify, leftover);
    let mut children = Vec::with_capacity(count);
    for index in 0..count {
        let cross_origin = match align {
            AlignItems::Start | AlignItems::Stretch => 0.0,
            AlignItems::Center => ((container_cross - crosses[index]) / 2.0).max(0.0),
            AlignItems::End => (container_cross - crosses[index]).max(0.0),
        };
        children.push(ChildLayout::new(
            ids[index],
            axis.point(origins[index], cross_origin),
        ));
    }
    LayoutResult::with_children(
        constraints.constrain(axis.size(container_main, container_cross)),
        children,
    )
}

/// Resolves target main sizes by distributing free space (grow) or absorbing
/// overflow (shrink). Without `distribute` the bases are returned unchanged.
fn resolve_targets(
    available: f32,
    bases: &[f32],
    params: &[FlexParams],
    gap: f32,
    distribute: bool,
) -> Vec<f32> {
    let mut targets = bases.to_vec();
    if !distribute || !available.is_finite() {
        return targets;
    }
    let free = available - sum_with_gaps(bases, gap);
    if free > 0.0 {
        let total_grow: f32 = params.iter().map(FlexParams::grow).sum();
        if total_grow > 0.0 {
            for (index, target) in targets.iter_mut().enumerate() {
                *target += free * params[index].grow() / total_grow;
            }
        }
    } else if free < 0.0 {
        let weighted: Vec<f32> = params
            .iter()
            .zip(bases)
            .map(|(p, &basis)| p.shrink() * basis)
            .collect();
        let total: f32 = weighted.iter().sum();
        if total > 0.0 {
            for (index, target) in targets.iter_mut().enumerate() {
                *target = (bases[index] - (-free) * weighted[index] / total).max(0.0);
            }
        }
    }
    targets
}

/// Positions children along the main axis, distributing `leftover` per `justify`.
#[allow(clippy::cast_precision_loss)]
fn justify_origins(mains: &[f32], gap: f32, justify: JustifyContent, leftover: f32) -> Vec<f32> {
    let count = mains.len();
    let leftover = leftover.max(0.0);
    let (leading, between) = match justify {
        JustifyContent::Start => (0.0, 0.0),
        JustifyContent::Center => (leftover / 2.0, 0.0),
        JustifyContent::End => (leftover, 0.0),
        JustifyContent::SpaceBetween => {
            if count > 1 {
                (0.0, leftover / (count - 1) as f32)
            } else {
                (0.0, 0.0)
            }
        }
        JustifyContent::SpaceAround => (leftover / (2 * count) as f32, leftover / count as f32),
        JustifyContent::SpaceEvenly => {
            (leftover / (count + 1) as f32, leftover / (count + 1) as f32)
        }
    };
    let mut origins = Vec::with_capacity(count);
    let mut cursor = leading;
    for &main in mains {
        origins.push(cursor);
        cursor += main + gap + between;
    }
    origins
}

#[allow(clippy::cast_precision_loss)]
fn sum_with_gaps(values: &[f32], gap: f32) -> f32 {
    let sum: f32 = values.iter().sum();
    sum + gap * values.len().saturating_sub(1) as f32
}

fn non_negative(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("flex layout sizes are non-negative and not NaN")
}

/// Tolerance for deciding a flexed child must be re-measured.
const MAIN_EPSILON: f32 = 0.001;

#[cfg(test)]
mod tests {
    use drawen_core::{Constraints, Point, Size};

    use super::{AlignItems, FlexParams, JustifyContent};
    use crate::{Column, LayoutContext, LayoutResult, Row, UiRuntime, Widget};

    /// A stretchy test child: it declares flex parameters and fills whatever
    /// main-axis size the container assigns, like a real flexible widget.
    struct FlexChild {
        natural: Size,
        params: FlexParams,
    }

    impl FlexChild {
        fn new(width: f32, height: f32) -> Self {
            Self {
                natural: Size::new(width, height).expect("valid size"),
                params: FlexParams::NONE,
            }
        }

        fn flex(mut self, params: FlexParams) -> Self {
            self.params = params;
            self
        }
    }

    impl Widget for FlexChild {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
        fn flex_params(&self) -> FlexParams {
            self.params
        }
        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(self.natural))
        }
    }

    fn size(width: f32, height: f32) -> Size {
        Size::new(width, height).expect("valid test size")
    }

    fn row_with(children: Vec<FlexChild>, row: Row) -> UiRuntime {
        let mut runtime = UiRuntime::new(row);
        for child in children {
            runtime
                .append_child(runtime.root(), child)
                .expect("row exists");
        }
        runtime
    }

    fn lay(runtime: &mut UiRuntime, width: f32, height: f32) -> LayoutResult {
        runtime
            .layout(Constraints::loose(size(width, height)))
            .expect("layout succeeds")
            .clone()
    }

    #[test]
    fn default_row_is_the_natural_sum() {
        let mut runtime = row_with(
            vec![FlexChild::new(50.0, 20.0), FlexChild::new(30.0, 10.0)],
            Row::new(),
        );
        let result = lay(&mut runtime, 200.0, 100.0);
        assert_eq!(result.size(), size(80.0, 20.0));
        let ids: Vec<_> = runtime.children(runtime.root()).expect("row").to_vec();
        assert_eq!(
            runtime.bounds(ids[0]).expect("live").origin,
            Point::new(0.0, 0.0)
        );
        assert_eq!(
            runtime.bounds(ids[1]).expect("live").origin,
            Point::new(50.0, 0.0)
        );
    }

    #[test]
    fn grow_shares_free_space_proportionally() {
        let mut runtime = row_with(
            vec![
                FlexChild::new(50.0, 20.0).flex(FlexParams::NONE.with_grow(1.0)),
                FlexChild::new(30.0, 10.0).flex(FlexParams::NONE.with_grow(1.0)),
            ],
            Row::new(),
        );
        let result = lay(&mut runtime, 200.0, 100.0);
        assert_eq!(result.size(), size(200.0, 20.0));
        let ids: Vec<_> = runtime.children(runtime.root()).expect("row").to_vec();
        assert_eq!(runtime.bounds(ids[0]).expect("live").size.width(), 110.0);
        assert_eq!(
            runtime.bounds(ids[1]).expect("live").origin,
            Point::new(110.0, 0.0)
        );
        assert_eq!(runtime.bounds(ids[1]).expect("live").size.width(), 90.0);
    }

    #[test]
    fn grow_weights_split_by_ratio() {
        let mut runtime = row_with(
            vec![
                FlexChild::new(0.0, 10.0).flex(FlexParams::NONE.with_grow(1.0)),
                FlexChild::new(0.0, 10.0).flex(FlexParams::NONE.with_grow(3.0)),
            ],
            Row::new(),
        );
        let _ = lay(&mut runtime, 200.0, 100.0);
        let ids: Vec<_> = runtime.children(runtime.root()).expect("row").to_vec();
        assert_eq!(runtime.bounds(ids[0]).expect("live").size.width(), 50.0);
        assert_eq!(runtime.bounds(ids[1]).expect("live").size.width(), 150.0);
    }

    #[test]
    fn expanded_slot_fills_the_remainder_between_fixed_siblings() {
        let mut runtime = row_with(
            vec![
                FlexChild::new(50.0, 20.0),
                FlexChild::new(0.0, 20.0).flex(FlexParams::NONE.with_grow(1.0)),
                FlexChild::new(30.0, 10.0),
            ],
            Row::new(),
        );
        let result = lay(&mut runtime, 200.0, 100.0);
        assert_eq!(result.size(), size(200.0, 20.0));
        let ids: Vec<_> = runtime.children(runtime.root()).expect("row").to_vec();
        assert_eq!(
            runtime.bounds(ids[1]).expect("live").origin,
            Point::new(50.0, 0.0)
        );
        assert_eq!(runtime.bounds(ids[1]).expect("live").size.width(), 120.0);
        assert_eq!(
            runtime.bounds(ids[2]).expect("live").origin,
            Point::new(170.0, 0.0)
        );
    }

    #[test]
    fn shrink_absorbs_overflow_weighted_by_basis() {
        let mut runtime = row_with(
            vec![
                FlexChild::new(80.0, 20.0).flex(FlexParams::NONE.with_shrink(1.0)),
                FlexChild::new(80.0, 10.0).flex(FlexParams::NONE.with_shrink(1.0)),
            ],
            Row::new(),
        );
        let result = lay(&mut runtime, 100.0, 100.0);
        assert_eq!(result.size(), size(100.0, 20.0));
        let ids: Vec<_> = runtime.children(runtime.root()).expect("row").to_vec();
        assert_eq!(runtime.bounds(ids[0]).expect("live").size.width(), 50.0);
        assert_eq!(runtime.bounds(ids[1]).expect("live").size.width(), 50.0);
    }

    #[test]
    fn default_shrink_zero_keeps_natural_sizes_on_overflow() {
        let mut runtime = row_with(
            vec![FlexChild::new(80.0, 20.0), FlexChild::new(80.0, 10.0)],
            Row::new(),
        );
        let result = lay(&mut runtime, 100.0, 100.0);
        // The container clamps to 100 but the children keep their natural 80.
        assert_eq!(result.size(), size(100.0, 20.0));
        let ids: Vec<_> = runtime.children(runtime.root()).expect("row").to_vec();
        assert_eq!(runtime.bounds(ids[0]).expect("live").size.width(), 80.0);
        assert_eq!(
            runtime.bounds(ids[1]).expect("live").origin,
            Point::new(80.0, 0.0)
        );
    }

    #[test]
    fn justify_space_between_spreads_leftover() {
        let mut runtime = row_with(
            vec![FlexChild::new(50.0, 20.0), FlexChild::new(30.0, 10.0)],
            Row::new().with_justify(JustifyContent::SpaceBetween),
        );
        let result = lay(&mut runtime, 200.0, 100.0);
        assert_eq!(result.size(), size(200.0, 20.0));
        let ids: Vec<_> = runtime.children(runtime.root()).expect("row").to_vec();
        assert_eq!(
            runtime.bounds(ids[0]).expect("live").origin,
            Point::new(0.0, 0.0)
        );
        assert_eq!(
            runtime.bounds(ids[1]).expect("live").origin,
            Point::new(170.0, 0.0)
        );
    }

    #[test]
    fn justify_center_and_end_pack_the_group() {
        for (justify, first_x) in [(JustifyContent::Center, 60.0), (JustifyContent::End, 120.0)] {
            let mut runtime = row_with(
                vec![FlexChild::new(50.0, 20.0), FlexChild::new(30.0, 10.0)],
                Row::new().with_justify(justify),
            );
            let _ = lay(&mut runtime, 200.0, 100.0);
            let ids: Vec<_> = runtime.children(runtime.root()).expect("row").to_vec();
            assert_eq!(runtime.bounds(ids[0]).expect("live").origin.x, first_x);
        }
    }

    #[test]
    fn align_center_and_end_position_on_the_cross_axis() {
        let mut runtime = row_with(
            vec![FlexChild::new(50.0, 20.0), FlexChild::new(30.0, 40.0)],
            Row::new().with_align(AlignItems::Center),
        );
        let _ = lay(&mut runtime, 200.0, 100.0);
        let ids: Vec<_> = runtime.children(runtime.root()).expect("row").to_vec();
        // Cross size is the tallest child (40); the 20-tall child centers at 10.
        assert_eq!(runtime.bounds(ids[0]).expect("live").origin.y, 10.0);
        assert_eq!(runtime.bounds(ids[1]).expect("live").origin.y, 0.0);
    }

    #[test]
    fn align_stretch_fills_the_bounded_cross_axis() {
        let mut runtime = row_with(
            vec![FlexChild::new(50.0, 20.0)],
            Row::new().with_align(AlignItems::Stretch),
        );
        let result = lay(&mut runtime, 200.0, 100.0);
        assert_eq!(result.size(), size(50.0, 100.0));
        let ids: Vec<_> = runtime.children(runtime.root()).expect("row").to_vec();
        assert_eq!(runtime.bounds(ids[0]).expect("live").size.height(), 100.0);
    }

    #[test]
    fn gap_separates_children_without_filling() {
        let mut runtime = row_with(
            vec![FlexChild::new(50.0, 20.0), FlexChild::new(30.0, 10.0)],
            Row::new().with_gap(10.0),
        );
        let result = lay(&mut runtime, 200.0, 100.0);
        assert_eq!(result.size(), size(90.0, 20.0));
        let ids: Vec<_> = runtime.children(runtime.root()).expect("row").to_vec();
        assert_eq!(
            runtime.bounds(ids[1]).expect("live").origin,
            Point::new(60.0, 0.0)
        );
    }

    #[test]
    fn unbounded_main_axis_ignores_grow() {
        let mut runtime = row_with(
            vec![FlexChild::new(50.0, 20.0).flex(FlexParams::NONE.with_grow(1.0))],
            Row::new(),
        );
        let result = runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        assert_eq!(result.size(), size(50.0, 20.0));
    }

    #[test]
    fn basis_fixes_the_main_size_even_when_unbounded() {
        let mut runtime = row_with(
            vec![FlexChild::new(50.0, 20.0).flex(FlexParams::NONE.with_basis(80.0))],
            Row::new(),
        );
        let result = runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        assert_eq!(result.size(), size(80.0, 20.0));
    }

    #[test]
    fn basis_overrides_the_natural_starting_size() {
        let mut runtime = row_with(
            vec![FlexChild::new(50.0, 20.0).flex(FlexParams::NONE.with_basis(80.0))],
            Row::new(),
        );
        let result = lay(&mut runtime, 200.0, 100.0);
        assert_eq!(result.size(), size(80.0, 20.0));
    }

    #[test]
    fn column_grows_along_the_height() {
        let mut runtime = UiRuntime::new(Column::new());
        runtime
            .append_child(
                runtime.root(),
                FlexChild::new(20.0, 50.0).flex(FlexParams::NONE.with_grow(1.0)),
            )
            .expect("column exists");
        runtime
            .append_child(
                runtime.root(),
                FlexChild::new(10.0, 30.0).flex(FlexParams::NONE.with_grow(1.0)),
            )
            .expect("column exists");
        let result = runtime
            .layout(Constraints::loose(size(100.0, 200.0)))
            .expect("layout succeeds");
        assert_eq!(result.size(), size(20.0, 200.0));
        let ids: Vec<_> = runtime.children(runtime.root()).expect("column").to_vec();
        assert_eq!(runtime.bounds(ids[0]).expect("live").size.height(), 110.0);
        assert_eq!(
            runtime.bounds(ids[1]).expect("live").origin,
            Point::new(0.0, 110.0)
        );
    }

    #[test]
    fn default_column_is_the_natural_sum() {
        let mut runtime = UiRuntime::new(Column::new());
        runtime
            .append_child(runtime.root(), FlexChild::new(20.0, 50.0))
            .expect("column exists");
        runtime
            .append_child(runtime.root(), FlexChild::new(10.0, 30.0))
            .expect("column exists");
        let result = runtime
            .layout(Constraints::loose(size(100.0, 200.0)))
            .expect("layout succeeds");
        assert_eq!(result.size(), size(20.0, 80.0));
    }
}
