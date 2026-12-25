use drawen_core::{
    Constraints, InputEvent, Key, NamedKey, Point, PointerButton, PointerId, Rect, Size,
};
use drawen_render::PaintContext;
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, DssStyle, EventContext, EventPhase, EventStatus, LayoutContext,
    LayoutResult, Property, PropertyRegistration, Signal, StyleTarget, UiEnvironment, Widget,
};

const DEFAULT_WIDTH: f32 = 160.0;
const CONTROL_HEIGHT: f32 = 24.0;
const TRACK_HEIGHT: f32 = 4.0;
const THUMB_RADIUS: f32 = 8.0;

/// A horizontal control for selecting a continuous value from a finite range.
///
/// The value is a clamped [`Property`]: bind application state to it with
/// `runtime.bind(&slider.value(), &state.volume)` and every copied write stays
/// inside `[minimum, maximum]`. User interaction additionally emits
/// [`Self::changed`].
pub struct Slider {
    minimum: f32,
    maximum: f32,
    value: Property<f32>,
    changed: Signal<f32>,
    dragging: Option<PointerId>,
    size: Size,
    label: Option<String>,
    enabled: Property<bool>,
}

impl Slider {
    /// Creates a slider initialized to `minimum`.
    ///
    /// # Panics
    ///
    /// Panics when either bound is non-finite or `minimum` exceeds `maximum`.
    #[must_use]
    pub fn new(minimum: f32, maximum: f32) -> Self {
        Self::with_value(minimum, maximum, minimum)
    }

    /// Creates a slider with `value`, clamped to its finite inclusive range.
    ///
    /// # Panics
    ///
    /// Panics when a bound or value is non-finite, or when `minimum` exceeds
    /// `maximum`.
    #[must_use]
    pub fn with_value(minimum: f32, maximum: f32, value: f32) -> Self {
        assert_valid_range(minimum, maximum);
        assert!(value.is_finite(), "slider value must be finite");
        Self {
            minimum,
            maximum,
            value: Property::normalized(value, move |value: f32| {
                if value.is_finite() {
                    value.clamp(minimum, maximum)
                } else {
                    minimum
                }
            }),
            changed: Signal::new(),
            dragging: None,
            size: Size::ZERO,
            label: None,
            enabled: Property::new(true),
        }
    }

    /// Returns this slider with an accessible name, such as "Volume".
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.set_label(label);
        self
    }

    /// Sets the accessible name reported to assistive technology.
    pub fn set_label(&mut self, label: impl Into<String>) {
        self.label = Some(label.into());
    }

    /// Returns the minimum selectable value.
    #[must_use]
    pub const fn minimum(&self) -> f32 {
        self.minimum
    }

    /// Returns the maximum selectable value.
    #[must_use]
    pub const fn maximum(&self) -> f32 {
        self.maximum
    }

    /// Returns the value property shared with this slider.
    ///
    /// Every write is clamped to `[minimum, maximum]` before it is stored,
    /// including `UiRuntime::bind` copies, so bound application state stays in
    /// range; a non-finite write falls back to `minimum`. Bind state with
    /// `runtime.bind(&slider.value(), &state.volume)` and read the scalar with
    /// `slider.value().get()`. The property's `changed` signal fires on every
    /// write; [`Self::changed`] fires only on user interaction.
    pub fn value(&self) -> Property<f32> {
        self.value.clone()
    }

    /// Sets the current value, clamped to the finite inclusive range.
    ///
    /// Emits `value().changed()` when the clamped value differs, but not the
    /// user-only [`Self::changed`] signal. When the property is watched or
    /// bound through the runtime, the change invalidates paint.
    ///
    /// # Panics
    ///
    /// Panics when `value` is non-finite.
    pub fn set_value(&mut self, value: f32) {
        assert!(value.is_finite(), "slider value must be finite");
        self.value.set(value);
    }

    /// Returns a signal emitted when the user changes the value.
    #[must_use]
    pub fn changed(&self) -> Signal<f32> {
        self.changed.clone()
    }

    /// Returns the enabled property shared with this slider.
    ///
    /// A disabled slider ignores pointer and keyboard input, skips sequential
    /// focus, reports the disabled accessibility state (styled as
    /// `slider:disabled` in DSS), and paints muted colors. Bind application
    /// state with `runtime.bind(&slider.enabled(), &state.allow_edit)`.
    pub fn enabled(&self) -> Property<bool> {
        self.enabled.clone()
    }

    /// Returns whether the slider accepts input.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled.get()
    }

    /// Sets whether the slider accepts input.
    ///
    /// Disabling stops an in-flight drag from moving the value; the captured
    /// pointer is still released on its up event. When the property is watched
    /// or bound through the runtime, the change invalidates paint.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled.set(enabled);
    }

    /// Returns this slider with the supplied enabled state.
    #[must_use]
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.set_enabled(enabled);
        self
    }

    fn set_user_value(&mut self, value: f32, context: &mut EventContext<'_>) {
        let value = value.clamp(self.minimum, self.maximum);
        if (self.value.get() - value).abs() <= f32::EPSILON {
            return;
        }
        if self.value.set(value) {
            self.changed.emit(&value);
            context.request_redraw();
        }
    }

    fn set_value_from_position(&mut self, position: Point, context: &mut EventContext<'_>) {
        let track = track_bounds(self.size);
        let ratio = if track.size.width() > 0.0 {
            ((position.x - track.origin.x) / track.size.width()).clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.set_user_value(
            self.minimum + (self.maximum - self.minimum) * ratio,
            context,
        );
    }

    fn keyboard_step(&self) -> f32 {
        (self.maximum - self.minimum) / 100.0
    }

    fn keyboard_page_step(&self) -> f32 {
        (self.maximum - self.minimum) / 10.0
    }
}

impl Widget for Slider {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.paint(&self.value);
        properties.paint(&self.enabled);
    }

    fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width()
        } else {
            DEFAULT_WIDTH
        };
        self.size = constraints.constrain(size(width, CONTROL_HEIGHT));
        LayoutResult::new(self.size)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("slider")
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
        let accent = style.accent.unwrap_or_else(|| theme.accent());
        let accent = if self.is_enabled() {
            accent
        } else {
            accent.mix(theme.disabled_foreground(), 0.5)
        };
        let transition = context.transition();
        let track = track_bounds(bounds.size);
        let track = offset_rect(track, bounds.origin);
        let thumb_center = track.origin.x + track.size.width() * self.value_ratio();
        let filled = Rect::new(
            track.origin,
            size(
                (thumb_center - track.origin.x).max(0.0),
                track.size.height(),
            ),
        );
        let base_corners = style.corner_radius_or(THUMB_RADIUS).clamped(THUMB_RADIUS);
        let thumb_scale = 1.0 + transition.hover() * 0.06 + transition.press() * 0.1;
        // The thumb's placement math is circular, so its geometry follows the
        // largest corner while the painted corners keep their proportions.
        let thumb_radius = base_corners.max() * thumb_scale;
        let thumb_corners = base_corners.scaled(thumb_scale);
        let thumb = Rect::new(
            Point::new(
                thumb_center - thumb_radius,
                bounds.origin.y + (bounds.size.height() - thumb_radius * 2.0) / 2.0,
            ),
            size(thumb_radius * 2.0, thumb_radius * 2.0),
        );
        let track_radius = style
            .corner_radius_or(TRACK_HEIGHT / 2.0)
            .clamped(track.size.height() / 2.0);
        let track_bg = style.background.unwrap_or_else(|| {
            transition.control_color(
                theme.control_background(),
                theme.control_hover_background(),
                theme.control_pressed_background(),
            )
        });
        if !crate::glass::try_paint_glass_control(context, track, track_radius, track_bg, theme) {
            context.fill_rounded_rect(track, track_radius, track_bg);
        }
        if let Some(border) = style.border {
            context.stroke_rounded_rect(track, track_radius, border.width, border.color);
        }
        if filled.size.width() > 0.0 {
            context.fill_rounded_rect(filled, track_radius, accent);
        }
        let thumb_color =
            transition.control_color(accent, accent.lighten(0.06), accent.darken(0.06));
        context.draw_shadow(thumb, thumb_corners, 3.0, theme.shadow());
        context.fill_rounded_rect(thumb, thumb_corners, thumb_color);
        context.stroke_rounded_rect(
            thumb,
            thumb_corners,
            1.0,
            theme.accent_foreground().with_alpha(0.35),
        );
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer)
                if pointer.button == Some(PointerButton::Primary) && self.is_enabled() =>
            {
                self.dragging = Some(pointer.pointer_id);
                self.set_value_from_position(pointer.position, context);
                context.capture_pointer(pointer.pointer_id);
                context.request_focus();
                EventStatus::Handled
            }
            InputEvent::PointerMove(pointer)
                if self.dragging == Some(pointer.pointer_id) && self.is_enabled() =>
            {
                self.set_value_from_position(pointer.position, context);
                EventStatus::Handled
            }
            InputEvent::PointerUp(pointer) if self.dragging == Some(pointer.pointer_id) => {
                if self.is_enabled() {
                    self.set_value_from_position(pointer.position, context);
                }
                self.dragging = None;
                context.release_pointer(pointer.pointer_id);
                EventStatus::Handled
            }
            InputEvent::PointerCancel(pointer) if self.dragging == Some(pointer.pointer_id) => {
                self.dragging = None;
                context.release_pointer(pointer.pointer_id);
                EventStatus::Handled
            }
            // Arrow auto-repeat is honored so a held key keeps stepping; the
            // value dedup makes repeats at a bound a no-op.
            InputEvent::KeyDown(key) if self.is_enabled() => match key.key {
                Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowDown) => {
                    self.set_user_value(self.value.get() - self.keyboard_step(), context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::ArrowRight | NamedKey::ArrowUp) => {
                    self.set_user_value(self.value.get() + self.keyboard_step(), context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::PageDown) => {
                    self.set_user_value(self.value.get() - self.keyboard_page_step(), context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::PageUp) => {
                    self.set_user_value(self.value.get() + self.keyboard_page_step(), context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::Home) => {
                    self.set_user_value(self.minimum, context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::End) => {
                    self.set_user_value(self.maximum, context);
                    EventStatus::Handled
                }
                _ => EventStatus::Ignored,
            },
            _ => EventStatus::Ignored,
        }
    }

    fn accepts_focus(&self) -> bool {
        self.is_enabled()
    }

    fn accessibility(&self) -> Accessibility {
        let mut accessibility = Accessibility::new(AccessibilityRole::Slider).with_numeric_value(
            f64::from(self.value.get()),
            f64::from(self.minimum),
            f64::from(self.maximum),
        );
        if let Some(label) = &self.label {
            accessibility = accessibility.with_label(label.clone());
        }
        if !self.is_enabled() {
            return accessibility.with_states(AccessibilityState::DISABLED);
        }
        accessibility
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(
                AccessibilityActions::FOCUS
                    | AccessibilityActions::SET_VALUE
                    | AccessibilityActions::INCREMENT
                    | AccessibilityActions::DECREMENT,
            )
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        if !self.is_enabled() {
            return false;
        }
        match action {
            AccessibilityAction::SetValue(value) => {
                let Ok(value) = value.parse::<f32>() else {
                    return false;
                };
                self.set_accessibility_value(value);
                true
            }
            AccessibilityAction::Increment => {
                self.set_accessibility_value(self.value.get() + self.keyboard_step());
                true
            }
            AccessibilityAction::Decrement => {
                self.set_accessibility_value(self.value.get() - self.keyboard_step());
                true
            }
            _ => false,
        }
    }
}

impl Slider {
    fn set_accessibility_value(&mut self, value: f32) {
        if !value.is_finite() {
            return;
        }
        if self.value.set(value) {
            self.changed.emit(&self.value.get());
        }
    }

    fn value_ratio(&self) -> f32 {
        let range = self.maximum - self.minimum;
        if range > 0.0 {
            (self.value.get() - self.minimum) / range
        } else {
            0.0
        }
    }
}

fn assert_valid_range(minimum: f32, maximum: f32) {
    assert!(
        minimum.is_finite() && maximum.is_finite() && minimum <= maximum,
        "slider range must be finite and ordered"
    );
}

fn track_bounds(bounds_size: Size) -> Rect {
    let width = (bounds_size.width() - THUMB_RADIUS * 2.0).max(0.0);
    Rect::new(
        Point::new(
            THUMB_RADIUS.min(bounds_size.width() / 2.0),
            (bounds_size.height() - TRACK_HEIGHT) / 2.0,
        ),
        size(width, TRACK_HEIGHT.min(bounds_size.height())),
    )
}

fn offset_rect(rect: Rect, offset: Point) -> Rect {
    Rect::new(
        Point::new(rect.origin.x + offset.x, rect.origin.y + offset.y),
        rect.size,
    )
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("slider sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_core::{KeyCode, Modifiers, PointerButtons, PointerEvent};
    use drawen_ui::UiRuntime;

    use super::*;

    #[test]
    fn pointer_drag_and_keyboard_emit_clamped_values() {
        let slider = Slider::new(0.0, 100.0);
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = slider.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |value| changes.borrow_mut().push(*value)
        });
        let mut runtime = UiRuntime::new(slider);
        runtime
            .layout(Constraints::tight(size(100.0, CONTROL_HEIGHT)).expect("valid constraints"))
            .expect("slider layout succeeds");

        let _ = runtime.dispatch_event(&pointer(InputEventKind::Down, 8.0));
        let _ = runtime.dispatch_event(&pointer(InputEventKind::Move, 92.0));
        let _ = runtime.dispatch_event(&pointer(InputEventKind::Up, 120.0));
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowLeft));

        assert_eq!(*changes.borrow(), vec![100.0, 99.0]);
    }

    #[test]
    fn disabled_slider_ignores_input_and_reports_disabled() {
        let slider = Slider::new(0.0, 100.0).with_enabled(false);
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = slider.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |value| changes.borrow_mut().push(*value)
        });
        assert!(!slider.accepts_focus());
        assert!(
            slider
                .accessibility()
                .states
                .contains(AccessibilityState::DISABLED)
        );
        let mut runtime = UiRuntime::new(slider);
        runtime
            .layout(Constraints::tight(size(100.0, CONTROL_HEIGHT)).expect("valid constraints"))
            .expect("slider layout succeeds");

        let _ = runtime.dispatch_event(&pointer(InputEventKind::Down, 92.0));
        let _ = runtime.dispatch_event(&pointer(InputEventKind::Up, 92.0));
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowRight));
        assert!(changes.borrow().is_empty());
        assert!(
            !runtime.perform_accessibility_action(runtime.root(), &AccessibilityAction::Increment)
        );
    }

    #[test]
    fn programmatic_value_is_clamped_without_emitting_user_changed() {
        let mut slider = Slider::with_value(10.0, 20.0, 30.0);
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = slider.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |value| changes.borrow_mut().push(*value)
        });

        slider.set_value(-5.0);

        assert!((slider.value().get() - 10.0).abs() <= f32::EPSILON);
        assert!(changes.borrow().is_empty());
    }

    #[test]
    fn bound_value_is_clamped_to_the_range() {
        let volume = Property::new(0.5_f32);
        let slider = Slider::new(0.0, 1.0);
        let value = slider.value();
        let mut runtime = UiRuntime::new(slider);
        let _binding = runtime.bind(&value, &volume);
        runtime
            .layout(Constraints::tight(size(100.0, CONTROL_HEIGHT)).expect("valid constraints"))
            .expect("slider layout succeeds");
        assert!((value.get() - 0.5).abs() <= f32::EPSILON);

        // A binding copies the source verbatim; the property clamps it.
        volume.set(2.0);
        assert!((value.get() - 1.0).abs() <= f32::EPSILON);

        volume.set(-1.0);
        assert!(value.get().abs() <= f32::EPSILON);
    }

    #[test]
    fn set_value_emits_property_changed_but_not_user_changed() {
        let slider = Slider::new(0.0, 100.0);
        let value = slider.value();
        let property_changes = Rc::new(RefCell::new(Vec::new()));
        let user_changes = Rc::new(RefCell::new(Vec::new()));
        let _property = value.subscribe({
            let property_changes = Rc::clone(&property_changes);
            move |value| property_changes.borrow_mut().push(*value)
        });
        let _user = slider.changed().subscribe({
            let user_changes = Rc::clone(&user_changes);
            move |value| user_changes.borrow_mut().push(*value)
        });
        let mut runtime = UiRuntime::new(slider);
        runtime
            .layout(Constraints::tight(size(100.0, CONTROL_HEIGHT)).expect("valid constraints"))
            .expect("slider layout succeeds");

        // A programmatic write emits the property signal, never the user one.
        value.set(40.0);
        assert_eq!(*property_changes.borrow(), vec![40.0]);
        assert!(user_changes.borrow().is_empty());

        // User interaction emits both.
        let _ = runtime.dispatch_event(&pointer(InputEventKind::Down, 92.0));
        let _ = runtime.dispatch_event(&pointer(InputEventKind::Up, 92.0));
        assert_eq!(property_changes.borrow().len(), 2);
        assert_eq!(user_changes.borrow().len(), 1);
    }

    #[test]
    fn held_arrow_key_keeps_stepping_via_repeat() {
        let slider = Slider::with_value(0.0, 100.0, 50.0);
        let mut runtime = UiRuntime::new(slider);
        runtime
            .layout(Constraints::tight(size(100.0, CONTROL_HEIGHT)).expect("valid constraints"))
            .expect("slider layout succeeds");
        let root = runtime.root();
        runtime.focus_widget(root).expect("focus slider");
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowRight));
        let _ = runtime.dispatch_event(&repeat_key(NamedKey::ArrowRight));
        let _ = runtime.dispatch_event(&repeat_key(NamedKey::ArrowRight));
        let value = runtime
            .widget_as::<Slider>(root)
            .expect("slider exists")
            .value()
            .get();
        assert!((value - 53.0).abs() <= 1e-3);
    }

    #[test]
    fn page_keys_step_by_a_tenth_of_the_range() {
        let slider = Slider::with_value(0.0, 100.0, 50.0);
        let mut runtime = UiRuntime::new(slider);
        runtime
            .layout(Constraints::tight(size(100.0, CONTROL_HEIGHT)).expect("valid constraints"))
            .expect("slider layout succeeds");
        let root = runtime.root();
        runtime.focus_widget(root).expect("focus slider");
        let _ = runtime.dispatch_event(&key(NamedKey::PageUp));
        let _ = runtime.dispatch_event(&key(NamedKey::PageDown));
        let _ = runtime.dispatch_event(&key(NamedKey::PageDown));
        let value = runtime
            .widget_as::<Slider>(root)
            .expect("slider exists")
            .value()
            .get();
        assert!((value - 40.0).abs() <= 1e-3);
    }

    #[test]
    fn accessibility_reports_the_label() {
        let slider = Slider::new(0.0, 1.0).with_label("Volume");
        let mut runtime = UiRuntime::new(slider);
        runtime
            .layout(Constraints::tight(size(100.0, CONTROL_HEIGHT)).expect("valid constraints"))
            .expect("slider layout succeeds");
        let tree = runtime.semantic_tree();
        let node = tree.node(runtime.root()).expect("slider is semantic");
        assert_eq!(node.label(), Some("Volume"));
    }

    #[derive(Clone, Copy)]
    enum InputEventKind {
        Down,
        Move,
        Up,
    }

    fn pointer(kind: InputEventKind, x: f32) -> InputEvent {
        let event = PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(x, 12.0),
            button: Some(PointerButton::Primary),
            buttons: match kind {
                InputEventKind::Down | InputEventKind::Move => PointerButtons::PRIMARY,
                InputEventKind::Up => PointerButtons::NONE,
            },
            modifiers: Modifiers::NONE,
            ..Default::default()
        };
        match kind {
            InputEventKind::Down => InputEvent::PointerDown(event),
            InputEventKind::Move => InputEvent::PointerMove(event),
            InputEventKind::Up => InputEvent::PointerUp(event),
        }
    }

    fn key(key: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(key),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    fn repeat_key(key: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(key),
            code: KeyCode::Unidentified,
            repeat: true,
            modifiers: Modifiers::NONE,
        })
    }
}
