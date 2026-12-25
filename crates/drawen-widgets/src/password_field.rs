//! A password input with visibility toggle and strength indicator.

use std::time::Duration;

use drawen_core::{
    Color, Constraints, InputEvent, Key, Modifiers, NamedKey, Point, PointerButton, Rect, Size,
};
use drawen_render::{PaintContext, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityRole, AccessibilityState, DssStyle, EventContext, EventPhase,
    EventStatus, LayoutContext, LayoutResult, Property, PropertyRegistration, Signal, StyleTarget,
    UiEnvironment, Widget,
};

const DEFAULT_WIDTH: f32 = 260.0;
const FIELD_HEIGHT: f32 = 36.0;
const TOGGLE_SIZE: f32 = 26.0;
const STRENGTH_BAR_GAP: f32 = 6.0;
const STRENGTH_BAR_HEIGHT: f32 = 3.0;
const STRENGTH_SEGMENT_GAP: f32 = 4.0;
const STRENGTH_LABEL_HEIGHT: f32 = 16.0;
const CARET_WIDTH: f32 = 1.5;
const BLINK_INTERVAL: Duration = Duration::from_millis(530);

/// Strength classification for a password entered in [`PasswordField`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
pub enum PasswordStrength {
    /// No password entered.
    #[default]
    Empty,
    /// Too short or single character class.
    Weak,
    /// Moderate length or limited variety.
    Fair,
    /// Solid length and character mix.
    Good,
    /// Long password with broad character variety.
    Strong,
}

impl PasswordStrength {
    /// Evaluates `password` using length and character-class diversity.
    #[must_use]
    pub fn evaluate(password: &str) -> Self {
        if password.is_empty() {
            return Self::Empty;
        }
        let len = password.chars().count();
        let has_lower = password.chars().any(char::is_lowercase);
        let has_upper = password.chars().any(char::is_uppercase);
        let has_digit = password.chars().any(|ch| ch.is_ascii_digit());
        let has_symbol = password.chars().any(|ch| !ch.is_alphanumeric());
        let classes =
            u8::from(has_lower) + u8::from(has_upper) + u8::from(has_digit) + u8::from(has_symbol);
        let mut score = 0_u8;
        if len >= 6 {
            score += 1;
        }
        if len >= 10 {
            score += 1;
        }
        if len >= 14 {
            score += 1;
        }
        if classes >= 2 {
            score += 1;
        }
        if classes >= 3 {
            score += 1;
        }
        if classes == 4 {
            score += 1;
        }
        match score {
            0..=1 => Self::Weak,
            2..=3 => Self::Fair,
            4 => Self::Good,
            _ => Self::Strong,
        }
    }

    const fn filled_segments(self) -> usize {
        match self {
            Self::Empty => 0,
            Self::Weak => 1,
            Self::Fair => 2,
            Self::Good => 3,
            Self::Strong => 4,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Empty => "",
            Self::Weak => "Weak",
            Self::Fair => "Fair",
            Self::Good => "Good",
            Self::Strong => "Strong",
        }
    }

    fn color(self, theme: &dyn drawen_ui::Theme) -> Color {
        match self {
            Self::Empty => theme.border(),
            Self::Weak => theme.danger(),
            Self::Fair => theme.warning(),
            Self::Good => theme.accent(),
            Self::Strong => theme.success(),
        }
    }
}

/// A single-line password input with a reveal toggle and optional strength meter.
pub struct PasswordField {
    value: Property<String>,
    placeholder: Property<String>,
    revealed: Property<bool>,
    show_strength: Property<bool>,
    changed: Signal<String>,
    submitted: Signal<String>,
    caret: usize,
    focused: bool,
    toggle_hovered: bool,
    blink_elapsed: Duration,
    blink_enabled: bool,
    size: Size,
    label: Option<String>,
}

impl PasswordField {
    /// Creates an empty masked [`PasswordField`] with the strength meter enabled.
    #[must_use]
    pub fn new() -> Self {
        Self {
            value: Property::new(String::new()),
            placeholder: Property::new(String::new()),
            revealed: Property::new(false),
            show_strength: Property::new(true),
            changed: Signal::new(),
            submitted: Signal::new(),
            caret: 0,
            focused: false,
            toggle_hovered: false,
            blink_elapsed: Duration::ZERO,
            blink_enabled: true,
            size: Size::ZERO,
            label: None,
        }
    }

    /// Sets the initial password value.
    #[must_use]
    pub fn with_value(mut self, value: impl Into<String>) -> Self {
        self.set_value(value);
        self
    }

    /// Replaces the password value without emitting [`Self::changed`].
    pub fn set_value(&mut self, value: impl Into<String>) {
        self.value.set(value.into());
        self.caret = self.value.get().chars().count();
    }

    /// Returns the shared value property.
    pub fn value(&self) -> Property<String> {
        self.value.clone()
    }

    /// Sets the placeholder text shown while empty.
    #[must_use]
    pub fn with_placeholder(self, placeholder: impl Into<String>) -> Self {
        self.placeholder.set(placeholder.into());
        self
    }

    /// Replaces the placeholder text.
    pub fn set_placeholder(&mut self, placeholder: impl Into<String>) {
        self.placeholder.set(placeholder.into());
    }

    /// Returns the shared placeholder property.
    pub fn placeholder(&self) -> Property<String> {
        self.placeholder.clone()
    }

    /// Sets whether the password text is revealed.
    #[must_use]
    pub fn with_revealed(self, revealed: bool) -> Self {
        self.revealed.set(revealed);
        self
    }

    /// Shows or hides the password text.
    pub fn set_revealed(&mut self, revealed: bool) {
        self.revealed.set(revealed);
    }

    /// Returns the shared reveal-state property.
    pub fn revealed(&self) -> Property<bool> {
        self.revealed.clone()
    }

    /// Shows or hides the strength bar below the input.
    #[must_use]
    pub fn with_show_strength(self, show: bool) -> Self {
        self.show_strength.set(show);
        self
    }

    /// Updates whether the strength bar is shown.
    pub fn set_show_strength(&mut self, show: bool) {
        self.show_strength.set(show);
    }

    /// Returns the shared strength-meter visibility property.
    pub fn show_strength(&self) -> Property<bool> {
        self.show_strength.clone()
    }

    /// Sets an accessible label.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns the current password strength classification.
    #[must_use]
    pub fn strength(&self) -> PasswordStrength {
        PasswordStrength::evaluate(&self.value.get())
    }

    /// Returns a signal emitted when the user edits the password.
    #[must_use]
    pub fn changed(&self) -> Signal<String> {
        self.changed.clone()
    }

    /// Returns a signal emitted when the user presses Enter.
    #[must_use]
    pub fn submitted(&self) -> Signal<String> {
        self.submitted.clone()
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

    fn toggle_rect(&self, origin: Point) -> Rect {
        Rect::new(
            Point::new(
                origin.x + self.size.width() - TOGGLE_SIZE - 5.0,
                origin.y + (FIELD_HEIGHT - TOGGLE_SIZE) / 2.0,
            ),
            size(TOGGLE_SIZE, TOGGLE_SIZE),
        )
    }

    fn commit_user_value(&mut self, next: &str, context: &mut EventContext<'_>) {
        let changed = self.value.set(next.to_string());
        self.reset_blink();
        if changed {
            self.changed.emit(&next.to_string());
        }
        context.request_redraw();
    }

    fn insert_text(&mut self, text: &str, context: &mut EventContext<'_>) {
        let cleaned: String = text
            .chars()
            .filter(|ch| *ch != '\n' && *ch != '\r')
            .collect();
        if cleaned.is_empty() {
            return;
        }
        let mut current = self.value.get();
        let len = current.chars().count();
        self.caret = self.caret.min(len);
        let byte = char_to_byte(&current, self.caret);
        current.insert_str(byte, &cleaned);
        self.caret += cleaned.chars().count();
        self.commit_user_value(&current, context);
    }

    fn delete_backward(&mut self, context: &mut EventContext<'_>) {
        if self.caret == 0 {
            return;
        }
        let mut current = self.value.get();
        let end = char_to_byte(&current, self.caret);
        let start = char_to_byte(&current, self.caret - 1);
        current.replace_range(start..end, "");
        self.caret -= 1;
        self.commit_user_value(&current, context);
    }

    fn delete_forward(&mut self, context: &mut EventContext<'_>) {
        let mut current = self.value.get();
        let len = current.chars().count();
        if self.caret >= len {
            return;
        }
        let start = char_to_byte(&current, self.caret);
        let end = char_to_byte(&current, self.caret + 1);
        current.replace_range(start..end, "");
        self.commit_user_value(&current, context);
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
                    self.insert_text(&text, context);
                }
                return EventStatus::Handled;
            }
            if character.eq_ignore_ascii_case("c") {
                if self.revealed.get() {
                    let current = self.value.get();
                    context.write_clipboard(&current);
                }
                return EventStatus::Handled;
            }
        }
        let len = self.value.get().chars().count();
        match key.key {
            Key::Named(NamedKey::Backspace) => {
                self.delete_backward(context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::Delete) => {
                self.delete_forward(context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::Enter) => {
                let current = self.value.get();
                self.submitted.emit(&current);
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowLeft) => {
                self.caret = self.caret.saturating_sub(1);
                self.reset_blink();
                context.request_redraw();
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowRight) => {
                self.caret = (self.caret + 1).min(len);
                self.reset_blink();
                context.request_redraw();
                EventStatus::Handled
            }
            Key::Named(NamedKey::Home) => {
                self.caret = 0;
                self.reset_blink();
                context.request_redraw();
                EventStatus::Handled
            }
            Key::Named(NamedKey::End) => {
                self.caret = len;
                self.reset_blink();
                context.request_redraw();
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }
}

impl Default for PasswordField {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for PasswordField {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.paint(&self.value);
        properties.paint(&self.placeholder);
        properties.paint(&self.revealed);
        properties.layout(&self.show_strength);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("password-field")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        self.blink_enabled = context.environment().animations_enabled();
        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width().min(DEFAULT_WIDTH)
        } else {
            DEFAULT_WIDTH
        };
        let height = if self.show_strength.get() {
            FIELD_HEIGHT + STRENGTH_BAR_GAP + STRENGTH_BAR_HEIGHT + STRENGTH_LABEL_HEIGHT
        } else {
            FIELD_HEIGHT
        };
        self.size = constraints.constrain(size(width, height));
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
        let accent = style.accent_or(theme.accent());
        let foreground = style.foreground_or(theme.foreground());
        let radius = style.corner_radius_or(theme.corner_radius());
        let field_rect = Rect::new(bounds.origin, size(bounds.size.width(), FIELD_HEIGHT));
        let border = if self.focused { accent } else { theme.border() };
        if !crate::glass::try_paint_glass_control(
            context,
            field_rect,
            radius,
            theme.control_background(),
            theme,
        ) {
            context.fill_rounded_rect(field_rect, radius, theme.control_background());
        }
        context.stroke_rounded_rect(
            field_rect,
            crate::glass::glass_corners(radius, theme),
            if self.focused { 1.5 } else { 1.0 },
            border,
        );

        let shaper = environment.text_shaper();
        let font = environment.font_for(style);
        let value = self.value.get();
        let revealed = self.revealed.get();
        let display = if revealed {
            value.clone()
        } else {
            "•".repeat(value.chars().count())
        };
        let text_x = field_rect.origin.x + 12.0;
        let toggle = self.toggle_rect(bounds.origin);
        let clip_width = (toggle.origin.x - text_x - 6.0).max(0.0);
        let text_clip = Rect::new(
            Point::new(text_x, field_rect.origin.y),
            size(clip_width, FIELD_HEIGHT),
        );

        context.with_clip(text_clip, |context| {
            if value.is_empty() {
                let placeholder = self.placeholder.get();
                if !placeholder.is_empty() {
                    let layout = shaper.layout(
                        &placeholder,
                        &TextStyle::new_with_font(font.clone(), theme.muted_foreground()),
                        None,
                    );
                    context.draw_text(
                        layout.clone(),
                        Point::new(
                            text_x,
                            field_rect.origin.y + (FIELD_HEIGHT - layout.size().height()) / 2.0,
                        ),
                    );
                }
                if self.focused && self.caret_visible() {
                    context.fill_rect(
                        Rect::new(
                            Point::new(text_x, field_rect.origin.y + 9.0),
                            size(CARET_WIDTH, FIELD_HEIGHT - 18.0),
                        ),
                        accent,
                    );
                }
            } else {
                let layout = shaper.layout(
                    &display,
                    &TextStyle::new_with_font(font.clone(), foreground),
                    None,
                );
                context.draw_text(
                    layout.clone(),
                    Point::new(
                        text_x,
                        field_rect.origin.y + (FIELD_HEIGHT - layout.size().height()) / 2.0,
                    ),
                );
                if self.focused && self.caret_visible() {
                    let caret_byte =
                        char_to_byte(&display, self.caret.min(display.chars().count()));
                    let caret_x = text_x + layout.caret_x(caret_byte);
                    context.fill_rect(
                        Rect::new(
                            Point::new(caret_x, field_rect.origin.y + 9.0),
                            size(CARET_WIDTH, FIELD_HEIGHT - 18.0),
                        ),
                        accent,
                    );
                }
            }
        });

        // Reveal toggle button.
        if self.toggle_hovered {
            context.fill_rounded_rect(toggle, theme.corner_radius_sm(), theme.overlay(0.10));
        }
        let eye_color = if revealed {
            accent
        } else if self.toggle_hovered {
            foreground
        } else {
            theme.muted_foreground()
        };
        paint_eye_glyph(context, toggle, eye_color, !revealed);

        // Optional strength meter below the field.
        if self.show_strength.get() {
            paint_strength_meter(context, theme, shaper, font, bounds, field_rect, &value);
        }
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerMove(pointer) => {
                let hovered = self.toggle_rect(Point::ZERO).contains(pointer.position);
                if self.toggle_hovered != hovered {
                    self.toggle_hovered = hovered;
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::PointerLeave(_) => {
                if self.toggle_hovered {
                    self.toggle_hovered = false;
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                context.request_focus();
                if self.toggle_rect(Point::ZERO).contains(pointer.position) {
                    let next = !self.revealed.get();
                    self.revealed.set(next);
                }
                self.reset_blink();
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::TextInput(text) => {
                self.insert_text(text, context);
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
        let len = self.value.get().chars().count();
        let value = if self.revealed.get() {
            self.value.get()
        } else {
            "•".repeat(len)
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

fn paint_strength_meter(
    context: &mut PaintContext<'_>,
    theme: &dyn drawen_ui::Theme,
    shaper: &dyn drawen_render::TextShaper,
    font: drawen_render::Font,
    bounds: Rect,
    field_rect: Rect,
    value: &str,
) {
    let strength = PasswordStrength::evaluate(value);
    let filled = strength.filled_segments();
    let active_color = strength.color(theme);
    let bar_y = field_rect.bottom() + STRENGTH_BAR_GAP;
    let seg_width = ((bounds.size.width() - 3.0 * STRENGTH_SEGMENT_GAP) / 4.0).max(0.0);
    for index in 0..4_usize {
        #[allow(clippy::cast_precision_loss)]
        let x = bounds.origin.x + index as f32 * (seg_width + STRENGTH_SEGMENT_GAP);
        let color = if index < filled {
            active_color
        } else {
            theme.border().with_alpha(0.55)
        };
        context.fill_rounded_rect(
            Rect::new(Point::new(x, bar_y), size(seg_width, STRENGTH_BAR_HEIGHT)),
            STRENGTH_BAR_HEIGHT / 2.0,
            color,
        );
    }
    if strength != PasswordStrength::Empty {
        let mut label_font = font;
        label_font.set_size(drawen_render::FontSize::Pixels(theme.font_size_sm()));
        let label_layout = shaper.layout(
            strength.label(),
            &TextStyle::new_with_font(label_font, active_color),
            None,
        );
        context.draw_text(
            label_layout.clone(),
            Point::new(
                bounds.right() - label_layout.size().width(),
                bar_y + STRENGTH_BAR_HEIGHT + 2.0,
            ),
        );
    }
}

/// Paints a compact eye glyph inside `bounds`; when `slashed` is true a
/// diagonal bar marks the hidden state.
fn paint_eye_glyph(context: &mut PaintContext<'_>, bounds: Rect, color: Color, slashed: bool) {
    let cx = bounds.origin.x + bounds.size.width() / 2.0;
    let cy = bounds.origin.y + bounds.size.height() / 2.0;
    let eye_w = 14.0;
    let eye_h = 8.0;
    context.stroke_rounded_rect(
        Rect::new(
            Point::new(cx - eye_w / 2.0, cy - eye_h / 2.0),
            size(eye_w, eye_h),
        ),
        eye_h / 2.0,
        1.4,
        color,
    );
    let pupil = 4.0;
    context.fill_rounded_rect(
        Rect::new(
            Point::new(cx - pupil / 2.0, cy - pupil / 2.0),
            size(pupil, pupil),
        ),
        pupil / 2.0,
        color,
    );
    if slashed {
        crate::glyphs::segment(context, Point::new(cx, cy), 15.6, -0.70, 1.4, color);
    }
}

fn char_to_byte(text: &str, char_index: usize) -> usize {
    text.char_indices()
        .nth(char_index)
        .map_or(text.len(), |(byte, _)| byte)
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0))
        .expect("password field sizes are non-negative and finite")
}

#[cfg(test)]
mod tests {
    use drawen_core::KeyCode;
    use drawen_render::{DisplayCommand, DisplayList};
    use drawen_ui::UiRuntime;

    use super::*;

    fn mounted(field: PasswordField) -> UiRuntime {
        let mut runtime = UiRuntime::new(field);
        runtime
            .layout(Constraints::loose(size(400.0, 200.0)))
            .expect("layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("password field accepts focus");
        runtime
    }

    #[test]
    fn strength_classification_scales_with_length_and_variety() {
        assert_eq!(PasswordStrength::evaluate(""), PasswordStrength::Empty);
        assert_eq!(PasswordStrength::evaluate("abc"), PasswordStrength::Weak);
        assert_eq!(PasswordStrength::evaluate("abcdef"), PasswordStrength::Weak);
        assert_eq!(
            PasswordStrength::evaluate("abcdef1"),
            PasswordStrength::Fair
        );
        assert_eq!(
            PasswordStrength::evaluate("Abcdef1234"),
            PasswordStrength::Good
        );
        assert_eq!(
            PasswordStrength::evaluate("Abcdef1234!@#$%^"),
            PasswordStrength::Strong
        );
    }

    #[test]
    fn typing_masks_by_default_and_toggle_reveals() {
        let field = PasswordField::new();
        let value = field.value();
        let revealed = field.revealed();
        let mut runtime = mounted(field);
        let _ = runtime.dispatch_event(&InputEvent::TextInput("secret".into()));
        assert_eq!(value.get(), "secret");

        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        let shows_plain = list.commands().iter().any(|cmd| {
            matches!(
                cmd,
                DisplayCommand::DrawText { layout, .. } if layout.text() == "secret"
            )
        });
        assert!(!shows_plain, "password must be masked by default");

        // Click the reveal toggle at the right edge of the field.
        let click = InputEvent::PointerDown(drawen_core::PointerEvent {
            pointer_id: drawen_core::PointerId(1),
            position: Point::new(260.0 - 18.0, FIELD_HEIGHT / 2.0),
            button: Some(PointerButton::Primary),
            buttons: drawen_core::PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        });
        assert_eq!(runtime.dispatch_event(&click), EventStatus::Handled);
        assert!(revealed.get());

        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        let shows_plain = list.commands().iter().any(|cmd| {
            matches!(
                cmd,
                DisplayCommand::DrawText { layout, .. } if layout.text() == "secret"
            )
        });
        assert!(shows_plain, "revealed password must paint plain text");
    }

    #[test]
    fn enter_emits_submitted() {
        let field = PasswordField::new().with_value("hunter2");
        let submitted = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let _sub = field.submitted().subscribe({
            let submitted = std::rc::Rc::clone(&submitted);
            move |value| submitted.borrow_mut().push(value.clone())
        });
        let mut runtime = mounted(field);
        let enter = InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(NamedKey::Enter),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        assert_eq!(runtime.dispatch_event(&enter), EventStatus::Handled);
        assert_eq!(*submitted.borrow(), vec!["hunter2".to_string()]);
    }
}
