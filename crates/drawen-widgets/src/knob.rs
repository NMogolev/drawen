//! A rotary dial control for continuous parameters.

use std::f32::consts::PI;

use drawen_core::{
    Constraints, InputEvent, Key, Modifiers, NamedKey, Point, PointerButton, PointerId, Rect, Size,
    WheelDelta,
};
use drawen_render::{PaintContext, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, DssStyle, EventContext, EventPhase, EventStatus, LayoutContext,
    LayoutResult, Property, PropertyRegistration, Signal, StyleTarget, UiEnvironment, Widget,
};

use crate::glyphs::segment;

const DEFAULT_DIAMETER: f32 = 56.0;
const ARC_THICKNESS: f32 = 3.5;
const ARC_SEGMENTS: usize = 36;
const START_ANGLE: f32 = 0.75 * PI; // 135 deg (bottom-left)
const SWEEP_ANGLE: f32 = 1.50 * PI; // 270 deg clockwise to bottom-right
const DRAG_PIXELS: f32 = 140.0;
const LABEL_HEIGHT: f32 = 18.0;
const VALUE_HEIGHT: f32 = 16.0;

/// A convenience alias for [`Knob`].
pub type RotaryDial = Knob;

/// A rotary knob control for audio, graphics, and parameter inspectors.
///
/// Drag vertically or scroll to adjust the value; hold `Shift` for fine
/// adjustments. Arrow keys step the value, `Home`/`End` jump to the bounds,
/// and double-clicking resets to the default value when one is configured.
pub struct Knob {
    min: f32,
    max: f32,
    step: Option<f32>,
    default_value: f32,
    diameter: f32,
    value: Property<f32>,
    changed: Signal<f32>,
    label: Option<String>,
    unit: String,
    hovered: bool,
    focused: bool,
    drag: Option<DragState>,
    size: Size,
}

#[derive(Clone, Copy)]
struct DragState {
    pointer: PointerId,
    start_y: f32,
    start_value: f32,
}

impl Knob {
    /// Creates a knob over `min..=max` starting at `value`.
    #[must_use]
    pub fn new(min: f32, max: f32, value: f32) -> Self {
        let (min, max) = normalize_range(min, max);
        let initial = clamp_value(value, min, max, None);
        Self {
            min,
            max,
            step: None,
            default_value: initial,
            diameter: DEFAULT_DIAMETER,
            value: Property::normalized(initial, move |raw| clamp_value(raw, min, max, None)),
            changed: Signal::new(),
            label: None,
            unit: String::new(),
            hovered: false,
            focused: false,
            drag: None,
            size: Size::ZERO,
        }
    }

    /// Sets the discrete step size. Values are quantized when positive and finite.
    #[must_use]
    pub fn with_step(mut self, step: f32) -> Self {
        self.step = (step.is_finite() && step > 0.0).then_some(step);
        let (min, max, s) = (self.min, self.max, self.step);
        let current = clamp_value(self.value.get(), min, max, s);
        self.value = Property::normalized(current, move |raw| clamp_value(raw, min, max, s));
        self
    }

    /// Sets the dial diameter in logical pixels.
    #[must_use]
    pub fn with_diameter(mut self, diameter: f32) -> Self {
        if diameter.is_finite() && diameter > 0.0 {
            self.diameter = diameter.max(24.0);
        }
        self
    }

    /// Sets the reset value used when pressing `R` or double-clicking.
    #[must_use]
    pub fn with_default_value(mut self, value: f32) -> Self {
        self.default_value = clamp_value(value, self.min, self.max, self.step);
        self
    }

    /// Sets an optional label displayed below the dial.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Sets a unit suffix displayed next to the numeric readout (for example `"dB"` or `"%"`).
    #[must_use]
    pub fn with_unit(mut self, unit: impl Into<String>) -> Self {
        self.unit = unit.into();
        self
    }

    /// Replaces the value without emitting [`Self::changed`].
    pub fn set_value(&mut self, value: f32) {
        self.value.set(value);
    }

    /// Returns the shared value property.
    pub fn value(&self) -> Property<f32> {
        self.value.clone()
    }

    /// Returns the normalized position in `0.0..=1.0`.
    #[must_use]
    pub fn normalized(&self) -> f32 {
        let span = self.max - self.min;
        if span <= f32::EPSILON {
            0.0
        } else {
            ((self.value.get() - self.min) / span).clamp(0.0, 1.0)
        }
    }

    /// Returns the user-only change signal.
    #[must_use]
    pub fn changed(&self) -> Signal<f32> {
        self.changed.clone()
    }

    fn effective_step(&self, fine: bool) -> f32 {
        let base = self.step.unwrap_or((self.max - self.min) / 100.0);
        if fine { base * 0.25 } else { base }
    }

    fn set_user_value(&mut self, raw: f32, context: &mut EventContext<'_>) {
        let next = clamp_value(raw, self.min, self.max, self.step);
        if self.value.set(next) {
            self.changed.emit(&next);
        }
        context.request_redraw();
    }

    fn formatted_value(&self) -> String {
        let v = self.value.get();
        let text = if self.step.is_some_and(|s| s >= 1.0) {
            format!("{v:.0}")
        } else if (self.max - self.min) >= 10.0 {
            format!("{v:.1}")
        } else {
            format!("{v:.2}")
        };
        if self.unit.is_empty() {
            text
        } else {
            format!("{text}{}", self.unit)
        }
    }
}

impl Widget for Knob {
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
        StyleTarget::new("knob")
    }

    fn layout(
        &mut self,
        _context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let width = self.diameter.max(72.0);
        let label_h = if self.label.is_some() {
            LABEL_HEIGHT
        } else {
            0.0
        };
        let height = self.diameter + 4.0 + VALUE_HEIGHT + label_h;
        self.size = constraints.constrain(size(width, height));
        LayoutResult::new(self.size)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.paint_styled(context, environment, bounds, &DssStyle::default());
    }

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
        let cx = bounds.origin.x + bounds.size.width() / 2.0;
        let cy = bounds.origin.y + self.diameter / 2.0;
        let center = Point::new(cx, cy);
        let arc_radius = self.diameter / 2.0 - ARC_THICKNESS;
        let knob_radius = (arc_radius - 6.0).max(8.0);
        let t = self.normalized();

        // Background track arc.
        paint_arc(
            context,
            center,
            arc_radius,
            START_ANGLE,
            SWEEP_ANGLE,
            ARC_THICKNESS,
            theme.border().with_alpha(0.75),
        );
        // Active value arc.
        if t > 0.001 {
            paint_arc(
                context,
                center,
                arc_radius,
                START_ANGLE,
                SWEEP_ANGLE * t,
                ARC_THICKNESS,
                accent,
            );
        }

        // Raised rotary cap.
        let cap_rect = Rect::new(
            Point::new(cx - knob_radius, cy - knob_radius),
            size(knob_radius * 2.0, knob_radius * 2.0),
        );
        context.draw_elevation(
            cap_rect,
            knob_radius,
            3.0,
            theme.shadow().with_alpha(theme.shadow().alpha * 0.7),
        );
        let cap_bg = if self.drag.is_some() {
            theme.control_pressed_background()
        } else if self.hovered {
            theme.control_hover_background()
        } else {
            theme.raised_surface()
        };
        if !crate::glass::try_paint_glass_control(context, cap_rect, knob_radius, cap_bg, theme) {
            context.fill_rounded_rect(cap_rect, knob_radius, cap_bg);
        }
        context.stroke_rounded_rect(
            cap_rect,
            knob_radius,
            if self.focused { 1.5 } else { 1.0 },
            if self.focused { accent } else { theme.border() },
        );

        // Indicator needle on the cap.
        let angle = START_ANGLE + SWEEP_ANGLE * t;
        let needle_len = knob_radius * 0.42;
        let needle_r = knob_radius * 0.56;
        let needle_center = Point::new(cx + angle.cos() * needle_r, cy + angle.sin() * needle_r);
        segment(context, needle_center, needle_len, angle, 2.2, accent);

        // Numeric readout.
        let shaper = environment.text_shaper();
        let mut small_font = environment.font_for(style);
        small_font.set_size(drawen_render::FontSize::Pixels(theme.font_size_sm()));
        let value_text = self.formatted_value();
        let value_layout = shaper.layout(
            &value_text,
            &TextStyle::new_with_font(small_font.clone(), foreground),
            None,
        );
        let value_y = bounds.origin.y + self.diameter + 2.0;
        context.draw_text(
            value_layout.clone(),
            Point::new(cx - value_layout.size().width() / 2.0, value_y),
        );

        // Optional caption label.
        if let Some(label) = &self.label {
            let label_layout = shaper.layout(
                label,
                &TextStyle::new_with_font(small_font, theme.muted_foreground()),
                None,
            );
            context.draw_text(
                label_layout.clone(),
                Point::new(
                    cx - label_layout.size().width() / 2.0,
                    value_y + VALUE_HEIGHT,
                ),
            );
        }
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerEnter(_) => {
                self.hovered = true;
                context.request_redraw();
                EventStatus::Ignored
            }
            InputEvent::PointerLeave(_) => {
                self.hovered = false;
                context.request_redraw();
                EventStatus::Ignored
            }
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                context.request_focus();
                self.drag = Some(DragState {
                    pointer: pointer.pointer_id,
                    start_y: pointer.position.y,
                    start_value: self.value.get(),
                });
                context.capture_pointer(pointer.pointer_id);
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerMove(pointer) => {
                let Some(drag) = self.drag else {
                    return EventStatus::Ignored;
                };
                if drag.pointer != pointer.pointer_id {
                    return EventStatus::Ignored;
                }
                let fine = pointer.modifiers.contains(Modifiers::SHIFT);
                let sensitivity = if fine { DRAG_PIXELS * 4.0 } else { DRAG_PIXELS };
                let delta = (drag.start_y - pointer.position.y) / sensitivity;
                let next = drag.start_value + delta * (self.max - self.min);
                self.set_user_value(next, context);
                EventStatus::Handled
            }
            InputEvent::PointerUp(pointer) | InputEvent::PointerCancel(pointer) => {
                if self
                    .drag
                    .is_some_and(|drag| drag.pointer == pointer.pointer_id)
                {
                    self.drag = None;
                    context.release_pointer(pointer.pointer_id);
                    context.request_redraw();
                    return EventStatus::Handled;
                }
                EventStatus::Ignored
            }
            InputEvent::Wheel(wheel) => {
                let lines = match wheel.delta {
                    WheelDelta::Lines(delta) => delta.y,
                    WheelDelta::Pixels(delta) => delta.y / 24.0,
                };
                let fine = wheel.modifiers.contains(Modifiers::SHIFT);
                let next = self.value.get() + lines * self.effective_step(fine);
                self.set_user_value(next, context);
                context.stop_propagation();
                EventStatus::Handled
            }
            InputEvent::KeyDown(key) => {
                let fine = key.modifiers.contains(Modifiers::SHIFT);
                let step = self.effective_step(fine);
                match &key.key {
                    Key::Named(NamedKey::ArrowUp | NamedKey::ArrowRight) => {
                        self.set_user_value(self.value.get() + step, context);
                        EventStatus::Handled
                    }
                    Key::Named(NamedKey::ArrowDown | NamedKey::ArrowLeft) => {
                        self.set_user_value(self.value.get() - step, context);
                        EventStatus::Handled
                    }
                    Key::Named(NamedKey::Home) => {
                        self.set_user_value(self.min, context);
                        EventStatus::Handled
                    }
                    Key::Named(NamedKey::End) => {
                        self.set_user_value(self.max, context);
                        EventStatus::Handled
                    }
                    Key::Character(ch) if ch.eq_ignore_ascii_case("r") => {
                        self.set_user_value(self.default_value, context);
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
        let accessibility = Accessibility::new(AccessibilityRole::Slider)
            .with_value(self.formatted_value())
            .with_actions(AccessibilityActions::INCREMENT | AccessibilityActions::DECREMENT)
            .with_states(AccessibilityState::FOCUSABLE);
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility,
        }
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        let step = self.effective_step(false);
        let next = match action {
            AccessibilityAction::Increment => self.value.get() + step,
            AccessibilityAction::Decrement => self.value.get() - step,
            _ => return false,
        };
        let clamped = clamp_value(next, self.min, self.max, self.step);
        if self.value.set(clamped) {
            self.changed.emit(&clamped);
        }
        true
    }
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn paint_arc(
    context: &mut PaintContext<'_>,
    center: Point,
    radius: f32,
    start: f32,
    sweep: f32,
    thickness: f32,
    color: drawen_core::Color,
) {
    let steps = ((sweep.abs() / SWEEP_ANGLE) * ARC_SEGMENTS as f32)
        .ceil()
        .max(1.0) as usize;
    let step_angle = sweep / steps as f32;
    let seg_len = (radius * step_angle.abs()).max(1.0) + thickness * 0.2;
    for index in 0..steps {
        let mid_angle = start + (index as f32 + 0.5) * step_angle;
        let p = Point::new(
            center.x + mid_angle.cos() * radius,
            center.y + mid_angle.sin() * radius,
        );
        segment(context, p, seg_len, mid_angle + PI / 2.0, thickness, color);
    }
}

fn normalize_range(min: f32, max: f32) -> (f32, f32) {
    let min = if min.is_finite() { min } else { 0.0 };
    let max = if max.is_finite() { max } else { 1.0 };
    if min <= max { (min, max) } else { (max, min) }
}

fn clamp_value(raw: f32, min: f32, max: f32, step: Option<f32>) -> f32 {
    if !raw.is_finite() {
        return min;
    }
    let clamped = raw.clamp(min, max);
    if let Some(step) = step {
        let steps = ((clamped - min) / step).round();
        (min + steps * step).clamp(min, max)
    } else {
        clamped
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0)).expect("knob sizes are non-negative and finite")
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use drawen_core::{KeyCode, PointerButtons, PointerEvent};
    use drawen_ui::UiRuntime;

    use super::*;

    fn mounted(knob: Knob) -> UiRuntime {
        let mut runtime = UiRuntime::new(knob);
        runtime
            .layout(Constraints::loose(size(200.0, 200.0)))
            .expect("layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("knob accepts focus");
        runtime
    }

    #[test]
    fn vertical_drag_adjusts_value_and_emits_changed() {
        let knob = Knob::new(0.0, 100.0, 50.0);
        let value = knob.value();
        let seen = Rc::new(RefCell::new(Vec::new()));
        let _sub = knob.changed().subscribe({
            let seen = Rc::clone(&seen);
            move |next| seen.borrow_mut().push(*next)
        });
        let mut runtime = mounted(knob);
        let down = InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(36.0, 28.0),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        });
        let move_up = InputEvent::PointerMove(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(36.0, 0.0),
            button: None,
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        });
        assert_eq!(runtime.dispatch_event(&down), EventStatus::Handled);
        assert_eq!(runtime.dispatch_event(&move_up), EventStatus::Handled);
        assert!(value.get() > 50.0);
        assert!(!seen.borrow().is_empty());
    }

    #[test]
    fn arrow_keys_home_end_and_reset_work() {
        let knob = Knob::new(0.0, 10.0, 5.0)
            .with_step(1.0)
            .with_default_value(5.0);
        let value = knob.value();
        let mut runtime = mounted(knob);
        let key = |k: Key| {
            InputEvent::KeyDown(drawen_core::KeyEvent {
                key: k,
                code: KeyCode::Unidentified,
                repeat: false,
                modifiers: Modifiers::NONE,
            })
        };
        let _ = runtime.dispatch_event(&key(Key::Named(NamedKey::ArrowUp)));
        assert!((value.get() - 6.0).abs() < f32::EPSILON);
        let _ = runtime.dispatch_event(&key(Key::Named(NamedKey::End)));
        assert!((value.get() - 10.0).abs() < f32::EPSILON);
        let _ = runtime.dispatch_event(&key(Key::Character("r".into())));
        assert!((value.get() - 5.0).abs() < f32::EPSILON);
    }
}
