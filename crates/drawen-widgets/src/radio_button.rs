use drawen_core::{Constraints, InputEvent, Key, NamedKey, Point, PointerButton, Rect, Size};
use drawen_render::PaintContext;
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, Border, ChildLayout, DssStyle, EventContext, EventPhase, EventStatus,
    LayoutContext, LayoutResult, Property, PropertyRegistration, Signal, StyleTarget,
    UiEnvironment, Widget,
};

const CONTROL_SIZE: f32 = 18.0;
const DOT_INSET: f32 = 5.0;

/// Shared selection state for a related set of [`RadioButton`] controls.
///
/// A group can have no selection. Selecting one radio button replaces the
/// group's previous value, ensuring that at most one button in the group is
/// selected at a time.
///
/// The selection is a [`Property`]: bind application state to it with
/// `runtime.bind(&group.selected(), &state.choice)`. [`Self::changed`] fires
/// whenever [`Self::set_selected`] stores a new value (whether from a user click
/// or a programmatic call); [`Self::clear`] stays silent on that signal.
#[derive(Clone, Debug)]
pub struct RadioGroup<T> {
    selected: Property<Option<T>>,
    changed: Signal<T>,
}

impl<T> RadioGroup<T>
where
    T: Clone + Eq + 'static,
{
    /// Creates a group without an initial selection.
    #[must_use]
    pub fn new() -> Self {
        Self {
            selected: Property::new(None),
            changed: Signal::new(),
        }
    }

    /// Returns the selection property shared with this group.
    ///
    /// The stored value is the selected value, or `None` when nothing is
    /// selected. Bind application state with
    /// `runtime.bind(&group.selected(), &state.choice)` and read the scalar with
    /// `group.selected().get()`. The property's `changed` signal fires on every
    /// write; [`Self::changed`] fires only through [`Self::set_selected`].
    pub fn selected(&self) -> Property<Option<T>> {
        self.selected.clone()
    }

    /// Selects `value` and emits [`Self::changed`] when it differs from the current value.
    pub fn set_selected(&self, value: &T) {
        if self.selected.set(Some(value.clone())) {
            self.changed.emit(value);
        }
    }

    /// Clears the selection without emitting [`Self::changed`].
    pub fn clear(&self) {
        self.selected.set(None);
    }

    /// Returns a signal emitted whenever a radio button selects a new value.
    #[must_use]
    pub fn changed(&self) -> Signal<T> {
        self.changed.clone()
    }
}

impl<T> Default for RadioGroup<T>
where
    T: Clone + Eq + 'static,
{
    fn default() -> Self {
        Self::new()
    }
}

/// A radio button that selects one value in a shared [`RadioGroup`].
///
/// The optional direct runtime-owned child is laid out as a label to the right
/// of the circular indicator.
pub struct RadioButton<T> {
    group: RadioGroup<T>,
    value: T,
    pressed_pointer: Option<drawen_core::PointerId>,
    size: Size,
}

impl<T> RadioButton<T>
where
    T: Clone + Eq + 'static,
{
    /// Creates a button that selects `value` in `group`.
    #[must_use]
    pub fn new(group: RadioGroup<T>, value: T) -> Self {
        Self {
            group,
            value,
            pressed_pointer: None,
            size: Size::ZERO,
        }
    }

    /// Returns this button's value.
    #[must_use]
    pub fn value(&self) -> &T {
        &self.value
    }

    /// Returns whether this button's value is selected in its group.
    #[must_use]
    pub fn is_selected(&self) -> bool {
        self.group.selected.get().as_ref() == Some(&self.value)
    }

    /// Returns the group controlled by this radio button.
    #[must_use]
    pub fn group(&self) -> RadioGroup<T> {
        self.group.clone()
    }

    fn select(&self, context: &mut EventContext<'_>) {
        self.group.set_selected(&self.value);
        context.request_redraw();
    }
}

impl<T> Widget for RadioButton<T>
where
    T: Clone + Eq + 'static,
{
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.paint(&self.group.selected);
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let gap = context
            .style()
            .spacing
            .unwrap_or_else(|| context.environment().theme().spacing());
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
        StyleTarget::new("radio")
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
        let theme = environment.theme();
        let accent = style.accent.unwrap_or_else(|| theme.accent());
        let selected = self.is_selected();
        let transition = context.transition();
        let radius = style
            .corner_radius
            .unwrap_or(CONTROL_SIZE / 2.0)
            .min(CONTROL_SIZE / 2.0);
        context.fill_rounded_rect(
            indicator,
            radius,
            style.background.unwrap_or_else(|| {
                transition.control_color(
                    theme.surface(),
                    theme.control_hover_background(),
                    theme.control_pressed_background(),
                )
            }),
        );
        let border = style.border.unwrap_or_else(|| {
            let color = if selected {
                transition.control_color(accent, accent.lighten(0.08), accent.darken(0.08))
            } else {
                transition.control_color(theme.border(), accent.mix(theme.border(), 0.45), accent)
            };
            Border::new(1.0, color)
        });
        context.stroke_rounded_rect(indicator, radius, border.width, border.color);
        if selected {
            let dot = indicator.inset(drawen_core::Insets::all(DOT_INSET));
            context.fill_rounded_rect(
                dot,
                dot.size.width() / 2.0,
                transition.control_color(accent, accent.lighten(0.08), accent.darken(0.08)),
            );
        }
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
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
                if self.size.contains(pointer.position) {
                    self.select(context);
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
                    && matches!(key.key, Key::Named(NamedKey::Space | NamedKey::Enter)) =>
            {
                self.select(context);
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn accessibility(&self) -> Accessibility {
        let mut accessibility = Accessibility::new(AccessibilityRole::RadioButton)
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(
                AccessibilityActions::FOCUS
                    | AccessibilityActions::CLICK
                    | AccessibilityActions::SELECT,
            );
        if self.is_selected() {
            accessibility = accessibility.with_states(AccessibilityState::CHECKED);
        }
        accessibility
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        if matches!(
            action,
            AccessibilityAction::Click | AccessibilityAction::Select
        ) {
            self.group.set_selected(&self.value);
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
    Size::new(width, height).expect("radio button sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_core::{Modifiers, PointerButtons, PointerEvent, PointerId};
    use drawen_ui::{Column, UiRuntime};

    use super::*;

    #[test]
    fn selecting_one_button_replaces_the_previous_selection() {
        let group = RadioGroup::new();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = group.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |value| changes.borrow_mut().push(*value)
        });
        let mut runtime = UiRuntime::new(Column::new());
        let root = runtime.root();
        runtime
            .append_child(root, RadioButton::new(group.clone(), 1_u8))
            .expect("root exists");
        runtime
            .append_child(root, RadioButton::new(group.clone(), 2_u8))
            .expect("root exists");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("radio layout succeeds");

        let _ = runtime.dispatch_event(&pointer(1.0, true));
        let _ = runtime.dispatch_event(&pointer(1.0, false));
        let _ = runtime.dispatch_event(&pointer(19.0, true));
        let _ = runtime.dispatch_event(&pointer(19.0, false));

        assert_eq!(group.selected().get(), Some(2));
        assert_eq!(*changes.borrow(), vec![1, 2]);
    }

    #[test]
    fn bound_selected_follows_application_state() {
        let choice = Property::new(Some(1_u8));
        let group = RadioGroup::new();
        let selected = group.selected();
        let runtime = UiRuntime::new(Column::new());
        let _binding = runtime.bind(&selected, &choice);
        assert_eq!(selected.get(), Some(1));

        choice.set(Some(2));
        assert_eq!(selected.get(), Some(2));

        choice.set(None);
        assert_eq!(selected.get(), None);
    }

    fn pointer(y: f32, down: bool) -> InputEvent {
        let event = PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(1.0, y),
            button: Some(PointerButton::Primary),
            buttons: if down {
                PointerButtons::PRIMARY
            } else {
                PointerButtons::NONE
            },
            modifiers: Modifiers::NONE,
        };
        if down {
            InputEvent::PointerDown(event)
        } else {
            InputEvent::PointerUp(event)
        }
    }
}
