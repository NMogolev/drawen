//! The smallest native Drawen window on ember: a button with text and one
//! event loop, presented by the experimental Vulkan executor.
//!
//! Run it with `cargo run -p drawen --example ember_minimal_window`. It is the
//! ember counterpart of `minimal_window` (which stays on wgpu), so binary
//! size, memory, and startup can be compared on identical application code.
//! For an ember-only build without wgpu in the dependency graph:
//! `cargo run -p drawen --example ember_minimal_window --no-default-features --features gpu-vulkan`.

use drawen::{
    Color,
    Constraints,
    Size,
    Subscription,
    UiRuntime,
    layout::Container,
    widgets::{Button, Text},
    platform::{WindowAction, WindowApplication, WindowEvent, WindowOptions, WindowPresentation},
    render::{DisplayList, FrameDamage, PaintContext, TextStyle},
};

fn main() -> Result<(), drawen_platform_winit::RunError> {
    drawen_platform_winit::run_with(
        MinimalWindow::new(),
        drawen_platform_winit::GpuBackend::Ember,
    )
}

struct MinimalWindow {
    runtime: UiRuntime,
    size: Size,
    _clicks: Subscription,
}

impl MinimalWindow {
    fn new() -> Self {
        let mut root = Container::new();
        root.set_background(Some(Color::WHITE));
        let size = Size::new(480.0, 280.0);
        let mut runtime = UiRuntime::new(root);

        let button = Button::new();
        let clicks = button.activated().subscribe(|()| println!("Clicked"));
        let button = runtime
            .append_child(runtime.root(), button)
            .expect("root exists");
        runtime
            .append_child(
                button,
                Text::styled("Click me", TextStyle::new(16.0, Color::BLACK)),
            )
            .expect("button exists");
        runtime
            .layout(Constraints::tight(size).expect("window constraints are valid"))
            .expect("layout succeeds");

        Self {
            runtime,
            size,
            _clicks: clicks,
        }
    }

    fn layout(&mut self, size: Size) {
        self.size = size;
        if let Ok(constraints) = Constraints::tight(size) {
            let _ = self.runtime.layout(constraints);
        }
    }
}

impl WindowApplication for MinimalWindow {
    fn window_options(&self) -> WindowOptions {
        WindowOptions::new("Drawen", self.size)
    }

    fn window_event(&mut self, event: WindowEvent) -> WindowAction {
        match event {
            WindowEvent::CloseRequested => WindowAction::Exit,
            WindowEvent::Resized(size) => {
                self.layout(size);
                WindowAction::RequestRedraw
            }
            WindowEvent::Input(event) => {
                let _ = self.runtime.dispatch_event(&event);
                if self.runtime.take_redraw_request() {
                    WindowAction::RequestRedraw
                } else {
                    WindowAction::None
                }
            }
            _ => WindowAction::None,
        }
    }

    fn presentation_changed(&mut self, presentation: WindowPresentation) -> WindowAction {
        self.runtime.set_presented(presentation.is_presented());
        WindowAction::None
    }

    fn frame_damage(&self) -> FrameDamage {
        self.runtime.frame_damage()
    }

    fn redraw(&mut self) -> DisplayList {
        let mut display_list = DisplayList::new();
        let _ = self
            .runtime
            .paint(&mut PaintContext::new(&mut display_list));
        display_list
    }

    fn tick(&mut self, delta: std::time::Duration) -> bool {
        self.runtime.tick(delta)
    }

    fn next_frame_in(&self) -> Option<std::time::Duration> {
        self.runtime.next_frame_in()
    }
}
