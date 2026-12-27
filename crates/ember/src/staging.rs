//! A fenced staging ring for asynchronous CPU → GPU uploads.
//!
//! Bytes are allocated in a circular persistently mapped host-visible buffer
//! and copied by command buffers the ring submits (or records inline via
//! [`StagingRing::record_batch_into`]). Each in-flight batch records its
//! monotonic end offset in the ring; completed batches advance `tail`
//! incrementally in `prune()`, so the ring reclaims space without stalling the
//! CPU for unrelated newer copies. Uploads larger than the ring travel through
//! a dedicated staging buffer freed on completion.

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

/// An in-flight copy batch: its recorder, its fence, the monotonic ring offset
/// up to which its staged bytes extend, and any dedicated staging buffers that
/// must stay alive until the GPU finishes reading them.
struct Batch {
    buffer: vk::CommandBuffer,
    fence: vk::Fence,
    ring_end: u64,
    dedicated: Vec<Buffer>,
}

/// One deferred copy queued while batched mode is active.
enum QueuedCopy {
    Buffer {
        staged: Staged,
        dst: vk::Buffer,
        dst_offset: u64,
    },
    Image {
        staged: Staged,
        dst: vk::Image,
        width: u32,
        height: u32,
    },
    ImageRegion {
        staged: Staged,
        dst: vk::Image,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    },
    ImageLayoutTransition {
        image: vk::Image,
        old_layout: vk::ImageLayout,
        new_layout: vk::ImageLayout,
    },
}

/// Asynchronous upload machinery shared by buffers and textures.
///
/// The ring submits on the context's queue, so copies issued before a frame
/// submit are guaranteed to complete before that frame's draws sample the
/// destination. Call [`Self::set_batched`] to accumulate multiple uploads and
/// either submit them in one [`Self::flush_batch`] or record them directly into
/// a frame's command buffer via [`Self::record_batch_into`]. Keep the ring on
/// the same thread as the context.
pub struct StagingRing {
    context: Context,
    buffer: vk::Buffer,
    allocation: Option<Allocation>,
    capacity: u64,
    /// Monotonic write cursor (total ring bytes advanced so far).
    head: u64,
    /// Monotonic read/reclaim cursor (advanced as pending batches complete).
    tail: u64,
    pool: vk::CommandPool,
    idle_buffers: Vec<vk::CommandBuffer>,
    idle_fences: Vec<vk::Fence>,
    pending: VecDeque<Batch>,
    batched: bool,
    queued: Vec<QueuedCopy>,
    queued_dedicated: Vec<Buffer>,
    queued_bytes: u64,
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
            tail: 0,
            pool: vk::CommandPool::null(),
            idle_buffers: Vec::new(),
            idle_fences: Vec::new(),
            pending: VecDeque::new(),
            batched: false,
            queued: Vec::new(),
            queued_dedicated: Vec::new(),
            queued_bytes: 0,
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
        stats.used = self.head - self.tail;
        stats
    }

    /// Enables or disables deferred batch recording.
    ///
    /// While enabled, upload calls stage bytes and queue their copy commands
    /// instead of submitting a command buffer per call. Flush the accumulated
    /// batch with [`Self::flush_batch`] or record it straight into a frame
    /// command buffer with [`Self::record_batch_into`].
    pub fn set_batched(&mut self, batched: bool) {
        self.batched = batched;
    }

    /// Returns whether deferred copies are queued and waiting to be recorded
    /// or flushed.
    #[must_use]
    pub fn has_queued(&self) -> bool {
        !self.queued.is_empty()
    }

    /// Resets the ring's bump cursor to the start of the buffer.
    ///
    /// Use this for a per-frame-slot ring after waiting on that slot's fence,
    /// so every frame reuses the ring from offset 0 without wrapping. Any
    /// internally submitted batches are drained first.
    ///
    /// # Errors
    ///
    /// Returns an error when waiting for an internally submitted batch fails.
    pub fn reset_head(&mut self) -> Result<()> {
        if !self.pending.is_empty() {
            self.drain()?;
        }
        self.head = 0;
        self.tail = 0;
        Ok(())
    }

    /// Submits all queued deferred copies in a single command buffer.
    ///
    /// No-op when no copies are queued.
    ///
    /// # Errors
    ///
    /// Returns an error when recording or submission fails.
    pub fn flush_batch(&mut self) -> Result<()> {
        if self.queued.is_empty() {
            return Ok(());
        }
        let (command_buffer, fence) = self.begin_batch()?;
        let device = self.context.device();
        // SAFETY: the command buffer is idle and belongs to this device.
        let begin_result = unsafe {
            device.begin_command_buffer(
                command_buffer,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )
        };
        if let Err(error) = begin_result {
            self.idle_buffers.push(command_buffer);
            self.idle_fences.push(fence);
            return Err(error.into());
        }
        let bytes = self.queued_bytes;
        let dedicated = core::mem::take(&mut self.queued_dedicated);
        // SAFETY: `command_buffer` was just begun above.
        unsafe { self.emit_queued(command_buffer) };
        self.queued.clear();
        self.queued_bytes = 0;
        // SAFETY: `command_buffer` is recording and no render pass is open.
        if let Err(error) = unsafe { device.end_command_buffer(command_buffer) } {
            self.abort_batch(command_buffer, fence, dedicated);
            return Err(error.into());
        }
        self.submit(command_buffer, fence, dedicated, bytes)
    }

    /// Records all queued deferred copies directly into an already-begun
    /// `command_buffer` (outside any render pass), avoiding an extra queue
    /// submit.
    ///
    /// Returns any dedicated staging buffers created for oversized uploads in
    /// this batch; the caller must keep them alive until `command_buffer` has
    /// finished executing on the GPU.
    ///
    /// # Safety
    ///
    /// `command_buffer` must belong to this ring's device, be in the recording
    /// state outside any render pass, and execute on the context's queue before
    /// the ring's staged bytes are overwritten (for example, by resetting the
    /// ring only after the command buffer's fence completes).
    pub unsafe fn record_batch_into(&mut self, command_buffer: vk::CommandBuffer) -> Vec<Buffer> {
        if self.queued.is_empty() {
            return Vec::new();
        }
        // SAFETY: caller guarantees `command_buffer` is recording outside a
        // render pass and belongs to this device.
        unsafe { self.emit_queued(command_buffer) };
        self.stats.uploads += 1;
        self.stats.bytes_uploaded += self.queued_bytes;
        self.queued.clear();
        self.queued_bytes = 0;
        core::mem::take(&mut self.queued_dedicated)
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
        let phys_head = self.head % self.capacity;
        let aligned_phys = phys_head.next_multiple_of(ALIGNMENT);
        let (phys_start, needed, crossed_end) = if aligned_phys + size <= self.capacity {
            let pad = aligned_phys - phys_head;
            (aligned_phys, pad + size, phys_head == 0 && self.head > 0)
        } else {
            // Skip the tail of the physical buffer so this allocation stays
            // contiguous starting at offset 0.
            let pad = self.capacity - phys_head;
            (0, pad + size, true)
        };
        let mut stalled = false;
        while (self.head - self.tail) + needed > self.capacity {
            if !self.pending.is_empty() {
                if !stalled {
                    self.stats.stalls += 1;
                    stalled = true;
                }
                self.wait_oldest()?;
            } else if !self.queued.is_empty() {
                // Deferred copies occupy the ring; submit them once so we can
                // wait for the oldest batch instead of overwriting them.
                self.flush_batch()?;
            } else {
                // Unsubmitted `stage()`-only usage: nothing is pending on GPU.
                self.tail = self.head;
                break;
            }
        }
        if crossed_end {
            self.stats.wraps += 1;
        }
        let allocation = self.allocation.as_ref().expect("ring owns its allocation");
        let base = allocation
            .mapped_ptr()
            .ok_or(Error::NotHostVisible)?
            .cast::<u8>()
            .as_ptr();
        // SAFETY: `[phys_start, phys_start + size)` is within `capacity` and
        // disjoint from every pending batch's `[tail, head)` range; the memory
        // is host-coherent.
        let offset = usize::try_from(phys_start).map_err(|_| Error::OutOfBounds)?;
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), base.add(offset), data.len()) };
        self.head += needed;
        Ok(Staged {
            buffer: self.buffer,
            offset: phys_start,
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
        if self.batched {
            self.queued.push(QueuedCopy::Buffer {
                staged,
                dst,
                dst_offset,
            });
            self.queued_bytes += staged.size;
            return Ok(());
        }
        let (command_buffer, fence) = self.begin_batch()?;
        self.record_copy_to_buffer(command_buffer, staged, dst, dst_offset)?;
        self.submit(command_buffer, fence, Vec::new(), staged.size)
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
        if self.batched {
            self.queued.push(QueuedCopy::Image {
                staged,
                dst,
                width,
                height,
            });
            self.queued_bytes += staged.size;
            return Ok(());
        }
        let (command_buffer, fence) = self.begin_batch()?;
        self.record_copy_to_image(command_buffer, staged, dst, width, height)?;
        self.submit(command_buffer, fence, Vec::new(), staged.size)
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
        let (buffer, staged) = self.stage_dedicated(data)?;
        if self.batched {
            self.queued_dedicated.push(buffer);
            self.queued.push(QueuedCopy::Buffer {
                staged,
                dst,
                dst_offset,
            });
            self.queued_bytes += staged.size;
            return Ok(());
        }
        let (command_buffer, fence) = self.begin_batch()?;
        if let Err(error) = self.record_copy_to_buffer(command_buffer, staged, dst, dst_offset) {
            self.abort_batch(command_buffer, fence, vec![buffer]);
            return Err(error);
        }
        self.submit(command_buffer, fence, vec![buffer], staged.size)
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
        let (buffer, staged) = self.stage_dedicated(data)?;
        if self.batched {
            self.queued_dedicated.push(buffer);
            self.queued.push(QueuedCopy::Image {
                staged,
                dst,
                width,
                height,
            });
            self.queued_bytes += staged.size;
            return Ok(());
        }
        let (command_buffer, fence) = self.begin_batch()?;
        if let Err(error) = self.record_copy_to_image(command_buffer, staged, dst, width, height) {
            self.abort_batch(command_buffer, fence, vec![buffer]);
            return Err(error);
        }
        self.submit(command_buffer, fence, vec![buffer], staged.size)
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
        let (buffer, staged) = self.stage_dedicated(data)?;
        if self.batched {
            self.queued_dedicated.push(buffer);
            self.queued.push(QueuedCopy::ImageRegion {
                staged,
                dst,
                x,
                y,
                width,
                height,
            });
            self.queued_bytes += staged.size;
            return Ok(());
        }
        let (command_buffer, fence) = self.begin_batch()?;
        if let Err(error) =
            self.record_copy_to_image_region(command_buffer, staged, dst, x, y, width, height)
        {
            self.abort_batch(command_buffer, fence, vec![buffer]);
            return Err(error);
        }
        self.submit(command_buffer, fence, vec![buffer], staged.size)
    }

    /// Uploads a sub-rectangle from a strided CPU buffer into a 2D image,
    /// leaving it shader-readable.
    ///
    /// `data` starts at the first byte of the sub-rectangle (i.e. already
    /// offset to `(x, y)`), with `stride` bytes between consecutive source
    /// rows. When `full_discard` is `true`, the image may be in `UNDEFINED`
    /// layout and `(x, y, width, height)` must cover the entire image; when
    /// `false`, the image must already be `SHADER_READ_ONLY_OPTIMAL` and
    /// surrounding texels are preserved.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidSize`] for empty dimensions or a stride narrower
    /// than `row_bytes`, [`Error::SizeMismatch`] when `data` is shorter than
    /// required, or a staging/Vulkan error.
    #[allow(clippy::too_many_arguments)]
    pub fn upload_image_strided_region(
        &mut self,
        dst: vk::Image,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        bytes_per_texel: u64,
        data: &[u8],
        stride: u32,
        full_discard: bool,
    ) -> Result<()> {
        if width == 0 || height == 0 {
            return Err(Error::InvalidSize);
        }
        let row_bytes_u64 = u64::from(width)
            .checked_mul(bytes_per_texel)
            .ok_or(Error::InvalidSize)?;
        let row_bytes = usize::try_from(row_bytes_u64).map_err(|_| Error::InvalidSize)?;
        let stride_usize = usize::try_from(stride).map_err(|_| Error::InvalidSize)?;
        let rows = usize::try_from(height).map_err(|_| Error::InvalidSize)?;
        if stride_usize < row_bytes {
            return Err(Error::InvalidSize);
        }
        let required = (rows - 1)
            .checked_mul(stride_usize)
            .and_then(|offset| offset.checked_add(row_bytes))
            .ok_or(Error::InvalidSize)?;
        if data.len() < required {
            return Err(Error::SizeMismatch);
        }
        let (dedicated, staged) = self.stage_strided(data, row_bytes, stride_usize, rows)?;
        if self.batched {
            if let Some(buffer) = dedicated {
                self.queued_dedicated.push(buffer);
            }
            if full_discard {
                self.queued.push(QueuedCopy::Image {
                    staged,
                    dst,
                    width,
                    height,
                });
            } else {
                self.queued.push(QueuedCopy::ImageRegion {
                    staged,
                    dst,
                    x,
                    y,
                    width,
                    height,
                });
            }
            self.queued_bytes += staged.size;
            return Ok(());
        }
        let dedicated_vec = dedicated.into_iter().collect::<Vec<_>>();
        let (command_buffer, fence) = self.begin_batch()?;
        let recorded = if full_discard {
            self.record_copy_to_image(command_buffer, staged, dst, width, height)
        } else {
            self.record_copy_to_image_region(command_buffer, staged, dst, x, y, width, height)
        };
        if let Err(error) = recorded {
            self.abort_batch(command_buffer, fence, dedicated_vec);
            return Err(error);
        }
        self.submit(command_buffer, fence, dedicated_vec, staged.size)
    }

    /// Transitions a 2D color image between two layouts, either queued in the
    /// active batch or submitted immediately.
    ///
    /// Useful for publishing an imported external image (such as a DMA-BUF)
    /// into `SHADER_READ_ONLY_OPTIMAL` before sampling.
    ///
    /// # Errors
    ///
    /// Returns an error when recording or submission fails.
    pub fn transition_image_layout(
        &mut self,
        image: vk::Image,
        old_layout: vk::ImageLayout,
        new_layout: vk::ImageLayout,
    ) -> Result<()> {
        if self.batched {
            self.queued.push(QueuedCopy::ImageLayoutTransition {
                image,
                old_layout,
                new_layout,
            });
            return Ok(());
        }
        let (command_buffer, fence) = self.begin_batch()?;
        let device = self.context.device();
        // SAFETY: `command_buffer` is idle and `image` belongs to this device.
        let recorded = unsafe {
            device
                .begin_command_buffer(
                    command_buffer,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )
                .and_then(|()| {
                    record_generic_layout_transition(
                        device,
                        command_buffer,
                        image,
                        old_layout,
                        new_layout,
                    );
                    device.end_command_buffer(command_buffer)
                })
        };
        if let Err(error) = recorded {
            self.abort_batch(command_buffer, fence, Vec::new());
            return Err(error.into());
        }
        self.submit(command_buffer, fence, Vec::new(), 0)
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
        if self.batched {
            self.queued.push(QueuedCopy::ImageRegion {
                staged,
                dst,
                x,
                y,
                width,
                height,
            });
            self.queued_bytes += staged.size;
            return Ok(());
        }
        let (command_buffer, fence) = self.begin_batch()?;
        self.record_copy_to_image_region(command_buffer, staged, dst, x, y, width, height)?;
        self.submit(command_buffer, fence, Vec::new(), staged.size)
    }

    /// Copies a 2D image currently in `layout` into `dst` for CPU readback,
    /// returning it to `layout` afterwards.
    ///
    /// Wait for the copy with [`StagingRing::wait_idle`] before reading `dst`.
    ///
    /// # Errors
    ///
    /// Returns an error when the copy cannot be recorded or submitted.
    pub fn copy_image_to_buffer_with_layout(
        &mut self,
        src: vk::Image,
        layout: vk::ImageLayout,
        width: u32,
        height: u32,
        dst: vk::Buffer,
    ) -> Result<()> {
        let (command_buffer, fence) = self.begin_batch()?;
        let device = self.context.device();
        // SAFETY: the command buffer is recording; the image belongs to this
        // device and is in `layout` per the method contract.
        unsafe {
            device.begin_command_buffer(
                command_buffer,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            record_generic_layout_transition(
                device,
                command_buffer,
                src,
                layout,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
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
            record_generic_layout_transition(
                device,
                command_buffer,
                src,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                layout,
            );
            device.end_command_buffer(command_buffer)?;
        }
        self.submit(command_buffer, fence, Vec::new(), 0)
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
        self.submit(command_buffer, fence, Vec::new(), 0)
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
        self.submit(command_buffer, fence, Vec::new(), 0)
    }

    /// Waits for every in-flight copy and recycles its resources.
    ///
    /// Any queued deferred copies are flushed first so callers never observe
    /// unsubmitted work after waiting.
    ///
    /// # Errors
    ///
    /// Returns an error when flushing or waiting for a copy's fence fails.
    pub fn wait_idle(&mut self) -> Result<()> {
        if !self.queued.is_empty() {
            self.flush_batch()?;
        }
        self.drain()
    }

    /// Stages `rows` of `row_bytes` separated by `stride` bytes directly into
    /// the ring (or a dedicated upload buffer when oversized), avoiding an
    /// intermediate CPU pack buffer.
    fn stage_strided(
        &mut self,
        data: &[u8],
        row_bytes: usize,
        stride: usize,
        rows: usize,
    ) -> Result<(Option<Buffer>, Staged)> {
        let total_usize = row_bytes.checked_mul(rows).ok_or(Error::InvalidSize)?;
        let size = u64::try_from(total_usize).map_err(|_| Error::InvalidSize)?;
        if size == 0 {
            return Err(Error::InvalidSize);
        }
        if stride == row_bytes {
            let tight = &data[..total_usize];
            if size <= self.capacity {
                return Ok((None, self.stage(tight)?));
            }
            let (buffer, staged) = self.stage_dedicated(tight)?;
            return Ok((Some(buffer), staged));
        }
        if size <= self.capacity {
            let (phys_start, needed, crossed_end) = self.reserve_ring(size)?;
            if crossed_end {
                self.stats.wraps += 1;
            }
            let allocation = self.allocation.as_ref().expect("ring owns its allocation");
            let base = allocation
                .mapped_ptr()
                .ok_or(Error::NotHostVisible)?
                .cast::<u8>()
                .as_ptr();
            let offset = usize::try_from(phys_start).map_err(|_| Error::OutOfBounds)?;
            // SAFETY: `[phys_start, phys_start + size)` is within `capacity`
            // and disjoint from every pending batch's `[tail, head)` range.
            unsafe {
                let dst_base = base.add(offset);
                for row in 0..rows {
                    core::ptr::copy_nonoverlapping(
                        data.as_ptr().add(row * stride),
                        dst_base.add(row * row_bytes),
                        row_bytes,
                    );
                }
            }
            self.head += needed;
            return Ok((
                None,
                Staged {
                    buffer: self.buffer,
                    offset: phys_start,
                    size,
                },
            ));
        }
        let mut buffer = Buffer::new(
            &self.context,
            size,
            BufferUsage::TRANSFER_SRC,
            Memory::Upload,
        )?;
        for row in 0..rows {
            let dst_offset = (row * row_bytes) as u64;
            let src_start = row * stride;
            buffer.write(dst_offset, &data[src_start..src_start + row_bytes])?;
        }
        let handle = buffer.handle();
        Ok((
            Some(buffer),
            Staged {
                buffer: handle,
                offset: 0,
                size,
            },
        ))
    }

    /// Reserves a contiguous `size`-byte region in the ring, waiting on older
    /// batches if necessary. Returns `(phys_start, bytes_to_advance_head, crossed_end)`.
    fn reserve_ring(&mut self, size: u64) -> Result<(u64, u64, bool)> {
        self.prune();
        let phys_head = self.head % self.capacity;
        let aligned_phys = phys_head.next_multiple_of(ALIGNMENT);
        let (phys_start, needed, crossed_end) = if aligned_phys + size <= self.capacity {
            let pad = aligned_phys - phys_head;
            (aligned_phys, pad + size, phys_head == 0 && self.head > 0)
        } else {
            let pad = self.capacity - phys_head;
            (0, pad + size, true)
        };
        let mut stalled = false;
        while (self.head - self.tail) + needed > self.capacity {
            if !self.pending.is_empty() {
                if !stalled {
                    self.stats.stalls += 1;
                    stalled = true;
                }
                self.wait_oldest()?;
            } else if !self.queued.is_empty() {
                self.flush_batch()?;
            } else {
                self.tail = self.head;
                break;
            }
        }
        Ok((phys_start, needed, crossed_end))
    }

    /// Stages oversized data into a dedicated host-visible buffer.
    fn stage_dedicated(&mut self, data: &[u8]) -> Result<(Buffer, Staged)> {
        let mut buffer = Buffer::new(
            &self.context,
            data.len() as u64,
            BufferUsage::TRANSFER_SRC,
            Memory::Upload,
        )?;
        buffer.write(0, data)?;
        let size = data.len() as u64;
        let handle = buffer.handle();
        Ok((
            buffer,
            Staged {
                buffer: handle,
                offset: 0,
                size,
            },
        ))
    }

    /// Emits all queued copies into an already-begun command buffer, coalescing
    /// consecutive region uploads targeting the same image and source buffer.
    #[allow(clippy::too_many_lines)]
    unsafe fn emit_queued(&self, command_buffer: vk::CommandBuffer) {
        let device = self.context.device();
        let mut regions: Vec<vk::BufferImageCopy> = Vec::new();
        let mut index = 0;
        while index < self.queued.len() {
            match self.queued[index] {
                QueuedCopy::Buffer {
                    staged,
                    dst,
                    dst_offset,
                } => {
                    let region = vk::BufferCopy::default()
                        .src_offset(staged.offset)
                        .dst_offset(dst_offset)
                        .size(staged.size);
                    // SAFETY: `command_buffer` is recording and both buffers
                    // belong to this device.
                    unsafe {
                        device.cmd_copy_buffer(command_buffer, staged.buffer, dst, &[region]);
                    }
                    index += 1;
                }
                QueuedCopy::Image {
                    staged,
                    dst,
                    width,
                    height,
                } => {
                    // SAFETY: `command_buffer` is recording and `dst` belongs
                    // to this device.
                    unsafe {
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
                    }
                    index += 1;
                }
                QueuedCopy::ImageRegion {
                    staged,
                    dst,
                    x,
                    y,
                    width,
                    height,
                } => {
                    regions.clear();
                    regions.push(buffer_image_copy(staged.offset, x, y, width, height));
                    let src_buffer = staged.buffer;
                    index += 1;
                    // Coalesce consecutive region uploads to the same image and
                    // source buffer into one barrier pair and one copy command.
                    while let Some(&QueuedCopy::ImageRegion {
                        staged: next_staged,
                        dst: next_dst,
                        x: nx,
                        y: ny,
                        width: nw,
                        height: nh,
                    }) = self.queued.get(index)
                    {
                        if next_dst != dst || next_staged.buffer != src_buffer {
                            break;
                        }
                        regions.push(buffer_image_copy(next_staged.offset, nx, ny, nw, nh));
                        index += 1;
                    }
                    // SAFETY: `command_buffer` is recording and `dst` is
                    // shader-readable per the region-upload contract.
                    unsafe {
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
                        device.cmd_copy_buffer_to_image(
                            command_buffer,
                            src_buffer,
                            dst,
                            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                            &regions,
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
                    }
                }
                QueuedCopy::ImageLayoutTransition {
                    image,
                    old_layout,
                    new_layout,
                } => {
                    // SAFETY: `command_buffer` is recording and `image` belongs
                    // to this device.
                    unsafe {
                        record_generic_layout_transition(
                            device,
                            command_buffer,
                            image,
                            old_layout,
                            new_layout,
                        );
                    }
                    index += 1;
                }
            }
        }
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
        dedicated: Vec<Buffer>,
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
            ring_end: self.head,
            dedicated,
        });
        self.stats.uploads += 1;
        self.stats.bytes_uploaded += bytes;
        Ok(())
    }

    /// Releases dedicated staging buffers when recording failed before submit.
    fn abort_batch(
        &mut self,
        command_buffer: vk::CommandBuffer,
        fence: vk::Fence,
        dedicated: Vec<Buffer>,
    ) {
        // SAFETY: nothing was submitted; the recorder and fence are idle.
        unsafe {
            let _ = self
                .context
                .device()
                .reset_command_buffer(command_buffer, vk::CommandBufferResetFlags::empty());
        }
        drop(dedicated);
        self.idle_buffers.push(command_buffer);
        self.idle_fences.push(fence);
    }

    /// Waits for only the oldest pending batch to finish, advancing `tail`,
    /// then prunes any further batches that also completed in the meantime.
    fn wait_oldest(&mut self) -> Result<()> {
        let Some(batch) = self.pending.pop_front() else {
            return Ok(());
        };
        // SAFETY: the fence belongs to this device and was submitted.
        let waited = unsafe {
            self.context
                .device()
                .wait_for_fences(&[batch.fence], true, u64::MAX)
        };
        self.recycle(batch);
        waited?;
        self.prune();
        Ok(())
    }

    /// Recycles completed batches without blocking, advancing `tail`.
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
        self.tail = self.head;
        result
    }

    fn recycle(&mut self, batch: Batch) {
        self.tail = self.tail.max(batch.ring_end);
        // SAFETY: the batch's copy completed, so its recorder and fence are
        // idle and any dedicated staging buffers are no longer read by the GPU.
        unsafe {
            let device = self.context.device();
            let _ = device.reset_fences(&[batch.fence]);
            let _ = device.reset_command_buffer(batch.buffer, vk::CommandBufferResetFlags::empty());
        }
        drop(batch.dedicated);
        self.idle_buffers.push(batch.buffer);
        self.idle_fences.push(batch.fence);
    }
}

impl Drop for StagingRing {
    fn drop(&mut self) {
        let _ = self.drain();
        self.queued.clear();
        self.queued_dedicated.clear();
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

fn buffer_image_copy(
    buffer_offset: u64,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) -> vk::BufferImageCopy {
    vk::BufferImageCopy::default()
        .buffer_offset(buffer_offset)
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
        })
}

/// Records a generic image layout transition using conservative pipeline stages
/// appropriate for external or freshly created images.
unsafe fn record_generic_layout_transition(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    image: vk::Image,
    old_layout: vk::ImageLayout,
    new_layout: vk::ImageLayout,
) {
    let (src_stage, src_access) = match old_layout {
        vk::ImageLayout::UNDEFINED => (
            vk::PipelineStageFlags::TOP_OF_PIPE,
            vk::AccessFlags::empty(),
        ),
        vk::ImageLayout::TRANSFER_DST_OPTIMAL => (
            vk::PipelineStageFlags::TRANSFER,
            vk::AccessFlags::TRANSFER_WRITE,
        ),
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL => (
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
        ),
        _ => (
            vk::PipelineStageFlags::ALL_COMMANDS,
            vk::AccessFlags::MEMORY_WRITE | vk::AccessFlags::MEMORY_READ,
        ),
    };
    let (dst_stage, dst_access) = match new_layout {
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL => (
            vk::PipelineStageFlags::FRAGMENT_SHADER,
            vk::AccessFlags::SHADER_READ,
        ),
        vk::ImageLayout::TRANSFER_DST_OPTIMAL => (
            vk::PipelineStageFlags::TRANSFER,
            vk::AccessFlags::TRANSFER_WRITE,
        ),
        vk::ImageLayout::TRANSFER_SRC_OPTIMAL => (
            vk::PipelineStageFlags::TRANSFER,
            vk::AccessFlags::TRANSFER_READ,
        ),
        _ => (
            vk::PipelineStageFlags::ALL_COMMANDS,
            vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE,
        ),
    };
    // SAFETY: caller guarantees `command_buffer` is recording and `image`
    // belongs to this device.
    unsafe {
        image_barrier(
            device,
            command_buffer,
            image,
            old_layout,
            new_layout,
            src_stage,
            dst_stage,
            src_access,
            dst_access,
        );
    }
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
