use std::time::Duration;

use drawen_core::{
    Affine, Color, Constraints, CornerRadii, InputEvent, Insets, Key, NamedKey, Point,
    PointerButton, Rect, Size,
};
use drawen_render::PaintContext;
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, ChildLayout, DssStyle, EventContext, EventPhase, EventStatus,
    LayoutContext, LayoutResult, Property, PropertyRegistration, PseudoClass, Signal, StyleTarget,
    SurfaceStyle, UiEnvironment, Widget,
};

use crate::Text;

/// Locally overridable visual properties for a [`Button`].
///
/// Missing values are resolved from the runtime theme. The surface's `padding`,
/// `corner_radius`, and `border` apply in every interaction state.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ButtonStyle {
    /// Shared surface appearance for every button state.
    pub surface: SurfaceStyle,
    /// Background while the button is idle.
    pub background: Option<Color>,
    /// Background while a pointer hovers over the button.
    pub hover_background: Option<Color>,
    /// Background while the primary pointer presses the button.
    pub pressed_background: Option<Color>,
}

/// A clickable single-child control with a rectangular background.
///
/// Its direct child is owned by [`drawen_ui::UiRuntime`] and should be appended to
/// the button node before layout.
pub struct Button {
    style: ButtonStyle,
    label: Option<Text>,
    label_bounds: Option<Rect>,
    activated: Signal<()>,
    enabled: Property<bool>,
    selected: Property<bool>,
    pressed: bool,
    pressed_pointer: Option<drawen_core::PointerId>,
    pointer_inside: bool,
    size: Size,
    press_progress: f32,
    animation: Duration,
    reduced_motion: bool,
}

impl Button {
    /// Creates an empty button whose appearance is resolved from the runtime theme.
    ///
    /// Its colors are resolved from the runtime [`drawen_ui::Theme`] until
    /// [`Self::set_backgrounds`] or a local [`ButtonStyle`] is supplied.
    #[must_use]
    pub fn new() -> Self {
        Self {
            style: ButtonStyle::default(),
            label: None,
            label_bounds: None,
            activated: Signal::new(),
            enabled: Property::new(true),
            selected: Property::new(false),
            pressed: false,
            pressed_pointer: None,
            pointer_inside: false,
            size: Size::ZERO,
            press_progress: 0.0,
            animation: Duration::ZERO,
            reduced_motion: false,
        }
    }

    /// Creates a button with an inline theme-aware [`Text::label`] so common
    /// text buttons do not need a separate child node.
    ///
    /// If a runtime child is appended to the button, the child takes
    /// precedence over the inline label.
    #[must_use]
    pub fn labeled(text: impl Into<String>) -> Self {
        Self::new().with_label(text)
    }

    /// Attaches or replaces this button's inline [`Text::label`].
    #[must_use]
    pub fn with_label(mut self, text: impl Into<String>) -> Self {
        self.label = Some(Text::label(text));
        self
    }

    /// Returns the bindable text property of this button's inline label, if
    /// created with [`Self::labeled`] or [`Self::with_label`].
    #[must_use]
    pub fn label(&self) -> Option<Property<String>> {
        self.label.as_ref().map(Text::text)
    }

    /// Sets the button's normal and pressed background colors.
    pub fn set_backgrounds(&mut self, normal: Color, pressed: Color) {
        self.style.background = Some(normal);
        self.style.pressed_background = Some(pressed);
    }

    /// Sets the inset between the button edge and its child.
    pub fn set_padding(&mut self, padding: Insets) {
        self.style.surface.padding = Some(padding);
    }

    /// Replaces the button's local visual style.
    pub fn set_style(&mut self, style: ButtonStyle) {
        self.style = style;
    }

    /// Returns the button's local visual style.
    #[must_use]
    pub const fn style(&self) -> ButtonStyle {
        self.style
    }

    /// Returns this button with `style` applied locally.
    #[must_use]
    pub fn with_style(mut self, style: ButtonStyle) -> Self {
        self.set_style(style);
        self
    }

    /// Returns this button with a normal background color.
    #[must_use]
    pub fn with_background(mut self, color: Color) -> Self {
        self.style.background = Some(color);
        self
    }

    /// Returns this button with a hover background color.
    #[must_use]
    pub fn with_hover_background(mut self, color: Color) -> Self {
        self.style.hover_background = Some(color);
        self
    }

    /// Returns this button with a pressed background color.
    #[must_use]
    pub fn with_pressed_background(mut self, color: Color) -> Self {
        self.style.pressed_background = Some(color);
        self
    }

    /// Returns this button with a border.
    #[must_use]
    pub fn with_border(mut self, border: drawen_ui::Border) -> Self {
        self.style.surface.border = Some(border);
        self
    }

    /// Returns this button with rounded corners of `radius` logical pixels.
    #[must_use]
    pub fn with_corner_radius(mut self, radius: f32) -> Self {
        self.style.surface.corner_radius = Some(radius);
        self
    }

    /// Returns this button with an inset between its edge and direct child.
    #[must_use]
    pub fn with_padding(mut self, padding: Insets) -> Self {
        self.style.surface.padding = Some(padding);
        self
    }

    /// Returns this button with a Kawase backdrop blur of `radius` logical
    /// pixels behind its surface.
    #[must_use]
    pub fn with_backdrop_blur(mut self, radius: f32) -> Self {
        self.style.surface.backdrop_blur = Some(radius.max(0.0));
        self
    }

    /// Returns a signal emitted after a completed primary click or keyboard activation.
    #[must_use]
    pub fn activated(&self) -> Signal<()> {
        self.activated.clone()
    }

    /// Returns the enabled property shared with this button.
    ///
    /// A disabled button ignores pointer and keyboard activation, skips
    /// sequential focus, reports the disabled accessibility state (styled as
    /// `button:disabled` in DSS), and paints a muted flat background. Bind
    /// application state to it with
    /// `runtime.bind(&button.enabled(), &state.is_valid)`; the binding keeps
    /// the button in sync and wakes redraws on every change.
    pub fn enabled(&self) -> Property<bool> {
        self.enabled.clone()
    }

    /// Returns whether the button accepts activation.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled.get()
    }

    /// Sets whether the button accepts activation.
    ///
    /// Disabling cancels an in-flight press without activating; the captured
    /// pointer is still released on its up event. When the property is
    /// watched or bound through the runtime, the change invalidates paint.
    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled.set(enabled) && !enabled {
            self.pressed = false;
            self.pointer_inside = false;
        }
    }

    /// Returns this button with the supplied enabled state.
    #[must_use]
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.set_enabled(enabled);
        self
    }

    /// Returns the selected property shared with this button.
    ///
    /// A selected button matches `button:selected` in DSS, reports
    /// [`AccessibilityState::SELECTED`], and uses the theme's accent surface
    /// when no local or DSS background overrides it. Selection is plain state
    /// driven by the application (through [`Self::with_selected`],
    /// [`Self::set_selected`], or `runtime.bind`); clicking the button still
    /// only emits [`Self::activated`].
    pub fn selected(&self) -> Property<bool> {
        self.selected.clone()
    }

    /// Returns whether the button is marked selected.
    #[must_use]
    pub fn is_selected(&self) -> bool {
        self.selected.get()
    }

    /// Sets whether the button is marked selected.
    pub fn set_selected(&mut self, selected: bool) {
        self.selected.set(selected);
    }

    /// Returns this button with the supplied selected state.
    #[must_use]
    pub fn with_selected(mut self, selected: bool) -> Self {
        self.set_selected(selected);
        self
    }

    /// Returns whether the button is currently pressed.
    #[must_use]
    pub const fn is_pressed(&self) -> bool {
        self.pressed
    }
}

impl Default for Button {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for Button {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.paint(&self.enabled);
        properties.paint(&self.selected);
        if let Some(label) = &self.label {
            label.register_properties(properties);
        }
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        let environment = context.environment();
        self.animation = environment.theme().animation_duration();
        self.reduced_motion = !environment.animations_enabled() || self.animation.is_zero();
        let padding = self
            .style
            .surface
            .padding
            .or(style.padding)
            .unwrap_or_else(|| environment.theme().control_padding());
        let max = constraints.max();
        let child_max = size(
            (max.width() - padding.horizontal()).max(0.0),
            (max.height() - padding.vertical()).max(0.0),
        );
        let mut children = Vec::new();
        let content_size = if context.child_count() == 1 {
            self.label_bounds = None;
            let (id, layout) = context
                .layout_child(0, Constraints::loose(child_max))
                .expect("runtime child index is valid");
            children.push(ChildLayout::new(id, Point::new(padding.left, padding.top)));
            layout.size()
        } else if let Some(label) = &mut self.label {
            let layout = label.layout(context, Constraints::loose(child_max));
            self.label_bounds = Some(Rect::new(
                Point::new(padding.left, padding.top),
                layout.size(),
            ));
            layout.size()
        } else {
            self.label_bounds = None;
            Size::ZERO
        };
        let size = constraints.constrain(size(
            content_size.width() + padding.horizontal(),
            content_size.height() + padding.vertical(),
        ));
        self.size = size;
        LayoutResult::with_children(size, children)
    }

    fn style_target(&self) -> StyleTarget {
        let mut target = StyleTarget::new("button");
        if self.pressed {
            target = target.with_state(PseudoClass::Pressed);
        }
        if self.is_selected() {
            target = target.with_state(PseudoClass::Selected);
        }
        target
    }

    // Exact comparison is intentional: progress only moves between exact
    // targets or by clamped arithmetic, so equality marks a settled press.
    #[allow(clippy::float_cmp)]
    fn advance_animation(&mut self, delta: Duration, settle: bool) -> bool {
        let target = if self.pressed { 1.0 } else { 0.0 };
        if settle || self.reduced_motion || self.animation.is_zero() {
            let changed = self.press_progress != target;
            self.press_progress = target;
            return changed;
        }
        let step = (delta.as_secs_f32() / self.animation.as_secs_f32()).clamp(0.0, 1.0);
        approach(&mut self.press_progress, target, step)
    }

    fn is_animating(&self) -> bool {
        let target = if self.pressed { 1.0 } else { 0.0 };
        (self.press_progress - target).abs() > f32::EPSILON
    }

    fn subtree_transform(&self, bounds: Rect) -> Affine {
        if self.press_progress <= 0.0 {
            return Affine::IDENTITY;
        }
        // A 1% pressed scale pivoting on the button center; the label child
        // scales with the surface because the runtime wraps the whole subtree.
        let scale = 1.0 - 0.01 * self.press_progress.clamp(0.0, 1.0);
        let center_x = bounds.origin.x + bounds.size.width() / 2.0;
        let center_y = bounds.origin.y + bounds.size.height() / 2.0;
        Affine::translate(-center_x, -center_y)
            .then(Affine::scale(scale, scale))
            .then(Affine::translate(center_x, center_y))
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
        let selected = self.is_selected();
        let styled_idle = self.style.background.or(style.background);
        let idle = styled_idle.unwrap_or_else(|| {
            if selected {
                theme.accent()
            } else {
                theme.control_background()
            }
        });
        let hover = self
            .style
            .hover_background
            .or(styled_idle)
            .unwrap_or_else(|| {
                if selected {
                    theme.accent().mix(theme.foreground(), 0.1)
                } else {
                    theme.control_hover_background()
                }
            });
        let pressed = self
            .style
            .pressed_background
            .or(styled_idle)
            .unwrap_or_else(|| {
                if selected {
                    theme.accent().mix(theme.background(), 0.15)
                } else {
                    theme.control_pressed_background()
                }
            });
        let background = if self.is_enabled() {
            context.transition().control_color(idle, hover, pressed)
        } else {
            idle.mix(theme.disabled_foreground(), 0.5)
        };
        let radius = self
            .style
            .surface
            .corner_radius
            .map(CornerRadii::all)
            .or(style.corner_radius)
            .unwrap_or_else(|| CornerRadii::all(theme.corner_radius()));
        let corners = crate::glass::style_corners(radius, style, theme);
        let dss_gradient = self
            .style
            .surface
            .background
            .is_none()
            .then_some(style.background_gradient.as_ref())
            .flatten();
        if let Some(gradient) = dss_gradient {
            if let Some(blur) = self.style.surface.backdrop_blur
                && blur > 0.0
            {
                context.backdrop_blur(bounds, corners, blur);
            }
            context.fill_rounded_gradient(bounds, corners, std::sync::Arc::clone(gradient));
        } else if !crate::glass::try_paint_glass_control_with_blur(
            context,
            bounds,
            corners,
            background,
            self.style.surface.backdrop_blur,
            theme,
        ) {
            if let Some(blur) = self.style.surface.backdrop_blur
                && blur > 0.0
            {
                context.backdrop_blur(bounds, corners, blur);
            }
            context.fill_rounded_rect(bounds, corners, background);
        }
        crate::glass::paint_surface_border(
            context,
            bounds,
            corners,
            self.style.surface.border,
            style,
        );
        if let (Some(label), Some(relative)) = (&self.label, self.label_bounds) {
            let label_rect = Rect::new(
                Point::new(
                    bounds.origin.x + relative.origin.x,
                    bounds.origin.y + relative.origin.y,
                ),
                relative.size,
            );
            label.paint_styled(context, environment, label_rect, style);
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
                self.pressed = true;
                self.pressed_pointer = Some(pointer.pointer_id);
                self.pointer_inside = true;
                context.capture_pointer(pointer.pointer_id);
                context.request_focus();
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerUp(pointer)
                if pointer.button == Some(PointerButton::Primary)
                    && self.pressed_pointer == Some(pointer.pointer_id) =>
            {
                let activate =
                    self.pressed && self.is_enabled() && self.size.contains(pointer.position);
                self.pressed = false;
                self.pressed_pointer = None;
                self.pointer_inside = false;
                context.release_pointer(pointer.pointer_id);
                context.request_redraw();
                if activate {
                    self.activated.emit(&());
                }
                EventStatus::Handled
            }
            InputEvent::PointerCancel(pointer)
                if self.pressed_pointer == Some(pointer.pointer_id) =>
            {
                self.pressed = false;
                self.pressed_pointer = None;
                self.pointer_inside = false;
                context.release_pointer(pointer.pointer_id);
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerEnter(_) => {
                self.pointer_inside = true;
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerLeave(_) => {
                self.pointer_inside = false;
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::KeyDown(key)
                if !key.repeat
                    && self.is_enabled()
                    && context.current_target() == context.target()
                    && matches!(key.key, Key::Named(NamedKey::Enter | NamedKey::Space)) =>
            {
                self.activated.emit(&());
                context.request_redraw();
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn accepts_focus(&self) -> bool {
        self.is_enabled()
    }

    fn accessibility(&self) -> Accessibility {
        let mut states = if self.is_enabled() {
            AccessibilityState::FOCUSABLE
        } else {
            AccessibilityState::DISABLED
        };
        if self.is_selected() {
            states |= AccessibilityState::SELECTED;
        }
        let mut accessibility = Accessibility::new(AccessibilityRole::Button).with_states(states);
        if self.label_bounds.is_some()
            && let Some(label) = &self.label
        {
            accessibility = accessibility.with_label(label.text().get());
        }
        if self.is_enabled() {
            accessibility.with_actions(AccessibilityActions::FOCUS | AccessibilityActions::CLICK)
        } else {
            accessibility
        }
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        if self.is_enabled() && matches!(action, AccessibilityAction::Click) {
            self.activated.emit(&());
            true
        } else {
            false
        }
    }
}

/// Moves `current` toward `target` by at most `step`, returning whether it
/// changed.
// Exact comparisons are intentional: values only move between exact targets
// or by clamped arithmetic, so equality marks a settled press.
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
    Size::new(width, height).expect("button layout sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use drawen_core::{
        Color, Constraints, InputEvent, Key, KeyCode, Modifiers, NamedKey, Point, PointerButtons,
        PointerEvent, PointerId, Size,
    };
    use drawen_render::{DisplayCommand, DisplayList, FontdueTextShaper, TextStyle};
    use drawen_ui::{
        AccessibilityState, EventStatus, LightTheme, Property, Theme, UiRuntime, Widget,
    };

    use crate::{Checkbox, Text};

    use super::Button;

    #[derive(Clone, Copy)]
    struct ButtonTheme;

    impl Theme for ButtonTheme {
        fn background(&self) -> Color {
            Color::BLACK
        }

        fn foreground(&self) -> Color {
            Color::WHITE
        }

        fn accent(&self) -> Color {
            Color::rgba8(30, 40, 50, 255)
        }

        fn control_background(&self) -> Color {
            Color::rgba8(10, 20, 30, 255)
        }

        fn control_pressed_background(&self) -> Color {
            Color::rgba8(40, 50, 60, 255)
        }

        fn control_hover_background(&self) -> Color {
            Color::rgba8(25, 35, 45, 255)
        }

        fn spacing(&self) -> f32 {
            0.0
        }

        fn font_size(&self) -> f32 {
            12.0
        }

        fn corner_radius(&self) -> f32 {
            0.0
        }
    }

    #[test]
    fn blends_hover_color_over_the_transition_duration() {
        let mut runtime =
            UiRuntime::with_environment(Button::new(), drawen_ui::UiEnvironment::new(ButtonTheme));
        runtime
            .layout(
                Constraints::tight(Size::new(20.0, 20.0).expect("valid button size"))
                    .expect("valid constraints"),
            )
            .expect("button layout succeeds");
        let _ = runtime.dispatch_event(&pointer_move(Point::new(10.0, 10.0)));
        runtime.advance_animations(ButtonTheme.animation_duration() / 2);
        let mut list_mid = DisplayList::new();
        runtime
            .paint(&mut drawen_render::PaintContext::new(&mut list_mid))
            .expect("button paint succeeds");

        let color = fill_color(&list_mid);
        let expected = ButtonTheme
            .control_background()
            .mix(ButtonTheme.control_hover_background(), 0.5);
        assert!((color.red - expected.red).abs() < 0.01);
        assert!((color.green - expected.green).abs() < 0.01);
        assert!((color.blue - expected.blue).abs() < 0.01);
        assert_ne!(color, ButtonTheme.control_background());
        assert_ne!(color, ButtonTheme.control_hover_background());
    }

    #[test]
    fn resolves_normal_and_pressed_backgrounds_from_the_runtime_theme() {
        let mut runtime =
            UiRuntime::with_environment(Button::new(), drawen_ui::UiEnvironment::new(ButtonTheme));
        let mut list = DisplayList::new();

        runtime
            .layout(
                Constraints::tight(Size::new(20.0, 20.0).expect("valid button size"))
                    .expect("valid constraints"),
            )
            .expect("button layout succeeds");
        runtime
            .paint(&mut drawen_render::PaintContext::new(&mut list))
            .expect("button paint succeeds");
        assert_eq!(fill_color(&list), ButtonTheme.control_background());

        let event = drawen_core::InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: drawen_core::Point::ZERO,
            button: Some(drawen_core::PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        });
        let _ = runtime.dispatch_event(&event);
        runtime.settle_animations();
        let mut pressed_list = DisplayList::new();
        runtime
            .paint(&mut drawen_render::PaintContext::new(&mut pressed_list))
            .expect("pressed button paint succeeds");

        assert_eq!(
            fill_color(&pressed_list),
            ButtonTheme.control_pressed_background()
        );
    }

    #[test]
    fn explicit_backgrounds_override_the_runtime_theme() {
        let normal = Color::rgba8(70, 80, 90, 255);
        let pressed = Color::rgba8(100, 110, 120, 255);
        let mut button = Button::new();
        button.set_backgrounds(normal, pressed);
        let mut runtime =
            UiRuntime::with_environment(button, drawen_ui::UiEnvironment::new(LightTheme));
        let mut list = DisplayList::new();

        runtime
            .layout(
                Constraints::tight(Size::new(20.0, 20.0).expect("valid button size"))
                    .expect("valid constraints"),
            )
            .expect("button layout succeeds");
        runtime
            .paint(&mut drawen_render::PaintContext::new(&mut list))
            .expect("button paint succeeds");

        assert_eq!(fill_color(&list), normal);
    }

    #[test]
    fn local_style_overrides_theme_for_hovered_and_pressed_states() {
        let normal = Color::rgba8(70, 80, 90, 255);
        let hover = Color::rgba8(100, 110, 120, 255);
        let pressed = Color::rgba8(130, 140, 150, 255);
        let button = Button::new()
            .with_background(normal)
            .with_hover_background(hover)
            .with_pressed_background(pressed)
            .with_corner_radius(9.0);
        let mut runtime =
            UiRuntime::with_environment(button, drawen_ui::UiEnvironment::new(ButtonTheme));

        runtime
            .layout(
                Constraints::tight(Size::new(20.0, 20.0).expect("valid button size"))
                    .expect("valid constraints"),
            )
            .expect("button layout succeeds");
        let _ = runtime.dispatch_event(&pointer_move(Point::ZERO));
        runtime.settle_animations();
        let mut hover_list = DisplayList::new();
        runtime
            .paint(&mut drawen_render::PaintContext::new(&mut hover_list))
            .expect("hovered button paint succeeds");
        assert_eq!(fill_color(&hover_list), hover);
        assert!((fill_radius(&hover_list) - 9.0).abs() < f32::EPSILON);

        let _ = runtime.dispatch_event(&InputEvent::PointerLeave(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(30.0, 30.0),
            button: None,
            buttons: PointerButtons::NONE,
            modifiers: Modifiers::NONE,
            ..Default::default()
        }));
        runtime.settle_animations();
        let mut normal_list = DisplayList::new();
        runtime
            .paint(&mut drawen_render::PaintContext::new(&mut normal_list))
            .expect("button paint after pointer leave succeeds");
        assert_eq!(fill_color(&normal_list), normal);

        let _ = runtime.dispatch_event(&pointer_event(Point::ZERO, true));
        runtime.settle_animations();
        let mut pressed_list = DisplayList::new();
        runtime
            .paint(&mut drawen_render::PaintContext::new(&mut pressed_list))
            .expect("pressed button paint succeeds");
        assert_eq!(fill_color(&pressed_list), pressed);
    }

    #[test]
    fn activates_only_when_the_primary_pointer_is_released_inside() {
        let activations = Rc::new(Cell::new(0));
        let button = Button::new();
        let _subscription = button.activated().subscribe({
            let activations = Rc::clone(&activations);
            move |()| activations.set(activations.get() + 1)
        });
        let mut runtime = UiRuntime::new(button);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("button layout succeeds");

        let _ = runtime.dispatch_event(&pointer_event(Point::new(1.0, 1.0), true));
        let _ = runtime.dispatch_event(&pointer_event(Point::new(30.0, 30.0), false));
        assert_eq!(activations.get(), 0);

        let _ = runtime.dispatch_event(&pointer_event(Point::new(1.0, 1.0), true));
        let _ = runtime.dispatch_event(&InputEvent::WindowFocusChanged(false));
        let _ = runtime.dispatch_event(&pointer_event(Point::new(1.0, 1.0), false));
        assert_eq!(activations.get(), 0);

        let _ = runtime.dispatch_event(&pointer_event(Point::new(1.0, 1.0), true));
        let _ = runtime.dispatch_event(&pointer_event(Point::new(1.0, 1.0), false));
        assert_eq!(activations.get(), 1);
    }

    #[test]
    fn lets_interactive_children_receive_pointer_and_keyboard_input() {
        let activations = Rc::new(Cell::new(0));
        let button = Button::new();
        let _button_subscription = button.activated().subscribe({
            let activations = Rc::clone(&activations);
            move |()| activations.set(activations.get() + 1)
        });
        let changes = Rc::new(Cell::new(0));
        let checkbox = Checkbox::new();
        let _checkbox_subscription = checkbox.toggled().subscribe({
            let changes = Rc::clone(&changes);
            move |_| changes.set(changes.get() + 1)
        });
        let mut runtime = UiRuntime::new(button);
        let checkbox = runtime
            .append_child(runtime.root(), checkbox)
            .expect("button exists");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("button layout succeeds");
        let position = runtime
            .bounds(checkbox)
            .expect("checkbox remains live")
            .origin;

        assert_eq!(
            runtime.dispatch_event(&pointer_event(position, true)),
            EventStatus::Handled
        );
        assert_eq!(
            runtime.dispatch_event(&pointer_event(position, false)),
            EventStatus::Handled
        );
        assert_eq!(runtime.focused_widget(), Some(checkbox));
        assert_eq!(changes.get(), 1);
        assert_eq!(activations.get(), 0);

        assert_eq!(
            runtime.dispatch_event(&key(NamedKey::Space)),
            EventStatus::Handled
        );
        assert_eq!(changes.get(), 2);
        assert_eq!(activations.get(), 0);

        assert_eq!(
            runtime.dispatch_event(&key(NamedKey::Enter)),
            EventStatus::Handled
        );
        assert_eq!(changes.get(), 3);
        assert_eq!(activations.get(), 0);
    }

    #[test]
    fn treats_decorative_text_as_transparent_to_pointer_hit_testing() {
        let activations = Rc::new(Cell::new(0));
        let button = Button::new();
        let _subscription = button.activated().subscribe({
            let activations = Rc::clone(&activations);
            move |()| activations.set(activations.get() + 1)
        });
        let mut runtime = UiRuntime::new(button);
        let label = runtime
            .append_child(
                runtime.root(),
                Text::new(FontdueTextShaper::ubuntu_light().layout(
                    "Нажать",
                    &TextStyle::new(16.0, Color::BLACK),
                    None,
                )),
            )
            .expect("button exists");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("button layout succeeds");
        let position = runtime.bounds(label).expect("label remains live").origin;

        assert_eq!(
            runtime.dispatch_event(&pointer_event(position, true)),
            EventStatus::Handled
        );
        assert_eq!(
            runtime.dispatch_event(&pointer_event(position, false)),
            EventStatus::Handled
        );
        assert_eq!(activations.get(), 1);
    }

    #[test]
    fn semantic_name_comes_from_the_text_child() {
        let mut runtime = UiRuntime::new(Button::new());
        runtime
            .append_child(
                runtime.root(),
                Text::new(FontdueTextShaper::ubuntu_light().layout(
                    "Save",
                    &TextStyle::new(16.0, Color::BLACK),
                    None,
                )),
            )
            .expect("button exists");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("button layout succeeds");
        let tree = runtime.semantic_tree();
        assert_eq!(
            tree.node(runtime.root())
                .expect("button is semantic")
                .label(),
            Some("Save")
        );
    }

    #[test]
    fn disabled_button_ignores_pointer_and_keyboard_activation() {
        let activations = Rc::new(Cell::new(0));
        let button = Button::new().with_enabled(false);
        let _subscription = button.activated().subscribe({
            let activations = Rc::clone(&activations);
            move |()| activations.set(activations.get() + 1)
        });
        assert!(!button.accepts_focus());
        let accessibility = button.accessibility();
        assert!(accessibility.states.contains(AccessibilityState::DISABLED));
        assert!(!accessibility.states.contains(AccessibilityState::FOCUSABLE));

        let mut runtime = UiRuntime::new(button);
        runtime
            .layout(
                Constraints::tight(Size::new(40.0, 20.0).expect("valid button size"))
                    .expect("valid constraints"),
            )
            .expect("button layout succeeds");
        let inside = Point::new(10.0, 10.0);

        let _ = runtime.dispatch_event(&pointer_event(inside, true));
        let _ = runtime.dispatch_event(&pointer_event(inside, false));
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        let _ = runtime.dispatch_event(&key(NamedKey::Space));

        assert_eq!(activations.get(), 0);
    }

    #[test]
    fn disabling_mid_press_releases_without_activating() {
        let activations = Rc::new(Cell::new(0));
        let button = Button::new();
        let enabled = button.enabled();
        let _subscription = button.activated().subscribe({
            let activations = Rc::clone(&activations);
            move |()| activations.set(activations.get() + 1)
        });
        let mut runtime = UiRuntime::new(button);
        runtime
            .layout(
                Constraints::tight(Size::new(40.0, 20.0).expect("valid button size"))
                    .expect("valid constraints"),
            )
            .expect("button layout succeeds");
        let inside = Point::new(10.0, 10.0);

        let _ = runtime.dispatch_event(&pointer_event(inside, true));
        enabled.set(false);
        let _ = runtime.dispatch_event(&pointer_event(inside, false));
        assert_eq!(activations.get(), 0);

        enabled.set(true);
        let _ = runtime.dispatch_event(&pointer_event(inside, true));
        let _ = runtime.dispatch_event(&pointer_event(inside, false));
        assert_eq!(activations.get(), 1);
    }

    #[test]
    fn bound_enabled_follows_application_state() {
        let is_valid = Property::new(false);
        let activations = Rc::new(Cell::new(0));
        let button = Button::new();
        let enabled = button.enabled();
        let _subscription = button.activated().subscribe({
            let activations = Rc::clone(&activations);
            move |()| activations.set(activations.get() + 1)
        });
        let mut runtime = UiRuntime::new(button);
        let _binding = runtime.bind(&enabled, &is_valid);
        runtime
            .layout(
                Constraints::tight(Size::new(40.0, 20.0).expect("valid button size"))
                    .expect("valid constraints"),
            )
            .expect("button layout succeeds");
        let inside = Point::new(10.0, 10.0);

        let _ = runtime.dispatch_event(&pointer_event(inside, true));
        let _ = runtime.dispatch_event(&pointer_event(inside, false));
        assert_eq!(activations.get(), 0);

        is_valid.set(true);
        let _ = runtime.dispatch_event(&pointer_event(inside, true));
        let _ = runtime.dispatch_event(&pointer_event(inside, false));
        assert_eq!(activations.get(), 1);

        is_valid.set(false);
        let _ = runtime.dispatch_event(&pointer_event(inside, true));
        let _ = runtime.dispatch_event(&pointer_event(inside, false));
        assert_eq!(activations.get(), 1);
    }

    #[test]
    fn a_direct_enabled_write_wakes_redraw_without_a_watch() {
        let button = Button::new();
        let enabled = button.enabled();
        let mut runtime = UiRuntime::new(button);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("button layout succeeds");
        runtime
            .paint(&mut drawen_render::PaintContext::new(
                &mut DisplayList::new(),
            ))
            .expect("button paint succeeds");
        assert!(runtime.take_redraw_request());

        // Mounting registered the property: a direct write invalidates paint
        // without an explicit watch or bind, and equal writes stay silent.
        enabled.set(false);
        assert!(runtime.take_redraw_request());
        assert!(!enabled.set(false));
        assert!(!runtime.take_redraw_request());
    }

    #[test]
    fn disabled_paint_is_muted_and_ignores_hover() {
        let mut runtime = UiRuntime::with_environment(
            Button::new().with_enabled(false),
            drawen_ui::UiEnvironment::new(ButtonTheme),
        );
        runtime
            .layout(
                Constraints::tight(Size::new(20.0, 20.0).expect("valid button size"))
                    .expect("valid constraints"),
            )
            .expect("button layout succeeds");
        let expected = ButtonTheme
            .control_background()
            .mix(ButtonTheme.disabled_foreground(), 0.5);

        let mut list = DisplayList::new();
        runtime
            .paint(&mut drawen_render::PaintContext::new(&mut list))
            .expect("disabled button paint succeeds");
        assert_eq!(fill_color(&list), expected);

        let _ = runtime.dispatch_event(&pointer_move(Point::new(10.0, 10.0)));
        runtime.settle_animations();
        let mut hovered = DisplayList::new();
        runtime
            .paint(&mut drawen_render::PaintContext::new(&mut hovered))
            .expect("hovered disabled button paint succeeds");
        assert_eq!(fill_color(&hovered), expected);
    }

    #[test]
    fn with_selected_sets_style_target_accessibility_and_accent_fill() {
        let button = Button::new().with_selected(true);
        let selected = button.selected();
        assert!(button.is_selected());
        assert!(
            button
                .accessibility()
                .states
                .contains(AccessibilityState::SELECTED)
        );
        assert!(
            button
                .style_target()
                .states()
                .contains(&drawen_ui::PseudoClass::Selected)
        );

        let mut runtime =
            UiRuntime::with_environment(button, drawen_ui::UiEnvironment::new(ButtonTheme));
        runtime
            .layout(
                Constraints::tight(Size::new(40.0, 20.0).expect("valid button size"))
                    .expect("valid constraints"),
            )
            .expect("button layout succeeds");
        let mut painted = DisplayList::new();
        runtime
            .paint(&mut drawen_render::PaintContext::new(&mut painted))
            .expect("selected button paint succeeds");
        assert_eq!(fill_color(&painted), ButtonTheme.accent());
        assert!(runtime.take_redraw_request());

        selected.set(false);
        assert!(runtime.take_redraw_request());
        let mut unselected = DisplayList::new();
        runtime
            .paint(&mut drawen_render::PaintContext::new(&mut unselected))
            .expect("unselected button paint succeeds");
        assert_eq!(fill_color(&unselected), ButtonTheme.control_background());
    }

    fn fill_color(list: &DisplayList) -> Color {
        list.commands()
            .iter()
            .find_map(|command| match command {
                DisplayCommand::FillRoundedRect { color, .. } => Some(*color),
                _ => None,
            })
            .expect("button should record a rounded fill command")
    }

    fn fill_radius(list: &DisplayList) -> f32 {
        list.commands()
            .iter()
            .find_map(|command| match command {
                DisplayCommand::FillRoundedRect { corners, .. } => Some(corners.radii.top_left),
                _ => None,
            })
            .expect("button should record a rounded fill command")
    }

    #[test]
    fn pressed_scales_the_whole_subtree() {
        let mut runtime = UiRuntime::new(Button::new());
        runtime
            .layout(Constraints::loose(
                Size::new(200.0, 100.0).expect("valid size"),
            ))
            .expect("button layout succeeds");
        let bounds = runtime.bounds(runtime.root()).expect("root has bounds");
        let center = Point::new(
            bounds.origin.x + bounds.size.width() / 2.0,
            bounds.origin.y + bounds.size.height() / 2.0,
        );

        let _ = runtime.dispatch_event(&pointer_event(center, true));
        runtime.advance_animations(std::time::Duration::from_millis(70));
        let mut list = DisplayList::new();
        runtime
            .paint(&mut drawen_render::PaintContext::new(&mut list))
            .expect("button paint succeeds");
        let scale = list
            .commands()
            .iter()
            .find_map(|command| match command {
                DisplayCommand::Transform { transform } => Some(transform.xx),
                _ => None,
            })
            .expect("pressed button scales its subtree");
        assert!(
            scale > 0.98 && scale < 1.0,
            "press scale is subtle: {scale}"
        );

        let _ = runtime.dispatch_event(&pointer_event(center, false));
        runtime.advance_animations(std::time::Duration::from_millis(300));
        let mut settled = DisplayList::new();
        runtime
            .paint(&mut drawen_render::PaintContext::new(&mut settled))
            .expect("button paint succeeds");
        assert!(
            !settled
                .commands()
                .iter()
                .any(|command| matches!(command, DisplayCommand::Transform { .. })),
            "released button settles back to identity"
        );
    }

    #[test]
    fn labeled_button_sizes_paints_and_exposes_accessibility_name() {
        let mut runtime = UiRuntime::new(Button::labeled("Save"));
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("labeled button layout succeeds");
        let bounds = runtime.bounds(runtime.root()).expect("root has bounds");
        assert!(bounds.size.width() > 20.0);
        assert!(bounds.size.height() > 16.0);

        let mut list = DisplayList::new();
        runtime
            .paint(&mut drawen_render::PaintContext::new(&mut list))
            .expect("labeled button paint succeeds");
        assert!(
            list.commands()
                .iter()
                .any(|cmd| matches!(cmd, DisplayCommand::DrawText { .. })),
            "Button::labeled paints its inline Text label"
        );

        let button = runtime
            .widget_as::<Button>(runtime.root())
            .expect("button widget");
        assert_eq!(button.accessibility().label.as_deref(), Some("Save"));
        let label_prop = button.label().expect("inline label property");
        label_prop.set("Save As...".to_owned());
        assert!(runtime.take_redraw_request());
    }

    fn pointer_move(position: Point) -> InputEvent {
        InputEvent::PointerMove(PointerEvent {
            pointer_id: PointerId(1),
            position,
            button: None,
            buttons: PointerButtons::NONE,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn pointer_event(position: Point, pressed: bool) -> drawen_core::InputEvent {
        let event = PointerEvent {
            pointer_id: PointerId(1),
            position,
            button: Some(drawen_core::PointerButton::Primary),
            buttons: if pressed {
                PointerButtons::PRIMARY
            } else {
                PointerButtons::NONE
            },
            modifiers: Modifiers::NONE,
            ..Default::default()
        };
        if pressed {
            drawen_core::InputEvent::PointerDown(event)
        } else {
            drawen_core::InputEvent::PointerUp(event)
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
}
