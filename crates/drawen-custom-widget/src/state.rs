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
/// Handles `PointerEnter`, `PointerLeave`, `PointerDown`, `PointerUp`, and
/// `PointerCancel` on the target phase, keeping pointer capture and release
/// strictly balanced.
#[derive(Clone, Copy, Debug, Default)]
pub struct PressTracker {
    hovered: bool,
    pressed: bool,
    captured: Option<drawen_core::PointerId>,
}

impl PressTracker {
    /// Creates an idle press tracker.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            hovered: false,
            pressed: false,
            captured: None,
        }
    }

    /// Returns whether the pointer is currently inside the widget.
    #[must_use]
    pub const fn is_hovered(&self) -> bool {
        self.hovered
    }

    /// Returns whether a primary press is currently active.
    #[must_use]
    pub const fn is_pressed(&self) -> bool {
        self.pressed
    }

    /// Resets hover and press state (for example when a control is disabled).
    pub fn reset(&mut self) {
        self.hovered = false;
        self.pressed = false;
        self.captured = None;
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
                if self.hovered {
                    PressOutcome::None
                } else {
                    self.hovered = true;
                    ctx.request_redraw();
                    PressOutcome::Changed
                }
            }
            InputEvent::PointerLeave(_) => {
                if self.hovered && !self.pressed {
                    self.hovered = false;
                    ctx.request_redraw();
                    PressOutcome::Changed
                } else {
                    PressOutcome::None
                }
            }
            InputEvent::PointerDown(pointer)
                if enabled && pointer.button == Some(PointerButton::Primary) =>
            {
                self.pressed = true;
                self.hovered = true;
                self.captured = Some(pointer.pointer_id);
                ctx.capture_pointer(pointer.pointer_id);
                ctx.request_focus();
                ctx.request_redraw();
                PressOutcome::Changed
            }
            InputEvent::PointerUp(pointer)
                if pointer.button == Some(PointerButton::Primary)
                    && self.captured == Some(pointer.pointer_id) =>
            {
                let activate = self.pressed && enabled && ctx.contains(pointer.position);
                self.pressed = false;
                self.hovered = ctx.contains(pointer.position);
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
