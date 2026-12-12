//! CPU-composed text bitmaps and their cross-frame LRU cache.
//!
//! This is the port of drawen-wgpu's `TextBitmapCache`. A text run is
//! rasterized once into a straight-sRGBA bitmap (the run color baked into RGB,
//! glyph coverage source-over'd into alpha) by
//! [`compose_text_bitmap`](drawen_render::compose_text_bitmap) and cached by
//! layout identity, color, and scale. Unchanged text keeps the same
//! [`TextLayout::identity`](drawen_render::TextLayout::identity) across frames,
//! so a cache hit is allocation-free and skips the expensive glyph
//! rasterization entirely.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

/// Layout identity, color bits, scale bits, and destination fraction bits —
/// the bitmap and atlas key. Equal keys mean identical pixels, so a hit never
/// recomposes or re-uploads.
pub(crate) type TextBitmapKey = (u64, [u32; 4], u32, u32, u32);

/// Live composed-bitmap budget.
const TEXT_BITMAP_CACHE_BYTES: usize = 16 * 1024 * 1024;

/// A text run's composed RGBA bitmap, cached across frames.
struct CachedTextBitmap {
    pixels: Arc<[u8]>,
    byte_count: usize,
    last_used: u64,
}

/// LRU cache of CPU-composed text bitmaps keyed by layout identity and scale.
pub(crate) struct TextBitmapCache {
    entries: HashMap<TextBitmapKey, CachedTextBitmap>,
    recency: BTreeSet<(u64, TextBitmapKey)>,
    bytes: usize,
    budget: usize,
    next_access: u64,
}

impl Default for TextBitmapCache {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            recency: BTreeSet::new(),
            bytes: 0,
            budget: TEXT_BITMAP_CACHE_BYTES,
            next_access: 0,
        }
    }
}

impl TextBitmapCache {
    /// Returns the cached bitmap for `key`, refreshing its recency on a hit.
    pub fn get(&mut self, key: TextBitmapKey) -> Option<Arc<[u8]>> {
        self.next_access = self.next_access.wrapping_add(1);
        let entry = self.entries.get_mut(&key)?;
        self.recency.remove(&(entry.last_used, key));
        entry.last_used = self.next_access;
        self.recency.insert((entry.last_used, key));
        Some(Arc::clone(&entry.pixels))
    }

    /// Stores freshly composed pixels for a key that missed [`Self::get`],
    /// evicting cold entries to stay within budget. Bitmaps larger than the
    /// whole budget are returned to the caller but never cached.
    pub fn insert(&mut self, key: TextBitmapKey, pixels: Arc<[u8]>) {
        let byte_count = pixels.len();
        if byte_count > self.budget {
            return;
        }
        self.bytes += byte_count;
        self.recency.insert((0, key));
        self.entries.insert(
            key,
            CachedTextBitmap {
                pixels,
                byte_count,
                last_used: 0,
            },
        );
        self.evict_over_budget();
    }

    /// Drops the least-recently-used bitmaps while over budget.
    pub fn evict_over_budget(&mut self) {
        while self.bytes > self.budget {
            let Some(&(last_used, key)) = self.recency.iter().next() else {
                break;
            };
            self.recency.remove(&(last_used, key));
            if let Some(entry) = self.entries.remove(&key) {
                self.bytes -= entry.byte_count;
            }
        }
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn entries(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{TextBitmapCache, TextBitmapKey};

    fn key(id: u64) -> TextBitmapKey {
        (id, [0, 0, 0, 0], 0, 0, 0)
    }

    #[test]
    fn cache_hit_shares_pixels_without_copying() {
        let mut cache = TextBitmapCache::default();
        assert!(cache.get(key(1)).is_none());
        let pixels: Arc<[u8]> = vec![1, 2, 3, 4].into();
        cache.insert(key(1), Arc::clone(&pixels));
        let hit = cache.get(key(1)).expect("cache hit");
        assert!(
            Arc::ptr_eq(&hit, &pixels),
            "a hit shares the same allocation"
        );
        assert_eq!(cache.entries(), 1);
        assert_eq!(cache.bytes(), 4);
    }

    #[test]
    fn bitmap_larger_than_budget_is_not_cached() {
        let mut cache = TextBitmapCache::default();
        let oversized: Arc<[u8]> = vec![0; 16 * 1024 * 1024 + 4].into();
        cache.insert(key(1), oversized);
        assert!(cache.get(key(1)).is_none());
        assert_eq!(cache.entries(), 0);
        assert_eq!(cache.bytes(), 0);
    }
}
