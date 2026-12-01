//! GPU buffers with suballocated memory and host-visible access.

use ash::vk;
use gpu_allocator::{
    MemoryLocation,
    vulkan::{Allocation, AllocationCreateDesc, AllocationScheme},
};

use crate::context::Context;
use crate::error::{Error, Result};

/// Where a resource's memory lives.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Memory {
    /// Device-local memory, fastest for the GPU, not CPU-accessible.
    Device,
    /// Host-visible memory for CPU writes the GPU reads (uploads, uniforms).
    Upload,
    /// Host-visible cached memory for GPU writes the CPU reads (readback).
    Readback,
}

impl Memory {
    fn location(self) -> MemoryLocation {
        match self {
            Self::Device => MemoryLocation::GpuOnly,
            Self::Upload => MemoryLocation::CpuToGpu,
            Self::Readback => MemoryLocation::GpuToCpu,
        }
    }

    fn host_visible(self) -> bool {
        matches!(self, Self::Upload | Self::Readback)
    }
}

/// How a buffer may be used; combine with `|`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BufferUsage(vk::BufferUsageFlags);

impl BufferUsage {
    /// Vertex buffer source.
    pub const VERTEX: Self = Self(vk::BufferUsageFlags::VERTEX_BUFFER);
    /// Index buffer source.
    pub const INDEX: Self = Self(vk::BufferUsageFlags::INDEX_BUFFER);
    /// Uniform buffer source.
    pub const UNIFORM: Self = Self(vk::BufferUsageFlags::UNIFORM_BUFFER);
    /// Storage buffer source.
    pub const STORAGE: Self = Self(vk::BufferUsageFlags::STORAGE_BUFFER);
    /// Copy source.
    pub const TRANSFER_SRC: Self = Self(vk::BufferUsageFlags::TRANSFER_SRC);
    /// Copy destination.
    pub const TRANSFER_DST: Self = Self(vk::BufferUsageFlags::TRANSFER_DST);

    pub(crate) fn to_vk(self) -> vk::BufferUsageFlags {
        self.0
    }
}

impl core::ops::BitOr for BufferUsage {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

/// A GPU buffer whose memory is suballocated from shared blocks.
///
/// Host-visible buffers ([`Memory::Upload`], [`Memory::Readback`]) stay
/// mapped for their whole lifetime, so [`Buffer::write`] and [`Buffer::read`]
/// are plain memcpy without map/unmap churn.
pub struct Buffer {
    context: Context,
    handle: vk::Buffer,
    allocation: Option<Allocation>,
    size: u64,
    memory: Memory,
}

impl Buffer {
    /// Creates a buffer of `size` bytes.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidSize`] for a zero size, or an error when the
    /// buffer or its memory cannot be created.
    pub fn new(context: &Context, size: u64, usage: BufferUsage, memory: Memory) -> Result<Self> {
        if size == 0 {
            return Err(Error::InvalidSize);
        }
        let device = context.device();
        let create_info = vk::BufferCreateInfo::default()
            .size(size)
            .usage(usage.to_vk())
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        // SAFETY: the create info is valid for this device.
        let handle = unsafe { device.create_buffer(&create_info, None) }?;
        // SAFETY: the buffer belongs to this device.
        let requirements = unsafe { device.get_buffer_memory_requirements(handle) };
        let allocation = context.with_allocator(|allocator| {
            allocator
                .allocate(&AllocationCreateDesc {
                    name: "ember buffer",
                    requirements,
                    location: memory.location(),
                    linear: true,
                    allocation_scheme: AllocationScheme::GpuAllocatorManaged,
                })
                .map_err(Error::Allocation)
        })?;
        // SAFETY: the allocation satisfies the buffer's memory requirements.
        if let Err(error) =
            unsafe { device.bind_buffer_memory(handle, allocation.memory(), allocation.offset()) }
        {
            // SAFETY: the buffer was created but never bound.
            unsafe { device.destroy_buffer(handle, None) };
            let _ = context
                .with_allocator(|allocator| allocator.free(allocation).map_err(Error::Allocation));
            return Err(error.into());
        }
        Ok(Self {
            context: context.clone(),
            handle,
            allocation: Some(allocation),
            size,
            memory,
        })
    }

    /// The buffer's size in bytes.
    #[must_use]
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Where the buffer's memory lives.
    #[must_use]
    pub fn memory(&self) -> Memory {
        self.memory
    }

    /// Raw escape hatch: the Vulkan buffer handle.
    #[must_use]
    pub fn handle(&self) -> vk::Buffer {
        self.handle
    }

    /// Copies `data` into a host-visible buffer at `offset`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NotHostVisible`] for device-only memory or
    /// [`Error::OutOfBounds`] when the write exceeds the buffer.
    pub fn write(&mut self, offset: u64, data: &[u8]) -> Result<()> {
        let slice = self.mapped_range(offset, data.len() as u64)?;
        // SAFETY: the range was bounds-checked against the mapped allocation;
        // host-visible memory here is coherent, so no flush is needed. The
        // caller owns GPU synchronization for the written region.
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), slice, data.len()) };
        Ok(())
    }

    /// Copies `out.len()` bytes from a host-visible buffer at `offset`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NotHostVisible`] for device-only memory or
    /// [`Error::OutOfBounds`] when the read exceeds the buffer.
    pub fn read(&self, offset: u64, out: &mut [u8]) -> Result<()> {
        let slice = self.mapped_range(offset, out.len() as u64)?;
        // SAFETY: the range was bounds-checked; the caller owns GPU
        // synchronization for the read region.
        unsafe { core::ptr::copy_nonoverlapping(slice, out.as_mut_ptr(), out.len()) };
        Ok(())
    }

    fn mapped_range(&self, offset: u64, len: u64) -> Result<*mut u8> {
        if !self.memory.host_visible() {
            return Err(Error::NotHostVisible);
        }
        if offset.saturating_add(len) > self.size {
            return Err(Error::OutOfBounds);
        }
        let allocation = self
            .allocation
            .as_ref()
            .expect("buffer owns its allocation");
        let base = allocation
            .mapped_ptr()
            .ok_or(Error::NotHostVisible)?
            .cast::<u8>()
            .as_ptr();
        // SAFETY: the allocation is mapped for its whole lifetime and the
        // offset was bounds-checked above.
        let offset = usize::try_from(offset).map_err(|_| Error::OutOfBounds)?;
        Ok(unsafe { base.add(offset) })
    }

    /// Surrenders the handle and memory to another owner (the staging ring's
    /// dedicated-upload path), skipping this buffer's destructor.
    pub(crate) fn into_parts(mut self) -> (vk::Buffer, Allocation) {
        let allocation = self.allocation.take().expect("buffer owns its allocation");
        let handle = self.handle;
        core::mem::forget(self);
        (handle, allocation)
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        // SAFETY: the buffer belongs to this device; its memory is freed
        // right after, while the context (and device) is still alive.
        unsafe { self.context.device().destroy_buffer(self.handle, None) };
        if let Some(allocation) = self.allocation.take() {
            let _ = self
                .context
                .with_allocator(|allocator| allocator.free(allocation).map_err(Error::Allocation));
        }
    }
}
