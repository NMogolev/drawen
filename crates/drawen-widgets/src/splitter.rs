use drawen_core::{
    Constraints, InputEvent, Key, NamedKey, Point, PointerButton, PointerId, Rect, Size,
};
use drawen_render::PaintContext;
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, ChildLayout, DssStyle, EventContext, EventPhase, EventStatus,
    LayoutContext, LayoutResult, Property, PropertyRegistration, Signal, StyleTarget,
    UiEnvironment, Widget,
};

/// Direction in which a [`Splitter`] divides its two children.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SplitAxis {
    /// Arrange children left-to-right with a vertical divider.
    #[default]
    Horizontal,
    /// Arrange children top-to-bottom with a horizontal divider.
    Vertical,
}

/// A two-pane container with a draggable divider.
///
/// The divider is a focus stop: drag it with the pointer, or focus the splitter
/// and step the ratio with the arrow keys along its axis (Left/Right for a
/// horizontal split, Up/Down for a vertical one). Page Up/Page Down step by a
/// tenth, and Home/End collapse or expand the first pane.
///
/// The first-pane ratio is a clamped [`Property`]: bind application state (for
/// example a persisted layout) to it with
/// `runtime.bind_layout(&splitter.ratio(), &state.ratio)`. The ratio changes the
/// pane sizes, so use `bind_layout` rather than `bind`. Every write is normalized
/// to `0.0..=1.0`; read the scalar with `splitter.ratio().get()`.
pub struct Splitter {
    axis: SplitAxis,
    ratio: Property<f32>,
    thickness: f32,
    dragging: Option<PointerId>,
    focused: bool,
    length: f32,
    resized: Signal<f32>,
}

impl Splitter {
    /// Creates a splitter whose first pane initially occupies `ratio` of the available space.
    #[must_use]
    pub fn new(axis: SplitAxis, ratio: f32) -> Self {
        Self {
            axis,
            ratio: Property::normalized(ratio, |ratio: f32| {
                if ratio.is_finite() {
                    ratio.clamp(0.0, 1.0)
                } else {
                    0.0
                }
            }),
            thickness: 4.0,
            dragging: None,
            focused: false,
            length: 0.0,
            resized: Signal::new(),
        }
    }

    /// Returns the first-pane ratio property shared with this splitter.
    ///
    /// The stored value is clamped to `0.0..=1.0`. Every write is normalized,
    /// including `UiRuntime::bind` copies; a non-finite write falls back to `0.0`.
    /// Bind state with `runtime.bind_layout(&splitter.ratio(), &state.ratio)` and
    /// read the scalar with `splitter.ratio().get()`. The property's `changed`
    /// signal fires on every write; [`Self::resized`] fires only on user
    /// resizes (pointer drag, keyboard, or accessibility).
    pub fn ratio(&self) -> Property<f32> {
        self.ratio.clone()
    }

    /// Returns a signal notified when a user resize changes the ratio.
    #[must_use]
    pub fn resized(&self) -> Signal<f32> {
        self.resized.clone()
    }

    /// One percent of the ratio range, matching the slider's keyboard step.
    fn keyboard_step() -> f32 {
        1.0 / 100.0
    }

    /// One tenth of the ratio range, matching the slider's page step.
    fn keyboard_page_step() -> f32 {
        1.0 / 10.0
    }

    /// Applies a user resize, emitting `resized` only on a real change.
    fn resize_user(&mut self, ratio: f32, context: &mut EventContext<'_>) {
        if self.ratio.set(ratio) {
            self.resized.emit(&self.ratio.get());
            context.request_layout();
        }
    }

    /// Applies an accessibility resize; the runtime invalidates layout when
    /// the action is handled.
    fn resize_accessibility(&mut self, ratio: f32) {
        if !ratio.is_finite() {
            return;
        }
        if self.ratio.set(ratio) {
            self.resized.emit(&self.ratio.get());
        }
    }
}

impl Widget for Splitter {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.ratio);
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let max = constraints.max();
        let size = constraints.constrain(valid_size(
            if max.width().is_finite() {
                max.width()
            } else {
                constraints.min().width()
            },
            if max.height().is_finite() {
                max.height()
            } else {
                constraints.min().height()
            },
        ));
        self.length = match self.axis {
            SplitAxis::Horizontal => size.width(),
            SplitAxis::Vertical => size.height(),
        };
        let content_length = (self.length - self.thickness).max(0.0);
        let first_length = content_length * self.ratio.get();
        let second_length = content_length - first_length;
        let mut children = Vec::new();
        for index in 0..context.child_count() {
            if index >= 2 {
                let (id, _) = context
                    .layout_child(
                        index,
                        Constraints::tight(Size::ZERO).expect("zero size is finite"),
                    )
                    .expect("runtime child index is valid");
                children.push(ChildLayout::with_visibility(id, Point::ZERO, false));
                continue;
            }
            let (child_size, origin) = match (self.axis, index) {
                (SplitAxis::Horizontal, 0) => {
                    (valid_size(first_length, size.height()), Point::ZERO)
                }
                (SplitAxis::Horizontal, _) => (
                    valid_size(second_length, size.height()),
                    Point::new(first_length + self.thickness, 0.0),
                ),
                (SplitAxis::Vertical, 0) => (valid_size(size.width(), first_length), Point::ZERO),
                (SplitAxis::Vertical, _) => (
                    valid_size(size.width(), second_length),
                    Point::new(0.0, first_length + self.thickness),
                ),
            };
            let (id, _) = context
                .layout_child(
                    index,
                    Constraints::tight(child_size).expect("split child size is finite"),
                )
                .expect("runtime child index is valid");
            children.push(ChildLayout::new(id, origin));
        }
        LayoutResult::with_children(size, children)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("splitter")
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
        if let Some(background) = style.background
            && !crate::glass::try_paint_glass_panel(
                context,
                bounds,
                style.corner_radius_or(0.0),
                background,
                environment.theme(),
            )
        {
            context.fill_rect(bounds, background);
        }
        let first = (self.length - self.thickness).max(0.0) * self.ratio.get();
        let divider = match self.axis {
            SplitAxis::Horizontal => rect(
                bounds.origin.x + first,
                bounds.origin.y,
                self.thickness,
                bounds.size.height(),
            ),
            SplitAxis::Vertical => rect(
                bounds.origin.x,
                bounds.origin.y + first,
                bounds.size.width(),
                self.thickness,
            ),
        };
        let color = if self.dragging.is_some() || self.focused {
            style.accent_or(environment.theme().accent())
        } else {
            style
                .foreground
                .unwrap_or_else(|| environment.theme().border())
        };
        context.fill_rect(divider, color);
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer)
                if pointer.button == Some(PointerButton::Primary)
                    && self.divider_contains(pointer.position) =>
            {
                self.dragging = Some(pointer.pointer_id);
                context.capture_pointer(pointer.pointer_id);
                context.request_focus();
                EventStatus::Handled
            }
            InputEvent::PointerMove(pointer) if self.dragging == Some(pointer.pointer_id) => {
                let coordinate = match self.axis {
                    SplitAxis::Horizontal => pointer.position.x,
                    SplitAxis::Vertical => pointer.position.y,
                };
                let content_length = (self.length - self.thickness).max(0.0);
                if content_length > 0.0 {
                    self.ratio.set(coordinate / content_length);
                    self.resized.emit(&self.ratio.get());
                    context.request_layout();
                }
                EventStatus::Handled
            }
            InputEvent::PointerUp(pointer) | InputEvent::PointerCancel(pointer)
                if self.dragging == Some(pointer.pointer_id) =>
            {
                self.dragging = None;
                context.release_pointer(pointer.pointer_id);
                EventStatus::Handled
            }
            // Arrow auto-repeat keeps stepping the ratio; Home and End are
            // absolute jumps, so they ignore repeat. Only the keys along the
            // split axis move the divider.
            InputEvent::KeyDown(key) => {
                let step = match (self.axis, &key.key) {
                    (SplitAxis::Horizontal, Key::Named(NamedKey::ArrowLeft))
                    | (SplitAxis::Vertical, Key::Named(NamedKey::ArrowUp)) => {
                        -Self::keyboard_step()
                    }
                    (SplitAxis::Horizontal, Key::Named(NamedKey::ArrowRight))
                    | (SplitAxis::Vertical, Key::Named(NamedKey::ArrowDown)) => {
                        Self::keyboard_step()
                    }
                    (_, Key::Named(NamedKey::PageDown)) => -Self::keyboard_page_step(),
                    (_, Key::Named(NamedKey::PageUp)) => Self::keyboard_page_step(),
                    (_, Key::Named(NamedKey::Home)) if !key.repeat => {
                        self.resize_user(0.0, context);
                        return EventStatus::Handled;
                    }
                    (_, Key::Named(NamedKey::End)) if !key.repeat => {
                        self.resize_user(1.0, context);
                        return EventStatus::Handled;
                    }
                    _ => return EventStatus::Ignored,
                };
                self.resize_user(self.ratio.get() + step, context);
                EventStatus::Handled
            }
            InputEvent::FocusChanged(change) => {
                let focused = change.focused == Some(context.current_target());
                if self.focused != focused {
                    self.focused = focused;
                    context.request_redraw();
                }
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn accessibility(&self) -> Accessibility {
        Accessibility::new(AccessibilityRole::Splitter)
            .with_numeric_value(f64::from(self.ratio.get()), 0.0, 1.0)
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(
                AccessibilityActions::FOCUS
                    | AccessibilityActions::INCREMENT
                    | AccessibilityActions::DECREMENT
                    | AccessibilityActions::SET_VALUE,
            )
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        match action {
            AccessibilityAction::Increment => {
                self.resize_accessibility(self.ratio.get() + Self::keyboard_step());
                true
            }
            AccessibilityAction::Decrement => {
                self.resize_accessibility(self.ratio.get() - Self::keyboard_step());
                true
            }
            AccessibilityAction::SetValue(value) => {
                let Ok(ratio) = value.parse::<f32>() else {
                    return false;
                };
                self.resize_accessibility(ratio);
                true
            }
            _ => false,
        }
    }
}

impl Splitter {
    fn divider_contains(&self, point: Point) -> bool {
        let first = (self.length - self.thickness).max(0.0) * self.ratio.get();
        match self.axis {
            SplitAxis::Horizontal => point.x >= first && point.x < first + self.thickness,
            SplitAxis::Vertical => point.y >= first && point.y < first + self.thickness,
        }
    }
}

fn valid_size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("splitter layout sizes are non-negative and not NaN")
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect::new(Point::new(x, y), valid_size(width, height))
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_core::{Modifiers, PointerButtons, PointerEvent};
    use drawen_render::{DisplayList, PaintContext};
    use drawen_ui::UiRuntime;

    use crate::SizedBox;

    use super::*;

    #[test]
    fn dragging_relayouts_panes_before_the_next_paint() {
        let mut runtime = UiRuntime::new(Splitter::new(SplitAxis::Horizontal, 0.5));
        let first = runtime
            .append_child(runtime.root(), SizedBox::new(None, None))
            .expect("splitter exists");
        let second = runtime
            .append_child(runtime.root(), SizedBox::new(None, None))
            .expect("splitter exists");
        runtime
            .layout(Constraints::tight(valid_size(100.0, 40.0)).expect("canvas is finite"))
            .expect("initial layout succeeds");

        let down = InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(49.0, 20.0),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        });
        let move_right = InputEvent::PointerMove(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(80.0, 20.0),
            button: None,
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        });
        assert_eq!(runtime.dispatch_event(&down), EventStatus::Handled);
        assert_eq!(runtime.dispatch_event(&move_right), EventStatus::Handled);
        assert!(runtime.last_layout().is_none());

        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("deferred layout and paint succeed");
        assert_eq!(
            runtime.bounds(first),
            Some(Rect::new(Point::ZERO, valid_size(80.0, 40.0)))
        );
        assert_eq!(
            runtime.bounds(second),
            Some(Rect::new(Point::new(84.0, 0.0), valid_size(16.0, 40.0)))
        );
    }

    #[test]
    fn bound_ratio_is_clamped_and_relayouts_panes() {
        let ratio_state = Property::new(0.5_f32);
        let splitter = Splitter::new(SplitAxis::Horizontal, 0.5);
        let ratio = splitter.ratio();
        let mut runtime = UiRuntime::new(splitter);
        let first = runtime
            .append_child(runtime.root(), SizedBox::new(None, None))
            .expect("splitter exists");
        let _binding = runtime.bind_layout(&ratio, &ratio_state);
        runtime
            .layout(Constraints::tight(valid_size(100.0, 40.0)).expect("canvas is finite"))
            .expect("initial layout succeeds");
        assert_eq!(
            runtime.bounds(first),
            Some(Rect::new(Point::ZERO, valid_size(48.0, 40.0)))
        );

        // A binding copies the source verbatim; the property clamps it and the
        // layout damage relayouts the panes before the next paint.
        ratio_state.set(0.75);
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint after a bound ratio change succeeds");
        assert_eq!(
            runtime.bounds(first),
            Some(Rect::new(Point::ZERO, valid_size(72.0, 40.0)))
        );

        ratio_state.set(2.0);
        assert!((ratio.get() - 1.0).abs() <= f32::EPSILON);
    }

    #[test]
    fn ratio_write_emits_property_changed_but_not_resized() {
        let splitter = Splitter::new(SplitAxis::Horizontal, 0.5);
        let ratio = splitter.ratio();
        let property_changes = Rc::new(RefCell::new(Vec::new()));
        let user_changes = Rc::new(RefCell::new(Vec::new()));
        let _property = ratio.subscribe({
            let property_changes = Rc::clone(&property_changes);
            move |value| property_changes.borrow_mut().push(*value)
        });
        let _user = splitter.resized().subscribe({
            let user_changes = Rc::clone(&user_changes);
            move |value| user_changes.borrow_mut().push(*value)
        });
        let mut runtime = UiRuntime::new(splitter);
        runtime
            .append_child(runtime.root(), SizedBox::new(None, None))
            .expect("splitter exists");
        runtime
            .append_child(runtime.root(), SizedBox::new(None, None))
            .expect("splitter exists");
        runtime
            .layout(Constraints::tight(valid_size(100.0, 40.0)).expect("canvas is finite"))
            .expect("initial layout succeeds");

        // A programmatic write emits the property signal, never the user one.
        ratio.set(0.25);
        assert_eq!(property_changes.borrow().len(), 1);
        assert!(user_changes.borrow().is_empty());

        // User drag emits both.
        let down = InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(24.0, 20.0),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        });
        let move_right = InputEvent::PointerMove(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(80.0, 20.0),
            button: None,
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        });
        assert_eq!(runtime.dispatch_event(&down), EventStatus::Handled);
        assert_eq!(runtime.dispatch_event(&move_right), EventStatus::Handled);
        assert_eq!(property_changes.borrow().len(), 2);
        assert_eq!(user_changes.borrow().len(), 1);
    }

    fn key(named: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(named),
            code: drawen_core::KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    fn repeat_key(named: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(named),
            code: drawen_core::KeyCode::Unidentified,
            repeat: true,
            modifiers: Modifiers::NONE,
        })
    }

    fn split_runtime(splitter: Splitter) -> UiRuntime {
        let mut runtime = UiRuntime::new(splitter);
        runtime
            .append_child(runtime.root(), SizedBox::new(None, None))
            .expect("splitter exists");
        runtime
            .append_child(runtime.root(), SizedBox::new(None, None))
            .expect("splitter exists");
        runtime
            .layout(Constraints::tight(valid_size(100.0, 40.0)).expect("canvas is finite"))
            .expect("initial layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("splitter accepts focus");
        runtime
    }

    #[test]
    fn arrow_keys_step_the_ratio_along_the_axis() {
        let splitter = Splitter::new(SplitAxis::Horizontal, 0.5);
        let ratio = splitter.ratio();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = splitter.resized().subscribe({
            let observed = Rc::clone(&observed);
            move |value| observed.borrow_mut().push(*value)
        });
        let mut runtime = split_runtime(splitter);

        assert!(
            runtime
                .dispatch_event(&key(NamedKey::ArrowRight))
                .is_handled()
        );
        assert!((ratio.get() - 0.51).abs() < 1e-6);
        // Auto-repeat keeps stepping the ratio.
        assert!(
            runtime
                .dispatch_event(&repeat_key(NamedKey::ArrowRight))
                .is_handled()
        );
        assert!((ratio.get() - 0.52).abs() < 1e-6);
        assert!(
            runtime
                .dispatch_event(&key(NamedKey::ArrowLeft))
                .is_handled()
        );
        assert!((ratio.get() - 0.51).abs() < 1e-6);
        // Keys across the axis do not move a horizontal divider.
        assert!(!runtime.dispatch_event(&key(NamedKey::ArrowUp)).is_handled());
        assert_eq!(observed.borrow().len(), 3);
    }

    #[test]
    fn vertical_split_steps_with_up_and_down() {
        let splitter = Splitter::new(SplitAxis::Vertical, 0.5);
        let ratio = splitter.ratio();
        let mut runtime = split_runtime(splitter);

        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        assert!((ratio.get() - 0.51).abs() < 1e-6);
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowUp));
        assert!((ratio.get() - 0.5).abs() < 1e-6);
        assert!(
            !runtime
                .dispatch_event(&key(NamedKey::ArrowRight))
                .is_handled()
        );
    }

    #[test]
    fn page_keys_step_by_a_tenth_and_home_end_jump_to_the_edges() {
        let splitter = Splitter::new(SplitAxis::Horizontal, 0.5);
        let ratio = splitter.ratio();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = splitter.resized().subscribe({
            let observed = Rc::clone(&observed);
            move |value| observed.borrow_mut().push(*value)
        });
        let mut runtime = split_runtime(splitter);

        let _ = runtime.dispatch_event(&key(NamedKey::PageUp));
        assert!((ratio.get() - 0.6).abs() < 1e-6);
        let _ = runtime.dispatch_event(&key(NamedKey::PageDown));
        assert!((ratio.get() - 0.5).abs() < 1e-6);
        let _ = runtime.dispatch_event(&key(NamedKey::Home));
        assert_eq!(ratio.get(), 0.0);
        // At the bound, further steps are silent no-ops.
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowLeft));
        assert_eq!(ratio.get(), 0.0);
        let _ = runtime.dispatch_event(&key(NamedKey::End));
        assert_eq!(ratio.get(), 1.0);
        assert_eq!(observed.borrow().len(), 4);
    }

    #[test]
    fn keyboard_resize_relayouts_the_panes() {
        let mut runtime = UiRuntime::new(Splitter::new(SplitAxis::Horizontal, 0.5));
        let first = runtime
            .append_child(runtime.root(), SizedBox::new(None, None))
            .expect("splitter exists");
        let second = runtime
            .append_child(runtime.root(), SizedBox::new(None, None))
            .expect("splitter exists");
        runtime
            .layout(Constraints::tight(valid_size(100.0, 40.0)).expect("canvas is finite"))
            .expect("initial layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("splitter accepts focus");

        let _ = runtime.dispatch_event(&key(NamedKey::End));
        runtime
            .layout(Constraints::tight(valid_size(100.0, 40.0)).expect("canvas is finite"))
            .expect("layout after keyboard resize succeeds");
        assert_eq!(
            runtime.bounds(first),
            Some(Rect::new(Point::ZERO, valid_size(96.0, 40.0)))
        );
        assert_eq!(
            runtime.bounds(second),
            Some(Rect::new(Point::new(100.0, 0.0), valid_size(0.0, 40.0)))
        );
    }

    #[test]
    fn accessibility_resizes_the_split() {
        let splitter = Splitter::new(SplitAxis::Horizontal, 0.5);
        let ratio = splitter.ratio();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = splitter.resized().subscribe({
            let observed = Rc::clone(&observed);
            move |value| observed.borrow_mut().push(*value)
        });
        let mut runtime = split_runtime(splitter);
        let root = runtime.root();

        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Increment));
        assert!((ratio.get() - 0.51).abs() < 1e-6);
        assert!(
            runtime.perform_accessibility_action(
                root,
                &AccessibilityAction::SetValue("0.25".to_owned())
            )
        );
        assert_eq!(ratio.get(), 0.25);
        assert!(
            !runtime.perform_accessibility_action(
                root,
                &AccessibilityAction::SetValue("wide".to_owned())
            )
        );
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Decrement));
        assert!((ratio.get() - 0.24).abs() < 1e-6);
        assert_eq!(observed.borrow().len(), 3);
    }
}
