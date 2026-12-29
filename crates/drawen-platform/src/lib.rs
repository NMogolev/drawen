//! Platform-independent window, event-loop, and framebuffer contracts for Drawen.
//!
//! A [`WindowApplication`] owns a `UiRuntime`, receives normalized
//! [`WindowEvent`]s, returns a [`DisplayList`] to present, and translates
//! widget intents into [`WindowAction`]s. Adapters such as
//! `drawen-platform-winit` implement the native event loop and input mapping.
//!
//! Coordinates remain logical: the adapter applies the platform scale factor
//! and reports logical sizes, so layout and hit testing are independent of the
//! display DPI.

use std::{cell::RefCell, collections::VecDeque, path::PathBuf, rc::Rc, sync::Arc, time::Duration};

use drawen_core::{
    Clipboard, CursorIcon, FileDialog, InputEvent, NotificationEvent, Notifier, Point, Rect, Size,
    SystemColorScheme, TrayEvent, TrayIcon,
};
use drawen_render::{DisplayList, FrameDamage};

/// Platform-independent identifier for a native window within a session.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct WindowId(pub u64);

/// Urgency level for requesting user attention on a native window.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum UserAttentionLevel {
    /// A persistent alert (for example bouncing or flashing continuously).
    Critical,
    /// A gentle, informational alert.
    Informational,
}

/// An RGBA8 bitmap used for a native window icon.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WindowIcon {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Tightly packed row-major RGBA8 pixels (`width * height * 4` bytes).
    pub rgba: Vec<u8>,
}

impl WindowIcon {
    /// Creates an icon from tightly packed RGBA8 pixel data.
    ///
    /// Returns `None` when either dimension is zero or `rgba.len()` does not
    /// equal `width * height * 4`.
    #[must_use]
    pub fn from_rgba(rgba: Vec<u8>, width: u32, height: u32) -> Option<Self> {
        let expected = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        if width == 0 || height == 0 || rgba.len() != expected {
            return None;
        }
        Some(Self {
            width,
            height,
            rgba,
        })
    }
}

/// A deferred window-management command issued by a [`WindowManager`].
#[non_exhaustive]
pub enum MultiWindowCommand {
    /// Opens a new native window running `application` with the assigned `id`.
    Open {
        /// Identifier assigned to the new window by [`WindowManager`].
        id: WindowId,
        /// Optional owner window (for dialogs or pop-out panels).
        parent: Option<WindowId>,
        /// Application driving the new window.
        application: Box<dyn WindowApplication>,
    },
    /// Closes the window identified by `WindowId`.
    Close(WindowId),
    /// Restores and requests keyboard focus for the window identified by `WindowId`.
    Focus(WindowId),
    /// Updates the title of the window identified by `WindowId`.
    SetTitle(WindowId, String),
    /// Updates the minimum logical content size of the window.
    SetMinSize(WindowId, Option<Size>),
    /// Enables or disables user resizing for the window.
    SetResizable(WindowId, bool),
    /// Updates or clears the window's icon bitmap.
    SetIcon(WindowId, Option<WindowIcon>),
    /// Requests or clears user attention on the window.
    RequestUserAttention(WindowId, Option<UserAttentionLevel>),
    /// Exits the native event loop immediately, closing all windows.
    Exit,
}

impl core::fmt::Debug for MultiWindowCommand {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Open { id, parent, .. } => formatter
                .debug_struct("MultiWindowCommand::Open")
                .field("id", id)
                .field("parent", parent)
                .finish_non_exhaustive(),
            Self::Close(id) => formatter
                .debug_tuple("MultiWindowCommand::Close")
                .field(id)
                .finish(),
            Self::Focus(id) => formatter
                .debug_tuple("MultiWindowCommand::Focus")
                .field(id)
                .finish(),
            Self::SetTitle(id, title) => formatter
                .debug_tuple("MultiWindowCommand::SetTitle")
                .field(id)
                .field(title)
                .finish(),
            Self::SetMinSize(id, size) => formatter
                .debug_tuple("MultiWindowCommand::SetMinSize")
                .field(id)
                .field(size)
                .finish(),
            Self::SetResizable(id, resizable) => formatter
                .debug_tuple("MultiWindowCommand::SetResizable")
                .field(id)
                .field(resizable)
                .finish(),
            Self::SetIcon(id, icon) => formatter
                .debug_tuple("MultiWindowCommand::SetIcon")
                .field(id)
                .field(&icon.as_ref().map(|i| (i.width, i.height)))
                .finish(),
            Self::RequestUserAttention(id, level) => formatter
                .debug_tuple("MultiWindowCommand::RequestUserAttention")
                .field(id)
                .field(level)
                .finish(),
            Self::Exit => formatter.write_str("MultiWindowCommand::Exit"),
        }
    }
}

struct WindowManagerState {
    next_id: u64,
    commands: VecDeque<MultiWindowCommand>,
    wake: Rc<dyn Fn()>,
}

/// Cloneable UI-thread handle for opening, focusing, and closing native windows.
///
/// Platform adapters pass one to every window via
/// [`WindowApplication::attach_window_manager`]. Applications use it to open
/// dialogs, secondary document windows, or popped-out workspace panels without
/// depending on a windowing backend.
#[derive(Clone)]
pub struct WindowManager {
    state: Rc<RefCell<WindowManagerState>>,
}

impl WindowManager {
    /// Creates a window manager that calls `wake` whenever a command is queued.
    #[must_use]
    pub fn new(wake: impl Fn() + 'static) -> Self {
        Self {
            state: Rc::new(RefCell::new(WindowManagerState {
                next_id: 1,
                commands: VecDeque::new(),
                wake: Rc::new(wake),
            })),
        }
    }

    /// Creates a window manager whose commands are only recorded in memory.
    ///
    /// Useful for headless tests and applications running outside a native
    /// event loop.
    #[must_use]
    pub fn noop() -> Self {
        Self::new(|| {})
    }

    /// Allocates a fresh [`WindowId`] without queueing a command.
    #[must_use]
    pub fn next_id(&self) -> WindowId {
        let mut state = self.state.borrow_mut();
        let id = WindowId(state.next_id);
        state.next_id = state.next_id.saturating_add(1);
        id
    }

    /// Queues opening a new top-level window and returns its assigned [`WindowId`].
    pub fn open(&self, application: impl WindowApplication + 'static) -> WindowId {
        self.open_boxed(None, Box::new(application))
    }

    /// Queues opening a child window owned by `parent` (for example a dialog or
    /// popped-out panel) and returns its assigned [`WindowId`].
    pub fn open_child(
        &self,
        parent: WindowId,
        application: impl WindowApplication + 'static,
    ) -> WindowId {
        self.open_boxed(Some(parent), Box::new(application))
    }

    /// Queues opening a boxed [`WindowApplication`] with an optional `parent`.
    #[must_use]
    pub fn open_boxed(
        &self,
        parent: Option<WindowId>,
        application: Box<dyn WindowApplication>,
    ) -> WindowId {
        let (id, wake) = {
            let mut state = self.state.borrow_mut();
            let id = WindowId(state.next_id);
            state.next_id = state.next_id.saturating_add(1);
            state.commands.push_back(MultiWindowCommand::Open {
                id,
                parent,
                application,
            });
            (id, Rc::clone(&state.wake))
        };
        wake();
        id
    }

    /// Queues closing `id`.
    pub fn close(&self, id: WindowId) {
        let wake = {
            let mut state = self.state.borrow_mut();
            state.commands.push_back(MultiWindowCommand::Close(id));
            Rc::clone(&state.wake)
        };
        wake();
    }

    /// Queues restoring and focusing `id`.
    pub fn focus(&self, id: WindowId) {
        let wake = {
            let mut state = self.state.borrow_mut();
            state.commands.push_back(MultiWindowCommand::Focus(id));
            Rc::clone(&state.wake)
        };
        wake();
    }

    /// Queues updating the title of `id`.
    pub fn set_title(&self, id: WindowId, title: impl Into<String>) {
        let wake = {
            let mut state = self.state.borrow_mut();
            state
                .commands
                .push_back(MultiWindowCommand::SetTitle(id, title.into()));
            Rc::clone(&state.wake)
        };
        wake();
    }

    /// Queues updating the minimum logical content size of `id`.
    pub fn set_min_size(&self, id: WindowId, min_size: Option<Size>) {
        let wake = {
            let mut state = self.state.borrow_mut();
            state
                .commands
                .push_back(MultiWindowCommand::SetMinSize(id, min_size));
            Rc::clone(&state.wake)
        };
        wake();
    }

    /// Queues enabling or disabling user resizing on `id`.
    pub fn set_resizable(&self, id: WindowId, resizable: bool) {
        let wake = {
            let mut state = self.state.borrow_mut();
            state
                .commands
                .push_back(MultiWindowCommand::SetResizable(id, resizable));
            Rc::clone(&state.wake)
        };
        wake();
    }

    /// Queues setting or clearing the icon bitmap of `id`.
    pub fn set_icon(&self, id: WindowId, icon: Option<WindowIcon>) {
        let wake = {
            let mut state = self.state.borrow_mut();
            state
                .commands
                .push_back(MultiWindowCommand::SetIcon(id, icon));
            Rc::clone(&state.wake)
        };
        wake();
    }

    /// Queues requesting or clearing user attention on `id`.
    pub fn request_user_attention(&self, id: WindowId, level: Option<UserAttentionLevel>) {
        let wake = {
            let mut state = self.state.borrow_mut();
            state
                .commands
                .push_back(MultiWindowCommand::RequestUserAttention(id, level));
            Rc::clone(&state.wake)
        };
        wake();
    }

    /// Queues exiting the native event loop.
    pub fn exit(&self) {
        let wake = {
            let mut state = self.state.borrow_mut();
            state.commands.push_back(MultiWindowCommand::Exit);
            Rc::clone(&state.wake)
        };
        wake();
    }

    /// Drains queued commands in FIFO order. Called by platform adapters.
    #[must_use]
    pub fn drain_commands(&self) -> Vec<MultiWindowCommand> {
        self.state.borrow_mut().commands.drain(..).collect()
    }
}

impl core::fmt::Debug for WindowManager {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("WindowManager")
            .field("pending", &self.state.borrow().commands.len())
            .finish_non_exhaustive()
    }
}

/// A cloneable, thread-safe handle that wakes a native event loop.
///
/// Platform adapters create one per window and pass it to
/// [`WindowApplication::attach_waker`]. A worker thread keeps a clone and calls
/// [`Self::wake`] after handing a value to a UI dispatcher, so the UI thread
/// drains the value and repaints.
#[derive(Clone)]
pub struct WindowWaker {
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl WindowWaker {
    /// Creates a waker from a thread-safe wake-up function.
    ///
    /// The function should only nudge the event loop. It must not touch the
    /// widget tree, block, or run application logic.
    #[must_use]
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            wake: Arc::new(wake),
        }
    }

    /// Wakes the event loop.
    ///
    /// This is safe to call from any thread and is cheap enough for workers to
    /// call after each delivered value.
    pub fn wake(&self) {
        (self.wake)();
    }
}

impl core::fmt::Debug for WindowWaker {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("WindowWaker")
            .finish_non_exhaustive()
    }
}

/// Optional OS-level backdrop material applied *behind* the native window so
/// the desktop wallpaper and underlying windows are blurred by the operating
/// system or compositor.
///
/// This is distinct from Drawen's in-window `DisplayCommand::BackdropBlur` /
/// DSS `backdrop-blur`, which blurs content painted *inside* the application
/// window. Both can be combined: `WindowBackdrop` frosts the desktop behind
/// translucent window pixels (pair with [`WindowOptions::with_transparent`] and
/// a translucent background/clear color), while in-window `backdrop-blur`
/// frosts application content behind floating cards, dialogs, and overlays.
///
/// Every variant is best-effort: when the active OS or compositor does not
/// support the requested material, the window still opens normally.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum WindowBackdrop {
    /// No OS-level backdrop blur (the default).
    #[default]
    None,
    /// Platform-default desktop blur behind translucent window pixels.
    ///
    /// - **macOS**: CoreGraphics window background blur.
    /// - **Windows**: Background Acrylic (`DWMSBT_TRANSIENTWINDOW`).
    /// - **Linux/Wayland**: `KWin` blur protocol (`org_kde_kwin_blur_manager`)
    ///   when advertised by the compositor; on compositors such as
    ///   Hyprland/Omarchy, [`WindowOptions::transparent`] lets compositor blur
    ///   rules take effect.
    Blur,
    /// Windows 11 Mica material (`DWMSBT_MAINWINDOW`), falling back to
    /// platform blur on macOS and Wayland.
    Mica,
    /// Windows 11 Tabbed Mica (`DWMSBT_TABBEDWINDOW`), falling back to
    /// platform blur on macOS and Wayland.
    TabbedMica,
    /// Windows 11 Background Acrylic (`DWMSBT_TRANSIENTWINDOW`), falling back
    /// to platform blur on macOS and Wayland.
    Acrylic,
}

/// Initial properties of a native application window.
// Four independent window states are clearer as named booleans than as an
// artificial state machine; every builder changes exactly one of them.
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct WindowOptions {
    /// Window title shown by the operating system.
    pub title: String,
    /// Initial content size in logical pixels.
    pub size: Size,
    /// Whether the operating system should draw its native window frame.
    ///
    /// Applications that provide a custom title bar set this to `false` and
    /// draw their own chrome. The winit adapter keeps window moving, resizing,
    /// minimizing, maximizing, and fullscreen available in both modes.
    pub decorations: bool,
    /// Whether the user may resize the window.
    pub resizable: bool,
    /// Whether the window starts maximized.
    pub maximized: bool,
    /// Whether the window starts in borderless fullscreen mode.
    pub fullscreen: bool,
    /// Whether the window surface allows per-pixel transparency so the desktop
    /// or compositor backdrop can show through translucent pixels.
    ///
    /// Defaults to `false` (opaque window). Enabling transparency is opt-in and
    /// works alongside transparent clear colors and compositor/OS backdrop
    /// materials.
    pub transparent: bool,
    /// Optional OS-level backdrop blur behind the native window.
    ///
    /// Distinct from in-window `backdrop-blur` (which blurs Drawen content
    /// inside the window). Pair with [`Self::with_transparent`] and a
    /// translucent background/clear color to let the OS backdrop show through.
    pub backdrop: WindowBackdrop,
    /// Optional minimum content size in logical pixels.
    pub min_size: Option<Size>,
}

impl WindowOptions {
    /// Creates window options with `title`, an initial logical `size`, and
    /// native decorations enabled.
    #[must_use]
    pub fn new(title: impl Into<String>, size: Size) -> Self {
        Self {
            title: title.into(),
            size,
            decorations: true,
            resizable: true,
            maximized: false,
            fullscreen: false,
            transparent: false,
            backdrop: WindowBackdrop::None,
            min_size: None,
        }
    }

    /// Returns these options with native decorations enabled or disabled.
    #[must_use]
    pub fn with_decorations(mut self, decorations: bool) -> Self {
        self.decorations = decorations;
        self
    }

    /// Returns these options with user resizing enabled or disabled.
    #[must_use]
    pub fn with_resizable(mut self, resizable: bool) -> Self {
        self.resizable = resizable;
        self
    }

    /// Returns these options with the initial maximized state set.
    #[must_use]
    pub fn with_maximized(mut self, maximized: bool) -> Self {
        self.maximized = maximized;
        self
    }

    /// Returns these options with the initial fullscreen state set.
    #[must_use]
    pub fn with_fullscreen(mut self, fullscreen: bool) -> Self {
        self.fullscreen = fullscreen;
        self
    }

    /// Returns these options with per-pixel window transparency enabled or
    /// disabled.
    #[must_use]
    pub fn with_transparent(mut self, transparent: bool) -> Self {
        self.transparent = transparent;
        self
    }

    /// Returns these options with an optional OS-level window backdrop
    /// material (best-effort; distinct from in-window `backdrop-blur`).
    #[must_use]
    pub fn with_backdrop(mut self, backdrop: WindowBackdrop) -> Self {
        self.backdrop = backdrop;
        self
    }

    /// Returns these options with a minimum logical content size.
    #[must_use]
    pub fn with_min_size(mut self, min_size: Size) -> Self {
        self.min_size = Some(min_size);
        self
    }
}

/// The default interval between ticks while a window is minimized or occluded.
///
/// The adapter does not present frames at this cadence. It only advances
/// application time so media clocks and background work keep running.
pub const BACKGROUND_FRAME_INTERVAL: Duration = Duration::from_millis(100);

/// The default frame interval cap while a window is visible but unfocused.
///
/// This keeps a sidelined window from competing at full cadence with the
/// foreground application without stopping playback or presentation completely.
pub const INACTIVE_FRAME_INTERVAL: Duration = Duration::from_millis(33);

/// A normalized snapshot of the native window's presentation state.
///
/// The individual [`WindowEvent`] variants remain the primary notification
/// channel. This snapshot exists so an application can forward one value to
/// [`UiRuntime`](https://docs.rs/drawen-ui/latest/drawen_ui/struct.UiRuntime.html)
/// or decide whether a frame is worth drawing without reconstructing the state
/// from several events.
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WindowPresentation {
    visible: bool,
    focused: bool,
    minimized: bool,
    occluded: bool,
}

impl WindowPresentation {
    /// A visible, focused, restored window.
    pub const VISIBLE: Self = Self {
        visible: true,
        focused: true,
        minimized: false,
        occluded: false,
    };

    /// A hidden, unfocused window.
    pub const HIDDEN: Self = Self {
        visible: false,
        focused: false,
        minimized: false,
        occluded: false,
    };

    /// Creates a snapshot from its independent native flags.
    #[allow(clippy::fn_params_excessive_bools)] // The four flags are a direct platform mapping.
    #[must_use]
    pub const fn new(visible: bool, focused: bool, minimized: bool, occluded: bool) -> Self {
        Self {
            visible,
            focused,
            minimized,
            occluded,
        }
    }

    /// Returns whether the platform reports the window as visible.
    #[must_use]
    pub const fn visible(self) -> bool {
        self.visible
    }

    /// Returns whether the window currently owns keyboard focus.
    #[must_use]
    pub const fn focused(self) -> bool {
        self.focused
    }

    /// Returns whether the user minimized the window.
    #[must_use]
    pub const fn minimized(self) -> bool {
        self.minimized
    }

    /// Returns whether another window or the desktop fully covers the window.
    ///
    /// The flag is available on platforms that report occlusion to `winit`.
    /// Windows does not, so focus loss is the practical signal there.
    #[must_use]
    pub const fn occluded(self) -> bool {
        self.occluded
    }

    /// Returns whether the window can present pixels.
    ///
    /// A presented window is visible, restored, and not fully occluded. This is
    /// the condition for painting and GPU presentation, not for advancing time.
    #[must_use]
    pub const fn is_presented(self) -> bool {
        self.visible && !self.minimized && !self.occluded
    }

    /// Returns whether the window is presented and focused.
    ///
    /// Adapters use this to apply a softer frame cap to a visible window that
    /// lost focus without stopping it completely.
    #[must_use]
    pub const fn is_active(self) -> bool {
        self.is_presented() && self.focused
    }
}

/// A native-window event translated into Drawen types.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum WindowEvent {
    /// The content area changed to this logical size.
    Resized(Size),
    /// The window's display DPI scale factor changed (for example when moving
    /// between monitors).
    ScaleFactorChanged(f32),
    /// The window moved to this outer position in logical desktop coordinates.
    Moved(Point),
    /// The window entered or left the maximized state.
    Maximized(bool),
    /// The window entered or left fullscreen mode.
    Fullscreen(bool),
    /// The window became visible or was hidden by the platform or application.
    ///
    /// This is a normalized presentation state, not a request to redraw. A
    /// media runtime should keep audio playing but may stop video presentation
    /// while the value is `false`.
    Visible(bool),
    /// The window was minimized or restored.
    ///
    /// Minimizing implies [`Self::Occluded`] on platforms that report both, but
    /// applications should treat this event as the explicit user intent to put
    /// the window in the background.
    Minimized(bool),
    /// The window is completely occluded by another window or the desktop, or
    /// it became visible again.
    ///
    /// `winit` reports this on macOS, iOS, X11, and web, but not on Windows.
    /// Windows applications should treat focus loss plus minimize state as the
    /// practical presentation signal.
    Occluded(bool),
    /// An input event relative to the content area in logical pixels.
    Input(InputEvent),
    /// The user interacted with an OS-level system notification, or it closed.
    ///
    /// Adapters deliver this after a notification shown through
    /// [`Notifier`] (see [`WindowApplication::attach_notifier`]) resolves. On
    /// [`NotificationEvent::Activated`] the winit adapter restores and focuses
    /// the window before delivering the event, so the application only needs
    /// to navigate to the content the correlation id refers to.
    Notification(NotificationEvent),
    /// The user interacted with the OS system tray icon or its context menu.
    Tray(TrayEvent),
    /// A file dragged from the operating system is hovering over the window.
    HoveredFile(PathBuf),
    /// A file from the operating system was dropped onto the window.
    DroppedFile(PathBuf),
    /// An operating system file drag was cancelled or left the window.
    HoveredFileCancelled,
    /// The operating system requested a new frame.
    RedrawRequested,
    /// The user requested that the window be closed.
    ///
    /// Closing the last window does not stop the event loop by itself;
    /// the application decides whether that means [`WindowAction::Exit`].
    /// [`drawen-director`](https://docs.rs/drawen-director) provides the default
    /// desktop policy: exit when the last window closes unless background
    /// playback was requested explicitly.
    CloseRequested,
}

/// The application's requested action after it receives a [`WindowEvent`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub enum WindowAction {
    /// Keep processing native events without scheduling a frame.
    #[default]
    None,
    /// Ask the native window to issue a redraw event.
    RequestRedraw,
    /// Leave the native event loop.
    Exit,
    /// Minimize the native window.
    Minimize,
    /// Toggle between maximized and restored window geometry.
    ToggleMaximize,
    /// Toggle borderless fullscreen mode.
    ToggleFullscreen,
    /// Begin moving the window while the primary pointer button is held.
    StartDrag,
    /// Begin resizing the window from `direction` while the primary pointer
    /// button is held.
    StartResize(WindowResizeDirection),
    /// Show `cursor` while the pointer is over the window's content area.
    SetCursor(CursorIcon),
    /// Lock (hide + confine/lock for relative motion) or unlock the pointer.
    SetPointerLock(bool),
    /// Restore and request keyboard focus for this window.
    Focus,
    /// Enable or disable user resizing for this window.
    SetResizable(bool),
    /// Request or clear user attention for this window.
    RequestUserAttention(Option<UserAttentionLevel>),
}

/// An edge or corner from which a native window resize can start.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum WindowResizeDirection {
    /// Top edge.
    North,
    /// Bottom edge.
    South,
    /// Left edge.
    West,
    /// Right edge.
    East,
    /// Top-left corner.
    NorthWest,
    /// Top-right corner.
    NorthEast,
    /// Bottom-left corner.
    SouthWest,
    /// Bottom-right corner.
    SouthEast,
}

/// Application callbacks driven by a native window adapter.
pub trait WindowApplication {
    /// Returns the settings used to create the native window.
    fn window_options(&self) -> WindowOptions;

    /// Handles a translated native event.
    fn window_event(&mut self, event: WindowEvent) -> WindowAction;

    /// Drains any additional [`WindowAction`]s queued during the most recent
    /// callback.
    ///
    /// Use this when a single event produces more than one action — for
    /// example, both [`WindowAction::SetCursor`] and
    /// [`WindowAction::RequestRedraw`], or multiple window commands. Platform
    /// adapters call this immediately after applying the primary
    /// [`WindowAction`] returned by [`Self::window_event`] and other
    /// action-returning callbacks. The default returns an empty list.
    fn take_pending_actions(&mut self) -> Vec<WindowAction> {
        Vec::new()
    }

    /// Handles a normalized change in the window's presentation state.
    ///
    /// The adapter calls this after it dispatches the individual `Visible`,
    /// `Minimized`, and `Occluded` events, and after focus changes. Returning
    /// [`WindowAction::RequestRedraw`] while the window is presented schedules
    /// a frame; while it is hidden the request is held until restore.
    ///
    /// Applications that use a `UiRuntime` normally forward
    /// [`WindowPresentation::is_presented`] to
    /// `UiRuntime::set_presented` here. The default ignores the update.
    fn presentation_changed(&mut self, _presentation: WindowPresentation) -> WindowAction {
        WindowAction::None
    }

    /// Handles the OS reduced-motion preference.
    ///
    /// The adapter delivers the current preference once after the window is
    /// created and again whenever it observes a change; it re-queries the OS
    /// when the window regains focus, so a preference toggled while the window
    /// was sidelined arrives with the next focus. `reduced_motion` is `true`
    /// when the user asked the OS to minimize animation (Windows "animation
    /// effects", macOS "reduce motion").
    ///
    /// Applications that use a `UiRuntime` normally forward the preference to
    /// `UiEnvironment::set_animations_enabled(!reduced_motion)` and call
    /// `UiRuntime::settle_animations()` so in-flight transitions snap to their
    /// targets, then return [`WindowAction::RequestRedraw`]. The default
    /// ignores the preference.
    fn motion_preference_changed(&mut self, _reduced_motion: bool) -> WindowAction {
        WindowAction::None
    }

    /// Handles the desktop's color scheme.
    ///
    /// The adapter delivers the current scheme once after the window is
    /// created and again whenever the desktop's appearance or accent color
    /// changes; it also re-reads when the window regains focus. `scheme`
    /// carries the light/dark preference and, when the desktop reports one,
    /// the accent color. When the desktop ships a full theme — Omarchy's
    /// `colors.toml`, a Qt color scheme (qtengine, qt6ct/qt5ct), KDE's
    /// `kdeglobals`, or the macOS system colors — the scheme also carries a
    /// `SystemPalette` whose roles override the built-in palettes, so
    /// `SystemTheme::from_scheme` renders the app in the environment's own
    /// colors. A desktop without a portable scheme reports
    /// `ColorSchemePreference::NoPreference` with no accent.
    ///
    /// Applications that use a `UiRuntime` normally install
    /// `SystemTheme::from_scheme(&scheme)` through
    /// `UiRuntime::environment_mut().set_theme(...)`, which invalidates layout
    /// and paint so the whole tree restyles without rebuilding, then return
    /// [`WindowAction::RequestRedraw`]. The default ignores the scheme.
    fn color_scheme_changed(&mut self, _scheme: SystemColorScheme) -> WindowAction {
        WindowAction::None
    }

    /// Returns the frame interval cap while the window is visible but unfocused.
    ///
    /// Adapters apply this as a lower bound on [`Self::next_frame_in`] so a
    /// sidelined window keeps repainting without competing at full cadence with
    /// the foreground application. Return `None` to keep the application
    /// cadence. The default is [`INACTIVE_FRAME_INTERVAL`].
    fn inactive_frame_interval(&self) -> Option<Duration> {
        Some(INACTIVE_FRAME_INTERVAL)
    }

    /// Advances application time while the window cannot be presented.
    ///
    /// Adapters call this at [`BACKGROUND_FRAME_INTERVAL`] while the window is
    /// minimized, hidden, or fully occluded. The return value asks for one
    /// repaint after the window becomes visible again.
    ///
    /// The default calls [`Self::redraw`] and discards the result, so existing
    /// applications keep advancing media clocks without changes. Override it
    /// to avoid building a display list; `UiRuntime::tick` is the usual
    /// replacement.
    fn tick(&mut self, _delta: Duration) -> bool {
        let _ = self.redraw();
        false
    }

    /// Records the display list for the next rendered frame.
    ///
    /// Platform adapters may execute this list asynchronously and continue to
    /// present the last completed frame while it is rendering.
    fn redraw(&mut self) -> DisplayList;

    /// Returns the part of the frame that changed since the previous one.
    ///
    /// Adapters query this immediately after [`Self::redraw`] and pass it to
    /// damage-aware backends so they can rasterize less than the whole window.
    /// Applications that use a `UiRuntime` normally forward
    /// `UiRuntime::frame_damage` here. The default is [`FrameDamage::Full`],
    /// which is always correct.
    fn frame_damage(&self) -> FrameDamage {
        FrameDamage::Full
    }

    /// Background color used to clear the native framebuffer before painting
    /// the frame's display list.
    ///
    /// Defaults to [`drawen_core::Color::TRANSPARENT`] so translucent windows
    /// let the desktop or compositor backdrop show through while opaque
    /// applications continue painting their own background fill. Returning a
    /// color with `alpha < 1.0` clears the buffer with that real alpha
    /// (premultiplied in linear light) without forcing opacity to `1.0`.
    fn clear_color(&self) -> drawen_core::Color {
        drawen_core::Color::TRANSPARENT
    }

    /// Returns the current accessibility tree for this window, if any.
    ///
    /// Platform adapters publish the returned tree through the native
    /// accessibility bridge: UI Automation on Windows, AT-SPI on Linux, and the
    /// macOS Accessibility API. Returning `None` leaves accessibility disabled
    /// for applications that do not expose semantics.
    fn accessibility_tree(&self) -> Option<accesskit::TreeUpdate> {
        None
    }

    /// Returns the focused caret area for input-method composition, if any.
    ///
    /// Adapters position the native IME candidate window at this rectangle,
    /// in logical window coordinates. Applications that use a `UiRuntime`
    /// normally forward [`UiRuntime::ime_cursor_area`](https://docs.rs/drawen-ui/latest/drawen_ui/struct.UiRuntime.html#method.ime_cursor_area)
    /// here. The default keeps the candidate window at its previous position.
    fn ime_cursor_area(&self) -> Option<Rect> {
        None
    }

    /// Handles an accessibility action requested by the native bridge.
    ///
    /// Return `true` when the action changed application state and a new frame
    /// should be produced. The default ignores every request.
    fn accessibility_action(&mut self, _request: &accesskit::ActionRequest) -> bool {
        false
    }

    /// Returns how long to wait before producing the next animation frame.
    ///
    /// Adapters schedule a redraw after this delay and keep requesting frames
    /// until it returns `None`. Applications with continuous animation, such as
    /// an FPS counter, should return a frame interval whenever they need to
    /// paint. The default disables timed redraws.
    fn next_frame_in(&self) -> Option<Duration> {
        None
    }

    /// Stores a thread-safe handle that wakes this application's event loop.
    ///
    /// Adapters call this once before the first event. Applications give a
    /// clone to worker threads, usually as the wake callback of a
    /// [`UiDispatcher`](https://docs.rs/drawen-tasks/latest/drawen_tasks/struct.UiDispatcher.html),
    /// so queued values are applied from [`Self::window_event`] on the UI
    /// thread. The default ignores the handle.
    fn attach_waker(&mut self, _waker: WindowWaker) {}

    /// Installs the platform clipboard for this application.
    ///
    /// Adapters call this once before the first event with a clipboard backed
    /// by the operating system, so cut, copy, and paste leave the application.
    /// Applications that use a `UiRuntime` forward the value to
    /// `UiRuntime::set_clipboard`; the default ignores it, keeping headless
    /// runtimes on their in-memory clipboard.
    fn attach_clipboard(&mut self, _clipboard: Box<dyn Clipboard>) {}

    /// Installs the platform system notifier for this application.
    ///
    /// Adapters call this once before the first event with a notifier backed
    /// by the operating system's notification service, so the application can
    /// show banners outside its window. Applications store the value and call
    /// [`Notifier::show`] from the UI thread; user interaction arrives back as
    /// [`WindowEvent::Notification`]. The default ignores it, keeping headless
    /// applications on their own [`NoopNotifier`](drawen_core::NoopNotifier)
    /// or [`MemoryNotifier`](drawen_core::MemoryNotifier).
    fn attach_notifier(&mut self, _notifier: Box<dyn Notifier>) {}

    /// Installs the platform native file dialog service for this application.
    ///
    /// Adapters call this once before the first event with a backend backed by
    /// the operating system's file dialogs. Applications store the value and
    /// call its methods from the UI thread. The default ignores it, keeping
    /// headless applications on [`NoopFileDialog`](drawen_core::NoopFileDialog)
    /// or [`MemoryFileDialog`](drawen_core::MemoryFileDialog).
    fn attach_file_dialog(&mut self, _dialog: Box<dyn FileDialog>) {}

    /// Supplies the [`WindowId`] assigned to this window by the platform adapter.
    ///
    /// Adapters call this once before the first event so applications can
    /// identify themselves when opening child windows with
    /// [`WindowManager::open_child`] or routing multi-window state.
    fn attach_window_id(&mut self, _id: WindowId) {}

    /// Supplies a [`WindowManager`] handle for opening, focusing, and closing
    /// windows in the same event loop.
    fn attach_window_manager(&mut self, _manager: WindowManager) {}

    /// Installs the platform system tray icon controller for this application.
    ///
    /// Adapters that ship a native tray backend call this once before the first
    /// event; user interactions arrive back as [`WindowEvent::Tray`]. The
    /// default ignores it, keeping headless applications on
    /// [`NoopTrayIcon`](drawen_core::NoopTrayIcon) or
    /// [`MemoryTrayIcon`](drawen_core::MemoryTrayIcon).
    fn attach_tray_icon(&mut self, _tray: Box<dyn TrayIcon>) {}
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use drawen_core::Size;

    use super::{WindowBackdrop, WindowOptions, WindowPresentation, WindowWaker};

    #[test]
    fn waker_clones_share_the_wake_up() {
        let wake_count = Arc::new(AtomicUsize::new(0));
        let waker = WindowWaker::new({
            let wake_count = Arc::clone(&wake_count);
            move || {
                wake_count.fetch_add(1, Ordering::SeqCst);
            }
        });

        std::thread::spawn({
            let waker = waker.clone();
            move || waker.wake()
        })
        .join()
        .expect("the wake-up thread does not panic");

        assert_eq!(wake_count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn new_options_enable_native_decorations() {
        let options =
            WindowOptions::new("Drawen", Size::new(640.0, 480.0));

        assert!(options.decorations);
        assert!(options.resizable);
        assert!(!options.maximized);
        assert!(!options.fullscreen);
        assert_eq!(options.min_size, None);
    }

    #[test]
    fn presentation_distinguishes_presented_active_and_hidden_windows() {
        let visible = WindowPresentation::VISIBLE;
        assert!(visible.is_presented());
        assert!(visible.is_active());

        let unfocused = WindowPresentation::new(true, false, false, false);
        assert!(unfocused.is_presented());
        assert!(!unfocused.is_active());

        for hidden in [
            WindowPresentation::new(true, true, true, false),
            WindowPresentation::new(true, true, false, true),
            WindowPresentation::HIDDEN,
        ] {
            assert!(!hidden.is_presented());
            assert!(!hidden.is_active());
        }
    }

    #[test]
    fn builders_configure_custom_chrome() {
        let minimum = Size::new(320.0, 240.0);
        let defaults =
            WindowOptions::new("Drawen", Size::new(640.0, 480.0));
        assert!(!defaults.transparent);
        assert_eq!(defaults.backdrop, WindowBackdrop::None);

        let options = defaults
            .with_decorations(false)
            .with_resizable(false)
            .with_maximized(true)
            .with_fullscreen(true)
            .with_transparent(true)
            .with_backdrop(WindowBackdrop::Mica)
            .with_min_size(minimum);

        assert!(!options.decorations);
        assert!(!options.resizable);
        assert!(options.maximized);
        assert!(options.fullscreen);
        assert!(options.transparent);
        assert_eq!(options.backdrop, WindowBackdrop::Mica);
        assert_eq!(options.min_size, Some(minimum));
    }

    #[test]
    fn window_manager_assigns_ids_and_drains_commands_in_order() {
        use std::cell::Cell;
        use std::rc::Rc;

        use drawen_render::DisplayList;

        use super::{
            MultiWindowCommand, WindowAction, WindowApplication, WindowEvent, WindowManager,
        };

        struct DummyWindow;
        impl WindowApplication for DummyWindow {
            fn window_options(&self) -> WindowOptions {
                WindowOptions::new("Dummy", Size::new(100.0, 100.0))
            }
            fn window_event(&mut self, _event: WindowEvent) -> WindowAction {
                WindowAction::None
            }
            fn redraw(&mut self) -> DisplayList {
                DisplayList::new()
            }
        }

        let wakes = Rc::new(Cell::new(0_usize));
        let manager = WindowManager::new({
            let wakes = Rc::clone(&wakes);
            move || wakes.set(wakes.get() + 1)
        });
        let root = manager.open(DummyWindow);
        let child = manager.open_child(root, DummyWindow);
        manager.focus(child);
        manager.close(child);
        manager.exit();

        assert_eq!(wakes.get(), 5);
        let commands = manager.drain_commands();
        assert_eq!(commands.len(), 5);
        assert!(matches!(
            &commands[0],
            MultiWindowCommand::Open { id, parent: None, .. } if *id == root
        ));
        assert!(matches!(
            &commands[1],
            MultiWindowCommand::Open { id, parent: Some(parent), .. }
                if *id == child && *parent == root
        ));
        assert!(matches!(commands[2], MultiWindowCommand::Focus(id) if id == child));
        assert!(matches!(commands[3], MultiWindowCommand::Close(id) if id == child));
        assert!(matches!(commands[4], MultiWindowCommand::Exit));
        assert!(manager.drain_commands().is_empty());
    }

    #[test]
    fn window_icon_validates_dimensions_and_byte_length() {
        use super::WindowIcon;

        assert!(WindowIcon::from_rgba(vec![0; 16], 2, 2).is_some());
        assert!(WindowIcon::from_rgba(vec![0; 15], 2, 2).is_none());
        assert!(WindowIcon::from_rgba(vec![], 0, 2).is_none());
    }

    #[test]
    fn window_manager_queues_post_creation_window_controls() {
        use super::{MultiWindowCommand, UserAttentionLevel, WindowIcon, WindowManager};

        let manager = WindowManager::noop();
        let id = manager.next_id();
        let min_size = Size::new(320.0, 240.0);
        let icon = WindowIcon::from_rgba(vec![255; 4], 1, 1).expect("valid icon");

        manager.set_title(id, "Renamed");
        manager.set_min_size(id, Some(min_size));
        manager.set_resizable(id, false);
        manager.set_icon(id, Some(icon.clone()));
        manager.request_user_attention(id, Some(UserAttentionLevel::Critical));

        let commands = manager.drain_commands();
        assert_eq!(commands.len(), 5);
        assert!(
            matches!(&commands[0], MultiWindowCommand::SetTitle(w, t) if *w == id && t == "Renamed")
        );
        assert!(
            matches!(&commands[1], MultiWindowCommand::SetMinSize(w, Some(s)) if *w == id && *s == min_size)
        );
        assert!(matches!(&commands[2], MultiWindowCommand::SetResizable(w, false) if *w == id));
        assert!(
            matches!(&commands[3], MultiWindowCommand::SetIcon(w, Some(i)) if *w == id && *i == icon)
        );
        assert!(matches!(
            &commands[4],
            MultiWindowCommand::RequestUserAttention(w, Some(UserAttentionLevel::Critical)) if *w == id
        ));
    }
}
