use std::cell::RefCell;
use std::rc::Rc;

use drawen_core::{
    Color, Constraints, InputEvent, Key, NamedKey, Point, PointerButton, PointerId, Rect, Size,
};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityRole, AccessibilityState, DssStyle, EventContext, EventPhase,
    EventStatus, LayoutContext, LayoutResult, Property, PropertyRegistration, Signal, StyleTarget,
    UiEnvironment, Widget,
};

use crate::plot::{default_series_color, format_tick, nice_ticks, tick_step};

const DEFAULT_WIDTH: f32 = 360.0;
const DEFAULT_HEIGHT: f32 = 240.0;
const TICK_SPACING_Y: f32 = 48.0;
const BAR_FILL_FRACTION: f32 = 0.7;
const MAX_TICKS: usize = 64;

/// One categorical bar: a label and a finite value.
pub struct Bar {
    label: String,
    value: f64,
    color: Option<Color>,
}

impl Bar {
    /// Creates a bar named `label` with `value`.
    ///
    /// # Panics
    ///
    /// Panics when `value` is not finite.
    #[must_use]
    pub fn new(label: impl Into<String>, value: f64) -> Self {
        assert!(value.is_finite(), "bar value must be finite");
        Self {
            label: label.into(),
            value,
            color: None,
        }
    }

    /// Returns this bar with an explicit fill color.
    #[must_use]
    pub const fn with_color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }

    /// Returns the category label.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Returns the value.
    #[must_use]
    pub const fn value(&self) -> f64 {
        self.value
    }

    /// Returns the explicit fill color, when set.
    #[must_use]
    pub const fn color(&self) -> Option<Color> {
        self.color
    }
}

/// Bars shared between a [`BarChart`] and its [`BarChartHandle`].
struct BarData {
    bars: Vec<Bar>,
    revision: u64,
}

/// A UI-thread handle for replacing the bars of a retained [`BarChart`].
///
/// Write through the handle and call `UiRuntime::invalidate_layout` once per
/// batch, exactly like [`crate::VirtualListHandle`]. A selection beyond the
/// new bar count resolves to `None` on the next layout.
#[derive(Clone)]
pub struct BarChartHandle {
    data: Rc<RefCell<BarData>>,
}

impl BarChartHandle {
    /// Replaces every bar on the chart.
    pub fn set_bars(&self, bars: Vec<Bar>) {
        let mut data = self.data.borrow_mut();
        data.bars = bars;
        data.revision += 1;
    }
}

/// A categorical bar chart with a value axis and single selection.
///
/// Bars rise from the zero line; negative values hang below it. Clicking a
/// bar selects it, arrow keys move the selection, and `Home`/`End` jump to
/// the ends. The selection is a [`Property<Option<usize>>`]: bind application
/// state with `runtime.bind(&chart.selected(), &state.category)`.
/// [`Self::changed`] fires only on user interaction.
///
/// Category labels print under the bars; when they would overlap, the chart
/// prints every nth label so the axis stays readable. Enable
/// [`Self::with_values`] to print each value above its bar.
pub struct BarChart {
    data: Rc<RefCell<BarData>>,
    selected: Property<Option<usize>>,
    changed: Signal<Option<usize>>,
    show_values: bool,
    label: Option<String>,
    cursor: Option<usize>,
    hovered: Option<usize>,
    pressed: Option<(PointerId, usize)>,
    focused: bool,
    size: Size,
    area: Rect,
    range: (f64, f64),
    y_ticks: Vec<(f64, TextLayout)>,
    categories: Vec<TextLayout>,
    value_labels: Vec<TextLayout>,
    label_step: usize,
}

impl BarChart {
    /// Creates a chart over `bars`.
    #[must_use]
    pub fn new(bars: Vec<Bar>) -> Self {
        Self {
            data: Rc::new(RefCell::new(BarData { bars, revision: 0 })),
            selected: Property::new(None),
            changed: Signal::new(),
            show_values: false,
            label: None,
            cursor: None,
            hovered: None,
            pressed: None,
            focused: false,
            size: Size::ZERO,
            area: Rect::new(Point::ZERO, Size::ZERO),
            range: (0.0, 1.0),
            y_ticks: Vec::new(),
            categories: Vec::new(),
            value_labels: Vec::new(),
            label_step: 1,
        }
    }

    /// Returns this chart with each value printed above its bar.
    #[must_use]
    pub const fn with_values(mut self, enabled: bool) -> Self {
        self.show_values = enabled;
        self
    }

    /// Returns this chart with an accessible name.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns the selection property shared with this chart.
    ///
    /// Every write fires the property's `changed` signal; [`Self::changed`]
    /// fires only on user interaction. A selection beyond the bar count
    /// resolves to `None` on the next layout.
    pub fn selected(&self) -> Property<Option<usize>> {
        self.selected.clone()
    }

    /// Returns a signal emitted when the user selects a bar.
    #[must_use]
    pub fn changed(&self) -> Signal<Option<usize>> {
        self.changed.clone()
    }

    /// Returns a handle for replacing bars on the retained widget.
    #[must_use]
    pub fn handle(&self) -> BarChartHandle {
        BarChartHandle {
            data: Rc::clone(&self.data),
        }
    }

    /// Replaces every bar. Invalidate layout afterwards when the widget is
    /// retained by a runtime.
    pub fn set_bars(&mut self, bars: Vec<Bar>) {
        self.handle().set_bars(bars);
    }

    /// Selects a bar without emitting the user-only [`Self::changed`].
    /// `None` clears the selection; an out-of-range index resolves to `None`
    /// on the next layout.
    pub fn set_selected(&mut self, index: Option<usize>) {
        self.selected.set(index);
        self.cursor = index;
    }

    fn bar_count(&self) -> usize {
        self.data.borrow().bars.len()
    }

    fn slot_width(&self) -> f32 {
        let count = self.bar_count().max(1);
        #[allow(clippy::cast_precision_loss)]
        let count = count as f32;
        self.area.size.width() / count
    }

    fn bar_at(&self, position: Point) -> Option<usize> {
        if self.area.is_empty() || self.bar_count() == 0 {
            return None;
        }
        let x = position.x - self.area.origin.x;
        let y = position.y - self.area.origin.y;
        if x < 0.0 || y < 0.0 || x > self.area.size.width() || y > self.area.size.height() {
            return None;
        }
        let slot = self.slot_width();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let index = (x / slot).floor() as usize;
        (index < self.bar_count()).then_some(index)
    }

    fn select(&mut self, index: usize, context: &mut EventContext<'_>) {
        self.cursor = Some(index);
        if self.selected.set(Some(index)) {
            self.changed.emit(&Some(index));
        }
        context.request_redraw();
    }

    #[allow(clippy::cast_possible_truncation)]
    fn map_y(&self, value: f64) -> f32 {
        let (lo, hi) = self.range;
        let t = (value - lo) / (hi - lo);
        self.area.origin.y + self.area.size.height()
            - (t * f64::from(self.area.size.height())) as f32
    }

    fn relayout(&mut self, environment: &UiEnvironment, style: &DssStyle) {
        let theme = environment.theme();
        let font = environment.font_for(style);
        let foreground = style.foreground_or(theme.foreground());
        let muted = TextStyle::new_with_font(font.clone(), foreground.with_alpha(0.6));
        let text_style = TextStyle::new_with_font(font, foreground);

        // Prune stale selections before borrowing the data: the property's
        // changed signal may read the bars through a handle.
        let count = self.data.borrow().bars.len();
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
        let mut lo = 0.0_f64;
        let mut hi = 0.0_f64;
        for bar in &data.bars {
            lo = lo.min(bar.value);
            hi = hi.max(bar.value);
        }
        if hi - lo <= f64::EPSILON {
            let pad = (hi.abs() * 0.05).max(0.5);
            lo -= pad;
            hi += pad;
        }
        self.range = (lo, hi);

        let height_hint = if self.size.height() > 0.0 {
            self.size.height()
        } else {
            DEFAULT_HEIGHT
        };
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let target = ((height_hint / TICK_SPACING_Y) as usize).clamp(2, MAX_TICKS);
        let ticks = nice_ticks(lo, hi, target);
        let step = tick_step(&ticks, hi - lo);
        self.y_ticks = ticks
            .iter()
            .map(|&value| {
                (
                    value,
                    environment
                        .text_shaper()
                        .layout(&format_tick(value, step), &muted, None),
                )
            })
            .collect();
        self.categories = data
            .bars
            .iter()
            .map(|bar| environment.text_shaper().layout(bar.label(), &muted, None))
            .collect();
        self.value_labels = data
            .bars
            .iter()
            .map(|bar| {
                environment
                    .text_shaper()
                    .layout(&format_tick(bar.value, step), &text_style, None)
            })
            .collect();
    }
}

impl Widget for BarChart {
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
        StyleTarget::new("bar-chart")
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
            .categories
            .iter()
            .map(|layout| layout.size().height())
            .fold(0.0_f32, f32::max)
            + 8.0;
        let top = if self.show_values {
            self.value_labels
                .iter()
                .map(|layout| layout.size().height())
                .fold(0.0_f32, f32::max)
                + 6.0
        } else {
            8.0
        };
        let area_width = (self.size.width() - left - 8.0).max(0.0);
        let area_height = (self.size.height() - top - bottom).max(0.0);
        self.area = Rect::new(Point::new(left, top), size(area_width, area_height));

        // Skip category labels that would overlap their neighbors.
        let slot = self.slot_width();
        let widest = self
            .categories
            .iter()
            .map(|layout| layout.size().width())
            .fold(0.0_f32, f32::max);
        self.label_step = if slot > 0.0 && widest > slot {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let step = (widest / slot).ceil() as usize;
            step.max(1)
        } else {
            1
        };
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
        let foreground = style.foreground_or(theme.foreground());
        let grid_color = theme.border();
        for &(value, _) in &self.y_ticks {
            let y = bounds.origin.y + self.map_y(value);
            context.fill_rect(
                Rect::new(Point::new(area.origin.x, y), size(area.size.width(), 1.0)),
                grid_color,
            );
        }
        let zero_y = bounds.origin.y + self.map_y(0.0);
        context.fill_rect(
            Rect::new(
                Point::new(area.origin.x, zero_y),
                size(area.size.width(), 1.0),
            ),
            foreground.with_alpha(foreground.alpha * 0.45),
        );

        let data = self.data.borrow();
        let slot = self.slot_width();
        let selected = self.selected.get();
        for (index, bar) in data.bars.iter().enumerate() {
            let bar_width = (slot * BAR_FILL_FRACTION).max(1.0);
            let x = area.origin.x + index_as_f32(index) * slot + (slot - bar_width) / 2.0;
            let value_y = bounds.origin.y + self.map_y(bar.value);
            let top = value_y.min(zero_y);
            let height = (value_y - zero_y).abs().max(1.0);
            let mut color = bar
                .color
                .unwrap_or_else(|| default_series_color(theme.accent(), index));
            if self.hovered == Some(index) {
                color = color.lighten(0.12);
            }
            let rect = Rect::new(Point::new(x, top), size(bar_width, height));
            let corner = (bar_width / 4.0).min(3.0).min(height / 2.0);
            context.fill_rounded_rect(rect, corner, color);
            if selected == Some(index) {
                context.stroke_rounded_rect(rect, corner, 1.5, theme.accent());
            } else if self.focused && self.cursor == Some(index) {
                context.stroke_rounded_rect(rect, corner, 1.0, theme.accent().with_alpha(0.6));
            }
            if self.show_values
                && let Some(layout) = self.value_labels.get(index)
            {
                let y = if bar.value >= 0.0 {
                    top - layout.size().height() - 2.0
                } else {
                    top + height + 2.0
                };
                context.draw_text(
                    layout.clone(),
                    Point::new(x + (bar_width - layout.size().width()) / 2.0, y),
                );
            }
            if index.is_multiple_of(self.label_step)
                && let Some(layout) = self.categories.get(index)
            {
                context.draw_text(
                    layout.clone(),
                    Point::new(
                        area.origin.x
                            + index_as_f32(index) * slot
                            + (slot - layout.size().width()) / 2.0,
                        area.origin.y + area.size.height() + 4.0,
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
                context.request_focus();
                context.capture_pointer(pointer.pointer_id);
                self.pressed = self
                    .bar_at(pointer.position)
                    .map(|index| (pointer.pointer_id, index));
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerMove(pointer) => {
                let hovered = self.bar_at(pointer.position);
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
                if id == pointer.pointer_id && self.bar_at(pointer.position) == Some(index) {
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
            .and_then(|index| {
                self.data
                    .borrow()
                    .bars
                    .get(index)
                    .map(|bar| format!("{}: {}", bar.label(), format_tick(bar.value, 0.01)))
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

impl BarChart {
    fn handle_key(
        &mut self,
        key: &drawen_core::KeyEvent,
        context: &mut EventContext<'_>,
    ) -> EventStatus {
        let count = self.bar_count();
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

#[allow(clippy::cast_precision_loss)]
fn index_as_f32(index: usize) -> f32 {
    index as f32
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

    fn sample_chart() -> BarChart {
        BarChart::new(vec![
            Bar::new("Alpha", 3.0),
            Bar::new("Beta", -1.0),
            Bar::new("Gamma", 5.0),
        ])
    }

    #[test]
    fn paints_one_bar_per_category() {
        let mut runtime = UiRuntime::new(sample_chart());
        runtime
            .layout(viewport(300.0, 200.0))
            .expect("chart layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("chart paint succeeds");
        let bars = list
            .commands()
            .iter()
            .filter(|command| {
                matches!(command, DisplayCommand::FillRoundedRect { rect, .. } if rect.size.width() < 100.0 && rect.size.height() > 2.0)
            })
            .count();
        assert_eq!(bars, 3);
    }

    #[test]
    fn clicking_a_bar_selects_it_and_emits_changed() {
        let chart = sample_chart();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = chart.changed().subscribe({
            let observed = Rc::clone(&observed);
            move |selection| observed.borrow_mut().push(*selection)
        });
        let selected = chart.selected();
        let mut runtime = UiRuntime::new(chart);
        runtime
            .layout(viewport(300.0, 200.0))
            .expect("chart layout succeeds");
        // The second slot starts a third of the way across the plot area.
        let position = Point::new(160.0, 100.0);
        let down = InputEvent::PointerDown(pointer(position, Some(PointerButton::Primary)));
        let up = InputEvent::PointerUp(pointer(position, Some(PointerButton::Primary)));
        assert_eq!(runtime.dispatch_event(&down), EventStatus::Handled);
        assert_eq!(runtime.dispatch_event(&up), EventStatus::Handled);
        assert_eq!(selected.get(), Some(1));
        assert_eq!(*observed.borrow(), vec![Some(1)]);
    }

    #[test]
    fn arrow_keys_move_the_selection() {
        let chart = sample_chart();
        let selected = chart.selected();
        let mut runtime = UiRuntime::new(chart);
        runtime
            .layout(viewport(300.0, 200.0))
            .expect("chart layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("chart accepts focus");
        let right = InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(NamedKey::ArrowRight),
            code: drawen_core::KeyCode::Platform(0),
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        assert_eq!(runtime.dispatch_event(&right), EventStatus::Handled);
        assert_eq!(selected.get(), Some(1));
        let end = InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(NamedKey::End),
            code: drawen_core::KeyCode::Platform(0),
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        assert_eq!(runtime.dispatch_event(&end), EventStatus::Handled);
        assert_eq!(selected.get(), Some(2));
    }

    #[test]
    fn handle_replaces_bars_and_prunes_the_selection() {
        let chart = sample_chart();
        let handle = chart.handle();
        let selected = chart.selected();
        let mut runtime = UiRuntime::new(chart);
        runtime
            .layout(viewport(300.0, 200.0))
            .expect("chart layout succeeds");
        selected.set(Some(2));
        handle.set_bars(vec![Bar::new("Only", 1.0)]);
        runtime.invalidate_layout();
        runtime
            .layout(viewport(300.0, 200.0))
            .expect("chart relayout succeeds");
        assert_eq!(selected.get(), None);
    }

    #[test]
    fn bound_selection_follows_state() {
        let state = Property::new(Some(1_usize));
        let chart = sample_chart();
        let selected = chart.selected();
        let mut runtime = UiRuntime::new(chart);
        let _binding = runtime.bind(&selected, &state);
        runtime
            .layout(viewport(300.0, 200.0))
            .expect("chart layout succeeds");
        assert_eq!(selected.get(), Some(1));
        state.set(Some(0));
        assert_eq!(selected.get(), Some(0));
    }

    #[test]
    fn negative_values_hang_below_the_zero_line() {
        let chart = BarChart::new(vec![Bar::new("Down", -4.0), Bar::new("Up", 2.0)]);
        let mut runtime = UiRuntime::new(chart);
        runtime
            .layout(viewport(300.0, 200.0))
            .expect("chart layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("chart paint succeeds");
        let bars: Vec<Rect> = list
            .commands()
            .iter()
            .filter_map(|command| match command {
                DisplayCommand::FillRoundedRect { rect, .. }
                    if rect.size.width() < 100.0 && rect.size.height() > 2.0 =>
                {
                    Some(*rect)
                }
                _ => None,
            })
            .collect();
        assert_eq!(bars.len(), 2);
        // The negative bar starts below where the positive bar ends.
        assert!(bars[0].origin.y > bars[1].origin.y);
    }
}
