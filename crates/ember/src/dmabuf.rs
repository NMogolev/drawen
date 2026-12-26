//! Linux / Unix DMA-BUF zero-copy texture import and export.
//!
//! Uses `VK_KHR_external_memory_fd`, `VK_EXT_external_memory_dma_buf`, and
//! (when advertised by the device) `VK_EXT_image_drm_format_modifier` to wrap
//! externally allocated DMA-BUF file descriptors as ordinary [`Texture`]s.

use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, IntoRawFd, OwnedFd};

use ash::vk;

use crate::context::Context;
use crate::error::{Error, Result};
use crate::texture::{Format, Texture, TextureUsage};

/// Linear DRM format modifier (`DRM_FORMAT_MOD_LINEAR`).
pub const DRM_FORMAT_MOD_LINEAR: u64 = 0;

/// Invalid / unspecified DRM format modifier (`DRM_FORMAT_MOD_INVALID`).
pub const DRM_FORMAT_MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

/// One memory plane of a DMA-BUF image.
#[derive(Clone, Copy, Debug)]
pub struct DmaBufPlane<'a> {
    /// Borrowed DMA-BUF file descriptor; duplicated by the importer so the
    /// caller keeps ownership of the original descriptor.
    pub fd: BorrowedFd<'a>,
    /// Byte offset of this plane within the DMA-BUF.
    pub offset: u64,
    /// Row stride in bytes for this plane.
    pub stride: u64,
}

/// Description of an external DMA-BUF image to import as a [`Texture`].
#[derive(Clone, Copy, Debug)]
pub struct DmaBufDesc<'a> {
    /// Image width in texels.
    pub width: u32,
    /// Image height in texels.
    pub height: u32,
    /// Pixel format of the imported image.
    pub format: Format,
    /// Optional DRM format modifier (e.g. [`DRM_FORMAT_MOD_LINEAR`] or a
    /// vendor-tiled modifier from `zwp_linux_dmabuf_v1`). `None` or
    /// `Some(DRM_FORMAT_MOD_INVALID)` imports a single-plane linear image.
    pub modifier: Option<u64>,
    /// Memory planes (1 to 4).
    pub planes: &'a [DmaBufPlane<'a>],
    /// Intended Vulkan image usage flags.
    pub usage: TextureUsage,
    /// Whether multi-plane buffers reside in separate memory objects
    /// (`VK_IMAGE_CREATE_DISJOINT_BIT`). Single-BO buffers with auxiliary
    /// compression planes (DCC/CCS) leave this `false`.
    pub disjoint: bool,
}

impl<'a> DmaBufDesc<'a> {
    /// Creates a descriptor for a sampled DMA-BUF texture (non-disjoint).
    #[must_use]
    pub const fn sampled(
        width: u32,
        height: u32,
        format: Format,
        modifier: Option<u64>,
        planes: &'a [DmaBufPlane<'a>],
    ) -> Self {
        Self {
            width,
            height,
            format,
            modifier,
            planes,
            usage: TextureUsage::SAMPLED,
            disjoint: false,
        }
    }
}

/// Layout metadata of an exportable linear DMA-BUF texture created by ember.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DmaBufExportLayout {
    /// Byte offset of plane 0 within the exported DMA-BUF.
    pub offset: u64,
    /// Row stride in bytes of plane 0.
    pub stride: u64,
    /// DRM format modifier of the exported image ([`DRM_FORMAT_MOD_LINEAR`]).
    pub modifier: u64,
}

impl Texture {
    /// Imports an external Linux DMA-BUF as a [`Texture`] on `context`.
    ///
    /// The file descriptors in `desc.planes` are duplicated internally; the
    /// caller retains ownership of the originals. The returned texture owns
    /// the imported `VkImage`, `VkImageView`, and `VkDeviceMemory` handles and
    /// releases them on drop.
    ///
    /// Imported images start in `VK_IMAGE_LAYOUT_UNDEFINED` (or `GENERAL` when
    /// already written by a foreign producer). Transition the image to
    /// `SHADER_READ_ONLY_OPTIMAL` (for example via
    /// [`crate::StagingRing::transition_image_layout`]) before sampling it.
    ///
    /// # Errors
    ///
    /// Returns [`Error::UnsupportedExtension`] if the device lacks
    /// `VK_EXT_external_memory_dma_buf` (or `VK_EXT_image_drm_format_modifier`
    /// when a non-linear modifier or multi-plane layout is requested),
    /// [`Error::InvalidSize`] for zero dimensions, [`Error::InvalidDmaBuf`]
    /// for invalid plane metadata or incompatible memory types, or a Vulkan
    /// error.
    #[allow(clippy::too_many_lines)]
    pub fn from_dmabuf(context: &Context, desc: &DmaBufDesc<'_>) -> Result<Self> {
        if !context.dmabuf_supported() {
            return Err(Error::UnsupportedExtension(
                "VK_EXT_external_memory_dma_buf",
            ));
        }
        if desc.width == 0 || desc.height == 0 {
            return Err(Error::InvalidSize);
        }
        if desc.planes.is_empty() || desc.planes.len() > 4 {
            return Err(Error::InvalidDmaBuf("plane count must be between 1 and 4"));
        }
        for plane in desc.planes {
            if plane.stride == 0 {
                return Err(Error::InvalidDmaBuf("plane stride must be non-zero"));
            }
        }

        let explicit_modifier = desc
            .modifier
            .filter(|&modifier| modifier != DRM_FORMAT_MOD_INVALID);
        let use_modifier_ext = match explicit_modifier {
            Some(_) if context.drm_format_modifier_supported() => true,
            Some(DRM_FORMAT_MOD_LINEAR)
                if desc.planes.len() == 1 && desc.planes[0].offset == 0 =>
            {
                false
            }
            Some(_) => {
                return Err(Error::UnsupportedExtension(
                    "VK_EXT_image_drm_format_modifier",
                ));
            }
            None => {
                if desc.planes.len() > 1 {
                    return Err(Error::InvalidDmaBuf(
                        "multi-plane DMA-BUF requires an explicit DRM format modifier",
                    ));
                }
                false
            }
        };

        let is_disjoint = desc.disjoint && desc.planes.len() > 1;
        let device = context.device();

        let mut external_memory = vk::ExternalMemoryImageCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);

        let mut plane_layouts = [vk::SubresourceLayout::default(); 4];
        for (slot, plane) in plane_layouts.iter_mut().zip(desc.planes.iter()) {
            *slot = vk::SubresourceLayout {
                offset: plane.offset,
                size: 0,
                row_pitch: plane.stride,
                array_pitch: 0,
                depth_pitch: 0,
            };
        }

        let mut modifier_info = if use_modifier_ext {
            Some(
                vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
                    .drm_format_modifier(explicit_modifier.unwrap_or(DRM_FORMAT_MOD_LINEAR))
                    .plane_layouts(&plane_layouts[..desc.planes.len()]),
            )
        } else {
            None
        };

        let mut create_info = vk::ImageCreateInfo::default()
            .flags(if is_disjoint {
                vk::ImageCreateFlags::DISJOINT
            } else {
                vk::ImageCreateFlags::empty()
            })
            .image_type(vk::ImageType::TYPE_2D)
            .format(desc.format.to_vk())
            .extent(vk::Extent3D {
                width: desc.width,
                height: desc.height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(if use_modifier_ext {
                vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT
            } else {
                vk::ImageTiling::LINEAR
            })
            .usage(desc.usage.to_vk())
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .push_next(&mut external_memory);

        if let Some(ref mut mod_info) = modifier_info {
            create_info = create_info.push_next(mod_info);
        }

        // SAFETY: `create_info` and its pNext chain are valid for this call.
        let handle = unsafe { device.create_image(&create_info, None) }?;
        let fd_loader = ash::khr::external_memory_fd::Device::new(context.instance(), device);

        let memories = if is_disjoint {
            match import_disjoint_planes(device, &fd_loader, handle, desc.planes) {
                Ok(memories) => memories,
                Err(error) => {
                    // SAFETY: image was never bound and is idle.
                    unsafe { device.destroy_image(handle, None) };
                    return Err(error);
                }
            }
        } else {
            // SAFETY: `handle` belongs to this device.
            let requirements = unsafe { device.get_image_memory_requirements(handle) };
            let memory = match import_fd_memory(
                device,
                &fd_loader,
                handle,
                desc.planes[0].fd,
                requirements.size,
                requirements.memory_type_bits,
                true,
            ) {
                Ok(memory) => memory,
                Err(error) => {
                    // SAFETY: image was never bound and is idle.
                    unsafe { device.destroy_image(handle, None) };
                    return Err(error);
                }
            };
            // SAFETY: `memory` satisfies the image's memory requirements.
            if let Err(error) = unsafe { device.bind_image_memory(handle, memory, 0) } {
                // SAFETY: image and memory are idle and belong to this device.
                unsafe {
                    device.destroy_image(handle, None);
                    device.free_memory(memory, None);
                }
                return Err(error.into());
            }
            vec![memory]
        };

        let view_info = vk::ImageViewCreateInfo::default()
            .image(handle)
            .view_type(vk::ImageViewType::TYPE_2D)
            .format(desc.format.to_vk())
            .components(desc.format.component_mapping())
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .base_mip_level(0)
                    .level_count(1)
                    .base_array_layer(0)
                    .layer_count(1),
            );
        // SAFETY: `handle` is bound and alive.
        let view = match unsafe { device.create_image_view(&view_info, None) } {
            Ok(view) => view,
            Err(error) => {
                // SAFETY: image and memories are idle and belong to this device.
                unsafe {
                    device.destroy_image(handle, None);
                    for memory in memories {
                        device.free_memory(memory, None);
                    }
                }
                return Err(error.into());
            }
        };

        Ok(Self::from_raw_parts(
            context,
            handle,
            memories,
            view,
            desc.format,
            desc.width,
            desc.height,
        ))
    }

    /// Creates a linear 2D texture backed by dedicated exportable DMA-BUF
    /// memory, returning the texture and its plane-0 layout.
    ///
    /// Call [`Self::export_dmabuf_fd`] on the returned texture to obtain a
    /// Linux DMA-BUF file descriptor that can be shared with another API or
    /// process.
    ///
    /// # Errors
    ///
    /// Returns [`Error::UnsupportedExtension`] if DMA-BUF external memory is
    /// unavailable, [`Error::InvalidSize`] for zero dimensions, or a Vulkan
    /// error.
    pub fn new_exportable_dmabuf(
        context: &Context,
        width: u32,
        height: u32,
        format: Format,
        usage: TextureUsage,
    ) -> Result<(Self, DmaBufExportLayout)> {
        if !context.dmabuf_supported() {
            return Err(Error::UnsupportedExtension(
                "VK_EXT_external_memory_dma_buf",
            ));
        }
        if width == 0 || height == 0 {
            return Err(Error::InvalidSize);
        }
        let device = context.device();
        let mut external_memory = vk::ExternalMemoryImageCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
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
            .tiling(vk::ImageTiling::LINEAR)
            .usage(usage.to_vk())
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .push_next(&mut external_memory);
        // SAFETY: `create_info` and `external_memory` are valid for this call.
        let handle = unsafe { device.create_image(&create_info, None) }?;
        // SAFETY: `handle` belongs to this device.
        let requirements = unsafe { device.get_image_memory_requirements(handle) };
        let mut allocated = None;
        for index in 0..32u32 {
            if requirements.memory_type_bits & (1 << index) == 0 {
                continue;
            }
            let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(handle);
            let mut export = vk::ExportMemoryAllocateInfo::default()
                .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
            let alloc_info = vk::MemoryAllocateInfo::default()
                .allocation_size(requirements.size)
                .memory_type_index(index)
                .push_next(&mut dedicated)
                .push_next(&mut export);
            // SAFETY: `index` is allowed by `requirements.memory_type_bits`.
            if let Ok(memory) = unsafe { device.allocate_memory(&alloc_info, None) } {
                allocated = Some(memory);
                break;
            }
        }
        let Some(memory) = allocated else {
            // SAFETY: `handle` was never bound.
            unsafe { device.destroy_image(handle, None) };
            return Err(Error::InvalidDmaBuf(
                "no exportable DMA-BUF memory type found",
            ));
        };
        // SAFETY: `memory` was allocated for `handle`.
        if let Err(error) = unsafe { device.bind_image_memory(handle, memory, 0) } {
            // SAFETY: both handles are idle.
            unsafe {
                device.destroy_image(handle, None);
                device.free_memory(memory, None);
            }
            return Err(error.into());
        }
        let subresource = vk::ImageSubresource {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            mip_level: 0,
            array_layer: 0,
        };
        // SAFETY: `handle` is a linear 2D color image on this device.
        let layout = unsafe { device.get_image_subresource_layout(handle, subresource) };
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
        // SAFETY: `handle` is bound and alive.
        let view = match unsafe { device.create_image_view(&view_info, None) } {
            Ok(view) => view,
            Err(error) => {
                // SAFETY: image and memory are idle.
                unsafe {
                    device.destroy_image(handle, None);
                    device.free_memory(memory, None);
                }
                return Err(error.into());
            }
        };
        let texture = Self::from_raw_parts(context, handle, vec![memory], view, format, width, height);
        Ok((
            texture,
            DmaBufExportLayout {
                offset: layout.offset,
                stride: layout.row_pitch,
                modifier: DRM_FORMAT_MOD_LINEAR,
            },
        ))
    }

    /// Exports a DMA-BUF file descriptor for a texture created with
    /// [`Self::new_exportable_dmabuf`].
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidDmaBuf`] if this texture is not backed by
    /// exportable DMA-BUF memory, or a Vulkan error.
    pub fn export_dmabuf_fd(&self) -> Result<OwnedFd> {
        let Some(memories) = self.raw_memories() else {
            return Err(Error::InvalidDmaBuf(
                "texture is not backed by exportable DMA-BUF memory",
            ));
        };
        let Some(&memory) = memories.first() else {
            return Err(Error::InvalidDmaBuf("texture has no device memory"));
        };
        let context = self.context();
        if !context.dmabuf_supported() {
            return Err(Error::UnsupportedExtension(
                "VK_EXT_external_memory_dma_buf",
            ));
        }
        let fd_loader =
            ash::khr::external_memory_fd::Device::new(context.instance(), context.device());
        let get_info = vk::MemoryGetFdInfoKHR::default()
            .memory(memory)
            .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        // SAFETY: `memory` was allocated with `DMA_BUF_EXT` export capability.
        let raw_fd = unsafe { fd_loader.get_memory_fd(&get_info) }?;
        // SAFETY: Vulkan transfers ownership of `raw_fd` to the caller on success.
        Ok(unsafe { OwnedFd::from_raw_fd(raw_fd) })
    }
}

fn import_fd_memory(
    device: &ash::Device,
    fd_loader: &ash::khr::external_memory_fd::Device,
    image: vk::Image,
    fd: BorrowedFd<'_>,
    allocation_size: u64,
    image_memory_type_bits: u32,
    dedicated: bool,
) -> Result<vk::DeviceMemory> {
    let mut fd_props = vk::MemoryFdPropertiesKHR::default();
    // SAFETY: `fd` is a valid borrowed file descriptor for the duration of this call.
    unsafe {
        fd_loader.get_memory_fd_properties(
            vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT,
            fd.as_raw_fd(),
            &mut fd_props,
        )
    }?;
    let valid_bits = image_memory_type_bits & fd_props.memory_type_bits;
    if valid_bits == 0 {
        return Err(Error::InvalidDmaBuf(
            "no compatible memory type for DMA-BUF file descriptor",
        ));
    }
    let memory_type_index = valid_bits.trailing_zeros();
    let dup_fd = fd
        .try_clone_to_owned()
        .map_err(|_| Error::InvalidDmaBuf("failed to duplicate DMA-BUF file descriptor"))?;
    let raw_fd = dup_fd.into_raw_fd();

    let mut import_info = vk::ImportMemoryFdInfoKHR::default()
        .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT)
        .fd(raw_fd);
    let mut dedicated_info = dedicated.then(|| vk::MemoryDedicatedAllocateInfo::default().image(image));
    let mut alloc_info = vk::MemoryAllocateInfo::default()
        .allocation_size(allocation_size)
        .memory_type_index(memory_type_index)
        .push_next(&mut import_info);
    if let Some(ref mut ded) = dedicated_info {
        alloc_info = alloc_info.push_next(ded);
    }

    // SAFETY: `raw_fd` is an owned duplicate; on success Vulkan takes ownership
    // of it, and on error we reclaim it immediately below.
    match unsafe { device.allocate_memory(&alloc_info, None) } {
        Ok(memory) => Ok(memory),
        Err(error) => {
            // SAFETY: Vulkan did not take ownership of `raw_fd` on failure.
            let _ = unsafe { OwnedFd::from_raw_fd(raw_fd) };
            Err(error.into())
        }
    }
}

fn import_disjoint_planes(
    device: &ash::Device,
    fd_loader: &ash::khr::external_memory_fd::Device,
    image: vk::Image,
    planes: &[DmaBufPlane<'_>],
) -> Result<Vec<vk::DeviceMemory>> {
    const PLANE_ASPECTS: [vk::ImageAspectFlags; 4] = [
        vk::ImageAspectFlags::MEMORY_PLANE_0_EXT,
        vk::ImageAspectFlags::MEMORY_PLANE_1_EXT,
        vk::ImageAspectFlags::MEMORY_PLANE_2_EXT,
        vk::ImageAspectFlags::MEMORY_PLANE_3_EXT,
    ];
    let mut memories = Vec::with_capacity(planes.len());
    for (index, plane) in planes.iter().enumerate() {
        let aspect = PLANE_ASPECTS[index];
        let mut plane_req_info = vk::ImagePlaneMemoryRequirementsInfo::default().plane_aspect(aspect);
        let req_info = vk::ImageMemoryRequirementsInfo2::default()
            .image(image)
            .push_next(&mut plane_req_info);
        let mut out = vk::MemoryRequirements2::default();
        // SAFETY: `image` is a disjoint DRM-modifier image on this device.
        unsafe { device.get_image_memory_requirements2(&req_info, &mut out) };
        let req = out.memory_requirements;
        match import_fd_memory(
            device,
            fd_loader,
            image,
            plane.fd,
            req.size,
            req.memory_type_bits,
            false,
        ) {
            Ok(memory) => memories.push(memory),
            Err(error) => {
                // SAFETY: previously imported memories are unbound and idle.
                for memory in memories {
                    unsafe { device.free_memory(memory, None) };
                }
                return Err(error);
            }
        }
    }
    let mut plane_bind_infos: Vec<vk::BindImagePlaneMemoryInfo<'_>> = (0..planes.len())
        .map(|i| vk::BindImagePlaneMemoryInfo::default().plane_aspect(PLANE_ASPECTS[i]))
        .collect();
    let bind_infos: Vec<vk::BindImageMemoryInfo<'_>> = memories
        .iter()
        .zip(plane_bind_infos.iter_mut())
        .map(|(&memory, plane_info)| {
            vk::BindImageMemoryInfo::default()
                .image(image)
                .memory(memory)
                .memory_offset(0)
                .push_next(plane_info)
        })
        .collect();
    // SAFETY: every plane memory satisfies its corresponding plane requirements.
    if let Err(error) = unsafe { device.bind_image_memory2(&bind_infos) } {
        // SAFETY: memories are idle.
        for memory in memories {
            unsafe { device.free_memory(memory, None) };
        }
        return Err(error.into());
    }
    Ok(memories)
}
