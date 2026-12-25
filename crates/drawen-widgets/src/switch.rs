use std::time::Duration;

use drawen_core::{
    Color, Constraints, InputEvent, Key, NamedKey, Point, PointerButton, PointerId, Rect, Size,
};
use drawen_render::PaintContext;
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, DssStyle, EventContext, EventPhase, EventStatus, LayoutContext,
    LayoutResult, Property, PropertyRegistration, Signal, StyleTarget, UiEnvironment, Widget,
};

const DEFAULT_WIDTH: f32 = 42.0;
const DEFAULT_HEIGHT: f32 = 24.0;
const DEFAULT_INSET: f32 = 3.0;

/// A compact two-state control with a sliding knob.
///
/// A switch is a more visual alternative to [`crate::Checkbox`] for settings
/// that take effect immediately. It owns no children. The checked state is a
/// [`Property`]: bind application state to it with
/// `runtime.bind(&switch.checked(), &state.enabled)`. User interaction
/// additionally emits [`Self::toggled`].
pub struct Switch {
    checked: Property<bool>,
    enabled: Property<bool>,
    toggled: Signal<bool>,
    pressed_pointer: Option<PointerId>,
    size: Size,
    width: f32,
    height: f32,
    knob_inset: f32,
    on_color: Option<Color>,
    off_color: Option<Color>,
    knob_color: Option<Color>,
    knob_progress: f32,
    animation: Duration,
    reduced_motion: bool,
}

impl Switch {
    /// Creates an unchecked switch with the default track size.
    #[must_use]
    pub fn new() -> Self {
        Self::with_checked(false)
    }

    /// Creates a switch with the supplied initial state.
    #[must_use]
    pub fn with_checked(checked: bool) -> Self {
        Self {
            checked: Property::new(checked),
            enabled: Property::new(true),
            toggled: Signal::new(),
            pressed_pointer: None,
            size: Size::ZERO,
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            knob_inset: DEFAULT_INSET,
            on_color: None,
            off_color: None,
            knob_color: None,
            knob_progress: if checked { 1.0 } else { 0.0 },
            animation: Duration::ZERO,
            reduced_motion: false,
        }
    }

    /// Returns the checked property shared with this switch.
    ///
    /// Bind application state to it with
    /// `runtime.bind(&switch.checked(), &state.enabled)`; the binding keeps
    /// the switch in sync and wakes redraws on every change. The property's
    /// `changed` signal fires on every write, including programmatic ones;
    /// [`Self::toggled`] fires only on user interaction.
    pub fn checked(&self) -> Property<bool> {
        self.checked.clone()
    }

    /// Returns whether the switch is on.
    #[must_use]
    pub fn is_checked(&self) -> bool {
        self.checked.get()
    }

    /// Sets the state.
    ///
    /// Emits `checked().changed()` when the value differs, but not
    /// [`Self::toggled`], which is reserved for user interaction. When the
    /// property is watched or bound through the runtime, the change
    /// invalidates paint.
    pub fn set_checked(&mut self, checked: bool) {
        self.checked.set(checked);
    }

    /// Returns a signal emitted after user interaction changes the state.
    #[must_use]
    pub fn toggled(&self) -> Signal<bool> {
        self.toggled.clone()
    }

    /// Returns the enabled property shared with this switch.
    ///
    /// A disabled switch ignores pointer and keyboard activation, skips
    /// sequential focus, reports the disabled accessibility state (styled as
    /// `switch:disabled` in DSS), and paints muted track and knob colors. Bind
    /// application state to it with
    /// `runtime.bind(&switch.enabled(), &state.editable)`.
    pub fn enabled(&self) -> Property<bool> {
        self.enabled.clone()
    }

    /// Returns whether the switch accepts interaction.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled.get()
    }

    /// Sets whether the switch accepts interaction.
    ///
    /// Disabling cancels an in-flight press without toggling; the captured
    /// pointer is still released on its up event. When the property is
    /// watched or bound through the runtime, the change invalidates paint.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled.set(enabled);
    }

    /// Returns this switch with the supplied enabled state.
    #[must_use]
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.set_enabled(enabled);
        self
    }

    /// Returns this switch with an explicit track size.
    #[must_use]
    pub fn with_size(mut self, width: f32, height: f32) -> Self {
        self.width = width.max(0.0);
        self.height = height.max(0.0);
        self
    }

    /// Returns this switch with `inset` logical pixels between the track edge
    /// and the knob.
    #[must_use]
    pub fn with_knob_inset(mut self, inset: f32) -> Self {
        self.knob_inset = inset.max(0.0);
        self
    }

    /// Returns this switch with an explicit checked track color.
    #[must_use]
    pub fn with_on_color(mut self, color: Color) -> Self {
        self.on_color = Some(color);
        self
    }

    /// Returns this switch with an explicit unchecked track color.
    #[must_use]
    pub fn with_off_color(mut self, color: Color) -> Self {
        self.off_color = Some(color);
        self
    }

    /// Returns this switch with an explicit knob color.
    #[must_use]
    pub fn with_knob_color(mut self, color: Color) -> Self {
        self.knob_color = Some(color);
        self
    }

    fn toggle(&mut self, context: &mut EventContext<'_>) {
        self.toggle_state();
        context.request_redraw();
    }

    fn toggle_state(&mut self) {
        let checked = !self.checked.get();
        self.checked.set(checked);
        self.toggled.emit(&checked);
    }
}

impl Default for Switch {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for Switch {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.paint(&self.checked);
        properties.paint(&self.enabled);
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let environment = context.environment();
        self.animation = environment.theme().animation_duration();
        self.reduced_motion = !environment.animations_enabled() || self.animation.is_zero();
        self.size = constraints.constrain(size(self.width, self.height));
        LayoutResult::new(self.size)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("switch")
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
        let progress = self.knob_progress.clamp(0.0, 1.0);
        let height = bounds.size.height().max(1.0);
        let radius = style.corner_radius_or(height / 2.0).clamped(height / 2.0);
        let checked_color = self
            .on_color
            .or(style.accent)
            .unwrap_or_else(|| theme.accent());
        let unchecked_color = self
            .off_color
            .or(style.background)
            .unwrap_or_else(|| theme.border());
        let track = unchecked_color.mix(checked_color, progress);
        let enabled = self.is_enabled();
        let track = if enabled {
            let hover_track = track.lighten(0.08);
            let pressed_track = track.lighten(0.16);
            context
                .transition()
                .control_color(track, hover_track, pressed_track)
        } else {
            track.mix(theme.disabled_foreground(), 0.5)
        };
        if !crate::glass::try_paint_glass_control(context, bounds, radius, track, theme) {
            context.fill_rounded_rect(bounds, radius, track);
        }
        if let Some(border) = style.border {
            context.stroke_rounded_rect(
                bounds,
                crate::glass::glass_corners(radius, theme),
                border.width,
                border.color,
            );
        }

        let inset = self
            .knob_inset
            .min((bounds.size.height() - 2.0).max(0.0) / 2.0);
        let knob_diameter = (height - inset * 2.0).max(0.0);
        let travel = (bounds.size.width() - knob_diameter - inset * 2.0).max(0.0);
        let knob_x = bounds.origin.x + inset + travel * progress;
        let knob = Rect::new(
            Point::new(knob_x, bounds.origin.y + inset),
            size(knob_diameter, knob_diameter),
        );
        let knob_color = self
            .knob_color
            .or(style.foreground)
            .unwrap_or_else(|| theme.accent_foreground());
        if enabled {
            context.draw_shadow(knob, knob_diameter / 2.0, 2.0, theme.shadow());
            context.fill_rounded_rect(knob, knob_diameter / 2.0, knob_color);
        } else {
            context.fill_rounded_rect(
                knob,
                knob_diameter / 2.0,
                knob_color.mix(theme.disabled_foreground(), 0.5),
            );
        }
    }

    // Exact comparison is intentional: progress only moves between exact
    // targets or by clamped arithmetic, so equality marks a settled fade.
    #[allow(clippy::float_cmp)]
    fn advance_animation(&mut self, delta: Duration, settle: bool) -> bool {
        let target = if self.checked.get() { 1.0 } else { 0.0 };
        if settle || self.reduced_motion || self.animation.is_zero() {
            let changed = self.knob_progress != target;
            self.knob_progress = target;
            return changed;
        }
        let step = (delta.as_secs_f32() / self.animation.as_secs_f32()).clamp(0.0, 1.0);
        approach(&mut self.knob_progress, target, step)
    }

    fn is_animating(&self) -> bool {
        let target = if self.checked.get() { 1.0 } else { 0.0 };
        (self.knob_progress - target).abs() > f32::EPSILON
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer)
                if pointer.button == Some(PointerButton::Primary) && self.is_enabled() =>
            {
                self.pressed_pointer = Some(pointer.pointer_id);
                context.capture_pointer(pointer.pointer_id);
                context.request_focus();
                EventStatus::Handled
            }
            InputEvent::PointerUp(pointer)
                if pointer.button == Some(PointerButton::Primary)
                    && self.pressed_pointer == Some(pointer.pointer_id) =>
            {
                self.pressed_pointer = None;
                context.release_pointer(pointer.pointer_id);
                if self.is_enabled() && self.size.contains(pointer.position) {
                    self.toggle(context);
                }
                EventStatus::Handled
            }
            InputEvent::PointerCancel(pointer)
                if self.pressed_pointer == Some(pointer.pointer_id) =>
            {
                self.pressed_pointer = None;
                context.release_pointer(pointer.pointer_id);
                EventStatus::Handled
            }
            InputEvent::KeyDown(key)
                if !key.repeat
                    && self.is_enabled()
                    && matches!(key.key, Key::Named(NamedKey::Space | NamedKey::Enter)) =>
            {
                self.toggle(context);
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn accepts_focus(&self) -> bool {
        self.is_enabled()
    }

    fn accessibility(&self) -> Accessibility {
        if !self.is_enabled() {
            return Accessibility::new(AccessibilityRole::Switch)
                .with_states(AccessibilityState::DISABLED);
        }
        let mut accessibility = Accessibility::new(AccessibilityRole::Switch)
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(
                AccessibilityActions::FOCUS
                    | AccessibilityActions::CLICK
                    | AccessibilityActions::TOGGLE,
            );
        if self.checked.get() {
            accessibility = accessibility.with_states(AccessibilityState::CHECKED);
        }
        accessibility
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        if self.is_enabled()
            && matches!(
                action,
                AccessibilityAction::Click | AccessibilityAction::Toggle
            )
        {
            self.toggle_state();
            true
        } else {
            false
        }
    }
}

/// Moves `current` toward `target` by at most `step`, returning whether it
/// changed.
// Exact comparisons are intentional: values only move between exact targets
// or by clamped arithmetic, so equality marks a settled slide.
#[allow(clippy::float_cmp)]
fn approach(current: &mut f32, target: f32, step: f32) -> bool {
    let previous = *current;
    if (*current - target).abs() <= step {
        *current = target;
    } else if *current < target {
        *current += step;
    } else {
        *current -= step;
    }
    *current != previous
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("switch sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_core::{Constraints, KeyCode, Modifiers, PointerButtons, PointerEvent};
    use drawen_render::{DisplayCommand, DisplayList, PaintContext};
    use drawen_ui::{LightTheme, Theme, UiRuntime};

    use super::*;

    fn knob_x(runtime: &mut UiRuntime) -> f32 {
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("switch paint succeeds");
        list.commands()
            .iter()
            .find_map(|command| match command {
                DisplayCommand::FillRoundedRect { rect, color, .. }
                    if *color == LightTheme.accent_foreground() =>
                {
                    Some(rect.origin.x)
                }
                _ => None,
            })
            .expect("knob is painted")
    }

    #[test]
    fn knob_slides_between_states() {
        let switch = Switch::new();
        let checked = switch.checked();
        let mut runtime = UiRuntime::new(switch);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("switch layout succeeds");

        let off = knob_x(&mut runtime);
        checked.set(true);
        runtime.advance_animations(Duration::from_millis(70));
        let mid = knob_x(&mut runtime);
        runtime.advance_animations(Duration::from_millis(300));
        let on = knob_x(&mut runtime);
        assert!(off < mid && mid < on, "knob slides: {off} -> {mid} -> {on}");
    }

    #[test]
    fn toggles_with_pointer_and_keyboard() {
        let switch = Switch::new();
        let values = Rc::new(RefCell::new(Vec::new()));
        let _subscription = switch.toggled().subscribe({
            let values = Rc::clone(&values);
            move |value| values.borrow_mut().push(*value)
        });
        let mut runtime = UiRuntime::new(switch);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("switch layout succeeds");

        let _ = runtime.dispatch_event(&pointer(true));
        let _ = runtime.dispatch_event(&pointer(false));
        let _ = runtime.dispatch_event(&key());

        assert_eq!(*values.borrow(), vec![true, false]);
    }

    #[test]
    fn bound_checked_follows_application_state() {
        let enabled = Property::new(false);
        let switch = Switch::new();
        let checked = switch.checked();
        let mut runtime = UiRuntime::new(switch);
        let _binding = runtime.bind(&checked, &enabled);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("switch layout succeeds");
        assert!(!checked.get());

        enabled.set(true);
        assert!(checked.get());

        enabled.set(false);
        assert!(!checked.get());
    }

    #[test]
    fn set_checked_emits_changed_but_not_toggled() {
        let switch = Switch::new();
        let checked = switch.checked();
        let changed_values = Rc::new(RefCell::new(Vec::new()));
        let toggled_values = Rc::new(RefCell::new(Vec::new()));
        let _changed = checked.subscribe({
            let changed_values = Rc::clone(&changed_values);
            move |value| changed_values.borrow_mut().push(*value)
        });
        let _toggled = switch.toggled().subscribe({
            let toggled_values = Rc::clone(&toggled_values);
            move |value| toggled_values.borrow_mut().push(*value)
        });
        let mut runtime = UiRuntime::new(switch);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("switch layout succeeds");

        checked.set(true);
        assert_eq!(*changed_values.borrow(), vec![true]);
        assert!(toggled_values.borrow().is_empty());

        let _ = runtime.dispatch_event(&pointer(true));
        let _ = runtime.dispatch_event(&pointer(false));
        assert_eq!(*changed_values.borrow(), vec![true, false]);
        assert_eq!(*toggled_values.borrow(), vec![false]);
    }

    #[test]
    fn disabled_switch_ignores_pointer_and_keyboard() {
        let switch = Switch::new().with_enabled(false);
        let values = Rc::new(RefCell::new(Vec::new()));
        let _subscription = switch.toggled().subscribe({
            let values = Rc::clone(&values);
            move |value| values.borrow_mut().push(*value)
        });
        let enabled = switch.enabled();
        let mut runtime = UiRuntime::new(switch);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("switch layout succeeds");

        let _ = runtime.dispatch_event(&pointer(true));
        let _ = runtime.dispatch_event(&pointer(false));
        let _ = runtime.dispatch_event(&key());
        assert!(values.borrow().is_empty());
        assert!(
            runtime
                .widget_as::<Switch>(runtime.root())
                .expect("root is the switch")
                .accessibility()
                .states
                .contains(AccessibilityState::DISABLED)
        );

        // Re-enabling through the bound property restores interaction.
        enabled.set(true);
        let _ = runtime.dispatch_event(&pointer(true));
        let _ = runtime.dispatch_event(&pointer(false));
        assert_eq!(*values.borrow(), vec![true]);
    }

    fn pointer(down: bool) -> InputEvent {
        let event = PointerEvent {
            pointer_id: PointerId(1),
            position: Point::ZERO,
            button: Some(PointerButton::Primary),
            buttons: if down {
                PointerButtons::PRIMARY
            } else {
                PointerButtons::NONE
            },
            modifiers: Modifiers::NONE,
            ..Default::default()
        };
        if down {
            InputEvent::PointerDown(event)
        } else {
            InputEvent::PointerUp(event)
        }
    }

    fn key() -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(NamedKey::Space),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }
}
