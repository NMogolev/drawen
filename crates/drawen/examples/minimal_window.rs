//! The smallest native Drawen window: a button with text and one event loop.
//!
//! Run it with `cargo run -p drawen --example minimal_window`. The window
//! adapter is a separate crate because headless applications do not need a
//! platform display server.

use drawen::prelude::*;

fn main() -> Result<(), drawen_platform_winit::RunError> {
    let runtime = UiRuntime::build(
        Container::new().with_theme_background(ThemeColor::Background),
        |root| {
            root.add_with(Button::new(), |button| {
                button.on(Button::activated, |()| println!("Clicked"));
                button.add(Text::label("Click me"));
            });
        },
    );

    drawen_platform_winit::run(RuntimeApp::new(
        "Drawen",
        Size::new_clamped(480.0, 280.0),
        runtime,
    ))
}
