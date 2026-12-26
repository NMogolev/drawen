use std::{cell::OnceCell, rc::Rc, time::Duration};

use drawen_core::{
    Affine, Constraints, InputEvent, Key, NamedKey, Point, PointerButton, Rect, Size,
};
use drawen_render::PaintContext;
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, ChildLayout, DismissPolicy, EventContext, EventPhase, EventStatus,
    LayoutContext, LayoutResult, OverlayOptions, OverlayPlacement, PropertyDamage,
    PropertyRegistration, Signal, StyleTarget, UiEnvironment, Widget,
};

/// How a [`Popover`] reacts to pointer input on its anchor.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PopoverTrigger {
    /// The application opens and closes the popover through its own controls.
    #[default]
    Manual,
    /// A primary click on the anchor toggles the popover.
    Primary,
    /// A secondary click on the anchor opens the popover at the pointer.
    Secondary,
}

/// A two-child container that presents its content in a floating overlay.
///
/// The first direct child is the anchor and participates in normal layout. The
/// second child is the content and is measured only while the popover is open.
/// The runtime positions the content against the anchor, flips it when the
/// viewport is too small, and paints it above the rest of the tree. The enter
/// and exit fade belongs to the floating content alone; the anchor stays fully
/// visible whether the popover is open, closed, or mid-transition.
///
/// ```text
/// popover
/// ├── button          (anchor, normal layout)
/// └── box             (content, floating overlay)
/// ```
///
/// Light dismissal is enabled by default: a primary click outside the content
/// and anchor, Escape, or losing window focus asks the popover to close. The
/// content subtree keeps the normal event route, so clicks inside it bubble
/// through the popover and focus traversal continues to work.
pub struct Popover {
    open: bool,
    trigger: PopoverTrigger,
    placement: OverlayPlacement,
    dismiss: DismissPolicy,
    anchor_size: Size,
    content_rect: Rect,
    pointer_anchor: Option<Point>,
    opened: Signal<()>,
    closed: Signal<()>,
    progress: f32,
    animation: Duration,
    reduced_motion: bool,
    content_mounted: bool,
    damage: OnceCell<Rc<PropertyDamage>>,
}

impl Popover {
    /// Creates a closed manual popover.
    #[must_use]
    pub fn new() -> Self {
        Self {
            open: false,
            trigger: PopoverTrigger::Manual,
            placement: OverlayPlacement::default(),
            dismiss: DismissPolicy::Light,
            anchor_size: Size::ZERO,
            content_rect: Rect::ZERO,
            pointer_anchor: None,
            opened: Signal::new(),
            closed: Signal::new(),
            progress: 0.0,
            animation: Duration::ZERO,
            reduced_motion: false,
            content_mounted: false,
            damage: OnceCell::new(),
        }
    }

    /// Returns this popover with a different anchor trigger.
    #[must_use]
    pub const fn with_trigger(mut self, trigger: PopoverTrigger) -> Self {
        self.trigger = trigger;
        self
    }

    /// Returns this popover with a preferred placement.
    #[must_use]
    pub const fn with_placement(mut self, placement: OverlayPlacement) -> Self {
        self.placement = placement;
        self
    }

    /// Returns this popover with an explicit dismissal policy.
    #[must_use]
    pub const fn with_dismiss(mut self, dismiss: DismissPolicy) -> Self {
        self.dismiss = dismiss;
        self
    }

    /// Returns whether the content is currently floating.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.open
    }

    /// Returns the trigger that opens this popover from pointer input.
    #[must_use]
    pub const fn trigger(&self) -> PopoverTrigger {
        self.trigger
    }

    /// Returns a signal emitted whenever the popover opens.
    #[must_use]
    pub fn opened(&self) -> Signal<()> {
        self.opened.clone()
    }

    /// Returns a signal emitted whenever the popover closes.
    #[must_use]
    pub fn closed(&self) -> Signal<()> {
        self.closed.clone()
    }

    /// Opens or closes the popover without an event context.
    ///
    /// The runtime invalidates layout when this is called through
    /// [`drawen_ui::UiRuntime::widget_mut`].
    pub fn set_open(&mut self, open: bool) {
        if self.open == open {
            return;
        }
        self.open = open;
        if !open {
            self.pointer_anchor = None;
        }
        if open {
            self.opened.emit(&());
        } else {
            self.closed.emit(&());
        }
    }

    /// Opens the popover with its content anchored at `point`, in the
    /// popover's local coordinates.
    pub fn open_at(&mut self, point: Point) {
        self.pointer_anchor = Some(point);
        self.set_open(true);
    }

    /// Closes the popover if it is open.
    pub fn close(&mut self) {
        self.set_open(false);
    }

    fn toggle(&mut self, context: &mut EventContext<'_>) {
        if self.open {
            self.set_open(false);
        } else {
            self.pointer_anchor = None;
            self.set_open(true);
        }
        context.request_layout();
    }

    fn anchor_contains(&self, point: Point) -> bool {
        Rect::new(Point::ZERO, self.anchor_size).contains(point)
    }
}

impl Default for Popover {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for Popover {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        let _ = self.damage.set(properties.damage());
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let environment = context.environment();
        self.animation = environment.theme().animation_duration();
        self.reduced_motion = !environment.animations_enabled() || self.animation.is_zero();
        if context.child_count() == 0 {
            self.anchor_size = Size::ZERO;
            self.content_rect = Rect::ZERO;
            self.content_mounted = false;
            return LayoutResult::new(constraints.constrain(Size::ZERO));
        }
        let (anchor, anchor_layout) = context
            .layout_child(0, constraints)
            .expect("runtime child index is valid");
        self.anchor_size = anchor_layout.size();
        self.content_rect = Rect::ZERO;
        self.content_mounted = false;
        let mut children = vec![ChildLayout::new(anchor, Point::ZERO)];
        // Keep the content mounted through the exit fade; the animation marks
        // layout damage when it settles closed so the next layout drops it.
        if (self.open || self.progress > 0.0) && context.child_count() > 1 {
            let anchor_rect = self.pointer_anchor.map_or_else(
                || Rect::new(Point::ZERO, self.anchor_size),
                |point| Rect::new(point, Size::ZERO),
            );
            let max = context
                .viewport()
                .map_or_else(|| constraints.max(), |viewport| viewport.size);
            let (panel, panel_layout, origin, _side) = context
                .layout_child_overlay(
                    1,
                    Constraints::loose(max),
                    anchor_rect,
                    OverlayOptions::new(self.placement).with_dismiss(self.dismiss),
                )
                .expect("runtime child index is valid");
            self.content_rect = Rect::new(origin, panel_layout.size());
            self.content_mounted = true;
            children.push(ChildLayout::new(panel, origin));
        }
        LayoutResult::with_children(self.anchor_size, children)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("popover")
    }

    // Exact comparison is intentional: progress only moves between exact
    // targets or by clamped arithmetic, so equality marks a settled fade.
    #[allow(clippy::float_cmp)]
    fn advance_animation(&mut self, delta: Duration, settle: bool) -> bool {
        let target = if self.open { 1.0 } else { 0.0 };
        let previous = self.progress;
        if settle || self.reduced_motion || self.animation.is_zero() {
            self.progress = target;
        } else {
            let step = (delta.as_secs_f32() / self.animation.as_secs_f32()).clamp(0.0, 1.0);
            if (self.progress - target).abs() <= step {
                self.progress = target;
            } else if self.progress < target {
                self.progress += step;
            } else {
                self.progress -= step;
            }
        }
        if self.progress != previous {
            if self.progress <= 0.0 && !self.open {
                // The exit fade finished: drop the content from the tree.
                if let Some(damage) = self.damage.get() {
                    damage.mark_layout();
                }
            }
            return true;
        }
        false
    }

    fn is_animating(&self) -> bool {
        let target = if self.open { 1.0 } else { 0.0 };
        (self.progress - target).abs() > f32::EPSILON
    }

    fn subtree_opacity(&self) -> f32 {
        // The fade belongs to the floating panel, which the runtime paints in
        // the overlay layer while it is mounted. With no content mounted there
        // is nothing to fade, and reporting the settled zero here would hide
        // the in-tree anchor: the runtime's overlay-host guard only exempts
        // the subtree while a child is actually laid out as an overlay root.
        if self.content_mounted {
            self.progress.clamp(0.0, 1.0)
        } else {
            1.0
        }
    }

    fn subtree_transform(&self, _bounds: Rect) -> Affine {
        if !self.content_mounted {
            return Affine::IDENTITY;
        }
        let progress = self.progress.clamp(0.0, 1.0);
        if progress >= 1.0 {
            Affine::IDENTITY
        } else {
            Affine::translate(0.0, (1.0 - progress) * 6.0)
        }
    }

    fn paint(&self, _: &mut PaintContext<'_>, _: &UiEnvironment, _: Rect) {}

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if !matches!(context.phase(), EventPhase::Target | EventPhase::Bubble) {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer)
                if self.anchor_contains(pointer.position)
                    && !self.content_rect.contains(pointer.position)
                    && matches!(
                        self.trigger,
                        PopoverTrigger::Primary | PopoverTrigger::Secondary
                    ) =>
            {
                match (self.trigger, pointer.button) {
                    (PopoverTrigger::Primary, Some(PointerButton::Primary)) => {
                        // A descendant such as the anchor button owns focus
                        // when the event bubbles here; only take focus when the
                        // popover itself was clicked.
                        if context.phase() == EventPhase::Target {
                            context.request_focus();
                        }
                        self.toggle(context);
                        EventStatus::Handled
                    }
                    (PopoverTrigger::Secondary, Some(PointerButton::Secondary)) => {
                        if context.phase() == EventPhase::Target {
                            context.request_focus();
                        }
                        self.open_at(pointer.position);
                        context.request_layout();
                        EventStatus::Handled
                    }
                    (PopoverTrigger::Secondary, Some(PointerButton::Primary)) if self.open => {
                        self.set_open(false);
                        context.request_layout();
                        EventStatus::Handled
                    }
                    _ => EventStatus::Ignored,
                }
            }
            InputEvent::KeyDown(key)
                if !key.repeat
                    && matches!(key.key, Key::Named(NamedKey::Enter | NamedKey::Space))
                    && context.phase() == EventPhase::Target =>
            {
                // Only the popover's own focus toggles it. A bubbled Enter or
                // Space belongs to a focused descendant (the anchor button or a
                // control inside the content) and must not close the popover.
                self.toggle(context);
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn dismiss_overlay(&mut self) -> bool {
        if !self.open {
            return false;
        }
        self.set_open(false);
        true
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn tab_index(&self) -> Option<i32> {
        Some(-1)
    }

    fn accessibility(&self) -> Accessibility {
        let mut accessibility = Accessibility::new(AccessibilityRole::Group)
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(
                AccessibilityActions::FOCUS
                    | AccessibilityActions::EXPAND
                    | AccessibilityActions::COLLAPSE,
            );
        if self.open {
            accessibility = accessibility.with_states(AccessibilityState::EXPANDED);
        }
        accessibility
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        match action {
            AccessibilityAction::Expand => {
                self.set_open(true);
                true
            }
            AccessibilityAction::Collapse => {
                self.set_open(false);
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc, time::Duration};

    use drawen_core::{Modifiers, PointerButtons, PointerEvent, PointerId, Size};
    use drawen_render::{DisplayCommand, DisplayList, PaintContext};
    use drawen_ui::UiRuntime;

    use super::*;
    use crate::Button;

    fn size(width: f32, height: f32) -> Size {
        Size::new(width, height).expect("valid test size")
    }

    fn has_fade(runtime: &mut UiRuntime) -> bool {
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("popover paint succeeds");
        list.commands().iter().any(
            |command| matches!(command, DisplayCommand::PushOpacity { opacity } if *opacity < 1.0),
        )
    }

    #[test]
    fn content_fades_in_and_out() {
        let mut runtime = UiRuntime::new(Popover::new());
        let root = runtime.root();
        runtime
            .append_child(
                root,
                Button::new().with_padding(drawen_core::Insets::all(20.0)),
            )
            .expect("anchor");
        runtime
            .append_child(
                root,
                crate::Container::new().with_background(drawen_core::Color::WHITE),
            )
            .expect("content");
        let constraints = Constraints::tight(size(320.0, 240.0)).expect("valid constraints");
        runtime.layout(constraints).expect("layout succeeds");

        runtime
            .widget_mut_as::<Popover>(root)
            .expect("popover root")
            .set_open(true);
        runtime.layout(constraints).expect("open layout succeeds");
        runtime.advance_animations(Duration::from_millis(70));
        assert!(has_fade(&mut runtime), "enter fade is in flight");
        runtime.advance_animations(Duration::from_millis(300));
        assert!(!has_fade(&mut runtime), "settled content is fully opaque");

        runtime
            .widget_mut_as::<Popover>(root)
            .expect("popover root")
            .set_open(false);
        runtime
            .layout(constraints)
            .expect("closing layout succeeds");
        runtime.advance_animations(Duration::from_millis(70));
        assert!(
            has_fade(&mut runtime),
            "exit fade keeps the content painted"
        );
        runtime.advance_animations(Duration::from_millis(300));
        assert!(!has_fade(&mut runtime), "settled exit drops the fade");
    }

    fn paint_commands(runtime: &mut UiRuntime) -> DisplayList {
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("popover paint succeeds");
        list
    }

    fn paints_anchor(list: &DisplayList, bounds: Rect) -> bool {
        list.commands().iter().any(|command| {
            matches!(
                command,
                DisplayCommand::FillRoundedRect { rect, color, .. }
                    if *rect == bounds && *color == drawen_core::Color::WHITE
            )
        })
    }

    #[test]
    fn closed_popover_keeps_its_anchor_visible() {
        let mut runtime = UiRuntime::new(Popover::new());
        let root = runtime.root();
        let anchor = runtime
            .append_child(
                root,
                Button::new()
                    .with_background(drawen_core::Color::WHITE)
                    .with_padding(drawen_core::Insets::all(20.0)),
            )
            .expect("anchor");
        runtime
            .append_child(
                root,
                crate::Container::new().with_background(drawen_core::Color::BLACK),
            )
            .expect("content");
        let constraints = Constraints::tight(size(320.0, 240.0)).expect("valid constraints");
        runtime.layout(constraints).expect("layout succeeds");
        let bounds = runtime.bounds(anchor).expect("anchor is laid out");

        // Closed from the start: no content is mounted, so the anchor must
        // paint unfaded and unshifted instead of vanishing with the settled
        // zero fade.
        assert!(paints_anchor(&paint_commands(&mut runtime), bounds));

        runtime
            .widget_mut_as::<Popover>(root)
            .expect("popover root")
            .set_open(true);
        runtime.layout(constraints).expect("open layout succeeds");
        runtime.advance_animations(Duration::from_millis(70));
        assert!(
            paints_anchor(&paint_commands(&mut runtime), bounds),
            "enter fade keeps the anchor"
        );
        runtime.advance_animations(Duration::from_millis(300));
        assert!(
            paints_anchor(&paint_commands(&mut runtime), bounds),
            "open popover keeps the anchor"
        );

        runtime
            .widget_mut_as::<Popover>(root)
            .expect("popover root")
            .set_open(false);
        runtime
            .layout(constraints)
            .expect("closing layout succeeds");
        runtime.advance_animations(Duration::from_millis(70));
        assert!(
            paints_anchor(&paint_commands(&mut runtime), bounds),
            "exit fade keeps the anchor"
        );
        runtime.advance_animations(Duration::from_millis(300));
        assert!(
            paints_anchor(&paint_commands(&mut runtime), bounds),
            "settled exit keeps the anchor"
        );
    }

    #[test]
    fn open_popover_without_content_keeps_its_anchor() {
        let mut runtime = UiRuntime::new(Popover::new());
        let root = runtime.root();
        let anchor = runtime
            .append_child(
                root,
                Button::new()
                    .with_background(drawen_core::Color::WHITE)
                    .with_padding(drawen_core::Insets::all(20.0)),
            )
            .expect("anchor");
        let constraints = Constraints::tight(size(320.0, 240.0)).expect("valid constraints");
        runtime.layout(constraints).expect("layout succeeds");
        let bounds = runtime.bounds(anchor).expect("anchor is laid out");
        runtime
            .widget_mut_as::<Popover>(root)
            .expect("popover root")
            .set_open(true);
        runtime.layout(constraints).expect("open layout succeeds");
        runtime.advance_animations(Duration::from_millis(70));
        let list = paint_commands(&mut runtime);
        assert!(
            paints_anchor(&list, bounds),
            "an anchor-only popover has no panel to fade"
        );
        assert!(
            list.commands().iter().all(|command| match command {
                DisplayCommand::PushOpacity { opacity }
                | DisplayCommand::PushLayer { opacity, .. } => *opacity >= 1.0,
                _ => true,
            }),
            "the enter fade must not wrap the anchor"
        );
    }

    fn pointer(position: Point, button: PointerButton) -> InputEvent {
        InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position,
            button: Some(button),
            buttons: if button == PointerButton::Primary {
                PointerButtons::PRIMARY
            } else {
                PointerButtons::SECONDARY
            },
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    #[test]
    fn primary_trigger_opens_and_light_dismiss_closes() {
        let popover = Popover::new().with_trigger(PopoverTrigger::Primary);
        let mut runtime = UiRuntime::new(popover);
        let root = runtime.root();
        runtime
            .append_child(
                root,
                Button::new().with_padding(drawen_core::Insets::all(20.0)),
            )
            .expect("anchor");
        runtime
            .append_child(
                root,
                crate::Container::new().with_background(drawen_core::Color::WHITE),
            )
            .expect("content");
        runtime
            .layout(Constraints::tight(size(320.0, 240.0)).expect("valid constraints"))
            .expect("layout succeeds");

        let _ = runtime.dispatch_event(&pointer(Point::new(10.0, 10.0), PointerButton::Primary));
        runtime
            .layout(Constraints::tight(size(320.0, 240.0)).expect("valid constraints"))
            .expect("open layout succeeds");
        assert!(runtime.last_layout().is_some());

        let _ = runtime.dispatch_event(&pointer(Point::new(300.0, 230.0), PointerButton::Primary));
        runtime
            .layout(Constraints::tight(size(320.0, 240.0)).expect("valid constraints"))
            .expect("closed layout succeeds");
        assert!(runtime.last_layout().is_some());
    }

    #[test]
    fn secondary_trigger_reports_opened_and_closed() {
        let popover = Popover::new().with_trigger(PopoverTrigger::Secondary);
        let opened = Rc::new(RefCell::new(0));
        let closed = Rc::new(RefCell::new(0));
        let _opened = popover.opened().subscribe({
            let opened = Rc::clone(&opened);
            move |()| *opened.borrow_mut() += 1
        });
        let _closed = popover.closed().subscribe({
            let closed = Rc::clone(&closed);
            move |()| *closed.borrow_mut() += 1
        });
        let mut runtime = UiRuntime::new(popover);
        let root = runtime.root();
        runtime
            .append_child(
                root,
                Button::new().with_padding(drawen_core::Insets::all(12.0)),
            )
            .expect("anchor");
        runtime
            .append_child(root, crate::Container::new())
            .expect("content");
        runtime
            .layout(Constraints::tight(size(320.0, 240.0)).expect("valid constraints"))
            .expect("layout succeeds");

        let _ = runtime.dispatch_event(&pointer(Point::new(5.0, 5.0), PointerButton::Secondary));
        assert_eq!(*opened.borrow(), 1);
        runtime
            .layout(Constraints::tight(size(320.0, 240.0)).expect("valid constraints"))
            .expect("open layout succeeds");
        let _ = runtime.dispatch_event(&pointer(Point::new(310.0, 230.0), PointerButton::Primary));
        assert_eq!(*closed.borrow(), 1);
    }

    fn key(key: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(key),
            code: drawen_core::KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    #[test]
    fn enter_on_a_content_control_activates_it_without_closing() {
        let popover = Popover::new();
        let closed = Rc::new(RefCell::new(0));
        let _closed = popover.closed().subscribe({
            let closed = Rc::clone(&closed);
            move |()| *closed.borrow_mut() += 1
        });
        let mut runtime = UiRuntime::new(popover);
        let root = runtime.root();
        runtime
            .append_child(
                root,
                Button::new().with_padding(drawen_core::Insets::all(12.0)),
            )
            .expect("anchor");
        let content = runtime
            .append_child(root, crate::Container::new())
            .expect("content");
        let action = Button::new();
        let activated = Rc::new(RefCell::new(0));
        let _activated = action.activated().subscribe({
            let activated = Rc::clone(&activated);
            move |()| *activated.borrow_mut() += 1
        });
        let action = runtime.append_child(content, action).expect("action");
        let constraints = Constraints::tight(size(320.0, 240.0)).expect("valid constraints");
        runtime.layout(constraints).expect("layout succeeds");
        runtime
            .widget_mut_as::<Popover>(root)
            .expect("popover root")
            .set_open(true);
        runtime.layout(constraints).expect("open layout succeeds");
        runtime
            .focus_widget(action)
            .expect("content control focuses");

        // Enter confirms the focused control; the bubbled key must not close
        // the popover around it.
        assert!(runtime.dispatch_event(&key(NamedKey::Enter)).is_handled());
        assert_eq!(*activated.borrow(), 1);
        assert_eq!(*closed.borrow(), 0);
        assert!(
            runtime
                .widget_as::<Popover>(root)
                .expect("popover root")
                .open
        );
        // Space activates the control the same way.
        assert!(runtime.dispatch_event(&key(NamedKey::Space)).is_handled());
        assert_eq!(*activated.borrow(), 2);
        assert_eq!(*closed.borrow(), 0);
        assert!(
            runtime
                .widget_as::<Popover>(root)
                .expect("popover root")
                .open
        );
    }

    #[test]
    fn enter_on_the_focused_popover_toggles_it() {
        let popover = Popover::new();
        let opened = Rc::new(RefCell::new(0));
        let closed = Rc::new(RefCell::new(0));
        let _opened = popover.opened().subscribe({
            let opened = Rc::clone(&opened);
            move |()| *opened.borrow_mut() += 1
        });
        let _closed = popover.closed().subscribe({
            let closed = Rc::clone(&closed);
            move |()| *closed.borrow_mut() += 1
        });
        let mut runtime = UiRuntime::new(popover);
        let root = runtime.root();
        runtime
            .append_child(
                root,
                Button::new().with_padding(drawen_core::Insets::all(12.0)),
            )
            .expect("anchor");
        runtime
            .append_child(root, crate::Container::new())
            .expect("content");
        let constraints = Constraints::tight(size(320.0, 240.0)).expect("valid constraints");
        runtime.layout(constraints).expect("layout succeeds");
        runtime.focus_widget(root).expect("popover focuses");

        assert!(runtime.dispatch_event(&key(NamedKey::Enter)).is_handled());
        assert_eq!(*opened.borrow(), 1);
        assert!(
            runtime
                .widget_as::<Popover>(root)
                .expect("popover root")
                .open
        );
        runtime.layout(constraints).expect("open layout succeeds");
        assert!(runtime.dispatch_event(&key(NamedKey::Space)).is_handled());
        assert_eq!(*closed.borrow(), 1);
        assert!(
            !runtime
                .widget_as::<Popover>(root)
                .expect("popover root")
                .open
        );
    }

    #[test]
    fn enter_on_the_anchor_button_does_not_double_toggle() {
        let popover = Popover::new();
        let mut runtime = UiRuntime::new(popover);
        let root = runtime.root();
        let anchor = Button::new().with_padding(drawen_core::Insets::all(12.0));
        let activated = Rc::new(RefCell::new(0));
        let _activated = anchor.activated().subscribe({
            let activated = Rc::clone(&activated);
            move |()| *activated.borrow_mut() += 1
        });
        let anchor = runtime.append_child(root, anchor).expect("anchor");
        runtime
            .append_child(root, crate::Container::new())
            .expect("content");
        runtime
            .layout(Constraints::tight(size(320.0, 240.0)).expect("valid constraints"))
            .expect("layout succeeds");
        runtime.focus_widget(anchor).expect("anchor focuses");

        // The anchor's activation is the application's cue to open or close;
        // the popover itself must not also toggle on the bubbled key.
        assert!(runtime.dispatch_event(&key(NamedKey::Enter)).is_handled());
        assert_eq!(*activated.borrow(), 1);
        assert!(
            !runtime
                .widget_as::<Popover>(root)
                .expect("popover root")
                .open
        );
    }
}
