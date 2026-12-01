//! Lean Vulkan context, swapchain, and frame lifecycle.
//!
//! Ember is a small, honest alternative to `wgpu`: one Vulkan implementation,
//! precompiled SPIR-V instead of a shader translation stack, and no
//! browser-grade validation tax. It is experimental (0.x); see `docs/EMBER.md`
//! in the Drawen repository for the positioning and roadmap.
//!
//! The safe API owns instance/device selection, swapchain recreation, and
//! frame synchronization. Raw Vulkan handles are available through documented
//! escape hatches ([`Context::instance`], [`Context::device`],
//! [`Frame::commands`]) for code that needs to record its own commands.

mod context;
mod error;
mod swapchain;

pub use context::{Context, ContextBuilder};
pub use error::{Error, Result};
pub use swapchain::{Frame, PresentStatus, Swapchain};
