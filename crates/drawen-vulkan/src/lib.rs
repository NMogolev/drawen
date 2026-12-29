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

mod descriptors;
mod error;
mod image_cache;
mod pipeline;
mod prepare;
mod text_atlas;
mod text_bitmap;
mod window;

use core::ffi::CStr;
use std::collections::HashMap;
use std::time::Instant;

use ash::vk::{self, Handle};
use drawen_core::Affine;
use drawen_render::{DisplayList, FrameDamage, TextureId};
use ember::{
    AddressMode, Buffer, BufferUsage, Context, FRAMES_IN_FLIGHT, Memory, MipmapMode, PipelineCache,
    SamplerCache, SamplerDesc, StagingRing, Texture, TextureUsage, TimestampQueryPool,
};

#[cfg(unix)]
pub use ember::{
    DRM_FORMAT_ABGR8888, DRM_FORMAT_ABGR2101010, DRM_FORMAT_ABGR16161616F, DRM_FORMAT_ARGB8888,
    DRM_FORMAT_ARGB2101010, DRM_FORMAT_MOD_INVALID, DRM_FORMAT_MOD_LINEAR, DRM_FORMAT_R8,
    DRM_FORMAT_XBGR8888, DRM_FORMAT_XBGR2101010, DRM_FORMAT_XBGR16161616F, DRM_FORMAT_XRGB8888,
    DRM_FORMAT_XRGB2101010, DmaBufDesc, DmaBufExportInfo, DmaBufExportLayout, DmaBufExportPlane,
    DmaBufPlane, DrmModifierProperties, drm_fourcc,
};
pub use ember::{
    Filter, Format, PixelRect, PresentMode, PresentStatus, QueuePriority, RenderTarget,
    SignalSemaphore, SubmitSync, SwapchainColorSpace, SyncSemaphore, TimelineSemaphore,
    WaitSemaphore,
};
pub use error::{Error, Result};
pub use window::WindowRenderer;

/// The ember crate this renderer is built on, re-exported so applications can
/// create textures and samplers on the same device without a direct dependency.
pub use ember;

use descriptors::DescriptorAllocator;
use image_cache::ImageCache;
use pipeline::Pipelines;
use prepare::{
    BackdropInstance, GradientInstance, LayerInstance, PreparedBackdrop, PreparedFrame,
    PreparedOperation, QuadInstance, Scissor, ShapeInstance, coalesce_scissors,
};
use text_atlas::TextAtlasCache;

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
    /// CPU time spent preparing instances, damage, and staged uploads for the
    /// most recent rasterized frame, in nanoseconds.
    pub last_cpu_prepare_ns: u64,
    /// CPU time spent recording Vulkan commands for the most recent rasterized
    /// frame, in nanoseconds.
    pub last_cpu_encode_ns: u64,
    /// GPU execution time measured via `VkQueryPool` timestamps for the most
    /// recently completed frame slot, in nanoseconds (0 if unsupported or not
    /// yet completed).
    pub last_gpu_ns: u64,
}

impl RendererStats {
    /// CPU prepare time of the most recent rasterized frame in microseconds.
    #[must_use]
    pub fn cpu_prepare_us(&self) -> f64 {
        #[allow(clippy::cast_precision_loss)]
        {
            self.last_cpu_prepare_ns as f64 / 1_000.0
        }
    }

    /// CPU command-encoding time of the most recent rasterized frame in
    /// microseconds.
    #[must_use]
    pub fn cpu_encode_us(&self) -> f64 {
        #[allow(clippy::cast_precision_loss)]
        {
            self.last_cpu_encode_ns as f64 / 1_000.0
        }
    }

    /// GPU execution time of the most recently completed frame in microseconds.
    #[must_use]
    pub fn gpu_us(&self) -> f64 {
        #[allow(clippy::cast_precision_loss)]
        {
            self.last_gpu_ns as f64 / 1_000.0
        }
    }
}

/// The retained offscreen frame (or a pooled layer target): texture,
/// framebuffer, persistent descriptor set, and the two render passes (clear
/// for full repaints, load for damage repaints).
struct Target {
    context: Context,
    texture: Texture,
    framebuffer: vk::Framebuffer,
    clear_pass: vk::RenderPass,
    load_pass: vk::RenderPass,
    format: vk::Format,
    descriptor_set: vk::DescriptorSet,
}

impl Target {
    fn new(
        context: &Context,
        format: vk::Format,
        width: u32,
        height: u32,
        descriptor_set: vk::DescriptorSet,
    ) -> Result<Self> {
        let target = Self::with_usage(
            context,
            format,
            width,
            height,
            // SAMPLED lets a backdrop blur capture the retained frame's pixels;
            // TRANSFER_SRC feeds readback and presentation copies.
            TextureUsage::RENDER_TARGET | TextureUsage::SAMPLED | TextureUsage::TRANSFER_SRC,
            descriptor_set,
        )?;
        context.set_object_name(target.texture.handle(), c"ember retained target");
        context.set_object_name(target.framebuffer, c"ember retained framebuffer");
        Ok(target)
    }

    fn with_usage(
        context: &Context,
        format: vk::Format,
        width: u32,
        height: u32,
        usage: TextureUsage,
        descriptor_set: vk::DescriptorSet,
    ) -> Result<Self> {
        let ember_format = Format::from_vk(format).ok_or(Error::UnsupportedFormat)?;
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
            descriptor_set,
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

    /// Takes an idle target of exactly the requested size or creates one
    /// (with a persistent descriptor set written once).
    fn acquire(
        &mut self,
        context: &Context,
        format: vk::Format,
        width: u32,
        height: u32,
        descriptors: &mut DescriptorAllocator,
        sampler: vk::Sampler,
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
        let mut target = Target::with_usage(
            context,
            format,
            width,
            height,
            TextureUsage::RENDER_TARGET | TextureUsage::SAMPLED,
            vk::DescriptorSet::null(),
        )?;
        target.descriptor_set = descriptors.allocate(target.texture.view(), sampler)?;
        context.set_object_name(target.texture.handle(), c"ember layer target");
        context.set_object_name(target.framebuffer, c"ember layer framebuffer");
        let byte_count =
            u64::from(width) * u64::from(height) * target.texture.format().bytes_per_texel();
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

    /// Drops every target and recycles their descriptor sets; used when the
    /// frame format changes and pooled targets no longer match the pipelines.
    /// The caller drains first.
    fn clear(&mut self, descriptors: &mut DescriptorAllocator) {
        for pooled in self.targets.drain(..) {
            descriptors.recycle(pooled.target.descriptor_set);
        }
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
/// dynamic instance buffers, batched staging ring, and deferred retirements
/// that stay alive until this slot's GPU work completes.
struct FrameSlot {
    context: Context,
    pool: vk::CommandPool,
    buffer: vk::CommandBuffer,
    fence: vk::Fence,
    fence_pending: bool,
    timestamps_written: bool,
    last_frame: u64,
    vertex_buffer: Option<Buffer>,
    path_buffer: Option<Buffer>,
    quad_buffer: Option<Buffer>,
    gradient_buffer: Option<Buffer>,
    layer_buffer: Option<Buffer>,
    backdrop_buffer: Option<Buffer>,
    upload_ring: Option<StagingRing>,
    dedicated_staging: Vec<Buffer>,
    retired_textures: Vec<(Texture, vk::DescriptorSet)>,
    retired_targets: Vec<Target>,
    retired_sets: Vec<vk::DescriptorSet>,
    #[cfg(unix)]
    sync_wait_sems: Vec<SyncSemaphore>,
    #[cfg(unix)]
    sync_signal_sem: Option<SyncSemaphore>,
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
        Ok(Self {
            context: context.clone(),
            pool,
            buffer,
            fence,
            fence_pending: false,
            timestamps_written: false,
            last_frame: 0,
            vertex_buffer: None,
            path_buffer: None,
            quad_buffer: None,
            gradient_buffer: None,
            layer_buffer: None,
            backdrop_buffer: None,
            upload_ring: None,
            dedicated_staging: Vec::new(),
            retired_textures: Vec::new(),
            retired_targets: Vec::new(),
            retired_sets: Vec::new(),
            #[cfg(unix)]
            sync_wait_sems: Vec::new(),
            #[cfg(unix)]
            sync_signal_sem: None,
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

    /// Drops resources retired on this slot's previous use, recycles their
    /// descriptor sets, and resets its staging ring cursor. Caller must have
    /// waited on this slot's fence first.
    fn release_completed(&mut self, descriptors: &mut DescriptorAllocator) -> Result<()> {
        self.dedicated_staging.clear();
        for (_texture, set) in self.retired_textures.drain(..) {
            if !set.is_null() {
                descriptors.recycle(set);
            }
        }
        for target in self.retired_targets.drain(..) {
            descriptors.recycle(target.descriptor_set);
        }
        for set in self.retired_sets.drain(..) {
            descriptors.recycle(set);
        }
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

    /// Releases per-slot dynamic instance buffers and the batched staging ring.
    /// Caller must have drained all in-flight GPU work first.
    fn release_scratch(&mut self) {
        self.vertex_buffer = None;
        self.path_buffer = None;
        self.quad_buffer = None;
        self.gradient_buffer = None;
        self.layer_buffer = None;
        self.backdrop_buffer = None;
        self.upload_ring = None;
        self.dedicated_staging.clear();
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
            if !self.pool.is_null() {
                device.destroy_command_pool(self.pool, None);
            }
        }
    }
}

/// Pixel encoding and alpha convention of a registered external texture.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ExternalColorSpace {
    /// Premultiplied sRGB (default — Wayland `ARGB8888`/`ABGR8888` and browser
    /// compositors).
    #[default]
    PremultipliedSrgb,
    /// Straight (unpremultiplied) sRGB.
    StraightSrgb,
    /// Premultiplied linear light (for example an offscreen Drawen target or
    /// hardware sRGB-decoded texture).
    Linear,
    /// HDR10 SMPTE ST 2084 PQ encoding (for example a 10-bit `Rgb10a2Unorm`
    /// HDR game DMA-BUF). Decoded to linear scRGB (`1.0` = 80 nits, peak
    /// 10,000 nits = `125.0`), and tone-mapped when composited onto an SDR
    /// target.
    PqSt2084,
    /// Extended linear scRGB float HDR (`Rgba16Float`, `1.0` = 80 nits,
    /// values `> 1.0` represent HDR highlights). Passed straight through on
    /// HDR targets and tone-mapped on SDR targets.
    ScRgbLinear,
    /// YUV / YCbCr planar format (reserved for NV12/P010 video DMA-BUFs paired
    /// with a `VkSamplerYcbcrConversion`).
    Yuv,
}

/// Shader-level upscaling mode for registered external textures.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ExternalUpscale {
    /// Standard hardware sampling (`Filter::Linear` or `Filter::Nearest`).
    #[default]
    Default,
    /// Anti-aliased pixel-art crisp scaling (sharp-bilinear): keeps texel
    /// interiors flat while anti-aliasing only the 1-screen-pixel boundary.
    Crisp,
    /// 1-pass Contrast Adaptive Sharpening (CAS-style 5-tap sharpening) over
    /// bilinear sampling.
    Sharp,
}

/// Format, alpha, and sampling metadata for an external texture registered
/// under a [`TextureId`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExternalTextureDesc {
    /// Color space and premultiplication convention.
    pub color_space: ExternalColorSpace,
    /// When `true`, the fragment shader forces `alpha = 1.0` and ignores the
    /// sampled alpha channel — preventing transparency or divide-by-alpha
    /// artifacts on opaque Wayland `XRGB8888` / `XBGR8888` buffers whose X byte
    /// may contain garbage.
    pub opaque: bool,
    /// Magnification/minification filter (`Filter::Linear` by default).
    pub filter: Filter,
    /// Optional shader-level upscaling filter (`Default`, `Crisp`, or `Sharp`).
    pub upscale: ExternalUpscale,
    /// Contrast-adaptive sharpening strength in `0.0..=1.0` when `Sharp`
    /// upscaling is active (default: `0.5`).
    pub sharpness: f32,
    /// Optional Vulkan YCbCr conversion handle (`vk::SamplerYcbcrConversion::null()`
    /// for RGB textures), reserved for future NV12/YUV DMA-BUF planes.
    pub ycbcr_conversion: vk::SamplerYcbcrConversion,
}

impl Default for ExternalTextureDesc {
    fn default() -> Self {
        Self {
            color_space: ExternalColorSpace::PremultipliedSrgb,
            opaque: false,
            filter: Filter::Linear,
            upscale: ExternalUpscale::Default,
            sharpness: 0.5,
            ycbcr_conversion: vk::SamplerYcbcrConversion::null(),
        }
    }
}

impl ExternalTextureDesc {
    /// Creates a descriptor for an opaque premultiplied sRGB surface (such as
    /// Wayland `XRGB8888` / `XBGR8888`).
    #[must_use]
    pub fn opaque() -> Self {
        Self {
            opaque: true,
            ..Self::default()
        }
    }

    /// Derives sensible defaults from an [`ember::Format`]: `*x*` formats
    /// default to `opaque: true`; sRGB formats default to `Linear` (hardware
    /// sRGB decode on sample); 16-bit float formats default to `ScRgbLinear`.
    #[must_use]
    pub fn for_format(format: Format) -> Self {
        match format {
            Format::Rgbx8Unorm
            | Format::Bgrx8Unorm
            | Format::Rgbx10a2Unorm
            | Format::Bgrx10a2Unorm => Self::opaque(),
            Format::Rgba8Srgb | Format::Bgra8Srgb => Self {
                color_space: ExternalColorSpace::Linear,
                ..Self::default()
            },
            Format::Rgba16Float => Self {
                color_space: ExternalColorSpace::ScRgbLinear,
                ..Self::default()
            },
            Format::Rgbx16Float => Self {
                color_space: ExternalColorSpace::ScRgbLinear,
                opaque: true,
                ..Self::default()
            },
            Format::R8Unorm
            | Format::Rgba8Unorm
            | Format::Bgra8Unorm
            | Format::Rgb10a2Unorm
            | Format::Bgr10a2Unorm => Self::default(),
        }
    }

    /// Sets whether the alpha channel is forced to `1.0` in the shader.
    #[must_use]
    pub const fn with_opaque(mut self, opaque: bool) -> Self {
        self.opaque = opaque;
        self
    }

    /// Sets the color-space convention.
    #[must_use]
    pub const fn with_color_space(mut self, color_space: ExternalColorSpace) -> Self {
        self.color_space = color_space;
        self
    }

    /// Sets the sampling filter (`Linear` or `Nearest`).
    #[must_use]
    pub const fn with_filter(mut self, filter: Filter) -> Self {
        self.filter = filter;
        self
    }

    /// Sets the shader-level upscaling filter (`Default`, `Crisp`, or `Sharp`).
    #[must_use]
    pub const fn with_upscale(mut self, upscale: ExternalUpscale) -> Self {
        self.upscale = upscale;
        self
    }

    /// Sets the Contrast Adaptive Sharpening strength (`0.0..=1.0`) used when
    /// [`ExternalUpscale::Sharp`] or `ImageFilter::Sharp` is active.
    #[must_use]
    pub const fn with_sharpness(mut self, sharpness: f32) -> Self {
        self.sharpness = sharpness.clamp(0.0, 1.0);
        self
    }

    /// Attaches a `VkSamplerYcbcrConversion` handle for YUV/YCbCr textures.
    #[must_use]
    pub const fn with_ycbcr_conversion(
        mut self,
        ycbcr_conversion: vk::SamplerYcbcrConversion,
    ) -> Self {
        self.ycbcr_conversion = ycbcr_conversion;
        self
    }
}

/// One registered external texture: its image view, format/sampling metadata,
/// lazily allocated persistent descriptor set, optional renderer-owned backing
/// texture (for CPU damage-updated buffers and imported DMA-BUFs), and pending
/// layout transition flag for freshly imported DMA-BUFs.
struct ExternalTexture {
    view: vk::ImageView,
    desc: ExternalTextureDesc,
    set_linear: Option<vk::DescriptorSet>,
    set_nearest: Option<vk::DescriptorSet>,
    owned: Option<Texture>,
    needs_layout_transition: bool,
}

/// Grows a per-slot persistent upload vertex/instance buffer to hold `bytes`,
/// doubling capacity so a steady UI never reallocates.
fn ensure_upload_buffer(
    context: &Context,
    slot: &mut Option<Buffer>,
    bytes: usize,
    debug_name: &CStr,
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
    context.set_object_name(buffer.handle(), debug_name);
    *slot = Some(buffer);
    Ok(())
}

/// Resolved damage action for a frame; partial damage details live in
/// `VulkanRenderer::scratch_damage_rects` and `scratch_damage_scissors`.
#[derive(Clone, Copy, Eq, PartialEq)]
enum DamageResolution {
    Skip,
    Full,
    Partial,
}

/// Primary render target for one frame: either the retained offscreen
/// `Target`, a swapchain image, or an arbitrary [`ember::RenderTarget`]
/// rendered directly without an intermediate copy.
#[derive(Clone, Copy)]
struct PrimaryTarget {
    framebuffer: vk::Framebuffer,
    clear_pass: vk::RenderPass,
    load_pass: vk::RenderPass,
    descriptor_set: vk::DescriptorSet,
    width: u32,
    height: u32,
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
    timestamp_pool: Option<TimestampQueryPool>,
    next_slot: usize,
    frame_counter: u64,
    completed_frame: u64,
    swapchain_submit_pending: bool,
    readback_buffer: Option<Buffer>,
    descriptors: DescriptorAllocator,
    pending_retired_sets: Vec<vk::DescriptorSet>,
    pending_retired_textures: Vec<(Texture, vk::DescriptorSet)>,
    external_upload_ring: Option<StagingRing>,
    images: ImageCache,
    layer_targets: LayerTargetPool,
    text_atlas: TextAtlasCache,
    external_textures: HashMap<TextureId, ExternalTexture>,
    // Owns the sampler handles the descriptor sets reference; dropping it would
    // destroy them. The handles themselves are cached below.
    #[allow(dead_code)]
    samplers: SamplerCache,
    image_sampler: vk::Sampler,
    text_sampler: vk::Sampler,
    prepared: PreparedFrame,
    // Reusable per-frame scratch buffers so steady frames do zero heap allocs.
    scratch_image_sets: Vec<vk::DescriptorSet>,
    scratch_gradient_sets: Vec<vk::DescriptorSet>,
    scratch_placements: Vec<(u32, u32)>,
    scratch_open_layers: Vec<usize>,
    scratch_damage_rects: Vec<drawen_core::Rect>,
    scratch_damage_scissors: Vec<Scissor>,
    consecutive_full_frames: u32,
    direct_present_frames: u64,
    clear_color: drawen_core::Color,
    sdr_white_level: f32,
    retained: bool,
    last_gpu_time_ns: Option<u64>,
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

    /// Creates a renderer whose pipelines and retained target use an explicit
    /// Vulkan color `format` (for example to match a DRM/KMS scanout buffer or
    /// offscreen [`RenderTarget`] format without a swapchain).
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidSize`] for a zero size, [`Error::UnsupportedFormat`]
    /// when `format` cannot be used as a color attachment on this device, or an
    /// error when pipelines or command resources cannot be created.
    pub fn with_format(
        context: &Context,
        width: u32,
        height: u32,
        format: vk::Format,
    ) -> Result<Self> {
        Self::build(context, width, height, PipelineCache::new(context)?, format)
    }

    /// The Vulkan pixel format this renderer's pipelines and targets use.
    #[must_use]
    pub const fn target_format(&self) -> vk::Format {
        self.target.format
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
        let mut target = Target::new(context, format, width, height, vk::DescriptorSet::null())?;
        let pipelines = Pipelines::new(context, target.clear_pass, pipeline_cache.handle())?;
        let mut descriptors = DescriptorAllocator::new(context, pipelines.descriptor_set_layout);
        let slots = [FrameSlot::new(context)?, FrameSlot::new(context)?];
        let timestamp_pool = TimestampQueryPool::new(context, FRAMES_IN_FLIGHT)?;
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
        target.descriptor_set = descriptors.allocate(target.texture.view(), image_sampler)?;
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
            timestamp_pool,
            next_slot: 0,
            frame_counter: 0,
            completed_frame: 0,
            swapchain_submit_pending: false,
            readback_buffer: None,
            descriptors,
            pending_retired_sets: Vec::new(),
            pending_retired_textures: Vec::new(),
            external_upload_ring: None,
            images,
            layer_targets: LayerTargetPool::new(LAYER_TARGET_BUDGET_BYTES),
            text_atlas,
            external_textures: HashMap::new(),
            samplers,
            image_sampler,
            text_sampler,
            prepared,
            scratch_image_sets: Vec::new(),
            scratch_gradient_sets: Vec::new(),
            scratch_placements: Vec::new(),
            scratch_open_layers: Vec::new(),
            scratch_damage_rects: Vec::new(),
            scratch_damage_scissors: Vec::new(),
            consecutive_full_frames: 0,
            direct_present_frames: 0,
            clear_color: drawen_core::Color::TRANSPARENT,
            sdr_white_level: 1.0,
            retained: false,
            last_gpu_time_ns: None,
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
            self.consecutive_full_frames = 0;
        }
    }

    /// Number of frames rendered directly into the swapchain image, skipping
    /// the offscreen retained target and full-frame `vkCmdCopyImage`.
    #[must_use]
    pub const fn direct_present_frames(&self) -> u64 {
        self.direct_present_frames
    }

    /// Returns the background color used to clear the framebuffer.
    #[must_use]
    pub const fn clear_color(&self) -> drawen_core::Color {
        self.clear_color
    }

    /// Sets the linear brightness multiplier applied to SDR UI elements and
    /// SDR external textures (default: `1.0`).
    ///
    /// On an scRGB HDR target (`R16G16B16A16_SFLOAT`, where `1.0` = 80 nits),
    /// setting `sdr_white_level` to `2.5` places SDR UI at 200 nits while HDR
    /// game surfaces (`PqSt2084` / `ScRgbLinear`) retain their full dynamic
    /// range; setting it lower (e.g. `0.5`–`1.0`) keeps OSD/shell overlays
    /// comfortable over an HDR game. Non-finite or non-positive values are
    /// ignored.
    pub fn set_sdr_white_level(&mut self, level: f32) {
        if level.is_finite() && level > 0.0 && (self.sdr_white_level - level).abs() > f32::EPSILON {
            self.sdr_white_level = level;
            self.retained = false;
            self.consecutive_full_frames = 0;
        }
    }

    /// Returns the active linear brightness multiplier for SDR content.
    #[must_use]
    pub const fn sdr_white_level(&self) -> f32 {
        self.sdr_white_level
    }

    /// Whether this renderer's target format is an extended-range linear HDR
    /// format (`R16G16B16A16_SFLOAT`).
    #[must_use]
    pub fn is_hdr_target(&self) -> bool {
        self.target.format == vk::Format::R16G16B16A16_SFLOAT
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
        self.register_view(
            id,
            texture.view(),
            ExternalTextureDesc::for_format(texture.format()),
        );
    }

    /// Registers `texture` under `id` with explicit format, alpha, and sampling
    /// metadata ([`ExternalTextureDesc`]).
    ///
    /// Use this when an opaque surface (`XRGB8888`/`XBGR8888`), straight-sRGB
    /// buffer, linear render target, or nearest-neighbor scaling is required.
    pub fn register_texture_with_desc(
        &mut self,
        id: TextureId,
        texture: &Texture,
        desc: ExternalTextureDesc,
    ) {
        self.register_view(id, texture.view(), desc);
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
        self.register_view(id, view, ExternalTextureDesc::default());
    }

    /// Raw escape hatch: registers an externally created image view under `id`
    /// with explicit [`ExternalTextureDesc`] metadata (for example `opaque: true`
    /// for raw `XRGB8888` views whose X channel may hold garbage).
    ///
    /// # Safety
    ///
    /// `view` must belong to this renderer's device, describe a 2D color image
    /// matching `desc` that is shader-readable at every draw, and stay alive
    /// until the identifier is unregistered or the renderer is dropped.
    pub unsafe fn register_raw_texture_with_desc(
        &mut self,
        id: TextureId,
        view: vk::ImageView,
        desc: ExternalTextureDesc,
    ) {
        self.register_view(id, view, desc);
    }

    fn retire_external(&mut self, old: ExternalTexture) {
        let mut first_set = old.set_linear;
        let second_set = old.set_nearest;
        if let Some(texture) = old.owned {
            let primary_set = first_set.take().unwrap_or_else(vk::DescriptorSet::null);
            self.pending_retired_textures.push((texture, primary_set));
        }
        if let Some(set) = first_set {
            self.pending_retired_sets.push(set);
        }
        if let Some(set) = second_set {
            self.pending_retired_sets.push(set);
        }
    }

    fn register_view(&mut self, id: TextureId, view: vk::ImageView, desc: ExternalTextureDesc) {
        if let Some(existing) = self.external_textures.get_mut(&id)
            && existing.view == view
            && existing.owned.is_none()
        {
            existing.desc = desc;
            return;
        }
        if let Some(old) = self.external_textures.insert(
            id,
            ExternalTexture {
                view,
                desc,
                set_linear: None,
                set_nearest: None,
                owned: None,
                needs_layout_transition: false,
            },
        ) {
            self.retire_external(old);
        }
    }

    /// Creates or updates a renderer-owned external texture from a CPU pixel
    /// buffer, uploading only the `damage` sub-rectangles when the texture
    /// already exists with matching dimensions and format.
    ///
    /// This is the `wl_shm` / software-producer path:
    /// - `damage: None` uploads the entire strided buffer.
    /// - `damage: Some(&[])` is a no-op when the texture already exists with
    ///   matching `(width, height, format)`, and performs a full upload when
    ///   creating or resizing it.
    /// - `damage: Some(rects)` uploads only the clipped rectangles, coalesced
    ///   into a single Vulkan copy batch before the next render.
    ///
    /// Pixels are interpreted as premultiplied sRGB (matching `external.wgsl`).
    /// Use [`Format::Bgra8Unorm`] / [`Format::Bgrx8Unorm`] for Wayland
    /// `ARGB8888` / `XRGB8888` buffers and [`Format::Rgba8Unorm`] /
    /// [`Format::Rgbx8Unorm`] for `ABGR8888` / `XBGR8888`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidSize`] for zero dimensions or an invalid stride,
    /// or an ember staging/allocation error.
    #[allow(clippy::too_many_arguments)]
    pub fn update_external_texture_pixels(
        &mut self,
        id: TextureId,
        width: u32,
        height: u32,
        format: Format,
        pixels: &[u8],
        stride: u32,
        damage: Option<&[PixelRect]>,
    ) -> Result<()> {
        if width == 0 || height == 0 {
            return Err(Error::InvalidSize);
        }
        if self.external_upload_ring.is_none() {
            let mut ring = StagingRing::new(&self.context)?;
            ring.set_batched(true);
            self.external_upload_ring = Some(ring);
        }
        let Some(ring) = self.external_upload_ring.as_mut() else {
            return Err(Error::InvalidSize);
        };

        if let Some(tex) = self
            .external_textures
            .get_mut(&id)
            .and_then(|entry| entry.owned.as_mut())
            .filter(|tex| tex.width() == width && tex.height() == height && tex.format() == format)
        {
            match damage {
                None => tex.upload_strided(ring, pixels, stride)?,
                Some([]) => {}
                Some(rects) => tex.upload_damaged_regions(ring, pixels, stride, rects)?,
            }
            return Ok(());
        }

        let mut texture = Texture::new(
            &self.context,
            width,
            height,
            format,
            TextureUsage::SAMPLED | TextureUsage::TRANSFER_DST,
        )?;
        texture.upload_strided(ring, pixels, stride)?;
        let view = texture.view();
        if let Some(old) = self.external_textures.insert(
            id,
            ExternalTexture {
                view,
                desc: ExternalTextureDesc::for_format(format),
                set_linear: None,
                set_nearest: None,
                owned: Some(texture),
                needs_layout_transition: false,
            },
        ) {
            self.retire_external(old);
        }
        Ok(())
    }

    /// Updates only the `damage` sub-rectangles of an already-registered
    /// CPU-backed external texture in place through the renderer's staging
    /// ring, without recreating the `VkImage` or its descriptor set.
    ///
    /// # Errors
    ///
    /// Returns [`Error::UnknownTexture`] if `id` is not registered as an owned
    /// CPU external texture, or a staging/size error.
    pub fn update_external_texture_damage(
        &mut self,
        id: TextureId,
        pixels: &[u8],
        stride: u32,
        damage: &[PixelRect],
    ) -> Result<()> {
        if damage.is_empty() {
            return Ok(());
        }
        if self.external_upload_ring.is_none() {
            let mut ring = StagingRing::new(&self.context)?;
            ring.set_batched(true);
            self.external_upload_ring = Some(ring);
        }
        let Some(ring) = self.external_upload_ring.as_mut() else {
            return Err(Error::InvalidSize);
        };
        let Some(tex) = self
            .external_textures
            .get_mut(&id)
            .and_then(|entry| entry.owned.as_mut())
        else {
            return Err(Error::UnknownTexture);
        };
        tex.upload_damaged_regions(ring, pixels, stride, damage)?;
        Ok(())
    }

    /// Imports an external Linux DMA-BUF under `id` for zero-copy sampling.
    ///
    /// Uses `VK_EXT_external_memory_dma_buf` and (when supported and requested)
    /// `VK_EXT_image_drm_format_modifier`. The file descriptors in `desc` are
    /// duplicated internally, so the caller retains ownership of its fds. Any
    /// previously registered texture under `id` is retired safely once
    /// in-flight GPU work completes.
    ///
    /// # Errors
    ///
    /// Returns an ember error if DMA-BUF extensions are unavailable, the
    /// descriptor is invalid, or Vulkan image/memory import fails.
    #[cfg(unix)]
    pub fn import_dmabuf_texture(
        &mut self,
        id: TextureId,
        desc: &ember::DmaBufDesc<'_>,
    ) -> Result<()> {
        self.import_dmabuf_texture_with_desc(id, desc, ExternalTextureDesc::for_format(desc.format))
    }

    /// Imports an external Linux DMA-BUF under `id` with explicit
    /// [`ExternalTextureDesc`] metadata (for example `opaque: true` or
    /// `Filter::Nearest`).
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::import_dmabuf_texture`].
    #[cfg(unix)]
    pub fn import_dmabuf_texture_with_desc(
        &mut self,
        id: TextureId,
        desc: &ember::DmaBufDesc<'_>,
        tex_desc: ExternalTextureDesc,
    ) -> Result<()> {
        let texture = Texture::from_dmabuf(&self.context, desc)?;
        let view = texture.view();
        if let Some(old) = self.external_textures.insert(
            id,
            ExternalTexture {
                view,
                desc: tex_desc,
                set_linear: None,
                set_nearest: None,
                owned: Some(texture),
                needs_layout_transition: true,
            },
        ) {
            self.retire_external(old);
        }
        Ok(())
    }

    /// Returns the [`ExternalTextureDesc`] metadata registered under `id`, or
    /// `None` if `id` is unregistered.
    #[must_use]
    pub fn external_texture_desc(&self, id: TextureId) -> Option<ExternalTextureDesc> {
        self.external_textures.get(&id).map(|entry| entry.desc)
    }

    /// Returns the dimensions of a renderer-owned external texture (created via
    /// [`Self::update_external_texture_pixels`] or [`Self::import_dmabuf_texture`]),
    /// or `None` if `id` is unregistered or borrowed.
    #[must_use]
    pub fn external_texture_size(&self, id: TextureId) -> Option<(u32, u32)> {
        self.external_textures
            .get(&id)
            .and_then(|entry| entry.owned.as_ref())
            .map(|tex| (tex.width(), tex.height()))
    }

    /// Removes a texture registration, returning whether `id` was registered.
    ///
    /// Call this before dropping a registered texture whose view may still be
    /// referenced by a later frame. Renderer-owned external textures (from
    /// [`Self::update_external_texture_pixels`] or [`Self::import_dmabuf_texture`])
    /// are automatically kept alive until in-flight GPU work completes.
    pub fn unregister_texture(&mut self, id: TextureId) -> bool {
        if let Some(old) = self.external_textures.remove(&id) {
            self.retire_external(old);
            true
        } else {
            false
        }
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

    /// GPU execution time of the most recently completed frame in nanoseconds
    /// (measured via `VkQueryPool` timestamps), or `None` if timestamps are
    /// unsupported or no frame has completed yet.
    ///
    /// Compositors can combine this with vblank scheduling (and
    /// `Swapchain::wait_for_present`) to delay composition start until just
    /// before vblank, reducing input latency without missing frames.
    #[must_use]
    pub const fn last_gpu_time_ns(&self) -> Option<u64> {
        self.last_gpu_time_ns
    }

    /// Non-blocking poll of any completed GPU timestamp queries across frame
    /// slots, updating and returning [`Self::last_gpu_time_ns`].
    pub fn poll_gpu_time_ns(&mut self) -> Option<u64> {
        if let Some(pool) = &self.timestamp_pool {
            for slot_index in 0..FRAMES_IN_FLIGHT {
                if self.slots[slot_index].timestamps_written
                    && let Some(ns) = pool.read_slot_ns(slot_index)
                {
                    self.slots[slot_index].timestamps_written = false;
                    self.stats.last_gpu_ns = ns;
                    self.last_gpu_time_ns = Some(ns);
                }
            }
        }
        self.last_gpu_time_ns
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
        stats.text_bitmap_bytes = 0;
        stats.text_bitmap_entries = 0;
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
        let bpp = self.target.texture.format().bytes_per_texel();
        let bytes = u64::from(self.width) * u64::from(self.height) * bpp;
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
        let mut raw = vec![0u8; len];
        readback.read(0, &mut raw)?;
        Ok(decode_readback_to_srgba8(&raw, self.target.format))
    }

    /// Reads an `R16G16B16A16_SFLOAT` retained frame back as premultiplied
    /// linear `f32` RGBA quadruplets (`[r, g, b, a]` per pixel, preserving HDR
    /// values `> 1.0`).
    ///
    /// # Errors
    ///
    /// Returns [`Error::NoRetainedFrame`] if nothing was rasterized yet,
    /// [`Error::UnsupportedFormat`] if the target is not `R16G16B16A16_SFLOAT`,
    /// or a copy/readback error.
    pub fn read_pixels_linear_f32(&mut self, ring: &mut StagingRing) -> Result<Vec<[f32; 4]>> {
        if !self.retained {
            return Err(Error::NoRetainedFrame);
        }
        if self.target.format != vk::Format::R16G16B16A16_SFLOAT {
            return Err(Error::UnsupportedFormat);
        }
        self.drain_all()?;
        let bytes = u64::from(self.width) * u64::from(self.height) * 8;
        let previous = self.readback_buffer.as_ref().map_or(0, Buffer::size);
        let readback = if previous < bytes {
            let buffer = Buffer::new(
                &self.context,
                bytes.max(previous * 2),
                BufferUsage::TRANSFER_DST,
                Memory::Readback,
            )?;
            self.readback_buffer.insert(buffer)
        } else {
            self.readback_buffer.as_ref().ok_or(Error::InvalidSize)?
        };
        ring.copy_image_to_buffer(
            self.target.texture.handle(),
            self.width,
            self.height,
            readback.handle(),
        )?;
        ring.wait_idle()?;
        let len = usize::try_from(bytes).map_err(|_| Error::InvalidSize)?;
        let mut raw = vec![0u8; len];
        readback.read(0, &mut raw)?;
        Ok(raw
            .as_chunks::<8>()
            .0
            .iter()
            .map(|px| {
                [
                    f16_to_f32(u16::from_le_bytes([px[0], px[1]])),
                    f16_to_f32(u16::from_le_bytes([px[2], px[3]])),
                    f16_to_f32(u16::from_le_bytes([px[4], px[5]])),
                    f16_to_f32(u16::from_le_bytes([px[6], px[7]])),
                ]
            })
            .collect())
    }

    fn retained_primary_target(&self) -> PrimaryTarget {
        PrimaryTarget {
            framebuffer: self.target.framebuffer,
            clear_pass: self.target.clear_pass,
            load_pass: self.target.load_pass,
            descriptor_set: self.target.descriptor_set,
            width: self.width,
            height: self.height,
        }
    }

    fn resolve_damage(
        &mut self,
        display_list: &DisplayList,
        scale_factor: f32,
        damage: FrameDamage,
    ) -> DamageResolution {
        self.resolve_damage_for_size(
            display_list,
            scale_factor,
            damage,
            self.width,
            self.height,
            self.retained,
        )
    }

    fn resolve_damage_for_size(
        &mut self,
        display_list: &DisplayList,
        scale_factor: f32,
        damage: FrameDamage,
        width: u32,
        height: u32,
        has_retained: bool,
    ) -> DamageResolution {
        self.scratch_damage_rects.clear();
        self.scratch_damage_scissors.clear();
        // Partial damage is only meaningful once a complete frame is retained.
        if !has_retained {
            return DamageResolution::Full;
        }
        match damage {
            FrameDamage::Unchanged => DamageResolution::Skip,
            FrameDamage::Region(rect) => {
                // Expand only to cover frame-level backdrop blurs that
                // actually intersect the damage (transitively), so unrelated
                // glass surfaces stay preserved in the retained target and are
                // culled instead of re-blurred.
                let rect = display_list.expand_damage_rect_for_backdrops(rect);
                let scissor =
                    Scissor::from_rect(rect, Affine::IDENTITY, scale_factor, width, height);
                if scissor.is_empty() {
                    DamageResolution::Skip
                } else {
                    self.scratch_damage_rects.push(rect);
                    self.scratch_damage_scissors.push(scissor);
                    DamageResolution::Partial
                }
            }
            FrameDamage::Regions(mut regions) => {
                display_list.expand_damage_for_backdrops(&mut regions);
                for &rect in regions.rects() {
                    let scissor =
                        Scissor::from_rect(rect, Affine::IDENTITY, scale_factor, width, height);
                    if !scissor.is_empty() {
                        self.scratch_damage_rects.push(rect);
                        self.scratch_damage_scissors.push(scissor);
                    }
                }
                coalesce_scissors(&mut self.scratch_damage_scissors);
                if self.scratch_damage_scissors.is_empty() {
                    DamageResolution::Skip
                } else {
                    DamageResolution::Partial
                }
            }
            FrameDamage::Full => DamageResolution::Full,
        }
    }

    /// Waits for all in-flight GPU work submitted by this renderer to complete.
    ///
    /// Call this before reading back, exporting, or dropping an externally
    /// managed [`RenderTarget`] that was rendered to with
    /// [`Self::render_to_target`].
    ///
    /// # Errors
    ///
    /// Returns an error when waiting on a fence or the graphics queue fails.
    pub fn wait_idle(&mut self) -> Result<()> {
        self.drain_all()
    }

    /// Releases transient offscreen scratch targets (pooled layer/backdrop
    /// targets, per-slot dynamic instance buffers, staging rings, and readback
    /// buffers) while keeping cached images, glyph atlas, and registered
    /// external textures warm.
    ///
    /// All released resources are lazily recreated on the next rendered frame.
    ///
    /// # Errors
    ///
    /// Returns an error if draining in-flight GPU work fails.
    pub fn release_scratch_targets(&mut self) -> Result<()> {
        self.drain_all()?;
        // SAFETY: draining ensures no command buffers remain pending on the
        // graphics queue before scratch GPU resources are destroyed.
        unsafe { self.context.device().device_wait_idle() }?;
        self.layer_targets.clear(&mut self.descriptors);
        self.readback_buffer = None;
        self.external_upload_ring = None;
        for slot in &mut self.slots {
            slot.release_scratch();
        }
        Ok(())
    }

    /// Releases all transient scratch targets and GPU/CPU caches
    /// (`LayerTargetPool`, `ImageCache` + retired texture pool, glyph atlas,
    /// gradient ramp cache, staging rings, and per-slot dynamic buffers) to
    /// minimize VRAM footprint while idle (for example when a compositor enters
    /// Direct Scanout for a fullscreen game).
    ///
    /// Registered external textures ([`Self::register_texture`]) and the
    /// renderer's pipelines stay intact; all trimmed caches rebuild lazily on
    /// the next rendered frame.
    ///
    /// # Errors
    ///
    /// Returns an error if draining in-flight GPU work fails.
    pub fn trim_caches(&mut self) -> Result<()> {
        self.release_scratch_targets()?;
        self.images.clear(&mut self.descriptors);
        self.text_atlas.clear(&mut self.descriptors);
        self.prepared.gradient_ramps.clear();
        Ok(())
    }

    /// Reads back the pixels of `target` as straight sRGBA8 bytes, row-major.
    ///
    /// Waits for all in-flight renderer work to finish, copies `target.image()`
    /// (preserving `target.final_layout()`) into a readback buffer, and
    /// unpremultiplies sRGB just like [`Self::read_pixels`]. `target` must have
    /// been created with `TRANSFER_SRC` usage.
    ///
    /// # Errors
    ///
    /// Returns an error when the copy or readback fails.
    pub fn read_target_pixels(
        &mut self,
        target: &ember::RenderTarget,
        ring: &mut StagingRing,
    ) -> Result<Vec<u8>> {
        self.drain_all()?;
        let width = target.width();
        let height = target.height();
        let bpp = Format::from_vk(target.format()).map_or(4, Format::bytes_per_texel);
        let bytes = u64::from(width) * u64::from(height) * bpp;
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
        let Some(readback) = self.readback_buffer.as_ref() else {
            return Err(Error::InvalidSize);
        };
        ring.copy_image_to_buffer_with_layout(
            target.image(),
            target.final_layout(),
            width,
            height,
            readback.handle(),
        )?;
        ring.wait_idle()?;
        let len = usize::try_from(bytes).map_err(|_| Error::InvalidSize)?;
        let mut raw = vec![0u8; len];
        readback.read(0, &mut raw)?;
        Ok(decode_readback_to_srgba8(&raw, target.format()))
    }

    /// Rasterizes `display_list` directly into an arbitrary [`RenderTarget`],
    /// completely decoupled from `VkSwapchainKHR`.
    ///
    /// Suitable for DRM/KMS scanout buffers, offscreen screenshots, and window
    /// thumbnails/previews of any size without resizing the renderer's own
    /// retained target.
    ///
    /// `target.format()` must match [`Self::target_format`]. Pass
    /// [`FrameDamage::Full`] for a fresh target, or [`FrameDamage::Region`] /
    /// [`FrameDamage::Regions`] when `target` already retains a previous frame
    /// in `target.final_layout()`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidScaleFactor`], [`Error::UnsupportedFormat`] if
    /// `target.format()` does not match this renderer's pipelines, or any
    /// display-list or Vulkan error.
    pub fn render_to_target(
        &mut self,
        display_list: &DisplayList,
        scale_factor: f32,
        damage: FrameDamage,
        target: &ember::RenderTarget,
    ) -> Result<()> {
        // SAFETY: empty wait/signal slices and null external fence use the
        // renderer's own internal slot fence.
        unsafe {
            self.render_to_target_synced(
                display_list,
                scale_factor,
                damage,
                target,
                &[],
                &[],
                vk::Fence::null(),
            )
        }
    }

    /// Rasterizes `display_list` into an arbitrary [`RenderTarget`] with
    /// explicit binary/timeline Vulkan synchronization primitives
    /// ([`SubmitSync`]).
    ///
    /// Wait semaphores stall GPU execution at their declared stage (e.g.
    /// `FRAGMENT_SHADER` before sampling client DMA-BUFs); signal semaphores
    /// fire once rendering finishes. When `sync.fence` is `vk::Fence::null()`,
    /// the renderer submits with its own internal frame-slot fence; otherwise
    /// `sync.fence` is signaled and the renderer drains the queue before
    /// reusing that slot.
    ///
    /// # Safety
    ///
    /// Every semaphore in `sync.waits` and `sync.signals`, as well as
    /// `sync.fence` (if non-null), must belong to this renderer's device and
    /// satisfy Vulkan queue-submission synchronization rules.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::render_to_target`].
    #[allow(clippy::too_many_lines)]
    pub unsafe fn render_to_target_with_sync(
        &mut self,
        display_list: &DisplayList,
        scale_factor: f32,
        damage: FrameDamage,
        target: &ember::RenderTarget,
        sync: SubmitSync<'_>,
    ) -> Result<bool> {
        if !scale_factor.is_finite() || scale_factor <= 0.0 {
            return Err(Error::InvalidScaleFactor);
        }
        if target.format() != self.target.format {
            return Err(Error::UnsupportedFormat);
        }
        let width = target.width();
        let height = target.height();
        let resolution =
            self.resolve_damage_for_size(display_list, scale_factor, damage, width, height, true);
        if resolution == DamageResolution::Skip {
            self.stats.skipped_frames += 1;
            return Ok(false);
        }
        if self.swapchain_submit_pending {
            // SAFETY: the queue belongs to this device.
            unsafe { self.context.device().queue_wait_idle(self.context.queue()) }?;
            self.swapchain_submit_pending = false;
            self.completed_frame = self.frame_counter;
        }
        let slot_index = self.next_slot;
        self.next_slot = (self.next_slot + 1) % FRAMES_IN_FLIGHT;
        self.slots[slot_index].wait_fence()?;
        self.collect_slot_gpu_timestamp(slot_index);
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

        let has_backdrop = display_list.backdrop_damage_bounds().is_some();
        let needs_temp_target =
            has_backdrop && target.final_layout() != vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;

        let temp_target = if needs_temp_target {
            let mut offscreen = Target::new(
                &self.context,
                target.format(),
                width,
                height,
                vk::DescriptorSet::null(),
            )?;
            offscreen.descriptor_set = self
                .descriptors
                .allocate(offscreen.texture.view(), self.image_sampler)?;
            Some(offscreen)
        } else {
            None
        };

        let primary = if let Some(ref offscreen) = temp_target {
            PrimaryTarget {
                framebuffer: offscreen.framebuffer,
                clear_pass: offscreen.clear_pass,
                load_pass: offscreen.load_pass,
                descriptor_set: offscreen.descriptor_set,
                width,
                height,
            }
        } else {
            let descriptor_set = if has_backdrop {
                let set = self
                    .descriptors
                    .allocate(target.view(), self.image_sampler)?;
                self.pending_retired_sets.push(set);
                set
            } else {
                vk::DescriptorSet::null()
            };
            PrimaryTarget {
                framebuffer: target.framebuffer(),
                clear_pass: target.clear_render_pass(),
                load_pass: target.load_render_pass(),
                descriptor_set,
                width,
                height,
            }
        };

        let partial = resolution == DamageResolution::Partial && temp_target.is_none();
        if let Err(error) = self.record_frame_into(
            slot_index,
            commands,
            primary,
            display_list,
            scale_factor,
            partial,
        ) {
            if let Some(offscreen) = temp_target {
                self.descriptors.recycle(offscreen.descriptor_set);
            }
            // SAFETY: aborting a failed recording before submit leaves the
            // recorder reset for the next frame.
            let _ = unsafe { self.context.device().end_command_buffer(commands) };
            return Err(error);
        }

        if let Some(offscreen) = temp_target {
            // SAFETY: `commands` is open outside any render pass and `offscreen`
            // ended in `SHADER_READ_ONLY_OPTIMAL`.
            unsafe {
                record_target_copy(
                    self.context.device(),
                    commands,
                    offscreen.texture.handle(),
                    target.image(),
                    target.final_layout(),
                    width,
                    height,
                );
            }
            self.slots[slot_index].retired_targets.push(offscreen);
        }

        // SAFETY: `record_frame_into` ended all render passes on `commands`,
        // and caller guarantees `sync` handles are valid.
        let used_external_fence = unsafe {
            submit_commands_with_sync(
                self.context.device(),
                self.context.queue(),
                commands,
                sync,
                self.slots[slot_index].fence,
            )?
        };
        if used_external_fence {
            self.swapchain_submit_pending = true;
        } else {
            self.slots[slot_index].fence_pending = true;
        }
        Ok(true)
    }

    /// Rasterizes `display_list` into an arbitrary [`RenderTarget`] with
    /// explicit binary wait/signal semaphores and an optional external fence.
    ///
    /// Convenience wrapper over [`Self::render_to_target_with_sync`].
    ///
    /// # Safety
    ///
    /// Every semaphore in `wait_semaphores` and `signal_semaphores`, as well as
    /// `external_fence` (if non-null), must belong to this renderer's device
    /// and satisfy Vulkan queue-submission synchronization rules.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::render_to_target`].
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn render_to_target_synced(
        &mut self,
        display_list: &DisplayList,
        scale_factor: f32,
        damage: FrameDamage,
        target: &ember::RenderTarget,
        wait_semaphores: &[(vk::Semaphore, vk::PipelineStageFlags)],
        signal_semaphores: &[vk::Semaphore],
        external_fence: vk::Fence,
    ) -> Result<()> {
        let waits: Vec<WaitSemaphore> = wait_semaphores
            .iter()
            .map(|&(sem, stage)| WaitSemaphore::binary(sem, stage))
            .collect();
        let signals: Vec<SignalSemaphore> = signal_semaphores
            .iter()
            .map(|&sem| SignalSemaphore::binary(sem))
            .collect();
        // SAFETY: caller upholds the same Vulkan sync contract.
        let _ = unsafe {
            self.render_to_target_with_sync(
                display_list,
                scale_factor,
                damage,
                target,
                SubmitSync {
                    waits: &waits,
                    signals: &signals,
                    fence: external_fence,
                },
            )?
        };
        Ok(())
    }

    /// Safe Linux `sync_file` wrapper around [`Self::render_to_target_with_sync`]:
    /// waits on every client acquire `sync_file` fd in `acquire_fds` before
    /// fragment sampling, renders `display_list` into `target`, and returns a
    /// release `sync_file` fd ready for `drmModeAtomicCommit` (`IN_FENCE_FD`)
    /// or Wayland client release fences.
    ///
    /// Returns `Ok(None)` if the frame was skipped (`FrameDamage::Unchanged`)
    /// or if the GPU already completed before the release fd was exported.
    ///
    /// # Errors
    ///
    /// Returns [`ember::Error::UnsupportedExtension`] if
    /// `VK_KHR_external_semaphore_fd` is unavailable, or any render/Vulkan
    /// error.
    #[cfg(unix)]
    pub fn render_to_target_with_sync_fds(
        &mut self,
        display_list: &DisplayList,
        scale_factor: f32,
        damage: FrameDamage,
        target: &ember::RenderTarget,
        acquire_fds: &[std::os::fd::BorrowedFd<'_>],
    ) -> Result<Option<std::os::fd::OwnedFd>> {
        if !self.context.external_semaphore_fd_supported() {
            return Err(ember::Error::UnsupportedExtension("VK_KHR_external_semaphore_fd").into());
        }
        let slot_index = self.next_slot;
        self.slots[slot_index].wait_fence()?;
        let (waits, signal_handle) = self.prepare_slot_sync_fds(slot_index, acquire_fds)?;
        let signals = [SignalSemaphore::binary(signal_handle)];
        // SAFETY: wait and signal semaphores belong to `self.slots[slot_index]`
        // and were made idle by `wait_fence()` above.
        let submitted = unsafe {
            self.render_to_target_with_sync(
                display_list,
                scale_factor,
                damage,
                target,
                SubmitSync {
                    waits: &waits,
                    signals: &signals,
                    fence: vk::Fence::null(),
                },
            )?
        };
        if !submitted {
            return Ok(None);
        }
        let Some(signal_sem) = self.slots[slot_index].sync_signal_sem.as_ref() else {
            return Ok(None);
        };
        Ok(signal_sem.export_sync_fd()?)
    }

    /// Rasterizes `display_list` into the retained offscreen frame with
    /// explicit binary/timeline Vulkan synchronization ([`SubmitSync`]).
    ///
    /// Returns `Ok(true)` if a GPU submit was issued, or `Ok(false)` if the
    /// frame was skipped (`FrameDamage::Unchanged` or suspended).
    ///
    /// # Safety
    ///
    /// Every semaphore in `sync.waits` and `sync.signals`, as well as
    /// `sync.fence` (if non-null), must belong to this renderer's device and
    /// satisfy Vulkan queue-submission synchronization rules.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::render`].
    pub unsafe fn render_synced(
        &mut self,
        display_list: &DisplayList,
        scale_factor: f32,
        damage: FrameDamage,
        sync: SubmitSync<'_>,
    ) -> Result<bool> {
        if !scale_factor.is_finite() || scale_factor <= 0.0 {
            return Err(Error::InvalidScaleFactor);
        }
        if self.dirty {
            self.rebuild()?;
        }
        if self.suspended {
            self.stats.skipped_frames += 1;
            return Ok(false);
        }
        let resolution = self.resolve_damage(display_list, scale_factor, damage);
        if resolution == DamageResolution::Skip {
            self.stats.skipped_frames += 1;
            return Ok(false);
        }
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
        self.collect_slot_gpu_timestamp(slot_index);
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
        let primary = self.retained_primary_target();
        if let Err(error) = self.record_frame_into(
            slot_index,
            commands,
            primary,
            display_list,
            scale_factor,
            resolution == DamageResolution::Partial,
        ) {
            // SAFETY: aborting a failed recording before submit leaves the
            // recorder reset for the next frame.
            let _ = unsafe { self.context.device().end_command_buffer(commands) };
            return Err(error);
        }
        // SAFETY: `record_frame_into` ended all render passes on `commands`,
        // and caller guarantees `sync` handles are valid.
        let used_external_fence = unsafe {
            submit_commands_with_sync(
                self.context.device(),
                self.context.queue(),
                commands,
                sync,
                self.slots[slot_index].fence,
            )?
        };
        if used_external_fence {
            self.swapchain_submit_pending = true;
        } else {
            self.slots[slot_index].fence_pending = true;
        }
        self.retained = true;
        self.consecutive_full_frames = 0;
        Ok(true)
    }

    /// Safe Linux `sync_file` wrapper around [`Self::render_synced`] for the
    /// retained offscreen target.
    ///
    /// # Errors
    ///
    /// Returns [`ember::Error::UnsupportedExtension`] if
    /// `VK_KHR_external_semaphore_fd` is unavailable, or any render/Vulkan
    /// error.
    #[cfg(unix)]
    pub fn render_with_sync_fds(
        &mut self,
        display_list: &DisplayList,
        scale_factor: f32,
        damage: FrameDamage,
        acquire_fds: &[std::os::fd::BorrowedFd<'_>],
    ) -> Result<Option<std::os::fd::OwnedFd>> {
        if !self.context.external_semaphore_fd_supported() {
            return Err(ember::Error::UnsupportedExtension("VK_KHR_external_semaphore_fd").into());
        }
        let slot_index = self.next_slot;
        self.slots[slot_index].wait_fence()?;
        let (waits, signal_handle) = self.prepare_slot_sync_fds(slot_index, acquire_fds)?;
        let signals = [SignalSemaphore::binary(signal_handle)];
        // SAFETY: wait and signal semaphores belong to `self.slots[slot_index]`
        // and were made idle by `wait_fence()` above.
        let submitted = unsafe {
            self.render_synced(
                display_list,
                scale_factor,
                damage,
                SubmitSync {
                    waits: &waits,
                    signals: &signals,
                    fence: vk::Fence::null(),
                },
            )?
        };
        if !submitted {
            return Ok(None);
        }
        let Some(signal_sem) = self.slots[slot_index].sync_signal_sem.as_ref() else {
            return Ok(None);
        };
        Ok(signal_sem.export_sync_fd()?)
    }

    #[cfg(unix)]
    fn prepare_slot_sync_fds(
        &mut self,
        slot_index: usize,
        acquire_fds: &[std::os::fd::BorrowedFd<'_>],
    ) -> Result<(Vec<WaitSemaphore>, vk::Semaphore)> {
        let context = &self.context;
        let slot = &mut self.slots[slot_index];
        while slot.sync_wait_sems.len() < acquire_fds.len() {
            slot.sync_wait_sems.push(SyncSemaphore::new(context)?);
        }
        let mut waits = Vec::with_capacity(acquire_fds.len());
        for (sem, &fd) in slot.sync_wait_sems.iter().zip(acquire_fds.iter()) {
            sem.import_sync_fd(fd)?;
            waits.push(WaitSemaphore::binary(
                sem.handle(),
                vk::PipelineStageFlags::FRAGMENT_SHADER,
            ));
        }
        if slot.sync_signal_sem.is_none() {
            slot.sync_signal_sem = Some(SyncSemaphore::new_exportable_sync_fd(context)?);
        }
        let signal_handle = slot
            .sync_signal_sem
            .as_ref()
            .map_or_else(vk::Semaphore::null, SyncSemaphore::handle);
        Ok((waits, signal_handle))
    }

    /// Rasterizes `display_list` into the retained offscreen frame.
    ///
    /// [`FrameDamage::Region`] and [`FrameDamage::Regions`] repaint only the
    /// supplied logical rectangles over the previous frame;
    /// [`FrameDamage::Unchanged`] skips rasterization entirely. The first frame
    /// after creation or [`Self::resize`] is always rasterized in full
    /// regardless of `damage`.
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
        // SAFETY: empty `SubmitSync::default()` uses only the renderer's own
        // internal slot fence.
        let _ = unsafe {
            self.render_synced(display_list, scale_factor, damage, SubmitSync::default())?
        };
        Ok(())
    }

    fn collect_slot_gpu_timestamp(&mut self, slot_index: usize) {
        if self.slots[slot_index].timestamps_written {
            self.slots[slot_index].timestamps_written = false;
            if let Some(pool) = &self.timestamp_pool
                && let Some(ns) = pool.read_slot_ns(slot_index)
            {
                self.stats.last_gpu_ns = ns;
                self.last_gpu_time_ns = Some(ns);
            }
        }
    }

    /// Prepares the frame, stages uploads into `slot_index`'s batched ring,
    /// and records all uploads plus render passes into the already-begun
    /// `commands` buffer targeting `primary`. Leaves `commands` open (outside
    /// any render pass) so callers can either submit directly or append a
    /// swapchain present copy in the same submit.
    #[allow(clippy::too_many_lines)]
    fn record_frame_into(
        &mut self,
        slot_index: usize,
        commands: vk::CommandBuffer,
        primary: PrimaryTarget,
        display_list: &DisplayList,
        scale_factor: f32,
        partial: bool,
    ) -> Result<()> {
        let prepare_start = Instant::now();
        self.frame_counter = self.frame_counter.wrapping_add(1);
        let current_frame = self.frame_counter;
        self.slots[slot_index].release_completed(&mut self.descriptors)?;
        self.slots[slot_index]
            .retired_sets
            .append(&mut self.pending_retired_sets);
        self.slots[slot_index]
            .retired_textures
            .append(&mut self.pending_retired_textures);
        if let Some(ring) = &mut self.external_upload_ring
            && ring.has_queued()
        {
            ring.flush_batch()?;
        }

        self.images.begin_frame(
            current_frame,
            self.completed_frame,
            &mut self.slots[slot_index].retired_textures,
        );
        self.prepared
            .reset(primary.width, primary.height, scale_factor);
        let damage_rects: &[drawen_core::Rect] = if partial {
            &self.scratch_damage_rects
        } else {
            &[]
        };
        self.prepared.record(display_list, damage_rects)?;
        // Validate external textures up front so the render loop cannot fail
        // after GPU work has already been encoded.
        for texture in &self.prepared.textures {
            if !self.external_textures.contains_key(&texture.texture) {
                return Err(Error::UnknownTexture);
            }
        }
        let clear_range = if partial {
            Some(self.prepared.push_damage_clears(
                &self.scratch_damage_scissors,
                [
                    self.clear_color.red,
                    self.clear_color.green,
                    self.clear_color.blue,
                    self.clear_color.alpha,
                ],
            )?)
        } else {
            None
        };
        if partial && self.scratch_damage_scissors.len() == 1 {
            self.prepared
                .restrict_to_damage(self.scratch_damage_scissors[0]);
        }
        // Acquire offscreen targets in record order. Trimmed cold targets park
        // in `slot.retired_targets` until this slot's GPU work completes.
        self.layer_targets
            .begin_frame(&mut self.slots[slot_index].retired_targets);
        for layer in &mut self.prepared.layers {
            if layer.offscreen && !layer.culled {
                layer.target = self.layer_targets.acquire(
                    &self.context,
                    self.target.format,
                    layer.width,
                    layer.height,
                    &mut self.descriptors,
                    self.image_sampler,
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
                        &mut self.descriptors,
                        self.image_sampler,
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
            c"ember shape instances",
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
            c"ember layer instances",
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
            c"ember backdrop instances",
        )?;
        if backdrop_bytes != 0 {
            self.slots[slot_index]
                .backdrop_buffer
                .as_mut()
                .expect("backdrop buffer was just ensured")
                .write(0, bytemuck::cast_slice(&self.prepared.backdrop_instances))?;
        }
        let path_bytes =
            self.prepared.path_vertices.len() * core::mem::size_of::<prepare::PathVertex>();
        ensure_upload_buffer(
            &self.context,
            &mut self.slots[slot_index].path_buffer,
            path_bytes,
            c"ember path vertices",
        )?;
        if path_bytes != 0 {
            self.slots[slot_index]
                .path_buffer
                .as_mut()
                .expect("path buffer was just ensured")
                .write(0, bytemuck::cast_slice(&self.prepared.path_vertices))?;
        }
        // Resolve persistent descriptor sets for images, gradient ramps, text
        // atlas, and external textures — zero descriptor updates on cache hits,
        // and zero heap allocations via reusable scratch buffers.
        let has_images = !self.prepared.images.is_empty();
        let has_text = !self.prepared.texts.is_empty();
        let has_external = !self.prepared.textures.is_empty();
        let has_gradients = !self.prepared.gradients.is_empty();
        self.scratch_image_sets.clear();
        self.scratch_gradient_sets.clear();
        self.scratch_placements.clear();
        if has_images || has_text || has_gradients {
            // Borrow `upload_ring` and `retired_textures` as disjoint fields
            // of `self.slots[slot_index]`.
            let _ = self.slots[slot_index].upload_ring_mut()?;
            let slot = &mut self.slots[slot_index];
            let ring = slot
                .upload_ring
                .as_mut()
                .expect("upload ring was just ensured");
            let retired = &mut slot.retired_textures;
            for image in &self.prepared.images {
                let set = self
                    .images
                    .texture_for(
                        &image.image,
                        ring,
                        &mut self.descriptors,
                        self.image_sampler,
                        retired,
                    )?
                    .unwrap_or_else(vk::DescriptorSet::null);
                self.scratch_image_sets.push(set);
            }
            for gradient in &self.prepared.gradients {
                let set = self
                    .images
                    .texture_for(
                        &gradient.ramp,
                        ring,
                        &mut self.descriptors,
                        self.image_sampler,
                        retired,
                    )?
                    .unwrap_or_else(vk::DescriptorSet::null);
                self.scratch_gradient_sets.push(set);
            }
            if has_text {
                self.text_atlas.place_and_upload(
                    &self.prepared.texts,
                    ring,
                    &mut self.descriptors,
                    self.text_sampler,
                    retired,
                    &mut self.scratch_placements,
                )?;
            }
        }
        if has_external {
            for texture in &self.prepared.textures {
                let entry = self
                    .external_textures
                    .get_mut(&texture.texture)
                    .expect("external textures were validated before encoding");
                let filter = match texture.filter {
                    Some(
                        drawen_render::ImageFilter::Linear
                        | drawen_render::ImageFilter::Crisp
                        | drawen_render::ImageFilter::Sharp,
                    ) => Filter::Linear,
                    Some(drawen_render::ImageFilter::Nearest) => Filter::Nearest,
                    Some(_) => Filter::Linear,
                    None => match entry.desc.upscale {
                        ExternalUpscale::Crisp | ExternalUpscale::Sharp => Filter::Linear,
                        ExternalUpscale::Default => entry.desc.filter,
                    },
                };
                match filter {
                    Filter::Linear => {
                        if entry.set_linear.is_none() {
                            entry.set_linear =
                                Some(self.descriptors.allocate(entry.view, self.image_sampler)?);
                        }
                    }
                    Filter::Nearest => {
                        if entry.set_nearest.is_none() {
                            entry.set_nearest =
                                Some(self.descriptors.allocate(entry.view, self.text_sampler)?);
                        }
                    }
                }
            }
        }
        if has_images || has_text || has_external {
            self.prepared.quad_instances.clear();
            for image in &self.prepared.images {
                self.prepared.quad_instances.push(image.instance);
            }
            let atlas_extent = u32_to_f32(self.text_atlas.size());
            for (text, &(x, y)) in self
                .prepared
                .texts
                .iter()
                .zip(self.scratch_placements.iter())
            {
                let u0 = u32_to_f32(x) / atlas_extent;
                let v0 = u32_to_f32(y) / atlas_extent;
                let du = u32_to_f32(text.width) / atlas_extent;
                let dv = u32_to_f32(text.height) / atlas_extent;
                let mut instance = text.instance;
                instance.uv_rect = [u0, v0, du, dv];
                self.prepared.quad_instances.push(instance);
            }
            for texture in &self.prepared.textures {
                let mut instance = texture.instance;
                if let Some(entry) = self.external_textures.get(&texture.texture) {
                    let opaque = texture.opaque.unwrap_or(entry.desc.opaque);
                    instance.tint[0] = if opaque { 1.0 } else { 0.0 };
                    instance.tint[1] = match entry.desc.color_space {
                        ExternalColorSpace::PremultipliedSrgb | ExternalColorSpace::Yuv => 0.0,
                        ExternalColorSpace::StraightSrgb => 1.0,
                        ExternalColorSpace::Linear => 2.0,
                        ExternalColorSpace::PqSt2084 => 3.0,
                        ExternalColorSpace::ScRgbLinear => 4.0,
                    };
                    let upscale = match texture.filter {
                        Some(drawen_render::ImageFilter::Crisp) => ExternalUpscale::Crisp,
                        Some(drawen_render::ImageFilter::Sharp) => ExternalUpscale::Sharp,
                        Some(
                            drawen_render::ImageFilter::Linear
                            | drawen_render::ImageFilter::Nearest
                            | _,
                        ) => ExternalUpscale::Default,
                        None => entry.desc.upscale,
                    };
                    instance.tint[2] = match upscale {
                        ExternalUpscale::Default => 0.0,
                        ExternalUpscale::Crisp => -1.0,
                        ExternalUpscale::Sharp => entry.desc.sharpness.clamp(0.05, 1.0),
                    };
                }
                self.prepared.quad_instances.push(instance);
            }
            let quad_bytes =
                self.prepared.quad_instances.len() * core::mem::size_of::<QuadInstance>();
            ensure_upload_buffer(
                &self.context,
                &mut self.slots[slot_index].quad_buffer,
                quad_bytes,
                c"ember quad instances",
            )?;
            if quad_bytes != 0 {
                self.slots[slot_index]
                    .quad_buffer
                    .as_mut()
                    .expect("quad buffer was just ensured")
                    .write(0, bytemuck::cast_slice(&self.prepared.quad_instances))?;
            }
        }
        if has_gradients {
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
                c"ember gradient instances",
            )?;
            if gradient_bytes != 0 {
                self.slots[slot_index]
                    .gradient_buffer
                    .as_mut()
                    .expect("gradient buffer was just ensured")
                    .write(0, bytemuck::cast_slice(&self.prepared.gradient_instances))?;
            }
        }
        let encode_start = Instant::now();
        self.stats.last_cpu_prepare_ns =
            u64::try_from(encode_start.duration_since(prepare_start).as_nanos())
                .unwrap_or(u64::MAX);
        // Reset and write the start GPU timestamp for this frame slot.
        if let Some(pool) = &self.timestamp_pool {
            // SAFETY: `commands` is recording outside any render pass and
            // `slot_index` was waited before entering `record_frame_into`.
            unsafe {
                pool.reset_slot(commands, slot_index);
                pool.write_start(commands, slot_index);
            }
        }
        // Record all queued image/gradient/glyph uploads directly into the
        // frame's command buffer before the render pass begins — zero extra
        // queue submits.
        if let Some(ring) = &mut self.slots[slot_index].upload_ring
            && ring.has_queued()
        {
            // SAFETY: `commands` is recording outside any render pass and
            // `ring` is only reset after this slot's fence completes.
            unsafe {
                self.context
                    .begin_debug_label(commands, c"staged uploads", [0.2, 0.7, 0.9, 1.0]);
                let dedicated = ring.record_batch_into(commands);
                self.context.end_debug_label(commands);
                self.slots[slot_index].dedicated_staging = dedicated;
            }
        }
        // Transition any freshly imported DMA-BUF textures into
        // SHADER_READ_ONLY_OPTIMAL before sampling them in the render pass.
        if has_external {
            let device = self.context.device();
            for texture in &self.prepared.textures {
                if let Some(entry) = self.external_textures.get_mut(&texture.texture)
                    && entry.needs_layout_transition
                {
                    if let Some(owned) = &entry.owned {
                        // SAFETY: `commands` is recording outside any render
                        // pass and `owned` belongs to this device.
                        unsafe {
                            image_barrier(
                                device,
                                commands,
                                owned.handle(),
                                vk::ImageLayout::GENERAL,
                                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                                vk::PipelineStageFlags::ALL_COMMANDS,
                                vk::PipelineStageFlags::FRAGMENT_SHADER,
                                vk::AccessFlags::MEMORY_WRITE,
                                vk::AccessFlags::SHADER_READ,
                            );
                        }
                    }
                    entry.needs_layout_transition = false;
                }
            }
        }
        let slot = &mut self.slots[slot_index];
        slot.last_frame = current_frame;
        slot.timestamps_written = self.timestamp_pool.is_some();

        let atlas_set = self.text_atlas.descriptor_set();
        let vertex_buffer = slot
            .vertex_buffer
            .as_ref()
            .map_or(vk::Buffer::null(), Buffer::handle);
        let path_buffer = slot
            .path_buffer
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
        self.scratch_open_layers.clear();
        let multi_damage: &[Scissor] = if partial && self.scratch_damage_scissors.len() > 1 {
            &self.scratch_damage_scissors
        } else {
            &[]
        };
        let device = self.context.device();
        let sdr_white_level = self.sdr_white_level;
        let hdr_output = if self.is_hdr_target() { 1.0 } else { 0.0 };
        let mut clear_rgba = premultiplied_linear_clear(self.clear_color);
        clear_rgba[0] *= sdr_white_level;
        clear_rgba[1] *= sdr_white_level;
        clear_rgba[2] *= sdr_white_level;
        // SAFETY: `commands` is recording outside any render pass; every handle
        // belongs to this device and the framebuffer matches the pass.
        unsafe {
            let clear_values = [vk::ClearValue {
                color: vk::ClearColorValue {
                    float32: clear_rgba,
                },
            }];
            let begin = vk::RenderPassBeginInfo::default()
                .render_pass(if partial {
                    primary.load_pass
                } else {
                    primary.clear_pass
                })
                .framebuffer(primary.framebuffer)
                .render_area(vk::Rect2D {
                    offset: vk::Offset2D::default(),
                    extent: vk::Extent2D {
                        width: primary.width,
                        height: primary.height,
                    },
                })
                .clear_values(&clear_values);
            self.context
                .begin_debug_label(commands, c"main pass", [0.25, 0.55, 0.95, 1.0]);
            device.cmd_begin_render_pass(commands, &begin, vk::SubpassContents::INLINE);
            let viewport = vk::Viewport {
                x: 0.0,
                y: 0.0,
                width: u32_to_f32(primary.width),
                height: u32_to_f32(primary.height),
                min_depth: 0.0,
                max_depth: 1.0,
            };
            device.cmd_set_viewport(commands, 0, &[viewport]);
            let full_scissor = vk::Rect2D {
                offset: vk::Offset2D::default(),
                extent: vk::Extent2D {
                    width: primary.width,
                    height: primary.height,
                },
            };
            device.cmd_set_scissor(commands, 0, &[full_scissor]);
            push_frame_constants(
                device,
                commands,
                self.pipelines.shape_layout,
                primary.width,
                primary.height,
                sdr_white_level,
                hdr_output,
            );
            let mut current_pipeline = vk::Pipeline::null();
            let mut current_buffer = vk::Buffer::null();
            let mut current_set = vk::DescriptorSet::null();
            if let Some(range) = clear_range {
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
                for (index, &scissor) in self.scratch_damage_scissors.iter().enumerate() {
                    let instance = range.start + u32::try_from(index).unwrap_or(0);
                    device.cmd_set_scissor(commands, 0, &[scissor_rect(scissor)]);
                    device.cmd_draw(commands, 4, 1, 0, instance);
                }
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
                        push_frame_constants(
                            device,
                            commands,
                            self.pipelines.shape_layout,
                            layer.width,
                            layer.height,
                            sdr_white_level,
                            hdr_output,
                        );
                        self.scratch_open_layers.push(layer.target);
                        current_pipeline = vk::Pipeline::null();
                        current_buffer = vk::Buffer::null();
                        current_set = vk::DescriptorSet::null();
                    }
                    PreparedOperation::EndLayer(index) => {
                        op_index += 1;
                        let layer = &self.prepared.layers[*index];
                        let composite_instances = layer.composite_instances.clone();
                        let composite_scissor = layer.composite_scissor;
                        let set = self.layer_targets.targets[layer.target]
                            .target
                            .descriptor_set;
                        self.scratch_open_layers.pop();
                        device.cmd_end_render_pass(commands);
                        let (framebuffer, load_pass, width, height) =
                            match self.scratch_open_layers.last() {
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
                                    primary.framebuffer,
                                    primary.load_pass,
                                    primary.width,
                                    primary.height,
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
                        push_frame_constants(
                            device,
                            commands,
                            self.pipelines.quad_layout,
                            width,
                            height,
                            sdr_white_level,
                            hdr_output,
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
                        let active_damage: &[Scissor] = if self.scratch_open_layers.is_empty() {
                            multi_damage
                        } else {
                            &[]
                        };
                        emit_scissored_draw(
                            device,
                            commands,
                            composite_scissor,
                            active_damage,
                            1,
                            composite_instances.start,
                        );
                    }
                    PreparedOperation::Backdrop(index) => {
                        op_index += 1;
                        let backdrop = &self.prepared.backdrops[*index];
                        let parent = match self.scratch_open_layers.last() {
                            Some(&pool_index) => {
                                let pooled = &self.layer_targets.targets[pool_index];
                                BackdropParent {
                                    framebuffer: pooled.target.framebuffer,
                                    load_pass: pooled.target.load_pass,
                                    width: pooled.width,
                                    height: pooled.height,
                                    set: pooled.target.descriptor_set,
                                }
                            }
                            None => BackdropParent {
                                framebuffer: primary.framebuffer,
                                load_pass: primary.load_pass,
                                width: primary.width,
                                height: primary.height,
                                set: primary.descriptor_set,
                            },
                        };
                        let active_damage: &[Scissor] = if self.scratch_open_layers.is_empty() {
                            multi_damage
                        } else {
                            &[]
                        };
                        device.cmd_end_render_pass(commands);
                        self.encode_backdrop(
                            commands,
                            backdrop,
                            &parent,
                            backdrop_buffer,
                            layer_buffer,
                            active_damage,
                        );
                        current_pipeline = self.pipelines.layer;
                        current_buffer = layer_buffer;
                        current_set = self.layer_targets.targets[backdrop.targets[0]]
                            .target
                            .descriptor_set;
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
                        let active_damage: &[Scissor] = if self.scratch_open_layers.is_empty() {
                            multi_damage
                        } else {
                            &[]
                        };
                        emit_scissored_draw(
                            device,
                            commands,
                            draw.scissor,
                            active_damage,
                            draw.instances.end - draw.instances.start,
                            draw.instances.start,
                        );
                    }
                    PreparedOperation::Path(draw) => {
                        op_index += 1;
                        if draw.scissor.is_empty() {
                            continue;
                        }
                        if current_pipeline != self.pipelines.path {
                            device.cmd_bind_pipeline(
                                commands,
                                vk::PipelineBindPoint::GRAPHICS,
                                self.pipelines.path,
                            );
                            current_pipeline = self.pipelines.path;
                        }
                        if current_buffer != path_buffer {
                            let bindings = [path_buffer];
                            let offsets = [0u64];
                            device.cmd_bind_vertex_buffers(commands, 0, &bindings, &offsets);
                            current_buffer = path_buffer;
                        }
                        let active_damage: &[Scissor] = if self.scratch_open_layers.is_empty() {
                            multi_damage
                        } else {
                            &[]
                        };
                        let vertex_count = draw.vertices.end - draw.vertices.start;
                        let first_vertex = draw.vertices.start;
                        if active_damage.is_empty() {
                            device.cmd_set_scissor(commands, 0, &[scissor_rect(draw.scissor)]);
                            device.cmd_draw(commands, vertex_count, 1, first_vertex, 0);
                        } else {
                            for &damage_scissor in active_damage {
                                let clipped = draw.scissor.intersect(damage_scissor);
                                if !clipped.is_empty() {
                                    device.cmd_set_scissor(commands, 0, &[scissor_rect(clipped)]);
                                    device.cmd_draw(commands, vertex_count, 1, first_vertex, 0);
                                }
                            }
                        }
                    }
                    PreparedOperation::Image(index) => {
                        op_index += 1;
                        let image = &self.prepared.images[*index];
                        if image.scissor.is_empty() {
                            continue;
                        }
                        let set = self.scratch_image_sets[*index];
                        if set.is_null() {
                            continue;
                        }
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
                        let active_damage: &[Scissor] = if self.scratch_open_layers.is_empty() {
                            multi_damage
                        } else {
                            &[]
                        };
                        let start = u32::try_from(*index).unwrap_or(u32::MAX);
                        emit_scissored_draw(
                            device,
                            commands,
                            image.scissor,
                            active_damage,
                            1,
                            start,
                        );
                    }
                    PreparedOperation::Gradient(index) => {
                        op_index += 1;
                        let gradient = &self.prepared.gradients[*index];
                        if gradient.scissor.is_empty() {
                            continue;
                        }
                        let set = self.scratch_gradient_sets[*index];
                        if set.is_null() {
                            continue;
                        }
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
                        let active_damage: &[Scissor] = if self.scratch_open_layers.is_empty() {
                            multi_damage
                        } else {
                            &[]
                        };
                        let start = u32::try_from(*index).unwrap_or(u32::MAX);
                        emit_scissored_draw(
                            device,
                            commands,
                            gradient.scissor,
                            active_damage,
                            1,
                            start,
                        );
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
                        let active_damage: &[Scissor] = if self.scratch_open_layers.is_empty() {
                            multi_damage
                        } else {
                            &[]
                        };
                        let start = u32::try_from(image_count + first).unwrap_or(u32::MAX);
                        let count = u32::try_from(last - first + 1).unwrap_or(u32::MAX);
                        emit_scissored_draw(device, commands, scissor, active_damage, count, start);
                    }
                    PreparedOperation::Texture(index) => {
                        op_index += 1;
                        let texture = &self.prepared.textures[*index];
                        if texture.scissor.is_empty() {
                            continue;
                        }
                        let set = self
                            .external_textures
                            .get(&texture.texture)
                            .and_then(|entry| {
                                let filter = match texture.filter {
                                    Some(
                                        drawen_render::ImageFilter::Linear
                                        | drawen_render::ImageFilter::Crisp
                                        | drawen_render::ImageFilter::Sharp,
                                    ) => Filter::Linear,
                                    Some(drawen_render::ImageFilter::Nearest) => Filter::Nearest,
                    Some(_) => Filter::Linear,
                                    None => match entry.desc.upscale {
                                        ExternalUpscale::Crisp | ExternalUpscale::Sharp => {
                                            Filter::Linear
                                        }
                                        ExternalUpscale::Default => entry.desc.filter,
                                    },
                                };
                                match filter {
                                    Filter::Linear => entry.set_linear,
                                    Filter::Nearest => entry.set_nearest,
                                }
                            })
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
                        let active_damage: &[Scissor] = if self.scratch_open_layers.is_empty() {
                            multi_damage
                        } else {
                            &[]
                        };
                        let start =
                            u32::try_from(image_count + text_count + index).unwrap_or(u32::MAX);
                        emit_scissored_draw(
                            device,
                            commands,
                            texture.scissor,
                            active_damage,
                            1,
                            start,
                        );
                    }
                }
            }
            device.cmd_end_render_pass(commands);
            self.context.end_debug_label(commands);
            if let Some(pool) = &self.timestamp_pool {
                pool.write_end(commands, slot_index);
            }
        }
        self.stats.last_cpu_encode_ns =
            u64::try_from(encode_start.elapsed().as_nanos()).unwrap_or(u64::MAX);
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
    /// Sustained [`FrameDamage::Full`] frames without `BackdropBlur` render
    /// directly into the swapchain image, skipping the offscreen retained
    /// target and the full-frame `vkCmdCopyImage`. Partial-damage, unchanged,
    /// and backdrop-blur frames render through the retained offscreen target
    /// and copy into the swapchain image in the same submit.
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
        let can_direct = resolution == DamageResolution::Full
            && matches!(damage, FrameDamage::Full)
            && self.consecutive_full_frames >= 1
            && display_list.backdrop_damage_bounds().is_none()
            && frame.width() == self.width
            && frame.height() == self.height;
        match resolution {
            DamageResolution::Skip => {
                self.stats.skipped_frames += 1;
                self.consecutive_full_frames = 0;
            }
            DamageResolution::Full if can_direct => {
                let slot_index = frame.slot();
                self.slots[slot_index].wait_fence()?;
                self.collect_slot_gpu_timestamp(slot_index);
                self.completed_frame = self.completed_frame.max(self.slots[slot_index].last_frame);
                let direct_target = PrimaryTarget {
                    framebuffer: frame.framebuffer(),
                    clear_pass: frame.clear_render_pass(),
                    load_pass: frame.load_render_pass(),
                    descriptor_set: vk::DescriptorSet::null(),
                    width: frame.width(),
                    height: frame.height(),
                };
                self.record_frame_into(
                    slot_index,
                    commands,
                    direct_target,
                    display_list,
                    scale_factor,
                    false,
                )?;
                self.retained = false;
                self.consecutive_full_frames = self.consecutive_full_frames.saturating_add(1);
                self.direct_present_frames += 1;
                let status = frame.present()?;
                self.swapchain_submit_pending = true;
                return Ok(status);
            }
            DamageResolution::Full | DamageResolution::Partial => {
                let slot_index = frame.slot();
                self.slots[slot_index].wait_fence()?;
                self.collect_slot_gpu_timestamp(slot_index);
                self.completed_frame = self.completed_frame.max(self.slots[slot_index].last_frame);
                let primary = self.retained_primary_target();
                self.record_frame_into(
                    slot_index,
                    commands,
                    primary,
                    display_list,
                    scale_factor,
                    resolution == DamageResolution::Partial,
                )?;
                self.retained = true;
                self.consecutive_full_frames = if matches!(damage, FrameDamage::Full) {
                    self.consecutive_full_frames.saturating_add(1)
                } else {
                    0
                };
            }
        }
        // SAFETY: `commands` is open outside any render pass and `self.target`
        // ended in `SHADER_READ_ONLY_OPTIMAL`.
        unsafe {
            self.context
                .begin_debug_label(commands, c"present copy", [0.9, 0.6, 0.2, 1.0]);
            record_present_copy(
                self.context.device(),
                commands,
                self.target.texture.handle(),
                swapchain_image,
                copy_width,
                copy_height,
            );
            self.context.end_debug_label(commands);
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
        let mut target = Target::new(
            &self.context,
            self.target.format,
            width,
            height,
            vk::DescriptorSet::null(),
        )?;
        target.descriptor_set = self
            .descriptors
            .allocate(target.texture.view(), self.image_sampler)?;
        let old = core::mem::replace(&mut self.target, target);
        self.descriptors.recycle(old.descriptor_set);
        self.width = width;
        self.height = height;
        self.suspended = false;
        self.retained = false;
        self.consecutive_full_frames = 0;
        Ok(())
    }

    /// Rebuilds the target in a different format and clears it, so a present
    /// immediately afterwards copies defined (transparent) pixels.
    fn retarget(&mut self, format: vk::Format) -> Result<()> {
        self.drain_all()?;
        let device = self.context.device();
        // SAFETY: same drain contract as `rebuild`.
        unsafe { device.device_wait_idle() }?;
        let mut target = Target::new(
            &self.context,
            format,
            self.width,
            self.height,
            vk::DescriptorSet::null(),
        )?;
        target.descriptor_set = self
            .descriptors
            .allocate(target.texture.view(), self.image_sampler)?;
        let old = core::mem::replace(&mut self.target, target);
        self.descriptors.recycle(old.descriptor_set);
        // Pooled layer targets were created in the old format and no longer
        // match the frame's render passes.
        self.layer_targets.clear(&mut self.descriptors);
        self.retained = false;
        self.consecutive_full_frames = 0;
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
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn encode_backdrop(
        &self,
        commands: vk::CommandBuffer,
        backdrop: &PreparedBackdrop,
        parent: &BackdropParent,
        backdrop_buffer: vk::Buffer,
        layer_buffer: vk::Buffer,
        multi_damage: &[Scissor],
    ) {
        let targets = &self.layer_targets.targets;
        let set_of = |index: usize| targets[index].target.descriptor_set;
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
            push_frame_constants(
                device,
                commands,
                self.pipelines.quad_layout,
                parent.width,
                parent.height,
                self.sdr_white_level,
                if self.is_hdr_target() { 1.0 } else { 0.0 },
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
            emit_scissored_draw(
                device,
                commands,
                backdrop.composite_scissor,
                multi_damage,
                1,
                backdrop.composite_instances.start,
            );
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
        for slot_index in 0..FRAMES_IN_FLIGHT {
            self.collect_slot_gpu_timestamp(slot_index);
        }
        for set in self.pending_retired_sets.drain(..) {
            self.descriptors.recycle(set);
        }
        for (_texture, set) in self.pending_retired_textures.drain(..) {
            if !set.is_null() {
                self.descriptors.recycle(set);
            }
        }
        if let Some(ring) = &mut self.external_upload_ring {
            ring.wait_idle()?;
        }
        for slot in &mut self.slots {
            slot.release_completed(&mut self.descriptors)?;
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

/// Ends `commands` and submits it to `queue` with optional binary/timeline
/// wait and signal semaphores. Returns `true` if `sync.fence` (an external
/// fence) was used instead of `fallback_fence`.
unsafe fn submit_commands_with_sync(
    device: &ash::Device,
    queue: vk::Queue,
    commands: vk::CommandBuffer,
    sync: SubmitSync<'_>,
    fallback_fence: vk::Fence,
) -> Result<bool> {
    let wait_sems: Vec<vk::Semaphore> = sync.waits.iter().map(|w| w.semaphore).collect();
    let wait_stages: Vec<vk::PipelineStageFlags> = sync.waits.iter().map(|w| w.stage).collect();
    let wait_values: Vec<u64> = sync
        .waits
        .iter()
        .map(|w| w.timeline_value.unwrap_or(0))
        .collect();
    let signal_sems: Vec<vk::Semaphore> = sync.signals.iter().map(|s| s.semaphore).collect();
    let signal_values: Vec<u64> = sync
        .signals
        .iter()
        .map(|s| s.timeline_value.unwrap_or(0))
        .collect();
    let has_timeline = sync.waits.iter().any(|w| w.timeline_value.is_some())
        || sync.signals.iter().any(|s| s.timeline_value.is_some());

    let use_external_fence = !sync.fence.is_null();
    let fence = if use_external_fence {
        sync.fence
    } else {
        fallback_fence
    };

    let command_buffers = [commands];
    let mut timeline_info = has_timeline.then(|| {
        let mut info = vk::TimelineSemaphoreSubmitInfo::default();
        if !wait_values.is_empty() {
            info = info.wait_semaphore_values(&wait_values);
        }
        if !signal_values.is_empty() {
            info = info.signal_semaphore_values(&signal_values);
        }
        info
    });
    let mut submit = vk::SubmitInfo::default().command_buffers(&command_buffers);
    if !wait_sems.is_empty() {
        submit = submit
            .wait_semaphores(&wait_sems)
            .wait_dst_stage_mask(&wait_stages);
    }
    if !signal_sems.is_empty() {
        submit = submit.signal_semaphores(&signal_sems);
    }
    if let Some(ref mut timeline) = timeline_info {
        submit = submit.push_next(timeline);
    }
    // SAFETY: caller guarantees `commands` is recording outside any render
    // pass and all semaphore/fence handles belong to `device`.
    unsafe {
        device.end_command_buffer(commands)?;
        device.queue_submit(queue, &[submit], fence)?;
    }
    Ok(use_external_fence)
}

/// Records the layout transitions and image copy from an offscreen target
/// (in `SHADER_READ_ONLY_OPTIMAL`) into an arbitrary destination image, leaving
/// the destination in `dst_final_layout`.
unsafe fn record_target_copy(
    device: &ash::Device,
    commands: vk::CommandBuffer,
    src_target: vk::Image,
    dst_image: vk::Image,
    dst_final_layout: vk::ImageLayout,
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
            dst_image,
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
            dst_image,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            &regions,
        );
        image_barrier(
            device,
            commands,
            dst_image,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            dst_final_layout,
            vk::PipelineStageFlags::TRANSFER,
            vk::PipelineStageFlags::ALL_COMMANDS,
            vk::AccessFlags::TRANSFER_WRITE,
            vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE,
        );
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

/// Pushes `[1.0 / width, 1.0 / height, sdr_white_level, hdr_output]` for the
/// active render target so vertex and fragment shaders convert coordinates and
/// apply SDR white-level / HDR color management without a uniform buffer.
/// `shape_layout` and `quad_layout` declare identical push constant ranges, so
/// one push stays valid across every pipeline in the pass.
#[allow(clippy::too_many_arguments)]
unsafe fn push_frame_constants(
    device: &ash::Device,
    commands: vk::CommandBuffer,
    layout: vk::PipelineLayout,
    width: u32,
    height: u32,
    sdr_white_level: f32,
    hdr_output: f32,
) {
    let constants = [
        1.0 / u32_to_f32(width),
        1.0 / u32_to_f32(height),
        sdr_white_level,
        hdr_output,
    ];
    // SAFETY: the caller guarantees `commands` is recording and `layout`
    // declares a 16-byte VERTEX|FRAGMENT push constant range at offset 0.
    unsafe {
        device.cmd_push_constants(
            commands,
            layout,
            vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
            0,
            bytemuck::bytes_of(&constants),
        );
    }
}

/// Issues an instanced quad draw clipped to `draw_scissor` — once when
/// `multi_damage` is empty (full repaint or single-region damage already
/// intersected into `draw_scissor`), or once per disjoint damage scissor it
/// intersects when multiple damage regions are active.
unsafe fn emit_scissored_draw(
    device: &ash::Device,
    commands: vk::CommandBuffer,
    draw_scissor: Scissor,
    multi_damage: &[Scissor],
    instance_count: u32,
    first_instance: u32,
) {
    if multi_damage.is_empty() {
        // SAFETY: caller guarantees `commands` is recording inside a render pass.
        unsafe {
            device.cmd_set_scissor(commands, 0, &[scissor_rect(draw_scissor)]);
            device.cmd_draw(commands, 4, instance_count, 0, first_instance);
        }
        return;
    }
    for &damage in multi_damage {
        let clipped = draw_scissor.intersect(damage);
        if !clipped.is_empty() {
            // SAFETY: caller guarantees `commands` is recording inside a render pass.
            unsafe {
                device.cmd_set_scissor(commands, 0, &[scissor_rect(clipped)]);
                device.cmd_draw(commands, 4, instance_count, 0, first_instance);
            }
        }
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

fn decode_readback_to_srgba8(raw: &[u8], format: vk::Format) -> Vec<u8> {
    match format {
        vk::Format::R16G16B16A16_SFLOAT => {
            let mut out = Vec::with_capacity(raw.len() / 2);
            for px in raw.as_chunks::<8>().0 {
                let r = f16_to_f32(u16::from_le_bytes([px[0], px[1]]));
                let g = f16_to_f32(u16::from_le_bytes([px[2], px[3]]));
                let b = f16_to_f32(u16::from_le_bytes([px[4], px[5]]));
                let a = f16_to_f32(u16::from_le_bytes([px[6], px[7]])).clamp(0.0, 1.0);
                let (sr, sg, sb) = if a > 0.0 {
                    (
                        (r / a).clamp(0.0, 1.0),
                        (g / a).clamp(0.0, 1.0),
                        (b / a).clamp(0.0, 1.0),
                    )
                } else {
                    (0.0, 0.0, 0.0)
                };
                out.push(float_to_byte(linear_to_srgb(sr)));
                out.push(float_to_byte(linear_to_srgb(sg)));
                out.push(float_to_byte(linear_to_srgb(sb)));
                out.push(float_to_byte(a));
            }
            out
        }
        vk::Format::A2B10G10R10_UNORM_PACK32 | vk::Format::A2R10G10B10_UNORM_PACK32 => {
            let bgr = format == vk::Format::A2R10G10B10_UNORM_PACK32;
            let mut out = Vec::with_capacity(raw.len());
            for px in raw.as_chunks::<4>().0 {
                let word = u32::from_le_bytes(*px);
                let c0 = f32::from((word & 0x3ff) as u16) / 1023.0;
                let c1 = f32::from(((word >> 10) & 0x3ff) as u16) / 1023.0;
                let c2 = f32::from(((word >> 20) & 0x3ff) as u16) / 1023.0;
                let a = f32::from(((word >> 30) & 0x3) as u8) / 3.0;
                let (r, g, b) = if bgr { (c2, c1, c0) } else { (c0, c1, c2) };
                let (sr, sg, sb) = if a > 0.0 {
                    (
                        (r / a).clamp(0.0, 1.0),
                        (g / a).clamp(0.0, 1.0),
                        (b / a).clamp(0.0, 1.0),
                    )
                } else {
                    (0.0, 0.0, 0.0)
                };
                out.push(float_to_byte(linear_to_srgb(sr)));
                out.push(float_to_byte(linear_to_srgb(sg)));
                out.push(float_to_byte(linear_to_srgb(sb)));
                out.push(float_to_byte(a));
            }
            out
        }
        _ => {
            let mut pixels = raw.to_vec();
            let bgra = matches!(
                format,
                vk::Format::B8G8R8A8_SRGB | vk::Format::B8G8R8A8_UNORM
            );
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
            pixels
        }
    }
}

/// Converts an IEEE-754 binary16 half-float bit pattern to `f32`.
fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits >> 15) << 31;
    let exp = u32::from((bits >> 10) & 0x1f);
    let mant = u32::from(bits & 0x3ff);
    let f32_bits = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            // Subnormal half-float -> normalize.
            let mut m = mant;
            let mut e = 127i32 - 14;
            while (m & 0x400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x3ff;
            sign | (e.cast_unsigned() << 23) | (m << 13)
        }
    } else if exp == 31 {
        sign | (0xff << 23) | (mant << 13)
    } else {
        sign | ((exp + (127 - 15)) << 23) | (mant << 13)
    };
    f32::from_bits(f32_bits)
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
