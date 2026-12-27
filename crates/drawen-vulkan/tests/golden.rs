//! Golden-image parity between the Vulkan executor and the software reference.
//!
//! The software renderer follows the GPU executors' model: the same signed
//! distance and coverage on every shape edge, the same ramp sampling and
//! dithering for gradients, blending in linear light, and glyph bitmaps composed
//! once and nearest-sampled. The two therefore agree within rounding everywhere.
//! The comparison demands equality within one byte level inside shapes, a few
//! levels on antialiased edges, where GPU precision for `pow`, texture
//! filtering, and `fwidth` varies between vendors, and a small mean difference
//! on those edges, so a systematic shift is still caught.
//!
//! Machines without a Vulkan loader or device skip instead of failing.

use std::sync::Arc;

use drawen_core::{Affine, Color, Point, Rect, Size};
use drawen_render::{
    DisplayList, FontdueTextShaper, FrameDamage, Gradient, GradientStop, PaintContext, RasterImage,
    TextStyle, TextureId,
};
use drawen_software::{PixelBuffer, SoftwareRenderer};
use drawen_vulkan::{Error, PresentStatus, VulkanRenderer, WindowRenderer};
use ember::{Context, Format, StagingRing, Texture, TextureUsage};

const WIDTH: u32 = 256;
const HEIGHT: u32 = 192;

/// Each test builds its own Vulkan device. Serialize them so concurrent
/// device creation never stresses the driver; ignore poisoning so a panic in
/// one test does not cascade into the rest.
static GPU: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn gpu_lock() -> std::sync::MutexGuard<'static, ()> {
    GPU.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn context() -> Option<Context> {
    match Context::builder().build() {
        Ok(context) => Some(context),
        Err(error) if error.is_missing_vulkan() => {
            eprintln!("no Vulkan available on this machine; skipping");
            None
        }
        Err(error) => panic!("unexpected context error: {error}"),
    }
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect::new(Point::new(x, y), Size::new(width, height).unwrap())
}

/// The parity scene. Every color is opaque, so a difference inside a shape can
/// only come from coverage or rounding. `card_x` moves the red card, which the
/// damage test uses to change one region between frames.
fn scene(card_x: f32) -> DisplayList {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 256.0, 192.0), Color::rgba8(24, 28, 36, 255));
    paint.fill_rect(
        rect(card_x, 12.0, 80.0, 48.0),
        Color::rgba8(220, 60, 50, 255),
    );
    paint.fill_rounded_rect(
        rect(110.0, 16.0, 90.0, 60.0),
        14.0,
        Color::rgba8(60, 160, 220, 255),
    );
    paint.stroke_rect(
        rect(16.0, 80.0, 70.0, 40.0),
        3.0,
        Color::rgba8(240, 200, 60, 255),
    );
    paint.stroke_rounded_rect(
        rect(120.0, 96.0, 80.0, 56.0),
        12.0,
        2.5,
        Color::rgba8(120, 220, 140, 255),
    );
    paint.draw_shadow(
        rect(30.0, 140.0, 60.0, 36.0),
        8.0,
        6.0,
        Color::rgba8(0, 0, 0, 255),
    );
    paint.fill_rounded_rect(
        rect(30.0, 138.0, 60.0, 36.0),
        8.0,
        Color::rgba8(235, 235, 240, 255),
    );
    paint.with_clip(rect(150.0, 150.0, 40.0, 30.0), |paint| {
        paint.fill_rect(
            rect(140.0, 140.0, 80.0, 60.0),
            Color::rgba8(200, 80, 200, 255),
        );
    });
    paint.with_save(|paint| {
        paint.translate(Point::new(214.0, 30.0));
        paint.transform(Affine::rotate(0.35));
        paint.fill_rect(
            rect(-16.0, -11.0, 32.0, 22.0),
            Color::rgba8(230, 130, 50, 255),
        );
    });
    list
}

/// A 128x96 logical scene for the scale-factor and resize tests.
fn small_scene() -> DisplayList {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 128.0, 96.0), Color::rgba8(24, 28, 36, 255));
    paint.fill_rounded_rect(
        rect(10.0, 10.0, 50.0, 30.0),
        8.0,
        Color::rgba8(60, 160, 220, 255),
    );
    paint.stroke_rect(
        rect(70.0, 20.0, 40.0, 50.0),
        2.0,
        Color::rgba8(240, 200, 60, 255),
    );
    paint.with_clip(rect(20.0, 60.0, 30.0, 20.0), |paint| {
        paint.fill_rect(
            rect(10.0, 50.0, 60.0, 40.0),
            Color::rgba8(200, 80, 200, 255),
        );
    });
    list
}

/// A scene of gradients over the same background as [`scene`].
///
/// The first ramp changes by about one 8-bit level every sixteen pixels, which
/// is where an undithered ramp shows visible bands. The others cover several
/// stops, a radial ramp, rounded corners, a ramp that fades through a
/// transparent stop, and a ramp drawn under a transform.
fn gradient_scene() -> DisplayList {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 256.0, 192.0), Color::rgba8(24, 28, 36, 255));
    paint.fill_gradient(
        rect(8.0, 8.0, 240.0, 36.0),
        Gradient::linear(
            0.0,
            vec![
                GradientStop::new(0.0, Color::rgb(0.50, 0.52, 0.55)),
                GradientStop::new(1.0, Color::rgb(0.56, 0.54, 0.50)),
            ],
        ),
    );
    paint.fill_rounded_gradient(
        rect(8.0, 56.0, 110.0, 60.0),
        14.0,
        Gradient::linear(
            35.0,
            vec![
                GradientStop::new(0.0, Color::rgb(1.0, 0.2, 0.1)),
                GradientStop::new(0.5, Color::rgb(1.0, 0.9, 0.2)),
                GradientStop::new(1.0, Color::rgb(0.1, 0.3, 1.0)),
            ],
        ),
    );
    paint.fill_gradient(
        rect(126.0, 56.0, 110.0, 60.0),
        Gradient::radial(vec![
            GradientStop::new(0.0, Color::rgb(1.0, 1.0, 1.0)),
            GradientStop::new(1.0, Color::rgb(0.1, 0.2, 0.6)),
        ]),
    );
    paint.fill_gradient(
        rect(8.0, 128.0, 240.0, 24.0),
        Gradient::linear(
            0.0,
            vec![
                GradientStop::new(0.0, Color::rgba(1.0, 1.0, 1.0, 0.0)),
                GradientStop::new(1.0, Color::rgba(1.0, 0.8, 0.4, 1.0)),
            ],
        ),
    );
    paint.with_save(|paint| {
        paint.translate(Point::new(196.0, 160.0));
        paint.transform(Affine::rotate(0.2));
        paint.fill_gradient(
            rect(-44.0, -16.0, 88.0, 32.0),
            Gradient::linear(
                90.0,
                vec![
                    GradientStop::new(0.0, Color::rgb(0.2, 1.0, 0.5)),
                    GradientStop::new(1.0, Color::rgb(0.1, 0.2, 0.4)),
                ],
            ),
        );
    });
    list
}

/// A scene of layers over the same background as [`scene`]: a rounded
/// half-opacity group with two overlapping fills (the fade must apply once,
/// not per draw), a nested fade, the square opaque fast path, a layer under a
/// rotation, and text inside a faded rounded clip. `card_x` moves the red fill
/// inside the first layer, which the damage test uses to change one region.
fn layer_scene(card_x: f32) -> DisplayList {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 256.0, 192.0), Color::rgba8(24, 28, 36, 255));
    paint.with_layer(rect(16.0, 16.0, 96.0, 64.0), 12.0, 0.5, |paint| {
        paint.fill_rect(
            rect(card_x, 8.0, 80.0, 60.0),
            Color::rgba8(220, 60, 50, 255),
        );
        paint.fill_rect(
            rect(40.0, 32.0, 80.0, 60.0),
            Color::rgba8(60, 160, 220, 255),
        );
    });
    paint.with_layer(rect(140.0, 16.0, 100.0, 80.0), 0.0, 0.75, |paint| {
        paint.with_layer(rect(150.0, 26.0, 60.0, 40.0), 8.0, 0.5, |paint| {
            paint.fill_rect(
                rect(140.0, 16.0, 100.0, 80.0),
                Color::rgba8(120, 220, 140, 255),
            );
            paint.fill_rect(
                rect(170.0, 36.0, 60.0, 40.0),
                Color::rgba8(235, 235, 240, 255),
            );
        });
    });
    // Square and fully opaque: a plain clip, no offscreen target.
    paint.with_layer(rect(16.0, 100.0, 60.0, 40.0), 0.0, 1.0, |paint| {
        paint.fill_rect(
            rect(8.0, 92.0, 100.0, 60.0),
            Color::rgba8(240, 200, 60, 255),
        );
    });
    paint.with_save(|paint| {
        paint.translate(Point::new(200.0, 140.0));
        paint.transform(Affine::rotate(0.3));
        paint.with_layer(rect(-32.0, -20.0, 64.0, 40.0), 6.0, 0.6, |paint| {
            paint.fill_rect(
                rect(-40.0, -28.0, 80.0, 56.0),
                Color::rgba8(230, 130, 50, 255),
            );
        });
    });
    let layout = FontdueTextShaper::ubuntu_light().layout(
        "Layer",
        &TextStyle::new(18.0, Color::WHITE),
        None,
    );
    paint.with_layer(rect(90.0, 110.0, 120.0, 50.0), 10.0, 0.5, |paint| {
        paint.fill_rect(
            rect(80.0, 100.0, 140.0, 70.0),
            Color::rgba8(200, 80, 200, 255),
        );
        paint.draw_text(layout, Point::new(104.0, 126.0));
    });
    list
}

/// A scene of backdrop blurs: a rounded Kawase blur over two hard color
/// edges with a translucent scrim painted over it (the modal pattern), a
/// faded square blur sampling the finished result, and a blur inside a
/// rounded faded layer sampling the layer's own buffer. `card_x` moves the
/// red fill, which the damage test uses to change one region.
fn backdrop_scene(card_x: f32) -> DisplayList {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 256.0, 192.0), Color::rgba8(24, 28, 36, 255));
    paint.fill_rect(
        rect(card_x, 20.0, 60.0, 150.0),
        Color::rgba8(220, 60, 50, 255),
    );
    paint.fill_rect(
        rect(150.0, 40.0, 70.0, 110.0),
        Color::rgba8(60, 160, 220, 255),
    );
    paint.backdrop_blur(rect(60.0, 30.0, 130.0, 130.0), 18.0, 10.0);
    paint.fill_rect(rect(60.0, 30.0, 130.0, 130.0), Color::rgba8(24, 28, 36, 90));
    // A faded blur samples the scrimmed result, cross-fading back over it.
    paint.push_opacity(0.5);
    paint.backdrop_blur(rect(140.0, 100.0, 90.0, 70.0), 0.0, 6.0);
    paint.pop_opacity();
    // Inside a layer the blur samples the layer's own buffer, not the frame.
    paint.with_layer(rect(16.0, 120.0, 80.0, 60.0), 10.0, 0.8, |paint| {
        paint.fill_rect(
            rect(16.0, 120.0, 80.0, 60.0),
            Color::rgba8(120, 220, 140, 255),
        );
        paint.backdrop_blur(rect(24.0, 128.0, 64.0, 44.0), 6.0, 4.0);
    });
    list
}

/// A 64x48 opaque test image: four colored quadrants with a white diagonal.
/// A 1:1 destination puts every texel center on a pixel center, so both
/// renderers' linear sampling reads exact texels.
#[allow(clippy::cast_possible_wrap)]
fn test_image() -> RasterImage {
    let (width, height) = (64u32, 48u32);
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let quadrant = match (x < width / 2, y < height / 2) {
                (true, true) => [200u8, 60, 60, 255],
                (false, true) => [60, 160, 220, 255],
                (true, false) => [120, 220, 140, 255],
                (false, false) => [240, 200, 60, 255],
            };
            let diagonal = (x as i32 - y as i32).abs() < 3;
            let color = if diagonal {
                [250, 250, 250, 255]
            } else {
                quadrant
            };
            let offset = ((y * width + x) * 4) as usize;
            pixels[offset..offset + 4].copy_from_slice(&color);
        }
    }
    RasterImage::new(width, height, pixels).unwrap()
}

/// Background plus the test image drawn 1:1 at `image_x`, with a shape painted
/// over part of it so shape/image interleaving is exercised.
fn image_scene(image_x: f32) -> DisplayList {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 256.0, 192.0), Color::rgba8(24, 28, 36, 255));
    paint.draw_image(test_image(), rect(image_x, 30.0, 64.0, 48.0));
    paint.fill_rounded_rect(
        rect(image_x + 40.0, 60.0, 60.0, 40.0),
        8.0,
        Color::rgba8(235, 235, 240, 255),
    );
    list
}

/// A large light text run on the dark background. The font is big enough that
/// glyph strokes have full-coverage interiors, and both renderers draw the
/// same composed glyph bitmap, so the run is compared with the same tolerances
/// as shapes. `text_x` slides the run for the damage test.
fn text_scene(text_x: f32) -> DisplayList {
    let layout = FontdueTextShaper::ubuntu_light().layout(
        "Drawen",
        &TextStyle::new(42.0, Color::rgba8(235, 235, 240, 255)),
        None,
    );
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 256.0, 192.0), Color::rgba8(24, 28, 36, 255));
    paint.draw_text(layout, Point::new(text_x, 40.0));
    // A card painted over part of the text exercises shape/text interleaving.
    paint.fill_rounded_rect(
        rect(text_x + 130.0, 96.0, 80.0, 40.0),
        8.0,
        Color::rgba8(60, 160, 220, 255),
    );
    list
}

/// Uploads `image` into a standalone ember texture, the way an external
/// producer (a browser surface or a video decoder) would publish GPU pixels.
fn gpu_texture(context: &Context, ring: &mut StagingRing, image: &RasterImage) -> Texture {
    let mut texture = Texture::new(
        context,
        image.width(),
        image.height(),
        Format::Rgba8Unorm,
        TextureUsage::SAMPLED | TextureUsage::TRANSFER_DST,
    )
    .unwrap();
    texture.upload(ring, image.pixels()).unwrap();
    texture
}

/// The image scene with the raster image replaced by a registered external
/// texture drawn at the same destination. Opaque pixels make the two paths
/// produce identical output: premultiplied equals straight at alpha 255.
fn external_scene(texture: TextureId, texture_x: f32) -> DisplayList {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 256.0, 192.0), Color::rgba8(24, 28, 36, 255));
    paint.draw_texture(texture, rect(texture_x, 30.0, 64.0, 48.0));
    paint.fill_rounded_rect(
        rect(texture_x + 40.0, 60.0, 60.0, 40.0),
        8.0,
        Color::rgba8(235, 235, 240, 255),
    );
    list
}

/// A solid-color image; scaled draws of solid content still match the software
/// reference exactly in the interior, whatever the sampler.
fn solid_image(width: u32, height: u32, color: [u8; 4]) -> RasterImage {
    let pixels = (0..width * height).flat_map(|_| color).collect();
    RasterImage::new(width, height, pixels).unwrap()
}

/// One opaque full-target video frame: horizontal color bands plus a white
/// stripe, both shifted by the frame index so every frame is distinct.
fn video_frame(frame: u32) -> RasterImage {
    let (width, height) = (WIDTH, HEIGHT);
    let palette = [
        [200u8, 60, 60, 255],
        [60, 160, 220, 255],
        [120, 220, 140, 255],
    ];
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let mut color = palette[((y / 24 + frame) % 3) as usize];
            if x == frame * 40 + 20 {
                color = [250, 250, 250, 255];
            }
            let offset = ((y * width + x) * 4) as usize;
            pixels[offset..offset + 4].copy_from_slice(&color);
        }
    }
    RasterImage::new(width, height, pixels).unwrap()
}

/// The sRGB transfer functions, mirroring the quad shaders' piecewise curve.
fn srgb_to_linear(value: f32) -> f32 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(value: f32) -> f32 {
    if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}

/// Compares straight sRGBA bytes against the software reference.
///
/// Pixels inside shapes must match within one byte level: decode, blend, and
/// encode each round once. Edge pixels may differ by up to three levels,
/// since GPU precision for `pow`, texture filtering, and `fwidth` varies
/// between vendors, but their color must stay inside the component-wise range
/// of the surrounding reference pixels, because blending cannot produce a
/// color outside the gamut of its inputs. The mean edge difference must stay
/// far below one level, so an edge shifted by a pixel, which differs by
/// hundreds of levels, fails.
fn assert_parity(reference: &PixelBuffer, actual: &[u8], width: u32, height: u32, label: &str) {
    assert_parity_impl(reference, actual, width, height, label, 3, 0.5);
}

#[allow(
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn assert_parity_impl(
    reference: &PixelBuffer,
    actual: &[u8],
    width: u32,
    height: u32,
    label: &str,
    edge_tolerance: u8,
    mean_limit: f64,
) {
    let w = width as usize;
    let h = height as usize;
    assert_eq!(actual.len(), w * h * 4, "{label}: readback size");
    let pixels = reference.pixels();
    let at = |x: usize, y: usize| -> [u8; 4] {
        let pixel = pixels[y * w + x];
        [pixel.red, pixel.green, pixel.blue, pixel.alpha]
    };
    let mut edge = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            let center = at(x, y);
            'neighbors: for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    let nx = x as i32 + dx;
                    let ny = y as i32 + dy;
                    if nx >= 0
                        && ny >= 0
                        && (nx as usize) < w
                        && (ny as usize) < h
                        && at(nx as usize, ny as usize) != center
                    {
                        edge[y * w + x] = true;
                        break 'neighbors;
                    }
                }
            }
        }
    }
    // Dilate the edge mask by one pixel: a small precision difference in
    // coverage can move a blend to the next byte level one pixel further
    // out, and that is still an edge effect.
    let mut near_edge = edge.clone();
    for y in 0..h {
        for x in 0..w {
            if !edge[y * w + x] {
                continue;
            }
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    let nx = x as i32 + dx;
                    let ny = y as i32 + dy;
                    if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                        near_edge[ny as usize * w + nx as usize] = true;
                    }
                }
            }
        }
    }
    // Both renderers antialias the outer boundary of every quad, including a
    // full-canvas background fill, but the comparison stays conservative
    // there: a two-pixel canvas border counts as edge.
    for y in 0..h {
        for x in 0..w {
            if x < 2 || y < 2 || x + 2 >= w || y + 2 >= h {
                near_edge[y * w + x] = true;
            }
        }
    }
    let mut failures = Vec::new();
    let mut max_edge_diff = 0u8;
    let mut max_interior_diff = 0u8;
    let mut interior_count = 0u64;
    let mut edge_diff_sum = 0u64;
    let mut edge_count = 0u64;
    for y in 0..h {
        for x in 0..w {
            let index = y * w + x;
            let expected = at(x, y);
            let got = [
                actual[index * 4],
                actual[index * 4 + 1],
                actual[index * 4 + 2],
                actual[index * 4 + 3],
            ];
            let diff = expected
                .iter()
                .zip(got.iter())
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap();
            let tolerance = if near_edge[index] { edge_tolerance } else { 1 };
            if near_edge[index] {
                max_edge_diff = max_edge_diff.max(diff);
                edge_diff_sum += u64::from(diff);
                edge_count += 1;
            } else {
                max_interior_diff = max_interior_diff.max(diff);
                interior_count += 1;
            }
            if diff > tolerance {
                failures.push(format!(
                    "({x},{y}) expected {expected:?} got {got:?} (diff {diff}, tolerance {tolerance})"
                ));
                continue;
            }
            if near_edge[index] {
                // Coverage may differ slightly, but the blended color must stay
                // within the local reference gamut (5x5 neighborhood, small
                // margin for rounding). The wider window catches stroke
                // corners, where two antialiased edges meet diagonally.
                let mut low = [255u8; 4];
                let mut high = [0u8; 4];
                for dy in -2i32..=2 {
                    for dx in -2i32..=2 {
                        let nx = (x as i32 + dx).clamp(0, w as i32 - 1) as usize;
                        let ny = (y as i32 + dy).clamp(0, h as i32 - 1) as usize;
                        let neighbor = at(nx, ny);
                        for c in 0..4 {
                            low[c] = low[c].min(neighbor[c]);
                            high[c] = high[c].max(neighbor[c]);
                        }
                    }
                }
                for c in 0..4 {
                    let in_gamut =
                        got[c] >= low[c].saturating_sub(3) && got[c] <= high[c].saturating_add(3);
                    if !in_gamut {
                        failures.push(format!(
                            "({x},{y}) channel {c}: got {} outside local gamut [{low:?}, {high:?}]",
                            got[c]
                        ));
                    }
                }
            }
        }
    }
    eprintln!(
        "{label}: max edge diff {max_edge_diff}, mean edge diff {:.2} over {edge_count} edge \
         pixels; max interior diff {max_interior_diff} over {interior_count} pixels",
        edge_diff_sum as f64 / edge_count.max(1) as f64
    );
    let mean_edge_diff = edge_diff_sum as f64 / edge_count.max(1) as f64;
    assert!(
        mean_edge_diff <= mean_limit,
        "{label}: mean edge diff {mean_edge_diff:.2} exceeds {mean_limit} (systematic edge shift?)"
    );
    assert!(
        failures.is_empty(),
        "{label}: {} pixels diverge; first: {}",
        failures.len(),
        failures
            .iter()
            .take(8)
            .cloned()
            .collect::<Vec<_>>()
            .join("; ")
    );
}

#[test]
fn shapes_match_software_reference() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let list = scene(12.0);
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let actual = renderer.read_pixels(&mut ring).unwrap();
    let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
    SoftwareRenderer.render(&list, &mut reference).unwrap();
    assert_parity(&reference, &actual, WIDTH, HEIGHT, "shapes");
}

#[test]
fn gradients_match_software_reference() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let list = gradient_scene();
    for scale in [1.0, 1.5, 2.0] {
        renderer.render(&list, scale, FrameDamage::Full).unwrap();
        let actual = renderer.read_pixels(&mut ring).unwrap();
        let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
        SoftwareRenderer
            .render_with_scale_factor(&list, &mut reference, scale)
            .unwrap();
        assert_parity(
            &reference,
            &actual,
            WIDTH,
            HEIGHT,
            &format!("gradients at {scale}x"),
        );
    }
}

#[test]
fn layers_match_software_reference() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let list = layer_scene(8.0);
    for scale in [1.0, 1.5, 2.0] {
        renderer.render(&list, scale, FrameDamage::Full).unwrap();
        let actual = renderer.read_pixels(&mut ring).unwrap();
        let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
        SoftwareRenderer
            .render_with_scale_factor(&list, &mut reference, scale)
            .unwrap();
        assert_parity(
            &reference,
            &actual,
            WIDTH,
            HEIGHT,
            &format!("layers at {scale}x"),
        );
    }
}

#[test]
fn layer_damage_repaint_matches_full_render() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let before = layer_scene(8.0);
    renderer.render(&before, 1.0, FrameDamage::Full).unwrap();
    let retained = renderer.read_pixels(&mut ring).unwrap();
    let after = layer_scene(40.0);
    // Covers the red fill's old (8..88) and new (40..120) placement inside
    // the first layer; the layer's composite is clipped to this region.
    let damage = rect(4.0, 4.0, 124.0, 72.0);
    renderer
        .render(&after, 1.0, FrameDamage::Region(damage))
        .unwrap();
    let actual = renderer.read_pixels(&mut ring).unwrap();
    let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
    SoftwareRenderer.render(&after, &mut reference).unwrap();
    assert_parity(&reference, &actual, WIDTH, HEIGHT, "layer damage repaint");
    // Outside the damage region the retained pixels must be bit-identical.
    for y in 0..HEIGHT as usize {
        for x in 0..WIDTH as usize {
            let inside = (4..128).contains(&x) && (4..76).contains(&y);
            if !inside {
                let index = (y * WIDTH as usize + x) * 4;
                assert_eq!(
                    actual[index..index + 4],
                    retained[index..index + 4],
                    "pixel ({x},{y}) outside damage changed"
                );
            }
        }
    }
}

#[test]
fn layer_targets_reuse_across_frames() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let list = layer_scene(8.0);
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let first = renderer.stats();
    assert!(first.layer_target_bytes > 0, "offscreen layers were drawn");
    assert!(
        first.layer_buffer_bytes > 0,
        "composite quads were uploaded"
    );
    renderer.read_pixels(&mut ring).unwrap();
    // An unchanged scene reuses every pooled target by exact size.
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let second = renderer.stats();
    assert_eq!(second.layer_target_bytes, first.layer_target_bytes);
    assert_eq!(second.layer_buffer_bytes, first.layer_buffer_bytes);
    // A layer-free frame keeps the pool resident but records no composites.
    renderer
        .render(&scene(12.0), 1.0, FrameDamage::Full)
        .unwrap();
    let third = renderer.stats();
    assert_eq!(third.layer_target_bytes, first.layer_target_bytes);
    let pixels = renderer.read_pixels(&mut ring).unwrap();
    let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
    SoftwareRenderer
        .render(&scene(12.0), &mut reference)
        .unwrap();
    assert_parity(&reference, &pixels, WIDTH, HEIGHT, "after layers");
}

#[test]
fn layer_bounds_outside_the_frame_clamp_identically() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 256.0, 192.0), Color::rgba8(24, 28, 36, 255));
    // A group fade at the frame origin inflates past the top-left corner; the
    // offscreen target clamps to the frame in every backend, and the rounded
    // composite still lands on the same pixels.
    paint.with_layer(rect(-12.0, -12.0, 120.0, 90.0), 10.0, 0.5, |paint| {
        paint.fill_rect(
            rect(-12.0, -12.0, 120.0, 90.0),
            Color::rgba8(220, 60, 50, 255),
        );
        paint.fill_rect(
            rect(20.0, 20.0, 80.0, 60.0),
            Color::rgba8(60, 160, 220, 255),
        );
    });
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let actual = renderer.read_pixels(&mut ring).unwrap();
    let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
    SoftwareRenderer.render(&list, &mut reference).unwrap();
    assert_parity(&reference, &actual, WIDTH, HEIGHT, "out-of-frame layer");
}

#[test]
fn backdrops_match_software_reference() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let list = backdrop_scene(8.0);
    for scale in [1.0, 1.5, 2.0] {
        renderer.render(&list, scale, FrameDamage::Full).unwrap();
        let actual = renderer.read_pixels(&mut ring).unwrap();
        let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
        SoftwareRenderer
            .render_with_scale_factor(&list, &mut reference, scale)
            .unwrap();
        assert_parity(
            &reference,
            &actual,
            WIDTH,
            HEIGHT,
            &format!("backdrops at {scale}x"),
        );
    }
}

#[test]
fn backdrop_damage_repaint_matches_full_render() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let before = backdrop_scene(8.0);
    renderer.render(&before, 1.0, FrameDamage::Full).unwrap();
    let retained = renderer.read_pixels(&mut ring).unwrap();
    let after = backdrop_scene(40.0);
    // Covers the red fill's old (8..68) and new (40..100) placement and the
    // whole layer whose content samples it. The executor must additionally
    // repaint every frame-level backdrop's bounds: outside them the retained
    // target holds the previous frame's finished blur, and sampling that
    // would accumulate feedback.
    let damage = rect(4.0, 16.0, 100.0, 168.0);
    let extended = damage.union(
        after
            .backdrop_damage_bounds()
            .expect("the scene records backdrops"),
    );
    // Both frame-level blurs inflate by the shape cull margin (2 logical px).
    assert_eq!(extended, rect(4.0, 16.0, 228.0, 168.0));
    renderer
        .render(&after, 1.0, FrameDamage::Region(damage))
        .unwrap();
    let actual = renderer.read_pixels(&mut ring).unwrap();
    let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
    SoftwareRenderer.render(&after, &mut reference).unwrap();
    assert_parity(
        &reference,
        &actual,
        WIDTH,
        HEIGHT,
        "backdrop damage repaint",
    );
    // Outside the extended region the retained pixels must be bit-identical.
    for y in 0..HEIGHT as usize {
        for x in 0..WIDTH as usize {
            let inside = (4..232).contains(&x) && (16..184).contains(&y);
            if !inside {
                let index = (y * WIDTH as usize + x) * 4;
                assert_eq!(
                    actual[index..index + 4],
                    retained[index..index + 4],
                    "pixel ({x},{y}) outside damage changed"
                );
            }
        }
    }
}

#[test]
fn backdrop_targets_reuse_across_frames() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let list = backdrop_scene(8.0);
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let first = renderer.stats();
    assert!(first.layer_target_bytes > 0, "blur chains were drawn");
    assert!(
        first.layer_buffer_bytes > 0,
        "composite quads were uploaded"
    );
    renderer.read_pixels(&mut ring).unwrap();
    // An unchanged scene reuses every pooled target by exact size; layers
    // and backdrop chains share one pool.
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let second = renderer.stats();
    assert_eq!(second.layer_target_bytes, first.layer_target_bytes);
    assert_eq!(second.layer_buffer_bytes, first.layer_buffer_bytes);
    // A blur-free frame keeps the pool resident but records no composites.
    renderer
        .render(&scene(12.0), 1.0, FrameDamage::Full)
        .unwrap();
    let third = renderer.stats();
    assert_eq!(third.layer_target_bytes, first.layer_target_bytes);
    let pixels = renderer.read_pixels(&mut ring).unwrap();
    let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
    SoftwareRenderer
        .render(&scene(12.0), &mut reference)
        .unwrap();
    assert_parity(&reference, &pixels, WIDTH, HEIGHT, "after backdrops");
}

#[test]
fn damage_repaint_matches_full_render() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let before = scene(12.0);
    renderer.render(&before, 1.0, FrameDamage::Full).unwrap();
    let retained = renderer.read_pixels(&mut ring).unwrap();
    let after = scene(100.0);
    // Covers the red card's old (12..92) and new (100..180) placement.
    let damage = rect(8.0, 8.0, 184.0, 56.0);
    renderer
        .render(&after, 1.0, FrameDamage::Region(damage))
        .unwrap();
    let actual = renderer.read_pixels(&mut ring).unwrap();
    let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
    SoftwareRenderer.render(&after, &mut reference).unwrap();
    assert_parity(&reference, &actual, WIDTH, HEIGHT, "damage repaint");
    // Outside the damage region the retained pixels must be bit-identical.
    for y in 0..HEIGHT as usize {
        for x in 0..WIDTH as usize {
            let inside = (8..192).contains(&x) && (8..64).contains(&y);
            if !inside {
                let index = (y * WIDTH as usize + x) * 4;
                assert_eq!(
                    actual[index..index + 4],
                    retained[index..index + 4],
                    "pixel ({x},{y}) outside damage changed"
                );
            }
        }
    }
}

#[test]
fn unchanged_damage_skips_rasterization() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let list = scene(12.0);
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let before = renderer.stats();
    let pixels = renderer.read_pixels(&mut ring).unwrap();
    renderer.render(&list, 1.0, FrameDamage::Unchanged).unwrap();
    let after = renderer.stats();
    assert_eq!(after.rasterized_frames, before.rasterized_frames);
    assert_eq!(after.skipped_frames, before.skipped_frames + 1);
    assert_eq!(renderer.read_pixels(&mut ring).unwrap(), pixels);
}

#[test]
fn scale_factor_matches_software() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let list = small_scene();
    // A fractional scale factor puts pixel centers at arbitrary positions
    // inside the logical rects, which is where rounding models diverge.
    for scale in [1.5, 2.0] {
        renderer.render(&list, scale, FrameDamage::Full).unwrap();
        let actual = renderer.read_pixels(&mut ring).unwrap();
        let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
        SoftwareRenderer
            .render_with_scale_factor(&list, &mut reference, scale)
            .unwrap();
        assert_parity(
            &reference,
            &actual,
            WIDTH,
            HEIGHT,
            &format!("scale {scale}x"),
        );
    }
}

#[test]
fn resize_and_suspend() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    renderer
        .render(&scene(12.0), 1.0, FrameDamage::Full)
        .unwrap();
    renderer.resize(128, 96);
    let list = small_scene();
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    assert_eq!((renderer.width(), renderer.height()), (128, 96));
    let actual = renderer.read_pixels(&mut ring).unwrap();
    let mut reference = PixelBuffer::new(128, 96).unwrap();
    SoftwareRenderer.render(&list, &mut reference).unwrap();
    assert_parity(&reference, &actual, 128, 96, "resize");
    // A zero size suspends rasterization without failing.
    renderer.resize(0, 0);
    let before = renderer.stats();
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    assert_eq!(renderer.stats().skipped_frames, before.skipped_frames + 1);
    // Growing back repaints in full.
    renderer.resize(128, 96);
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    assert_eq!(renderer.read_pixels(&mut ring).unwrap(), actual);
}

#[test]
fn image_matches_software_reference() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let list = image_scene(20.0);
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let actual = renderer.read_pixels(&mut ring).unwrap();
    let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
    SoftwareRenderer.render(&list, &mut reference).unwrap();
    assert_parity(&reference, &actual, WIDTH, HEIGHT, "image");
    // The opaque 64x48 image occupies its exact byte budget in the LRU.
    assert_eq!(renderer.stats().raster_image_bytes, 64 * 48 * 4);
}

#[test]
fn image_damage_repaint_matches_full_render() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let before = image_scene(20.0);
    renderer.render(&before, 1.0, FrameDamage::Full).unwrap();
    let retained = renderer.read_pixels(&mut ring).unwrap();
    let after = image_scene(120.0);
    // Covers the image's old (20..84) and new (120..184) placement and the
    // card's old (60..120) and new (160..220) placement.
    let damage = rect(16.0, 26.0, 208.0, 80.0);
    renderer
        .render(&after, 1.0, FrameDamage::Region(damage))
        .unwrap();
    let actual = renderer.read_pixels(&mut ring).unwrap();
    let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
    SoftwareRenderer.render(&after, &mut reference).unwrap();
    assert_parity(&reference, &actual, WIDTH, HEIGHT, "image damage");
    for y in 0..HEIGHT as usize {
        for x in 0..WIDTH as usize {
            let inside = (16..224).contains(&x) && (26..106).contains(&y);
            if !inside {
                let index = (y * WIDTH as usize + x) * 4;
                assert_eq!(
                    actual[index..index + 4],
                    retained[index..index + 4],
                    "pixel ({x},{y}) outside damage changed"
                );
            }
        }
    }
}

#[test]
fn image_respects_clip_and_transform() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 256.0, 192.0), Color::rgba8(24, 28, 36, 255));
    paint.with_clip(rect(40.0, 40.0, 32.0, 24.0), |paint| {
        paint.draw_image(test_image(), rect(20.0, 30.0, 64.0, 48.0));
    });
    paint.with_save(|paint| {
        paint.translate(Point::new(150.0, 100.0));
        paint.draw_image(test_image(), rect(0.0, 0.0, 64.0, 48.0));
    });
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let actual = renderer.read_pixels(&mut ring).unwrap();
    let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
    SoftwareRenderer.render(&list, &mut reference).unwrap();
    assert_parity(&reference, &actual, WIDTH, HEIGHT, "image clip+transform");
}

#[test]
fn text_matches_software_reference() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let list = text_scene(20.0);
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let actual = renderer.read_pixels(&mut ring).unwrap();
    let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
    SoftwareRenderer.render(&list, &mut reference).unwrap();
    assert_parity(&reference, &actual, WIDTH, HEIGHT, "text");
    let stats = renderer.stats();
    assert!(stats.text_atlas_bytes > 0, "glyph atlas was allocated");
    assert!(stats.text_atlas_uploads > 0, "glyphs were uploaded");
    assert!(
        stats.text_atlas_entries > 0,
        "individual glyphs were cached"
    );
}

#[test]
fn text_color_animation_and_smooth_scroll_reuse_glyph_atlas() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let shaper = FontdueTextShaper::bundled();

    let render_text = |renderer: &mut VulkanRenderer, color: Color, origin: Point| {
        let mut list = DisplayList::new();
        let layout = shaper.layout("Hover & scroll!", &TextStyle::new(16.0, color), None);
        PaintContext::new(&mut list).draw_text(layout, origin);
        renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    };

    render_text(&mut renderer, Color::WHITE, Point::new(20.0, 40.0));
    let after_first = renderer.stats();
    assert!(after_first.text_atlas_uploads > 0);

    // Changing text color across frames tints in the shader with zero atlas uploads.
    for step in 0..8 {
        let c = Color::rgba8(255 - step * 20, 100 + step * 15, 50, 255);
        render_text(&mut renderer, c, Point::new(20.0, 40.0));
    }
    let after_colors = renderer.stats();
    assert_eq!(
        after_colors.text_atlas_uploads, after_first.text_atlas_uploads,
        "color animation must reuse cached per-glyph coverage with zero atlas uploads"
    );

    // Smooth vertical scrolling across 20 fractional offsets quantizes into at
    // most 4 quarter-pixel Y phases per glyph instead of 20 distinct bitmaps.
    let before_scroll_entries = after_colors.text_atlas_entries;
    for step in 0..20 {
        #[allow(clippy::cast_precision_loss)]
        let y = 40.0 + (step as f32) * 0.05;
        render_text(&mut renderer, Color::WHITE, Point::new(20.0, y));
    }
    let after_scroll = renderer.stats();
    assert!(
        after_scroll.text_atlas_entries <= before_scroll_entries * 4,
        "quarter-pixel quantization caps subpixel variants to at most 4 per glyph along one axis"
    );
}

#[test]
fn vector_paths_fill_and_stroke_match_software_reference() {
    use drawen_render::{LineCap, LineJoin, Path, StrokeStyle};

    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();

    // Concave L-shape fill (its top-right corner inside the bounding box must
    // remain the background color, proving FillPath draws the true shape and
    // not path.bounds()) plus a stroked open polyline.
    let mut fill = Path::new();
    fill.move_to(Point::new(20.0, 20.0))
        .line_to(Point::new(60.0, 20.0))
        .line_to(Point::new(60.0, 60.0))
        .line_to(Point::new(100.0, 60.0))
        .line_to(Point::new(100.0, 100.0))
        .line_to(Point::new(20.0, 100.0))
        .close();
    let mut stroke = Path::new();
    stroke
        .move_to(Point::new(130.0, 30.0))
        .line_to(Point::new(220.0, 30.0))
        .line_to(Point::new(220.0, 130.0));

    let bg = Color::rgba8(24, 28, 36, 255);
    let fg = Color::rgba8(220, 80, 60, 255);
    let mut list = DisplayList::new();
    {
        let mut paint = PaintContext::new(&mut list);
        paint.fill_rect(rect(0.0, 0.0, 256.0, 192.0), bg);
        paint.fill_path(Arc::new(fill), fg);
        paint.stroke_path(
            Arc::new(stroke),
            StrokeStyle::new(8.0)
                .with_cap(LineCap::Square)
                .with_join(LineJoin::Miter),
            Color::rgba8(60, 190, 230, 255),
        );
    }

    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let actual = renderer.read_pixels(&mut ring).unwrap();
    // Pixel (80, 40) is inside the L-shape's bounding box (20..100, 20..100)
    // but outside the concave L-shape itself: must stay background!
    let idx = (40 * WIDTH as usize + 80) * 4;
    assert_eq!(
        &actual[idx..idx + 4],
        &[24, 28, 36, 255],
        "concave cutout inside FillPath bounding box must remain background"
    );
    // Pixel (40, 80) is strictly inside the L-shape: must be filled!
    let inside_idx = (80 * WIDTH as usize + 40) * 4;
    assert_eq!(
        &actual[inside_idx..inside_idx + 4],
        &[220, 80, 60, 255],
        "interior of FillPath must be filled"
    );
    // Pixel (175, 30) is on the horizontal stroke segment: must be stroked!
    let stroke_idx = (30 * WIDTH as usize + 175) * 4;
    assert_eq!(
        &actual[stroke_idx..stroke_idx + 4],
        &[60, 190, 230, 255],
        "interior of StrokePath must be stroked"
    );
}

#[test]
fn text_damage_repaint_matches_full_render() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let before = text_scene(20.0);
    renderer.render(&before, 1.0, FrameDamage::Full).unwrap();
    let retained = renderer.read_pixels(&mut ring).unwrap();
    let after = text_scene(60.0);
    // Covers the run's old (20..) and new (60..) placement and both cards.
    let damage = rect(16.0, 36.0, 240.0, 110.0);
    renderer
        .render(&after, 1.0, FrameDamage::Region(damage))
        .unwrap();
    let actual = renderer.read_pixels(&mut ring).unwrap();
    let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
    SoftwareRenderer.render(&after, &mut reference).unwrap();
    assert_parity(&reference, &actual, WIDTH, HEIGHT, "text damage");
    for y in 0..HEIGHT as usize {
        for x in 0..WIDTH as usize {
            let inside = (16..256).contains(&x) && (36..146).contains(&y);
            if !inside {
                let index = (y * WIDTH as usize + x) * 4;
                assert_eq!(
                    actual[index..index + 4],
                    retained[index..index + 4],
                    "pixel ({x},{y}) outside damage changed"
                );
            }
        }
    }
}

#[test]
fn text_cache_reuses_unchanged_run() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let list = text_scene(20.0);
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let first = renderer.stats();
    // An unchanged run keeps its layout identity, so the second frame hits both
    // the bitmap cache and the atlas placement: no recompose, no re-upload.
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let second = renderer.stats();
    assert_eq!(second.rasterized_frames, 2);
    assert_eq!(
        second.text_atlas_uploads, first.text_atlas_uploads,
        "unchanged text must not re-upload"
    );
    assert!(
        second.text_atlas_hits > first.text_atlas_hits,
        "unchanged text must hit the atlas"
    );
    assert_eq!(second.text_bitmap_entries, first.text_bitmap_entries);
}

#[test]
fn text_respects_clip_and_transform() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let layout = FontdueTextShaper::ubuntu_light().layout(
        "Vk",
        &TextStyle::new(40.0, Color::rgba8(235, 235, 240, 255)),
        None,
    );
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 256.0, 192.0), Color::rgba8(24, 28, 36, 255));
    paint.with_clip(rect(40.0, 40.0, 60.0, 60.0), |paint| {
        paint.draw_text(layout.clone(), Point::new(20.0, 40.0));
    });
    paint.with_save(|paint| {
        paint.translate(Point::new(160.0, 110.0));
        paint.draw_text(layout, Point::new(0.0, 0.0));
    });
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let actual = renderer.read_pixels(&mut ring).unwrap();
    let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
    SoftwareRenderer.render(&list, &mut reference).unwrap();
    assert_parity(&reference, &actual, WIDTH, HEIGHT, "text clip+transform");
}

#[test]
fn external_texture_matches_image_reference() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let texture = gpu_texture(&context, &mut ring, &test_image());
    let id = TextureId::new(7);
    renderer.register_texture(id, &texture);
    let list = external_scene(id, 20.0);
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let actual = renderer.read_pixels(&mut ring).unwrap();
    // The software reference draws the same pixels as a raster image; opaque
    // 1:1 content makes the external and image paths pixel-identical.
    let reference_list = image_scene(20.0);
    let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
    SoftwareRenderer
        .render(&reference_list, &mut reference)
        .unwrap();
    assert_parity(&reference, &actual, WIDTH, HEIGHT, "external texture");
    assert_eq!(renderer.stats().registered_textures, 1);
}

#[test]
fn external_texture_damage_repaint_matches_full_render() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let texture = gpu_texture(&context, &mut ring, &test_image());
    let id = TextureId::new(7);
    renderer.register_texture(id, &texture);
    let before = external_scene(id, 20.0);
    renderer.render(&before, 1.0, FrameDamage::Full).unwrap();
    let retained = renderer.read_pixels(&mut ring).unwrap();
    let after = external_scene(id, 120.0);
    let damage = rect(16.0, 26.0, 208.0, 80.0);
    renderer
        .render(&after, 1.0, FrameDamage::Region(damage))
        .unwrap();
    let actual = renderer.read_pixels(&mut ring).unwrap();
    let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
    SoftwareRenderer
        .render(&image_scene(120.0), &mut reference)
        .unwrap();
    assert_parity(
        &reference,
        &actual,
        WIDTH,
        HEIGHT,
        "external texture damage",
    );
    for y in 0..HEIGHT as usize {
        for x in 0..WIDTH as usize {
            let inside = (16..224).contains(&x) && (26..106).contains(&y);
            if !inside {
                let index = (y * WIDTH as usize + x) * 4;
                assert_eq!(
                    actual[index..index + 4],
                    retained[index..index + 4],
                    "pixel ({x},{y}) outside damage changed"
                );
            }
        }
    }
}

#[test]
fn external_texture_respects_clip_and_transform() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let image = test_image();
    let texture = gpu_texture(&context, &mut ring, &image);
    let id = TextureId::new(7);
    renderer.register_texture(id, &texture);
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 256.0, 192.0), Color::rgba8(24, 28, 36, 255));
    paint.with_clip(rect(40.0, 40.0, 32.0, 24.0), |paint| {
        paint.draw_texture(id, rect(20.0, 30.0, 64.0, 48.0));
    });
    paint.with_save(|paint| {
        paint.translate(Point::new(150.0, 100.0));
        paint.draw_texture(id, rect(0.0, 0.0, 64.0, 48.0));
    });
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let actual = renderer.read_pixels(&mut ring).unwrap();
    let mut reference_list = DisplayList::new();
    let mut paint = PaintContext::new(&mut reference_list);
    paint.fill_rect(rect(0.0, 0.0, 256.0, 192.0), Color::rgba8(24, 28, 36, 255));
    let shared = Arc::new(image);
    paint.with_clip(rect(40.0, 40.0, 32.0, 24.0), |paint| {
        paint.draw_image(Arc::clone(&shared), rect(20.0, 30.0, 64.0, 48.0));
    });
    paint.with_save(|paint| {
        paint.translate(Point::new(150.0, 100.0));
        paint.draw_image(shared, rect(0.0, 0.0, 64.0, 48.0));
    });
    let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
    SoftwareRenderer
        .render(&reference_list, &mut reference)
        .unwrap();
    assert_parity(
        &reference,
        &actual,
        WIDTH,
        HEIGHT,
        "external texture clip+transform",
    );
}

#[test]
fn external_texture_registration_lifecycle() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let id = TextureId::new(11);
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).draw_texture(id, rect(20.0, 30.0, 64.0, 48.0));
    // An unregistered identifier fails before any GPU work is encoded.
    assert!(matches!(
        renderer.render(&list, 1.0, FrameDamage::Full),
        Err(Error::UnknownTexture)
    ));
    let first = gpu_texture(&context, &mut ring, &test_image());
    renderer.register_texture(id, &first);
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    assert!(renderer.unregister_texture(id));
    assert!(!renderer.unregister_texture(id));
    assert!(matches!(
        renderer.render(&list, 1.0, FrameDamage::Full),
        Err(Error::UnknownTexture)
    ));
    // Re-registering the same identifier replaces the view, which is how a
    // browser surface publishes a texture recreated after a resize.
    let replacement = solid_image(64, 48, [30, 30, 200, 255]);
    let second = gpu_texture(&context, &mut ring, &replacement);
    renderer.register_texture(id, &second);
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let actual = renderer.read_pixels(&mut ring).unwrap();
    let mut reference_list = DisplayList::new();
    PaintContext::new(&mut reference_list)
        .draw_image(Arc::new(replacement), rect(20.0, 30.0, 64.0, 48.0));
    let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
    SoftwareRenderer
        .render(&reference_list, &mut reference)
        .unwrap();
    assert_parity(&reference, &actual, WIDTH, HEIGHT, "external replace");
}

#[test]
fn premultiplied_external_texture_blends_linearly() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    // Premultiplied sRGB of straight (200, 100, 50) at alpha 128/255: the
    // browser-compositor contract. The external shader must un-premultiply,
    // linearize, and blend in linear light — not blend the stored bytes.
    let premultiplied = [100u8, 50, 25, 128];
    let texture = gpu_texture(&context, &mut ring, &solid_image(2, 2, premultiplied));
    let id = TextureId::new(5);
    renderer.register_texture(id, &texture);
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 256.0, 192.0), Color::rgba8(24, 28, 36, 255));
    paint.draw_texture(id, rect(64.0, 64.0, 2.0, 2.0));
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let actual = renderer.read_pixels(&mut ring).unwrap();
    let alpha = f32::from(premultiplied[3]) / 255.0;
    let background = [24u8, 28, 36];
    for (x, y) in [(64usize, 64usize), (65, 64), (64, 65), (65, 65)] {
        let index = (y * WIDTH as usize + x) * 4;
        for channel in 0..3 {
            let straight = (f32::from(premultiplied[channel]) / 255.0) / alpha;
            let source_linear = srgb_to_linear(straight) * alpha;
            let destination_linear = srgb_to_linear(f32::from(background[channel]) / 255.0);
            let blended = source_linear + destination_linear * (1.0 - alpha);
            let expected = (linear_to_srgb(blended) * 255.0).round();
            let difference = (f32::from(actual[index + channel]) - expected).abs();
            assert!(
                difference <= 2.0,
                "pixel ({x},{y}) channel {channel}: expected {expected}, got {}",
                actual[index + channel]
            );
        }
        assert_eq!(actual[index + 3], 255, "opaque background stays opaque");
    }
    // Outside the quad the background is untouched.
    let index = (10 * WIDTH as usize + 10) * 4;
    assert_eq!(&actual[index..index + 4], &[24, 28, 36, 255]);
}

#[test]
fn video_frame_churn_matches_reference() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    // Paleo-style playback: every frame is a fresh shared image, so each one
    // uploads once and stays cached while its Arc is alive.
    let frames: Vec<Arc<RasterImage>> = (0..3).map(|i| Arc::new(video_frame(i))).collect();
    for (i, image) in frames.iter().enumerate() {
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).draw_image(Arc::clone(image), rect(0.0, 0.0, 256.0, 192.0));
        renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
        let actual = renderer.read_pixels(&mut ring).unwrap();
        let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
        SoftwareRenderer.render(&list, &mut reference).unwrap();
        assert_parity(
            &reference,
            &actual,
            WIDTH,
            HEIGHT,
            &format!("video frame {i}"),
        );
    }
    let stats = renderer.stats();
    assert_eq!(stats.raster_image_uploads, 3);
    assert_eq!(stats.raster_image_evictions, 0);
    assert_eq!(
        stats.raster_image_bytes,
        3 * u64::from(WIDTH) * u64::from(HEIGHT) * 4
    );
    // Re-rendering a retained frame hits the cache: no recompose, no re-upload.
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).draw_image(Arc::clone(&frames[2]), rect(0.0, 0.0, 256.0, 192.0));
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    assert_eq!(renderer.stats().raster_image_uploads, 3);
}

#[test]
fn video_frames_evict_and_reuse_pool() {
    // Nine 1080p frames overflow the 64 MiB LRU: the coldest frame retires to
    // the pool, and drawing it again must reuse that pooled texture.
    const VW: u32 = 1920;
    const VH: u32 = 1080;
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let colors = [
        [200u8, 30, 30, 255],
        [30, 200, 30, 255],
        [30, 30, 200, 255],
        [200, 200, 30, 255],
        [200, 30, 200, 255],
        [30, 200, 200, 255],
        [200, 120, 30, 255],
        [120, 30, 200, 255],
        [30, 120, 200, 255],
    ];
    let frames: Vec<Arc<RasterImage>> = colors
        .iter()
        .map(|&color| Arc::new(solid_image(VW, VH, color)))
        .collect();
    for image in &frames {
        let mut list = DisplayList::new();
        let mut paint = PaintContext::new(&mut list);
        paint.fill_rect(rect(0.0, 0.0, 256.0, 192.0), Color::rgba8(24, 28, 36, 255));
        paint.draw_image(Arc::clone(image), rect(32.0, 24.0, 192.0, 144.0));
        renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
        let actual = renderer.read_pixels(&mut ring).unwrap();
        let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
        SoftwareRenderer.render(&list, &mut reference).unwrap();
        assert_parity(&reference, &actual, WIDTH, HEIGHT, "video churn");
    }
    let stats = renderer.stats();
    assert_eq!(stats.raster_image_uploads, 9);
    assert!(stats.raster_image_evictions >= 1, "the LRU must overflow");
    assert!(stats.raster_image_bytes <= 64 * 1024 * 1024);
    assert!(
        stats.texture_pool_bytes > 0,
        "evicted textures retire to the pool"
    );
    assert!(stats.texture_pool_bytes <= 32 * 1024 * 1024);
    // The first frame was evicted; drawing it again reuses its pooled texture
    // instead of allocating a new one.
    let reuses_before = stats.raster_image_pool_reuses;
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 256.0, 192.0), Color::rgba8(24, 28, 36, 255));
    paint.draw_image(Arc::clone(&frames[0]), rect(32.0, 24.0, 192.0, 144.0));
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let after = renderer.stats();
    assert_eq!(after.raster_image_uploads, 10);
    assert!(
        after.raster_image_pool_reuses > reuses_before,
        "an evicted video frame must reuse a pooled texture"
    );
    let actual = renderer.read_pixels(&mut ring).unwrap();
    let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
    SoftwareRenderer.render(&list, &mut reference).unwrap();
    assert_parity(&reference, &actual, WIDTH, HEIGHT, "video reuse");
}

#[test]
fn oversized_video_frame_replaces_slot() {
    // Frames larger than the whole LRU budget live in the single oversized
    // slot: the previous frame's texture is retired, not accumulated.
    const OW: u32 = 4096;
    const OH: u32 = 4100;
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let byte_count = u64::from(OW) * u64::from(OH) * 4;
    assert!(byte_count > 64 * 1024 * 1024);
    for color in [[200u8, 30, 30, 255], [30, 30, 200, 255]] {
        let image = Arc::new(solid_image(OW, OH, color));
        let mut list = DisplayList::new();
        let mut paint = PaintContext::new(&mut list);
        paint.fill_rect(rect(0.0, 0.0, 256.0, 192.0), Color::rgba8(24, 28, 36, 255));
        paint.draw_image(image, rect(32.0, 24.0, 192.0, 144.0));
        renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
        let actual = renderer.read_pixels(&mut ring).unwrap();
        let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
        SoftwareRenderer.render(&list, &mut reference).unwrap();
        assert_parity(&reference, &actual, WIDTH, HEIGHT, "oversized video frame");
    }
    let stats = renderer.stats();
    assert_eq!(stats.oversized_image_bytes, byte_count);
    assert_eq!(stats.raster_image_bytes, 0);
    assert_eq!(stats.raster_image_uploads, 2);
    // The retired texture exceeds the pool budget, so it is trimmed rather
    // than kept: memory stays bounded by one oversized texture.
    assert_eq!(stats.texture_pool_bytes, 0);
}

#[test]
fn unsupported_and_unbalanced_lists_report_errors() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).draw_texture(TextureId::new(1), rect(0.0, 0.0, 10.0, 10.0));
    assert!(matches!(
        renderer.render(&list, 1.0, FrameDamage::Full),
        Err(Error::UnknownTexture)
    ));
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).restore();
    assert!(matches!(
        renderer.render(&list, 1.0, FrameDamage::Full),
        Err(Error::UnmatchedRestore)
    ));
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).save();
    assert!(matches!(
        renderer.render(&list, 1.0, FrameDamage::Full),
        Err(Error::UnmatchedSave)
    ));
    assert!(matches!(
        renderer.render(&DisplayList::new(), 0.0, FrameDamage::Full),
        Err(Error::InvalidScaleFactor)
    ));
}

#[test]
fn pipeline_cache_round_trips_through_serialized_data() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let list = scene(12.0);
    let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
    SoftwareRenderer.render(&list, &mut reference).unwrap();
    // Cold renderer: its pipelines compile into the cache, which serializes
    // to a blob with at least the Vulkan cache header.
    let data = {
        let mut cold = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
        cold.render(&list, 1.0, FrameDamage::Full).unwrap();
        let data = cold.pipeline_cache_data().unwrap();
        assert!(data.len() >= 32, "cache blob must contain the header");
        data
    };
    // Warm renderer: seeded from the blob, it must render identically.
    let mut ring = StagingRing::new(&context).unwrap();
    let mut warm = VulkanRenderer::with_cache_data(&context, WIDTH, HEIGHT, &data).unwrap();
    warm.render(&list, 1.0, FrameDamage::Full).unwrap();
    let actual = warm.read_pixels(&mut ring).unwrap();
    assert_parity(&reference, &actual, WIDTH, HEIGHT, "warm pipeline cache");
}

#[test]
fn foreign_pipeline_cache_data_falls_back_to_empty() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    // Garbage bytes are not a valid cache blob for this device; the
    // constructor must fall back to an empty cache instead of failing.
    let mut renderer =
        VulkanRenderer::with_cache_data(&context, WIDTH, HEIGHT, &[0xAB; 128]).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let list = scene(12.0);
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let actual = renderer.read_pixels(&mut ring).unwrap();
    let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
    SoftwareRenderer.render(&list, &mut reference).unwrap();
    assert_parity(&reference, &actual, WIDTH, HEIGHT, "foreign cache fallback");
    // Empty data is the same as a fresh cache.
    let mut empty = VulkanRenderer::with_cache_data(&context, WIDTH, HEIGHT, &[]).unwrap();
    empty.render(&list, 1.0, FrameDamage::Full).unwrap();
    let actual = empty.read_pixels(&mut ring).unwrap();
    assert_parity(&reference, &actual, WIDTH, HEIGHT, "empty cache data");
}

#[test]
fn external_texture_cpu_damage_updates_and_bgrx_swizzle() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let id = TextureId::new(77);

    let tex_w = 32u32;
    let tex_h = 32u32;
    // Strided buffer simulating wl_shm XRGB8888 (Bgrx8Unorm with alpha byte 0).
    let stride = tex_w * 4 + 16;
    let mut shm = vec![0u8; (stride * tex_h) as usize];
    for y in 0..tex_h {
        for x in 0..tex_w {
            let off = (y * stride + x * 4) as usize;
            // BGRX: B=200, G=50, R=30, X=0 (must swizzle to opaque alpha 255).
            shm[off..off + 4].copy_from_slice(&[200, 50, 30, 0]);
        }
    }
    renderer
        .update_external_texture_pixels(
            id,
            tex_w,
            tex_h,
            drawen_vulkan::Format::Bgrx8Unorm,
            &shm,
            stride,
            None,
        )
        .unwrap();
    assert_eq!(renderer.external_texture_size(id), Some((tex_w, tex_h)));

    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 256.0, 192.0), Color::rgba8(0, 0, 0, 255));
    paint.draw_texture(id, rect(16.0, 16.0, 32.0, 32.0));
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let first = renderer.read_pixels(&mut ring).unwrap();
    let sample_a = ((20 * WIDTH + 20) * 4) as usize;
    assert_eq!(&first[sample_a..sample_a + 4], &[30, 50, 200, 255]);

    // Mutate the entire shm buffer to green, but only report damage for [8..24, 8..24].
    for y in 0..tex_h {
        for x in 0..tex_w {
            let off = (y * stride + x * 4) as usize;
            // BGRX: B=40, G=220, R=20, X=0.
            shm[off..off + 4].copy_from_slice(&[40, 220, 20, 0]);
        }
    }
    renderer
        .update_external_texture_pixels(
            id,
            tex_w,
            tex_h,
            drawen_vulkan::Format::Bgrx8Unorm,
            &shm,
            stride,
            Some(&[drawen_vulkan::PixelRect::new(8, 8, 16, 16)]),
        )
        .unwrap();
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let second = renderer.read_pixels(&mut ring).unwrap();
    // Inside damaged sub-rect: (16 + 12, 16 + 12) = (28, 28) -> green.
    let inside = ((28 * WIDTH + 28) * 4) as usize;
    assert_eq!(&second[inside..inside + 4], &[20, 220, 40, 255]);
    // Outside damaged sub-rect: (16 + 2, 16 + 2) = (18, 18) -> still blue!
    let outside = ((18 * WIDTH + 18) * 4) as usize;
    assert_eq!(&second[outside..outside + 4], &[30, 50, 200, 255]);
}

#[cfg(unix)]
#[test]
fn external_texture_dmabuf_import_renders_pixels() {
    use std::os::fd::AsFd;

    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    if !context.dmabuf_supported() {
        return;
    }
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();

    let (mut src, layout) = Texture::new_exportable_dmabuf(
        &context,
        16,
        16,
        drawen_vulkan::Format::Rgba8Unorm,
        TextureUsage::SAMPLED | TextureUsage::TRANSFER_DST,
    )
    .unwrap();
    let pixels = [210u8, 60, 90, 255].repeat(16 * 16);
    src.upload(&mut ring, &pixels).unwrap();
    ring.transition_image_layout(
        src.handle(),
        ash::vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        ash::vk::ImageLayout::GENERAL,
    )
    .unwrap();
    ring.wait_idle().unwrap();

    let fd = src.export_dmabuf_fd().unwrap();
    let planes = [drawen_vulkan::DmaBufPlane {
        fd: fd.as_fd(),
        offset: layout.offset,
        stride: layout.stride,
    }];
    let modifier = if context.drm_format_modifier_supported() {
        Some(layout.modifier)
    } else {
        None
    };
    let desc = drawen_vulkan::DmaBufDesc::sampled(
        16,
        16,
        drawen_vulkan::Format::Rgba8Unorm,
        modifier,
        &planes,
    );
    let id = TextureId::new(88);
    renderer.import_dmabuf_texture(id, &desc).unwrap();
    assert_eq!(renderer.external_texture_size(id), Some((16, 16)));

    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 256.0, 192.0), Color::rgba8(0, 0, 0, 255));
    paint.draw_texture(id, rect(32.0, 32.0, 16.0, 16.0));
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let actual = renderer.read_pixels(&mut ring).unwrap();
    let idx = ((40 * WIDTH + 40) * 4) as usize;
    assert_eq!(&actual[idx..idx + 4], &[210, 60, 90, 255]);
}

#[test]
fn render_to_arbitrary_target_matches_software_reference() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();

    // Target has a different size (128x96) than the renderer's retained target (256x192),
    // exercising the screenshot / window-thumbnail use case without resizing the renderer.
    let target_format = match renderer.target_format() {
        ash::vk::Format::B8G8R8A8_SRGB => drawen_vulkan::Format::Bgra8Srgb,
        _ => drawen_vulkan::Format::Rgba8Srgb,
    };
    let target = drawen_vulkan::RenderTarget::new(
        &context,
        128,
        96,
        target_format,
        TextureUsage::SAMPLED | TextureUsage::TRANSFER_SRC,
        ash::vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
    )
    .unwrap();

    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 128.0, 96.0), Color::rgba8(20, 24, 34, 255));
    paint.fill_rounded_rect(
        rect(16.0, 16.0, 96.0, 64.0),
        drawen_core::CornerRadii::all(12.0),
        Color::rgba8(64, 156, 255, 255),
    );

    renderer
        .render_to_target(&list, 1.0, FrameDamage::Full, &target)
        .unwrap();
    assert_eq!((renderer.width(), renderer.height()), (WIDTH, HEIGHT));

    let actual = renderer.read_target_pixels(&target, &mut ring).unwrap();
    let mut reference = PixelBuffer::new(128, 96).unwrap();
    SoftwareRenderer.render(&list, &mut reference).unwrap();
    assert_parity(&reference, &actual, 128, 96, "arbitrary render target");
}

#[test]
fn render_to_raw_vk_image_general_layout_and_damage() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();

    let format = match renderer.target_format() {
        ash::vk::Format::B8G8R8A8_SRGB => drawen_vulkan::Format::Bgra8Srgb,
        _ => drawen_vulkan::Format::Rgba8Srgb,
    };
    // Backed by an independent Texture whose raw VkImage is wrapped via from_raw_image
    // with GENERAL final layout — mirroring a DRM/KMS scanout buffer.
    let backing = Texture::new(
        &context,
        160,
        120,
        format,
        TextureUsage::RENDER_TARGET | TextureUsage::TRANSFER_SRC | TextureUsage::TRANSFER_DST,
    )
    .unwrap();
    // SAFETY: `backing` outlives `target` in this scope and has COLOR_ATTACHMENT usage.
    let target = unsafe {
        drawen_vulkan::RenderTarget::from_raw_image(
            &context,
            backing.handle(),
            renderer.target_format(),
            160,
            120,
            ash::vk::ImageLayout::GENERAL,
        )
    }
    .unwrap();

    // 1. Full render into GENERAL layout.
    let mut list1 = DisplayList::new();
    let mut paint = PaintContext::new(&mut list1);
    paint.fill_rect(rect(0.0, 0.0, 160.0, 120.0), Color::rgba8(18, 22, 30, 255));
    paint.fill_rect(rect(10.0, 10.0, 40.0, 40.0), Color::rgba8(220, 60, 60, 255));
    renderer
        .render_to_target(&list1, 1.0, FrameDamage::Full, &target)
        .unwrap();

    // 2. Partial damage update directly on the raw VkImage target.
    let mut list2 = DisplayList::new();
    let mut paint = PaintContext::new(&mut list2);
    paint.fill_rect(rect(0.0, 0.0, 160.0, 120.0), Color::rgba8(18, 22, 30, 255));
    paint.fill_rect(rect(10.0, 10.0, 40.0, 40.0), Color::rgba8(220, 60, 60, 255));
    paint.fill_rect(
        rect(80.0, 60.0, 50.0, 40.0),
        Color::rgba8(40, 200, 110, 255),
    );
    renderer
        .render_to_target(
            &list2,
            1.0,
            FrameDamage::Region(rect(80.0, 60.0, 50.0, 40.0)),
            &target,
        )
        .unwrap();

    let actual = renderer.read_target_pixels(&target, &mut ring).unwrap();
    let mut reference = PixelBuffer::new(160, 120).unwrap();
    SoftwareRenderer.render(&list2, &mut reference).unwrap();
    assert_parity(&reference, &actual, 160, 120, "raw VkImage partial damage");

    // 3. Backdrop blur into a GENERAL-layout target (exercises offscreen copy fallback).
    let mut list3 = DisplayList::new();
    let mut paint = PaintContext::new(&mut list3);
    paint.fill_rect(rect(0.0, 0.0, 160.0, 120.0), Color::rgba8(18, 22, 30, 255));
    paint.fill_rect(
        rect(20.0, 20.0, 120.0, 80.0),
        Color::rgba8(240, 120, 40, 255),
    );
    paint.backdrop_blur(
        rect(40.0, 30.0, 80.0, 60.0),
        drawen_core::CornerRadii::all(8.0),
        6.0,
    );
    renderer
        .render_to_target(&list3, 1.0, FrameDamage::Full, &target)
        .unwrap();
    let actual_blur = renderer.read_target_pixels(&target, &mut ring).unwrap();
    let mut ref_blur = PixelBuffer::new(160, 120).unwrap();
    SoftwareRenderer.render(&list3, &mut ref_blur).unwrap();
    assert_parity(
        &ref_blur,
        &actual_blur,
        160,
        120,
        "raw VkImage backdrop blur",
    );

    renderer.wait_idle().unwrap();
    drop(target);
}

#[cfg(unix)]
#[test]
fn render_display_list_directly_into_dmabuf_scanout_target() {
    use std::os::fd::AsFd;

    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    if !context.drm_format_modifier_supported() {
        return;
    }
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();

    let format = match renderer.target_format() {
        ash::vk::Format::B8G8R8A8_SRGB => drawen_vulkan::Format::Bgra8Srgb,
        _ => drawen_vulkan::Format::Rgba8Srgb,
    };
    let modifiers: Vec<u64> = context
        .supported_drm_modifiers(format)
        .into_iter()
        .filter(|entry| entry.supports_render_target())
        .map(|entry| entry.modifier)
        .collect();
    if modifiers.is_empty() {
        return;
    }
    let (scanout_tex, info) = Texture::new_exportable_dmabuf_with_modifiers(
        &context,
        128,
        96,
        format,
        TextureUsage::RENDER_TARGET | TextureUsage::TRANSFER_DST | TextureUsage::TRANSFER_SRC,
        &modifiers,
    )
    .unwrap();
    let fd = scanout_tex.export_dmabuf_fd().unwrap();
    let target =
        drawen_vulkan::RenderTarget::from_texture(scanout_tex, ash::vk::ImageLayout::GENERAL)
            .unwrap();

    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 128.0, 96.0), Color::rgba8(16, 20, 28, 255));
    paint.fill_rounded_rect(
        rect(20.0, 16.0, 88.0, 64.0),
        drawen_core::CornerRadii::all(10.0),
        Color::rgba8(80, 180, 255, 255),
    );
    renderer
        .render_to_target(&list, 1.0, FrameDamage::Full, &target)
        .unwrap();
    renderer.wait_idle().unwrap();

    // Import the very same exported DMA-BUF fd on a second handle and verify
    // the rendered scanout pixels match the software reference.
    let planes: Vec<drawen_vulkan::DmaBufPlane<'_>> = info
        .planes
        .iter()
        .map(|plane| drawen_vulkan::DmaBufPlane {
            fd: fd.as_fd(),
            offset: plane.offset,
            stride: plane.stride,
        })
        .collect();
    let import_desc = drawen_vulkan::DmaBufDesc {
        width: info.width,
        height: info.height,
        format: info.format,
        modifier: Some(info.modifier),
        planes: &planes,
        usage: TextureUsage::TRANSFER_SRC | TextureUsage::SAMPLED,
        disjoint: false,
    };
    let imported = Texture::from_dmabuf(&context, &import_desc).unwrap();
    let imported_target =
        drawen_vulkan::RenderTarget::from_texture(imported, ash::vk::ImageLayout::GENERAL).unwrap();
    let actual = renderer
        .read_target_pixels(&imported_target, &mut ring)
        .unwrap();
    let mut reference = PixelBuffer::new(128, 96).unwrap();
    SoftwareRenderer.render(&list, &mut reference).unwrap();
    assert_parity(&reference, &actual, 128, 96, "dmabuf scanout target");
}

#[test]
fn render_with_timeline_semaphore_sync() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    if !context.timeline_semaphore_supported() {
        return;
    }
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();

    let acquire = drawen_vulkan::TimelineSemaphore::new(&context, 0).unwrap();
    let release = drawen_vulkan::TimelineSemaphore::new(&context, 0).unwrap();
    // Simulate a client/producer signaling its acquire point before compositor submit.
    acquire.signal(1).unwrap();

    let list = scene(12.0);
    let waits = [drawen_vulkan::WaitSemaphore::timeline(
        acquire.handle(),
        ash::vk::PipelineStageFlags::FRAGMENT_SHADER,
        1,
    )];
    let signals = [drawen_vulkan::SignalSemaphore::timeline(
        release.handle(),
        1,
    )];
    // SAFETY: both timeline semaphores belong to `context` and outlive the submit.
    let submitted = unsafe {
        renderer
            .render_synced(
                &list,
                1.0,
                FrameDamage::Full,
                drawen_vulkan::SubmitSync {
                    waits: &waits,
                    signals: &signals,
                    fence: ash::vk::Fence::null(),
                },
            )
            .unwrap()
    };
    assert!(submitted);
    assert!(release.wait(1, u64::MAX).unwrap());
    assert_eq!(release.counter_value().unwrap(), 1);

    let actual = renderer.read_pixels(&mut ring).unwrap();
    let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
    SoftwareRenderer.render(&list, &mut reference).unwrap();
    assert_parity(
        &reference,
        &actual,
        WIDTH,
        HEIGHT,
        "timeline semaphore sync",
    );
}

#[cfg(unix)]
#[test]
fn render_to_target_with_sync_file_fds_roundtrip() {
    use std::os::fd::AsFd;

    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    if !context.external_semaphore_fd_supported() {
        return;
    }
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let format = match renderer.target_format() {
        ash::vk::Format::B8G8R8A8_SRGB => drawen_vulkan::Format::Bgra8Srgb,
        _ => drawen_vulkan::Format::Rgba8Srgb,
    };
    let target = drawen_vulkan::RenderTarget::new(
        &context,
        128,
        96,
        format,
        TextureUsage::SAMPLED | TextureUsage::TRANSFER_SRC,
        ash::vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
    )
    .unwrap();

    let mut list1 = DisplayList::new();
    PaintContext::new(&mut list1)
        .fill_rect(rect(0.0, 0.0, 128.0, 96.0), Color::rgba8(20, 40, 80, 255));
    let release1 = renderer
        .render_to_target_with_sync_fds(&list1, 1.0, FrameDamage::Full, &target, &[])
        .unwrap();

    // Chain frame 2 to wait on frame 1's exported sync_file fd (if not already signaled).
    let mut list2 = DisplayList::new();
    let mut paint = PaintContext::new(&mut list2);
    paint.fill_rect(rect(0.0, 0.0, 128.0, 96.0), Color::rgba8(20, 40, 80, 255));
    paint.fill_rect(
        rect(32.0, 24.0, 64.0, 48.0),
        Color::rgba8(240, 180, 40, 255),
    );
    let acquire_slice: Vec<std::os::fd::BorrowedFd<'_>> =
        release1.iter().map(AsFd::as_fd).collect();
    let _release2 = renderer
        .render_to_target_with_sync_fds(&list2, 1.0, FrameDamage::Full, &target, &acquire_slice)
        .unwrap();

    let actual = renderer.read_target_pixels(&target, &mut ring).unwrap();
    let mut reference = PixelBuffer::new(128, 96).unwrap();
    SoftwareRenderer.render(&list2, &mut reference).unwrap();
    assert_parity(&reference, &actual, 128, 96, "sync_file fd roundtrip");
}

#[test]
fn external_texture_opaque_shader_ignores_garbage_alpha_and_in_place_damage() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();

    // Rgba8Unorm has NO view swizzle: alpha byte 0 simulates uninitialized
    // garbage in the X channel of a raw XBGR8888 / XRGB8888 Wayland buffer.
    let garbage_alpha = solid_image(16, 16, [180, 90, 40, 0]);
    let tex = gpu_texture(&context, &mut ring, &garbage_alpha);
    let raw_id = TextureId::new(91);
    // SAFETY: `tex` outlives this test and is shader-readable.
    unsafe {
        renderer.register_raw_texture_with_desc(
            raw_id,
            tex.view(),
            drawen_vulkan::ExternalTextureDesc::opaque(),
        );
    }
    assert_eq!(
        renderer.external_texture_desc(raw_id),
        Some(drawen_vulkan::ExternalTextureDesc::opaque())
    );

    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 256.0, 192.0), Color::rgba8(10, 10, 10, 255));
    paint.draw_texture(raw_id, rect(32.0, 32.0, 16.0, 16.0));
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let pixels = renderer.read_pixels(&mut ring).unwrap();
    let idx = ((40 * WIDTH + 40) * 4) as usize;
    assert_eq!(&pixels[idx..idx + 4], &[180, 90, 40, 255]);

    // Also test in-place `update_external_texture_damage` without re-specifying size/format.
    let shm_id = TextureId::new(92);
    let mut shm = [30u8, 60, 200, 255].repeat(16 * 16);
    renderer
        .update_external_texture_pixels(
            shm_id,
            16,
            16,
            drawen_vulkan::Format::Rgba8Unorm,
            &shm,
            16 * 4,
            None,
        )
        .unwrap();
    for pixel in shm.as_chunks_mut::<4>().0 {
        pixel.copy_from_slice(&[200, 50, 50, 255]);
    }
    renderer
        .update_external_texture_damage(
            shm_id,
            &shm,
            16 * 4,
            &[drawen_vulkan::PixelRect::new(0, 0, 8, 8)],
        )
        .unwrap();
    let mut list2 = DisplayList::new();
    PaintContext::new(&mut list2).draw_texture(shm_id, rect(0.0, 0.0, 16.0, 16.0));
    renderer.render(&list2, 1.0, FrameDamage::Full).unwrap();
    let out = renderer.read_pixels(&mut ring).unwrap();
    let damaged = ((4 * WIDTH + 4) * 4) as usize;
    let untouched = ((12 * WIDTH + 12) * 4) as usize;
    assert_eq!(&out[damaged..damaged + 4], &[200, 50, 50, 255]);
    assert_eq!(&out[untouched..untouched + 4], &[30, 60, 200, 255]);
}

#[test]
fn multi_monitor_targets_share_context_and_external_textures() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();
    let format = match renderer.target_format() {
        ash::vk::Format::B8G8R8A8_SRGB => drawen_vulkan::Format::Bgra8Srgb,
        _ => drawen_vulkan::Format::Rgba8Srgb,
    };

    // Two monitors of different resolutions backed by independent RenderTargets.
    let monitor_a = drawen_vulkan::RenderTarget::new(
        &context,
        256,
        192,
        format,
        TextureUsage::TRANSFER_SRC | TextureUsage::TRANSFER_DST,
        ash::vk::ImageLayout::GENERAL,
    )
    .unwrap();
    let monitor_b = drawen_vulkan::RenderTarget::new(
        &context,
        160,
        120,
        format,
        TextureUsage::TRANSFER_SRC | TextureUsage::TRANSFER_DST,
        ash::vk::ImageLayout::GENERAL,
    )
    .unwrap();

    // One client window texture registered once and composited onto both monitors.
    let client_img = solid_image(48, 32, [60, 190, 120, 255]);
    let client_tex = gpu_texture(&context, &mut ring, &client_img);
    let client_id = TextureId::new(100);
    renderer.register_texture(client_id, &client_tex);

    let mut list_a = DisplayList::new();
    let mut paint_a = PaintContext::new(&mut list_a);
    paint_a.fill_rect(rect(0.0, 0.0, 256.0, 192.0), Color::rgba8(20, 24, 32, 255));
    paint_a.draw_texture(client_id, rect(40.0, 50.0, 48.0, 32.0));
    paint_a.fill_rect(rect(0.0, 0.0, 256.0, 24.0), Color::rgba8(40, 46, 58, 255));

    let mut list_b = DisplayList::new();
    let mut paint_b = PaintContext::new(&mut list_b);
    paint_b.fill_rect(rect(0.0, 0.0, 160.0, 120.0), Color::rgba8(35, 22, 38, 255));
    paint_b.draw_texture(client_id, rect(80.0, 60.0, 48.0, 32.0));

    renderer
        .render_to_target(&list_a, 1.0, FrameDamage::Full, &monitor_a)
        .unwrap();
    renderer
        .render_to_target(&list_b, 1.0, FrameDamage::Full, &monitor_b)
        .unwrap();

    let pixels_a = renderer.read_target_pixels(&monitor_a, &mut ring).unwrap();
    let pixels_b = renderer.read_target_pixels(&monitor_b, &mut ring).unwrap();

    let mut ref_list_a = DisplayList::new();
    let mut ref_paint_a = PaintContext::new(&mut ref_list_a);
    ref_paint_a.fill_rect(rect(0.0, 0.0, 256.0, 192.0), Color::rgba8(20, 24, 32, 255));
    ref_paint_a.draw_image(Arc::new(client_img.clone()), rect(40.0, 50.0, 48.0, 32.0));
    ref_paint_a.fill_rect(rect(0.0, 0.0, 256.0, 24.0), Color::rgba8(40, 46, 58, 255));
    let mut ref_a = PixelBuffer::new(256, 192).unwrap();
    SoftwareRenderer.render(&ref_list_a, &mut ref_a).unwrap();
    assert_parity(&ref_a, &pixels_a, 256, 192, "monitor A");

    let mut ref_list_b = DisplayList::new();
    let mut ref_paint_b = PaintContext::new(&mut ref_list_b);
    ref_paint_b.fill_rect(rect(0.0, 0.0, 160.0, 120.0), Color::rgba8(35, 22, 38, 255));
    ref_paint_b.draw_image(Arc::new(client_img), rect(80.0, 60.0, 48.0, 32.0));
    let mut ref_b = PixelBuffer::new(160, 120).unwrap();
    SoftwareRenderer.render(&ref_list_b, &mut ref_b).unwrap();
    assert_parity(&ref_b, &pixels_b, 160, 120, "monitor B");

    // Second VulkanRenderer on the same Context sharing the same client Texture.
    let mut renderer2 = VulkanRenderer::new(&context, 160, 120).unwrap();
    renderer2.register_texture(client_id, &client_tex);
    renderer2
        .render_to_target(&list_b, 1.0, FrameDamage::Full, &monitor_b)
        .unwrap();
    let pixels_b2 = renderer2.read_target_pixels(&monitor_b, &mut ring).unwrap();
    assert_parity(&ref_b, &pixels_b2, 160, 120, "second renderer same context");
}

#[test]
fn draw_texture_options_crop_opacity_transform_and_display_list_splicing() {
    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();

    // Build a 16x16 texture with 4 distinct solid 8x8 quadrants:
    //   TL = red (220, 40, 40), TR = green (40, 220, 40),
    //   BL = blue (40, 40, 220), BR = yellow (220, 220, 40).
    let mut quad_pixels = vec![0u8; 16 * 16 * 4];
    for y in 0..16u32 {
        for x in 0..16u32 {
            let color = match (x < 8, y < 8) {
                (true, true) => [220u8, 40, 40, 255],
                (false, true) => [40, 220, 40, 255],
                (true, false) => [40, 40, 220, 255],
                (false, false) => [220, 220, 40, 255],
            };
            let idx = ((y * 16 + x) * 4) as usize;
            quad_pixels[idx..idx + 4].copy_from_slice(&color);
        }
    }
    let id = TextureId::new(105);
    renderer
        .update_external_texture_pixels(
            id,
            16,
            16,
            drawen_vulkan::Format::Rgba8Unorm,
            &quad_pixels,
            16 * 4,
            None,
        )
        .unwrap();

    // 1. Wallpaper layer.
    let mut wallpaper = DisplayList::new();
    PaintContext::new(&mut wallpaper)
        .fill_rect(rect(0.0, 0.0, 256.0, 192.0), Color::rgba8(0, 0, 0, 255));

    // 2. Shell bar layer (to be spliced at offset (0, 160)).
    let mut bar = DisplayList::new();
    PaintContext::new(&mut bar)
        .fill_rect(rect(0.0, 0.0, 256.0, 32.0), Color::rgba8(50, 60, 70, 255));

    // Assemble composite frame: wallpaper -> cropped/transformed/faded textures -> translated bar.
    let mut frame = DisplayList::new();
    let mut paint = PaintContext::new(&mut frame);
    paint.append_display_list(&wallpaper);

    // (a) Source pixel crop: only the bottom-right yellow quadrant [8..16, 8..16].
    paint.draw_texture_with(
        id,
        rect(16.0, 16.0, 32.0, 32.0),
        drawen_render::TextureDrawOptions::default()
            .with_source_pixels(rect(8.0, 8.0, 8.0, 8.0), 16.0, 16.0)
            .with_filter(drawen_render::ImageFilter::Nearest),
    );

    // (b) Horizontal flip: TL (red) moves to TR, TR (green) moves to TL.
    paint.draw_texture_with(
        id,
        rect(64.0, 16.0, 32.0, 32.0),
        drawen_render::TextureDrawOptions::default()
            .with_transform(drawen_render::BufferTransform::Flipped)
            .with_filter(drawen_render::ImageFilter::Nearest),
    );

    // (c) Rotate90 (CCW): TL (red) moves to BL, TR (green) moves to TL.
    paint.draw_texture_with(
        id,
        rect(112.0, 16.0, 32.0, 32.0),
        drawen_render::TextureDrawOptions::default()
            .with_transform(drawen_render::BufferTransform::Rotate90)
            .with_filter(drawen_render::ImageFilter::Nearest),
    );

    // (d) Per-draw opacity 0.5 over black background (yellow quadrant).
    paint.draw_texture_with(
        id,
        rect(160.0, 16.0, 32.0, 32.0),
        drawen_render::TextureDrawOptions::default()
            .with_source_pixels(rect(8.0, 8.0, 8.0, 8.0), 16.0, 16.0)
            .with_opacity(0.5)
            .with_filter(drawen_render::ImageFilter::Nearest),
    );

    paint.append_display_list_at(&bar, Point::new(0.0, 160.0));

    renderer.render(&frame, 1.0, FrameDamage::Full).unwrap();
    let out = renderer.read_pixels(&mut ring).unwrap();
    let sample = |x: u32, y: u32| -> [u8; 4] {
        let i = ((y * WIDTH + x) * 4) as usize;
        [out[i], out[i + 1], out[i + 2], out[i + 3]]
    };

    // (a) Cropped yellow quadrant.
    assert_eq!(sample(32, 32), [220, 220, 40, 255]);
    // (b) Flipped: top-left is green, top-right is red.
    assert_eq!(sample(70, 22), [40, 220, 40, 255]);
    assert_eq!(sample(90, 22), [220, 40, 40, 255]);
    // (c) Rotate90 CCW: top-left is green, bottom-left is red.
    assert_eq!(sample(118, 22), [40, 220, 40, 255]);
    assert_eq!(sample(118, 42), [220, 40, 40, 255]);
    // (d) Opacity 0.5 over black: darker yellow (sRGB linear blend of 0.5).
    let faded = sample(176, 32);
    assert!(faded[0] > 140 && faded[0] < 180, "faded R={}", faded[0]);
    assert!(faded[1] > 140 && faded[1] < 180, "faded G={}", faded[1]);
    // Spliced shell bar at y = 170.
    assert_eq!(sample(100, 170), [50, 60, 70, 255]);
}

#[test]
fn trim_caches_and_release_scratch_targets_reclaim_vram_and_rebuild_cleanly() {
    let _guard = gpu_lock();
    let Some(context) = context() else {
        return;
    };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();

    // Build a scene exercising shapes, rounded layers, gradients, raster images, and text.
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 256.0, 192.0), Color::rgba8(18, 22, 28, 255));
    paint.push_layer(rect(8.0, 8.0, 120.0, 80.0), 10.0, 0.85);
    paint.fill_gradient(
        rect(12.0, 12.0, 100.0, 64.0),
        Gradient::linear(
            0.0,
            vec![
                GradientStop::new(0.0, Color::rgba8(60, 130, 240, 255)),
                GradientStop::new(1.0, Color::rgba8(240, 110, 80, 255)),
            ],
        ),
    );
    paint.pop_layer();
    let mut pixels = vec![0u8; 16 * 16 * 4];
    for (i, px) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        px.copy_from_slice(if (i % 2) == 0 {
            &[220, 80, 60, 255]
        } else {
            &[60, 180, 220, 255]
        });
    }
    let image = Arc::new(RasterImage::new(16, 16, pixels).unwrap());
    paint.draw_image(image, rect(140.0, 12.0, 64.0, 64.0));
    let shaper = FontdueTextShaper::bundled();
    let label = shaper.layout("Idle shell trim", &TextStyle::new(16.0, Color::WHITE), None);
    paint.draw_text(label, Point::new(12.0, 110.0));

    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let before = renderer.read_pixels(&mut ring).unwrap();
    let warm = renderer.stats();
    assert!(warm.layer_target_bytes > 0);
    assert!(warm.raster_image_bytes > 0);
    assert!(warm.text_atlas_bytes > 0);
    assert!(warm.vertex_buffer_bytes > 0);
    assert!(warm.quad_buffer_bytes > 0);
    assert!(warm.readback_buffer_bytes > 0);

    // release_scratch_targets drops transient scratch buffers/targets while keeping image & text caches warm.
    renderer.release_scratch_targets().unwrap();
    let after_scratch = renderer.stats();
    assert_eq!(after_scratch.layer_target_bytes, 0);
    assert_eq!(after_scratch.vertex_buffer_bytes, 0);
    assert_eq!(after_scratch.quad_buffer_bytes, 0);
    assert_eq!(after_scratch.gradient_buffer_bytes, 0);
    assert_eq!(after_scratch.layer_buffer_bytes, 0);
    assert_eq!(after_scratch.readback_buffer_bytes, 0);
    assert!(after_scratch.raster_image_bytes > 0);
    assert!(after_scratch.text_atlas_bytes > 0);

    // trim_caches drops everything including image cache, glyph atlas, and gradient ramps.
    renderer.trim_caches().unwrap();
    let trimmed = renderer.stats();
    assert_eq!(trimmed.layer_target_bytes, 0);
    assert_eq!(trimmed.raster_image_bytes, 0);
    assert_eq!(trimmed.texture_pool_bytes, 0);
    assert_eq!(trimmed.oversized_image_bytes, 0);
    assert_eq!(trimmed.text_atlas_bytes, 0);
    assert_eq!(trimmed.text_atlas_entries, 0);
    assert_eq!(trimmed.gradient_ramp_bytes, 0);
    assert_eq!(trimmed.gradient_ramp_entries, 0);

    // Rendering again lazily rebuilds all caches and produces identical pixels.
    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let after = renderer.read_pixels(&mut ring).unwrap();
    assert_eq!(before, after);
    if context.timestamps_supported() {
        assert!(renderer.poll_gpu_time_ns().is_some());
        assert_eq!(
            renderer.last_gpu_time_ns(),
            Some(renderer.stats().last_gpu_ns)
        );
    }
}

#[test]
fn external_texture_crisp_and_sharp_upscaling() {
    let _guard = gpu_lock();
    let Some(context) = context() else {
        return;
    };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();

    // 4×4 texture with dark left half (80), bright right half (200), and a mid-gray ramp in the middle
    // so both Crisp (flat texel interiors) and Sharp/CAS (local contrast boost) are clearly measurable.
    let mut pixels = vec![0u8; 4 * 4 * 4];
    let cols: [u8; 4] = [60, 110, 160, 210];
    for y in 0..4 {
        for (x, &v) in cols.iter().enumerate() {
            let idx = (y * 4 + x) * 4;
            pixels[idx..idx + 4].copy_from_slice(&[v, v, v, 255]);
        }
    }
    let id = TextureId::new(77);
    renderer
        .update_external_texture_pixels(id, 4, 4, Format::Rgba8Unorm, &pixels, 4 * 4, None)
        .unwrap();

    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    // Draw three 64×64 upscaled views side by side: Linear, Crisp, Sharp.
    paint.draw_texture_with(
        id,
        rect(0.0, 0.0, 64.0, 64.0),
        drawen_render::TextureDrawOptions::default()
            .with_filter(drawen_render::ImageFilter::Linear),
    );
    paint.draw_texture_with(
        id,
        rect(64.0, 0.0, 64.0, 64.0),
        drawen_render::TextureDrawOptions::default().with_filter(drawen_render::ImageFilter::Crisp),
    );
    paint.draw_texture_with(
        id,
        rect(128.0, 0.0, 64.0, 64.0),
        drawen_render::TextureDrawOptions::default().with_filter(drawen_render::ImageFilter::Sharp),
    );

    renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let out = renderer.read_pixels(&mut ring).unwrap();
    let luma = |x: u32, y: u32| -> u8 { out[((y * WIDTH + x) * 4) as usize] };

    // At 16× upscale, texel 1 occupies x in [16..32) with center at 24.
    // Near x = 18 (inside texel 1, away from center), Linear blends toward texel 0 (60),
    // while Crisp stays flat at texel 1's exact value (110).
    let linear_edge = luma(18, 32);
    let crisp_edge = luma(64 + 18, 32);
    assert!(
        crisp_edge.abs_diff(110) <= 1,
        "Crisp interior should stay flat at ~110, got {crisp_edge}"
    );
    assert!(
        linear_edge < crisp_edge.saturating_sub(5),
        "Linear ({linear_edge}) should blur more than Crisp ({crisp_edge}) away from texel center"
    );

    // Sharp (CAS) increases local contrast across the step between texel 1 (110) and texel 2 (160)
    // compared to Linear, while staying in valid [0, 255].
    let linear_lo = luma(28, 32);
    let linear_hi = luma(36, 32);
    let sharp_lo = luma(128 + 28, 32);
    let sharp_hi = luma(128 + 36, 32);
    let linear_delta = linear_hi.saturating_sub(linear_lo);
    let sharp_delta = sharp_hi.saturating_sub(sharp_lo);
    assert!(
        sharp_delta >= linear_delta,
        "Sharp CAS delta ({sharp_delta}: {sharp_lo}..{sharp_hi}) should be >= Linear delta ({linear_delta}: {linear_lo}..{linear_hi})"
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn hdr_scrgb_fp16_and_10bit_formats_sdr_white_level_and_pq_tonemapping() {
    let _guard = gpu_lock();
    let Some(context) = context() else {
        return;
    };

    // 1. Verify DRM fourcc and VkFormat roundtrips for 10-bit and FP16 formats.
    assert_eq!(Format::Rgb10a2Unorm.bytes_per_texel(), 4);
    assert_eq!(Format::Rgba16Float.bytes_per_texel(), 8);
    assert_eq!(
        Format::from_vk(Format::Rgb10a2Unorm.to_vk()),
        Some(Format::Rgb10a2Unorm)
    );
    assert_eq!(
        Format::from_vk(Format::Rgba16Float.to_vk()),
        Some(Format::Rgba16Float)
    );
    #[cfg(unix)]
    {
        assert_eq!(
            Format::from_drm_fourcc(ember::DRM_FORMAT_ABGR2101010),
            Some(Format::Rgb10a2Unorm)
        );
        assert_eq!(
            Format::from_drm_fourcc(ember::DRM_FORMAT_ABGR16161616F),
            Some(Format::Rgba16Float)
        );
        assert_eq!(
            Format::Rgba16Float.drm_fourcc(),
            ember::DRM_FORMAT_ABGR16161616F
        );
    }

    let mut ring = StagingRing::new(&context).unwrap();

    // 2. Render SDR UI + HDR scRGB + HDR10 PQ external textures into an FP16 scRGB HDR target.
    let mut hdr_renderer = VulkanRenderer::with_format(
        &context,
        WIDTH,
        HEIGHT,
        ash::vk::Format::R16G16B16A16_SFLOAT,
    )
    .unwrap();
    assert!(hdr_renderer.is_hdr_target());
    hdr_renderer.set_sdr_white_level(0.5);
    assert!((hdr_renderer.sdr_white_level() - 0.5).abs() < 1e-6);

    // Build a 4×4 FP16 scRGB texture with linear RGB = 4.0 (320 nits, HDR highlight).
    // IEEE-754 binary16 for 4.0 is 0x4400; 1.0 is 0x3C00.
    let fp16_4: [u8; 2] = 0x4400u16.to_le_bytes();
    let fp16_1: [u8; 2] = 0x3C00u16.to_le_bytes();
    let mut scrgb_bytes = Vec::with_capacity(4 * 4 * 8);
    for _ in 0..(4 * 4) {
        scrgb_bytes.extend_from_slice(&fp16_4);
        scrgb_bytes.extend_from_slice(&fp16_4);
        scrgb_bytes.extend_from_slice(&fp16_4);
        scrgb_bytes.extend_from_slice(&fp16_1);
    }
    let scrgb_id = TextureId::new(101);
    hdr_renderer
        .update_external_texture_pixels(
            scrgb_id,
            4,
            4,
            Format::Rgba16Float,
            &scrgb_bytes,
            4 * 8,
            None,
        )
        .unwrap();

    // Build a 4×4 10-bit PQ ST2084 texture (code 768/1023 ≈ 0.751 -> ~1000 nits ≈ 12.5 scRGB).
    let pq_code = 768u32;
    let pq_word: u32 = (3u32 << 30) | (pq_code << 20) | (pq_code << 10) | pq_code;
    let mut pq_bytes = Vec::with_capacity(4 * 4 * 4);
    for _ in 0..(4 * 4) {
        pq_bytes.extend_from_slice(&pq_word.to_le_bytes());
    }
    let mut pq_tex = Texture::new(
        &context,
        4,
        4,
        Format::Rgb10a2Unorm,
        TextureUsage::SAMPLED | TextureUsage::TRANSFER_DST,
    )
    .unwrap();
    pq_tex.upload(&mut ring, &pq_bytes).unwrap();
    ring.wait_idle().unwrap();
    let pq_id = TextureId::new(102);
    hdr_renderer.register_texture_with_desc(
        pq_id,
        &pq_tex,
        drawen_vulkan::ExternalTextureDesc::opaque()
            .with_color_space(drawen_vulkan::ExternalColorSpace::PqSt2084),
    );

    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    // SDR UI white bar on the left: should be dimmed to 0.5 by sdr_white_level.
    paint.fill_rect(rect(0.0, 0.0, 64.0, 64.0), Color::WHITE);
    // scRGB HDR surface in the middle: should remain 4.0 (unaffected by sdr_white_level).
    paint.draw_texture(scrgb_id, rect(64.0, 0.0, 64.0, 64.0));
    // PQ ST2084 HDR10 surface on the right: should decode to ~12.5 scRGB.
    paint.draw_texture(pq_id, rect(128.0, 0.0, 64.0, 64.0));

    hdr_renderer.render(&list, 1.0, FrameDamage::Full).unwrap();
    let linear = hdr_renderer.read_pixels_linear_f32(&mut ring).unwrap();
    let px = |x: u32, y: u32| linear[(y * WIDTH + x) as usize];

    let ui_px = px(32, 32);
    assert!(
        (ui_px[0] - 0.5).abs() < 0.02,
        "SDR UI should be scaled by sdr_white_level=0.5, got {ui_px:?}"
    );
    let scrgb_px = px(96, 32);
    assert!(
        (scrgb_px[0] - 4.0).abs() < 0.05,
        "scRGB HDR surface should preserve 4.0 linear, got {scrgb_px:?}"
    );
    let pq_px = px(160, 32);
    assert!(
        pq_px[0] > 10.0 && pq_px[0] < 16.0,
        "PQ ST2084 ~0.75 should decode to ~12.5 scRGB (~1000 nits), got {pq_px:?}"
    );

    // 3. Composite the same HDR10 PQ surface onto an SDR sRGB target -> soft tone-mapping into (0.7, 1.0).
    let mut sdr_renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    sdr_renderer.register_texture_with_desc(
        pq_id,
        &pq_tex,
        drawen_vulkan::ExternalTextureDesc::opaque()
            .with_color_space(drawen_vulkan::ExternalColorSpace::PqSt2084),
    );
    let mut sdr_list = DisplayList::new();
    let mut sdr_paint = PaintContext::new(&mut sdr_list);
    sdr_paint.draw_texture(pq_id, rect(0.0, 0.0, 64.0, 64.0));
    sdr_renderer
        .render(&sdr_list, 1.0, FrameDamage::Full)
        .unwrap();
    let sdr_out = sdr_renderer.read_pixels(&mut ring).unwrap();
    let tonemapped_r = sdr_out[((32 * WIDTH + 32) * 4) as usize];
    assert!(
        tonemapped_r >= 220,
        "Tone-mapped ~1000 nit PQ highlight on SDR should be bright without wrapping, got {tonemapped_r}"
    );

    // 4. Render directly into a 10-bit A2B10G10R10_UNORM_PACK32 target.
    let mut tenbit_renderer = VulkanRenderer::with_format(
        &context,
        WIDTH,
        HEIGHT,
        ash::vk::Format::A2B10G10R10_UNORM_PACK32,
    )
    .unwrap();
    tenbit_renderer
        .render(&scene(12.0), 1.0, FrameDamage::Full)
        .unwrap();
    let tenbit_out = tenbit_renderer.read_pixels(&mut ring).unwrap();
    assert_eq!(tenbit_out.len(), (WIDTH * HEIGHT * 4) as usize);
}

#[test]
#[allow(clippy::too_many_lines)]
fn window_renderer_first_present_shows_rendered_pixels() {
    use winit::{
        application::ApplicationHandler,
        dpi::PhysicalSize,
        event_loop::{ActiveEventLoop, EventLoop},
        window::WindowAttributes,
    };

    /// Renders one frame into a hidden window and reads the retained target
    /// back, then renders sustained full frames directly to the swapchain and
    /// verifies transparent recovery back to the retained target on partial
    /// damage — all inside one `EventLoop` (winit allows one per process).
    struct Probe {
        status: Option<PresentStatus>,
        first_pixels: Option<Vec<u8>>,
        direct_frames: u64,
        recovered_pixels: Option<Vec<u8>>,
    }
    impl ApplicationHandler for Probe {
        fn window_event(
            &mut self,
            _event_loop: &ActiveEventLoop,
            _window_id: winit::window::WindowId,
            _event: winit::event::WindowEvent,
        ) {
        }

        fn resumed(&mut self, event_loop: &ActiveEventLoop) {
            let attributes = WindowAttributes::default()
                .with_visible(false)
                .with_inner_size(PhysicalSize::new(WIDTH, HEIGHT));
            let window = event_loop.create_window(attributes).unwrap();
            let mut renderer = WindowRenderer::new(&window, &window, WIDTH, HEIGHT).unwrap();
            self.status = Some(
                renderer
                    .render_with_damage(&scene(12.0), 1.0, FrameDamage::Full)
                    .unwrap(),
            );
            let context = renderer.renderer().context().clone();
            let mut ring = StagingRing::new(&context).unwrap();
            self.first_pixels = Some(renderer.renderer_mut().read_pixels(&mut ring).unwrap());
            // Subsequent full frames (even with rounded layers!) render
            // directly into the swapchain image, skipping the offscreen copy.
            renderer
                .render_with_damage(&layer_scene(8.0), 1.0, FrameDamage::Full)
                .unwrap();
            renderer
                .render_with_damage(&layer_scene(12.0), 1.0, FrameDamage::Full)
                .unwrap();
            self.direct_frames = renderer.renderer().direct_present_frames();
            // Transitioning back to partial damage transparently repaints the
            // retained buffer so readback and future damage repaints work.
            renderer
                .render_with_damage(
                    &scene(20.0),
                    1.0,
                    FrameDamage::Region(rect(0.0, 0.0, 80.0, 80.0)),
                )
                .unwrap();
            self.recovered_pixels = Some(renderer.renderer_mut().read_pixels(&mut ring).unwrap());
            event_loop.exit();
        }
    }

    let _gpu = gpu_lock();
    let Some(_context) = context() else { return };

    let mut probe = Probe {
        status: None,
        first_pixels: None,
        direct_frames: 0,
        recovered_pixels: None,
    };
    // Cargo runs tests off the main thread; winit's platform extensions
    // allow that opt-in on Windows and on Linux (X11 and Wayland alike).
    let mut builder = EventLoop::builder();
    #[cfg(windows)]
    {
        use winit::platform::windows::EventLoopBuilderExtWindows;
        builder.with_any_thread(true);
    }
    #[cfg(target_os = "linux")]
    {
        use winit::platform::wayland::EventLoopBuilderExtWayland;
        use winit::platform::x11::EventLoopBuilderExtX11;
        EventLoopBuilderExtWayland::with_any_thread(&mut builder, true);
        EventLoopBuilderExtX11::with_any_thread(&mut builder, true);
    }
    let event_loop = builder.build().unwrap();
    event_loop.run_app(&mut probe).unwrap();
    // The target is created in the swapchain's format, so the very first
    // present copies the rendered frame; a format retarget here would report
    // OutOfDate and (before the fix) show one cleared black frame instead.
    assert!(matches!(probe.status, Some(PresentStatus::Presented)));
    assert_eq!(
        probe.direct_frames, 2,
        "sustained full frames should render directly into the swapchain"
    );
    let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
    SoftwareRenderer
        .render(&scene(12.0), &mut reference)
        .unwrap();
    assert_parity(
        &reference,
        &probe.first_pixels.unwrap(),
        WIDTH,
        HEIGHT,
        "window first present",
    );
    let mut recovered_ref = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
    SoftwareRenderer
        .render(&scene(20.0), &mut recovered_ref)
        .unwrap();
    assert_parity(
        &recovered_ref,
        &probe.recovered_pixels.unwrap(),
        WIDTH,
        HEIGHT,
        "direct-to-swapchain recovery to retained",
    );
}

#[test]
fn multi_region_damage_repaints_only_disjoint_regions() {
    use drawen_render::DamageRegion;

    let _gpu = gpu_lock();
    let Some(context) = context() else { return };
    let mut renderer = VulkanRenderer::new(&context, WIDTH, HEIGHT).unwrap();
    let mut ring = StagingRing::new(&context).unwrap();

    let build = |tl: Color, br: Color| {
        let mut list = DisplayList::new();
        let mut paint = PaintContext::new(&mut list);
        paint.fill_rect(rect(0.0, 0.0, 256.0, 192.0), Color::rgba8(24, 28, 36, 255));
        // Top-left corner (translucent to catch any double-blending).
        paint.fill_rounded_rect(rect(8.0, 8.0, 40.0, 32.0), 6.0, tl);
        // Untouched center widgets — must be culled during multi-region damage.
        for i in 0u16..8 {
            let x = 90.0 + f32::from(i) * 8.0;
            paint.fill_rect(rect(x, 76.0, 6.0, 40.0), Color::rgba8(180, 180, 190, 255));
        }
        // Bottom-right corner.
        paint.fill_rounded_rect(rect(208.0, 152.0, 40.0, 32.0), 6.0, br);
        list
    };

    let initial = build(
        Color::rgba8(220, 60, 50, 180),
        Color::rgba8(60, 160, 220, 180),
    );
    renderer.render(&initial, 1.0, FrameDamage::Full).unwrap();
    let full_vertices = renderer.stats().last_vertices;

    let updated = build(
        Color::rgba8(60, 220, 120, 180),
        Color::rgba8(230, 190, 50, 180),
    );
    let mut regions = DamageRegion::from_rect(rect(6.0, 6.0, 44.0, 36.0));
    regions.add(rect(206.0, 150.0, 44.0, 36.0));
    assert_eq!(regions.rects().len(), 2);

    renderer
        .render(&updated, 1.0, FrameDamage::Regions(regions))
        .unwrap();
    let partial_vertices = renderer.stats().last_vertices;
    // The 8 center rects were culled instead of collapsed into a full-screen
    // bounding box: 3 shapes + 2 damage clears = 5 instances vs 11 full.
    assert!(
        partial_vertices < full_vertices,
        "expected center widgets to be culled: partial={partial_vertices}, full={full_vertices}"
    );

    let actual = renderer.read_pixels(&mut ring).unwrap();
    let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
    SoftwareRenderer.render(&updated, &mut reference).unwrap();
    assert_parity(&reference, &actual, WIDTH, HEIGHT, "multi-region damage");
}
