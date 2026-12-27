use std::{cell::RefCell, rc::Rc};

use drawen_core::{
    Constraints, InputEvent, Key, NamedKey, Point, PointerButton, Rect, Size, WidgetId,
};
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
///
/// The group is also the keyboard-navigation unit: its buttons form a single
/// tab stop, and Arrow keys move the selection (and focus) between them with
/// wrap-around. An optional [`Self::with_label`] names the group for assistive
/// technology.
#[derive(Clone, Debug)]
pub struct RadioGroup<T> {
    selected: Property<Option<T>>,
    changed: Signal<T>,
    selected_changed: Signal<Option<T>>,
    /// Mounted buttons in registration (layout) order, each tagged with the
    /// layout pass that last placed it so removed or hidden members drop out.
    members: Rc<RefCell<Vec<RadioMember<T>>>>,
    label: Rc<RefCell<String>>,
}

/// One mounted button in a [`RadioGroup`]'s navigation registry.
#[derive(Clone, Debug)]
struct RadioMember<T> {
    value: T,
    id: WidgetId,
    pass: u64,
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
            selected_changed: Signal::new(),
            members: Rc::new(RefCell::new(Vec::new())),
            label: Rc::new(RefCell::new(String::new())),
        }
    }

    /// Returns this group with an accessible name, reported by every member.
    #[must_use]
    pub fn with_label(self, label: impl Into<String>) -> Self {
        self.set_label(label);
        self
    }

    /// Sets the group's accessible name. An empty string clears it.
    pub fn set_label(&self, label: impl Into<String>) {
        *self.label.borrow_mut() = label.into();
    }

    /// Returns the group's accessible name.
    #[must_use]
    pub fn label(&self) -> String {
        self.label.borrow().clone()
    }

    /// Records (or refreshes) a mounted button in the navigation registry.
    fn register(&self, id: WidgetId, value: &T, pass: u64) {
        let mut members = self.members.borrow_mut();
        if let Some(member) = members.iter_mut().find(|member| member.id == id) {
            member.value = value.clone();
            member.pass = pass;
        } else {
            members.push(RadioMember {
                value: value.clone(),
                id,
                pass,
            });
        }
    }

    /// Returns the members laid out in `pass`, in registration order. Buttons
    /// removed or skipped by a hidden container keep an older pass and drop out.
    fn live_members(&self, pass: u64) -> Vec<RadioMember<T>> {
        self.members
            .borrow()
            .iter()
            .filter(|member| member.pass == pass)
            .cloned()
            .collect()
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
            self.selected_changed.emit(&Some(value.clone()));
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

    /// Returns a signal emitted whenever a radio button selects a new value,
    /// carrying `Some(value)` to match [`Self::selected`]'s `Property<Option<T>>`.
    #[must_use]
    pub fn selected_changed(&self) -> Signal<Option<T>> {
        self.selected_changed.clone()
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
    /// This button's runtime handle, learned during layout.
    id: Option<WidgetId>,
    /// The layout pass that last placed this button.
    layout_pass: u64,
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
            id: None,
            layout_pass: 0,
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

    /// Moves the selection and focus to the adjacent mounted member, wrapping
    /// at the ends. `forward` steps to the next member, otherwise the previous.
    fn step_selection(&self, context: &mut EventContext<'_>, forward: bool) -> EventStatus {
        let Some(id) = self.id else {
            return EventStatus::Ignored;
        };
        let live = self.group.live_members(self.layout_pass);
        let Some(index) = live.iter().position(|member| member.id == id) else {
            return EventStatus::Ignored;
        };
        let next = if forward {
            (index + 1) % live.len()
        } else {
            (index + live.len() - 1) % live.len()
        };
        let target = &live[next];
        self.group.set_selected(&target.value);
        context.focus_widget(target.id);
        context.request_redraw();
        EventStatus::Handled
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
        self.id = Some(context.widget_id());
        self.layout_pass = context.layout_pass();
        self.group
            .register(context.widget_id(), &self.value, self.layout_pass);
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
            .corner_radius_or(CONTROL_SIZE / 2.0)
            .clamped(CONTROL_SIZE / 2.0);
        let indicator_bg = style.background.unwrap_or_else(|| {
            transition.control_color(
                theme.surface(),
                theme.control_hover_background(),
                theme.control_pressed_background(),
            )
        });
        if !crate::glass::try_paint_glass_control(context, indicator, radius, indicator_bg, theme) {
            context.fill_rounded_rect(indicator, radius, indicator_bg);
        }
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
                if matches!(
                    key.key,
                    Key::Named(NamedKey::ArrowRight | NamedKey::ArrowDown)
                ) =>
            {
                self.step_selection(context, true)
            }
            InputEvent::KeyDown(key)
                if matches!(key.key, Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowUp)) =>
            {
                self.step_selection(context, false)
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

    fn tab_index(&self) -> Option<i32> {
        // A radio group is a single tab stop: the selected member, or the first
        // mounted member when nothing (mounted) is selected. Focus order and
        // semantics query this after layout, when every member has registered.
        let id = self.id?;
        let live = self.group.live_members(self.layout_pass);
        let first = live.first()?;
        let selected = self.group.selected.get();
        let tabbable = live
            .iter()
            .find(|member| selected.as_ref() == Some(&member.value))
            .unwrap_or(first);
        Some(if tabbable.id == id { 0 } else { -1 })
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
        if let Some(id) = self.id {
            let live = self.group.live_members(self.layout_pass);
            if let Some(index) = live.iter().position(|member| member.id == id) {
                accessibility = accessibility.with_pos_in_set(index + 1, live.len());
            }
        }
        let label = self.group.label();
        if !label.is_empty() {
            accessibility = accessibility.with_description(label);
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

    use drawen_core::{
        Color, KeyCode, KeyEvent, Modifiers, PointerButtons, PointerEvent, PointerId,
    };
    use drawen_render::{FontdueTextShaper, TextStyle};
    use drawen_ui::{Column, UiRuntime};

    use crate::Text;

    use super::*;

    fn key(named: NamedKey) -> InputEvent {
        InputEvent::KeyDown(KeyEvent {
            key: Key::Named(named),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    /// Three labelled-free radios stacked in a column, returns their handles.
    fn three_radios(group: &RadioGroup<u8>) -> (UiRuntime, Vec<WidgetId>) {
        let mut runtime = UiRuntime::new(Column::new());
        let root = runtime.root();
        let mut ids = Vec::new();
        for value in 1..=3_u8 {
            ids.push(
                runtime
                    .append_child(root, RadioButton::new(group.clone(), value))
                    .expect("root exists"),
            );
        }
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("radio layout succeeds");
        (runtime, ids)
    }

    #[test]
    fn semantic_name_comes_from_the_text_child_and_group_label_describes() {
        let group = RadioGroup::new().with_label("Channel");
        let mut runtime = UiRuntime::new(Column::new());
        let radio = runtime
            .append_child(runtime.root(), RadioButton::new(group, 1_u8))
            .expect("root exists");
        runtime
            .append_child(
                radio,
                Text::new(FontdueTextShaper::ubuntu_light().layout(
                    "Email",
                    &TextStyle::new(16.0, Color::BLACK),
                    None,
                )),
            )
            .expect("radio exists");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("radio layout succeeds");
        let tree = runtime.semantic_tree();
        let node = tree.node(radio).expect("radio is semantic");
        assert_eq!(node.label(), Some("Email"));
        assert_eq!(node.description(), Some("Channel"));
    }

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

    #[test]
    fn arrow_keys_cycle_selection_and_focus_with_wrap() {
        let group = RadioGroup::new();
        let (mut runtime, ids) = three_radios(&group);
        runtime.focus_widget(ids[0]).expect("focus first radio");

        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        assert_eq!(group.selected().get(), Some(2));
        assert_eq!(runtime.focused_widget(), Some(ids[1]));
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        assert_eq!(group.selected().get(), Some(3));
        assert_eq!(runtime.focused_widget(), Some(ids[2]));
        // Wrap forward to the first, then backward to the last.
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        assert_eq!(group.selected().get(), Some(1));
        assert_eq!(runtime.focused_widget(), Some(ids[0]));
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowUp));
        assert_eq!(group.selected().get(), Some(3));
        assert_eq!(runtime.focused_widget(), Some(ids[2]));
        // Left/Right behave like Up/Down.
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowLeft));
        assert_eq!(group.selected().get(), Some(2));
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowRight));
        assert_eq!(group.selected().get(), Some(3));
    }

    #[test]
    fn space_and_enter_select_the_focused_radio_once() {
        let group = RadioGroup::new();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = group.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |value| changes.borrow_mut().push(*value)
        });
        let (mut runtime, ids) = three_radios(&group);
        runtime.focus_widget(ids[1]).expect("focus second radio");

        assert!(runtime.dispatch_event(&key(NamedKey::Space)).is_handled());
        assert_eq!(group.selected().get(), Some(2));
        // A held Space must not re-emit the selection.
        let repeat = InputEvent::KeyDown(KeyEvent {
            key: Key::Named(NamedKey::Space),
            code: KeyCode::Unidentified,
            repeat: true,
            modifiers: Modifiers::NONE,
        });
        assert!(!runtime.dispatch_event(&repeat).is_handled());
        assert_eq!(*changes.borrow(), vec![2]);

        runtime.focus_widget(ids[2]).expect("focus third radio");
        assert!(runtime.dispatch_event(&key(NamedKey::Enter)).is_handled());
        assert_eq!(group.selected().get(), Some(3));
        assert_eq!(*changes.borrow(), vec![2, 3]);
    }

    #[test]
    fn radio_group_is_a_single_roving_tab_stop() {
        let group = RadioGroup::new();
        let (mut runtime, ids) = three_radios(&group);
        // Nothing selected: the first member is the only tab stop.
        assert_eq!(runtime.tab_order(), vec![ids[0]]);
        // Selecting the second member moves the single tab stop to it.
        group.set_selected(&2);
        let _ = runtime.take_redraw_request();
        assert_eq!(runtime.tab_order(), vec![ids[1]]);
        group.set_selected(&3);
        let _ = runtime.take_redraw_request();
        assert_eq!(runtime.tab_order(), vec![ids[2]]);
    }

    #[test]
    fn accessibility_reports_position_set_size_and_group_label() {
        let group = RadioGroup::new().with_label("Text size");
        let (runtime, ids) = three_radios(&group);
        let tree = runtime.semantic_tree();
        for (index, id) in ids.iter().enumerate() {
            let node = tree.node(*id).expect("radio is semantic");
            assert_eq!(node.pos_in_set(), Some(index + 1));
            assert_eq!(node.set_size(), Some(3));
            assert_eq!(node.description(), Some("Text size"));
        }
    }

    #[test]
    fn removed_member_drops_out_of_arrow_navigation() {
        let group = RadioGroup::new();
        let (mut runtime, ids) = three_radios(&group);
        runtime.remove_subtree(ids[1]).expect("remove middle radio");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("relayout succeeds");
        // Only the two survivors remain, with the first as the single tab stop.
        assert_eq!(runtime.tab_order(), vec![ids[0]]);
        runtime.focus_widget(ids[0]).expect("focus first radio");
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        // The removed middle member is skipped; navigation wraps to the last.
        assert_eq!(group.selected().get(), Some(3));
        assert_eq!(runtime.focused_widget(), Some(ids[2]));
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
            ..Default::default()
        };
        if down {
            InputEvent::PointerDown(event)
        } else {
            InputEvent::PointerUp(event)
        }
    }
}
