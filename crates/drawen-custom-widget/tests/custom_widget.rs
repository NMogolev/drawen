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
            press: PressTracker::new().with_focusable(true),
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

    let mut runtime =
        UiRuntime::with_environment(badge.into_widget(), UiEnvironment::new(LightTheme));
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

struct FullHookWidget {
    floating_rect: Rect,
    ime_rect: Rect,
    floating_painted: Rc<Cell<bool>>,
    above_bg: Rc<Cell<Option<Color>>>,
    child_action_index: Rc<Cell<Option<usize>>>,
}

impl CustomWidget for FullHookWidget {
    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("full-hook")
    }

    fn layout(&mut self, _ctx: &mut LayoutCtx<'_, '_>, constraints: Constraints) -> LayoutResult {
        LayoutResult::new(constrain_size(constraints, 100.0, 40.0))
    }

    fn paint_above(&self, ctx: &mut PaintCtx<'_, '_>) {
        self.above_bg.set(ctx.style().background);
    }

    fn paint_floating(&self, ctx: &mut PaintCtx<'_, '_>) {
        self.floating_painted.set(true);
        ctx.paint().fill_rect(self.floating_rect, Color::WHITE);
    }

    fn paints_floating(&self) -> bool {
        true
    }

    fn hit_test_floating(&self, position: Point) -> bool {
        self.floating_rect.contains(position)
    }

    fn ime_cursor_area(&self) -> Option<Rect> {
        Some(self.ime_rect)
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn accessibility_children(&self) -> Vec<Accessibility> {
        vec![
            Accessibility::new(AccessibilityRole::ListItem).with_label("Row 0"),
            Accessibility::new(AccessibilityRole::ListItem).with_label("Row 1"),
        ]
    }

    fn accessibility_child_action(&mut self, index: usize, action: &AccessibilityAction) -> bool {
        if matches!(action, AccessibilityAction::Click) && index < 2 {
            self.child_action_index.set(Some(index));
            true
        } else {
            false
        }
    }
}

#[test]
fn host_forwards_floating_ime_a11y_children_and_styled_paint_above() {
    let floating_rect = Rect::new(
        Point::new(120.0, 10.0),
        Size::new(40.0, 20.0).expect("valid size"),
    );
    let ime_rect = Rect::new(
        Point::new(8.0, 6.0),
        Size::new(2.0, 18.0).expect("valid size"),
    );
    let floating_painted = Rc::new(Cell::new(false));
    let above_bg = Rc::new(Cell::new(None));
    let child_action_index = Rc::new(Cell::new(None));

    let widget = FullHookWidget {
        floating_rect,
        ime_rect,
        floating_painted: Rc::clone(&floating_painted),
        above_bg: Rc::clone(&above_bg),
        child_action_index: Rc::clone(&child_action_index),
    };
    let mut runtime = UiRuntime::new(drawen_ui::Styled::new(widget.into_widget()));
    let sheet = StyleSheet::parse("full-hook { background: #224466; }").expect("valid DSS");
    runtime.environment_mut().set_stylesheet(Some(sheet));
    let root = runtime.root();
    runtime
        .layout(Constraints::UNBOUNDED)
        .expect("layout succeeds");

    // Host forwards paints_floating, hit_test_floating, and ime_cursor_area.
    assert!(
        runtime
            .widget_as::<CustomWidgetHost<FullHookWidget>>(root)
            .expect("host")
            .paints_floating()
    );
    assert!(
        runtime
            .widget_as::<CustomWidgetHost<FullHookWidget>>(root)
            .expect("host")
            .hit_test_floating(Point::new(130.0, 15.0))
    );
    assert!(
        !runtime
            .widget_as::<CustomWidgetHost<FullHookWidget>>(root)
            .expect("host")
            .hit_test_floating(Point::new(5.0, 5.0))
    );
    runtime.focus_widget(root).expect("focus root");
    assert_eq!(runtime.ime_cursor_area(), Some(ime_rect));

    // Paint invokes both styled paint_above (through Styled!) and paint_floating.
    let mut list = DisplayList::new();
    runtime
        .paint(&mut PaintContext::new(&mut list))
        .expect("paint succeeds");
    assert!(floating_painted.get());
    assert_eq!(above_bg.get(), Some(Color::rgba8(0x22, 0x44, 0x66, 255)));

    // Synthetic accessibility children and child actions forward cleanly.
    let children = runtime
        .widget_as::<CustomWidgetHost<FullHookWidget>>(root)
        .expect("host")
        .accessibility_children();
    assert_eq!(children.len(), 2);
    assert!(
        runtime
            .widget_mut_as::<CustomWidgetHost<FullHookWidget>>(root)
            .expect("host")
            .accessibility_child_action(1, &AccessibilityAction::Click)
    );
    assert_eq!(child_action_index.get(), Some(1));
}

#[derive(Clone, Copy)]
enum GlassMode {
    Surface,
    Panel,
    Control,
    Floating,
    ExplicitCrystal,
}

struct GlassProbeWidget {
    mode: GlassMode,
}

impl CustomWidget for GlassProbeWidget {
    fn layout(&mut self, _ctx: &mut LayoutCtx<'_, '_>, constraints: Constraints) -> LayoutResult {
        LayoutResult::new(constrain_size(constraints, 140.0, 56.0))
    }

    fn paint(&self, ctx: &mut PaintCtx<'_, '_>) {
        let bounds = ctx.bounds();
        let bg = ctx.theme().raised_surface();
        match self.mode {
            GlassMode::Surface => ctx.fill_surface(Some(bg), 12.0),
            GlassMode::Panel => ctx.fill_glass_panel(bounds, 12.0, bg),
            GlassMode::Control => ctx.fill_glass_control(bounds, 12.0, bg),
            GlassMode::Floating => ctx.fill_glass_floating(bounds, 12.0, bg, 10.0),
            GlassMode::ExplicitCrystal => {
                ctx.fill_glass_surface(bounds, 12.0, bg, GlassSpec::CRYSTAL);
            }
        }
    }
}

fn paint_glass_probe(mode: GlassMode, theme: impl Theme + 'static) -> DisplayList {
    let mut runtime = UiRuntime::with_environment(
        GlassProbeWidget { mode }.into_widget(),
        UiEnvironment::new(theme),
    );
    runtime
        .layout(Constraints::UNBOUNDED)
        .expect("layout succeeds");
    let mut list = DisplayList::new();
    runtime
        .paint(&mut PaintContext::new(&mut list))
        .expect("paint succeeds");
    list
}

#[test]
fn paint_ctx_glass_helpers_follow_liquid_glass_theme_and_stay_solid_on_dark_theme() {
    use drawen_render::DisplayCommand;
    use drawen_ui::DarkTheme;

    for mode in [
        GlassMode::Surface,
        GlassMode::Panel,
        GlassMode::Control,
        GlassMode::Floating,
    ] {
        let solid = paint_glass_probe(mode, DarkTheme);
        assert!(
            !solid
                .commands()
                .iter()
                .any(|c| matches!(c, DisplayCommand::BackdropBlur { .. })),
            "opaque DarkTheme must emit zero BackdropBlur commands"
        );

        let liquid = paint_glass_probe(mode, GlassTheme::liquid(DarkTheme));
        assert!(
            liquid.commands().iter().any(|c| matches!(
                c,
                DisplayCommand::BackdropBlur {
                    radius,
                    refraction,
                    chromatic,
                    ..
                } if *radius > 0.0 && *refraction > 0.0 && *chromatic > 0.0
            )),
            "GlassTheme::liquid must emit BackdropBlur with refraction and chromatic dispersion"
        );
        assert!(
            liquid
                .commands()
                .iter()
                .any(|c| matches!(c, DisplayCommand::FillGradient { .. })),
            "GlassTheme::liquid must emit a specular sheen gradient"
        );
    }

    // Explicit fill_glass_surface paints liquid glass even under DarkTheme.
    let explicit = paint_glass_probe(GlassMode::ExplicitCrystal, DarkTheme);
    assert!(explicit.commands().iter().any(|c| matches!(
        c,
        DisplayCommand::BackdropBlur {
            radius,
            refraction,
            chromatic,
            ..
        } if *radius > 0.0 && *refraction > 0.0 && *chromatic > 0.0
    )));
}

#[test]
fn host_releases_forgotten_pointer_captures_on_pointer_up() {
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
    let _ = runtime.dispatch_event(&pointer(InputEvent::PointerUp, pos, false));
    assert_eq!(
        runtime
            .widget_as::<CustomWidgetHost<LeakyCapture>>(runtime.root())
            .expect("host mounted")
            .captured_pointers(),
        &[]
    );
}

struct NonFocusableTile {
    press: PressTracker,
    reset_on_key: bool,
}

impl CustomWidget for NonFocusableTile {
    fn layout(&mut self, _ctx: &mut LayoutCtx<'_, '_>, constraints: Constraints) -> LayoutResult {
        LayoutResult::new(constrain_size(constraints, 60.0, 30.0))
    }

    fn accepts_focus(&self) -> bool {
        self.reset_on_key
    }

    fn event(&mut self, ctx: &mut EventCtx<'_, '_>, event: &InputEvent) -> EventStatus {
        if self.reset_on_key && matches!(event, InputEvent::KeyDown(_)) {
            self.press.reset_with(ctx);
            return EventStatus::Handled;
        }
        if self.press.handle(ctx, event, true) == PressOutcome::None {
            EventStatus::Ignored
        } else {
            EventStatus::Handled
        }
    }
}

struct FocusSink;

impl CustomWidget for FocusSink {
    fn layout(&mut self, _ctx: &mut LayoutCtx<'_, '_>, constraints: Constraints) -> LayoutResult {
        LayoutResult::new(constrain_size(constraints, 60.0, 30.0))
    }

    fn accepts_focus(&self) -> bool {
        true
    }
}

fn pointer_id(
    kind: fn(PointerEvent) -> InputEvent,
    id: u64,
    position: Point,
    down: bool,
) -> InputEvent {
    let buttons = if down {
        drawen_core::PointerButtons::PRIMARY
    } else {
        drawen_core::PointerButtons::NONE
    };
    kind(PointerEvent {
        pointer_id: PointerId(id),
        position,
        button: Some(PointerButton::Primary),
        buttons,
        modifiers: drawen_core::Modifiers::NONE,
        pointer_type: drawen_core::PointerType::Touch,
        pressure: 1.0,
        click_count: 1,
    })
}

#[test]
fn press_tracker_preserves_focus_guards_multitouch_and_tracks_move() {
    let mut runtime = UiRuntime::new(Column::new());
    let root = runtime.root();
    let input = runtime
        .append_child(root, FocusSink.into_widget())
        .expect("append input");
    let tile = runtime
        .append_child(
            root,
            NonFocusableTile {
                press: PressTracker::new(),
                reset_on_key: false,
            }
            .into_widget(),
        )
        .expect("append tile");
    runtime
        .layout(Constraints::UNBOUNDED)
        .expect("layout succeeds");

    // Clicking a non-focusable tile must NOT clear focus from `input`.
    runtime.focus_widget(input).expect("focus input");
    assert_eq!(runtime.focused_widget(), Some(input));

    let tile_pos = runtime.bounds(tile).expect("tile bounds").origin;
    let inside = Point::new(tile_pos.x + 10.0, tile_pos.y + 10.0);
    let outside = Point::new(tile_pos.x + 200.0, tile_pos.y + 200.0);

    let _ = runtime.dispatch_event(&pointer_id(InputEvent::PointerDown, 1, inside, true));
    assert_eq!(runtime.focused_widget(), Some(input));

    // A second pointer down while captured is ignored and does not leak.
    let _ = runtime.dispatch_event(&pointer_id(InputEvent::PointerDown, 2, inside, true));
    assert_eq!(
        runtime
            .widget_as::<CustomWidgetHost<NonFocusableTile>>(tile)
            .expect("tile host")
            .captured_pointers(),
        &[PointerId(1)]
    );

    // Dragging outside drops hover/pressed while keeping capture; dragging back restores both.
    let _ = runtime.dispatch_event(&pointer_id(InputEvent::PointerMove, 1, outside, true));
    let state = custom_widget_as::<NonFocusableTile>(&runtime, tile).expect("tile");
    assert!(!state.press.is_hovered());
    assert!(!state.press.is_pressed());
    assert!(state.press.is_captured());

    let _ = runtime.dispatch_event(&pointer_id(InputEvent::PointerMove, 1, inside, true));
    let state = custom_widget_as::<NonFocusableTile>(&runtime, tile).expect("tile");
    assert!(state.press.is_hovered());
    assert!(state.press.is_pressed());

    let _ = runtime.dispatch_event(&pointer_id(InputEvent::PointerUp, 1, inside, false));
    assert_eq!(
        runtime
            .widget_as::<CustomWidgetHost<NonFocusableTile>>(tile)
            .expect("tile host")
            .captured_pointers(),
        &[]
    );
}

#[test]
fn press_tracker_reset_with_releases_runtime_capture() {
    let mut runtime = UiRuntime::new(
        NonFocusableTile {
            press: PressTracker::new(),
            reset_on_key: true,
        }
        .into_widget(),
    );
    let root = runtime.root();
    runtime
        .layout(Constraints::UNBOUNDED)
        .expect("layout succeeds");

    let pos = Point::new(10.0, 10.0);
    runtime.focus_widget(root).expect("focus root");
    let _ = runtime.dispatch_event(&pointer_id(InputEvent::PointerDown, 7, pos, true));
    assert_eq!(
        runtime
            .widget_as::<CustomWidgetHost<NonFocusableTile>>(root)
            .expect("host")
            .captured_pointers(),
        &[PointerId(7)]
    );

    let key = InputEvent::KeyDown(drawen_core::KeyEvent {
        key: drawen_core::Key::Named(NamedKey::Escape),
        code: drawen_core::KeyCode::Unidentified,
        modifiers: drawen_core::Modifiers::NONE,
        repeat: false,
    });
    let _ = runtime.dispatch_event(&key);
    assert_eq!(
        runtime
            .widget_as::<CustomWidgetHost<NonFocusableTile>>(root)
            .expect("host")
            .captured_pointers(),
        &[]
    );
    assert!(
        !custom_widget_as::<NonFocusableTile>(&runtime, root)
            .expect("tile")
            .press
            .is_captured()
    );
}

struct TokenSplitProbe {
    observed_tokens: Rc<Cell<Option<PaintTokens>>>,
    observed_split_bg: Rc<Cell<Option<Color>>>,
}

impl CustomWidget for TokenSplitProbe {
    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("token-split-probe")
    }

    fn layout(&mut self, _ctx: &mut LayoutCtx<'_, '_>, constraints: Constraints) -> LayoutResult {
        LayoutResult::new(constrain_size(constraints, 120.0, 48.0))
    }

    fn paint(&self, ctx: &mut PaintCtx<'_, '_>) {
        let tokens = ctx.tokens();
        self.observed_tokens.set(Some(tokens));

        let bounds = ctx.bounds();
        let corners = ctx.glass_corners(tokens.corner_radius);
        ctx.fill_glass_control(bounds, corners, tokens.surface);

        let (paint, env, style) = ctx.split();
        self.observed_split_bg.set(style.background);
        paint.stroke_rounded_rect(bounds, corners, 1.0, env.theme().border());
    }
}

#[test]
fn paint_ctx_tokens_and_split_avoid_manual_borrow_juggling() {
    let observed_tokens = Rc::new(Cell::new(None));
    let observed_split_bg = Rc::new(Cell::new(None));

    let theme = GlassTheme::liquid(DarkTheme);
    let expected = PaintTokens::from_theme(&theme);

    let mut runtime = UiRuntime::with_environment(
        TokenSplitProbe {
            observed_tokens: Rc::clone(&observed_tokens),
            observed_split_bg: Rc::clone(&observed_split_bg),
        }
        .into_widget(),
        UiEnvironment::new(theme),
    );
    let sheet = StyleSheet::parse("token-split-probe { background: #334455; }").expect("valid DSS");
    runtime.environment_mut().set_stylesheet(Some(sheet));
    runtime
        .layout(Constraints::UNBOUNDED)
        .expect("layout succeeds");

    let mut list = DisplayList::new();
    runtime
        .paint(&mut PaintContext::new(&mut list))
        .expect("paint succeeds");

    assert_eq!(observed_tokens.get(), Some(expected));
    assert!(expected.is_glass);
    assert_eq!(
        observed_split_bg.get(),
        Some(Color::rgba8(0x33, 0x44, 0x55, 255))
    );
    assert!(
        list.commands()
            .iter()
            .any(|c| matches!(c, DisplayCommand::StrokeRoundedRect { .. }))
    );
}
