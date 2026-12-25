//! A Drawen widget that presents a `CubeX` scene.
//!
//! CPU mode (the default) renders into an offscreen frame and caches the
//! resulting sRGBA image. GPU mode records a backend-neutral
//! `DisplayCommand::DrawScene` so a 3D-capable backend can rasterize the scene
//! directly, while the software backend keeps the same CPU fallback.

use std::sync::Arc;
use std::time::Duration;

use cubex::{Camera, InstanceId, RayHit, RenderError, Renderer, Scene, Vec2};
use drawen_core::{
    Color, Constraints, InputEvent, Point, PointerButton, PointerId, Rect, Size, WheelDelta,
};
use drawen_render::{PaintContext, RasterImage};
use drawen_ui::{
    Accessibility, AccessibilityRole, DssStyle, EventContext, EventPhase, EventStatus,
    LayoutContext, LayoutResult, Signal, StyleTarget, UiEnvironment, Widget,
};

use crate::image::{fitted_rect, image_size};
use crate::{Alignment, ImageFit};

const DEFAULT_RENDER_WIDTH: u32 = 640;
const DEFAULT_RENDER_HEIGHT: u32 = 360;
const DEFAULT_LOGICAL_WIDTH: f32 = 480.0;
const DEFAULT_LOGICAL_HEIGHT: f32 = 270.0;
const ORBIT_RADIANS_PER_PIXEL: f32 = 0.01;
const CLICK_DRAG_THRESHOLD_SQ: f32 = 16.0;
const WHEEL_LINE_PIXELS: f32 = 40.0;
const ZOOM_SENSITIVITY: f32 = 0.0015;
const MINIMUM_DISTANCE: f32 = 0.5;
const MAXIMUM_DISTANCE: f32 = 50.0;
const MAXIMUM_PITCH: f32 = core::f32::consts::FRAC_PI_2 - 0.01;

/// A widget that renders a [`Scene`] from a [`Camera`] with `CubeX`.
///
/// The widget renders into an offscreen frame at a fixed resolution and caches
/// the resulting [`RasterImage`]. Painting therefore only records an image draw;
/// rendering happens when the scene, camera, resolution, or orbit changes.
///
/// Pointer drags orbit the camera around its target and the wheel moves it
/// closer or farther away. The orbit controls assume a Y-up camera. Enable
/// [`Self::with_auto_rotate`] for a continuously turning view; the runtime then
/// schedules frames through [`Widget::advance_animation`] and
/// [`Widget::is_animating`].
///
/// The widget never opens a window, spawns a thread, or calls a platform API.
/// It is a normal retained widget, so the application owns the event loop and
/// the scene data.
pub struct CubeXView {
    renderer: Renderer,
    scene: Arc<Scene>,
    camera: Camera,
    orbit: Orbit,
    image: Arc<RasterImage>,
    fit: ImageFit,
    background: Option<Color>,
    label: Option<String>,
    auto_rotate: Option<f32>,
    gpu: bool,
    size: Size,
    dragging: Option<PointerId>,
    dragged: bool,
    drag_origin: Point,
    orbit_origin: Orbit,
    hovered_id: Option<InstanceId>,
    hovered: Signal<Option<InstanceId>>,
    clicked: Signal<InstanceId>,
}

impl CubeXView {
    /// Creates a view of `scene` from `camera`.
    ///
    /// The default render resolution is 640 by 360 pixels.
    ///
    /// # Panics
    ///
    /// Panics only when the default frame cannot be allocated, which cannot
    /// happen with the constant default dimensions.
    #[must_use]
    pub fn new(scene: Scene, camera: Camera) -> Self {
        let mut renderer = Renderer::new(DEFAULT_RENDER_WIDTH, DEFAULT_RENDER_HEIGHT)
            .expect("the default CubeX frame size is valid");
        renderer.render(&scene, &camera);
        let image = Arc::new(frame_image(renderer.frame()));
        Self {
            renderer,
            scene: Arc::new(scene),
            camera,
            orbit: Orbit::from_camera(&camera),
            image,
            fit: ImageFit::Contain,
            background: None,
            label: None,
            auto_rotate: None,
            gpu: false,
            size: Size::ZERO,
            dragging: None,
            dragged: false,
            drag_origin: Point::ZERO,
            orbit_origin: Orbit::from_camera(&camera),
            hovered_id: None,
            hovered: Signal::new(),
            clicked: Signal::new(),
        }
    }

    /// Returns this view with a different offscreen resolution.
    ///
    /// # Panics
    ///
    /// Panics when either dimension is zero or when the frame cannot be
    /// allocated.
    #[must_use]
    pub fn with_resolution(mut self, width: u32, height: u32) -> Self {
        assert!(
            width > 0 && height > 0,
            "CubeX view resolution must be non-zero"
        );
        self.renderer
            .resize(width, height)
            .expect("the requested CubeX resolution is allocatable");
        self.refresh_cpu();
        self
    }

    /// Returns this view with CPU supersampling.
    ///
    /// A factor of `2` rasterizes the cached frame at twice the resolution on
    /// each axis and downsamples in linear light, antialiasing silhouette
    /// edges at four times the render cost. Only CPU mode uses it: GPU mode
    /// records the scene for the backend, which applies its own MSAA.
    ///
    /// # Panics
    ///
    /// Panics when `factor` is zero.
    #[must_use]
    pub fn with_supersampling(mut self, factor: u32) -> Self {
        self.renderer.set_supersampling(factor);
        self.refresh_cpu();
        self
    }

    /// Returns the CPU supersampling factor.
    #[must_use]
    pub const fn supersampling(&self) -> u32 {
        self.renderer.supersampling()
    }

    /// Changes the CPU supersampling factor and re-renders the cached frame.
    ///
    /// # Panics
    ///
    /// Panics when `factor` is zero.
    pub fn set_supersampling(&mut self, factor: u32) {
        self.renderer.set_supersampling(factor);
        self.refresh_cpu();
    }

    /// Returns this view with a different image fit.
    #[must_use]
    pub const fn with_fit(mut self, fit: ImageFit) -> Self {
        self.fit = fit;
        self
    }

    /// Returns this view with a background painted behind the frame.
    #[must_use]
    pub const fn with_background(mut self, color: Color) -> Self {
        self.background = Some(color);
        self
    }

    /// Returns this view with an accessible name.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns this view with automatic rotation at `radians_per_second`.
    ///
    /// A non-finite speed is ignored. Automatic rotation pauses while the user
    /// drags the camera.
    #[must_use]
    pub fn with_auto_rotate(mut self, radians_per_second: f32) -> Self {
        if radians_per_second.is_finite() {
            self.auto_rotate = Some(radians_per_second);
        }
        self
    }

    /// Returns this view in GPU or CPU rendering mode.
    ///
    /// In GPU mode the widget records a [`drawen_render::DisplayCommand::DrawScene`]
    /// and the backend rasterizes it with a depth-tested 3D pipeline. The
    /// software backend still renders the same scene on the CPU, so the display
    /// list stays backend neutral. CPU mode keeps the cached [`RasterImage`] and
    /// draws it as an ordinary image.
    ///
    /// GPU mode is opt-in so the default widget behavior and cached
    /// [`Self::image`] remain unchanged.
    #[must_use]
    pub const fn with_gpu(mut self, enabled: bool) -> Self {
        self.gpu = enabled;
        self
    }

    /// Returns whether this view records scenes for a GPU backend.
    #[must_use]
    pub const fn is_gpu(&self) -> bool {
        self.gpu
    }

    /// Returns the scene.
    #[must_use]
    pub fn scene(&self) -> &Scene {
        self.scene.as_ref()
    }

    /// Returns the camera.
    #[must_use]
    pub const fn camera(&self) -> &Camera {
        &self.camera
    }

    /// Returns the cached frame.
    #[must_use]
    pub fn image(&self) -> &RasterImage {
        &self.image
    }

    /// Returns the offscreen frame resolution.
    #[must_use]
    pub const fn resolution(&self) -> (u32, u32) {
        self.renderer.size()
    }

    /// Returns the automatic rotation speed, if enabled.
    #[must_use]
    pub const fn auto_rotate(&self) -> Option<f32> {
        self.auto_rotate
    }

    /// Returns a user-only signal emitted when the hovered [`InstanceId`]
    /// changes as the pointer moves across the scene.
    #[must_use]
    pub fn hovered(&self) -> Signal<Option<InstanceId>> {
        self.hovered.clone()
    }

    /// Returns a user-only signal emitted when the user clicks an instance
    /// with a stable [`InstanceId`] without dragging.
    #[must_use]
    pub fn clicked(&self) -> Signal<InstanceId> {
        self.clicked.clone()
    }

    /// Returns the currently hovered [`InstanceId`], if any.
    #[must_use]
    pub const fn hovered_id(&self) -> Option<InstanceId> {
        self.hovered_id
    }

    /// Picks the closest instance under widget-local `position`.
    #[must_use]
    pub fn pick(&self, position: Point) -> Option<RayHit> {
        let (uv, aspect) = self.viewport_uv(position)?;
        self.scene.pick(&self.camera, uv, aspect)
    }

    fn viewport_uv(&self, position: Point) -> Option<(Vec2, f32)> {
        let width = self.size.width();
        let height = self.size.height();
        if width <= 0.0 || height <= 0.0 {
            return None;
        }
        let bounds = Rect::new(Point::ZERO, self.size);
        if self.gpu {
            if !bounds.contains(position) {
                return None;
            }
            return Some((
                Vec2::new(position.x / width, position.y / height),
                width / height,
            ));
        }
        if self.image.width() == 0 || self.image.height() == 0 {
            return None;
        }
        let destination = fitted_rect(
            bounds,
            image_size(&self.image),
            self.fit,
            Alignment::Center,
            Alignment::Center,
        );
        let dest_w = destination.size.width();
        let dest_h = destination.size.height();
        if dest_w <= 0.0 || dest_h <= 0.0 || !destination.contains(position) {
            return None;
        }
        #[allow(clippy::cast_precision_loss)]
        let aspect = self.image.width() as f32 / self.image.height() as f32;
        Some((
            Vec2::new(
                (position.x - destination.origin.x) / dest_w,
                (position.y - destination.origin.y) / dest_h,
            ),
            aspect,
        ))
    }

    fn update_hover(&mut self, next: Option<InstanceId>) {
        if self.hovered_id != next {
            self.hovered_id = next;
            self.hovered.emit(&next);
        }
    }

    /// Replaces the scene and re-renders the cached frame.
    pub fn set_scene(&mut self, scene: Scene) {
        self.scene = Arc::new(scene);
        self.refresh();
    }

    /// Replaces the camera and re-renders the cached frame.
    ///
    /// The orbit state is resynchronized from the new camera.
    pub fn set_camera(&mut self, camera: Camera) {
        self.camera = camera;
        self.orbit = Orbit::from_camera(&camera);
        self.refresh();
    }

    /// Mutates the scene and camera, then re-renders the cached frame.
    ///
    /// This is the canonical way to change a view after it has been added to a
    /// runtime, because the widget owns both values and the cache must be
    /// rebuilt in the same step.
    pub fn update(&mut self, edit: impl FnOnce(&mut Scene, &mut Camera)) {
        let scene = Arc::make_mut(&mut self.scene);
        edit(scene, &mut self.camera);
        self.orbit = Orbit::from_camera(&self.camera);
        self.refresh();
    }

    /// Changes the offscreen resolution and re-renders the cached frame.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError`] when a dimension is zero or the frame cannot be
    /// allocated. The previous frame and resolution are kept on failure.
    pub fn set_resolution(&mut self, width: u32, height: u32) -> Result<(), RenderError> {
        self.renderer.resize(width, height)?;
        self.refresh_cpu();
        Ok(())
    }

    /// Re-renders the cached frame from the current scene and camera.
    ///
    /// [`Self::update`], [`Self::set_scene`], [`Self::set_camera`], and
    /// [`Self::set_resolution`] call this automatically. In GPU mode this is a
    /// no-op: the backend rasterizes the scene when it paints the display list,
    /// and [`Self::image`] keeps the last CPU frame.
    pub fn refresh(&mut self) {
        // GPU mode records the scene at paint time; rasterizing here would
        // duplicate the backend's work on the UI thread.
        if self.gpu {
            return;
        }
        self.refresh_cpu();
    }

    /// Re-renders the CPU frame even in GPU mode.
    ///
    /// Resolution changes are rare and the cached frame must stay coherent, so
    /// they pay one CPU render regardless of the active backend.
    fn refresh_cpu(&mut self) {
        self.renderer.render(&self.scene, &self.camera);
        self.image = Arc::new(frame_image(self.renderer.frame()));
    }

    fn apply_orbit(&mut self) {
        let horizontal = self.orbit.pitch.cos();
        let offset = cubex::Vec3::new(
            horizontal * self.orbit.yaw.sin(),
            self.orbit.pitch.sin(),
            horizontal * self.orbit.yaw.cos(),
        ) * self.orbit.distance;
        self.camera = self.camera.with_position(self.orbit.target + offset);
        self.refresh();
    }

    fn zoom(&mut self, delta: f32) {
        if delta.abs() <= f32::EPSILON {
            return;
        }
        let factor = (-delta * ZOOM_SENSITIVITY).exp();
        if let Some(vertical_size) = self.camera.orthographic_size() {
            let next = (vertical_size * factor).clamp(MINIMUM_DISTANCE, MAXIMUM_DISTANCE);
            self.camera = self.camera.with_orthographic(next);
            self.refresh();
            return;
        }
        self.orbit.distance =
            (self.orbit.distance * factor).clamp(MINIMUM_DISTANCE, MAXIMUM_DISTANCE);
        self.apply_orbit();
    }
}

impl Widget for CubeXView {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("cubex-view")
    }

    fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
        let maximum = constraints.max();
        let width = if maximum.width().is_finite() {
            maximum.width()
        } else {
            DEFAULT_LOGICAL_WIDTH
        };
        let height = if maximum.height().is_finite() {
            maximum.height()
        } else {
            DEFAULT_LOGICAL_HEIGHT
        };
        let size = constraints
            .constrain(Size::new(width, height).expect("CubeX view sizes are non-negative"));
        self.size = size;
        LayoutResult::new(size)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.paint_styled(context, environment, bounds, &DssStyle::default());
    }

    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        let background = self
            .background
            .or(style.background)
            .unwrap_or_else(|| environment.theme().control_background());
        context.fill_rect(bounds, background);
        if bounds.is_empty() {
            return;
        }
        if self.gpu {
            // The backend renders the scene at the destination's own size, so
            // the camera aspect always matches the widget instead of a fixed
            // cached image aspect.
            context.draw_scene(Arc::clone(&self.scene), self.camera, bounds);
            return;
        }
        if self.image.width() == 0 || self.image.height() == 0 {
            return;
        }
        let destination = fitted_rect(
            bounds,
            image_size(&self.image),
            self.fit,
            Alignment::Center,
            Alignment::Center,
        );
        if contains(bounds, destination) {
            context.draw_image(self.image.clone(), destination);
        } else {
            context.with_clip(bounds, |context| {
                context.draw_image(self.image.clone(), destination);
            });
        }
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                self.dragging = Some(pointer.pointer_id);
                self.dragged = false;
                self.drag_origin = pointer.position;
                self.orbit_origin = self.orbit;
                context.capture_pointer(pointer.pointer_id);
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerMove(pointer) if self.dragging == Some(pointer.pointer_id) => {
                let delta_x = pointer.position.x - self.drag_origin.x;
                let delta_y = pointer.position.y - self.drag_origin.y;
                if delta_x * delta_x + delta_y * delta_y > CLICK_DRAG_THRESHOLD_SQ {
                    self.dragged = true;
                }
                self.orbit.yaw = self.orbit_origin.yaw - delta_x * ORBIT_RADIANS_PER_PIXEL;
                self.orbit.pitch = (self.orbit_origin.pitch + delta_y * ORBIT_RADIANS_PER_PIXEL)
                    .clamp(-MAXIMUM_PITCH, MAXIMUM_PITCH);
                self.apply_orbit();
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerMove(pointer) => {
                let hit_id = self.pick(pointer.position).and_then(|hit| hit.instance_id);
                self.update_hover(hit_id);
                EventStatus::Handled
            }
            InputEvent::PointerLeave(_) => {
                self.update_hover(None);
                EventStatus::Handled
            }
            InputEvent::PointerUp(pointer) if self.dragging == Some(pointer.pointer_id) => {
                self.dragging = None;
                let was_click = !self.dragged;
                self.dragged = false;
                context.release_pointer(pointer.pointer_id);
                if was_click
                    && let Some(id) = self.pick(pointer.position).and_then(|hit| hit.instance_id)
                {
                    self.clicked.emit(&id);
                }
                EventStatus::Handled
            }
            InputEvent::PointerCancel(pointer) if self.dragging == Some(pointer.pointer_id) => {
                self.dragging = None;
                self.dragged = false;
                EventStatus::Handled
            }
            InputEvent::Wheel(wheel) => {
                let delta = match wheel.delta {
                    WheelDelta::Pixels(delta) => delta.y,
                    WheelDelta::Lines(delta) => delta.y * WHEEL_LINE_PIXELS,
                };
                if delta.abs() <= f32::EPSILON {
                    return EventStatus::Ignored;
                }
                self.zoom(delta);
                context.request_redraw();
                // Consumed the wheel for zoom; do not also scroll an ancestor.
                context.stop_propagation();
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn advance_animation(&mut self, delta: Duration, settle: bool) -> bool {
        let Some(speed) = self.auto_rotate else {
            return false;
        };
        if settle || self.dragging.is_some() || speed.abs() <= f32::EPSILON {
            return false;
        }
        self.orbit.yaw += speed * delta.as_secs_f32();
        self.apply_orbit();
        true
    }

    fn is_animating(&self) -> bool {
        self.dragging.is_none()
            && self
                .auto_rotate
                .is_some_and(|speed| speed.abs() > f32::EPSILON)
    }

    fn local_animation_damage(&self) -> bool {
        // The rasterized scene never leaves the widget bounds.
        true
    }

    fn accessibility(&self) -> Accessibility {
        Accessibility::new(AccessibilityRole::Image)
            .with_label(self.label.clone().unwrap_or_else(|| "3D scene".to_owned()))
    }
}

fn frame_image(frame: &cubex::Frame) -> RasterImage {
    RasterImage::new(frame.width(), frame.height(), frame.pixels().to_vec())
        .expect("a CubeX frame always contains four bytes per pixel")
}

fn contains(outer: Rect, inner: Rect) -> bool {
    inner.origin.x >= outer.origin.x
        && inner.origin.y >= outer.origin.y
        && inner.origin.x + inner.size.width() <= outer.origin.x + outer.size.width()
        && inner.origin.y + inner.size.height() <= outer.origin.y + outer.size.height()
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Orbit {
    target: cubex::Vec3,
    distance: f32,
    yaw: f32,
    pitch: f32,
}

impl Orbit {
    fn from_camera(camera: &Camera) -> Self {
        let target = camera.target();
        let offset = camera.position() - target;
        let distance = offset.length();
        if !distance.is_finite() || distance <= f32::EPSILON {
            return Self {
                target,
                distance: 1.0,
                yaw: 0.0,
                pitch: 0.0,
            };
        }
        Self {
            target,
            distance,
            yaw: offset.x.atan2(offset.z),
            pitch: (offset.y / distance).clamp(-1.0, 1.0).asin(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::CubeXView;
    use cubex::{Camera, Material, Scene, Transform, Vec3, primitives};
    use drawen_core::{Constraints, Size};
    use drawen_render::{DisplayCommand, DisplayList, PaintContext};
    use drawen_ui::{UiRuntime, Widget};
    use std::time::Duration;

    fn scene() -> Scene {
        let mut scene = Scene::new();
        scene.add(
            primitives::cube(1.0),
            Transform::IDENTITY,
            Material::new(cubex::Color::from_srgb8(220, 120, 40, 255)),
        );
        scene
    }

    fn camera() -> Camera {
        Camera::new(Vec3::new(0.0, 0.0, 4.0), Vec3::ZERO)
    }

    #[test]
    fn new_renders_the_default_resolution() {
        let view = CubeXView::new(scene(), camera());
        assert_eq!(view.resolution(), (640, 360));
        assert_eq!(view.image().width(), 640);
        assert_eq!(view.image().height(), 360);
        assert!(view.image().pixels().iter().any(|&channel| channel != 0));
    }

    #[test]
    fn resolution_builder_resizes_the_cached_frame() {
        let view = CubeXView::new(scene(), camera()).with_resolution(160, 90);
        assert_eq!(view.resolution(), (160, 90));
        assert_eq!(view.image().width(), 160);
        assert_eq!(view.image().height(), 90);
    }

    #[test]
    fn supersampling_keeps_the_logical_resolution() {
        // A rotated cube has diagonal silhouette edges, so supersampling
        // resolves partial coverage an axis-aligned edge can miss.
        let mut rotated = Scene::new();
        rotated.add(
            primitives::cube(1.0),
            Transform::from_rotation(cubex::Quat::from_axis_angle(Vec3::Y, 0.3)),
            Material::new(cubex::Color::from_srgb8(220, 120, 40, 255)),
        );
        let view = CubeXView::new(rotated.clone(), camera())
            .with_resolution(64, 64)
            .with_supersampling(2);
        assert_eq!(view.resolution(), (64, 64));
        assert_eq!(view.supersampling(), 2);
        assert_eq!(view.image().width(), 64);
        assert_eq!(view.image().height(), 64);
        let plain = CubeXView::new(rotated, camera()).with_resolution(64, 64);
        assert_ne!(view.image().pixels(), plain.image().pixels());
    }

    #[test]
    fn layout_fills_the_available_viewport() {
        let view = CubeXView::new(scene(), camera());
        let mut runtime = UiRuntime::new(view);
        let expected = Size::new(100.0, 80.0).expect("valid size");
        let result = runtime
            .layout(Constraints::tight(expected).expect("valid constraints"))
            .expect("CubeX view layout succeeds");
        assert_eq!(result.size(), expected);
    }

    #[test]
    fn paint_records_one_image_draw() {
        let view = CubeXView::new(scene(), camera());
        let mut runtime = UiRuntime::new(view);
        let mut list = DisplayList::new();
        runtime
            .layout(
                Constraints::tight(Size::new(320.0, 180.0).expect("valid size"))
                    .expect("valid constraints"),
            )
            .expect("CubeX view layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("CubeX view paint succeeds");
        assert!(
            list.commands()
                .iter()
                .any(|command| { matches!(command, DisplayCommand::DrawImage { .. }) })
        );
    }

    #[test]
    fn gpu_mode_records_a_scene_draw() {
        let view = CubeXView::new(scene(), camera()).with_gpu(true);
        assert!(view.is_gpu());
        let mut runtime = UiRuntime::new(view);
        let mut list = DisplayList::new();
        runtime
            .layout(
                Constraints::tight(Size::new(320.0, 180.0).expect("valid size"))
                    .expect("valid constraints"),
            )
            .expect("CubeX view layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("CubeX view paint succeeds");
        assert!(
            list.commands()
                .iter()
                .any(|command| matches!(command, DisplayCommand::DrawScene { .. }))
        );
        assert!(
            !list
                .commands()
                .iter()
                .any(|command| matches!(command, DisplayCommand::DrawImage { .. }))
        );
    }

    #[test]
    fn gpu_mode_keeps_the_cached_frame_sized_after_resolution_change() {
        let view = CubeXView::new(scene(), camera())
            .with_gpu(true)
            .with_resolution(160, 90);
        assert_eq!(view.resolution(), (160, 90));
        assert_eq!(view.image().width(), 160);
        assert_eq!(view.image().height(), 90);
    }

    #[test]
    fn auto_rotation_advances_the_camera_and_invalidates_paint() {
        let mut view = CubeXView::new(scene(), camera()).with_auto_rotate(1.0);
        let before = *view.camera();
        assert!(view.advance_animation(Duration::from_millis(250), false));
        assert_ne!(*view.camera(), before);
        assert!(!view.advance_animation(Duration::from_millis(250), true));
    }

    #[test]
    fn update_replaces_scene_and_camera_together() {
        let mut view = CubeXView::new(scene(), camera());
        view.update(|scene, camera| {
            scene.clear_instances();
            *camera = Camera::new(Vec3::new(0.0, 1.0, 3.0), Vec3::ZERO);
        });
        assert!(view.scene().is_empty());
        assert_eq!(view.camera().position(), Vec3::new(0.0, 1.0, 3.0));
        let (width, height) = view.resolution();
        assert_eq!(
            view.image().pixels().len(),
            width as usize * height as usize * 4
        );
    }

    #[test]
    fn set_resolution_rejects_zero_dimensions() {
        let mut view = CubeXView::new(scene(), camera());
        assert!(view.set_resolution(0, 10).is_err());
        assert_eq!(view.resolution(), (640, 360));
    }

    #[test]
    fn hover_and_click_signals_report_stable_instance_ids() {
        use cubex::{Instance, InstanceId};
        use drawen_core::{
            InputEvent, Modifiers, Point, PointerButton, PointerButtons, PointerEvent, PointerId,
        };
        use std::cell::RefCell;
        use std::rc::Rc;

        let pointer_event = |position: Point, button: Option<PointerButton>| PointerEvent {
            pointer_id: PointerId(1),
            position,
            button,
            buttons: if button.is_some() {
                PointerButtons::PRIMARY
            } else {
                PointerButtons::NONE
            },
            modifiers: Modifiers::NONE,
            ..Default::default()
        };

        let id = InstanceId::new(7);
        let mut scene = Scene::new();
        scene.add_instance(
            Instance::new(
                primitives::cube(1.0),
                Material::new(cubex::Color::from_srgb8(220, 120, 40, 255)),
            )
            .with_id(id),
        );
        let view = CubeXView::new(scene, camera()).with_resolution(320, 180);
        let hovered_log = Rc::new(RefCell::new(Vec::new()));
        let clicked_log = Rc::new(RefCell::new(Vec::new()));
        let h_log = Rc::clone(&hovered_log);
        let c_log = Rc::clone(&clicked_log);
        let _h_sub = view
            .hovered()
            .subscribe(move |&v| h_log.borrow_mut().push(v));
        let _c_sub = view
            .clicked()
            .subscribe(move |&v| c_log.borrow_mut().push(v));

        let mut runtime = UiRuntime::new(view);
        runtime
            .layout(
                Constraints::tight(Size::new(320.0, 180.0).expect("valid size"))
                    .expect("valid constraints"),
            )
            .expect("layout succeeds");

        let center = Point::new(160.0, 90.0);
        let corner = Point::new(5.0, 5.0);

        runtime.dispatch_event(&InputEvent::PointerMove(pointer_event(center, None)));
        runtime.dispatch_event(&InputEvent::PointerMove(pointer_event(corner, None)));
        assert_eq!(*hovered_log.borrow(), vec![Some(id), None]);

        // Click without dragging emits `clicked`.
        runtime.dispatch_event(&InputEvent::PointerDown(pointer_event(
            center,
            Some(PointerButton::Primary),
        )));
        runtime.dispatch_event(&InputEvent::PointerUp(pointer_event(
            center,
            Some(PointerButton::Primary),
        )));
        assert_eq!(*clicked_log.borrow(), vec![id]);

        // Orbit drag does not emit `clicked`.
        runtime.dispatch_event(&InputEvent::PointerDown(pointer_event(
            center,
            Some(PointerButton::Primary),
        )));
        runtime.dispatch_event(&InputEvent::PointerMove(pointer_event(
            Point::new(200.0, 90.0),
            Some(PointerButton::Primary),
        )));
        runtime.dispatch_event(&InputEvent::PointerUp(pointer_event(
            Point::new(200.0, 90.0),
            Some(PointerButton::Primary),
        )));
        assert_eq!(*clicked_log.borrow(), vec![id]);
    }
}
