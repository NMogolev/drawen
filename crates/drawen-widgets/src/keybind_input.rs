//! A keyboard shortcut recorder widget.

use std::fmt;

use drawen_core::{
    Constraints, InputEvent, Key, Modifiers, NamedKey, Point, PointerButton, Rect, Size,
};
use drawen_render::{PaintContext, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityRole, AccessibilityState, DssStyle, EventContext, EventPhase,
    EventStatus, LayoutContext, LayoutResult, Property, PropertyRegistration, Signal, StyleTarget,
    UiEnvironment, Widget,
};

use crate::icon::{IconName, paint_glyph};

const DEFAULT_WIDTH: f32 = 220.0;
const DEFAULT_HEIGHT: f32 = 34.0;
const CLEAR_SIZE: f32 = 20.0;
const CLEAR_ICON_SIZE: f32 = 10.0;
const DEFAULT_PLACEHOLDER: &str = "Click to record";
const RECORDING_PROMPT: &str = "Press keys...";

/// A convenience alias for [`KeybindInput`].
pub type ShortcutRecorder = KeybindInput;

/// One recorded keyboard shortcut: modifiers paired with a primary key.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Keybind {
    /// Active modifier keys.
    pub modifiers: Modifiers,
    /// Primary key pressed with the modifiers.
    pub key: Key,
}

impl Keybind {
    /// Creates a new shortcut value.
    #[must_use]
    pub const fn new(modifiers: Modifiers, key: Key) -> Self {
        Self { modifiers, key }
    }

    /// Formats the shortcut in a human-readable form such as `"Ctrl+Shift+K"`.
    #[must_use]
    pub fn label(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.modifiers.contains(Modifiers::CONTROL) {
            parts.push("Ctrl".to_string());
        }
        if self.modifiers.contains(Modifiers::META) {
            parts.push("Meta".to_string());
        }
        if self.modifiers.contains(Modifiers::ALT) {
            parts.push("Alt".to_string());
        }
        if self.modifiers.contains(Modifiers::SHIFT) {
            parts.push("Shift".to_string());
        }
        parts.push(format_key(&self.key));
        parts.join("+")
    }
}

impl fmt::Display for Keybind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label())
    }
}

/// A widget that records a keyboard shortcut from the next key press.
///
/// Clicking the field arms recording mode; the next non-modifier key press
/// captures the shortcut and emits [`Self::changed`]. `Escape` cancels
/// recording without changing the stored shortcut. When a shortcut is set, a
/// trailing clear button (`×`) resets it to `None`.
pub struct KeybindInput {
    value: Property<Option<Keybind>>,
    changed: Signal<Option<Keybind>>,
    placeholder: String,
    recording: bool,
    focused: bool,
    clear_hovered: bool,
    size: Size,
    label: Option<String>,
}

impl KeybindInput {
    /// Creates an empty [`KeybindInput`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            value: Property::new(None),
            changed: Signal::new(),
            placeholder: DEFAULT_PLACEHOLDER.to_string(),
            recording: false,
            focused: false,
            clear_hovered: false,
            size: Size::ZERO,
            label: None,
        }
    }

    /// Sets the initial recorded shortcut.
    #[must_use]
    pub fn with_value(self, value: Option<Keybind>) -> Self {
        self.value.set(value);
        self
    }

    /// Replaces the stored shortcut without emitting [`Self::changed`].
    pub fn set_value(&mut self, value: Option<Keybind>) {
        self.value.set(value);
    }

    /// Returns the shared shortcut property.
    pub fn value(&self) -> Property<Option<Keybind>> {
        self.value.clone()
    }

    /// Sets the placeholder text displayed when no shortcut is set.
    #[must_use]
    pub fn with_placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    /// Sets an accessible label.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns whether the recorder is currently waiting for a key press.
    #[must_use]
    pub const fn is_recording(&self) -> bool {
        self.recording
    }

    /// Returns a signal emitted when the user records or clears a shortcut.
    #[must_use]
    pub fn changed(&self) -> Signal<Option<Keybind>> {
        self.changed.clone()
    }

    fn clear_rect(&self, origin: Point) -> Rect {
        Rect::new(
            Point::new(
                origin.x + self.size.width() - CLEAR_SIZE - 7.0,
                origin.y + (self.size.height() - CLEAR_SIZE) / 2.0,
            ),
            size(CLEAR_SIZE, CLEAR_SIZE),
        )
    }

    fn has_clear_button(&self) -> bool {
        !self.recording && self.value.get().is_some()
    }

    fn set_user_value(&mut self, next: Option<&Keybind>, context: &mut EventContext<'_>) {
        let owned = next.cloned();
        if self.value.set(owned.clone()) {
            self.changed.emit(&owned);
        }
        context.request_redraw();
    }
}

impl Default for KeybindInput {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for KeybindInput {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.paint(&self.value);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("keybind-input")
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
        self.size = constraints.constrain(size(width, DEFAULT_HEIGHT));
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
        let bg = if self.recording {
            theme.control_background().mix_linear(accent, 0.10)
        } else {
            theme.control_background()
        };
        let border = if self.recording || self.focused {
            accent
        } else {
            theme.border()
        };
        if !crate::glass::try_paint_glass_control(context, bounds, radius, bg, theme) {
            context.fill_rounded_rect(bounds, radius, bg);
        }
        context.stroke_rounded_rect(
            bounds,
            crate::glass::glass_corners(radius, theme),
            if self.recording || self.focused {
                1.5
            } else {
                1.0
            },
            border,
        );

        let shaper = environment.text_shaper();
        let font = environment.font_for(style);
        let text_x = bounds.origin.x + 10.0;

        if self.recording {
            let layout = shaper.layout(
                RECORDING_PROMPT,
                &TextStyle::new_with_font(font, accent),
                None,
            );
            context.draw_text(
                layout.clone(),
                Point::new(
                    text_x,
                    bounds.origin.y + (bounds.size.height() - layout.size().height()) / 2.0,
                ),
            );
            return;
        }

        if let Some(keybind) = self.value.get() {
            let label = keybind.label();
            let layout = shaper.layout(&label, &TextStyle::new_with_font(font, foreground), None);
            let pill_pad_h = 7.0;
            let pill_pad_v = 3.0;
            let pill_w = layout.size().width() + 2.0 * pill_pad_h;
            let pill_h = layout.size().height() + 2.0 * pill_pad_v;
            let pill_rect = Rect::new(
                Point::new(
                    text_x - 2.0,
                    bounds.origin.y + (bounds.size.height() - pill_h) / 2.0,
                ),
                size(pill_w, pill_h),
            );
            let pill_radius = theme.corner_radius_sm();
            if !crate::glass::try_paint_glass_control(
                context,
                pill_rect,
                pill_radius,
                theme.surface(),
                theme,
            ) {
                context.fill_rounded_rect(pill_rect, pill_radius, theme.surface());
            }
            context.stroke_rounded_rect(
                pill_rect,
                crate::glass::glass_corners(pill_radius, theme),
                1.0,
                theme.border(),
            );
            context.draw_text(
                layout.clone(),
                Point::new(
                    pill_rect.origin.x + pill_pad_h,
                    pill_rect.origin.y + pill_pad_v,
                ),
            );

            let clear = self.clear_rect(bounds.origin);
            if self.clear_hovered {
                context.fill_rounded_rect(clear, theme.corner_radius_sm(), theme.overlay(0.10));
            }
            let inset = (CLEAR_SIZE - CLEAR_ICON_SIZE) / 2.0;
            paint_glyph(
                context,
                IconName::Close,
                Rect::new(
                    Point::new(clear.origin.x + inset, clear.origin.y + inset),
                    size(CLEAR_ICON_SIZE, CLEAR_ICON_SIZE),
                ),
                1.3,
                if self.clear_hovered {
                    foreground
                } else {
                    theme.muted_foreground()
                },
            );
        } else {
            let layout = shaper.layout(
                &self.placeholder,
                &TextStyle::new_with_font(font, theme.muted_foreground()),
                None,
            );
            context.draw_text(
                layout.clone(),
                Point::new(
                    text_x,
                    bounds.origin.y + (bounds.size.height() - layout.size().height()) / 2.0,
                ),
            );
        }
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerMove(pointer) => {
                let hovered = self.has_clear_button()
                    && self.clear_rect(Point::ZERO).contains(pointer.position);
                if self.clear_hovered != hovered {
                    self.clear_hovered = hovered;
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::PointerLeave(_) => {
                if self.clear_hovered {
                    self.clear_hovered = false;
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                context.request_focus();
                if self.has_clear_button()
                    && self.clear_rect(Point::ZERO).contains(pointer.position)
                {
                    self.clear_hovered = false;
                    self.set_user_value(None, context);
                    return EventStatus::Handled;
                }
                self.recording = true;
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::KeyDown(key) => {
                if !self.recording {
                    if matches!(key.key, Key::Named(NamedKey::Enter | NamedKey::Space)) {
                        self.recording = true;
                        context.request_redraw();
                        return EventStatus::Handled;
                    }
                    if matches!(key.key, Key::Named(NamedKey::Backspace | NamedKey::Delete))
                        && self.value.get().is_some()
                    {
                        self.set_user_value(None, context);
                        return EventStatus::Handled;
                    }
                    return EventStatus::Ignored;
                }
                if key.key == Key::Named(NamedKey::Escape) {
                    self.recording = false;
                    context.request_redraw();
                    return EventStatus::Handled;
                }
                if key.key == Key::Unidentified {
                    return EventStatus::Handled;
                }
                self.recording = false;
                let recorded = Keybind::new(key.modifiers, key.key.clone());
                self.set_user_value(Some(&recorded), context);
                EventStatus::Handled
            }
            InputEvent::FocusChanged(focus) => {
                self.focused = focus.focused == Some(context.current_target());
                if !self.focused {
                    self.recording = false;
                }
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
        let value = if self.recording {
            RECORDING_PROMPT.to_string()
        } else {
            self.value
                .get()
                .map_or_else(|| "Unassigned".to_string(), |kb| kb.label())
        };
        let accessibility = Accessibility::new(AccessibilityRole::Button)
            .with_value(value)
            .with_states(AccessibilityState::FOCUSABLE);
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility,
        }
    }
}

fn format_key(key: &Key) -> String {
    match key {
        Key::Character(text) => text.to_uppercase(),
        Key::Named(named) => match named {
            NamedKey::ArrowUp => "Up".to_string(),
            NamedKey::ArrowDown => "Down".to_string(),
            NamedKey::ArrowLeft => "Left".to_string(),
            NamedKey::ArrowRight => "Right".to_string(),
            NamedKey::Backspace => "Backspace".to_string(),
            NamedKey::Delete => "Delete".to_string(),
            NamedKey::Enter => "Enter".to_string(),
            NamedKey::Escape => "Esc".to_string(),
            NamedKey::Home => "Home".to_string(),
            NamedKey::End => "End".to_string(),
            NamedKey::PageUp => "PageUp".to_string(),
            NamedKey::PageDown => "PageDown".to_string(),
            NamedKey::Space => "Space".to_string(),
            NamedKey::Tab => "Tab".to_string(),
            NamedKey::Insert => "Insert".to_string(),
            NamedKey::CapsLock => "CapsLock".to_string(),
            NamedKey::NumLock => "NumLock".to_string(),
            NamedKey::ScrollLock => "ScrollLock".to_string(),
            NamedKey::ContextMenu => "Menu".to_string(),
            NamedKey::PrintScreen => "PrintScreen".to_string(),
            NamedKey::Pause => "Pause".to_string(),
            NamedKey::F1 => "F1".to_string(),
            NamedKey::F2 => "F2".to_string(),
            NamedKey::F3 => "F3".to_string(),
            NamedKey::F4 => "F4".to_string(),
            NamedKey::F5 => "F5".to_string(),
            NamedKey::F6 => "F6".to_string(),
            NamedKey::F7 => "F7".to_string(),
            NamedKey::F8 => "F8".to_string(),
            NamedKey::F9 => "F9".to_string(),
            NamedKey::F10 => "F10".to_string(),
            NamedKey::F11 => "F11".to_string(),
            NamedKey::F12 => "F12".to_string(),
            NamedKey::F13 => "F13".to_string(),
            NamedKey::F14 => "F14".to_string(),
            NamedKey::F15 => "F15".to_string(),
            NamedKey::F16 => "F16".to_string(),
            NamedKey::F17 => "F17".to_string(),
            NamedKey::F18 => "F18".to_string(),
            NamedKey::F19 => "F19".to_string(),
            NamedKey::F20 => "F20".to_string(),
            NamedKey::F21 => "F21".to_string(),
            NamedKey::F22 => "F22".to_string(),
            NamedKey::F23 => "F23".to_string(),
            NamedKey::F24 => "F24".to_string(),
            NamedKey::MediaPlayPause => "PlayPause".to_string(),
            NamedKey::MediaPlay => "MediaPlay".to_string(),
            NamedKey::MediaPause => "MediaPause".to_string(),
            NamedKey::MediaStop => "MediaStop".to_string(),
            NamedKey::MediaTrackNext => "NextTrack".to_string(),
            NamedKey::MediaTrackPrevious => "PrevTrack".to_string(),
            NamedKey::AudioVolumeUp => "VolumeUp".to_string(),
            NamedKey::AudioVolumeDown => "VolumeDown".to_string(),
            NamedKey::AudioVolumeMute => "VolumeMute".to_string(),
        },
        Key::Unidentified => "Unknown".to_string(),
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0))
        .expect("keybind input sizes are non-negative and finite")
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use drawen_core::KeyCode;
    use drawen_ui::UiRuntime;

    use super::*;

    fn click(runtime: &mut UiRuntime, x: f32, y: f32) {
        let down = InputEvent::PointerDown(drawen_core::PointerEvent {
            pointer_id: drawen_core::PointerId(1),
            position: Point::new(x, y),
            button: Some(PointerButton::Primary),
            buttons: drawen_core::PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        });
        assert_eq!(runtime.dispatch_event(&down), EventStatus::Handled);
    }

    fn key_down(key: Key, modifiers: Modifiers) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key,
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers,
        })
    }

    fn mounted(input: KeybindInput) -> UiRuntime {
        let mut runtime = UiRuntime::new(input);
        runtime
            .layout(Constraints::loose(size(400.0, 100.0)))
            .expect("layout succeeds");
        runtime
    }

    #[test]
    fn records_shortcut_and_emits_changed() {
        let input = KeybindInput::new();
        let value = input.value();
        let seen = Rc::new(RefCell::new(Vec::new()));
        let _sub = input.changed().subscribe({
            let seen = Rc::clone(&seen);
            move |next| seen.borrow_mut().push(next.clone())
        });
        let mut runtime = mounted(input);
        click(&mut runtime, 20.0, DEFAULT_HEIGHT / 2.0);
        assert!(
            runtime
                .widget_as::<KeybindInput>(runtime.root())
                .unwrap()
                .is_recording()
        );
        // Unidentified (modifier-only) press stays in recording mode.
        assert_eq!(
            runtime.dispatch_event(&key_down(Key::Unidentified, Modifiers::CONTROL)),
            EventStatus::Handled
        );
        assert!(value.get().is_none());

        let mods = Modifiers::CONTROL | Modifiers::SHIFT;
        assert_eq!(
            runtime.dispatch_event(&key_down(Key::Character("k".into()), mods)),
            EventStatus::Handled
        );
        let recorded = value.get().expect("shortcut recorded");
        assert_eq!(recorded.label(), "Ctrl+Shift+K");
        assert_eq!(seen.borrow().len(), 1);
        assert!(
            !runtime
                .widget_as::<KeybindInput>(runtime.root())
                .unwrap()
                .is_recording()
        );
    }

    #[test]
    fn escape_cancels_and_clear_button_resets() {
        let initial = Keybind::new(Modifiers::CONTROL, Key::Character("s".into()));
        let input = KeybindInput::new().with_value(Some(initial.clone()));
        let value = input.value();
        let mut runtime = mounted(input);

        click(&mut runtime, 20.0, DEFAULT_HEIGHT / 2.0);
        let _ = runtime.dispatch_event(&key_down(Key::Named(NamedKey::Escape), Modifiers::NONE));
        assert_eq!(value.get(), Some(initial));

        // Click the trailing clear button.
        click(&mut runtime, DEFAULT_WIDTH - 17.0, DEFAULT_HEIGHT / 2.0);
        assert_eq!(value.get(), None);
    }
}
