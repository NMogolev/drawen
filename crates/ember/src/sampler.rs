//! A budgeted LRU cache of immutable samplers.

use std::collections::HashMap;

use ash::vk;

use crate::context::Context;
use crate::error::Result;

/// Default sampler budget. Samplers are tiny driver objects; the cap exists
/// so a pathological variety of filter combinations cannot grow unbounded.
const DEFAULT_BUDGET: usize = 64;

/// Minification and magnification filtering.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Filter {
    /// Bilinear filtering.
    Linear,
    /// Nearest texel.
    Nearest,
}

/// Texture coordinate addressing.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum AddressMode {
    /// Clamp to the edge texel.
    ClampToEdge,
    /// Repeat the texture.
    Repeat,
    /// Repeat with mirroring.
    MirroredRepeat,
}

/// Mipmap filtering. Textures ember creates have one mip level, so `None`
/// is the common choice.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum MipmapMode {
    /// No mip interpolation.
    None,
    /// Linear interpolation between mip levels.
    Linear,
}

/// The full state of an immutable sampler.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct SamplerDesc {
    /// Min/mag filter.
    pub filter: Filter,
    /// Addressing mode for all three axes.
    pub address: AddressMode,
    /// Mipmap filter.
    pub mipmap: MipmapMode,
}

impl Default for SamplerDesc {
    fn default() -> Self {
        Self {
            filter: Filter::Linear,
            address: AddressMode::ClampToEdge,
            mipmap: MipmapMode::None,
        }
    }
}

/// A snapshot of sampler cache occupancy and traffic.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SamplerStats {
    /// Live samplers.
    pub entries: usize,
    /// Lookups served from the cache.
    pub hits: u64,
    /// Lookups that created a sampler.
    pub misses: u64,
    /// Samplers destroyed to stay within the budget.
    pub evictions: u64,
}

struct Entry {
    sampler: vk::Sampler,
    last_use: u64,
}

/// Caches samplers by description, evicting least-recently-used entries when
/// the budget is exceeded.
pub struct SamplerCache {
    context: Context,
    entries: HashMap<SamplerDesc, Entry>,
    budget: usize,
    clock: u64,
    stats: SamplerStats,
}

impl SamplerCache {
    /// Creates a cache with the default budget of 64 samplers.
    #[must_use]
    pub fn new(context: &Context) -> Self {
        Self::with_budget(context, DEFAULT_BUDGET)
    }

    /// Creates a cache with an explicit entry budget.
    #[must_use]
    pub fn with_budget(context: &Context, budget: usize) -> Self {
        Self {
            context: context.clone(),
            entries: HashMap::new(),
            budget: budget.max(1),
            clock: 0,
            stats: SamplerStats::default(),
        }
    }

    /// Changes the entry budget, evicting immediately if over it.
    pub fn set_budget(&mut self, budget: usize) {
        self.budget = budget.max(1);
        self.evict_over_budget();
    }

    /// Returns the sampler for `desc`, creating it on a miss.
    ///
    /// # Errors
    ///
    /// Returns an error when the sampler cannot be created.
    pub fn get(&mut self, desc: SamplerDesc) -> Result<vk::Sampler> {
        self.clock += 1;
        if let Some(entry) = self.entries.get_mut(&desc) {
            entry.last_use = self.clock;
            self.stats.hits += 1;
            return Ok(entry.sampler);
        }
        let filter = match desc.filter {
            Filter::Linear => vk::Filter::LINEAR,
            Filter::Nearest => vk::Filter::NEAREST,
        };
        let address = match desc.address {
            AddressMode::ClampToEdge => vk::SamplerAddressMode::CLAMP_TO_EDGE,
            AddressMode::Repeat => vk::SamplerAddressMode::REPEAT,
            AddressMode::MirroredRepeat => vk::SamplerAddressMode::MIRRORED_REPEAT,
        };
        let (mipmap_mode, max_lod) = match desc.mipmap {
            MipmapMode::None => (vk::SamplerMipmapMode::NEAREST, 0.0),
            MipmapMode::Linear => (vk::SamplerMipmapMode::LINEAR, 1.0),
        };
        let create_info = vk::SamplerCreateInfo::default()
            .min_filter(filter)
            .mag_filter(filter)
            .mipmap_mode(mipmap_mode)
            .address_mode_u(address)
            .address_mode_v(address)
            .address_mode_w(address)
            .max_lod(max_lod);
        // SAFETY: the create info is valid for this device.
        let sampler = unsafe { self.context.device().create_sampler(&create_info, None) }?;
        self.stats.misses += 1;
        self.entries.insert(
            desc,
            Entry {
                sampler,
                last_use: self.clock,
            },
        );
        self.evict_over_budget();
        Ok(sampler)
    }

    /// A snapshot of occupancy and traffic.
    #[must_use]
    pub fn stats(&self) -> SamplerStats {
        let mut stats = self.stats;
        stats.entries = self.entries.len();
        stats
    }

    fn evict_over_budget(&mut self) {
        while self.entries.len() > self.budget {
            let coldest = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_use)
                .map(|(desc, _)| *desc);
            let Some(desc) = coldest else { break };
            if let Some(entry) = self.entries.remove(&desc) {
                // SAFETY: the evicted sampler is no longer referenced by the
                // cache; callers must not use it after a later eviction.
                unsafe { self.context.device().destroy_sampler(entry.sampler, None) };
                self.stats.evictions += 1;
            }
        }
    }
}

impl Drop for SamplerCache {
    fn drop(&mut self) {
        // SAFETY: every cached sampler belongs to this device.
        unsafe {
            let device = self.context.device();
            for entry in self.entries.values() {
                device.destroy_sampler(entry.sampler, None);
            }
        }
    }
}
