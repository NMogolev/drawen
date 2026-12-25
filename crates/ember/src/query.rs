//! GPU timestamp queries (`VkQueryPool`) for measuring per-frame GPU execution
//! time in nanoseconds/microseconds.

use ash::vk;

use crate::context::Context;
use crate::error::Result;

/// A pool of paired start/end GPU timestamp queries, one pair per frame slot.
///
/// Write `start` at the beginning of a frame's command buffer and `end` just
/// before ending it, then read the elapsed time once that slot's fence has
/// completed.
pub struct TimestampQueryPool {
    context: Context,
    pool: vk::QueryPool,
    slots: usize,
    period_ns: f64,
}

impl TimestampQueryPool {
    /// Creates a timestamp query pool with `slots` start/end pairs, or returns
    /// `Ok(None)` when the device or graphics queue does not support GPU
    /// timestamps.
    ///
    /// # Errors
    ///
    /// Returns an error when `vkCreateQueryPool` fails on a device that
    /// advertises timestamp support.
    pub fn new(context: &Context, slots: usize) -> Result<Option<Self>> {
        if slots == 0 || !context.timestamps_supported() {
            return Ok(None);
        }
        let count = u32::try_from(slots.saturating_mul(2)).unwrap_or(u32::MAX);
        let info = vk::QueryPoolCreateInfo::default()
            .query_type(vk::QueryType::TIMESTAMP)
            .query_count(count);
        // SAFETY: `info` is valid for this device.
        let pool = unsafe { context.device().create_query_pool(&info, None) }?;
        Ok(Some(Self {
            context: context.clone(),
            pool,
            slots,
            period_ns: f64::from(context.timestamp_period_ns()),
        }))
    }

    /// Resets `slot`'s start/end query pair inside a recording command buffer
    /// (must be called outside any render pass before [`Self::write_start`]).
    ///
    /// # Safety
    ///
    /// `commands` must belong to this pool's device, be recording outside any
    /// render pass, and `slot` must be idle on the GPU.
    pub unsafe fn reset_slot(&self, commands: vk::CommandBuffer, slot: usize) {
        if slot >= self.slots {
            return;
        }
        let first = u32::try_from(slot * 2).unwrap_or(0);
        // SAFETY: caller guarantees `commands` is recording outside a render
        // pass and `first..first+2` is in bounds and idle.
        unsafe {
            self.context
                .device()
                .cmd_reset_query_pool(commands, self.pool, first, 2);
        }
    }

    /// Records the start timestamp for `slot` at `TOP_OF_PIPE`.
    ///
    /// # Safety
    ///
    /// `commands` must belong to this pool's device, be recording outside any
    /// render pass, and [`Self::reset_slot`] must have been recorded for `slot`
    /// earlier in the same command buffer.
    pub unsafe fn write_start(&self, commands: vk::CommandBuffer, slot: usize) {
        if slot >= self.slots {
            return;
        }
        let query = u32::try_from(slot * 2).unwrap_or(0);
        // SAFETY: caller guarantees `commands` is recording and `query` was reset.
        unsafe {
            self.context.device().cmd_write_timestamp(
                commands,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                self.pool,
                query,
            );
        }
    }

    /// Records the end timestamp for `slot` at `BOTTOM_OF_PIPE`.
    ///
    /// # Safety
    ///
    /// `commands` must belong to this pool's device, be recording outside any
    /// render pass, and [`Self::reset_slot`] must have been recorded for `slot`
    /// earlier in the same command buffer.
    pub unsafe fn write_end(&self, commands: vk::CommandBuffer, slot: usize) {
        if slot >= self.slots {
            return;
        }
        let query = u32::try_from(slot * 2 + 1).unwrap_or(1);
        // SAFETY: caller guarantees `commands` is recording and `query` was reset.
        unsafe {
            self.context.device().cmd_write_timestamp(
                commands,
                vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                self.pool,
                query,
            );
        }
    }

    /// Reads the elapsed GPU execution time in nanoseconds for `slot` without
    /// blocking. Returns `None` if the slot's timestamps are not yet available.
    #[must_use]
    pub fn read_slot_ns(&self, slot: usize) -> Option<u64> {
        if slot >= self.slots {
            return None;
        }
        let first = u32::try_from(slot * 2).unwrap_or(0);
        // Two queries × [value: u64, availability: u64]; ash infers
        // `query_count = data.len()` (2) and `stride = size_of::<[u64; 2]>()` (16).
        let mut data = [[0u64; 2]; 2];
        // SAFETY: `self.pool` belongs to this device and `data` holds 2 × 16
        // bytes matching `TYPE_64 | WITH_AVAILABILITY`.
        let status = unsafe {
            self.context.device().get_query_pool_results(
                self.pool,
                first,
                &mut data,
                vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WITH_AVAILABILITY,
            )
        };
        if status.is_err() || data[0][1] == 0 || data[1][1] == 0 {
            return None;
        }
        let ticks = data[1][0].saturating_sub(data[0][0]);
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss
        )]
        Some((ticks as f64 * self.period_ns).round() as u64)
    }
}

impl Drop for TimestampQueryPool {
    fn drop(&mut self) {
        // SAFETY: the pool belongs to this device; callers drain before drop.
        unsafe { self.context.device().destroy_query_pool(self.pool, None) };
    }
}
