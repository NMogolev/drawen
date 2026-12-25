use drawen_core::{Constraints, Insets, Point, Rect, Size};
use drawen_render::PaintContext;
use drawen_ui::{
    ChildLayout, DssStyle, LayoutContext, LayoutResult, StyleTarget, UiEnvironment, Widget,
};

const DEFAULT_PADDING: f32 = 4.0;

/// A horizontal application toolbar for runtime-owned quick-action controls.
///
/// Append buttons, icons, or other controls as direct children. The toolbar
/// positions them from left to right with the theme's standard spacing.
pub struct Toolbar {
    padding: Insets,
}

impl Toolbar {
    /// Creates a toolbar with four logical pixels of padding on every edge.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            padding: Insets::all(DEFAULT_PADDING),
        }
    }

    /// Returns this toolbar with explicit content padding.
    #[must_use]
    pub const fn with_padding(mut self, padding: Insets) -> Self {
        self.padding = padding;
        self
    }

    /// Returns the padding around the quick-action controls.
    #[must_use]
    pub const fn padding(&self) -> Insets {
        self.padding
    }
}

impl Default for Toolbar {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for Toolbar {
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
        let max = constraints.max();
        let child_max = size(
            (max.width() - padding.horizontal()).max(0.0),
            (max.height() - padding.vertical()).max(0.0),
        );
        let gap = style
            .spacing
            .unwrap_or_else(|| context.environment().theme().spacing());
        let max_right = if max.width().is_finite() {
            (max.width() - padding.right).max(padding.left)
        } else {
            f32::INFINITY
        };
        let mut cursor_x = padding.left;
        let mut cursor_y = padding.top;
        let mut row_height = 0.0_f32;
        let mut row_items = 0_usize;
        let mut max_line_width = 0.0_f32;
        let mut children = Vec::with_capacity(context.child_count());
        for index in 0..context.child_count() {
            let (id, layout) = context
                .layout_child(index, Constraints::loose(child_max))
                .expect("runtime child index is valid");
            let child_size = layout.size();
            if row_items > 0 && cursor_x + child_size.width() > max_right {
                max_line_width = max_line_width.max(cursor_x - padding.left - gap);
                cursor_x = padding.left;
                cursor_y += row_height + gap;
                row_height = 0.0;
                row_items = 0;
            }
            children.push(ChildLayout::new(id, Point::new(cursor_x, cursor_y)));
            cursor_x += child_size.width() + gap;
            row_height = row_height.max(child_size.height());
            row_items += 1;
        }
        let content_width = if row_items == 0 {
            0.0
        } else {
            max_line_width.max(cursor_x - padding.left - gap)
        };
        let content_height = if context.child_count() == 0 {
            0.0
        } else {
            cursor_y + row_height - padding.top
        };
        let measured = size(
            content_width + padding.horizontal(),
            content_height + padding.vertical(),
        );
        LayoutResult::with_children(constraints.constrain(measured), children)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("toolbar")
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
        let background = style.background.unwrap_or_else(|| theme.surface());
        if !crate::glass::try_paint_glass_panel(context, bounds, radius, background, theme) {
            if radius.max() > 0.0 {
                context.fill_rounded_rect(bounds, radius, background);
            } else {
                context.fill_rect(bounds, background);
            }
        }
        if let Some(border) = style.border {
            if radius.max() > 0.0 {
                context.stroke_rounded_rect(
                    bounds,
                    crate::glass::glass_corners(radius, theme),
                    border.width,
                    border.color,
                );
            } else {
                context.stroke_rect(bounds, border.width, border.color);
            }
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("toolbar sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use drawen_ui::UiRuntime;

    use crate::SizedBox;

    use super::*;

    #[test]
    fn narrow_toolbar_wraps_children_onto_new_rows() {
        let mut runtime = UiRuntime::new(Toolbar::new());
        let root = runtime.root();
        let a = runtime
            .append_child(root, SizedBox::new(Some(60.0), Some(20.0)))
            .expect("child a");
        let b = runtime
            .append_child(root, SizedBox::new(Some(60.0), Some(20.0)))
            .expect("child b");
        let c = runtime
            .append_child(root, SizedBox::new(Some(60.0), Some(20.0)))
            .expect("child c");
        let width = runtime
            .layout(Constraints::loose(size(140.0, 200.0)))
            .expect("layout succeeds")
            .size()
            .width();
        let ba = runtime.bounds(a).expect("a bounds");
        let bb = runtime.bounds(b).expect("b bounds");
        let bc = runtime.bounds(c).expect("c bounds");
        assert!(ba.right() <= width + 0.001);
        assert!(bb.right() <= width + 0.001);
        assert!(bc.right() <= width + 0.001);
        assert!((bb.origin.y - ba.origin.y).abs() < 0.001);
        assert!(bc.origin.y > ba.origin.y);
    }
}
