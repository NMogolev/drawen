//! Lean Vulkan context, swapchain, and frame lifecycle.
//!
//! Ember is a small, honest alternative to `wgpu`: one Vulkan implementation,
//! precompiled SPIR-V instead of a shader translation stack, and no
//! browser-grade validation tax. It is experimental (0.x); see `docs/EMBER.md`
//! in the Drawen repository for the positioning and roadmap.
//!
//! The safe API owns instance/device selection, swapchain recreation, frame
//! synchronization, suballocated resources, and staged uploads. Raw Vulkan
//! handles are available through documented escape hatches
//! ([`Context::instance`], [`Context::device`], [`Frame::commands`],
//! [`Buffer::handle`], [`Texture::handle`]) for code that needs to record its
//! own commands.

mod buffer;
mod context;
#[cfg(unix)]
mod dmabuf;
mod error;
mod pipeline;
mod query;
mod render_target;
mod sampler;
mod staging;
mod swapchain;
mod sync;
mod texture;

pub use buffer::{Buffer, BufferUsage, Memory};
pub use context::{Context, ContextBuilder, DrmDeviceProperties, DrmNode, QueuePriority};
#[cfg(unix)]
pub use dmabuf::{
    DRM_FORMAT_ABGR16161616F, DRM_FORMAT_ABGR2101010, DRM_FORMAT_ABGR8888, DRM_FORMAT_ARGB2101010,
    DRM_FORMAT_ARGB8888, DRM_FORMAT_MOD_INVALID, DRM_FORMAT_MOD_LINEAR, DRM_FORMAT_R8,
    DRM_FORMAT_XBGR16161616F, DRM_FORMAT_XBGR2101010, DRM_FORMAT_XBGR8888, DRM_FORMAT_XRGB2101010,
    DRM_FORMAT_XRGB8888, DmaBufDesc, DmaBufExportInfo, DmaBufExportLayout, DmaBufExportPlane,
    DmaBufPlane, DrmModifierProperties, drm_fourcc,
};
pub use error::{Error, Result};
pub use pipeline::{PipelineCache, ShaderModule};
pub use query::TimestampQueryPool;
pub use render_target::RenderTarget;
pub use sampler::{AddressMode, Filter, MipmapMode, SamplerCache, SamplerDesc, SamplerStats};
pub use staging::{Staged, StagingRing, StagingStats};
pub use swapchain::{
    FRAMES_IN_FLIGHT, Frame, PresentMode, PresentStatus, Swapchain, SwapchainColorSpace,
};
pub use sync::{SignalSemaphore, SubmitSync, SyncSemaphore, TimelineSemaphore, WaitSemaphore};
pub use texture::{Format, PixelRect, Texture, TextureUsage};
