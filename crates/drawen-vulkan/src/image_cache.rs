//! Budgeted GPU texture cache for raster images, with a recycled texture pool.
//!
//! This is the port of drawen-wgpu's `RasterImageCache` + `TexturePool`. Cached
//! textures are keyed by the shared image's pointer and kept alive by holding
//! the `Arc`, so a freed address can never be reused as a different key. Evicted
//! textures retire to the pool instead of being destroyed: a draw recorded
//! earlier in the same frame may still sample them, so they stay alive until the
//! frame boundary (`recycle`) and are only reused or trimmed afterwards.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::Arc;

use ash::vk::{self, Handle};
use drawen_render::RasterImage;
use ember::{Context, Format, StagingRing, Texture, TextureUsage};

use crate::descriptors::DescriptorAllocator;
use crate::error::Result;

/// Live raster-image texture budget.
const RASTER_IMAGE_CACHE_BYTES: u64 = 64 * 1024 * 1024;
/// Retired-texture pool budget.
const IMAGE_TEXTURE_POOL_BYTES: u64 = 32 * 1024 * 1024;

/// One cached image texture plus its persistent descriptor set. The `Arc`
/// keeps the pointer key alive.
struct CachedImage {
    image: Arc<RasterImage>,
    texture: Texture,
    set: vk::DescriptorSet,
    byte_count: u64,
    last_used: u64,
}

/// A texture retired from the cache, awaiting reuse or trimming. Keeps its
/// descriptor set so a pooled reuse needs zero `vkUpdateDescriptorSets`.
struct PooledTexture {
    width: u32,
    height: u32,
    byte_count: u64,
    retire_frame: u64,
    texture: Texture,
    set: vk::DescriptorSet,
}

/// Recycled textures, held pending until the frame that retired them has
/// completed on the GPU so in-flight draws that still sample an evicted
/// texture stay valid.
pub(crate) struct TexturePool {
    available: VecDeque<PooledTexture>,
    pending: VecDeque<PooledTexture>,
    bytes: u64,
    budget: u64,
}

impl TexturePool {
    fn new() -> Self {
        Self {
            available: VecDeque::new(),
            pending: VecDeque::new(),
            bytes: 0,
            budget: IMAGE_TEXTURE_POOL_BYTES,
        }
    }

    /// Retires a texture during `frame`; it becomes reusable only after
    /// `frame` has completed on the GPU. Textures trimmed over budget are
    /// deferred into `retired` rather than destroyed immediately.
    fn give(
        &mut self,
        texture: Texture,
        set: vk::DescriptorSet,
        frame: u64,
        retired: &mut Vec<(Texture, vk::DescriptorSet)>,
    ) {
        let byte_count = u64::from(texture.width()) * u64::from(texture.height()) * 4;
        self.bytes += byte_count;
        self.pending.push_back(PooledTexture {
            width: texture.width(),
            height: texture.height(),
            byte_count,
            retire_frame: frame,
            texture,
            set,
        });
        self.trim(retired);
    }

    /// Moves retired textures whose retiring frame has completed on the GPU
    /// into the reusable set.
    fn recycle(&mut self, completed_frame: u64, retired: &mut Vec<(Texture, vk::DescriptorSet)>) {
        while let Some(front) = self.pending.front() {
            if front.retire_frame > completed_frame {
                break;
            }
            let entry = self.pending.pop_front().expect("front was just inspected");
            self.available.push_back(entry);
        }
        self.trim(retired);
    }

    /// Takes a texture and its persistent descriptor set of exactly the
    /// requested dimensions, if one is idle.
    fn take(&mut self, width: u32, height: u32) -> Option<(Texture, vk::DescriptorSet)> {
        let index = self
            .available
            .iter()
            .position(|entry| entry.width == width && entry.height == height)?;
        let entry = self.available.remove(index)?;
        self.bytes -= entry.byte_count;
        Some((entry.texture, entry.set))
    }

    /// Moves the oldest textures out of the pool while over budget, parking
    /// them in `retired` so in-flight frames never lose a sampled image.
    fn trim(&mut self, retired: &mut Vec<(Texture, vk::DescriptorSet)>) {
        while self.bytes > self.budget {
            let entry = self
                .available
                .pop_front()
                .or_else(|| self.pending.pop_front());
            let Some(entry) = entry else { break };
            self.bytes -= entry.byte_count;
            retired.push((entry.texture, entry.set));
        }
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Drops every pooled texture and recycles its descriptor set. Caller must
    /// have drained in-flight GPU work first.
    fn clear(&mut self, descriptors: &mut DescriptorAllocator) {
        for entry in self.available.drain(..).chain(self.pending.drain(..)) {
            if !entry.set.is_null() {
                descriptors.recycle(entry.set);
            }
        }
        self.bytes = 0;
    }
}

/// LRU cache of raster-image textures plus a single oversized slot.
pub(crate) struct ImageCache {
    context: Context,
    entries: HashMap<usize, CachedImage>,
    recency: BTreeSet<(u64, usize)>,
    next_access: u64,
    current_frame: u64,
    bytes: u64,
    budget: u64,
    oversized: Option<CachedImage>,
    pool: TexturePool,
    max_dim: u32,
    uploads: u64,
    evictions: u64,
    pool_reuses: u64,
}

impl ImageCache {
    pub fn new(context: &Context, max_dim: u32) -> Self {
        Self {
            context: context.clone(),
            entries: HashMap::new(),
            recency: BTreeSet::new(),
            next_access: 0,
            current_frame: 0,
            bytes: 0,
            budget: RASTER_IMAGE_CACHE_BYTES,
            oversized: None,
            pool: TexturePool::new(),
            max_dim,
            uploads: 0,
            evictions: 0,
            pool_reuses: 0,
        }
    }

    /// Frame boundary: textures retired on or before `completed_frame` become
    /// reusable; trimmed textures park in `retired` until this frame finishes.
    pub fn begin_frame(
        &mut self,
        current_frame: u64,
        completed_frame: u64,
        retired: &mut Vec<(Texture, vk::DescriptorSet)>,
    ) {
        self.current_frame = current_frame;
        self.pool.recycle(completed_frame, retired);
    }

    /// Returns the persistent descriptor set for the image's GPU texture,
    /// uploading and caching it on a miss. Returns `None` when the image
    /// exceeds the device's texture dimension limit and cannot be drawn.
    pub fn texture_for(
        &mut self,
        image: &Arc<RasterImage>,
        ring: &mut StagingRing,
        descriptors: &mut DescriptorAllocator,
        sampler: vk::Sampler,
        retired: &mut Vec<(Texture, vk::DescriptorSet)>,
    ) -> Result<Option<vk::DescriptorSet>> {
        let width = image.width();
        let height = image.height();
        if width == 0 || height == 0 || width > self.max_dim || height > self.max_dim {
            return Ok(None);
        }
        let key = Arc::as_ptr(image) as usize;
        let byte_count = u64::from(width) * u64::from(height) * 4;
        self.next_access = self.next_access.wrapping_add(1);
        let access = self.next_access;

        if let Some(entry) = self.entries.get_mut(&key) {
            self.recency.remove(&(entry.last_used, key));
            entry.last_used = access;
            self.recency.insert((access, key));
            return Ok(Some(entry.set));
        }

        // Images larger than the whole budget live in a single reusable slot
        // (video-sized frames) instead of thrashing the LRU.
        if byte_count > self.budget {
            if let Some(entry) = &self.oversized
                && Arc::ptr_eq(&entry.image, image)
            {
                return Ok(Some(entry.set));
            }
            let (texture, set) =
                self.acquire_texture(width, height, ring, descriptors, sampler, image)?;
            if let Some(old) = self.oversized.take() {
                self.pool
                    .give(old.texture, old.set, self.current_frame, retired);
            }
            self.oversized = Some(CachedImage {
                image: Arc::clone(image),
                texture,
                set,
                byte_count,
                last_used: access,
            });
            return Ok(Some(set));
        }

        while self.bytes + byte_count > self.budget {
            if !self.evict_coldest(retired) {
                break;
            }
        }
        let (texture, set) =
            self.acquire_texture(width, height, ring, descriptors, sampler, image)?;
        self.bytes += byte_count;
        self.recency.insert((access, key));
        self.entries.insert(
            key,
            CachedImage {
                image: Arc::clone(image),
                texture,
                set,
                byte_count,
                last_used: access,
            },
        );
        Ok(Some(set))
    }

    /// Takes a pooled texture of the right size (reusing its existing
    /// descriptor set) or creates one with a fresh descriptor set, then
    /// uploads the image's straight sRGBA pixels.
    fn acquire_texture(
        &mut self,
        width: u32,
        height: u32,
        ring: &mut StagingRing,
        descriptors: &mut DescriptorAllocator,
        sampler: vk::Sampler,
        image: &RasterImage,
    ) -> Result<(Texture, vk::DescriptorSet)> {
        let (mut texture, set) = if let Some((texture, set)) = self.pool.take(width, height) {
            self.pool_reuses += 1;
            (texture, set)
        } else {
            let texture = Texture::new(
                &self.context,
                width,
                height,
                Format::Rgba8Unorm,
                TextureUsage::SAMPLED | TextureUsage::TRANSFER_DST,
            )?;
            let set = descriptors.allocate(texture.view(), sampler)?;
            (texture, set)
        };
        texture.upload(ring, image.pixels())?;
        self.uploads += 1;
        Ok((texture, set))
    }

    /// Evicts the least-recently-used entry, retiring its texture to the pool.
    fn evict_coldest(&mut self, retired: &mut Vec<(Texture, vk::DescriptorSet)>) -> bool {
        let Some(&(last_used, key)) = self.recency.iter().next() else {
            return false;
        };
        self.recency.remove(&(last_used, key));
        if let Some(entry) = self.entries.remove(&key) {
            self.bytes -= entry.byte_count;
            self.pool
                .give(entry.texture, entry.set, self.current_frame, retired);
            self.evictions += 1;
        }
        true
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    pub fn pool_bytes(&self) -> u64 {
        self.pool.bytes()
    }

    pub fn oversized_bytes(&self) -> u64 {
        self.oversized.as_ref().map_or(0, |entry| entry.byte_count)
    }

    pub const fn uploads(&self) -> u64 {
        self.uploads
    }

    pub const fn evictions(&self) -> u64 {
        self.evictions
    }

    pub const fn pool_reuses(&self) -> u64 {
        self.pool_reuses
    }

    /// Drops every cached, oversized, and pooled texture and recycles their
    /// descriptor sets. Caller must have drained all in-flight GPU work first.
    pub fn clear(&mut self, descriptors: &mut DescriptorAllocator) {
        for (_, entry) in self.entries.drain() {
            if !entry.set.is_null() {
                descriptors.recycle(entry.set);
            }
        }
        self.recency.clear();
        self.bytes = 0;
        if let Some(entry) = self.oversized.take()
            && !entry.set.is_null()
        {
            descriptors.recycle(entry.set);
        }
        self.pool.clear(descriptors);
    }
}
