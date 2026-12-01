//! 2D textures with suballocated memory and ring-staged uploads.

use ash::vk;
use gpu_allocator::{
    MemoryLocation,
    vulkan::{Allocation, AllocationCreateDesc, AllocationScheme},
};

use crate::context::Context;
use crate::error::{Error, Result};
use crate::staging::StagingRing;

/// The pixel formats ember supports out of the box.
///
/// More formats can be reached through the raw escape hatches; this set
/// covers UI rendering: glyph atlases, raster images, and render targets.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    /// One unsigned byte per texel, e.g. glyph coverage.
    R8Unorm,
    /// Straight or premultiplied RGBA bytes, linear encoding.
    Rgba8Unorm,
    /// RGBA bytes with sRGB → linear conversion on sampling.
    Rgba8Srgb,
    /// BGRA bytes, linear encoding (common swapchain order).
    Bgra8Unorm,
    /// BGRA bytes with sRGB → linear conversion on sampling.
    Bgra8Srgb,
}

impl Format {
    pub(crate) fn to_vk(self) -> vk::Format {
        match self {
            Self::R8Unorm => vk::Format::R8_UNORM,
            Self::Rgba8Unorm => vk::Format::R8G8B8A8_UNORM,
            Self::Rgba8Srgb => vk::Format::R8G8B8A8_SRGB,
            Self::Bgra8Unorm => vk::Format::B8G8R8A8_UNORM,
            Self::Bgra8Srgb => vk::Format::B8G8R8A8_SRGB,
        }
    }

    /// Bytes per texel.
    #[must_use]
    pub fn bytes_per_texel(self) -> u64 {
        match self {
            Self::R8Unorm => 1,
            _ => 4,
        }
    }
}

/// How a texture may be used; combine with `|`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TextureUsage(vk::ImageUsageFlags);

impl TextureUsage {
    /// Sampled in shaders.
    pub const SAMPLED: Self = Self(vk::ImageUsageFlags::SAMPLED);
    /// Render target (color attachment).
    pub const RENDER_TARGET: Self = Self(vk::ImageUsageFlags::COLOR_ATTACHMENT);
    /// Copy source.
    pub const TRANSFER_SRC: Self = Self(vk::ImageUsageFlags::TRANSFER_SRC);
    /// Copy destination.
    pub const TRANSFER_DST: Self = Self(vk::ImageUsageFlags::TRANSFER_DST);

    pub(crate) fn to_vk(self) -> vk::ImageUsageFlags {
        self.0
    }
}

impl core::ops::BitOr for TextureUsage {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

/// A single-mip, single-layer 2D image with a shader-readable view.
///
/// New textures start in an undefined layout; [`Texture::upload`] fills them
/// and leaves them shader-readable.
pub struct Texture {
    context: Context,
    handle: vk::Image,
    allocation: Option<Allocation>,
    view: vk::ImageView,
    format: Format,
    width: u32,
    height: u32,
}

impl Texture {
    /// Creates an empty texture.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidSize`] for zero dimensions, or an error when
    /// the image, its memory, or the view cannot be created.
    pub fn new(
        context: &Context,
        width: u32,
        height: u32,
        format: Format,
        usage: TextureUsage,
    ) -> Result<Self> {
        if width == 0 || height == 0 {
            return Err(Error::InvalidSize);
        }
        let device = context.device();
        let create_info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format.to_vk())
            .extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(usage.to_vk())
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        // SAFETY: the create info is valid for this device.
        let handle = unsafe { device.create_image(&create_info, None) }?;
        // SAFETY: the image belongs to this device.
        let requirements = unsafe { device.get_image_memory_requirements(handle) };
        let allocation = context.with_allocator(|allocator| {
            allocator
                .allocate(&AllocationCreateDesc {
                    name: "ember texture",
                    requirements,
                    location: MemoryLocation::GpuOnly,
                    linear: false,
                    allocation_scheme: AllocationScheme::GpuAllocatorManaged,
                })
                .map_err(Error::Allocation)
        })?;
        // SAFETY: the allocation satisfies the image's memory requirements.
        if let Err(error) =
            unsafe { device.bind_image_memory(handle, allocation.memory(), allocation.offset()) }
        {
            // SAFETY: the image was created but never bound.
            unsafe { device.destroy_image(handle, None) };
            let _ = context
                .with_allocator(|allocator| allocator.free(allocation).map_err(Error::Allocation));
            return Err(error.into());
        }
        let view_info = vk::ImageViewCreateInfo::default()
            .image(handle)
            .view_type(vk::ImageViewType::TYPE_2D)
            .format(format.to_vk())
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .base_mip_level(0)
                    .level_count(1)
                    .base_array_layer(0)
                    .layer_count(1),
            );
        // SAFETY: the image is bound and alive.
        let view = match unsafe { device.create_image_view(&view_info, None) } {
            Ok(view) => view,
            Err(error) => {
                // SAFETY: the view was not created; the image is idle.
                unsafe { device.destroy_image(handle, None) };
                let _ = context.with_allocator(|allocator| {
                    allocator.free(allocation).map_err(Error::Allocation)
                });
                return Err(error.into());
            }
        };
        Ok(Self {
            context: context.clone(),
            handle,
            allocation: Some(allocation),
            view,
            format,
            width,
            height,
        })
    }

    /// Uploads tightly packed rows covering the whole texture.
    ///
    /// The upload is asynchronous; it completes before any later submit on
    /// the context's queue samples the texture.
    ///
    /// # Errors
    ///
    /// Returns [`Error::SizeMismatch`] when `data` does not match the
    /// texture's dimensions and format, or a staging error.
    pub fn upload(&mut self, ring: &mut StagingRing, data: &[u8]) -> Result<()> {
        let expected =
            u64::from(self.width) * u64::from(self.height) * self.format.bytes_per_texel();
        if data.len() as u64 != expected {
            return Err(Error::SizeMismatch);
        }
        ring.upload_image(self.handle, self.width, self.height, data)
    }

    /// Uploads tightly packed rows into a sub-rectangle, preserving the rest.
    ///
    /// The texture must already be shader-readable (after a full [`Self::upload`]).
    ///
    /// # Errors
    ///
    /// Returns [`Error::SizeMismatch`] when `data` does not match the region's
    /// dimensions and format, [`Error::InvalidSize`] when the region falls
    /// outside the texture, or a staging error.
    pub fn upload_region(
        &mut self,
        ring: &mut StagingRing,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        data: &[u8],
    ) -> Result<()> {
        if x.saturating_add(width) > self.width || y.saturating_add(height) > self.height {
            return Err(Error::InvalidSize);
        }
        let expected = u64::from(width) * u64::from(height) * self.format.bytes_per_texel();
        if data.len() as u64 != expected {
            return Err(Error::SizeMismatch);
        }
        ring.upload_image_region(self.handle, x, y, width, height, data)
    }

    /// The texture's width in texels.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    /// The texture's height in texels.
    #[must_use]
    pub fn height(&self) -> u32 {
        self.height
    }

    /// The texture's pixel format.
    #[must_use]
    pub fn format(&self) -> Format {
        self.format
    }

    /// Raw escape hatch: the Vulkan image handle.
    #[must_use]
    pub fn handle(&self) -> vk::Image {
        self.handle
    }

    /// Raw escape hatch: the shader-readable image view.
    #[must_use]
    pub fn view(&self) -> vk::ImageView {
        self.view
    }
}

impl Drop for Texture {
    fn drop(&mut self) {
        // SAFETY: the view and image belong to this device; memory is freed
        // right after, while the context (and device) is still alive.
        unsafe {
            let device = self.context.device();
            device.destroy_image_view(self.view, None);
            device.destroy_image(self.handle, None);
        }
        if let Some(allocation) = self.allocation.take() {
            let _ = self
                .context
                .with_allocator(|allocator| allocator.free(allocation).map_err(Error::Allocation));
        }
    }
}
