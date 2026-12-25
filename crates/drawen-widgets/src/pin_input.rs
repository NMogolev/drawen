//! A segmented digit input for PIN codes and one-time passwords.

use std::time::Duration;

use drawen_core::{
    Constraints, InputEvent, Key, Modifiers, NamedKey, Point, PointerButton, Rect, Size,
};
use drawen_render::{PaintContext, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityRole, AccessibilityState, DssStyle, EventContext, EventPhase,
    EventStatus, LayoutContext, LayoutResult, Property, PropertyRegistration, Signal, StyleTarget,
    UiEnvironment, Widget,
};

const DEFAULT_LENGTH: usize = 6;
const MIN_LENGTH: usize = 1;
const MAX_LENGTH: usize = 12;
const CELL_WIDTH: f32 = 42.0;
const CELL_HEIGHT: f32 = 48.0;
const MASK_DOT_RADIUS: f32 = 4.5;
const CARET_WIDTH: f32 = 1.5;
const BLINK_INTERVAL: Duration = Duration::from_millis(530);

/// A convenience alias for one-time password entry.
pub type OtpInput = PinInput;

/// A segmented numeric input for PIN codes and OTP verification.
///
/// Digits fill individual cells from left to right with automatic advance,
/// Backspace retreat, arrow navigation, and full-code paste (`Ctrl/Cmd+V`).
/// Enable [`Self::with_masked`] to hide entered digits behind dots.
pub struct PinInput {
    length: usize,
    value: Property<String>,
    masked: Property<bool>,
    changed: Signal<String>,
    completed: Signal<String>,
    active: usize,
    focused: bool,
    blink_elapsed: Duration,
    blink_enabled: bool,
    gap: f32,
    size: Size,
    label: Option<String>,
}

impl PinInput {
    /// Creates a six-digit [`PinInput`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_cell_count(DEFAULT_LENGTH)
    }

    /// Creates a [`PinInput`] with `length` digit cells (clamped to `1..=12`).
    #[must_use]
    pub fn with_cell_count(length: usize) -> Self {
        let length = length.clamp(MIN_LENGTH, MAX_LENGTH);
        Self {
            length,
            value: Property::normalized(String::new(), move |raw: String| {
                filter_digits(&raw, length)
            }),
            masked: Property::new(false),
            changed: Signal::new(),
            completed: Signal::new(),
            active: 0,
            focused: false,
            blink_elapsed: Duration::ZERO,
            blink_enabled: true,
            gap: 8.0,
            size: Size::ZERO,
            label: None,
        }
    }

    /// Sets the number of digit cells (clamped to `1..=12`).
    #[must_use]
    pub fn with_length(mut self, length: usize) -> Self {
        self.length = length.clamp(MIN_LENGTH, MAX_LENGTH);
        let max_len = self.length;
        let current = filter_digits(&self.value.get(), max_len);
        self.value = Property::normalized(current, move |raw: String| filter_digits(&raw, max_len));
        self.active = self.active.min(self.length - 1);
        self
    }

    /// Sets the initial code value. Non-digit characters are stripped.
    #[must_use]
    pub fn with_value(mut self, value: impl Into<String>) -> Self {
        self.set_value(value);
        self
    }

    /// Replaces the code value without emitting user-only signals.
    pub fn set_value(&mut self, value: impl Into<String>) {
        self.value.set(value.into());
        self.active = self.value.get().len().min(self.length - 1);
    }

    /// Returns the shared value property containing only ASCII digits.
    pub fn value(&self) -> Property<String> {
        self.value.clone()
    }

    /// Sets whether digits are masked with dots.
    #[must_use]
    pub fn with_masked(self, masked: bool) -> Self {
        self.masked.set(masked);
        self
    }

    /// Shows or hides digits behind dots.
    pub fn set_masked(&mut self, masked: bool) {
        self.masked.set(masked);
    }

    /// Returns the shared masking property.
    pub fn masked(&self) -> Property<bool> {
        self.masked.clone()
    }

    /// Sets an accessible label.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns the number of digit cells.
    #[must_use]
    pub const fn length(&self) -> usize {
        self.length
    }

    /// Returns whether every cell contains a digit.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.value.get().len() == self.length
    }

    /// Returns a signal emitted when the user modifies the code.
    #[must_use]
    pub fn changed(&self) -> Signal<String> {
        self.changed.clone()
    }

    /// Returns a signal emitted when the user completes all cells.
    #[must_use]
    pub fn completed(&self) -> Signal<String> {
        self.completed.clone()
    }

    fn caret_visible(&self) -> bool {
        if !self.blink_enabled {
            return true;
        }
        (self.blink_elapsed.as_millis() / BLINK_INTERVAL.as_millis()).is_multiple_of(2)
    }

    fn reset_blink(&mut self) {
        self.blink_elapsed = Duration::ZERO;
    }

    #[allow(clippy::cast_precision_loss)]
    fn cell_rect(&self, origin: Point, index: usize) -> Rect {
        let x = origin.x + index as f32 * (CELL_WIDTH + self.gap);
        Rect::new(Point::new(x, origin.y), size(CELL_WIDTH, CELL_HEIGHT))
    }

    fn cell_at(&self, local: Point) -> Option<usize> {
        if local.y < 0.0 || local.y > CELL_HEIGHT {
            return None;
        }
        (0..self.length).find(|&index| self.cell_rect(Point::ZERO, index).contains(local))
    }

    fn commit_user_value(&mut self, next: &str, context: &mut EventContext<'_>) {
        let normalized = filter_digits(next, self.length);
        let changed = self.value.set(normalized.clone());
        self.reset_blink();
        if changed {
            self.changed.emit(&normalized);
            if normalized.len() == self.length {
                self.completed.emit(&normalized);
            }
        }
        context.request_redraw();
    }

    fn insert_digits(&mut self, text: &str, context: &mut EventContext<'_>, paste: bool) {
        let digits: String = text.chars().filter(char::is_ascii_digit).collect();
        if digits.is_empty() {
            return;
        }
        let mut chars: Vec<char> = self.value.get().chars().collect();
        if paste && digits.len() >= self.length {
            let next: String = digits.chars().take(self.length).collect();
            self.active = self.length - 1;
            self.commit_user_value(&next, context);
            return;
        }
        let mut pos = self.active.min(chars.len());
        for ch in digits.chars() {
            if pos >= self.length {
                break;
            }
            if pos < chars.len() {
                chars[pos] = ch;
            } else {
                chars.push(ch);
            }
            pos += 1;
        }
        self.active = pos.min(self.length - 1);
        let next: String = chars.into_iter().take(self.length).collect();
        self.commit_user_value(&next, context);
    }

    fn delete_backward(&mut self, context: &mut EventContext<'_>) {
        let mut chars: Vec<char> = self.value.get().chars().collect();
        if chars.is_empty() {
            self.active = 0;
            return;
        }
        if self.active < chars.len() {
            chars.remove(self.active);
            self.active = self.active.saturating_sub(1);
        } else {
            chars.pop();
            self.active = chars.len().saturating_sub(1);
        }
        let next: String = chars.into_iter().collect();
        self.commit_user_value(&next, context);
    }

    fn delete_forward(&mut self, context: &mut EventContext<'_>) {
        let mut chars: Vec<char> = self.value.get().chars().collect();
        if self.active < chars.len() {
            chars.remove(self.active);
            let next: String = chars.into_iter().collect();
            self.commit_user_value(&next, context);
        }
    }

    fn handle_key(
        &mut self,
        context: &mut EventContext<'_>,
        key: &drawen_core::KeyEvent,
    ) -> EventStatus {
        let command =
            key.modifiers.contains(Modifiers::CONTROL) || key.modifiers.contains(Modifiers::META);
        if let Key::Character(character) = &key.key
            && command
        {
            if character.eq_ignore_ascii_case("v") {
                if let Some(text) = context.read_clipboard() {
                    self.insert_digits(&text, context, true);
                }
                return EventStatus::Handled;
            }
            if character.eq_ignore_ascii_case("c") {
                if !self.masked.get() {
                    let current = self.value.get();
                    context.write_clipboard(&current);
                }
                return EventStatus::Handled;
            }
        }
        match key.key {
            Key::Named(NamedKey::Backspace) => {
                self.delete_backward(context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::Delete) => {
                self.delete_forward(context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowLeft) => {
                self.active = self.active.saturating_sub(1);
                self.reset_blink();
                context.request_redraw();
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowRight) => {
                self.active = (self.active + 1).min(self.length - 1);
                self.reset_blink();
                context.request_redraw();
                EventStatus::Handled
            }
            Key::Named(NamedKey::Home) => {
                self.active = 0;
                self.reset_blink();
                context.request_redraw();
                EventStatus::Handled
            }
            Key::Named(NamedKey::End) => {
                self.active = self.value.get().len().min(self.length - 1);
                self.reset_blink();
                context.request_redraw();
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }
}

impl Default for PinInput {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for PinInput {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.paint(&self.value);
        properties.paint(&self.masked);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("pin-input")
    }

    #[allow(clippy::cast_precision_loss)]
    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let environment = context.environment();
        let theme = environment.theme();
        self.gap = theme.spacing_sm();
        self.blink_enabled = environment.animations_enabled();
        let width = self.length as f32 * CELL_WIDTH + (self.length - 1) as f32 * self.gap;
        self.size = constraints.constrain(size(width, CELL_HEIGHT));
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
        let accent = style.accent_or(theme.accent());
        let foreground = style.foreground_or(theme.foreground());
        let radius = style.corner_radius_or(theme.corner_radius());
        let value = self.value.get();
        let digits: Vec<char> = value.chars().collect();
        let masked = self.masked.get();
        let mut font = environment.font_for(style);
        font.set_size(drawen_render::FontSize::Pixels(theme.font_size_lg()));
        let text_style = TextStyle::new_with_font(font, foreground);
        let shaper = environment.text_shaper();

        for index in 0..self.length {
            let cell = self.cell_rect(bounds.origin, index);
            let is_active = self.focused && index == self.active;
            let bg = if is_active {
                theme.surface()
            } else {
                theme.control_background()
            };
            let border = if is_active {
                accent
            } else if index < digits.len() {
                theme.border().mix_linear(accent, 0.25)
            } else {
                theme.border()
            };
            let stroke_width = if is_active { 1.5 } else { 1.0 };
            if !crate::glass::try_paint_glass_control(context, cell, radius, bg, theme) {
                context.fill_rounded_rect(cell, radius, bg);
            }
            context.stroke_rounded_rect(
                cell,
                crate::glass::glass_corners(radius, theme),
                stroke_width,
                border,
            );

            if let Some(digit) = digits.get(index) {
                if masked {
                    let dot_rect = Rect::new(
                        Point::new(
                            cell.origin.x + cell.size.width() / 2.0 - MASK_DOT_RADIUS,
                            cell.origin.y + cell.size.height() / 2.0 - MASK_DOT_RADIUS,
                        ),
                        size(MASK_DOT_RADIUS * 2.0, MASK_DOT_RADIUS * 2.0),
                    );
                    context.fill_rounded_rect(dot_rect, MASK_DOT_RADIUS, foreground);
                } else {
                    let mut buf = [0_u8; 4];
                    let text = digit.encode_utf8(&mut buf);
                    let layout = shaper.layout(text, &text_style, None);
                    context.draw_text(
                        layout.clone(),
                        Point::new(
                            cell.origin.x + (cell.size.width() - layout.size().width()) / 2.0,
                            cell.origin.y + (cell.size.height() - layout.size().height()) / 2.0,
                        ),
                    );
                }
            } else if is_active && self.caret_visible() {
                let caret_height = cell.size.height() * 0.44;
                context.fill_rect(
                    Rect::new(
                        Point::new(
                            cell.origin.x + (cell.size.width() - CARET_WIDTH) / 2.0,
                            cell.origin.y + (cell.size.height() - caret_height) / 2.0,
                        ),
                        size(CARET_WIDTH, caret_height),
                    ),
                    accent,
                );
            }
        }
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                context.request_focus();
                if let Some(index) = self.cell_at(pointer.position) {
                    let filled = self.value.get().len();
                    self.active = index.min(filled).min(self.length - 1);
                }
                self.reset_blink();
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::TextInput(text) => {
                self.insert_digits(text, context, false);
                EventStatus::Handled
            }
            InputEvent::KeyDown(key) => self.handle_key(context, key),
            InputEvent::FocusChanged(focus) => {
                self.focused = focus.focused == Some(context.current_target());
                if self.focused {
                    self.reset_blink();
                }
                context.request_redraw();
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn advance_animation(&mut self, delta: Duration, settle: bool) -> bool {
        if !settle && self.focused && self.blink_enabled {
            let before = self.caret_visible();
            self.blink_elapsed = self.blink_elapsed.saturating_add(delta);
            return before != self.caret_visible();
        }
        false
    }

    fn is_animating(&self) -> bool {
        self.focused && self.blink_enabled
    }

    fn next_animation_change_in(&self) -> Option<Duration> {
        if !self.is_animating() {
            return None;
        }
        let interval = BLINK_INTERVAL.as_millis();
        let wait = interval - self.blink_elapsed.as_millis() % interval;
        Some(Duration::from_millis(u64::try_from(wait).unwrap_or(0)))
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn accessibility(&self) -> Accessibility {
        let len = self.value.get().len();
        let value = if self.masked.get() {
            "•".repeat(len)
        } else {
            self.value.get()
        };
        let accessibility = Accessibility::new(AccessibilityRole::TextField)
            .with_value(value)
            .with_states(AccessibilityState::FOCUSABLE);
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility,
        }
    }
}

fn filter_digits(input: &str, max_len: usize) -> String {
    input
        .chars()
        .filter(char::is_ascii_digit)
        .take(max_len)
        .collect()
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0)).expect("pin input sizes are non-negative and finite")
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use drawen_core::{Clipboard, KeyCode};
    use drawen_render::{DisplayCommand, DisplayList};
    use drawen_ui::UiRuntime;

    use super::*;

    #[derive(Clone, Default)]
    struct SharedClipboard(Rc<RefCell<String>>);

    impl Clipboard for SharedClipboard {
        fn read_text(&mut self) -> Option<String> {
            let text = self.0.borrow();
            (!text.is_empty()).then(|| text.clone())
        }

        fn write_text(&mut self, text: &str) {
            text.clone_into(&mut self.0.borrow_mut());
        }
    }

    fn key(named: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(named),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    fn mounted(pin: PinInput) -> UiRuntime {
        let mut runtime = UiRuntime::new(pin);
        runtime
            .layout(Constraints::loose(size(600.0, 200.0)))
            .expect("layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("pin accepts focus");
        runtime
    }

    #[test]
    fn typing_digits_advances_and_emits_completed() {
        let pin = PinInput::new().with_length(4);
        let value = pin.value();
        let completed = Rc::new(RefCell::new(Vec::new()));
        let _sub = pin.completed().subscribe({
            let completed = Rc::clone(&completed);
            move |code| completed.borrow_mut().push(code.clone())
        });
        let mut runtime = mounted(pin);
        assert_eq!(
            runtime.dispatch_event(&InputEvent::TextInput("1a2".into())),
            EventStatus::Handled
        );
        assert_eq!(value.get(), "12");
        assert!(completed.borrow().is_empty());
        let _ = runtime.dispatch_event(&InputEvent::TextInput("34".into()));
        assert_eq!(value.get(), "1234");
        assert_eq!(*completed.borrow(), vec!["1234".to_string()]);
    }

    #[test]
    fn paste_fills_the_entire_code_and_backspace_deletes() {
        let pin = PinInput::new().with_length(6);
        let value = pin.value();
        let mut runtime = mounted(pin);
        let mut clipboard = SharedClipboard::default();
        clipboard.write_text("987-654");
        runtime.set_clipboard(clipboard);
        let paste = InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Character("v".into()),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::CONTROL,
        });
        assert_eq!(runtime.dispatch_event(&paste), EventStatus::Handled);
        assert_eq!(value.get(), "987654");
        let _ = runtime.dispatch_event(&key(NamedKey::Backspace));
        assert_eq!(value.get(), "98765");
    }

    #[test]
    fn masked_pin_hides_digits_when_painting() {
        let pin = PinInput::new()
            .with_length(4)
            .with_value("1234")
            .with_masked(true);
        let mut runtime = mounted(pin);
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        let has_digit = list.commands().iter().any(|cmd| {
            matches!(
                cmd,
                DisplayCommand::DrawText { layout, .. } if layout.text() == "1"
            )
        });
        assert!(!has_digit, "masked pin must not paint plain digits");
    }

    #[test]
    fn focused_pin_sleeps_between_caret_blinks() {
        let mut runtime = mounted(PinInput::new().with_length(4));
        runtime.settle_animations();
        assert_eq!(runtime.next_frame_in(), Some(BLINK_INTERVAL));
    }
}
