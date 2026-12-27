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
/// covers UI rendering: glyph atlases, raster images, external surfaces
/// (`wl_shm` / DMA-BUF), and render targets.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    /// One unsigned byte per texel, e.g. glyph coverage.
    R8Unorm,
    /// Straight or premultiplied RGBA bytes, linear encoding.
    Rgba8Unorm,
    /// RGBA bytes with sRGB → linear conversion on sampling.
    Rgba8Srgb,
    /// BGRA bytes, linear encoding (common swapchain and `wl_shm` `ARGB8888` order).
    Bgra8Unorm,
    /// BGRA bytes with sRGB → linear conversion on sampling.
    Bgra8Srgb,
    /// RGBX bytes (opaque alpha swizzled to 1.0 on sampling; matches `DRM_FORMAT_XBGR8888`).
    Rgbx8Unorm,
    /// BGRX bytes (opaque alpha swizzled to 1.0 on sampling; matches `wl_shm` / `DRM_FORMAT_XRGB8888`).
    Bgrx8Unorm,
    /// 10-bit RGB + 2-bit alpha (`VK_FORMAT_A2B10G10R10_UNORM_PACK32`, `DRM_FORMAT_ABGR2101010`).
    Rgb10a2Unorm,
    /// 10-bit RGB + opaque alpha swizzled to 1.0 (`DRM_FORMAT_XBGR2101010`).
    Rgbx10a2Unorm,
    /// 10-bit BGR + 2-bit alpha (`VK_FORMAT_A2R10G10B10_UNORM_PACK32`, `DRM_FORMAT_ARGB2101010`).
    Bgr10a2Unorm,
    /// 10-bit BGR + opaque alpha swizzled to 1.0 (`DRM_FORMAT_XRGB2101010`).
    Bgrx10a2Unorm,
    /// 16-bit half-float RGBA (`VK_FORMAT_R16G16B16A16_SFLOAT`, scRGB / linear HDR, `DRM_FORMAT_ABGR16161616F`).
    Rgba16Float,
    /// 16-bit half-float RGBX (opaque alpha swizzled to 1.0, `DRM_FORMAT_XBGR16161616F`).
    Rgbx16Float,
}

impl Format {
    /// Converts this format to the corresponding Vulkan `VkFormat`.
    #[must_use]
    pub const fn to_vk(self) -> vk::Format {
        match self {
            Self::R8Unorm => vk::Format::R8_UNORM,
            Self::Rgba8Unorm | Self::Rgbx8Unorm => vk::Format::R8G8B8A8_UNORM,
            Self::Rgba8Srgb => vk::Format::R8G8B8A8_SRGB,
            Self::Bgra8Unorm | Self::Bgrx8Unorm => vk::Format::B8G8R8A8_UNORM,
            Self::Bgra8Srgb => vk::Format::B8G8R8A8_SRGB,
            Self::Rgb10a2Unorm | Self::Rgbx10a2Unorm => vk::Format::A2B10G10R10_UNORM_PACK32,
            Self::Bgr10a2Unorm | Self::Bgrx10a2Unorm => vk::Format::A2R10G10B10_UNORM_PACK32,
            Self::Rgba16Float | Self::Rgbx16Float => vk::Format::R16G16B16A16_SFLOAT,
        }
    }

    /// Maps a Vulkan `VkFormat` to the matching [`Format`], or `None` if
    /// outside ember's built-in format set.
    #[must_use]
    pub const fn from_vk(format: vk::Format) -> Option<Self> {
        match format {
            vk::Format::R8_UNORM => Some(Self::R8Unorm),
            vk::Format::R8G8B8A8_UNORM => Some(Self::Rgba8Unorm),
            vk::Format::R8G8B8A8_SRGB => Some(Self::Rgba8Srgb),
            vk::Format::B8G8R8A8_UNORM => Some(Self::Bgra8Unorm),
            vk::Format::B8G8R8A8_SRGB => Some(Self::Bgra8Srgb),
            vk::Format::A2B10G10R10_UNORM_PACK32 => Some(Self::Rgb10a2Unorm),
            vk::Format::A2R10G10B10_UNORM_PACK32 => Some(Self::Bgr10a2Unorm),
            vk::Format::R16G16B16A16_SFLOAT => Some(Self::Rgba16Float),
            _ => None,
        }
    }

    pub(crate) fn component_mapping(self) -> vk::ComponentMapping {
        match self {
            Self::Rgbx8Unorm
            | Self::Bgrx8Unorm
            | Self::Rgbx10a2Unorm
            | Self::Bgrx10a2Unorm
            | Self::Rgbx16Float => vk::ComponentMapping {
                r: vk::ComponentSwizzle::IDENTITY,
                g: vk::ComponentSwizzle::IDENTITY,
                b: vk::ComponentSwizzle::IDENTITY,
                a: vk::ComponentSwizzle::ONE,
            },
            _ => vk::ComponentMapping::default(),
        }
    }

    /// Bytes per texel.
    #[must_use]
    pub const fn bytes_per_texel(self) -> u64 {
        match self {
            Self::R8Unorm => 1,
            Self::Rgba16Float | Self::Rgbx16Float => 8,
            _ => 4,
        }
    }
}

/// An integer pixel rectangle inside a 2D texture (for example a `wl_shm`
/// surface damage rectangle).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PixelRect {
    /// Left texel coordinate.
    pub x: u32,
    /// Top texel coordinate.
    pub y: u32,
    /// Width in texels.
    pub width: u32,
    /// Height in texels.
    pub height: u32,
}

impl PixelRect {
    /// Creates a pixel rectangle.
    #[must_use]
    pub const fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Returns whether the rectangle covers zero texels.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// Clips this rectangle to `[0, max_width) × [0, max_height)`, returning
    /// `None` if the intersection is empty.
    #[must_use]
    pub const fn clip_to(self, max_width: u32, max_height: u32) -> Option<Self> {
        if self.is_empty() || self.x >= max_width || self.y >= max_height {
            return None;
        }
        let avail_w = max_width - self.x;
        let avail_h = max_height - self.y;
        let width = if self.width < avail_w {
            self.width
        } else {
            avail_w
        };
        let height = if self.height < avail_h {
            self.height
        } else {
            avail_h
        };
        if width == 0 || height == 0 {
            None
        } else {
            Some(Self {
                x: self.x,
                y: self.y,
                width,
                height,
            })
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

    /// Combines two usage flag sets in a `const` context.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(vk::ImageUsageFlags::from_raw(
            self.0.as_raw() | other.0.as_raw(),
        ))
    }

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

enum TextureMemory {
    Allocated(Allocation),
    #[cfg(unix)]
    Raw(Vec<vk::DeviceMemory>),
}

/// A single-mip, single-layer 2D image with a shader-readable view.
///
/// New textures start in an undefined layout; [`Texture::upload`] fills them
/// and leaves them shader-readable. Textures may also be imported from Linux
/// DMA-BUFs (via `Texture::from_dmabuf`).
pub struct Texture {
    context: Context,
    handle: vk::Image,
    memory: Option<TextureMemory>,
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
            .components(format.component_mapping())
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
            memory: Some(TextureMemory::Allocated(allocation)),
            view,
            format,
            width,
            height,
        })
    }

    /// Wraps an already-bound image backed by raw `VkDeviceMemory` allocations
    /// (for example an imported or exportable DMA-BUF image).
    #[cfg(unix)]
    pub(crate) fn from_raw_parts(
        context: &Context,
        handle: vk::Image,
        memories: Vec<vk::DeviceMemory>,
        view: vk::ImageView,
        format: Format,
        width: u32,
        height: u32,
    ) -> Self {
        Self {
            context: context.clone(),
            handle,
            memory: Some(TextureMemory::Raw(memories)),
            view,
            format,
            width,
            height,
        }
    }

    /// Returns the raw `VkDeviceMemory` handles if this texture owns dedicated
    /// raw allocations (imported or exportable DMA-BUF).
    #[cfg(unix)]
    pub(crate) fn raw_memories(&self) -> Option<&[vk::DeviceMemory]> {
        match &self.memory {
            Some(TextureMemory::Raw(memories)) => Some(memories),
            _ => None,
        }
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

    /// Uploads a full texture from a strided CPU buffer (`stride >= width * bpp`),
    /// discarding any previous contents and leaving the texture shader-readable.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidSize`] when `stride` is narrower than one row,
    /// [`Error::SizeMismatch`] when `data` is shorter than the strided image,
    /// or a staging error.
    pub fn upload_strided(
        &mut self,
        ring: &mut StagingRing,
        data: &[u8],
        stride: u32,
    ) -> Result<()> {
        ring.upload_image_strided_region(
            self.handle,
            0,
            0,
            self.width,
            self.height,
            self.format.bytes_per_texel(),
            data,
            stride,
            true,
        )
    }

    /// Uploads only the `damage` sub-rectangles from a full-frame strided CPU
    /// buffer (`data` covers the whole `(0, 0, width, height)` image with row
    /// pitch `stride`), preserving untouched texels.
    ///
    /// The texture must already be shader-readable (after an initial
    /// [`Self::upload`] or [`Self::upload_strided`]). Rectangles outside the
    /// texture are clipped; empty rectangles are skipped. When `ring` is in
    /// batched mode, all damaged rectangles coalesce into a single barrier pair
    /// and copy command.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidSize`] when `stride` is narrower than one full
    /// row, [`Error::SizeMismatch`] when `data` is shorter than the strided
    /// image, or a staging error.
    pub fn upload_damaged_regions(
        &mut self,
        ring: &mut StagingRing,
        data: &[u8],
        stride: u32,
        damage: &[PixelRect],
    ) -> Result<()> {
        let bpp = self.format.bytes_per_texel();
        let full_row_bytes = u64::from(self.width)
            .checked_mul(bpp)
            .ok_or(Error::InvalidSize)?;
        if u64::from(stride) < full_row_bytes {
            return Err(Error::InvalidSize);
        }
        let stride_usize = usize::try_from(stride).map_err(|_| Error::InvalidSize)?;
        let full_row_usize = usize::try_from(full_row_bytes).map_err(|_| Error::InvalidSize)?;
        let rows = usize::try_from(self.height).map_err(|_| Error::InvalidSize)?;
        let required = (rows - 1)
            .checked_mul(stride_usize)
            .and_then(|offset| offset.checked_add(full_row_usize))
            .ok_or(Error::InvalidSize)?;
        if data.len() < required {
            return Err(Error::SizeMismatch);
        }
        let bpp_usize = usize::try_from(bpp).map_err(|_| Error::InvalidSize)?;
        for &rect in damage {
            let Some(clipped) = rect.clip_to(self.width, self.height) else {
                continue;
            };
            let start = (clipped.y as usize) * stride_usize + (clipped.x as usize) * bpp_usize;
            ring.upload_image_strided_region(
                self.handle,
                clipped.x,
                clipped.y,
                clipped.width,
                clipped.height,
                bpp,
                &data[start..],
                stride,
                false,
            )?;
        }
        Ok(())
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

    pub(crate) fn context_clone(&self) -> Context {
        self.context.clone()
    }

    #[cfg(unix)]
    pub(crate) fn context(&self) -> &Context {
        &self.context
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
        match self.memory.take() {
            Some(TextureMemory::Allocated(allocation)) => {
                let _ = self.context.with_allocator(|allocator| {
                    allocator.free(allocation).map_err(Error::Allocation)
                });
            }
            #[cfg(unix)]
            Some(TextureMemory::Raw(memories)) => {
                let device = self.context.device();
                for memory in memories {
                    // SAFETY: `memory` was allocated/imported on this device
                    // and the image bound to it was just destroyed above.
                    unsafe { device.free_memory(memory, None) };
                }
            }
            None => {}
        }
    }
}
