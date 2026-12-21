//! The analytics dashboard example: `Plot`, `Sparkline`, `BarChart`, `Histogram`,
//! `PieChart`, `Legend`.
//!
//! State lives in the application. The slider rebuilds the plot's model curve
//! through a `PlotHandle`, chart selections flow into application properties
//! through one-way bindings, and the plot's crosshair feeds a readout widget
//! that presents the values as text. No widget owns a timer or a thread.
//!
//! Run it with `cargo run -p drawen --example analytics`.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use drawen::{
    Bar, BarChart, Binding, ChildLayout, Color, Constraints, Histogram, LayoutContext,
    LayoutResult, Legend, LegendItem, PieChart, Plot, PlotSeries, PlotView, Point, Property, Rect,
    Size, Slice, Slider, Sparkline, Subscription, Text, UiEnvironment, UiRuntime, Widget, WidgetId,
    platform::{WindowAction, WindowApplication, WindowEvent, WindowOptions, WindowPresentation},
    render::{DisplayList, FontdueTextShaper, FrameDamage, PaintContext, TextStyle},
};

fn main() -> Result<(), drawen_platform_winit::RunError> {
    drawen_platform_winit::run(AnalyticsApp::new())
}

/// Deterministic "measurement" samples: a damped sine with a little ripple.
fn measurement_samples() -> Vec<(f64, f64)> {
    (0..=240)
        .map(|index| {
            let x = -6.0 + 12.0 * f64::from(index) / 240.0;
            let y = x.sin() * (-x * x / 18.0).exp() + 0.08 * (7.0 * x).sin();
            (x, y)
        })
        .collect()
}

/// The model curve the slider reshapes.
fn model_series(frequency: f64) -> PlotSeries {
    PlotSeries::function(move |x| (frequency * x).sin() * (-x * x / 18.0).exp())
        .with_label("model")
        .with_color(Color::rgba8(214, 96, 110, 255))
}

/// A deterministic bell-shaped sample set from a small linear congruential
/// generator: the sum of three uniforms leans toward the middle.
#[allow(clippy::cast_precision_loss)]
fn distribution_samples() -> Vec<f64> {
    let mut seed = 0x2545_F491_u64;
    (0..400)
        .map(|_| {
            let mut sum = 0.0;
            for _ in 0..3 {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                sum += ((seed >> 40) as f64) / 16_777_216.0;
            }
            sum * 10.0
        })
        .collect()
}

/// A presentation widget that reads shared application state while painting.
///
/// The plot's crosshair signal and the bound selection properties mark the
/// application dirty; the event loop invalidates this widget's paint region.
struct Readout {
    cursor: Rc<RefCell<Option<(f64, f64)>>>,
    category: Property<Option<usize>>,
    bucket: Property<Option<usize>>,
}

impl Widget for Readout {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
        LayoutResult::new(available_size(constraints))
    }

    fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
        let cursor = match *self.cursor.borrow() {
            Some((x, y)) => format!("cursor x {x:.3}  y {y:.3}"),
            None => "cursor —".to_string(),
        };
        let category = self
            .category
            .get()
            .map_or_else(|| "none".to_string(), |index| format!("#{index}"));
        let bucket = self
            .bucket
            .get()
            .map_or_else(|| "none".to_string(), |index| format!("#{index}"));
        let line = format!("{cursor}     category {category}     bucket {bucket}");
        let shaper = FontdueTextShaper::bundled();
        let layout = shaper.layout(
            &line,
            &TextStyle::new(13.0, Color::rgba8(90, 100, 110, 255)),
            None,
        );
        context.draw_text(layout, bounds.origin);
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// Places the dashboard children: plot, slider, and sparkline on the left,
/// bar chart, histogram, and a donut with its legend on the right, readout
/// across the top.
struct Dashboard;

impl Widget for Dashboard {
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
        let size = available_size(constraints);
        let pad = 16.0;
        let gap = 12.0;
        let readout_h = 22.0;
        let label_h = 18.0;
        let slider_h = 24.0;
        let spark_h = 48.0;
        let inner_w = (size.width() - 2.0 * pad).max(0.0);
        let content_y = pad + readout_h + gap;
        let content_h = (size.height() - content_y - pad).max(0.0);
        let left_w = ((inner_w - gap) * 0.62).max(0.0);
        let right_w = (inner_w - gap - left_w).max(0.0);
        let plot_h = (content_h - 2.0 * gap - label_h - slider_h - spark_h).max(0.0);
        let bar_h = ((content_h - 2.0 * gap) / 3.0).max(0.0);
        let right_x = pad + left_w + gap;
        let pie_w = (right_w * 0.55).max(0.0);
        let legend_w = (right_w - pie_w - gap).max(0.0);
        let pie_y = content_y + 2.0 * (bar_h + gap);

        let (readout, _) = context
            .layout_child(5, tight(inner_w, readout_h))
            .expect("dashboard owns the readout");
        let (plot, _) = context
            .layout_child(0, tight(left_w, plot_h))
            .expect("dashboard owns the plot");
        let (label, _) = context
            .layout_child(6, tight(left_w, label_h))
            .expect("dashboard owns the slider label");
        let (slider, _) = context
            .layout_child(1, tight(left_w, slider_h))
            .expect("dashboard owns the slider");
        let (sparkline, _) = context
            .layout_child(2, tight(left_w, spark_h))
            .expect("dashboard owns the sparkline");
        let (bars, _) = context
            .layout_child(3, tight(right_w, bar_h))
            .expect("dashboard owns the bar chart");
        let (histogram, _) = context
            .layout_child(4, tight(right_w, bar_h))
            .expect("dashboard owns the histogram");
        let (pie, _) = context
            .layout_child(7, tight(pie_w, bar_h))
            .expect("dashboard owns the pie chart");
        let (legend, _) = context
            .layout_child(8, tight(legend_w, bar_h))
            .expect("dashboard owns the legend");

        let slider_y = content_y + plot_h + gap + label_h;
        LayoutResult::with_children(
            size,
            vec![
                ChildLayout::new(plot, Point::new(pad, content_y)),
                ChildLayout::new(slider, Point::new(pad, slider_y)),
                ChildLayout::new(sparkline, Point::new(pad, slider_y + slider_h + gap)),
                ChildLayout::new(bars, Point::new(right_x, content_y)),
                ChildLayout::new(histogram, Point::new(right_x, content_y + bar_h + gap)),
                ChildLayout::new(pie, Point::new(right_x, pie_y)),
                ChildLayout::new(legend, Point::new(right_x + pie_w + gap, pie_y)),
                ChildLayout::new(readout, Point::new(pad, pad)),
                ChildLayout::new(label, Point::new(pad, content_y + plot_h + gap)),
            ],
        )
    }

    fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
        context.fill_rect(bounds, Color::rgba8(248, 249, 251, 255));
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

struct AnalyticsApp {
    runtime: UiRuntime,
    size: Size,
    readout_id: WidgetId,
    layout_dirty: Rc<Cell<bool>>,
    paint_dirty: Rc<Cell<bool>>,
    _subscriptions: Vec<Subscription>,
    _bindings: Vec<Binding>,
}

impl AnalyticsApp {
    #[allow(clippy::too_many_lines)]
    fn new() -> Self {
        let cursor: Rc<RefCell<Option<(f64, f64)>>> = Rc::new(RefCell::new(None));
        let layout_dirty = Rc::new(Cell::new(false));
        let paint_dirty = Rc::new(Cell::new(false));
        let category = Property::new(None::<usize>);
        let bucket = Property::new(None::<usize>);
        let mut runtime = UiRuntime::new(Dashboard);
        let mut subscriptions = Vec::new();
        let mut bindings = Vec::new();

        // Plot: measurement points plus a model curve the slider reshapes.
        let samples = measurement_samples();
        let plot = Plot::new()
            .with_series(
                PlotSeries::points(samples.clone())
                    .with_label("samples")
                    .with_color(Color::rgba8(90, 170, 210, 255)),
            )
            .with_series(model_series(1.0))
            .with_view(PlotView::new(-6.0, 6.0, -1.4, 1.4))
            .with_x_label("x")
            .with_label("Signal plot");
        let plot_handle = plot.handle();
        subscriptions.push(plot.cursor_moved().subscribe({
            let cursor = Rc::clone(&cursor);
            let paint_dirty = Rc::clone(&paint_dirty);
            move |position| {
                *cursor.borrow_mut() = *position;
                paint_dirty.set(true);
            }
        }));
        runtime
            .append_child(runtime.root(), plot)
            .expect("root exists");

        // Slider: rebuild the model curve through the handle, then wake layout.
        let slider = Slider::with_value(0.5, 4.0, 1.0);
        subscriptions.push(slider.changed().subscribe({
            let plot_handle = plot_handle.clone();
            let layout_dirty = Rc::clone(&layout_dirty);
            move |&frequency| {
                plot_handle.set_series(vec![
                    PlotSeries::points(samples.clone())
                        .with_label("samples")
                        .with_color(Color::rgba8(90, 170, 210, 255)),
                    model_series(f64::from(frequency)),
                ]);
                layout_dirty.set(true);
            }
        }));
        runtime
            .append_child(runtime.root(), slider)
            .expect("root exists");

        // Sparkline: a compact throughput trend with an area fill.
        let throughput: Vec<f64> = (0..64)
            .map(|index| {
                let t = f64::from(index);
                55.0 + 20.0 * (t / 6.0).sin() + 8.0 * (t / 2.3).cos()
            })
            .collect();
        let sparkline = Sparkline::new(throughput)
            .with_area(true)
            .with_range(20.0, 90.0)
            .with_label("Throughput");
        runtime
            .append_child(runtime.root(), sparkline)
            .expect("root exists");

        // Bar chart: stage timings; the selection flows into application state.
        let bars = BarChart::new(vec![
            Bar::new("search", 42.0),
            Bar::new("parse", 17.0),
            Bar::new("layout", 31.0),
            Bar::new("paint", 58.0),
            Bar::new("compose", 12.0),
        ])
        .with_values(true)
        .with_label("Stage timings");
        bindings.push(runtime.bind(&category, &bars.selected()));
        runtime
            .append_child(runtime.root(), bars)
            .expect("root exists");

        // Histogram: a deterministic sample distribution in 14 bins.
        let histogram = Histogram::new(distribution_samples(), 14)
            .with_counts(true)
            .with_label("Sample distribution");
        bindings.push(runtime.bind(&bucket, &histogram.selected()));
        runtime
            .append_child(runtime.root(), histogram)
            .expect("root exists");

        // Readout and slider label.
        let readout = Readout {
            cursor: Rc::clone(&cursor),
            category: category.clone(),
            bucket: bucket.clone(),
        };
        let readout_id = runtime
            .append_child(runtime.root(), readout)
            .expect("root exists");
        runtime
            .append_child(
                runtime.root(),
                Text::styled(
                    "model frequency",
                    TextStyle::new(12.0, Color::rgba8(120, 130, 140, 255)),
                ),
            )
            .expect("root exists");

        // Donut chart: traffic sources, with a companion legend. The legend's
        // user selection flows into an application property, then mirrors onto
        // the pie's own selection through a second one-way binding.
        let sources = [
            ("organic", 46.0),
            ("direct", 24.0),
            ("referral", 18.0),
            ("social", 12.0),
        ];
        let pie = PieChart::donut(
            sources
                .iter()
                .map(|&(label, value)| Slice::new(label, value))
                .collect(),
        )
        .with_percentages(true)
        .with_label("Traffic sources");
        let legend = Legend::new(
            sources
                .iter()
                .map(|&(label, _)| LegendItem::new(label))
                .collect(),
        )
        .with_vertical(true)
        .with_label("Traffic legend");
        let picked_source = Property::new(None::<usize>);
        bindings.push(runtime.bind(&picked_source, &legend.selected()));
        bindings.push(runtime.bind(&pie.selected(), &picked_source));
        runtime
            .append_child(runtime.root(), pie)
            .expect("root exists");
        runtime
            .append_child(runtime.root(), legend)
            .expect("root exists");

        let size = Size::new(980.0, 640.0).expect("window size is valid");
        runtime
            .layout(Constraints::tight(size).expect("window constraints are valid"))
            .expect("layout succeeds");

        Self {
            runtime,
            size,
            readout_id,
            layout_dirty,
            paint_dirty,
            _subscriptions: subscriptions,
            _bindings: bindings,
        }
    }

    fn layout(&mut self, size: Size) {
        self.size = size;
        if let Ok(constraints) = Constraints::tight(size) {
            let _ = self.runtime.layout(constraints);
        }
    }
}

impl WindowApplication for AnalyticsApp {
    fn window_options(&self) -> WindowOptions {
        WindowOptions::new("Drawen analytics", self.size)
    }

    fn window_event(&mut self, event: WindowEvent) -> WindowAction {
        match event {
            WindowEvent::CloseRequested => WindowAction::Exit,
            WindowEvent::Resized(size) => {
                self.layout(size);
                WindowAction::RequestRedraw
            }
            WindowEvent::Input(event) => {
                let _ = self.runtime.dispatch_event(&event);
                if self.layout_dirty.replace(false) {
                    self.runtime.invalidate_layout();
                }
                if self.paint_dirty.replace(false) {
                    self.runtime.invalidate_paint_for(self.readout_id);
                }
                if self.runtime.take_redraw_request() {
                    WindowAction::RequestRedraw
                } else {
                    WindowAction::None
                }
            }
            WindowEvent::Visible(_) | WindowEvent::Minimized(_) | WindowEvent::Occluded(_) => {
                WindowAction::None
            }
            WindowEvent::Maximized(_) | WindowEvent::Fullscreen(_) => WindowAction::RequestRedraw,
            WindowEvent::Notification(_)
            | WindowEvent::Tray(_)
            | WindowEvent::ScaleFactorChanged(_)
            | WindowEvent::Moved(_)
            | WindowEvent::HoveredFile(_)
            | WindowEvent::DroppedFile(_)
            | WindowEvent::HoveredFileCancelled
            | WindowEvent::RedrawRequested => WindowAction::None,
        }
    }

    fn presentation_changed(&mut self, presentation: WindowPresentation) -> WindowAction {
        self.runtime.set_presented(presentation.is_presented());
        WindowAction::None
    }

    fn motion_preference_changed(&mut self, reduced_motion: bool) -> WindowAction {
        self.runtime
            .environment_mut()
            .set_animations_enabled(!reduced_motion);
        self.runtime.settle_animations();
        WindowAction::RequestRedraw
    }

    fn frame_damage(&self) -> FrameDamage {
        self.runtime.frame_damage()
    }

    fn redraw(&mut self) -> DisplayList {
        let mut display_list = DisplayList::new();
        let _ = self
            .runtime
            .paint(&mut PaintContext::new(&mut display_list));
        display_list
    }

    fn tick(&mut self, delta: std::time::Duration) -> bool {
        self.runtime.tick(delta)
    }

    fn next_frame_in(&self) -> Option<std::time::Duration> {
        self.runtime.next_frame_in()
    }
}

fn extent(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0)).expect("dashboard extents are non-negative")
}

fn tight(width: f32, height: f32) -> Constraints {
    Constraints::tight(extent(width, height)).expect("dashboard constraints are valid")
}

fn available_size(constraints: Constraints) -> Size {
    let maximum = constraints.max();
    let minimum = constraints.min();
    constraints.constrain(
        Size::new(
            if maximum.width().is_finite() {
                maximum.width()
            } else {
                minimum.width()
            },
            if maximum.height().is_finite() {
                maximum.height()
            } else {
                minimum.height()
            },
        )
        .expect("layout dimensions are finite and non-negative"),
    )
}
