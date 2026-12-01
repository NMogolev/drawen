//! Shader modules and the pipeline cache.
//!
//! Ember consumes precompiled SPIR-V; there is no shader translation stack.
//! The pipeline cache accelerates pipeline creation and can be serialized
//! for disk persistence.

use ash::vk;

use crate::context::Context;
use crate::error::{Error, Result};

/// A SPIR-V shader module.
pub struct ShaderModule {
    context: Context,
    handle: vk::ShaderModule,
}

impl ShaderModule {
    /// Creates a module from a SPIR-V blob.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidSpirv`] when the blob is not a whole number
    /// of 32-bit words, or an error when the driver rejects the module.
    pub fn from_spirv(context: &Context, spirv: &[u8]) -> Result<Self> {
        if spirv.is_empty() || !spirv.len().is_multiple_of(4) {
            return Err(Error::InvalidSpirv);
        }
        // SPIR-V words must be 4-byte aligned; copy only when the blob is not.
        // SAFETY: every bit pattern is a valid `u32`, and the blob is a whole
        // number of 32-bit words.
        let (prefix, aligned, suffix) = unsafe { spirv.align_to::<u32>() };
        let words: Vec<u32>;
        let code: &[u32] = if prefix.is_empty() && suffix.is_empty() {
            aligned
        } else {
            words = spirv
                .as_chunks::<4>()
                .0
                .iter()
                .map(|word| u32::from_ne_bytes(*word))
                .collect();
            &words
        };
        let create_info = vk::ShaderModuleCreateInfo::default().code(code);
        // SAFETY: the code slice is valid for the duration of the call.
        let handle = unsafe { context.device().create_shader_module(&create_info, None) }?;
        Ok(Self {
            context: context.clone(),
            handle,
        })
    }

    /// Raw escape hatch: the Vulkan shader module handle.
    #[must_use]
    pub fn handle(&self) -> vk::ShaderModule {
        self.handle
    }
}

impl Drop for ShaderModule {
    fn drop(&mut self) {
        // SAFETY: the module belongs to this device.
        unsafe {
            self.context
                .device()
                .destroy_shader_module(self.handle, None);
        };
    }
}

/// A pipeline cache shared by pipeline creation.
///
/// [`PipelineCache::data`] serializes the cache so applications can persist
/// it between runs; [`PipelineCache::from_data`] seeds a new cache from the
/// saved blob. The driver validates the blob header (vendor, device, driver
/// version, cache UUID) and rejects data from another device or driver, so
/// disk persistence is best-effort: treat a rejected blob as a cache miss.
pub struct PipelineCache {
    context: Context,
    handle: vk::PipelineCache,
}

impl PipelineCache {
    /// Creates an empty pipeline cache.
    ///
    /// # Errors
    ///
    /// Returns an error when the cache cannot be created.
    pub fn new(context: &Context) -> Result<Self> {
        // SAFETY: a default empty cache create info is valid.
        let handle = unsafe {
            context
                .device()
                .create_pipeline_cache(&vk::PipelineCacheCreateInfo::default(), None)
        }?;
        Ok(Self {
            context: context.clone(),
            handle,
        })
    }

    /// Creates a cache seeded with data serialized by [`Self::data`].
    ///
    /// Empty data creates an empty cache. The driver validates the blob
    /// header before consuming it; data written by a different device or
    /// driver version is rejected with `VK_ERROR_INVALID_PIPELINE_CACHE_DATA`.
    /// Callers persisting caches to disk should fall back to [`Self::new`]
    /// on any error instead of failing.
    ///
    /// # Errors
    ///
    /// Returns an error when the blob is not a valid cache for this device
    /// or the cache cannot be created.
    pub fn from_data(context: &Context, data: &[u8]) -> Result<Self> {
        if data.is_empty() {
            return Self::new(context);
        }
        let create_info = vk::PipelineCacheCreateInfo::default().initial_data(data);
        // SAFETY: the data slice is valid for the duration of the call; the
        // driver validates the header before reading the entries.
        let handle = unsafe { context.device().create_pipeline_cache(&create_info, None) }?;
        Ok(Self {
            context: context.clone(),
            handle,
        })
    }

    /// Raw escape hatch: the Vulkan pipeline cache handle, for passing to
    /// pipeline creation.
    #[must_use]
    pub fn handle(&self) -> vk::PipelineCache {
        self.handle
    }

    /// Serializes the cache's current contents.
    ///
    /// # Errors
    ///
    /// Returns an error when the cache data cannot be read.
    pub fn data(&self) -> Result<Vec<u8>> {
        // SAFETY: the cache belongs to this device.
        let data = unsafe { self.context.device().get_pipeline_cache_data(self.handle) }?;
        Ok(data)
    }
}

impl Drop for PipelineCache {
    fn drop(&mut self) {
        // SAFETY: the cache belongs to this device.
        unsafe {
            self.context
                .device()
                .destroy_pipeline_cache(self.handle, None);
        };
    }
}
