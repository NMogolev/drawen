//! A bottom status line with left and right sections.
//!
//! [`StatusBar`] is a container: the first child is the left group and the
//! second is the right group, each typically a `Row` or [`crate::Toolbar`] of
//! small controls. The bar spans the available width and keeps a compact
//! height, so place it as the last child of the application's root `Column`.

use drawen_core::{Constraints, Insets, Point, Rect, Size};
use drawen_render::PaintContext;
use drawen_ui::{
    ChildLayout, DssStyle, LayoutContext, LayoutResult, StyleTarget, UiEnvironment, Widget,
};

const DEFAULT_PADDING: Insets = Insets::new(2.0, 8.0, 2.0, 8.0);
const MIN_CONTENT_HEIGHT: f32 = 20.0;

/// A compact status line pinned to the bottom of a window.
///
/// The first child is the left group (status message, spinner, progress) and
/// the second is the right group (cursor position, zoom, connection state).
/// The left group hugs the left edge, the right group hugs the right edge,
/// and both are vertically centered. Any further children are hidden, like
/// the extra panes of a [`crate::NavigationSplitView`].
///
/// ```text
/// status_bar
/// ├── left_group   (Row or Toolbar: message, spinner, …)
/// └── right_group  (Row or Toolbar: position, zoom, …)
/// ```
///
/// The bar fills the available width and grows to fit the taller group, with
/// a minimum content height of 20 logical pixels. Groups keep their natural
/// widths; keep them narrow enough to fit side by side. The bar paints the
/// theme surface with a hairline along its top edge and is transparent to hit
/// testing, so its children receive all pointer events.
pub struct StatusBar {
    padding: Insets,
}

impl StatusBar {
    /// Creates a status bar with two pixels of vertical and eight pixels of
    /// horizontal padding.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            padding: DEFAULT_PADDING,
        }
    }

    /// Returns this status bar with explicit content padding.
    #[must_use]
    pub const fn with_padding(mut self, padding: Insets) -> Self {
        self.padding = padding;
        self
    }

    /// Returns the padding around the status groups.
    #[must_use]
    pub const fn padding(&self) -> Insets {
        self.padding
    }
}

impl Default for StatusBar {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for StatusBar {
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
        let style = context.style();
        let padding = style.padding.unwrap_or(self.padding);
        let gap = style
            .spacing
            .unwrap_or_else(|| context.environment().theme().spacing());
        let max = constraints.max();
        let child_max = size(
            (max.width() - padding.horizontal()).max(0.0),
            (max.height() - padding.vertical()).max(0.0),
        );
        let count = context.child_count();
        let mut children = Vec::with_capacity(count);
        let mut left = Size::ZERO;
        let mut right = Size::ZERO;
        for index in 0..count {
            if index >= 2 {
                let (id, _) = context
                    .layout_child(
                        index,
                        Constraints::tight(Size::ZERO).expect("zero size is finite"),
                    )
                    .expect("runtime child index is valid");
                children.push(ChildLayout::with_visibility(id, Point::ZERO, false));
                continue;
            }
            let child_constraints = if index == 1 && max.width().is_finite() {
                let remaining = (max.width() - padding.horizontal() - left.width() - gap).max(0.0);
                Constraints::loose(size(remaining, child_max.height()))
            } else {
                Constraints::loose(child_max)
            };
            let (id, layout) = context
                .layout_child(index, child_constraints)
                .expect("runtime child index is valid");
            let child_size = layout.size();
            if index == 0 {
                left = child_size;
            } else {
                right = child_size;
            }
            children.push(ChildLayout::new(id, Point::ZERO));
        }
        let has_right = count >= 2;
        let content_height = left.height().max(right.height()).max(MIN_CONTENT_HEIGHT);
        let natural_width =
            left.width() + right.width() + if has_right { gap } else { 0.0 } + padding.horizontal();
        let width = if max.width().is_finite() {
            max.width()
        } else {
            natural_width
        };
        let total = constraints.constrain(size(width, content_height + padding.vertical()));
        let inner_height = (total.height() - padding.vertical()).max(0.0);
        if count > 0 {
            children[0] = ChildLayout::new(
                children[0].id(),
                Point::new(
                    padding.left,
                    padding.top + (inner_height - left.height()) / 2.0,
                ),
            );
        }
        if has_right {
            let right_x = (total.width() - padding.right - right.width()).max(padding.left);
            children[1] = ChildLayout::new(
                children[1].id(),
                Point::new(right_x, padding.top + (inner_height - right.height()) / 2.0),
            );
        }
        LayoutResult::with_children(total, children)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("status-bar")
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.paint_styled(context, environment, bounds, &DssStyle::default());
    }

    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        let theme = environment.theme();
        let radius = style.corner_radius_or(0.0);
        let corners = crate::glass::style_corners(radius, style, theme);
        if let Some(gradient) = style.background_gradient.as_ref() {
            if radius.max() > 0.0 {
                context.fill_rounded_gradient(bounds, corners, std::sync::Arc::clone(gradient));
            } else {
                context.fill_gradient(bounds, std::sync::Arc::clone(gradient));
            }
        } else {
            let background = style.background.unwrap_or_else(|| theme.surface());
            if !crate::glass::try_paint_glass_panel(context, bounds, corners, background, theme) {
                if radius.max() > 0.0 {
                    context.fill_rounded_rect(bounds, corners, background);
                } else {
                    context.fill_rect(bounds, background);
                }
            }
        }
        if !crate::glass::paint_surface_border(context, bounds, corners, None, style) {
            // A hairline along the top edge separates the bar from content.
            context.fill_rect(
                Rect::new(bounds.origin, size(bounds.size.width(), 1.0)),
                environment.theme().border(),
            );
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("status bar sizes are non-negative and not NaN")
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // tests assert exact expected geometry by design
mod tests {
    use drawen_ui::UiRuntime;

    use crate::SizedBox;

    use super::*;

    fn bar_with_groups() -> (UiRuntime, Vec<drawen_core::WidgetId>) {
        let mut runtime = UiRuntime::new(StatusBar::new());
        let root = runtime.root();
        let left = runtime
            .append_child(root, SizedBox::new(Some(100.0), Some(16.0)))
            .expect("status bar exists");
        let right = runtime
            .append_child(root, SizedBox::new(Some(50.0), Some(16.0)))
            .expect("status bar exists");
        (runtime, vec![left, right])
    }

    #[test]
    fn sections_align_to_opposite_edges() {
        let (mut runtime, groups) = bar_with_groups();
        let result = runtime
            .layout(Constraints::loose(size(400.0, 40.0)))
            .expect("layout succeeds");
        assert_eq!(result.size(), size(400.0, 24.0));
        let left = runtime.bounds(groups[0]).expect("left group is laid out");
        let right = runtime.bounds(groups[1]).expect("right group is laid out");
        assert_eq!(left.origin, Point::new(8.0, 4.0));
        assert_eq!(right.origin, Point::new(342.0, 4.0));
        assert_eq!(right.right(), 392.0);
    }

    #[test]
    fn unbounded_width_shrinks_to_content() {
        let (mut runtime, _groups) = bar_with_groups();
        let environment = UiEnvironment::default();
        let gap = environment.theme().spacing();
        let result = runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        assert_eq!(result.size(), size(100.0 + gap + 50.0 + 16.0, 24.0));
    }

    #[test]
    fn tall_content_grows_the_bar_and_centers_groups() {
        let mut runtime = UiRuntime::new(StatusBar::new());
        let root = runtime.root();
        let left = runtime
            .append_child(root, SizedBox::new(Some(100.0), Some(30.0)))
            .expect("status bar exists");
        let result = runtime
            .layout(Constraints::tight(size(400.0, 60.0)).expect("tight size is finite"))
            .expect("layout succeeds");
        assert_eq!(result.size(), size(400.0, 60.0));
        let bounds = runtime.bounds(left).expect("left group is laid out");
        // Inner height 56; a 30px group centers at 2 + (56 - 30) / 2.
        assert_eq!(bounds.origin, Point::new(8.0, 15.0));
    }

    #[test]
    fn extra_children_are_hidden() {
        let (mut runtime, mut groups) = bar_with_groups();
        let root = runtime.root();
        groups.push(
            runtime
                .append_child(root, SizedBox::new(Some(10.0), Some(10.0)))
                .expect("status bar exists"),
        );
        runtime
            .layout(Constraints::loose(size(400.0, 40.0)))
            .expect("layout succeeds");
        assert_eq!(
            runtime.bounds(groups[2]).map(|bounds| bounds.size),
            Some(Size::ZERO)
        );
    }

    #[test]
    fn empty_bar_keeps_minimum_height() {
        let mut runtime = UiRuntime::new(StatusBar::new());
        let result = runtime
            .layout(Constraints::loose(size(400.0, 40.0)))
            .expect("layout succeeds");
        assert_eq!(result.size(), size(400.0, 24.0));
    }

    #[test]
    fn single_group_stays_left_aligned() {
        let mut runtime = UiRuntime::new(StatusBar::new());
        let root = runtime.root();
        let left = runtime
            .append_child(root, SizedBox::new(Some(100.0), Some(16.0)))
            .expect("status bar exists");
        runtime
            .layout(Constraints::loose(size(400.0, 40.0)))
            .expect("layout succeeds");
        let bounds = runtime.bounds(left).expect("left group is laid out");
        assert_eq!(bounds.origin, Point::new(8.0, 4.0));
    }

    #[test]
    fn narrow_bar_keeps_right_group_inside_bounds() {
        let (mut runtime, groups) = bar_with_groups();
        let width = runtime
            .layout(Constraints::loose(size(120.0, 40.0)))
            .expect("layout succeeds")
            .size()
            .width();
        let right = runtime.bounds(groups[1]).expect("right group is laid out");
        assert!(right.right() <= width - 8.0 + 0.001);
    }
}
