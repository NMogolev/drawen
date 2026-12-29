//! The smallest native Drawen window: a button with text and one event loop.
//!
//! Run it with `cargo run -p drawen --example minimal_window`. Uses `drawen`'s
//! default `window` feature (`drawen::run`); headless builds disable default
//! features to omit windowing and GPU dependencies.

use drawen::prelude::*;

fn main() -> Result<(), drawen::RunError> {
    let runtime = UiRuntime::build(
        Container::new().with_theme_background(ThemeColor::Background),
        |root| {
            root.add_with(Button::labeled("Click me"), |button| {
                button.on(Button::activated, |()| println!("Clicked"));
            });
        },
    );

    drawen::run(RuntimeApp::new("Drawen", Size::new(480.0, 280.0), runtime))
}
