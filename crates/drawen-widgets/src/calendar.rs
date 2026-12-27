//! A monthly schedule calendar grid with event pills inside day cells.

use drawen_core::{Color, Constraints, InputEvent, Point, PointerButton, Rect, Size};
use drawen_render::{PaintContext, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityRole, AccessibilityState, DssStyle, EventContext, EventPhase,
    EventStatus, LayoutContext, LayoutResult, Property, PropertyRegistration, Signal, StyleTarget,
    UiEnvironment, Widget,
};

use crate::date_picker::{Date, GRID_COLUMNS, GRID_ROWS, MONTHS, WEEKDAYS};
use crate::icon::{IconName, paint_glyph};

const DEFAULT_WIDTH: f32 = 560.0;
const DEFAULT_HEIGHT: f32 = 380.0;
const HEADER_HEIGHT: f32 = 36.0;
const WEEKDAY_HEIGHT: f32 = 24.0;
const NAV_SIZE: f32 = 26.0;
const EVENT_PILL_HEIGHT: f32 = 16.0;
const EVENT_PILL_GAP: f32 = 2.0;

/// A convenience alias for [`Calendar`].
pub type MonthView = Calendar;

/// One scheduled event shown inside a [`Calendar`] day cell.
#[derive(Clone, Debug, PartialEq)]
pub struct CalendarEvent {
    /// Day the event belongs to.
    pub date: Date,
    /// Short label drawn inside the event pill.
    pub title: String,
    /// Optional pill accent color (defaults to the theme accent).
    pub color: Option<Color>,
}

impl CalendarEvent {
    /// Creates an event on `date` with `title`.
    #[must_use]
    pub fn new(date: Date, title: impl Into<String>) -> Self {
        Self {
            date,
            title: title.into(),
            color: None,
        }
    }

    /// Sets an explicit accent color for this event's pill.
    #[must_use]
    pub const fn with_color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }
}

/// A full monthly calendar grid with event pills inside each day cell.
///
/// Like all Drawen date widgets, `Calendar` never reads the platform clock:
/// supply the initial `(year, month)` and an optional `today` highlight.
/// Clicking a day selects it and emits [`Self::date_selected`]; the header
/// chevrons step to the previous or next month and emit [`Self::month_changed`].
pub struct Calendar {
    year: i32,
    month: u8,
    today: Option<Date>,
    selected: Property<Option<Date>>,
    events: Vec<CalendarEvent>,
    date_selected: Signal<Date>,
    selected_changed: Signal<Option<Date>>,
    month_changed: Signal<(i32, u8)>,
    hovered: Option<Date>,
    size: Size,
    label: Option<String>,
}

impl Calendar {
    /// Creates a monthly calendar displaying `year` / `month` (clamped to `1..=12`).
    #[must_use]
    pub fn new(year: i32, month: u8) -> Self {
        Self {
            year,
            month: month.clamp(1, 12),
            today: None,
            selected: Property::new(None),
            events: Vec::new(),
            date_selected: Signal::new(),
            selected_changed: Signal::new(),
            month_changed: Signal::new(),
            hovered: None,
            size: Size::ZERO,
            label: None,
        }
    }

    /// Sets the highlighted "today" date without reading the platform clock.
    #[must_use]
    pub const fn with_today(mut self, today: Option<Date>) -> Self {
        self.today = today;
        self
    }

    /// Sets the initially selected date.
    #[must_use]
    pub fn with_selected(self, date: Option<Date>) -> Self {
        self.selected.set(date);
        self
    }

    /// Sets the events displayed inside the grid cells.
    #[must_use]
    pub fn with_events(mut self, events: Vec<CalendarEvent>) -> Self {
        self.events = events;
        self
    }

    /// Sets an accessible label.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Replaces the displayed events. Call `UiRuntime::invalidate_paint` after
    /// mutating a mounted calendar.
    pub fn set_events(&mut self, events: Vec<CalendarEvent>) {
        self.events = events;
    }

    /// Returns the displayed `(year, month)`.
    #[must_use]
    pub const fn current_month(&self) -> (i32, u8) {
        (self.year, self.month)
    }

    /// Sets the displayed month without emitting [`Self::month_changed`].
    pub fn set_month(&mut self, year: i32, month: u8) {
        self.year = year;
        self.month = month.clamp(1, 12);
    }

    /// Returns the shared selected-date property.
    pub fn selected(&self) -> Property<Option<Date>> {
        self.selected.clone()
    }

    /// Returns a signal emitted when the user clicks a day cell.
    #[must_use]
    pub fn date_selected(&self) -> Signal<Date> {
        self.date_selected.clone()
    }

    /// Returns a signal emitted whenever the user selects a date, carrying
    /// `Some(date)` to match [`Self::selected`]'s `Property<Option<Date>>`.
    #[must_use]
    pub fn selected_changed(&self) -> Signal<Option<Date>> {
        self.selected_changed.clone()
    }

    /// Returns a signal emitted with `(year, month)` when the user navigates months.
    #[must_use]
    pub fn month_changed(&self) -> Signal<(i32, u8)> {
        self.month_changed.clone()
    }

    fn prev_rect(origin: Point) -> Rect {
        Rect::new(
            Point::new(origin.x + 6.0, origin.y + (HEADER_HEIGHT - NAV_SIZE) / 2.0),
            size(NAV_SIZE, NAV_SIZE),
        )
    }

    fn next_rect(&self, origin: Point) -> Rect {
        Rect::new(
            Point::new(
                origin.x + self.size.width() - NAV_SIZE - 6.0,
                origin.y + (HEADER_HEIGHT - NAV_SIZE) / 2.0,
            ),
            size(NAV_SIZE, NAV_SIZE),
        )
    }

    fn first_grid_day(&self) -> Option<Date> {
        let first = Date::new(self.year, self.month, 1)?;
        let leading = i32::from(first.weekday());
        first.add_days(-leading)
    }

    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_possible_wrap,
        clippy::cast_sign_loss
    )]
    fn date_at(&self, position: Point) -> Option<Date> {
        let grid_top = HEADER_HEIGHT + WEEKDAY_HEIGHT;
        if position.y < grid_top || position.x < 0.0 || position.x >= self.size.width() {
            return None;
        }
        let cell_w = (self.size.width() / GRID_COLUMNS as f32).max(1.0);
        let cell_h = ((self.size.height() - grid_top) / GRID_ROWS as f32).max(1.0);
        let col = (position.x / cell_w) as usize;
        let row = ((position.y - grid_top) / cell_h) as usize;
        if col >= GRID_COLUMNS || row >= GRID_ROWS {
            return None;
        }
        let offset = (row * GRID_COLUMNS + col) as i32;
        self.first_grid_day()?.add_days(offset)
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn step_month(&mut self, delta: i32, context: &mut EventContext<'_>) {
        let total = self.year * 12 + (i32::from(self.month) - 1) + delta;
        self.year = total.div_euclid(12);
        self.month = (total.rem_euclid(12) + 1) as u8;
        self.month_changed.emit(&(self.year, self.month));
        context.request_redraw();
    }
}

impl Widget for Calendar {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.paint(&self.selected);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("calendar")
    }

    fn layout(
        &mut self,
        _context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width().min(DEFAULT_WIDTH)
        } else {
            DEFAULT_WIDTH
        };
        let height = if max.height().is_finite() {
            max.height().min(DEFAULT_HEIGHT)
        } else {
            DEFAULT_HEIGHT
        };
        self.size = constraints.constrain(size(width, height));
        LayoutResult::new(self.size)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.paint_styled(context, environment, bounds, &DssStyle::default());
    }

    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_possible_wrap,
        clippy::cast_sign_loss,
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
        let accent = style.accent_or(theme.accent());
        let fg = style.foreground_or(theme.foreground());
        let radius = style.corner_radius_or(theme.corner_radius());
        let border = theme.border();
        let shaper = environment.text_shaper();
        let font = environment.font_for(style);
        let mut small_font = font.clone();
        small_font.set_size(drawen_render::FontSize::Pixels(theme.font_size_sm()));

        // Surface container.
        if !crate::glass::try_paint_glass_panel(context, bounds, radius, theme.surface(), theme) {
            context.fill_rounded_rect(bounds, radius, theme.surface());
        }
        context.stroke_rounded_rect(
            bounds,
            crate::glass::glass_corners(radius, theme),
            1.0,
            border,
        );

        // Header: prev button, month/year title, next button.
        let title = format!("{} {}", MONTHS[(self.month - 1) as usize], self.year);
        let title_layout = shaper.layout(&title, &TextStyle::new_with_font(font, fg), None);
        context.draw_text(
            title_layout.clone(),
            Point::new(
                bounds.origin.x + (bounds.size.width() - title_layout.size().width()) / 2.0,
                bounds.origin.y + (HEADER_HEIGHT - title_layout.size().height()) / 2.0,
            ),
        );
        let prev = Self::prev_rect(bounds.origin);
        let next = self.next_rect(bounds.origin);
        let nav_radius = theme.corner_radius_sm();
        if !crate::glass::try_paint_glass_control(
            context,
            prev,
            nav_radius,
            theme.control_background(),
            theme,
        ) {
            context.fill_rounded_rect(prev, nav_radius, theme.control_background());
        }
        if !crate::glass::try_paint_glass_control(
            context,
            next,
            nav_radius,
            theme.control_background(),
            theme,
        ) {
            context.fill_rounded_rect(next, nav_radius, theme.control_background());
        }
        paint_glyph(
            context,
            IconName::ChevronLeft,
            Rect::new(
                Point::new(prev.origin.x + 6.0, prev.origin.y + 6.0),
                size(14.0, 14.0),
            ),
            1.5,
            fg,
        );
        paint_glyph(
            context,
            IconName::ChevronRight,
            Rect::new(
                Point::new(next.origin.x + 6.0, next.origin.y + 6.0),
                size(14.0, 14.0),
            ),
            1.5,
            fg,
        );

        // Weekday strip.
        let cell_w = (bounds.size.width() / GRID_COLUMNS as f32).max(1.0);
        let weekday_style = TextStyle::new_with_font(small_font.clone(), theme.muted_foreground());
        for (col, day_name) in WEEKDAYS.iter().enumerate() {
            let layout = shaper.layout(day_name, &weekday_style, None);
            let x = bounds.origin.x + col as f32 * cell_w + (cell_w - layout.size().width()) / 2.0;
            let y =
                bounds.origin.y + HEADER_HEIGHT + (WEEKDAY_HEIGHT - layout.size().height()) / 2.0;
            context.draw_text(layout, Point::new(x, y));
        }

        // Day cells.
        let grid_top = bounds.origin.y + HEADER_HEIGHT + WEEKDAY_HEIGHT;
        let grid_h = (bounds.size.height() - HEADER_HEIGHT - WEEKDAY_HEIGHT).max(0.0);
        let cell_h = (grid_h / GRID_ROWS as f32).max(1.0);
        let Some(start_day) = self.first_grid_day() else {
            return;
        };
        let selected = self.selected.get();
        let pill_font = small_font;

        for row in 0..GRID_ROWS {
            for col in 0..GRID_COLUMNS {
                let offset = (row * GRID_COLUMNS + col) as i32;
                let Some(date) = start_day.add_days(offset) else {
                    continue;
                };
                let cell = Rect::new(
                    Point::new(
                        bounds.origin.x + col as f32 * cell_w,
                        grid_top + row as f32 * cell_h,
                    ),
                    size(cell_w, cell_h),
                );
                let in_month = date.month() == self.month && date.year() == self.year;
                let is_selected = selected == Some(date);
                let is_today = self.today == Some(date);
                let is_hovered = self.hovered == Some(date);

                if is_selected {
                    context.fill_rect(cell, accent.with_alpha(0.14));
                } else if is_hovered {
                    context.fill_rect(cell, theme.overlay(0.04));
                }
                context.stroke_rect(cell, 0.5, border.with_alpha(0.55));

                let num_color = if is_today || is_selected {
                    accent
                } else if in_month {
                    fg
                } else {
                    theme.muted_foreground().with_alpha(0.55)
                };
                let day_text = date.day().to_string();
                let num_layout = shaper.layout(
                    &day_text,
                    &TextStyle::new_with_font(pill_font.clone(), num_color),
                    None,
                );
                context.draw_text(
                    num_layout.clone(),
                    Point::new(cell.origin.x + 5.0, cell.origin.y + 3.0),
                );

                // Event pills inside the cell.
                let day_events: Vec<&CalendarEvent> =
                    self.events.iter().filter(|ev| ev.date == date).collect();
                let mut py = cell.origin.y + num_layout.size().height() + 5.0;
                let max_py = cell.bottom() - 2.0;
                let pill_w = (cell.size.width() - 6.0).max(0.0);
                for (i, ev) in day_events.iter().enumerate() {
                    if py + EVENT_PILL_HEIGHT > max_py {
                        let more = format!("+{}", day_events.len() - i);
                        let more_layout = shaper.layout(
                            &more,
                            &TextStyle::new_with_font(pill_font.clone(), theme.muted_foreground()),
                            None,
                        );
                        context.draw_text(more_layout, Point::new(cell.origin.x + 4.0, py - 1.0));
                        break;
                    }
                    let pill_color = ev.color.unwrap_or(accent);
                    let pill_rect = Rect::new(
                        Point::new(cell.origin.x + 3.0, py),
                        size(pill_w, EVENT_PILL_HEIGHT),
                    );
                    context.fill_rounded_rect(pill_rect, 3.0, pill_color.with_alpha(0.20));
                    let text_clip = Rect::new(
                        Point::new(pill_rect.origin.x + 3.0, pill_rect.origin.y),
                        size((pill_w - 6.0).max(0.0), EVENT_PILL_HEIGHT),
                    );
                    context.with_clip(text_clip, |context| {
                        let label_layout = shaper.layout(
                            &ev.title,
                            &TextStyle::new_with_font(pill_font.clone(), fg),
                            None,
                        );
                        context.draw_text(
                            label_layout.clone(),
                            Point::new(
                                text_clip.origin.x,
                                pill_rect.origin.y
                                    + (EVENT_PILL_HEIGHT - label_layout.size().height()) / 2.0,
                            ),
                        );
                    });
                    py += EVENT_PILL_HEIGHT + EVENT_PILL_GAP;
                }
            }
        }
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerMove(pointer) => {
                let next = self.date_at(pointer.position);
                if self.hovered != next {
                    self.hovered = next;
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::PointerLeave(_) => {
                if self.hovered.take().is_some() {
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                context.request_focus();
                if Self::prev_rect(Point::ZERO).contains(pointer.position) {
                    self.step_month(-1, context);
                    return EventStatus::Handled;
                }
                if self.next_rect(Point::ZERO).contains(pointer.position) {
                    self.step_month(1, context);
                    return EventStatus::Handled;
                }
                if let Some(date) = self.date_at(pointer.position) {
                    self.selected.set(Some(date));
                    self.date_selected.emit(&date);
                    self.selected_changed.emit(&Some(date));
                    context.request_redraw();
                    return EventStatus::Handled;
                }
                EventStatus::Ignored
            }
            _ => EventStatus::Ignored,
        }
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn accessibility(&self) -> Accessibility {
        let value = format!("{} {}", MONTHS[(self.month - 1) as usize], self.year);
        let accessibility = Accessibility::new(AccessibilityRole::List)
            .with_value(value)
            .with_states(AccessibilityState::FOCUSABLE);
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility.with_label("Calendar"),
        }
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0)).expect("calendar sizes are non-negative and finite")
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use drawen_core::{Modifiers, PointerButtons, PointerEvent, PointerId};
    use drawen_ui::UiRuntime;

    use super::*;

    fn click(runtime: &mut UiRuntime, x: f32, y: f32) {
        let down = InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(x, y),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            pointer_type: drawen_core::PointerType::Mouse,
            pressure: 0.0,
            click_count: 1,
        });
        assert_eq!(runtime.dispatch_event(&down), EventStatus::Handled);
    }

    #[test]
    fn month_navigation_emits_month_changed() {
        let calendar = Calendar::new(2026, 12);
        let seen = Rc::new(RefCell::new(Vec::new()));
        let _sub = calendar.month_changed().subscribe({
            let seen = Rc::clone(&seen);
            move |ym| seen.borrow_mut().push(*ym)
        });
        let mut runtime = UiRuntime::new(calendar);
        runtime
            .layout(Constraints::loose(size(560.0, 380.0)))
            .expect("layout succeeds");

        // Next month wraps 2026-12 -> 2027-01.
        click(&mut runtime, DEFAULT_WIDTH - 19.0, HEADER_HEIGHT / 2.0);
        assert_eq!(*seen.borrow(), vec![(2027, 1)]);
        // Previous month returns to 2026-12.
        click(&mut runtime, 19.0, HEADER_HEIGHT / 2.0);
        assert_eq!(*seen.borrow(), vec![(2027, 1), (2026, 12)]);
    }

    #[test]
    fn clicking_a_day_selects_it_and_emits_date_selected() {
        let calendar = Calendar::new(2026, 12).with_events(vec![CalendarEvent::new(
            Date::new(2026, 12, 22).unwrap(),
            "Release",
        )]);
        let selected = calendar.selected();
        let emitted = Rc::new(RefCell::new(Vec::new()));
        let _sub = calendar.date_selected().subscribe({
            let emitted = Rc::clone(&emitted);
            move |date| emitted.borrow_mut().push(*date)
        });
        let mut runtime = UiRuntime::new(calendar);
        runtime
            .layout(Constraints::loose(size(560.0, 380.0)))
            .expect("layout succeeds");

        // Click inside the grid (row 0, col 1 is 2026-12-01 since Dec 1, 2026 is Tuesday).
        let cell_w = DEFAULT_WIDTH / 7.0;
        click(
            &mut runtime,
            cell_w * 1.5,
            HEADER_HEIGHT + WEEKDAY_HEIGHT + 16.0,
        );
        let expected = Date::new(2026, 12, 1).unwrap();
        assert_eq!(selected.get(), Some(expected));
        assert_eq!(*emitted.borrow(), vec![expected]);
    }
}
