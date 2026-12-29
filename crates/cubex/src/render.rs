//! A deterministic CPU rasterizer that writes sRGBA frames.
//!
//! The renderer is intentionally small: it transforms indexed triangles into
//! view space, clips them against the near and far planes, culls back faces,
//! rasterizes with a depth buffer, and shades each pixel with ambient light
//! plus directional, point, and spot lights. Materials on the default Lambert
//! path keep the cheap diffuse loop; metallic, rough, or emissive materials
//! switch to a Cook-Torrance specular path. There is no GPU, no window, and no
//! hidden state beyond the color and depth buffers, so the same scene always
//! produces the same frame on the same platform.

use core::fmt;

use crate::camera::{Camera, Frustum};
use crate::math::{Mat4, Vec2, Vec3};
use crate::scene::{
    Color, Fog, MAX_SHADOW_CASCADES, Material, SHADOW_DEPTH_BIAS, SHADOW_MAP_SIZE, Scene,
    ShadingMode, ShadowCascade,
};

const INFINITY: f32 = f32::INFINITY;
const EPSILON: f32 = 1.0e-6;
/// Roughness floor shared with the GPU shader so highlights stay stable.
const MIN_ROUGHNESS: f32 = 0.05;
/// Dielectric base reflectance at normal incidence.
const DIELECTRIC_F0: f32 = 0.04;

/// Why a renderer could not be created or resized.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RenderError {
    /// A width or height of zero cannot be rendered.
    ZeroDimension,
    /// The dimensions overflow the addressable pixel or byte count.
    TooLarge,
}

impl fmt::Display for RenderError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroDimension => formatter.write_str("render dimensions must be non-zero"),
            Self::TooLarge => formatter.write_str("render dimensions are too large"),
        }
    }
}

impl std::error::Error for RenderError {}

/// An owned, unpremultiplied 8-bit sRGBA frame in row-major order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Frame {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl Frame {
    fn allocate(width: u32, height: u32) -> Result<Self, RenderError> {
        if width == 0 || height == 0 {
            return Err(RenderError::ZeroDimension);
        }
        let pixel_count = usize::try_from(u64::from(width) * u64::from(height))
            .map_err(|_| RenderError::TooLarge)?;
        let byte_count = pixel_count.checked_mul(4).ok_or(RenderError::TooLarge)?;
        Ok(Self {
            width,
            height,
            pixels: vec![0; byte_count],
        })
    }

    fn pixel_count(&self) -> usize {
        self.pixels.len() / 4
    }

    /// Returns the frame width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Returns the frame height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Returns the sRGBA pixels in row-major order.
    #[must_use]
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Returns one pixel, or `None` when the coordinates are outside the frame.
    #[must_use]
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let width = usize::try_from(self.width).ok()?;
        let index = usize::try_from(y).ok()? * width + usize::try_from(x).ok()?;
        let start = index.checked_mul(4)?;
        let pixel = self.pixels.get(start..start + 4)?;
        Some([pixel[0], pixel[1], pixel[2], pixel[3]])
    }
}

/// Per-frame counters recorded by [`Renderer::render`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RenderStats {
    /// Total mesh instances present in the scene.
    pub instances_total: usize,
    /// Instances skipped by view-frustum culling.
    pub instances_culled: usize,
    /// Visible instances rasterized (opaque + transparent).
    pub instances_drawn: usize,
    /// Camera-facing billboards rasterized.
    pub billboards_drawn: usize,
    /// Triangles submitted to the rasterizer (before near/far clipping).
    pub triangles_drawn: u64,
}

/// A software renderer with reusable color and depth buffers.
///
/// Construct one renderer and reuse it across frames. [`Renderer::render`]
/// clears the buffers, so the renderer keeps no scene history.
#[derive(Clone, Debug)]
pub struct Renderer {
    frame: Frame,
    depth: Vec<f32>,
    // Lights prepared in view space once per frame instead of once per pixel.
    // Reusing the vectors keeps the allocation flat across frames.
    lights: Vec<ShadingLight>,
    point_lights: Vec<PreparedPointLight>,
    spot_lights: Vec<PreparedSpotLight>,
    // Allocated on the first shadowed frame and reused afterwards; scenes
    // without shadows never pay for it.
    shadow_depth: Vec<f32>,
    supersampling: u32,
    // Render-sized color buffer used only while supersampling; the frame keeps
    // the logical size and receives the linear-light downsample.
    sample_color: Vec<u8>,
    // Worker thread count for parallel scanline-band rasterization (1 = single-
    // threaded direct path).
    threads: usize,
    // Reusable list of projected screen-space triangles for multi-threaded
    // binned rasterization.
    prepared_triangles: Vec<PreparedTriangle>,
    last_stats: RenderStats,
}

impl Renderer {
    /// Creates a renderer with a `width` by `height` frame.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError::ZeroDimension`] for a zero dimension and
    /// [`RenderError::TooLarge`] when the buffer size is not addressable.
    pub fn new(width: u32, height: u32) -> Result<Self, RenderError> {
        let frame = Frame::allocate(width, height)?;
        let depth = vec![INFINITY; frame.pixel_count()];
        Ok(Self {
            frame,
            depth,
            lights: Vec::new(),
            point_lights: Vec::new(),
            spot_lights: Vec::new(),
            shadow_depth: Vec::new(),
            supersampling: 1,
            sample_color: Vec::new(),
            threads: 1,
            prepared_triangles: Vec::new(),
            last_stats: RenderStats::default(),
        })
    }

    /// Returns the statistics recorded during the most recent
    /// [`Renderer::render`] call.
    #[must_use]
    pub const fn last_stats(&self) -> RenderStats {
        self.last_stats
    }

    /// Returns this renderer configured to use `threads` worker threads for
    /// CPU rasterization, shadow cascades, skybox/gradient clearing, and
    /// supersample downsampling.
    ///
    /// Pass `0` to use `std::thread::available_parallelism()` (falling back to
    /// `1`). `1` keeps the single-threaded path. Multi-threaded rendering uses
    /// disjoint scanline bands with deterministic triangle order, producing
    /// bit-identical frames to single-threaded rendering.
    #[must_use]
    pub fn with_threads(mut self, threads: usize) -> Self {
        self.set_threads(threads);
        self
    }

    /// Sets the worker thread count (`0` = auto-detect available parallelism,
    /// `1` = single-threaded).
    pub fn set_threads(&mut self, threads: usize) {
        self.threads = if threads == 0 {
            std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get)
        } else {
            threads
        };
    }

    /// Returns the active worker thread count (at least `1`).
    #[must_use]
    pub const fn threads(&self) -> usize {
        self.threads
    }

    /// Returns this renderer with a supersampling factor.
    ///
    /// A factor of `2` rasterizes at twice the resolution on each axis and
    /// downsamples in linear light, antialiasing silhouette edges at four
    /// times the pixel cost. The default `1` keeps the direct path.
    ///
    /// # Panics
    ///
    /// Panics when `factor` is zero or the supersampled dimensions overflow.
    #[must_use]
    pub fn with_supersampling(mut self, factor: u32) -> Self {
        self.set_supersampling(factor);
        self
    }

    /// Sets the supersampling factor and resizes the internal buffers.
    ///
    /// The logical frame size is unchanged. The previous frame is kept until
    /// the next [`Renderer::render`].
    ///
    /// # Panics
    ///
    /// Panics when `factor` is zero or the supersampled dimensions overflow.
    pub fn set_supersampling(&mut self, factor: u32) {
        assert!(factor >= 1, "supersampling factor must be at least 1");
        self.supersampling = factor;
        let (width, height) = self.render_dimensions();
        let pixels = width as usize * height as usize;
        self.depth.clear();
        self.depth.resize(pixels, INFINITY);
        self.sample_color.clear();
    }

    /// Returns the supersampling factor.
    #[must_use]
    pub const fn supersampling(&self) -> u32 {
        self.supersampling
    }

    fn render_dimensions(&self) -> (u32, u32) {
        (
            self.frame
                .width
                .checked_mul(self.supersampling)
                .expect("supersampled width fits in u32"),
            self.frame
                .height
                .checked_mul(self.supersampling)
                .expect("supersampled height fits in u32"),
        )
    }

    /// Resizes the color and depth buffers.
    ///
    /// The previous frame is discarded. When allocation fails the renderer
    /// keeps its current size.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Renderer::new`].
    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), RenderError> {
        let frame = Frame::allocate(width, height)?;
        self.frame = frame;
        let (render_width, render_height) = self.render_dimensions();
        self.depth.clear();
        self.depth
            .resize(render_width as usize * render_height as usize, INFINITY);
        self.sample_color.clear();
        Ok(())
    }

    /// Returns the current frame size.
    #[must_use]
    pub const fn size(&self) -> (u32, u32) {
        (self.frame.width, self.frame.height)
    }

    /// Renders `scene` from `camera`.
    ///
    /// The camera's vertical field of view maps to the frame height and the
    /// projection uses the frame aspect ratio.
    #[allow(
        clippy::too_many_lines,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    pub fn render(&mut self, scene: &Scene, camera: &Camera) {
        let (width, height) = self.render_dimensions();
        #[allow(clippy::cast_precision_loss)]
        let width_f = width as f32;
        #[allow(clippy::cast_precision_loss)]
        let height_f = height as f32;
        let supersampling = self.supersampling;
        if supersampling > 1 {
            self.sample_color
                .resize(width as usize * height as usize * 4, 0);
        }
        let pixels: &mut Vec<u8> = if supersampling > 1 {
            &mut self.sample_color
        } else {
            &mut self.frame.pixels
        };

        let aspect = width_f / height_f;
        let threads = self.threads.max(1);
        let parallel = threads > 1 && height >= 16;

        if let Some(skybox) = scene.skybox() {
            if parallel {
                let row_bytes = width as usize * 4;
                let band_rows = (height as usize).div_ceil(threads).max(1);
                std::thread::scope(|scope| {
                    for (band_idx, chunk) in pixels.chunks_mut(band_rows * row_bytes).enumerate() {
                        let y_start = band_idx * band_rows;
                        let rows = chunk.len() / row_bytes;
                        scope.spawn(move || {
                            for local_y in 0..rows {
                                let y = (y_start + local_y) as u32;
                                let v = (y as f32 + 0.5) / height_f;
                                let row_start = local_y * row_bytes;
                                for x in 0..width {
                                    let u = (x as f32 + 0.5) / width_f;
                                    let ray = camera.ray_from_viewport(Vec2::new(u, v), aspect);
                                    let encoded = skybox.sample_direction(ray.direction).to_srgb8();
                                    let dst = row_start + x as usize * 4;
                                    chunk[dst..dst + 4].copy_from_slice(&encoded);
                                }
                            }
                        });
                    }
                });
            } else {
                for y in 0..height {
                    let v = (y as f32 + 0.5) / height_f;
                    let row_start = y as usize * width as usize * 4;
                    for x in 0..width {
                        let u = (x as f32 + 0.5) / width_f;
                        let ray = camera.ray_from_viewport(Vec2::new(u, v), aspect);
                        let encoded = skybox.sample_direction(ray.direction).to_srgb8();
                        let dst = row_start + x as usize * 4;
                        pixels[dst..dst + 4].copy_from_slice(&encoded);
                    }
                }
            }
        } else if let Some((sky, horizon)) = scene.background_gradient() {
            // Match the GPU fullscreen gradient: t = (y + 0.5) / height, so
            // both backends interpolate between the same texel centers.
            for y in 0..height {
                let t = (y as f32 + 0.5) / height_f;
                let row = Color::linear_rgba(
                    sky.red + (horizon.red - sky.red) * t,
                    sky.green + (horizon.green - sky.green) * t,
                    sky.blue + (horizon.blue - sky.blue) * t,
                    sky.alpha + (horizon.alpha - sky.alpha) * t,
                )
                .to_srgb8();
                let start = y as usize * width as usize * 4;
                let end = start + width as usize * 4;
                for pixel in pixels[start..end].as_chunks_mut::<4>().0 {
                    pixel.copy_from_slice(&row);
                }
            }
        } else {
            let background = scene.background().to_srgb8();
            for pixel in pixels.as_chunks_mut::<4>().0 {
                pixel.copy_from_slice(&background);
            }
        }
        self.depth.fill(INFINITY);

        let view = camera.view_matrix();
        let projection = camera.projection_matrix(aspect);
        let frustum = if scene.frustum_culling() {
            Some(Frustum::from_view_projection(projection * view))
        } else {
            None
        };
        let orthographic = camera.is_orthographic();
        let ambient = scene.ambient();
        let fog = scene.fog();

        self.lights.clear();
        self.lights
            .extend(scene.lights().iter().map(|light| ShadingLight {
                direction: light.direction().normalize_or_zero(),
                color: Vec3::new(light.color().red, light.color().green, light.color().blue),
                intensity: light.intensity(),
            }));
        self.point_lights.clear();
        self.point_lights
            .extend(scene.point_lights().iter().map(|light| PreparedPointLight {
                position: view.transform_point(light.position()).truncate(),
                color: Vec3::new(light.color().red, light.color().green, light.color().blue),
                intensity: light.intensity(),
                range: light.range(),
            }));
        self.spot_lights.clear();
        self.spot_lights
            .extend(scene.spot_lights().iter().map(|light| PreparedSpotLight {
                position: view.transform_point(light.position()).truncate(),
                direction: view.transform_vector(light.direction()).normalize_or_zero(),
                color: Vec3::new(light.color().red, light.color().green, light.color().blue),
                intensity: light.intensity(),
                range: light.range(),
                cos_inner: light.inner_angle().cos(),
                cos_outer: light.outer_angle().cos(),
            }));

        // One depth-only pass per shadow cascade from the key directional light.
        let cascades = scene.shadow_cascades(*camera, aspect);
        let cascade_pixels = SHADOW_MAP_SIZE as usize * SHADOW_MAP_SIZE as usize;
        let shadow_maps = if cascades.is_empty() {
            None
        } else {
            let total_pixels = cascade_pixels * cascades.len();
            if self.shadow_depth.len() != total_pixels {
                self.shadow_depth.resize(total_pixels, 1.0);
            }
            self.shadow_depth.fill(1.0);
            if parallel && cascades.len() > 1 {
                std::thread::scope(|scope| {
                    for (cascade, slice) in cascades
                        .iter()
                        .zip(self.shadow_depth.chunks_mut(cascade_pixels))
                    {
                        scope.spawn(move || {
                            render_shadow_cascade(scene, cascade.view_projection, slice);
                        });
                    }
                });
            } else {
                for (cascade_idx, cascade) in cascades.iter().enumerate() {
                    let slice_start = cascade_idx * cascade_pixels;
                    let slice = &mut self.shadow_depth[slice_start..slice_start + cascade_pixels];
                    render_shadow_cascade(scene, cascade.view_projection, slice);
                }
            }
            Some((cascades.as_slice(), self.shadow_depth.as_slice()))
        };

        // Opaque and alpha-cutout instances render first, writing depth.
        // Transparent instances are collected and rendered back-to-front with
        // depth testing enabled and depth writes disabled.
        let mut transparent: Vec<(usize, f32)> = Vec::new();
        self.prepared_triangles.clear();
        let mut stats = RenderStats {
            instances_total: scene.instances().len(),
            billboards_drawn: scene.billboards().len(),
            ..RenderStats::default()
        };

        for (index, instance) in scene.instances().iter().enumerate() {
            if let Some(frustum) = frustum
                && !frustum
                    .intersects_transformed_bounds(instance.mesh().bounds(), instance.transform())
            {
                stats.instances_culled += 1;
                continue;
            }
            stats.instances_drawn += 1;
            stats.triangles_drawn += instance.mesh().triangle_count() as u64;
            if instance.material().is_transparent() {
                let center_world = instance
                    .transform()
                    .transform_point(instance.mesh().bounds().center());
                let view_z = view.transform_point(center_world).z;
                transparent.push((index, view_z));
                continue;
            }
            let model = instance.transform().matrix();
            let model_view = view * model;
            let normal_matrix = model.normal_matrix();
            let material = instance.material();
            let time = scene.time();
            let has_sway = material.sway_amplitude() > 0.0;
            let receive_shadows = instance.effective_receives_shadows();
            let instance_shadow_maps = if receive_shadows { shadow_maps } else { None };
            let mut shadow_matrices = [Mat4::IDENTITY; MAX_SHADOW_CASCADES];
            let cascade_count = if receive_shadows {
                cascades.len().min(MAX_SHADOW_CASCADES)
            } else {
                0
            };
            for (idx, cascade) in cascades.iter().take(cascade_count).enumerate() {
                shadow_matrices[idx] = if has_sway {
                    cascade.view_projection
                } else {
                    cascade.view_projection * model
                };
            }
            let shadow_of = |pos: Vec3| -> [Vec3; MAX_SHADOW_CASCADES] {
                let mut coords = [Vec3::ZERO; MAX_SHADOW_CASCADES];
                for (coord, matrix) in coords.iter_mut().zip(&shadow_matrices).take(cascade_count) {
                    *coord = matrix.transform_point(pos).truncate();
                }
                coords
            };

            for triangle in instance.mesh().triangles() {
                let layer = triangle[0].texture_layer;
                let build_view_vertex = |v: crate::mesh::Vertex| -> ViewVertex {
                    let (position, shadow) = if has_sway {
                        let world =
                            material.apply_sway(model.transform_point(v.position).truncate(), time);
                        (view.transform_point(world).truncate(), shadow_of(world))
                    } else {
                        (
                            model_view.transform_point(v.position).truncate(),
                            shadow_of(v.position),
                        )
                    };
                    ViewVertex {
                        position,
                        normal: normal_matrix.transform_vector(v.normal),
                        uv: material.effective_uv(v.uv, time),
                        color: v.color,
                        shadow,
                    }
                };
                let view_vertices = [
                    build_view_vertex(triangle[0]),
                    build_view_vertex(triangle[1]),
                    build_view_vertex(triangle[2]),
                ];

                let polygon = clip_triangle(&view_vertices, camera.near(), camera.far());
                for tri_index in 1..polygon.len.saturating_sub(1) {
                    if parallel {
                        if let Some(prepared) = prepare_triangle(
                            &projection,
                            orthographic,
                            polygon.vertices[0],
                            polygon.vertices[tri_index],
                            polygon.vertices[tri_index + 1],
                            index,
                            layer,
                            material,
                            width_f,
                            height_f,
                        ) {
                            self.prepared_triangles.push(prepared);
                        }
                    } else {
                        rasterize(
                            &projection,
                            orthographic,
                            polygon.vertices[0],
                            polygon.vertices[tri_index],
                            polygon.vertices[tri_index + 1],
                            layer,
                            width_f,
                            height_f,
                            material,
                            ambient,
                            fog,
                            &self.lights,
                            &self.point_lights,
                            &self.spot_lights,
                            instance_shadow_maps,
                            pixels,
                            &mut self.depth,
                        );
                    }
                }
            }
        }

        if parallel && !self.prepared_triangles.is_empty() {
            rasterize_prepared_parallel(
                &self.prepared_triangles,
                scene,
                width as usize,
                height as usize,
                threads,
                orthographic,
                ambient,
                fog,
                &self.lights,
                &self.point_lights,
                &self.spot_lights,
                shadow_maps,
                pixels,
                &mut self.depth,
            );
        }

        if !scene.lines().is_empty() {
            for segment in scene.lines() {
                let start_view = view.transform_point(segment.start).truncate();
                let end_view = view.transform_point(segment.end).truncate();
                if let Some((clipped_start, clipped_end)) =
                    clip_line(start_view, end_view, camera.near(), camera.far())
                {
                    rasterize_line(
                        &projection,
                        clipped_start,
                        clipped_end,
                        segment.color,
                        width_f,
                        height_f,
                        pixels,
                        &mut self.depth,
                    );
                }
            }
        }

        if !transparent.is_empty() {
            // Smaller view-space Z is farther from the camera (-Z forward).
            transparent.sort_by(|a, b| a.1.total_cmp(&b.1));
            self.prepared_triangles.clear();
            for (index, _) in transparent {
                let instance = &scene.instances()[index];
                let model = instance.transform().matrix();
                let model_view = view * model;
                let normal_matrix = model.normal_matrix();
                let material = instance.material();
                let time = scene.time();
                let has_sway = material.sway_amplitude() > 0.0;
                let receive_shadows = instance.effective_receives_shadows();
                let instance_shadow_maps = if receive_shadows { shadow_maps } else { None };
                let mut shadow_matrices = [Mat4::IDENTITY; MAX_SHADOW_CASCADES];
                let cascade_count = if receive_shadows {
                    cascades.len().min(MAX_SHADOW_CASCADES)
                } else {
                    0
                };
                for (idx, cascade) in cascades.iter().take(cascade_count).enumerate() {
                    shadow_matrices[idx] = if has_sway {
                        cascade.view_projection
                    } else {
                        cascade.view_projection * model
                    };
                }
                let shadow_of = |pos: Vec3| -> [Vec3; MAX_SHADOW_CASCADES] {
                    let mut coords = [Vec3::ZERO; MAX_SHADOW_CASCADES];
                    for (coord, matrix) in
                        coords.iter_mut().zip(&shadow_matrices).take(cascade_count)
                    {
                        *coord = matrix.transform_point(pos).truncate();
                    }
                    coords
                };

                for triangle in instance.mesh().triangles() {
                    let layer = triangle[0].texture_layer;
                    let build_view_vertex = |v: crate::mesh::Vertex| -> ViewVertex {
                        let (position, shadow) = if has_sway {
                            let world = material
                                .apply_sway(model.transform_point(v.position).truncate(), time);
                            (view.transform_point(world).truncate(), shadow_of(world))
                        } else {
                            (
                                model_view.transform_point(v.position).truncate(),
                                shadow_of(v.position),
                            )
                        };
                        ViewVertex {
                            position,
                            normal: normal_matrix.transform_vector(v.normal),
                            uv: material.effective_uv(v.uv, time),
                            color: v.color,
                            shadow,
                        }
                    };
                    let view_vertices = [
                        build_view_vertex(triangle[0]),
                        build_view_vertex(triangle[1]),
                        build_view_vertex(triangle[2]),
                    ];

                    let polygon = clip_triangle(&view_vertices, camera.near(), camera.far());
                    for tri_index in 1..polygon.len.saturating_sub(1) {
                        if parallel {
                            if let Some(prepared) = prepare_triangle(
                                &projection,
                                orthographic,
                                polygon.vertices[0],
                                polygon.vertices[tri_index],
                                polygon.vertices[tri_index + 1],
                                index,
                                layer,
                                material,
                                width_f,
                                height_f,
                            ) {
                                self.prepared_triangles.push(prepared);
                            }
                        } else {
                            rasterize(
                                &projection,
                                orthographic,
                                polygon.vertices[0],
                                polygon.vertices[tri_index],
                                polygon.vertices[tri_index + 1],
                                layer,
                                width_f,
                                height_f,
                                material,
                                ambient,
                                fog,
                                &self.lights,
                                &self.point_lights,
                                &self.spot_lights,
                                instance_shadow_maps,
                                pixels,
                                &mut self.depth,
                            );
                        }
                    }
                }
            }
            if parallel && !self.prepared_triangles.is_empty() {
                rasterize_prepared_parallel(
                    &self.prepared_triangles,
                    scene,
                    width as usize,
                    height as usize,
                    threads,
                    orthographic,
                    ambient,
                    fog,
                    &self.lights,
                    &self.point_lights,
                    &self.spot_lights,
                    shadow_maps,
                    pixels,
                    &mut self.depth,
                );
            }
        }

        if !scene.billboards().is_empty() {
            let mut transparent_billboards: Vec<(usize, f32)> = Vec::new();
            for (bb_index, billboard) in scene.billboards().iter().enumerate() {
                if billboard.is_transparent() {
                    let view_z = view.transform_point(billboard.position).z;
                    transparent_billboards.push((bb_index, view_z));
                    continue;
                }
                rasterize_billboard(
                    billboard,
                    camera,
                    &view,
                    &projection,
                    orthographic,
                    width_f,
                    height_f,
                    ambient,
                    fog,
                    &self.lights,
                    &self.point_lights,
                    &self.spot_lights,
                    pixels,
                    &mut self.depth,
                );
            }
            if !transparent_billboards.is_empty() {
                transparent_billboards.sort_by(|a, b| a.1.total_cmp(&b.1));
                for (bb_index, _) in transparent_billboards {
                    rasterize_billboard(
                        &scene.billboards()[bb_index],
                        camera,
                        &view,
                        &projection,
                        orthographic,
                        width_f,
                        height_f,
                        ambient,
                        fog,
                        &self.lights,
                        &self.point_lights,
                        &self.spot_lights,
                        pixels,
                        &mut self.depth,
                    );
                }
            }
        }

        if supersampling > 1 {
            downsample_linear(
                &self.sample_color,
                &mut self.frame.pixels,
                self.frame.width,
                self.frame.height,
                supersampling,
                threads,
            );
        }
        stats.triangles_drawn += (scene.billboards().len() * 2) as u64;
        self.last_stats = stats;
    }

    /// Returns the most recently rendered frame.
    #[must_use]
    pub const fn frame(&self) -> &Frame {
        &self.frame
    }

    /// Consumes the renderer and returns its frame.
    #[must_use]
    pub fn into_frame(self) -> Frame {
        self.frame
    }
}

#[derive(Clone, Copy)]
struct ViewVertex {
    position: Vec3,
    normal: Vec3,
    uv: Vec2,
    color: Color,
    shadow: [Vec3; MAX_SHADOW_CASCADES],
}

impl Default for ViewVertex {
    fn default() -> Self {
        Self {
            position: Vec3::ZERO,
            normal: Vec3::ZERO,
            uv: Vec2::ZERO,
            color: Color::WHITE,
            shadow: [Vec3::ZERO; MAX_SHADOW_CASCADES],
        }
    }
}

/// A directional light prepared once per frame for per-pixel shading.
#[derive(Clone, Copy, Debug)]
struct ShadingLight {
    direction: Vec3,
    color: Vec3,
    intensity: f32,
}

/// A point light prepared in view space once per frame.
#[derive(Clone, Copy, Debug)]
struct PreparedPointLight {
    position: Vec3,
    color: Vec3,
    intensity: f32,
    range: f32,
}

/// A spot light prepared in view space once per frame.
#[derive(Clone, Copy, Debug)]
struct PreparedSpotLight {
    position: Vec3,
    direction: Vec3,
    color: Vec3,
    intensity: f32,
    range: f32,
    cos_inner: f32,
    cos_outer: f32,
}

#[derive(Clone, Copy)]
struct Polygon {
    vertices: [ViewVertex; 8],
    len: usize,
}

impl Polygon {
    fn from_triangle(vertices: &[ViewVertex; 3]) -> Self {
        let mut polygon = Self {
            vertices: [ViewVertex::default(); 8],
            len: 0,
        };
        for &vertex in vertices {
            polygon.push(vertex);
        }
        polygon
    }

    fn push(&mut self, vertex: ViewVertex) {
        if let Some(slot) = self.vertices.get_mut(self.len) {
            *slot = vertex;
            self.len += 1;
        }
    }
}

fn clip_triangle(vertices: &[ViewVertex; 3], near: f32, far: f32) -> Polygon {
    let polygon = Polygon::from_triangle(vertices);
    let polygon = clip_plane(&polygon, -near, true);
    clip_plane(&polygon, -far, false)
}

fn clip_plane(input: &Polygon, plane_z: f32, keep_below: bool) -> Polygon {
    let mut output = Polygon {
        vertices: [ViewVertex::default(); 8],
        len: 0,
    };
    if input.len < 3 {
        return output;
    }
    for index in 0..input.len {
        let current = input.vertices[index];
        let next = input.vertices[(index + 1) % input.len];
        let current_inside = inside(current.position.z, plane_z, keep_below);
        let next_inside = inside(next.position.z, plane_z, keep_below);
        if current_inside {
            output.push(current);
        }
        if current_inside != next_inside {
            let delta = next.position.z - current.position.z;
            let t = if delta.abs() > EPSILON {
                (plane_z - current.position.z) / delta
            } else {
                0.0
            };
            let mut shadow = [Vec3::ZERO; MAX_SHADOW_CASCADES];
            for i in 0..MAX_SHADOW_CASCADES {
                shadow[i] = current.shadow[i].lerp(next.shadow[i], t);
            }
            output.push(ViewVertex {
                position: current.position.lerp(next.position, t),
                normal: current.normal.lerp(next.normal, t),
                uv: current.uv.lerp(next.uv, t),
                color: Color::linear_rgba(
                    current.color.red + (next.color.red - current.color.red) * t,
                    current.color.green + (next.color.green - current.color.green) * t,
                    current.color.blue + (next.color.blue - current.color.blue) * t,
                    current.color.alpha + (next.color.alpha - current.color.alpha) * t,
                ),
                shadow,
            });
        }
    }
    output
}

fn inside(value: f32, plane: f32, keep_below: bool) -> bool {
    if keep_below {
        value <= plane
    } else {
        value >= plane
    }
}

#[derive(Clone, Copy, Debug)]
struct ScreenVertex {
    x: f32,
    y: f32,
    depth: f32,
    inverse_w: f32,
    normal: Vec3,
    uv: Vec2,
    color: Color,
    position: Vec3,
    shadow: [Vec3; MAX_SHADOW_CASCADES],
}

#[derive(Clone, Copy, Debug)]
struct PreparedTriangle {
    a: ScreenVertex,
    b: ScreenVertex,
    c: ScreenVertex,
    area: f32,
    start_x: usize,
    end_x: usize,
    start_y: usize,
    end_y: usize,
    flip_normal: bool,
    instance_index: usize,
    texture_layer: u32,
}

fn render_shadow_cascade(scene: &Scene, light_vp: Mat4, slice: &mut [f32]) {
    let light_frustum = Frustum::from_view_projection(light_vp);
    let time = scene.time();
    for instance in scene.instances() {
        if !instance.effective_casts_shadows() {
            continue;
        }
        if !light_frustum
            .intersects_transformed_bounds(instance.mesh().bounds(), instance.transform())
        {
            continue;
        }
        let material = instance.material();
        let model = instance.transform().matrix();
        if material.sway_amplitude() > 0.0 {
            for triangle in instance.mesh().triangles() {
                let p0 = material
                    .apply_sway(model.transform_point(triangle[0].position).truncate(), time);
                let p1 = material
                    .apply_sway(model.transform_point(triangle[1].position).truncate(), time);
                let p2 = material
                    .apply_sway(model.transform_point(triangle[2].position).truncate(), time);
                rasterize_shadow(
                    light_vp.transform_point(p0).truncate(),
                    light_vp.transform_point(p1).truncate(),
                    light_vp.transform_point(p2).truncate(),
                    slice,
                );
            }
        } else {
            let light_matrix = light_vp * model;
            for triangle in instance.mesh().triangles() {
                rasterize_shadow(
                    light_matrix
                        .transform_point(triangle[0].position)
                        .truncate(),
                    light_matrix
                        .transform_point(triangle[1].position)
                        .truncate(),
                    light_matrix
                        .transform_point(triangle[2].position)
                        .truncate(),
                    slice,
                );
            }
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn prepare_triangle(
    projection: &Mat4,
    orthographic: bool,
    vertex0: ViewVertex,
    vertex1: ViewVertex,
    vertex2: ViewVertex,
    instance_index: usize,
    texture_layer: u32,
    material: &Material,
    width: f32,
    height: f32,
) -> Option<PreparedTriangle> {
    let face = (vertex1.position - vertex0.position).cross(vertex2.position - vertex0.position);
    let facing = if orthographic {
        face.z
    } else {
        face.dot(-vertex0.position)
    };
    if facing.abs() <= EPSILON {
        return None;
    }
    if facing < 0.0 && !material.is_double_sided() {
        return None;
    }
    let flip_normal = facing < 0.0;

    let a = project(vertex0, projection, width, height);
    let mut b = project(vertex1, projection, width, height);
    let mut c = project(vertex2, projection, width, height);

    let mut area = edge(a.x, a.y, b.x, b.y, c.x, c.y);
    if area.abs() <= EPSILON {
        return None;
    }
    if area < 0.0 {
        core::mem::swap(&mut b, &mut c);
        area = -area;
    }

    let min_x = a.x.min(b.x).min(c.x).floor().max(0.0);
    let max_x = a.x.max(b.x).max(c.x).ceil().min(width - 1.0);
    let min_y = a.y.min(b.y).min(c.y).floor().max(0.0);
    let max_y = a.y.max(b.y).max(c.y).ceil().min(height - 1.0);
    if max_x < min_x || max_y < min_y {
        return None;
    }

    Some(PreparedTriangle {
        a,
        b,
        c,
        area,
        start_x: min_x as usize,
        end_x: max_x as usize,
        start_y: min_y as usize,
        end_y: max_y as usize,
        flip_normal,
        instance_index,
        texture_layer,
    })
}

#[allow(clippy::too_many_arguments)]
fn rasterize_prepared_parallel(
    triangles: &[PreparedTriangle],
    scene: &Scene,
    frame_width: usize,
    frame_height: usize,
    threads: usize,
    orthographic: bool,
    ambient: Color,
    fog: Option<Fog>,
    lights: &[ShadingLight],
    point_lights: &[PreparedPointLight],
    spot_lights: &[PreparedSpotLight],
    shadow_maps: Option<(&[ShadowCascade], &[f32])>,
    pixels: &mut [u8],
    depth_buffer: &mut [f32],
) {
    let band_rows = frame_height.div_ceil(threads).max(1);
    let pixel_stride = frame_width * 4;
    let instances = scene.instances();
    std::thread::scope(|scope| {
        for (band_idx, (pixel_band, depth_band)) in pixels
            .chunks_mut(band_rows * pixel_stride)
            .zip(depth_buffer.chunks_mut(band_rows * frame_width))
            .enumerate()
        {
            let band_y_start = band_idx * band_rows;
            let band_row_count = depth_band.len() / frame_width;
            if band_row_count == 0 {
                continue;
            }
            let band_y_end = band_y_start + band_row_count - 1;
            scope.spawn(move || {
                for tri in triangles {
                    if tri.end_y < band_y_start || tri.start_y > band_y_end {
                        continue;
                    }
                    let instance = &instances[tri.instance_index];
                    let material = instance.material();
                    let tri_shadow_maps = if instance.effective_receives_shadows() {
                        shadow_maps
                    } else {
                        None
                    };
                    rasterize_prepared_band(
                        tri,
                        frame_width,
                        band_y_start,
                        band_y_end,
                        orthographic,
                        material,
                        ambient,
                        fog,
                        lights,
                        point_lights,
                        spot_lights,
                        tri_shadow_maps,
                        pixel_band,
                        depth_band,
                    );
                }
            });
        }
    });
}

#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn rasterize_prepared_band(
    tri: &PreparedTriangle,
    frame_width: usize,
    band_y_start: usize,
    band_y_end: usize,
    orthographic: bool,
    material: &Material,
    ambient: Color,
    fog: Option<Fog>,
    lights: &[ShadingLight],
    point_lights: &[PreparedPointLight],
    spot_lights: &[PreparedSpotLight],
    shadow_maps: Option<(&[ShadowCascade], &[f32])>,
    pixel_band: &mut [u8],
    depth_band: &mut [f32],
) {
    let a = tri.a;
    let b = tri.b;
    let c = tri.c;
    let area = tri.area;
    let flip_normal = tri.flip_normal;
    let texture_layer = tri.texture_layer;
    let start_x = tri.start_x;
    let end_x = tri.end_x;
    let start_y = tri.start_y.max(band_y_start);
    let end_y = tri.end_y.min(band_y_end);
    if end_y < start_y {
        return;
    }

    let base = material.base_color();
    let texture = material.base_color_texture().map(std::sync::Arc::as_ref);
    let texture_array = material
        .base_color_texture_array()
        .map(std::sync::Arc::as_ref);
    let has_texture = texture.is_some() || texture_array.is_some();
    let has_vertex_color =
        a.color != Color::WHITE || b.color != Color::WHITE || c.color != Color::WHITE;
    let shading_mode = material.shading_mode();
    let unlit = shading_mode == ShadingMode::Unlit;
    let baked = shading_mode == ShadingMode::Baked;
    let pbr = shading_mode == ShadingMode::Pbr;
    let emissive = material.emissive();
    let has_emissive = emissive != Color::BLACK;
    let alpha_cutoff = material.alpha_cutoff();
    let transparent = material.is_transparent();
    let multi_cascade = shadow_maps.is_some_and(|(c, _)| c.len() > 1);
    let needs_shadow = shadow_maps.is_some() && !unlit;
    let needs_position = pbr
        || fog.is_some()
        || (!unlit && !baked && (!point_lights.is_empty() || !spot_lights.is_empty()))
        || (multi_cascade && needs_shadow);
    let inverse_area = 1.0 / area;

    let mip_lod = if let Some(tex) = texture {
        if tex.mip_level_count() > 1 {
            let du1 = b.uv.x - a.uv.x;
            let dv1 = b.uv.y - a.uv.y;
            let du2 = c.uv.x - a.uv.x;
            let dv2 = c.uv.y - a.uv.y;
            let texel_area =
                (du1 * dv2 - dv1 * du2).abs() * tex.width() as f32 * tex.height() as f32;
            let ratio = (texel_area / area.max(1.0e-6)).max(1.0);
            0.5 * ratio.log2()
        } else {
            0.0
        }
    } else if let Some(arr) = texture_array {
        if arr.mip_level_count() > 1 {
            let du1 = b.uv.x - a.uv.x;
            let dv1 = b.uv.y - a.uv.y;
            let du2 = c.uv.x - a.uv.x;
            let dv2 = c.uv.y - a.uv.y;
            let texel_area =
                (du1 * dv2 - dv1 * du2).abs() * arr.width() as f32 * arr.height() as f32;
            let ratio = (texel_area / area.max(1.0e-6)).max(1.0);
            0.5 * ratio.log2()
        } else {
            0.0
        }
    } else {
        0.0
    };

    for y in start_y..=end_y {
        let local_y = y - band_y_start;
        let sample_y = y as f32 + 0.5;
        for x in start_x..=end_x {
            let sample_x = x as f32 + 0.5;
            let weight0 = edge(b.x, b.y, c.x, c.y, sample_x, sample_y);
            let weight1 = edge(c.x, c.y, a.x, a.y, sample_x, sample_y);
            let weight2 = edge(a.x, a.y, b.x, b.y, sample_x, sample_y);
            if weight0 < 0.0 || weight1 < 0.0 || weight2 < 0.0 {
                continue;
            }
            let barycentric0 = weight0 * inverse_area;
            let barycentric1 = weight1 * inverse_area;
            let barycentric2 = weight2 * inverse_area;
            let depth = barycentric0 * a.depth + barycentric1 * b.depth + barycentric2 * c.depth;
            let index = local_y * frame_width + x;
            let Some(stored_depth) = depth_band.get_mut(index) else {
                continue;
            };
            if depth >= *stored_depth {
                continue;
            }

            let denominator = barycentric0 * a.inverse_w
                + barycentric1 * b.inverse_w
                + barycentric2 * c.inverse_w;
            if denominator.abs() <= EPSILON {
                continue;
            }
            let color = if (unlit || (baked && !needs_shadow))
                && !has_texture
                && !has_vertex_color
                && !has_emissive
                && fog.is_none()
            {
                if let Some(cutoff) = alpha_cutoff
                    && base.alpha < cutoff
                {
                    continue;
                }
                base
            } else {
                let inverse_denominator = 1.0 / denominator;
                let perspective0 = barycentric0 * a.inverse_w * inverse_denominator;
                let perspective1 = barycentric1 * b.inverse_w * inverse_denominator;
                let perspective2 = barycentric2 * c.inverse_w * inverse_denominator;
                let tinted_base = if has_vertex_color {
                    let vcolor = Color::linear_rgba(
                        a.color.red * perspective0
                            + b.color.red * perspective1
                            + c.color.red * perspective2,
                        a.color.green * perspective0
                            + b.color.green * perspective1
                            + c.color.green * perspective2,
                        a.color.blue * perspective0
                            + b.color.blue * perspective1
                            + c.color.blue * perspective2,
                        a.color.alpha * perspective0
                            + b.color.alpha * perspective1
                            + c.color.alpha * perspective2,
                    );
                    base.multiply(vcolor)
                } else {
                    base
                };
                let surface = if let Some(texture) = texture {
                    let uv = a.uv * perspective0 + b.uv * perspective1 + c.uv * perspective2;
                    tinted_base.multiply(texture.sample_lod(uv, mip_lod))
                } else if let Some(array) = texture_array {
                    let uv = a.uv * perspective0 + b.uv * perspective1 + c.uv * perspective2;
                    tinted_base.multiply(array.sample_layer(texture_layer, uv, mip_lod))
                } else {
                    tinted_base
                };
                if let Some(cutoff) = alpha_cutoff
                    && surface.alpha < cutoff
                {
                    continue;
                }
                let position = if needs_position {
                    a.position * perspective0
                        + b.position * perspective1
                        + c.position * perspective2
                } else {
                    Vec3::ZERO
                };
                let sample_shadow = || -> f32 {
                    if needs_shadow && let Some((cascades, maps)) = shadow_maps {
                        let view_depth = -position.z;
                        let cascade_idx = cascades
                            .iter()
                            .position(|c| view_depth <= c.split_depth)
                            .unwrap_or(cascades.len() - 1);
                        let coord = a.shadow[cascade_idx] * perspective0
                            + b.shadow[cascade_idx] * perspective1
                            + c.shadow[cascade_idx] * perspective2;
                        let stride = SHADOW_MAP_SIZE as usize * SHADOW_MAP_SIZE as usize;
                        let slice = &maps[cascade_idx * stride..(cascade_idx + 1) * stride];
                        shadow_factor(coord, slice)
                    } else {
                        1.0
                    }
                };
                let mut color = match shading_mode {
                    ShadingMode::Unlit => Color::linear_rgba(
                        surface.red + emissive.red,
                        surface.green + emissive.green,
                        surface.blue + emissive.blue,
                        surface.alpha,
                    ),
                    ShadingMode::Baked => {
                        let shadow = sample_shadow();
                        let lit_r = (ambient.red + (1.0 - ambient.red) * shadow).clamp(0.0, 1.0);
                        let lit_g =
                            (ambient.green + (1.0 - ambient.green) * shadow).clamp(0.0, 1.0);
                        let lit_b = (ambient.blue + (1.0 - ambient.blue) * shadow).clamp(0.0, 1.0);
                        Color::linear_rgba(
                            surface.red * lit_r + emissive.red,
                            surface.green * lit_g + emissive.green,
                            surface.blue * lit_b + emissive.blue,
                            surface.alpha,
                        )
                    }
                    ShadingMode::Pbr => {
                        let mut normal = a.normal * perspective0
                            + b.normal * perspective1
                            + c.normal * perspective2;
                        normal = normal.normalize_or_zero();
                        if flip_normal {
                            normal = -normal;
                        }
                        let shadow = sample_shadow();
                        shade_pbr(
                            surface,
                            normal,
                            position,
                            orthographic,
                            material,
                            ambient,
                            lights,
                            point_lights,
                            spot_lights,
                            shadow,
                        )
                    }
                    ShadingMode::Lambert => {
                        let mut normal = a.normal * perspective0
                            + b.normal * perspective1
                            + c.normal * perspective2;
                        normal = normal.normalize_or_zero();
                        if flip_normal {
                            normal = -normal;
                        }
                        let shadow = sample_shadow();
                        let shaded = shade(
                            surface,
                            normal,
                            position,
                            ambient,
                            lights,
                            point_lights,
                            spot_lights,
                            shadow,
                        );
                        Color::linear_rgba(
                            shaded.red + emissive.red,
                            shaded.green + emissive.green,
                            shaded.blue + emissive.blue,
                            shaded.alpha,
                        )
                    }
                };
                if let Some(fog) = fog {
                    let t = fog.factor(position.length());
                    let fog_color = fog.color();
                    color = Color::linear_rgba(
                        color.red + (fog_color.red - color.red) * t,
                        color.green + (fog_color.green - color.green) * t,
                        color.blue + (fog_color.blue - color.blue) * t,
                        color.alpha,
                    );
                }
                color
            };
            let Some(pixel) = pixel_band.get_mut(index * 4..index * 4 + 4) else {
                continue;
            };
            if transparent {
                let alpha = color.alpha.clamp(0.0, 1.0);
                if alpha <= 0.0 {
                    continue;
                }
                let dst = Color::from_srgb8(pixel[0], pixel[1], pixel[2], pixel[3]);
                let inv = 1.0 - alpha;
                let blended = Color::linear_rgba(
                    color.red * alpha + dst.red * inv,
                    color.green * alpha + dst.green * inv,
                    color.blue * alpha + dst.blue * inv,
                    alpha + dst.alpha * inv,
                );
                pixel.copy_from_slice(&blended.to_srgb8());
            } else {
                let out = Color::linear_rgba(color.red, color.green, color.blue, 1.0).to_srgb8();
                pixel.copy_from_slice(&out);
                *stored_depth = depth;
            }
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn rasterize(
    projection: &Mat4,
    orthographic: bool,
    vertex0: ViewVertex,
    vertex1: ViewVertex,
    vertex2: ViewVertex,
    texture_layer: u32,
    width: f32,
    height: f32,
    material: &Material,
    ambient: Color,
    fog: Option<Fog>,
    lights: &[ShadingLight],
    point_lights: &[PreparedPointLight],
    spot_lights: &[PreparedSpotLight],
    shadow_maps: Option<(&[ShadowCascade], &[f32])>,
    pixels: &mut [u8],
    depth_buffer: &mut [f32],
) {
    let face = (vertex1.position - vertex0.position).cross(vertex2.position - vertex0.position);
    let facing = if orthographic {
        face.z
    } else {
        face.dot(-vertex0.position)
    };
    if facing.abs() <= EPSILON {
        return;
    }
    let double_sided = material.is_double_sided();
    if facing < 0.0 && !double_sided {
        return;
    }
    let flip_normal = facing < 0.0;

    let a = project(vertex0, projection, width, height);
    let mut b = project(vertex1, projection, width, height);
    let mut c = project(vertex2, projection, width, height);

    let mut area = edge(a.x, a.y, b.x, b.y, c.x, c.y);
    if area.abs() <= EPSILON {
        return;
    }
    if area < 0.0 {
        core::mem::swap(&mut b, &mut c);
        area = -area;
    }

    let min_x = a.x.min(b.x).min(c.x).floor().max(0.0);
    let max_x = a.x.max(b.x).max(c.x).ceil().min(width - 1.0);
    let min_y = a.y.min(b.y).min(c.y).floor().max(0.0);
    let max_y = a.y.max(b.y).max(c.y).ceil().min(height - 1.0);
    if max_x < min_x || max_y < min_y {
        return;
    }

    let base = material.base_color();
    let texture = material.base_color_texture().map(std::sync::Arc::as_ref);
    let texture_array = material
        .base_color_texture_array()
        .map(std::sync::Arc::as_ref);
    let has_texture = texture.is_some() || texture_array.is_some();
    let has_vertex_color =
        a.color != Color::WHITE || b.color != Color::WHITE || c.color != Color::WHITE;
    let shading_mode = material.shading_mode();
    let unlit = shading_mode == ShadingMode::Unlit;
    let baked = shading_mode == ShadingMode::Baked;
    let pbr = shading_mode == ShadingMode::Pbr;
    let emissive = material.emissive();
    let has_emissive = emissive != Color::BLACK;
    let alpha_cutoff = material.alpha_cutoff();
    let transparent = material.is_transparent();
    let multi_cascade = shadow_maps.is_some_and(|(c, _)| c.len() > 1);
    let needs_shadow = shadow_maps.is_some() && !unlit;
    // The specular view vector, positional attenuation, and multi-cascade
    // selection need the interpolated view position; the plain Lambert path
    // with only directional lights does not pay for it.
    let needs_position = pbr
        || fog.is_some()
        || (!unlit && !baked && (!point_lights.is_empty() || !spot_lights.is_empty()))
        || (multi_cascade && needs_shadow);
    let inverse_area = 1.0 / area;

    // Approximate per-triangle mip LOD from the ratio of UV area to screen
    // pixel area (fast and deterministic for the CPU reference rasterizer).
    let mip_lod = if let Some(tex) = texture {
        if tex.mip_level_count() > 1 {
            let du1 = b.uv.x - a.uv.x;
            let dv1 = b.uv.y - a.uv.y;
            let du2 = c.uv.x - a.uv.x;
            let dv2 = c.uv.y - a.uv.y;
            let texel_area =
                (du1 * dv2 - dv1 * du2).abs() * tex.width() as f32 * tex.height() as f32;
            let ratio = (texel_area / area.max(1.0e-6)).max(1.0);
            0.5 * ratio.log2()
        } else {
            0.0
        }
    } else if let Some(arr) = texture_array {
        if arr.mip_level_count() > 1 {
            let du1 = b.uv.x - a.uv.x;
            let dv1 = b.uv.y - a.uv.y;
            let du2 = c.uv.x - a.uv.x;
            let dv2 = c.uv.y - a.uv.y;
            let texel_area =
                (du1 * dv2 - dv1 * du2).abs() * arr.width() as f32 * arr.height() as f32;
            let ratio = (texel_area / area.max(1.0e-6)).max(1.0);
            0.5 * ratio.log2()
        } else {
            0.0
        }
    } else {
        0.0
    };

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let start_x = min_x as usize;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let end_x = max_x as usize;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let start_y = min_y as usize;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let end_y = max_y as usize;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let frame_width = width as usize;

    for y in start_y..=end_y {
        let sample_y = y as f32 + 0.5;
        for x in start_x..=end_x {
            let sample_x = x as f32 + 0.5;
            let weight0 = edge(b.x, b.y, c.x, c.y, sample_x, sample_y);
            let weight1 = edge(c.x, c.y, a.x, a.y, sample_x, sample_y);
            let weight2 = edge(a.x, a.y, b.x, b.y, sample_x, sample_y);
            if weight0 < 0.0 || weight1 < 0.0 || weight2 < 0.0 {
                continue;
            }
            let barycentric0 = weight0 * inverse_area;
            let barycentric1 = weight1 * inverse_area;
            let barycentric2 = weight2 * inverse_area;
            let depth = barycentric0 * a.depth + barycentric1 * b.depth + barycentric2 * c.depth;
            let index = y * frame_width + x;
            let Some(stored_depth) = depth_buffer.get_mut(index) else {
                continue;
            };
            if depth >= *stored_depth {
                continue;
            }

            let denominator = barycentric0 * a.inverse_w
                + barycentric1 * b.inverse_w
                + barycentric2 * c.inverse_w;
            if denominator.abs() <= EPSILON {
                continue;
            }
            let color = if (unlit || (baked && !needs_shadow))
                && !has_texture
                && !has_vertex_color
                && !has_emissive
                && fog.is_none()
            {
                if let Some(cutoff) = alpha_cutoff
                    && base.alpha < cutoff
                {
                    continue;
                }
                base
            } else {
                let inverse_denominator = 1.0 / denominator;
                let perspective0 = barycentric0 * a.inverse_w * inverse_denominator;
                let perspective1 = barycentric1 * b.inverse_w * inverse_denominator;
                let perspective2 = barycentric2 * c.inverse_w * inverse_denominator;
                let tinted_base = if has_vertex_color {
                    let vcolor = Color::linear_rgba(
                        a.color.red * perspective0
                            + b.color.red * perspective1
                            + c.color.red * perspective2,
                        a.color.green * perspective0
                            + b.color.green * perspective1
                            + c.color.green * perspective2,
                        a.color.blue * perspective0
                            + b.color.blue * perspective1
                            + c.color.blue * perspective2,
                        a.color.alpha * perspective0
                            + b.color.alpha * perspective1
                            + c.color.alpha * perspective2,
                    );
                    base.multiply(vcolor)
                } else {
                    base
                };
                let surface = if let Some(texture) = texture {
                    let uv = a.uv * perspective0 + b.uv * perspective1 + c.uv * perspective2;
                    tinted_base.multiply(texture.sample_lod(uv, mip_lod))
                } else if let Some(array) = texture_array {
                    let uv = a.uv * perspective0 + b.uv * perspective1 + c.uv * perspective2;
                    tinted_base.multiply(array.sample_layer(texture_layer, uv, mip_lod))
                } else {
                    tinted_base
                };
                if let Some(cutoff) = alpha_cutoff
                    && surface.alpha < cutoff
                {
                    continue;
                }
                let position = if needs_position {
                    a.position * perspective0
                        + b.position * perspective1
                        + c.position * perspective2
                } else {
                    Vec3::ZERO
                };
                let sample_shadow = || -> f32 {
                    if needs_shadow && let Some((cascades, maps)) = shadow_maps {
                        let view_depth = -position.z;
                        let cascade_idx = cascades
                            .iter()
                            .position(|c| view_depth <= c.split_depth)
                            .unwrap_or(cascades.len() - 1);
                        let coord = a.shadow[cascade_idx] * perspective0
                            + b.shadow[cascade_idx] * perspective1
                            + c.shadow[cascade_idx] * perspective2;
                        let stride = SHADOW_MAP_SIZE as usize * SHADOW_MAP_SIZE as usize;
                        let slice = &maps[cascade_idx * stride..(cascade_idx + 1) * stride];
                        shadow_factor(coord, slice)
                    } else {
                        1.0
                    }
                };
                let mut color = match shading_mode {
                    ShadingMode::Unlit => Color::linear_rgba(
                        surface.red + emissive.red,
                        surface.green + emissive.green,
                        surface.blue + emissive.blue,
                        surface.alpha,
                    ),
                    ShadingMode::Baked => {
                        let shadow = sample_shadow();
                        let lit_r = (ambient.red + (1.0 - ambient.red) * shadow).clamp(0.0, 1.0);
                        let lit_g =
                            (ambient.green + (1.0 - ambient.green) * shadow).clamp(0.0, 1.0);
                        let lit_b = (ambient.blue + (1.0 - ambient.blue) * shadow).clamp(0.0, 1.0);
                        Color::linear_rgba(
                            surface.red * lit_r + emissive.red,
                            surface.green * lit_g + emissive.green,
                            surface.blue * lit_b + emissive.blue,
                            surface.alpha,
                        )
                    }
                    ShadingMode::Pbr => {
                        let mut normal = a.normal * perspective0
                            + b.normal * perspective1
                            + c.normal * perspective2;
                        normal = normal.normalize_or_zero();
                        if flip_normal {
                            normal = -normal;
                        }
                        let shadow = sample_shadow();
                        shade_pbr(
                            surface,
                            normal,
                            position,
                            orthographic,
                            material,
                            ambient,
                            lights,
                            point_lights,
                            spot_lights,
                            shadow,
                        )
                    }
                    ShadingMode::Lambert => {
                        let mut normal = a.normal * perspective0
                            + b.normal * perspective1
                            + c.normal * perspective2;
                        normal = normal.normalize_or_zero();
                        if flip_normal {
                            normal = -normal;
                        }
                        let shadow = sample_shadow();
                        let shaded = shade(
                            surface,
                            normal,
                            position,
                            ambient,
                            lights,
                            point_lights,
                            spot_lights,
                            shadow,
                        );
                        Color::linear_rgba(
                            shaded.red + emissive.red,
                            shaded.green + emissive.green,
                            shaded.blue + emissive.blue,
                            shaded.alpha,
                        )
                    }
                };
                if let Some(fog) = fog {
                    let t = fog.factor(position.length());
                    let fog_color = fog.color();
                    color = Color::linear_rgba(
                        color.red + (fog_color.red - color.red) * t,
                        color.green + (fog_color.green - color.green) * t,
                        color.blue + (fog_color.blue - color.blue) * t,
                        color.alpha,
                    );
                }
                color
            };
            let Some(pixel) = pixels.get_mut(index * 4..index * 4 + 4) else {
                continue;
            };
            if transparent {
                let alpha = color.alpha.clamp(0.0, 1.0);
                if alpha <= 0.0 {
                    continue;
                }
                let dst = Color::from_srgb8(pixel[0], pixel[1], pixel[2], pixel[3]);
                let inv = 1.0 - alpha;
                let blended = Color::linear_rgba(
                    color.red * alpha + dst.red * inv,
                    color.green * alpha + dst.green * inv,
                    color.blue * alpha + dst.blue * inv,
                    alpha + dst.alpha * inv,
                );
                pixel.copy_from_slice(&blended.to_srgb8());
            } else {
                let out = Color::linear_rgba(color.red, color.green, color.blue, 1.0).to_srgb8();
                pixel.copy_from_slice(&out);
                *stored_depth = depth;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn rasterize_billboard(
    billboard: &crate::scene::Billboard,
    camera: &Camera,
    view: &Mat4,
    projection: &Mat4,
    orthographic: bool,
    width: f32,
    height: f32,
    ambient: Color,
    fog: Option<Fog>,
    lights: &[ShadingLight],
    point_lights: &[PreparedPointLight],
    spot_lights: &[PreparedSpotLight],
    pixels: &mut [u8],
    depth_buffer: &mut [f32],
) {
    let (right, up) = billboard.basis(camera);
    let half_w = right * (billboard.size.x * 0.5);
    let half_h = up * (billboard.size.y * 0.5);
    let c = billboard.position;
    let corners = [
        (
            c - half_w - half_h,
            Vec2::new(billboard.uv_min.x, billboard.uv_max.y),
        ),
        (
            c + half_w - half_h,
            Vec2::new(billboard.uv_max.x, billboard.uv_max.y),
        ),
        (
            c + half_w + half_h,
            Vec2::new(billboard.uv_max.x, billboard.uv_min.y),
        ),
        (
            c - half_w + half_h,
            Vec2::new(billboard.uv_min.x, billboard.uv_min.y),
        ),
    ];
    let mut mat = Material::new(billboard.color)
        .with_unlit(true)
        .with_double_sided(true)
        .with_alpha_mode(billboard.alpha_mode);
    if let Some(tex) = &billboard.texture {
        mat = mat.with_base_color_texture(std::sync::Arc::clone(tex));
    } else if let Some(arr) = &billboard.texture_array {
        mat = mat.with_base_color_texture_array(std::sync::Arc::clone(arr));
    }
    let to_vv = |(pos, uv): (Vec3, Vec2)| ViewVertex {
        position: view.transform_point(pos).truncate(),
        normal: Vec3::Z,
        uv,
        color: Color::WHITE,
        shadow: [Vec3::ZERO; MAX_SHADOW_CASCADES],
    };
    for indices in [[0, 1, 2], [0, 2, 3]] {
        let tri = [
            to_vv(corners[indices[0]]),
            to_vv(corners[indices[1]]),
            to_vv(corners[indices[2]]),
        ];
        let polygon = clip_triangle(&tri, camera.near(), camera.far());
        for tri_index in 1..polygon.len.saturating_sub(1) {
            rasterize(
                projection,
                orthographic,
                polygon.vertices[0],
                polygon.vertices[tri_index],
                polygon.vertices[tri_index + 1],
                billboard.texture_layer,
                width,
                height,
                &mat,
                ambient,
                fog,
                lights,
                point_lights,
                spot_lights,
                None,
                pixels,
                depth_buffer,
            );
        }
    }
}

fn project(vertex: ViewVertex, projection: &Mat4, width: f32, height: f32) -> ScreenVertex {
    let clip = projection.transform_point(vertex.position);
    let inverse_w = 1.0 / clip.w;
    let normalized_x = clip.x * inverse_w;
    let normalized_y = clip.y * inverse_w;
    let normalized_z = clip.z * inverse_w;
    ScreenVertex {
        x: (normalized_x * 0.5 + 0.5) * width,
        y: (0.5 - normalized_y * 0.5) * height,
        depth: normalized_z,
        inverse_w,
        normal: vertex.normal,
        uv: vertex.uv,
        color: vertex.color,
        position: vertex.position,
        shadow: vertex.shadow,
    }
}

fn clip_line(start: Vec3, end: Vec3, near: f32, far: f32) -> Option<(Vec3, Vec3)> {
    let mut a = start;
    let mut b = end;
    for (plane_z, keep_below) in [(-near, true), (-far, false)] {
        let a_in = inside(a.z, plane_z, keep_below);
        let b_in = inside(b.z, plane_z, keep_below);
        if !a_in && !b_in {
            return None;
        }
        if a_in != b_in {
            let delta = b.z - a.z;
            let t = if delta.abs() > EPSILON {
                (plane_z - a.z) / delta
            } else {
                0.0
            };
            let clipped = a.lerp(b, t);
            if a_in {
                b = clipped;
            } else {
                a = clipped;
            }
        }
    }
    Some((a, b))
}

#[allow(
    clippy::too_many_arguments,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn rasterize_line(
    projection: &Mat4,
    start: Vec3,
    end: Vec3,
    color: Color,
    width: f32,
    height: f32,
    pixels: &mut [u8],
    depth_buffer: &mut [f32],
) {
    let clip0 = projection.transform_point(start);
    let clip1 = projection.transform_point(end);
    if clip0.w.abs() <= EPSILON || clip1.w.abs() <= EPSILON {
        return;
    }
    let inv_w0 = 1.0 / clip0.w;
    let inv_w1 = 1.0 / clip1.w;
    let x0 = (clip0.x * inv_w0 * 0.5 + 0.5) * width;
    let y0 = (0.5 - clip0.y * inv_w0 * 0.5) * height;
    let z0 = clip0.z * inv_w0;
    let x1 = (clip1.x * inv_w1 * 0.5 + 0.5) * width;
    let y1 = (0.5 - clip1.y * inv_w1 * 0.5) * height;
    let z1 = clip1.z * inv_w1;

    let dx = x1 - x0;
    let dy = y1 - y0;
    let steps = dx.abs().max(dy.abs()).ceil().max(1.0) as usize;
    // Cap absurdly long offscreen segments.
    let max_steps = (width as usize + height as usize) * 2;
    let steps = steps.min(max_steps.max(1));
    let frame_width = width as usize;
    let frame_height = height as usize;
    let alpha = color.alpha.clamp(0.0, 1.0);
    if alpha <= 0.0 {
        return;
    }
    let opaque_out = Color::linear_rgba(color.red, color.green, color.blue, 1.0).to_srgb8();

    for step in 0..=steps {
        let t = step as f32 / steps as f32;
        let px = x0 + dx * t;
        let py = y0 + dy * t;
        if px < 0.0 || py < 0.0 || px >= width || py >= height {
            continue;
        }
        let ix = px as usize;
        let iy = py as usize;
        if ix >= frame_width || iy >= frame_height {
            continue;
        }
        let depth = z0 + (z1 - z0) * t;
        if !(0.0..=1.0).contains(&depth) {
            continue;
        }
        let index = iy * frame_width + ix;
        let Some(stored_depth) = depth_buffer.get_mut(index) else {
            continue;
        };
        if depth > *stored_depth {
            continue;
        }
        let Some(pixel) = pixels.get_mut(index * 4..index * 4 + 4) else {
            continue;
        };
        if alpha < 1.0 {
            let dst = Color::from_srgb8(pixel[0], pixel[1], pixel[2], pixel[3]);
            let inv = 1.0 - alpha;
            let blended = Color::linear_rgba(
                color.red * alpha + dst.red * inv,
                color.green * alpha + dst.green * inv,
                color.blue * alpha + dst.blue * inv,
                alpha + dst.alpha * inv,
            );
            pixel.copy_from_slice(&blended.to_srgb8());
        } else {
            pixel.copy_from_slice(&opaque_out);
            *stored_depth = depth;
        }
    }
}

fn edge(ax: f32, ay: f32, bx: f32, by: f32, px: f32, py: f32) -> f32 {
    (bx - ax) * (py - ay) - (by - ay) * (px - ax)
}

/// Rasterizes one triangle into the shadow map in light clip space.
///
/// The light projection is orthographic, so depth interpolates linearly in
/// screen space and no perspective correction or near/far clipping is needed:
/// the frustum returned by [`Scene::shadow_view_projection`] already contains
/// every instance. Both faces write depth, matching the GPU shadow pass.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn rasterize_shadow(vertex0: Vec3, vertex1: Vec3, vertex2: Vec3, depth_buffer: &mut [f32]) {
    let size = SHADOW_MAP_SIZE as f32;
    let to_screen = |clip: Vec3| -> (f32, f32, f32) {
        (
            (clip.x * 0.5 + 0.5) * size,
            (0.5 - clip.y * 0.5) * size,
            clip.z,
        )
    };
    let a = to_screen(vertex0);
    let mut b = to_screen(vertex1);
    let mut c = to_screen(vertex2);
    let mut area = edge(a.0, a.1, b.0, b.1, c.0, c.1);
    if area.abs() <= EPSILON {
        return;
    }
    if area < 0.0 {
        core::mem::swap(&mut b, &mut c);
        area = -area;
    }
    let min_x = a.0.min(b.0).min(c.0).floor().max(0.0);
    let max_x = a.0.max(b.0).max(c.0).ceil().min(size - 1.0);
    let min_y = a.1.min(b.1).min(c.1).floor().max(0.0);
    let max_y = a.1.max(b.1).max(c.1).ceil().min(size - 1.0);
    if max_x < min_x || max_y < min_y {
        return;
    }
    let inverse_area = 1.0 / area;
    let frame_width = SHADOW_MAP_SIZE as usize;
    for y in min_y as usize..=max_y as usize {
        let sample_y = y as f32 + 0.5;
        for x in min_x as usize..=max_x as usize {
            let sample_x = x as f32 + 0.5;
            let weight0 = edge(b.0, b.1, c.0, c.1, sample_x, sample_y);
            let weight1 = edge(c.0, c.1, a.0, a.1, sample_x, sample_y);
            let weight2 = edge(a.0, a.1, b.0, b.1, sample_x, sample_y);
            if weight0 < 0.0 || weight1 < 0.0 || weight2 < 0.0 {
                continue;
            }
            let depth = (weight0 * a.2 + weight1 * b.2 + weight2 * c.2) * inverse_area;
            let index = y * frame_width + x;
            let Some(stored) = depth_buffer.get_mut(index) else {
                continue;
            };
            if depth < *stored {
                *stored = depth;
            }
        }
    }
}

/// Box-downsamples a supersampled sRGBA buffer in linear light, so edge
/// coverage blends like the GPU's MSAA resolve instead of averaging encoded
/// sRGB values.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
fn downsample_linear(
    source: &[u8],
    target: &mut [u8],
    width: u32,
    height: u32,
    factor: u32,
    threads: usize,
) {
    static DECODE: std::sync::OnceLock<[f32; 256]> = std::sync::OnceLock::new();
    let decode = DECODE.get_or_init(|| {
        core::array::from_fn(|value| Color::from_srgb8(value as u8, 0, 0, 255).red)
    });
    let count = (factor * factor) as f32;
    let factor = factor as usize;
    let width_usize = width as usize;
    let height_usize = height as usize;
    let stride = width_usize * factor * 4;
    let row_bytes = width_usize * 4;

    if threads > 1 && height_usize >= 16 {
        let band_rows = height_usize.div_ceil(threads).max(1);
        std::thread::scope(|scope| {
            for (band_idx, target_band) in target.chunks_mut(band_rows * row_bytes).enumerate() {
                let y_start = band_idx * band_rows;
                let rows = target_band.len() / row_bytes;
                scope.spawn(move || {
                    for local_y in 0..rows {
                        let y = y_start + local_y;
                        for x in 0..width_usize {
                            let mut red = 0.0;
                            let mut green = 0.0;
                            let mut blue = 0.0;
                            let mut alpha = 0.0;
                            for dy in 0..factor {
                                for dx in 0..factor {
                                    let index = (y * factor + dy) * stride + (x * factor + dx) * 4;
                                    red += decode[source[index] as usize];
                                    green += decode[source[index + 1] as usize];
                                    blue += decode[source[index + 2] as usize];
                                    alpha += f32::from(source[index + 3]) / 255.0;
                                }
                            }
                            let color = Color::linear_rgba(
                                red / count,
                                green / count,
                                blue / count,
                                alpha / count,
                            )
                            .to_srgb8();
                            let out = (local_y * width_usize + x) * 4;
                            target_band[out..out + 4].copy_from_slice(&color);
                        }
                    }
                });
            }
        });
        return;
    }

    for y in 0..height_usize {
        for x in 0..width_usize {
            let mut red = 0.0;
            let mut green = 0.0;
            let mut blue = 0.0;
            let mut alpha = 0.0;
            for dy in 0..factor {
                for dx in 0..factor {
                    let index = (y * factor + dy) * stride + (x * factor + dx) * 4;
                    red += decode[source[index] as usize];
                    green += decode[source[index + 1] as usize];
                    blue += decode[source[index + 2] as usize];
                    alpha += f32::from(source[index + 3]) / 255.0;
                }
            }
            let color = Color::linear_rgba(red / count, green / count, blue / count, alpha / count)
                .to_srgb8();
            let out = (y * width_usize + x) * 4;
            target[out..out + 4].copy_from_slice(&color);
        }
    }
}

/// Percentage-closer filtering over a 2x2 texel neighborhood, mirrored by the
/// GPU shader. Returns `1.0` when fully lit and `0.0` when fully shadowed.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn shadow_factor(coord: Vec3, depth_map: &[f32]) -> f32 {
    if !coord.is_finite() {
        return 1.0;
    }
    let u = coord.x * 0.5 + 0.5;
    let v = 0.5 - coord.y * 0.5;
    let depth = coord.z - SHADOW_DEPTH_BIAS;
    if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) || !(0.0..=1.0).contains(&depth) {
        return 1.0;
    }
    let size = SHADOW_MAP_SIZE as f32;
    let px = u * size - 0.5;
    let py = v * size - 0.5;
    let x0 = px.floor();
    let y0 = py.floor();
    let fx = px - x0;
    let fy = py - y0;
    let tap = |x: f32, y: f32| -> f32 {
        let xi = x.clamp(0.0, size - 1.0) as usize;
        let yi = y.clamp(0.0, size - 1.0) as usize;
        let stored = depth_map
            .get(yi * SHADOW_MAP_SIZE as usize + xi)
            .copied()
            .unwrap_or(1.0);
        if depth <= stored { 1.0 } else { 0.0 }
    };
    let s00 = tap(x0, y0);
    let s10 = tap(x0 + 1.0, y0);
    let s01 = tap(x0, y0 + 1.0);
    let s11 = tap(x0 + 1.0, y0 + 1.0);
    let top = s00 + (s10 - s00) * fx;
    let bottom = s01 + (s11 - s01) * fx;
    top + (bottom - top) * fy
}

/// Windowed inverse-square attenuation, mirrored by the GPU shader.
fn point_attenuation(distance: f32, range: f32) -> f32 {
    if distance >= range {
        return 0.0;
    }
    let ratio = distance / range;
    let squared = ratio * ratio;
    let window = (1.0 - squared * squared).max(0.0);
    window * window / (distance * distance + 1.0)
}

/// Smooth cone falloff between the outer and inner cosines, mirrored by the
/// GPU shader. A zero-width cone becomes a hard edge.
fn cone_factor(cos_angle: f32, cos_inner: f32, cos_outer: f32) -> f32 {
    let span = cos_inner - cos_outer;
    let t = if span > EPSILON {
        ((cos_angle - cos_outer) / span).clamp(0.0, 1.0)
    } else if cos_angle >= cos_inner {
        1.0
    } else {
        0.0
    };
    t * t * (3.0 - 2.0 * t)
}

/// The radiance of a positional light toward a surface point, or `None` when
/// the point is outside the range or cone. `direction` receives the unit
/// vector from the surface toward the light.
fn positional_radiance(
    position: Vec3,
    light_position: Vec3,
    color: Vec3,
    intensity: f32,
    range: f32,
    cone: Option<(Vec3, f32, f32)>,
) -> Option<(Vec3, Vec3)> {
    let delta = light_position - position;
    let distance = delta.length();
    let attenuation = point_attenuation(distance, range);
    if attenuation <= 0.0 {
        return None;
    }
    let direction = delta / distance.max(EPSILON);
    let mut factor = 1.0;
    if let Some((aim, cos_inner, cos_outer)) = cone {
        factor = cone_factor((-direction).dot(aim), cos_inner, cos_outer);
        if factor <= 0.0 {
            return None;
        }
    }
    Some((direction, color * (intensity * attenuation * factor)))
}

#[allow(clippy::too_many_arguments)]
fn shade(
    base: Color,
    normal: Vec3,
    position: Vec3,
    ambient: Color,
    lights: &[ShadingLight],
    point_lights: &[PreparedPointLight],
    spot_lights: &[PreparedSpotLight],
    shadow: f32,
) -> Color {
    let mut illumination = Vec3::new(ambient.red, ambient.green, ambient.blue);
    for (index, light) in lights.iter().enumerate() {
        let lambert = normal.dot(light.direction).max(0.0);
        // Only the key directional light casts the shadow map; multiplying by
        // 1.0 keeps unshadowed frames byte-identical.
        let factor = if index == 0 { shadow } else { 1.0 };
        illumination += light.color * (light.intensity * lambert * factor);
    }
    for light in point_lights {
        let Some((direction, radiance)) = positional_radiance(
            position,
            light.position,
            light.color,
            light.intensity,
            light.range,
            None,
        ) else {
            continue;
        };
        let lambert = normal.dot(direction).max(0.0);
        illumination += radiance * lambert;
    }
    for light in spot_lights {
        let Some((direction, radiance)) = positional_radiance(
            position,
            light.position,
            light.color,
            light.intensity,
            light.range,
            Some((light.direction, light.cos_inner, light.cos_outer)),
        ) else {
            continue;
        };
        let lambert = normal.dot(direction).max(0.0);
        illumination += radiance * lambert;
    }
    Color::linear_rgba(
        base.red * illumination.x,
        base.green * illumination.y,
        base.blue * illumination.z,
        base.alpha,
    )
}

/// Cook-Torrance GGX specular with Smith visibility and Schlick fresnel,
/// mirrored term-for-term by the GPU shader.
#[allow(clippy::too_many_arguments)]
fn pbr_brdf(
    base: Vec3,
    f0: Vec3,
    normal: Vec3,
    view: Vec3,
    to_light: Vec3,
    light_cosine: f32,
    roughness: f32,
    metallic: f32,
) -> Vec3 {
    let half = (to_light + view).normalize_or_zero();
    let view_cosine = normal.dot(view).max(1.0e-4);
    let half_cosine = normal.dot(half).max(0.0);
    let view_half_cosine = view.dot(half).max(0.0);
    let alpha = roughness * roughness;
    let denominator = half_cosine * half_cosine * (alpha - 1.0) + 1.0;
    let distribution = alpha / (core::f32::consts::PI * denominator * denominator);
    let k = (roughness + 1.0) * (roughness + 1.0) / 8.0;
    let visibility_view = view_cosine / (view_cosine * (1.0 - k) + k);
    let visibility_light = light_cosine / (light_cosine * (1.0 - k) + k);
    let fresnel_power = (1.0 - view_half_cosine).powi(5);
    let fresnel = f0 + (Vec3::splat(1.0) - f0) * fresnel_power;
    let specular = fresnel * (distribution * visibility_view * visibility_light)
        / (4.0 * view_cosine * light_cosine + 1.0e-4);
    let diffuse = (Vec3::splat(1.0) - fresnel) * (1.0 - metallic);
    diffuse * base * (1.0 / core::f32::consts::PI) + specular
}

#[allow(clippy::too_many_arguments)]
fn shade_pbr(
    base: Color,
    normal: Vec3,
    position: Vec3,
    orthographic: bool,
    material: &Material,
    ambient: Color,
    lights: &[ShadingLight],
    point_lights: &[PreparedPointLight],
    spot_lights: &[PreparedSpotLight],
    shadow: f32,
) -> Color {
    let base_rgb = Vec3::new(base.red, base.green, base.blue);
    let metallic = material.metallic();
    let roughness = material.roughness().max(MIN_ROUGHNESS);
    let view = if orthographic {
        Vec3::Z
    } else {
        (-position).normalize_or_zero()
    };
    let f0 = Vec3::splat(DIELECTRIC_F0).lerp(base_rgb, metallic);
    let emissive = material.emissive();
    let ambient_rgb = Vec3::new(ambient.red, ambient.green, ambient.blue);
    let mut color = base_rgb * ambient_rgb * (1.0 - metallic)
        + Vec3::new(emissive.red, emissive.green, emissive.blue);
    // A roughness-attenuated ambient specular stands in for an environment
    // map, so metals keep a base-tinted sheen instead of going black between
    // analytic highlights.
    color += f0 * ambient_rgb * (1.0 - roughness);
    for (index, light) in lights.iter().enumerate() {
        let ndotl = normal.dot(light.direction).max(0.0);
        if ndotl <= 0.0 {
            continue;
        }
        let brdf = pbr_brdf(
            base_rgb,
            f0,
            normal,
            view,
            light.direction,
            ndotl,
            roughness,
            metallic,
        );
        let factor = if index == 0 { shadow } else { 1.0 };
        let radiance = light.color * (light.intensity * factor);
        color += brdf * radiance * ndotl;
    }
    for light in point_lights {
        let Some((direction, radiance)) = positional_radiance(
            position,
            light.position,
            light.color,
            light.intensity,
            light.range,
            None,
        ) else {
            continue;
        };
        let ndotl = normal.dot(direction).max(0.0);
        if ndotl <= 0.0 {
            continue;
        }
        let brdf = pbr_brdf(
            base_rgb, f0, normal, view, direction, ndotl, roughness, metallic,
        );
        color += brdf * radiance * ndotl;
    }
    for light in spot_lights {
        let Some((direction, radiance)) = positional_radiance(
            position,
            light.position,
            light.color,
            light.intensity,
            light.range,
            Some((light.direction, light.cos_inner, light.cos_outer)),
        ) else {
            continue;
        };
        let ndotl = normal.dot(direction).max(0.0);
        if ndotl <= 0.0 {
            continue;
        }
        let brdf = pbr_brdf(
            base_rgb, f0, normal, view, direction, ndotl, roughness, metallic,
        );
        color += brdf * radiance * ndotl;
    }
    Color::linear_rgba(color.x, color.y, color.z, base.alpha)
}

#[cfg(test)]
mod tests {
    use super::{Frame, RenderError, Renderer};
    use crate::camera::Camera;
    use crate::math::{Transform, Vec3};
    use crate::primitives;
    use crate::scene::{Color, Material, Scene};

    fn background() -> Color {
        Color::from_srgb8(10, 20, 30, 255)
    }

    fn unlit(red: u8, green: u8, blue: u8) -> Material {
        Material::new(Color::from_srgb8(red, green, blue, 255)).with_unlit(true)
    }

    fn render(scene: &Scene, camera: &Camera, size: u32) -> Renderer {
        let mut renderer = Renderer::new(size, size).expect("a valid test renderer");
        renderer.render(scene, camera);
        renderer
    }

    #[test]
    fn rejects_zero_dimensions() {
        assert_eq!(Renderer::new(0, 10).err(), Some(RenderError::ZeroDimension));
        assert_eq!(Renderer::new(10, 0).err(), Some(RenderError::ZeroDimension));
    }

    #[test]
    fn empty_scene_clears_to_the_background() {
        let scene = Scene::new().with_background(background());
        let renderer = render(&scene, &Camera::default(), 4);
        let expected = background().to_srgb8();
        for pixel in renderer.frame().pixels().as_chunks::<4>().0 {
            assert_eq!(*pixel, expected);
        }
    }

    #[test]
    fn near_instance_occludes_a_far_one_regardless_of_order() {
        let camera = Camera::new(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO);

        let mut scene = Scene::new();
        scene.add(
            primitives::cube(1.0),
            Transform::from_translation(Vec3::new(0.0, 0.0, 0.0)),
            unlit(255, 0, 0),
        );
        scene.add(
            primitives::cube(1.0),
            Transform::from_translation(Vec3::new(0.0, 0.0, -2.0)),
            unlit(0, 255, 0),
        );
        let renderer = render(&scene, &camera, 32);
        assert_eq!(renderer.frame().pixel(16, 16), Some([255, 0, 0, 255]));

        let mut reversed = Scene::new();
        reversed.add(
            primitives::cube(1.0),
            Transform::from_translation(Vec3::new(0.0, 0.0, -2.0)),
            unlit(0, 255, 0),
        );
        reversed.add(
            primitives::cube(1.0),
            Transform::from_translation(Vec3::ZERO),
            unlit(255, 0, 0),
        );
        let renderer = render(&reversed, &camera, 32);
        assert_eq!(renderer.frame().pixel(16, 16), Some([255, 0, 0, 255]));
    }

    #[test]
    fn back_faces_are_culled_unless_the_material_is_double_sided() {
        let camera = Camera::new(Vec3::new(0.0, -3.0, 0.0), Vec3::ZERO);
        let mut scene = Scene::new().with_background(background());
        scene.add(
            primitives::plane(10.0),
            Transform::IDENTITY,
            unlit(200, 100, 50),
        );

        let culled = render(&scene, &camera, 16);
        assert_eq!(culled.frame().pixel(8, 8), Some(background().to_srgb8()));

        let mut double_sided = Scene::new().with_background(background());
        double_sided.add(
            primitives::plane(10.0),
            Transform::IDENTITY,
            unlit(200, 100, 50).with_double_sided(true),
        );
        let visible = render(&double_sided, &camera, 16);
        assert_eq!(visible.frame().pixel(8, 8), Some([200, 100, 50, 255]));
    }

    #[test]
    fn lighting_is_brighter_toward_the_key_light() {
        let camera = Camera::new(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO);
        let mut scene = Scene::new()
            .with_background(background())
            .with_ambient(Color::linear_rgb(0.05, 0.05, 0.05));
        scene.clear_lights();
        scene.add_light(crate::scene::DirectionalLight::new(
            Vec3::new(0.0, 0.0, 1.0),
            Color::WHITE,
        ));
        scene.add(
            primitives::cube(1.0),
            Transform::IDENTITY,
            Material::new(Color::WHITE),
        );
        let renderer = render(&scene, &camera, 32);
        let center = renderer.frame().pixel(16, 16).expect("center is inside");
        assert!(center[0] > 200, "the front face should be lit: {center:?}");
    }

    #[test]
    fn rendering_is_deterministic() {
        let camera = Camera::new(Vec3::new(2.0, 2.0, 4.0), Vec3::ZERO);
        let mut scene = Scene::new();
        scene.add(
            primitives::sphere(1.0, 16, 8),
            Transform::IDENTITY,
            Material::new(Color::from_srgb8(220, 120, 40, 255)),
        );
        let first = render(&scene, &camera, 48);
        let second = render(&scene, &camera, 48);
        assert_eq!(first.frame(), second.frame());
    }

    #[test]
    fn clipping_survives_a_camera_inside_the_geometry() {
        let camera = Camera::new(Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0));
        let mut scene = Scene::new();
        scene.add(
            primitives::cube(4.0),
            Transform::IDENTITY,
            Material::new(Color::WHITE).with_double_sided(true),
        );
        let renderer = render(&scene, &camera, 32);
        assert_eq!(renderer.frame().width(), 32);
    }

    #[test]
    fn resize_preserves_the_requested_size() {
        let mut renderer = Renderer::new(4, 3).expect("valid renderer");
        assert_eq!(renderer.size(), (4, 3));
        renderer.resize(8, 6).expect("valid resize");
        assert_eq!(renderer.size(), (8, 6));
        assert_eq!(renderer.frame().pixels().len(), 8 * 6 * 4);
    }

    #[test]
    fn frame_pixel_access_is_bounds_checked() {
        let frame = Frame::allocate(2, 1).expect("valid frame");
        assert_eq!(frame.pixel(0, 0), Some([0, 0, 0, 0]));
        assert_eq!(frame.pixel(2, 0), None);
        assert_eq!(frame.pixel(0, 1), None);
    }

    #[test]
    fn emissive_material_glows_without_lights() {
        let camera = Camera::new(Vec3::new(0.0, 0.0, 3.0), Vec3::ZERO);
        let mut scene = Scene::new()
            .with_background(background())
            .with_ambient(Color::linear_rgb(0.0, 0.0, 0.0));
        scene.clear_lights();
        scene.add(
            primitives::cube(1.0),
            Transform::IDENTITY,
            Material::new(Color::BLACK).with_emissive(Color::from_srgb8(200, 40, 20, 255)),
        );
        let renderer = render(&scene, &camera, 32);
        assert_eq!(renderer.frame().pixel(16, 16), Some([200, 40, 20, 255]));
    }

    #[test]
    fn smooth_metal_adds_a_specular_highlight_over_lambert() {
        let camera = Camera::new(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO);
        let mut scene = Scene::new()
            .with_background(background())
            .with_ambient(Color::linear_rgb(0.05, 0.05, 0.05));
        scene.clear_lights();
        scene.add_light(
            crate::scene::DirectionalLight::new(Vec3::new(0.0, 0.0, 1.0), Color::WHITE)
                .with_intensity(0.5),
        );
        scene.add(
            primitives::sphere(1.0, 32, 16),
            Transform::IDENTITY,
            Material::new(Color::WHITE),
        );
        let lambert = render(&scene, &camera, 48);

        let mut metallic = scene.clone();
        metallic.clear_instances();
        metallic.add(
            primitives::sphere(1.0, 32, 16),
            Transform::IDENTITY,
            Material::new(Color::WHITE)
                .with_metallic(1.0)
                .with_roughness(0.1),
        );
        let specular = render(&metallic, &camera, 48);
        // At the sphere center the normal, view, and light align, so the GGX
        // highlight must outshine the diffuse term.
        let center_lambert = lambert.frame().pixel(24, 24).expect("center pixel");
        let center_specular = specular.frame().pixel(24, 24).expect("center pixel");
        assert!(
            center_specular[0] > center_lambert[0],
            "specular {center_specular:?} should beat lambert {center_lambert:?}"
        );
    }

    #[test]
    fn point_light_falls_off_with_distance_and_stops_at_range() {
        use crate::scene::PointLight;
        let camera = Camera::new(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO);
        let mut scene = Scene::new()
            .with_background(background())
            .with_ambient(Color::linear_rgb(0.0, 0.0, 0.0));
        scene.clear_lights();
        scene.add(
            primitives::cube(1.0),
            Transform::IDENTITY,
            Material::new(Color::WHITE),
        );
        let brightness = |scene: &Scene| {
            render(scene, &camera, 32)
                .frame()
                .pixel(16, 16)
                .expect("center pixel")[0]
        };

        let mut near = scene.clone();
        near.add_point_light(
            PointLight::new(Vec3::new(0.0, 0.0, 2.0), Color::WHITE).with_intensity(4.0),
        );
        let mut far = scene.clone();
        far.add_point_light(
            PointLight::new(Vec3::new(0.0, 0.0, 8.0), Color::WHITE).with_intensity(4.0),
        );
        let mut out_of_range = scene.clone();
        out_of_range.add_point_light(
            PointLight::new(Vec3::new(0.0, 0.0, 8.0), Color::WHITE)
                .with_intensity(4.0)
                .with_range(2.0),
        );
        assert!(brightness(&near) > brightness(&far));
        assert_eq!(brightness(&out_of_range), 0);
    }

    #[test]
    fn spot_light_only_lights_inside_its_cone() {
        use crate::scene::SpotLight;
        let camera = Camera::new(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO);
        let mut scene = Scene::new()
            .with_background(background())
            .with_ambient(Color::linear_rgb(0.0, 0.0, 0.0));
        scene.clear_lights();
        scene.add(
            primitives::cube(1.0),
            Transform::IDENTITY,
            Material::new(Color::WHITE),
        );
        let mut aimed = scene.clone();
        aimed.add_spot_light(
            SpotLight::new(Vec3::new(0.0, 0.0, 3.0), Vec3::NEG_Z, Color::WHITE)
                .with_intensity(6.0)
                .with_cone(0.2, 0.4),
        );
        let lit = render(&aimed, &camera, 32)
            .frame()
            .pixel(16, 16)
            .expect("center pixel");
        assert!(
            lit[0] > 100,
            "the aimed cone should light the face: {lit:?}"
        );

        let mut away = scene.clone();
        away.add_spot_light(
            SpotLight::new(Vec3::new(0.0, 0.0, 3.0), Vec3::Z, Color::WHITE)
                .with_intensity(6.0)
                .with_cone(0.2, 0.4),
        );
        let dark = render(&away, &camera, 32)
            .frame()
            .pixel(16, 16)
            .expect("center pixel");
        assert_eq!(dark, [0, 0, 0, 255]);
    }

    #[test]
    fn supersampling_antialiases_silhouette_edges() {
        let camera = Camera::new(Vec3::new(0.0, 0.0, 3.0), Vec3::ZERO);
        let mut scene = Scene::new().with_background(Color::from_srgb8(0, 0, 0, 255));
        scene.add(
            primitives::cube(1.0),
            Transform::IDENTITY,
            unlit(255, 255, 255),
        );
        let plain = render(&scene, &camera, 32);
        let mut smooth = Renderer::new(32, 32)
            .expect("valid renderer")
            .with_supersampling(2);
        smooth.render(&scene, &camera);
        assert_eq!(smooth.size(), (32, 32));
        assert_eq!(smooth.supersampling(), 2);
        assert_eq!(smooth.frame().pixels().len(), 32 * 32 * 4);
        assert_ne!(plain.frame(), smooth.frame());

        let partial = |frame: &Frame| {
            frame
                .pixels()
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[0] > 0 && pixel[0] < 255)
        };
        assert!(
            partial(smooth.frame()),
            "edges should hold partial coverage"
        );
        assert!(!partial(plain.frame()), "the direct path has hard edges");

        smooth.set_supersampling(1);
        smooth.render(&scene, &camera);
        assert_eq!(plain.frame(), smooth.frame());
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                smooth.set_supersampling(0);
            }))
            .is_err()
        );
    }

    #[test]
    fn linear_fog_blends_unlit_surfaces_toward_the_fog_color() {
        use crate::scene::Fog;
        let camera = Camera::new(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO);
        let mut scene = Scene::new().with_background(background());
        scene.add(
            primitives::cube(1.0),
            Transform::IDENTITY,
            unlit(255, 255, 255),
        );
        let clear = render(&scene, &camera, 32);
        assert_eq!(clear.frame().pixel(16, 16), Some([255, 255, 255, 255]));

        // The front face sits 4.5 units away; fog from 4 to 5 blends halfway.
        let fog_color = Color::from_srgb8(200, 40, 20, 255);
        let partial = render(
            &scene.clone().with_fog(Fog::linear(fog_color, 4.0, 5.0)),
            &camera,
            32,
        );
        let pixel = partial.frame().pixel(16, 16).expect("center pixel");
        assert!(
            pixel[0] < 255 && pixel[0] > 200 && pixel[2] < 255 && pixel[2] > 20,
            "a half blend should sit between white and the fog color: {pixel:?}"
        );

        // Fully fogged pixels reproduce the fog color exactly.
        let full = render(
            &scene.clone().with_fog(Fog::linear(fog_color, 0.0, 1.0)),
            &camera,
            32,
        );
        assert_eq!(full.frame().pixel(16, 16), Some(fog_color.to_srgb8()));
    }

    #[test]
    fn zero_density_exponential_fog_changes_nothing() {
        use crate::scene::Fog;
        let camera = Camera::new(Vec3::new(2.0, 2.0, 4.0), Vec3::ZERO);
        let mut scene = Scene::new();
        scene.add(
            primitives::sphere(1.0, 16, 8),
            Transform::IDENTITY,
            Material::new(Color::from_srgb8(220, 120, 40, 255)),
        );
        let plain = render(&scene, &camera, 32);
        let fogged = render(
            &scene
                .clone()
                .with_fog(Fog::exponential(Color::from_srgb8(90, 100, 120, 255), 0.0)),
            &camera,
            32,
        );
        assert_eq!(plain.frame(), fogged.frame());

        let dense = render(
            &scene.with_fog(Fog::exponential(Color::from_srgb8(90, 100, 120, 255), 10.0)),
            &camera,
            32,
        );
        assert_ne!(plain.frame(), dense.frame());
    }

    #[test]
    fn background_gradient_interpolates_sky_to_horizon() {
        let sky = Color::from_srgb8(40, 80, 160, 255);
        let horizon = Color::from_srgb8(220, 140, 60, 255);
        let scene = Scene::new().with_background_gradient(sky, horizon);
        let renderer = render(&scene, &Camera::default(), 4);
        for y in 0..4_u32 {
            #[allow(clippy::cast_precision_loss)]
            let t = (y as f32 + 0.5) / 4.0;
            let expected = Color::linear_rgba(
                sky.red + (horizon.red - sky.red) * t,
                sky.green + (horizon.green - sky.green) * t,
                sky.blue + (horizon.blue - sky.blue) * t,
                1.0,
            )
            .to_srgb8();
            assert_eq!(renderer.frame().pixel(0, y), Some(expected), "row {y}");
        }
    }

    #[test]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn shadow_map_darkens_the_ground_under_an_occluder() {
        let camera = Camera::new(Vec3::new(0.0, 7.0, 3.0), Vec3::new(0.5, 0.0, 0.0));
        let mut scene = Scene::new()
            .with_background(background())
            .with_ambient(Color::linear_rgb(0.1, 0.1, 0.1));
        scene.clear_lights();
        scene.add_light(crate::scene::DirectionalLight::new(
            Vec3::new(1.0, 1.0, 0.0),
            Color::WHITE,
        ));
        scene.add(
            primitives::plane(8.0),
            Transform::IDENTITY,
            Material::new(Color::WHITE),
        );
        scene.add(
            primitives::cube(1.0),
            Transform::from_translation(Vec3::new(1.5, 0.5, 0.0)),
            Material::new(Color::WHITE),
        );
        let lit = render(&scene, &camera, 64);
        let shadowed = render(&scene.clone().with_shadows(true), &camera, 64);

        // The cube top face projects along the light direction onto the ground
        // around x = 0.5, well inside the cast shadow.
        let project = |point: Vec3| -> (u32, u32) {
            let clip = camera.view_projection(1.0).transform_point(point);
            (
                ((clip.x / clip.w * 0.5 + 0.5) * 64.0) as u32,
                ((0.5 - clip.y / clip.w * 0.5) * 64.0) as u32,
            )
        };
        let (sx, sy) = project(Vec3::new(0.5, 0.0, 0.0));
        let lit_pixel = lit.frame().pixel(sx, sy).expect("shadow pixel");
        let shadow_pixel = shadowed.frame().pixel(sx, sy).expect("shadow pixel");
        assert!(
            shadow_pixel[0] < lit_pixel[0],
            "the cast shadow should darken the ground: {shadow_pixel:?} vs {lit_pixel:?}"
        );

        let (fx, fy) = project(Vec3::new(-2.5, 0.0, 0.0));
        assert_eq!(
            lit.frame().pixel(fx, fy),
            shadowed.frame().pixel(fx, fy),
            "ground far from the occluder stays unchanged"
        );
    }

    #[test]
    fn shadows_stay_off_without_instances_or_lights() {
        let scene = Scene::new().with_shadows(true);
        assert!(scene.shadow_view_projection().is_none());
        let mut scene = Scene::new().with_shadows(true);
        scene.clear_lights();
        scene.add(
            primitives::cube(1.0),
            Transform::IDENTITY,
            Material::new(Color::WHITE),
        );
        assert!(scene.shadow_view_projection().is_none());
        let renderer = render(&scene, &Camera::default(), 16);
        assert_eq!(renderer.frame().width(), 16);
    }

    #[test]
    fn textured_material_samples_base_color_texture() {
        use crate::texture::{FilterMode, Sampler, Texture};
        use std::sync::Arc;

        // Left half red, right half blue.
        let texture = Arc::new(
            Texture::from_rgba8(2, 1, vec![255, 0, 0, 255, 0, 0, 255, 255])
                .expect("valid texture")
                .with_sampler(Sampler::new().with_filter(FilterMode::Nearest)),
        );
        let camera = Camera::new(Vec3::new(0.0, 0.0, 3.0), Vec3::ZERO);
        let mut scene = Scene::new().with_background(background());
        scene.add(
            primitives::cube(2.0),
            Transform::IDENTITY,
            Material::new(Color::WHITE)
                .with_base_color_texture(texture)
                .with_unlit(true),
        );
        let renderer = render(&scene, &camera, 64);
        let left = renderer.frame().pixel(20, 32).expect("left pixel");
        let right = renderer.frame().pixel(44, 32).expect("right pixel");
        assert!(
            left[0] > 200 && left[2] < 20,
            "left should be red: {left:?}"
        );
        assert!(
            right[2] > 200 && right[0] < 20,
            "right should be blue: {right:?}"
        );
    }

    #[test]
    fn orthographic_camera_renders_equal_sizes_at_different_depths() {
        let camera = Camera::orthographic(Vec3::new(0.0, 0.0, 10.0), Vec3::ZERO, 4.0);
        let mut scene = Scene::new().with_background(background());
        let red = Color::from_srgb8(220, 40, 40, 255);
        let blue = Color::from_srgb8(40, 80, 220, 255);
        scene.add(
            primitives::cube(1.0),
            Transform::from_translation(Vec3::new(-1.0, 0.0, 2.0)),
            Material::new(red).with_unlit(true),
        );
        scene.add(
            primitives::cube(1.0),
            Transform::from_translation(Vec3::new(1.0, 0.0, -4.0)),
            Material::new(blue).with_unlit(true),
        );
        let renderer = render(&scene, &camera, 64);
        let red_pixels = (0..64)
            .filter(|&x| renderer.frame().pixel(x, 32) == Some(red.to_srgb8()))
            .count();
        let blue_pixels = (0..64)
            .filter(|&x| renderer.frame().pixel(x, 32) == Some(blue.to_srgb8()))
            .count();
        assert_eq!(red_pixels, 16);
        assert_eq!(blue_pixels, 16);
    }

    #[test]
    fn transparent_surfaces_blend_back_to_front_over_opaque_geometry() {
        let camera = Camera::new(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO);
        let mut scene = Scene::new().with_background(background());
        let opaque_blue = Color::from_srgb8(0, 0, 255, 255);
        let translucent_red = Color::linear_rgba(1.0, 0.0, 0.0, 0.5);
        // Add transparent first and opaque second to verify pass separation.
        scene.add(
            primitives::cube(1.5),
            Transform::from_translation(Vec3::new(0.0, 0.0, 1.0)),
            Material::new(translucent_red).with_unlit(true),
        );
        scene.add(
            primitives::cube(2.0),
            Transform::from_translation(Vec3::new(0.0, 0.0, -1.0)),
            Material::new(opaque_blue).with_unlit(true),
        );
        let renderer = render(&scene, &camera, 32);
        let center = renderer.frame().pixel(16, 16).expect("center pixel");
        // Both red and blue channels should be visibly blended (linear 0.5 each -> ~188 sRGB).
        assert!(
            center[0] > 150 && center[2] > 150 && center[1] < 20,
            "expected blended purple pixel, got {center:?}"
        );
    }

    #[test]
    fn alpha_cutout_discards_transparent_texels_and_keeps_opaque_ones() {
        use crate::texture::{FilterMode, Sampler, Texture};
        use std::sync::Arc;

        // Left texel alpha = 0 (discarded), right texel alpha = 255 (kept).
        let texture = Arc::new(
            Texture::from_rgba8(2, 1, vec![255, 0, 0, 0, 0, 255, 0, 255])
                .expect("valid texture")
                .with_sampler(Sampler::new().with_filter(FilterMode::Nearest)),
        );
        let camera = Camera::new(Vec3::new(0.0, 0.0, 3.0), Vec3::ZERO);
        let bg = Color::from_srgb8(20, 30, 40, 255);
        let mut scene = Scene::new().with_background(bg);
        scene.add(
            primitives::cube(2.0),
            Transform::IDENTITY,
            Material::new(Color::WHITE)
                .with_base_color_texture(texture)
                .with_alpha_cutoff(0.5)
                .with_unlit(true),
        );
        let renderer = render(&scene, &camera, 64);
        let left = renderer.frame().pixel(20, 32).expect("left pixel");
        let right = renderer.frame().pixel(44, 32).expect("right pixel");
        assert_eq!(left, bg.to_srgb8(), "cutout texel should reveal background");
        assert!(
            right[1] > 200 && right[0] < 20,
            "opaque texel should render green: {right:?}"
        );
    }

    #[test]
    fn line_segments_render_and_respect_depth() {
        use crate::scene::LineList;

        let camera = Camera::new(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO);
        let red = Color::from_srgb8(240, 40, 40, 255);
        let mut scene = Scene::new().with_background(background()).with_line(
            Vec3::new(-1.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            red,
        );
        let renderer = render(&scene, &camera, 64);
        let center = renderer.frame().pixel(32, 32).expect("center pixel");
        assert_eq!(center, red.to_srgb8(), "line should draw through center");

        // An opaque cube in front of the line should occlude it.
        let blue = Color::from_srgb8(40, 80, 230, 255);
        scene.add(
            primitives::cube(1.0),
            Transform::from_translation(Vec3::new(0.0, 0.0, 1.5)),
            Material::new(blue).with_unlit(true),
        );
        let occluded = render(&scene, &camera, 64);
        assert_eq!(occluded.frame().pixel(32, 32), Some(blue.to_srgb8()));

        // Helper builders generate expected segment counts.
        assert_eq!(LineList::axes(1.0).segments().len(), 3);
        assert_eq!(LineList::grid(4.0, 4, Color::WHITE).segments().len(), 10);
        assert_eq!(
            LineList::bounds(
                primitives::cube(1.0).bounds(),
                Transform::IDENTITY,
                Color::WHITE
            )
            .segments()
            .len(),
            12
        );
        assert_eq!(
            LineList::wireframe(&primitives::plane(1.0), Transform::IDENTITY, Color::WHITE)
                .segments()
                .len(),
            6
        );
    }

    #[test]
    fn vertex_color_interpolates_and_multiplies_with_material() {
        use crate::mesh::{Mesh, Vertex};
        let mesh = Mesh::new(
            vec![
                Vertex::new(Vec3::new(-1.0, -1.0, 0.0), Vec3::Z)
                    .with_color(Color::linear_rgb(1.0, 0.0, 0.0)),
                Vertex::new(Vec3::new(1.0, -1.0, 0.0), Vec3::Z)
                    .with_color(Color::linear_rgb(0.0, 1.0, 0.0)),
                Vertex::new(Vec3::new(0.0, 1.0, 0.0), Vec3::Z)
                    .with_color(Color::linear_rgb(0.0, 0.0, 1.0)),
            ],
            vec![0, 1, 2],
        )
        .expect("valid triangle");
        let camera = Camera::new(Vec3::new(0.0, 0.0, 3.0), Vec3::ZERO);
        let mut scene = Scene::new().with_background(background());
        scene.add(
            mesh,
            Transform::IDENTITY,
            Material::new(Color::WHITE).with_unlit(true),
        );
        let renderer = render(&scene, &camera, 64);
        let center = renderer.frame().pixel(32, 36).expect("center pixel");
        // Centroid mixes all three RGB channels evenly.
        assert!(
            center[0] > 80 && center[1] > 80 && center[2] > 80,
            "{center:?}"
        );
    }

    #[test]
    fn texture_array_and_mipmaps_select_layer_and_downsample() {
        use crate::math::Vec2;
        use crate::mesh::{Mesh, Vertex};
        use crate::texture::{FilterMode, MipmapMode, Sampler, Texture, TextureArray};
        use std::sync::Arc;

        // 4x4 checkerboard on layer 0, solid green on layer 1.
        let mut checker = Vec::with_capacity(4 * 4 * 4);
        for y in 0..4 {
            for x in 0..4 {
                let c = if (x + y) % 2 == 0 { 255 } else { 0 };
                checker.extend_from_slice(&[c, c, c, 255]);
            }
        }
        let layer0 = Texture::from_rgba8(4, 4, checker)
            .expect("valid layer 0")
            .with_mipmaps();
        assert_eq!(layer0.mip_level_count(), 3); // 4x4 -> 2x2 -> 1x1
        let mip_avg = layer0.sample_lod(Vec2::new(0.5, 0.5), 2.0);
        assert!(
            (mip_avg.red - 0.5).abs() < 0.05,
            "1x1 mip of black/white checkerboard should average to 0.5 in linear light, got {}",
            mip_avg.red
        );

        let layer1 = Texture::from_rgba8(4, 4, [0, 255, 0, 255].repeat(16))
            .expect("valid layer 1")
            .with_mipmaps();
        let array = Arc::new(
            TextureArray::new(vec![layer0, layer1])
                .expect("valid array")
                .with_sampler(
                    Sampler::new()
                        .with_filter(FilterMode::Nearest)
                        .with_mipmap(MipmapMode::Linear),
                ),
        );

        let quad = Mesh::new(
            vec![
                Vertex::new(Vec3::new(-1.0, -1.0, 0.0), Vec3::Z)
                    .with_uv(Vec2::new(0.0, 1.0))
                    .with_texture_layer(1),
                Vertex::new(Vec3::new(1.0, -1.0, 0.0), Vec3::Z)
                    .with_uv(Vec2::new(1.0, 1.0))
                    .with_texture_layer(1),
                Vertex::new(Vec3::new(1.0, 1.0, 0.0), Vec3::Z)
                    .with_uv(Vec2::new(1.0, 0.0))
                    .with_texture_layer(1),
                Vertex::new(Vec3::new(-1.0, 1.0, 0.0), Vec3::Z)
                    .with_uv(Vec2::new(0.0, 0.0))
                    .with_texture_layer(1),
            ],
            vec![0, 1, 2, 0, 2, 3],
        )
        .expect("valid quad");

        let camera = Camera::new(Vec3::new(0.0, 0.0, 3.0), Vec3::ZERO);
        let mut scene = Scene::new().with_background(background());
        scene.add(
            quad,
            Transform::IDENTITY,
            Material::new(Color::WHITE)
                .with_base_color_texture_array(array)
                .with_unlit(true),
        );
        let renderer = render(&scene, &camera, 32);
        let center = renderer.frame().pixel(16, 16).expect("center");
        assert!(
            center[1] > 240 && center[0] < 10 && center[2] < 10,
            "{center:?}"
        );
    }

    #[test]
    fn frustum_culling_skips_instances_behind_the_camera() {
        let camera = Camera::new(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO);
        let frustum = camera.frustum(1.0);
        let cube = primitives::cube(1.0);
        assert!(frustum.intersects_transformed_bounds(cube.bounds(), Transform::IDENTITY));
        assert!(!frustum.intersects_transformed_bounds(
            cube.bounds(),
            Transform::from_translation(Vec3::new(0.0, 0.0, 20.0)),
        ));
        assert!(!frustum.intersects_transformed_bounds(
            cube.bounds(),
            Transform::from_translation(Vec3::new(50.0, 0.0, 0.0)),
        ));
    }

    #[test]
    fn skybox_cubemap_renders_facing_face() {
        use crate::texture::{Cubemap, Texture};
        use std::sync::Arc;

        let solid = |r: u8, g: u8, b: u8| {
            Texture::from_rgba8(2, 2, [r, g, b, 255].repeat(4)).expect("face")
        };
        let cubemap = Arc::new(
            Cubemap::new([
                solid(255, 0, 0),   // +X
                solid(0, 255, 0),   // -X
                solid(255, 255, 0), // +Y
                solid(255, 0, 255), // -Y
                solid(0, 255, 255), // +Z
                solid(30, 90, 240), // -Z
            ])
            .expect("valid cubemap"),
        );
        let scene = Scene::new().with_skybox(cubemap);
        let camera = Camera::new(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO);
        let renderer = render(&scene, &camera, 16);
        let center = renderer.frame().pixel(8, 8).expect("center");
        assert_eq!(center, [30, 90, 240, 255]);
    }

    #[test]
    fn cascaded_shadows_produce_ordered_splits_and_darken_ground() {
        let camera = Camera::new(Vec3::new(0.0, 7.0, 3.0), Vec3::new(0.5, 0.0, 0.0));
        let mut scene = Scene::new()
            .with_background(background())
            .with_ambient(Color::linear_rgb(0.1, 0.1, 0.1))
            .with_shadow_config(crate::scene::ShadowConfig::cascaded(3, 40.0));
        scene.clear_lights();
        scene.add_light(crate::scene::DirectionalLight::new(
            Vec3::new(1.0, 1.0, 0.0),
            Color::WHITE,
        ));
        scene.add(
            primitives::plane(8.0),
            Transform::IDENTITY,
            Material::new(Color::WHITE),
        );
        scene.add(
            primitives::cube(1.0),
            Transform::from_translation(Vec3::new(1.5, 0.5, 0.0)),
            Material::new(Color::WHITE),
        );
        let cascades = scene.shadow_cascades(camera, 1.0);
        assert_eq!(cascades.len(), 3);
        assert!(cascades[0].split_depth < cascades[1].split_depth);
        assert!(cascades[1].split_depth < cascades[2].split_depth);

        let lit = render(&scene.clone().with_shadows(false), &camera, 64);
        let shadowed = render(&scene, &camera, 64);
        let clip = camera
            .view_projection(1.0)
            .transform_point(Vec3::new(0.5, 0.0, 0.0));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let sx = ((clip.x / clip.w * 0.5 + 0.5) * 64.0) as u32;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let sy = ((0.5 - clip.y / clip.w * 0.5) * 64.0) as u32;
        assert!(
            shadowed.frame().pixel(sx, sy).unwrap()[0] < lit.frame().pixel(sx, sy).unwrap()[0],
            "cascaded shadow should darken the ground"
        );
    }

    #[test]
    fn multithreaded_render_is_bit_identical_to_single_threaded() {
        use crate::texture::{Cubemap, Texture};
        use std::sync::Arc;

        let solid = |r: u8, g: u8, b: u8| {
            Texture::from_rgba8(2, 2, [r, g, b, 255].repeat(4)).expect("face")
        };
        let cubemap = Arc::new(
            Cubemap::new([
                solid(200, 60, 40),
                solid(40, 200, 60),
                solid(60, 120, 220),
                solid(40, 40, 50),
                solid(180, 160, 60),
                solid(50, 90, 180),
            ])
            .expect("cubemap"),
        );
        let mut scene = Scene::new()
            .with_skybox(cubemap)
            .with_shadow_config(crate::scene::ShadowConfig::cascaded(3, 30.0))
            .with_fog(crate::scene::Fog::linear(
                Color::from_srgb8(40, 50, 70, 255),
                4.0,
                16.0,
            ));
        scene.add(
            primitives::plane(8.0),
            Transform::IDENTITY,
            Material::new(Color::from_srgb8(180, 180, 180, 255)),
        );
        scene.add(
            primitives::cube(1.2),
            Transform::from_translation(Vec3::new(-0.8, 0.6, 0.0)),
            Material::new(Color::from_srgb8(230, 120, 40, 255))
                .with_metallic(0.4)
                .with_roughness(0.35),
        );
        scene.add(
            primitives::sphere(0.8, 12, 8),
            Transform::from_translation(Vec3::new(0.9, 0.8, 0.5)),
            Material::new(Color::from_srgb8(60, 180, 240, 140)),
        );
        scene.add_line(
            Vec3::new(-2.0, 0.1, -2.0),
            Vec3::new(2.0, 1.5, 2.0),
            Color::WHITE,
        );
        let camera = Camera::new(Vec3::new(3.0, 3.5, 5.0), Vec3::new(0.0, 0.5, 0.0));

        let mut single = Renderer::new(96, 64)
            .expect("renderer")
            .with_supersampling(2)
            .with_threads(1);
        single.render(&scene, &camera);

        let mut parallel = Renderer::new(96, 64)
            .expect("renderer")
            .with_supersampling(2)
            .with_threads(4);
        parallel.render(&scene, &camera);

        assert_eq!(single.frame(), parallel.frame());
        assert_eq!(parallel.threads(), 4);

        let auto = Renderer::new(16, 16).expect("renderer").with_threads(0);
        assert!(auto.threads() >= 1);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn cast_and_receive_shadow_flags_control_occluders_and_receivers() {
        let camera = Camera::new(Vec3::new(0.0, 7.0, 3.0), Vec3::new(0.5, 0.0, 0.0));
        let build_scene = |ground_mat: Material,
                           ground_recv_inst: bool,
                           cube_mat: Material,
                           cube_cast_inst: bool| {
            let mut scene = Scene::new()
                .with_background(background())
                .with_ambient(Color::linear_rgb(0.1, 0.1, 0.1))
                .with_shadows(true);
            scene.clear_lights();
            scene.add_light(crate::scene::DirectionalLight::new(
                Vec3::new(1.0, 1.0, 0.0),
                Color::WHITE,
            ));
            scene.add_instance(
                crate::scene::Instance::new(primitives::plane(8.0), ground_mat)
                    .with_cast_shadows(false)
                    .with_receive_shadows(ground_recv_inst),
            );
            scene.add_instance(
                crate::scene::Instance::new(primitives::cube(1.0), cube_mat)
                    .with_transform(Transform::from_translation(Vec3::new(1.5, 0.5, 0.0)))
                    .with_cast_shadows(cube_cast_inst),
            );
            scene
        };

        let clip = camera
            .view_projection(1.0)
            .transform_point(Vec3::new(0.5, 0.0, 0.0));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let sx = ((clip.x / clip.w * 0.5 + 0.5) * 64.0) as u32;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let sy = ((0.5 - clip.y / clip.w * 0.5) * 64.0) as u32;

        let baseline_lit = render(
            &build_scene(
                Material::new(Color::WHITE),
                true,
                Material::new(Color::WHITE),
                true,
            )
            .with_shadows(false),
            &camera,
            64,
        )
        .frame()
        .pixel(sx, sy)
        .unwrap()[0];

        let shadowed = render(
            &build_scene(
                Material::new(Color::WHITE),
                true,
                Material::new(Color::WHITE),
                true,
            ),
            &camera,
            64,
        )
        .frame()
        .pixel(sx, sy)
        .unwrap()[0];
        assert!(
            shadowed < baseline_lit,
            "baseline caster should cast shadow"
        );

        // Material cast_shadows = false skips shadow pass when no caster remains.
        let no_cast_mat = build_scene(
            Material::new(Color::WHITE),
            true,
            Material::new(Color::WHITE).with_cast_shadows(false),
            true,
        );
        assert!(no_cast_mat.shadow_view_projection().is_none());
        assert_eq!(
            render(&no_cast_mat, &camera, 64)
                .frame()
                .pixel(sx, sy)
                .unwrap()[0],
            baseline_lit
        );

        // Instance cast_shadows = false prevents casting.
        let no_cast_inst = build_scene(
            Material::new(Color::WHITE),
            true,
            Material::new(Color::WHITE),
            false,
        );
        assert!(no_cast_inst.shadow_view_projection().is_none());
        assert_eq!(
            render(&no_cast_inst, &camera, 64)
                .frame()
                .pixel(sx, sy)
                .unwrap()[0],
            baseline_lit
        );

        // Material receive_shadows = false ignores shadow map.
        let no_recv_mat = build_scene(
            Material::new(Color::WHITE).with_receive_shadows(false),
            true,
            Material::new(Color::WHITE),
            true,
        );
        assert_eq!(
            render(&no_recv_mat, &camera, 64)
                .frame()
                .pixel(sx, sy)
                .unwrap()[0],
            baseline_lit
        );

        // Instance receive_shadows = false ignores shadow map (also check multithreaded).
        let no_recv_inst = build_scene(
            Material::new(Color::WHITE),
            false,
            Material::new(Color::WHITE),
            true,
        );
        let mut parallel = Renderer::new(64, 64).expect("renderer").with_threads(2);
        parallel.render(&no_recv_inst, &camera);
        assert_eq!(parallel.frame().pixel(sx, sy).unwrap()[0], baseline_lit);
    }

    #[test]
    fn baked_shading_uses_vertex_color_fog_and_optional_shadows_without_dynamic_lights() {
        use crate::mesh::{Mesh, Vertex};
        let baked_color = Color::from_srgb8(180, 120, 60, 255);
        let quad = Mesh::new(
            vec![
                Vertex::new(Vec3::new(-4.0, 0.0, -4.0), Vec3::Y).with_color(baked_color),
                Vertex::new(Vec3::new(-4.0, 0.0, 4.0), Vec3::Y).with_color(baked_color),
                Vertex::new(Vec3::new(4.0, 0.0, 4.0), Vec3::Y).with_color(baked_color),
                Vertex::new(Vec3::new(4.0, 0.0, -4.0), Vec3::Y).with_color(baked_color),
            ],
            vec![0, 1, 2, 0, 2, 3],
        )
        .expect("quad");

        let camera = Camera::new(Vec3::new(0.0, 7.0, 3.0), Vec3::new(0.5, 0.0, 0.0));
        let mut scene = Scene::new()
            .with_background(background())
            .with_ambient(Color::linear_rgb(0.2, 0.2, 0.2));
        scene.clear_lights();
        // A very bright point light that would blow out Lambert/PBR, but Baked ignores it.
        scene.add_point_light(
            crate::scene::PointLight::new(Vec3::new(0.5, 1.0, 0.0), Color::WHITE)
                .with_intensity(20.0)
                .with_range(10.0),
        );
        scene.add(
            quad.clone(),
            Transform::IDENTITY,
            Material::baked(Color::WHITE).with_receive_shadows(false),
        );

        let clip = camera
            .view_projection(1.0)
            .transform_point(Vec3::new(0.5, 0.0, 0.0));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let sx = ((clip.x / clip.w * 0.5 + 0.5) * 64.0) as u32;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let sy = ((0.5 - clip.y / clip.w * 0.5) * 64.0) as u32;

        let unshadowed = render(&scene, &camera, 64).frame().pixel(sx, sy).unwrap();
        assert_eq!(unshadowed, [180, 120, 60, 255]);

        // Fog still blends over Baked surfaces.
        let fogged = render(
            &scene
                .clone()
                .with_fog(crate::scene::Fog::linear(Color::WHITE, 0.0, 20.0)),
            &camera,
            64,
        )
        .frame()
        .pixel(sx, sy)
        .unwrap();
        assert!(fogged[0] > unshadowed[0] && fogged[2] > unshadowed[2]);

        // With shadows + receive_shadows(true), an occluder darkens Baked toward ambient.
        let mut shadowed_scene = Scene::new()
            .with_background(background())
            .with_ambient(Color::linear_rgb(0.2, 0.2, 0.2))
            .with_shadows(true);
        shadowed_scene.clear_lights();
        shadowed_scene.add_light(crate::scene::DirectionalLight::new(
            Vec3::new(1.0, 1.0, 0.0),
            Color::WHITE,
        ));
        shadowed_scene.add_instance(
            crate::scene::Instance::new(quad, Material::baked(Color::WHITE))
                .with_cast_shadows(false),
        );
        shadowed_scene.add(
            primitives::cube(1.0),
            Transform::from_translation(Vec3::new(1.5, 0.5, 0.0)),
            Material::new(Color::WHITE),
        );
        let shadowed = render(&shadowed_scene, &camera, 64)
            .frame()
            .pixel(sx, sy)
            .unwrap();
        assert!(
            shadowed[0] < unshadowed[0] && shadowed[0] > 0,
            "baked shadow should darken toward ambient without going black: {shadowed:?}"
        );
    }

    #[test]
    fn material_uv_scroll_and_sway_animate_with_scene_time() {
        use crate::math::Vec2;
        use crate::texture::{Sampler, Texture, WrapMode};
        use std::sync::Arc;

        // Left half red, right half blue (2x1 repeating texture).
        let tex = Arc::new(
            Texture::from_rgba8(2, 1, vec![220, 30, 30, 255, 30, 30, 220, 255])
                .expect("2x1 texture")
                .with_sampler(Sampler::new().with_wrap(WrapMode::Repeat)),
        );
        let mat = Material::new(Color::WHITE)
            .with_base_color_texture(tex)
            .with_unlit(true)
            .with_uv_scroll(Vec2::new(0.5, 0.0));
        let camera = Camera::new(Vec3::new(0.0, 0.0, 2.5), Vec3::ZERO);
        let quad = crate::mesh::Mesh::new(
            vec![
                crate::mesh::Vertex::new(Vec3::new(-1.0, -1.0, 0.0), Vec3::Z)
                    .with_uv(Vec2::new(0.25, 0.5)),
                crate::mesh::Vertex::new(Vec3::new(1.0, -1.0, 0.0), Vec3::Z)
                    .with_uv(Vec2::new(0.25, 0.5)),
                crate::mesh::Vertex::new(Vec3::new(1.0, 1.0, 0.0), Vec3::Z)
                    .with_uv(Vec2::new(0.25, 0.5)),
                crate::mesh::Vertex::new(Vec3::new(-1.0, 1.0, 0.0), Vec3::Z)
                    .with_uv(Vec2::new(0.25, 0.5)),
            ],
            vec![0, 1, 2, 0, 2, 3],
        )
        .expect("quad");

        let mut scene = Scene::new().with_background(background()).with_time(0.0);
        scene.add(quad.clone(), Transform::IDENTITY, mat);
        let p0 = render(&scene, &camera, 32).frame().pixel(16, 16).unwrap();
        scene.set_time(1.0); // uv.x shifts from 0.25 (red) to 0.75 (blue)
        let p1 = render(&scene, &camera, 32).frame().pixel(16, 16).unwrap();
        assert!(p0[0] > p0[2], "t=0 should sample red texel: {p0:?}");
        assert!(p1[2] > p1[0], "t=1 should scroll to blue texel: {p1:?}");

        // Sway shifts vertex world position smoothly with scene time.
        let sway_mat = Material::new(Color::WHITE).with_sway(0.25, 2.0);
        let pos0 = sway_mat.apply_sway(Vec3::new(1.0, 2.0, 3.0), 0.0);
        let pos1 = sway_mat.apply_sway(Vec3::new(1.0, 2.0, 3.0), 1.0);
        assert_ne!(pos0.x, pos1.x);
        assert_eq!(pos0.y, 2.0);
    }

    #[test]
    fn billboards_and_particles_face_camera_and_render() {
        use crate::math::Vec2;
        use crate::particles::{Particle, ParticleSystem};
        use crate::scene::{Billboard, BillboardMode};

        // Camera orbiting at an angle still sees a spherical billboard head-on.
        let camera = Camera::new(Vec3::new(3.0, 2.0, 3.0), Vec3::ZERO);
        let mut particles = ParticleSystem::new(4);
        let mut p = Particle::new(Vec3::ZERO, Vec3::ZERO, 2.0);
        p.size_start = Vec2::new(1.5, 1.5);
        p.size_end = Vec2::new(1.5, 1.5);
        p.color_start = Color::from_srgb8(40, 220, 90, 255);
        p.color_end = Color::from_srgb8(40, 220, 90, 255);
        particles.spawn(p);

        let mut scene = Scene::new().with_background(background()).with_billboard(
            Billboard::new(
                Vec3::new(0.0, 0.0, 0.0),
                Vec2::new(0.5, 0.5),
                Color::from_srgb8(240, 60, 60, 255),
            )
            .with_mode(BillboardMode::CylindricalY),
        );
        scene.clear_billboards();
        scene.add_particles(&particles);
        let frame = render(&scene, &camera, 48);
        let center = frame.frame().pixel(24, 24).unwrap();
        assert!(
            center[1] > 180 && center[0] < 80,
            "particle billboard should paint green at center: {center:?}"
        );
        let stats = frame.last_stats();
        assert_eq!(stats.billboards_drawn, 1);
        assert_eq!(stats.triangles_drawn, 2);
    }

    #[test]
    fn cubex_assets_are_send_and_sync_for_background_loading() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<crate::mesh::Mesh>();
        assert_send_sync::<crate::mesh::CompactVertex>();
        assert_send_sync::<crate::texture::Texture>();
        assert_send_sync::<crate::texture::TextureArray>();
        assert_send_sync::<crate::texture::Cubemap>();
        assert_send_sync::<Scene>();
    }
}
