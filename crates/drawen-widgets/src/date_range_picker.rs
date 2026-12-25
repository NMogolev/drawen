//! A month calendar for picking an inclusive start–end date range.

use drawen_core::{
    Constraints, InputEvent, Key, NamedKey, Point, PointerButton, PointerId, Rect, Size,
};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, DssStyle, EventContext, EventPhase, EventStatus, LayoutContext,
    LayoutResult, Property, PropertyRegistration, Signal, StyleTarget, UiEnvironment, Widget,
};

use crate::date_picker::{
    Cell, Date, GRID_COLUMNS, GRID_ROWS, HEADER_HEIGHT, MONTHS, WEEKDAY_HEIGHT, WEEKDAYS,
    paint_horizontal_arrow,
};

const DEFAULT_WIDTH: f32 = 280.0;
const DEFAULT_HEIGHT: f32 = 248.0;

/// A month calendar for picking an inclusive date range.
///
/// The grid mirrors [`crate::DatePicker`]: Monday-first weeks, header arrows
/// and `PageUp`/`PageDown` to page months, arrow keys to move the cursor by a
/// day or a week. Selection takes two picks: the first click or Enter anchors
/// the start (highlighted while pending), the second completes the range and
/// emits [`Self::changed`]. Picking the earlier day second swaps the ends, so
/// the stored range is always ordered. Escape cancels a pending anchor.
///
/// The range is a [`Property<Option<(Date, Date)>>`]: bind application state
/// with `runtime.bind(&picker.range(), &state.stay)`. Every write is
/// normalized so the start never follows the end, including `UiRuntime::bind`
/// copies. The displayed month is a separate [`Property<(i32, u8)>`] available
/// through [`Self::month`]. The widget never reads the platform clock: supply
/// the initial range with [`Self::with_range`].
pub struct DateRangePicker {
    month: Property<(i32, u8)>,
    range: Property<Option<(Date, Date)>>,
    changed: Signal<Option<(Date, Date)>>,
    pending_start: Option<Date>,
    cursor: Date,
    focused: bool,
    pressed: Option<(PointerId, Option<Cell>)>,
    size: Size,
    header: Option<TextLayout>,
    weekdays: Vec<TextLayout>,
    days: Vec<TextLayout>,
    enabled: Property<bool>,
}

impl DateRangePicker {
    /// Creates a picker showing January 2000 with no range.
    #[must_use]
    pub fn new() -> Self {
        Self::with_month(2000, 1)
    }

    /// Creates a picker showing `year` and `month` with no range.
    ///
    /// # Panics
    ///
    /// Panics when `month` is outside 1 through 12.
    #[must_use]
    pub fn with_month(year: i32, month: u8) -> Self {
        assert!((1..=12).contains(&month), "month must be 1 through 12");
        Self {
            month: Property::normalized((year, month), |(year, month)| (year, month.clamp(1, 12))),
            range: Property::normalized(None, normalize_range),
            changed: Signal::new(),
            pending_start: None,
            cursor: Date::new(year, month, 1).expect("first day of a valid month exists"),
            focused: false,
            pressed: None,
            size: Size::ZERO,
            header: None,
            weekdays: Vec::new(),
            days: Vec::new(),
            enabled: Property::new(true),
        }
    }

    /// Returns this picker with `start..=end` selected and the start's month
    /// displayed. Reversed ends are swapped.
    #[must_use]
    pub fn with_range(mut self, start: Date, end: Date) -> Self {
        let (start, end) = ordered(start, end);
        self.range.set(Some((start, end)));
        self.month.set((start.year(), start.month()));
        self.cursor = start;
        self
    }

    /// Returns the range property shared with this picker.
    ///
    /// Every write is normalized so the start never follows the end, including
    /// `UiRuntime::bind` copies. The property's `changed` signal fires on every
    /// write; [`Self::changed`] fires only when a user completes a range. Read
    /// the value with `picker.range().get()`.
    pub fn range(&self) -> Property<Option<(Date, Date)>> {
        self.range.clone()
    }

    /// Returns a signal emitted when the user completes a range with the
    /// second pick, carrying the ordered `(start, end)`.
    #[must_use]
    pub fn changed(&self) -> Signal<Option<(Date, Date)>> {
        self.changed.clone()
    }

    /// Returns the enabled property shared with this picker.
    ///
    /// A disabled picker ignores pointer and keyboard input, skips sequential
    /// focus, reports the disabled accessibility state (styled as
    /// `date-range-picker:disabled` in DSS), and paints muted colors. Bind
    /// application state with `runtime.bind(&picker.enabled(), &state.allow_edit)`.
    pub fn enabled(&self) -> Property<bool> {
        self.enabled.clone()
    }

    /// Returns whether the picker accepts input.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled.get()
    }

    /// Sets whether the picker accepts input.
    ///
    /// Disabling stops an in-flight press from picking a day; the captured
    /// pointer is still released on its up event. The day labels re-shape in
    /// muted colors, so the change invalidates layout.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled.set(enabled);
    }

    /// Returns this picker with the supplied enabled state.
    #[must_use]
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.set_enabled(enabled);
        self
    }

    /// Returns the displayed month property, `(year, month)`.
    ///
    /// Header arrows, `PageUp`/`PageDown`, and cursor moves that cross a month
    /// boundary write this property; binding it lets application state drive
    /// the visible month.
    pub fn month(&self) -> Property<(i32, u8)> {
        self.month.clone()
    }

    /// Returns the pending start anchor while a range is half-picked.
    #[must_use]
    pub const fn pending_start(&self) -> Option<Date> {
        self.pending_start
    }

    /// Selects a range without emitting the user-only [`Self::changed`], and
    /// displays the start's month. `None` clears the range. A pending anchor
    /// is cancelled. Reversed ends are swapped.
    pub fn set_range(&mut self, range: Option<(Date, Date)>) {
        self.pending_start = None;
        self.range.set(range);
        if let Some((start, _)) = self.range.get() {
            self.month.set((start.year(), start.month()));
            self.cursor = start;
        }
    }

    /// Displays a month without changing the range.
    ///
    /// # Panics
    ///
    /// Panics when `month` is outside 1 through 12.
    pub fn show_month(&mut self, year: i32, month: u8) {
        assert!((1..=12).contains(&month), "month must be 1 through 12");
        self.month.set((year, month));
        self.sync_cursor();
    }

    /// Returns the first day of the displayed month.
    ///
    /// # Panics
    ///
    /// Panics when the displayed month is invalid; the month property's
    /// normalizer clamps every write to 1 through 12, so public writes cannot
    /// reach that state.
    #[must_use]
    pub fn month_start(&self) -> Date {
        let (year, month) = self.month.get();
        Date::new(year, month, 1).expect("displayed month is valid")
    }

    fn sync_cursor(&mut self) {
        let (year, month) = self.month.get();
        let day = self.cursor.day().min(Date::days_in_month(year, month));
        self.cursor = Date::new(year, month, day).expect("clamped day exists");
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn shift_month(&mut self, direction: i32) {
        let (year, month) = self.month.get();
        let index = i32::from(month) - 1 + direction;
        let year = year + index.div_euclid(12);
        let month = (index.rem_euclid(12) + 1) as u8;
        self.month.set((year, month));
        self.sync_cursor();
    }

    fn move_cursor(&mut self, days: i32) {
        if let Some(next) = self.cursor.add_days(days) {
            self.cursor = next;
            self.month.set((next.year(), next.month()));
        }
    }

    /// Anchors the start on the first pick and completes the range on the
    /// second, swapping reversed ends.
    fn pick(&mut self, date: Date, context: &mut EventContext<'_>) {
        self.cursor = date;
        if let Some(start) = self.pending_start.take() {
            let range = ordered(start, date);
            self.range.set(Some(range));
            self.changed.emit(&Some(range));
        } else {
            self.pending_start = Some(date);
        }
        context.request_redraw();
    }

    #[allow(clippy::cast_precision_loss)]
    fn cell_width(&self) -> f32 {
        (self.size.width() / GRID_COLUMNS as f32).max(1.0)
    }

    #[allow(clippy::cast_precision_loss)]
    fn cell_height(&self) -> f32 {
        ((self.size.height() - HEADER_HEIGHT - WEEKDAY_HEIGHT) / GRID_ROWS as f32).max(1.0)
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        clippy::cast_possible_wrap
    )]
    fn cell_at(&self, position: Point) -> Option<Cell> {
        if position.y < HEADER_HEIGHT {
            let next_left = self.size.width() - 28.0;
            if position.x >= next_left {
                return Some(Cell::NextMonth);
            }
            if position.x >= next_left - 20.0 {
                return Some(Cell::PreviousMonth);
            }
            return None;
        }
        if position.y < HEADER_HEIGHT + WEEKDAY_HEIGHT {
            return None;
        }
        let column = (position.x / self.cell_width()).floor();
        let row = ((position.y - HEADER_HEIGHT - WEEKDAY_HEIGHT) / self.cell_height()).floor();
        if column < 0.0 || column >= GRID_COLUMNS as f32 || row < 0.0 || row >= GRID_ROWS as f32 {
            return None;
        }
        let index = row as usize * GRID_COLUMNS + column as usize;
        let offset = usize::from(self.month_start().weekday());
        let day = index as i32 - offset as i32 + 1;
        let (year, month) = self.month.get();
        let days = i32::from(Date::days_in_month(year, month));
        if day < 1 || day > days {
            return None;
        }
        Some(Cell::Day(day as u8))
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        clippy::cast_possible_wrap
    )]
    fn relayout(&mut self, environment: &UiEnvironment, style: &DssStyle) {
        let font = environment.font_for(style);
        let theme = environment.theme();
        let foreground = if self.is_enabled() {
            style.foreground_or(theme.foreground())
        } else {
            style.foreground_or(theme.disabled_foreground())
        };
        let text_style = TextStyle::new_with_font(font.clone(), foreground);
        let muted_style = TextStyle::new_with_font(font, foreground.with_alpha(0.55));
        let (year, month) = self.month.get();
        let title = format!("{} {year}", MONTHS[usize::from(month) - 1]);
        self.header = Some(environment.text_shaper().layout(&title, &text_style, None));
        self.weekdays = WEEKDAYS
            .iter()
            .map(|label| environment.text_shaper().layout(label, &muted_style, None))
            .collect();
        let offset = usize::from(self.month_start().weekday());
        let days = usize::from(Date::days_in_month(year, month));
        let previous = usize::from(Date::days_in_month(
            if month == 1 { year - 1 } else { year },
            if month == 1 { 12 } else { month - 1 },
        ));
        self.days = (0..GRID_ROWS * GRID_COLUMNS)
            .map(|index| {
                let number = index as i32 - offset as i32 + 1;
                let (label, style) = if number < 1 {
                    ((previous as i32 + number).to_string(), &muted_style)
                } else if number > days as i32 {
                    ((number - days as i32).to_string(), &muted_style)
                } else {
                    (number.to_string(), &text_style)
                };
                environment.text_shaper().layout(&label, style, None)
            })
            .collect();
    }
}

impl Default for DateRangePicker {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for DateRangePicker {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.paint(&self.range);
        properties.layout(&self.month);
        properties.layout(&self.enabled);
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
        LayoutResult::new(self.size)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("date-range-picker")
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.paint_styled(context, environment, bounds, &DssStyle::default());
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        clippy::cast_possible_wrap,
        clippy::too_many_lines
    )]
    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        let theme = environment.theme();
        let enabled = self.is_enabled();
        let accent = style.accent_or(theme.accent());
        let foreground = style.foreground_or(theme.foreground());
        let (accent, foreground) = if enabled {
            (accent, foreground)
        } else {
            let muted = theme.disabled_foreground();
            (accent.mix(muted, 0.5), foreground.mix(muted, 0.5))
        };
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
        if let Some(header) = &self.header {
            context.draw_text(
                header.clone(),
                Point::new(
                    bounds.origin.x + 12.0,
                    bounds.origin.y + (HEADER_HEIGHT - header.size().height()) / 2.0,
                ),
            );
        }
        // Header arrows: left half pages back, right half pages forward.
        let mid_y = bounds.origin.y + HEADER_HEIGHT / 2.0;
        paint_horizontal_arrow(
            context,
            Point::new(bounds.origin.x + self.size.width() - 44.0, mid_y - 4.0),
            false,
            foreground,
        );
        paint_horizontal_arrow(
            context,
            Point::new(bounds.origin.x + self.size.width() - 24.0, mid_y - 4.0),
            true,
            foreground,
        );
        let cell_width = self.cell_width();
        let cell_height = self.cell_height();
        for (column, layout) in self.weekdays.iter().enumerate() {
            context.draw_text(
                layout.clone(),
                Point::new(
                    bounds.origin.x
                        + column as f32 * cell_width
                        + (cell_width - layout.size().width()) / 2.0,
                    bounds.origin.y
                        + HEADER_HEIGHT
                        + (WEEKDAY_HEIGHT - layout.size().height()) / 2.0,
                ),
            );
        }
        let grid_top = bounds.origin.y + HEADER_HEIGHT + WEEKDAY_HEIGHT;
        let offset = usize::from(self.month_start().weekday());
        let days = usize::from(Date::days_in_month(self.month.get().0, self.month.get().1));
        let range = self.range.get();
        for (index, layout) in self.days.iter().enumerate() {
            let row = index / GRID_COLUMNS;
            let column = index % GRID_COLUMNS;
            let cell = Rect::new(
                Point::new(
                    bounds.origin.x + column as f32 * cell_width,
                    grid_top + row as f32 * cell_height,
                ),
                size(cell_width, cell_height),
            );
            let number = index as i32 - offset as i32 + 1;
            let in_month = number >= 1 && number <= days as i32;
            if in_month {
                let date = Date::new(self.month.get().0, self.month.get().1, number as u8)
                    .expect("in-month day exists");
                let is_edge = range.is_some_and(|(start, end)| date == start || date == end);
                if is_edge || self.pending_start == Some(date) {
                    let tint = if enabled {
                        theme.selection()
                    } else {
                        theme.selection().mix(theme.disabled_foreground(), 0.5)
                    };
                    context.fill_rounded_rect(cell, 4.0, tint);
                } else {
                    if range.is_some_and(|(start, end)| start < date && date < end) {
                        context.fill_rect(cell, accent.with_alpha(0.15));
                    }
                    if self.focused && self.cursor == date {
                        context.stroke_rounded_rect(cell, 4.0, 1.0, accent.with_alpha(0.6));
                    }
                }
            }
            context.draw_text(
                layout.clone(),
                Point::new(
                    cell.origin.x + (cell_width - layout.size().width()) / 2.0,
                    cell.origin.y + (cell_height - layout.size().height()) / 2.0,
                ),
            );
        }
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer)
                if pointer.button == Some(PointerButton::Primary) && self.is_enabled() =>
            {
                context.request_focus();
                context.capture_pointer(pointer.pointer_id);
                self.pressed = Some((pointer.pointer_id, self.cell_at(pointer.position)));
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerUp(pointer) => {
                let Some((id, cell)) = self.pressed.take() else {
                    return EventStatus::Ignored;
                };
                context.release_pointer(pointer.pointer_id);
                if !self.is_enabled() {
                    context.request_redraw();
                    return EventStatus::Handled;
                }
                let Some(cell) = cell else {
                    context.request_redraw();
                    return EventStatus::Handled;
                };
                if id != pointer.pointer_id || self.cell_at(pointer.position) != Some(cell) {
                    context.request_redraw();
                    return EventStatus::Handled;
                }
                match cell {
                    Cell::PreviousMonth => self.shift_month(-1),
                    Cell::NextMonth => self.shift_month(1),
                    Cell::Day(day) => {
                        let (year, month) = self.month.get();
                        if let Some(date) = Date::new(year, month, day) {
                            self.pick(date, context);
                        }
                    }
                }
                context.request_layout();
                EventStatus::Handled
            }
            InputEvent::PointerCancel(pointer) => {
                self.pressed = None;
                context.release_pointer(pointer.pointer_id);
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::KeyDown(key) if self.is_enabled() => self.handle_key(context, key),
            InputEvent::FocusChanged(focus) => {
                self.focused = focus.focused == Some(context.current_target());
                context.request_redraw();
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn accepts_focus(&self) -> bool {
        self.is_enabled()
    }

    fn accessibility(&self) -> Accessibility {
        let accessibility = Accessibility::new(AccessibilityRole::Table).with_value(
            self.range
                .get()
                .map(|(start, end)| format!("{start}/{end}"))
                .unwrap_or_default(),
        );
        if !self.is_enabled() {
            return accessibility.with_states(AccessibilityState::DISABLED);
        }
        accessibility
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(AccessibilityActions::FOCUS | AccessibilityActions::SET_VALUE)
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        if !self.is_enabled() {
            return false;
        }
        match action {
            AccessibilityAction::SetValue(value) => {
                let Some((start, end)) = value.split_once('/') else {
                    return false;
                };
                let (Some(start), Some(end)) = (parse_date(start), parse_date(end)) else {
                    return false;
                };
                self.set_range(Some((start, end)));
                true
            }
            _ => false,
        }
    }
}

impl DateRangePicker {
    fn handle_key(
        &mut self,
        context: &mut EventContext<'_>,
        key: &drawen_core::KeyEvent,
    ) -> EventStatus {
        match key.key {
            Key::Named(NamedKey::ArrowLeft) => self.move_cursor(-1),
            Key::Named(NamedKey::ArrowRight) => self.move_cursor(1),
            Key::Named(NamedKey::ArrowUp) => self.move_cursor(-7),
            Key::Named(NamedKey::ArrowDown) => self.move_cursor(7),
            Key::Named(NamedKey::PageUp) => self.shift_month(-1),
            Key::Named(NamedKey::PageDown) => self.shift_month(1),
            Key::Named(NamedKey::Home) => {
                self.cursor = self.month_start();
            }
            Key::Named(NamedKey::End) => {
                let (year, month) = self.month.get();
                self.cursor = Date::new(year, month, Date::days_in_month(year, month))
                    .expect("last day of a valid month exists");
            }
            Key::Named(NamedKey::Enter | NamedKey::Space) if !key.repeat => {
                let cursor = self.cursor;
                self.pick(cursor, context);
                return EventStatus::Handled;
            }
            Key::Named(NamedKey::Escape) => {
                if self.pending_start.take().is_none() {
                    return EventStatus::Ignored;
                }
                context.request_redraw();
                return EventStatus::Handled;
            }
            _ => return EventStatus::Ignored,
        }
        context.request_layout();
        EventStatus::Handled
    }
}

fn ordered(start: Date, end: Date) -> (Date, Date) {
    if start <= end {
        (start, end)
    } else {
        (end, start)
    }
}

fn normalize_range(range: Option<(Date, Date)>) -> Option<(Date, Date)> {
    range.map(|(start, end)| ordered(start, end))
}

/// Parses `YYYY-MM-DD`, returning `None` when invalid.
fn parse_date(value: &str) -> Option<Date> {
    let mut parts = value.trim().split('-').map(str::parse::<i32>);
    let (Some(Ok(year)), Some(Ok(month)), Some(Ok(day))) =
        (parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    let month = u8::try_from(month).ok()?;
    let day = u8::try_from(day).ok()?;
    Date::new(year, month, day)
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("date range picker sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_core::{KeyCode, Modifiers, PointerButtons, PointerEvent};
    use drawen_ui::UiRuntime;

    use super::*;

    fn viewport() -> Constraints {
        Constraints::tight(Size::new(280.0, 248.0).expect("valid size")).expect("valid constraints")
    }

    fn key(key: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(key),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    fn pointer(position: Point, up: bool) -> InputEvent {
        let event = PointerEvent {
            pointer_id: PointerId(1),
            position,
            button: Some(PointerButton::Primary),
            buttons: if up {
                PointerButtons::NONE
            } else {
                PointerButtons::PRIMARY
            },
            modifiers: Modifiers::NONE,
            ..Default::default()
        };
        if up {
            InputEvent::PointerUp(event)
        } else {
            InputEvent::PointerDown(event)
        }
    }

    fn date(day: u8) -> Date {
        Date::new(2026, 11, day).expect("valid test date")
    }

    /// The center of a November 2026 day cell in the default 280x248 grid.
    fn day_point(day: u8) -> Point {
        let offset = f32::from(Date::new(2026, 11, 1).expect("valid date").weekday());
        let index = offset + f32::from(day) - 1.0;
        let cell_width = 280.0 / 7.0;
        let cell_height = (248.0 - HEADER_HEIGHT - WEEKDAY_HEIGHT) / 6.0;
        Point::new(
            (index % 7.0).floor() * cell_width + cell_width / 2.0,
            HEADER_HEIGHT
                + WEEKDAY_HEIGHT
                + (index / 7.0).floor() * cell_height
                + cell_height / 2.0,
        )
    }

    fn click(runtime: &mut UiRuntime, day: u8) {
        let point = day_point(day);
        let _ = runtime.dispatch_event(&pointer(point, false));
        let _ = runtime.dispatch_event(&pointer(point, true));
        runtime.layout(viewport()).expect("relayout after pick");
    }

    #[test]
    fn two_clicks_complete_a_range_and_emit_once() {
        let picker = DateRangePicker::with_month(2026, 11);
        let range = picker.range();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = picker.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |range| changes.borrow_mut().push(*range)
        });
        let mut runtime = UiRuntime::new(picker);
        runtime.layout(viewport()).expect("layout succeeds");

        click(&mut runtime, 10);
        assert_eq!(range.get(), None); // the anchor alone is not a range
        click(&mut runtime, 20);
        assert_eq!(range.get(), Some((date(10), date(20))));
        assert_eq!(*changes.borrow(), vec![Some((date(10), date(20)))]);
    }

    #[test]
    fn reversed_clicks_normalize_to_an_ordered_range() {
        let picker = DateRangePicker::with_month(2026, 11);
        let range = picker.range();
        let mut runtime = UiRuntime::new(picker);
        runtime.layout(viewport()).expect("layout succeeds");

        click(&mut runtime, 20);
        click(&mut runtime, 10);
        assert_eq!(range.get(), Some((date(10), date(20))));
    }

    #[test]
    fn picking_the_same_day_twice_is_a_single_day_range() {
        let picker = DateRangePicker::with_month(2026, 11);
        let range = picker.range();
        let mut runtime = UiRuntime::new(picker);
        runtime.layout(viewport()).expect("layout succeeds");

        click(&mut runtime, 5);
        click(&mut runtime, 5);
        assert_eq!(range.get(), Some((date(5), date(5))));
    }

    #[test]
    fn escape_cancels_the_pending_anchor() {
        let picker = DateRangePicker::with_month(2026, 11);
        let range = picker.range();
        let mut runtime = UiRuntime::new(picker);
        runtime.layout(viewport()).expect("layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("picker focuses");

        click(&mut runtime, 10);
        assert_eq!(range.get(), None);
        let _ = runtime.dispatch_event(&key(NamedKey::Escape));

        // The cancelled anchor does not leak into the next range: had it
        // survived, these picks would complete (10, 20) instead.
        click(&mut runtime, 15);
        click(&mut runtime, 20);
        assert_eq!(range.get(), Some((date(15), date(20))));

        // Escape without a pending anchor is left to the runtime.
        let status = runtime.dispatch_event(&key(NamedKey::Escape));
        assert!(!status.is_handled());
    }

    #[test]
    fn keyboard_enter_anchors_then_completes() {
        let picker = DateRangePicker::with_month(2026, 11);
        let range = picker.range();
        let mut runtime = UiRuntime::new(picker);
        runtime.layout(viewport()).expect("layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("picker focuses");

        let _ = runtime.dispatch_event(&key(NamedKey::Home)); // cursor: Nov 1
        let _ = runtime.dispatch_event(&key(NamedKey::Enter)); // anchor
        assert_eq!(range.get(), None);
        for _ in 0..4 {
            let _ = runtime.dispatch_event(&key(NamedKey::ArrowRight));
        }
        let _ = runtime.dispatch_event(&key(NamedKey::Enter)); // complete
        assert_eq!(range.get(), Some((date(1), date(5))));
    }

    #[test]
    fn arrow_repeat_keeps_moving_while_enter_ignores_repeat() {
        let picker = DateRangePicker::with_month(2026, 11);
        let range = picker.range();
        let user_changes = Rc::new(RefCell::new(0));
        let _subscription = picker.changed().subscribe({
            let user_changes = Rc::clone(&user_changes);
            move |_| *user_changes.borrow_mut() += 1
        });
        let mut runtime = UiRuntime::new(picker);
        runtime.layout(viewport()).expect("layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("picker focuses");

        let repeat_key = |key: NamedKey| {
            InputEvent::KeyDown(drawen_core::KeyEvent {
                key: Key::Named(key),
                code: KeyCode::Unidentified,
                repeat: true,
                modifiers: Modifiers::NONE,
            })
        };
        let _ = runtime.dispatch_event(&key(NamedKey::Home)); // cursor: Nov 1
        let _ = runtime.dispatch_event(&key(NamedKey::Enter)); // anchor
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowRight));
        let _ = runtime.dispatch_event(&repeat_key(NamedKey::ArrowRight));
        let _ = runtime.dispatch_event(&repeat_key(NamedKey::ArrowRight));
        // The cursor walked Nov 1 -> Nov 4; the range is not complete yet.
        assert_eq!(range.get(), None);
        let _ = runtime.dispatch_event(&key(NamedKey::Enter)); // complete
        let _ = runtime.dispatch_event(&repeat_key(NamedKey::Enter));
        assert_eq!(range.get(), Some((date(1), date(4))));
        assert_eq!(
            *user_changes.borrow(),
            1,
            "Enter auto-repeat must not re-pick"
        );
    }

    #[test]
    fn disabled_picker_ignores_input_and_reports_disabled() {
        let picker = DateRangePicker::with_month(2026, 11).with_enabled(false);
        let range = picker.range();
        let user_changes = Rc::new(RefCell::new(0));
        let _subscription = picker.changed().subscribe({
            let user_changes = Rc::clone(&user_changes);
            move |_| *user_changes.borrow_mut() += 1
        });
        assert!(!picker.accepts_focus());
        assert!(
            picker
                .accessibility()
                .states
                .contains(AccessibilityState::DISABLED)
        );
        let mut runtime = UiRuntime::new(picker);
        runtime.layout(viewport()).expect("layout succeeds");

        let _ = runtime.dispatch_event(&key(NamedKey::Home));
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowRight));
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        assert_eq!(range.get(), None);
        assert_eq!(*user_changes.borrow(), 0);
        assert!(!runtime.perform_accessibility_action(
            runtime.root(),
            &AccessibilityAction::SetValue("2026-11-01/2026-11-05".to_string())
        ));
    }

    #[test]
    fn writes_normalize_and_user_signal_stays_user_only() {
        let picker = DateRangePicker::with_month(2026, 11);
        let range = picker.range();
        let property_changes = Rc::new(RefCell::new(Vec::new()));
        let user_changes = Rc::new(RefCell::new(Vec::new()));
        let _property = range.subscribe({
            let property_changes = Rc::clone(&property_changes);
            move |range| property_changes.borrow_mut().push(*range)
        });
        let _user = picker.changed().subscribe({
            let user_changes = Rc::clone(&user_changes);
            move |range| user_changes.borrow_mut().push(*range)
        });
        let mut runtime = UiRuntime::new(picker);
        runtime.layout(viewport()).expect("layout succeeds");

        range.set(Some((date(20), date(10))));
        assert_eq!(range.get(), Some((date(10), date(20))));
        assert_eq!(property_changes.borrow().len(), 1);
        assert!(user_changes.borrow().is_empty());

        click(&mut runtime, 15);
        click(&mut runtime, 18);
        assert_eq!(range.get(), Some((date(15), date(18))));
        assert_eq!(property_changes.borrow().len(), 2);
        assert_eq!(user_changes.borrow().len(), 1);
    }

    #[test]
    fn set_range_shows_the_start_month_without_user_signal() {
        let mut picker = DateRangePicker::with_month(2026, 11);
        let range = picker.range();
        let month = picker.month();
        let user_changes = Rc::new(RefCell::new(Vec::new()));
        let _user = picker.changed().subscribe({
            let user_changes = Rc::clone(&user_changes);
            move |range| user_changes.borrow_mut().push(*range)
        });

        let start = Date::new(2027, 3, 8).expect("valid date");
        let end = Date::new(2027, 3, 12).expect("valid date");
        picker.set_range(Some((end, start)));
        assert_eq!(range.get(), Some((start, end)));
        assert_eq!(month.get(), (2027, 3));
        assert!(user_changes.borrow().is_empty());

        picker.set_range(None);
        assert_eq!(range.get(), None);
        assert_eq!(month.get(), (2027, 3));

        let mut runtime = UiRuntime::new(picker);
        runtime.layout(viewport()).expect("layout succeeds");
    }

    #[test]
    fn with_range_orders_ends_and_shows_the_start_month() {
        let picker = DateRangePicker::new().with_range(date(20), date(10));
        assert_eq!(picker.range().get(), Some((date(10), date(20))));
        assert_eq!(picker.month().get(), (2026, 11));
    }

    #[test]
    fn bound_range_follows_application_state() {
        let state = Property::new(Some((date(10), date(20))));
        let picker = DateRangePicker::with_month(2026, 11);
        let range = picker.range();
        let mut runtime = UiRuntime::new(picker);
        let _binding = runtime.bind(&range, &state);
        runtime.layout(viewport()).expect("layout succeeds");
        assert_eq!(range.get(), Some((date(10), date(20))));

        state.set(Some((date(25), date(12))));
        assert_eq!(range.get(), Some((date(12), date(25))));
        state.set(None);
        assert_eq!(range.get(), None);
    }

    #[test]
    fn accessibility_parses_a_slash_separated_range() {
        let mut picker = DateRangePicker::with_month(2026, 11);
        assert!(picker.accessibility_action(&AccessibilityAction::SetValue(
            "2026-11-20/2026-11-10".into()
        )));
        assert_eq!(picker.range().get(), Some((date(10), date(20))));
        assert_eq!(
            picker.accessibility().value.as_deref(),
            Some("2026-11-10/2026-11-20")
        );
        assert!(!picker.accessibility_action(&AccessibilityAction::SetValue("2026-11-10".into())));
        assert!(!picker.accessibility_action(&AccessibilityAction::SetValue(
            "2026-13-01/2026-11-10".into()
        )));
    }
}
