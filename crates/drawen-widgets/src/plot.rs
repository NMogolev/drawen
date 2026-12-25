use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use drawen_core::{
    Affine, Color, Constraints, InputEvent, Key, Modifiers, NamedKey, Point, PointerButton,
    PointerId, Rect, Size, WheelDelta,
};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityRole, AccessibilityState, DssStyle, EventContext, EventPhase,
    EventStatus, LayoutContext, LayoutResult, Property, PropertyRegistration, Signal, StyleTarget,
    UiEnvironment, Widget,
};

const DEFAULT_WIDTH: f32 = 480.0;
const DEFAULT_HEIGHT: f32 = 320.0;
const MIN_SPAN: f64 = 1e-9;
const MAX_SPAN: f64 = 1e9;
const WHEEL_LINE_PIXELS: f32 = 40.0;
const ZOOM_STEP: f32 = 1.25;
const KEY_PAN_FRACTION: f64 = 0.1;
const TICK_SPACING_X: f32 = 80.0;
const TICK_SPACING_Y: f32 = 48.0;
const MAX_TICKS: usize = 64;
const TICK_CACHE_CAP: usize = 512;
/// Mapped coordinates are clamped to this many logical pixels so extreme data
/// values stay finite while the line still exits the viewport steeply.
const PIXEL_CLAMP: f32 = 10_000.0;

/// A rectangular window onto the data plane, in data coordinates.
///
/// Both axes are linear. The view is the plot's bindable state:
/// `runtime.bind_layout(&plot.view(), &state.view)` lets application state
/// drive the visible window, and every write is normalized — non-finite
/// bounds fall back to the default view, reversed bounds are swapped, and a
/// zero-width axis expands to a unit span around its value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlotView {
    x_min: f64,
    x_max: f64,
    y_min: f64,
    y_max: f64,
}

impl PlotView {
    /// Creates a view over `x_min..x_max` and `y_min..y_max`.
    ///
    /// # Panics
    ///
    /// Panics when a bound is non-finite or an axis minimum is not below its
    /// maximum.
    #[must_use]
    pub fn new(x_min: f64, x_max: f64, y_min: f64, y_max: f64) -> Self {
        assert!(
            x_min.is_finite() && x_max.is_finite() && y_min.is_finite() && y_max.is_finite(),
            "plot view bounds must be finite"
        );
        assert!(
            x_min < x_max && y_min < y_max,
            "plot view minimums must be below their maximums"
        );
        Self {
            x_min,
            x_max,
            y_min,
            y_max,
        }
    }

    /// Returns the left edge in data coordinates.
    #[must_use]
    pub const fn x_min(self) -> f64 {
        self.x_min
    }

    /// Returns the right edge in data coordinates.
    #[must_use]
    pub const fn x_max(self) -> f64 {
        self.x_max
    }

    /// Returns the bottom edge in data coordinates.
    #[must_use]
    pub const fn y_min(self) -> f64 {
        self.y_min
    }

    /// Returns the top edge in data coordinates.
    #[must_use]
    pub const fn y_max(self) -> f64 {
        self.y_max
    }

    /// Returns the width of the visible x window.
    #[must_use]
    pub const fn x_span(self) -> f64 {
        self.x_max - self.x_min
    }

    /// Returns the height of the visible y window.
    #[must_use]
    pub const fn y_span(self) -> f64 {
        self.y_max - self.y_min
    }

    /// Returns whether every bound is finite.
    #[must_use]
    pub const fn is_finite(self) -> bool {
        self.x_min.is_finite()
            && self.x_max.is_finite()
            && self.y_min.is_finite()
            && self.y_max.is_finite()
    }

    /// Returns the view shifted by `(dx, dy)` in data coordinates.
    #[must_use]
    pub const fn shifted(self, dx: f64, dy: f64) -> Self {
        Self {
            x_min: self.x_min + dx,
            x_max: self.x_max + dx,
            y_min: self.y_min + dy,
            y_max: self.y_max + dy,
        }
    }
}

impl Default for PlotView {
    fn default() -> Self {
        Self {
            x_min: -1.0,
            x_max: 1.0,
            y_min: -1.0,
            y_max: 1.0,
        }
    }
}

/// Normalizes a bound pair: swaps a reversed pair and expands a zero span.
fn ordered_span(min: f64, max: f64) -> (f64, f64) {
    let (min, max) = if min <= max { (min, max) } else { (max, min) };
    if max - min <= f64::EPSILON {
        (min - 1.0, max + 1.0)
    } else {
        (min, max)
    }
}

fn normalize_view(view: PlotView) -> PlotView {
    if !view.is_finite() {
        return PlotView::default();
    }
    let (x_min, x_max) = ordered_span(view.x_min, view.x_max);
    let (y_min, y_max) = ordered_span(view.y_min, view.y_max);
    PlotView {
        x_min,
        x_max,
        y_min,
        y_max,
    }
}

/// One curve on a [`Plot`]: sampled points or a live function, drawn as a
/// line, scatter markers, a filled area, or size-scaled bubbles.
///
/// Point series are drawn in input order and should be x-sorted for a
/// meaningful line or area; non-finite points break the line instead of
/// poisoning it. Function series are re-sampled once per pixel column whenever
/// the view changes, so `f` should be cheap and side-effect free. The closure
/// lives on the UI thread with the widget.
///
/// Line series decimate large point sets to per-column extrema; scatter and
/// bubble series keep every point, so keep them to a few thousand markers.
/// Area series fill one strip per pixel column between the curve and
/// [`Self::with_baseline`] (default `0.0`) and stroke the curve on top.
/// Bubble series take `(x, y, weight)` triples and scale each marker's radius
/// between [`Self::with_radius_range`] endpoints by the square root of the
/// weight's normalized position, so bubble area tracks the value.
pub struct PlotSeries {
    label: Option<String>,
    color: Option<Color>,
    width: f32,
    kind: SeriesKind,
    radius: f32,
    radius_range: (f32, f32),
    baseline: f64,
    fill_alpha: f32,
    source: SeriesSource,
}

/// How a series paints its prepared points.
#[derive(Clone, Copy)]
enum SeriesKind {
    Line,
    Scatter,
    Area,
    Bubble,
}

enum SeriesSource {
    Points(Vec<(f64, f64)>),
    Bubbles(Vec<(f64, f64, f64)>),
    Function(Rc<dyn Fn(f64) -> f64>),
}

impl PlotSeries {
    /// The shared defaults for every series kind.
    fn base(kind: SeriesKind, source: SeriesSource) -> Self {
        Self {
            label: None,
            color: None,
            width: 2.0,
            kind,
            radius: 3.0,
            radius_range: (3.0, 14.0),
            baseline: 0.0,
            fill_alpha: 0.25,
            source,
        }
    }

    /// Creates a line series drawn through `points` in input order.
    #[must_use]
    pub fn points(points: impl IntoIterator<Item = (f64, f64)>) -> Self {
        Self::base(
            SeriesKind::Line,
            SeriesSource::Points(points.into_iter().collect()),
        )
    }

    /// Creates a line series sampled from `f` across the visible x window.
    #[must_use]
    pub fn function(f: impl Fn(f64) -> f64 + 'static) -> Self {
        Self::base(SeriesKind::Line, SeriesSource::Function(Rc::new(f)))
    }

    /// Creates a scatter series: one marker per point, no connecting line.
    ///
    /// Every finite point paints, without decimation; non-finite points are
    /// skipped. Tune the marker radius with [`Self::with_radius`].
    #[must_use]
    pub fn scatter(points: impl IntoIterator<Item = (f64, f64)>) -> Self {
        Self::base(
            SeriesKind::Scatter,
            SeriesSource::Points(points.into_iter().collect()),
        )
    }

    /// Creates an area series: the curve through `points` with the region
    /// between it and the baseline filled.
    ///
    /// Points should be x-sorted; non-finite points leave gaps in the fill.
    /// Tune the baseline with [`Self::with_baseline`] and the fill strength
    /// with [`Self::with_fill_alpha`].
    #[must_use]
    pub fn area(points: impl IntoIterator<Item = (f64, f64)>) -> Self {
        Self::base(
            SeriesKind::Area,
            SeriesSource::Points(points.into_iter().collect()),
        )
    }

    /// Creates an area series sampled from `f` across the visible x window,
    /// filled down to the baseline.
    #[must_use]
    pub fn area_function(f: impl Fn(f64) -> f64 + 'static) -> Self {
        Self::base(SeriesKind::Area, SeriesSource::Function(Rc::new(f)))
    }

    /// Creates a bubble series from `(x, y, weight)` triples.
    ///
    /// Each marker's radius interpolates between the
    /// [`Self::with_radius_range`] endpoints by the square root of the
    /// weight's normalized position in the series' finite weight range, so
    /// bubble area tracks the value; a flat range paints every bubble at the
    /// maximum radius. Non-finite points or weights are skipped. Every bubble
    /// paints, without decimation.
    #[must_use]
    pub fn bubble(points: impl IntoIterator<Item = (f64, f64, f64)>) -> Self {
        Self::base(
            SeriesKind::Bubble,
            SeriesSource::Bubbles(points.into_iter().collect()),
        )
    }

    /// Returns this series with a legend label.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns this series with an explicit curve color.
    #[must_use]
    pub const fn with_color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }

    /// Returns this series with an explicit line width in logical pixels.
    ///
    /// # Panics
    ///
    /// Panics when `width` is not finite or not positive.
    #[must_use]
    pub fn with_width(mut self, width: f32) -> Self {
        assert!(
            width.is_finite() && width > 0.0,
            "plot series width must be finite and positive"
        );
        self.width = width;
        self
    }

    /// Returns this scatter series with an explicit marker radius in logical
    /// pixels (default 3). Ignored by other kinds.
    ///
    /// # Panics
    ///
    /// Panics when `radius` is not finite or not positive.
    #[must_use]
    pub fn with_radius(mut self, radius: f32) -> Self {
        assert!(
            radius.is_finite() && radius > 0.0,
            "scatter marker radius must be finite and positive"
        );
        self.radius = radius;
        self
    }

    /// Returns this bubble series with explicit minimum and maximum marker
    /// radii in logical pixels (default `3..=14`). A reversed pair is swapped;
    /// a non-finite pair falls back to the default. Ignored by other kinds.
    #[must_use]
    pub fn with_radius_range(mut self, min: f32, max: f32) -> Self {
        self.radius_range = if min.is_finite() && max.is_finite() {
            if min <= max {
                (min.max(0.5), max.max(0.5))
            } else {
                (max.max(0.5), min.max(0.5))
            }
        } else {
            (3.0, 14.0)
        };
        self
    }

    /// Returns this area series filled down to `baseline` in data coordinates
    /// (default `0.0`); a non-finite baseline falls back to `0.0`. A baseline
    /// outside the view fills to the nearest area edge. Ignored by other
    /// kinds.
    #[must_use]
    pub fn with_baseline(mut self, baseline: f64) -> Self {
        self.baseline = if baseline.is_finite() { baseline } else { 0.0 };
        self
    }

    /// Returns this area series with the fill's alpha factor, clamped to
    /// `0.0..=1.0` (default 0.25): the fill paints the series color at
    /// `alpha * factor`. A non-finite factor falls back to 0.25. Ignored by
    /// other kinds.
    #[must_use]
    pub fn with_fill_alpha(mut self, factor: f32) -> Self {
        self.fill_alpha = if factor.is_finite() {
            factor.clamp(0.0, 1.0)
        } else {
            0.25
        };
        self
    }

    /// Returns the legend label, when set.
    #[must_use]
    pub fn label(&self) -> Option<&str> {
        self.label.as_deref()
    }

    /// Returns the explicit curve color, when set.
    #[must_use]
    pub const fn color(&self) -> Option<Color> {
        self.color
    }

    /// Returns the line width in logical pixels.
    #[must_use]
    pub const fn line_width(&self) -> f32 {
        self.width
    }
}

/// Series data shared between a [`Plot`] and its [`PlotHandle`].
struct SeriesData {
    series: Vec<PlotSeries>,
    revision: u64,
}

/// A UI-thread handle for replacing the curves of a retained [`Plot`].
///
/// The widget owns its data, so applications that stream samples or swap
/// functions write through this handle and then call
/// `UiRuntime::invalidate_layout` once per batch, exactly like
/// [`crate::VirtualListHandle`]:
///
/// ```rust,ignore
/// plot_handle.set_series(vec![PlotSeries::points(samples)]);
/// runtime.invalidate_layout();
/// ```
#[derive(Clone)]
pub struct PlotHandle {
    data: Rc<RefCell<SeriesData>>,
}

impl PlotHandle {
    /// Replaces every series on the plot.
    pub fn set_series(&self, series: Vec<PlotSeries>) {
        let mut data = self.data.borrow_mut();
        data.series = series;
        data.revision += 1;
    }

    /// Appends one series to the plot.
    pub fn add_series(&self, series: PlotSeries) {
        let mut data = self.data.borrow_mut();
        data.series.push(series);
        data.revision += 1;
    }

    /// Removes every series from the plot.
    pub fn clear(&self) {
        let mut data = self.data.borrow_mut();
        data.series.clear();
        data.revision += 1;
    }
}

/// An interactive XY plot with axes, grid, and anchored pan/zoom.
///
/// The plot draws [`PlotSeries`] curves — sampled points or live functions,
/// rendered as lines, scatter markers, filled areas, or size-scaled bubbles —
/// inside a [`PlotView`] window. Drag to pan, wheel to zoom around the
/// pointer (Shift zooms x only, Control zooms y only), arrows pan, `+`/`-`
/// zoom, and `Home` or `0` restores the home view. Hovering shows a crosshair
/// and emits [`Self::cursor_moved`] with data coordinates so the application
/// can present a readout in its own text.
///
/// The view is a normalized [`Property`]: bind application state with
/// `runtime.bind_layout(&plot.view(), &state.view)` — tick labels and sampled
/// curves are prepared during layout, so view writes must wake layout, not
/// just paint. [`Self::view_changed`] fires only on user interaction.
pub struct Plot {
    data: Rc<RefCell<SeriesData>>,
    view: Property<PlotView>,
    home: PlotView,
    grid: bool,
    crosshair: bool,
    x_label: Option<String>,
    y_label: Option<String>,
    label: Option<String>,
    view_changed: Signal<PlotView>,
    cursor_moved: Signal<Option<(f64, f64)>>,
    dragging: Option<PointerId>,
    drag_origin: Point,
    drag_view: PlotView,
    cursor: Option<Point>,
    focused: bool,
    size: Size,
    area: Rect,
    prepared: Vec<Vec<Point>>,
    prepared_colors: Vec<Color>,
    prepared_radii: Vec<Vec<f32>>,
    prepared_key: Option<(u64, PlotView, Size)>,
    x_ticks: Vec<(f64, TextLayout)>,
    y_ticks: Vec<(f64, TextLayout)>,
    tick_cache: BTreeMap<u64, TextLayout>,
    legend: Vec<(Color, TextLayout)>,
    x_title: Option<TextLayout>,
    y_title: Option<TextLayout>,
}

impl Plot {
    /// Creates an empty plot over the default `-1..1` view on both axes.
    #[must_use]
    pub fn new() -> Self {
        Self {
            data: Rc::new(RefCell::new(SeriesData {
                series: Vec::new(),
                revision: 0,
            })),
            view: Property::normalized(PlotView::default(), normalize_view),
            home: PlotView::default(),
            grid: true,
            crosshair: true,
            x_label: None,
            y_label: None,
            label: None,
            view_changed: Signal::new(),
            cursor_moved: Signal::new(),
            dragging: None,
            drag_origin: Point::ZERO,
            drag_view: PlotView::default(),
            cursor: None,
            focused: false,
            size: Size::ZERO,
            area: Rect::new(Point::ZERO, Size::ZERO),
            prepared: Vec::new(),
            prepared_colors: Vec::new(),
            prepared_radii: Vec::new(),
            prepared_key: None,
            x_ticks: Vec::new(),
            y_ticks: Vec::new(),
            tick_cache: BTreeMap::new(),
            legend: Vec::new(),
            x_title: None,
            y_title: None,
        }
    }

    /// Returns this plot with one series appended.
    #[must_use]
    pub fn with_series(self, series: PlotSeries) -> Self {
        self.data.borrow_mut().series.push(series);
        self
    }

    /// Returns this plot with an explicit initial view, also used as the
    /// home view restored by `Home` and [`Self::reset_view`].
    #[must_use]
    pub fn with_view(mut self, view: PlotView) -> Self {
        self.view.set(view);
        self.home = self.view.get();
        self
    }

    /// Returns this plot with the background grid enabled or disabled.
    #[must_use]
    pub const fn with_grid(mut self, enabled: bool) -> Self {
        self.grid = enabled;
        self
    }

    /// Returns this plot with the hover crosshair enabled or disabled.
    #[must_use]
    pub const fn with_crosshair(mut self, enabled: bool) -> Self {
        self.crosshair = enabled;
        self
    }

    /// Returns this plot with a title painted below the x axis.
    #[must_use]
    pub fn with_x_label(mut self, label: impl Into<String>) -> Self {
        self.x_label = Some(label.into());
        self
    }

    /// Returns this plot with a title painted beside the y axis.
    #[must_use]
    pub fn with_y_label(mut self, label: impl Into<String>) -> Self {
        self.y_label = Some(label.into());
        self
    }

    /// Returns this plot with an accessible name.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns the view property shared with this plot.
    ///
    /// Every write is normalized, including `UiRuntime::bind` copies. Bind
    /// with `runtime.bind_layout(&plot.view(), &state.view)` and read the
    /// window with `plot.view().get()`. The property's `changed` signal fires
    /// on every write; [`Self::view_changed`] fires only on user interaction.
    pub fn view(&self) -> Property<PlotView> {
        self.view.clone()
    }

    /// Returns a signal emitted when the user pans, zooms, or resets.
    #[must_use]
    pub fn view_changed(&self) -> Signal<PlotView> {
        self.view_changed.clone()
    }

    /// Returns a signal emitted as the hover crosshair moves, in data
    /// coordinates, or `None` when the pointer leaves the plot area.
    #[must_use]
    pub fn cursor_moved(&self) -> Signal<Option<(f64, f64)>> {
        self.cursor_moved.clone()
    }

    /// Returns a handle for replacing series on the retained widget.
    #[must_use]
    pub fn handle(&self) -> PlotHandle {
        PlotHandle {
            data: Rc::clone(&self.data),
        }
    }

    /// Replaces every series without emitting user signals.
    ///
    /// Invalidate layout afterwards when the widget is retained by a runtime.
    pub fn set_series(&mut self, series: Vec<PlotSeries>) {
        self.handle().set_series(series);
    }

    /// Sets the visible window without emitting [`Self::view_changed`].
    ///
    /// Emits `view().changed()` when the normalized view differs. Invalidate
    /// layout afterwards when the widget is retained by a runtime.
    pub fn set_view(&mut self, view: PlotView) {
        self.view.set(view);
    }

    /// Restores the home view without emitting [`Self::view_changed`].
    pub fn reset_view(&mut self) {
        self.view.set(self.home);
    }

    /// Fits the view to the finite points of every point series, with a 5%
    /// margin, and adopts the result as the new home view.
    ///
    /// Function series carry no samples to fit; when no point series has
    /// finite data the view is left unchanged.
    pub fn fit_to_data(&mut self) {
        let data = self.data.borrow();
        let mut bounds: Option<(f64, f64, f64, f64)> = None;
        for series in &data.series {
            if let SeriesSource::Points(points) = &series.source {
                for &(x, y) in points {
                    if !x.is_finite() || !y.is_finite() {
                        continue;
                    }
                    bounds = Some(match bounds {
                        Some((x0, x1, y0, y1)) => (x0.min(x), x1.max(x), y0.min(y), y1.max(y)),
                        None => (x, x, y, y),
                    });
                }
            }
        }
        let Some((x0, x1, y0, y1)) = bounds else {
            return;
        };
        let pad_x = ((x1 - x0) * 0.05).max(0.5);
        let pad_y = ((y1 - y0) * 0.05).max(0.5);
        let view = PlotView::new(x0 - pad_x, x1 + pad_x, y0 - pad_y, y1 + pad_y);
        self.home = view;
        self.view.set(view);
    }

    /// Returns the current hover position in data coordinates, when the
    /// pointer is inside the plot area.
    #[must_use]
    pub fn cursor(&self) -> Option<(f64, f64)> {
        self.cursor.map(|point| self.to_data(point))
    }

    fn to_data(&self, local: Point) -> (f64, f64) {
        let view = self.view.get();
        let width = f64::from(self.area.size.width()).max(1.0);
        let height = f64::from(self.area.size.height()).max(1.0);
        (
            view.x_min + f64::from(local.x) / width * view.x_span(),
            view.y_min + (height - f64::from(local.y)) / height * view.y_span(),
        )
    }

    fn apply_view(&mut self, view: PlotView, context: &mut EventContext<'_>) {
        if self.view.set(view) {
            context.request_layout();
            self.view_changed.emit(&self.view.get());
        }
    }

    fn zoom_at(
        &mut self,
        growth: f32,
        anchor: Point,
        axes: (bool, bool),
        context: &mut EventContext<'_>,
    ) {
        let view = self.view.get();
        let width = f64::from(self.area.size.width()).max(1.0);
        let height = f64::from(self.area.size.height()).max(1.0);
        let anchor_x = view.x_min + f64::from(anchor.x) / width * view.x_span();
        let anchor_y = view.y_min + (height - f64::from(anchor.y)) / height * view.y_span();
        let factor = 1.0 / f64::from(growth.max(f32::MIN_POSITIVE));
        let (x_min, x_max) = if axes.0 {
            zoom_span(view.x_min, view.x_max, anchor_x, factor)
        } else {
            (view.x_min, view.x_max)
        };
        let (y_min, y_max) = if axes.1 {
            zoom_span(view.y_min, view.y_max, anchor_y, factor)
        } else {
            (view.y_min, view.y_max)
        };
        self.apply_view(
            PlotView {
                x_min,
                x_max,
                y_min,
                y_max,
            },
            context,
        );
    }

    fn update_cursor(&mut self, position: Option<Point>, context: &mut EventContext<'_>) {
        let local = position.filter(|point| {
            self.area.size.width() > 0.0
                && self.area.size.height() > 0.0
                && point.x >= self.area.origin.x
                && point.y >= self.area.origin.y
                && point.x <= self.area.origin.x + self.area.size.width()
                && point.y <= self.area.origin.y + self.area.size.height()
        });
        let inside = local
            .map(|point| Point::new(point.x - self.area.origin.x, point.y - self.area.origin.y));
        if inside != self.cursor {
            self.cursor = inside;
            context.request_redraw();
            self.cursor_moved.emit(&self.cursor());
        }
    }

    /// Shapes one tick label, reusing a cached layout for a repeated value.
    fn tick_layout(
        &mut self,
        environment: &UiEnvironment,
        style: &TextStyle,
        value: f64,
        step: f64,
    ) -> TextLayout {
        let key = value.to_bits() ^ step.to_bits().rotate_left(32);
        if let Some(layout) = self.tick_cache.get(&key) {
            return layout.clone();
        }
        let layout = environment
            .text_shaper()
            .layout(&format_tick(value, step), style, None);
        if self.tick_cache.len() >= TICK_CACHE_CAP {
            self.tick_cache.clear();
        }
        self.tick_cache.insert(key, layout.clone());
        layout
    }

    fn relayout(&mut self, environment: &UiEnvironment, style: &DssStyle) {
        let theme = environment.theme();
        let font = environment.font_for(style);
        let muted = TextStyle::new_with_font(
            font.clone(),
            style
                .foreground_or(theme.foreground())
                .with_alpha(theme.muted_foreground().alpha),
        );
        let title_style = TextStyle::new_with_font(font, style.foreground_or(theme.foreground()));
        let view = self.view.get();

        let width_hint = if self.size.width() > 0.0 {
            self.size.width()
        } else {
            DEFAULT_WIDTH
        };
        let height_hint = if self.size.height() > 0.0 {
            self.size.height()
        } else {
            DEFAULT_HEIGHT
        };
        let x_target = usize_from_f32(width_hint / TICK_SPACING_X).clamp(2, MAX_TICKS);
        let y_target = usize_from_f32(height_hint / TICK_SPACING_Y).clamp(2, MAX_TICKS);
        let x_ticks = nice_ticks(view.x_min, view.x_max, x_target);
        let y_ticks = nice_ticks(view.y_min, view.y_max, y_target);
        let x_step = tick_step(&x_ticks, view.x_span());
        let y_step = tick_step(&y_ticks, view.y_span());
        self.x_ticks = x_ticks
            .iter()
            .map(|&value| (value, self.tick_layout(environment, &muted, value, x_step)))
            .collect();
        self.y_ticks = y_ticks
            .iter()
            .map(|&value| (value, self.tick_layout(environment, &muted, value, y_step)))
            .collect();

        self.x_title = self
            .x_label
            .as_deref()
            .map(|label| environment.text_shaper().layout(label, &title_style, None));
        self.y_title = self
            .y_label
            .as_deref()
            .map(|label| environment.text_shaper().layout(label, &title_style, None));

        let data = self.data.borrow();
        self.legend = data
            .series
            .iter()
            .enumerate()
            .filter_map(|(index, series)| {
                series.label().map(|label| {
                    (
                        series
                            .color
                            .unwrap_or_else(|| default_series_color(theme.accent(), index)),
                        environment.text_shaper().layout(label, &title_style, None),
                    )
                })
            })
            .collect();
        self.prepared_colors = data
            .series
            .iter()
            .enumerate()
            .map(|(index, series)| {
                series
                    .color
                    .unwrap_or_else(|| default_series_color(theme.accent(), index))
            })
            .collect();
    }

    fn prepare(&mut self) {
        let revision = self.data.borrow().revision;
        let view = self.view.get();
        let key = (revision, view, self.area.size);
        if self.prepared_key == Some(key) {
            return;
        }
        let data = self.data.borrow();
        let extent = self.area.size;
        let mut prepared = Vec::with_capacity(data.series.len());
        let mut radii = Vec::with_capacity(data.series.len());
        for series in &data.series {
            let (points, bubble_radii) = match (series.kind, &series.source) {
                (SeriesKind::Line, SeriesSource::Points(points)) => {
                    (prepare_points(points, extent, view), Vec::new())
                }
                (SeriesKind::Scatter, SeriesSource::Points(points)) => {
                    (prepare_all_points(points, extent, view), Vec::new())
                }
                (SeriesKind::Area, SeriesSource::Points(points)) => {
                    (prepare_area_points(points, extent, view), Vec::new())
                }
                (SeriesKind::Bubble, SeriesSource::Bubbles(triples)) => {
                    prepare_bubbles(triples, extent, view, series.radius_range)
                }
                (_, SeriesSource::Function(f)) => {
                    (prepare_function(f.as_ref(), extent, view), Vec::new())
                }
                _ => (Vec::new(), Vec::new()),
            };
            prepared.push(points);
            radii.push(bubble_radii);
        }
        self.prepared = prepared;
        self.prepared_radii = radii;
        self.prepared_key = Some(key);
    }
}

impl Default for Plot {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for Plot {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.view);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("plot")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        self.relayout(context.environment(), &style);
        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width()
        } else {
            DEFAULT_WIDTH
        };
        let height = if max.height().is_finite() {
            max.height()
        } else {
            DEFAULT_HEIGHT
        };
        self.size = constraints.constrain(size(width, height));

        let mut left = self
            .y_ticks
            .iter()
            .map(|(_, layout)| layout.size().width())
            .fold(0.0_f32, f32::max)
            + 10.0;
        if let Some(title) = &self.y_title {
            left += title.size().height() + 6.0;
        }
        let mut bottom = self
            .x_ticks
            .iter()
            .map(|(_, layout)| layout.size().height())
            .fold(0.0_f32, f32::max)
            + 8.0;
        if let Some(title) = &self.x_title {
            bottom += title.size().height() + 4.0;
        }
        let top = if self.legend.is_empty() {
            8.0
        } else {
            self.legend
                .iter()
                .map(|(_, layout)| layout.size().height())
                .fold(0.0_f32, f32::max)
                + 10.0
        };
        let right = self.x_ticks.last().map_or(12.0, |(_, layout)| {
            (layout.size().width() / 2.0 + 4.0).max(12.0)
        });
        let area_width = (self.size.width() - left - right).max(0.0);
        let area_height = (self.size.height() - top - bottom).max(0.0);
        self.area = Rect::new(Point::new(left, top), size(area_width, area_height));
        self.prepare();
        LayoutResult::new(self.size)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.paint_styled(context, environment, bounds, &DssStyle::default());
    }

    #[allow(clippy::too_many_lines)]
    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        let theme = environment.theme();
        let radius = style.corner_radius_or(theme.corner_radius());
        let bg = style.background_or(theme.surface());
        if !crate::glass::try_paint_glass_panel(context, bounds, radius, bg, theme) {
            context.fill_rounded_rect(bounds, radius, bg);
        }
        context.stroke_rounded_rect(
            bounds,
            crate::glass::glass_corners(radius, theme),
            1.0,
            style.border.map_or(theme.border(), |border| border.color),
        );
        let area = Rect::new(
            Point::new(
                bounds.origin.x + self.area.origin.x,
                bounds.origin.y + self.area.origin.y,
            ),
            self.area.size,
        );
        if area.is_empty() {
            return;
        }
        let view = self.view.get();
        let foreground = style.foreground_or(theme.foreground());
        let grid_color = theme.border();
        let axis_color = foreground.with_alpha(foreground.alpha * 0.45);

        context.with_clip(area, |context| {
            if self.grid {
                for &(value, _) in &self.x_ticks {
                    let x = map_x(value, view, area);
                    context.fill_rect(
                        Rect::new(Point::new(x, area.origin.y), size(1.0, area.size.height())),
                        grid_color,
                    );
                }
                for &(value, _) in &self.y_ticks {
                    let y = map_y(value, view, area);
                    context.fill_rect(
                        Rect::new(Point::new(area.origin.x, y), size(area.size.width(), 1.0)),
                        grid_color,
                    );
                }
            }
            if view.x_min <= 0.0 && view.x_max >= 0.0 {
                let x = map_x(0.0, view, area);
                context.fill_rect(
                    Rect::new(Point::new(x, area.origin.y), size(1.0, area.size.height())),
                    axis_color,
                );
            }
            if view.y_min <= 0.0 && view.y_max >= 0.0 {
                let y = map_y(0.0, view, area);
                context.fill_rect(
                    Rect::new(Point::new(area.origin.x, y), size(area.size.width(), 1.0)),
                    axis_color,
                );
            }
            let data = self.data.borrow();
            context.with_transform(Affine::translate(area.origin.x, area.origin.y), |context| {
                for (index, points) in self.prepared.iter().enumerate() {
                    let color = self
                        .prepared_colors
                        .get(index)
                        .copied()
                        .unwrap_or_else(|| theme.accent());
                    let series = data.series.get(index);
                    let width = series.map_or(2.0, PlotSeries::line_width);
                    match series.map_or(SeriesKind::Line, |series| series.kind) {
                        SeriesKind::Line => paint_polyline(context, points, width, color),
                        SeriesKind::Scatter => {
                            let radius = series.map_or(3.0, |series| series.radius);
                            for &point in points {
                                paint_dot(context, point, radius, color);
                            }
                        }
                        SeriesKind::Area => {
                            let baseline = series.map_or(0.0, |series| series.baseline);
                            let factor = series.map_or(0.25, |series| series.fill_alpha);
                            let base = (map_y(baseline, view, area) - area.origin.y)
                                .clamp(0.0, area.size.height());
                            let fill = color.with_alpha(color.alpha * factor);
                            for &point in points {
                                if !point.y.is_finite() {
                                    continue;
                                }
                                let height = (point.y - base).abs();
                                if height > 0.0 {
                                    context.fill_rect(
                                        Rect::new(
                                            Point::new(point.x, point.y.min(base)),
                                            size(1.0, height),
                                        ),
                                        fill,
                                    );
                                }
                            }
                            paint_polyline(context, points, width, color);
                        }
                        SeriesKind::Bubble => {
                            let radii = self
                                .prepared_radii
                                .get(index)
                                .map_or(&[][..], Vec::as_slice);
                            let fill = color.with_alpha(color.alpha * 0.55);
                            for (&point, &radius) in points.iter().zip(radii) {
                                if radius <= 0.0 {
                                    continue;
                                }
                                paint_dot(context, point, radius, fill);
                                if point.x.is_finite() && point.y.is_finite() {
                                    context.stroke_rounded_rect(
                                        Rect::new(
                                            Point::new(point.x - radius, point.y - radius),
                                            size(radius * 2.0, radius * 2.0),
                                        ),
                                        radius,
                                        1.0,
                                        color,
                                    );
                                }
                            }
                        }
                    }
                }
            });
            if self.crosshair
                && let Some(cursor) = self.cursor
            {
                let color = foreground.with_alpha(foreground.alpha * 0.35);
                let x = area.origin.x + cursor.x;
                let y = area.origin.y + cursor.y;
                context.fill_rect(
                    Rect::new(Point::new(x, area.origin.y), size(1.0, area.size.height())),
                    color,
                );
                context.fill_rect(
                    Rect::new(Point::new(area.origin.x, y), size(area.size.width(), 1.0)),
                    color,
                );
            }
        });

        for &(value, ref layout) in &self.y_ticks {
            let y = map_y(value, view, area);
            context.draw_text(
                layout.clone(),
                Point::new(
                    area.origin.x - 6.0 - layout.size().width(),
                    y - layout.size().height() / 2.0,
                ),
            );
        }
        for &(value, ref layout) in &self.x_ticks {
            let x = map_x(value, view, area);
            context.draw_text(
                layout.clone(),
                Point::new(
                    x - layout.size().width() / 2.0,
                    area.origin.y + area.size.height() + 4.0,
                ),
            );
        }
        if !self.legend.is_empty() {
            let legend_right = bounds.right() - 4.0;
            let legend_clip = Rect::new(
                Point::new(area.origin.x, bounds.origin.y),
                size(
                    (legend_right - area.origin.x).max(0.0),
                    (area.origin.y - bounds.origin.y).max(0.0),
                ),
            );
            context.with_clip(legend_clip, |context| {
                let mut legend_x = area.origin.x;
                let legend_y = bounds.origin.y + 4.0;
                for (color, layout) in &self.legend {
                    if legend_x >= legend_right {
                        break;
                    }
                    context.fill_rounded_rect(
                        Rect::new(
                            Point::new(legend_x, legend_y + layout.size().height() / 2.0 - 1.5),
                            size(12.0, 3.0),
                        ),
                        1.5,
                        *color,
                    );
                    context.draw_text(layout.clone(), Point::new(legend_x + 16.0, legend_y));
                    legend_x += 16.0 + layout.size().width() + 16.0;
                }
            });
        }
        if let Some(title) = &self.x_title {
            context.draw_text(
                title.clone(),
                Point::new(
                    area.origin.x + (area.size.width() - title.size().width()) / 2.0,
                    bounds.origin.y + self.size.height() - title.size().height() - 2.0,
                ),
            );
        }
        if let Some(title) = &self.y_title {
            let transform = Affine::rotate(-std::f32::consts::FRAC_PI_2).then(Affine::translate(
                bounds.origin.x + 2.0,
                area.origin.y + f32::midpoint(area.size.height(), title.size().width()),
            ));
            context.with_transform(transform, |context| {
                context.draw_text(title.clone(), Point::ZERO);
            });
        }
        if self.focused {
            context.stroke_rounded_rect(
                bounds,
                radius,
                1.5,
                style.accent_or(theme.accent()).with_alpha(0.7),
            );
        }
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                self.dragging = Some(pointer.pointer_id);
                self.drag_origin = pointer.position;
                self.drag_view = self.view.get();
                context.capture_pointer(pointer.pointer_id);
                context.request_focus();
                EventStatus::Handled
            }
            InputEvent::PointerMove(pointer) => {
                if self.dragging == Some(pointer.pointer_id) {
                    let width = f64::from(self.area.size.width()).max(1.0);
                    let height = f64::from(self.area.size.height()).max(1.0);
                    let dx = -f64::from(pointer.position.x - self.drag_origin.x) / width
                        * self.drag_view.x_span();
                    let dy = f64::from(pointer.position.y - self.drag_origin.y) / height
                        * self.drag_view.y_span();
                    self.apply_view(self.drag_view.shifted(dx, dy), context);
                } else {
                    self.update_cursor(Some(pointer.position), context);
                }
                EventStatus::Handled
            }
            InputEvent::PointerEnter(pointer) => {
                self.update_cursor(Some(pointer.position), context);
                EventStatus::Handled
            }
            InputEvent::PointerLeave(_) => {
                self.update_cursor(None, context);
                EventStatus::Handled
            }
            InputEvent::PointerUp(pointer) | InputEvent::PointerCancel(pointer)
                if self.dragging == Some(pointer.pointer_id) =>
            {
                self.dragging = None;
                context.release_pointer(pointer.pointer_id);
                EventStatus::Handled
            }
            InputEvent::Wheel(wheel) => {
                let delta = match wheel.delta {
                    WheelDelta::Pixels(delta) => delta.y,
                    WheelDelta::Lines(delta) => delta.y * WHEEL_LINE_PIXELS,
                };
                if delta.abs() <= f32::EPSILON || self.area.is_empty() {
                    return EventStatus::Ignored;
                }
                let growth = (-delta * 0.0015).exp();
                let anchor = Point::new(
                    (wheel.position.x - self.area.origin.x).clamp(0.0, self.area.size.width()),
                    (wheel.position.y - self.area.origin.y).clamp(0.0, self.area.size.height()),
                );
                let axes = if wheel.modifiers.contains(Modifiers::SHIFT) {
                    (true, false)
                } else if wheel.modifiers.contains(Modifiers::CONTROL) {
                    (false, true)
                } else {
                    (true, true)
                };
                self.zoom_at(growth, anchor, axes, context);
                // Consumed the wheel for zoom; do not also scroll an ancestor.
                context.stop_propagation();
                EventStatus::Handled
            }
            InputEvent::KeyDown(key) => self.handle_key(key, context),
            InputEvent::FocusChanged(focus) => {
                self.focused = focus.focused == Some(context.current_target());
                context.request_redraw();
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn accessibility(&self) -> Accessibility {
        let view = self.view.get();
        let accessibility = Accessibility::new(AccessibilityRole::Image)
            .with_value(format!(
                "x {}..{}, y {}..{}",
                format_tick(view.x_min, view.x_span() / 10.0),
                format_tick(view.x_max, view.x_span() / 10.0),
                format_tick(view.y_min, view.y_span() / 10.0),
                format_tick(view.y_max, view.y_span() / 10.0),
            ))
            .with_states(AccessibilityState::FOCUSABLE);
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility,
        }
    }
}

impl Plot {
    fn handle_key(
        &mut self,
        key: &drawen_core::KeyEvent,
        context: &mut EventContext<'_>,
    ) -> EventStatus {
        let view = self.view.get();
        let center = Point::new(self.area.size.width() / 2.0, self.area.size.height() / 2.0);
        match &key.key {
            Key::Character(text) => match text.as_str() {
                "+" | "=" => {
                    self.zoom_at(ZOOM_STEP, center, (true, true), context);
                    EventStatus::Handled
                }
                "-" | "_" => {
                    self.zoom_at(1.0 / ZOOM_STEP, center, (true, true), context);
                    EventStatus::Handled
                }
                "0" => {
                    self.apply_view(self.home, context);
                    EventStatus::Handled
                }
                _ => EventStatus::Ignored,
            },
            Key::Named(named) => match named {
                NamedKey::ArrowLeft => {
                    self.apply_view(
                        view.shifted(-view.x_span() * KEY_PAN_FRACTION, 0.0),
                        context,
                    );
                    EventStatus::Handled
                }
                NamedKey::ArrowRight => {
                    self.apply_view(view.shifted(view.x_span() * KEY_PAN_FRACTION, 0.0), context);
                    EventStatus::Handled
                }
                NamedKey::ArrowUp => {
                    self.apply_view(view.shifted(0.0, view.y_span() * KEY_PAN_FRACTION), context);
                    EventStatus::Handled
                }
                NamedKey::ArrowDown => {
                    self.apply_view(
                        view.shifted(0.0, -view.y_span() * KEY_PAN_FRACTION),
                        context,
                    );
                    EventStatus::Handled
                }
                NamedKey::Home => {
                    self.apply_view(self.home, context);
                    EventStatus::Handled
                }
                _ => EventStatus::Ignored,
            },
            Key::Unidentified => EventStatus::Ignored,
        }
    }
}

/// Zooms one axis around `anchor`, clamping the resulting span.
fn zoom_span(min: f64, max: f64, anchor: f64, factor: f64) -> (f64, f64) {
    let span = ((max - min) * factor).clamp(MIN_SPAN, MAX_SPAN);
    let t = ((anchor - min) / (max - min)).clamp(0.0, 1.0);
    let new_min = anchor - t * span;
    (new_min, new_min + span)
}

/// Returns evenly spaced "nice" tick values (1, 2, or 5 times a power of ten)
/// covering `min..max`, aiming for `target` ticks.
#[allow(clippy::cast_precision_loss)]
pub(crate) fn nice_ticks(min: f64, max: f64, target: usize) -> Vec<f64> {
    if !min.is_finite() || !max.is_finite() || max <= min || target == 0 {
        return Vec::new();
    }
    let raw = (max - min) / target as f64;
    let magnitude = 10.0_f64.powf(raw.log10().floor());
    let normalized = raw / magnitude;
    let step = magnitude
        * if normalized < 1.5 {
            1.0
        } else if normalized < 3.0 {
            2.0
        } else if normalized < 7.0 {
            5.0
        } else {
            10.0
        };
    let first = (min / step).ceil() * step;
    let mut ticks = Vec::new();
    let mut value = first;
    while value <= max + step * 1e-6 && ticks.len() < MAX_TICKS * 4 {
        ticks.push(value);
        value += step;
    }
    ticks
}

/// Returns the spacing between adjacent ticks, or `span` when there are none.
pub(crate) fn tick_step(ticks: &[f64], span: f64) -> f64 {
    if ticks.len() >= 2 {
        ticks[1] - ticks[0]
    } else {
        span
    }
}

/// Formats a tick value with just enough decimals for `step`, switching to
/// scientific notation for very large or very small magnitudes.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn format_tick(value: f64, step: f64) -> String {
    let magnitude = value.abs();
    if value != 0.0 && (magnitude >= 1e6 || magnitude < 1e-4) {
        return format!("{value:.2e}");
    }
    let decimals = if step >= 1.0 || step <= 0.0 {
        0
    } else {
        usize::try_from((-step.log10().floor()) as i32)
            .unwrap_or(0)
            .min(12)
    };
    let formatted = format!("{value:.decimals$}");
    // Avoid a negative zero label.
    if formatted.starts_with('-') && formatted[1..].chars().all(|c| c == '0' || c == '.') {
        formatted[1..].to_string()
    } else {
        formatted
    }
}

/// Maps a data x value to a pixel x inside `area`.
#[allow(clippy::cast_possible_truncation)]
fn map_x(value: f64, view: PlotView, area: Rect) -> f32 {
    area.origin.x + ((value - view.x_min) / view.x_span() * f64::from(area.size.width())) as f32
}

/// Maps a data y value to a pixel y inside `area` (y grows downward).
#[allow(clippy::cast_possible_truncation)]
fn map_y(value: f64, view: PlotView, area: Rect) -> f32 {
    area.origin.y + area.size.height()
        - ((value - view.y_min) / view.y_span() * f64::from(area.size.height())) as f32
}

/// Maps a data point into local plot-area pixels, clamping extreme values.
#[allow(clippy::cast_possible_truncation)]
fn map_local(x: f64, y: f64, view: PlotView, extent: Size) -> Point {
    let px = (x - view.x_min) / view.x_span() * f64::from(extent.width());
    let py =
        f64::from(extent.height()) - (y - view.y_min) / view.y_span() * f64::from(extent.height());
    Point::new(
        (px as f32).clamp(-PIXEL_CLAMP, PIXEL_CLAMP),
        (py as f32).clamp(-PIXEL_CLAMP, PIXEL_CLAMP),
    )
}

/// Decimates a point series into local plot-area pixels.
///
/// Small series map every finite point; large series keep the minimum and
/// maximum y per pixel column so spikes survive. Non-finite points become
/// NaN sentinels that break the polyline.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn prepare_points(points: &[(f64, f64)], extent: Size, view: PlotView) -> Vec<Point> {
    let columns = (extent.width() as usize).max(1);
    if points.len() <= columns.saturating_mul(2).saturating_add(16) {
        return points
            .iter()
            .map(|&(x, y)| {
                if x.is_finite() && y.is_finite() {
                    map_local(x, y, view, extent)
                } else {
                    Point::new(f32::NAN, f32::NAN)
                }
            })
            .collect();
    }
    let mut buckets: BTreeMap<i64, (f32, f32)> = BTreeMap::new();
    let mut result = Vec::new();
    let mut last_column: Option<i64> = None;
    for &(x, y) in points {
        if !x.is_finite() || !y.is_finite() {
            flush_buckets(&mut buckets, &mut result);
            last_column = None;
            result.push(Point::new(f32::NAN, f32::NAN));
            continue;
        }
        let local = map_local(x, y, view, extent);
        let column = i64::from(local.x.floor() as i32);
        if last_column.is_some_and(|last| column < last) {
            // Input is not x-sorted; fall back to the un-decimated path.
            return points
                .iter()
                .map(|&(x, y)| {
                    if x.is_finite() && y.is_finite() {
                        map_local(x, y, view, extent)
                    } else {
                        Point::new(f32::NAN, f32::NAN)
                    }
                })
                .collect();
        }
        last_column = Some(column);
        buckets
            .entry(column)
            .and_modify(|(min, max)| {
                *min = min.min(local.y);
                *max = max.max(local.y);
            })
            .or_insert((local.y, local.y));
        if buckets.len() > columns.saturating_mul(4).saturating_add(64) {
            flush_buckets(&mut buckets, &mut result);
        }
    }
    flush_buckets(&mut buckets, &mut result);
    result
}

#[allow(clippy::cast_precision_loss)]
fn flush_buckets(buckets: &mut BTreeMap<i64, (f32, f32)>, result: &mut Vec<Point>) {
    for (column, (min, max)) in buckets.iter() {
        let x = *column as f32 + 0.5;
        result.push(Point::new(x, *min));
        if max > min {
            result.push(Point::new(x, *max));
        }
    }
    buckets.clear();
}

/// Samples a function once per pixel column across the visible x window.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn prepare_function(f: &dyn Fn(f64) -> f64, extent: Size, view: PlotView) -> Vec<Point> {
    let columns = (extent.width() as usize).max(1);
    (0..=columns)
        .map(|column| {
            let t = column as f64 / columns as f64;
            let x = view.x_min + t * view.x_span();
            let y = f(x);
            if y.is_finite() {
                map_local(x, y, view, extent)
            } else {
                Point::new(f32::NAN, f32::NAN)
            }
        })
        .collect()
}

/// Maps every point without decimation, for scatter markers. Non-finite
/// points become NaN sentinels that paint nothing.
fn prepare_all_points(points: &[(f64, f64)], extent: Size, view: PlotView) -> Vec<Point> {
    points
        .iter()
        .map(|&(x, y)| {
            if x.is_finite() && y.is_finite() {
                map_local(x, y, view, extent)
            } else {
                Point::new(f32::NAN, f32::NAN)
            }
        })
        .collect()
}

/// Samples an area curve once per pixel column, interpolating between the
/// mapped points. Each column keeps the last segment that covers it, so the
/// fill never double-blends; non-finite points leave NaN gaps.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn prepare_area_points(points: &[(f64, f64)], extent: Size, view: PlotView) -> Vec<Point> {
    let columns = (extent.width() as usize).max(1);
    let mut ys = vec![f32::NAN; columns + 1];
    let mut previous: Option<Point> = None;
    for &(x, y) in points {
        if !x.is_finite() || !y.is_finite() {
            previous = None;
            continue;
        }
        let local = map_local(x, y, view, extent);
        let column = (local.x.round().max(0.0) as usize).min(columns);
        ys[column] = local.y;
        if let Some(a) = previous {
            let (lo, hi) = if a.x <= local.x {
                (a, local)
            } else {
                (local, a)
            };
            let start = (lo.x.floor().max(0.0) as usize).min(columns);
            let end = (hi.x.ceil().max(0.0) as usize).min(columns);
            let span = hi.x - lo.x;
            for (column, slot) in ys.iter_mut().enumerate().take(end + 1).skip(start) {
                let t = if span <= f32::EPSILON {
                    1.0
                } else {
                    ((column as f32 - lo.x) / span).clamp(0.0, 1.0)
                };
                *slot = lo.y + (hi.y - lo.y) * t;
            }
        }
        previous = Some(local);
    }
    ys.into_iter()
        .enumerate()
        .map(|(column, y)| Point::new(column as f32, y))
        .collect()
}

/// Maps bubble centers and scales each radius between `range` endpoints by
/// the square root of the weight's normalized position, so bubble area tracks
/// the value. A flat weight range paints every bubble at the maximum radius;
/// non-finite weights get radius zero and paint nothing.
#[allow(clippy::cast_possible_truncation)]
fn prepare_bubbles(
    triples: &[(f64, f64, f64)],
    extent: Size,
    view: PlotView,
    range: (f32, f32),
) -> (Vec<Point>, Vec<f32>) {
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for &(_, _, weight) in triples {
        if weight.is_finite() {
            lo = lo.min(weight);
            hi = hi.max(weight);
        }
    }
    let points = triples
        .iter()
        .map(|&(x, y, weight)| {
            if x.is_finite() && y.is_finite() && weight.is_finite() {
                map_local(x, y, view, extent)
            } else {
                Point::new(f32::NAN, f32::NAN)
            }
        })
        .collect();
    let radii = triples
        .iter()
        .map(|&(_, _, weight)| {
            if !weight.is_finite() || lo > hi {
                return 0.0;
            }
            let fraction = if hi - lo <= f64::EPSILON {
                1.0
            } else {
                ((weight - lo) / (hi - lo)) as f32
            };
            range.0 + (range.1 - range.0) * fraction.clamp(0.0, 1.0).sqrt()
        })
        .collect();
    (points, radii)
}

/// Paints one circular marker as a rounded rect with a half-side radius.
fn paint_dot(context: &mut PaintContext<'_>, center: Point, radius: f32, color: Color) {
    if !center.x.is_finite() || !center.y.is_finite() || radius <= 0.0 {
        return;
    }
    context.fill_rounded_rect(
        Rect::new(
            Point::new(center.x - radius, center.y - radius),
            size(radius * 2.0, radius * 2.0),
        ),
        radius,
        color,
    );
}

/// Paints one line segment as a rotated rounded rectangle, the same
/// backend-neutral technique the spinner uses for its ring segments.
pub(crate) fn paint_segment(
    context: &mut PaintContext<'_>,
    a: Point,
    b: Point,
    width: f32,
    color: Color,
) {
    if !a.x.is_finite() || !a.y.is_finite() || !b.x.is_finite() || !b.y.is_finite() {
        return;
    }
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let length = dx.hypot(dy);
    let radius = width / 2.0;
    if length <= f32::EPSILON {
        context.fill_rounded_rect(
            Rect::new(Point::new(a.x - radius, a.y - radius), size(width, width)),
            radius,
            color,
        );
        return;
    }
    let transform = Affine::rotate(dy.atan2(dx)).then(Affine::translate(
        f32::midpoint(a.x, b.x),
        f32::midpoint(a.y, b.y),
    ));
    let rect = Rect::new(
        Point::new(-length / 2.0 - radius, -radius),
        size(length + width, width),
    );
    context.with_transform(transform, |context| {
        context.fill_rounded_rect(rect, radius, color);
    });
}

/// Paints a polyline through `points`, breaking at NaN sentinels.
pub(crate) fn paint_polyline(
    context: &mut PaintContext<'_>,
    points: &[Point],
    width: f32,
    color: Color,
) {
    for pair in points.windows(2) {
        paint_segment(context, pair[0], pair[1], width, color);
    }
    if points.len() == 1 {
        paint_segment(context, points[0], points[0], width, color);
    }
}

/// The default curve palette: the theme accent first, then fixed hues that
/// stay distinguishable on both light and dark surfaces.
pub(crate) fn default_series_color(accent: Color, index: usize) -> Color {
    let palette: [Color; 6] = [
        Color::rgba8(231, 138, 60, 255),
        Color::rgba8(86, 180, 120, 255),
        Color::rgba8(214, 96, 110, 255),
        Color::rgba8(150, 110, 210, 255),
        Color::rgba8(90, 170, 210, 255),
        Color::rgba8(190, 160, 70, 255),
    ];
    if index == 0 {
        accent
    } else {
        palette[(index - 1) % palette.len()]
    }
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn usize_from_f32(value: f32) -> usize {
    value.max(0.0) as usize
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0)).expect("plot sizes are non-negative and finite")
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use drawen_core::{Modifiers, PointerButtons, PointerEvent, WheelEvent};
    use drawen_render::{DisplayCommand, DisplayList};
    use drawen_ui::UiRuntime;

    use super::*;

    fn pointer(position: Point, button: Option<PointerButton>) -> PointerEvent {
        PointerEvent {
            pointer_id: PointerId(1),
            position,
            button,
            buttons: if button.is_some() {
                PointerButtons::PRIMARY
            } else {
                PointerButtons::NONE
            },
            modifiers: Modifiers::NONE,
            ..Default::default()
        }
    }

    fn viewport(width: f32, height: f32) -> Constraints {
        Constraints::tight(size(width, height)).expect("valid viewport constraints")
    }

    fn sine_plot() -> Plot {
        Plot::new()
            .with_series(PlotSeries::function(f64::sin).with_label("sin"))
            .with_view(PlotView::new(-6.0, 6.0, -1.5, 1.5))
    }

    #[test]
    fn nice_ticks_pick_round_steps() {
        let ticks = nice_ticks(0.0, 10.0, 5);
        assert_eq!(ticks, vec![0.0, 2.0, 4.0, 6.0, 8.0, 10.0]);
        let ticks = nice_ticks(-1.0, 1.0, 4);
        assert_eq!(ticks, vec![-1.0, -0.5, 0.0, 0.5, 1.0]);
        assert_eq!(nice_ticks(1.0, 1.0, 5), Vec::<f64>::new());
    }

    #[test]
    fn tick_formatting_matches_the_step() {
        assert_eq!(format_tick(0.5, 0.5), "0.5");
        assert_eq!(format_tick(2.0, 1.0), "2");
        assert_eq!(format_tick(-0.0, 0.5), "0.0");
        assert_eq!(format_tick(1_500_000.0, 1.0), "1.50e6");
    }

    #[test]
    fn fills_the_available_viewport() {
        let mut runtime = UiRuntime::new(sine_plot());
        let expected = size(400.0, 300.0);
        let result = runtime
            .layout(viewport(400.0, 300.0))
            .expect("plot layout succeeds");
        assert_eq!(result.size(), expected);
    }

    #[test]
    fn paints_grid_text_and_curve_segments() {
        let mut runtime = UiRuntime::new(sine_plot());
        runtime
            .layout(viewport(400.0, 300.0))
            .expect("plot layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("plot paint succeeds");
        assert!(
            list.commands()
                .iter()
                .any(|command| matches!(command, DisplayCommand::DrawText { .. }))
        );
        assert!(
            list.commands()
                .iter()
                .filter(|command| matches!(command, DisplayCommand::FillRoundedRect { .. }))
                .count()
                > 100
        );
    }

    #[test]
    fn wheel_zooms_around_the_pointer_and_emits_view_changed() {
        let plot = sine_plot();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = plot.view_changed().subscribe({
            let observed = Rc::clone(&observed);
            move |view| observed.borrow_mut().push(*view)
        });
        let view = plot.view();
        let mut runtime = UiRuntime::new(plot);
        runtime
            .layout(viewport(400.0, 300.0))
            .expect("plot layout succeeds");
        let before = view.get();
        let wheel = InputEvent::Wheel(WheelEvent {
            position: Point::new(200.0, 150.0),
            delta: WheelDelta::Pixels(Point::new(0.0, -100.0)),
            modifiers: Modifiers::NONE,
        });
        assert_eq!(runtime.dispatch_event(&wheel), EventStatus::Handled);
        let after = view.get();
        assert!(after.x_span() < before.x_span());
        assert!(after.y_span() < before.y_span());
        // The window center stays anchored under the pointer, left of center.
        let center = f64::midpoint(after.x_min, after.x_max);
        assert!(center < 0.0 && center > -1.0);
        assert_eq!(observed.borrow().len(), 1);
    }

    #[test]
    fn shift_wheel_zooms_x_only() {
        let plot = sine_plot();
        let view = plot.view();
        let mut runtime = UiRuntime::new(plot);
        runtime
            .layout(viewport(400.0, 300.0))
            .expect("plot layout succeeds");
        let before = view.get();
        let wheel = InputEvent::Wheel(WheelEvent {
            position: Point::new(200.0, 150.0),
            delta: WheelDelta::Pixels(Point::new(0.0, -100.0)),
            modifiers: Modifiers::SHIFT,
        });
        assert_eq!(runtime.dispatch_event(&wheel), EventStatus::Handled);
        let after = view.get();
        assert!(after.x_span() < before.x_span());
        assert!((after.y_span() - before.y_span()).abs() < f64::EPSILON);
    }

    #[test]
    fn dragging_pans_the_view() {
        let plot = sine_plot();
        let view = plot.view();
        let mut runtime = UiRuntime::new(plot);
        runtime
            .layout(viewport(400.0, 300.0))
            .expect("plot layout succeeds");
        let before = view.get();
        let down = InputEvent::PointerDown(pointer(
            Point::new(200.0, 150.0),
            Some(PointerButton::Primary),
        ));
        let moved = InputEvent::PointerMove(pointer(Point::new(240.0, 150.0), None));
        let up = InputEvent::PointerUp(pointer(
            Point::new(240.0, 150.0),
            Some(PointerButton::Primary),
        ));
        assert_eq!(runtime.dispatch_event(&down), EventStatus::Handled);
        assert_eq!(runtime.dispatch_event(&moved), EventStatus::Handled);
        assert_eq!(runtime.dispatch_event(&up), EventStatus::Handled);
        let after = view.get();
        assert!(after.x_min < before.x_min);
        assert!((after.x_span() - before.x_span()).abs() < f64::EPSILON);
    }

    #[test]
    fn home_restores_the_initial_view() {
        let plot = sine_plot();
        let view = plot.view();
        let mut runtime = UiRuntime::new(plot);
        runtime
            .layout(viewport(400.0, 300.0))
            .expect("plot layout succeeds");
        let home = view.get();
        let wheel = InputEvent::Wheel(WheelEvent {
            position: Point::new(200.0, 150.0),
            delta: WheelDelta::Pixels(Point::new(0.0, -400.0)),
            modifiers: Modifiers::NONE,
        });
        assert_eq!(runtime.dispatch_event(&wheel), EventStatus::Handled);
        assert_ne!(view.get(), home);
        runtime
            .focus_widget(runtime.root())
            .expect("plot accepts focus");
        let key = InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(NamedKey::Home),
            code: drawen_core::KeyCode::Platform(0),
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        assert_eq!(runtime.dispatch_event(&key), EventStatus::Handled);
        assert_eq!(view.get(), home);
    }

    #[test]
    fn bound_view_is_normalized() {
        let state = Property::new(PlotView::new(-2.0, 2.0, -2.0, 2.0));
        let plot = Plot::new();
        let view = plot.view();
        let mut runtime = UiRuntime::new(plot);
        let _binding = runtime.bind_layout(&view, &state);
        runtime
            .layout(viewport(400.0, 300.0))
            .expect("plot layout succeeds");
        assert_eq!(view.get().x_min(), -2.0);

        // A reversed pair is swapped rather than rejected.
        state.set(PlotView {
            x_min: 3.0,
            x_max: -3.0,
            y_min: 0.0,
            y_max: 1.0,
        });
        assert_eq!(view.get().x_min(), -3.0);
        assert_eq!(view.get().x_max(), 3.0);
    }

    #[test]
    fn handle_replaces_series_and_prepare_tracks_the_revision() {
        let plot = Plot::new().with_series(PlotSeries::points([(0.0, 0.0), (1.0, 1.0)]));
        let handle = plot.handle();
        let mut runtime = UiRuntime::new(plot);
        runtime
            .layout(viewport(200.0, 150.0))
            .expect("plot layout succeeds");
        handle.set_series(vec![PlotSeries::points([(0.0, 1.0), (1.0, 0.0)])]);
        runtime.invalidate_layout();
        runtime
            .layout(viewport(200.0, 150.0))
            .expect("plot relayout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("plot paint succeeds");
        assert!(
            list.commands()
                .iter()
                .any(|command| matches!(command, DisplayCommand::FillRoundedRect { .. }))
        );
    }

    #[test]
    fn fit_to_data_frames_the_points_with_a_margin() {
        let mut plot = Plot::new().with_series(PlotSeries::points([(0.0, 0.0), (10.0, 5.0)]));
        plot.fit_to_data();
        let view = plot.view().get();
        assert!(view.x_min() < 0.0 && view.x_max() > 10.0);
        assert!(view.y_min() < 0.0 && view.y_max() > 5.0);
    }

    #[test]
    fn hover_emits_cursor_coordinates() {
        let plot = sine_plot();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = plot.cursor_moved().subscribe({
            let observed = Rc::clone(&observed);
            move |cursor| observed.borrow_mut().push(*cursor)
        });
        let mut runtime = UiRuntime::new(plot);
        runtime
            .layout(viewport(400.0, 300.0))
            .expect("plot layout succeeds");
        let moved = InputEvent::PointerMove(pointer(Point::new(200.0, 150.0), None));
        assert_eq!(runtime.dispatch_event(&moved), EventStatus::Handled);
        let last = observed.borrow().last().copied().flatten();
        let (x, y) = last.expect("cursor inside the area emits coordinates");
        assert!(x.abs() < 0.5 && y.abs() < 0.5);
        let leave = InputEvent::PointerLeave(pointer(Point::new(200.0, 150.0), None));
        assert_eq!(runtime.dispatch_event(&leave), EventStatus::Handled);
        assert_eq!(observed.borrow().last().copied().flatten(), None);
    }

    #[test]
    fn non_finite_points_break_the_line_instead_of_poisoning_it() {
        let points = prepare_points(
            &[(0.0, 0.0), (f64::NAN, 1.0), (1.0, 1.0)],
            size(100.0, 100.0),
            PlotView::default(),
        );
        assert!(points.iter().any(|point| point.x.is_nan()));
        let mut list = DisplayList::new();
        let mut context = PaintContext::new(&mut list);
        paint_polyline(&mut context, &points, 2.0, Color::BLACK);
        // Only the two finite runs paint; nothing NaN reaches the list.
        assert!(list.commands().iter().all(|command| match command {
            DisplayCommand::FillRoundedRect { rect, .. } =>
                rect.origin.x.is_finite() && rect.origin.y.is_finite(),
            _ => true,
        }));
    }

    fn painted(plot: Plot, width: f32, height: f32) -> (UiRuntime, DisplayList) {
        let mut runtime = UiRuntime::new(plot);
        runtime
            .layout(viewport(width, height))
            .expect("plot layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("plot paint succeeds");
        (runtime, list)
    }

    /// Square rounded fills are markers; the card background is not square.
    fn marker_rects(list: &DisplayList) -> Vec<Rect> {
        list.commands()
            .iter()
            .filter_map(|command| match command {
                DisplayCommand::FillRoundedRect { rect, .. }
                    if (rect.size.width() - rect.size.height()).abs() < f32::EPSILON =>
                {
                    Some(*rect)
                }
                _ => None,
            })
            .collect()
    }

    /// One-pixel-wide fills shorter than the tallest one are area strips;
    /// grid and axis lines span the full area height.
    fn area_strips(list: &DisplayList) -> Vec<Rect> {
        let columns: Vec<Rect> = list
            .commands()
            .iter()
            .filter_map(|command| match command {
                DisplayCommand::FillRect { rect, .. }
                    if (rect.size.width() - 1.0).abs() < f32::EPSILON =>
                {
                    Some(*rect)
                }
                _ => None,
            })
            .collect();
        let full = columns
            .iter()
            .map(|rect| rect.size.height())
            .fold(0.0_f32, f32::max);
        columns
            .into_iter()
            .filter(|rect| rect.size.height() > 1.0 && rect.size.height() < full - 1.0)
            .collect()
    }

    #[test]
    fn scatter_paints_one_marker_per_finite_point() {
        let plot = Plot::new()
            .with_series(PlotSeries::scatter([
                (0.0, 0.0),
                (1.0, 1.0),
                (f64::NAN, 0.0),
            ]))
            .with_view(PlotView::new(-2.0, 2.0, -2.0, 2.0));
        let (_, list) = painted(plot, 400.0, 300.0);
        let markers = marker_rects(&list);
        assert_eq!(markers.len(), 2);
        assert!(
            (markers[0].size.width() - 6.0).abs() < f32::EPSILON,
            "the default marker radius is 3"
        );
    }

    #[test]
    fn scatter_keeps_every_point_without_decimation() {
        let points: Vec<(f64, f64)> = (0..300)
            .map(|index| (f64::from(index) / 300.0, f64::from(index % 7)))
            .collect();
        let plot = Plot::new()
            .with_series(PlotSeries::scatter(points))
            .with_view(PlotView::new(-0.1, 1.1, -1.0, 7.0));
        let (_, list) = painted(plot, 100.0, 80.0);
        assert_eq!(marker_rects(&list).len(), 300);
    }

    #[test]
    fn scatter_radius_builder_sets_the_marker_size() {
        let plot = Plot::new()
            .with_series(PlotSeries::scatter([(0.0, 0.0)]).with_radius(5.0))
            .with_view(PlotView::new(-1.0, 1.0, -1.0, 1.0));
        let (_, list) = painted(plot, 200.0, 150.0);
        let markers = marker_rects(&list);
        assert_eq!(markers.len(), 1);
        assert!((markers[0].size.width() - 10.0).abs() < f32::EPSILON);
    }

    #[test]
    fn area_fills_one_strip_per_column_to_the_baseline() {
        let plot = Plot::new()
            .with_series(PlotSeries::area([(0.0, 1.0), (1.0, 1.0)]))
            .with_view(PlotView::new(0.0, 1.0, 0.0, 2.0));
        let (_, list) = painted(plot, 400.0, 300.0);
        let strips = area_strips(&list);
        assert!(strips.len() > 100, "one strip per pixel column");
        // The constant curve sits mid-view, so every strip is the same height.
        let first = strips[0].size.height();
        assert!(
            strips
                .iter()
                .all(|rect| (rect.size.height() - first).abs() < 2.0)
        );
    }

    #[test]
    fn area_gaps_follow_non_finite_points() {
        let view = PlotView::new(0.0, 1.0, 0.0, 2.0);
        let solid = Plot::new()
            .with_series(PlotSeries::area([(0.0, 1.0), (1.0, 1.0)]))
            .with_view(view);
        let gapped = Plot::new()
            .with_series(PlotSeries::area([
                (0.0, 1.0),
                (0.4, 1.0),
                (f64::NAN, f64::NAN),
                (0.6, 1.0),
                (1.0, 1.0),
            ]))
            .with_view(view);
        let (_, solid_list) = painted(solid, 400.0, 300.0);
        let (_, gapped_list) = painted(gapped, 400.0, 300.0);
        assert!(area_strips(&gapped_list).len() < area_strips(&solid_list).len());
    }

    #[test]
    fn a_curve_on_the_baseline_fills_nothing() {
        let plot = Plot::new()
            .with_series(PlotSeries::area([(0.0, 1.0), (1.0, 1.0)]).with_baseline(1.0))
            .with_view(PlotView::new(0.0, 1.0, 0.0, 2.0));
        let (_, list) = painted(plot, 400.0, 300.0);
        assert_eq!(area_strips(&list).len(), 0);
    }

    #[test]
    fn area_function_samples_per_column() {
        let plot = Plot::new()
            .with_series(PlotSeries::area_function(|_| 1.0))
            .with_view(PlotView::new(0.0, 1.0, 0.0, 2.0));
        let (_, list) = painted(plot, 400.0, 300.0);
        assert!(area_strips(&list).len() > 100);
    }

    #[test]
    fn bubble_radii_track_the_weight_range() {
        let plot = Plot::new()
            .with_series(
                PlotSeries::bubble([(0.0, 0.0, 1.0), (1.0, 1.0, 4.0)]).with_radius_range(2.0, 10.0),
            )
            .with_view(PlotView::new(-1.0, 2.0, -1.0, 2.0));
        let (_, list) = painted(plot, 400.0, 300.0);
        let mut sides: Vec<f32> = marker_rects(&list)
            .iter()
            .map(|rect| rect.size.width())
            .collect();
        sides.sort_by(f32::total_cmp);
        assert_eq!(sides.len(), 2);
        assert!(
            (sides[0] - 4.0).abs() < 1e-3,
            "the minimum weight maps to 2"
        );
        assert!(
            (sides[1] - 20.0).abs() < 1e-3,
            "the maximum weight maps to 10"
        );
    }

    #[test]
    fn flat_bubble_weights_paint_the_maximum_radius() {
        let plot = Plot::new()
            .with_series(
                PlotSeries::bubble([(0.0, 0.0, 4.0), (1.0, 1.0, 4.0)]).with_radius_range(2.0, 10.0),
            )
            .with_view(PlotView::new(-1.0, 2.0, -1.0, 2.0));
        let (_, list) = painted(plot, 400.0, 300.0);
        let markers = marker_rects(&list);
        assert_eq!(markers.len(), 2);
        assert!(
            markers
                .iter()
                .all(|rect| (rect.size.width() - 20.0).abs() < 1e-3)
        );
    }

    #[test]
    fn bubble_fills_are_translucent_with_solid_rims() {
        let color = Color::rgba8(10, 20, 30, 255);
        let plot = Plot::new()
            .with_series(PlotSeries::bubble([(0.0, 0.0, 1.0)]).with_color(color))
            .with_view(PlotView::new(-1.0, 1.0, -1.0, 1.0));
        let (_, list) = painted(plot, 200.0, 150.0);
        let fill = list
            .commands()
            .iter()
            .find_map(|command| match command {
                DisplayCommand::FillRoundedRect { rect, color, .. }
                    if (rect.size.width() - rect.size.height()).abs() < f32::EPSILON =>
                {
                    Some(*color)
                }
                _ => None,
            })
            .expect("the bubble fill paints");
        let rim = list
            .commands()
            .iter()
            .find_map(|command| match command {
                DisplayCommand::StrokeRoundedRect { rect, color, .. }
                    if (rect.size.width() - rect.size.height()).abs() < f32::EPSILON =>
                {
                    Some(*color)
                }
                _ => None,
            })
            .expect("the bubble rim paints");
        assert!(fill.alpha < rim.alpha);
        assert_eq!(rim, color);
    }

    #[test]
    fn series_builders_normalize_their_values() {
        let bubble = PlotSeries::bubble([]).with_radius_range(10.0, 2.0);
        assert_eq!(bubble.radius_range, (2.0, 10.0));
        let bubble = PlotSeries::bubble([]).with_radius_range(f32::NAN, 5.0);
        assert_eq!(bubble.radius_range, (3.0, 14.0));
        let area = PlotSeries::area([])
            .with_baseline(f64::NAN)
            .with_fill_alpha(2.0);
        assert_eq!(area.baseline, 0.0);
        assert_eq!(area.fill_alpha, 1.0);
        let area = PlotSeries::area([]).with_fill_alpha(f32::NAN);
        assert_eq!(area.fill_alpha, 0.25);
    }

    #[test]
    fn handle_replacement_updates_bubble_radii() {
        let plot = Plot::new()
            .with_series(
                PlotSeries::bubble([(0.0, 0.0, 1.0), (1.0, 1.0, 4.0)]).with_radius_range(2.0, 10.0),
            )
            .with_view(PlotView::new(-1.0, 2.0, -1.0, 2.0));
        let handle = plot.handle();
        let (mut runtime, _) = painted(plot, 400.0, 300.0);
        handle.set_series(vec![
            PlotSeries::bubble([(0.0, 0.0, 1.0), (1.0, 1.0, 1.0)]).with_radius_range(2.0, 10.0),
        ]);
        runtime.invalidate_layout();
        runtime
            .layout(viewport(400.0, 300.0))
            .expect("plot relayout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("plot repaint succeeds");
        let markers = marker_rects(&list);
        assert_eq!(markers.len(), 2);
        assert!(
            markers
                .iter()
                .all(|rect| (rect.size.width() - 20.0).abs() < 1e-3),
            "flat weights repaint at the maximum radius"
        );
    }
}
