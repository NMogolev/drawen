use std::time::Duration;

use drawen_core::{
    Affine, Constraints, InputEvent, Key, NamedKey, Point, PointerButton, Rect, Size,
};
use drawen_render::PaintContext;
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, Border, ChildLayout, DssStyle, EventContext, EventPhase, EventStatus,
    LayoutContext, LayoutResult, Property, PropertyRegistration, Signal, StyleTarget,
    UiEnvironment, Widget,
};

const CONTROL_SIZE: f32 = 18.0;

/// A two-state control with an optional runtime-owned label child.
///
/// The checked state is a [`Property`]: bind application state to it with
/// `runtime.bind(&checkbox.checked(), &state.agreed)`, or read and write it
/// directly. User interaction additionally emits [`Self::toggled`].
pub struct Checkbox {
    checked: Property<bool>,
    enabled: Property<bool>,
    toggled: Signal<bool>,
    pressed_pointer: Option<drawen_core::PointerId>,
    size: Size,
    mark_progress: f32,
    animation: Duration,
    reduced_motion: bool,
}

impl Checkbox {
    /// Creates an unchecked checkbox.
    #[must_use]
    pub fn new() -> Self {
        Self::with_checked(false)
    }

    /// Creates a checkbox with the supplied initial state.
    #[must_use]
    pub fn with_checked(checked: bool) -> Self {
        Self {
            checked: Property::new(checked),
            enabled: Property::new(true),
            toggled: Signal::new(),
            pressed_pointer: None,
            size: Size::ZERO,
            mark_progress: if checked { 1.0 } else { 0.0 },
            animation: Duration::ZERO,
            reduced_motion: false,
        }
    }

    /// Returns the checked property shared with this checkbox.
    ///
    /// Bind application state to it with
    /// `runtime.bind(&checkbox.checked(), &state.agreed)`; the binding keeps
    /// the checkbox in sync and wakes redraws on every change. The property's
    /// `changed` signal fires on every write, including programmatic ones;
    /// [`Self::toggled`] fires only on user interaction.
    pub fn checked(&self) -> Property<bool> {
        self.checked.clone()
    }

    /// Returns whether this checkbox is checked.
    #[must_use]
    pub fn is_checked(&self) -> bool {
        self.checked.get()
    }

    /// Sets the checked state.
    ///
    /// Emits `checked().changed()` when the value differs, but not
    /// [`Self::toggled`], which is reserved for user interaction. When the
    /// property is watched or bound through the runtime, the change
    /// invalidates paint.
    pub fn set_checked(&mut self, checked: bool) {
        self.checked.set(checked);
    }

    /// Returns a signal emitted after user interaction changes the checked state.
    #[must_use]
    pub fn toggled(&self) -> Signal<bool> {
        self.toggled.clone()
    }

    /// Returns the enabled property shared with this checkbox.
    ///
    /// A disabled checkbox ignores pointer and keyboard activation, skips
    /// sequential focus, reports the disabled accessibility state (styled as
    /// `checkbox:disabled` in DSS), and paints muted colors. Bind application
    /// state to it with `runtime.bind(&checkbox.enabled(), &state.editable)`.
    pub fn enabled(&self) -> Property<bool> {
        self.enabled.clone()
    }

    /// Returns whether the checkbox accepts interaction.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled.get()
    }

    /// Sets whether the checkbox accepts interaction.
    ///
    /// Disabling cancels an in-flight press without toggling; the captured
    /// pointer is still released on its up event. When the property is
    /// watched or bound through the runtime, the change invalidates paint.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled.set(enabled);
    }

    /// Returns this checkbox with the supplied enabled state.
    #[must_use]
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.set_enabled(enabled);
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

impl Default for Checkbox {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for Checkbox {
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
        let gap = context
            .style()
            .spacing
            .unwrap_or_else(|| environment.theme().spacing());
        let mut children = Vec::new();
        let label_size = if context.child_count() == 1 {
            let max = constraints.max();
            let child_max = size((max.width() - CONTROL_SIZE - gap).max(0.0), max.height());
            let (id, layout) = context
                .layout_child(0, Constraints::loose(child_max))
                .expect("runtime child index is valid");
            children.push(ChildLayout::new(
                id,
                Point::new(
                    CONTROL_SIZE + gap,
                    (CONTROL_SIZE.max(layout.size().height()) - layout.size().height()) / 2.0,
                ),
            ));
            layout.size()
        } else {
            Size::ZERO
        };
        let size = constraints.constrain(size(
            CONTROL_SIZE
                + if context.child_count() == 1 {
                    gap + label_size.width()
                } else {
                    0.0
                },
            CONTROL_SIZE.max(label_size.height()),
        ));
        self.size = size;
        LayoutResult::with_children(size, children)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("checkbox")
    }

    // Exact comparison is intentional: progress only moves between exact
    // targets or by clamped arithmetic, so equality marks a settled fade.
    #[allow(clippy::float_cmp)]
    fn advance_animation(&mut self, delta: Duration, settle: bool) -> bool {
        let target = if self.checked.get() { 1.0 } else { 0.0 };
        let previous = self.mark_progress;
        if settle || self.reduced_motion || self.animation.is_zero() {
            self.mark_progress = target;
        } else {
            let step = (delta.as_secs_f32() / self.animation.as_secs_f32()).clamp(0.0, 1.0);
            if (self.mark_progress - target).abs() <= step {
                self.mark_progress = target;
            } else if self.mark_progress < target {
                self.mark_progress += step;
            } else {
                self.mark_progress -= step;
            }
        }
        self.mark_progress != previous
    }

    fn is_animating(&self) -> bool {
        let target = if self.checked.get() { 1.0 } else { 0.0 };
        (self.mark_progress - target).abs() > f32::EPSILON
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
        let indicator = indicator_bounds(bounds);
        let checked = self.checked.get();
        let theme = environment.theme();
        let accent = style.accent.unwrap_or_else(|| theme.accent());
        let transition = context.transition();
        let background = style.background.unwrap_or_else(|| {
            if checked {
                transition.control_color(accent, accent.lighten(0.08), accent.darken(0.08))
            } else {
                transition.control_color(
                    theme.surface(),
                    theme.control_hover_background(),
                    theme.control_pressed_background(),
                )
            }
        });
        let border = style.border.unwrap_or_else(|| {
            let color = if checked {
                accent
            } else {
                transition.control_color(theme.border(), accent.mix(theme.border(), 0.45), accent)
            };
            Border::new(1.0, color)
        });
        let radius = style
            .corner_radius_or(theme.corner_radius())
            .clamped(CONTROL_SIZE / 2.0);
        let enabled = self.is_enabled();
        let (background, border_color) = if enabled {
            (background, border.color)
        } else {
            let muted = theme.disabled_foreground();
            (background.mix(muted, 0.5), border.color.mix(muted, 0.5))
        };
        if !crate::glass::try_paint_glass_control(context, indicator, radius, background, theme) {
            context.fill_rounded_rect(indicator, radius, background);
        }
        context.stroke_rounded_rect(
            indicator,
            crate::glass::glass_corners(radius, theme),
            border.width,
            border_color,
        );
        if checked {
            let mark = style
                .foreground
                .unwrap_or_else(|| theme.accent_foreground());
            let mark = if enabled {
                mark
            } else {
                mark.mix(theme.disabled_foreground(), 0.5)
            };
            // The tick fades and scales in around the indicator center; a
            // settled mark paints without extra state commands.
            let progress = self.mark_progress.clamp(0.0, 1.0);
            if progress > 0.0 {
                let center_x = indicator.origin.x + indicator.size.width() / 2.0;
                let center_y = indicator.origin.y + indicator.size.height() / 2.0;
                let scale = 0.8 + 0.2 * progress;
                context.with_opacity(progress, |context| {
                    if progress < 1.0 {
                        let transform = Affine::translate(-center_x, -center_y)
                            .then(Affine::scale(scale, scale))
                            .then(Affine::translate(center_x, center_y));
                        context.with_transform(transform, |context| {
                            crate::glyphs::paint_tick(context, indicator, 2.0, mark);
                        });
                    } else {
                        crate::glyphs::paint_tick(context, indicator, 2.0, mark);
                    }
                });
            }
        }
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
            return Accessibility::new(AccessibilityRole::CheckBox)
                .with_states(AccessibilityState::DISABLED);
        }
        let mut accessibility = Accessibility::new(AccessibilityRole::CheckBox)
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

fn indicator_bounds(bounds: Rect) -> Rect {
    Rect::new(
        Point::new(
            bounds.origin.x,
            bounds.origin.y + (bounds.size.height() - CONTROL_SIZE).max(0.0) / 2.0,
        ),
        size(CONTROL_SIZE, CONTROL_SIZE),
    )
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("checkbox sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_core::{Color, KeyCode, Modifiers, PointerButtons, PointerEvent, PointerId};
    use drawen_render::{DisplayCommand, DisplayList, FontdueTextShaper, PaintContext, TextStyle};
    use drawen_ui::UiRuntime;

    use crate::Text;

    use super::*;

    #[test]
    fn semantic_name_comes_from_the_text_child() {
        let mut runtime = UiRuntime::new(Checkbox::new());
        runtime
            .append_child(
                runtime.root(),
                Text::new(FontdueTextShaper::ubuntu_light().layout(
                    "Remember me",
                    &TextStyle::new(16.0, Color::BLACK),
                    None,
                )),
            )
            .expect("checkbox exists");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("checkbox layout succeeds");
        let tree = runtime.semantic_tree();
        assert_eq!(
            tree.node(runtime.root())
                .expect("checkbox is semantic")
                .label(),
            Some("Remember me")
        );
    }

    #[test]
    fn mark_fades_and_scales_in() {
        let checkbox = Checkbox::new();
        let checked = checkbox.checked();
        let mut runtime = UiRuntime::new(checkbox);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("checkbox layout succeeds");

        checked.set(true);
        runtime.advance_animations(Duration::from_millis(70));
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("checkbox paint succeeds");
        assert!(
            list.commands().iter().any(|command| matches!(
                command,
                DisplayCommand::PushOpacity { opacity } if *opacity > 0.0 && *opacity < 1.0
            )),
            "the mark fades in"
        );
        assert!(
            list.commands()
                .iter()
                .any(|command| matches!(command, DisplayCommand::Transform { .. })),
            "the mark scales in around the indicator center"
        );

        runtime.advance_animations(Duration::from_millis(300));
        let mut settled = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut settled))
            .expect("checkbox paint succeeds");
        assert!(
            !settled
                .commands()
                .iter()
                .any(|command| matches!(command, DisplayCommand::PushOpacity { .. })),
            "a settled mark paints without extra state commands"
        );
    }

    #[test]
    fn toggles_with_pointer_and_keyboard() {
        let checkbox = Checkbox::new();
        let values = Rc::new(RefCell::new(Vec::new()));
        let _subscription = checkbox.toggled().subscribe({
            let values = Rc::clone(&values);
            move |value| values.borrow_mut().push(*value)
        });
        let mut runtime = UiRuntime::new(checkbox);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("checkbox layout succeeds");

        let _ = runtime.dispatch_event(&pointer(true));
        let _ = runtime.dispatch_event(&pointer(false));
        let _ = runtime.dispatch_event(&key());

        assert_eq!(*values.borrow(), vec![true, false]);
    }

    #[test]
    fn checked_paints_a_tick_not_a_filled_square() {
        let mut runtime = UiRuntime::new(Checkbox::with_checked(true));
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("checkbox layout succeeds");
        let mut display_list = drawen_render::DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("checkbox paint succeeds");
        let capsules = display_list
            .commands()
            .iter()
            .filter(|command| {
                matches!(
                    command,
                    drawen_render::DisplayCommand::FillRoundedRect { corners, .. } if corners.radii.top_left > 0.0
                )
            })
            .count();
        // Indicator surface plus the two tick capsules; the tick is drawn
        // under rotation transforms, never as an axis-aligned inner square.
        assert!(capsules >= 3, "tick capsules painted");
        assert!(
            display_list
                .commands()
                .iter()
                .any(|command| matches!(command, drawen_render::DisplayCommand::Transform { .. })),
            "tick segments are rotated"
        );
        assert!(
            !display_list
                .commands()
                .iter()
                .any(|command| matches!(command, drawen_render::DisplayCommand::FillRect { .. })),
            "no square mark remains"
        );
    }

    #[test]
    fn bound_checked_follows_application_state() {
        let agreed = Property::new(false);
        let checkbox = Checkbox::new();
        let checked = checkbox.checked();
        let mut runtime = UiRuntime::new(checkbox);
        let _binding = runtime.bind(&checked, &agreed);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("checkbox layout succeeds");
        assert!(!checked.get());

        agreed.set(true);
        assert!(checked.get());

        agreed.set(false);
        assert!(!checked.get());
    }

    #[test]
    fn set_checked_emits_changed_but_not_toggled() {
        let checkbox = Checkbox::new();
        let checked = checkbox.checked();
        let changed_values = Rc::new(RefCell::new(Vec::new()));
        let toggled_values = Rc::new(RefCell::new(Vec::new()));
        let _changed = checked.subscribe({
            let changed_values = Rc::clone(&changed_values);
            move |value| changed_values.borrow_mut().push(*value)
        });
        let _toggled = checkbox.toggled().subscribe({
            let toggled_values = Rc::clone(&toggled_values);
            move |value| toggled_values.borrow_mut().push(*value)
        });
        let mut runtime = UiRuntime::new(checkbox);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("checkbox layout succeeds");

        // A programmatic write emits changed, never toggled.
        checked.set(true);
        assert_eq!(*changed_values.borrow(), vec![true]);
        assert!(toggled_values.borrow().is_empty());

        // User interaction emits both.
        let _ = runtime.dispatch_event(&pointer(true));
        let _ = runtime.dispatch_event(&pointer(false));
        assert_eq!(*changed_values.borrow(), vec![true, false]);
        assert_eq!(*toggled_values.borrow(), vec![false]);
    }

    #[test]
    fn disabled_checkbox_ignores_pointer_and_keyboard() {
        let checkbox = Checkbox::new().with_enabled(false);
        let values = Rc::new(RefCell::new(Vec::new()));
        let _subscription = checkbox.toggled().subscribe({
            let values = Rc::clone(&values);
            move |value| values.borrow_mut().push(*value)
        });
        let enabled = checkbox.enabled();
        let mut runtime = UiRuntime::new(checkbox);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("checkbox layout succeeds");

        let _ = runtime.dispatch_event(&pointer(true));
        let _ = runtime.dispatch_event(&pointer(false));
        let _ = runtime.dispatch_event(&key());
        assert!(values.borrow().is_empty());
        assert!(
            runtime
                .widget_as::<Checkbox>(runtime.root())
                .expect("root is the checkbox")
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
