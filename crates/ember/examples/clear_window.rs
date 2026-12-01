//! Clears a native window through ember: context, swapchain, frame lifecycle.
//!
//! Run with `cargo run -p ember --example clear_window`. Validation messages,
//! if any, are printed to stderr by the dev-build validation layer.

use std::sync::Arc;

use ember::{Context, Swapchain};
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop},
    window::{Window, WindowAttributes, WindowId},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let event_loop = EventLoop::new()?;
    event_loop.run_app(&mut App::default())?;
    Ok(())
}

#[derive(Default)]
struct App {
    window: Option<Arc<Window>>,
    swapchain: Option<Swapchain>,
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let window = match event_loop
            .create_window(WindowAttributes::default().with_title("ember — clear window"))
        {
            Ok(window) => Arc::new(window),
            Err(error) => {
                eprintln!("window creation failed: {error}");
                event_loop.exit();
                return;
            }
        };
        let size = window.inner_size();
        let context = match Context::new() {
            Ok(context) => context,
            Err(error) => {
                eprintln!("ember context failed: {error}");
                event_loop.exit();
                return;
            }
        };
        println!("ember device: {}", context.device_name());
        let swapchain = match Swapchain::new(
            &context,
            window.as_ref(),
            window.as_ref(),
            size.width,
            size.height,
        ) {
            Ok(swapchain) => swapchain,
            Err(error) => {
                eprintln!("ember swapchain failed: {error}");
                event_loop.exit();
                return;
            }
        };
        self.window = Some(window);
        self.swapchain = Some(swapchain);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(swapchain) = &mut self.swapchain {
                    swapchain.resize(size.width, size.height);
                }
            }
            WindowEvent::RedrawRequested => {
                let Some(swapchain) = &mut self.swapchain else {
                    return;
                };
                let result = swapchain.acquire().and_then(|frame| match frame {
                    Some(mut frame) => {
                        frame.clear([0.08, 0.09, 0.12, 1.0]);
                        frame.present().map(|_| ())
                    }
                    None => Ok(()),
                });
                if let Err(error) = result {
                    eprintln!("ember frame failed: {error}");
                    event_loop.exit();
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }
}
