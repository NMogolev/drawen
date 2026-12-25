//! Vulkan display-list renderer for Drawen, built on [`ember`].
//!
//! This is the experimental Vulkan counterpart of `drawen-wgpu`: it executes
//! the same backend-neutral [`DisplayList`] with the same shape SDF shader,
//! the same premultiplied-linear color pipeline, and the same retained
//! offscreen frame with damage-limited repaints. Presentation copies the
//! retained frame straight into the swapchain image — no blit shader.
//!
//! Milestone 3 executes shapes: fills, rounded fills, strokes, shadows,
//! clips, transforms, and save/restore. Milestone 4 adds raster images and
//! text through a shared textured-quad pipeline. Milestone 5 adds registered
//! external textures (the zero-copy interop seam for browser surfaces and
//! other GPU producers); media frames already arrive as raster images.
//! [`WindowRenderer`] binds the executor to a native window through an ember
//! swapchain, mirroring the surface-facing shape of `drawen-wgpu`.
//! `CubeX` stays off the road until it matures. Unsupported commands return
//! [`Error::UnsupportedCommand`] rather than rendering something approximate.
//!
//! Like ember, the renderer is single-threaded: keep it on the UI thread.

mod error;
mod image_cache;
mod pipeline;
mod prepare;
mod text_atlas;
mod text_bitmap;
mod window;

use std::collections::HashMap;
use std::sync::Arc;

use ash::vk::{self, Handle};
use drawen_core::Affine;
use drawen_render::{DisplayList, FrameDamage, TextureId};
use ember::{
    AddressMode, Buffer, BufferUsage, Context, FRAMES_IN_FLIGHT, Filter, Memory, MipmapMode,
    PipelineCache, SamplerCache, SamplerDesc, StagingRing, Texture, TextureUsage,
};

pub use ember::PresentStatus;
pub use error::{Error, Result};
pub use window::WindowRenderer;

/// The ember crate this renderer is built on, re-exported so applications can
/// create textures and samplers on the same device without a direct dependency.
pub use ember;

use image_cache::ImageCache;
use pipeline::Pipelines;
use prepare::{
    BackdropInstance, GradientInstance, LayerInstance, PreparedBackdrop, PreparedFrame,
    PreparedOperation, QuadInstance, Scissor, ShapeInstance,
};
use text_atlas::TextAtlasCache;
use text_bitmap::TextBitmapCache;

/// A snapshot of renderer activity and buffer occupancy.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RendererStats {
    /// Frames rasterized into the retained target.
    pub rasterized_frames: u64,
    /// Frames skipped because damage was empty or unchanged.
    pub skipped_frames: u64,
    /// Capacity of the persistent vertex buffer in bytes.
    pub vertex_buffer_bytes: u64,
    /// Capacity of the persistent readback buffer in bytes.
    pub readback_buffer_bytes: u64,
    /// Vertices recorded by the most recent rasterized frame.
    pub last_vertices: usize,
    /// Scissored draws issued by the most recent rasterized frame.
    pub last_draws: usize,
    /// Live raster-image texture bytes in the LRU cache.
    pub raster_image_bytes: u64,
    /// Retired-texture pool bytes awaiting reuse or trimming.
    pub texture_pool_bytes: u64,
    /// Bytes held by the single oversized-image slot.
    pub oversized_image_bytes: u64,
    /// Cumulative raster-image texture uploads (cache misses).
    pub raster_image_uploads: u64,
    /// Cumulative raster-image evictions from the LRU cache.
    pub raster_image_evictions: u64,
    /// Cumulative reuses of a retired pooled texture instead of a new allocation.
    pub raster_image_pool_reuses: u64,
    /// Capacity of the persistent textured-quad vertex buffer in bytes.
    pub quad_buffer_bytes: u64,
    /// Capacity of the persistent gradient vertex buffer in bytes.
    pub gradient_buffer_bytes: u64,
    /// Capacity of the persistent layer-composite vertex buffer in bytes.
    pub layer_buffer_bytes: u64,
    /// Offscreen layer-target texture bytes held by the pool.
    pub layer_target_bytes: u64,
    /// Distinct gradient stop lists currently cached as ramp textures.
    pub gradient_ramp_entries: usize,
    /// CPU-side ramp pixels retained by the gradient ramp cache.
    pub gradient_ramp_bytes: usize,
    /// CPU-composed text bitmap bytes retained by the LRU cache.
    pub text_bitmap_bytes: u64,
    /// Distinct text bitmaps currently cached.
    pub text_bitmap_entries: usize,
    /// GPU glyph atlas bytes (zero until the first text frame).
    pub text_atlas_bytes: u64,
    /// Distinct glyph placements resident in the atlas.
    pub text_atlas_entries: usize,
    /// Cumulative atlas region uploads, hits, and evictions.
    pub text_atlas_uploads: u64,
    /// Cumulative atlas placement hits (no re-upload).
    pub text_atlas_hits: u64,
    /// Cumulative atlas evictions of cold placements.
    pub text_atlas_evictions: u64,
    /// External texture identifiers currently registered.
    pub registered_textures: usize,
}

/// The retained offscreen frame: texture, framebuffer, and the two render
/// passes (clear for full repaints, load for damage repaints).
struct Target {
    context: Context,
    texture: Texture,
    framebuffer: vk::Framebuffer,
    clear_pass: vk::RenderPass,
    load_pass: vk::RenderPass,
    format: vk::Format,
}

impl Target {
    fn new(context: &Context, format: vk::Format, width: u32, height: u32) -> Result<Self> {
        Self::with_usage(
            context,
            format,
            width,
            height,
            // SAMPLED lets a backdrop blur capture the retained frame's pixels;
            // TRANSFER_SRC feeds readback and presentation copies.
            TextureUsage::RENDER_TARGET | TextureUsage::SAMPLED | TextureUsage::TRANSFER_SRC,
        )
    }

    fn with_usage(
        context: &Context,
        format: vk::Format,
        width: u32,
        height: u32,
        usage: TextureUsage,
    ) -> Result<Self> {
        let ember_format = match format {
            vk::Format::B8G8R8A8_SRGB => ember::Format::Bgra8Srgb,
            _ => ember::Format::Rgba8Srgb,
        };
        let texture = Texture::new(context, width, height, ember_format, usage)?;
        let device = context.device();
        let clear_pass = create_render_pass(device, format, false)?;
        let load_pass = match create_render_pass(device, format, true) {
            Ok(pass) => pass,
            Err(error) => {
                // SAFETY: the clear pass is idle.
                unsafe { device.destroy_render_pass(clear_pass, None) };
                return Err(error);
            }
        };
        let attachments = [texture.view()];
        let framebuffer_info = vk::FramebufferCreateInfo::default()
            .render_pass(clear_pass)
            .attachments(&attachments)
            .width(width)
            .height(height)
            .layers(1);
        // SAFETY: the view matches the render pass format and extent.
        let framebuffer = match unsafe { device.create_framebuffer(&framebuffer_info, None) } {
            Ok(framebuffer) => framebuffer,
            Err(error) => {
                // SAFETY: both passes are idle.
                unsafe {
                    device.destroy_render_pass(clear_pass, None);
                    device.destroy_render_pass(load_pass, None);
                }
                return Err(error.into());
            }
        };
        Ok(Self {
            context: context.clone(),
            texture,
            framebuffer,
            clear_pass,
            load_pass,
            format,
        })
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        // SAFETY: the renderer drains in-flight work before releasing a
        // target; the texture is destroyed by its own Drop afterwards.
        unsafe {
            let device = self.context.device();
            device.destroy_framebuffer(self.framebuffer, None);
            device.destroy_render_pass(self.clear_pass, None);
            device.destroy_render_pass(self.load_pass, None);
        }
    }
}

/// Live layer-target budget, matching the wgpu executor.
const LAYER_TARGET_BUDGET_BYTES: u64 = 32 * 1024 * 1024;

/// One pooled offscreen layer target. The render passes end shader-readable,
/// so the composite that follows a layer pass samples the target without an
/// explicit barrier, and the parent's load pass resumes it in the same layout.
struct PooledLayerTarget {
    target: Target,
    width: u32,
    height: u32,
    byte_count: u64,
    used: bool,
    last_used: u64,
}

/// Recycled offscreen targets for rounded or faded layers, ported from the
/// wgpu executor's `LayerTargetPool`: exact-size reuse, least-recently-used
/// trimming over budget, and the last target always kept resident.
struct LayerTargetPool {
    targets: Vec<PooledLayerTarget>,
    bytes: u64,
    budget: u64,
    next_access: u64,
}

impl LayerTargetPool {
    const fn new(budget: u64) -> Self {
        Self {
            targets: Vec::new(),
            bytes: 0,
            budget,
            next_access: 0,
        }
    }

    /// Frame boundary: every target becomes reusable and cold ones are trimmed
    /// into `retired` so an earlier in-flight frame can finish sampling them.
    fn begin_frame(&mut self, retired: &mut Vec<Target>) {
        for target in &mut self.targets {
            target.used = false;
        }
        self.trim(retired);
    }

    /// Takes an idle target of exactly the requested size or creates one.
    fn acquire(
        &mut self,
        context: &Context,
        format: vk::Format,
        width: u32,
        height: u32,
    ) -> Result<usize> {
        self.next_access = self.next_access.wrapping_add(1);
        let access = self.next_access;
        if let Some(index) = self
            .targets
            .iter()
            .position(|target| !target.used && target.width == width && target.height == height)
        {
            let target = &mut self.targets[index];
            target.used = true;
            target.last_used = access;
            return Ok(index);
        }
        let target = Target::with_usage(
            context,
            format,
            width,
            height,
            TextureUsage::RENDER_TARGET | TextureUsage::SAMPLED,
        )?;
        let byte_count = u64::from(width) * u64::from(height) * 4;
        self.bytes = self.bytes.saturating_add(byte_count);
        self.targets.push(PooledLayerTarget {
            target,
            width,
            height,
            byte_count,
            used: true,
            last_used: access,
        });
        Ok(self.targets.len() - 1)
    }

    /// Drops every target; used when the frame format changes and pooled
    /// targets no longer match the pipelines. The caller drains first.
    fn clear(&mut self) {
        self.targets.clear();
        self.bytes = 0;
    }

    fn trim(&mut self, retired: &mut Vec<Target>) {
        // Never trim the last target: a layer larger than the budget would
        // then be recreated every frame instead of staying resident.
        while self.bytes > self.budget && self.targets.len() > 1 {
            let Some((index, _)) = self
                .targets
                .iter()
                .enumerate()
                .min_by_key(|(_, target)| target.last_used)
            else {
                break;
            };
            let target = self.targets.remove(index);
            self.bytes = self.bytes.saturating_sub(target.byte_count);
            retired.push(target.target);
        }
    }

    const fn bytes(&self) -> u64 {
        self.bytes
    }
}

/// The target a backdrop blur captures from and composites back into: the
/// frame's retained target or an open layer target.
struct BackdropParent {
    framebuffer: vk::Framebuffer,
    load_pass: vk::RenderPass,
    width: u32,
    height: u32,
    set: vk::DescriptorSet,
}

/// Per-slot staging capacity (2 MiB × 2 slots = 4 MiB total when both upload).
const PER_SLOT_STAGING_CAPACITY: u64 = 2 * 1024 * 1024;

/// Per-frame-in-flight GPU resources: command recorder, headless fence,
/// dynamic instance buffers, descriptor pool, batched staging ring, and
/// deferred retirements that stay alive until this slot's GPU work completes.
struct FrameSlot {
    context: Context,
    pool: vk::CommandPool,
    buffer: vk::CommandBuffer,
    fence: vk::Fence,
    fence_pending: bool,
    last_frame: u64,
    vertex_buffer: Option<Buffer>,
    quad_buffer: Option<Buffer>,
    gradient_buffer: Option<Buffer>,
    layer_buffer: Option<Buffer>,
    backdrop_buffer: Option<Buffer>,
    upload_ring: Option<StagingRing>,
    descriptor_pool: vk::DescriptorPool,
    descriptor_pool_capacity: u32,
    dedicated_staging: Vec<Buffer>,
    retired_textures: Vec<Texture>,
    retired_targets: Vec<Target>,
}

impl FrameSlot {
    fn new(context: &Context) -> Result<Self> {
        let device = context.device();
        let pool_info = vk::CommandPoolCreateInfo::default()
            .queue_family_index(context.queue_family())
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
        // SAFETY: the queue family index was advertised by the device.
        let pool = unsafe { device.create_command_pool(&pool_info, None) }?;
        let allocate = vk::CommandBufferAllocateInfo::default()
            .command_pool(pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(1);
        // SAFETY: the pool belongs to this device.
        let buffer = match unsafe { device.allocate_command_buffers(&allocate) } {
            Ok(buffers) => buffers[0],
            Err(error) => {
                // SAFETY: the pool is idle.
                unsafe { device.destroy_command_pool(pool, None) };
                return Err(error.into());
            }
        };
        // SAFETY: a default unsignaled fence is valid.
        let fence = match unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None) } {
            Ok(fence) => fence,
            Err(error) => {
                // SAFETY: the pool is idle.
                unsafe { device.destroy_command_pool(pool, None) };
                return Err(error.into());
            }
        };
        let descriptor_pool = match create_descriptor_pool(device, 64) {
            Ok(dp) => dp,
            Err(error) => {
                // SAFETY: both handles are idle.
                unsafe {
                    device.destroy_fence(fence, None);
                    device.destroy_command_pool(pool, None);
                }
                return Err(error);
            }
        };
        Ok(Self {
            context: context.clone(),
            pool,
            buffer,
            fence,
            fence_pending: false,
            last_frame: 0,
            vertex_buffer: None,
            quad_buffer: None,
            gradient_buffer: None,
            layer_buffer: None,
            backdrop_buffer: None,
            upload_ring: None,
            descriptor_pool,
            descriptor_pool_capacity: 64,
            dedicated_staging: Vec::new(),
            retired_textures: Vec::new(),
            retired_targets: Vec::new(),
        })
    }

    fn wait_fence(&mut self) -> Result<()> {
        if self.fence_pending {
            let device = self.context.device();
            // SAFETY: the fence belongs to this device and was submitted.
            unsafe {
                device.wait_for_fences(&[self.fence], true, u64::MAX)?;
                device.reset_fences(&[self.fence])?;
            }
            self.fence_pending = false;
        }
        Ok(())
    }

    /// Drops resources retired on this slot's previous use and resets its
    /// staging ring cursor. Caller must have waited on this slot's fence first.
    fn release_completed(&mut self) -> Result<()> {
        self.dedicated_staging.clear();
        self.retired_textures.clear();
        self.retired_targets.clear();
        if let Some(ring) = &mut self.upload_ring {
            ring.reset_head()?;
        }
        Ok(())
    }

    /// Lazily creates this slot's batched staging ring.
    fn upload_ring_mut(&mut self) -> Result<&mut StagingRing> {
        if self.upload_ring.is_none() {
            let mut ring = StagingRing::with_capacity(&self.context, PER_SLOT_STAGING_CAPACITY)?;
            ring.set_batched(true);
            self.upload_ring = Some(ring);
        }
        Ok(self
            .upload_ring
            .as_mut()
            .expect("upload ring was just ensured"))
    }

    /// Resets this slot's descriptor pool for a new frame, growing it if needed.
    fn prepare_descriptor_pool(&mut self, needed: u32) -> Result<()> {
        let device = self.context.device();
        if needed > self.descriptor_pool_capacity {
            // SAFETY: this slot's previous frame was waited; no set is in flight.
            unsafe { device.destroy_descriptor_pool(self.descriptor_pool, None) };
            let capacity = needed.max(64);
            self.descriptor_pool = create_descriptor_pool(device, capacity)?;
            self.descriptor_pool_capacity = capacity;
        } else {
            // SAFETY: the pool belongs to this device and its sets are idle.
            unsafe {
                device.reset_descriptor_pool(
                    self.descriptor_pool,
                    vk::DescriptorPoolResetFlags::empty(),
                )?;
            }
        }
        Ok(())
    }
}

impl Drop for FrameSlot {
    fn drop(&mut self) {
        let device = self.context.device();
        // SAFETY: `VulkanRenderer::drop` drains all GPU work before fields drop.
        unsafe {
            if !self.fence.is_null() {
                device.destroy_fence(self.fence, None);
            }
            if !self.descriptor_pool.is_null() {
                device.destroy_descriptor_pool(self.descriptor_pool, None);
            }
            if !self.pool.is_null() {
                device.destroy_command_pool(self.pool, None);
            }
        }
    }
}

/// Grows a per-slot persistent upload vertex/instance buffer to hold `bytes`,
/// doubling capacity so a steady UI never reallocates.
fn ensure_upload_buffer(
    context: &Context,
    slot: &mut Option<Buffer>,
    bytes: usize,
) -> Result<()> {
    if bytes == 0 {
        return Ok(());
    }
    let needed = bytes as u64;
    let previous = slot.as_ref().map_or(0, Buffer::size);
    if previous >= needed {
        return Ok(());
    }
    let buffer = Buffer::new(
        context,
        needed.max(previous * 2),
        BufferUsage::VERTEX,
        Memory::Upload,
    )?;
    *slot = Some(buffer);
    Ok(())
}

/// Resolved damage action for a frame.
enum DamageResolution {
    Skip,
    Full,
    Region(drawen_core::Rect, Scissor),
}

/// Executes Drawen display lists on Vulkan through ember.
///
/// Rasterization lands in a retained offscreen frame; [`Self::present`] copies
/// it into a swapchain image, and [`Self::render_to_swapchain`] records uploads,
/// rasterization, and the swapchain copy into a single `vkQueueSubmit`.
/// [`Self::render`] alone is headless-capable, which is how golden-image tests
/// compare against the software executor. Two frame slots keep CPU preparation
/// overlapping GPU execution.
// The lifecycle flags are independent one-bit states; an enum would obscure
// them without saving anything.
#[allow(clippy::struct_excessive_bools)]
pub struct VulkanRenderer {
    context: Context,
    pipelines: Pipelines,
    pipeline_cache: PipelineCache,
    target: Target,
    width: u32,
    height: u32,
    desired: (u32, u32),
    dirty: bool,
    suspended: bool,
    slots: [FrameSlot; FRAMES_IN_FLIGHT],
    next_slot: usize,
    frame_counter: u64,
    completed_frame: u64,
    swapchain_submit_pending: bool,
    readback_buffer: Option<Buffer>,
    images: ImageCache,
    layer_targets: LayerTargetPool,
    text_atlas: TextAtlasCache,
    text_bitmaps: TextBitmapCache,
    external_textures: HashMap<TextureId, vk::ImageView>,
    // Owns the sampler handles the descriptor sets reference; dropping it would
    // destroy them. The handles themselves are cached below.
    #[allow(dead_code)]
    samplers: SamplerCache,
    image_sampler: vk::Sampler,
    text_sampler: vk::Sampler,
    prepared: PreparedFrame,
    clear_color: drawen_core::Color,
    retained: bool,
    stats: RendererStats,
}

impl VulkanRenderer {
    /// Creates a renderer with a retained target of the given physical size.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidSize`] for a zero size, or an error when the
    /// target, pipelines, or command resources cannot be created.
    pub fn new(context: &Context, width: u32, height: u32) -> Result<Self> {
        Self::build(
            context,
            width,
            height,
            PipelineCache::new(context)?,
            choose_target_format(context)?,
        )
    }

    /// Creates a renderer whose pipelines are seeded from a serialized
    /// pipeline cache (see [`Self::pipeline_cache_data`]).
    ///
    /// The blob is best-effort: data written by another device or driver
    /// version is rejected by Vulkan, and this constructor silently falls
    /// back to an empty cache instead of failing. Every other error matches
    /// [`Self::new`].
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidSize`] for a zero size, or an error when the
    /// target, pipelines, or command resources cannot be created.
    pub fn with_cache_data(
        context: &Context,
        width: u32,
        height: u32,
        data: &[u8],
    ) -> Result<Self> {
        let cache =
            PipelineCache::from_data(context, data).or_else(|_| PipelineCache::new(context))?;
        Self::build(
            context,
            width,
            height,
            cache,
            choose_target_format(context)?,
        )
    }

    /// Serializes the pipeline cache for disk persistence.
    ///
    /// All pipelines are created up front, so the blob is complete once the
    /// renderer exists. Feed it back through [`Self::with_cache_data`] on the
    /// next run to skip driver pipeline compilation; a blob from a different
    /// device or driver is rejected there and falls back to an empty cache.
    ///
    /// # Errors
    ///
    /// Returns an error when the cache data cannot be read.
    pub fn pipeline_cache_data(&self) -> Result<Vec<u8>> {
        Ok(self.pipeline_cache.data()?)
    }

    /// Shared construction: target in `format`, pipelines (recorded into
    /// `pipeline_cache`), and the recycled command resources. Window-bound
    /// callers pass the swapchain format so presentation stays a plain copy.
    fn build(
        context: &Context,
        width: u32,
        height: u32,
        pipeline_cache: PipelineCache,
        format: vk::Format,
    ) -> Result<Self> {
        if width == 0 || height == 0 {
            return Err(Error::InvalidSize);
        }
        if !format_supported(context, format) {
            return Err(Error::UnsupportedFormat);
        }
        let target = Target::new(context, format, width, height)?;
        let pipelines = Pipelines::new(context, target.clear_pass, pipeline_cache.handle())?;
        let slots = [FrameSlot::new(context)?, FrameSlot::new(context)?];
        // SAFETY: the physical device belongs to this instance.
        let max_dim = unsafe {
            context
                .instance()
                .get_physical_device_properties(context.physical_device())
                .limits
                .max_image_dimension2_d
        };
        let images = ImageCache::new(context, max_dim);
        let text_atlas = TextAtlasCache::new(context);
        let mut samplers = SamplerCache::new(context);
        let image_sampler = samplers.get(SamplerDesc {
            filter: Filter::Linear,
            address: AddressMode::ClampToEdge,
            mipmap: MipmapMode::None,
        })?;
        // The glyph atlas stores hard coverage edges; nearest sampling keeps
        // texel centers exact, matching the software reference's glyph blit.
        let text_sampler = samplers.get(SamplerDesc {
            filter: Filter::Nearest,
            address: AddressMode::ClampToEdge,
            mipmap: MipmapMode::None,
        })?;
        let mut prepared = PreparedFrame::new();
        prepared.max_texture_dimension_2d = max_dim;
        Ok(Self {
            context: context.clone(),
            pipelines,
            pipeline_cache,
            target,
            width,
            height,
            desired: (width, height),
            dirty: false,
            suspended: false,
            slots,
            next_slot: 0,
            frame_counter: 0,
            completed_frame: 0,
            swapchain_submit_pending: false,
            readback_buffer: None,
            images,
            layer_targets: LayerTargetPool::new(LAYER_TARGET_BUDGET_BYTES),
            text_atlas,
            text_bitmaps: TextBitmapCache::default(),
            external_textures: HashMap::new(),
            samplers,
            image_sampler,
            text_sampler,
            prepared,
            clear_color: drawen_core::Color::TRANSPARENT,
            retained: false,
            stats: RendererStats::default(),
        })
    }

    /// Sets the background color used to clear the framebuffer before painting
    /// a display list.
    ///
    /// Defaults to [`drawen_core::Color::TRANSPARENT`]. Colors with
    /// `alpha < 1.0` preserve their real alpha (premultiplied in linear light)
    /// so translucent windows let the OS backdrop show through.
    pub fn set_clear_color(&mut self, color: drawen_core::Color) {
        if self.clear_color != color {
            self.clear_color = color;
            self.retained = false;
        }
    }

    /// Returns the background color used to clear the framebuffer.
    #[must_use]
    pub const fn clear_color(&self) -> drawen_core::Color {
        self.clear_color
    }

    /// Records a new physical size; the target is rebuilt lazily on the next
    /// render. A zero size suspends rasterization until a non-zero resize.
    pub fn resize(&mut self, width: u32, height: u32) {
        self.desired = (width, height);
        self.dirty = true;
    }

    /// The current physical width of the retained target.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    /// The current physical height of the retained target.
    #[must_use]
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Registers `texture` for display-list drawing under `id`.
    ///
    /// Re-registering an identifier replaces the previous view, which is how a
    /// browser surface publishes a texture that was recreated after a resize.
    /// The renderer samples the texture's view but does not own it: keep the
    /// texture alive and shader-readable until it is unregistered or the
    /// renderer is dropped. Its pixels are interpreted as premultiplied sRGB,
    /// the browser-compositor contract shared with the wgpu executor.
    pub fn register_texture(&mut self, id: TextureId, texture: &Texture) {
        self.external_textures.insert(id, texture.view());
    }

    /// Raw escape hatch: registers an externally created image view under `id`.
    ///
    /// This is the seam a zero-copy producer plugs into — the Servo dmabuf
    /// surface, for example, creates its shared image on this very device and
    /// exports it to the producer API. The renderer does not own, upload, or
    /// transition the image; it only samples the view with a linear sampler.
    ///
    /// # Safety
    ///
    /// `view` must belong to this renderer's device, describe a 2D color image
    /// with premultiplied sRGB contents that is shader-readable at every draw,
    /// and stay alive until the identifier is unregistered or the renderer is
    /// dropped.
    pub unsafe fn register_raw_texture(&mut self, id: TextureId, view: vk::ImageView) {
        self.external_textures.insert(id, view);
    }

    /// Removes a texture registration, returning whether `id` was registered.
    ///
    /// Call this before dropping a registered texture whose view may still be
    /// referenced by a later frame.
    pub fn unregister_texture(&mut self, id: TextureId) -> bool {
        self.external_textures.remove(&id).is_some()
    }

    /// The Vulkan context this renderer was created from.
    ///
    /// Readback rings and external textures must belong to this same context.
    /// Window-bound renderers own their context, so this is the way to reach
    /// it for [`Self::read_pixels`] and texture registration.
    #[must_use]
    pub const fn context(&self) -> &Context {
        &self.context
    }

    /// A snapshot of activity and buffer occupancy.
    #[must_use]
    pub fn stats(&self) -> RendererStats {
        let mut stats = self.stats;
        stats.vertex_buffer_bytes = self
            .slots
            .iter()
            .map(|slot| slot.vertex_buffer.as_ref().map_or(0, Buffer::size))
            .max()
            .unwrap_or(0);
        stats.readback_buffer_bytes = self.readback_buffer.as_ref().map_or(0, Buffer::size);
        stats.quad_buffer_bytes = self
            .slots
            .iter()
            .map(|slot| slot.quad_buffer.as_ref().map_or(0, Buffer::size))
            .max()
            .unwrap_or(0);
        stats.gradient_buffer_bytes = self
            .slots
            .iter()
            .map(|slot| slot.gradient_buffer.as_ref().map_or(0, Buffer::size))
            .max()
            .unwrap_or(0);
        stats.layer_buffer_bytes = self
            .slots
            .iter()
            .map(|slot| slot.layer_buffer.as_ref().map_or(0, Buffer::size))
            .max()
            .unwrap_or(0);
        stats.layer_target_bytes = self.layer_targets.bytes();
        stats.gradient_ramp_entries = self.prepared.gradient_ramps.entries();
        stats.gradient_ramp_bytes = self.prepared.gradient_ramps.bytes();
        stats.raster_image_bytes = self.images.bytes();
        stats.texture_pool_bytes = self.images.pool_bytes();
        stats.oversized_image_bytes = self.images.oversized_bytes();
        stats.raster_image_uploads = self.images.uploads();
        stats.raster_image_evictions = self.images.evictions();
        stats.raster_image_pool_reuses = self.images.pool_reuses();
        stats.text_bitmap_bytes = self.text_bitmaps.bytes() as u64;
        stats.text_bitmap_entries = self.text_bitmaps.entries();
        stats.text_atlas_bytes = self.text_atlas.bytes();
        stats.text_atlas_entries = self.text_atlas.entries();
        stats.text_atlas_uploads = self.text_atlas.uploads();
        stats.text_atlas_hits = self.text_atlas.hits();
        stats.text_atlas_evictions = self.text_atlas.evictions();
        stats.registered_textures = self.external_textures.len();
        stats
    }

    /// Raw escape hatch: the retained offscreen texture.
    ///
    /// After [`Self::render`] it is shader-readable, so a
    /// [`ember::StagingRing`] can copy it into a readback buffer for
    /// golden-image tests or screenshots.
    #[must_use]
    pub fn target_texture(&self) -> &Texture {
        &self.target.texture
    }

    /// Reads the retained frame back as straight sRGBA8 pixels, row-major.
    ///
    /// Waits for the raster to finish, copies the target through `ring` into
    /// a persistent readback buffer, and unpremultiplies the result. This is
    /// the headless path for golden-image tests and screenshots; the target
    /// stays shader-readable, so damage repaints may follow a readback.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NoRetainedFrame`] when nothing was rasterized yet, or
    /// an error when the copy or readback fails.
    ///
    /// # Panics
    ///
    /// Panics if the readback buffer is missing, which cannot happen because
    /// it is ensured directly above.
    pub fn read_pixels(&mut self, ring: &mut StagingRing) -> Result<Vec<u8>> {
        if !self.retained {
            return Err(Error::NoRetainedFrame);
        }
        self.drain_all()?;
        let bytes = u64::from(self.width) * u64::from(self.height) * 4;
        let previous = self.readback_buffer.as_ref().map_or(0, Buffer::size);
        if previous < bytes {
            let buffer = Buffer::new(
                &self.context,
                bytes.max(previous * 2),
                BufferUsage::TRANSFER_DST,
                Memory::Readback,
            )?;
            self.readback_buffer = Some(buffer);
        }
        let readback = self
            .readback_buffer
            .as_ref()
            .expect("readback buffer was just ensured");
        ring.copy_image_to_buffer(
            self.target.texture.handle(),
            self.width,
            self.height,
            readback.handle(),
        )?;
        ring.wait_idle()?;
        let len = usize::try_from(bytes).map_err(|_| Error::InvalidSize)?;
        let mut pixels = vec![0u8; len];
        readback.read(0, &mut pixels)?;
        // The target stores premultiplied LINEAR color encoded as sRGB, while
        // the software reference stores straight sRGBA. Recovering straight
        // color means decoding, dividing by alpha, and re-encoding — dividing
        // in sRGB space would distort translucent pixels.
        let bgra = self.target.format == vk::Format::B8G8R8A8_SRGB;
        for pixel in pixels.as_chunks_mut::<4>().0 {
            if bgra {
                pixel.swap(0, 2);
            }
            let alpha = pixel[3];
            if alpha == 0 || alpha == 255 {
                continue;
            }
            let alpha = f32::from(alpha) / 255.0;
            for channel in &mut pixel[..3] {
                let premultiplied = srgb_to_linear(f32::from(*channel) / 255.0);
                let straight = (premultiplied / alpha).min(1.0);
                *channel = float_to_byte(linear_to_srgb(straight));
            }
        }
        Ok(pixels)
    }

    fn resolve_damage(
        &self,
        display_list: &DisplayList,
        scale_factor: f32,
        damage: FrameDamage,
    ) -> DamageResolution {
        // Partial damage is only meaningful once a complete frame is retained.
        if !self.retained {
            return DamageResolution::Full;
        }
        match damage {
            FrameDamage::Unchanged => DamageResolution::Skip,
            FrameDamage::Region(rect) => {
                // A backdrop blur samples the target beneath its bounds,
                // so the repaint must cover them: outside the region the
                // retained target holds the previous frame's finished
                // blur, and sampling that would accumulate feedback.
                let rect = match display_list.backdrop_damage_bounds() {
                    Some(backdrop) => rect.union(backdrop),
                    None => rect,
                };
                let scissor = Scissor::from_rect(
                    rect,
                    Affine::IDENTITY,
                    scale_factor,
                    self.width,
                    self.height,
                );
                if scissor.is_empty() {
                    DamageResolution::Skip
                } else {
                    DamageResolution::Region(rect, scissor)
                }
            }
            FrameDamage::Regions(mut regions) => {
                if let Some(backdrop) = display_list.backdrop_damage_bounds() {
                    regions.add(backdrop);
                }
                let Some(rect) = regions.bounds() else {
                    return DamageResolution::Skip;
                };
                let scissor = Scissor::from_rect(
                    rect,
                    Affine::IDENTITY,
                    scale_factor,
                    self.width,
                    self.height,
                );
                if scissor.is_empty() {
                    DamageResolution::Skip
                } else {
                    DamageResolution::Region(rect, scissor)
                }
            }
            FrameDamage::Full => DamageResolution::Full,
        }
    }

    /// Rasterizes `display_list` into the retained offscreen frame.
    ///
    /// [`FrameDamage::Region`] repaints only the supplied logical rectangle
    /// over the previous frame; [`FrameDamage::Unchanged`] skips rasterization
    /// entirely. The first frame after creation or [`Self::resize`] is always
    /// rasterized in full regardless of `damage`.
    ///
    /// Uses a 2-slot frame ring so CPU preparation of frame N+1 overlaps GPU
    /// execution of frame N.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid geometry, unbalanced paint state,
    /// unregistered texture identifiers, or commands this milestone does not
    /// execute yet.
    ///
    /// # Panics
    ///
    /// Panics if a slot's instance buffer is missing after being ensured.
    pub fn render(
        &mut self,
        display_list: &DisplayList,
        scale_factor: f32,
        damage: FrameDamage,
    ) -> Result<()> {
        if !scale_factor.is_finite() || scale_factor <= 0.0 {
            return Err(Error::InvalidScaleFactor);
        }
        if self.dirty {
            self.rebuild()?;
        }
        if self.suspended {
            self.stats.skipped_frames += 1;
            return Ok(());
        }
        let region = match self.resolve_damage(display_list, scale_factor, damage) {
            DamageResolution::Skip => {
                self.stats.skipped_frames += 1;
                return Ok(());
            }
            DamageResolution::Full => None,
            DamageResolution::Region(rect, scissor) => Some((rect, scissor)),
        };
        if self.swapchain_submit_pending {
            // A previous combined swapchain submit owns its own fence; drain
            // once before switching back to headless slot fences.
            // SAFETY: the queue belongs to this device.
            unsafe { self.context.device().queue_wait_idle(self.context.queue()) }?;
            self.swapchain_submit_pending = false;
            self.completed_frame = self.frame_counter;
        }
        let slot_index = self.next_slot;
        self.next_slot = (self.next_slot + 1) % FRAMES_IN_FLIGHT;
        // Wait only on THIS slot's previous submit; the other slot may still
        // be executing on the GPU while we prepare this frame.
        self.slots[slot_index].wait_fence()?;
        self.completed_frame = self.completed_frame.max(self.slots[slot_index].last_frame);
        let commands = self.slots[slot_index].buffer;
        // SAFETY: `wait_fence` above made this slot's command buffer idle.
        unsafe {
            let device = self.context.device();
            device.reset_command_buffer(commands, vk::CommandBufferResetFlags::empty())?;
            device.begin_command_buffer(
                commands,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
        }
        if let Err(error) =
            self.record_frame_into(slot_index, commands, display_list, scale_factor, region)
        {
            // SAFETY: aborting a failed recording before submit leaves the
            // recorder reset for the next frame.
            let _ = unsafe { self.context.device().end_command_buffer(commands) };
            return Err(error);
        }
        let fence = self.slots[slot_index].fence;
        // SAFETY: `record_frame_into` ended all render passes on `commands`,
        // and `fence` was reset in `wait_fence`.
        unsafe {
            let device = self.context.device();
            device.end_command_buffer(commands)?;
            let command_buffers = [commands];
            let submits = [vk::SubmitInfo::default().command_buffers(&command_buffers)];
            device.queue_submit(self.context.queue(), &submits, fence)?;
        }
        self.slots[slot_index].fence_pending = true;
        Ok(())
    }

    /// Prepares the frame, stages uploads into `slot_index`'s batched ring,
    /// and records all uploads plus render passes into the already-begun
    /// `commands` buffer. Leaves `commands` open (outside any render pass) so
    /// callers can either submit directly or append a swapchain present copy
    /// in the same submit.
    #[allow(clippy::too_many_lines)]
    fn record_frame_into(
        &mut self,
        slot_index: usize,
        commands: vk::CommandBuffer,
        display_list: &DisplayList,
        scale_factor: f32,
        region: Option<(drawen_core::Rect, Scissor)>,
    ) -> Result<()> {
        self.frame_counter = self.frame_counter.wrapping_add(1);
        let current_frame = self.frame_counter;
        self.slots[slot_index].release_completed()?;

        let mut retired_textures: Vec<Texture> = Vec::new();
        let mut retired_targets: Vec<Target> = Vec::new();
        self.images
            .begin_frame(current_frame, self.completed_frame, &mut retired_textures);
        self.prepared.reset(self.width, self.height, scale_factor);
        self.prepared.record(
            display_list,
            region.map(|(rect, _)| rect),
            &mut self.text_bitmaps,
        )?;
        // Validate external textures up front so the render loop cannot fail
        // after GPU work has already been encoded.
        for texture in &self.prepared.textures {
            if !self.external_textures.contains_key(&texture.texture) {
                return Err(Error::UnknownTexture);
            }
        }
        let clear_range = match region {
            Some((_, scissor)) => Some(self.prepared.push_damage_clear(
                scissor,
                [
                    self.clear_color.red,
                    self.clear_color.green,
                    self.clear_color.blue,
                    self.clear_color.alpha,
                ],
            )?),
            None => None,
        };
        if let Some((_, damage)) = region {
            self.prepared.restrict_to_damage(damage);
        }
        // Acquire offscreen targets in record order. Trimmed cold targets park
        // in `retired_targets` until this slot's GPU work completes.
        self.layer_targets.begin_frame(&mut retired_targets);
        for layer in &mut self.prepared.layers {
            if layer.offscreen && !layer.culled {
                layer.target = self.layer_targets.acquire(
                    &self.context,
                    self.target.format,
                    layer.width,
                    layer.height,
                )?;
            }
        }
        for backdrop in &mut self.prepared.backdrops {
            if !backdrop.culled {
                for &(width, height) in &backdrop.sizes {
                    backdrop.targets.push(self.layer_targets.acquire(
                        &self.context,
                        self.target.format,
                        width,
                        height,
                    )?);
                }
            }
        }
        // Upload shape, layer, and backdrop instances into this slot's buffers.
        let shape_bytes =
            self.prepared.shape_instances.len() * core::mem::size_of::<ShapeInstance>();
        ensure_upload_buffer(
            &self.context,
            &mut self.slots[slot_index].vertex_buffer,
            shape_bytes,
        )?;
        if shape_bytes != 0 {
            self.slots[slot_index]
                .vertex_buffer
                .as_mut()
                .expect("vertex buffer was just ensured")
                .write(0, bytemuck::cast_slice(&self.prepared.shape_instances))?;
        }
        let layer_bytes =
            self.prepared.layer_instances.len() * core::mem::size_of::<LayerInstance>();
        ensure_upload_buffer(
            &self.context,
            &mut self.slots[slot_index].layer_buffer,
            layer_bytes,
        )?;
        if layer_bytes != 0 {
            self.slots[slot_index]
                .layer_buffer
                .as_mut()
                .expect("layer buffer was just ensured")
                .write(0, bytemuck::cast_slice(&self.prepared.layer_instances))?;
        }
        let backdrop_bytes =
            self.prepared.backdrop_instances.len() * core::mem::size_of::<BackdropInstance>();
        ensure_upload_buffer(
            &self.context,
            &mut self.slots[slot_index].backdrop_buffer,
            backdrop_bytes,
        )?;
        if backdrop_bytes != 0 {
            self.slots[slot_index]
                .backdrop_buffer
                .as_mut()
                .expect("backdrop buffer was just ensured")
                .write(0, bytemuck::cast_slice(&self.prepared.backdrop_instances))?;
        }
        // Ensure every drawn image has a GPU texture and every text run has an
        // atlas placement (staging all copies into this slot's batched ring),
        // then assemble the shared quad/gradient instance buffers and allocate
        // descriptor sets from this slot's pool.
        let has_text = !self.prepared.texts.is_empty();
        let has_external = !self.prepared.textures.is_empty();
        let has_gradients = !self.prepared.gradients.is_empty();
        let layer_count = self
            .prepared
            .layers
            .iter()
            .filter(|layer| layer.offscreen && !layer.culled)
            .count();
        let backdrop_target_count: usize = self
            .prepared
            .backdrops
            .iter()
            .filter(|backdrop| !backdrop.culled)
            .map(|backdrop| backdrop.sizes.len())
            .sum();
        let mut depth = 0_usize;
        let mut needs_frame_set = false;
        for operation in &self.prepared.operations {
            match operation {
                PreparedOperation::BeginLayer(_) => depth += 1,
                PreparedOperation::EndLayer(_) => depth -= 1,
                PreparedOperation::Backdrop(_) if depth == 0 => needs_frame_set = true,
                _ => {}
            }
        }
        let mut set_by_key: HashMap<usize, vk::DescriptorSet> = HashMap::new();
        let mut texture_sets: HashMap<TextureId, vk::DescriptorSet> = HashMap::new();
        let mut layer_sets: HashMap<usize, vk::DescriptorSet> = HashMap::new();
        let mut pool_sets: HashMap<usize, vk::DescriptorSet> = HashMap::new();
        let mut frame_set = vk::DescriptorSet::null();
        let mut atlas_set = vk::DescriptorSet::null();
        if !self.prepared.images.is_empty()
            || has_text
            || has_external
            || has_gradients
            || layer_count != 0
            || backdrop_target_count != 0
        {
            let mut views: Vec<(usize, vk::ImageView)> = Vec::new();
            let mut placements = Vec::new();
            if !self.prepared.images.is_empty() || has_text || has_gradients {
                let ring = self.slots[slot_index].upload_ring_mut()?;
                for image in &self.prepared.images {
                    let key = Arc::as_ptr(&image.image) as usize;
                    if views.iter().any(|(k, _)| *k == key) {
                        continue;
                    }
                    if let Some(view) =
                        self.images
                            .texture_for(&image.image, ring, &mut retired_textures)?
                    {
                        views.push((key, view));
                    }
                }
                for gradient in &self.prepared.gradients {
                    let key = Arc::as_ptr(&gradient.ramp) as usize;
                    if views.iter().any(|(k, _)| *k == key) {
                        continue;
                    }
                    if let Some(view) =
                        self.images
                            .texture_for(&gradient.ramp, ring, &mut retired_textures)?
                    {
                        views.push((key, view));
                    }
                }
                if has_text {
                    placements = self.text_atlas.place_and_upload(
                        &self.prepared.texts,
                        ring,
                        &mut retired_textures,
                    )?;
                }
            }
            let mut external_views: Vec<(TextureId, vk::ImageView)> = Vec::new();
            for texture in &self.prepared.textures {
                if external_views.iter().any(|(id, _)| *id == texture.texture) {
                    continue;
                }
                let view = self
                    .external_textures
                    .get(&texture.texture)
                    .copied()
                    .expect("external textures were validated before encoding");
                external_views.push((texture.texture, view));
            }
            self.prepared.quad_instances.clear();
            for image in &self.prepared.images {
                self.prepared.quad_instances.push(image.instance);
            }
            let atlas_extent = u32_to_f32(self.text_atlas.size());
            for (text, &(x, y)) in self.prepared.texts.iter().zip(placements.iter()) {
                let u0 = u32_to_f32(x) / atlas_extent;
                let v0 = u32_to_f32(y) / atlas_extent;
                let du = u32_to_f32(text.width) / atlas_extent;
                let dv = u32_to_f32(text.height) / atlas_extent;
                let mut instance = text.instance;
                instance.uv_rect = [u0, v0, du, dv];
                self.prepared.quad_instances.push(instance);
            }
            for texture in &self.prepared.textures {
                self.prepared.quad_instances.push(texture.instance);
            }
            let quad_bytes =
                self.prepared.quad_instances.len() * core::mem::size_of::<QuadInstance>();
            ensure_upload_buffer(
                &self.context,
                &mut self.slots[slot_index].quad_buffer,
                quad_bytes,
            )?;
            if quad_bytes != 0 {
                self.slots[slot_index]
                    .quad_buffer
                    .as_mut()
                    .expect("quad buffer was just ensured")
                    .write(0, bytemuck::cast_slice(&self.prepared.quad_instances))?;
            }
            self.prepared.gradient_instances.clear();
            for gradient in &self.prepared.gradients {
                self.prepared.gradient_instances.push(gradient.instance);
            }
            let gradient_bytes =
                self.prepared.gradient_instances.len() * core::mem::size_of::<GradientInstance>();
            ensure_upload_buffer(
                &self.context,
                &mut self.slots[slot_index].gradient_buffer,
                gradient_bytes,
            )?;
            if gradient_bytes != 0 {
                self.slots[slot_index]
                    .gradient_buffer
                    .as_mut()
                    .expect("gradient buffer was just ensured")
                    .write(0, bytemuck::cast_slice(&self.prepared.gradient_instances))?;
            }
            let total_sets = views.len()
                + usize::from(has_text)
                + external_views.len()
                + layer_count
                + backdrop_target_count
                + usize::from(needs_frame_set);
            self.slots[slot_index]
                .prepare_descriptor_pool(u32::try_from(total_sets).unwrap_or(u32::MAX))?;
            let sets = allocate_descriptor_sets(
                self.context.device(),
                self.slots[slot_index].descriptor_pool,
                self.pipelines.descriptor_set_layout,
                total_sets,
            )?;
            for ((key, view), set) in views.iter().zip(sets.iter()) {
                write_descriptor_set(self.context.device(), *set, *view, self.image_sampler);
                set_by_key.insert(*key, *set);
            }
            if has_text {
                let set = sets[views.len()];
                let view = self
                    .text_atlas
                    .view()
                    .expect("atlas texture exists after placement");
                write_descriptor_set(self.context.device(), set, view, self.text_sampler);
                atlas_set = set;
            }
            let external_start = views.len() + usize::from(has_text);
            for ((id, view), set) in external_views.iter().zip(sets[external_start..].iter()) {
                write_descriptor_set(self.context.device(), *set, *view, self.image_sampler);
                texture_sets.insert(*id, *set);
            }
            let mut next_set = external_start + external_views.len();
            for (index, layer) in self.prepared.layers.iter().enumerate() {
                if layer.offscreen && !layer.culled {
                    let set = sets[next_set];
                    next_set += 1;
                    let view = self.layer_targets.targets[layer.target]
                        .target
                        .texture
                        .view();
                    write_descriptor_set(self.context.device(), set, view, self.image_sampler);
                    layer_sets.insert(index, set);
                    pool_sets.insert(layer.target, set);
                }
            }
            for backdrop in &self.prepared.backdrops {
                if backdrop.culled {
                    continue;
                }
                for &target_index in &backdrop.targets {
                    let set = sets[next_set];
                    next_set += 1;
                    let view = self.layer_targets.targets[target_index]
                        .target
                        .texture
                        .view();
                    write_descriptor_set(self.context.device(), set, view, self.image_sampler);
                    pool_sets.insert(target_index, set);
                }
            }
            if needs_frame_set {
                frame_set = sets[next_set];
                let view = self.target.texture.view();
                write_descriptor_set(self.context.device(), frame_set, view, self.image_sampler);
            }
        }
        // Record all queued image/gradient/glyph uploads directly into the
        // frame's command buffer before the render pass begins — zero extra
        // queue submits.
        let dedicated_staging = if let Some(ring) = &mut self.slots[slot_index].upload_ring {
            // SAFETY: `commands` is recording outside any render pass and
            // `ring` is only reset after this slot's fence completes.
            unsafe { ring.record_batch_into(commands) }
        } else {
            Vec::new()
        };
        let slot = &mut self.slots[slot_index];
        slot.dedicated_staging = dedicated_staging;
        slot.retired_textures = retired_textures;
        slot.retired_targets = retired_targets;
        slot.last_frame = current_frame;

        let vertex_buffer = slot
            .vertex_buffer
            .as_ref()
            .map_or(vk::Buffer::null(), Buffer::handle);
        let quad_buffer = slot
            .quad_buffer
            .as_ref()
            .map_or(vk::Buffer::null(), Buffer::handle);
        let gradient_buffer = slot
            .gradient_buffer
            .as_ref()
            .map_or(vk::Buffer::null(), Buffer::handle);
        let layer_buffer = slot
            .layer_buffer
            .as_ref()
            .map_or(vk::Buffer::null(), Buffer::handle);
        let backdrop_buffer = slot
            .backdrop_buffer
            .as_ref()
            .map_or(vk::Buffer::null(), Buffer::handle);
        let device = self.context.device();
        // SAFETY: `commands` is recording outside any render pass; every handle
        // belongs to this device and the framebuffer matches the pass.
        unsafe {
            let clear_values = [vk::ClearValue {
                color: vk::ClearColorValue {
                    float32: premultiplied_linear_clear(self.clear_color),
                },
            }];
            let begin = vk::RenderPassBeginInfo::default()
                .render_pass(if region.is_some() {
                    self.target.load_pass
                } else {
                    self.target.clear_pass
                })
                .framebuffer(self.target.framebuffer)
                .render_area(vk::Rect2D {
                    offset: vk::Offset2D::default(),
                    extent: vk::Extent2D {
                        width: self.width,
                        height: self.height,
                    },
                })
                .clear_values(&clear_values);
            device.cmd_begin_render_pass(commands, &begin, vk::SubpassContents::INLINE);
            let viewport = vk::Viewport {
                x: 0.0,
                y: 0.0,
                width: u32_to_f32(self.width),
                height: u32_to_f32(self.height),
                min_depth: 0.0,
                max_depth: 1.0,
            };
            device.cmd_set_viewport(commands, 0, &[viewport]);
            let full_scissor = vk::Rect2D {
                offset: vk::Offset2D::default(),
                extent: vk::Extent2D {
                    width: self.width,
                    height: self.height,
                },
            };
            device.cmd_set_scissor(commands, 0, &[full_scissor]);
            push_inv_target_size(
                device,
                commands,
                self.pipelines.shape_layout,
                self.width,
                self.height,
            );
            let mut current_pipeline = vk::Pipeline::null();
            let mut current_buffer = vk::Buffer::null();
            let mut current_set = vk::DescriptorSet::null();
            let mut open_layers: Vec<usize> = Vec::new();
            if let (Some(range), Some((_, scissor))) = (clear_range, region) {
                device.cmd_bind_pipeline(
                    commands,
                    vk::PipelineBindPoint::GRAPHICS,
                    self.pipelines.clear,
                );
                current_pipeline = self.pipelines.clear;
                let bindings = [vertex_buffer];
                let offsets = [0u64];
                device.cmd_bind_vertex_buffers(commands, 0, &bindings, &offsets);
                current_buffer = vertex_buffer;
                device.cmd_set_scissor(commands, 0, &[scissor_rect(scissor)]);
                device.cmd_draw(commands, 4, range.end - range.start, 0, range.start);
            }
            let image_count = self.prepared.images.len();
            let text_count = self.prepared.texts.len();
            let operations = &self.prepared.operations;
            let mut op_index = 0;
            while op_index < operations.len() {
                match &operations[op_index] {
                    PreparedOperation::BeginLayer(index) => {
                        op_index += 1;
                        let layer = &self.prepared.layers[*index];
                        let pooled = &self.layer_targets.targets[layer.target];
                        device.cmd_end_render_pass(commands);
                        let begin = vk::RenderPassBeginInfo::default()
                            .render_pass(pooled.target.clear_pass)
                            .framebuffer(pooled.target.framebuffer)
                            .render_area(vk::Rect2D {
                                offset: vk::Offset2D::default(),
                                extent: vk::Extent2D {
                                    width: layer.width,
                                    height: layer.height,
                                },
                            })
                            .clear_values(&clear_values);
                        device.cmd_begin_render_pass(commands, &begin, vk::SubpassContents::INLINE);
                        let viewport = vk::Viewport {
                            x: 0.0,
                            y: 0.0,
                            width: u32_to_f32(layer.width),
                            height: u32_to_f32(layer.height),
                            min_depth: 0.0,
                            max_depth: 1.0,
                        };
                        device.cmd_set_viewport(commands, 0, &[viewport]);
                        device.cmd_set_scissor(
                            commands,
                            0,
                            &[scissor_rect(Scissor::full(layer.width, layer.height))],
                        );
                        push_inv_target_size(
                            device,
                            commands,
                            self.pipelines.shape_layout,
                            layer.width,
                            layer.height,
                        );
                        open_layers.push(layer.target);
                        current_pipeline = vk::Pipeline::null();
                        current_buffer = vk::Buffer::null();
                        current_set = vk::DescriptorSet::null();
                    }
                    PreparedOperation::EndLayer(index) => {
                        op_index += 1;
                        let layer = &self.prepared.layers[*index];
                        let composite_instances = layer.composite_instances.clone();
                        let composite_scissor = layer.composite_scissor;
                        let set = layer_sets
                            .get(index)
                            .copied()
                            .expect("active layer has a descriptor set");
                        open_layers.pop();
                        device.cmd_end_render_pass(commands);
                        let (framebuffer, load_pass, width, height) = match open_layers.last() {
                            Some(&parent) => {
                                let pooled = &self.layer_targets.targets[parent];
                                (
                                    pooled.target.framebuffer,
                                    pooled.target.load_pass,
                                    pooled.width,
                                    pooled.height,
                                )
                            }
                            None => (
                                self.target.framebuffer,
                                self.target.load_pass,
                                self.width,
                                self.height,
                            ),
                        };
                        let begin = vk::RenderPassBeginInfo::default()
                            .render_pass(load_pass)
                            .framebuffer(framebuffer)
                            .render_area(vk::Rect2D {
                                offset: vk::Offset2D::default(),
                                extent: vk::Extent2D { width, height },
                            })
                            .clear_values(&clear_values);
                        device.cmd_begin_render_pass(commands, &begin, vk::SubpassContents::INLINE);
                        let viewport = vk::Viewport {
                            x: 0.0,
                            y: 0.0,
                            width: u32_to_f32(width),
                            height: u32_to_f32(height),
                            min_depth: 0.0,
                            max_depth: 1.0,
                        };
                        device.cmd_set_viewport(commands, 0, &[viewport]);
                        device.cmd_set_scissor(
                            commands,
                            0,
                            &[scissor_rect(Scissor::full(width, height))],
                        );
                        push_inv_target_size(
                            device,
                            commands,
                            self.pipelines.quad_layout,
                            width,
                            height,
                        );
                        device.cmd_bind_pipeline(
                            commands,
                            vk::PipelineBindPoint::GRAPHICS,
                            self.pipelines.layer,
                        );
                        current_pipeline = self.pipelines.layer;
                        let bindings = [layer_buffer];
                        let offsets = [0u64];
                        device.cmd_bind_vertex_buffers(commands, 0, &bindings, &offsets);
                        current_buffer = layer_buffer;
                        let sets = [set];
                        device.cmd_bind_descriptor_sets(
                            commands,
                            vk::PipelineBindPoint::GRAPHICS,
                            self.pipelines.quad_layout,
                            0,
                            &sets,
                            &[],
                        );
                        current_set = set;
                        device.cmd_set_scissor(commands, 0, &[scissor_rect(composite_scissor)]);
                        device.cmd_draw(commands, 4, 1, 0, composite_instances.start);
                    }
                    PreparedOperation::Backdrop(index) => {
                        op_index += 1;
                        let backdrop = &self.prepared.backdrops[*index];
                        let parent = match open_layers.last() {
                            Some(&pool_index) => {
                                let pooled = &self.layer_targets.targets[pool_index];
                                BackdropParent {
                                    framebuffer: pooled.target.framebuffer,
                                    load_pass: pooled.target.load_pass,
                                    width: pooled.width,
                                    height: pooled.height,
                                    set: pool_sets
                                        .get(&pool_index)
                                        .copied()
                                        .expect("open layer target has a descriptor set"),
                                }
                            }
                            None => BackdropParent {
                                framebuffer: self.target.framebuffer,
                                load_pass: self.target.load_pass,
                                width: self.width,
                                height: self.height,
                                set: frame_set,
                            },
                        };
                        device.cmd_end_render_pass(commands);
                        self.encode_backdrop(
                            commands,
                            backdrop,
                            &parent,
                            backdrop_buffer,
                            layer_buffer,
                            &pool_sets,
                        );
                        current_pipeline = self.pipelines.layer;
                        current_buffer = layer_buffer;
                        current_set = pool_sets
                            .get(&backdrop.targets[0])
                            .copied()
                            .expect("backdrop capture target has a descriptor set");
                    }
                    PreparedOperation::Shape(draw) => {
                        op_index += 1;
                        if draw.scissor.is_empty() {
                            continue;
                        }
                        if current_pipeline != self.pipelines.shape {
                            device.cmd_bind_pipeline(
                                commands,
                                vk::PipelineBindPoint::GRAPHICS,
                                self.pipelines.shape,
                            );
                            current_pipeline = self.pipelines.shape;
                        }
                        if current_buffer != vertex_buffer {
                            let bindings = [vertex_buffer];
                            let offsets = [0u64];
                            device.cmd_bind_vertex_buffers(commands, 0, &bindings, &offsets);
                            current_buffer = vertex_buffer;
                        }
                        device.cmd_set_scissor(commands, 0, &[scissor_rect(draw.scissor)]);
                        device.cmd_draw(
                            commands,
                            4,
                            draw.instances.end - draw.instances.start,
                            0,
                            draw.instances.start,
                        );
                    }
                    PreparedOperation::Image(index) => {
                        op_index += 1;
                        let image = &self.prepared.images[*index];
                        if image.scissor.is_empty() {
                            continue;
                        }
                        let key = Arc::as_ptr(&image.image) as usize;
                        let Some(&set) = set_by_key.get(&key) else {
                            continue;
                        };
                        if current_pipeline != self.pipelines.quad {
                            device.cmd_bind_pipeline(
                                commands,
                                vk::PipelineBindPoint::GRAPHICS,
                                self.pipelines.quad,
                            );
                            current_pipeline = self.pipelines.quad;
                        }
                        if current_buffer != quad_buffer {
                            let bindings = [quad_buffer];
                            let offsets = [0u64];
                            device.cmd_bind_vertex_buffers(commands, 0, &bindings, &offsets);
                            current_buffer = quad_buffer;
                        }
                        if current_set != set {
                            let sets = [set];
                            device.cmd_bind_descriptor_sets(
                                commands,
                                vk::PipelineBindPoint::GRAPHICS,
                                self.pipelines.quad_layout,
                                0,
                                &sets,
                                &[],
                            );
                            current_set = set;
                        }
                        device.cmd_set_scissor(commands, 0, &[scissor_rect(image.scissor)]);
                        let start = u32::try_from(*index).unwrap_or(u32::MAX);
                        device.cmd_draw(commands, 4, 1, 0, start);
                    }
                    PreparedOperation::Gradient(index) => {
                        op_index += 1;
                        let gradient = &self.prepared.gradients[*index];
                        if gradient.scissor.is_empty() {
                            continue;
                        }
                        let key = Arc::as_ptr(&gradient.ramp) as usize;
                        let Some(&set) = set_by_key.get(&key) else {
                            continue;
                        };
                        if current_pipeline != self.pipelines.gradient {
                            device.cmd_bind_pipeline(
                                commands,
                                vk::PipelineBindPoint::GRAPHICS,
                                self.pipelines.gradient,
                            );
                            current_pipeline = self.pipelines.gradient;
                        }
                        if current_buffer != gradient_buffer {
                            let bindings = [gradient_buffer];
                            let offsets = [0u64];
                            device.cmd_bind_vertex_buffers(commands, 0, &bindings, &offsets);
                            current_buffer = gradient_buffer;
                        }
                        if current_set != set {
                            let sets = [set];
                            device.cmd_bind_descriptor_sets(
                                commands,
                                vk::PipelineBindPoint::GRAPHICS,
                                self.pipelines.quad_layout,
                                0,
                                &sets,
                                &[],
                            );
                            current_set = set;
                        }
                        device.cmd_set_scissor(commands, 0, &[scissor_rect(gradient.scissor)]);
                        let start = u32::try_from(*index).unwrap_or(u32::MAX);
                        device.cmd_draw(commands, 4, 1, 0, start);
                    }
                    PreparedOperation::Text(first) => {
                        let scissor = self.prepared.texts[*first].scissor;
                        if scissor.is_empty() {
                            op_index += 1;
                            continue;
                        }
                        let mut last = *first;
                        let mut next = op_index + 1;
                        while next < operations.len() {
                            if let PreparedOperation::Text(text) = &operations[next]
                                && *text == last + 1
                                && self.prepared.texts[*text].scissor == scissor
                            {
                                last = *text;
                                next += 1;
                            } else {
                                break;
                            }
                        }
                        op_index = next;
                        if current_pipeline != self.pipelines.quad {
                            device.cmd_bind_pipeline(
                                commands,
                                vk::PipelineBindPoint::GRAPHICS,
                                self.pipelines.quad,
                            );
                            current_pipeline = self.pipelines.quad;
                        }
                        if current_buffer != quad_buffer {
                            let bindings = [quad_buffer];
                            let offsets = [0u64];
                            device.cmd_bind_vertex_buffers(commands, 0, &bindings, &offsets);
                            current_buffer = quad_buffer;
                        }
                        if current_set != atlas_set {
                            let sets = [atlas_set];
                            device.cmd_bind_descriptor_sets(
                                commands,
                                vk::PipelineBindPoint::GRAPHICS,
                                self.pipelines.quad_layout,
                                0,
                                &sets,
                                &[],
                            );
                            current_set = atlas_set;
                        }
                        device.cmd_set_scissor(commands, 0, &[scissor_rect(scissor)]);
                        let start = u32::try_from(image_count + first).unwrap_or(u32::MAX);
                        let count = u32::try_from(last - first + 1).unwrap_or(u32::MAX);
                        device.cmd_draw(commands, 4, count, 0, start);
                    }
                    PreparedOperation::Texture(index) => {
                        op_index += 1;
                        let texture = &self.prepared.textures[*index];
                        if texture.scissor.is_empty() {
                            continue;
                        }
                        let set = texture_sets
                            .get(&texture.texture)
                            .copied()
                            .expect("external textures were validated before encoding");
                        if current_pipeline != self.pipelines.external {
                            device.cmd_bind_pipeline(
                                commands,
                                vk::PipelineBindPoint::GRAPHICS,
                                self.pipelines.external,
                            );
                            current_pipeline = self.pipelines.external;
                        }
                        if current_buffer != quad_buffer {
                            let bindings = [quad_buffer];
                            let offsets = [0u64];
                            device.cmd_bind_vertex_buffers(commands, 0, &bindings, &offsets);
                            current_buffer = quad_buffer;
                        }
                        if current_set != set {
                            let sets = [set];
                            device.cmd_bind_descriptor_sets(
                                commands,
                                vk::PipelineBindPoint::GRAPHICS,
                                self.pipelines.quad_layout,
                                0,
                                &sets,
                                &[],
                            );
                            current_set = set;
                        }
                        device.cmd_set_scissor(commands, 0, &[scissor_rect(texture.scissor)]);
                        let start =
                            u32::try_from(image_count + text_count + index).unwrap_or(u32::MAX);
                        device.cmd_draw(commands, 4, 1, 0, start);
                    }
                }
            }
            device.cmd_end_render_pass(commands);
        }
        self.retained = true;
        self.stats.rasterized_frames += 1;
        self.stats.last_vertices = (self.prepared.shape_instances.len()
            + self.prepared.quad_instances.len()
            + self.prepared.gradient_instances.len()
            + self.prepared.layer_instances.len())
            * 4;
        self.stats.last_draws = self.prepared.operations.len();
        Ok(())
    }

    /// Copies the retained frame into a swapchain image and presents it.
    ///
    /// Call [`Self::render`] first. The copy covers the smaller of the two
    /// extents; resize the renderer together with the swapchain to keep them
    /// equal.
    ///
    /// If the surface switched to a format the target cannot copy into, the
    /// target is rebuilt in the surface format and [`PresentStatus::OutOfDate`]
    /// is returned without showing anything: the retained frame died with the
    /// old target, so the caller must render again (in full) and present once
    /// more. Window-bound callers avoid this entirely by constructing the
    /// renderer in the swapchain's format.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NoRetainedFrame`] when nothing was rasterized yet, or
    /// an error when acquisition, recording, or submission fails.
    pub fn present(&mut self, swapchain: &mut ember::Swapchain) -> Result<PresentStatus> {
        if self.suspended {
            return Ok(PresentStatus::Skipped);
        }
        if !self.retained {
            return Err(Error::NoRetainedFrame);
        }
        if swapchain.format() != self.target.format {
            // Rare: the surface switched to a format the target cannot copy
            // into. Rebuild in the surface format and report the frame as not
            // shown; the caller repaints in full (the retained frame died with
            // the old target) and presents again. Copying the freshly cleared
            // target here would show one black frame.
            self.retarget(swapchain.format())?;
            return Ok(PresentStatus::OutOfDate);
        }
        let Some(frame) = swapchain.acquire()? else {
            return Ok(PresentStatus::Skipped);
        };
        let copy_width = self.width.min(frame.width());
        let copy_height = self.height.min(frame.height());
        let device = self.context.device();
        // SAFETY: any prior render submit precedes this frame on the same
        // queue; the barriers transition both images for the copy and present.
        unsafe {
            record_present_copy(
                device,
                frame.commands(),
                self.target.texture.handle(),
                frame.image(),
                copy_width,
                copy_height,
            );
        }
        let status = frame.present()?;
        self.swapchain_submit_pending = true;
        Ok(status)
    }

    /// Renders and presents in one call — and a single `vkQueueSubmit`.
    ///
    /// Uploads, rasterization into the retained offscreen target, and the copy
    /// into the acquired swapchain image are all recorded into the swapchain
    /// frame's command buffer and submitted together, locked 1:1 to the
    /// swapchain's 2-slot frame-in-flight ring.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::render`] and [`Self::present`].
    pub fn render_to_swapchain(
        &mut self,
        display_list: &DisplayList,
        scale_factor: f32,
        damage: FrameDamage,
        swapchain: &mut ember::Swapchain,
    ) -> Result<PresentStatus> {
        if !scale_factor.is_finite() || scale_factor <= 0.0 {
            return Err(Error::InvalidScaleFactor);
        }
        if self.dirty {
            self.rebuild()?;
        }
        if self.suspended {
            self.stats.skipped_frames += 1;
            return Ok(PresentStatus::Skipped);
        }
        if swapchain.format() != self.target.format {
            self.retarget(swapchain.format())?;
        }
        let resolution = self.resolve_damage(display_list, scale_factor, damage);
        let Some(frame) = swapchain.acquire()? else {
            return Ok(PresentStatus::Skipped);
        };
        let commands = frame.commands();
        let copy_width = self.width.min(frame.width());
        let copy_height = self.height.min(frame.height());
        let swapchain_image = frame.image();
        match resolution {
            DamageResolution::Skip => {
                self.stats.skipped_frames += 1;
            }
            DamageResolution::Full | DamageResolution::Region(_, _) => {
                let region = match resolution {
                    DamageResolution::Region(rect, scissor) => Some((rect, scissor)),
                    _ => None,
                };
                // `swapchain.acquire()` already waited on the swapchain fence
                // for `slot_index`; wait on any earlier headless fence too.
                let slot_index = frame.slot();
                self.slots[slot_index].wait_fence()?;
                self.completed_frame = self.completed_frame.max(self.slots[slot_index].last_frame);
                self.record_frame_into(slot_index, commands, display_list, scale_factor, region)?;
            }
        }
        // SAFETY: `commands` is open outside any render pass and `self.target`
        // ended in `SHADER_READ_ONLY_OPTIMAL`.
        unsafe {
            record_present_copy(
                self.context.device(),
                commands,
                self.target.texture.handle(),
                swapchain_image,
                copy_width,
                copy_height,
            );
        }
        let status = frame.present()?;
        self.swapchain_submit_pending = true;
        Ok(status)
    }

    /// Rebuilds the target at the desired size, keeping the pipelines (the
    /// new render passes stay compatible).
    fn rebuild(&mut self) -> Result<()> {
        self.dirty = false;
        let (width, height) = self.desired;
        if width == 0 || height == 0 {
            self.suspended = true;
            self.retained = false;
            return Ok(());
        }
        self.drain_all()?;
        let device = self.context.device();
        // SAFETY: readback copies submitted by other owners may still reference
        // the old target; waiting drains them before it is freed.
        unsafe { device.device_wait_idle() }?;
        let target = Target::new(&self.context, self.target.format, width, height)?;
        self.target = target;
        self.width = width;
        self.height = height;
        self.suspended = false;
        self.retained = false;
        Ok(())
    }

    /// Rebuilds the target in a different format and clears it, so a present
    /// immediately afterwards copies defined (transparent) pixels.
    fn retarget(&mut self, format: vk::Format) -> Result<()> {
        self.drain_all()?;
        let device = self.context.device();
        // SAFETY: same drain contract as `rebuild`.
        unsafe { device.device_wait_idle() }?;
        let target = Target::new(&self.context, format, self.width, self.height)?;
        self.target = target;
        // Pooled layer targets were created in the old format and no longer
        // match the frame's render passes.
        self.layer_targets.clear();
        self.retained = false;
        self.clear_target()
    }

    /// Records and submits a clear-only pass over the whole target.
    fn clear_target(&mut self) -> Result<()> {
        let slot_index = self.next_slot;
        self.next_slot = (self.next_slot + 1) % FRAMES_IN_FLIGHT;
        self.slots[slot_index].wait_fence()?;
        let commands = self.slots[slot_index].buffer;
        let fence = self.slots[slot_index].fence;
        let device = self.context.device();
        // SAFETY: `wait_fence` made the recorder idle; the framebuffer matches.
        unsafe {
            device.reset_command_buffer(commands, vk::CommandBufferResetFlags::empty())?;
            device.begin_command_buffer(
                commands,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            let clear_values = [vk::ClearValue {
                color: vk::ClearColorValue {
                    float32: [0.0, 0.0, 0.0, 0.0],
                },
            }];
            let begin = vk::RenderPassBeginInfo::default()
                .render_pass(self.target.clear_pass)
                .framebuffer(self.target.framebuffer)
                .render_area(vk::Rect2D {
                    offset: vk::Offset2D::default(),
                    extent: vk::Extent2D {
                        width: self.width,
                        height: self.height,
                    },
                })
                .clear_values(&clear_values);
            device.cmd_begin_render_pass(commands, &begin, vk::SubpassContents::INLINE);
            device.cmd_end_render_pass(commands);
            device.end_command_buffer(commands)?;
            let command_buffers = [commands];
            let submits = [vk::SubmitInfo::default().command_buffers(&command_buffers)];
            device.queue_submit(self.context.queue(), &submits, fence)?;
        }
        self.slots[slot_index].fence_pending = true;
        Ok(())
    }

    /// Encodes one backdrop blur: capture the parent's pixels beneath the
    /// bounds, run the Kawase down/up chain through pooled targets, and
    /// composite the result back through the layer pipeline. Leaves the
    /// parent pass open with its pixels intact.
    #[allow(clippy::too_many_arguments)]
    fn encode_backdrop(
        &self,
        commands: vk::CommandBuffer,
        backdrop: &PreparedBackdrop,
        parent: &BackdropParent,
        backdrop_buffer: vk::Buffer,
        layer_buffer: vk::Buffer,
        pool_sets: &HashMap<usize, vk::DescriptorSet>,
    ) {
        let targets = &self.layer_targets.targets;
        let set_of = |index: usize| {
            pool_sets
                .get(&index)
                .copied()
                .expect("backdrop target has a descriptor set")
        };
        self.backdrop_pass(
            commands,
            &targets[backdrop.targets[0]],
            self.pipelines.backdrop_blit,
            backdrop_buffer,
            parent.set,
            &backdrop.quads[0],
            true,
        );
        for step in 0..backdrop.passes {
            self.backdrop_pass(
                commands,
                &targets[backdrop.targets[step + 1]],
                self.pipelines.backdrop_down,
                backdrop_buffer,
                set_of(backdrop.targets[step]),
                &backdrop.quads[1 + step],
                true,
            );
        }
        for (index, step) in (1..=backdrop.passes).rev().enumerate() {
            self.backdrop_pass(
                commands,
                &targets[backdrop.targets[step - 1]],
                self.pipelines.backdrop_up,
                backdrop_buffer,
                set_of(backdrop.targets[step]),
                &backdrop.quads[1 + backdrop.passes + index],
                false,
            );
        }
        let device = self.context.device();
        let clear_values = [vk::ClearValue {
            color: vk::ClearColorValue {
                float32: [0.0, 0.0, 0.0, 0.0],
            },
        }];
        // SAFETY: `commands` is recording outside any render pass; every handle
        // belongs to this device and the framebuffer matches the pass.
        unsafe {
            let begin = vk::RenderPassBeginInfo::default()
                .render_pass(parent.load_pass)
                .framebuffer(parent.framebuffer)
                .render_area(vk::Rect2D {
                    offset: vk::Offset2D::default(),
                    extent: vk::Extent2D {
                        width: parent.width,
                        height: parent.height,
                    },
                })
                .clear_values(&clear_values);
            device.cmd_begin_render_pass(commands, &begin, vk::SubpassContents::INLINE);
            let viewport = vk::Viewport {
                x: 0.0,
                y: 0.0,
                width: u32_to_f32(parent.width),
                height: u32_to_f32(parent.height),
                min_depth: 0.0,
                max_depth: 1.0,
            };
            device.cmd_set_viewport(commands, 0, &[viewport]);
            device.cmd_set_scissor(
                commands,
                0,
                &[scissor_rect(Scissor::full(parent.width, parent.height))],
            );
            push_inv_target_size(
                device,
                commands,
                self.pipelines.quad_layout,
                parent.width,
                parent.height,
            );
            device.cmd_bind_pipeline(
                commands,
                vk::PipelineBindPoint::GRAPHICS,
                self.pipelines.layer,
            );
            let bindings = [layer_buffer];
            let offsets = [0u64];
            device.cmd_bind_vertex_buffers(commands, 0, &bindings, &offsets);
            let sets = [set_of(backdrop.targets[0])];
            device.cmd_bind_descriptor_sets(
                commands,
                vk::PipelineBindPoint::GRAPHICS,
                self.pipelines.quad_layout,
                0,
                &sets,
                &[],
            );
            device.cmd_set_scissor(commands, 0, &[scissor_rect(backdrop.composite_scissor)]);
            device.cmd_draw(commands, 4, 1, 0, backdrop.composite_instances.start);
        }
    }

    /// One full-screen backdrop pass: bind the pass pipeline and source set,
    /// draw the quad over every texel, and end shader-readable.
    #[allow(clippy::too_many_arguments)]
    fn backdrop_pass(
        &self,
        commands: vk::CommandBuffer,
        pooled: &PooledLayerTarget,
        pipeline: vk::Pipeline,
        vertex_buffer: vk::Buffer,
        set: vk::DescriptorSet,
        quad: &std::ops::Range<u32>,
        clear: bool,
    ) {
        let device = self.context.device();
        let clear_values = [vk::ClearValue {
            color: vk::ClearColorValue {
                float32: [0.0, 0.0, 0.0, 0.0],
            },
        }];
        // SAFETY: `commands` is recording outside any render pass; every handle
        // belongs to this device and the framebuffer matches the pass.
        unsafe {
            let begin = vk::RenderPassBeginInfo::default()
                .render_pass(if clear {
                    pooled.target.clear_pass
                } else {
                    pooled.target.load_pass
                })
                .framebuffer(pooled.target.framebuffer)
                .render_area(vk::Rect2D {
                    offset: vk::Offset2D::default(),
                    extent: vk::Extent2D {
                        width: pooled.width,
                        height: pooled.height,
                    },
                })
                .clear_values(&clear_values);
            device.cmd_begin_render_pass(commands, &begin, vk::SubpassContents::INLINE);
            let viewport = vk::Viewport {
                x: 0.0,
                y: 0.0,
                width: u32_to_f32(pooled.width),
                height: u32_to_f32(pooled.height),
                min_depth: 0.0,
                max_depth: 1.0,
            };
            device.cmd_set_viewport(commands, 0, &[viewport]);
            device.cmd_set_scissor(
                commands,
                0,
                &[scissor_rect(Scissor::full(pooled.width, pooled.height))],
            );
            device.cmd_bind_pipeline(commands, vk::PipelineBindPoint::GRAPHICS, pipeline);
            let bindings = [vertex_buffer];
            let offsets = [0u64];
            device.cmd_bind_vertex_buffers(commands, 0, &bindings, &offsets);
            let sets = [set];
            device.cmd_bind_descriptor_sets(
                commands,
                vk::PipelineBindPoint::GRAPHICS,
                self.pipelines.quad_layout,
                0,
                &sets,
                &[],
            );
            device.cmd_draw(commands, 4, quad.end - quad.start, 0, quad.start);
            device.cmd_end_render_pass(commands);
        }
    }

    /// Waits for every in-flight frame slot and releases all deferred
    /// retirements. Used before readback, resize, retarget, and teardown.
    fn drain_all(&mut self) -> Result<()> {
        for slot in &mut self.slots {
            slot.wait_fence()?;
        }
        if self.swapchain_submit_pending {
            // SAFETY: the queue belongs to this device.
            unsafe { self.context.device().queue_wait_idle(self.context.queue()) }?;
            self.swapchain_submit_pending = false;
        }
        self.completed_frame = self.frame_counter;
        for slot in &mut self.slots {
            slot.release_completed()?;
        }
        Ok(())
    }
}

impl Drop for VulkanRenderer {
    fn drop(&mut self) {
        let _ = self.drain_all();
        // SAFETY: draining plus the idle wait makes every slot, target, and
        // pipeline safe to destroy when their own `Drop` impls run.
        unsafe {
            let _ = self.context.device().device_wait_idle();
        }
    }
}

/// Records the layout transitions and image copy from the retained offscreen
/// target into a swapchain image, returning the retained target to
/// `SHADER_READ_ONLY_OPTIMAL` and transitioning the swapchain image to
/// `PRESENT_SRC_KHR`.
unsafe fn record_present_copy(
    device: &ash::Device,
    commands: vk::CommandBuffer,
    src_target: vk::Image,
    dst_swapchain: vk::Image,
    copy_width: u32,
    copy_height: u32,
) {
    let subresource = vk::ImageSubresourceLayers::default()
        .aspect_mask(vk::ImageAspectFlags::COLOR)
        .mip_level(0)
        .base_array_layer(0)
        .layer_count(1);
    let region = vk::ImageCopy::default()
        .src_subresource(subresource)
        .dst_subresource(subresource)
        .extent(vk::Extent3D {
            width: copy_width,
            height: copy_height,
            depth: 1,
        });
    // SAFETY: caller guarantees `commands` is recording outside a render pass
    // and both images belong to `device`.
    unsafe {
        image_barrier(
            device,
            commands,
            src_target,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            vk::PipelineStageFlags::TRANSFER,
            vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
            vk::AccessFlags::TRANSFER_READ,
        );
        image_barrier(
            device,
            commands,
            dst_swapchain,
            vk::ImageLayout::UNDEFINED,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            vk::PipelineStageFlags::TOP_OF_PIPE,
            vk::PipelineStageFlags::TRANSFER,
            vk::AccessFlags::empty(),
            vk::AccessFlags::TRANSFER_WRITE,
        );
        let regions = [region];
        device.cmd_copy_image(
            commands,
            src_target,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            dst_swapchain,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            &regions,
        );
        // Return the target to shader-readable so the next damage render
        // (load pass) and any readback find it in the layout they expect.
        image_barrier(
            device,
            commands,
            src_target,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            vk::PipelineStageFlags::TRANSFER,
            vk::PipelineStageFlags::FRAGMENT_SHADER,
            vk::AccessFlags::TRANSFER_READ,
            vk::AccessFlags::SHADER_READ,
        );
        image_barrier(
            device,
            commands,
            dst_swapchain,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            vk::ImageLayout::PRESENT_SRC_KHR,
            vk::PipelineStageFlags::TRANSFER,
            vk::PipelineStageFlags::BOTTOM_OF_PIPE,
            vk::AccessFlags::TRANSFER_WRITE,
            vk::AccessFlags::empty(),
        );
    }
}

/// Prefers the swapchain's usual BGRA order so presentation is a plain copy.
fn choose_target_format(context: &Context) -> Result<vk::Format> {
    for format in [vk::Format::B8G8R8A8_SRGB, vk::Format::R8G8B8A8_SRGB] {
        if format_supported(context, format) {
            return Ok(format);
        }
    }
    Err(Error::UnsupportedFormat)
}

/// Whether the device can render into and copy from `format` with optimal
/// tiling — the two uses a retained target needs.
fn format_supported(context: &Context, format: vk::Format) -> bool {
    let instance = context.instance();
    let physical = context.physical_device();
    // SAFETY: the physical device belongs to this instance.
    let properties = unsafe { instance.get_physical_device_format_properties(physical, format) };
    let needed = vk::FormatFeatureFlags::COLOR_ATTACHMENT | vk::FormatFeatureFlags::TRANSFER_SRC;
    properties.optimal_tiling_features.contains(needed)
}

/// One color attachment pass ending shader-readable, so readback copies and
/// presentation find the target in a known layout. `load` selects between a
/// full clear and a damage repaint over retained pixels.
fn create_render_pass(
    device: &ash::Device,
    format: vk::Format,
    load: bool,
) -> Result<vk::RenderPass> {
    let attachment = vk::AttachmentDescription::default()
        .format(format)
        .samples(vk::SampleCountFlags::TYPE_1)
        .load_op(if load {
            vk::AttachmentLoadOp::LOAD
        } else {
            vk::AttachmentLoadOp::CLEAR
        })
        .store_op(vk::AttachmentStoreOp::STORE)
        .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
        .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
        .initial_layout(if load {
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL
        } else {
            vk::ImageLayout::UNDEFINED
        })
        .final_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
    let color_reference = vk::AttachmentReference::default()
        .attachment(0)
        .layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);
    let subpass = vk::SubpassDescription::default()
        .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
        .color_attachments(core::slice::from_ref(&color_reference));
    // The load pass repaints over retained pixels whose last use may be a
    // previous paint (color attachment), a present copy (transfer read), or
    // the shader-read barrier that follows a present. Wait on all of them.
    let dependency = vk::SubpassDependency::default()
        .src_subpass(vk::SUBPASS_EXTERNAL)
        .dst_subpass(0)
        .src_stage_mask(
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                | vk::PipelineStageFlags::TRANSFER
                | vk::PipelineStageFlags::FRAGMENT_SHADER,
        )
        .src_access_mask(
            vk::AccessFlags::COLOR_ATTACHMENT_WRITE
                | vk::AccessFlags::TRANSFER_READ
                | vk::AccessFlags::SHADER_READ,
        )
        .dst_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
        .dst_access_mask(
            vk::AccessFlags::COLOR_ATTACHMENT_READ | vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
        );
    let attachments = [attachment];
    let subpasses = [subpass];
    let dependencies = [dependency];
    let create_info = vk::RenderPassCreateInfo::default()
        .attachments(&attachments)
        .subpasses(&subpasses)
        .dependencies(&dependencies);
    // SAFETY: the slices are valid for the duration of the call.
    unsafe { device.create_render_pass(&create_info, None) }.map_err(Into::into)
}

/// Pushes `[1.0 / width, 1.0 / height]` for the active render target so vertex
/// shaders convert physical pixel coordinates to NDC without a uniform buffer.
/// `shape_layout` and `quad_layout` declare identical push constant ranges, so
/// one push stays valid across every pipeline in the pass.
unsafe fn push_inv_target_size(
    device: &ash::Device,
    commands: vk::CommandBuffer,
    layout: vk::PipelineLayout,
    width: u32,
    height: u32,
) {
    let inv = [1.0 / u32_to_f32(width), 1.0 / u32_to_f32(height)];
    // SAFETY: the caller guarantees `commands` is recording and `layout`
    // declares an 8-byte VERTEX push constant range at offset 0.
    unsafe {
        device.cmd_push_constants(
            commands,
            layout,
            vk::ShaderStageFlags::VERTEX,
            0,
            bytemuck::bytes_of(&inv),
        );
    }
}

fn scissor_rect(scissor: Scissor) -> vk::Rect2D {
    vk::Rect2D {
        offset: vk::Offset2D {
            x: i32::try_from(scissor.x).unwrap_or(i32::MAX),
            y: i32::try_from(scissor.y).unwrap_or(i32::MAX),
        },
        extent: vk::Extent2D {
            width: scissor.width,
            height: scissor.height,
        },
    }
}

/// Creates a descriptor pool sized for `max_sets` textured-quad sets.
fn create_descriptor_pool(device: &ash::Device, max_sets: u32) -> Result<vk::DescriptorPool> {
    // Each set holds one sampled image and one sampler.
    let pool_sizes = [
        vk::DescriptorPoolSize::default()
            .ty(vk::DescriptorType::SAMPLED_IMAGE)
            .descriptor_count(max_sets),
        vk::DescriptorPoolSize::default()
            .ty(vk::DescriptorType::SAMPLER)
            .descriptor_count(max_sets),
    ];
    let info = vk::DescriptorPoolCreateInfo::default()
        .max_sets(max_sets)
        .pool_sizes(&pool_sizes);
    // SAFETY: the pool sizes slice is valid for the duration of the call.
    Ok(unsafe { device.create_descriptor_pool(&info, None) }?)
}

/// Allocates `count` descriptor sets from the pool, one per distinct texture.
fn allocate_descriptor_sets(
    device: &ash::Device,
    pool: vk::DescriptorPool,
    layout: vk::DescriptorSetLayout,
    count: usize,
) -> Result<Vec<vk::DescriptorSet>> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let layouts = vec![layout; count];
    let info = vk::DescriptorSetAllocateInfo::default()
        .descriptor_pool(pool)
        .set_layouts(&layouts);
    // SAFETY: the pool was reset or recreated for this frame and holds enough
    // sets; the layouts slice is valid for the duration of the call.
    Ok(unsafe { device.allocate_descriptor_sets(&info) }?)
}

/// Points a descriptor set at a shader-readable texture and a sampler.
fn write_descriptor_set(
    device: &ash::Device,
    set: vk::DescriptorSet,
    view: vk::ImageView,
    sampler: vk::Sampler,
) {
    let image_info = [vk::DescriptorImageInfo::default()
        .image_view(view)
        .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
    let sampler_info = [vk::DescriptorImageInfo::default().sampler(sampler)];
    let writes = [
        vk::WriteDescriptorSet::default()
            .dst_set(set)
            .dst_binding(0)
            .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
            .image_info(&image_info),
        vk::WriteDescriptorSet::default()
            .dst_set(set)
            .dst_binding(1)
            .descriptor_type(vk::DescriptorType::SAMPLER)
            .image_info(&sampler_info),
    ];
    // SAFETY: the set was allocated this frame; the view and sampler belong to
    // this device and outlive the frame's draws.
    unsafe { device.update_descriptor_sets(&writes, &[]) };
}

/// Records one image layout transition for a single-mip, single-layer image.
#[allow(clippy::too_many_arguments)]
unsafe fn image_barrier(
    device: &ash::Device,
    commands: vk::CommandBuffer,
    image: vk::Image,
    old_layout: vk::ImageLayout,
    new_layout: vk::ImageLayout,
    src_stage: vk::PipelineStageFlags,
    dst_stage: vk::PipelineStageFlags,
    src_access: vk::AccessFlags,
    dst_access: vk::AccessFlags,
) {
    let barrier = vk::ImageMemoryBarrier::default()
        .image(image)
        .old_layout(old_layout)
        .new_layout(new_layout)
        .src_access_mask(src_access)
        .dst_access_mask(dst_access)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .subresource_range(
            vk::ImageSubresourceRange::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .base_mip_level(0)
                .level_count(1)
                .base_array_layer(0)
                .layer_count(1),
        );
    let barriers = [barrier];
    // SAFETY: the caller guarantees the buffer is recording and the image
    // belongs to this device.
    unsafe {
        device.cmd_pipeline_barrier(
            commands,
            src_stage,
            dst_stage,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &barriers,
        );
    }
}

fn u32_to_f32(value: u32) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    {
        value as f32
    }
}

fn premultiplied_linear_clear(color: drawen_core::Color) -> [f32; 4] {
    let alpha = color.alpha.clamp(0.0, 1.0);
    if alpha <= 0.0 {
        return [0.0, 0.0, 0.0, 0.0];
    }
    [
        srgb_to_linear(color.red.clamp(0.0, 1.0)) * alpha,
        srgb_to_linear(color.green.clamp(0.0, 1.0)) * alpha,
        srgb_to_linear(color.blue.clamp(0.0, 1.0)) * alpha,
        alpha,
    ]
}

fn srgb_to_linear(value: f32) -> f32 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(value: f32) -> f32 {
    if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}

fn float_to_byte(value: f32) -> u8 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        (value.clamp(0.0, 1.0) * 255.0).round() as u8
    }
}

#[cfg(test)]
mod clear_tests {
    use drawen_core::Color;

    use super::premultiplied_linear_clear;

    #[test]
    fn premultiplied_linear_clear_preserves_real_alpha() {
        assert_eq!(premultiplied_linear_clear(Color::TRANSPARENT), [0.0; 4]);
        let half_white = premultiplied_linear_clear(Color::rgba(1.0, 1.0, 1.0, 0.5));
        assert!((half_white[0] - 0.5).abs() <= 1e-6);
        assert!((half_white[1] - 0.5).abs() <= 1e-6);
        assert!((half_white[2] - 0.5).abs() <= 1e-6);
        assert!((half_white[3] - 0.5).abs() <= 1e-6);
    }
}
