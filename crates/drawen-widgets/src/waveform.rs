//! An audio amplitude waveform widget with playhead cursor and range selection.

use std::cell::RefCell;
use std::rc::Rc;

use drawen_core::{
    Constraints, InputEvent, Key, Modifiers, NamedKey, Point, PointerButton, PointerId, Rect, Size,
};
use drawen_render::PaintContext;
use drawen_ui::{
    Accessibility, AccessibilityRole, AccessibilityState, DssStyle, EventContext, EventPhase,
    EventStatus, LayoutContext, LayoutResult, Property, PropertyRegistration, Signal, StyleTarget,
    UiEnvironment, Widget,
};

const DEFAULT_WIDTH: f32 = 420.0;
const DEFAULT_HEIGHT: f32 = 72.0;
const BAR_GAP: f32 = 1.5;
const MIN_BAR_HEIGHT: f32 = 2.0;
const DRAG_SELECT_THRESHOLD: f32 = 4.0;
const PLAYHEAD_WIDTH: f32 = 2.0;

/// A UI-thread handle for updating the amplitude peaks of a retained [`Waveform`].
///
/// Write through the handle and call `UiRuntime::invalidate_paint`.
#[derive(Clone)]
pub struct WaveformHandle {
    peaks: Rc<RefCell<Vec<f32>>>,
}

impl WaveformHandle {
    /// Replaces the normalized peak amplitudes (each clamped to `0.0..=1.0`).
    pub fn set_peaks(&self, peaks: Vec<f32>) {
        let normalized = peaks.into_iter().map(normalize_unit).collect();
        *self.peaks.borrow_mut() = normalized;
    }

    /// Downsamples raw audio `samples` (typically `-1.0..=1.0`) into `bins`
    /// peak-amplitude bars.
    pub fn set_samples(&self, samples: &[f32], bins: usize) {
        let bins = bins.max(1);
        if samples.is_empty() {
            self.peaks.borrow_mut().clear();
            return;
        }
        let mut out = Vec::with_capacity(bins);
        let len = samples.len();
        for bin in 0..bins {
            let start = bin * len / bins;
            let end = ((bin + 1) * len / bins).max(start + 1).min(len);
            let peak = samples[start..end]
                .iter()
                .map(|s| if s.is_finite() { s.abs() } else { 0.0 })
                .fold(0.0_f32, f32::max)
                .clamp(0.0, 1.0);
            out.push(peak);
        }
        *self.peaks.borrow_mut() = out;
    }

    /// Returns the number of amplitude bars currently stored.
    #[must_use]
    pub fn len(&self) -> usize {
        self.peaks.borrow().len()
    }

    /// Returns whether no peaks are loaded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.peaks.borrow().is_empty()
    }
}

#[derive(Clone, Copy)]
struct DragState {
    pointer: PointerId,
    anchor_x: f32,
    anchor_t: f32,
    selecting: bool,
}

/// An interactive audio amplitude envelope with a playhead cursor and optional
/// range selection, designed to pair with `AudioPlayer`.
///
/// Clicking seeks the normalized [`Self::position`] (`0.0..=1.0`) and emits
/// [`Self::seeked`]. Dragging across the waveform selects an ordered range
/// `(start, end)` in `0.0..=1.0` and emits [`Self::selection_changed`].
/// `Escape` clears the selection; `ArrowLeft`/`ArrowRight` nudge the playhead.
pub struct Waveform {
    peaks: Rc<RefCell<Vec<f32>>>,
    position: Property<f32>,
    selection: Property<Option<(f32, f32)>>,
    seeked: Signal<f32>,
    selection_changed: Signal<Option<(f32, f32)>>,
    drag: Option<DragState>,
    hovered_t: Option<f32>,
    focused: bool,
    size: Size,
    label: Option<String>,
}

impl Waveform {
    /// Creates a waveform over normalized peak amplitudes in `0.0..=1.0`.
    #[must_use]
    pub fn new(peaks: Vec<f32>) -> Self {
        let normalized = peaks.into_iter().map(normalize_unit).collect();
        Self {
            peaks: Rc::new(RefCell::new(normalized)),
            position: Property::normalized(0.0, normalize_unit),
            selection: Property::normalized(None, normalize_range),
            seeked: Signal::new(),
            selection_changed: Signal::new(),
            drag: None,
            hovered_t: None,
            focused: false,
            size: Size::ZERO,
            label: None,
        }
    }

    /// Creates a waveform by downsampling raw audio `samples` into `bins` bars.
    #[must_use]
    pub fn from_samples(samples: &[f32], bins: usize) -> Self {
        let wave = Self::new(Vec::new());
        wave.handle().set_samples(samples, bins);
        wave
    }

    /// Sets the initial normalized playhead position (`0.0..=1.0`).
    #[must_use]
    pub fn with_position(self, position: f32) -> Self {
        self.position.set(position);
        self
    }

    /// Sets the initial normalized selection range.
    #[must_use]
    pub fn with_selection(self, range: Option<(f32, f32)>) -> Self {
        self.selection.set(range);
        self
    }

    /// Sets an accessible label.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns a cloneable handle for updating peak data on the UI thread.
    #[must_use]
    pub fn handle(&self) -> WaveformHandle {
        WaveformHandle {
            peaks: Rc::clone(&self.peaks),
        }
    }

    /// Returns the shared normalized playhead property (`0.0..=1.0`).
    pub fn position(&self) -> Property<f32> {
        self.position.clone()
    }

    /// Sets the normalized playhead position without emitting [`Self::seeked`].
    pub fn set_position(&mut self, position: f32) {
        self.position.set(position);
    }

    /// Returns the shared normalized selection range property.
    pub fn selection(&self) -> Property<Option<(f32, f32)>> {
        self.selection.clone()
    }

    /// Sets the selection range without emitting [`Self::selection_changed`].
    pub fn set_selection(&mut self, range: Option<(f32, f32)>) {
        self.selection.set(range);
    }

    /// Returns a signal emitted when the user seeks to a new position.
    #[must_use]
    pub fn seeked(&self) -> Signal<f32> {
        self.seeked.clone()
    }

    /// Returns a signal emitted when the user changes or clears the range selection.
    #[must_use]
    pub fn selection_changed(&self) -> Signal<Option<(f32, f32)>> {
        self.selection_changed.clone()
    }

    fn t_at_x(&self, x: f32) -> f32 {
        if self.size.width() <= f32::EPSILON {
            0.0
        } else {
            (x / self.size.width()).clamp(0.0, 1.0)
        }
    }

    fn seek_user(&mut self, t: f32, context: &mut EventContext<'_>) {
        let clamped = normalize_unit(t);
        self.position.set(clamped);
        self.seeked.emit(&clamped);
        context.request_redraw();
    }

    fn select_user(&mut self, range: Option<(f32, f32)>, context: &mut EventContext<'_>) {
        let normalized = normalize_range(range);
        if self.selection.set(normalized) {
            self.selection_changed.emit(&normalized);
        }
        context.request_redraw();
    }
}

impl Default for Waveform {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl Widget for Waveform {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.paint(&self.position);
        properties.paint(&self.selection);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("waveform")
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
        let height = if max.height().is_finite() {
            max.height().min(DEFAULT_HEIGHT)
        } else {
            DEFAULT_HEIGHT
        };
        self.size = constraints.constrain(size(width, height));
        LayoutResult::new(self.size)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.paint_styled(context, environment, bounds, &DssStyle::default());
    }

    #[allow(clippy::cast_precision_loss)]
    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        let theme = environment.theme();
        let accent = style.accent_or(theme.accent());
        let radius = style.corner_radius_or(theme.corner_radius());
        let bg = style.background.unwrap_or_else(|| theme.surface());
        if !crate::glass::try_paint_glass_panel(context, bounds, radius, bg, theme) {
            context.fill_rounded_rect(bounds, radius, bg);
        }
        context.stroke_rounded_rect(
            bounds,
            crate::glass::glass_corners(radius, theme),
            if self.focused { 1.5 } else { 1.0 },
            if self.focused { accent } else { theme.border() },
        );

        let w = bounds.size.width();
        let h = bounds.size.height();
        let pos = self.position.get();

        // Range selection highlight band.
        if let Some((start, end)) = self.selection.get() {
            let sx = bounds.origin.x + start * w;
            let sw = ((end - start) * w).max(1.0);
            context.fill_rect(
                Rect::new(
                    Point::new(sx, bounds.origin.y + 1.0),
                    size(sw, (h - 2.0).max(0.0)),
                ),
                accent.with_alpha(0.16),
            );
        }

        // Center baseline.
        let mid_y = bounds.origin.y + h / 2.0;
        context.fill_rect(
            Rect::new(Point::new(bounds.origin.x, mid_y - 0.5), size(w, 1.0)),
            theme.border().with_alpha(0.45),
        );

        // Amplitude bars.
        let peaks = self.peaks.borrow();
        let count = peaks.len();
        if count > 0 {
            let pad_x = 6.0;
            let inner_w = (w - 2.0 * pad_x).max(1.0);
            let max_bar_h = (h - 12.0).max(MIN_BAR_HEIGHT);
            let step = inner_w / count as f32;
            let bar_w = (step - BAR_GAP).max(1.0);
            let unplayed = theme.muted_foreground().with_alpha(0.48);

            for (index, &amp) in peaks.iter().enumerate() {
                let frac = (index as f32 + 0.5) / count as f32;
                let bar_h = (amp * max_bar_h).max(MIN_BAR_HEIGHT);
                let x = bounds.origin.x + pad_x + index as f32 * step;
                let y = mid_y - bar_h / 2.0;
                let color = if frac <= pos { accent } else { unplayed };
                context.fill_rounded_rect(
                    Rect::new(Point::new(x, y), size(bar_w, bar_h)),
                    (bar_w / 2.0).min(2.0),
                    color,
                );
            }
        }

        // Hover preview line.
        if let Some(ht) = self.hovered_t {
            let hx = bounds.origin.x + ht * w;
            context.fill_rect(
                Rect::new(
                    Point::new(hx, bounds.origin.y + 2.0),
                    size(1.0, (h - 4.0).max(0.0)),
                ),
                theme.foreground().with_alpha(0.25),
            );
        }

        // Playhead cursor line.
        let px = bounds.origin.x + pos * w - PLAYHEAD_WIDTH / 2.0;
        context.fill_rounded_rect(
            Rect::new(
                Point::new(px, bounds.origin.y + 2.0),
                size(PLAYHEAD_WIDTH, (h - 4.0).max(0.0)),
            ),
            1.0,
            accent,
        );
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                context.request_focus();
                let t = self.t_at_x(pointer.position.x);
                self.drag = Some(DragState {
                    pointer: pointer.pointer_id,
                    anchor_x: pointer.position.x,
                    anchor_t: t,
                    selecting: false,
                });
                context.capture_pointer(pointer.pointer_id);
                self.seek_user(t, context);
                EventStatus::Handled
            }
            InputEvent::PointerMove(pointer) => {
                let t = self.t_at_x(pointer.position.x);
                if let Some(mut drag) = self.drag
                    && drag.pointer == pointer.pointer_id
                {
                    if !drag.selecting
                        && (pointer.position.x - drag.anchor_x).abs() >= DRAG_SELECT_THRESHOLD
                    {
                        drag.selecting = true;
                    }
                    self.drag = Some(drag);
                    if drag.selecting {
                        self.select_user(Some((drag.anchor_t, t)), context);
                    }
                    return EventStatus::Handled;
                }
                self.hovered_t = Some(t);
                context.request_redraw();
                EventStatus::Ignored
            }
            InputEvent::PointerLeave(_) => {
                if self.hovered_t.take().is_some() {
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::PointerUp(pointer) | InputEvent::PointerCancel(pointer) => {
                if self.drag.is_some_and(|d| d.pointer == pointer.pointer_id) {
                    self.drag = None;
                    context.release_pointer(pointer.pointer_id);
                    return EventStatus::Handled;
                }
                EventStatus::Ignored
            }
            InputEvent::KeyDown(key) => {
                let step = if key.modifiers.contains(Modifiers::SHIFT) {
                    0.10
                } else {
                    0.02
                };
                match key.key {
                    Key::Named(NamedKey::ArrowLeft) => {
                        self.seek_user(self.position.get() - step, context);
                        EventStatus::Handled
                    }
                    Key::Named(NamedKey::ArrowRight) => {
                        self.seek_user(self.position.get() + step, context);
                        EventStatus::Handled
                    }
                    Key::Named(NamedKey::Home) => {
                        self.seek_user(0.0, context);
                        EventStatus::Handled
                    }
                    Key::Named(NamedKey::End) => {
                        self.seek_user(1.0, context);
                        EventStatus::Handled
                    }
                    Key::Named(NamedKey::Escape) if self.selection.get().is_some() => {
                        self.select_user(None, context);
                        EventStatus::Handled
                    }
                    _ => EventStatus::Ignored,
                }
            }
            InputEvent::FocusChanged(focus) => {
                self.focused = focus.focused == Some(context.current_target());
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
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let pct = (self.position.get() * 100.0).round() as u32;
        let accessibility = Accessibility::new(AccessibilityRole::Slider)
            .with_value(format!("{pct}%"))
            .with_states(AccessibilityState::FOCUSABLE);
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility.with_label("Audio waveform"),
        }
    }
}

fn normalize_unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn normalize_range(range: Option<(f32, f32)>) -> Option<(f32, f32)> {
    range.map(|(a, b)| {
        let a = normalize_unit(a);
        let b = normalize_unit(b);
        if a <= b { (a, b) } else { (b, a) }
    })
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0)).expect("waveform sizes are non-negative and finite")
}

#[cfg(test)]
mod tests {
    use drawen_core::{PointerButtons, PointerEvent, PointerType};
    use drawen_ui::UiRuntime;

    use super::*;

    fn ptr(kind: fn(PointerEvent) -> InputEvent, x: f32, buttons: PointerButtons) -> InputEvent {
        kind(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(x, 30.0),
            button: Some(PointerButton::Primary),
            buttons,
            modifiers: Modifiers::NONE,
            pointer_type: PointerType::Mouse,
            pressure: 0.0,
            click_count: 1,
        })
    }

    #[test]
    fn downsamples_samples_and_tracks_seek_and_range_selection() {
        let samples = [-0.2, 0.8, 0.1, -0.5, 0.9, 0.3];
        let wave = Waveform::from_samples(&samples, 3);
        let pos = wave.position();
        let sel = wave.selection();
        assert_eq!(wave.handle().len(), 3);

        let seeked = Rc::new(RefCell::new(Vec::new()));
        let _s1 = wave.seeked().subscribe({
            let seeked = Rc::clone(&seeked);
            move |t| seeked.borrow_mut().push(*t)
        });
        let selected = Rc::new(RefCell::new(Vec::new()));
        let _s2 = wave.selection_changed().subscribe({
            let selected = Rc::clone(&selected);
            move |r| selected.borrow_mut().push(*r)
        });

        let mut runtime = UiRuntime::new(wave);
        runtime
            .layout(Constraints::loose(size(400.0, 80.0)))
            .expect("layout succeeds");

        // Click at 25% (x = 100) and drag to 75% (x = 300).
        assert_eq!(
            runtime.dispatch_event(&ptr(
                InputEvent::PointerDown,
                100.0,
                PointerButtons::PRIMARY
            )),
            EventStatus::Handled
        );
        assert!((pos.get() - 0.25).abs() < 1e-4);
        assert_eq!(
            runtime.dispatch_event(&ptr(
                InputEvent::PointerMove,
                300.0,
                PointerButtons::PRIMARY
            )),
            EventStatus::Handled
        );
        let (a, b) = sel.get().expect("range selected");
        assert!((a - 0.25).abs() < 1e-4 && (b - 0.75).abs() < 1e-4);
        assert_eq!(
            runtime.dispatch_event(&ptr(InputEvent::PointerUp, 300.0, PointerButtons::NONE)),
            EventStatus::Handled
        );
        assert!(!seeked.borrow().is_empty());
        assert!(!selected.borrow().is_empty());
    }
}
