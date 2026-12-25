//! A time-of-day spinner with hour and minute columns.

use std::fmt;

use drawen_core::{
    Color, Constraints, FocusChanged, InputEvent, Insets, Key, NamedKey, Point, PointerButton,
    PointerId, Rect, Size, WheelDelta,
};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, DssStyle, EventContext, EventPhase, EventStatus, FocusStyle, LayoutContext,
    LayoutResult, Property, PropertyRegistration, Signal, StyleTarget, UiEnvironment, Widget,
};

use crate::number_input::{Stepper, paint_arrow};

const DEFAULT_WIDTH: f32 = 96.0;
const HORIZONTAL_PADDING: f32 = 8.0;
const VERTICAL_PADDING: f32 = 6.0;
const BORDER_WIDTH: f32 = 1.0;
const STEPPER_WIDTH: f32 = 20.0;

/// A time of day with hour and minute precision.
///
/// The type carries no date, no seconds, and no time zone: widgets never read
/// platform time, so applications supply the initial value.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Time {
    hour: u8,
    minute: u8,
}

impl Time {
    /// Creates a time, or `None` when the hour or minute is out of range.
    #[must_use]
    pub const fn new(hour: u8, minute: u8) -> Option<Self> {
        if hour > 23 || minute > 59 {
            return None;
        }
        Some(Self { hour, minute })
    }

    /// Returns the hour, 0 through 23.
    #[must_use]
    pub const fn hour(self) -> u8 {
        self.hour
    }

    /// Returns the minute, 0 through 59.
    #[must_use]
    pub const fn minute(self) -> u8 {
        self.minute
    }
}

impl fmt::Display for Time {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:02}:{:02}", self.hour, self.minute)
    }
}

/// The editable column of a [`TimePicker`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Column {
    Hour,
    Minute,
}

/// A compact `HH:MM` spinner with an active hour or minute column.
///
/// The control follows the [`crate::NumberInput`] stepper idiom: the stacked
/// arrows on the right, `ArrowUp`/`ArrowDown`, and the pointer wheel step the
/// active column, wrapping at 24 hours and 60 minutes. `ArrowLeft`/`ArrowRight`
/// and clicking a column switch which one is active; the focused column is
/// highlighted. Typing digits edits the active column directly: a two-digit
/// entry commits immediately, and a first digit that cannot start a valid
/// two-digit value (like `7` for hours) commits as a single digit. Enter
/// commits a partial entry, Escape discards it, Backspace on an empty entry
/// zeroes the column, and losing focus commits.
///
/// The value is a [`Property<Time>`]: bind application state with
/// `runtime.bind(&picker.time(), &state.alarm)`. Every write is normalized:
/// out-of-range hours and minutes clamp to 23 and 59, including
/// `UiRuntime::bind` copies. [`Self::changed`] fires only on user interaction.
/// The widget never reads the platform clock: supply the initial time with
/// [`Self::with_time`].
pub struct TimePicker {
    time: Property<Time>,
    committed: Time,
    changed: Signal<Time>,
    minute_step: u8,
    active: Column,
    buffer: String,
    focused: bool,
    pressed_stepper: Option<Stepper>,
    pressed_pointer: Option<PointerId>,
    text_layout: TextLayout,
    text_style: TextStyle,
    padding: Insets,
    viewport: Size,
}

impl TimePicker {
    /// Creates a picker valued at midnight with a minute step of one.
    #[must_use]
    pub fn new() -> Self {
        Self::with_time(Time::default())
    }

    /// Creates a picker valued at `time`, clamped to a valid time of day.
    #[must_use]
    pub fn with_time(time: Time) -> Self {
        let time = clamp_time(time);
        Self {
            time: Property::normalized(time, clamp_time),
            committed: time,
            changed: Signal::new(),
            minute_step: 1,
            active: Column::Hour,
            buffer: String::new(),
            focused: false,
            pressed_stepper: None,
            pressed_pointer: None,
            text_layout: empty_layout(),
            text_style: TextStyle::new(1.0, Color::BLACK),
            padding: default_padding(),
            viewport: Size::ZERO,
        }
    }

    /// Returns this picker with an explicit minute step, clamped to 1 through
    /// 59. The hour column always steps by one.
    #[must_use]
    pub fn with_minute_step(mut self, step: u8) -> Self {
        self.minute_step = step.clamp(1, 59);
        self
    }

    /// Returns the time property shared with this picker.
    ///
    /// Every write is clamped to a valid time of day, including
    /// `UiRuntime::bind` copies. The property's `changed` signal fires on every
    /// write; [`Self::changed`] fires only on user interaction. Read the scalar
    /// with `picker.time().get()`.
    pub fn time(&self) -> Property<Time> {
        self.time.clone()
    }

    /// Returns a signal emitted when a user step, digit entry, or commit
    /// changes the time.
    #[must_use]
    pub fn changed(&self) -> Signal<Time> {
        self.changed.clone()
    }

    /// Returns the minute step used by the arrows and the wheel.
    #[must_use]
    pub const fn minute_step(&self) -> u8 {
        self.minute_step
    }

    /// Replaces the committed time without emitting [`Self::changed`].
    ///
    /// Out-of-range hours and minutes clamp to 23 and 59. Any partial digit
    /// entry is discarded.
    pub fn set_time(&mut self, time: Time) {
        self.apply_time_state(time, false);
    }

    /// Applies an external property write (a binding copy or direct `set`) to
    /// the display. User edits leave the property equal to `committed`, so this
    /// is a no-op mid-entry and preserves the partial digit buffer.
    fn reconcile_time(&mut self) {
        let stored = self.time.get();
        if stored != self.committed {
            self.committed = stored;
            self.buffer.clear();
        }
    }

    fn column_text(&self, column: Column) -> String {
        if self.active == column && !self.buffer.is_empty() {
            return self.buffer.clone();
        }
        let value = match column {
            Column::Hour => self.committed.hour,
            Column::Minute => self.committed.minute,
        };
        format!("{value:02}")
    }

    fn display(&self) -> String {
        format!(
            "{}:{}",
            self.column_text(Column::Hour),
            self.column_text(Column::Minute)
        )
    }

    /// Commits `value` as the new time, notifying user listeners when it
    /// differs from the previous committed time.
    fn apply_time_state(&mut self, value: Time, user: bool) {
        let before = self.committed;
        let value = clamp_time(value);
        self.committed = value;
        self.buffer.clear();
        self.time.set(value);
        if user && value != before {
            self.changed.emit(&value);
        }
    }

    fn apply_time(&mut self, value: Time, context: &mut EventContext<'_>, user: bool) {
        self.apply_time_state(value, user);
        context.request_layout();
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn step_state(&mut self, column: Column, direction: i32) -> bool {
        let mut next = self.committed;
        match column {
            Column::Hour => {
                next.hour = (i32::from(next.hour) + direction).rem_euclid(24) as u8;
            }
            Column::Minute => {
                next.minute = (i32::from(next.minute) + direction * i32::from(self.minute_step))
                    .rem_euclid(60) as u8;
            }
        }
        if next == self.committed {
            return false;
        }
        self.apply_time_state(next, true);
        true
    }

    fn step_column(&mut self, column: Column, direction: i32, context: &mut EventContext<'_>) {
        if self.step_state(column, direction) {
            context.request_layout();
        }
    }

    /// Commits the partial digit entry into the active column, clamped.
    fn commit_buffer(&mut self, context: &mut EventContext<'_>) -> bool {
        if self.buffer.is_empty() {
            return false;
        }
        let value = self.buffer.parse::<u8>().unwrap_or(0);
        let mut next = self.committed;
        match self.active {
            Column::Hour => next.hour = value,
            Column::Minute => next.minute = value,
        }
        self.apply_time(next, context, true);
        true
    }

    /// Appends a typed digit, committing on a full two-digit entry or on a
    /// first digit that cannot start a valid two-digit value.
    fn push_digit(&mut self, digit: char, context: &mut EventContext<'_>) {
        self.buffer.push(digit);
        let max_prefix = match self.active {
            Column::Hour => 2,
            Column::Minute => 5,
        };
        if self.buffer.len() >= 2 || digit.to_digit(10).unwrap_or(0) > max_prefix {
            self.commit_buffer(context);
        } else {
            context.request_layout();
        }
    }

    fn switch_column(&mut self, column: Column, context: &mut EventContext<'_>) {
        if self.active == column {
            return;
        }
        self.commit_buffer(context);
        self.active = column;
        context.request_redraw();
    }

    fn zero_active_column(&mut self, context: &mut EventContext<'_>) {
        let mut next = self.committed;
        match self.active {
            Column::Hour => next.hour = 0,
            Column::Minute => next.minute = 0,
        }
        self.apply_time(next, context, true);
    }

    /// The x boundaries of the two columns inside the padded text area.
    fn column_bounds(&self) -> (f32, f32, f32) {
        let hour_len = self.column_text(Column::Hour).len();
        let hour_end = self.padding.left + self.text_layout.caret_rect(hour_len, 1.0).origin.x;
        let minute_start =
            self.padding.left + self.text_layout.caret_rect(hour_len + 1, 1.0).origin.x;
        let text_end = self.padding.left + self.text_layout.size().width();
        (hour_end, minute_start, text_end)
    }

    fn column_at(&self, position: Point) -> Option<Column> {
        if position.y < 0.0 || position.y > self.viewport.height() {
            return None;
        }
        let (hour_end, minute_start, text_end) = self.column_bounds();
        if position.x >= self.padding.left && position.x < hour_end {
            return Some(Column::Hour);
        }
        if position.x >= minute_start && position.x < text_end {
            return Some(Column::Minute);
        }
        None
    }

    fn stepper_at(&self, position: Point) -> Option<Stepper> {
        let left = self.viewport.width() - STEPPER_WIDTH;
        if position.x < left
            || position.x > self.viewport.width()
            || position.y < 0.0
            || position.y > self.viewport.height()
        {
            return None;
        }
        Some(if position.y < self.viewport.height() / 2.0 {
            Stepper::Up
        } else {
            Stepper::Down
        })
    }
}

impl Default for TimePicker {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for TimePicker {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.time);
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        self.reconcile_time();
        let style = context.style();
        let environment = context.environment();
        let font = environment.font_for(&style);
        self.text_style = TextStyle::new_with_font(
            font.clone(),
            style.foreground_or(environment.theme().foreground()),
        );
        self.padding = style.padding_or(default_padding());
        self.text_layout =
            environment
                .text_shaper()
                .layout(&self.display(), &self.text_style, None);
        let font_size = font.pixel_size(environment.logical_dpi());
        let width = (self.text_layout.size().width() + self.padding.horizontal() + STEPPER_WIDTH)
            .max(DEFAULT_WIDTH);
        let height = (self.text_layout.size().height() + self.padding.vertical())
            .max(font_size + self.padding.vertical());
        self.viewport = constraints.constrain(size(width, height));
        LayoutResult::new(self.viewport)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("time-picker")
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
        let foreground = style.foreground_or(theme.foreground());
        let accent = style.accent_or(theme.accent());
        let transition = context.transition();
        let bg = style.background_or(theme.surface());
        if !crate::glass::try_paint_glass_control(context, bounds, radius, bg, theme) {
            context.fill_rounded_rect(bounds, radius, bg);
        }
        let border = style.border.map_or_else(
            || transition.focus_color(theme.border(), accent),
            |border| border.color,
        );
        let border_width = style.border.map_or(BORDER_WIDTH, |border| border.width);
        context.stroke_rounded_rect(
            bounds,
            crate::glass::glass_corners(radius, theme),
            border_width,
            border,
        );

        let (hour_end, minute_start, text_end) = self.column_bounds();
        let text_top = bounds.origin.y + self.padding.top;
        let text_height = (self.viewport.height() - self.padding.vertical()).max(1.0);
        if self.focused {
            let (left, right) = match self.active {
                Column::Hour => (self.padding.left, hour_end),
                Column::Minute => (minute_start, text_end),
            };
            context.fill_rect(
                Rect::new(
                    Point::new(bounds.origin.x + left, text_top),
                    size((right - left).max(0.0), text_height),
                ),
                theme.selection(),
            );
        }
        let layout = if self.text_layout.color() == foreground {
            self.text_layout.clone()
        } else {
            self.text_layout.clone().with_color(foreground)
        };
        context.draw_text(
            layout,
            Point::new(bounds.origin.x + self.padding.left, text_top),
        );

        // Stepper column: a divider, two stacked buttons, and their arrows.
        let stepper_x = bounds.origin.x + self.viewport.width() - STEPPER_WIDTH;
        let mid_y = bounds.origin.y + self.viewport.height() / 2.0;
        context.fill_rect(
            Rect::new(
                Point::new(stepper_x, bounds.origin.y),
                size(BORDER_WIDTH, self.viewport.height()),
            ),
            border,
        );
        let up = Rect::new(
            Point::new(stepper_x + BORDER_WIDTH, bounds.origin.y),
            size(STEPPER_WIDTH - BORDER_WIDTH, self.viewport.height() / 2.0),
        );
        let down = Rect::new(
            Point::new(stepper_x + BORDER_WIDTH, mid_y),
            size(STEPPER_WIDTH - BORDER_WIDTH, self.viewport.height() / 2.0),
        );
        if self.pressed_stepper == Some(Stepper::Up) {
            context.fill_rect(up, theme.control_pressed_background());
        }
        if self.pressed_stepper == Some(Stepper::Down) {
            context.fill_rect(down, theme.control_pressed_background());
        }
        context.fill_rect(
            Rect::new(
                Point::new(stepper_x, mid_y),
                size(STEPPER_WIDTH, BORDER_WIDTH),
            ),
            border,
        );
        paint_arrow(
            context,
            Point::new(
                up.origin.x + (up.size.width() - 8.0) / 2.0,
                up.origin.y + (up.size.height() - 4.0) / 2.0,
            ),
            true,
            foreground,
        );
        paint_arrow(
            context,
            Point::new(
                down.origin.x + (down.size.width() - 8.0) / 2.0,
                down.origin.y + (down.size.height() - 4.0) / 2.0,
            ),
            false,
            foreground,
        );
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        self.reconcile_time();
        match event {
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                context.request_focus();
                if let Some(stepper) = self.stepper_at(pointer.position) {
                    context.capture_pointer(pointer.pointer_id);
                    self.pressed_stepper = Some(stepper);
                    self.pressed_pointer = Some(pointer.pointer_id);
                } else if let Some(column) = self.column_at(pointer.position) {
                    self.switch_column(column, context);
                }
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerUp(pointer) => {
                if self.pressed_pointer != Some(pointer.pointer_id) {
                    return EventStatus::Ignored;
                }
                let pressed = self.pressed_stepper.take();
                self.pressed_pointer = None;
                context.release_pointer(pointer.pointer_id);
                if let Some(stepper) = pressed
                    && self.stepper_at(pointer.position) == Some(stepper)
                {
                    self.step_column(
                        self.active,
                        if stepper == Stepper::Up { 1 } else { -1 },
                        context,
                    );
                }
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerCancel(pointer) => {
                self.pressed_stepper = None;
                self.pressed_pointer = None;
                context.release_pointer(pointer.pointer_id);
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::TextInput(text) => {
                for digit in text.chars().filter(char::is_ascii_digit) {
                    self.push_digit(digit, context);
                }
                EventStatus::Handled
            }
            InputEvent::Wheel(wheel) => {
                let delta = match wheel.delta {
                    WheelDelta::Pixels(delta) => delta,
                    WheelDelta::Lines(delta) => Point::new(delta.x * 24.0, delta.y * 24.0),
                };
                if delta.y.abs() < f32::EPSILON {
                    return EventStatus::Ignored;
                }
                let column = self.column_at(wheel.position).unwrap_or(self.active);
                self.step_column(column, if delta.y > 0.0 { 1 } else { -1 }, context);
                // Consumed the wheel; do not also scroll an ancestor.
                context.stop_propagation();
                EventStatus::Handled
            }
            InputEvent::KeyDown(key) => self.handle_key(context, key),
            InputEvent::FocusChanged(FocusChanged { focused }) => {
                self.focused = *focused == Some(context.current_target());
                if !self.focused {
                    self.commit_buffer(context);
                }
                context.request_redraw();
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn focus_style(&self) -> Option<FocusStyle> {
        // The border already tints toward the accent on focus.
        Some(FocusStyle::None)
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn accessibility(&self) -> Accessibility {
        Accessibility::new(AccessibilityRole::TextField)
            .with_value(self.committed.to_string())
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(
                AccessibilityActions::FOCUS
                    | AccessibilityActions::SET_VALUE
                    | AccessibilityActions::INCREMENT
                    | AccessibilityActions::DECREMENT,
            )
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        match action {
            AccessibilityAction::SetValue(value) => {
                let Some(time) = parse_time(value) else {
                    return false;
                };
                self.set_time(time);
                true
            }
            AccessibilityAction::Increment => self.step_state(self.active, 1),
            AccessibilityAction::Decrement => self.step_state(self.active, -1),
            _ => false,
        }
    }
}

impl TimePicker {
    fn handle_key(
        &mut self,
        context: &mut EventContext<'_>,
        key: &drawen_core::KeyEvent,
    ) -> EventStatus {
        match key.key {
            Key::Named(NamedKey::ArrowUp) => {
                self.step_column(self.active, 1, context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowDown) => {
                self.step_column(self.active, -1, context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowLeft) => {
                self.switch_column(Column::Hour, context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowRight) => {
                self.switch_column(Column::Minute, context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::Enter) => {
                self.commit_buffer(context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::Escape) => {
                if self.buffer.is_empty() {
                    return EventStatus::Ignored;
                }
                self.buffer.clear();
                context.request_layout();
                EventStatus::Handled
            }
            Key::Named(NamedKey::Backspace | NamedKey::Delete) => {
                if self.buffer.pop().is_some() {
                    context.request_layout();
                } else {
                    self.zero_active_column(context);
                }
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }
}

fn clamp_time(time: Time) -> Time {
    Time {
        hour: time.hour.min(23),
        minute: time.minute.min(59),
    }
}

/// Parses `HH:MM` (also accepting `H:M`), returning `None` when invalid.
fn parse_time(value: &str) -> Option<Time> {
    let (hour, minute) = value.trim().split_once(':')?;
    let hour = hour.parse::<u8>().ok()?;
    let minute = minute.parse::<u8>().ok()?;
    Time::new(hour, minute)
}

fn default_padding() -> Insets {
    Insets::new(
        VERTICAL_PADDING,
        HORIZONTAL_PADDING,
        VERTICAL_PADDING,
        HORIZONTAL_PADDING,
    )
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("time picker sizes are non-negative and not NaN")
}

fn empty_layout() -> TextLayout {
    drawen_render::FontdueTextShaper::ubuntu_light().layout(
        "",
        &TextStyle::new(1.0, Color::BLACK),
        None,
    )
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_core::{KeyCode, Modifiers, PointerButtons, PointerEvent, WheelEvent};
    use drawen_ui::UiRuntime;

    use super::*;

    fn viewport() -> Constraints {
        Constraints::tight(size(120.0, 40.0)).expect("valid constraints")
    }

    fn focused_runtime(picker: TimePicker) -> UiRuntime {
        let mut runtime = UiRuntime::new(picker);
        runtime
            .layout(viewport())
            .expect("time picker layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("picker focuses");
        runtime
    }

    fn key(key: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(key),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    fn type_text(runtime: &mut UiRuntime, text: &str) {
        let _ = runtime.dispatch_event(&InputEvent::TextInput(text.into()));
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

    fn time(hour: u8, minute: u8) -> Time {
        Time::new(hour, minute).expect("valid test time")
    }

    #[test]
    fn arrows_step_the_active_column_with_wrap() {
        let picker = TimePicker::with_time(time(23, 59));
        let value = picker.time();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = picker.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |time| changes.borrow_mut().push(*time)
        });
        let mut runtime = focused_runtime(picker);

        let _ = runtime.dispatch_event(&key(NamedKey::ArrowUp)); // hour wraps
        assert_eq!(value.get(), time(0, 59));
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowRight));
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowUp)); // minute wraps
        assert_eq!(value.get(), time(0, 0));
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown)); // minute wraps back
        assert_eq!(value.get(), time(0, 59));
        assert_eq!(
            *changes.borrow(),
            vec![time(0, 59), time(0, 0), time(0, 59)]
        );
    }

    #[test]
    fn minute_step_wraps_within_the_hour() {
        let picker = TimePicker::with_time(time(8, 45)).with_minute_step(15);
        let value = picker.time();
        let mut runtime = focused_runtime(picker);
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowRight));
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowUp));
        assert_eq!(value.get(), time(8, 0));
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        assert_eq!(value.get(), time(8, 45));
    }

    #[test]
    fn digits_commit_on_two_entries_or_an_impossible_prefix() {
        let picker = TimePicker::new();
        let value = picker.time();
        let mut runtime = focused_runtime(picker);

        type_text(&mut runtime, "1");
        assert_eq!(value.get(), time(0, 0)); // partial entry stays pending
        type_text(&mut runtime, "2");
        assert_eq!(value.get(), time(12, 0));

        let _ = runtime.dispatch_event(&key(NamedKey::ArrowRight));
        type_text(&mut runtime, "7"); // cannot start a two-digit minute
        assert_eq!(value.get(), time(12, 7));
        type_text(&mut runtime, "4");
        type_text(&mut runtime, "5");
        assert_eq!(value.get(), time(12, 45));

        // Out-of-range two-digit entries clamp on commit.
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowLeft));
        type_text(&mut runtime, "29");
        assert_eq!(value.get(), time(23, 45));
    }

    #[test]
    fn enter_commits_partial_and_escape_discards_it() {
        let picker = TimePicker::new();
        let value = picker.time();
        let mut runtime = focused_runtime(picker);

        type_text(&mut runtime, "1");
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        assert_eq!(value.get(), time(1, 0));

        type_text(&mut runtime, "2");
        let _ = runtime.dispatch_event(&key(NamedKey::Escape));
        assert_eq!(value.get(), time(1, 0));
        // The discarded buffer does not linger: the next digit starts fresh.
        type_text(&mut runtime, "3");
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        assert_eq!(value.get(), time(3, 0));
    }

    #[test]
    fn backspace_zeroes_the_column_when_the_buffer_is_empty() {
        let picker = TimePicker::with_time(time(5, 30));
        let value = picker.time();
        let mut runtime = focused_runtime(picker);
        let _ = runtime.dispatch_event(&key(NamedKey::Backspace));
        assert_eq!(value.get(), time(0, 30));
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowRight));
        let _ = runtime.dispatch_event(&key(NamedKey::Backspace));
        assert_eq!(value.get(), time(0, 0));
    }

    #[test]
    fn stepper_clicks_step_the_active_column() {
        let picker = TimePicker::with_time(time(10, 10));
        let value = picker.time();
        let mut runtime = UiRuntime::new(picker);
        runtime.layout(viewport()).expect("layout succeeds");

        // Focus and activate the minute column by clicking its text.
        let environment = UiEnvironment::default();
        let font = environment.font_for(&DssStyle::default());
        let style = TextStyle::new_with_font(font, environment.theme().foreground());
        let layout = environment.text_shaper().layout("10:10", &style, None);
        let minute_start = HORIZONTAL_PADDING + layout.caret_rect(3, 1.0).origin.x;
        let text_end = HORIZONTAL_PADDING + layout.size().width();
        let minute_x = f32::midpoint(minute_start, text_end);
        let _ = runtime.dispatch_event(&pointer(Point::new(minute_x, 20.0), false));
        let _ = runtime.dispatch_event(&pointer(Point::new(minute_x, 20.0), true));

        // Stepper up sits in the top half of the rightmost column.
        let bounds = runtime.bounds(runtime.root()).expect("picker has bounds");
        let stepper_x = bounds.origin.x + bounds.size.width() - STEPPER_WIDTH / 2.0;
        let up = Point::new(stepper_x, bounds.origin.y + 5.0);
        let _ = runtime.dispatch_event(&pointer(up, false));
        let _ = runtime.dispatch_event(&pointer(up, true));
        assert_eq!(value.get(), time(10, 11));
        runtime.layout(viewport()).expect("relayout after step");

        let down = Point::new(stepper_x, bounds.origin.y + bounds.size.height() - 5.0);
        let _ = runtime.dispatch_event(&pointer(down, false));
        let _ = runtime.dispatch_event(&pointer(down, true));
        assert_eq!(value.get(), time(10, 10));
    }

    #[test]
    fn wheel_steps_the_column_under_the_pointer() {
        let picker = TimePicker::with_time(time(10, 10));
        let value = picker.time();
        let mut runtime = focused_runtime(picker);
        let environment = UiEnvironment::default();
        let font = environment.font_for(&DssStyle::default());
        let style = TextStyle::new_with_font(font, environment.theme().foreground());
        let layout = environment.text_shaper().layout("10:10", &style, None);
        let hour_x = HORIZONTAL_PADDING + layout.caret_rect(1, 1.0).origin.x;
        let _ = runtime.dispatch_event(&InputEvent::Wheel(WheelEvent {
            position: Point::new(hour_x, 20.0),
            delta: WheelDelta::Lines(Point::new(0.0, 1.0)),
            modifiers: Modifiers::NONE,
        }));
        assert_eq!(value.get(), time(11, 10));
    }

    #[test]
    fn writes_normalize_and_user_signal_stays_user_only() {
        let picker = TimePicker::new();
        let value = picker.time();
        let property_changes = Rc::new(RefCell::new(Vec::new()));
        let user_changes = Rc::new(RefCell::new(Vec::new()));
        let _property = value.subscribe({
            let property_changes = Rc::clone(&property_changes);
            move |time| property_changes.borrow_mut().push(*time)
        });
        let _user = picker.changed().subscribe({
            let user_changes = Rc::clone(&user_changes);
            move |time| user_changes.borrow_mut().push(*time)
        });
        let mut runtime = focused_runtime(picker);

        value.set(Time {
            hour: 99,
            minute: 99,
        });
        assert_eq!(value.get(), time(23, 59));
        assert_eq!(property_changes.borrow().len(), 1);
        assert!(user_changes.borrow().is_empty());

        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        assert_eq!(value.get(), time(22, 59));
        assert_eq!(user_changes.borrow().len(), 1);
    }

    #[test]
    fn bound_time_follows_application_state() {
        let state = Property::new(time(9, 30));
        let picker = TimePicker::new();
        let value = picker.time();
        let mut runtime = UiRuntime::new(picker);
        let _binding = runtime.bind(&value, &state);
        runtime.layout(viewport()).expect("layout succeeds");
        assert_eq!(value.get(), time(9, 30));

        state.set(Time {
            hour: 25,
            minute: 61,
        });
        assert_eq!(value.get(), time(23, 59));
    }

    #[test]
    fn accessibility_parses_and_steps() {
        let mut picker = TimePicker::with_time(time(10, 10));
        assert_eq!(picker.accessibility().value.as_deref(), Some("10:10"));
        assert!(picker.accessibility_action(&AccessibilityAction::SetValue("7:05".into())));
        assert_eq!(picker.time().get(), time(7, 5));
        assert!(!picker.accessibility_action(&AccessibilityAction::SetValue("25:00".into())));
        assert!(picker.accessibility_action(&AccessibilityAction::Increment));
        assert_eq!(picker.time().get(), time(8, 5));
        assert!(picker.accessibility_action(&AccessibilityAction::Decrement));
        assert_eq!(picker.time().get(), time(7, 5));
    }
}
