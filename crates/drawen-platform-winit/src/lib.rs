//! Cross-platform `winit` adapter for [`drawen_platform::WindowApplication`].
//!
//! `winit` uses Win32 on Windows and X11 or Wayland on Linux. The adapter keeps
//! Drawen's coordinate system logical and renders display lists directly to
//! the native surface with the `wgpu` executor by default, or with the
//! experimental Vulkan-only `ember` executor when [`run_with`] selects
//! [`GpuBackend::Ember`].

use std::{
    collections::HashMap,
    error::Error,
    fmt,
    sync::Arc,
    time::{Duration, Instant},
};

#[cfg(feature = "notifications")]
use drawen_core::NotificationEvent;
#[cfg(feature = "system-scheme")]
use drawen_core::SystemColorScheme;
use drawen_core::{
    Clipboard, CursorIcon, GesturePhase, InputEvent, Key, KeyCode, KeyEvent, Modifiers, NamedKey,
    PinchEvent, Point, PointerButton, PointerButtons, PointerEvent, PointerId, PointerType, Rect,
    RotationEvent, Size, TextPreedit, WheelDelta, WheelEvent,
};
use drawen_platform::{
    BACKGROUND_FRAME_INTERVAL, MultiWindowCommand, UserAttentionLevel, WindowAction,
    WindowApplication, WindowEvent, WindowIcon, WindowId as DrawenWindowId, WindowManager,
    WindowOptions, WindowPresentation, WindowResizeDirection, WindowWaker,
};
use drawen_render::{DisplayList, FrameDamage};
#[cfg(feature = "gpu-vulkan")]
use drawen_vulkan::WindowRenderer;
#[cfg(feature = "gpu")]
use drawen_wgpu::GpuRenderer;
use winit::{
    application::ApplicationHandler,
    dpi::{LogicalPosition, LogicalSize, PhysicalSize},
    event::{
        ElementState, Force, Ime, MouseButton, MouseScrollDelta, StartCause, TouchPhase,
        WindowEvent as WinitWindowEvent,
    },
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    keyboard::{Key as WinitKey, NamedKey as WinitNamedKey, PhysicalKey},
    window::{CursorIcon as WinitCursorIcon, Fullscreen, ResizeDirection, Window, WindowId},
};

#[cfg(not(any(feature = "gpu", feature = "gpu-vulkan")))]
compile_error!("drawen-platform-winit requires the `gpu` or `gpu-vulkan` feature");

#[cfg(feature = "file-dialog")]
mod file_dialog;
#[cfg(feature = "file-dialog")]
pub use file_dialog::NativeFileDialog;

#[cfg(feature = "notifications")]
mod notifier;
#[cfg(feature = "notifications")]
pub use notifier::NativeNotifier;

mod motion;
#[cfg(feature = "system-scheme")]
mod scheme;

/// Which GPU executor renders the window's display lists.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub enum GpuBackend {
    /// The mature `wgpu` executor. The default when the `gpu` feature is on.
    #[cfg(feature = "gpu")]
    #[cfg_attr(feature = "gpu", default)]
    Wgpu,
    /// The experimental Vulkan-only `ember` executor (`gpu-vulkan` feature).
    /// The default in ember-only builds without `gpu`.
    #[cfg(feature = "gpu-vulkan")]
    #[cfg_attr(not(feature = "gpu"), default)]
    Ember,
}

/// High-level category of a [`RunError`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum RunErrorKind {
    /// Creating or running the native event loop failed.
    EventLoop,
    /// Creating the native window failed.
    Window,
    /// Initializing, resizing, or presenting the GPU surface failed.
    Gpu,
    /// Executing a display list on the GPU renderer failed.
    Render,
    /// A requested logical size or scale factor could not be represented.
    InvalidSize,
}

/// Why [`run`] could not start or continue a native event loop.
///
/// Underlying platform and renderer errors (`winit`, `wgpu`, `ember`) are
/// hidden behind `dyn Error + Send + Sync` so upgrading those backends is not a
/// breaking API change. Inspect [`Self::kind`] for coarse classification and
/// [`Error::source`] for the underlying error chain.
#[derive(Debug)]
pub struct RunError {
    kind: RunErrorKind,
    source: Option<Box<dyn Error + Send + Sync + 'static>>,
}

impl RunError {
    /// Returns the high-level category of this error.
    #[must_use]
    pub const fn kind(&self) -> RunErrorKind {
        self.kind
    }

    fn event_loop(error: impl Error + Send + Sync + 'static) -> Self {
        Self {
            kind: RunErrorKind::EventLoop,
            source: Some(Box::new(error)),
        }
    }

    #[cfg(any(feature = "gpu", feature = "gpu-vulkan"))]
    fn gpu(error: impl Error + Send + Sync + 'static) -> Self {
        Self {
            kind: RunErrorKind::Gpu,
            source: Some(Box::new(error)),
        }
    }

    #[cfg(any(feature = "gpu", feature = "gpu-vulkan"))]
    fn render(error: impl Error + Send + Sync + 'static) -> Self {
        Self {
            kind: RunErrorKind::Render,
            source: Some(Box::new(error)),
        }
    }

    const fn invalid_size() -> Self {
        Self {
            kind: RunErrorKind::InvalidSize,
            source: None,
        }
    }
}

impl fmt::Display for RunError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let prefix = match self.kind {
            RunErrorKind::EventLoop => "native event loop failed",
            RunErrorKind::Window => "could not create native window",
            RunErrorKind::Gpu => "GPU renderer failed",
            RunErrorKind::Render => "display list failed",
            RunErrorKind::InvalidSize => "native window reported an invalid logical size",
        };
        match &self.source {
            Some(source) => write!(formatter, "{prefix}: {source}"),
            None => formatter.write_str(prefix),
        }
    }
}

impl Error for RunError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.source
            .as_deref()
            .map(|error| error as &(dyn Error + 'static))
    }
}

/// A clipboard backed by the operating system clipboard.
///
/// [`run`] delivers one to the application through
/// `WindowApplication::attach_clipboard`; applications forward it to
/// `drawen_ui::UiRuntime::set_clipboard` to give editable widgets real
/// cut, copy, and paste behavior. Construction succeeds even when the platform
/// clipboard is unavailable; reads then return `None` and writes are ignored.
pub struct ArboardClipboard {
    clipboard: Option<arboard::Clipboard>,
}

impl ArboardClipboard {
    /// Connects to the operating system clipboard.
    #[must_use]
    pub fn new() -> Self {
        Self {
            clipboard: arboard::Clipboard::new().ok(),
        }
    }

    /// Returns whether the operating system clipboard is available.
    #[must_use]
    pub const fn is_available(&self) -> bool {
        self.clipboard.is_some()
    }
}

impl Default for ArboardClipboard {
    fn default() -> Self {
        Self::new()
    }
}

impl Clipboard for ArboardClipboard {
    fn read_text(&mut self) -> Option<String> {
        self.clipboard.as_mut()?.get_text().ok()
    }

    fn write_text(&mut self, text: &str) {
        if let Some(clipboard) = self.clipboard.as_mut() {
            let _ = clipboard.set_text(text.to_owned());
        }
    }

    fn read_image(&mut self) -> Option<drawen_core::ClipboardImage> {
        let image = self.clipboard.as_mut()?.get_image().ok()?;
        let width = u32::try_from(image.width).ok()?;
        let height = u32::try_from(image.height).ok()?;
        drawen_core::ClipboardImage::from_rgba(image.bytes.into_owned(), width, height)
    }

    fn write_image(&mut self, image: &drawen_core::ClipboardImage) {
        if let Some(clipboard) = self.clipboard.as_mut() {
            let _ = clipboard.set_image(arboard::ImageData {
                width: image.width as usize,
                height: image.height as usize,
                bytes: std::borrow::Cow::Borrowed(&image.rgba),
            });
        }
    }
}

/// Runs `application` in a native event loop.
///
/// The returned function is portable across Windows and Linux environments with
/// an available Win32, X11, or Wayland display server.
///
/// # Errors
///
/// Returns an error when the event loop cannot be created. Later platform and
/// presentation failures close the event loop because `winit` callbacks cannot
/// return errors directly.
pub fn run(application: impl WindowApplication + 'static) -> Result<(), RunError> {
    run_with(application, GpuBackend::default())
}

/// Runs `application` in a native event loop with an explicit GPU backend.
///
/// [`GpuBackend::Ember`] selects the experimental Vulkan-only executor; it is
/// available when the adapter is built with the `gpu-vulkan` feature.
///
/// # Errors
///
/// Returns an error when the event loop cannot be created. Later platform and
/// presentation failures close the event loop because `winit` callbacks cannot
/// return errors directly.
pub fn run_with(
    application: impl WindowApplication + 'static,
    backend: GpuBackend,
) -> Result<(), RunError> {
    run_multi_with(vec![Box::new(application)], backend)
}

/// Runs multiple windows in a single native event loop with the default GPU backend.
///
/// Any window can open additional top-level or child windows through the
/// [`WindowManager`] delivered via
/// [`WindowApplication::attach_window_manager`]. Closing a window removes it
/// from the loop; the loop exits when the last window closes.
///
/// # Errors
///
/// Returns an error when the event loop cannot be created.
pub fn run_multi(applications: Vec<Box<dyn WindowApplication>>) -> Result<(), RunError> {
    run_multi_with(applications, GpuBackend::default())
}

/// Runs multiple windows in a single native event loop with an explicit GPU backend.
///
/// # Errors
///
/// Returns an error when the event loop cannot be created.
pub fn run_multi_with(
    applications: Vec<Box<dyn WindowApplication>>,
    backend: GpuBackend,
) -> Result<(), RunError> {
    let event_loop = EventLoop::<UserEvent>::with_user_event()
        .build()
        .map_err(RunError::event_loop)?;
    let proxy = event_loop.create_proxy();
    let window_manager = WindowManager::new({
        let proxy = proxy.clone();
        move || {
            let _ = proxy.send_event(UserEvent::WindowManager);
        }
    });
    for application in applications {
        let _ = window_manager.open_boxed(None, application);
    }
    // Read the desktop scheme once, synchronously, so the adapter can deliver
    // it before the first layout; the watcher thread only pushes changes.
    #[cfg(feature = "system-scheme")]
    let color_scheme = scheme::current();
    #[cfg(feature = "system-scheme")]
    {
        let proxy = proxy.clone();
        scheme::watch(color_scheme, move |scheme| {
            let _ = proxy.send_event(UserEvent::ColorScheme(Box::new(scheme)));
        });
    }
    let mut adapter = Adapter::new(proxy, window_manager, backend);
    #[cfg(feature = "system-scheme")]
    {
        adapter.color_scheme = color_scheme;
    }
    event_loop
        .run_app(&mut adapter)
        .map_err(RunError::event_loop)
}

/// A custom event delivered through the native event loop.
#[derive(Debug)]
enum UserEvent {
    /// An accessibility request from the platform adapter.
    Accessibility(accesskit_winit::Event),
    /// A worker asked the UI thread to drain delivered values for a window.
    Wake(DrawenWindowId),
    /// A window queued open/close/focus/exit commands on the [`WindowManager`].
    WindowManager,
    /// A shown system notification resolved on its worker thread.
    #[cfg(feature = "notifications")]
    Notification(DrawenWindowId, NotificationEvent),
    /// The desktop color scheme changed on the portal watcher thread.
    #[cfg(feature = "system-scheme")]
    ColorScheme(Box<SystemColorScheme>),
}

impl From<accesskit_winit::Event> for UserEvent {
    fn from(event: accesskit_winit::Event) -> Self {
        Self::Accessibility(event)
    }
}

/// The normalized outcome of one rendered frame, shared by both executors.
enum RenderStatus {
    /// The frame was shown.
    Presented,
    /// Nothing was shown (zero-sized or throttled surface); no action needed.
    Skipped,
    /// The surface no longer matches the window; resize and retry.
    Reconfigure,
}

/// The active GPU executor behind one native window.
// Exactly one variant is live per window; boxing the smaller one would add a
// heap allocation per frame path for no benefit.
#[allow(clippy::large_enum_variant)]
enum Renderer {
    #[cfg(feature = "gpu")]
    Wgpu(GpuRenderer),
    #[cfg(feature = "gpu-vulkan")]
    Ember(WindowRenderer),
}

impl Renderer {
    fn new(
        backend: GpuBackend,
        window: &Arc<Window>,
        width: u32,
        height: u32,
        transparent: bool,
    ) -> Result<Self, RunError> {
        match backend {
            #[cfg(feature = "gpu")]
            GpuBackend::Wgpu => Ok(Self::Wgpu(
                GpuRenderer::new_with_transparency(Arc::clone(window), width, height, transparent)
                    .map_err(RunError::gpu)?,
            )),
            #[cfg(feature = "gpu-vulkan")]
            GpuBackend::Ember => Ok(Self::Ember(
                WindowRenderer::new_with_transparency(
                    window.as_ref(),
                    window.as_ref(),
                    width,
                    height,
                    transparent,
                )
                .map_err(RunError::gpu)?,
            )),
        }
    }

    fn set_clear_color(&mut self, color: drawen_core::Color) {
        match self {
            #[cfg(feature = "gpu")]
            Self::Wgpu(renderer) => renderer.set_clear_color(color),
            #[cfg(feature = "gpu-vulkan")]
            Self::Ember(renderer) => renderer.set_clear_color(color),
        }
    }

    // The Result exists for the wgpu path; ember resizes infallibly.
    #[cfg_attr(not(feature = "gpu"), allow(clippy::unnecessary_wraps))]
    fn resize(&mut self, width: u32, height: u32) -> Result<(), RunError> {
        match self {
            #[cfg(feature = "gpu")]
            Self::Wgpu(renderer) => renderer.resize(width, height).map_err(RunError::gpu),
            #[cfg(feature = "gpu-vulkan")]
            Self::Ember(renderer) => {
                renderer.resize(width, height);
                Ok(())
            }
        }
    }

    fn render_with_damage(
        &mut self,
        display_list: &DisplayList,
        scale_factor: f32,
        damage: FrameDamage,
    ) -> Result<RenderStatus, RunError> {
        match self {
            #[cfg(feature = "gpu")]
            Self::Wgpu(renderer) => renderer
                .render_with_damage(display_list, scale_factor, damage)
                .map(|status| match status {
                    drawen_wgpu::RenderStatus::Presented => RenderStatus::Presented,
                    drawen_wgpu::RenderStatus::Skipped => RenderStatus::Skipped,
                    drawen_wgpu::RenderStatus::Suboptimal
                    | drawen_wgpu::RenderStatus::Reconfigure => RenderStatus::Reconfigure,
                })
                .map_err(RunError::render),
            #[cfg(feature = "gpu-vulkan")]
            Self::Ember(renderer) => renderer
                .render_with_damage(display_list, scale_factor, damage)
                .map(|status| match status {
                    drawen_vulkan::PresentStatus::Presented => RenderStatus::Presented,
                    drawen_vulkan::PresentStatus::Skipped => RenderStatus::Skipped,
                    drawen_vulkan::PresentStatus::Suboptimal
                    | drawen_vulkan::PresentStatus::OutOfDate => RenderStatus::Reconfigure,
                })
                .map_err(RunError::render),
        }
    }
}

#[allow(clippy::struct_excessive_bools)]
struct ManagedWindow {
    id: DrawenWindowId,
    application: Box<dyn WindowApplication>,
    options: WindowOptions,
    backend: GpuBackend,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    accessibility: Option<accesskit_winit::Adapter>,
    /// Whether an assistive technology has requested the tree and not yet
    /// deactivated. Semantic snapshots are built only while this is true.
    accessibility_active: bool,
    event_loop_proxy: EventLoopProxy<UserEvent>,
    logical_size: Option<Size>,
    needs_render: bool,
    close_requested: bool,
    pointer_locked: bool,
    state: WindowState,
    presentation: WindowPresentation,
    cursor: Point,
    buttons: PointerButtons,
    modifiers: Modifiers,
    click_tracker: ClickTracker,
    animation_deadline: Option<Instant>,
    last_tick: Instant,
    ime_cursor_area: Option<Rect>,
    /// The last delivered OS reduced-motion preference.
    reduced_motion: bool,
    /// The last delivered desktop color scheme.
    #[cfg(feature = "system-scheme")]
    color_scheme: SystemColorScheme,
}

/// The normalized presentation state of the native window.
///
/// Winit reports these states through a mix of dedicated events and query
/// methods that are not available on every platform, so the adapter tracks the
/// last announced value and only dispatches a [`WindowEvent`] when it changes.
// These are independent native flags, not a state machine: a window can be
// maximized, fullscreen, occluded, and hidden in many combinations.
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Copy, Debug)]
struct WindowState {
    maximized: bool,
    fullscreen: bool,
    visible: bool,
    focused: bool,
    minimized: bool,
    occluded: bool,
}

impl WindowState {
    fn new(maximized: bool, fullscreen: bool) -> Self {
        Self {
            maximized,
            fullscreen,
            visible: true,
            focused: true,
            minimized: false,
            occluded: false,
        }
    }
}

impl ManagedWindow {
    #[allow(clippy::large_types_passed_by_value)]
    fn new(
        id: DrawenWindowId,
        application: Box<dyn WindowApplication>,
        event_loop_proxy: EventLoopProxy<UserEvent>,
        backend: GpuBackend,
        reduced_motion: bool,
        #[cfg(feature = "system-scheme")] color_scheme: SystemColorScheme,
    ) -> Self {
        let options = application.window_options();
        let state = WindowState::new(options.maximized, options.fullscreen);
        Self {
            id,
            application,
            options,
            backend,
            window: None,
            renderer: None,
            accessibility: None,
            accessibility_active: false,
            event_loop_proxy,
            logical_size: None,
            needs_render: false,
            close_requested: false,
            pointer_locked: false,
            state,
            presentation: WindowPresentation::VISIBLE,
            cursor: Point::ZERO,
            buttons: PointerButtons::NONE,
            modifiers: Modifiers::NONE,
            click_tracker: ClickTracker::default(),
            animation_deadline: None,
            last_tick: Instant::now(),
            ime_cursor_area: None,
            reduced_motion,
            #[cfg(feature = "system-scheme")]
            color_scheme,
        }
    }

    fn request_redraw(&self) {
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn request_render(&mut self) {
        self.needs_render = true;
        self.request_redraw();
    }

    fn current_presentation(&self) -> WindowPresentation {
        WindowPresentation::new(
            self.state.visible,
            self.state.focused,
            self.state.minimized,
            self.state.occluded,
        )
    }

    fn frame_delay(&self, requested: Duration) -> Duration {
        throttle_frame_delay(
            self.current_presentation(),
            self.application.inactive_frame_interval(),
            requested,
        )
    }

    fn background_tick(&mut self) {
        let now = Instant::now();
        let delta = now.saturating_duration_since(self.last_tick);
        self.last_tick = now;
        if self.application.tick(delta) {
            self.needs_render = true;
        }
    }

    fn apply_hidden_action(&mut self, action: WindowAction) -> bool {
        match action {
            WindowAction::Exit => {
                self.close_requested = true;
                return true;
            }
            WindowAction::RequestRedraw => self.needs_render = true,
            WindowAction::None => {}
            action => self.apply_action(action),
        }
        false
    }

    fn hidden_redraw(&mut self) {
        let primary = self.application.window_event(WindowEvent::RedrawRequested);
        if self.apply_hidden_action(primary) {
            return;
        }
        for action in self.application.take_pending_actions() {
            if self.apply_hidden_action(action) {
                return;
            }
        }
        self.background_tick();
        self.update_animation_deadline();
    }

    fn sync_presentation(&mut self) {
        let observed = self.current_presentation();
        if observed == self.presentation {
            return;
        }
        let was_presented = self.presentation.is_presented();
        self.presentation = observed;
        if observed.is_presented() && !was_presented {
            self.needs_render = true;
            self.request_redraw();
        }
        let action = self.application.presentation_changed(observed);
        if observed.is_presented() || action != WindowAction::RequestRedraw {
            self.apply_action(action);
        } else {
            self.needs_render = true;
        }
        for pending in self.application.take_pending_actions() {
            if observed.is_presented() || pending != WindowAction::RequestRedraw {
                self.apply_action(pending);
            } else {
                self.needs_render = true;
            }
        }
        self.update_animation_deadline();
    }

    fn update_animation_deadline(&mut self) {
        if self.window.is_none() {
            return;
        }
        let Some(delay) = self.application.next_frame_in() else {
            self.animation_deadline = None;
            return;
        };
        let delay = self.frame_delay(delay);
        self.animation_deadline = Some(Instant::now() + delay);
    }

    fn apply_action(&mut self, action: WindowAction) {
        match action {
            WindowAction::None => {}
            WindowAction::RequestRedraw => self.request_render(),
            WindowAction::Exit => self.close_requested = true,
            WindowAction::Minimize => {
                if let Some(window) = &self.window {
                    window.set_minimized(true);
                }
            }
            WindowAction::ToggleMaximize => {
                if let Some(window) = &self.window {
                    window.set_maximized(!window.is_maximized());
                }
            }
            WindowAction::ToggleFullscreen => {
                if let Some(window) = &self.window {
                    self.state.fullscreen = window.fullscreen().is_none();
                    window.set_fullscreen(
                        self.state
                            .fullscreen
                            .then_some(Fullscreen::Borderless(None)),
                    );
                }
            }
            WindowAction::StartDrag => {
                if let Some(window) = &self.window {
                    let _ = window.drag_window();
                }
            }
            WindowAction::StartResize(direction) => {
                if let Some(window) = &self.window {
                    let _ = window.drag_resize_window(resize_direction(direction));
                }
            }
            WindowAction::SetCursor(cursor) => {
                if let Some(window) = &self.window {
                    window.set_cursor(cursor_icon(cursor));
                }
            }
            WindowAction::SetPointerLock(locked) => {
                self.set_pointer_lock(locked);
            }
            WindowAction::Focus => {
                if let Some(window) = &self.window {
                    window.set_minimized(false);
                    window.focus_window();
                }
            }
            WindowAction::SetResizable(resizable) => {
                if let Some(window) = &self.window {
                    window.set_resizable(resizable);
                }
            }
            WindowAction::RequestUserAttention(level) => {
                if let Some(window) = &self.window {
                    window.request_user_attention(user_attention_type(level));
                }
            }
            _ => {}
        }
    }

    fn set_pointer_lock(&mut self, locked: bool) {
        self.pointer_locked = locked;
        let Some(window) = &self.window else {
            return;
        };
        if locked {
            if window
                .set_cursor_grab(winit::window::CursorGrabMode::Locked)
                .is_err()
            {
                let _ = window.set_cursor_grab(winit::window::CursorGrabMode::Confined);
            }
            window.set_cursor_visible(false);
        } else {
            let _ = window.set_cursor_grab(winit::window::CursorGrabMode::None);
            window.set_cursor_visible(true);
        }
    }

    fn drain_pending_actions(&mut self) {
        for action in self.application.take_pending_actions() {
            self.apply_action(action);
        }
    }

    fn sync_window_state(&mut self) {
        let Some(window) = &self.window else {
            return;
        };
        // `is_visible` and `is_minimized` return `None` on platforms that do
        // not expose the query; keep the previously announced value then.
        let observed = WindowState {
            maximized: window.is_maximized(),
            fullscreen: window.fullscreen().is_some(),
            visible: window.is_visible().unwrap_or(self.state.visible),
            focused: window.has_focus(),
            minimized: window.is_minimized().unwrap_or(self.state.minimized),
            occluded: self.state.occluded,
        };
        let previous = std::mem::replace(&mut self.state, observed);
        if observed.maximized != previous.maximized {
            self.dispatch(WindowEvent::Maximized(observed.maximized));
        }
        if observed.fullscreen != previous.fullscreen {
            self.dispatch(WindowEvent::Fullscreen(observed.fullscreen));
        }
        if observed.minimized != previous.minimized {
            self.dispatch(WindowEvent::Minimized(observed.minimized));
        }
        if observed.visible != previous.visible {
            self.dispatch(WindowEvent::Visible(observed.visible));
        }
        if !observed.focused && previous.focused && self.pointer_locked {
            self.set_pointer_lock(false);
        }
        if observed.focused && !previous.focused {
            // The user may have toggled the OS animation preference while the
            // window was sidelined; focus regain is the event-driven moment to
            // re-read it without polling.
            self.sync_motion_preference();
            // The desktop theme may have changed too: portal signals cover
            // most switches, and this re-read catches palette file changes
            // that arrive without one.
            #[cfg(feature = "system-scheme")]
            self.sync_color_scheme();
        }
    }

    fn sync_motion_preference(&mut self) {
        let observed = motion::reduced_motion();
        if observed == self.reduced_motion {
            return;
        }
        self.reduced_motion = observed;
        let action = self.application.motion_preference_changed(observed);
        self.apply_action(action);
        self.drain_pending_actions();
        self.update_animation_deadline();
    }

    #[cfg(feature = "system-scheme")]
    fn sync_color_scheme(&mut self) {
        let observed = scheme::current();
        if observed == self.color_scheme {
            return;
        }
        self.color_scheme = observed;
        let action = self.application.color_scheme_changed(observed);
        self.apply_action(action);
        self.drain_pending_actions();
        self.update_animation_deadline();
    }

    fn create_surface(
        &mut self,
        physical_size: PhysicalSize<u32>,
        scale_factor: f64,
    ) -> Result<(), RunError> {
        let logical_size = logical_size(physical_size, scale_factor)?;
        let window = Arc::clone(
            self.window
                .as_ref()
                .expect("window exists before surface creation"),
        );
        self.renderer = Some(Renderer::new(
            self.backend,
            &window,
            physical_size.width,
            physical_size.height,
            self.options.transparent,
        )?);
        self.logical_size = Some(logical_size);
        Ok(())
    }

    fn resize_surface(
        &mut self,
        physical_size: PhysicalSize<u32>,
        scale_factor: f64,
    ) -> Result<(), RunError> {
        if physical_size.width == 0 || physical_size.height == 0 {
            return Ok(());
        }
        let logical_size = logical_size(physical_size, scale_factor)?;
        let renderer = self
            .renderer
            .as_mut()
            .expect("surface exists after window creation");
        renderer.resize(physical_size.width, physical_size.height)?;
        self.logical_size = Some(logical_size);
        Ok(())
    }

    fn handle_resize(&mut self, physical_size: PhysicalSize<u32>, scale_factor: f64) {
        if self.resize_surface(physical_size, scale_factor).is_ok() {
            if let Some(size) = self.logical_size {
                self.dispatch(WindowEvent::Resized(size));
            }
            self.sync_window_state();
        } else {
            self.close_requested = true;
        }
    }

    fn dispatch(&mut self, event: WindowEvent) {
        let refresh_accessibility = should_refresh_accessibility(&event);
        let action = self.application.window_event(event);
        self.apply_action(action);
        self.drain_pending_actions();
        if refresh_accessibility {
            self.refresh_accessibility();
        }
        self.update_animation_deadline();
    }

    fn refresh_accessibility(&mut self) {
        // Building the semantic tree walks the whole widget tree, so do it
        // only while an assistive technology is actually listening instead of
        // on every input event.
        if !self.accessibility_active {
            return;
        }
        let Some(tree) = self.application.accessibility_tree() else {
            return;
        };
        if let Some(adapter) = self.accessibility.as_mut() {
            adapter.update_if_active(|| tree);
        }
    }

    fn handle_accessibility_event(&mut self, event: accesskit_winit::Event) {
        match event.window_event {
            accesskit_winit::WindowEvent::InitialTreeRequested => {
                self.accessibility_active = true;
                self.refresh_accessibility();
            }
            accesskit_winit::WindowEvent::ActionRequested(request) => {
                if self.application.accessibility_action(&request) {
                    self.refresh_accessibility();
                    self.request_render();
                }
            }
            accesskit_winit::WindowEvent::AccessibilityDeactivated => {
                self.accessibility_active = false;
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    fn handle_input_event(&mut self, event: WinitWindowEvent, scale_factor: f64) -> bool {
        let input = match event {
            WinitWindowEvent::CursorMoved { position, .. } => {
                self.cursor = to_logical_point(position, scale_factor);
                pointer_input(self.cursor, None, &self.buttons, self.modifiers, false, 0)
            }
            WinitWindowEvent::CursorLeft { .. } => InputEvent::PointerLeave(PointerEvent {
                pointer_id: PointerId(0),
                position: self.cursor,
                button: None,
                buttons: self.buttons.clone(),
                modifiers: self.modifiers,
                pointer_type: PointerType::Mouse,
                pressure: 0.0,
                click_count: 0,
            }),
            WinitWindowEvent::MouseInput { state, button, .. } => {
                let button = pointer_button(button);
                update_pointer_buttons(&mut self.buttons, button, state);
                let pressed = state == ElementState::Pressed;
                let click_count = if pressed {
                    self.click_tracker
                        .record_press(Instant::now(), self.cursor, button)
                } else {
                    self.click_tracker.count_for(button)
                };
                pointer_input(
                    self.cursor,
                    Some(button),
                    &self.buttons,
                    self.modifiers,
                    pressed,
                    click_count,
                )
            }
            WinitWindowEvent::Touch(touch) => {
                let position = to_logical_point(touch.location, scale_factor);
                let pressure = touch_pressure(touch.force);
                let pointer_id = PointerId(touch.id);
                let buttons = if matches!(touch.phase, TouchPhase::Started | TouchPhase::Moved) {
                    PointerButtons::PRIMARY
                } else {
                    PointerButtons::NONE
                };
                let click_count = match touch.phase {
                    TouchPhase::Started => self.click_tracker.record_press(
                        Instant::now(),
                        position,
                        PointerButton::Primary,
                    ),
                    TouchPhase::Ended => self.click_tracker.count_for(PointerButton::Primary),
                    TouchPhase::Moved | TouchPhase::Cancelled => 0,
                };
                let event = PointerEvent {
                    pointer_id,
                    position,
                    button: match touch.phase {
                        TouchPhase::Started | TouchPhase::Ended => Some(PointerButton::Primary),
                        TouchPhase::Moved | TouchPhase::Cancelled => None,
                    },
                    buttons,
                    modifiers: self.modifiers,
                    pointer_type: PointerType::Touch,
                    pressure,
                    click_count,
                };
                match touch.phase {
                    TouchPhase::Started => InputEvent::PointerDown(event),
                    TouchPhase::Moved => InputEvent::PointerMove(event),
                    TouchPhase::Ended => InputEvent::PointerUp(event),
                    TouchPhase::Cancelled => InputEvent::PointerCancel(event),
                }
            }
            WinitWindowEvent::MouseWheel { delta, .. } => {
                let delta = match delta {
                    MouseScrollDelta::LineDelta(x, y) => WheelDelta::Lines(Point::new(x, y)),
                    MouseScrollDelta::PixelDelta(position) => {
                        WheelDelta::Pixels(to_logical_point(position, scale_factor))
                    }
                };
                InputEvent::Wheel(WheelEvent {
                    position: self.cursor,
                    delta,
                    modifiers: self.modifiers,
                })
            }
            WinitWindowEvent::PinchGesture { delta, phase, .. } => {
                #[allow(clippy::cast_possible_truncation)]
                let delta = delta as f32;
                InputEvent::Pinch(PinchEvent {
                    position: self.cursor,
                    delta,
                    phase: gesture_phase(phase),
                    modifiers: self.modifiers,
                })
            }
            WinitWindowEvent::RotationGesture { delta, phase, .. } => {
                InputEvent::Rotation(RotationEvent {
                    position: self.cursor,
                    delta,
                    phase: gesture_phase(phase),
                    modifiers: self.modifiers,
                })
            }
            WinitWindowEvent::ModifiersChanged(modifiers) => {
                self.modifiers = modifiers_from_winit(modifiers.state());
                InputEvent::ModifiersChanged(self.modifiers)
            }
            WinitWindowEvent::Focused(focused) => {
                if !focused {
                    self.buttons = PointerButtons::NONE;
                    self.modifiers = Modifiers::NONE;
                    self.click_tracker.reset();
                }
                InputEvent::WindowFocusChanged(focused)
            }
            WinitWindowEvent::KeyboardInput { event, .. } => {
                if event.state == ElementState::Pressed {
                    let key = key_event(&event, self.modifiers);
                    self.dispatch(WindowEvent::Input(InputEvent::KeyDown(key)));
                    if let Some(text) = text_input(event.text.as_deref(), self.modifiers) {
                        self.dispatch(WindowEvent::Input(InputEvent::TextInput(text)));
                    }
                    return true;
                }
                InputEvent::KeyUp(key_event(&event, self.modifiers))
            }
            WinitWindowEvent::Ime(ime) => match ime_input(ime) {
                Some(input) => input,
                None => return false,
            },
            _ => return false,
        };
        self.dispatch(WindowEvent::Input(input));
        true
    }

    fn handle_redraw(&mut self, scale_factor: f64) {
        if self.logical_size.is_none() {
            return;
        }
        if !self.current_presentation().is_presented() {
            self.hidden_redraw();
            return;
        }
        self.dispatch(WindowEvent::RedrawRequested);
        self.needs_render = false;
        match self.render_display_list() {
            Ok(RenderStatus::Presented | RenderStatus::Skipped) => {}
            Ok(RenderStatus::Reconfigure) => {
                let physical_size = self.window.as_ref().expect("window exists").inner_size();
                if self.resize_surface(physical_size, scale_factor).is_ok() {
                    self.request_render();
                } else {
                    self.close_requested = true;
                }
            }
            Err(_) => self.close_requested = true,
        }
        self.last_tick = Instant::now();
        self.update_animation_deadline();
    }

    fn render_display_list(&mut self) -> Result<RenderStatus, RunError> {
        let window = Arc::clone(self.window.as_ref().expect("window exists while rendering"));
        let scale_factor = to_scale_factor(window.scale_factor())?;
        let display_list = self.application.redraw();
        let damage = self.application.frame_damage();
        let clear_color = self.application.clear_color();
        self.sync_ime_cursor_area(&window, scale_factor);
        let renderer = self
            .renderer
            .as_mut()
            .expect("surface exists while rendering");
        renderer.set_clear_color(clear_color);
        renderer.render_with_damage(&display_list, scale_factor, damage)
    }

    /// Positions the IME candidate window at the focused caret, if reported.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn sync_ime_cursor_area(&mut self, window: &Window, scale_factor: f32) {
        let area = self.application.ime_cursor_area();
        if area == self.ime_cursor_area {
            return;
        }
        self.ime_cursor_area = area;
        let Some(area) = area else {
            return;
        };
        let position = winit::dpi::PhysicalPosition::new(
            (area.origin.x * scale_factor).round() as i32,
            (area.origin.y * scale_factor).round() as i32,
        );
        let size = PhysicalSize::new(
            ((area.size.width() * scale_factor).round() as u32).max(1),
            ((area.size.height() * scale_factor).round() as u32).max(1),
        );
        window.set_ime_cursor_area(position, size);
    }

    fn open(&mut self, event_loop: &ActiveEventLoop) -> Option<WindowId> {
        let mut attributes = Window::default_attributes()
            .with_title(&self.options.title)
            .with_inner_size(LogicalSize::new(
                f64::from(self.options.size.width()),
                f64::from(self.options.size.height()),
            ))
            .with_decorations(self.options.decorations)
            .with_resizable(self.options.resizable)
            .with_maximized(self.options.maximized)
            .with_transparent(self.options.transparent)
            .with_blur(self.options.backdrop != drawen_platform::WindowBackdrop::None)
            .with_visible(false)
            .with_fullscreen(
                self.options
                    .fullscreen
                    .then_some(Fullscreen::Borderless(None)),
            );
        if let Some(minimum) = self.options.min_size {
            attributes = attributes.with_min_inner_size(LogicalSize::new(
                f64::from(minimum.width()),
                f64::from(minimum.height()),
            ));
        }
        #[cfg(target_os = "windows")]
        {
            use winit::platform::windows::{BackdropType, WindowAttributesExtWindows};

            if !self.options.decorations {
                attributes = attributes.with_undecorated_shadow(true);
            }
            let system_backdrop = match self.options.backdrop {
                drawen_platform::WindowBackdrop::None => None,
                drawen_platform::WindowBackdrop::Blur
                | drawen_platform::WindowBackdrop::Acrylic => Some(BackdropType::TransientWindow),
                drawen_platform::WindowBackdrop::Mica => Some(BackdropType::MainWindow),
                drawen_platform::WindowBackdrop::TabbedMica => Some(BackdropType::TabbedWindow),
            };
            if let Some(backdrop) = system_backdrop {
                attributes = attributes.with_system_backdrop(backdrop);
            }
        }
        let Ok(window) = event_loop.create_window(attributes) else {
            return None;
        };
        let winit_id = window.id();
        self.window = Some(Arc::new(window));
        let window = self.window.as_ref().expect("window was stored");
        {
            let proxy = self.event_loop_proxy.clone();
            self.accessibility = Some(accesskit_winit::Adapter::with_event_loop_proxy(
                event_loop, window, proxy,
            ));
        }
        // winit keeps IME disabled by default; without this, composition
        // (CJK, dead-key preedit) never reaches `InputEvent::TextPreedit` and
        // editable widgets only see plain `TextInput`.
        window.set_ime_allowed(true);
        window.set_visible(true);
        self.state.maximized = window.is_maximized();
        self.state.fullscreen = window.fullscreen().is_some();
        self.state.focused = window.has_focus();
        self.last_tick = Instant::now();
        let physical_size = window.inner_size();
        let scale_factor = window.scale_factor();
        if self.create_surface(physical_size, scale_factor).is_err() {
            return None;
        }
        // Deliver the OS reduced-motion preference before the first layout so
        // the application can disable animations from the very first frame.
        let action = self
            .application
            .motion_preference_changed(self.reduced_motion);
        self.apply_action(action);
        self.drain_pending_actions();
        // Deliver the desktop color scheme before the first layout too, so
        // the very first frame already uses the system appearance.
        #[cfg(feature = "system-scheme")]
        {
            let action = self.application.color_scheme_changed(self.color_scheme);
            self.apply_action(action);
            self.drain_pending_actions();
        }
        if let Some(size) = self.logical_size {
            self.dispatch(WindowEvent::Resized(size));
        }
        self.request_render();
        self.sync_presentation();
        Some(winit_id)
    }

    fn handle_window_event(&mut self, event: WinitWindowEvent) {
        if let (Some(accessibility), Some(window)) =
            (self.accessibility.as_mut(), self.window.as_ref())
        {
            accessibility.process_event(window, &event);
        }
        let scale_factor = self.window.as_ref().expect("window exists").scale_factor();
        match event {
            WinitWindowEvent::CloseRequested => {
                self.dispatch(WindowEvent::CloseRequested);
            }
            WinitWindowEvent::Occluded(occluded) => {
                if self.state.occluded != occluded {
                    self.state.occluded = occluded;
                    self.dispatch(WindowEvent::Occluded(occluded));
                }
            }
            WinitWindowEvent::Resized(physical_size) => {
                self.handle_resize(physical_size, scale_factor);
            }
            WinitWindowEvent::Moved(physical_position) => {
                let logical: LogicalPosition<f64> = physical_position.to_logical(scale_factor);
                self.dispatch(WindowEvent::Moved(Point::new(
                    to_logical_coordinate(logical.x),
                    to_logical_coordinate(logical.y),
                )));
            }
            WinitWindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if let Ok(factor) = to_scale_factor(scale_factor) {
                    self.dispatch(WindowEvent::ScaleFactorChanged(factor));
                }
                let physical_size = self.window.as_ref().expect("window exists").inner_size();
                self.handle_resize(physical_size, scale_factor);
            }
            WinitWindowEvent::HoveredFile(path) => {
                self.dispatch(WindowEvent::HoveredFile(path));
            }
            WinitWindowEvent::DroppedFile(path) => {
                self.dispatch(WindowEvent::DroppedFile(path));
            }
            WinitWindowEvent::HoveredFileCancelled => {
                self.dispatch(WindowEvent::HoveredFileCancelled);
            }
            WinitWindowEvent::RedrawRequested => {
                self.handle_redraw(scale_factor);
            }
            event => {
                let _ = self.handle_input_event(event, scale_factor);
            }
        }
        // Minimized and visible states have no dedicated winit event on every
        // platform, so normalize them after each native event. The helper only
        // dispatches the values that actually changed.
        self.sync_window_state();
        self.sync_presentation();
    }
}

struct Adapter {
    backend: GpuBackend,
    event_loop_proxy: EventLoopProxy<UserEvent>,
    window_manager: WindowManager,
    windows: HashMap<WindowId, ManagedWindow>,
    drawen_to_winit: HashMap<DrawenWindowId, WindowId>,
    reduced_motion: bool,
    #[cfg(feature = "system-scheme")]
    color_scheme: SystemColorScheme,
}

impl Adapter {
    fn new(
        event_loop_proxy: EventLoopProxy<UserEvent>,
        window_manager: WindowManager,
        backend: GpuBackend,
    ) -> Self {
        Self {
            backend,
            event_loop_proxy,
            window_manager,
            windows: HashMap::new(),
            drawen_to_winit: HashMap::new(),
            reduced_motion: motion::reduced_motion(),
            #[cfg(feature = "system-scheme")]
            color_scheme: SystemColorScheme::default(),
        }
    }

    fn attach_capabilities(&self, id: DrawenWindowId, application: &mut dyn WindowApplication) {
        application.attach_window_id(id);
        application.attach_window_manager(self.window_manager.clone());
        let waker = WindowWaker::new({
            let proxy = self.event_loop_proxy.clone();
            move || {
                let _ = proxy.send_event(UserEvent::Wake(id));
            }
        });
        application.attach_waker(waker);
        application.attach_clipboard(Box::new(ArboardClipboard::new()));
        #[cfg(feature = "file-dialog")]
        application.attach_file_dialog(Box::new(NativeFileDialog::new()));
        #[cfg(feature = "notifications")]
        {
            let proxy = self.event_loop_proxy.clone();
            let display_name = application.window_options().title;
            application.attach_notifier(Box::new(
                NativeNotifier::new(move |event| {
                    let _ = proxy.send_event(UserEvent::Notification(id, event));
                })
                .with_display_name(display_name),
            ));
        }
    }

    fn process_commands(&mut self, event_loop: &ActiveEventLoop) {
        let commands = self.window_manager.drain_commands();
        for command in commands {
            match command {
                MultiWindowCommand::Open {
                    id,
                    parent: _,
                    mut application,
                } => {
                    self.attach_capabilities(id, application.as_mut());
                    let mut managed = ManagedWindow::new(
                        id,
                        application,
                        self.event_loop_proxy.clone(),
                        self.backend,
                        self.reduced_motion,
                        #[cfg(feature = "system-scheme")]
                        self.color_scheme,
                    );
                    if let Some(winit_id) = managed.open(event_loop) {
                        self.drawen_to_winit.insert(id, winit_id);
                        self.windows.insert(winit_id, managed);
                    }
                }
                MultiWindowCommand::Close(id) => {
                    self.close_window(event_loop, id);
                }
                MultiWindowCommand::Focus(id) => {
                    if let Some(winit_id) = self.drawen_to_winit.get(&id).copied()
                        && let Some(managed) = self.windows.get(&winit_id)
                        && let Some(window) = &managed.window
                    {
                        window.set_minimized(false);
                        window.focus_window();
                    }
                }
                MultiWindowCommand::SetTitle(id, title) => {
                    if let Some(winit_id) = self.drawen_to_winit.get(&id).copied()
                        && let Some(managed) = self.windows.get(&winit_id)
                        && let Some(window) = &managed.window
                    {
                        window.set_title(&title);
                    }
                }
                MultiWindowCommand::SetMinSize(id, min_size) => {
                    if let Some(winit_id) = self.drawen_to_winit.get(&id).copied()
                        && let Some(managed) = self.windows.get(&winit_id)
                        && let Some(window) = &managed.window
                    {
                        window.set_min_inner_size(min_size.map(|size| {
                            LogicalSize::new(f64::from(size.width()), f64::from(size.height()))
                        }));
                    }
                }
                MultiWindowCommand::SetResizable(id, resizable) => {
                    if let Some(winit_id) = self.drawen_to_winit.get(&id).copied()
                        && let Some(managed) = self.windows.get(&winit_id)
                        && let Some(window) = &managed.window
                    {
                        window.set_resizable(resizable);
                    }
                }
                MultiWindowCommand::SetIcon(id, icon) => {
                    if let Some(winit_id) = self.drawen_to_winit.get(&id).copied()
                        && let Some(managed) = self.windows.get(&winit_id)
                        && let Some(window) = &managed.window
                    {
                        window.set_window_icon(icon.and_then(winit_window_icon));
                    }
                }
                MultiWindowCommand::RequestUserAttention(id, level) => {
                    if let Some(winit_id) = self.drawen_to_winit.get(&id).copied()
                        && let Some(managed) = self.windows.get(&winit_id)
                        && let Some(window) = &managed.window
                    {
                        window.request_user_attention(user_attention_type(level));
                    }
                }
                MultiWindowCommand::Exit => {
                    self.windows.clear();
                    self.drawen_to_winit.clear();
                    event_loop.exit();
                    return;
                }
                _ => {}
            }
        }
        if self.windows.is_empty() {
            event_loop.exit();
        }
    }

    fn close_window(&mut self, event_loop: &ActiveEventLoop, id: DrawenWindowId) {
        if let Some(winit_id) = self.drawen_to_winit.remove(&id) {
            self.windows.remove(&winit_id);
        }
        if self.windows.is_empty() {
            event_loop.exit();
        }
    }

    fn schedule_control_flow(&self, event_loop: &ActiveEventLoop) {
        let earliest = self
            .windows
            .values()
            .filter_map(|window| window.animation_deadline)
            .min();
        match earliest {
            Some(deadline) => event_loop.set_control_flow(ControlFlow::WaitUntil(deadline)),
            None => event_loop.set_control_flow(ControlFlow::Wait),
        }
    }
}

impl ApplicationHandler<UserEvent> for Adapter {
    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
        if !matches!(cause, StartCause::ResumeTimeReached { .. }) {
            return;
        }
        let now = Instant::now();
        let mut to_close = Vec::new();
        for managed in self.windows.values_mut() {
            if let Some(deadline) = managed.animation_deadline
                && deadline <= now
            {
                managed.animation_deadline = None;
                if managed.current_presentation().is_presented() {
                    managed.request_redraw();
                } else {
                    // Do not depend on the platform delivering a paint request
                    // for a hidden surface. Audio and other background clocks
                    // must keep running even when the compositor drops the
                    // window.
                    managed.hidden_redraw();
                }
                if managed.close_requested {
                    to_close.push(managed.id);
                }
            }
        }
        for id in to_close {
            self.close_window(event_loop, id);
        }
        self.process_commands(event_loop);
        self.schedule_control_flow(event_loop);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Accessibility(event) => {
                if let Some(managed) = self.windows.get_mut(&event.window_id) {
                    managed.handle_accessibility_event(event);
                }
            }
            UserEvent::Wake(id) => {
                if let Some(winit_id) = self.drawen_to_winit.get(&id).copied()
                    && let Some(managed) = self.windows.get_mut(&winit_id)
                {
                    managed.request_render();
                }
            }
            UserEvent::WindowManager => {
                self.process_commands(event_loop);
            }
            #[cfg(feature = "notifications")]
            UserEvent::Notification(id, event) => {
                if let Some(winit_id) = self.drawen_to_winit.get(&id).copied()
                    && let Some(managed) = self.windows.get_mut(&winit_id)
                {
                    // Clicking a system notification is an explicit request to
                    // come back to the application: restore and focus the
                    // window before the application routes the correlation id.
                    if event.is_activated()
                        && let Some(window) = &managed.window
                    {
                        window.set_minimized(false);
                        window.focus_window();
                    }
                    managed.dispatch(WindowEvent::Notification(event));
                    if managed.close_requested {
                        self.close_window(event_loop, id);
                    }
                }
            }
            #[cfg(feature = "system-scheme")]
            UserEvent::ColorScheme(scheme) => {
                let scheme = *scheme;
                if scheme != self.color_scheme {
                    self.color_scheme = scheme;
                    let mut to_close = Vec::new();
                    for managed in self.windows.values_mut() {
                        if managed.color_scheme != scheme {
                            managed.color_scheme = scheme;
                            let action = managed.application.color_scheme_changed(scheme);
                            managed.apply_action(action);
                            managed.drain_pending_actions();
                            managed.update_animation_deadline();
                            if managed.close_requested {
                                to_close.push(managed.id);
                            }
                        }
                    }
                    for id in to_close {
                        self.close_window(event_loop, id);
                    }
                }
            }
        }
        self.process_commands(event_loop);
        self.schedule_control_flow(event_loop);
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.windows.is_empty() {
            self.process_commands(event_loop);
            self.schedule_control_flow(event_loop);
        }
    }

    fn device_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _device_id: winit::event::DeviceId,
        event: winit::event::DeviceEvent,
    ) {
        let winit::event::DeviceEvent::MouseMotion { delta: (dx, dy) } = event else {
            return;
        };
        let motion = Point::new(to_logical_coordinate(dx), to_logical_coordinate(dy));
        let mut to_close = Vec::new();
        for managed in self.windows.values_mut() {
            if managed.state.focused && managed.pointer_locked {
                managed.dispatch(WindowEvent::Input(InputEvent::PointerMotion(motion)));
                if managed.close_requested {
                    to_close.push(managed.id);
                }
            }
        }
        for id in to_close {
            self.close_window(event_loop, id);
        }
        self.process_commands(event_loop);
        self.schedule_control_flow(event_loop);
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WinitWindowEvent,
    ) {
        let close_id = if let Some(managed) = self.windows.get_mut(&window_id) {
            managed.handle_window_event(event);
            managed.close_requested.then_some(managed.id)
        } else {
            None
        };
        if let Some(id) = close_id {
            self.close_window(event_loop, id);
        }
        self.process_commands(event_loop);
        self.schedule_control_flow(event_loop);
    }
}

fn throttle_frame_delay(
    presentation: WindowPresentation,
    inactive_interval: Option<Duration>,
    requested: Duration,
) -> Duration {
    if !presentation.is_presented() {
        requested.max(BACKGROUND_FRAME_INTERVAL)
    } else if !presentation.is_active() {
        inactive_interval.map_or(requested, |interval| requested.max(interval))
    } else {
        requested
    }
}

fn should_refresh_accessibility(event: &WindowEvent) -> bool {
    match event {
        WindowEvent::Input(
            InputEvent::PointerMove(_)
            | InputEvent::PointerMotion(_)
            | InputEvent::PointerLeave(_),
        )
        | WindowEvent::Maximized(_)
        | WindowEvent::Fullscreen(_)
        | WindowEvent::Visible(_)
        | WindowEvent::Minimized(_)
        | WindowEvent::Occluded(_)
        | WindowEvent::RedrawRequested
        | WindowEvent::CloseRequested
        | WindowEvent::Notification(_)
        | WindowEvent::Tray(_)
        | WindowEvent::ScaleFactorChanged(_)
        | WindowEvent::Moved(_)
        | WindowEvent::HoveredFile(_)
        | WindowEvent::DroppedFile(_)
        | WindowEvent::HoveredFileCancelled => false,
        WindowEvent::Resized(_) | WindowEvent::Input(_) => true,
        _ => false,
    }
}

fn logical_size(physical: PhysicalSize<u32>, scale_factor: f64) -> Result<Size, RunError> {
    let logical: LogicalSize<f64> = physical.to_logical(scale_factor);
    Size::try_new(
        to_logical_coordinate(logical.width),
        to_logical_coordinate(logical.height),
    )
    .map_err(|_| RunError::invalid_size())
}

fn to_logical_point(position: winit::dpi::PhysicalPosition<f64>, scale_factor: f64) -> Point {
    let logical: LogicalPosition<f64> = position.to_logical(scale_factor);
    Point::new(
        to_logical_coordinate(logical.x),
        to_logical_coordinate(logical.y),
    )
}

fn to_logical_coordinate(value: f64) -> f32 {
    let value = value.clamp(f64::from(f32::MIN), f64::from(f32::MAX));
    // The clamp limits the value to the finite f32 range.
    #[allow(clippy::cast_possible_truncation)]
    {
        value as f32
    }
}

fn to_scale_factor(value: f64) -> Result<f32, RunError> {
    if !value.is_finite() || value <= 0.0 || value > f64::from(f32::MAX) {
        return Err(RunError::invalid_size());
    }
    #[allow(clippy::cast_possible_truncation)]
    {
        Ok(value as f32)
    }
}

const DOUBLE_CLICK_INTERVAL: Duration = Duration::from_millis(500);
const DOUBLE_CLICK_DISTANCE: f32 = 4.0;

#[derive(Clone, Debug, Default)]
struct ClickTracker {
    last_time: Option<Instant>,
    last_position: Point,
    last_button: Option<PointerButton>,
    count: u8,
}

impl ClickTracker {
    fn record_press(&mut self, now: Instant, position: Point, button: PointerButton) -> u8 {
        let within_time = self
            .last_time
            .is_some_and(|prev| now.saturating_duration_since(prev) <= DOUBLE_CLICK_INTERVAL);
        let within_distance = (position.x - self.last_position.x).abs() <= DOUBLE_CLICK_DISTANCE
            && (position.y - self.last_position.y).abs() <= DOUBLE_CLICK_DISTANCE;
        if within_time && within_distance && self.last_button == Some(button) {
            self.count = self.count.saturating_add(1);
        } else {
            self.count = 1;
        }
        self.last_time = Some(now);
        self.last_position = position;
        self.last_button = Some(button);
        self.count
    }

    fn count_for(&self, button: PointerButton) -> u8 {
        if self.last_button == Some(button) {
            self.count
        } else {
            1
        }
    }

    fn reset(&mut self) {
        *self = Self::default();
    }
}

fn gesture_phase(phase: TouchPhase) -> GesturePhase {
    match phase {
        TouchPhase::Started => GesturePhase::Started,
        TouchPhase::Moved => GesturePhase::Updated,
        TouchPhase::Ended => GesturePhase::Ended,
        TouchPhase::Cancelled => GesturePhase::Cancelled,
    }
}

fn touch_pressure(force: Option<Force>) -> f32 {
    let raw = match force {
        Some(Force::Normalized(value)) => value,
        Some(Force::Calibrated {
            force,
            max_possible_force,
            ..
        }) if max_possible_force > 0.0 => force / max_possible_force,
        Some(Force::Calibrated { .. }) | None => 0.0,
    };
    #[allow(clippy::cast_possible_truncation)]
    let value = raw.clamp(0.0, 1.0) as f32;
    value
}

fn pointer_input(
    position: Point,
    button: Option<PointerButton>,
    buttons: &PointerButtons,
    modifiers: Modifiers,
    pressed: bool,
    click_count: u8,
) -> InputEvent {
    let event = PointerEvent {
        pointer_id: PointerId(0),
        position,
        button,
        buttons: buttons.clone(),
        modifiers,
        pointer_type: PointerType::Mouse,
        pressure: if pressed { 1.0 } else { 0.0 },
        click_count,
    };
    if pressed {
        InputEvent::PointerDown(event)
    } else if button.is_some() {
        InputEvent::PointerUp(event)
    } else {
        InputEvent::PointerMove(event)
    }
}

fn ime_input(ime: Ime) -> Option<InputEvent> {
    Some(match ime {
        Ime::Commit(text) => InputEvent::TextInput(text),
        Ime::Preedit(text, cursor) => InputEvent::TextPreedit(TextPreedit { text, cursor }),
        Ime::Disabled => InputEvent::TextPreedit(TextPreedit {
            text: String::new(),
            cursor: None,
        }),
        Ime::Enabled => return None,
    })
}

/// Converts the text produced by a key press into text-input content.
///
/// `winit` reports the text produced by a key press in
/// [`winit::event::KeyEvent::text`]. Normal typing — including non-Latin
/// keyboard layouts such as Cyrillic — arrives through this field when no IME
/// is composing. IME composition is delivered separately through [`Ime`].
///
/// Control characters (`Enter`, `Tab`, `Backspace`, ...) are removed so they
/// keep their key semantics, and text is ignored while Ctrl or Meta is held so
/// keyboard shortcuts are not inserted as characters.
fn text_input(text: Option<&str>, modifiers: Modifiers) -> Option<String> {
    if modifiers.contains(Modifiers::CONTROL) || modifiers.contains(Modifiers::META) {
        return None;
    }
    let text = text?;
    let mut result = String::with_capacity(text.len());
    for character in text.chars() {
        if !character.is_control() {
            result.push(character);
        }
    }
    (!result.is_empty()).then_some(result)
}

fn user_attention_type(
    level: Option<UserAttentionLevel>,
) -> Option<winit::window::UserAttentionType> {
    level.map(|level| match level {
        UserAttentionLevel::Critical => winit::window::UserAttentionType::Critical,
        UserAttentionLevel::Informational | _ => winit::window::UserAttentionType::Informational,
    })
}

fn winit_window_icon(icon: WindowIcon) -> Option<winit::window::Icon> {
    winit::window::Icon::from_rgba(icon.rgba, icon.width, icon.height).ok()
}

fn resize_direction(direction: WindowResizeDirection) -> ResizeDirection {
    match direction {
        WindowResizeDirection::North => ResizeDirection::North,
        WindowResizeDirection::South => ResizeDirection::South,
        WindowResizeDirection::West => ResizeDirection::West,
        WindowResizeDirection::East => ResizeDirection::East,
        WindowResizeDirection::NorthWest => ResizeDirection::NorthWest,
        WindowResizeDirection::NorthEast => ResizeDirection::NorthEast,
        WindowResizeDirection::SouthWest => ResizeDirection::SouthWest,
        WindowResizeDirection::SouthEast | _ => ResizeDirection::SouthEast,
    }
}

fn cursor_icon(cursor: CursorIcon) -> WinitCursorIcon {
    match cursor {
        CursorIcon::Default => WinitCursorIcon::Default,
        CursorIcon::Pointer => WinitCursorIcon::Pointer,
        CursorIcon::Text => WinitCursorIcon::Text,
        CursorIcon::Crosshair => WinitCursorIcon::Crosshair,
        CursorIcon::Move => WinitCursorIcon::Move,
        CursorIcon::Grab => WinitCursorIcon::Grab,
        CursorIcon::Grabbing => WinitCursorIcon::Grabbing,
        CursorIcon::NotAllowed => WinitCursorIcon::NotAllowed,
        CursorIcon::EwResize => WinitCursorIcon::EwResize,
        CursorIcon::NsResize => WinitCursorIcon::NsResize,
        CursorIcon::NwseResize => WinitCursorIcon::NwseResize,
        CursorIcon::NeswResize => WinitCursorIcon::NeswResize,
        CursorIcon::ColResize => WinitCursorIcon::ColResize,
        CursorIcon::RowResize => WinitCursorIcon::RowResize,
        CursorIcon::AllScroll => WinitCursorIcon::AllScroll,
        CursorIcon::Help => WinitCursorIcon::Help,
        CursorIcon::Progress => WinitCursorIcon::Progress,
        CursorIcon::Wait => WinitCursorIcon::Wait,
        _ => WinitCursorIcon::Default,
    }
}

fn pointer_button(button: MouseButton) -> PointerButton {
    match button {
        MouseButton::Left => PointerButton::Primary,
        MouseButton::Middle => PointerButton::Auxiliary,
        MouseButton::Right => PointerButton::Secondary,
        MouseButton::Back => PointerButton::Other(4),
        MouseButton::Forward => PointerButton::Other(5),
        MouseButton::Other(value) => PointerButton::Other(value),
    }
}

fn update_pointer_buttons(
    buttons: &mut PointerButtons,
    button: PointerButton,
    state: ElementState,
) {
    if state == ElementState::Pressed {
        buttons.insert(button);
    } else {
        buttons.remove(button);
    }
}

fn modifiers_from_winit(modifiers: winit::keyboard::ModifiersState) -> Modifiers {
    let mut result = Modifiers::NONE;
    if modifiers.shift_key() {
        result |= Modifiers::SHIFT;
    }
    if modifiers.control_key() {
        result |= Modifiers::CONTROL;
    }
    if modifiers.alt_key() {
        result |= Modifiers::ALT;
    }
    if modifiers.super_key() {
        result |= Modifiers::META;
    }
    result
}

fn key_event(event: &winit::event::KeyEvent, modifiers: Modifiers) -> KeyEvent {
    KeyEvent {
        key: key_from_winit(&event.logical_key),
        code: match event.physical_key {
            PhysicalKey::Code(code) => KeyCode::Platform(code as u32),
            PhysicalKey::Unidentified(_) => KeyCode::Unidentified,
        },
        repeat: event.repeat,
        modifiers,
    }
}

fn key_from_winit(key: &WinitKey) -> Key {
    match key {
        WinitKey::Character(character) => Key::Character(character.to_string()),
        WinitKey::Named(named) => named_key(*named).map_or(Key::Unidentified, Key::Named),
        WinitKey::Unidentified(_) | WinitKey::Dead(_) => Key::Unidentified,
    }
}

fn named_key(key: WinitNamedKey) -> Option<NamedKey> {
    Some(match key {
        WinitNamedKey::Backspace => NamedKey::Backspace,
        WinitNamedKey::Enter => NamedKey::Enter,
        WinitNamedKey::Escape => NamedKey::Escape,
        WinitNamedKey::Tab => NamedKey::Tab,
        WinitNamedKey::Space => NamedKey::Space,
        WinitNamedKey::ArrowLeft => NamedKey::ArrowLeft,
        WinitNamedKey::ArrowRight => NamedKey::ArrowRight,
        WinitNamedKey::ArrowUp => NamedKey::ArrowUp,
        WinitNamedKey::ArrowDown => NamedKey::ArrowDown,
        WinitNamedKey::Home => NamedKey::Home,
        WinitNamedKey::End => NamedKey::End,
        WinitNamedKey::PageUp => NamedKey::PageUp,
        WinitNamedKey::PageDown => NamedKey::PageDown,
        WinitNamedKey::Delete => NamedKey::Delete,
        WinitNamedKey::Insert => NamedKey::Insert,
        WinitNamedKey::CapsLock => NamedKey::CapsLock,
        WinitNamedKey::NumLock => NamedKey::NumLock,
        WinitNamedKey::ScrollLock => NamedKey::ScrollLock,
        WinitNamedKey::ContextMenu => NamedKey::ContextMenu,
        WinitNamedKey::PrintScreen => NamedKey::PrintScreen,
        WinitNamedKey::Pause => NamedKey::Pause,
        WinitNamedKey::F1 => NamedKey::F1,
        WinitNamedKey::F2 => NamedKey::F2,
        WinitNamedKey::F3 => NamedKey::F3,
        WinitNamedKey::F4 => NamedKey::F4,
        WinitNamedKey::F5 => NamedKey::F5,
        WinitNamedKey::F6 => NamedKey::F6,
        WinitNamedKey::F7 => NamedKey::F7,
        WinitNamedKey::F8 => NamedKey::F8,
        WinitNamedKey::F9 => NamedKey::F9,
        WinitNamedKey::F10 => NamedKey::F10,
        WinitNamedKey::F11 => NamedKey::F11,
        WinitNamedKey::F12 => NamedKey::F12,
        WinitNamedKey::F13 => NamedKey::F13,
        WinitNamedKey::F14 => NamedKey::F14,
        WinitNamedKey::F15 => NamedKey::F15,
        WinitNamedKey::F16 => NamedKey::F16,
        WinitNamedKey::F17 => NamedKey::F17,
        WinitNamedKey::F18 => NamedKey::F18,
        WinitNamedKey::F19 => NamedKey::F19,
        WinitNamedKey::F20 => NamedKey::F20,
        WinitNamedKey::F21 => NamedKey::F21,
        WinitNamedKey::F22 => NamedKey::F22,
        WinitNamedKey::F23 => NamedKey::F23,
        WinitNamedKey::F24 => NamedKey::F24,
        WinitNamedKey::MediaPlayPause => NamedKey::MediaPlayPause,
        WinitNamedKey::MediaPlay => NamedKey::MediaPlay,
        WinitNamedKey::MediaPause => NamedKey::MediaPause,
        WinitNamedKey::MediaStop => NamedKey::MediaStop,
        WinitNamedKey::MediaTrackNext => NamedKey::MediaTrackNext,
        WinitNamedKey::MediaTrackPrevious => NamedKey::MediaTrackPrevious,
        WinitNamedKey::AudioVolumeUp => NamedKey::AudioVolumeUp,
        WinitNamedKey::AudioVolumeDown => NamedKey::AudioVolumeDown,
        WinitNamedKey::AudioVolumeMute => NamedKey::AudioVolumeMute,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use drawen_platform::{BACKGROUND_FRAME_INTERVAL, INACTIVE_FRAME_INTERVAL, WindowPresentation};

    use super::{
        RunError, RunErrorKind, pointer_button, pointer_input, text_input, throttle_frame_delay,
        update_pointer_buttons,
    };
    use drawen_core::{InputEvent, Modifiers, Point, PointerButton, PointerButtons};
    use winit::event::{ElementState, MouseButton};

    #[test]
    fn run_error_exposes_kind_display_source_and_is_send_sync() {
        fn assert_send_sync<T: std::error::Error + Send + Sync + 'static>() {}
        assert_send_sync::<RunError>();

        let invalid = RunError::invalid_size();
        assert_eq!(invalid.kind(), RunErrorKind::InvalidSize);
        assert!(std::error::Error::source(&invalid).is_none());
        assert_eq!(
            invalid.to_string(),
            "native window reported an invalid logical size"
        );

        let wrapped = RunError::event_loop(std::io::Error::other("display unavailable"));
        assert_eq!(wrapped.kind(), RunErrorKind::EventLoop);
        assert!(wrapped.to_string().contains("display unavailable"));
        let source = std::error::Error::source(&wrapped).expect("wrapped error exposes source");
        assert_eq!(source.to_string(), "display unavailable");
    }

    #[test]
    fn key_text_is_forwarded_for_typing_in_any_layout() {
        assert_eq!(text_input(Some("a"), Modifiers::NONE), Some("a".to_owned()));
        assert_eq!(
            text_input(Some("Наберите что-нибудь"), Modifiers::NONE),
            Some("Наберите что-нибудь".to_owned())
        );
        assert_eq!(
            text_input(Some("日"), Modifiers::SHIFT),
            Some("日".to_owned())
        );
    }

    #[test]
    fn control_characters_are_not_inserted_as_text() {
        for text in ["\r", "\t", "\u{7f}", "\u{1b}", "\r\n"] {
            assert_eq!(text_input(Some(text), Modifiers::NONE), None, "{text:?}");
        }
        assert_eq!(text_input(None, Modifiers::NONE), None);
        assert_eq!(text_input(Some(""), Modifiers::NONE), None);
    }

    #[test]
    fn shortcut_modifiers_do_not_insert_text() {
        assert_eq!(text_input(Some("a"), Modifiers::CONTROL), None);
        assert_eq!(text_input(Some("a"), Modifiers::META), None);
        assert_eq!(
            text_input(Some("a"), Modifiers::CONTROL | Modifiers::SHIFT),
            None
        );
    }

    #[test]
    fn pointer_button_state_is_preserved_across_move_and_release() {
        let mut buttons = PointerButtons::NONE;
        let primary = pointer_button(MouseButton::Left);
        let back = pointer_button(MouseButton::Back);
        update_pointer_buttons(&mut buttons, primary, ElementState::Pressed);
        let InputEvent::PointerDown(event) = pointer_input(
            Point::ZERO,
            Some(primary),
            &buttons,
            Modifiers::NONE,
            true,
            1,
        ) else {
            panic!("expected pointer down");
        };
        assert!(event.buttons.contains_button(PointerButton::Primary));
        assert_eq!(event.click_count, 1);

        update_pointer_buttons(&mut buttons, back, ElementState::Pressed);

        let InputEvent::PointerMove(event) =
            pointer_input(Point::ZERO, None, &buttons, Modifiers::NONE, false, 0)
        else {
            panic!("expected pointer move");
        };
        assert!(event.buttons.contains_button(PointerButton::Primary));
        assert!(event.buttons.contains_button(PointerButton::Other(4)));

        update_pointer_buttons(&mut buttons, primary, ElementState::Released);
        let InputEvent::PointerUp(event) = pointer_input(
            Point::ZERO,
            Some(primary),
            &buttons,
            Modifiers::NONE,
            false,
            1,
        ) else {
            panic!("expected pointer up");
        };
        assert!(!event.buttons.contains_button(PointerButton::Primary));
        assert!(event.buttons.contains_button(PointerButton::Other(4)));
    }

    #[test]
    fn click_tracker_counts_multi_clicks_and_resets() {
        use std::time::Instant;

        use super::{ClickTracker, DOUBLE_CLICK_INTERVAL, touch_pressure};
        use winit::event::Force;

        let mut tracker = ClickTracker::default();
        let t0 = Instant::now();
        let p = Point::new(10.0, 20.0);

        assert_eq!(tracker.record_press(t0, p, PointerButton::Primary), 1);
        assert_eq!(
            tracker.record_press(
                t0 + Duration::from_millis(150),
                Point::new(12.0, 21.0),
                PointerButton::Primary
            ),
            2
        );
        assert_eq!(
            tracker.record_press(t0 + Duration::from_millis(300), p, PointerButton::Primary),
            3
        );
        // Different button resets count.
        assert_eq!(
            tracker.record_press(t0 + Duration::from_millis(350), p, PointerButton::Secondary),
            1
        );
        // Distance beyond threshold resets count.
        assert_eq!(
            tracker.record_press(
                t0 + Duration::from_millis(400),
                Point::new(50.0, 50.0),
                PointerButton::Secondary
            ),
            1
        );
        // Timeout resets count.
        assert_eq!(
            tracker.record_press(
                t0 + Duration::from_millis(400) + DOUBLE_CLICK_INTERVAL + Duration::from_millis(1),
                Point::new(50.0, 50.0),
                PointerButton::Secondary
            ),
            1
        );

        assert_eq!(touch_pressure(None), 0.0);
        assert_eq!(touch_pressure(Some(Force::Normalized(0.75))), 0.75);
        assert_eq!(touch_pressure(Some(Force::Normalized(2.0))), 1.0);
        assert_eq!(
            touch_pressure(Some(Force::Calibrated {
                force: 1.0,
                max_possible_force: 4.0,
                altitude_angle: None,
            })),
            0.25
        );
    }

    #[test]
    fn hidden_windows_use_the_slow_background_cadence() {
        assert_eq!(
            throttle_frame_delay(
                WindowPresentation::VISIBLE,
                Some(INACTIVE_FRAME_INTERVAL),
                Duration::from_millis(16),
            ),
            Duration::from_millis(16)
        );
        assert_eq!(
            throttle_frame_delay(
                WindowPresentation::new(true, false, false, false),
                Some(INACTIVE_FRAME_INTERVAL),
                Duration::from_millis(16),
            ),
            INACTIVE_FRAME_INTERVAL
        );
        assert_eq!(
            throttle_frame_delay(
                WindowPresentation::new(true, false, false, false),
                None,
                Duration::from_millis(16),
            ),
            Duration::from_millis(16)
        );
        assert_eq!(
            throttle_frame_delay(
                WindowPresentation::new(true, true, true, false),
                Some(INACTIVE_FRAME_INTERVAL),
                Duration::from_millis(16),
            ),
            BACKGROUND_FRAME_INTERVAL
        );
        assert_eq!(
            throttle_frame_delay(
                WindowPresentation::new(true, true, true, false),
                Some(INACTIVE_FRAME_INTERVAL),
                Duration::from_secs(1),
            ),
            Duration::from_secs(1)
        );
    }
}
