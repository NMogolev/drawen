//! Integration tests for `drawen-custom-widget` invariants and components.

use std::{cell::Cell, rc::Rc, time::Duration};

use drawen_custom_widget::prelude::*;
use drawen_render::{DisplayCommand, DisplayList, PaintContext};
use drawen_ui::{Column, DarkTheme, LightTheme, StyleSheet};

struct SafeSizer {
    w: f32,
    h: f32,
    opacity: f32,
}

impl CustomWidget for SafeSizer {
    fn layout(&mut self, _ctx: &mut LayoutCtx<'_, '_>, constraints: Constraints) -> LayoutResult {
        // Deliberately return non-finite/negative dimensions via safe_size / constrain_size.
        LayoutResult::new(constrain_size(constraints, self.w, self.h))
    }

    fn subtree_opacity(&self) -> f32 {
        self.opacity
    }
}

#[test]
fn layout_and_opacity_sanitize_invalid_values_without_panicking() {
    let mut runtime = UiRuntime::new(
        SafeSizer {
            w: f32::NAN,
            h: -42.0,
            opacity: f32::NAN,
        }
        .into_widget(),
    );
    let result = runtime
        .layout(Constraints::UNBOUNDED)
        .expect("layout must not panic");
    assert_eq!(result.size(), Size::ZERO);

    let mut list = DisplayList::new();
    runtime
        .paint(&mut PaintContext::new(&mut list))
        .expect("paint succeeds");

    // Non-finite opacity normalizes to 1.0 (no PushOpacity/PushLayer command).
    assert!(!list.commands().iter().any(|cmd| matches!(
        cmd,
        DisplayCommand::PushOpacity { .. } | DisplayCommand::PushLayer { .. }
    )));
}

struct ClickableBadge {
    value: Property<u32>,
    press: PressTracker,
    clicked: Signal<()>,
    enabled: bool,
}

impl ClickableBadge {
    fn new(initial: u32) -> Self {
        Self {
            value: Property::new(initial),
            press: PressTracker::new(),
            clicked: Signal::new(),
            enabled: true,
        }
    }
}

impl CustomWidget for ClickableBadge {
    fn register(&self, props: &PropertyRegistration<'_>) {
        props.paint(&self.value);
    }

    fn style_target(&self) -> StyleTarget {
        let mut target = StyleTarget::new("badge-button");
        if self.press.is_pressed() {
            target = target.with_state(PseudoClass::Pressed);
        }
        target
    }

    fn layout(&mut self, _ctx: &mut LayoutCtx<'_, '_>, constraints: Constraints) -> LayoutResult {
        LayoutResult::new(constrain_size(constraints, 80.0, 32.0))
    }

    fn paint(&self, ctx: &mut PaintCtx<'_, '_>) {
        let theme = ctx.theme();
        let bg = if self.press.is_pressed() {
            theme.accent()
        } else {
            theme.control_background()
        };
        let radius = theme.corner_radius_sm();
        ctx.fill_surface(Some(bg), radius);
    }

    fn event(&mut self, ctx: &mut EventCtx<'_, '_>, event: &InputEvent) -> EventStatus {
        match self.press.handle(ctx, event, self.enabled) {
            PressOutcome::None => EventStatus::Ignored,
            PressOutcome::Changed => EventStatus::Handled,
            PressOutcome::Activated => {
                self.value.set(self.value.get() + 1);
                self.clicked.emit(&());
                EventStatus::Handled
            }
        }
    }

    fn accepts_focus(&self) -> bool {
        self.enabled
    }

    fn accessibility(&self) -> Accessibility {
        Accessibility::new(AccessibilityRole::Button)
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(AccessibilityActions::CLICK)
    }
}

fn pointer(kind: fn(PointerEvent) -> InputEvent, position: Point, down: bool) -> InputEvent {
    let buttons = if down {
        drawen_core::PointerButtons::PRIMARY
    } else {
        drawen_core::PointerButtons::NONE
    };
    kind(PointerEvent {
        pointer_id: PointerId(1),
        position,
        button: Some(PointerButton::Primary),
        buttons,
        modifiers: drawen_core::Modifiers::NONE,
        pointer_type: drawen_core::PointerType::Mouse,
        pressure: 1.0,
        click_count: 1,
    })
}

#[test]
fn register_downcast_dss_and_press_tracker_work_together() {
    let badge = ClickableBadge::new(0);
    let value = badge.value.clone();
    let clicks = Rc::new(Cell::new(0));
    let _sub = badge.clicked.subscribe({
        let clicks = Rc::clone(&clicks);
        move |()| clicks.set(clicks.get() + 1)
    });

    let mut runtime = UiRuntime::with_environment(badge.into_widget(), UiEnvironment::new(LightTheme));
    let sheet = StyleSheet::parse("badge-button { background: #112233; border-radius: 6px; }")
        .expect("valid DSS");
    runtime.environment_mut().set_stylesheet(Some(sheet));
    let root = runtime.root();
    runtime
        .layout(Constraints::UNBOUNDED)
        .expect("layout succeeds");

    // Downcasting reaches the inner CustomWidget cleanly via custom_widget_as / custom_widget_mut_as.
    assert!(custom_widget_as::<ClickableBadge>(&runtime, root).is_some());
    assert!(custom_widget_mut_as::<ClickableBadge>(&mut runtime, root).is_some());

    let mut list = DisplayList::new();
    runtime
        .paint(&mut PaintContext::new(&mut list))
        .expect("paint succeeds");
    assert!(runtime.take_redraw_request());
    assert!(list.commands().iter().any(|cmd| matches!(
        cmd,
        DisplayCommand::FillRoundedRect { color, corners, .. }
            if *color == Color::rgba8(0x11, 0x22, 0x33, 255)
                && corners.radii == CornerRadii::all(6.0)
    )));

    // Direct property write wakes redraw automatically via register().
    value.set(5);
    assert!(runtime.take_redraw_request());

    // Click inside emits activated once and increments property.
    let inside = Point::new(10.0, 10.0);
    assert_eq!(
        runtime.dispatch_event(&pointer(InputEvent::PointerDown, inside, true)),
        EventStatus::Handled
    );
    assert_eq!(
        runtime.dispatch_event(&pointer(InputEvent::PointerUp, inside, false)),
        EventStatus::Handled
    );
    assert_eq!(clicks.get(), 1);
    assert_eq!(value.get(), 6);

    // Release outside cancels without activating.
    let _ = runtime.dispatch_event(&pointer(InputEvent::PointerDown, inside, true));
    let _ = runtime.dispatch_event(&pointer(
        InputEvent::PointerUp,
        Point::new(200.0, 200.0),
        false,
    ));
    assert_eq!(clicks.get(), 1);
    assert_eq!(value.get(), 6);
}

struct LeakyCapture;

impl CustomWidget for LeakyCapture {
    fn layout(&mut self, _ctx: &mut LayoutCtx<'_, '_>, constraints: Constraints) -> LayoutResult {
        LayoutResult::new(constrain_size(constraints, 50.0, 50.0))
    }

    fn event(&mut self, ctx: &mut EventCtx<'_, '_>, event: &InputEvent) -> EventStatus {
        if let InputEvent::PointerDown(p) = event {
            ctx.capture_pointer(p.pointer_id);
            return EventStatus::Handled;
        }
        // Intentionally forget to release on PointerCancel!
        EventStatus::Ignored
    }
}

#[test]
fn host_releases_forgotten_pointer_captures_on_cancel() {
    let mut runtime = UiRuntime::new(LeakyCapture.into_widget());
    runtime
        .layout(Constraints::UNBOUNDED)
        .expect("layout succeeds");

    let pos = Point::new(10.0, 10.0);
    let _ = runtime.dispatch_event(&pointer(InputEvent::PointerDown, pos, true));
    assert_eq!(
        runtime
            .widget_as::<CustomWidgetHost<LeakyCapture>>(runtime.root())
            .expect("host mounted")
            .captured_pointers(),
        &[PointerId(1)]
    );
    assert_eq!(
        runtime.dispatch_event(&pointer(InputEvent::PointerCancel, pos, false)),
        EventStatus::Ignored
    );
    assert_eq!(
        runtime
            .widget_as::<CustomWidgetHost<LeakyCapture>>(runtime.root())
            .expect("host mounted")
            .captured_pointers(),
        &[]
    );
}

struct DeferredTimer {
    remaining: Duration,
    done: Signal<u32>,
    fired_count: u32,
}

impl DeferredTimer {
    fn new(delay: Duration) -> Self {
        Self {
            remaining: delay,
            done: Signal::new(),
            fired_count: 0,
        }
    }
}

impl CustomWidget for DeferredTimer {
    fn layout(&mut self, _ctx: &mut LayoutCtx<'_, '_>, constraints: Constraints) -> LayoutResult {
        LayoutResult::new(constrain_size(constraints, 20.0, 20.0))
    }

    fn animate(&mut self, ctx: &mut AnimationCtx<'_, Self>) -> bool {
        if self.remaining.is_zero() {
            return false;
        }
        self.remaining = self.remaining.saturating_sub(ctx.delta());
        if ctx.settle() {
            self.remaining = Duration::ZERO;
        }
        if self.remaining.is_zero() {
            ctx.defer(|this| {
                this.fired_count += 1;
                this.done.emit(&this.fired_count);
            });
            true
        } else {
            false
        }
    }

    fn is_animating(&self) -> bool {
        !self.remaining.is_zero()
    }
}

#[test]
fn deferred_animation_callbacks_flush_at_frame_boundary_and_keep_animating() {
    let timer = DeferredTimer::new(Duration::from_millis(50));
    let observed = Rc::new(Cell::new(0));
    let _sub = timer.done.subscribe({
        let observed = Rc::clone(&observed);
        move |count| observed.set(*count)
    });
    let mut host = timer.into_widget();

    // Advance straight to completion: signal must NOT fire inside advance_animation!
    assert!(host.advance_animation(Duration::from_millis(50), false));
    assert_eq!(observed.get(), 0);
    assert_eq!(host.pending_deferred(), 1);
    assert!(host.is_animating());
    assert_eq!(host.next_animation_change_in(), Some(Duration::ZERO));
    assert!(host.advances_while_hidden());

    // Frame boundary flushes deferred callbacks safely.
    host.deliver_deferred();
    assert_eq!(observed.get(), 1);
    assert_eq!(host.pending_deferred(), 0);
    assert!(!host.is_animating());
}

#[derive(Clone)]
struct CounterOutput {
    clicked: Signal<()>,
    value: Property<u32>,
}

#[test]
fn component_stratagem_keeps_bindings_alive_and_exposes_typed_output() {
    let mut builder = ComponentBuilder::<CounterOutput>::new("counter-badge");
    let count_slot = builder.slot("count", Property::new(10_u32));
    let count_key = count_slot.clone();
    let component = builder.build(move |scope| {
        let source = scope.slot(&count_key)?;
        let badge = ClickableBadge::new(0);
        let target = badge.value.clone();
        let clicked = badge.clicked.clone();
        scope.bind(&target, &source);
        let id = scope.append_custom(badge)?;
        Ok((
            id,
            CounterOutput {
                clicked,
                value: target,
            },
        ))
    });

    let source_a = Property::new(1_u32);
    let source_b = Property::new(20_u32);
    let mut runtime = UiRuntime::with_environment(Column::new(), UiEnvironment::new(DarkTheme));
    let root = runtime.root();

    let placed_a = component
        .gem()
        .fork(&count_slot, source_a.clone())
        .place(&mut runtime, root)
        .expect("place a");
    let placed_b = component
        .gem()
        .fork(&count_slot, source_b.clone())
        .place(&mut runtime, root)
        .expect("place b");

    assert_eq!(placed_a.output().value.get(), 1);
    assert_eq!(placed_b.output().value.get(), 20);
    assert_eq!(placed_a.bindings().len(), 1);

    let clicks = Rc::new(Cell::new(0));
    let _sub = placed_a.output().clicked.subscribe({
        let clicks = Rc::clone(&clicks);
        move |()| clicks.set(clicks.get() + 1)
    });
    assert_eq!(clicks.get(), 0);

    // Source updates propagate automatically because PlacedComponent owns the BindingBag.
    source_a.set(42);
    assert_eq!(placed_a.output().value.get(), 42);
    assert_eq!(placed_b.output().value.get(), 20);

    // Dropping PlacedComponent disconnects its bindings cleanly.
    let detached_value = placed_a.output().value.clone();
    drop(placed_a);
    source_a.set(99);
    assert_eq!(detached_value.get(), 42);

    // Live instance stays connected.
    source_b.set(77);
    assert_eq!(placed_b.output().value.get(), 77);
}
