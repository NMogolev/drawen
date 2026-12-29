use drawen_core::{Constraints, Point, Rect, Size};
use drawen_render::PaintContext;
use drawen_ui::{
    Accessibility, AccessibilityRole, ChildLayout, LayoutContext, LayoutResult, StyleTarget,
    UiEnvironment, Widget,
};

/// The callback a [`Canvas`] records graphics through.
type Painter = Box<dyn Fn(&mut PaintContext<'_>, Rect, &UiEnvironment)>;

/// A surface that records arbitrary graphics through a painter callback.
///
/// The painter receives the live [`PaintContext`], the widget's absolute `bounds`,
/// and the [`UiEnvironment`] (for the theme and text shaper). It may record any
/// display-list operation — fills, strokes, shadows, text, images, transforms,
/// and clips — so applications can draw diagrams, custom indicators, game boards,
/// and editor surfaces without a dedicated widget for each shape.
///
/// Sizing follows three rules, in order: an explicit [`Self::with_size`] wins;
/// otherwise a canvas with a child shrink-wraps that child and paints behind it
/// (the `CustomPaint` pattern); otherwise a bare canvas fills the bounded space
/// its parent offers and collapses on unbounded axes. Children are painted on top
/// of the canvas by the runtime.
///
/// The canvas is decorative and hit-test transparent: it never absorbs pointer
/// input, so interactive children and ancestors keep receiving events. Compose it
/// with an input-handling widget when a custom surface must be interactive.
#[doc(alias = "CustomPaint")]
pub struct Canvas {
    painter: Painter,
    width: Option<f32>,
    height: Option<f32>,
    label: Option<String>,
}

impl Canvas {
    /// Creates a canvas that records graphics through `painter`.
    #[must_use]
    pub fn new(painter: impl Fn(&mut PaintContext<'_>, Rect, &UiEnvironment) + 'static) -> Self {
        Self {
            painter: Box::new(painter),
            width: None,
            height: None,
            label: None,
        }
    }

    /// Returns this canvas with an explicit logical size.
    ///
    /// Negative or non-finite extents are ignored, falling back to the default
    /// sizing rules.
    #[must_use]
    pub fn with_size(mut self, width: f32, height: f32) -> Self {
        self.width = finite_extent(width);
        self.height = finite_extent(height);
        self
    }

    /// Returns this canvas with an explicit width, keeping the default height.
    #[must_use]
    pub fn with_width(mut self, width: f32) -> Self {
        self.width = finite_extent(width);
        self
    }

    /// Returns this canvas with an explicit height, keeping the default width.
    #[must_use]
    pub fn with_height(mut self, height: f32) -> Self {
        self.height = finite_extent(height);
        self
    }

    /// Returns this canvas with an accessible name describing the graphic.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Replaces the painter callback.
    pub fn set_painter(
        &mut self,
        painter: impl Fn(&mut PaintContext<'_>, Rect, &UiEnvironment) + 'static,
    ) {
        self.painter = Box::new(painter);
    }
}

impl Widget for Canvas {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("canvas")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let max = constraints.max();
        let mut children = Vec::with_capacity(context.child_count());
        let mut child_extent = Size::ZERO;
        for index in 0..context.child_count() {
            let (id, layout) = context
                .layout_child(index, Constraints::loose(max))
                .expect("runtime child index is valid");
            let child_size = layout.size();
            child_extent = size(
                child_extent.width().max(child_size.width()),
                child_extent.height().max(child_size.height()),
            );
            children.push(ChildLayout::new(id, Point::ZERO));
        }
        let has_child = !children.is_empty();
        let width = self.width.unwrap_or_else(|| {
            if has_child {
                child_extent.width()
            } else {
                bounded(max.width())
            }
        });
        let height = self.height.unwrap_or_else(|| {
            if has_child {
                child_extent.height()
            } else {
                bounded(max.height())
            }
        });
        LayoutResult::with_children(constraints.constrain(size(width, height)), children)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        (self.painter)(context, bounds, environment);
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }

    fn accessibility(&self) -> Accessibility {
        let mut accessibility = Accessibility::new(AccessibilityRole::Image);
        match &self.label {
            Some(label) => accessibility = accessibility.with_label(label.clone()),
            None => accessibility.hidden = true,
        }
        accessibility
    }
}

fn bounded(extent: f32) -> f32 {
    if extent.is_finite() { extent } else { 0.0 }
}

fn finite_extent(extent: f32) -> Option<f32> {
    (extent.is_finite() && extent >= 0.0).then_some(extent)
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("canvas sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use drawen_core::{Color, Constraints, Point, Size};
    use drawen_render::{DisplayCommand, DisplayList, PaintContext};
    use drawen_ui::UiRuntime;

    use super::Canvas;
    use crate::SizedBox;

    fn size(width: f32, height: f32) -> Size {
        Size::new(width, height).expect("valid test size")
    }

    #[test]
    fn records_the_painter_commands() {
        let mut runtime = UiRuntime::new(Canvas::new(|context, bounds, _| {
            context.fill_rect(bounds, Color::BLACK);
        }));
        runtime
            .layout(Constraints::tight(size(40.0, 30.0)).expect("valid constraints"))
            .expect("canvas layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("canvas paint succeeds");
        assert!(matches!(
            list.commands(),
            [DisplayCommand::FillRect { rect, color }]
                if *color == Color::BLACK && rect.size == size(40.0, 30.0)
        ));
    }

    #[test]
    fn a_bare_canvas_fills_bounded_space() {
        let mut runtime = UiRuntime::new(Canvas::new(|_, _, _| {}));
        let result = runtime
            .layout(Constraints::loose(size(120.0, 80.0)))
            .expect("canvas layout succeeds");
        assert_eq!(result.size(), size(120.0, 80.0));
    }

    #[test]
    fn shrink_wraps_a_child_and_paints_behind_it() {
        let mut runtime = UiRuntime::new(Canvas::new(|context, bounds, _| {
            context.fill_rect(bounds, Color::WHITE);
        }));
        let child = runtime
            .append_child(runtime.root(), SizedBox::new(Some(20.0), Some(10.0)))
            .expect("canvas exists");
        let result = runtime
            .layout(Constraints::loose(size(200.0, 200.0)))
            .expect("canvas layout succeeds");
        assert_eq!(result.size(), size(20.0, 10.0));
        assert_eq!(runtime.bounds(child).expect("live").origin, Point::ZERO);
    }

    #[test]
    fn explicit_size_overrides_the_child() {
        let mut runtime = UiRuntime::new(Canvas::new(|_, _, _| {}).with_size(64.0, 48.0));
        runtime
            .append_child(runtime.root(), SizedBox::new(Some(20.0), Some(10.0)))
            .expect("canvas exists");
        let result = runtime
            .layout(Constraints::loose(size(200.0, 200.0)))
            .expect("canvas layout succeeds");
        assert_eq!(result.size(), size(64.0, 48.0));
    }
}
