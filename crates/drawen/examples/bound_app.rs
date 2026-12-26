//! Declarative property bindings on top of the canonical state pattern.
//!
//! Application state lives in `Property` cells. Widget signals write into
//! those cells, property subscriptions derive validity and a display string,
//! and `UiRuntime::bind` copies validity into `Button::enabled`, a quantity
//! into `NumberInput::value`, an interval pair into `RangeSlider::value`, and
//! the derived string into a `Text` label's property. Watched and bound
//! properties wake the runtime themselves, so the event loop needs no dirty
//! flag: `take_redraw_request` already reports every property change.
//!
//! Run it with `cargo run -p drawen --example bound_app`.

use std::rc::Rc;

use drawen::{NumberInput, RangeSlider, prelude::*, render::FontdueTextShaper};

fn main() -> Result<(), drawen_platform_winit::RunError> {
    drawen_platform_winit::run(build_app())
}

/// Plain application state expressed as addressable properties.
struct FormState {
    name: Property<String>,
    agreed: Property<bool>,
    quantity: Property<f64>,
    span: Property<(f32, f32)>,
    is_valid: Property<bool>,
    submissions: Property<u32>,
    submissions_label: Property<String>,
}

impl FormState {
    fn new() -> Self {
        Self {
            name: Property::new(String::new()),
            agreed: Property::new(false),
            quantity: Property::new(1.0),
            span: Property::new((20.0, 80.0)),
            is_valid: Property::new(false),
            submissions: Property::new(0),
            submissions_label: Property::new(String::from("Submissions: 0")),
        }
    }

    fn revalidate(&self) {
        self.is_valid
            .set(!self.name.get().trim().is_empty() && self.agreed.get());
    }
}

/// A presentation widget that reads shared properties while painting.
struct FormView {
    state: Rc<FormState>,
}

impl Widget for FormView {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let size = constraints.available_size();
        let field_width = (size.width() - 48.0).max(0.0);
        let child_count = context.child_count();
        let mut children = Vec::new();
        let mut y = 96.0;
        for index in 0..child_count {
            // The last child is the live submissions label, pinned under the
            // title; the form controls stack below it.
            if index + 1 == child_count {
                let (id, _) = context
                    .layout_child(
                        index,
                        Constraints::loose(
                            Size::new(size.width(), size.height()).expect("valid child size"),
                        ),
                    )
                    .expect("form view owns its children");
                children.push(ChildLayout::new(id, Point::new(24.0, 48.0)));
                continue;
            }
            // The text field and the range slider stretch to the form width;
            // the remaining children keep their natural size.
            let width = if index == 0 || index == 3 {
                field_width
            } else {
                size.width()
            };
            let (id, layout) = context
                .layout_child(
                    index,
                    Constraints::loose(Size::new(width, size.height()).expect("valid child size")),
                )
                .expect("form view owns its children");
            children.push(ChildLayout::new(id, Point::new(24.0, y)));
            y += layout.size().height() + 16.0;
        }
        LayoutResult::with_children(size, children)
    }

    fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
        context.fill_rect(bounds, Color::WHITE);
        let shaper = FontdueTextShaper::bundled();
        let muted = Color::rgba8(90, 100, 110, 255);

        let title = shaper.layout("Drawen bound form", &TextStyle::new(14.0, muted), None);
        context.draw_text(
            title,
            Point::new(bounds.origin.x + 24.0, bounds.origin.y + 24.0),
        );

        let quantity = format!("Quantity: {}", self.state.quantity.get());
        let quantity = shaper.layout(&quantity, &TextStyle::new(12.0, muted), None);
        context.draw_text(
            quantity,
            Point::new(bounds.origin.x + 24.0, bounds.origin.y + 76.0),
        );

        let (lower, upper) = self.state.span.get();
        let span = format!("Span: {lower} - {upper}");
        let span = shaper.layout(&span, &TextStyle::new(12.0, muted), None);
        context.draw_text(
            span,
            Point::new(bounds.origin.x + 200.0, bounds.origin.y + 76.0),
        );

        let hint = if self.state.is_valid.get() {
            "Ready to submit."
        } else {
            "Enter a name and agree to enable Submit."
        };
        let hint = shaper.layout(hint, &TextStyle::new(12.0, muted), None);
        context.draw_text(
            hint,
            Point::new(bounds.origin.x + 24.0, bounds.origin.y + 324.0),
        );
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

#[allow(clippy::too_many_lines)]
fn build_app() -> RuntimeApp {
    let state = Rc::new(FormState::new());
    let mut runtime = UiRuntime::new(FormView {
        state: Rc::clone(&state),
    });

    let root = runtime.root();

    // Widget signals forward straight into state properties, and `append_with`
    // configures children and scopes bindings/subscriptions to each node.
    runtime
        .append_with(root, TextField::new(), |field| {
            field.retain_with(|w| w.changed().forward_to(&state.name));
        })
        .expect("root exists");

    runtime
        .append_with(root, Checkbox::new(), |checkbox| {
            checkbox.retain_with(|w| w.toggled().forward_to(&state.agreed));
            checkbox
                .append(Text::styled(
                    "I agree to the terms",
                    TextStyle::new(14.0, Color::BLACK),
                ))
                .expect("checkbox exists");
        })
        .expect("root exists");

    // A numeric field bound to state: the binding copies state into the
    // widget, and the user-only `changed` signal forwards back.
    runtime
        .append_with(
            root,
            NumberInput::new().with_range(1.0, 99.0).with_value(1.0),
            |number| {
                number
                    .bind_prop(NumberInput::value, &state.quantity)
                    .retain_with(|w| w.changed().forward_to(&state.quantity));
            },
        )
        .expect("root exists");

    // An interval bound to state as one pair property: the binding copies
    // state into both thumbs, and `changed` forwards the pair back.
    runtime
        .append_with(root, RangeSlider::with_value(0.0, 100.0, 20.0, 80.0), |range| {
            range
                .bind_prop(RangeSlider::value, &state.span)
                .retain_with(|w| w.changed().forward_to(&state.span));
        })
        .expect("root exists");

    runtime
        .append_with(root, Button::new(), |button| {
            button
                .bind_prop(Button::enabled, &state.is_valid)
                .retain_with(|w| {
                    w.activated().subscribe({
                        let state = Rc::clone(&state);
                        move |()| {
                            state.submissions.set(state.submissions.get() + 1);
                        }
                    })
                });
            button
                .append(Text::styled("Submit", TextStyle::new(16.0, Color::BLACK)))
                .expect("button exists");
        })
        .expect("root exists");

    // A live label: `forward_map` derives a display string from the counter,
    // and `bind_layout` copies it into the Text property. Text changes the
    // label's size, so the binding invalidates layout.
    runtime
        .append_with(
            root,
            Text::styled("Submissions: 0", TextStyle::new(24.0, Color::BLACK)),
            |counter| {
                counter.bind_layout_prop(
                    |w| w.text().expect("styled text is property-driven"),
                    &state.submissions_label,
                );
            },
        )
        .expect("root exists");

    // Property subscriptions derive validity; both wake redraws without an
    // application dirty flag, and `UiRuntime::retain` keeps them alive.
    runtime.retain(state.name.subscribe({
        let state = Rc::clone(&state);
        move |_| state.revalidate()
    }));
    runtime.retain(state.agreed.subscribe({
        let state = Rc::clone(&state);
        move |_| state.revalidate()
    }));
    runtime.retain(
        state
            .submissions
            .changed()
            .forward_map(&state.submissions_label, |count| {
                format!("Submissions: {count}")
            }),
    );
    runtime.watch(&state.quantity);
    runtime.watch(&state.span);

    RuntimeApp::new("Drawen bindings", Size::new_clamped(480.0, 400.0), runtime)
}
