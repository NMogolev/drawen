//! The smallest native Drawen window: a button with text and one event loop.
//!
//! Run it with `cargo run -p drawen --example minimal_window`. The window
//! adapter is a separate crate because headless applications do not need a
//! platform display server.

use drawen::prelude::*;

fn main() -> Result<(), drawen_platform_winit::RunError> {
    let root = Container::new().with_theme_background(ThemeColor::Background);
    let mut runtime = UiRuntime::new(root);

    let button = Button::new();
    runtime.retain(button.activated().subscribe(|()| println!("Clicked")));
    let button = runtime
        .append_child(runtime.root(), button)
        .expect("root exists");
    runtime
        .append_child(button, Text::label("Click me"))
        .expect("button exists");

    drawen_platform_winit::run(RuntimeApp::new(
        "Drawen",
        Size::new_clamped(480.0, 280.0),
        runtime,
    ))
}
