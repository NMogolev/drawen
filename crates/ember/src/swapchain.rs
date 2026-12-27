//! Swapchain ownership, frame synchronization, and presentation.
//!
//! Two frames are kept in flight. Each frame owns a command pool, a command
//! buffer, an acquire semaphore, and a fence; each swapchain image owns a
//! present semaphore. [`Swapchain::acquire`] waits for the frame's previous
//! submit, resets its recorder, and acquires the next image; [`Frame::present`]
//! submits and presents. Out-of-date and suboptimal surfaces are recreated
//! transparently, and a zero-sized surface suspends presentation instead of
//! failing.

use ash::vk::{self, Handle};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};

use crate::context::Context;
use crate::error::{Error, Result};

/// Frames recorded ahead of the GPU. Two keeps the pipeline fed without
/// letting a stalled frame queue unbounded work.
pub const FRAMES_IN_FLIGHT: usize = 2;

/// Swapchain presentation pacing mode.
///
/// [`PresentMode::Fifo`] is guaranteed by Vulkan on every surface. Requesting
/// [`PresentMode::Mailbox`] or [`PresentMode::Immediate`] selects that mode
/// when the surface advertises it, falling back cleanly otherwise.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PresentMode {
    /// Strict `VSync` (`VK_PRESENT_MODE_FIFO_KHR`). No tearing, lowest power.
    #[default]
    Fifo,
    /// Low-latency triple-buffered `VSync` (`VK_PRESENT_MODE_MAILBOX_KHR`). No
    /// tearing; newest frame replaces queued frames. Falls back to `Fifo`.
    Mailbox,
    /// Uncapped lowest-latency presentation (`VK_PRESENT_MODE_IMMEDIATE_KHR`).
    /// May tear; ideal for latency benchmarks. Falls back to `Mailbox`, then
    /// `Fifo`.
    Immediate,
}

impl PresentMode {
    const fn to_vk(self) -> vk::PresentModeKHR {
        match self {
            Self::Fifo => vk::PresentModeKHR::FIFO,
            Self::Mailbox => vk::PresentModeKHR::MAILBOX,
            Self::Immediate => vk::PresentModeKHR::IMMEDIATE,
        }
    }
}

/// Desired swapchain color space and bit-depth preference.
///
/// Requesting an HDR mode selects the matching surface format + Vulkan color
/// space when advertised by the display (`VK_EXT_swapchain_colorspace`),
/// falling back cleanly to 8-bit sRGB otherwise.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum SwapchainColorSpace {
    /// Standard 8-bit sRGB (`B8G8R8A8_SRGB` / `R8G8B8A8_SRGB` + `SRGB_NONLINEAR`).
    #[default]
    Srgb,
    /// 10-bit HDR10 PQ (`A2B10G10R10_UNORM_PACK32` / `A2R10G10B10_UNORM_PACK32`
    /// + `VK_COLOR_SPACE_HDR10_ST2084_EXT`). Falls back to `Srgb`.
    Hdr10Pq,
    /// 16-bit half-float scRGB linear HDR (`R16G16B16A16_SFLOAT` +
    /// `VK_COLOR_SPACE_EXTENDED_SRGB_LINEAR_EXT`). Falls back to `Srgb`.
    ScRgbLinear,
}

/// What happened to a presented frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PresentStatus {
    /// The frame was queued for presentation.
    Presented,
    /// The frame was presented, but the swapchain no longer matches the
    /// surface well and will be recreated before the next frame.
    Suboptimal,
    /// The surface changed before presentation; the frame was not shown and
    /// the swapchain will be recreated on the next acquire.
    OutOfDate,
    /// The surface is zero-sized; nothing was shown and no work was submitted.
    Skipped,
}

/// A presentable Vulkan surface owned by one [`Context`].
///
/// Create it once per window, feed it new sizes with [`Swapchain::resize`],
/// and drive frames with [`Swapchain::acquire`] and [`Frame::present`]. Like
/// the context, a swapchain belongs to one thread.
// Independent lifecycle flags (transparent, suspended, dirty, suboptimal) are
// clearer as named booleans than as an artificial state machine.
#[allow(clippy::struct_excessive_bools)]
pub struct Swapchain {
    context: Context,
    surface_loader: ash::khr::surface::Instance,
    surface: vk::SurfaceKHR,
    loader: ash::khr::swapchain::Device,
    present_wait_loader: Option<ash::khr::present_wait::Device>,
    next_present_id: u64,
    last_present_id: u64,
    handle: vk::SwapchainKHR,
    format: vk::Format,
    color_space: vk::ColorSpaceKHR,
    extent: vk::Extent2D,
    images: Vec<vk::Image>,
    views: Vec<vk::ImageView>,
    framebuffers: Vec<vk::Framebuffer>,
    present_semaphores: Vec<vk::Semaphore>,
    render_pass: vk::RenderPass,
    load_render_pass: vk::RenderPass,
    frames: [FrameResources; FRAMES_IN_FLIGHT],
    current: usize,
    desired: vk::Extent2D,
    desired_present_mode: PresentMode,
    present_mode: PresentMode,
    desired_color_space: SwapchainColorSpace,
    transparent: bool,
    composite_alpha: vk::CompositeAlphaFlagsKHR,
    suspended: bool,
    dirty: bool,
    suboptimal: bool,
}

/// Per-frame recorder and synchronization objects.
#[derive(Clone, Copy)]
struct FrameResources {
    pool: vk::CommandPool,
    buffer: vk::CommandBuffer,
    acquire: vk::Semaphore,
    fence: vk::Fence,
    /// A previous acquire consumed this frame's semaphore, so its fence must
    /// be waited on before the semaphore and recorder are reused.
    fence_pending: bool,
}

impl Default for FrameResources {
    fn default() -> Self {
        Self {
            pool: vk::CommandPool::null(),
            buffer: vk::CommandBuffer::null(),
            acquire: vk::Semaphore::null(),
            fence: vk::Fence::null(),
            fence_pending: false,
        }
    }
}

impl Swapchain {
    /// Creates a swapchain for a native window at the given physical size.
    ///
    /// A zero size creates a suspended swapchain: [`Swapchain::acquire`]
    /// returns `None` until a non-zero [`Swapchain::resize`] arrives.
    ///
    /// # Errors
    ///
    /// Returns an error when the surface cannot be created, the graphics
    /// queue cannot present to it, or the swapchain cannot be configured.
    pub fn new(
        context: &Context,
        display: &impl HasDisplayHandle,
        window: &impl HasWindowHandle,
        width: u32,
        height: u32,
    ) -> Result<Self> {
        Self::new_with_transparency(context, display, window, width, height, false)
    }

    /// Creates a swapchain for a native window, requesting a translucent
    /// composite alpha mode (`PRE_MULTIPLIED` / `POST_MULTIPLIED` / `INHERIT`,
    /// falling back to `OPAQUE`) when `transparent` is `true`.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::new`].
    pub fn new_with_transparency(
        context: &Context,
        display: &impl HasDisplayHandle,
        window: &impl HasWindowHandle,
        width: u32,
        height: u32,
        transparent: bool,
    ) -> Result<Self> {
        let (surface_loader, surface) = create_surface(context, display, window)?;
        let present_wait_loader = context
            .present_wait_supported()
            .then(|| ash::khr::present_wait::Device::new(context.instance(), context.device()));
        let mut swapchain = Self {
            context: context.clone(),
            surface_loader,
            surface,
            loader: ash::khr::swapchain::Device::new(context.instance(), context.device()),
            present_wait_loader,
            next_present_id: 1,
            last_present_id: 0,
            handle: vk::SwapchainKHR::null(),
            format: vk::Format::UNDEFINED,
            color_space: vk::ColorSpaceKHR::SRGB_NONLINEAR,
            extent: vk::Extent2D::default(),
            images: Vec::new(),
            views: Vec::new(),
            framebuffers: Vec::new(),
            present_semaphores: Vec::new(),
            render_pass: vk::RenderPass::null(),
            load_render_pass: vk::RenderPass::null(),
            frames: [FrameResources::default(); FRAMES_IN_FLIGHT],
            current: 0,
            desired: vk::Extent2D { width, height },
            desired_present_mode: PresentMode::Fifo,
            present_mode: PresentMode::Fifo,
            desired_color_space: SwapchainColorSpace::Srgb,
            transparent,
            composite_alpha: vk::CompositeAlphaFlagsKHR::OPAQUE,
            suspended: true,
            dirty: false,
            suboptimal: false,
        };
        // From here on, `Drop` cleans up any partially built state on error.
        swapchain.init()?;
        Ok(swapchain)
    }

    /// The composite alpha mode negotiated with the windowing system.
    #[must_use]
    pub const fn composite_alpha(&self) -> vk::CompositeAlphaFlagsKHR {
        self.composite_alpha
    }

    /// Whether this swapchain was created requesting a transparent composite
    /// alpha mode.
    #[must_use]
    pub const fn is_transparent(&self) -> bool {
        self.transparent
    }

    /// Requests a new presentation pacing mode (`Fifo`, `Mailbox`, or
    /// `Immediate`). The swapchain recreates lazily on the next acquire when
    /// the mode changes.
    pub fn set_present_mode(&mut self, mode: PresentMode) {
        if self.desired_present_mode != mode {
            self.desired_present_mode = mode;
            self.dirty = true;
        }
    }

    /// The active presentation pacing mode negotiated with the surface.
    #[must_use]
    pub const fn present_mode(&self) -> PresentMode {
        self.present_mode
    }

    /// Requests a swapchain color space (`Srgb`, `Hdr10Pq`, or `ScRgbLinear`).
    /// The swapchain recreates lazily on the next acquire when the preference
    /// changes, falling back to sRGB if the surface does not advertise the
    /// requested HDR format/color-space pair.
    pub fn set_color_space(&mut self, color_space: SwapchainColorSpace) {
        if self.desired_color_space != color_space {
            self.desired_color_space = color_space;
            self.dirty = true;
        }
    }

    /// The active Vulkan color space negotiated with the surface.
    #[must_use]
    pub const fn color_space(&self) -> vk::ColorSpaceKHR {
        self.color_space
    }

    /// High-level classification of the active swapchain color space.
    #[must_use]
    pub fn swapchain_color_space(&self) -> SwapchainColorSpace {
        match self.color_space {
            vk::ColorSpaceKHR::HDR10_ST2084_EXT => SwapchainColorSpace::Hdr10Pq,
            vk::ColorSpaceKHR::EXTENDED_SRGB_LINEAR_EXT => SwapchainColorSpace::ScRgbLinear,
            _ => SwapchainColorSpace::Srgb,
        }
    }

    /// Whether `VK_KHR_present_wait` and `VK_KHR_present_id` are active on
    /// this swapchain.
    #[must_use]
    pub fn present_wait_supported(&self) -> bool {
        self.present_wait_loader.is_some()
    }

    /// Monotonic `VkPresentIdKHR` assigned to the most recently presented
    /// frame (`0` before the first present or when `VK_KHR_present_wait` is
    /// unavailable).
    #[must_use]
    pub const fn last_present_id(&self) -> u64 {
        self.last_present_id
    }

    /// Blocks until the display engine begins scanning out `present_id` (or up
    /// to `timeout_ns` nanoseconds), returning `Ok(true)` when satisfied or
    /// `Ok(false)` on timeout.
    ///
    /// Compositors use this alongside GPU timestamp metrics to schedule the
    /// next frame just before vblank, reducing input latency by up to one full
    /// frame without tearing.
    ///
    /// # Errors
    ///
    /// Returns [`Error::UnsupportedExtension`] if `VK_KHR_present_wait` is
    /// unavailable, or a Vulkan error (e.g. `VK_ERROR_OUT_OF_DATE_KHR`).
    pub fn wait_for_present(&self, present_id: u64, timeout_ns: u64) -> Result<bool> {
        let Some(loader) = &self.present_wait_loader else {
            return Err(Error::UnsupportedExtension("VK_KHR_present_wait"));
        };
        if present_id == 0 || self.handle.is_null() {
            return Ok(true);
        }
        // SAFETY: `self.handle` is a live swapchain belonging to this device
        // and `VK_KHR_present_wait` + its feature bit are enabled.
        match unsafe { loader.wait_for_present(self.handle, present_id, timeout_ns) } {
            Ok(()) => Ok(true),
            Err(vk::Result::TIMEOUT) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// Convenience wrapper around [`Self::wait_for_present`] waiting on
    /// [`Self::last_present_id`].
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::wait_for_present`].
    pub fn wait_for_last_present(&self, timeout_ns: u64) -> Result<bool> {
        self.wait_for_present(self.last_present_id, timeout_ns)
    }

    /// Records a new desired physical size.
    ///
    /// The swapchain is rebuilt lazily on the next acquire, so a burst of
    /// resize events costs one rebuild. A zero size suspends presentation.
    pub fn resize(&mut self, width: u32, height: u32) {
        self.desired = vk::Extent2D { width, height };
        self.suspended = width == 0 || height == 0;
        self.dirty = true;
    }

    /// The current physical width of the swapchain images.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.extent.width
    }

    /// The current physical height of the swapchain images.
    #[must_use]
    pub fn height(&self) -> u32 {
        self.extent.height
    }

    /// The format of the swapchain images, for executors that copy into them.
    #[must_use]
    pub fn format(&self) -> vk::Format {
        self.format
    }

    /// Begins the next frame, or returns `None` while the surface is
    /// zero-sized.
    ///
    /// The returned frame's command buffer is already begun; record into it
    /// through the safe helpers or [`Frame::commands`], then call
    /// [`Frame::present`]. Dropping a frame without presenting submits its
    /// recorded work without showing it, keeping synchronization consistent.
    ///
    /// # Errors
    ///
    /// Returns an error when the previous frame's fence, the image acquire,
    /// or a required swapchain rebuild fails.
    pub fn acquire(&mut self) -> Result<Option<Frame<'_>>> {
        if self.suspended {
            return Ok(None);
        }
        if self.dirty {
            self.recreate()?;
            if self.suspended {
                return Ok(None);
            }
        }

        let index = self.current;
        let frame = self.frames[index];
        // SAFETY: the fence and pool belong to this frame; waiting drains the
        // previous submit before its semaphore and recorder are reused.
        unsafe {
            let device = self.context.device();
            if frame.fence_pending {
                device.wait_for_fences(&[frame.fence], true, u64::MAX)?;
            }
            device.reset_fences(&[frame.fence])?;
            device.reset_command_pool(frame.pool, vk::CommandPoolResetFlags::empty())?;
        }
        self.frames[index].fence_pending = false;

        let (image_index, suboptimal) = loop {
            // SAFETY: the acquire semaphore belongs to this frame and is not
            // in use; the swapchain handle is current.
            let acquired = unsafe {
                self.loader.acquire_next_image(
                    self.handle,
                    u64::MAX,
                    frame.acquire,
                    vk::Fence::null(),
                )
            };
            match acquired {
                Ok(acquired) => break acquired,
                Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                    self.recreate()?;
                    if self.suspended {
                        return Ok(None);
                    }
                }
                Err(error) => return Err(error.into()),
            }
        };

        // SAFETY: the pool was just reset, so the buffer is reusable.
        unsafe {
            self.context.device().begin_command_buffer(
                frame.buffer,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
        }
        self.frames[index].fence_pending = true;
        self.suboptimal = suboptimal;
        self.current = (self.current + 1) % FRAMES_IN_FLIGHT;
        Ok(Some(Frame {
            swapchain: self,
            image_index,
            slot: index,
            in_pass: false,
            presented: false,
        }))
    }

    /// Verifies present support and builds the render pass, frame resources,
    /// and (unless suspended) the initial swapchain.
    fn init(&mut self) -> Result<()> {
        let physical = self.context.physical_device();
        // SAFETY: the surface and physical device belong to this context.
        let supported = unsafe {
            self.surface_loader.get_physical_device_surface_support(
                physical,
                self.context.queue_family(),
                self.surface,
            )
        }?;
        if !supported {
            return Err(Error::PresentUnsupported);
        }

        let (format, color_space) = choose_format(
            &self.surface_loader,
            self.context.physical_device(),
            self.surface,
            self.desired_color_space,
        )?;
        self.format = format;
        self.color_space = color_space;
        self.render_pass = create_render_pass(self.context.device(), format, false)?;
        self.load_render_pass = create_render_pass(self.context.device(), format, true)?;

        let device = self.context.device();
        for frame in &mut self.frames {
            let pool_info = vk::CommandPoolCreateInfo::default()
                .queue_family_index(self.context.queue_family())
                .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
            // SAFETY: the queue family index was advertised by the device.
            frame.pool = unsafe { device.create_command_pool(&pool_info, None) }?;
            let allocate = vk::CommandBufferAllocateInfo::default()
                .command_pool(frame.pool)
                .level(vk::CommandBufferLevel::PRIMARY)
                .command_buffer_count(1);
            // SAFETY: the pool belongs to this device and frame.
            frame.buffer = unsafe { device.allocate_command_buffers(&allocate) }?[0];
            // SAFETY: default semaphore and signaled-fence create infos are valid.
            frame.acquire =
                unsafe { device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None) }?;
            frame.fence = unsafe {
                device.create_fence(
                    &vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED),
                    None,
                )
            }?;
        }

        if self.desired.width != 0 && self.desired.height != 0 {
            self.recreate()?;
        }
        Ok(())
    }

    /// Rebuilds the swapchain for the desired size, reusing the old one as
    /// `old_swapchain` so the driver can transition cleanly.
    #[allow(clippy::too_many_lines)]
    fn recreate(&mut self) -> Result<()> {
        let device = self.context.device();
        // SAFETY: drains in-flight work before per-image resources are freed.
        unsafe { device.device_wait_idle() }?;

        let physical = self.context.physical_device();
        // SAFETY: the surface belongs to this context.
        let capabilities = unsafe {
            self.surface_loader
                .get_physical_device_surface_capabilities(physical, self.surface)
        }?;
        let extent = choose_extent(&capabilities, self.desired);
        if extent.width == 0 || extent.height == 0 {
            self.suspended = true;
            return Ok(());
        }

        let (format, color_space) = choose_format(
            &self.surface_loader,
            self.context.physical_device(),
            self.surface,
            self.desired_color_space,
        )?;
        if format != self.format {
            let render_pass = create_render_pass(device, format, false)?;
            let load_render_pass = match create_render_pass(device, format, true) {
                Ok(pass) => pass,
                Err(error) => {
                    // SAFETY: the newly created pass is idle.
                    unsafe { device.destroy_render_pass(render_pass, None) };
                    return Err(error);
                }
            };
            // SAFETY: the old passes are idle after the wait above.
            unsafe {
                device.destroy_render_pass(self.render_pass, None);
                device.destroy_render_pass(self.load_render_pass, None);
            }
            self.render_pass = render_pass;
            self.load_render_pass = load_render_pass;
            self.format = format;
        }
        self.color_space = color_space;

        let mut image_count = capabilities.min_image_count + 1;
        if capabilities.max_image_count > 0 {
            image_count = image_count.min(capabilities.max_image_count);
        }
        let pre_transform = if capabilities
            .supported_transforms
            .contains(vk::SurfaceTransformFlagsKHR::IDENTITY)
        {
            vk::SurfaceTransformFlagsKHR::IDENTITY
        } else {
            capabilities.current_transform
        };
        let composite_alpha =
            select_composite_alpha(capabilities.supported_composite_alpha, self.transparent);
        self.composite_alpha = composite_alpha;
        // SAFETY: the physical device and surface belong to this context.
        let supported_modes = unsafe {
            self.surface_loader
                .get_physical_device_surface_present_modes(physical, self.surface)
        }?;
        let present_mode = select_present_mode(&supported_modes, self.desired_present_mode);
        self.present_mode = present_mode;
        let create_info = vk::SwapchainCreateInfoKHR::default()
            .surface(self.surface)
            .min_image_count(image_count)
            .image_format(self.format)
            .image_color_space(self.color_space)
            .image_extent(extent)
            .image_array_layers(1)
            // TRANSFER_DST lets executors copy a retained offscreen frame
            // straight into the swapchain image instead of drawing a blit.
            .image_usage(vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_DST)
            .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
            .pre_transform(pre_transform)
            .composite_alpha(composite_alpha)
            .present_mode(present_mode.to_vk())
            .clipped(true)
            .old_swapchain(self.handle);
        // SAFETY: the surface, format, and capabilities were queried above.
        let old = self.handle;
        let handle = unsafe { self.loader.create_swapchain(&create_info, None) }?;
        // Assign before anything else can fail so `Drop` owns the new
        // swapchain even if image enumeration or view creation fails.
        self.handle = handle;
        // SAFETY: the new swapchain belongs to this device.
        let images = unsafe { self.loader.get_swapchain_images(handle) }?;

        // SAFETY: the device is idle, so the old per-image resources and the
        // old swapchain (already handed to the new one) are safe to destroy.
        unsafe {
            for &framebuffer in &self.framebuffers {
                device.destroy_framebuffer(framebuffer, None);
            }
            for &view in &self.views {
                device.destroy_image_view(view, None);
            }
            for &semaphore in &self.present_semaphores {
                device.destroy_semaphore(semaphore, None);
            }
            if !old.is_null() {
                self.loader.destroy_swapchain(old, None);
            }
        }
        self.framebuffers.clear();
        self.images.clear();
        self.views.clear();
        self.present_semaphores.clear();
        self.extent = extent;
        self.images.clone_from(&images);

        for &image in &images {
            let view_info = vk::ImageViewCreateInfo::default()
                .image(image)
                .view_type(vk::ImageViewType::TYPE_2D)
                .format(self.format)
                .subresource_range(
                    vk::ImageSubresourceRange::default()
                        .aspect_mask(vk::ImageAspectFlags::COLOR)
                        .base_mip_level(0)
                        .level_count(1)
                        .base_array_layer(0)
                        .layer_count(1),
                );
            // SAFETY: the image came from this swapchain.
            let view = unsafe { device.create_image_view(&view_info, None) }?;
            self.views.push(view);
            let framebuffer_attachments = [view];
            let framebuffer_info = vk::FramebufferCreateInfo::default()
                .render_pass(self.render_pass)
                .attachments(&framebuffer_attachments)
                .width(extent.width)
                .height(extent.height)
                .layers(1);
            // SAFETY: the view and render pass belong to this device.
            let framebuffer = unsafe { device.create_framebuffer(&framebuffer_info, None) }?;
            self.framebuffers.push(framebuffer);
            // SAFETY: a default binary semaphore is valid.
            let semaphore =
                unsafe { device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None) }?;
            self.present_semaphores.push(semaphore);
        }

        self.suspended = false;
        self.dirty = false;
        self.suboptimal = false;
        self.last_present_id = 0;
        Ok(())
    }
}

impl Drop for Swapchain {
    fn drop(&mut self) {
        let device = self.context.device();
        // SAFETY: every handle below was created from this device (or is
        // null); waiting first drains any work still in flight.
        unsafe {
            let _ = device.device_wait_idle();
            for &framebuffer in &self.framebuffers {
                device.destroy_framebuffer(framebuffer, None);
            }
            for &view in &self.views {
                device.destroy_image_view(view, None);
            }
            for &semaphore in &self.present_semaphores {
                device.destroy_semaphore(semaphore, None);
            }
            if !self.render_pass.is_null() {
                device.destroy_render_pass(self.render_pass, None);
            }
            if !self.load_render_pass.is_null() {
                device.destroy_render_pass(self.load_render_pass, None);
            }
            if !self.handle.is_null() {
                self.loader.destroy_swapchain(self.handle, None);
            }
            for frame in &self.frames {
                if !frame.fence.is_null() {
                    device.destroy_fence(frame.fence, None);
                }
                if !frame.acquire.is_null() {
                    device.destroy_semaphore(frame.acquire, None);
                }
                if !frame.pool.is_null() {
                    device.destroy_command_pool(frame.pool, None);
                }
            }
            self.surface_loader.destroy_surface(self.surface, None);
        }
    }
}

/// One acquired frame, recorded and presented through the swapchain.
///
/// The command buffer is already begun. Use [`Frame::begin_render_pass`] and
/// [`Frame::end_render_pass`] for the safe path, or [`Frame::commands`] to
/// record raw Vulkan commands; [`Frame::present`] ends the buffer, submits,
/// and presents.
pub struct Frame<'a> {
    swapchain: &'a mut Swapchain,
    image_index: u32,
    slot: usize,
    in_pass: bool,
    presented: bool,
}

impl Frame<'_> {
    /// The physical width of the frame's image.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.swapchain.extent.width
    }

    /// The physical height of the frame's image.
    #[must_use]
    pub fn height(&self) -> u32 {
        self.swapchain.extent.height
    }

    /// Raw escape hatch: the format of the frame's image.
    #[must_use]
    pub fn format(&self) -> vk::Format {
        self.swapchain.format
    }

    /// Raw escape hatch: the frame's swapchain image, for copies and blits.
    #[must_use]
    pub fn image(&self) -> vk::Image {
        self.swapchain.images[self.image_index as usize]
    }

    /// Raw escape hatch: the image view of the frame's swapchain image.
    #[must_use]
    pub fn image_view(&self) -> vk::ImageView {
        self.swapchain.views[self.image_index as usize]
    }

    /// Raw escape hatch: the framebuffer wrapping this frame's swapchain image,
    /// compatible with [`Self::clear_render_pass`] and
    /// [`Self::load_render_pass`].
    #[must_use]
    pub fn framebuffer(&self) -> vk::Framebuffer {
        self.swapchain.framebuffers[self.image_index as usize]
    }

    /// Raw escape hatch: a single-attachment clear render pass transitioning
    /// the swapchain image from `UNDEFINED` to `PRESENT_SRC_KHR`.
    #[must_use]
    pub fn clear_render_pass(&self) -> vk::RenderPass {
        self.swapchain.render_pass
    }

    /// Raw escape hatch: a single-attachment load render pass preserving the
    /// swapchain image's contents (`PRESENT_SRC_KHR` → `PRESENT_SRC_KHR`),
    /// useful when resuming direct rendering after an offscreen layer pass.
    #[must_use]
    pub fn load_render_pass(&self) -> vk::RenderPass {
        self.swapchain.load_render_pass
    }

    /// The frame-in-flight slot index (`0..FRAMES_IN_FLIGHT`) owning this
    /// frame's synchronization objects and command buffer.
    ///
    /// Executors with per-slot dynamic buffers can index their ring by this
    /// value to stay in lockstep with the swapchain's fence waits.
    #[must_use]
    pub fn slot(&self) -> usize {
        self.slot
    }

    /// Raw escape hatch: the frame's command buffer, already begun.
    ///
    /// Record freely, but leave ending the buffer to [`Frame::present`].
    #[must_use]
    pub fn commands(&self) -> vk::CommandBuffer {
        self.swapchain.frames[self.slot].buffer
    }

    /// Begins a render pass that clears the whole image to `clear_color`.
    ///
    /// An already-open pass is ended first.
    pub fn begin_render_pass(&mut self, clear_color: [f32; 4]) {
        if self.in_pass {
            self.end_render_pass();
        }
        let swapchain = &*self.swapchain;
        let clear = vk::ClearValue {
            color: vk::ClearColorValue {
                float32: clear_color,
            },
        };
        let begin = vk::RenderPassBeginInfo::default()
            .render_pass(swapchain.render_pass)
            .framebuffer(swapchain.framebuffers[self.image_index as usize])
            .render_area(vk::Rect2D {
                offset: vk::Offset2D::default(),
                extent: swapchain.extent,
            })
            .clear_values(core::slice::from_ref(&clear));
        // SAFETY: the buffer is recording and the framebuffer matches the
        // render pass and image extent.
        unsafe {
            swapchain.context.device().cmd_begin_render_pass(
                swapchain.frames[self.slot].buffer,
                &begin,
                vk::SubpassContents::INLINE,
            );
        }
        self.in_pass = true;
    }

    /// Ends the open render pass, if any.
    pub fn end_render_pass(&mut self) {
        if !self.in_pass {
            return;
        }
        let swapchain = &*self.swapchain;
        // SAFETY: a pass is open on this recording buffer.
        unsafe {
            swapchain
                .context
                .device()
                .cmd_end_render_pass(swapchain.frames[self.slot].buffer);
        }
        self.in_pass = false;
    }

    /// Clears the whole image to `color` without drawing anything.
    pub fn clear(&mut self, color: [f32; 4]) {
        self.begin_render_pass(color);
        self.end_render_pass();
    }

    /// Ends recording, submits the frame, and presents it.
    ///
    /// # Errors
    ///
    /// Returns an error when ending the command buffer or submitting fails.
    /// A surface that became out of date is reported as
    /// [`PresentStatus::OutOfDate`] instead of an error.
    pub fn present(mut self) -> Result<PresentStatus> {
        if self.in_pass {
            self.end_render_pass();
        }
        let image_index = self.image_index;
        let slot = self.slot;
        let swapchain = &mut *self.swapchain;
        let frame = swapchain.frames[slot];
        let device = swapchain.context.device();
        // SAFETY: the buffer is recording and no pass is open.
        unsafe { device.end_command_buffer(frame.buffer) }?;

        let present_semaphore = swapchain.present_semaphores[image_index as usize];
        // TRANSFER covers executors that copy into the image instead of
        // rendering a pass; COLOR_ATTACHMENT_OUTPUT covers the safe path.
        let wait_stage =
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT | vk::PipelineStageFlags::TRANSFER;
        let wait_semaphores = [frame.acquire];
        let wait_stages = [wait_stage];
        let command_buffers = [frame.buffer];
        let signal_semaphores = [present_semaphore];
        let submit = vk::SubmitInfo::default()
            .wait_semaphores(&wait_semaphores)
            .wait_dst_stage_mask(&wait_stages)
            .command_buffers(&command_buffers)
            .signal_semaphores(&signal_semaphores);
        // SAFETY: the acquire semaphore was signaled by this frame's acquire;
        // the fence was reset before it.
        unsafe { device.queue_submit(swapchain.context.queue(), &[submit], frame.fence) }?;

        let present_wait = [present_semaphore];
        let present_swapchains = [swapchain.handle];
        let present_indices = [image_index];
        let present_id = swapchain.present_wait_loader.is_some().then(|| {
            let id = swapchain.next_present_id;
            swapchain.next_present_id = swapchain.next_present_id.wrapping_add(1).max(1);
            id
        });
        let present_ids = [present_id.unwrap_or(0)];
        let mut present_id_info =
            present_id.map(|_| vk::PresentIdKHR::default().present_ids(&present_ids));
        let mut present = vk::PresentInfoKHR::default()
            .wait_semaphores(&present_wait)
            .swapchains(&present_swapchains)
            .image_indices(&present_indices);
        if let Some(ref mut id_info) = present_id_info {
            present = present.push_next(id_info);
        }
        // SAFETY: the present semaphore was signaled by the submit above.
        let presented = unsafe {
            swapchain
                .loader
                .queue_present(swapchain.context.queue(), &present)
        };
        let status = match presented {
            Ok(suboptimal_present) => {
                if let Some(id) = present_id {
                    swapchain.last_present_id = id;
                }
                if suboptimal_present || swapchain.suboptimal {
                    swapchain.dirty = true;
                    PresentStatus::Suboptimal
                } else {
                    PresentStatus::Presented
                }
            }
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                swapchain.dirty = true;
                PresentStatus::OutOfDate
            }
            Err(error) => return Err(error.into()),
        };
        self.presented = true;
        Ok(status)
    }
}

impl Drop for Frame<'_> {
    fn drop(&mut self) {
        if self.presented {
            return;
        }
        // A frame dropped without presenting still consumed its acquire
        // semaphore. Submit the recorded work without presenting so the
        // semaphore and fence stay consistent for the next acquire.
        if self.in_pass {
            self.end_render_pass();
        }
        let swapchain = &mut *self.swapchain;
        let frame = swapchain.frames[self.slot];
        let device = swapchain.context.device();
        let present_semaphore = swapchain.present_semaphores[self.image_index as usize];
        let wait_stage =
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT | vk::PipelineStageFlags::TRANSFER;
        let wait_semaphores = [frame.acquire];
        let wait_stages = [wait_stage];
        let command_buffers = [frame.buffer];
        let signal_semaphores = [present_semaphore];
        let submit = vk::SubmitInfo::default()
            .wait_semaphores(&wait_semaphores)
            .wait_dst_stage_mask(&wait_stages)
            .command_buffers(&command_buffers)
            .signal_semaphores(&signal_semaphores);
        // SAFETY: same submit contract as `present`; failures are ignored
        // because a drop cannot report them.
        unsafe {
            if device.end_command_buffer(frame.buffer).is_ok() {
                let _ = device.queue_submit(swapchain.context.queue(), &[submit], frame.fence);
            }
        }
    }
}

/// Picks the best surface `(format, color_space)` matching `desired`, falling
/// back to 8-bit sRGB and finally the first advertised format.
fn choose_format(
    loader: &ash::khr::surface::Instance,
    physical: vk::PhysicalDevice,
    surface: vk::SurfaceKHR,
    desired: SwapchainColorSpace,
) -> Result<(vk::Format, vk::ColorSpaceKHR)> {
    // SAFETY: the surface belongs to the physical device's instance.
    let formats = unsafe { loader.get_physical_device_surface_formats(physical, surface) }?;
    select_surface_format(&formats, desired).ok_or(Error::NoSurfaceFormat)
}

fn select_surface_format(
    formats: &[vk::SurfaceFormatKHR],
    desired: SwapchainColorSpace,
) -> Option<(vk::Format, vk::ColorSpaceKHR)> {
    let hdr_match = match desired {
        SwapchainColorSpace::ScRgbLinear => formats.iter().find(|f| {
            f.format == vk::Format::R16G16B16A16_SFLOAT
                && f.color_space == vk::ColorSpaceKHR::EXTENDED_SRGB_LINEAR_EXT
        }),
        SwapchainColorSpace::Hdr10Pq => formats.iter().find(|f| {
            matches!(
                f.format,
                vk::Format::A2B10G10R10_UNORM_PACK32 | vk::Format::A2R10G10B10_UNORM_PACK32
            ) && f.color_space == vk::ColorSpaceKHR::HDR10_ST2084_EXT
        }),
        SwapchainColorSpace::Srgb => None,
    };
    let chosen = hdr_match
        .or_else(|| {
            formats.iter().find(|f| {
                matches!(
                    f.format,
                    vk::Format::B8G8R8A8_SRGB | vk::Format::R8G8B8A8_SRGB
                ) && f.color_space == vk::ColorSpaceKHR::SRGB_NONLINEAR
            })
        })
        .or_else(|| formats.first())?;
    Some((chosen.format, chosen.color_space))
}

/// Creates the platform surface for a native window.
fn create_surface(
    context: &Context,
    display: &impl HasDisplayHandle,
    window: &impl HasWindowHandle,
) -> Result<(ash::khr::surface::Instance, vk::SurfaceKHR)> {
    if !context.surface_supported() {
        return Err(Error::Vulkan(vk::Result::ERROR_EXTENSION_NOT_PRESENT));
    }
    let entry = context.entry();
    let instance = context.instance();
    let display_handle = display.display_handle()?.as_raw();
    let window_handle = window.window_handle()?.as_raw();
    // SAFETY: each create info is built from live native handles of the
    // matching window system; the instance enabled the surface extensions.
    let surface = match (display_handle, window_handle) {
        (RawDisplayHandle::Windows(_), RawWindowHandle::Win32(handle)) => {
            let hinstance = handle.hinstance.ok_or(Error::UnsupportedWindow(
                "Win32 handle is missing HINSTANCE",
            ))?;
            let info = vk::Win32SurfaceCreateInfoKHR::default()
                .hinstance(hinstance.get())
                .hwnd(handle.hwnd.get());
            let loader = ash::khr::win32_surface::Instance::new(entry, instance);
            unsafe { loader.create_win32_surface(&info, None) }?
        }
        (RawDisplayHandle::Xcb(display), RawWindowHandle::Xcb(handle)) => {
            let connection = display.connection.ok_or(Error::UnsupportedWindow(
                "Xcb display is missing a connection",
            ))?;
            let info = vk::XcbSurfaceCreateInfoKHR::default()
                .connection(connection.as_ptr())
                .window(handle.window.get());
            let loader = ash::khr::xcb_surface::Instance::new(entry, instance);
            unsafe { loader.create_xcb_surface(&info, None) }?
        }
        (RawDisplayHandle::Xlib(display), RawWindowHandle::Xlib(handle)) => {
            let connection = display.display.ok_or(Error::UnsupportedWindow(
                "Xlib display is missing a connection",
            ))?;
            let info = vk::XlibSurfaceCreateInfoKHR::default()
                .dpy(connection.as_ptr())
                .window(handle.window);
            let loader = ash::khr::xlib_surface::Instance::new(entry, instance);
            unsafe { loader.create_xlib_surface(&info, None) }?
        }
        (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(handle)) => {
            let info = vk::WaylandSurfaceCreateInfoKHR::default()
                .display(display.display.as_ptr())
                .surface(handle.surface.as_ptr());
            let loader = ash::khr::wayland_surface::Instance::new(entry, instance);
            unsafe { loader.create_wayland_surface(&info, None) }?
        }
        _ => {
            return Err(Error::UnsupportedWindow(
                "this window system is not supported yet",
            ));
        }
    };
    Ok((ash::khr::surface::Instance::new(entry, instance), surface))
}

/// One color-attachment render pass ending in `PRESENT_SRC_KHR`. `load == false`
/// clears from `UNDEFINED` (covered by the acquire semaphore wait); `load == true`
/// resumes from `PRESENT_SRC_KHR` with pixels intact.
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
            vk::ImageLayout::PRESENT_SRC_KHR
        } else {
            vk::ImageLayout::UNDEFINED
        })
        .final_layout(vk::ImageLayout::PRESENT_SRC_KHR);
    let color_reference = vk::AttachmentReference::default()
        .attachment(0)
        .layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);
    let subpass = vk::SubpassDescription::default()
        .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
        .color_attachments(core::slice::from_ref(&color_reference));
    let dependency = vk::SubpassDependency::default()
        .src_subpass(vk::SUBPASS_EXTERNAL)
        .dst_subpass(0)
        .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
        .src_access_mask(if load {
            vk::AccessFlags::COLOR_ATTACHMENT_WRITE
        } else {
            vk::AccessFlags::empty()
        })
        .dst_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
        .dst_access_mask(if load {
            vk::AccessFlags::COLOR_ATTACHMENT_READ | vk::AccessFlags::COLOR_ATTACHMENT_WRITE
        } else {
            vk::AccessFlags::COLOR_ATTACHMENT_WRITE
        });
    let attachments = [attachment];
    let subpasses = [subpass];
    let dependencies = [dependency];
    let create_info = vk::RenderPassCreateInfo::default()
        .attachments(&attachments)
        .subpasses(&subpasses)
        .dependencies(&dependencies);
    // SAFETY: the attachment, subpass, and dependency slices are valid for
    // the duration of the call.
    unsafe { device.create_render_pass(&create_info, None) }.map_err(Into::into)
}

/// Uses the surface's fixed extent when it has one (Win32, X11), otherwise
/// clamps the desired size to the surface's limits (Wayland).
fn choose_extent(capabilities: &vk::SurfaceCapabilitiesKHR, desired: vk::Extent2D) -> vk::Extent2D {
    if capabilities.current_extent.width != u32::MAX {
        return capabilities.current_extent;
    }
    vk::Extent2D {
        width: desired.width.clamp(
            capabilities.min_image_extent.width,
            capabilities.max_image_extent.width,
        ),
        height: desired.height.clamp(
            capabilities.min_image_extent.height,
            capabilities.max_image_extent.height,
        ),
    }
}

/// Selects the swapchain composite alpha mode from `supported`.
///
/// When `transparent` is `true`, prefers `PRE_MULTIPLIED` (matching Drawen's
/// premultiplied linear offscreen targets), then `POST_MULTIPLIED`, `INHERIT`,
/// and finally `OPAQUE` as a safe fallback. When `transparent` is `false`,
/// prefers `OPAQUE`.
fn select_composite_alpha(
    supported: vk::CompositeAlphaFlagsKHR,
    transparent: bool,
) -> vk::CompositeAlphaFlagsKHR {
    let preferred = if transparent {
        [
            vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
            vk::CompositeAlphaFlagsKHR::POST_MULTIPLIED,
            vk::CompositeAlphaFlagsKHR::INHERIT,
            vk::CompositeAlphaFlagsKHR::OPAQUE,
        ]
    } else {
        [
            vk::CompositeAlphaFlagsKHR::OPAQUE,
            vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
            vk::CompositeAlphaFlagsKHR::POST_MULTIPLIED,
            vk::CompositeAlphaFlagsKHR::INHERIT,
        ]
    };
    preferred
        .into_iter()
        .find(|mode| supported.contains(*mode))
        .unwrap_or(vk::CompositeAlphaFlagsKHR::OPAQUE)
}

/// Selects the best supported [`PresentMode`] for `desired`, falling back to
/// `Fifo` (guaranteed by Vulkan on every surface).
fn select_present_mode(supported: &[vk::PresentModeKHR], desired: PresentMode) -> PresentMode {
    let preference: &[PresentMode] = match desired {
        PresentMode::Fifo => &[PresentMode::Fifo],
        PresentMode::Mailbox => &[PresentMode::Mailbox, PresentMode::Fifo],
        PresentMode::Immediate => &[
            PresentMode::Immediate,
            PresentMode::Mailbox,
            PresentMode::Fifo,
        ],
    };
    preference
        .iter()
        .copied()
        .find(|mode| supported.contains(&mode.to_vk()))
        .unwrap_or(PresentMode::Fifo)
}

#[cfg(test)]
mod tests {
    use ash::vk;

    use super::{
        PresentMode, SwapchainColorSpace, select_composite_alpha, select_present_mode,
        select_surface_format,
    };

    #[test]
    fn select_surface_format_prefers_hdr_when_requested_and_falls_back_to_srgb() {
        let formats = [
            vk::SurfaceFormatKHR {
                format: vk::Format::B8G8R8A8_SRGB,
                color_space: vk::ColorSpaceKHR::SRGB_NONLINEAR,
            },
            vk::SurfaceFormatKHR {
                format: vk::Format::A2B10G10R10_UNORM_PACK32,
                color_space: vk::ColorSpaceKHR::HDR10_ST2084_EXT,
            },
            vk::SurfaceFormatKHR {
                format: vk::Format::R16G16B16A16_SFLOAT,
                color_space: vk::ColorSpaceKHR::EXTENDED_SRGB_LINEAR_EXT,
            },
        ];
        assert_eq!(
            select_surface_format(&formats, SwapchainColorSpace::Srgb),
            Some((vk::Format::B8G8R8A8_SRGB, vk::ColorSpaceKHR::SRGB_NONLINEAR))
        );
        assert_eq!(
            select_surface_format(&formats, SwapchainColorSpace::Hdr10Pq),
            Some((
                vk::Format::A2B10G10R10_UNORM_PACK32,
                vk::ColorSpaceKHR::HDR10_ST2084_EXT
            ))
        );
        assert_eq!(
            select_surface_format(&formats, SwapchainColorSpace::ScRgbLinear),
            Some((
                vk::Format::R16G16B16A16_SFLOAT,
                vk::ColorSpaceKHR::EXTENDED_SRGB_LINEAR_EXT
            ))
        );

        let sdr_only = [vk::SurfaceFormatKHR {
            format: vk::Format::R8G8B8A8_SRGB,
            color_space: vk::ColorSpaceKHR::SRGB_NONLINEAR,
        }];
        assert_eq!(
            select_surface_format(&sdr_only, SwapchainColorSpace::Hdr10Pq),
            Some((vk::Format::R8G8B8A8_SRGB, vk::ColorSpaceKHR::SRGB_NONLINEAR))
        );
        assert_eq!(
            select_surface_format(&sdr_only, SwapchainColorSpace::ScRgbLinear),
            Some((vk::Format::R8G8B8A8_SRGB, vk::ColorSpaceKHR::SRGB_NONLINEAR))
        );
    }

    #[test]
    fn select_present_mode_honors_preference_with_safe_fallback() {
        let all = [
            vk::PresentModeKHR::FIFO,
            vk::PresentModeKHR::MAILBOX,
            vk::PresentModeKHR::IMMEDIATE,
        ];
        assert_eq!(
            select_present_mode(&all, PresentMode::Fifo),
            PresentMode::Fifo
        );
        assert_eq!(
            select_present_mode(&all, PresentMode::Mailbox),
            PresentMode::Mailbox
        );
        assert_eq!(
            select_present_mode(&all, PresentMode::Immediate),
            PresentMode::Immediate
        );

        let no_immediate = [vk::PresentModeKHR::FIFO, vk::PresentModeKHR::MAILBOX];
        assert_eq!(
            select_present_mode(&no_immediate, PresentMode::Immediate),
            PresentMode::Mailbox
        );

        let fifo_only = [vk::PresentModeKHR::FIFO];
        assert_eq!(
            select_present_mode(&fifo_only, PresentMode::Mailbox),
            PresentMode::Fifo
        );
        assert_eq!(
            select_present_mode(&fifo_only, PresentMode::Immediate),
            PresentMode::Fifo
        );
    }

    #[test]
    fn select_composite_alpha_prefers_premultiplied_when_transparent_with_safe_fallback() {
        let all = vk::CompositeAlphaFlagsKHR::OPAQUE
            | vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED
            | vk::CompositeAlphaFlagsKHR::POST_MULTIPLIED;
        assert_eq!(
            select_composite_alpha(all, true),
            vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED
        );
        assert_eq!(
            select_composite_alpha(all, false),
            vk::CompositeAlphaFlagsKHR::OPAQUE
        );

        let post_only =
            vk::CompositeAlphaFlagsKHR::OPAQUE | vk::CompositeAlphaFlagsKHR::POST_MULTIPLIED;
        assert_eq!(
            select_composite_alpha(post_only, true),
            vk::CompositeAlphaFlagsKHR::POST_MULTIPLIED
        );

        let opaque_only = vk::CompositeAlphaFlagsKHR::OPAQUE;
        assert_eq!(
            select_composite_alpha(opaque_only, true),
            vk::CompositeAlphaFlagsKHR::OPAQUE
        );
    }
}
