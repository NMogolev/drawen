//! A fenced staging ring for asynchronous CPU → GPU uploads.
//!
//! Bytes are bump-allocated into one persistently mapped host-visible buffer
//! and copied by one-shot command buffers the ring submits itself. Each
//! in-flight copy owns a fence; completed batches recycle their command
//! buffer and fence, so a steady upload stream never churns allocations.
//! Wrapping the ring waits for every pending copy, which is rare with the
//! default 4 MiB capacity and two frames in flight. Uploads larger than the
//! ring travel through a dedicated staging buffer freed on completion.

use std::collections::VecDeque;

use ash::vk::{self, Handle};
use gpu_allocator::{
    MemoryLocation,
    vulkan::{Allocation, AllocationCreateDesc, AllocationScheme},
};

use crate::buffer::{Buffer, BufferUsage, Memory};
use crate::context::Context;
use crate::error::{Error, Result};

/// Default ring capacity: enough for a full window of glyph and image
/// uploads several times over, small enough to stay resident.
const DEFAULT_CAPACITY: u64 = 4 * 1024 * 1024;
/// Staging offsets align to 16 bytes, covering every texel size ember uses.
const ALIGNMENT: u64 = 16;

/// A snapshot of staging ring occupancy and traffic.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StagingStats {
    /// Ring capacity in bytes.
    pub capacity: u64,
    /// Bytes occupied in the current ring pass.
    pub used: u64,
    /// Copies submitted but not yet completed.
    pub pending_batches: usize,
    /// Cumulative copy submissions.
    pub uploads: u64,
    /// Cumulative bytes copied to GPU resources.
    pub bytes_uploaded: u64,
    /// Times the ring wrapped around.
    pub wraps: u64,
    /// Times an allocation waited for in-flight copies.
    pub stalls: u64,
}

/// One staged region, ready to be copied by the ring.
#[derive(Clone, Copy, Debug)]
pub struct Staged {
    buffer: vk::Buffer,
    offset: u64,
    size: u64,
}

/// An in-flight copy: its recorder, its fence, and any dedicated staging
/// buffer that must be freed once the GPU is done with it.
struct Batch {
    buffer: vk::CommandBuffer,
    fence: vk::Fence,
    dedicated: Option<(vk::Buffer, Allocation)>,
}

/// Asynchronous upload machinery shared by buffers and textures.
///
/// The ring submits on the context's queue, so copies issued before a frame
/// submit are guaranteed to complete before that frame's draws sample the
/// destination. Keep the ring on the same thread as the context.
pub struct StagingRing {
    context: Context,
    buffer: vk::Buffer,
    allocation: Option<Allocation>,
    capacity: u64,
    head: u64,
    pool: vk::CommandPool,
    idle_buffers: Vec<vk::CommandBuffer>,
    idle_fences: Vec<vk::Fence>,
    pending: VecDeque<Batch>,
    stats: StagingStats,
}

impl StagingRing {
    /// Creates a ring with the default 4 MiB capacity.
    ///
    /// # Errors
    ///
    /// Returns an error when the staging buffer or command pool cannot be
    /// created.
    pub fn new(context: &Context) -> Result<Self> {
        Self::with_capacity(context, DEFAULT_CAPACITY)
    }

    /// Creates a ring with an explicit byte budget.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidSize`] for a zero capacity, or an error when
    /// the staging buffer or command pool cannot be created.
    pub fn with_capacity(context: &Context, capacity: u64) -> Result<Self> {
        if capacity == 0 {
            return Err(Error::InvalidSize);
        }
        let mut ring = Self {
            context: context.clone(),
            buffer: vk::Buffer::null(),
            allocation: None,
            capacity,
            head: 0,
            pool: vk::CommandPool::null(),
            idle_buffers: Vec::new(),
            idle_fences: Vec::new(),
            pending: VecDeque::new(),
            stats: StagingStats {
                capacity,
                ..StagingStats::default()
            },
        };
        // From here on, `Drop` cleans up any partially built state on error.
        ring.init()?;
        Ok(ring)
    }

    fn init(&mut self) -> Result<()> {
        let device = self.context.device();
        let create_info = vk::BufferCreateInfo::default()
            .size(self.capacity)
            .usage(vk::BufferUsageFlags::TRANSFER_SRC)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        // SAFETY: the create info is valid for this device.
        self.buffer = unsafe { device.create_buffer(&create_info, None) }?;
        // SAFETY: the buffer belongs to this device.
        let requirements = unsafe { device.get_buffer_memory_requirements(self.buffer) };
        self.allocation = Some(self.context.with_allocator(|allocator| {
            allocator
                .allocate(&AllocationCreateDesc {
                    name: "ember staging ring",
                    requirements,
                    location: MemoryLocation::CpuToGpu,
                    linear: true,
                    allocation_scheme: AllocationScheme::GpuAllocatorManaged,
                })
                .map_err(Error::Allocation)
        })?);
        let allocation = self
            .allocation
            .as_ref()
            .expect("allocation was just created");
        // SAFETY: the allocation satisfies the buffer's memory requirements.
        unsafe {
            device.bind_buffer_memory(self.buffer, allocation.memory(), allocation.offset())
        }?;
        let pool_info = vk::CommandPoolCreateInfo::default()
            .queue_family_index(self.context.queue_family())
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
        // SAFETY: the queue family index was advertised by the device.
        self.pool = unsafe { device.create_command_pool(&pool_info, None) }?;
        Ok(())
    }

    /// The ring's byte budget.
    #[must_use]
    pub fn capacity(&self) -> u64 {
        self.capacity
    }

    /// A snapshot of occupancy and traffic.
    #[must_use]
    pub fn stats(&self) -> StagingStats {
        let mut stats = self.stats;
        stats.pending_batches = self.pending.len();
        stats.used = self.head;
        stats
    }

    /// Copies `data` into the ring and returns the staged region.
    ///
    /// Use [`StagingRing::upload_buffer`] or [`StagingRing::upload_image`]
    /// for data larger than the ring; `stage` itself rejects it.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidSize`] for empty or oversized data, or an
    /// error when waiting for in-flight copies fails.
    ///
    /// # Panics
    ///
    /// Panics if the ring's allocation is missing, which cannot happen after
    /// successful construction.
    pub fn stage(&mut self, data: &[u8]) -> Result<Staged> {
        let size = data.len() as u64;
        if size == 0 || size > self.capacity {
            return Err(Error::InvalidSize);
        }
        self.prune();
        let mut start = self.head.next_multiple_of(ALIGNMENT);
        if start + size > self.capacity {
            // Bump allocation never overlaps within one pass, so waiting for
            // every pending copy makes the whole ring reusable.
            self.drain()?;
            self.stats.wraps += 1;
            self.stats.stalls += 1;
            start = 0;
        }
        let allocation = self.allocation.as_ref().expect("ring owns its allocation");
        let base = allocation
            .mapped_ptr()
            .ok_or(Error::NotHostVisible)?
            .cast::<u8>()
            .as_ptr();
        // SAFETY: the region was bounds-checked against the ring capacity and
        // no pending copy covers it; the memory is host-coherent.
        let offset = usize::try_from(start).map_err(|_| Error::OutOfBounds)?;
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), base.add(offset), data.len()) };
        self.head = start + size;
        Ok(Staged {
            buffer: self.buffer,
            offset: start,
            size,
        })
    }

    /// Copies a staged region into `dst` at `dst_offset`, asynchronously.
    ///
    /// # Errors
    ///
    /// Returns an error when the copy cannot be recorded or submitted.
    pub fn copy_to_buffer(
        &mut self,
        staged: Staged,
        dst: vk::Buffer,
        dst_offset: u64,
    ) -> Result<()> {
        let (command_buffer, fence) = self.begin_batch()?;
        self.record_copy_to_buffer(command_buffer, staged, dst, dst_offset)?;
        self.submit(command_buffer, fence, None, staged.size)
    }

    /// Copies a staged region into a 2D image, leaving it shader-readable.
    ///
    /// The image may be in any layout; its previous contents are discarded.
    ///
    /// # Errors
    ///
    /// Returns an error when the copy cannot be recorded or submitted.
    pub fn copy_to_image(
        &mut self,
        staged: Staged,
        dst: vk::Image,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let (command_buffer, fence) = self.begin_batch()?;
        self.record_copy_to_image(command_buffer, staged, dst, width, height)?;
        self.submit(command_buffer, fence, None, staged.size)
    }

    /// Uploads `data` into `dst` at `dst_offset`, asynchronously.
    ///
    /// Data larger than the ring travels through a dedicated staging buffer
    /// that is freed once the copy completes.
    ///
    /// # Errors
    ///
    /// Returns an error when staging, recording, or submission fails.
    pub fn upload_buffer(&mut self, dst: vk::Buffer, dst_offset: u64, data: &[u8]) -> Result<()> {
        if data.len() as u64 <= self.capacity {
            let staged = self.stage(data)?;
            return self.copy_to_buffer(staged, dst, dst_offset);
        }
        let (buffer, allocation, staged) = self.stage_dedicated(data)?;
        let (command_buffer, fence) = self.begin_batch()?;
        if let Err(error) = self.record_copy_to_buffer(command_buffer, staged, dst, dst_offset) {
            self.abort_batch(command_buffer, fence, buffer, allocation);
            return Err(error);
        }
        self.submit(
            command_buffer,
            fence,
            Some((buffer, allocation)),
            staged.size,
        )
    }

    /// Uploads a full 2D image from tightly packed rows, leaving it
    /// shader-readable.
    ///
    /// # Errors
    ///
    /// Returns an error when staging, recording, or submission fails.
    pub fn upload_image(
        &mut self,
        dst: vk::Image,
        width: u32,
        height: u32,
        data: &[u8],
    ) -> Result<()> {
        if data.len() as u64 <= self.capacity {
            let staged = self.stage(data)?;
            return self.copy_to_image(staged, dst, width, height);
        }
        let (buffer, allocation, staged) = self.stage_dedicated(data)?;
        let (command_buffer, fence) = self.begin_batch()?;
        if let Err(error) = self.record_copy_to_image(command_buffer, staged, dst, width, height) {
            self.abort_batch(command_buffer, fence, buffer, allocation);
            return Err(error);
        }
        self.submit(
            command_buffer,
            fence,
            Some((buffer, allocation)),
            staged.size,
        )
    }

    /// Uploads tightly packed rows into a sub-rectangle of a 2D image, leaving
    /// it shader-readable and preserving the surrounding texels.
    ///
    /// The image must already be shader-readable (for example after a full
    /// [`Self::upload_image`]); a fresh undefined image must be initialized with
    /// a full upload first. This is the incremental path for glyph atlases.
    ///
    /// # Errors
    ///
    /// Returns an error when staging, recording, or submission fails.
    pub fn upload_image_region(
        &mut self,
        dst: vk::Image,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        data: &[u8],
    ) -> Result<()> {
        if data.len() as u64 <= self.capacity {
            let staged = self.stage(data)?;
            return self.copy_to_image_region(staged, dst, x, y, width, height);
        }
        let (buffer, allocation, staged) = self.stage_dedicated(data)?;
        let (command_buffer, fence) = self.begin_batch()?;
        if let Err(error) =
            self.record_copy_to_image_region(command_buffer, staged, dst, x, y, width, height)
        {
            self.abort_batch(command_buffer, fence, buffer, allocation);
            return Err(error);
        }
        self.submit(
            command_buffer,
            fence,
            Some((buffer, allocation)),
            staged.size,
        )
    }

    /// Copies a staged region into a sub-rectangle of a shader-readable 2D
    /// image, preserving the surrounding texels.
    ///
    /// # Errors
    ///
    /// Returns an error when the copy cannot be recorded or submitted.
    pub fn copy_to_image_region(
        &mut self,
        staged: Staged,
        dst: vk::Image,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let (command_buffer, fence) = self.begin_batch()?;
        self.record_copy_to_image_region(command_buffer, staged, dst, x, y, width, height)?;
        self.submit(command_buffer, fence, None, staged.size)
    }

    /// Copies a shader-readable 2D image into `dst` for CPU readback.
    ///
    /// The image is returned to `SHADER_READ_ONLY_OPTIMAL` afterwards, so a
    /// retained frame can be read repeatedly and repainted with damage after
    /// a readback. Wait for the copy with [`StagingRing::wait_idle`] before
    /// reading the destination.
    ///
    /// # Errors
    ///
    /// Returns an error when the copy cannot be recorded or submitted.
    pub fn copy_image_to_buffer(
        &mut self,
        src: vk::Image,
        width: u32,
        height: u32,
        dst: vk::Buffer,
    ) -> Result<()> {
        let (command_buffer, fence) = self.begin_batch()?;
        let device = self.context.device();
        // SAFETY: the command buffer is recording; the image belongs to this
        // device and is shader-readable per the method contract.
        unsafe {
            device.begin_command_buffer(
                command_buffer,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            image_barrier(
                device,
                command_buffer,
                src,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::PipelineStageFlags::TRANSFER,
                vk::AccessFlags::SHADER_READ,
                vk::AccessFlags::TRANSFER_READ,
            );
            let region = vk::BufferImageCopy::default()
                .buffer_offset(0)
                .image_subresource(color_subresource())
                .image_extent(vk::Extent3D {
                    width,
                    height,
                    depth: 1,
                });
            device.cmd_copy_image_to_buffer(
                command_buffer,
                src,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                dst,
                &[region],
            );
            // Return the source to shader-readable so retained frames stay
            // repaintable after a readback.
            image_barrier(
                device,
                command_buffer,
                src,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::AccessFlags::TRANSFER_READ,
                vk::AccessFlags::SHADER_READ,
            );
            device.end_command_buffer(command_buffer)?;
        }
        self.submit(command_buffer, fence, None, 0)
    }

    /// Copies between two buffers asynchronously (e.g. device → readback).
    ///
    /// Wait with [`StagingRing::wait_idle`] before reading a host-visible
    /// destination.
    ///
    /// # Errors
    ///
    /// Returns an error when the copy cannot be recorded or submitted.
    pub fn copy_buffer(
        &mut self,
        src: vk::Buffer,
        src_offset: u64,
        dst: vk::Buffer,
        dst_offset: u64,
        size: u64,
    ) -> Result<()> {
        if size == 0 {
            return Err(Error::InvalidSize);
        }
        let (command_buffer, fence) = self.begin_batch()?;
        let device = self.context.device();
        let region = vk::BufferCopy::default()
            .src_offset(src_offset)
            .dst_offset(dst_offset)
            .size(size);
        // SAFETY: the command buffer is idle and both buffers belong to this
        // device; the caller owns the ranges.
        unsafe {
            device.begin_command_buffer(
                command_buffer,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            device.cmd_copy_buffer(command_buffer, src, dst, &[region]);
            device.end_command_buffer(command_buffer)?;
        }
        self.submit(command_buffer, fence, None, 0)
    }

    /// Waits for every in-flight copy and recycles its resources.
    ///
    /// # Errors
    ///
    /// Returns an error when waiting for a copy's fence fails.
    pub fn wait_idle(&mut self) -> Result<()> {
        self.drain()
    }

    /// Stages oversized data into a dedicated host-visible buffer.
    fn stage_dedicated(&mut self, data: &[u8]) -> Result<(vk::Buffer, Allocation, Staged)> {
        let mut buffer = Buffer::new(
            &self.context,
            data.len() as u64,
            BufferUsage::TRANSFER_SRC,
            Memory::Upload,
        )?;
        buffer.write(0, data)?;
        let size = data.len() as u64;
        let (handle, allocation) = buffer.into_parts();
        Ok((
            handle,
            allocation,
            Staged {
                buffer: handle,
                offset: 0,
                size,
            },
        ))
    }

    fn record_copy_to_buffer(
        &self,
        command_buffer: vk::CommandBuffer,
        staged: Staged,
        dst: vk::Buffer,
        dst_offset: u64,
    ) -> Result<()> {
        let device = self.context.device();
        let region = vk::BufferCopy::default()
            .src_offset(staged.offset)
            .dst_offset(dst_offset)
            .size(staged.size);
        // SAFETY: the command buffer is idle and both buffers belong to this
        // device; the staged region was bounds-checked by `stage`.
        unsafe {
            device.begin_command_buffer(
                command_buffer,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            device.cmd_copy_buffer(command_buffer, staged.buffer, dst, &[region]);
            device.end_command_buffer(command_buffer)?;
        }
        Ok(())
    }

    fn record_copy_to_image(
        &self,
        command_buffer: vk::CommandBuffer,
        staged: Staged,
        dst: vk::Image,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let device = self.context.device();
        // SAFETY: the command buffer is idle; the image belongs to this
        // device. The barriers discard old contents and publish the copy to
        // fragment sampling.
        unsafe {
            device.begin_command_buffer(
                command_buffer,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            image_barrier(
                device,
                command_buffer,
                dst,
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::PipelineStageFlags::TRANSFER,
                vk::AccessFlags::empty(),
                vk::AccessFlags::TRANSFER_WRITE,
            );
            let region = vk::BufferImageCopy::default()
                .buffer_offset(staged.offset)
                .image_subresource(color_subresource())
                .image_extent(vk::Extent3D {
                    width,
                    height,
                    depth: 1,
                });
            device.cmd_copy_buffer_to_image(
                command_buffer,
                staged.buffer,
                dst,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[region],
            );
            image_barrier(
                device,
                command_buffer,
                dst,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::AccessFlags::TRANSFER_WRITE,
                vk::AccessFlags::SHADER_READ,
            );
            device.end_command_buffer(command_buffer)?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn record_copy_to_image_region(
        &self,
        command_buffer: vk::CommandBuffer,
        staged: Staged,
        dst: vk::Image,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let device = self.context.device();
        // SAFETY: the command buffer is idle; the image belongs to this device
        // and is shader-readable per the method contract. The barriers preserve
        // the surrounding texels and publish the copied region to sampling.
        unsafe {
            device.begin_command_buffer(
                command_buffer,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            image_barrier(
                device,
                command_buffer,
                dst,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::PipelineStageFlags::TRANSFER,
                vk::AccessFlags::SHADER_READ,
                vk::AccessFlags::TRANSFER_WRITE,
            );
            let region = vk::BufferImageCopy::default()
                .buffer_offset(staged.offset)
                .image_subresource(color_subresource())
                .image_offset(vk::Offset3D {
                    x: i32::try_from(x).unwrap_or(i32::MAX),
                    y: i32::try_from(y).unwrap_or(i32::MAX),
                    z: 0,
                })
                .image_extent(vk::Extent3D {
                    width,
                    height,
                    depth: 1,
                });
            device.cmd_copy_buffer_to_image(
                command_buffer,
                staged.buffer,
                dst,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[region],
            );
            image_barrier(
                device,
                command_buffer,
                dst,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::AccessFlags::TRANSFER_WRITE,
                vk::AccessFlags::SHADER_READ,
            );
            device.end_command_buffer(command_buffer)?;
        }
        Ok(())
    }

    fn begin_batch(&mut self) -> Result<(vk::CommandBuffer, vk::Fence)> {
        let device = self.context.device();
        let command_buffer = if let Some(command_buffer) = self.idle_buffers.pop() {
            command_buffer
        } else {
            let allocate = vk::CommandBufferAllocateInfo::default()
                .command_pool(self.pool)
                .level(vk::CommandBufferLevel::PRIMARY)
                .command_buffer_count(1);
            // SAFETY: the pool belongs to this device.
            unsafe { device.allocate_command_buffers(&allocate) }?[0]
        };
        let fence = if let Some(fence) = self.idle_fences.pop() {
            fence
        } else {
            // SAFETY: a default unsignaled fence is valid.
            unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None) }?
        };
        Ok((command_buffer, fence))
    }

    fn submit(
        &mut self,
        command_buffer: vk::CommandBuffer,
        fence: vk::Fence,
        dedicated: Option<(vk::Buffer, Allocation)>,
        bytes: u64,
    ) -> Result<()> {
        let command_buffers = [command_buffer];
        let submits = [vk::SubmitInfo::default().command_buffers(&command_buffers)];
        // SAFETY: the command buffer was recorded and ended; the fence is
        // unsignaled and owned by this batch.
        unsafe {
            self.context
                .device()
                .queue_submit(self.context.queue(), &submits, fence)
        }?;
        self.pending.push_back(Batch {
            buffer: command_buffer,
            fence,
            dedicated,
        });
        self.stats.uploads += 1;
        self.stats.bytes_uploaded += bytes;
        Ok(())
    }

    /// Frees a dedicated staging buffer when recording failed before submit.
    fn abort_batch(
        &mut self,
        command_buffer: vk::CommandBuffer,
        fence: vk::Fence,
        buffer: vk::Buffer,
        allocation: Allocation,
    ) {
        // SAFETY: nothing was submitted; the recorder and fence are idle.
        unsafe {
            let device = self.context.device();
            let _ =
                device.reset_command_buffer(command_buffer, vk::CommandBufferResetFlags::empty());
            device.destroy_buffer(buffer, None);
        }
        let _ = self
            .context
            .with_allocator(|allocator| allocator.free(allocation).map_err(Error::Allocation));
        self.idle_buffers.push(command_buffer);
        self.idle_fences.push(fence);
    }

    /// Recycles completed batches without blocking.
    fn prune(&mut self) {
        while let Some(batch) = self.pending.front() {
            // SAFETY: the fence belongs to this device; a zero timeout only
            // queries completion.
            let complete = unsafe {
                self.context
                    .device()
                    .wait_for_fences(&[batch.fence], true, 0)
            }
            .is_ok();
            if !complete {
                break;
            }
            let batch = self.pending.pop_front().expect("front was just inspected");
            self.recycle(batch);
        }
    }

    /// Waits for every pending batch and recycles it.
    fn drain(&mut self) -> Result<()> {
        let mut result = Ok(());
        while let Some(batch) = self.pending.pop_front() {
            // SAFETY: the fence belongs to this device and was submitted.
            let waited = unsafe {
                self.context
                    .device()
                    .wait_for_fences(&[batch.fence], true, u64::MAX)
            };
            if let Err(error) = waited {
                result = Err(error.into());
            }
            self.recycle(batch);
        }
        result
    }

    fn recycle(&mut self, batch: Batch) {
        // SAFETY: the batch's copy completed, so its recorder and fence are
        // idle and any dedicated staging buffer is no longer read by the GPU.
        unsafe {
            let device = self.context.device();
            let _ = device.reset_fences(&[batch.fence]);
            let _ = device.reset_command_buffer(batch.buffer, vk::CommandBufferResetFlags::empty());
            if let Some((buffer, allocation)) = batch.dedicated {
                device.destroy_buffer(buffer, None);
                let _ = self.context.with_allocator(|allocator| {
                    allocator.free(allocation).map_err(Error::Allocation)
                });
            }
        }
        self.idle_buffers.push(batch.buffer);
        self.idle_fences.push(batch.fence);
    }
}

impl Drop for StagingRing {
    fn drop(&mut self) {
        let _ = self.drain();
        // SAFETY: every handle below belongs to this device (or is null);
        // draining first made all recorders and fences idle.
        unsafe {
            let device = self.context.device();
            for &fence in &self.idle_fences {
                device.destroy_fence(fence, None);
            }
            if !self.pool.is_null() {
                device.destroy_command_pool(self.pool, None);
            }
            if !self.buffer.is_null() {
                device.destroy_buffer(self.buffer, None);
            }
        }
        if let Some(allocation) = self.allocation.take() {
            let _ = self
                .context
                .with_allocator(|allocator| allocator.free(allocation).map_err(Error::Allocation));
        }
    }
}

/// The color subresource of a single-mip, single-layer 2D image.
fn color_subresource() -> vk::ImageSubresourceLayers {
    vk::ImageSubresourceLayers::default()
        .aspect_mask(vk::ImageAspectFlags::COLOR)
        .mip_level(0)
        .base_array_layer(0)
        .layer_count(1)
}

/// Records one image layout transition for a single-mip, single-layer image.
#[allow(clippy::too_many_arguments)]
unsafe fn image_barrier(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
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
    // SAFETY: the caller guarantees the command buffer is recording and the
    // image belongs to this device.
    unsafe {
        device.cmd_pipeline_barrier(
            command_buffer,
            src_stage,
            dst_stage,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &barriers,
        );
    }
}
