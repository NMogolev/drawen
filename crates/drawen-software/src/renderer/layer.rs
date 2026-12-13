//! Offscreen layers: rounded clips and true group opacity.
//!
//! A layer renders its commands into a buffer of its own, then composites the
//! finished pixels once through the same rounded-box distance field every
//! shape uses. The group therefore fades as one image — overlapping siblings
//! blend exactly once — and the clip edge antialiases like a painted shape.
//!
//! The composite samples the layer the way the GPU executors sample an sRGB
//! render target: texels are decoded to linear light and premultiplied before
//! bilinear filtering, so a scaled layer agrees with the GPU within rounding.
//! Where content ends exactly at the layer bounds, its own antialiased edge
//! and the clip mask's edge multiply — the same coverage product the GPU
//! executors produce, since they rasterize the content into an equally sized
//! target.
//!
//! Buffers come from a thread-local pool with a byte budget and LRU eviction,
//! so a steady UI reuses its layer allocations across frames. The renderer is
//! a UI-thread object; the pool is thread-local only so every render call, on
//! any thread, finds its own.

use std::cell::RefCell;

use drawen_core::{Rect, ShapeCorners};

use crate::linear::{Tables, tables};
use crate::{Pixel, PixelBuffer};

use super::shape::{DistanceField, paint_shape};
use super::{RenderError, Scratch, Shape, as_logical_coordinate, validate_corners, validate_rect};

/// Layer buffers stay resident up to this many bytes; past it the least
/// recently used ones are evicted, mirroring the GPU target pools.
const LAYER_POOL_BUDGET_BYTES: usize = 32 * 1024 * 1024;

/// Counters for the layer buffer pool, for profiling and tests.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct LayerPoolStats {
    /// Bytes currently held by pooled buffers, in use or idle.
    pub bytes: usize,
    /// The pool's byte budget.
    pub budget: usize,
    /// Number of pooled buffer slots.
    pub slots: usize,
    /// Acquires served by an idle pooled buffer.
    pub hits: u64,
    /// Acquires that allocated a fresh buffer.
    pub misses: u64,
    /// Buffers evicted to stay inside the budget.
    pub evictions: u64,
}

struct Slot {
    /// `None` while a render owns the buffer.
    buffer: Option<PixelBuffer>,
    width: u32,
    height: u32,
    byte_count: usize,
    last_used: u64,
}

/// Reusable layer buffers, sized to demand and trimmed to a budget.
struct LayerPool {
    slots: Vec<Slot>,
    bytes: usize,
    next_access: u64,
    hits: u64,
    misses: u64,
    evictions: u64,
}

impl LayerPool {
    const fn new() -> Self {
        Self {
            slots: Vec::new(),
            bytes: 0,
            next_access: 0,
            hits: 0,
            misses: 0,
            evictions: 0,
        }
    }

    /// Reclaims slots a failed render left empty and trims idle buffers to the
    /// budget. The last slot survives even past the budget, so an oversized
    /// layer stays resident instead of reallocating every frame.
    fn begin_frame(&mut self) {
        self.slots.retain(|slot| {
            if slot.buffer.is_some() {
                return true;
            }
            self.bytes = self.bytes.saturating_sub(slot.byte_count);
            false
        });
        while self.bytes > LAYER_POOL_BUDGET_BYTES && self.slots.len() > 1 {
            let Some((index, _)) = self
                .slots
                .iter()
                .enumerate()
                .filter(|(_, slot)| slot.buffer.is_some())
                .min_by_key(|(_, slot)| slot.last_used)
            else {
                break;
            };
            let slot = self.slots.remove(index);
            self.bytes = self.bytes.saturating_sub(slot.byte_count);
            self.evictions += 1;
        }
    }

    /// Takes a transparent buffer of exactly `width` by `height` pixels.
    fn acquire(&mut self, width: u32, height: u32) -> Result<(usize, PixelBuffer), RenderError> {
        self.acquire_inner(width, height, true)
    }

    /// Takes a buffer of exactly `width` by `height` pixels without clearing
    /// it, for passes that overwrite every pixel before reading any.
    fn acquire_dirty(
        &mut self,
        width: u32,
        height: u32,
    ) -> Result<(usize, PixelBuffer), RenderError> {
        self.acquire_inner(width, height, false)
    }

    fn acquire_inner(
        &mut self,
        width: u32,
        height: u32,
        clear: bool,
    ) -> Result<(usize, PixelBuffer), RenderError> {
        self.next_access = self.next_access.wrapping_add(1);
        let access = self.next_access;
        if let Some(index) = self
            .slots
            .iter()
            .position(|slot| slot.buffer.is_some() && slot.width == width && slot.height == height)
        {
            let slot = &mut self.slots[index];
            let mut buffer = slot.buffer.take().expect("slot holds a buffer");
            if clear {
                for pixel in buffer.pixels_mut() {
                    *pixel = Pixel::TRANSPARENT;
                }
            }
            slot.last_used = access;
            self.hits += 1;
            return Ok((index, buffer));
        }
        let buffer = PixelBuffer::new(width, height).map_err(|_| RenderError::LayerTooLarge)?;
        let byte_count = core::mem::size_of_val(buffer.pixels());
        self.bytes = self.bytes.saturating_add(byte_count);
        self.slots.push(Slot {
            buffer: None,
            width,
            height,
            byte_count,
            last_used: access,
        });
        self.misses += 1;
        Ok((self.slots.len() - 1, buffer))
    }

    /// Returns a finished buffer to its slot for the next frame.
    fn release(&mut self, index: usize, buffer: PixelBuffer) {
        if let Some(slot) = self.slots.get_mut(index) {
            slot.buffer = Some(buffer);
        }
    }

    fn stats(&self) -> LayerPoolStats {
        LayerPoolStats {
            bytes: self.bytes,
            budget: LAYER_POOL_BUDGET_BYTES,
            slots: self.slots.len(),
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
        }
    }
}

thread_local! {
    static POOL: RefCell<LayerPool> = const { RefCell::new(LayerPool::new()) };
}

/// Starts a frame: reclaims abandoned slots and trims the pool to its budget.
pub(super) fn begin_frame() {
    POOL.with(|pool| pool.borrow_mut().begin_frame());
}

/// Takes a transparent layer buffer from the pool.
pub(super) fn acquire(width: u32, height: u32) -> Result<(usize, PixelBuffer), RenderError> {
    POOL.with(|pool| pool.borrow_mut().acquire(width, height))
}

/// Takes a layer buffer without clearing it, for passes that overwrite every
/// pixel before reading any.
pub(super) fn acquire_dirty(width: u32, height: u32) -> Result<(usize, PixelBuffer), RenderError> {
    POOL.with(|pool| pool.borrow_mut().acquire_dirty(width, height))
}

/// Returns a finished layer buffer to the pool.
pub(super) fn release(index: usize, buffer: PixelBuffer) {
    POOL.with(|pool| pool.borrow_mut().release(index, buffer));
}

/// The pool's counters, for [`crate::SoftwareRenderer::layer_cache_stats`].
pub(super) fn stats() -> LayerPoolStats {
    POOL.with(|pool| pool.borrow().stats())
}

/// One finished buffer composited over a target through a rounded clip.
pub(super) struct Composite<'a> {
    /// The outer state — transform, clips, and opacity — positioning the
    /// composite.
    pub state: &'a super::RenderState,
    pub bounds: Rect,
    pub corners: ShapeCorners,
    /// The buffer's top-left in the target's physical pixels.
    pub origin: (u32, u32),
    /// Alpha multiplier applied once over the composed pixels.
    pub fade: f32,
    pub buffer: &'a PixelBuffer,
    /// True when the buffer's RGB bytes are premultiplied-encoded — the
    /// backdrop blur chain's space, matching an sRGB GPU target. False for
    /// straight-alpha layer pixels.
    pub premultiplied: bool,
}

/// Composites a finished buffer over `target` through its rounded clip.
///
/// The outer state — the transform, clips, and opacity in effect at the push —
/// positions the composite; `fade` multiplies with it once, over the composed
/// pixels. The buffer's top-left sits at `origin` in the target's physical
/// pixels.
pub(super) fn composite(
    target: &mut PixelBuffer,
    composite: &Composite<'_>,
    scale_factor: f32,
    scratch: &mut Scratch,
) -> Result<(), RenderError> {
    let bounds = composite.bounds;
    let corners = composite.corners;
    validate_rect(bounds)?;
    validate_corners(corners)?;
    let fade = composite.fade * composite.state.opacity;
    if fade <= 0.0 || bounds.size.width() <= 0.0 || bounds.size.height() <= 0.0 {
        return Ok(());
    }
    let inverse = composite
        .state
        .transform
        .inverse()
        .ok_or(RenderError::SingularTransform)?;
    let field = DistanceField::new(Shape::fill(bounds, corners), inverse, scale_factor);
    let sampler = LayerSampler {
        buffer: composite.buffer,
        origin: composite.origin,
        linear: tables(),
        premultiplied: composite.premultiplied,
    };
    paint_shape(
        target,
        composite.state,
        &field,
        scale_factor,
        scratch,
        &mut |pixel, sample, coverage| {
            sampler.blend(pixel, sample.x, sample.y, fade * coverage);
        },
        &mut |y, _line, start, span| {
            for (pixel, x) in span.iter_mut().zip(start..) {
                sampler.blend(pixel, x, y, fade);
            }
        },
    );
    Ok(())
}

/// Bilinear sampling of a layer buffer in premultiplied linear light, the
/// space an sRGB GPU target filters in.
struct LayerSampler<'a> {
    buffer: &'a PixelBuffer,
    origin: (u32, u32),
    linear: &'static Tables,
    /// True when the buffer's RGB bytes are already premultiplied-encoded.
    premultiplied: bool,
}

impl LayerSampler<'_> {
    /// Blends the layer over one target pixel with `fade` applied once.
    fn blend(&self, pixel: &mut Pixel, x: u32, y: u32, fade: f32) {
        if fade <= 0.0 {
            return;
        }
        let sampled = self.sample(x, y);
        let alpha = sampled[3] * fade;
        if alpha <= 0.0 {
            return;
        }
        *pixel = self.linear.blend(
            *pixel,
            [sampled[0] * fade, sampled[1] * fade, sampled[2] * fade],
            alpha,
        );
    }

    /// The premultiplied linear sample under the target pixel's centre.
    fn sample(&self, x: u32, y: u32) -> [f32; 4] {
        // The layer's pixel grid is the target's grid shifted by `origin`, so
        // the sample position is a plain translation — the transform is baked
        // into the layer's pixels already.
        let fx = as_logical_coordinate(x) + 0.5 - as_logical_coordinate(self.origin.0) - 0.5;
        let fy = as_logical_coordinate(y) + 0.5 - as_logical_coordinate(self.origin.1) - 0.5;
        let x0 = fx.floor();
        let y0 = fy.floor();
        let tx = fx - x0;
        let ty = fy - y0;
        let width = self.buffer.width();
        let height = self.buffer.height();
        let left = clamp_texel(x0, width);
        let right = clamp_texel(x0 + 1.0, width);
        let top = clamp_texel(y0, height);
        let bottom = clamp_texel(y0 + 1.0, height);
        let c00 = self.texel(left, top);
        let c10 = self.texel(right, top);
        let c01 = self.texel(left, bottom);
        let c11 = self.texel(right, bottom);
        let mut sampled = [0.0; 4];
        for channel in 0..4 {
            let top = c00[channel] + (c10[channel] - c00[channel]) * tx;
            let bottom = c01[channel] + (c11[channel] - c01[channel]) * tx;
            sampled[channel] = top + (bottom - top) * ty;
        }
        sampled
    }

    /// One texel, decoded to linear light and premultiplied.
    fn texel(&self, x: u32, y: u32) -> [f32; 4] {
        let pixel = self.buffer.get(x, y).unwrap_or(Pixel::TRANSPARENT);
        let alpha = f32::from(pixel.alpha) / 255.0;
        if self.premultiplied {
            return [
                self.linear.decode_byte(pixel.red),
                self.linear.decode_byte(pixel.green),
                self.linear.decode_byte(pixel.blue),
                alpha,
            ];
        }
        [
            self.linear.decode_byte(pixel.red) * alpha,
            self.linear.decode_byte(pixel.green) * alpha,
            self.linear.decode_byte(pixel.blue) * alpha,
            alpha,
        ]
    }
}

/// Clamps a texel coordinate to the buffer, the GPU's clamp-to-edge sampler.
pub(super) fn clamp_texel(coordinate: f32, limit: u32) -> u32 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        coordinate.clamp(0.0, as_logical_coordinate(limit.saturating_sub(1))) as u32
    }
}
