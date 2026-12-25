use std::cell::RefCell;
use std::rc::Rc;

use drawen_core::{Affine, Color, Constraints, Point, Rect, Size};
use drawen_render::PaintContext;
use drawen_ui::{
    Accessibility, AccessibilityRole, DssStyle, LayoutContext, LayoutResult, StyleTarget,
    UiEnvironment, Widget,
};

use crate::plot::{format_tick, paint_polyline};

const DEFAULT_WIDTH: f32 = 120.0;
const DEFAULT_HEIGHT: f32 = 32.0;
const AREA_ALPHA: f32 = 0.18;
const ENDPOINT_SIZE: f32 = 4.0;
const PIXEL_CLAMP: f32 = 10_000.0;

/// Values shared between a [`Sparkline`] and its [`SparklineHandle`].
struct SparkData {
    values: Vec<f64>,
    revision: u64,
}

/// A UI-thread handle for replacing the samples of a retained [`Sparkline`].
///
/// Write through the handle and call `UiRuntime::invalidate_layout` once per
/// batch, exactly like [`crate::VirtualListHandle`]:
///
/// ```rust,ignore
/// sparkline_handle.set_values(latest_samples);
/// runtime.invalidate_layout();
/// ```
#[derive(Clone)]
pub struct SparklineHandle {
    data: Rc<RefCell<SparkData>>,
}

impl SparklineHandle {
    /// Replaces every sample on the sparkline.
    pub fn set_values(&self, values: impl IntoIterator<Item = f64>) {
        let mut data = self.data.borrow_mut();
        data.values = values.into_iter().collect();
        data.revision += 1;
    }
}

/// A compact inline trend line for a single sequence of values.
///
/// The sparkline has no axes, grid, or interaction: it is a decoration that
/// summarizes a metric next to its label. Values map left to right across the
/// width; large sequences are decimated to the minimum and maximum per pixel
/// column so spikes survive. Non-finite samples are ignored.
///
/// Optional area fill shades the region under the curve, and a small dot
/// marks the latest sample. Replace samples on a retained widget through
/// [`SparklineHandle`], then invalidate layout.
pub struct Sparkline {
    data: Rc<RefCell<SparkData>>,
    range: Option<(f64, f64)>,
    color: Option<Color>,
    area: bool,
    line_width: f32,
    default_width: f32,
    default_height: f32,
    label: Option<String>,
    prepared: Vec<Point>,
    columns: Vec<f32>,
    endpoint: Option<Point>,
    prepared_key: Option<(u64, Size)>,
    size: Size,
}

impl Sparkline {
    /// Creates a sparkline over `values`.
    #[must_use]
    pub fn new(values: impl IntoIterator<Item = f64>) -> Self {
        Self {
            data: Rc::new(RefCell::new(SparkData {
                values: values.into_iter().collect(),
                revision: 0,
            })),
            range: None,
            color: None,
            area: false,
            line_width: 1.5,
            default_width: DEFAULT_WIDTH,
            default_height: DEFAULT_HEIGHT,
            label: None,
            prepared: Vec::new(),
            columns: Vec::new(),
            endpoint: None,
            prepared_key: None,
            size: Size::ZERO,
        }
    }

    /// Returns this sparkline with an explicit curve color.
    #[must_use]
    pub const fn with_color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }

    /// Returns this sparkline with the area under the curve shaded.
    #[must_use]
    pub const fn with_area(mut self, enabled: bool) -> Self {
        self.area = enabled;
        self
    }

    /// Returns this sparkline with a fixed value range instead of the data
    /// extent, so several sparklines stay visually comparable.
    ///
    /// # Panics
    ///
    /// Panics when a bound is non-finite or `minimum` exceeds `maximum`.
    #[must_use]
    pub fn with_range(mut self, minimum: f64, maximum: f64) -> Self {
        assert!(
            minimum.is_finite() && maximum.is_finite(),
            "sparkline range bounds must be finite"
        );
        assert!(
            minimum <= maximum,
            "sparkline range minimum must not exceed the maximum"
        );
        self.range = Some((minimum, maximum));
        self
    }

    /// Returns this sparkline with an explicit line width in logical pixels.
    ///
    /// # Panics
    ///
    /// Panics when `width` is not finite or not positive.
    #[must_use]
    pub fn with_width(mut self, width: f32) -> Self {
        assert!(
            width.is_finite() && width > 0.0,
            "sparkline width must be finite and positive"
        );
        self.line_width = width;
        self
    }

    /// Returns this sparkline with a preferred size when the parent leaves
    /// the extent unbounded.
    ///
    /// # Panics
    ///
    /// Panics when a dimension is not finite or is negative.
    #[must_use]
    pub fn with_size(mut self, width: f32, height: f32) -> Self {
        assert!(
            width.is_finite() && height.is_finite() && width >= 0.0 && height >= 0.0,
            "sparkline size must be finite and non-negative"
        );
        self.default_width = width;
        self.default_height = height;
        self
    }

    /// Returns this sparkline with an accessible name.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns a handle for replacing samples on the retained widget.
    #[must_use]
    pub fn handle(&self) -> SparklineHandle {
        SparklineHandle {
            data: Rc::clone(&self.data),
        }
    }

    /// Replaces every sample. Invalidate layout afterwards when the widget
    /// is retained by a runtime.
    pub fn set_values(&mut self, values: impl IntoIterator<Item = f64>) {
        self.handle().set_values(values);
    }

    /// Returns the latest finite sample, when there is one.
    #[must_use]
    pub fn last_value(&self) -> Option<f64> {
        self.data
            .borrow()
            .values
            .iter()
            .rev()
            .copied()
            .find(|value| value.is_finite())
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    fn prepare(&mut self) {
        let revision = self.data.borrow().revision;
        let key = (revision, self.size);
        if self.prepared_key == Some(key) {
            return;
        }
        let data = self.data.borrow();
        let values: Vec<f64> = data
            .values
            .iter()
            .copied()
            .filter(|v| v.is_finite())
            .collect();
        self.prepared.clear();
        self.columns.clear();
        self.endpoint = None;
        if values.is_empty() || self.size.width() <= 0.0 || self.size.height() <= 0.0 {
            self.prepared_key = Some(key);
            return;
        }
        let (mut lo, mut hi) = self.range.unwrap_or_else(|| {
            let lo = values.iter().copied().fold(f64::INFINITY, f64::min);
            let hi = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            (lo, hi)
        });
        if hi - lo <= f64::EPSILON {
            let pad = (lo.abs() * 0.05).max(0.5);
            lo -= pad;
            hi += pad;
        }
        let width = self.size.width();
        let height = self.size.height();
        let map_y = |value: f64| {
            let t = (value - lo) / (hi - lo);
            (f64::from(height) - t * f64::from(height)) as f32
        };
        let count = values.len();
        let columns = (width as usize).max(1);
        if count <= columns.saturating_mul(2).saturating_add(16) {
            self.prepared = values
                .iter()
                .enumerate()
                .map(|(index, &value)| {
                    let t = if count == 1 {
                        0.5
                    } else {
                        index as f64 / (count - 1) as f64
                    };
                    Point::new(
                        (t * f64::from(width)) as f32,
                        map_y(value).clamp(-PIXEL_CLAMP, PIXEL_CLAMP),
                    )
                })
                .collect();
        } else {
            // Keep the minimum and maximum per pixel column so spikes survive.
            let mut buckets: Vec<Option<(f32, f32)>> = vec![None; columns];
            for (index, &value) in values.iter().enumerate() {
                let t = index as f64 / (count - 1) as f64;
                let column = ((t * f64::from(width)) as usize).min(columns - 1);
                let y = map_y(value).clamp(-PIXEL_CLAMP, PIXEL_CLAMP);
                buckets[column] = Some(match buckets[column] {
                    Some((min, max)) => (min.min(y), max.max(y)),
                    None => (y, y),
                });
            }
            for (column, bucket) in buckets.iter().enumerate() {
                if let Some((min, max)) = bucket {
                    let x = column as f32 + 0.5;
                    self.prepared.push(Point::new(x, *min));
                    if max > min {
                        self.prepared.push(Point::new(x, *max));
                    }
                }
            }
        }
        self.columns = column_heights(&self.prepared, columns);
        self.endpoint = self.prepared.last().copied();
        self.prepared_key = Some(key);
    }
}

impl Widget for Sparkline {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("sparkline")
    }

    fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width()
        } else {
            self.default_width
        };
        let height = if max.height().is_finite() {
            max.height()
        } else {
            self.default_height
        };
        self.size = constraints.constrain(
            Size::new(width.max(0.0), height.max(0.0)).expect("sparkline sizes are non-negative"),
        );
        self.prepare();
        LayoutResult::new(self.size)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.paint_styled(context, environment, bounds, &DssStyle::default());
    }

    #[allow(clippy::cast_precision_loss)]
    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        if let Some(background) = style.background
            && !crate::glass::try_paint_glass_panel(
                context,
                bounds,
                style.corner_radius_or(0.0),
                background,
                environment.theme(),
            )
        {
            context.fill_rect(bounds, background);
        }
        if self.prepared.is_empty() || bounds.is_empty() {
            return;
        }
        let color = self
            .color
            .or(style.accent)
            .unwrap_or_else(|| environment.theme().accent());
        context.with_clip(bounds, |context| {
            context.with_transform(
                Affine::translate(bounds.origin.x, bounds.origin.y),
                |context| {
                    if self.area {
                        let fill = color.with_alpha(color.alpha * AREA_ALPHA);
                        for (column, &y) in self.columns.iter().enumerate() {
                            if y.is_finite() && y < self.size.height() {
                                let top = y.max(0.0);
                                context.fill_rect(
                                    Rect::new(
                                        Point::new(column as f32, top),
                                        Size::new(1.0, self.size.height() - top)
                                            .expect("area column is finite"),
                                    ),
                                    fill,
                                );
                            }
                        }
                    }
                    paint_polyline(context, &self.prepared, self.line_width, color);
                    if let Some(endpoint) = self.endpoint {
                        let radius = ENDPOINT_SIZE / 2.0;
                        context.fill_rounded_rect(
                            Rect::new(
                                Point::new(endpoint.x - radius, endpoint.y - radius),
                                Size::new(ENDPOINT_SIZE, ENDPOINT_SIZE)
                                    .expect("endpoint size is valid"),
                            ),
                            radius,
                            color,
                        );
                    }
                },
            );
        });
        if let Some(border) = style.border {
            context.stroke_rect(bounds, border.width, border.color);
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }

    fn accessibility(&self) -> Accessibility {
        let accessibility = Accessibility::new(AccessibilityRole::Image).with_value(
            self.last_value()
                .map(|value| format_tick(value, 0.01))
                .unwrap_or_default(),
        );
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility,
        }
    }
}

/// Interpolates the polyline height at each pixel column for the area fill.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn column_heights(points: &[Point], columns: usize) -> Vec<f32> {
    let mut heights = vec![f32::NAN; columns];
    if points.len() < 2 {
        if let Some(point) = points.first() {
            let column = (point.x as usize).min(columns.saturating_sub(1));
            heights[column] = point.y;
        }
        return heights;
    }
    let mut segment = 0;
    for (column, height) in heights.iter_mut().enumerate() {
        let x = column as f32 + 0.5;
        while segment + 1 < points.len() && points[segment + 1].x < x {
            segment += 1;
        }
        if segment + 1 >= points.len() {
            break;
        }
        let a = points[segment];
        let b = points[segment + 1];
        if !a.x.is_finite() || !a.y.is_finite() || !b.x.is_finite() || !b.y.is_finite() {
            continue;
        }
        let dx = b.x - a.x;
        let t = if dx.abs() <= f32::EPSILON {
            1.0
        } else {
            ((x - a.x) / dx).clamp(0.0, 1.0)
        };
        *height = a.y + (b.y - a.y) * t;
    }
    heights
}

#[cfg(test)]
mod tests {
    use drawen_render::{DisplayCommand, DisplayList};
    use drawen_ui::UiRuntime;

    use super::*;

    fn viewport(width: f32, height: f32) -> Constraints {
        Constraints::tight(Size::new(width, height).expect("valid test size"))
            .expect("valid viewport constraints")
    }

    #[test]
    fn uses_the_default_size_when_unbounded() {
        let mut runtime = UiRuntime::new(Sparkline::new([1.0, 2.0, 3.0]));
        let result = runtime
            .layout(Constraints::UNBOUNDED)
            .expect("sparkline layout succeeds");
        assert_eq!(
            result.size(),
            Size::new(DEFAULT_WIDTH, DEFAULT_HEIGHT).expect("valid default size")
        );
    }

    #[test]
    fn fills_the_available_viewport() {
        let mut runtime = UiRuntime::new(Sparkline::new([1.0, 2.0, 3.0]));
        let expected = Size::new(80.0, 24.0).expect("valid size");
        let result = runtime
            .layout(viewport(80.0, 24.0))
            .expect("sparkline layout succeeds");
        assert_eq!(result.size(), expected);
    }

    #[test]
    fn paints_a_line_and_an_endpoint() {
        let mut runtime = UiRuntime::new(Sparkline::new([1.0, 3.0, 2.0, 4.0]));
        runtime
            .layout(viewport(100.0, 30.0))
            .expect("sparkline layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("sparkline paint succeeds");
        let fills = list
            .commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::FillRoundedRect { .. }))
            .count();
        // Three segments plus the endpoint dot.
        assert_eq!(fills, 4);
    }

    #[test]
    fn area_fill_paints_one_column_per_pixel() {
        let mut runtime = UiRuntime::new(Sparkline::new([1.0, 3.0, 2.0, 4.0]).with_area(true));
        runtime
            .layout(viewport(40.0, 20.0))
            .expect("sparkline layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("sparkline paint succeeds");
        let columns = list
            .commands()
            .iter()
            .filter(|command| {
                matches!(command, DisplayCommand::FillRect { rect, .. } if (rect.size.width() - 1.0).abs() < f32::EPSILON)
            })
            .count();
        assert_eq!(columns, 40);
    }

    #[test]
    fn empty_values_paint_nothing() {
        let mut runtime = UiRuntime::new(Sparkline::new([]));
        runtime
            .layout(viewport(100.0, 30.0))
            .expect("sparkline layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("sparkline paint succeeds");
        assert!(list.is_empty());
    }

    #[test]
    fn handle_replaces_samples() {
        let sparkline = Sparkline::new([1.0, 2.0]);
        let handle = sparkline.handle();
        let mut runtime = UiRuntime::new(sparkline);
        runtime
            .layout(viewport(100.0, 30.0))
            .expect("sparkline layout succeeds");
        handle.set_values([5.0, 1.0, 5.0, 1.0, 5.0]);
        runtime.invalidate_layout();
        runtime
            .layout(viewport(100.0, 30.0))
            .expect("sparkline relayout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("sparkline paint succeeds");
        let fills = list
            .commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::FillRoundedRect { .. }))
            .count();
        // Four segments plus the endpoint dot.
        assert_eq!(fills, 5);
    }

    #[test]
    fn non_finite_samples_are_ignored() {
        let mut runtime = UiRuntime::new(Sparkline::new([1.0, f64::NAN, 3.0]));
        runtime
            .layout(viewport(100.0, 30.0))
            .expect("sparkline layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("sparkline paint succeeds");
        // The NaN sample is filtered, leaving one segment plus the endpoint.
        let fills = list
            .commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::FillRoundedRect { .. }))
            .count();
        assert_eq!(fills, 2);
    }

    #[test]
    fn last_value_ignores_non_finite_samples() {
        let sparkline = Sparkline::new([1.0, 2.0, f64::NAN]);
        assert_eq!(sparkline.last_value(), Some(2.0));
        assert_eq!(Sparkline::new([]).last_value(), None);
    }
}
