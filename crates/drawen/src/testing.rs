//! Ergonomic headless test driver for Drawen widget trees.
//!
//! [`TestHarness`] wraps a [`UiRuntime`] and the deterministic
//! [`SoftwareRenderer`] so unit and integration tests can click widgets by
//! coordinate, [`WidgetId`], or visible label, type text, press keys, advance
//! animations, and render or diff RGBA frames without opening a native window
//! or constructing verbose input events by hand.
//!
//! # Example
//!
//! ```
//! use std::{cell::Cell, rc::Rc};
//! use drawen::{prelude::*, testing::TestHarness};
//!
//! let clicked = Rc::new(Cell::new(false));
//! let clicked_ref = Rc::clone(&clicked);
//! let mut harness = TestHarness::build(Container::new(), Size::new(240.0, 80.0), |root| {
//!     root.add_with(Button::labeled("Submit"), |btn| {
//!         btn.on(Button::activated, move |()| clicked_ref.set(true));
//!     });
//! });
//!
//! assert!(harness.click_text("Submit"));
//! assert!(clicked.get());
//! ```

use std::time::Duration;

use drawen_core::{
    Color, InputEvent, Key, KeyCode, KeyEvent, Modifiers, NamedKey, Point, PointerButton,
    PointerButtons, PointerEvent, PointerId, PointerType, Rect, Size, WheelDelta, WheelEvent,
    WidgetId,
};
use drawen_render::{DisplayList, PaintContext};
use drawen_software::{PixelBuffer, RenderError, SoftwareRenderer};
use drawen_ui::{EventStatus, NodeScope, UiRuntime, Widget};

/// Summary of pixel differences between two rendered [`PixelBuffer`] frames.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SnapshotDiff {
    /// Number of pixels whose RGBA channels differ.
    pub differing_pixels: usize,
    /// Total pixel count in the compared frames.
    pub total_pixels: usize,
    /// Maximum per-channel absolute difference across all pixels.
    pub max_channel_delta: u8,
}

impl SnapshotDiff {
    /// Returns `true` when both buffers are byte-for-byte identical.
    #[must_use]
    pub const fn is_identical(&self) -> bool {
        self.differing_pixels == 0
    }

    /// Returns `true` when every channel delta is at most `max_channel_delta`
    /// and at most `max_differing_pixels` pixels differ.
    #[must_use]
    pub const fn within_tolerance(
        &self,
        max_channel_delta: u8,
        max_differing_pixels: usize,
    ) -> bool {
        self.max_channel_delta <= max_channel_delta && self.differing_pixels <= max_differing_pixels
    }
}

/// Compares two [`PixelBuffer`] frames pixel by pixel.
///
/// Returns `None` if the buffers have different dimensions.
#[must_use]
pub fn diff_buffers(actual: &PixelBuffer, expected: &PixelBuffer) -> Option<SnapshotDiff> {
    if actual.width() != expected.width() || actual.height() != expected.height() {
        return None;
    }
    let a = actual.pixels();
    let e = expected.pixels();
    let total_pixels = a.len();
    let mut differing_pixels = 0usize;
    let mut max_channel_delta = 0u8;
    for (pa, pe) in a.iter().zip(e.iter()) {
        let deltas = [
            pa.red.abs_diff(pe.red),
            pa.green.abs_diff(pe.green),
            pa.blue.abs_diff(pe.blue),
            pa.alpha.abs_diff(pe.alpha),
        ];
        let max_d = deltas.into_iter().max().unwrap_or(0);
        if max_d > 0 {
            differing_pixels += 1;
            if max_d > max_channel_delta {
                max_channel_delta = max_d;
            }
        }
    }
    Some(SnapshotDiff {
        differing_pixels,
        total_pixels,
        max_channel_delta,
    })
}

/// Headless driver for testing Drawen widget trees without a native window.
pub struct TestHarness {
    runtime: UiRuntime,
    size: Size,
    scale_factor: f32,
    clear_color: Color,
    cursor: Point,
    buttons: PointerButtons,
    modifiers: Modifiers,
}

impl TestHarness {
    /// Creates a test harness for `runtime` at logical `size`, running the
    /// initial layout immediately.
    #[must_use]
    pub fn new(mut runtime: UiRuntime, size: Size) -> Self {
        let _ = runtime.resize(size);
        Self {
            runtime,
            size,
            scale_factor: 1.0,
            clear_color: Color::TRANSPARENT,
            cursor: Point::ZERO,
            buttons: PointerButtons::NONE,
            modifiers: Modifiers::NONE,
        }
    }

    /// Builds a [`UiRuntime`] from `root` and wraps it in a [`TestHarness`] at
    /// logical `size`.
    #[must_use]
    pub fn build<W: Widget + 'static>(
        root: W,
        size: Size,
        build: impl FnOnce(&mut NodeScope<'_, W>),
    ) -> Self {
        Self::new(UiRuntime::build(root, build), size)
    }

    /// Sets the logical-to-physical scale factor used for layout and software
    /// rendering.
    #[must_use]
    pub fn with_scale_factor(mut self, scale_factor: f32) -> Self {
        if scale_factor.is_finite() && scale_factor > 0.0 {
            self.scale_factor = scale_factor;
            self.runtime
                .environment_mut()
                .set_scale_factor(scale_factor);
            let _ = self.runtime.resize(self.size);
        }
        self
    }

    /// Sets the clear color used by [`Self::render`] and [`Self::render_rgba`].
    #[must_use]
    pub const fn with_clear_color(mut self, color: Color) -> Self {
        self.clear_color = color;
        self
    }

    /// Returns a shared reference to the underlying [`UiRuntime`].
    #[must_use]
    pub const fn runtime(&self) -> &UiRuntime {
        &self.runtime
    }

    /// Returns a mutable reference to the underlying [`UiRuntime`].
    pub const fn runtime_mut(&mut self) -> &mut UiRuntime {
        &mut self.runtime
    }

    /// Returns the current logical viewport size.
    #[must_use]
    pub const fn size(&self) -> Size {
        self.size
    }

    /// Resizes the logical viewport and lays out the widget tree.
    pub fn resize(&mut self, size: Size) {
        self.size = size;
        let _ = self.runtime.resize(size);
    }

    /// Re-runs layout at the current viewport size.
    pub fn layout(&mut self) {
        let _ = self.runtime.resize(self.size);
    }

    /// Returns the laid-out window-space bounds of `id`, if mounted.
    #[must_use]
    pub fn bounds(&self, id: WidgetId) -> Option<Rect> {
        self.runtime.bounds(id)
    }

    /// Finds the first node in the semantic tree whose accessible label or
    /// textual value matches `text`.
    #[must_use]
    pub fn find_by_text(&self, text: &str) -> Option<WidgetId> {
        let tree = self.runtime.semantic_tree();
        tree.nodes().iter().find_map(|node| {
            if node.label() == Some(text) || node.value() == Some(text) {
                Some(node.id())
            } else {
                None
            }
        })
    }

    /// Sets the active keyboard modifiers for subsequent pointer and key
    /// events.
    pub fn set_modifiers(&mut self, modifiers: Modifiers) {
        self.modifiers = modifiers;
        let _ = self
            .runtime
            .dispatch_event(&InputEvent::ModifiersChanged(modifiers));
    }

    /// Moves the primary pointer to `position`.
    pub fn move_to(&mut self, position: Point) -> EventStatus {
        self.cursor = position;
        self.dispatch_pointer(
            InputEvent::PointerMove,
            position,
            None,
            if self.buttons.is_empty() { 0.0 } else { 1.0 },
            0,
        )
    }

    /// Presses `button` at `position`.
    pub fn pointer_down(&mut self, position: Point, button: PointerButton) -> EventStatus {
        self.cursor = position;
        self.buttons.insert(button);
        self.dispatch_pointer(InputEvent::PointerDown, position, Some(button), 1.0, 1)
    }

    /// Releases `button` at `position`.
    pub fn pointer_up(&mut self, position: Point, button: PointerButton) -> EventStatus {
        self.cursor = position;
        self.buttons.remove(button);
        self.dispatch_pointer(InputEvent::PointerUp, position, Some(button), 0.0, 1)
    }

    /// Moves to `position` and performs a primary click (press + release).
    pub fn click(&mut self, position: Point) -> EventStatus {
        let _ = self.move_to(position);
        let down = self.pointer_down(position, PointerButton::Primary);
        let up = self.pointer_up(position, PointerButton::Primary);
        merge_status(down, up)
    }

    /// Moves to `position` and performs a primary double-click.
    pub fn double_click(&mut self, position: Point) -> EventStatus {
        let first = self.click(position);
        self.buttons.insert(PointerButton::Primary);
        let down = self.dispatch_pointer(
            InputEvent::PointerDown,
            position,
            Some(PointerButton::Primary),
            1.0,
            2,
        );
        self.buttons.remove(PointerButton::Primary);
        let up = self.dispatch_pointer(
            InputEvent::PointerUp,
            position,
            Some(PointerButton::Primary),
            0.0,
            2,
        );
        merge_status(first, merge_status(down, up))
    }

    /// Moves to `position` and performs a secondary (right) click.
    pub fn right_click(&mut self, position: Point) -> EventStatus {
        let _ = self.move_to(position);
        let down = self.pointer_down(position, PointerButton::Secondary);
        let up = self.pointer_up(position, PointerButton::Secondary);
        merge_status(down, up)
    }

    /// Drags the primary pointer from `from` to `to` (press, move, release).
    pub fn drag(&mut self, from: Point, to: Point) -> EventStatus {
        let down = self.pointer_down(from, PointerButton::Primary);
        let mv = self.move_to(to);
        let up = self.pointer_up(to, PointerButton::Primary);
        merge_status(down, merge_status(mv, up))
    }

    /// Clicks the center of `id`'s laid-out bounds. Returns `false` if `id` is
    /// not mounted or has empty bounds.
    pub fn click_widget(&mut self, id: WidgetId) -> bool {
        let Some(rect) = self.runtime.bounds(id) else {
            return false;
        };
        if rect.is_empty() {
            return false;
        }
        let center = Point::new(
            rect.origin.x + rect.size.width() * 0.5,
            rect.origin.y + rect.size.height() * 0.5,
        );
        let _ = self.click(center);
        true
    }

    /// Finds a widget by accessible label or text value and clicks its center.
    /// Returns `false` if no matching widget is found or its bounds are empty.
    pub fn click_text(&mut self, text: &str) -> bool {
        let Some(id) = self.find_by_text(text) else {
            return false;
        };
        self.click_widget(id)
    }

    /// Dispatches a mouse-wheel scroll in line units at `position`.
    pub fn scroll(&mut self, position: Point, delta_lines: Point) -> EventStatus {
        self.cursor = position;
        self.runtime.dispatch_event(&InputEvent::Wheel(WheelEvent {
            position,
            delta: WheelDelta::Lines(delta_lines),
            modifiers: self.modifiers,
        }))
    }

    /// Presses and releases `key` using the harness's current modifiers.
    pub fn press_key(&mut self, key: Key) -> EventStatus {
        let event = KeyEvent {
            key,
            code: KeyCode::Unidentified,
            modifiers: self.modifiers,
            repeat: false,
        };
        let down = self
            .runtime
            .dispatch_event(&InputEvent::KeyDown(event.clone()));
        let up = self.runtime.dispatch_event(&InputEvent::KeyUp(event));
        merge_status(down, up)
    }

    /// Presses and releases a [`NamedKey`] using the harness's current
    /// modifiers.
    pub fn press_named(&mut self, key: NamedKey) -> EventStatus {
        self.press_key(Key::Named(key))
    }

    /// Presses and releases `key` with temporary `modifiers`, restoring the
    /// previous modifier state afterward.
    pub fn press_shortcut(&mut self, modifiers: Modifiers, key: Key) -> EventStatus {
        let previous = self.modifiers;
        self.modifiers = modifiers;
        let status = self.press_key(key);
        self.modifiers = previous;
        status
    }

    /// Dispatches committed text input to the currently focused widget.
    pub fn type_text(&mut self, text: impl Into<String>) -> EventStatus {
        self.runtime
            .dispatch_event(&InputEvent::TextInput(text.into()))
    }

    /// Advances animations and media clocks by `delta`, returning `true` when
    /// a redraw was requested.
    pub fn advance(&mut self, delta: Duration) -> bool {
        self.runtime.tick(delta)
    }

    /// Advances the runtime by `frames` steps of `frame_delta` each.
    pub fn advance_frames(&mut self, frames: usize, frame_delta: Duration) {
        for _ in 0..frames {
            let _ = self.runtime.tick(frame_delta);
        }
    }

    /// Lays out (if needed) and records the current [`DisplayList`].
    #[must_use]
    pub fn paint(&mut self) -> DisplayList {
        self.runtime.paint_display_list()
    }

    /// Paints the current frame into a deterministic RGBA8 [`PixelBuffer`].
    ///
    /// # Errors
    ///
    /// Returns [`RenderError`] if the display list contains invalid commands.
    ///
    /// # Panics
    ///
    /// Panics if the computed pixel buffer dimensions are invalid (unreachable
    /// because both width and height are clamped to at least `1`).
    pub fn render(&mut self) -> Result<PixelBuffer, RenderError> {
        let display_list = if self.clear_color == Color::TRANSPARENT {
            self.paint()
        } else {
            let mut list = DisplayList::new();
            let mut paint = PaintContext::new(&mut list);
            paint.fill_rect(Rect::new(Point::ZERO, self.size), self.clear_color);
            let _ = self.runtime.paint(&mut paint);
            list
        };
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let width = ((self.size.width() * self.scale_factor).round() as u32).max(1);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let height = ((self.size.height() * self.scale_factor).round() as u32).max(1);
        let mut buffer = PixelBuffer::new(width, height).expect("non-zero pixel buffer dimensions");
        SoftwareRenderer.render_with_scale_factor(&display_list, &mut buffer, self.scale_factor)?;
        Ok(buffer)
    }

    /// Paints the current frame and returns its tightly packed RGBA8 bytes.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError`] if the display list contains invalid commands.
    pub fn render_rgba(&mut self) -> Result<Vec<u8>, RenderError> {
        let buffer = self.render()?;
        let mut bytes = Vec::with_capacity(buffer.pixels().len() * 4);
        for p in buffer.pixels() {
            bytes.extend_from_slice(&[p.red, p.green, p.blue, p.alpha]);
        }
        Ok(bytes)
    }

    fn dispatch_pointer(
        &mut self,
        wrap: fn(PointerEvent) -> InputEvent,
        position: Point,
        button: Option<PointerButton>,
        pressure: f32,
        click_count: u8,
    ) -> EventStatus {
        self.runtime.dispatch_event(&wrap(PointerEvent {
            pointer_id: PointerId(0),
            position,
            button,
            buttons: self.buttons.clone(),
            modifiers: self.modifiers,
            pointer_type: PointerType::Mouse,
            pressure,
            click_count,
        }))
    }
}

const fn merge_status(a: EventStatus, b: EventStatus) -> EventStatus {
    if a.is_handled() || b.is_handled() {
        EventStatus::Handled
    } else {
        EventStatus::Ignored
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc, time::Duration};

    use crate::prelude::*;

    use super::{TestHarness, diff_buffers};

    #[test]
    fn clicks_buttons_by_text_and_widget_id_and_types_into_text_field() {
        let clicks = Rc::new(Cell::new(0u32));
        let clicks_ref = Rc::clone(&clicks);
        let mut button_id = None;
        let mut field_id = None;
        let field = TextField::new();
        let text_prop = field.text();

        let mut harness = TestHarness::build(
            Column::new().with_gap(8.0),
            Size::new(260.0, 120.0),
            |col| {
                button_id = Some(col.add_with(Button::labeled("Submit"), |btn| {
                    btn.on(Button::activated, move |()| {
                        clicks_ref.set(clicks_ref.get() + 1);
                    });
                }));
                field_id = Some(col.add(field));
            },
        );

        assert!(harness.click_text("Submit"));
        assert_eq!(clicks.get(), 1);

        assert!(harness.click_widget(button_id.expect("button id")));
        assert_eq!(clicks.get(), 2);

        assert!(harness.click_widget(field_id.expect("field id")));
        let _ = harness.type_text("hello");
        assert_eq!(text_prop.get(), "hello");

        let _ = harness.press_named(crate::NamedKey::Backspace);
        assert_eq!(text_prop.get(), "hell");

        harness.advance_frames(3, Duration::from_millis(16));
    }

    #[test]
    fn renders_deterministic_frames_and_computes_snapshot_diff() {
        let mut a = TestHarness::build(
            Container::new().with_background(Color::rgba8(20, 40, 60, 255)),
            Size::new(32.0, 16.0),
            |_| {},
        );
        let mut b = TestHarness::build(
            Container::new().with_background(Color::rgba8(20, 40, 60, 255)),
            Size::new(32.0, 16.0),
            |_| {},
        );
        let mut c = TestHarness::build(
            Container::new().with_background(Color::rgba8(25, 40, 60, 255)),
            Size::new(32.0, 16.0),
            |_| {},
        );

        let buf_a = a.render().expect("render a");
        let buf_b = b.render().expect("render b");
        let buf_c = c.render().expect("render c");

        let same = diff_buffers(&buf_a, &buf_b).expect("same dimensions");
        assert!(same.is_identical());
        assert_eq!(same.total_pixels, 32 * 16);

        let diff = diff_buffers(&buf_a, &buf_c).expect("same dimensions");
        assert!(!diff.is_identical());
        assert_eq!(diff.differing_pixels, 32 * 16);
        assert_eq!(diff.max_channel_delta, 5);
        assert!(diff.within_tolerance(5, 32 * 16));
        assert!(!diff.within_tolerance(4, 32 * 16));

        let rgba = a.render_rgba().expect("render rgba");
        assert_eq!(rgba.len(), 32 * 16 * 4);
    }
}
