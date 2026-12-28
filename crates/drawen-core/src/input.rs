use std::{collections::BTreeSet, path::PathBuf};

use core::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign, Not};

use crate::{Point, WidgetId};

/// A stable identifier for one pointing-device contact.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct PointerId(pub u64);

/// A pointer button.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PointerButton {
    /// The primary pointer button.
    Primary,
    /// The auxiliary pointer button.
    Auxiliary,
    /// The secondary pointer button.
    Secondary,
    /// A platform-specific additional button.
    Other(u16),
}

/// The set of pointer buttons currently pressed.
#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub struct PointerButtons {
    standard: u8,
    other: BTreeSet<u16>,
}

impl PointerButtons {
    /// No pressed buttons.
    pub const NONE: Self = Self {
        standard: 0,
        other: BTreeSet::new(),
    };
    /// The primary button.
    pub const PRIMARY: Self = Self {
        standard: 1 << 0,
        other: BTreeSet::new(),
    };
    /// The auxiliary button.
    pub const AUXILIARY: Self = Self {
        standard: 1 << 1,
        other: BTreeSet::new(),
    };
    /// The secondary button.
    pub const SECONDARY: Self = Self {
        standard: 1 << 2,
        other: BTreeSet::new(),
    };

    /// Returns a set containing `button`.
    #[must_use]
    pub fn from_button(button: PointerButton) -> Self {
        let mut result = Self::NONE;
        result.insert(button);
        result
    }

    /// Returns the raw bit representation of the standard buttons.
    ///
    /// Platform-specific additional buttons are available through
    /// [`Self::contains_button`].
    #[must_use]
    pub fn bits(&self) -> u16 {
        u16::from(self.standard)
    }

    /// Returns whether no buttons are pressed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.standard == 0 && self.other.is_empty()
    }

    /// Returns whether this set contains all `other` buttons.
    #[must_use]
    pub fn contains(&self, other: &Self) -> bool {
        (self.standard & other.standard) == other.standard
            && other.other.iter().all(|button| self.other.contains(button))
    }

    /// Returns whether `button` is pressed.
    #[must_use]
    pub fn contains_button(&self, button: PointerButton) -> bool {
        match button {
            PointerButton::Primary => self.standard & Self::PRIMARY.standard != 0,
            PointerButton::Auxiliary => self.standard & Self::AUXILIARY.standard != 0,
            PointerButton::Secondary => self.standard & Self::SECONDARY.standard != 0,
            PointerButton::Other(button) => self.other.contains(&button),
        }
    }

    /// Adds `button` to this set.
    pub fn insert(&mut self, button: PointerButton) {
        match button {
            PointerButton::Primary => self.standard |= Self::PRIMARY.standard,
            PointerButton::Auxiliary => self.standard |= Self::AUXILIARY.standard,
            PointerButton::Secondary => self.standard |= Self::SECONDARY.standard,
            PointerButton::Other(button) => {
                self.other.insert(button);
            }
        }
    }

    /// Removes `button` from this set.
    pub fn remove(&mut self, button: PointerButton) {
        match button {
            PointerButton::Primary => self.standard &= !Self::PRIMARY.standard,
            PointerButton::Auxiliary => self.standard &= !Self::AUXILIARY.standard,
            PointerButton::Secondary => self.standard &= !Self::SECONDARY.standard,
            PointerButton::Other(button) => {
                self.other.remove(&button);
            }
        }
    }
}
impl BitOr for PointerButtons {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self {
            standard: self.standard | rhs.standard,
            other: self.other.union(&rhs.other).copied().collect(),
        }
    }
}

impl BitOrAssign for PointerButtons {
    fn bitor_assign(&mut self, rhs: Self) {
        self.standard |= rhs.standard;
        self.other.extend(rhs.other);
    }
}

impl BitAnd for PointerButtons {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self::Output {
        Self {
            standard: self.standard & rhs.standard,
            other: self.other.intersection(&rhs.other).copied().collect(),
        }
    }
}

impl BitAndAssign for PointerButtons {
    fn bitand_assign(&mut self, rhs: Self) {
        self.standard &= rhs.standard;
        self.other.retain(|button| rhs.other.contains(button));
    }
}

impl Not for PointerButtons {
    type Output = Self;

    fn not(self) -> Self::Output {
        Self {
            standard: !self.standard & 0b111,
            other: (u16::MIN..=u16::MAX)
                .filter(|button| !self.other.contains(button))
                .collect(),
        }
    }
}

/// Keyboard modifier state.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct Modifiers(u8);

impl Modifiers {
    /// No modifier keys are pressed.
    pub const NONE: Self = Self(0);
    /// Either shift key is pressed.
    pub const SHIFT: Self = Self(1 << 0);
    /// Either control key is pressed.
    pub const CONTROL: Self = Self(1 << 1);
    /// Either alt/option key is pressed.
    pub const ALT: Self = Self(1 << 2);
    /// Either command/super key is pressed.
    pub const META: Self = Self(1 << 3);

    /// Returns whether this state contains all `other` modifiers.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Returns whether no modifier keys are pressed.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl BitOr for Modifiers {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for Modifiers {
    fn bitor_assign(&mut self, rhs: Self) {
        *self = *self | rhs;
    }
}

impl BitAnd for Modifiers {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self::Output {
        Self(self.0 & rhs.0)
    }
}

impl BitAndAssign for Modifiers {
    fn bitand_assign(&mut self, rhs: Self) {
        *self = *self & rhs;
    }
}

impl Not for Modifiers {
    type Output = Self;

    fn not(self) -> Self::Output {
        Self(!self.0 & 0b1111)
    }
}

/// The kind of pointing device that produced a [`PointerEvent`].
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum PointerType {
    /// A mouse or trackpad cursor.
    #[default]
    Mouse,
    /// A direct touch contact.
    Touch,
    /// A stylus or pen contact.
    Stylus,
}

/// Pointer data shared by pointer-button events.
#[derive(Clone, Debug, PartialEq)]
pub struct PointerEvent {
    /// Device contact that produced the event.
    pub pointer_id: PointerId,
    /// Position relative to the window's content area.
    pub position: Point,
    /// Button that changed state, when applicable.
    pub button: Option<PointerButton>,
    /// All buttons pressed at the time of the event.
    pub buttons: PointerButtons,
    /// Keyboard modifiers pressed at the time of the event.
    pub modifiers: Modifiers,
    /// Kind of pointing device that produced this event.
    pub pointer_type: PointerType,
    /// Normalized contact pressure in `0.0..=1.0`, or `0.0` when unavailable.
    pub pressure: f32,
    /// Sequential click count (`1` single, `2` double, `3` triple, `0` non-click).
    pub click_count: u8,
}

impl Default for PointerEvent {
    fn default() -> Self {
        Self {
            pointer_id: PointerId(0),
            position: Point::ZERO,
            button: None,
            buttons: PointerButtons::NONE,
            modifiers: Modifiers::NONE,
            pointer_type: PointerType::Mouse,
            pressure: 0.0,
            click_count: 0,
        }
    }
}

/// The amount and unit of a pointer-wheel movement.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WheelDelta {
    /// Delta expressed in logical pixels.
    Pixels(Point),
    /// Delta expressed in platform-defined lines.
    Lines(Point),
}

/// A platform-independent pointer cursor shape.
///
/// Widgets request a cursor while handling input without depending on a
/// windowing backend; the host application forwards the request to its
/// platform adapter.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum CursorIcon {
    /// The platform's default arrow cursor.
    #[default]
    Default,
    /// A pointing hand, for clickable controls.
    Pointer,
    /// An I-beam, for selectable text.
    Text,
    /// A crosshair, for precision picking.
    Crosshair,
    /// A move glyph, for dragging an object to a new position.
    Move,
    /// An open hand, for a draggable surface at rest.
    Grab,
    /// A closed hand, while a drag is in progress.
    Grabbing,
    /// A forbidden glyph, for a drop target that rejects the drag.
    NotAllowed,
    /// Horizontal resize arrows (left-right).
    EwResize,
    /// Vertical resize arrows (up-down).
    NsResize,
    /// Diagonal resize arrows (top-left to bottom-right).
    NwseResize,
    /// Diagonal resize arrows (top-right to bottom-left).
    NeswResize,
    /// Column resize arrows.
    ColResize,
    /// Row resize arrows.
    RowResize,
    /// Four-direction scroll arrows.
    AllScroll,
    /// A help cursor.
    Help,
    /// A busy cursor that still allows interaction.
    Progress,
    /// A busy cursor that blocks interaction.
    Wait,
}

/// Pointer-wheel event data.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WheelEvent {
    /// Pointer position relative to the window's content area.
    pub position: Point,
    /// Wheel movement.
    pub delta: WheelDelta,
    /// Keyboard modifiers pressed at the time of the event.
    pub modifiers: Modifiers,
}

/// Logical meaning of a key press.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum Key {
    /// A text-producing key value.
    Character(String),
    /// A named, non-text key.
    Named(NamedKey),
    /// A key the platform could not identify.
    Unidentified,
}

/// A named non-text key value.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum NamedKey {
    /// Backspace.
    Backspace,
    /// Enter/return.
    Enter,
    /// Escape.
    Escape,
    /// Tab.
    Tab,
    /// Space.
    Space,
    /// Arrow left.
    ArrowLeft,
    /// Arrow right.
    ArrowRight,
    /// Arrow up.
    ArrowUp,
    /// Arrow down.
    ArrowDown,
    /// Home.
    Home,
    /// End.
    End,
    /// Page up.
    PageUp,
    /// Page down.
    PageDown,
    /// Delete.
    Delete,
    /// Insert.
    Insert,
    /// Caps Lock toggle.
    CapsLock,
    /// Num Lock toggle.
    NumLock,
    /// Scroll Lock toggle.
    ScrollLock,
    /// Context menu key.
    ContextMenu,
    /// Print Screen key.
    PrintScreen,
    /// Pause/Break key.
    Pause,
    /// Function key F1.
    F1,
    /// Function key F2.
    F2,
    /// Function key F3.
    F3,
    /// Function key F4.
    F4,
    /// Function key F5.
    F5,
    /// Function key F6.
    F6,
    /// Function key F7.
    F7,
    /// Function key F8.
    F8,
    /// Function key F9.
    F9,
    /// Function key F10.
    F10,
    /// Function key F11.
    F11,
    /// Function key F12.
    F12,
    /// Function key F13.
    F13,
    /// Function key F14.
    F14,
    /// Function key F15.
    F15,
    /// Function key F16.
    F16,
    /// Function key F17.
    F17,
    /// Function key F18.
    F18,
    /// Function key F19.
    F19,
    /// Function key F20.
    F20,
    /// Function key F21.
    F21,
    /// Function key F22.
    F22,
    /// Function key F23.
    F23,
    /// Function key F24.
    F24,
    /// Media play/pause toggle.
    MediaPlayPause,
    /// Media play.
    MediaPlay,
    /// Media pause.
    MediaPause,
    /// Media stop.
    MediaStop,
    /// Media next track.
    MediaTrackNext,
    /// Media previous track.
    MediaTrackPrevious,
    /// Audio volume up.
    AudioVolumeUp,
    /// Audio volume down.
    AudioVolumeDown,
    /// Audio mute toggle.
    AudioVolumeMute,
}

/// Physical key position, independent of the active keyboard layout.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum KeyCode {
    /// A physical key identified by the platform.
    Platform(u32),
    /// The physical key could not be identified.
    Unidentified,
}

/// Keyboard event data.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct KeyEvent {
    /// Logical key meaning.
    pub key: Key,
    /// Physical key position.
    pub code: KeyCode,
    /// Whether this event was produced by key repeat.
    pub repeat: bool,
    /// Keyboard modifiers pressed at the time of the event.
    pub modifiers: Modifiers,
}

/// A focus transition in the widget tree.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct FocusChanged {
    /// Widget receiving focus, or `None` when focus leaves the tree.
    pub focused: Option<WidgetId>,
}

/// Uncommitted text supplied by an input method.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TextPreedit {
    /// Text currently being composed by the input method.
    pub text: String,
    /// The input method's cursor or selection range, in UTF-8 byte offsets.
    pub cursor: Option<(usize, usize)>,
}

/// Lifecycle phase of a multi-touch or trackpad gesture.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum GesturePhase {
    /// The gesture began.
    Started,
    /// The gesture moved or changed magnitude.
    #[default]
    Updated,
    /// The gesture completed normally.
    Ended,
    /// The platform cancelled the gesture.
    Cancelled,
}

/// Pinch-to-zoom gesture event data.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PinchEvent {
    /// Pointer position relative to the window's content area.
    pub position: Point,
    /// Relative zoom delta (positive zooms in, negative zooms out).
    pub delta: f32,
    /// Current phase of the gesture.
    pub phase: GesturePhase,
    /// Keyboard modifiers pressed at the time of the event.
    pub modifiers: Modifiers,
}

/// Two-finger rotation gesture event data.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RotationEvent {
    /// Pointer position relative to the window's content area.
    pub position: Point,
    /// Relative angle delta in radians (counter-clockwise positive).
    pub delta: f32,
    /// Current phase of the gesture.
    pub phase: GesturePhase,
    /// Keyboard modifiers pressed at the time of the event.
    pub modifiers: Modifiers,
}

/// Framework-defined input sent through the widget event router.
#[derive(Clone, Debug, PartialEq)]
pub enum InputEvent {
    /// A pointer button was pressed.
    PointerDown(PointerEvent),
    /// A pointing-device contact moved.
    PointerMove(PointerEvent),
    /// Relative pointing-device motion in logical/raw pixels, typically emitted
    /// while pointer lock is active (`WindowAction::SetPointerLock(true)`).
    PointerMotion(Point),
    /// A pointing-device contact entered a widget's hit-test bounds.
    PointerEnter(PointerEvent),
    /// A pointing-device contact left a widget's hit-test bounds.
    PointerLeave(PointerEvent),
    /// A pointer button was released.
    PointerUp(PointerEvent),
    /// The platform cancelled an active pointing-device contact.
    PointerCancel(PointerEvent),
    /// The pointing device wheel moved.
    Wheel(WheelEvent),
    /// A pinch-to-zoom gesture updated.
    Pinch(PinchEvent),
    /// A two-finger rotation gesture updated.
    Rotation(RotationEvent),
    /// A keyboard key was pressed.
    KeyDown(KeyEvent),
    /// A keyboard key was released.
    KeyUp(KeyEvent),
    /// Text committed by the input method.
    TextInput(String),
    /// Uncommitted text currently composed by the input method.
    TextPreedit(TextPreedit),
    /// Focus changed within the widget tree.
    FocusChanged(FocusChanged),
    /// The native window gained or lost keyboard focus.
    WindowFocusChanged(bool),
    /// The pressed keyboard modifier set changed.
    ModifiersChanged(Modifiers),
    /// A file dragged from the operating system is hovering over the window.
    HoveredFile(PathBuf),
    /// A file from the operating system was dropped onto the window.
    DroppedFile(PathBuf),
    /// An operating system file drag was cancelled or left the window.
    HoveredFileCancelled,
}

#[cfg(test)]
mod tests {
    use super::{Modifiers, PointerButton, PointerButtons};

    #[test]
    fn modifier_and_button_sets_support_composition() {
        let modifiers = Modifiers::CONTROL | Modifiers::SHIFT;
        let buttons = PointerButtons::PRIMARY | PointerButtons::SECONDARY;

        assert!(modifiers.contains(Modifiers::CONTROL));
        assert!(!modifiers.contains(Modifiers::ALT));
        assert!(!modifiers.is_empty());
        assert!(Modifiers::NONE.is_empty());
        assert_eq!(modifiers & Modifiers::CONTROL, Modifiers::CONTROL);
        assert_eq!(modifiers & Modifiers::ALT, Modifiers::NONE);
        assert_eq!(!modifiers, Modifiers::ALT | Modifiers::META);
        let mut masked = modifiers;
        masked &= !Modifiers::SHIFT;
        assert_eq!(masked, Modifiers::CONTROL);
        assert!(buttons.contains(&PointerButtons::PRIMARY));
        assert!(!buttons.contains(&PointerButtons::AUXILIARY));
    }

    #[test]
    fn button_sets_distinguish_additional_buttons() {
        let back = PointerButton::Other(4);
        let extra = PointerButton::Other(u16::MAX);
        let mut buttons = PointerButtons::PRIMARY;
        buttons.insert(back);
        buttons.insert(extra);

        assert!(buttons.contains_button(PointerButton::Primary));
        assert!(buttons.contains_button(back));
        assert!(buttons.contains_button(extra));
        assert!(!buttons.contains_button(PointerButton::Other(5)));

        buttons.remove(back);
        assert!(!buttons.contains_button(back));
        assert!(buttons.contains_button(extra));
    }
}
