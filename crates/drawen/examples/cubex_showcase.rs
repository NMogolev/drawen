//! A native window that presents a rotating `CubeX` scene.
//!
//! The scene exercises the full shading stack: a metal cube and a plastic
//! sphere on the Cook-Torrance path, a textured cube, an emissive orb, point
//! and spot lights, a directional shadow map, exponential fog, and a
//! sky-to-horizon background gradient. The wgpu backend resolves 4x MSAA; the
//! software fallback renders the same scene on the CPU.
//!
//! Run it with `cargo run -p drawen --example cubex_showcase`. On Linux, an X11
//! or Wayland session must be available to winit.

use std::sync::Arc;

use drawen::{
    Constraints,
    Size,
    UiRuntime,
    cubex::CubeXView,
    layout::Container,
    cubex::{
        Camera, Color as SceneColor, DirectionalLight, Fog, Material, PointLight, Quat, Sampler,
        Scene, SpotLight, Texture, Transform, Vec3, WrapMode, primitives,
    },
    platform::{WindowAction, WindowApplication, WindowEvent, WindowOptions, WindowPresentation},
    render::{DisplayList, FrameDamage, PaintContext},
};

/// A procedural 8x8 checkerboard for the textured cube.
fn checker_texture() -> Arc<Texture> {
    let size = 32_u32;
    let cell = 4_u32;
    let mut pixels = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let light = (x / cell + y / cell).is_multiple_of(2);
            let (red, green, blue) = if light { (210, 214, 222) } else { (60, 66, 80) };
            pixels.extend_from_slice(&[red, green, blue, 255]);
        }
    }
    Arc::new(
        Texture::from_rgba8(size, size, pixels)
            .expect("the checkerboard byte count matches its dimensions")
            .with_sampler(Sampler::new().with_wrap(WrapMode::Repeat)),
    )
}

fn main() -> Result<(), drawen_platform_winit::RunError> {
    drawen_platform_winit::run(CubeXShowcase::new())
}

struct CubeXShowcase {
    runtime: UiRuntime,
    size: Size,
}

impl CubeXShowcase {
    fn new() -> Self {
        let mut scene = Scene::new()
            .with_background_gradient(
                SceneColor::from_srgb8(24, 32, 54, 255),
                SceneColor::from_srgb8(70, 56, 48, 255),
            )
            .with_ambient(SceneColor::linear_rgb(0.10, 0.11, 0.14))
            .with_fog(Fog::exponential(
                SceneColor::from_srgb8(52, 48, 50, 255),
                0.02,
            ))
            .with_shadows(true);
        scene.add_light(
            DirectionalLight::new(Vec3::new(-0.4, 0.9, 0.6), SceneColor::WHITE).with_intensity(1.1),
        );
        scene.add_point_light(
            PointLight::new(
                Vec3::new(-2.6, 0.4, 1.8),
                SceneColor::from_srgb8(255, 150, 70, 255),
            )
            .with_intensity(3.0)
            .with_range(7.0),
        );
        scene.add_spot_light(
            SpotLight::new(
                Vec3::new(2.8, 3.2, 2.2),
                Vec3::new(-0.58, -0.66, -0.46),
                SceneColor::from_srgb8(120, 180, 255, 255),
            )
            .with_intensity(6.0)
            .with_cone(0.25, 0.45),
        );
        scene.add(
            primitives::plane(14.0),
            Transform::from_translation(Vec3::new(0.0, -1.2, 0.0)),
            Material::new(SceneColor::from_srgb8(48, 54, 66, 255)).with_roughness(0.9),
        );
        scene.add(
            primitives::cube(1.4),
            Transform::from_rotation(Quat::from_axis_angle(Vec3::Y, 0.5)),
            Material::new(SceneColor::from_srgb8(230, 126, 48, 255))
                .with_metallic(1.0)
                .with_roughness(0.25),
        );
        scene.add(
            primitives::sphere(0.7, 32, 16),
            Transform::from_translation(Vec3::new(1.8, -0.5, 0.8)),
            Material::new(SceneColor::from_srgb8(80, 150, 230, 255)).with_roughness(0.3),
        );
        scene.add(
            primitives::cube(0.9),
            Transform::from_translation(Vec3::new(-1.9, -0.75, 0.6))
                .with_rotation(Quat::from_axis_angle(Vec3::Y, -0.4)),
            Material::new(SceneColor::WHITE)
                .with_base_color_texture(checker_texture())
                .with_roughness(0.6),
        );
        scene.add(
            primitives::sphere(0.25, 24, 12),
            Transform::from_translation(Vec3::new(-1.2, 0.6, -1.4)),
            Material::new(SceneColor::BLACK)
                .with_emissive(SceneColor::from_srgb8(94, 234, 212, 255)),
        );

        let view = CubeXView::new(
            scene,
            Camera::orbiting(Vec3::new(0.0, 0.0, 0.0), 5.5, 0.0, 0.28),
        )
        .with_resolution(960, 540)
        // The native wgpu backend rasterizes the scene on the GPU; software
        // backends fall back to the same CPU scene renderer.
        .with_gpu(true)
        .with_auto_rotate(0.35)
        .with_label("Rotating 3D scene");

        let size = Size::new(960.0, 540.0);
        let mut runtime = UiRuntime::new(Container::new());
        runtime
            .append_child(runtime.root(), view)
            .expect("root exists");
        runtime
            .layout(Constraints::tight(size).expect("initial constraints are valid"))
            .expect("the showcase lays out");

        Self { runtime, size }
    }

    fn layout(&mut self, size: Size) {
        self.size = size;
        if let Ok(constraints) = Constraints::tight(size) {
            let _ = self.runtime.layout(constraints);
        }
    }
}

impl WindowApplication for CubeXShowcase {
    fn window_options(&self) -> WindowOptions {
        WindowOptions::new("CubeX", self.size)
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
            WindowEvent::Visible(_) | WindowEvent::Minimized(_) | WindowEvent::Occluded(_) => {
                WindowAction::None
            }
            WindowEvent::Maximized(_) | WindowEvent::Fullscreen(_) => WindowAction::RequestRedraw,
            WindowEvent::Notification(_)
            | WindowEvent::Tray(_)
            | WindowEvent::ScaleFactorChanged(_)
            | WindowEvent::Moved(_)
            | WindowEvent::HoveredFile(_)
            | WindowEvent::DroppedFile(_)
            | WindowEvent::HoveredFileCancelled
            | WindowEvent::RedrawRequested
            | _ => WindowAction::None,
        }
    }

    fn presentation_changed(&mut self, presentation: WindowPresentation) -> WindowAction {
        self.runtime.set_presented(presentation.is_presented());
        WindowAction::None
    }

    fn motion_preference_changed(&mut self, reduced_motion: bool) -> WindowAction {
        self.runtime
            .environment_mut()
            .set_animations_enabled(!reduced_motion);
        self.runtime.settle_animations();
        WindowAction::RequestRedraw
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
