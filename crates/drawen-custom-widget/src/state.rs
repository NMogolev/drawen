use drawen_core::{InputEvent, PointerButton};

use crate::context::EventCtx;

/// Outcome returned by [`PressTracker::handle`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PressOutcome {
    /// The event did not affect press or hover state.
    #[default]
    None,
    /// Hover or press visual state changed; redraw is recommended.
    Changed,
    /// A primary pointer press completed inside bounds; emit the click signal.
    Activated,
}

/// Small, capture-safe hover/press state machine for clickable custom widgets.
///
/// Handles `PointerEnter`, `PointerLeave`, `PointerMove`, `PointerDown`,
/// `PointerUp`, and `PointerCancel` on the target phase, keeping pointer
/// capture and release strictly balanced and ignoring secondary pointers while
/// one pointer is already captured.
///
/// Focus requests are opt-in via [`Self::with_focusable`]: by default the
/// tracker never calls `ctx.request_focus()`, because Drawen's runtime clears
/// focus from other controls when a non-focusable widget requests focus.
#[derive(Clone, Copy, Debug, Default)]
pub struct PressTracker {
    hovered: bool,
    pressed: bool,
    focusable: bool,
    captured: Option<drawen_core::PointerId>,
}

impl PressTracker {
    /// Creates an idle, non-focus-requesting press tracker.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            hovered: false,
            pressed: false,
            focusable: false,
            captured: None,
        }
    }

    /// Configures whether primary `PointerDown` requests keyboard focus.
    ///
    /// Enable this only on widgets whose `accepts_focus()` returns `true`.
    #[must_use]
    pub const fn with_focusable(mut self, focusable: bool) -> Self {
        self.focusable = focusable;
        self
    }

    /// Updates whether primary `PointerDown` requests keyboard focus.
    pub fn set_focusable(&mut self, focusable: bool) {
        self.focusable = focusable;
    }

    /// Returns whether the pointer is currently inside the widget.
    #[must_use]
    pub const fn is_hovered(&self) -> bool {
        self.hovered
    }

    /// Returns whether a primary press is currently active inside the widget.
    #[must_use]
    pub const fn is_pressed(&self) -> bool {
        self.pressed
    }

    /// Returns whether a pointer is currently captured by this tracker.
    #[must_use]
    pub const fn is_captured(&self) -> bool {
        self.captured.is_some()
    }

    /// Clears local hover, press, and capture bookkeeping without touching the
    /// runtime.
    ///
    /// Use this only outside an event handler; inside an event handler prefer
    /// [`Self::reset_with`] so the runtime's pointer capture is also released.
    pub fn reset(&mut self) {
        self.hovered = false;
        self.pressed = false;
        self.captured = None;
    }

    /// Releases any active pointer capture through `ctx` and clears hover and
    /// press state.
    pub fn reset_with(&mut self, ctx: &mut EventCtx<'_, '_>) {
        if let Some(pointer_id) = self.captured.take() {
            ctx.release_pointer(pointer_id);
        }
        self.hovered = false;
        self.pressed = false;
    }

    /// Processes a pointer event in target phase, managing capture and release.
    pub fn handle(
        &mut self,
        ctx: &mut EventCtx<'_, '_>,
        event: &InputEvent,
        enabled: bool,
    ) -> PressOutcome {
        if !ctx.is_target() {
            return PressOutcome::None;
        }
        match event {
            InputEvent::PointerEnter(_) => {
                if self.hovered || self.captured.is_some() {
                    PressOutcome::None
                } else {
                    self.hovered = true;
                    ctx.request_redraw();
                    PressOutcome::Changed
                }
            }
            InputEvent::PointerLeave(_) => {
                if self.hovered && self.captured.is_none() {
                    self.hovered = false;
                    ctx.request_redraw();
                    PressOutcome::Changed
                } else {
                    PressOutcome::None
                }
            }
            InputEvent::PointerMove(pointer) if self.captured == Some(pointer.pointer_id) => {
                let inside = ctx.contains(pointer.position);
                let next_pressed = inside && enabled;
                if self.hovered == inside && self.pressed == next_pressed {
                    PressOutcome::None
                } else {
                    self.hovered = inside;
                    self.pressed = next_pressed;
                    ctx.request_redraw();
                    PressOutcome::Changed
                }
            }
            InputEvent::PointerDown(pointer)
                if enabled
                    && self.captured.is_none()
                    && pointer.button == Some(PointerButton::Primary) =>
            {
                self.pressed = true;
                self.hovered = true;
                self.captured = Some(pointer.pointer_id);
                ctx.capture_pointer(pointer.pointer_id);
                if self.focusable {
                    ctx.request_focus();
                }
                ctx.request_redraw();
                PressOutcome::Changed
            }
            InputEvent::PointerUp(pointer)
                if pointer.button == Some(PointerButton::Primary)
                    && self.captured == Some(pointer.pointer_id) =>
            {
                let inside = ctx.contains(pointer.position);
                let activate = self.pressed && enabled && inside;
                self.pressed = false;
                self.hovered = inside;
                self.captured = None;
                ctx.release_pointer(pointer.pointer_id);
                ctx.request_redraw();
                if activate {
                    PressOutcome::Activated
                } else {
                    PressOutcome::Changed
                }
            }
            InputEvent::PointerCancel(pointer) if self.captured == Some(pointer.pointer_id) => {
                self.pressed = false;
                self.hovered = false;
                self.captured = None;
                ctx.release_pointer(pointer.pointer_id);
                ctx.request_redraw();
                PressOutcome::Changed
            }
            _ => PressOutcome::None,
        }
    }
}
