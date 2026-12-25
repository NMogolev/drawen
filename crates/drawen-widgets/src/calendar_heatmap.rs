//! A calendar heatmap: GitHub-style day cells in Monday-first week columns.

use std::cell::RefCell;
use std::collections::BTreeMap;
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

use crate::date_picker::Date;
use crate::heatmap::{heat_color, heat_fraction, heat_range};
use crate::plot::format_tick;

/// Default day-cell side when the offered space is unbounded.
const DEFAULT_SIDE: f32 = 12.0;
/// Largest day-cell side; bigger cells waste space on a year grid.
const MAX_SIDE: f32 = 20.0;
/// Gap between day cells.
const GAP: f32 = 3.0;
/// Corner radius of a day cell.
const CELL_RADIUS: f32 = 2.0;
/// Short month names for the column headers.
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
/// The labeled weekday rows: Monday, Wednesday, Friday.
const WEEKDAY_ROWS: [(usize, &str); 3] = [(0, "Mon"), (2, "Wed"), (4, "Fri")];

/// Day values shared between a [`CalendarHeatmap`] and its handle.
struct CalendarData {
    start: Date,
    end: Date,
    values: BTreeMap<i32, f64>,
    revision: u64,
}

/// A UI-thread handle for replacing the values of a retained
/// [`CalendarHeatmap`].
///
/// Write through the handle and call `UiRuntime::invalidate_layout` once per
/// batch. Days outside the range are ignored; `NaN` values paint as empty.
#[derive(Clone)]
pub struct CalendarHeatmapHandle {
    data: Rc<RefCell<CalendarData>>,
}

impl CalendarHeatmapHandle {
    /// Replaces every day value.
    pub fn set_values(&self, values: Vec<(Date, f64)>) {
        let mut data = self.data.borrow_mut();
        data.values = values
            .into_iter()
            .map(|(date, value)| (date.to_days(), value))
            .collect();
        data.revision += 1;
    }
}

/// A calendar heatmap over an explicit inclusive date range.
///
/// Weeks run left to right as columns, Monday-first rows top to bottom; days
/// outside the range paint nothing. Each day colors between a low and a high
/// color by its value's position in the range — auto-derived from the finite
/// values, or fixed with [`Self::with_range`]. Missing days and `NaN` values
/// paint as empty. Month names label the columns where the month changes;
/// Monday, Wednesday, and Friday label the rows.
///
/// Clicking a day selects it, left/right arrows move a day, up/down a week,
/// and `Home`/`End` jump to the range ends, all clamped to the range. The
/// selection is a [`Property<Option<Date>>`]: bind application state with
/// `runtime.bind(&calendar.selected(), &state.day)`. [`Self::changed`] fires
/// only on user interaction. The widget never reads the platform clock: the
/// range and values come from the application.
///
/// Day cells paint as native rounded rects — one command per day, no raster —
/// so the grid is not virtualized: keep the range to a few years. Data
/// updates go through the cloneable [`CalendarHeatmapHandle`] followed by
/// `runtime.invalidate_layout()`.
pub struct CalendarHeatmap {
    data: Rc<RefCell<CalendarData>>,
    selected: Property<Option<Date>>,
    changed: Signal<Option<Date>>,
    low: Option<Color>,
    high: Option<Color>,
    range: Option<(f64, f64)>,
    label: Option<String>,
    cursor: Option<Date>,
    hovered: Option<Date>,
    pressed: Option<(PointerId, Date)>,
    focused: bool,
    size: Size,
    /// The first cell's origin in local coordinates.
    grid: Point,
    side: f32,
    pitch: f32,
    first_monday: Date,
    weeks: usize,
    resolved_range: (f64, f64),
    month_labels: Vec<(usize, TextLayout)>,
    weekday_labels: Vec<(usize, TextLayout)>,
}

impl CalendarHeatmap {
    /// Creates a calendar heatmap over the inclusive `start..=end` range.
    ///
    /// # Panics
    ///
    /// Panics when `start > end`.
    #[must_use]
    pub fn new(start: Date, end: Date) -> Self {
        assert!(start <= end, "calendar heatmap range must be increasing");
        let first_monday = start
            .add_days(-i32::from(start.weekday()))
            .expect("the supported year range covers the first Monday");
        Self {
            data: Rc::new(RefCell::new(CalendarData {
                start,
                end,
                values: BTreeMap::new(),
                revision: 0,
            })),
            selected: Property::new(None),
            changed: Signal::new(),
            low: None,
            high: None,
            range: None,
            label: None,
            cursor: None,
            hovered: None,
            pressed: None,
            focused: false,
            size: Size::ZERO,
            grid: Point::ZERO,
            side: DEFAULT_SIDE,
            pitch: DEFAULT_SIDE + GAP,
            first_monday,
            weeks: 0,
            resolved_range: (0.0, 1.0),
            month_labels: Vec::new(),
            weekday_labels: Vec::new(),
        }
    }

    /// Creates a calendar heatmap over `start..=end` with day values.
    ///
    /// # Panics
    ///
    /// Panics when `start > end`.
    #[must_use]
    pub fn with_values(start: Date, end: Date, values: Vec<(Date, f64)>) -> Self {
        let mut calendar = Self::new(start, end);
        calendar.set_values(values);
        calendar
    }

    /// Returns this calendar with explicit low and high colors.
    #[must_use]
    pub const fn with_colors(mut self, low: Color, high: Color) -> Self {
        self.low = Some(low);
        self.high = Some(high);
        self
    }

    /// Returns this calendar with a fixed value range. A non-finite or
    /// non-increasing range falls back to the auto range.
    #[must_use]
    pub fn with_range(mut self, lo: f64, hi: f64) -> Self {
        self.range = if lo.is_finite() && hi.is_finite() && lo < hi {
            Some((lo, hi))
        } else {
            None
        };
        self
    }

    /// Returns this calendar with an accessible name.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns the selection property shared with this calendar.
    ///
    /// Every write fires the property's `changed` signal; [`Self::changed`]
    /// fires only on user interaction. A selection outside the range resolves
    /// to `None` on the next layout.
    pub fn selected(&self) -> Property<Option<Date>> {
        self.selected.clone()
    }

    /// Returns a signal emitted when the user selects a day.
    #[must_use]
    pub fn changed(&self) -> Signal<Option<Date>> {
        self.changed.clone()
    }

    /// Returns a handle for replacing day values on the retained widget.
    #[must_use]
    pub fn handle(&self) -> CalendarHeatmapHandle {
        CalendarHeatmapHandle {
            data: Rc::clone(&self.data),
        }
    }

    /// Replaces every day value. Invalidate layout afterwards when the
    /// widget is retained by a runtime.
    pub fn set_values(&mut self, values: Vec<(Date, f64)>) {
        self.handle().set_values(values);
    }

    /// Selects a day without emitting the user-only [`Self::changed`].
    /// `None` clears the selection; a day outside the range resolves to
    /// `None` on the next layout.
    pub fn set_selected(&mut self, day: Option<Date>) {
        self.selected.set(day);
        self.cursor = day;
    }

    /// Returns the number of week columns.
    #[must_use]
    pub const fn weeks(&self) -> usize {
        self.weeks
    }

    fn bounds(&self) -> (Date, Date) {
        let data = self.data.borrow();
        (data.start, data.end)
    }

    fn value_at(&self, day: Date) -> f64 {
        self.data
            .borrow()
            .values
            .get(&day.to_days())
            .copied()
            .unwrap_or(f64::NAN)
    }

    fn day_at(&self, position: Point) -> Option<Date> {
        let dx = position.x - self.grid.x;
        let dy = position.y - self.grid.y;
        if dx < 0.0 || dy < 0.0 || self.pitch <= 0.0 {
            return None;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let week = (dx / self.pitch) as usize;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let row = (dy / self.pitch) as usize;
        if week >= self.weeks || row >= 7 {
            return None;
        }
        if dx - usize_to_f32(week) * self.pitch > self.side
            || dy - usize_to_f32(row) * self.pitch > self.side
        {
            return None;
        }
        let day = self
            .first_monday
            .add_days(i32::try_from(week * 7 + row).ok()?)?;
        let (start, end) = self.bounds();
        if day < start || day > end {
            return None;
        }
        Some(day)
    }

    fn select(&mut self, day: Date, context: &mut EventContext<'_>) {
        self.cursor = Some(day);
        if self.selected.set(Some(day)) {
            self.changed.emit(&Some(day));
        }
        context.request_redraw();
    }

    fn relayout(&mut self, environment: &UiEnvironment, style: &DssStyle) {
        let (start, end) = self.bounds();
        // Prune stale selections before borrowing the data: the property's
        // changed signal may read the values through a handle.
        if self
            .selected
            .get()
            .is_some_and(|day| day < start || day > end)
        {
            self.selected.set(None);
        }
        if self.cursor.is_some_and(|day| day < start || day > end) {
            self.cursor = None;
        }
        if self.hovered.is_some_and(|day| day < start || day > end) {
            self.hovered = None;
        }

        let span = end.to_days() - self.first_monday.to_days() + 1;
        self.weeks = usize::try_from((span + 6) / 7).unwrap_or(0);

        let theme = environment.theme();
        let font = environment.font_for(style);
        let foreground = style.foreground_or(theme.foreground());
        let muted = TextStyle::new_with_font(font, foreground.with_alpha(0.6));

        let data = self.data.borrow();
        self.resolved_range = self
            .range
            .unwrap_or_else(|| heat_range(data.values.values()));
        self.month_labels.clear();
        let mut prev_month = 0_u8;
        for week in 0..self.weeks {
            let monday = self
                .first_monday
                .add_days(i32::try_from(week * 7).unwrap_or(i32::MAX))
                .unwrap_or(end);
            let first_visible = monday.max(start);
            if first_visible > end {
                break;
            }
            let month = first_visible.month();
            if month != prev_month {
                let name = MONTHS[usize::from(month - 1)];
                self.month_labels
                    .push((week, environment.text_shaper().layout(name, &muted, None)));
                prev_month = month;
            }
        }
        self.weekday_labels = WEEKDAY_ROWS
            .iter()
            .map(|&(row, name)| (row, environment.text_shaper().layout(name, &muted, None)))
            .collect();
    }
}

impl Widget for CalendarHeatmap {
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
        StyleTarget::new("calendar-heatmap")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        self.relayout(context.environment(), &style);
        let left = self
            .weekday_labels
            .iter()
            .map(|(_, layout)| layout.size().width())
            .fold(0.0_f32, f32::max)
            + 6.0;
        let top = self
            .month_labels
            .iter()
            .map(|(_, layout)| layout.size().height())
            .fold(0.0_f32, f32::max)
            + 4.0;

        let max = constraints.max();
        let (width, height, side, pitch) = if max.width().is_finite() {
            let avail_w = (max.width() - left - 4.0).max(0.0);
            let avail_h = if max.height().is_finite() {
                Some((max.height() - top - 4.0).max(0.0))
            } else {
                None
            };
            let (side, pitch) = if self.weeks == 0 {
                (DEFAULT_SIDE, DEFAULT_SIDE + GAP)
            } else {
                let pitch_w = avail_w / usize_to_f32(self.weeks);
                let pitch_cap = avail_h.map_or(pitch_w, |h| pitch_w.min(h / 7.0));
                let max_side = if avail_h.is_some() {
                    MAX_SIDE
                } else {
                    DEFAULT_SIDE
                };
                if pitch_cap >= GAP + 1.0 {
                    let side = (pitch_cap - GAP).min(max_side);
                    (side, side + GAP)
                } else {
                    let gap = (pitch_cap * 0.2).min(GAP);
                    let side = (pitch_cap - gap).max(0.0).min(max_side);
                    (side, side + gap)
                }
            };
            let height = if max.height().is_finite() {
                max.height()
            } else {
                top + 7.0 * pitch + 4.0
            };
            (max.width(), height, side, pitch)
        } else {
            let side = DEFAULT_SIDE;
            let pitch = side + GAP;
            let grid_right = left + usize_to_f32(self.weeks) * pitch;
            // The last month label starts at its week column and may extend
            // past the final cell; reserve room so it is never clipped.
            let label_right = self
                .month_labels
                .last()
                .map_or(grid_right, |(week, layout)| {
                    left + usize_to_f32(*week) * pitch + layout.size().width()
                });
            (
                grid_right.max(label_right) + 4.0,
                top + 7.0 * pitch + 4.0,
                side,
                pitch,
            )
        };
        self.side = side;
        self.pitch = pitch;
        self.grid = Point::new(left, top);
        self.size = constraints.constrain(size(width, height));
        LayoutResult::new(self.size)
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
        if self.weeks == 0 {
            return;
        }
        let accent = style.accent_or(theme.accent());
        let foreground = style.foreground_or(theme.foreground());
        let low = self.low.unwrap_or_else(|| foreground.with_alpha(0.08));
        let high = self.high.unwrap_or(accent);
        let empty = foreground.with_alpha(0.06);
        let (lo, hi) = self.resolved_range;
        let grid_x = bounds.origin.x + self.grid.x;
        let grid_y = bounds.origin.y + self.grid.y;
        let (start, end) = self.bounds();

        context.with_clip(bounds, |context| {
            for &(week, ref layout) in &self.month_labels {
                let x = (grid_x + usize_to_f32(week) * self.pitch)
                    .min(bounds.origin.x + bounds.size.width() - layout.size().width() - 2.0)
                    .max(bounds.origin.x + 2.0);
                context.draw_text(
                    layout.clone(),
                    Point::new(
                        x,
                        bounds.origin.y + (self.grid.y - layout.size().height()) / 2.0,
                    ),
                );
            }
            for &(row, ref layout) in &self.weekday_labels {
                context.draw_text(
                    layout.clone(),
                    Point::new(
                        bounds.origin.x + (self.grid.x - 4.0 - layout.size().width()).max(0.0),
                        grid_y
                            + usize_to_f32(row) * self.pitch
                            + (self.side - layout.size().height()) / 2.0,
                    ),
                );
            }

            let selected = self.selected.get();
            for week in 0..self.weeks {
                for row in 0..7_usize {
                    let Some(day) = self
                        .first_monday
                        .add_days(i32::try_from(week * 7 + row).unwrap_or(i32::MAX))
                    else {
                        continue;
                    };
                    if day < start || day > end {
                        continue;
                    }
                    let rect = Rect::new(
                        Point::new(
                            grid_x + usize_to_f32(week) * self.pitch,
                            grid_y + usize_to_f32(row) * self.pitch,
                        ),
                        size(self.side, self.side),
                    );
                    let value = self.value_at(day);
                    let mut color = if value.is_finite() {
                        heat_color(low, high, heat_fraction(value, lo, hi))
                    } else {
                        empty
                    };
                    if self.hovered == Some(day) {
                        color = color.lighten(0.12);
                    }
                    context.fill_rounded_rect(rect, CELL_RADIUS, color);
                    if selected == Some(day) {
                        context.stroke_rounded_rect(rect, CELL_RADIUS, 1.5, accent);
                    } else if self.focused && self.cursor == Some(day) {
                        context.stroke_rounded_rect(rect, CELL_RADIUS, 1.0, accent.with_alpha(0.6));
                    }
                }
            }
        });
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
                    .day_at(pointer.position)
                    .map(|day| (pointer.pointer_id, day));
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerMove(pointer) => {
                let hovered = self.day_at(pointer.position);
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
                let Some((id, day)) = self.pressed.take() else {
                    return EventStatus::Ignored;
                };
                context.release_pointer(pointer.pointer_id);
                if id == pointer.pointer_id && self.day_at(pointer.position) == Some(day) {
                    self.select(day, context);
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
            .map(|day| {
                let value = self.value_at(day);
                let step = (self.resolved_range.1 - self.resolved_range.0) / 100.0;
                let formatted = if value.is_finite() {
                    format_tick(value, step)
                } else {
                    "empty".to_string()
                };
                format!("{day}: {formatted}")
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

impl CalendarHeatmap {
    fn handle_key(
        &mut self,
        key: &drawen_core::KeyEvent,
        context: &mut EventContext<'_>,
    ) -> EventStatus {
        let (start, end) = self.bounds();
        let current = self.cursor.or(self.selected.get()).unwrap_or(start);
        let delta = match key.key {
            Key::Named(NamedKey::ArrowLeft) => -1,
            Key::Named(NamedKey::ArrowRight) => 1,
            Key::Named(NamedKey::ArrowUp) => -7,
            Key::Named(NamedKey::ArrowDown) => 7,
            Key::Named(NamedKey::Home) => {
                self.select(start, context);
                return EventStatus::Handled;
            }
            Key::Named(NamedKey::End) => {
                self.select(end, context);
                return EventStatus::Handled;
            }
            _ => return EventStatus::Ignored,
        };
        let days = (current.to_days() + delta).clamp(start.to_days(), end.to_days());
        if let Some(day) = Date::from_days(days) {
            self.select(day, context);
        }
        EventStatus::Handled
    }
}

#[allow(clippy::cast_precision_loss)]
fn usize_to_f32(value: usize) -> f32 {
    value as f32
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0)).expect("calendar sizes are non-negative and finite")
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use drawen_core::{Modifiers, PointerButtons, PointerEvent};
    use drawen_render::{DisplayCommand, DisplayList};
    use drawen_ui::UiRuntime;

    use super::*;

    fn date(year: i32, month: u8, day: u8) -> Date {
        Date::new(year, month, day).expect("valid test date")
    }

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

    fn year_calendar() -> CalendarHeatmap {
        CalendarHeatmap::new(date(2024, 1, 1), date(2024, 12, 31))
    }

    fn key_event(key: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(key),
            code: drawen_core::KeyCode::Platform(0),
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    fn painted(calendar: CalendarHeatmap, width: f32, height: f32) -> (UiRuntime, DisplayList) {
        let mut runtime = UiRuntime::new(calendar);
        runtime
            .layout(viewport(width, height))
            .expect("calendar layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("calendar paint succeeds");
        (runtime, list)
    }

    fn day_cells(list: &DisplayList) -> Vec<Rect> {
        list.commands()
            .iter()
            .filter_map(|command| match command {
                DisplayCommand::FillRoundedRect { rect, .. }
                    if rect.size.width() <= MAX_SIDE && rect.size.width() >= 2.0 =>
                {
                    Some(*rect)
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_leap_year_paints_one_cell_per_day_in_53_weeks() {
        let (_, list) = painted(year_calendar(), 1400.0, 300.0);
        assert_eq!(day_cells(&list).len(), 366);
        let labels = list
            .commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::DrawText { .. }))
            .count();
        assert_eq!(labels, 12 + 3, "twelve months plus Mon/Wed/Fri");
    }

    #[test]
    fn clicking_a_day_selects_it_and_emits_changed() {
        let calendar = year_calendar();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = calendar.changed().subscribe({
            let observed = Rc::clone(&observed);
            move |selection| observed.borrow_mut().push(*selection)
        });
        let selected = calendar.selected();
        let (mut runtime, list) = painted(calendar, 1400.0, 300.0);
        // 2024-01-01 is a Monday, so 2024-01-10 is week 1, row 2: cell 9.
        let target = day_cells(&list)[9];
        let position = Point::new(
            target.origin.x + target.size.width() / 2.0,
            target.origin.y + target.size.height() / 2.0,
        );
        let down = InputEvent::PointerDown(pointer(position, Some(PointerButton::Primary)));
        let up = InputEvent::PointerUp(pointer(position, Some(PointerButton::Primary)));
        assert_eq!(runtime.dispatch_event(&down), EventStatus::Handled);
        assert_eq!(runtime.dispatch_event(&up), EventStatus::Handled);
        assert_eq!(selected.get(), Some(date(2024, 1, 10)));
        assert_eq!(*observed.borrow(), vec![Some(date(2024, 1, 10))]);
    }

    #[test]
    fn arrow_keys_move_by_day_and_week_clamped_to_the_range() {
        let calendar = year_calendar();
        let selected = calendar.selected();
        let (mut runtime, _) = painted(calendar, 1400.0, 300.0);
        runtime
            .focus_widget(runtime.root())
            .expect("calendar accepts focus");
        runtime.dispatch_event(&key_event(NamedKey::ArrowRight));
        assert_eq!(selected.get(), Some(date(2024, 1, 2)));
        runtime.dispatch_event(&key_event(NamedKey::ArrowDown));
        assert_eq!(selected.get(), Some(date(2024, 1, 9)));
        runtime.dispatch_event(&key_event(NamedKey::ArrowUp));
        assert_eq!(selected.get(), Some(date(2024, 1, 2)));
        runtime.dispatch_event(&key_event(NamedKey::Home));
        assert_eq!(selected.get(), Some(date(2024, 1, 1)));
        runtime.dispatch_event(&key_event(NamedKey::ArrowLeft));
        assert_eq!(selected.get(), Some(date(2024, 1, 1)), "clamped at start");
        runtime.dispatch_event(&key_event(NamedKey::End));
        assert_eq!(selected.get(), Some(date(2024, 12, 31)));
        runtime.dispatch_event(&key_event(NamedKey::ArrowRight));
        assert_eq!(selected.get(), Some(date(2024, 12, 31)), "clamped at end");
    }

    #[test]
    fn days_outside_the_range_paint_nothing_and_select_nothing() {
        // 2024-01-10 is a Wednesday; the grid starts Monday 2024-01-08.
        let calendar = CalendarHeatmap::new(date(2024, 1, 10), date(2024, 1, 20));
        let selected = calendar.selected();
        let (mut runtime, list) = painted(calendar, 400.0, 200.0);
        let cells = day_cells(&list);
        assert_eq!(cells.len(), 11, "only the in-range days paint");
        // The first painted cell is 2024-01-10; the gap before it is empty.
        let first = cells[0];
        let before = Point::new(first.origin.x - 8.0, first.origin.y + 2.0);
        let down = InputEvent::PointerDown(pointer(before, Some(PointerButton::Primary)));
        let up = InputEvent::PointerUp(pointer(before, Some(PointerButton::Primary)));
        runtime.dispatch_event(&down);
        runtime.dispatch_event(&up);
        assert_eq!(selected.get(), None);
    }

    #[test]
    fn values_map_onto_the_color_scale() {
        let low = Color::rgba8(20, 20, 20, 255);
        let high = Color::rgba8(200, 40, 40, 255);
        let calendar = CalendarHeatmap::with_values(
            date(2024, 1, 1),
            date(2024, 1, 7),
            vec![(date(2024, 1, 1), 0.0), (date(2024, 1, 7), 10.0)],
        )
        .with_colors(low, high);
        let (_, list) = painted(calendar, 400.0, 200.0);
        let fills: Vec<Color> = list
            .commands()
            .iter()
            .filter_map(|command| match command {
                DisplayCommand::FillRoundedRect { color, rect, .. }
                    if rect.size.width() <= MAX_SIDE && rect.size.width() >= 2.0 =>
                {
                    Some(*color)
                }
                _ => None,
            })
            .collect();
        assert_eq!(fills.len(), 7);
        assert_eq!(fills[0], low, "the minimum maps to the low color");
        assert_eq!(fills[6], high, "the maximum maps to the high color");
    }

    #[test]
    fn handle_replaces_values_and_out_of_range_selections_prune() {
        let calendar = year_calendar();
        let handle = calendar.handle();
        let selected = calendar.selected();
        let (mut runtime, _) = painted(calendar, 1400.0, 300.0);
        handle.set_values(vec![(date(2024, 6, 1), 5.0)]);
        selected.set(Some(date(2025, 1, 1)));
        runtime.invalidate_layout();
        runtime
            .layout(viewport(1400.0, 300.0))
            .expect("calendar relayout succeeds");
        assert_eq!(selected.get(), None);
    }

    #[test]
    fn bound_selection_follows_state() {
        let state = Property::new(Some(date(2024, 3, 5)));
        let calendar = year_calendar();
        let selected = calendar.selected();
        let mut runtime = UiRuntime::new(calendar);
        let _binding = runtime.bind(&selected, &state);
        runtime
            .layout(viewport(1400.0, 300.0))
            .expect("calendar layout succeeds");
        assert_eq!(selected.get(), Some(date(2024, 3, 5)));
        state.set(Some(date(2024, 7, 20)));
        assert_eq!(selected.get(), Some(date(2024, 7, 20)));
    }

    #[test]
    fn week_count_covers_partial_weeks() {
        let mut calendar = CalendarHeatmap::new(date(2024, 1, 10), date(2024, 1, 20));
        let environment = UiEnvironment::default();
        calendar.relayout(&environment, &DssStyle::default());
        assert_eq!(calendar.weeks(), 2);
        let mut single = CalendarHeatmap::new(date(2024, 1, 1), date(2024, 1, 1));
        single.relayout(&environment, &DssStyle::default());
        assert_eq!(single.weeks(), 1);
    }

    #[test]
    fn finite_width_with_unbounded_height_shrinks_cells_to_fit() {
        let calendar = year_calendar();
        let mut runtime = UiRuntime::new(calendar);
        let narrow = Constraints::new(Size::ZERO, size(240.0, f32::INFINITY)).expect("constraints");
        runtime.layout(narrow).expect("layout succeeds");
        let root = runtime
            .widget_as::<CalendarHeatmap>(runtime.root())
            .expect("root is CalendarHeatmap");
        let grid_right = root.grid.x + usize_to_f32(root.weeks) * root.pitch;
        assert!(
            grid_right <= 240.0,
            "grid_right {grid_right} exceeded narrow width 240.0"
        );
    }
}
