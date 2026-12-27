//! Winit-free headless and embedded host wrapper for [`UiRuntime`].
//!
//! [`EmbeddedHost`] drives a [`UiRuntime`] from any external event loop — such
//! as a Wayland/DRM compositor shell layer (top bar, launcher, OSD, window
//! decorations), a headless screenshot tool, or an embedded overlay — without
//! depending on `winit` or `drawen-platform`.
//!
//! The host feeds screen size, scale factor, [`InputEvent`]s, and explicit
//! time deltas into [`EmbeddedHost`], and receives back an [`EmbeddedFrame`]
//! carrying the backend-neutral [`DisplayList`], [`FrameDamage`], cursor
//! request, [`WindowCommand`]s, and next animation deadline.

use std::time::Duration;

use drawen_core::{CursorIcon, InputEvent, Point, Size};
use drawen_render::{DisplayList, FrameDamage};

use crate::{EventStatus, UiRuntime, WindowCommand};

/// One painted frame produced by an [`EmbeddedHost`].
#[derive(Clone, Debug)]
pub struct EmbeddedFrame {
    /// Backend-neutral display list for this UI / shell layer.
    pub display_list: DisplayList,
    /// Logical damage for the frame, ready to pass to a renderer.
    pub damage: FrameDamage,
    /// Scale factor configured on the host for this frame.
    pub scale_factor: f32,
    /// Current cursor icon requested by widgets (if any).
    pub cursor: Option<CursorIcon>,
    /// Native/compositor commands emitted by widgets since the previous frame
    /// (for example `StartMove`, `StartResize`, `Close`, `Maximize`).
    pub window_commands: Vec<WindowCommand>,
    /// Wait duration until the next animation or discrete caret frame, or
    /// `None` when the UI is completely idle.
    pub next_frame_in: Option<Duration>,
}

/// Winit-free host driving a [`UiRuntime`] in headless or embedded mode.
///
/// Designed for compositors and custom render loops that own their own window,
/// output, input routing, and frame pacing:
///
/// 1. Construct with [`EmbeddedHost::new(runtime, size, scale_factor)`].
/// 2. Check [`EmbeddedHost::hit_test`] and [`EmbeddedHost::wants_keyboard`] to
///    decide whether input belongs to the shell layer or passes through to
///    underlying client windows.
/// 3. Feed input via [`EmbeddedHost::handle_input`] and time via
///    [`EmbeddedHost::tick`].
/// 4. Call [`EmbeddedHost::paint_if_needed`] (or [`EmbeddedHost::paint`]) to
///    obtain an [`EmbeddedFrame`] whose [`DisplayList`] can be rendered into a
///    target image or composited above client windows.
pub struct EmbeddedHost {
    runtime: UiRuntime,
    size: Size,
    scale_factor: f32,
    cursor: Option<CursorIcon>,
    needs_frame: bool,
    has_painted: bool,
}

impl EmbeddedHost {
    /// Creates an embedded host for `runtime` at logical `size` and
    /// `scale_factor`, running the initial layout immediately.
    ///
    /// Non-finite or non-positive `scale_factor` values fall back to `1.0`.
    #[must_use]
    pub fn new(mut runtime: UiRuntime, size: Size, scale_factor: f32) -> Self {
        let scale_factor = sanitize_scale_factor(scale_factor);
        let _ = runtime.resize(size);
        Self {
            runtime,
            size,
            scale_factor,
            cursor: None,
            needs_frame: true,
            has_painted: false,
        }
    }

    /// Updates the logical viewport size and physical scale factor.
    ///
    /// Re-runs layout when the size changed and marks the host dirty for the
    /// next paint.
    pub fn resize(&mut self, size: Size, scale_factor: f32) {
        let scale_factor = sanitize_scale_factor(scale_factor);
        let scale_changed = (self.scale_factor - scale_factor).abs() > f32::EPSILON;
        let size_changed = self.size != size;
        self.size = size;
        self.scale_factor = scale_factor;
        if size_changed {
            let _ = self.runtime.resize(size);
        }
        if size_changed || scale_changed {
            self.runtime.invalidate_paint();
            self.needs_frame = true;
            self.has_painted = false;
        }
    }

    /// Current logical viewport size.
    #[must_use]
    pub const fn size(&self) -> Size {
        self.size
    }

    /// Current scale factor.
    #[must_use]
    pub const fn scale_factor(&self) -> f32 {
        self.scale_factor
    }

    /// Returns whether the embedded UI captures pointer events at logical
    /// `position`.
    ///
    /// Returns `true` when a widget holds pointer capture, a modal overlay is
    /// open, or an interactive (non-hit-test-transparent) widget lies under
    /// `position`. Returns `false` over transparent background space so a
    /// compositor can pass pointer input through to client windows underneath.
    #[must_use]
    pub fn hit_test(&self, position: Point) -> bool {
        self.runtime.hits_interactive(position)
    }

    /// Returns the logical input-region rectangles of all active shell
    /// surfaces (delegates to [`UiRuntime::input_region`]).
    #[must_use]
    pub fn input_region(&self) -> Vec<drawen_core::Rect> {
        self.runtime.input_region()
    }

    /// Synchronizes theme, stylesheet, text shaper, locale, and motion settings
    /// from `shared`, marking the host dirty if anything changed.
    pub fn sync_shared(&mut self, shared: &crate::SharedUiContext) -> bool {
        if self.runtime.sync_shared(shared) {
            self.needs_frame = true;
            true
        } else {
            false
        }
    }

    /// Returns whether the embedded UI currently expects keyboard input (a
    /// widget has keyboard focus or a modal overlay such as a launcher is open).
    #[must_use]
    pub fn wants_keyboard(&self) -> bool {
        self.runtime.focused_widget().is_some() || self.runtime.has_modal_overlay()
    }

    /// Dispatches a normalized [`InputEvent`] into the retained widget tree.
    pub fn handle_input(&mut self, event: &InputEvent) -> EventStatus {
        let status = self.runtime.dispatch_event(event);
        if status == EventStatus::Handled || self.runtime.needs_redraw() {
            self.needs_frame = true;
        }
        status
    }

    /// Advances widget and style transitions by explicit `delta` without
    /// painting.
    ///
    /// Returns whether a new frame should be painted.
    pub fn tick(&mut self, delta: Duration) -> bool {
        let animating = self.runtime.tick(delta);
        if animating || self.runtime.needs_redraw() {
            self.needs_frame = true;
        }
        self.needs_frame
    }

    /// Sets whether the host output is currently presented/visible.
    ///
    /// Forwarding output visibility pauses purely visual animations while the
    /// output is off/DPMS-suspended and forces a full repaint on resume.
    pub fn set_presented(&mut self, presented: bool) {
        self.runtime.set_presented(presented);
        if presented {
            self.needs_frame = true;
        }
    }

    /// Returns whether a new frame needs to be painted.
    pub fn needs_redraw(&mut self) -> bool {
        self.needs_frame || self.runtime.needs_redraw()
    }

    /// Returns how long the host should wait before ticking/painting again, or
    /// `None` when completely idle.
    pub fn next_frame_in(&mut self) -> Option<Duration> {
        if self.needs_redraw() {
            Some(Duration::ZERO)
        } else {
            self.runtime.next_frame_in()
        }
    }

    /// Paints a frame unconditionally and returns the resulting
    /// [`EmbeddedFrame`].
    #[must_use]
    pub fn paint(&mut self) -> EmbeddedFrame {
        let display_list = self.runtime.paint_display_list();
        let damage = if self.has_painted {
            self.runtime.frame_damage()
        } else {
            FrameDamage::Full
        };
        self.has_painted = true;
        self.needs_frame = false;
        let _ = self.runtime.take_redraw_request();
        let window_commands = self.runtime.take_window_commands();
        for command in &window_commands {
            if let WindowCommand::SetCursor(icon) = *command {
                self.cursor = Some(icon);
            }
        }
        let next_frame_in = self.runtime.next_frame_in();
        EmbeddedFrame {
            display_list,
            damage,
            scale_factor: self.scale_factor,
            cursor: self.cursor,
            window_commands,
            next_frame_in,
        }
    }

    /// Paints a frame only if input, time, resize, or property changes dirtied
    /// the UI; returns `None` when idle.
    #[must_use]
    pub fn paint_if_needed(&mut self) -> Option<EmbeddedFrame> {
        if self.needs_redraw() {
            Some(self.paint())
        } else {
            None
        }
    }

    /// Shared access to the underlying [`UiRuntime`].
    #[must_use]
    pub const fn runtime(&self) -> &UiRuntime {
        &self.runtime
    }

    /// Mutable access to the underlying [`UiRuntime`].
    pub const fn runtime_mut(&mut self) -> &mut UiRuntime {
        &mut self.runtime
    }

    /// Consumes the host and returns the underlying [`UiRuntime`].
    #[must_use]
    pub fn into_runtime(self) -> UiRuntime {
        self.runtime
    }
}

fn sanitize_scale_factor(scale_factor: f32) -> f32 {
    if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use std::any::Any;
    use std::cell::Cell;
    use std::rc::Rc;

    use drawen_core::{
        Color, Constraints, InputEvent, Modifiers, Point, PointerButton, PointerButtons,
        PointerEvent, PointerId, Rect, Size,
    };
    use drawen_render::PaintContext;

    use super::*;
    use crate::{ChildLayout, EventContext, LayoutContext, LayoutResult, UiEnvironment, Widget};

    /// Hit-test-transparent full-screen shell root (mirrors `Stack` / compositor shell).
    struct TransparentShellRoot {
        child_rect: Rect,
    }

    impl Widget for TransparentShellRoot {
        fn as_any(&self) -> &dyn Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn Any {
            self
        }

        fn layout(
            &mut self,
            context: &mut LayoutContext<'_>,
            constraints: Constraints,
        ) -> LayoutResult {
            let size = constraints.available_size();
            let mut children = Vec::new();
            if context.child_count() > 0 {
                let child_constraints =
                    Constraints::tight(self.child_rect.size).unwrap_or(Constraints::ZERO);
                if let Ok((child_id, _)) = context.layout_child(0, child_constraints) {
                    children.push(ChildLayout::new(child_id, self.child_rect.origin));
                }
            }
            LayoutResult::with_children(size, children)
        }

        fn paint(
            &self,
            _context: &mut PaintContext<'_>,
            _environment: &UiEnvironment,
            _bounds: Rect,
        ) {
        }

        fn participates_in_hit_test(&self) -> bool {
            false
        }
    }

    struct ClickableBar {
        clicks: Rc<Cell<u32>>,
    }

    impl Widget for ClickableBar {
        fn as_any(&self) -> &dyn Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn Any {
            self
        }

        fn layout(
            &mut self,
            _context: &mut LayoutContext<'_>,
            constraints: Constraints,
        ) -> LayoutResult {
            LayoutResult::new(constraints.available_size())
        }

        fn paint(
            &self,
            context: &mut PaintContext<'_>,
            _environment: &UiEnvironment,
            bounds: Rect,
        ) {
            context.fill_rect(bounds, Color::rgba8(24, 28, 36, 230));
        }

        fn handle_event(
            &mut self,
            context: &mut EventContext<'_>,
            event: &InputEvent,
        ) -> EventStatus {
            if matches!(
                event,
                InputEvent::PointerDown(PointerEvent {
                    button: Some(PointerButton::Primary),
                    ..
                })
            ) {
                self.clicks.set(self.clicks.get() + 1);
                context.request_redraw();
                return EventStatus::Handled;
            }
            EventStatus::Ignored
        }
    }

    #[test]
    fn embedded_host_hit_tests_shell_vs_passthrough_and_paints_on_demand() {
        let clicks = Rc::new(Cell::new(0));
        let bar_rect = Rect::new(Point::ZERO, Size::new(800.0, 32.0).unwrap());
        let mut runtime = UiRuntime::new(TransparentShellRoot {
            child_rect: bar_rect,
        });
        let _bar = runtime
            .append_child(
                runtime.root(),
                ClickableBar {
                    clicks: Rc::clone(&clicks),
                },
            )
            .unwrap();

        let mut host = EmbeddedHost::new(runtime, Size::new(800.0, 600.0).unwrap(), 2.0);

        // First frame must paint in full.
        let frame = host.paint_if_needed().expect("initial frame");
        assert_eq!(frame.damage, FrameDamage::Full);
        assert_eq!(frame.scale_factor, 2.0);
        assert!(!frame.display_list.is_empty());

        // Idle frame returns None (zero wasted work).
        assert!(host.paint_if_needed().is_none());
        assert_eq!(host.next_frame_in(), None);

        // Hit-test distinguishes top bar vs transparent client window area.
        assert!(host.hit_test(Point::new(100.0, 16.0)));
        assert!(!host.hit_test(Point::new(100.0, 200.0)));
        assert!(!host.wants_keyboard());

        // Click on top bar is handled and marks redraw.
        let click = InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(0),
            position: Point::new(100.0, 16.0),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            pointer_type: drawen_core::PointerType::Mouse,
            pressure: 1.0,
            click_count: 1,
        });
        assert_eq!(host.handle_input(&click), EventStatus::Handled);
        assert_eq!(clicks.get(), 1);
        assert!(host.needs_redraw());
        assert!(host.paint_if_needed().is_some());

        // Resize invalidates and paints at the new size.
        host.resize(Size::new(1280.0, 720.0).unwrap(), 1.5);
        assert_eq!(host.size(), Size::new(1280.0, 720.0).unwrap());
        assert_eq!(host.scale_factor(), 1.5);
        let resized = host.paint_if_needed().expect("resized frame");
        assert_eq!(resized.damage, FrameDamage::Full);
        assert_eq!(resized.scale_factor, 1.5);
    }

    #[test]
    fn shared_ui_context_propagates_theme_across_multiple_shell_hosts_and_input_region() {
        use std::sync::Arc;

        use crate::{DarkTheme, LightTheme, SharedUiContext};

        let shared = SharedUiContext::new(LightTheme);

        // Two independent shell runtimes (e.g. monitor bar + OSD) sharing one context.
        let bar_rect = Rect::new(Point::ZERO, Size::new(800.0, 32.0).unwrap());
        let mut rt_bar = UiRuntime::with_shared(
            TransparentShellRoot {
                child_rect: bar_rect,
            },
            &shared,
        );
        rt_bar
            .append_child(
                rt_bar.root(),
                ClickableBar {
                    clicks: Rc::new(Cell::new(0)),
                },
            )
            .unwrap();

        let osd_rect = Rect::new(Point::new(300.0, 500.0), Size::new(200.0, 48.0).unwrap());
        let mut rt_osd = UiRuntime::with_shared(
            TransparentShellRoot {
                child_rect: osd_rect,
            },
            &shared,
        );
        rt_osd
            .append_child(
                rt_osd.root(),
                ClickableBar {
                    clicks: Rc::new(Cell::new(0)),
                },
            )
            .unwrap();

        let mut bar_host = EmbeddedHost::new(rt_bar, Size::new(800.0, 600.0).unwrap(), 1.0);
        let mut osd_host = EmbeddedHost::new(rt_osd, Size::new(800.0, 600.0).unwrap(), 1.0);

        // Both hosts share the exact same Arc<dyn Theme> instance.
        assert!(Arc::ptr_eq(
            &bar_host.runtime().environment().theme_arc(),
            &osd_host.runtime().environment().theme_arc(),
        ));
        assert_eq!(bar_host.input_region(), vec![bar_rect]);
        assert_eq!(osd_host.input_region(), vec![osd_rect]);

        // Initial paint clears dirty flags.
        let _ = bar_host.paint();
        let _ = osd_host.paint();
        assert!(!bar_host.sync_shared(&shared));
        assert!(!osd_host.sync_shared(&shared));

        // Live theme switch (e.g. Omarchy colors.toml reload) propagates to every host.
        shared.set_theme(DarkTheme);
        assert!(bar_host.sync_shared(&shared));
        assert!(osd_host.sync_shared(&shared));
        assert!(bar_host.needs_redraw());
        assert!(osd_host.needs_redraw());
        assert!(Arc::ptr_eq(
            &bar_host.runtime().environment().theme_arc(),
            &osd_host.runtime().environment().theme_arc(),
        ));
        // Second sync is an O(1) no-op.
        assert!(!bar_host.sync_shared(&shared));
        assert!(!osd_host.sync_shared(&shared));
    }
}
