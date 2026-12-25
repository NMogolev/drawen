use std::cell::RefCell;
use std::rc::Rc;

use drawen_core::{
    Constraints, InputEvent, Key, NamedKey, Point, PointerButton, PointerId, Rect, Size,
};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityRole, AccessibilityState, DssStyle, EventContext, EventPhase,
    EventStatus, LayoutContext, LayoutResult, Property, PropertyRegistration, Signal, StyleTarget,
    UiEnvironment, Widget,
};

use crate::plot::{format_tick, nice_ticks, tick_step};

const DEFAULT_WIDTH: f32 = 360.0;
const DEFAULT_HEIGHT: f32 = 240.0;
const TICK_SPACING_X: f32 = 80.0;
const TICK_SPACING_Y: f32 = 48.0;
const MAX_TICKS: usize = 64;
const BIN_GAP: f32 = 1.0;

/// One histogram bin: the half-open interval `start..end` and its count.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HistogramBin {
    start: f64,
    end: f64,
    count: u64,
}

impl HistogramBin {
    /// Creates a bin over `start..end` holding `count` samples.
    ///
    /// # Panics
    ///
    /// Panics when a bound is non-finite or `start` is not below `end`.
    #[must_use]
    pub fn new(start: f64, end: f64, count: u64) -> Self {
        assert!(
            start.is_finite() && end.is_finite(),
            "histogram bin bounds must be finite"
        );
        assert!(start < end, "histogram bin start must be below its end");
        Self { start, end, count }
    }

    /// Returns the inclusive lower bound.
    #[must_use]
    pub const fn start(self) -> f64 {
        self.start
    }

    /// Returns the exclusive upper bound (inclusive for the last bin).
    #[must_use]
    pub const fn end(self) -> f64 {
        self.end
    }

    /// Returns the number of samples in the bin.
    #[must_use]
    pub const fn count(self) -> u64 {
        self.count
    }
}

/// Bins shared between a [`Histogram`] and its [`HistogramHandle`].
struct HistData {
    bins: Vec<HistogramBin>,
    bin_count: usize,
    revision: u64,
}

/// A UI-thread handle for replacing the samples of a retained [`Histogram`].
///
/// Write through the handle and call `UiRuntime::invalidate_layout` once per
/// batch, exactly like [`crate::VirtualListHandle`]. A selection beyond the
/// new bin count resolves to `None` on the next layout.
#[derive(Clone)]
pub struct HistogramHandle {
    data: Rc<RefCell<HistData>>,
}

impl HistogramHandle {
    /// Re-bins `values` into the histogram's configured number of bins.
    pub fn set_values(&self, values: impl IntoIterator<Item = f64>) {
        let values: Vec<f64> = values
            .into_iter()
            .filter(|value| value.is_finite())
            .collect();
        let mut data = self.data.borrow_mut();
        data.bins = compute_bins(&values, data.bin_count);
        data.revision += 1;
    }

    /// Replaces the bins directly, for pre-aggregated data.
    pub fn set_bins(&self, bins: Vec<HistogramBin>) {
        let mut data = self.data.borrow_mut();
        data.bin_count = bins.len().max(1);
        data.bins = bins;
        data.revision += 1;
    }
}

/// A distribution chart that bins samples into equal-width intervals.
///
/// [`Self::new`] bins raw values; [`Self::with_bins`] accepts pre-aggregated
/// [`HistogramBin`]s. Bars rise from zero to the bin count, the value axis
/// shows count ticks, and the horizontal axis shows the sample scale.
/// Clicking a bar selects its bin, arrow keys move the selection, and
/// `Home`/`End` jump to the ends. The selection is a
/// [`Property<Option<usize>>`]: bind application state with
/// `runtime.bind(&histogram.selected(), &state.bucket)`. [`Self::changed`]
/// fires only on user interaction.
pub struct Histogram {
    data: Rc<RefCell<HistData>>,
    selected: Property<Option<usize>>,
    changed: Signal<Option<usize>>,
    show_counts: bool,
    label: Option<String>,
    cursor: Option<usize>,
    hovered: Option<usize>,
    pressed: Option<(PointerId, usize)>,
    focused: bool,
    size: Size,
    area: Rect,
    x_range: (f64, f64),
    y_max: f64,
    x_ticks: Vec<(f64, TextLayout)>,
    y_ticks: Vec<(f64, TextLayout)>,
    count_labels: Vec<TextLayout>,
}

impl Histogram {
    /// Creates a histogram by binning `values` into `bin_count` equal-width
    /// intervals over the data extent. Non-finite samples are ignored.
    #[must_use]
    pub fn new(values: impl IntoIterator<Item = f64>, bin_count: usize) -> Self {
        let values: Vec<f64> = values
            .into_iter()
            .filter(|value| value.is_finite())
            .collect();
        let bin_count = bin_count.max(1);
        Self {
            data: Rc::new(RefCell::new(HistData {
                bins: compute_bins(&values, bin_count),
                bin_count,
                revision: 0,
            })),
            selected: Property::new(None),
            changed: Signal::new(),
            show_counts: false,
            label: None,
            cursor: None,
            hovered: None,
            pressed: None,
            focused: false,
            size: Size::ZERO,
            area: Rect::new(Point::ZERO, Size::ZERO),
            x_range: (0.0, 1.0),
            y_max: 1.0,
            x_ticks: Vec::new(),
            y_ticks: Vec::new(),
            count_labels: Vec::new(),
        }
    }

    /// Creates a histogram over pre-aggregated `bins`.
    #[must_use]
    pub fn with_bins(bins: Vec<HistogramBin>) -> Self {
        let bin_count = bins.len().max(1);
        Self {
            data: Rc::new(RefCell::new(HistData {
                bins,
                bin_count,
                revision: 0,
            })),
            selected: Property::new(None),
            changed: Signal::new(),
            show_counts: false,
            label: None,
            cursor: None,
            hovered: None,
            pressed: None,
            focused: false,
            size: Size::ZERO,
            area: Rect::new(Point::ZERO, Size::ZERO),
            x_range: (0.0, 1.0),
            y_max: 1.0,
            x_ticks: Vec::new(),
            y_ticks: Vec::new(),
            count_labels: Vec::new(),
        }
    }

    /// Returns this histogram with each bin count printed above its bar.
    #[must_use]
    pub const fn with_counts(mut self, enabled: bool) -> Self {
        self.show_counts = enabled;
        self
    }

    /// Returns this histogram with an accessible name.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns the selection property shared with this histogram.
    ///
    /// Every write fires the property's `changed` signal; [`Self::changed`]
    /// fires only on user interaction. A selection beyond the bin count
    /// resolves to `None` on the next layout.
    pub fn selected(&self) -> Property<Option<usize>> {
        self.selected.clone()
    }

    /// Returns a signal emitted when the user selects a bin.
    #[must_use]
    pub fn changed(&self) -> Signal<Option<usize>> {
        self.changed.clone()
    }

    /// Returns a handle for replacing samples on the retained widget.
    #[must_use]
    pub fn handle(&self) -> HistogramHandle {
        HistogramHandle {
            data: Rc::clone(&self.data),
        }
    }

    /// Returns the number of bins.
    #[must_use]
    pub fn bin_count(&self) -> usize {
        self.data.borrow().bins.len()
    }

    /// Returns the bin at `index`, when it exists.
    #[must_use]
    pub fn bin(&self, index: usize) -> Option<HistogramBin> {
        self.data.borrow().bins.get(index).copied()
    }

    /// Selects a bin without emitting the user-only [`Self::changed`].
    /// `None` clears the selection; an out-of-range index resolves to `None`
    /// on the next layout.
    pub fn set_selected(&mut self, index: Option<usize>) {
        self.selected.set(index);
        self.cursor = index;
    }

    fn bin_at(&self, position: Point) -> Option<usize> {
        if self.area.is_empty() {
            return None;
        }
        let x = position.x - self.area.origin.x;
        let y = position.y - self.area.origin.y;
        if x < 0.0 || y < 0.0 || x > self.area.size.width() || y > self.area.size.height() {
            return None;
        }
        let (lo, hi) = self.x_range;
        let value = lo + f64::from(x) / f64::from(self.area.size.width()).max(1.0) * (hi - lo);
        let data = self.data.borrow();
        let last = data.bins.len().saturating_sub(1);
        data.bins.iter().enumerate().find_map(|(index, bin)| {
            let inside =
                value >= bin.start && (value < bin.end || (index == last && value <= bin.end));
            inside.then_some(index)
        })
    }

    fn select(&mut self, index: usize, context: &mut EventContext<'_>) {
        self.cursor = Some(index);
        if self.selected.set(Some(index)) {
            self.changed.emit(&Some(index));
        }
        context.request_redraw();
    }

    #[allow(clippy::cast_possible_truncation)]
    fn map_x(&self, value: f64) -> f32 {
        let (lo, hi) = self.x_range;
        self.area.origin.x + ((value - lo) / (hi - lo) * f64::from(self.area.size.width())) as f32
    }

    #[allow(clippy::cast_possible_truncation)]
    fn map_y(&self, value: f64) -> f32 {
        self.area.origin.y + self.area.size.height()
            - (value / self.y_max * f64::from(self.area.size.height())) as f32
    }

    fn relayout(&mut self, environment: &UiEnvironment, style: &DssStyle) {
        let theme = environment.theme();
        let font = environment.font_for(style);
        let foreground = style.foreground_or(theme.foreground());
        let muted = TextStyle::new_with_font(font.clone(), foreground.with_alpha(0.6));
        let text_style = TextStyle::new_with_font(font, foreground);

        // Prune stale selections before borrowing the data: the property's
        // changed signal may read the bins through a handle.
        let count = self.data.borrow().bins.len();
        if self.selected.get().is_some_and(|index| index >= count) {
            self.selected.set(None);
        }
        if self.cursor.is_some_and(|index| index >= count) {
            self.cursor = None;
        }
        if self.hovered.is_some_and(|index| index >= count) {
            self.hovered = None;
        }

        let data = self.data.borrow();
        self.x_range = if data.bins.is_empty() {
            (0.0, 1.0)
        } else {
            let lo = data
                .bins
                .iter()
                .map(|bin| bin.start)
                .fold(f64::INFINITY, f64::min);
            let hi = data
                .bins
                .iter()
                .map(|bin| bin.end)
                .fold(f64::NEG_INFINITY, f64::max);
            if hi - lo <= f64::EPSILON {
                (lo - 0.5, hi + 0.5)
            } else {
                (lo, hi)
            }
        };
        #[allow(clippy::cast_precision_loss)]
        let max_count = data.bins.iter().map(|bin| bin.count).max().unwrap_or(0) as f64;
        self.y_max = if max_count <= 0.0 { 1.0 } else { max_count };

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
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let x_target = ((width_hint / TICK_SPACING_X) as usize).clamp(2, MAX_TICKS);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let y_target = ((height_hint / TICK_SPACING_Y) as usize).clamp(2, MAX_TICKS);
        let x_ticks = nice_ticks(self.x_range.0, self.x_range.1, x_target);
        let x_step = tick_step(&x_ticks, self.x_range.1 - self.x_range.0);
        self.x_ticks = x_ticks
            .iter()
            .map(|&value| {
                (
                    value,
                    environment
                        .text_shaper()
                        .layout(&format_tick(value, x_step), &muted, None),
                )
            })
            .collect();
        let y_ticks = nice_ticks(0.0, self.y_max, y_target);
        let y_step = tick_step(&y_ticks, self.y_max);
        self.y_ticks = y_ticks
            .iter()
            .map(|&value| {
                (
                    value,
                    environment
                        .text_shaper()
                        .layout(&format_tick(value, y_step), &muted, None),
                )
            })
            .collect();
        self.count_labels = data
            .bins
            .iter()
            .map(|bin| {
                environment
                    .text_shaper()
                    .layout(&bin.count.to_string(), &text_style, None)
            })
            .collect();
    }
}

impl Widget for Histogram {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.selected);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("histogram")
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

        let left = self
            .y_ticks
            .iter()
            .map(|(_, layout)| layout.size().width())
            .fold(0.0_f32, f32::max)
            + 10.0;
        let bottom = self
            .x_ticks
            .iter()
            .map(|(_, layout)| layout.size().height())
            .fold(0.0_f32, f32::max)
            + 8.0;
        let top = if self.show_counts {
            self.count_labels
                .iter()
                .map(|layout| layout.size().height())
                .fold(0.0_f32, f32::max)
                + 6.0
        } else {
            8.0
        };
        let right = self.x_ticks.last().map_or(8.0, |(_, layout)| {
            (layout.size().width() / 2.0 + 4.0).max(8.0)
        });
        let area_width = (self.size.width() - left - right).max(0.0);
        let area_height = (self.size.height() - top - bottom).max(0.0);
        self.area = Rect::new(Point::new(left, top), size(area_width, area_height));
        LayoutResult::new(self.size)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.paint_styled(context, environment, bounds, &DssStyle::default());
    }

    #[allow(clippy::too_many_lines, clippy::cast_precision_loss)]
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
        let foreground = style.foreground_or(theme.foreground());
        let grid_color = theme.border();
        for &(value, _) in &self.y_ticks {
            let y = bounds.origin.y + self.map_y(value);
            context.fill_rect(
                Rect::new(Point::new(area.origin.x, y), size(area.size.width(), 1.0)),
                grid_color,
            );
        }
        let baseline = area.origin.y + area.size.height();
        context.fill_rect(
            Rect::new(
                Point::new(area.origin.x, baseline),
                size(area.size.width(), 1.0),
            ),
            foreground.with_alpha(foreground.alpha * 0.45),
        );

        let data = self.data.borrow();
        let selected = self.selected.get();
        let accent = style.accent_or(theme.accent());
        for (index, bin) in data.bins.iter().enumerate() {
            let x0 = bounds.origin.x + self.map_x(bin.start);
            let x1 = bounds.origin.x + self.map_x(bin.end);
            let width = (x1 - x0 - BIN_GAP).max(1.0);
            let top = bounds.origin.y + self.map_y(bin.count as f64);
            let height = (baseline - top).max(if bin.count > 0 { 1.0 } else { 0.0 });
            if height <= 0.0 {
                continue;
            }
            let mut color = accent;
            if self.hovered == Some(index) {
                color = color.lighten(0.12);
            }
            let rect = Rect::new(Point::new(x0 + BIN_GAP / 2.0, top), size(width, height));
            let corner = (width / 4.0).min(3.0).min(height / 2.0);
            context.fill_rounded_rect(rect, corner, color);
            if selected == Some(index) {
                context.stroke_rounded_rect(rect, corner, 1.5, accent);
            } else if self.focused && self.cursor == Some(index) {
                context.stroke_rounded_rect(rect, corner, 1.0, accent.with_alpha(0.6));
            }
            if self.show_counts
                && let Some(layout) = self.count_labels.get(index)
            {
                context.draw_text(
                    layout.clone(),
                    Point::new(
                        x0 + BIN_GAP / 2.0 + (width - layout.size().width()) / 2.0,
                        top - layout.size().height() - 2.0,
                    ),
                );
            }
        }

        for &(value, ref layout) in &self.y_ticks {
            let y = bounds.origin.y + self.map_y(value);
            context.draw_text(
                layout.clone(),
                Point::new(
                    area.origin.x - 6.0 - layout.size().width(),
                    y - layout.size().height() / 2.0,
                ),
            );
        }
        for &(value, ref layout) in &self.x_ticks {
            let x = bounds.origin.x + self.map_x(value);
            context.draw_text(
                layout.clone(),
                Point::new(
                    x - layout.size().width() / 2.0,
                    area.origin.y + area.size.height() + 4.0,
                ),
            );
        }
        if self.focused {
            context.stroke_rounded_rect(bounds, radius, 1.5, accent.with_alpha(0.7));
        }
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                context.request_focus();
                context.capture_pointer(pointer.pointer_id);
                self.pressed = self
                    .bin_at(pointer.position)
                    .map(|index| (pointer.pointer_id, index));
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerMove(pointer) => {
                let hovered = self.bin_at(pointer.position);
                if hovered != self.hovered {
                    self.hovered = hovered;
                    context.request_redraw();
                }
                EventStatus::Handled
            }
            InputEvent::PointerLeave(_) => {
                if self.hovered.is_some() {
                    self.hovered = None;
                    context.request_redraw();
                }
                EventStatus::Handled
            }
            InputEvent::PointerUp(pointer) => {
                let Some((id, index)) = self.pressed.take() else {
                    return EventStatus::Ignored;
                };
                context.release_pointer(pointer.pointer_id);
                if id == pointer.pointer_id && self.bin_at(pointer.position) == Some(index) {
                    self.select(index, context);
                }
                EventStatus::Handled
            }
            InputEvent::PointerCancel(pointer) => {
                self.pressed = None;
                context.release_pointer(pointer.pointer_id);
                EventStatus::Handled
            }
            InputEvent::KeyDown(key) if !key.repeat => self.handle_key(key, context),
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
        let value = self
            .selected
            .get()
            .and_then(|index| self.bin(index))
            .map(|bin| {
                format!(
                    "{}..{}: {}",
                    format_tick(bin.start, 0.01),
                    format_tick(bin.end, 0.01),
                    bin.count
                )
            })
            .unwrap_or_default();
        let accessibility = Accessibility::new(AccessibilityRole::Table)
            .with_value(value)
            .with_states(AccessibilityState::FOCUSABLE);
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility,
        }
    }
}

impl Histogram {
    fn handle_key(
        &mut self,
        key: &drawen_core::KeyEvent,
        context: &mut EventContext<'_>,
    ) -> EventStatus {
        let count = self.bin_count();
        if count == 0 {
            return EventStatus::Ignored;
        }
        let current = self.cursor.or(self.selected.get()).unwrap_or(0);
        match key.key {
            Key::Named(NamedKey::ArrowLeft) => {
                self.select(current.saturating_sub(1), context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowRight) => {
                self.select((current + 1).min(count - 1), context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::Home) => {
                self.select(0, context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::End) => {
                self.select(count - 1, context);
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }
}

/// Bins finite `values` into `count` equal-width intervals over their extent.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn compute_bins(values: &[f64], count: usize) -> Vec<HistogramBin> {
    if values.is_empty() || count == 0 {
        return Vec::new();
    }
    let lo = values.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let (lo, hi) = if hi - lo <= f64::EPSILON {
        (lo - 0.5, hi + 0.5)
    } else {
        (lo, hi)
    };
    let width = (hi - lo) / count as f64;
    let mut counts = vec![0_u64; count];
    for &value in values {
        let index = (((value - lo) / width) as usize).min(count - 1);
        counts[index] += 1;
    }
    counts
        .iter()
        .enumerate()
        .map(|(index, &count)| {
            HistogramBin::new(
                lo + index as f64 * width,
                lo + (index + 1) as f64 * width,
                count,
            )
        })
        .collect()
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0)).expect("chart sizes are non-negative and finite")
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use drawen_core::{Modifiers, PointerButtons, PointerEvent};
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

    #[test]
    fn bins_cover_the_extent_and_count_every_sample() {
        let histogram = Histogram::new([0.0, 1.0, 1.5, 2.0, 9.0, f64::NAN], 3);
        assert_eq!(histogram.bin_count(), 3);
        let total: u64 = (0..3)
            .map(|index| histogram.bin(index).expect("bin exists").count())
            .sum();
        assert_eq!(total, 5);
        let first = histogram.bin(0).expect("first bin exists");
        let last = histogram.bin(2).expect("last bin exists");
        assert_eq!(first.start(), 0.0);
        assert_eq!(last.end(), 9.0);
        assert_eq!(last.count(), 1);
    }

    #[test]
    fn empty_values_produce_no_bins() {
        let histogram = Histogram::new([], 4);
        assert_eq!(histogram.bin_count(), 0);
    }

    #[test]
    fn paints_one_bar_per_nonempty_bin() {
        let mut runtime = UiRuntime::new(Histogram::new([0.0, 1.0, 1.0, 2.0], 2));
        runtime
            .layout(viewport(300.0, 200.0))
            .expect("histogram layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("histogram paint succeeds");
        let bars = list
            .commands()
            .iter()
            .filter(|command| {
                matches!(command, DisplayCommand::FillRoundedRect { rect, .. } if rect.size.width() < 200.0 && rect.size.height() > 2.0)
            })
            .count();
        assert_eq!(bars, 2);
    }

    #[test]
    fn clicking_a_bar_selects_its_bin() {
        let histogram = Histogram::new([0.0, 1.0, 1.0, 2.0], 2);
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = histogram.changed().subscribe({
            let observed = Rc::clone(&observed);
            move |selection| observed.borrow_mut().push(*selection)
        });
        let selected = histogram.selected();
        let mut runtime = UiRuntime::new(histogram);
        runtime
            .layout(viewport(300.0, 200.0))
            .expect("histogram layout succeeds");
        // The right half of the plot area is the second bin.
        let position = Point::new(250.0, 150.0);
        let down = InputEvent::PointerDown(pointer(position, Some(PointerButton::Primary)));
        let up = InputEvent::PointerUp(pointer(position, Some(PointerButton::Primary)));
        assert_eq!(runtime.dispatch_event(&down), EventStatus::Handled);
        assert_eq!(runtime.dispatch_event(&up), EventStatus::Handled);
        assert_eq!(selected.get(), Some(1));
        assert_eq!(*observed.borrow(), vec![Some(1)]);
    }

    #[test]
    fn handle_rebins_new_values() {
        let histogram = Histogram::new([0.0, 1.0], 2);
        let handle = histogram.handle();
        let mut runtime = UiRuntime::new(histogram);
        runtime
            .layout(viewport(300.0, 200.0))
            .expect("histogram layout succeeds");
        handle.set_values([0.0, 0.0, 0.0, 5.0]);
        runtime.invalidate_layout();
        runtime
            .layout(viewport(300.0, 200.0))
            .expect("histogram relayout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("histogram paint succeeds");
        assert!(
            list.commands()
                .iter()
                .any(|command| matches!(command, DisplayCommand::FillRoundedRect { .. }))
        );
    }

    #[test]
    fn pre_aggregated_bins_paint_as_given() {
        let histogram = Histogram::with_bins(vec![
            HistogramBin::new(0.0, 1.0, 3),
            HistogramBin::new(1.0, 2.0, 7),
        ]);
        assert_eq!(histogram.bin_count(), 2);
        assert_eq!(histogram.bin(1).expect("bin exists").count(), 7);
        let mut runtime = UiRuntime::new(histogram);
        runtime
            .layout(viewport(300.0, 200.0))
            .expect("histogram layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("histogram paint succeeds");
        let bars = list
            .commands()
            .iter()
            .filter(|command| {
                matches!(command, DisplayCommand::FillRoundedRect { rect, .. } if rect.size.width() < 200.0 && rect.size.height() > 2.0)
            })
            .count();
        assert_eq!(bars, 2);
    }
}
