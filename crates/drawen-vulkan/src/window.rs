//! Native-window presentation: an ember swapchain plus the retained renderer.
//!
//! [`WindowRenderer`] mirrors the surface-facing shape of `drawen-wgpu`'s
//! `GpuRenderer` — create from a window, resize, render with damage — so a
//! platform adapter can drive either executor through the same calls. The
//! retained offscreen frame is copied into the swapchain image on present;
//! there is no blit shader.

use drawen_render::{DisplayList, FrameDamage};
use ember::{Context, Swapchain};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};

use crate::{PresentStatus, RendererStats, Result, VulkanRenderer};

/// A window-bound Vulkan executor: swapchain, retained frame, presentation.
///
/// Like the renderer and the swapchain, it belongs to one thread — the UI
/// thread that owns the window.
pub struct WindowRenderer {
    swapchain: Swapchain,
    renderer: VulkanRenderer,
}

impl WindowRenderer {
    /// Creates a context, a swapchain for the native window, and the retained
    /// renderer at the given physical size.
    ///
    /// A zero size creates a suspended executor: renders skip rasterization
    /// and presents report [`PresentStatus::Skipped`] until a non-zero
    /// [`Self::resize`] arrives.
    ///
    /// # Errors
    ///
    /// Returns an error when the Vulkan context, the surface, the swapchain,
    /// or the renderer's pipelines cannot be created.
    pub fn new(
        display: &impl HasDisplayHandle,
        window: &impl HasWindowHandle,
        width: u32,
        height: u32,
    ) -> Result<Self> {
        let context = Context::new()?;
        let swapchain = Swapchain::new(&context, display, window, width, height)?;
        // The retained target rejects zero extents; start at 1x1 and suspend
        // through resize so a minimized window costs no rasterization.
        let mut renderer = VulkanRenderer::new(&context, width.max(1), height.max(1))?;
        if width == 0 || height == 0 {
            renderer.resize(0, 0);
        }
        Ok(Self {
            swapchain,
            renderer,
        })
    }

    /// Records a new physical size for both the swapchain and the retained
    /// target. A zero size suspends presentation.
    pub fn resize(&mut self, width: u32, height: u32) {
        self.renderer.resize(width, height);
        self.swapchain.resize(width, height);
    }

    /// Renders `display_list` and presents the retained frame.
    ///
    /// [`FrameDamage::Region`] repaints only the damaged rectangle over the
    /// retained frame; [`FrameDamage::Unchanged`] presents it without
    /// rasterizing. The first frame after creation or resize is always full.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid geometry, unbalanced paint state,
    /// unregistered texture identifiers, or a failed acquire or submission.
    pub fn render_with_damage(
        &mut self,
        display_list: &DisplayList,
        scale_factor: f32,
        damage: FrameDamage,
    ) -> Result<PresentStatus> {
        self.renderer.render(display_list, scale_factor, damage)?;
        self.renderer.present(&mut self.swapchain)
    }

    /// The underlying display-list executor, for texture registration and
    /// other renderer-level operations.
    #[must_use]
    pub const fn renderer(&self) -> &VulkanRenderer {
        &self.renderer
    }

    /// Mutable access to the underlying display-list executor.
    pub const fn renderer_mut(&mut self) -> &mut VulkanRenderer {
        &mut self.renderer
    }

    /// A snapshot of renderer activity and buffer occupancy.
    #[must_use]
    pub fn stats(&self) -> RendererStats {
        self.renderer.stats()
    }
}
