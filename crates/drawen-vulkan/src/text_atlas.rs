//! The glyph atlas: a shelf + free-list allocator and its GPU texture.
//!
//! This is the port of drawen-wgpu's `TextAtlas` plus `create_text_batch`'s
//! grow/compact retry loop. Placements persist across frames, so a quiet frame
//! uploads nothing: every bitmap keeps the rectangle it was first written to.
//! Only new keys cost a region upload, and cold placements are evicted to make
//! room before the atlas grows. The texture is created lazily on the first text
//! frame and initialized with a full zeroed upload so incremental region
//! uploads (which preserve surrounding texels) have a shader-readable base.

use std::collections::{BTreeSet, HashMap};

use ash::vk::{self, Handle};
use ember::{Context, Format, StagingRing, Texture, TextureUsage};

use crate::descriptors::DescriptorAllocator;
use crate::error::{Error, Result};
use crate::prepare::PreparedText;
use crate::text_bitmap::GlyphAtlasKey;

/// Initial atlas edge length; doubles on overflow up to [`TEXT_ATLAS_MAX_SIZE`].
const TEXT_ATLAS_INITIAL_SIZE: u32 = 512;
/// Largest atlas edge length before overflow is reported.
const TEXT_ATLAS_MAX_SIZE: u32 = 2048;
/// Maximum distinct placements retained before cold ones are evicted.
const TEXT_ATLAS_MAX_ENTRIES: usize = 4096;
/// Maximum free rectangles tracked before the smallest holes are discarded.
const TEXT_ATLAS_FREE_RECT_LIMIT: usize = 512;

/// A rectangle in atlas texel coordinates.
#[derive(Clone, Copy)]
struct AtlasRect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

/// Where a bitmap lives in the atlas and when it was last touched.
#[derive(Clone, Copy)]
struct AtlasPlacement {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    last_used: u64,
    frame: u64,
}

/// Shelf allocator with a merge-aware guillotine free list and frame-protected
/// LRU eviction.
struct TextAtlas {
    size: u32,
    entries: HashMap<GlyphAtlasKey, AtlasPlacement>,
    recency: BTreeSet<(u64, GlyphAtlasKey)>,
    next_access: u64,
    frame: u64,
    cursor_x: u32,
    cursor_y: u32,
    row_height: u32,
    free: Vec<AtlasRect>,
    uploads: u64,
    hits: u64,
    evictions: u64,
}

impl TextAtlas {
    fn new(size: u32) -> Self {
        Self {
            size,
            entries: HashMap::new(),
            recency: BTreeSet::new(),
            next_access: 0,
            frame: 0,
            cursor_x: 0,
            cursor_y: 0,
            row_height: 0,
            free: Vec::new(),
            uploads: 0,
            hits: 0,
            evictions: 0,
        }
    }

    /// Starts a new frame; placements touched from now on are eviction-proof.
    fn begin_frame(&mut self) {
        self.frame = self.frame.wrapping_add(1);
    }

    /// Drops every placement and restarts the allocator at `size`. Cumulative
    /// statistics survive so profiling sees the whole session.
    fn reset(&mut self, size: u32) {
        self.size = size;
        self.entries.clear();
        self.recency.clear();
        self.cursor_x = 0;
        self.cursor_y = 0;
        self.row_height = 0;
        self.free.clear();
    }

    /// Returns whether a compaction could reclaim space beyond this frame.
    fn can_compact(&self) -> bool {
        !self.free.is_empty()
            || self
                .entries
                .values()
                .any(|placement| placement.frame != self.frame)
    }

    /// Places `key`, returning its corner and whether pixels must be uploaded.
    ///
    /// `None` means the bitmap cannot fit even after evicting every cold
    /// placement; the caller grows or compacts the atlas, or fails the frame.
    fn place(&mut self, key: GlyphAtlasKey, width: u32, height: u32) -> Option<(u32, u32, bool)> {
        if width == 0 || height == 0 || width > self.size || height > self.size {
            return None;
        }
        if let Some(&placement) = self.entries.get(&key) {
            self.recency.remove(&(placement.last_used, key));
            let access = self.record_access();
            let entry = self
                .entries
                .get_mut(&key)
                .expect("atlas entry exists until its recency is updated");
            entry.last_used = access;
            entry.frame = self.frame;
            self.recency.insert((access, key));
            self.hits += 1;
            return Some((placement.x, placement.y, false));
        }
        let mut spot = self.allocate(width, height);
        while spot.is_none() {
            if !self.evict_coldest() {
                return None;
            }
            spot = self.allocate(width, height);
        }
        let (x, y) = spot?;
        let access = self.record_access();
        self.recency.insert((access, key));
        self.entries.insert(
            key,
            AtlasPlacement {
                x,
                y,
                width,
                height,
                last_used: access,
                frame: self.frame,
            },
        );
        self.uploads += 1;
        while self.entries.len() > TEXT_ATLAS_MAX_ENTRIES && self.evict_coldest() {}
        Some((x, y, true))
    }

    /// Takes a rectangle from the evicted-space list, then from the shelf.
    fn allocate(&mut self, width: u32, height: u32) -> Option<(u32, u32)> {
        if let Some(index) = self
            .free
            .iter()
            .position(|rect| rect.width >= width && rect.height >= height)
        {
            let rect = self.free.remove(index);
            // Guillotine split: the right strip keeps the requested height,
            // the bottom strip keeps the full width.
            if rect.width > width {
                self.push_free(AtlasRect {
                    x: rect.x + width,
                    y: rect.y,
                    width: rect.width - width,
                    height,
                });
            }
            if rect.height > height {
                self.push_free(AtlasRect {
                    x: rect.x,
                    y: rect.y + height,
                    width: rect.width,
                    height: rect.height - height,
                });
            }
            return Some((rect.x, rect.y));
        }
        if self.cursor_x + width > self.size {
            self.cursor_x = 0;
            self.cursor_y = self.cursor_y.saturating_add(self.row_height);
            self.row_height = 0;
        }
        if self.cursor_y + height > self.size {
            return None;
        }
        let spot = (self.cursor_x, self.cursor_y);
        self.cursor_x += width;
        self.row_height = self.row_height.max(height);
        Some(spot)
    }

    /// Returns one evicted rectangle to the allocator, bounding the list.
    ///
    /// Adjacent holes are merged so evicting a run of neighbours can satisfy
    /// a larger bitmap than any single placement could.
    fn push_free(&mut self, mut rect: AtlasRect) {
        loop {
            let mut merged = false;
            let mut index = 0;
            while index < self.free.len() {
                if let Some(combined) = merge_adjacent(rect, self.free[index]) {
                    rect = combined;
                    self.free.remove(index);
                    merged = true;
                } else {
                    index += 1;
                }
            }
            if !merged {
                break;
            }
        }
        while self.free.len() >= TEXT_ATLAS_FREE_RECT_LIMIT {
            // Discard the smallest hole instead of growing without limit; the
            // lost space is reclaimed wholesale by the next growth or
            // compaction.
            let smallest = self
                .free
                .iter()
                .enumerate()
                .min_by_key(|(_, hole)| u64::from(hole.width) * u64::from(hole.height))
                .map(|(index, _)| index)
                .expect("free list is not empty");
            if u64::from(self.free[smallest].width) * u64::from(self.free[smallest].height)
                < u64::from(rect.width) * u64::from(rect.height)
            {
                self.free.remove(smallest);
            } else {
                return;
            }
        }
        self.free.push(rect);
    }

    /// Evicts the least recently used placement not drawn this frame.
    fn evict_coldest(&mut self) -> bool {
        let victim = self
            .recency
            .iter()
            .find(|&&(_, key)| {
                self.entries
                    .get(&key)
                    .is_some_and(|placement| placement.frame != self.frame)
            })
            .copied();
        let Some((last_used, key)) = victim else {
            return false;
        };
        self.recency.remove(&(last_used, key));
        let placement = self
            .entries
            .remove(&key)
            .expect("recency index references an atlas entry");
        self.evictions += 1;
        if self.entries.is_empty() {
            // Nothing resident remains: the whole atlas is reusable, so the
            // shelf restarts from the origin instead of stranding its tail.
            self.cursor_x = 0;
            self.cursor_y = 0;
            self.row_height = 0;
            self.free.clear();
        } else {
            self.push_free(AtlasRect {
                x: placement.x,
                y: placement.y,
                width: placement.width,
                height: placement.height,
            });
        }
        true
    }

    fn record_access(&mut self) -> u64 {
        self.next_access = self.next_access.wrapping_add(1);
        self.next_access
    }
}

/// Unions two free rectangles that share an edge and one dimension.
fn merge_adjacent(a: AtlasRect, b: AtlasRect) -> Option<AtlasRect> {
    if a.y == b.y && a.height == b.height && (a.x + a.width == b.x || b.x + b.width == a.x) {
        let x = a.x.min(b.x);
        return Some(AtlasRect {
            x,
            y: a.y,
            width: a.width + b.width,
            height: a.height,
        });
    }
    if a.x == b.x && a.width == b.width && (a.y + a.height == b.y || b.y + b.height == a.y) {
        let y = a.y.min(b.y);
        return Some(AtlasRect {
            x: a.x,
            y,
            width: a.width,
            height: a.height + b.height,
        });
    }
    None
}

/// The glyph atlas allocator plus its lazily created GPU texture and
/// persistent descriptor set.
pub(crate) struct TextAtlasCache {
    context: Context,
    atlas: TextAtlas,
    texture: Option<Texture>,
    set: vk::DescriptorSet,
    zero_scratch: Vec<u8>,
    upload_scratch: Vec<u8>,
}

impl TextAtlasCache {
    pub fn new(context: &Context) -> Self {
        Self {
            context: context.clone(),
            atlas: TextAtlas::new(TEXT_ATLAS_INITIAL_SIZE),
            texture: None,
            set: vk::DescriptorSet::null(),
            zero_scratch: Vec::new(),
            upload_scratch: Vec::new(),
        }
    }

    /// Places every text bitmap into `placements`, uploading new placements
    /// and growing or compacting the atlas on overflow. Replaced atlas
    /// textures and their descriptor sets park in `retired` so an earlier
    /// in-flight frame can finish sampling them.
    pub fn place_and_upload(
        &mut self,
        texts: &[PreparedText],
        ring: &mut StagingRing,
        descriptors: &mut DescriptorAllocator,
        sampler: vk::Sampler,
        retired: &mut Vec<(Texture, vk::DescriptorSet)>,
        placements: &mut Vec<(u32, u32)>,
    ) -> Result<()> {
        self.ensure_texture(ring, descriptors, sampler)?;
        let mut compacted = false;
        'frame: loop {
            self.atlas.begin_frame();
            placements.clear();
            placements.reserve(texts.len());
            for text in texts {
                let Some((x, y, upload)) = self.atlas.place(text.key, text.width, text.height)
                else {
                    if self.atlas.size < TEXT_ATLAS_MAX_SIZE {
                        self.grow(ring, descriptors, sampler, retired)?;
                        continue 'frame;
                    }
                    if !compacted && self.atlas.can_compact() {
                        // Fragmentation, not genuine overflow: drop every
                        // placement and re-upload this frame from scratch once.
                        compacted = true;
                        self.atlas.reset(self.atlas.size);
                        continue 'frame;
                    }
                    return Err(Error::TextAtlasFull);
                };
                if upload {
                    let coverage = text.bitmap.coverage();
                    self.upload_scratch.clear();
                    self.upload_scratch.reserve(coverage.len() * 4);
                    for &alpha in coverage {
                        self.upload_scratch
                            .extend_from_slice(&[255, 255, 255, alpha]);
                    }
                    let texture = self
                        .texture
                        .as_mut()
                        .expect("atlas texture was initialized before placement");
                    texture.upload_region(
                        ring,
                        x,
                        y,
                        text.width,
                        text.height,
                        &self.upload_scratch,
                    )?;
                }
                placements.push((x, y));
            }
            return Ok(());
        }
    }

    /// Drops the GPU glyph atlas texture, recycles its descriptor set, and
    /// resets the shelf allocator to its initial size. Caller must have
    /// drained all in-flight GPU work first.
    pub fn clear(&mut self, descriptors: &mut DescriptorAllocator) {
        if !self.set.is_null() {
            descriptors.recycle(self.set);
            self.set = vk::DescriptorSet::null();
        }
        self.texture = None;
        self.atlas.reset(TEXT_ATLAS_INITIAL_SIZE);
        self.zero_scratch = Vec::new();
        self.upload_scratch = Vec::new();
    }

    /// Ensures the GPU texture and its persistent descriptor set exist.
    fn ensure_texture(
        &mut self,
        ring: &mut StagingRing,
        descriptors: &mut DescriptorAllocator,
        sampler: vk::Sampler,
    ) -> Result<()> {
        if self.texture.is_some() {
            return Ok(());
        }
        let size = self.atlas.size;
        let mut texture = Texture::new(
            &self.context,
            size,
            size,
            Format::Rgba8Unorm,
            TextureUsage::SAMPLED | TextureUsage::TRANSFER_DST,
        )?;
        self.zero_scratch.resize((size * size * 4) as usize, 0);
        texture.upload(ring, &self.zero_scratch)?;
        self.context
            .set_object_name(texture.handle(), c"ember glyph atlas");
        let set = descriptors.allocate(texture.view(), sampler)?;
        self.texture = Some(texture);
        self.set = set;
        Ok(())
    }

    /// Doubles the atlas texture and restarts placement bookkeeping. Every
    /// existing placement is invalidated, so the caller re-places and re-uploads
    /// the whole frame. Growth happens at most twice over a renderer's lifetime.
    fn grow(
        &mut self,
        ring: &mut StagingRing,
        descriptors: &mut DescriptorAllocator,
        sampler: vk::Sampler,
        retired: &mut Vec<(Texture, vk::DescriptorSet)>,
    ) -> Result<()> {
        let size = self.atlas.size * 2;
        let mut texture = Texture::new(
            &self.context,
            size,
            size,
            Format::Rgba8Unorm,
            TextureUsage::SAMPLED | TextureUsage::TRANSFER_DST,
        )?;
        self.zero_scratch.resize((size * size * 4) as usize, 0);
        texture.upload(ring, &self.zero_scratch)?;
        self.context
            .set_object_name(texture.handle(), c"ember glyph atlas");
        let set = descriptors.allocate(texture.view(), sampler)?;
        let old_set = core::mem::replace(&mut self.set, set);
        if let Some(old_texture) = self.texture.replace(texture) {
            retired.push((old_texture, old_set));
        }
        self.atlas.reset(size);
        Ok(())
    }

    /// The persistent descriptor set sampling the glyph atlas.
    pub fn descriptor_set(&self) -> vk::DescriptorSet {
        self.set
    }

    pub fn size(&self) -> u32 {
        self.atlas.size
    }

    pub fn bytes(&self) -> u64 {
        self.texture.as_ref().map_or(0, |texture| {
            u64::from(texture.width()) * u64::from(texture.height()) * 4
        })
    }

    pub fn entries(&self) -> usize {
        self.atlas.entries.len()
    }

    pub fn uploads(&self) -> u64 {
        self.atlas.uploads
    }

    pub fn hits(&self) -> u64 {
        self.atlas.hits
    }

    pub fn evictions(&self) -> u64 {
        self.atlas.evictions
    }
}

#[cfg(test)]
mod tests {
    use super::{GlyphAtlasKey, TextAtlas};

    fn key(id: u64) -> GlyphAtlasKey {
        (id, 0, 0, 0)
    }

    #[test]
    fn placement_hit_does_not_reupload() {
        let mut atlas = TextAtlas::new(64);
        atlas.begin_frame();
        let (x, y, upload) = atlas.place(key(1), 16, 16).expect("first placement");
        assert!(upload);
        let (x2, y2, upload2) = atlas.place(key(1), 16, 16).expect("hit");
        assert!(!upload2);
        assert_eq!((x, y), (x2, y2));
        assert_eq!(atlas.uploads, 1);
        assert_eq!(atlas.hits, 1);
    }

    #[test]
    fn cold_placement_evicted_when_full() {
        let mut atlas = TextAtlas::new(64);
        atlas.begin_frame();
        // Sixteen 16x16 tiles exactly fill a 64x64 atlas.
        for id in 0..16 {
            atlas.place(key(id), 16, 16).expect("tile fits");
        }
        // A new frame: the resident tiles are cold, so one is evicted to fit.
        atlas.begin_frame();
        let (_, _, upload) = atlas.place(key(100), 16, 16).expect("evicts to fit");
        assert!(upload);
        assert!(atlas.evictions >= 1);
        assert!(atlas.entries.len() <= 16);
    }

    #[test]
    fn current_frame_placements_are_eviction_proof() {
        let mut atlas = TextAtlas::new(64);
        atlas.begin_frame();
        for id in 0..16 {
            atlas.place(key(id), 16, 16).expect("tile fits");
        }
        // Still the same frame: every placement is protected, so a new bitmap
        // cannot evict any of them and must report overflow instead.
        assert!(atlas.place(key(100), 16, 16).is_none());
        assert_eq!(atlas.evictions, 0);
    }

    #[test]
    fn oversized_or_empty_bitmap_never_places() {
        let mut atlas = TextAtlas::new(64);
        atlas.begin_frame();
        assert!(atlas.place(key(1), 65, 16).is_none());
        assert!(atlas.place(key(1), 16, 65).is_none());
        assert!(atlas.place(key(1), 0, 16).is_none());
        assert!(atlas.place(key(1), 16, 0).is_none());
    }

    #[test]
    fn reset_clears_placements_but_keeps_statistics() {
        let mut atlas = TextAtlas::new(64);
        atlas.begin_frame();
        atlas.place(key(1), 16, 16).expect("placement");
        atlas.reset(128);
        assert_eq!(atlas.size, 128);
        assert!(atlas.entries.is_empty());
        assert_eq!(atlas.uploads, 1, "cumulative statistics survive a reset");
        // The grown atlas re-places the same key as a fresh upload.
        atlas.begin_frame();
        let (_, _, upload) = atlas.place(key(1), 16, 16).expect("re-place");
        assert!(upload);
    }
}
