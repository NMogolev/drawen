//! Swapchain-independent render targets wrapping any 2D `VkImage`.
//!
//! [`RenderTarget`] decouples rendering a display list from `VkSwapchainKHR`,
//! supporting both owned offscreen textures (screenshots, window thumbnails,
//! compositing scratch targets) and externally owned `VkImage` handles (such as
//! DRM/KMS scanout buffers imported from GBM or DMA-BUF).

use ash::vk::{self, Handle};

use crate::context::Context;
use crate::error::{Error, Result};
use crate::texture::{Format, Texture, TextureUsage};

/// A 2D color render target with clear/load render passes and a framebuffer.
///
/// May either own an [`ember::Texture`](Texture) (created via
/// [`RenderTarget::new`] or [`RenderTarget::from_texture`]) or wrap an
/// externally owned raw `VkImage` (via [`RenderTarget::from_raw_image`]).
pub struct RenderTarget {
    context: Context,
    owned_texture: Option<Texture>,
    image: vk::Image,
    view: vk::ImageView,
    owns_view: bool,
    framebuffer: vk::Framebuffer,
    clear_render_pass: vk::RenderPass,
    load_render_pass: vk::RenderPass,
    format: vk::Format,
    width: u32,
    height: u32,
    final_layout: vk::ImageLayout,
}

impl RenderTarget {
    /// Creates an owned offscreen render target of the given size and format.
    ///
    /// [`TextureUsage::RENDER_TARGET`] is always added to `usage`. Pass
    /// `vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL` for targets that will be
    /// sampled (window previews) or read back (screenshots), or
    /// `vk::ImageLayout::GENERAL` for scanout/interop targets.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidSize`] for zero dimensions, or an error when
    /// the backing texture, render passes, or framebuffer cannot be created.
    pub fn new(
        context: &Context,
        width: u32,
        height: u32,
        format: Format,
        usage: TextureUsage,
        final_layout: vk::ImageLayout,
    ) -> Result<Self> {
        let texture = Texture::new(
            context,
            width,
            height,
            format,
            usage | TextureUsage::RENDER_TARGET,
        )?;
        Self::from_texture(texture, final_layout)
    }

    /// Wraps an owned [`Texture`] (including a DMA-BUF imported or exportable
    /// texture) as a [`RenderTarget`].
    ///
    /// The texture must have been created with [`TextureUsage::RENDER_TARGET`].
    ///
    /// # Errors
    ///
    /// Returns an error when the render passes or framebuffer cannot be created.
    pub fn from_texture(texture: Texture, final_layout: vk::ImageLayout) -> Result<Self> {
        let context = texture.context_clone();
        let image = texture.handle();
        let view = texture.view();
        let format = texture.format().to_vk();
        let width = texture.width();
        let height = texture.height();
        let (clear_render_pass, load_render_pass, framebuffer) =
            create_passes_and_framebuffer(&context, view, format, width, height, final_layout)?;
        Ok(Self {
            context,
            owned_texture: Some(texture),
            image,
            view,
            owns_view: false,
            framebuffer,
            clear_render_pass,
            load_render_pass,
            format,
            width,
            height,
            final_layout,
        })
    }

    /// Wraps an externally owned `VkImage` as a [`RenderTarget`].
    ///
    /// Creates an image view, clear/load render passes, and a framebuffer for
    /// `image`, and destroys them on drop without destroying `image`.
    ///
    /// # Safety
    ///
    /// `image` must belong to `context`'s device, be a 2D color image of
    /// `format` and `width × height` with `COLOR_ATTACHMENT` usage, and stay
    /// alive for the entire lifetime of the returned [`RenderTarget`].
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidSize`] for zero dimensions, or an error when
    /// the view, render passes, or framebuffer cannot be created.
    pub unsafe fn from_raw_image(
        context: &Context,
        image: vk::Image,
        format: vk::Format,
        width: u32,
        height: u32,
        final_layout: vk::ImageLayout,
    ) -> Result<Self> {
        if width == 0 || height == 0 {
            return Err(Error::InvalidSize);
        }
        let device = context.device();
        let view_info = vk::ImageViewCreateInfo::default()
            .image(image)
            .view_type(vk::ImageViewType::TYPE_2D)
            .format(format)
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .base_mip_level(0)
                    .level_count(1)
                    .base_array_layer(0)
                    .layer_count(1),
            );
        // SAFETY: caller guarantees `image` is a live 2D color image of `format`.
        let view = unsafe { device.create_image_view(&view_info, None) }?;
        let (clear_render_pass, load_render_pass, framebuffer) =
            match create_passes_and_framebuffer(context, view, format, width, height, final_layout)
            {
                Ok(parts) => parts,
                Err(error) => {
                    // SAFETY: view was just created and is idle.
                    unsafe { device.destroy_image_view(view, None) };
                    return Err(error);
                }
            };
        Ok(Self {
            context: context.clone(),
            owned_texture: None,
            image,
            view,
            owns_view: true,
            framebuffer,
            clear_render_pass,
            load_render_pass,
            format,
            width,
            height,
            final_layout,
        })
    }

    /// The underlying Vulkan image handle.
    #[must_use]
    pub const fn image(&self) -> vk::Image {
        self.image
    }

    /// The 2D color image view attached to the framebuffer.
    #[must_use]
    pub const fn view(&self) -> vk::ImageView {
        self.view
    }

    /// The framebuffer targeting this image.
    #[must_use]
    pub const fn framebuffer(&self) -> vk::Framebuffer {
        self.framebuffer
    }

    /// A render pass that clears the image and finishes in [`Self::final_layout`].
    #[must_use]
    pub const fn clear_render_pass(&self) -> vk::RenderPass {
        self.clear_render_pass
    }

    /// A render pass that preserves existing contents (starting and ending in
    /// [`Self::final_layout`]), for damage-limited repaints.
    #[must_use]
    pub const fn load_render_pass(&self) -> vk::RenderPass {
        self.load_render_pass
    }

    /// The target width in physical pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// The target height in physical pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// The Vulkan pixel format of the target image.
    #[must_use]
    pub const fn format(&self) -> vk::Format {
        self.format
    }

    /// The image layout this target transitions into at the end of every render pass.
    #[must_use]
    pub const fn final_layout(&self) -> vk::ImageLayout {
        self.final_layout
    }

    /// Returns the owned backing [`Texture`], or `None` if this target wraps a
    /// raw external `VkImage`.
    #[must_use]
    pub const fn texture(&self) -> Option<&Texture> {
        self.owned_texture.as_ref()
    }
}

impl Drop for RenderTarget {
    fn drop(&mut self) {
        let device = self.context.device();
        // SAFETY: caller ensures GPU work referencing this target has completed
        // before dropping it; owned_texture drops afterwards.
        unsafe {
            if !self.framebuffer.is_null() {
                device.destroy_framebuffer(self.framebuffer, None);
            }
            if !self.clear_render_pass.is_null() {
                device.destroy_render_pass(self.clear_render_pass, None);
            }
            if !self.load_render_pass.is_null() {
                device.destroy_render_pass(self.load_render_pass, None);
            }
            if self.owns_view && !self.view.is_null() {
                device.destroy_image_view(self.view, None);
            }
        }
    }
}

fn create_passes_and_framebuffer(
    context: &Context,
    view: vk::ImageView,
    format: vk::Format,
    width: u32,
    height: u32,
    final_layout: vk::ImageLayout,
) -> Result<(vk::RenderPass, vk::RenderPass, vk::Framebuffer)> {
    let device = context.device();
    let clear_pass = create_target_render_pass(device, format, final_layout, false)?;
    let load_pass = match create_target_render_pass(device, format, final_layout, true) {
        Ok(pass) => pass,
        Err(error) => {
            // SAFETY: clear_pass is idle.
            unsafe { device.destroy_render_pass(clear_pass, None) };
            return Err(error);
        }
    };
    let attachments = [view];
    let fb_info = vk::FramebufferCreateInfo::default()
        .render_pass(clear_pass)
        .attachments(&attachments)
        .width(width)
        .height(height)
        .layers(1);
    // SAFETY: `view` matches `clear_pass` and `(width, height)`.
    let framebuffer = match unsafe { device.create_framebuffer(&fb_info, None) } {
        Ok(fb) => fb,
        Err(error) => {
            // SAFETY: both passes are idle.
            unsafe {
                device.destroy_render_pass(clear_pass, None);
                device.destroy_render_pass(load_pass, None);
            }
            return Err(error.into());
        }
    };
    Ok((clear_pass, load_pass, framebuffer))
}

fn create_target_render_pass(
    device: &ash::Device,
    format: vk::Format,
    final_layout: vk::ImageLayout,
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
            final_layout
        } else {
            vk::ImageLayout::UNDEFINED
        })
        .final_layout(final_layout);
    let color_ref = vk::AttachmentReference::default()
        .attachment(0)
        .layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);
    let subpass = vk::SubpassDescription::default()
        .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
        .color_attachments(core::slice::from_ref(&color_ref));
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
    // SAFETY: slices are valid for the duration of the call.
    unsafe { device.create_render_pass(&create_info, None) }.map_err(Into::into)
}
