//! Native-window presentation: an ember swapchain plus the retained renderer.
//!
//! [`WindowRenderer`] mirrors the surface-facing shape of `drawen-wgpu`'s
//! `GpuRenderer` — create from a window, resize, render with damage — so a
//! platform adapter can drive either executor through the same calls. The
//! retained offscreen frame is copied into the swapchain image on present;
//! there is no blit shader.
//!
//! Two best-effort hardening mechanisms live here:
//!
//! - **Disk pipeline cache.** With a cache path configured (explicitly through
//!   [`WindowRenderer::with_pipeline_cache_path`] or via the
//!   `EMBER_PIPELINE_CACHE` environment variable), the serialized pipeline
//!   cache is loaded at creation and written back once the pipelines exist,
//!   so later runs skip driver pipeline compilation. A blob from another
//!   device or driver is rejected by Vulkan and silently ignored.
//! - **Device-loss recovery.** When a render reports `VK_ERROR_DEVICE_LOST`,
//!   the context, swapchain, and renderer are rebuilt once against the same
//!   window and the frame is repainted in full. External texture
//!   registrations die with the old device; producers must re-register.

use std::path::{Path, PathBuf};

use drawen_render::{DisplayList, FrameDamage};
use ember::{Context, PipelineCache, PresentMode, Swapchain, SwapchainColorSpace};
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, WindowHandle,
};

use crate::{PresentStatus, RendererStats, Result, VulkanRenderer};

/// A window-bound Vulkan executor: swapchain, retained frame, presentation.
///
/// Like the renderer and the swapchain, it belongs to one thread — the UI
/// thread that owns the window.
pub struct WindowRenderer {
    swapchain: Swapchain,
    renderer: VulkanRenderer,
    /// The window's raw handles, kept so a lost device can be rebuilt against
    /// the same window without borrowing it again.
    handles: StoredHandles,
    /// The last size passed to creation or [`Self::resize`]; recovery rebuilds
    /// at this size, including the suspended zero size.
    desired: (u32, u32),
    transparent: bool,
    desired_present_mode: PresentMode,
    desired_color_space: SwapchainColorSpace,
    cache_path: Option<PathBuf>,
    device_recoveries: u64,
}

impl WindowRenderer {
    /// Creates a context, a swapchain for the native window, and the retained
    /// renderer at the given physical size.
    ///
    /// A zero size creates a suspended executor: renders skip rasterization
    /// and presents report [`PresentStatus::Skipped`] until a non-zero
    /// [`Self::resize`] arrives.
    ///
    /// When `EMBER_PIPELINE_CACHE` names a file path, the disk pipeline cache
    /// is loaded from it (best-effort) and written back after creation.
    ///
    /// # Errors
    ///
    /// Returns an error when the Vulkan context, the surface, the swapchain,
    /// or the renderer's pipelines cannot be created.
    pub fn new(
        display: &impl HasDisplayHandle,
        window: &impl HasWindowHandle,
        width: u32,
        height: u32,
    ) -> Result<Self> {
        Self::new_with_transparency(display, window, width, height, false)
    }

    /// Creates a window renderer, requesting a translucent swapchain composite
    /// alpha mode (`PRE_MULTIPLIED` / `POST_MULTIPLIED`, falling back to
    /// `OPAQUE`) when `transparent` is `true`.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::new`].
    pub fn new_with_transparency(
        display: &impl HasDisplayHandle,
        window: &impl HasWindowHandle,
        width: u32,
        height: u32,
        transparent: bool,
    ) -> Result<Self> {
        let cache_path = std::env::var_os("EMBER_PIPELINE_CACHE").map(PathBuf::from);
        Self::build(display, window, width, height, transparent, cache_path)
    }

    /// Creates a window renderer that persists its pipeline cache at `path`.
    ///
    /// The cache blob is loaded at creation when the file exists and written
    /// back once the pipelines are created, atomically (a temporary file is
    /// renamed over the destination). Both directions are best-effort: a
    /// missing, unreadable, or foreign-driver blob falls back to an empty
    /// cache, and a failed write never fails the renderer.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::new`].
    pub fn with_pipeline_cache_path(
        display: &impl HasDisplayHandle,
        window: &impl HasWindowHandle,
        width: u32,
        height: u32,
        path: impl Into<PathBuf>,
    ) -> Result<Self> {
        Self::build(display, window, width, height, false, Some(path.into()))
    }

    fn build(
        display: &impl HasDisplayHandle,
        window: &impl HasWindowHandle,
        width: u32,
        height: u32,
        transparent: bool,
        cache_path: Option<PathBuf>,
    ) -> Result<Self> {
        let handles = StoredHandles {
            display: display
                .display_handle()
                .map_err(ember::Error::from)?
                .as_raw(),
            window: window.window_handle().map_err(ember::Error::from)?.as_raw(),
        };
        let context = Context::new()?;
        let desired_present_mode = present_mode_from_env();
        let mut swapchain = Swapchain::new_with_transparency(
            &context,
            &handles,
            &handles,
            width,
            height,
            transparent,
        )?;
        swapchain.set_present_mode(desired_present_mode);
        let renderer = build_renderer(
            &context,
            width,
            height,
            swapchain.format(),
            cache_path.as_deref(),
        )?;
        if let Some(path) = &cache_path {
            persist_cache(&renderer, path);
        }
        Ok(Self {
            swapchain,
            renderer,
            handles,
            desired: (width, height),
            transparent,
            desired_present_mode,
            desired_color_space: SwapchainColorSpace::Srgb,
            cache_path,
            device_recoveries: 0,
        })
    }

    /// Requests a swapchain presentation pacing mode (`Fifo`, `Mailbox`, or
    /// `Immediate`). Takes effect on the next presented frame.
    pub fn set_present_mode(&mut self, mode: PresentMode) {
        self.desired_present_mode = mode;
        self.swapchain.set_present_mode(mode);
    }

    /// The active presentation pacing mode negotiated with the surface.
    #[must_use]
    pub const fn present_mode(&self) -> PresentMode {
        self.swapchain.present_mode()
    }

    /// Requests a swapchain color space (`Srgb`, `Hdr10Pq`, or `ScRgbLinear`).
    /// Takes effect on the next presented frame, falling back to sRGB if the
    /// surface does not advertise the requested HDR format/color-space pair.
    pub fn set_color_space(&mut self, color_space: SwapchainColorSpace) {
        self.desired_color_space = color_space;
        self.swapchain.set_color_space(color_space);
    }

    /// The active Vulkan swapchain color space.
    #[must_use]
    pub const fn color_space(&self) -> ash::vk::ColorSpaceKHR {
        self.swapchain.color_space()
    }

    /// High-level classification of the active swapchain color space.
    #[must_use]
    pub fn swapchain_color_space(&self) -> SwapchainColorSpace {
        self.swapchain.swapchain_color_space()
    }

    /// Sets the linear brightness multiplier applied to SDR UI and SDR external
    /// textures (default: `1.0`). See [`VulkanRenderer::set_sdr_white_level`].
    pub fn set_sdr_white_level(&mut self, level: f32) {
        self.renderer.set_sdr_white_level(level);
    }

    /// Returns the active linear brightness multiplier for SDR content.
    #[must_use]
    pub const fn sdr_white_level(&self) -> f32 {
        self.renderer.sdr_white_level()
    }

    /// Sets the background color used to clear the framebuffer before painting.
    pub fn set_clear_color(&mut self, color: drawen_core::Color) {
        self.renderer.set_clear_color(color);
    }

    /// Returns the background color used to clear the framebuffer.
    #[must_use]
    pub const fn clear_color(&self) -> drawen_core::Color {
        self.renderer.clear_color()
    }

    /// Returns the composite alpha mode negotiated with the windowing system.
    #[must_use]
    pub const fn composite_alpha(&self) -> ash::vk::CompositeAlphaFlagsKHR {
        self.swapchain.composite_alpha()
    }

    /// Records a new physical size for both the swapchain and the retained
    /// target. A zero size suspends presentation.
    pub fn resize(&mut self, width: u32, height: u32) {
        self.desired = (width, height);
        self.renderer.resize(width, height);
        self.swapchain.resize(width, height);
    }

    /// Renders `display_list` and presents the retained frame.
    ///
    /// [`FrameDamage::Region`] repaints only the damaged rectangle over the
    /// retained frame; [`FrameDamage::Unchanged`] presents it without
    /// rasterizing. The first frame after creation or resize is always full.
    ///
    /// A lost device is recovered best-effort: the context, swapchain, and
    /// renderer are rebuilt once against the same window and the frame is
    /// repainted in full. External texture registrations do not survive
    /// recovery — their views belonged to the dead device — so producers must
    /// re-register before drawing them again. One recovery is attempted per
    /// call; if the rebuilt frame also fails, the error propagates.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid geometry, unbalanced paint state,
    /// unregistered texture identifiers, or a failed acquire or submission.
    pub fn render_with_damage(
        &mut self,
        display_list: &DisplayList,
        scale_factor: f32,
        damage: FrameDamage,
    ) -> Result<PresentStatus> {
        match self.render_once(display_list, scale_factor, damage) {
            Err(error) if error.is_device_lost() => self.recover(display_list, scale_factor),
            result => result,
        }
    }

    /// How many times a lost device was rebuilt since creation.
    #[must_use]
    pub const fn device_recoveries(&self) -> u64 {
        self.device_recoveries
    }

    /// The underlying display-list executor, for texture registration and
    /// other renderer-level operations.
    #[must_use]
    pub const fn renderer(&self) -> &VulkanRenderer {
        &self.renderer
    }

    /// Mutable access to the underlying display-list executor.
    pub const fn renderer_mut(&mut self) -> &mut VulkanRenderer {
        &mut self.renderer
    }

    /// A snapshot of renderer activity and buffer occupancy.
    #[must_use]
    pub fn stats(&self) -> RendererStats {
        self.renderer.stats()
    }

    /// GPU execution time of the most recently completed frame in nanoseconds,
    /// or `None` if timestamps are unsupported or no frame has completed yet.
    #[must_use]
    pub const fn last_gpu_time_ns(&self) -> Option<u64> {
        self.renderer.last_gpu_time_ns()
    }

    /// Non-blocking poll of any completed GPU timestamp queries, updating and
    /// returning [`Self::last_gpu_time_ns`].
    pub fn poll_gpu_time_ns(&mut self) -> Option<u64> {
        self.renderer.poll_gpu_time_ns()
    }

    /// Whether `VK_KHR_present_wait` is active on this window's swapchain.
    #[must_use]
    pub fn present_wait_supported(&self) -> bool {
        self.swapchain.present_wait_supported()
    }

    /// Monotonic `VkPresentIdKHR` assigned to the most recently presented
    /// frame (`0` before the first present or when `VK_KHR_present_wait` is
    /// unavailable).
    #[must_use]
    pub const fn last_present_id(&self) -> u64 {
        self.swapchain.last_present_id()
    }

    /// Blocks until the display engine begins scanning out `present_id` (or up
    /// to `timeout_ns` nanoseconds). Returns `Ok(true)` when satisfied or
    /// `Ok(false)` on timeout.
    ///
    /// # Errors
    ///
    /// Returns an error if `VK_KHR_present_wait` is unsupported or the wait
    /// fails.
    pub fn wait_for_present(&self, present_id: u64, timeout_ns: u64) -> Result<bool> {
        Ok(self.swapchain.wait_for_present(present_id, timeout_ns)?)
    }

    /// Convenience wrapper around [`Self::wait_for_present`] for the most
    /// recently presented frame.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::wait_for_present`].
    pub fn wait_for_last_present(&self, timeout_ns: u64) -> Result<bool> {
        Ok(self.swapchain.wait_for_last_present(timeout_ns)?)
    }

    /// Releases transient offscreen scratch targets and staging buffers while
    /// keeping image and glyph caches warm. See
    /// [`VulkanRenderer::release_scratch_targets`].
    ///
    /// # Errors
    ///
    /// Returns an error if draining in-flight GPU work fails.
    pub fn release_scratch_targets(&mut self) -> Result<()> {
        self.renderer.release_scratch_targets()
    }

    /// Releases all scratch targets and GPU/CPU caches to minimize VRAM usage
    /// while idle (for example during fullscreen Direct Scanout). See
    /// [`VulkanRenderer::trim_caches`].
    ///
    /// # Errors
    ///
    /// Returns an error if draining in-flight GPU work fails.
    pub fn trim_caches(&mut self) -> Result<()> {
        self.renderer.trim_caches()
    }

    fn render_once(
        &mut self,
        display_list: &DisplayList,
        scale_factor: f32,
        damage: FrameDamage,
    ) -> Result<PresentStatus> {
        self.renderer
            .render_to_swapchain(display_list, scale_factor, damage, &mut self.swapchain)
    }

    /// Rebuilds every device-owned object after `VK_ERROR_DEVICE_LOST` and
    /// repaints the frame in full. The old renderer and swapchain drop on
    /// assignment; their destructors tolerate a dead device (fence waits fail
    /// and are ignored, destroys are no-ops per the Vulkan spec).
    fn recover(&mut self, display_list: &DisplayList, scale_factor: f32) -> Result<PresentStatus> {
        let context = Context::new()?;
        let (width, height) = self.desired;
        let clear_color = self.renderer.clear_color();
        let sdr_white_level = self.renderer.sdr_white_level();
        let mut swapchain = Swapchain::new_with_transparency(
            &context,
            &self.handles,
            &self.handles,
            width,
            height,
            self.transparent,
        )?;
        swapchain.set_present_mode(self.desired_present_mode);
        swapchain.set_color_space(self.desired_color_space);
        let mut renderer = build_renderer(
            &context,
            width,
            height,
            swapchain.format(),
            self.cache_path.as_deref(),
        )?;
        renderer.set_clear_color(clear_color);
        renderer.set_sdr_white_level(sdr_white_level);
        self.swapchain = swapchain;
        self.renderer = renderer;
        self.device_recoveries += 1;
        if let Some(path) = &self.cache_path {
            persist_cache(&self.renderer, path);
        }
        // The retained frame died with the device; only a full repaint is
        // meaningful on the fresh target.
        self.render_once(display_list, scale_factor, FrameDamage::Full)
    }
}

/// Parses `EMBER_PRESENT_MODE` (`fifo`, `mailbox`, `immediate`), defaulting to
/// [`PresentMode::Fifo`].
fn present_mode_from_env() -> PresentMode {
    match std::env::var("EMBER_PRESENT_MODE")
        .ok()
        .as_deref()
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("mailbox") => PresentMode::Mailbox,
        Some("immediate") => PresentMode::Immediate,
        _ => PresentMode::Fifo,
    }
}

/// Creates the retained renderer in the swapchain's format — so the first
/// present is a plain copy, never a retarget — seeding its pipeline cache from
/// `cache_path` when the file exists. The retained target rejects zero extents,
/// so a zero-sized window starts at 1x1 and suspends through resize.
fn build_renderer(
    context: &Context,
    width: u32,
    height: u32,
    format: ash::vk::Format,
    cache_path: Option<&Path>,
) -> Result<VulkanRenderer> {
    let data = cache_path.and_then(|path| std::fs::read(path).ok());
    let cache = match data {
        Some(data) => {
            PipelineCache::from_data(context, &data).or_else(|_| PipelineCache::new(context))?
        }
        None => PipelineCache::new(context)?,
    };
    let mut renderer = VulkanRenderer::build(context, width.max(1), height.max(1), cache, format)?;
    if width == 0 || height == 0 {
        renderer.resize(0, 0);
    }
    Ok(renderer)
}

/// Writes the serialized pipeline cache beside its destination and renames it
/// over the destination, so a crash never leaves a half-written blob. The pid
/// suffix keeps concurrent processes from sharing a temporary file. Entirely
/// best-effort: persistence must never fail a renderer.
fn persist_cache(renderer: &VulkanRenderer, path: &Path) {
    let Ok(data) = renderer.pipeline_cache_data() else {
        return;
    };
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    if std::fs::write(&tmp, data).is_ok() && std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// The window's raw handles, implementing the handle traits so recovery can
/// recreate the surface without borrowing the window again.
#[derive(Clone, Copy)]
struct StoredHandles {
    display: RawDisplayHandle,
    window: RawWindowHandle,
}

impl HasDisplayHandle for StoredHandles {
    fn display_handle(&self) -> std::result::Result<DisplayHandle<'_>, HandleError> {
        // SAFETY: the handle was obtained from a live window at creation, and
        // the window outlives this renderer: the platform adapter drops the
        // renderer before the window it borrowed the handle from.
        Ok(unsafe { DisplayHandle::borrow_raw(self.display) })
    }
}

impl HasWindowHandle for StoredHandles {
    fn window_handle(&self) -> std::result::Result<WindowHandle<'_>, HandleError> {
        // SAFETY: same contract as `display_handle` above.
        Ok(unsafe { WindowHandle::borrow_raw(self.window) })
    }
}
