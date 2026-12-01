//! Golden-image parity between the Vulkan executor and the software reference.
//!
//! The software renderer blends in sRGB byte space while the GPU blends in
//! linear light, so the two agree on fully covered pixels and differ only on
//! antialiased edges. The comparison demands near-exact equality away from
//! edges and a bounded gamma tolerance on them (the worst case is a
//! half-covered white-on-black edge, about 60 byte levels apart).
//!
//! Machines without a Vulkan loader or device skip instead of failing.

use std::sync::Arc;

use drawen_core::{Affine, Color, Point, Rect, Size};
use drawen_render::{
    DisplayList, FontdueTextShaper, FrameDamage, PaintContext, RasterImage, TextStyle, TextureId,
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
        Err(
            ember::Error::Loading(_) | ember::Error::ApiVersion | ember::Error::NoSuitableDevice,
        ) => {
            eprintln!("no Vulkan available on this machine; skipping");
            None
        }
        Err(error) => panic!("unexpected context error: {error}"),
    }
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect::new(Point::new(x, y), Size::new(width, height).unwrap())
}

/// The parity scene. Every color is opaque, so blending-space differences
/// stay confined to antialiased edges. `card_x` moves the red card, which the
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

/// A 64x48 opaque test image: four colored quadrants with a white diagonal.
/// Opaque pixels keep blend-space differences out of the comparison, and a 1:1
/// destination makes the GPU's linear sampler land on exact texel centers, so
/// the software's nearest sampling agrees pixel-for-pixel.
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
/// glyph strokes have full-coverage interiors (which match the reference
/// exactly); only the antialiased glyph edges differ, within the same gamma
/// tolerance the shape tests use. `text_x` slides the run for the damage test.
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
/// The software renderer rasterizes hard edges (pixel-center containment, no
/// antialiasing) while the GPU antialiases every shape boundary with an SDF,
/// and the two blend in different color spaces. Fully covered pixels must
/// therefore match within 2 byte levels (sRGB encode/decode rounding only).
/// Edge pixels may differ in coverage — up to the measured worst case of a
/// saturated stroke corner over a dark background — but their color must stay
/// inside the component-wise range of the surrounding reference pixels, since
/// blending cannot produce a color outside the gamut of its inputs.
fn assert_parity(reference: &PixelBuffer, actual: &[u8], width: u32, height: u32, label: &str) {
    assert_parity_impl(reference, actual, width, height, label, 160, 20.0);
}

/// Text parity with a full-coverage edge allowance.
///
/// The GPU composes glyphs into a bitmap and nearest-samples it, while the
/// software reference samples coverage directly at each pixel center. For
/// fractional glyph bearings those two grids can land a pixel apart, so a glyph
/// edge may shift by one whole pixel — a full text-versus-background difference,
/// not just a blend-space one. The local-gamut constraint still bounds every
/// edge pixel (a shifted edge stays within its inputs' color range) and
/// interiors stay exact, so the per-pixel edge cap is relaxed to the full byte
/// range. The mean-edge bound is doubled because a one-pixel coverage shift on
/// dense glyph edges legitimately raises the mean above the shape calibration;
/// a gross sampling or positioning error would push it far higher still.
fn assert_text_parity(
    reference: &PixelBuffer,
    actual: &[u8],
    width: u32,
    height: u32,
    label: &str,
) {
    assert_parity_impl(reference, actual, width, height, label, 255, 40.0);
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
    // Dilate the edge mask by one pixel: GPU antialiasing may bleed slightly
    // past the software coverage, and that bleed is still an edge effect.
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
    // The GPU antialiases the outer boundary of every quad, including a
    // full-canvas background fill whose edge the software reference shows as
    // uniform color. Treat a two-pixel canvas border as edge too.
    for y in 0..h {
        for x in 0..w {
            if x < 2 || y < 2 || x + 2 >= w || y + 2 >= h {
                near_edge[y * w + x] = true;
            }
        }
    }
    let mut failures = Vec::new();
    let mut max_edge_diff = 0u8;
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
            let tolerance = if near_edge[index] { edge_tolerance } else { 2 };
            if near_edge[index] {
                max_edge_diff = max_edge_diff.max(diff);
                edge_diff_sum += u64::from(diff);
                edge_count += 1;
            }
            if diff > tolerance {
                failures.push(format!(
                    "({x},{y}) expected {expected:?} got {got:?} (diff {diff}, tolerance {tolerance})"
                ));
                continue;
            }
            if near_edge[index] {
                // Coverage may differ, but the blended color must stay within
                // the local reference gamut (5x5 neighborhood, small margin
                // for unpremultiply rounding). The wider window catches stroke
                // corners where antialiasing bleeds diagonally past the hard
                // software edge.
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
                let border = x < 2 || y < 2 || x + 2 >= w || y + 2 >= h;
                for c in 0..4 {
                    let in_gamut =
                        got[c] >= low[c].saturating_sub(3) && got[c] <= high[c].saturating_add(3);
                    // The background quad's outer boundary is antialiased by
                    // the GPU, lowering alpha below the opaque reference; at a
                    // canvas corner two edges meet and coverage drops further.
                    let canvas_alpha = c == 3 && border && got[3] >= 120;
                    if !in_gamut && !canvas_alpha {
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
        "{label}: max edge diff {max_edge_diff}, mean edge diff {:.2} over {edge_count} edge pixels",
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
    renderer.render(&list, 2.0, FrameDamage::Full).unwrap();
    let actual = renderer.read_pixels(&mut ring).unwrap();
    let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
    SoftwareRenderer
        .render_with_scale_factor(&list, &mut reference, 2.0)
        .unwrap();
    assert_parity(&reference, &actual, WIDTH, HEIGHT, "scale 2x");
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
    assert_text_parity(&reference, &actual, WIDTH, HEIGHT, "text");
    let stats = renderer.stats();
    assert!(stats.text_atlas_bytes > 0, "glyph atlas was allocated");
    assert!(stats.text_atlas_uploads > 0, "glyphs were uploaded");
    assert!(stats.text_bitmap_entries > 0, "composed bitmap was cached");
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
    assert_text_parity(&reference, &actual, WIDTH, HEIGHT, "text damage");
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
    assert_text_parity(&reference, &actual, WIDTH, HEIGHT, "text clip+transform");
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
fn window_renderer_first_present_shows_rendered_pixels() {
    #[cfg(windows)]
    use winit::platform::windows::EventLoopBuilderExtWindows;
    use winit::{
        application::ApplicationHandler,
        dpi::PhysicalSize,
        event_loop::{ActiveEventLoop, EventLoop},
        window::WindowAttributes,
    };

    /// Renders one frame into a hidden window and reads the retained target
    /// back, all inside the event loop so the window handles stay alive.
    struct Probe {
        status: Option<PresentStatus>,
        pixels: Option<Vec<u8>>,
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
            self.pixels = Some(renderer.renderer_mut().read_pixels(&mut ring).unwrap());
            event_loop.exit();
        }
    }

    let _gpu = gpu_lock();
    let Some(_context) = context() else { return };

    let mut probe = Probe {
        status: None,
        pixels: None,
    };
    // Cargo runs tests off the main thread; Windows winit allows that opt-in.
    #[cfg(windows)]
    let event_loop = EventLoop::builder().with_any_thread(true).build().unwrap();
    #[cfg(not(windows))]
    let event_loop = EventLoop::new().unwrap();
    event_loop.run_app(&mut probe).unwrap();
    // The target is created in the swapchain's format, so the very first
    // present copies the rendered frame; a format retarget here would report
    // OutOfDate and (before the fix) show one cleared black frame instead.
    assert!(matches!(probe.status, Some(PresentStatus::Presented)));
    let mut reference = PixelBuffer::new(WIDTH, HEIGHT).unwrap();
    SoftwareRenderer
        .render(&scene(12.0), &mut reference)
        .unwrap();
    assert_parity(
        &reference,
        &probe.pixels.unwrap(),
        WIDTH,
        HEIGHT,
        "window first present",
    );
}
