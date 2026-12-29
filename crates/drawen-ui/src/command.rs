use core::{fmt, str::FromStr};
use std::{cell::Cell, rc::Rc};

use drawen_core::{Key, KeyEvent, Modifiers, NamedKey, WidgetId};

use crate::Signal;

/// Error returned when parsing a [`KeyChord`] from a string fails.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct ParseKeyChordError;

impl fmt::Display for ParseKeyChordError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("invalid key chord")
    }
}

impl std::error::Error for ParseKeyChordError {}

/// A keyboard shortcut consisting of a logical key and required modifiers.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct KeyChord {
    key: Key,
    modifiers: Modifiers,
}

impl KeyChord {
    /// Creates a shortcut activated by `key` while exactly `modifiers` are held.
    #[must_use]
    pub fn new(key: Key, modifiers: Modifiers) -> Self {
        Self { key, modifiers }
    }

    /// Returns the logical key for this shortcut.
    #[must_use]
    pub const fn key(&self) -> &Key {
        &self.key
    }

    /// Returns the required modifiers for this shortcut.
    #[must_use]
    pub const fn modifiers(&self) -> Modifiers {
        self.modifiers
    }

    /// Returns whether this shortcut matches a key event.
    #[must_use]
    pub fn matches(&self, event: &KeyEvent) -> bool {
        self.key == event.key && self.modifiers == event.modifiers
    }

    /// Parses a shortcut string such as `"Ctrl+Shift+K"`, `"Alt+F4"`, or `"Cmd+S"`.
    #[must_use]
    pub fn parse(input: &str) -> Option<Self> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return None;
        }
        let mut modifiers = Modifiers::NONE;
        let mut key: Option<Key> = None;

        // Handle literal '+' key like "Ctrl++" or "+" cleanly.
        let (raw_parts, plus_key) = if trimmed == "+" {
            ("", true)
        } else if let Some(prefix) = trimmed.strip_suffix("++") {
            (prefix, true)
        } else {
            (trimmed, false)
        };

        if !raw_parts.is_empty() {
            for part in raw_parts.split('+') {
                let token = part.trim();
                if token.is_empty() {
                    return None;
                }
                if let Some(flag) = parse_modifier(token) {
                    modifiers |= flag;
                } else if key.is_none() {
                    key = parse_key(token);
                    key.as_ref()?;
                } else {
                    return None;
                }
            }
        }

        if plus_key {
            if key.is_some() {
                return None;
            }
            key = Some(Key::Character("+".to_owned()));
        }

        Some(Self {
            key: key?,
            modifiers,
        })
    }

    /// Formats this shortcut as a human-readable hint such as `"Ctrl+Shift+K"`.
    #[must_use]
    pub fn format(&self) -> String {
        let mut parts = Vec::with_capacity(5);
        if self.modifiers.contains(Modifiers::CONTROL) {
            parts.push("Ctrl");
        }
        if self.modifiers.contains(Modifiers::ALT) {
            parts.push("Alt");
        }
        if self.modifiers.contains(Modifiers::SHIFT) {
            parts.push("Shift");
        }
        if self.modifiers.contains(Modifiers::META) {
            parts.push("Meta");
        }
        let key_label = format_key(&self.key);
        parts.push(&key_label);
        parts.join("+")
    }
}

impl fmt::Display for KeyChord {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.format())
    }
}

impl FromStr for KeyChord {
    type Err = ParseKeyChordError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        Self::parse(input).ok_or(ParseKeyChordError)
    }
}

fn parse_modifier(token: &str) -> Option<Modifiers> {
    match token.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Some(Modifiers::CONTROL),
        "alt" | "option" => Some(Modifiers::ALT),
        "shift" => Some(Modifiers::SHIFT),
        "meta" | "cmd" | "command" | "super" | "win" => Some(Modifiers::META),
        _ => None,
    }
}

fn parse_key(token: &str) -> Option<Key> {
    let normalized = token.to_ascii_lowercase();
    let named = match normalized.as_str() {
        "backspace" => NamedKey::Backspace,
        "enter" | "return" => NamedKey::Enter,
        "escape" | "esc" => NamedKey::Escape,
        "tab" => NamedKey::Tab,
        "space" => NamedKey::Space,
        "arrowleft" | "left" => NamedKey::ArrowLeft,
        "arrowright" | "right" => NamedKey::ArrowRight,
        "arrowup" | "up" => NamedKey::ArrowUp,
        "arrowdown" | "down" => NamedKey::ArrowDown,
        "home" => NamedKey::Home,
        "end" => NamedKey::End,
        "pageup" | "pgup" => NamedKey::PageUp,
        "pagedown" | "pgdn" => NamedKey::PageDown,
        "delete" | "del" => NamedKey::Delete,
        "insert" | "ins" => NamedKey::Insert,
        "capslock" => NamedKey::CapsLock,
        "numlock" => NamedKey::NumLock,
        "scrolllock" => NamedKey::ScrollLock,
        "contextmenu" | "menu" => NamedKey::ContextMenu,
        "printscreen" | "prtsc" => NamedKey::PrintScreen,
        "pause" => NamedKey::Pause,
        "f1" => NamedKey::F1,
        "f2" => NamedKey::F2,
        "f3" => NamedKey::F3,
        "f4" => NamedKey::F4,
        "f5" => NamedKey::F5,
        "f6" => NamedKey::F6,
        "f7" => NamedKey::F7,
        "f8" => NamedKey::F8,
        "f9" => NamedKey::F9,
        "f10" => NamedKey::F10,
        "f11" => NamedKey::F11,
        "f12" => NamedKey::F12,
        "f13" => NamedKey::F13,
        "f14" => NamedKey::F14,
        "f15" => NamedKey::F15,
        "f16" => NamedKey::F16,
        "f17" => NamedKey::F17,
        "f18" => NamedKey::F18,
        "f19" => NamedKey::F19,
        "f20" => NamedKey::F20,
        "f21" => NamedKey::F21,
        "f22" => NamedKey::F22,
        "f23" => NamedKey::F23,
        "f24" => NamedKey::F24,
        "mediaplaypause" | "playpause" => NamedKey::MediaPlayPause,
        "mediaplay" | "play" => NamedKey::MediaPlay,
        "mediapause" => NamedKey::MediaPause,
        "mediastop" | "stop" => NamedKey::MediaStop,
        "mediatracknext" | "nexttrack" => NamedKey::MediaTrackNext,
        "mediatrackprevious" | "prevtrack" => NamedKey::MediaTrackPrevious,
        "audiovolumeup" | "volumeup" => NamedKey::AudioVolumeUp,
        "audiovolumedown" | "volumedown" => NamedKey::AudioVolumeDown,
        "audiovolumemute" | "volumemute" | "mute" => NamedKey::AudioVolumeMute,
        _ => {
            return (token.chars().count() == 1).then_some(Key::Character(normalized));
        }
    };
    Some(Key::Named(named))
}

fn format_key(key: &Key) -> String {
    match key {
        Key::Character(text) => text.to_uppercase(),
        Key::Named(named) => match named {
            NamedKey::Backspace => "Backspace",
            NamedKey::Enter => "Enter",
            NamedKey::Escape => "Esc",
            NamedKey::Tab => "Tab",
            NamedKey::Space => "Space",
            NamedKey::ArrowLeft => "Left",
            NamedKey::ArrowRight => "Right",
            NamedKey::ArrowUp => "Up",
            NamedKey::ArrowDown => "Down",
            NamedKey::Home => "Home",
            NamedKey::End => "End",
            NamedKey::PageUp => "PageUp",
            NamedKey::PageDown => "PageDown",
            NamedKey::Delete => "Delete",
            NamedKey::Insert => "Insert",
            NamedKey::CapsLock => "CapsLock",
            NamedKey::NumLock => "NumLock",
            NamedKey::ScrollLock => "ScrollLock",
            NamedKey::ContextMenu => "Menu",
            NamedKey::PrintScreen => "PrintScreen",
            NamedKey::Pause => "Pause",
            NamedKey::F1 => "F1",
            NamedKey::F2 => "F2",
            NamedKey::F3 => "F3",
            NamedKey::F4 => "F4",
            NamedKey::F5 => "F5",
            NamedKey::F6 => "F6",
            NamedKey::F7 => "F7",
            NamedKey::F8 => "F8",
            NamedKey::F9 => "F9",
            NamedKey::F10 => "F10",
            NamedKey::F11 => "F11",
            NamedKey::F12 => "F12",
            NamedKey::F13 => "F13",
            NamedKey::F14 => "F14",
            NamedKey::F15 => "F15",
            NamedKey::F16 => "F16",
            NamedKey::F17 => "F17",
            NamedKey::F18 => "F18",
            NamedKey::F19 => "F19",
            NamedKey::F20 => "F20",
            NamedKey::F21 => "F21",
            NamedKey::F22 => "F22",
            NamedKey::F23 => "F23",
            NamedKey::F24 => "F24",
            NamedKey::MediaPlayPause => "PlayPause",
            NamedKey::MediaPlay => "MediaPlay",
            NamedKey::MediaPause => "MediaPause",
            NamedKey::MediaStop => "MediaStop",
            NamedKey::MediaTrackNext => "NextTrack",
            NamedKey::MediaTrackPrevious => "PrevTrack",
            NamedKey::AudioVolumeUp => "VolumeUp",
            NamedKey::AudioVolumeDown => "VolumeDown",
            NamedKey::AudioVolumeMute => "VolumeMute",
            _ => "Unknown",
        }
        .to_owned(),
        Key::Unidentified | _ => "Unknown".to_owned(),
    }
}

/// An application-level keyboard command.
///
/// Register it with [`crate::UiRuntime::register_command`]. Commands run before
/// the focused widget receives a matching key-down event.
#[derive(Clone, Debug)]
pub struct KeyboardCommand {
    shortcut: KeyChord,
    activated: Signal<()>,
    enabled: Rc<Cell<bool>>,
    scope: Option<WidgetId>,
}

impl KeyboardCommand {
    /// Creates an enabled global command for `shortcut`.
    #[must_use]
    pub fn new(shortcut: KeyChord) -> Self {
        Self {
            shortcut,
            activated: Signal::new(),
            enabled: Rc::new(Cell::new(true)),
            scope: None,
        }
    }

    /// Returns a command initially enabled or disabled.
    #[must_use]
    pub fn with_enabled(self, enabled: bool) -> Self {
        self.enabled.set(enabled);
        self
    }

    /// Restricts this command to activate only when focus is inside `scope`.
    #[must_use]
    pub fn with_scope(mut self, scope: WidgetId) -> Self {
        self.scope = Some(scope);
        self
    }

    /// Returns whether this command is currently enabled.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled.get()
    }

    /// Enables or disables this command without re-registering it.
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.set(enabled);
    }

    /// Returns the optional subtree scope that must contain focus.
    #[must_use]
    pub const fn scope(&self) -> Option<WidgetId> {
        self.scope
    }

    /// Returns whether `other` refers to the same command registration.
    #[must_use]
    pub fn same_command(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.enabled, &other.enabled)
    }

    /// Returns the shortcut that activates this command.
    #[must_use]
    pub const fn shortcut(&self) -> &KeyChord {
        &self.shortcut
    }

    /// Returns a channel notified when the command is invoked.
    #[must_use]
    pub fn activated(&self) -> Signal<()> {
        self.activated.clone()
    }

    pub(crate) fn activate(&self) {
        self.activated.emit(&());
    }
}

#[cfg(test)]
mod tests {
    use drawen_core::{Key, Modifiers, NamedKey};

    use super::{KeyChord, ParseKeyChordError};

    #[test]
    fn parses_and_formats_shortcuts_canonically() {
        let chord: KeyChord = "shift + ctrl + k".parse().expect("valid chord");
        assert_eq!(chord.modifiers(), Modifiers::CONTROL | Modifiers::SHIFT);
        assert_eq!(chord.key(), &Key::Character("k".to_owned()));
        assert_eq!(chord.to_string(), "Ctrl+Shift+K");

        let alt_f4 = KeyChord::parse("Alt+F4").expect("valid chord");
        assert_eq!(alt_f4.key(), &Key::Named(NamedKey::F4));
        assert_eq!(alt_f4.format(), "Alt+F4");

        let cmd_plus = KeyChord::parse("Cmd++").expect("valid chord");
        assert_eq!(cmd_plus.modifiers(), Modifiers::META);
        assert_eq!(cmd_plus.key(), &Key::Character("+".to_owned()));
        assert_eq!(cmd_plus.format(), "Meta++");

        let bare_plus = KeyChord::parse("+").expect("valid chord");
        assert_eq!(bare_plus.modifiers(), Modifiers::NONE);
        assert_eq!(bare_plus.key(), &Key::Character("+".to_owned()));
    }

    #[test]
    fn rejects_invalid_shortcuts() {
        for invalid in ["", "   ", "Ctrl", "Ctrl+", "Ctrl+A+B", "Ctrl+UnknownKey"] {
            assert_eq!(
                invalid.parse::<KeyChord>(),
                Err(ParseKeyChordError),
                "{invalid:?}"
            );
        }
    }
}
