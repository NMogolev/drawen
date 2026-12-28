//! Kawase backdrop blur: capture, blur, and replace in place.
//!
//! A backdrop blur samples the pixels painted so far beneath its bounds,
//! runs a Kawase blur over the capture, and composites the result back
//! through the same rounded-box distance field every shape uses. The blur
//! chain mirrors the GPU executors pass for pass: the capture stores
//! premultiplied linear light encoded as sRGB bytes — exactly what an sRGB
//! GPU target holds — and every down/up pass decodes, filters bilinearly
//! with clamp-to-edge, and re-encodes, so the software reference agrees
//! with the GPU within rounding.
//!
//! The chain halves the buffer once per pass, then upsamples back into the
//! down chain's own buffers: each up step overwrites a buffer the down
//! chain already consumed, so a blur of `k` passes holds `k + 1` pooled
//! buffers instead of `2k + 1`. Buffers come from the layer pool, sharing
//! its byte budget and LRU eviction.

use drawen_core::{Rect, ShapeCorners};
use drawen_render::backdrop_passes;

use crate::linear::{Tables, tables};
use crate::{Pixel, PixelBuffer};

use super::layer::{self, clamp_texel};
use super::{
    RenderError, RenderState, Scratch, as_logical_coordinate, physical_bounds, validate_corners,
    validate_rect,
};

/// Blurs the content painted so far beneath `bounds`, in place.
///
/// The current state positions the effect and fades it: at zero opacity the
/// blur is a no-op, and a partial opacity cross-fades the blurred pixels
/// with the content beneath, which is how an entering scrim fades its blur
/// in with the rest of the overlay.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply(
    target: &mut PixelBuffer,
    state: &RenderState,
    bounds: Rect,
    corners: ShapeCorners,
    radius: f32,
    refraction: f32,
    chromatic: f32,
    saturation: f32,
    brightness: f32,
    scale_factor: f32,
    scratch: &mut Scratch,
) -> Result<(), RenderError> {
    validate_rect(bounds)?;
    validate_corners(corners)?;
    if !radius.is_finite()
        || !refraction.is_finite()
        || !chromatic.is_finite()
        || !saturation.is_finite()
        || !brightness.is_finite()
        || !state.transform.is_finite()
    {
        return Err(RenderError::NonFiniteGeometry);
    }
    let (start_x, start_y, end_x, end_y) =
        physical_bounds(bounds, state.transform, target, scale_factor);
    let width = end_x - start_x;
    let height = end_y - start_y;
    let passes = backdrop_passes(radius, scale_factor, width, height);
    let has_color_filter =
        (saturation - 1.0).abs() > f32::EPSILON || (brightness - 1.0).abs() > f32::EPSILON;
    let has_glass = refraction > 0.0 || chromatic > 0.0;
    if width == 0
        || height == 0
        || state.opacity <= 0.0
        || (passes == 0 && !has_color_filter && !has_glass)
    {
        return Ok(());
    }
    let linear = tables();
    let mut sizes = Vec::with_capacity(passes + 1);
    sizes.push((width, height));
    for _ in 0..passes {
        let (w, h) = *sizes.last().expect("the chain starts at the capture size");
        sizes.push((1.max(w / 2), 1.max(h / 2)));
    }
    let mut slots = Vec::with_capacity(passes + 1);
    let mut buffers = Vec::with_capacity(passes + 1);
    for &(w, h) in &sizes {
        // Every pass overwrites its whole buffer before reading it, so the
        // pool hands the buffers out uncleared.
        let (slot, buffer) = layer::acquire_dirty(w, h)?;
        slots.push(slot);
        buffers.push(buffer);
    }
    capture(linear, target, (start_x, start_y), &mut buffers[0]);
    for index in 0..passes {
        let (head, tail) = buffers.split_at_mut(index + 1);
        downsample(linear, &head[index], &mut tail[0]);
    }
    // Upsample back into the down chain's buffers: step `index` reads
    // `buffers[index]` and overwrites `buffers[index - 1]`, which the down
    // chain already consumed. The last step lands in the capture buffer.
    for index in (1..=passes).rev() {
        let (head, tail) = buffers.split_at_mut(index);
        upsample(linear, &tail[0], &mut head[index - 1]);
    }
    if has_color_filter {
        apply_color_filter(
            linear,
            &mut buffers[0],
            saturation.max(0.0),
            brightness.max(0.0),
        );
    }
    // Software fallback for liquid-glass refraction / chromatic dispersion:
    // add a soft top-edge Fresnel highlight to the blurred capture before
    // `layer::composite` clips it through `corners`. Plain blurs (`0.0, 0.0`)
    // skip this pass completely.
    if has_glass {
        apply_software_rim_fallback(linear, &mut buffers[0], refraction);
    }
    layer::composite(
        target,
        &layer::Composite {
            state,
            bounds,
            corners,
            origin: (start_x, start_y),
            fade: 1.0,
            buffer: &buffers[0],
            premultiplied: true,
        },
        scale_factor,
        scratch,
    )?;
    for (slot, buffer) in slots.into_iter().zip(buffers) {
        layer::release(slot, buffer);
    }
    Ok(())
}

/// Copies the target pixels beneath the capture into premultiplied-encoded
/// sRGB bytes, the space an sRGB GPU target stores premultiplied output in.
fn capture(linear: &Tables, target: &PixelBuffer, origin: (u32, u32), dest: &mut PixelBuffer) {
    let width = dest.width();
    let height = dest.height();
    let source = target.pixels();
    let destination = dest.pixels_mut();
    for y in 0..height {
        let source_row = (origin.1 + y) * target.width() + origin.0;
        let dest_row = y * width;
        for x in 0..width {
            let pixel = source[(source_row + x) as usize];
            let alpha = f32::from(pixel.alpha) / 255.0;
            destination[(dest_row + x) as usize] = Pixel::rgba(
                linear.encode(linear.decode_byte(pixel.red) * alpha),
                linear.encode(linear.decode_byte(pixel.green) * alpha),
                linear.encode(linear.decode_byte(pixel.blue) * alpha),
                pixel.alpha,
            );
        }
    }
}

/// One Kawase downsample: the centre weighted four plus the four half-texel
/// diagonal neighbours, over eight. Matches the GPU fragment exactly.
fn downsample(linear: &Tables, source: &PixelBuffer, dest: &mut PixelBuffer) {
    let sw = as_logical_coordinate(source.width());
    let sh = as_logical_coordinate(source.height());
    let dw = as_logical_coordinate(dest.width());
    let dh = as_logical_coordinate(dest.height());
    for y in 0..dest.height() {
        let v = (as_logical_coordinate(y) + 0.5) / dh * sh - 0.5;
        for x in 0..dest.width() {
            let u = (as_logical_coordinate(x) + 0.5) / dw * sw - 0.5;
            let mut sum = weighted(sample(linear, source, u, v), 4.0);
            add(&mut sum, sample(linear, source, u - 0.5, v - 0.5), 1.0);
            add(&mut sum, sample(linear, source, u + 0.5, v + 0.5), 1.0);
            add(&mut sum, sample(linear, source, u + 0.5, v - 0.5), 1.0);
            add(&mut sum, sample(linear, source, u - 0.5, v + 0.5), 1.0);
            store(linear, dest, x, y, sum, 8.0);
        }
    }
}

/// One Kawase upsample: the four half-texel diagonals weighted two plus the
/// four one-texel axes, over twelve. Matches the GPU fragment exactly.
fn upsample(linear: &Tables, source: &PixelBuffer, dest: &mut PixelBuffer) {
    let sw = as_logical_coordinate(source.width());
    let sh = as_logical_coordinate(source.height());
    let dw = as_logical_coordinate(dest.width());
    let dh = as_logical_coordinate(dest.height());
    for y in 0..dest.height() {
        let v = (as_logical_coordinate(y) + 0.5) / dh * sh - 0.5;
        for x in 0..dest.width() {
            let u = (as_logical_coordinate(x) + 0.5) / dw * sw - 0.5;
            let mut sum = weighted(sample(linear, source, u - 1.0, v), 1.0);
            add(&mut sum, sample(linear, source, u - 0.5, v + 0.5), 2.0);
            add(&mut sum, sample(linear, source, u, v + 1.0), 1.0);
            add(&mut sum, sample(linear, source, u + 0.5, v + 0.5), 2.0);
            add(&mut sum, sample(linear, source, u + 1.0, v), 1.0);
            add(&mut sum, sample(linear, source, u + 0.5, v - 0.5), 2.0);
            add(&mut sum, sample(linear, source, u, v - 1.0), 1.0);
            add(&mut sum, sample(linear, source, u - 0.5, v - 0.5), 2.0);
            store(linear, dest, x, y, sum, 12.0);
        }
    }
}

/// One bilinear sample in premultiplied linear light, clamped to the edge.
fn sample(linear: &Tables, source: &PixelBuffer, u: f32, v: f32) -> [f32; 4] {
    let x0 = u.floor();
    let y0 = v.floor();
    let tx = u - x0;
    let ty = v - y0;
    let left = clamp_texel(x0, source.width());
    let right = clamp_texel(x0 + 1.0, source.width());
    let top = clamp_texel(y0, source.height());
    let bottom = clamp_texel(y0 + 1.0, source.height());
    let c00 = texel(linear, source, left, top);
    let c10 = texel(linear, source, right, top);
    let c01 = texel(linear, source, left, bottom);
    let c11 = texel(linear, source, right, bottom);
    let mut sampled = [0.0; 4];
    for channel in 0..4 {
        let top = c00[channel] + (c10[channel] - c00[channel]) * tx;
        let bottom = c01[channel] + (c11[channel] - c01[channel]) * tx;
        sampled[channel] = top + (bottom - top) * ty;
    }
    sampled
}

/// One texel of the blur chain: sRGB-decoded RGB, linear alpha, already
/// premultiplied by the capture.
fn texel(linear: &Tables, source: &PixelBuffer, x: u32, y: u32) -> [f32; 4] {
    let pixel = source.get(x, y).unwrap_or(Pixel::TRANSPARENT);
    [
        linear.decode_byte(pixel.red),
        linear.decode_byte(pixel.green),
        linear.decode_byte(pixel.blue),
        f32::from(pixel.alpha) / 255.0,
    ]
}

fn weighted(sample: [f32; 4], weight: f32) -> [f32; 4] {
    [
        sample[0] * weight,
        sample[1] * weight,
        sample[2] * weight,
        sample[3] * weight,
    ]
}

fn add(sum: &mut [f32; 4], sample: [f32; 4], weight: f32) {
    for channel in 0..4 {
        sum[channel] += sample[channel] * weight;
    }
}

/// Divides the accumulated sum and re-encodes it as premultiplied sRGB bytes,
/// the round trip an sRGB GPU target performs on every pass.
fn store(linear: &Tables, dest: &mut PixelBuffer, x: u32, y: u32, sum: [f32; 4], divisor: f32) {
    let alpha = (sum[3] / divisor * 255.0).round().clamp(0.0, 255.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let alpha = alpha as u8;
    let index = (y * dest.width() + x) as usize;
    dest.pixels_mut()[index] = Pixel::rgba(
        linear.encode(sum[0] / divisor),
        linear.encode(sum[1] / divisor),
        linear.encode(sum[2] / divisor),
        alpha,
    );
}

/// Applies linear-light saturation and brightness to premultiplied sRGB pixels
/// in place, preserving alpha and matching the GPU composite shader.
fn apply_color_filter(linear: &Tables, buffer: &mut PixelBuffer, saturation: f32, brightness: f32) {
    for pixel in buffer.pixels_mut() {
        let alpha = f32::from(pixel.alpha) / 255.0;
        if alpha <= 0.0 {
            continue;
        }
        let r = linear.decode_byte(pixel.red);
        let g = linear.decode_byte(pixel.green);
        let b = linear.decode_byte(pixel.blue);
        let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let r = ((luma + (r - luma) * saturation) * brightness).clamp(0.0, alpha);
        let g = ((luma + (g - luma) * saturation) * brightness).clamp(0.0, alpha);
        let b = ((luma + (b - luma) * saturation) * brightness).clamp(0.0, alpha);
        *pixel = Pixel::rgba(
            linear.encode(r),
            linear.encode(g),
            linear.encode(b),
            pixel.alpha,
        );
    }
}

/// Software fallback for liquid-glass refraction/chromatic dispersion: adds a
/// subtle edge Fresnel highlight (brighter near the top rim) to the blurred
/// capture before `layer::composite` clips it through `ShapeCorners`.
fn apply_software_rim_fallback(linear: &Tables, buffer: &mut PixelBuffer, refraction: f32) {
    let width = buffer.width();
    let height = buffer.height();
    if width == 0 || height == 0 {
        return;
    }
    let w = as_logical_coordinate(width);
    let h = as_logical_coordinate(height);
    let rim = (w.min(h) * 0.22).clamp(6.0, 32.0);
    let gain = (refraction / 8.0).clamp(0.25, 1.0);
    let pixels = buffer.pixels_mut();
    for y in 0..height {
        let fy = as_logical_coordinate(y) + 0.5;
        let dy = fy.min(h - fy);
        let top_bias = if fy < h * 0.5 { 1.0 } else { 0.35 };
        for x in 0..width {
            let fx = as_logical_coordinate(x) + 0.5;
            let dx = fx.min(w - fx);
            let dist = dx.min(dy);
            if dist >= rim {
                continue;
            }
            let edge = 1.0 - dist / rim;
            let fresnel = edge * edge * edge;
            let sheen = (0.06 + 0.14 * top_bias) * fresnel * gain;
            let index = (y * width + x) as usize;
            let pixel = pixels[index];
            let alpha = f32::from(pixel.alpha) / 255.0;
            if alpha <= 0.0 {
                continue;
            }
            let add_lin = sheen * alpha;
            pixels[index] = Pixel::rgba(
                linear.encode((linear.decode_byte(pixel.red) + add_lin).min(alpha)),
                linear.encode((linear.decode_byte(pixel.green) + add_lin).min(alpha)),
                linear.encode((linear.decode_byte(pixel.blue) + add_lin).min(alpha)),
                pixel.alpha,
            );
        }
    }
}
