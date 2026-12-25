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
mod error;
mod pipeline;
mod query;
mod sampler;
mod staging;
mod swapchain;
mod texture;

pub use buffer::{Buffer, BufferUsage, Memory};
pub use context::{Context, ContextBuilder};
pub use error::{Error, Result};
pub use pipeline::{PipelineCache, ShaderModule};
pub use query::TimestampQueryPool;
pub use sampler::{AddressMode, Filter, MipmapMode, SamplerCache, SamplerDesc, SamplerStats};
pub use staging::{Staged, StagingRing, StagingStats};
pub use swapchain::{FRAMES_IN_FLIGHT, Frame, PresentMode, PresentStatus, Swapchain};
pub use texture::{Format, Texture, TextureUsage};
