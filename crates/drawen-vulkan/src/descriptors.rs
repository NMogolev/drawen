//! Persistent descriptor set allocator with chunked Vulkan pools and a
//! lock-free (single-threaded) free list.
//!
//! Textures (`ImageCache`, `TextAtlasCache`), offscreen targets (`Target`,
//! `LayerTargetPool`), and registered external textures each own one
//! `vk::DescriptorSet` for their lifetime, written once on creation and
//! recycled only after the frame slot that retired them finishes on the GPU.
//! Steady frames therefore perform zero descriptor pool resets, zero
//! allocations, and zero `vkUpdateDescriptorSets` calls.

use ash::vk;
use ember::Context;

use crate::error::Result;

/// Number of sets allocated per backing `vk::DescriptorPool` chunk.
const CHUNK_CAPACITY: u32 = 64;

/// Single-threaded persistent allocator for `(SAMPLED_IMAGE, SAMPLER)` sets.
pub(crate) struct DescriptorAllocator {
    context: Context,
    layout: vk::DescriptorSetLayout,
    pools: Vec<vk::DescriptorPool>,
    free: Vec<vk::DescriptorSet>,
}

impl DescriptorAllocator {
    pub fn new(context: &Context, layout: vk::DescriptorSetLayout) -> Self {
        Self {
            context: context.clone(),
            layout,
            pools: Vec::new(),
            free: Vec::new(),
        }
    }

    /// Allocates a descriptor set and points it at `(view, sampler)`.
    pub fn allocate(
        &mut self,
        view: vk::ImageView,
        sampler: vk::Sampler,
    ) -> Result<vk::DescriptorSet> {
        let set = match self.free.pop() {
            Some(set) => set,
            None => self.grow()?,
        };
        write_descriptor_set(self.context.device(), set, view, sampler);
        Ok(set)
    }

    /// Returns a retired descriptor set to the free list.
    ///
    /// The caller must guarantee no in-flight GPU work still references `set`.
    pub fn recycle(&mut self, set: vk::DescriptorSet) {
        if set != vk::DescriptorSet::null() {
            self.free.push(set);
        }
    }

    /// Creates a new backing pool of [`CHUNK_CAPACITY`] sets, pushes all but
    /// one onto the free list, and returns the remaining set.
    fn grow(&mut self) -> Result<vk::DescriptorSet> {
        let device = self.context.device();
        let pool_sizes = [
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(CHUNK_CAPACITY),
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::SAMPLER)
                .descriptor_count(CHUNK_CAPACITY),
        ];
        let pool_info = vk::DescriptorPoolCreateInfo::default()
            .max_sets(CHUNK_CAPACITY)
            .pool_sizes(&pool_sizes);
        // SAFETY: the pool sizes slice is valid for the duration of the call.
        let pool = unsafe { device.create_descriptor_pool(&pool_info, None) }?;
        let layouts = [self.layout; CHUNK_CAPACITY as usize];
        let alloc_info = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(pool)
            .set_layouts(&layouts);
        // SAFETY: `pool` was just created with capacity `CHUNK_CAPACITY` and
        // `self.layout` belongs to this device.
        let mut sets = match unsafe { device.allocate_descriptor_sets(&alloc_info) } {
            Ok(sets) => sets,
            Err(error) => {
                // SAFETY: the pool is idle and unused.
                unsafe { device.destroy_descriptor_pool(pool, None) };
                return Err(error.into());
            }
        };
        self.pools.push(pool);
        let first = sets.pop().expect("CHUNK_CAPACITY is non-zero");
        self.free.extend(sets);
        Ok(first)
    }
}

impl Drop for DescriptorAllocator {
    fn drop(&mut self) {
        let device = self.context.device();
        // SAFETY: `VulkanRenderer::drop` drains and waits for device idle
        // before dropping the allocator; destroying each pool frees all its
        // sets.
        unsafe {
            for &pool in &self.pools {
                device.destroy_descriptor_pool(pool, None);
            }
        }
    }
}

/// Points a descriptor set at a shader-readable texture and a sampler.
fn write_descriptor_set(
    device: &ash::Device,
    set: vk::DescriptorSet,
    view: vk::ImageView,
    sampler: vk::Sampler,
) {
    let image_info = [vk::DescriptorImageInfo::default()
        .image_view(view)
        .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
    let sampler_info = [vk::DescriptorImageInfo::default().sampler(sampler)];
    let writes = [
        vk::WriteDescriptorSet::default()
            .dst_set(set)
            .dst_binding(0)
            .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
            .image_info(&image_info),
        vk::WriteDescriptorSet::default()
            .dst_set(set)
            .dst_binding(1)
            .descriptor_type(vk::DescriptorType::SAMPLER)
            .image_info(&sampler_info),
    ];
    // SAFETY: `set` is idle; `view` and `sampler` belong to this device and
    // outlive every draw that binds `set`.
    unsafe { device.update_descriptor_sets(&writes, &[]) };
}
