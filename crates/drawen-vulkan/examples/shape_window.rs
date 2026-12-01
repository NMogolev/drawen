//! Draws Drawen shapes into a native window through ember + drawen-vulkan.
//!
//! Run with `cargo run -p drawen-vulkan --example shape_window`. This exercises
//! the present path the headless golden tests cannot: the retained offscreen
//! frame is copied straight into the swapchain image (no blit shader). The
//! scene is rasterized once and after each resize; every other frame presents
//! the retained image with [`FrameDamage::Unchanged`], so no raster work runs
//! while the picture is idle. Validation messages, if any, go to stderr.

use std::sync::Arc;

use drawen_core::{Color, Point, Rect, Size};
use drawen_render::{DisplayList, FrameDamage, PaintContext};
use drawen_vulkan::VulkanRenderer;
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
    renderer: Option<VulkanRenderer>,
    list: DisplayList,
    scale: f32,
    /// True until the current picture has been rasterized at least once.
    needs_full: bool,
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect::new(Point::new(x, y), Size::new(width, height).unwrap())
}

/// A small opaque scene sized to the window's logical dimensions.
fn build_scene(width: f32, height: f32) -> DisplayList {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, width, height), Color::rgba8(24, 28, 36, 255));
    paint.draw_shadow(
        rect(width * 0.12, height * 0.2, width * 0.4, height * 0.34),
        14.0,
        10.0,
        Color::rgba8(0, 0, 0, 255),
    );
    paint.fill_rounded_rect(
        rect(width * 0.12, height * 0.18, width * 0.4, height * 0.34),
        14.0,
        Color::rgba8(60, 160, 220, 255),
    );
    paint.stroke_rounded_rect(
        rect(width * 0.58, height * 0.2, width * 0.3, height * 0.3),
        10.0,
        3.0,
        Color::rgba8(240, 200, 60, 255),
    );
    paint.fill_rounded_rect(
        rect(width * 0.2, height * 0.62, width * 0.24, height * 0.2),
        8.0,
        Color::rgba8(220, 60, 50, 255),
    );
    paint.fill_rect(
        rect(width * 0.52, height * 0.66, width * 0.28, height * 0.12),
        Color::rgba8(120, 220, 140, 255),
    );
    list
}

impl App {
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    fn rebuild_scene(&mut self) {
        let Some(window) = &self.window else { return };
        let size = window.inner_size();
        self.scale = window.scale_factor() as f32;
        let logical_width = size.width as f32 / self.scale;
        let logical_height = size.height as f32 / self.scale;
        self.list = build_scene(logical_width, logical_height);
        self.needs_full = true;
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let window = match event_loop.create_window(
            WindowAttributes::default().with_title("drawen-vulkan — shapes"),
        ) {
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
        let renderer = match VulkanRenderer::new(&context, size.width, size.height) {
            Ok(renderer) => renderer,
            Err(error) => {
                eprintln!("drawen-vulkan renderer failed: {error}");
                event_loop.exit();
                return;
            }
        };
        self.window = Some(window);
        self.swapchain = Some(swapchain);
        self.renderer = Some(renderer);
        self.rebuild_scene();
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(swapchain) = &mut self.swapchain {
                    swapchain.resize(size.width, size.height);
                }
                if let Some(renderer) = &mut self.renderer {
                    renderer.resize(size.width, size.height);
                }
                self.rebuild_scene();
            }
            WindowEvent::RedrawRequested => {
                let (Some(renderer), Some(swapchain)) = (&mut self.renderer, &mut self.swapchain)
                else {
                    return;
                };
                let damage = if self.needs_full {
                    FrameDamage::Full
                } else {
                    FrameDamage::Unchanged
                };
                match renderer.render_to_swapchain(&self.list, self.scale, damage, swapchain) {
                    Ok(_) => self.needs_full = false,
                    Err(error) => {
                        eprintln!("drawen-vulkan frame failed: {error}");
                        event_loop.exit();
                    }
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
