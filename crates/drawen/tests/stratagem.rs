//! Stratagem placement through the facade, exercised with real widgets.

use std::{cell::Cell, rc::Rc};

use drawen::{
    Binding,
    Color,
    Constraints,
    InputEvent,
    Modifiers,
    Point,
    PointerButton,
    PointerButtons,
    PointerEvent,
    PointerId,
    Property,
    Signal,
    Size,
    UiRuntime,
    layout::{Column, Row},
    stratagem::{SlotKey, Slots, Stratagem},
    widgets::{Button, Text},
    render::TextStyle,
};

/// Per-instance handles: the button's intent signal, its label property, and
/// the binding that keeps a slot-driven state link alive.
struct Handles {
    activated: Signal<()>,
    label: Property<String>,
    enabled: Property<bool>,
    _binding: Binding,
}

/// The declaration plus its typed keys.
struct Recipe {
    stratagem: Stratagem,
    label: SlotKey<String>,
    enabled: SlotKey<Property<bool>>,
}

fn labelled_button() -> Recipe {
    let mut slots = Slots::new();
    let label = slots.add("label", String::from("Save"));
    let enabled = slots.add("enabled", Property::new(true));
    let stratagem = Stratagem::new("labelled-button", slots, {
        let label = label.clone();
        let enabled = enabled.clone();
        move |context| {
            let label = context.slot(&label)?;
            let enabled = context.slot(&enabled)?;

            let button = Button::new();
            let activated = button.activated();
            let enabled_property = button.enabled();
            let root = context.append(button)?;
            let text = Text::styled(label, TextStyle::new(14.0, Color::BLACK));
            let label_property = text.text();
            context.append_to(root, text)?;

            // A slot can be a live binding source; the binding lives in the
            // per-instance output so it stays alive with the instance.
            let binding = context.runtime().bind(&enabled_property, &enabled);
            context.set_output(Handles {
                activated,
                label: label_property,
                enabled: enabled_property,
                _binding: binding,
            });
            Ok(root)
        }
    });
    Recipe {
        stratagem,
        label,
        enabled,
    }
}

fn click(runtime: &mut UiRuntime, position: Point) {
    let event = |pressed: bool| {
        let pointer = PointerEvent {
            pointer_id: PointerId(1),
            position,
            button: Some(PointerButton::Primary),
            buttons: if pressed {
                PointerButtons::PRIMARY
            } else {
                PointerButtons::NONE
            },
            modifiers: Modifiers::NONE,
            ..Default::default()
        };
        if pressed {
            InputEvent::PointerDown(pointer)
        } else {
            InputEvent::PointerUp(pointer)
        }
    };
    let _ = runtime.dispatch_event(&event(true));
    let _ = runtime.dispatch_event(&event(false));
}

fn center(runtime: &UiRuntime, node: drawen::WidgetId) -> Point {
    let bounds = runtime.bounds(node).expect("node is laid out");
    Point::new(
        bounds.origin.x + bounds.size.width() / 2.0,
        bounds.origin.y + bounds.size.height() / 2.0,
    )
}

#[test]
fn forks_reach_widgets_and_signals_stay_per_instance() {
    let recipe = labelled_button();
    let mut runtime = UiRuntime::new(Row::new());
    let first = runtime
        .place(runtime.root(), recipe.stratagem.gem())
        .expect("root exists");
    // One typed-key fork and one dynamic string fork: both paths place.
    let second = runtime
        .place(
            runtime.root(),
            recipe
                .stratagem
                .gem()
                .fork(&recipe.label, String::from("Open")),
        )
        .expect("root exists");
    let third = runtime
        .place(
            runtime.root(),
            recipe.stratagem.gem().fork("label", String::from("Close")),
        )
        .expect("root exists");
    runtime
        .layout(Constraints::tight(Size::new(400.0, 100.0)).expect("valid"))
        .expect("layout succeeds");

    let first_hits = Rc::new(Cell::new(0_u32));
    let second_hits = Rc::new(Cell::new(0_u32));
    let _first = first.output::<Handles>().unwrap().activated.subscribe({
        let hits = Rc::clone(&first_hits);
        move |()| hits.set(hits.get() + 1)
    });
    let _second = second.output::<Handles>().unwrap().activated.subscribe({
        let hits = Rc::clone(&second_hits);
        move |()| hits.set(hits.get() + 1)
    });

    assert_eq!(first.output::<Handles>().unwrap().label.get(), "Save");
    assert_eq!(second.output::<Handles>().unwrap().label.get(), "Open");
    assert_eq!(third.output::<Handles>().unwrap().label.get(), "Close");

    let first_center = center(&runtime, first.root());
    click(&mut runtime, first_center);
    assert_eq!(first_hits.get(), 1);
    assert_eq!(second_hits.get(), 0, "instances must not share signals");

    let second_center = center(&runtime, second.root());
    click(&mut runtime, second_center);
    assert_eq!(first_hits.get(), 1);
    assert_eq!(second_hits.get(), 1);
}

#[test]
fn a_property_slot_binds_state_into_each_instance() {
    let recipe = labelled_button();
    let enabled = Property::new(true);
    let mut runtime = UiRuntime::new(Column::new());
    let placed = runtime
        .place(
            runtime.root(),
            recipe
                .stratagem
                .gem()
                .fork(&recipe.enabled, enabled.clone()),
        )
        .expect("root exists");
    let handles = placed.output::<Handles>().expect("recipe exposes handles");
    assert!(handles.enabled.get());

    enabled.set(false);
    assert!(
        !handles.enabled.get(),
        "the binding copies the slot source into the widget"
    );
}
