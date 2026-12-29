//! Tests for the software renderer.
//!
//! The renderer follows the GPU executors. The scenarios below pin the
//! behaviour an application relies on, and `matches_the_shader_reference_for_
//! randomized_scenes` checks the renderer's fast paths against a plain
//! transcription of the shaders ([`reference`]).

mod reference;

use drawen_core::{
    Affine, Color, CornerRadii, DiagnosticSeverity, Point, Rect, ShapeCorners, Size,
};
use drawen_render::{
    DisplayCommand, DisplayList, FontdueTextShaper, FrameDamage, Gradient, GradientStop,
    PaintContext, RasterImage, TextSpan, TextStyle, TextureId,
};

use super::{Pixel, PixelBuffer, RenderError, SoftwareRenderer};
use reference::{ReferenceShape, View, to_encoded, to_linear};

fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect::new(Point::new(x, y), Size::new(width, height))
}

fn render(list: &DisplayList, width: u32, height: u32) -> PixelBuffer {
    let mut pixels = PixelBuffer::new(width, height).expect("test buffer");
    SoftwareRenderer
        .render(list, &mut pixels)
        .expect("valid display list");
    pixels
}

/// The sRGB bytes of `source` at `alpha` over an opaque `destination`,
/// blended in linear light and computed without the renderer's tables.
fn blended(destination: Pixel, source: Color, alpha: f32) -> Pixel {
    let channel = |under: u8, over: f32| {
        to_encoded(
            to_linear(over.clamp(0.0, 1.0)) * alpha
                + to_linear(f32::from(under) / 255.0) * (1.0 - alpha),
        )
    };
    Pixel::rgba(
        channel(destination.red, source.red),
        channel(destination.green, source.green),
        channel(destination.blue, source.blue),
        255,
    )
}

/// The sRGB byte of a linear-light value.
fn encoded(linear: f32) -> u8 {
    to_encoded(linear)
}

/// Shaders, transcribed: every pixel is evaluated on its own.
fn reference_render(list: &DisplayList, target: &mut PixelBuffer, scale_factor: f32) {
    let (width, height) = (target.width(), target.height());
    let mut view = View::new();
    let mut saved = Vec::new();
    let mut opacities = Vec::new();
    for command in list.commands() {
        match command {
            DisplayCommand::Save => saved.push(view.clone()),
            DisplayCommand::Restore => view = saved.pop().expect("a balanced save stack"),
            DisplayCommand::PopClip => {
                view.clips.pop().expect("a balanced clip stack");
            }
            DisplayCommand::PushOpacity { opacity } => {
                opacities.push(view.opacity);
                view.opacity *= opacity.clamp(0.0, 1.0);
            }
            DisplayCommand::PopOpacity => {
                view.opacity = opacities.pop().expect("a balanced opacity stack");
            }
            DisplayCommand::Transform { transform } => {
                view.transform = transform.then(view.transform);
            }
            DisplayCommand::PushClip { rect } => {
                view.push_clip(*rect, scale_factor, width, height);
            }
            DisplayCommand::FillRect { rect, color } => {
                reference::draw_shape(
                    target,
                    &view,
                    scale_factor,
                    ReferenceShape::fill(*rect, 0.0),
                    *color,
                );
            }
            DisplayCommand::FillRoundedRect {
                rect,
                corners,
                color,
            } => {
                reference::draw_shape(
                    target,
                    &view,
                    scale_factor,
                    ReferenceShape::fill(*rect, *corners),
                    *color,
                );
            }
            DisplayCommand::StrokeRect { rect, width, color } => {
                reference::draw_shape(
                    target,
                    &view,
                    scale_factor,
                    ReferenceShape::stroke(*rect, 0.0, *width),
                    *color,
                );
            }
            DisplayCommand::StrokeRoundedRect {
                rect,
                corners,
                width,
                color,
            } => {
                reference::draw_shape(
                    target,
                    &view,
                    scale_factor,
                    ReferenceShape::stroke(*rect, *corners, *width),
                    *color,
                );
            }
            DisplayCommand::Shadow {
                rect,
                corners,
                blur,
                color,
            } => {
                reference::draw_shape(
                    target,
                    &view,
                    scale_factor,
                    ReferenceShape::shadow(*rect, *corners, *blur),
                    *color,
                );
            }
            DisplayCommand::FillGradient {
                rect,
                corners,
                gradient,
            } => {
                reference::draw_gradient(target, &view, scale_factor, *rect, *corners, gradient);
            }
            _ => panic!("the reference renderer does not cover this command"),
        }
    }
}

/// Deterministic xorshift so a randomized test is reproducible without a
/// property-test dependency.
struct XorShift(u64);

impl XorShift {
    fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn next_u32(&mut self) -> u32 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        #[allow(clippy::cast_possible_truncation)]
        {
            (value >> 32) as u32
        }
    }

    fn unit(&mut self) -> f32 {
        #[allow(clippy::cast_precision_loss)]
        {
            (self.next_u32() >> 16) as f32 / 65_535.0
        }
    }

    fn range(&mut self, low: f32, high: f32) -> f32 {
        low + (high - low) * self.unit()
    }

    fn below(&mut self, limit: u32) -> u32 {
        self.next_u32() % limit
    }

    fn byte(&mut self) -> u8 {
        #[allow(clippy::cast_possible_truncation)]
        {
            (self.next_u32() & 0xff) as u8
        }
    }
}

/// Two shapes share one scratch buffer, and a stamp of the first must not
/// answer for the second: the stroke's odd row reads a column the fills
/// stamped on the same row, outside the stroke's quad. This is case 4 of the
/// randomized parity test, pinned so the cross-draw leak cannot return.
#[test]
// The scene is a verbatim dump of the failing case; separators would break
// the correspondence with the report it was taken from.
#[allow(clippy::unreadable_literal)]
fn shapes_do_not_share_distance_stamps() {
    let transform = Affine::new(
        0.73536277, 0.26223385, 0.70084226, 1.2722362, 15.539665, 15.484001,
    );
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.save();
    paint.with_transform(transform, |context| {
        context.push_opacity(0.90678644);
        context.fill_rect(
            rect(-9.959717, -11.625681, 8.351835, 17.946058),
            Color::rgba(0.87356377, 0.93000686, 0.1763943, 1.0),
        );
        context.fill_rect(
            rect(-1.502861, -2.4534369, 5.039559, 17.70226),
            Color::rgba(0.69401085, 0.2463569, 0.8946212, 1.0),
        );
        context.stroke_rounded_rect(
            rect(-7.6159306, -8.24773, 8.047418, 16.951096),
            0.07625614,
            2.6241932,
            Color::rgba(0.6391089, 0.50583655, 0.41832608, 1.0),
        );
        context.pop_opacity();
    });
    paint.restore();

    let (width, height) = (36_u32, 28);
    // A transparent destination shows the coverage error directly: the
    // blended bytes scale with the coverage the stale stamp distorted.
    let mut rendered = PixelBuffer::new(width, height).expect("test buffer");
    let mut reference = PixelBuffer::new(width, height).expect("test buffer");
    SoftwareRenderer
        .render(&list, &mut rendered)
        .expect("valid display list");
    reference_render(&list, &mut reference, 1.0);
    for (index, (actual, expected)) in rendered.pixels().iter().zip(reference.pixels()).enumerate()
    {
        #[allow(clippy::cast_possible_truncation)]
        let (x, y) = (index as u32 % width, index as u32 / width);
        for (name, a, e) in [
            ("red", actual.red, expected.red),
            ("green", actual.green, expected.green),
            ("blue", actual.blue, expected.blue),
            ("alpha", actual.alpha, expected.alpha),
        ] {
            assert!(
                a.abs_diff(e) <= 1,
                "{name} at ({x}, {y}) is {actual:?}, the shaders give {expected:?}"
            );
        }
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn matches_the_shader_reference_for_randomized_scenes() {
    let mut random = XorShift::new(0x5EED_C0DE_D15A_1A7E);
    let scale_factors = [0.5_f32, 1.0, 1.25, 1.5, 2.0];
    let (width, height) = (36_u32, 28);
    for case in 0..1_000 {
        let scale_factor = scale_factors[random.below(5) as usize];
        let transform = loop {
            let xx = random.range(0.5, 2.0) * if random.below(2) == 0 { -1.0 } else { 1.0 };
            let yy = random.range(0.5, 2.0) * if random.below(2) == 0 { -1.0 } else { 1.0 };
            let (yx, xy) = (random.range(-0.9, 0.9), random.range(-0.9, 0.9));
            if (xx * yy - yx * xy).abs() > 0.3 {
                #[allow(clippy::cast_precision_loss)]
                let centre_x = (width as f32) * 0.5 / scale_factor + random.range(-6.0, 6.0);
                #[allow(clippy::cast_precision_loss)]
                let centre_y = (height as f32) * 0.5 / scale_factor + random.range(-6.0, 6.0);
                break Affine::new(xx, yx, xy, yy, centre_x, centre_y);
            }
        };
        let clips = random.below(3);
        let fades = random.below(2) == 0;
        let mut list = DisplayList::new();
        let mut paint = PaintContext::new(&mut list);
        paint.save();
        for _ in 0..clips {
            paint.push_clip(rect(
                random.range(-4.0, 8.0),
                random.range(-4.0, 8.0),
                random.range(2.0, 30.0),
                random.range(2.0, 24.0),
            ));
        }
        paint.with_transform(transform, |context| {
            if fades {
                context.push_opacity(random.range(0.25, 1.0));
            }
            for _ in 0..=random.below(4) {
                let shape = rect(
                    random.range(-14.0, 6.0),
                    random.range(-12.0, 5.0),
                    random.range(0.5, 18.0),
                    random.range(0.5, 18.0),
                );
                let half_min = shape.size.width().min(shape.size.height()) * 0.5;
                // A third of the shapes keep the uniform circular fast path;
                // the rest exercise per-corner radii and, half the time, a
                // squircle exponent above the circular default.
                let corners = if random.below(3) == 0 {
                    ShapeCorners::uniform(random.range(0.0, half_min))
                } else {
                    let radii = CornerRadii::new(
                        random.range(0.0, half_min),
                        random.range(0.0, half_min),
                        random.range(0.0, half_min),
                        random.range(0.0, half_min),
                    );
                    let corners = ShapeCorners::new(radii);
                    if random.below(2) == 0 {
                        corners.with_squircle(random.range(2.0, 8.0))
                    } else {
                        corners
                    }
                };
                let color = Color::rgba(
                    random.unit(),
                    random.unit(),
                    random.unit(),
                    if random.below(4) == 0 {
                        random.unit()
                    } else {
                        1.0
                    },
                );
                match random.below(6) {
                    0 => context.fill_rect(shape, color),
                    1 => context.fill_rounded_rect(shape, corners, color),
                    2 => context.stroke_rect(shape, random.range(0.5, 4.0), color),
                    3 => {
                        context.stroke_rounded_rect(shape, corners, random.range(0.5, 4.0), color);
                    }
                    4 => context.draw_shadow(shape, corners, random.range(0.5, 4.0), color),
                    _ => {
                        let stops =
                            GradientStop::even(&[color, Color::rgba(random.unit(), 1.0, 0.0, 1.0)]);
                        let gradient = if random.below(2) == 0 {
                            Gradient::linear(random.range(0.0, 360.0), stops)
                        } else {
                            Gradient::radial(stops)
                                .with_center(random.unit(), random.unit())
                                .with_radius(random.range(0.2, 1.2))
                        };
                        context.fill_rounded_gradient(shape, corners, gradient);
                    }
                }
            }
            if fades {
                context.pop_opacity();
            }
        });
        for _ in 0..clips {
            paint.pop_clip();
        }
        paint.restore();

        let mut rendered = PixelBuffer::new(width, height).expect("test buffer");
        let mut reference = PixelBuffer::new(width, height).expect("test buffer");
        // A random destination, transparent pixels included, exercises every
        // branch of the blend.
        for y in 0..height {
            for x in 0..width {
                let alpha = if random.below(4) == 0 {
                    random.byte()
                } else {
                    255
                };
                let pixel = Pixel::rgba(random.byte(), random.byte(), random.byte(), alpha);
                *rendered.get_mut(x, y).expect("pixel is in bounds") = pixel;
                *reference.get_mut(x, y).expect("pixel is in bounds") = pixel;
            }
        }

        SoftwareRenderer
            .render_with_scale_factor(&list, &mut rendered, scale_factor)
            .expect("valid display list");
        reference_render(&list, &mut reference, scale_factor);

        for (index, (actual, expected)) in
            rendered.pixels().iter().zip(reference.pixels()).enumerate()
        {
            let (x, y) = (index % width as usize, index / width as usize);
            for (name, a, e) in [
                ("red", actual.red, expected.red),
                ("green", actual.green, expected.green),
                ("blue", actual.blue, expected.blue),
                ("alpha", actual.alpha, expected.alpha),
            ] {
                if a.abs_diff(e) > 1 {
                    for line in report(
                        &rendered,
                        &reference,
                        scale_factor,
                        transform,
                        list.commands(),
                    ) {
                        eprintln!("{line}");
                    }
                }
                assert!(
                    a.abs_diff(e) <= 1,
                    "case {case}: {name} at ({x}, {y}) is {actual:?}, the shaders give {expected:?} \
                     (scale {scale_factor}, clips {clips}, faded {fades}, transform {transform:?})"
                );
            }
        }
    }
}

/// Describes a scene the renderer and the shader transcription disagree on,
/// for `cargo test -- --nocapture`: the commands, then every differing
/// pixel with both values.
fn report(
    rendered: &PixelBuffer,
    reference: &PixelBuffer,
    scale_factor: f32,
    transform: Affine,
    commands: &[DisplayCommand],
) -> Vec<String> {
    let mut lines = vec![format!("scale {scale_factor}, transform {transform:?}")];
    for command in commands {
        if !matches!(
            command,
            DisplayCommand::Save | DisplayCommand::Restore | DisplayCommand::Transform { .. }
        ) {
            lines.push(format!("{command:?}"));
        }
    }
    for y in 0..rendered.height() {
        for x in 0..rendered.width() {
            if let (Some(actual), Some(expected)) = (rendered.get(x, y), reference.get(x, y))
                && (actual.red, actual.green, actual.blue, actual.alpha)
                    != (expected.red, expected.green, expected.blue, expected.alpha)
            {
                lines.push(format!(
                    "({x}, {y}) rendered {actual:?}, shaders {expected:?}"
                ));
            }
        }
    }
    lines
}

#[test]
fn blends_a_translucent_fill_in_linear_light() {
    // Interior pixels are exactly opaque, so the centre of a large rect shows
    // one blend and nothing of its edges.
    let source = Color::rgba8(32, 96, 160, 128);
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 8.0, 8.0), Color::WHITE);
    paint.fill_rect(rect(0.0, 0.0, 8.0, 8.0), source);
    let pixels = render(&list, 8, 8);

    assert_eq!(
        pixels.get(3, 3),
        Some(blended(
            Pixel::rgba(255, 255, 255, 255),
            source,
            128.0 / 255.0
        ))
    );
}

#[test]
fn fills_the_interior_of_a_shape_with_its_exact_color() {
    let color = Color::rgba8(32, 96, 160, 255);
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).fill_rounded_rect(rect(0.0, 0.0, 12.0, 12.0), 3.0, color);
    let pixels = render(&list, 12, 12);

    assert_eq!(pixels.get(5, 5), Some(Pixel::rgba(32, 96, 160, 255)));
    assert_eq!(pixels.get(2, 5), Some(Pixel::rgba(32, 96, 160, 255)));
}

#[test]
fn antialiases_edges_but_shades_only_pixels_whose_centre_is_inside() {
    // A fill from x=1.75 to x=8.25, on rows far from its horizontal edges.
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).fill_rect(rect(1.75, 0.0, 6.5, 8.0), Color::BLACK);
    let pixels = render(&list, 12, 8);

    // A pixel whose centre lies outside the shape is never shaded, even
    // though the shape covers a quarter of it.
    assert_eq!(pixels.get(1, 3), Some(Pixel::TRANSPARENT));
    assert_eq!(pixels.get(8, 3), Some(Pixel::TRANSPARENT));
    assert_eq!(pixels.get(11, 3), Some(Pixel::TRANSPARENT));
    // The pixels centred just inside the edges are partially covered.
    for x in [2, 7] {
        let edge = pixels.get(x, 3).expect("in bounds");
        assert!(
            edge.alpha > 0 && edge.alpha < 255,
            "pixel ({x}, 3) is partially covered: {edge:?}"
        );
        assert_eq!((edge.red, edge.green, edge.blue), (0, 0, 0));
    }
    assert_eq!(pixels.get(3, 3), Some(Pixel::rgba(0, 0, 0, 255)));
    assert_eq!(pixels.get(5, 3), Some(Pixel::rgba(0, 0, 0, 255)));
}

#[test]
fn antialiases_rounded_corners() {
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).fill_rounded_rect(rect(0.0, 0.0, 16.0, 16.0), 4.0, Color::BLACK);
    let pixels = render(&list, 16, 16);

    let corner = pixels.get(0, 0).expect("in bounds");
    assert!(
        corner.alpha > 0 && corner.alpha < 255,
        "the corner pixel is partially covered: {corner:?}"
    );
    assert_eq!(corner.red, 0, "black stays black at any coverage");
    assert_eq!(pixels.get(2, 8), Some(Pixel::rgba(0, 0, 0, 255)));
    assert_eq!(pixels.get(8, 8), Some(Pixel::rgba(0, 0, 0, 255)));
    assert!(
        pixels.get(15, 15).expect("in bounds").alpha > 0,
        "the far corner is inside the shape's quad"
    );
}

#[test]
fn per_corner_radii_round_each_corner_independently() {
    // Top-left square, the other three corners rounded at half the side.
    let corners = ShapeCorners::new(CornerRadii::new(0.0, 8.0, 8.0, 8.0));
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).fill_rounded_rect(
        rect(0.0, 0.0, 16.0, 16.0),
        corners,
        Color::BLACK,
    );
    let pixels = render(&list, 16, 16);

    // The square corner keeps its pixel; the rounded far corner loses it.
    assert_eq!(pixels.get(0, 0), Some(Pixel::rgba(0, 0, 0, 255)));
    assert_eq!(pixels.get(15, 15), Some(Pixel::TRANSPARENT));
    assert_eq!(pixels.get(8, 8), Some(Pixel::rgba(0, 0, 0, 255)));

    // A uniform radius would cut the top-left corner too.
    let mut uniform = DisplayList::new();
    PaintContext::new(&mut uniform).fill_rounded_rect(
        rect(0.0, 0.0, 16.0, 16.0),
        8.0,
        Color::BLACK,
    );
    let uniform = render(&uniform, 16, 16);
    assert!(
        uniform.get(0, 0).expect("in bounds").alpha < 255,
        "the uniform corner is rounded away"
    );
}

#[test]
fn a_squircle_bulges_past_the_circular_arc() {
    // A square whose radius is half its side is a circle at exponent 2; a
    // higher Lp exponent swells the corner along the diagonal. On the diagonal
    // pixel (4, 4) the circle has already faded out while the squircle is solid.
    let shape = rect(0.0, 0.0, 40.0, 40.0);
    let mut circle = DisplayList::new();
    PaintContext::new(&mut circle).fill_rounded_rect(shape, 20.0, Color::BLACK);
    let circle = render(&circle, 40, 40);

    let mut squircle = DisplayList::new();
    PaintContext::new(&mut squircle).fill_rounded_rect(
        shape,
        ShapeCorners::uniform(20.0).with_squircle(4.0),
        Color::BLACK,
    );
    let squircle = render(&squircle, 40, 40);

    assert_eq!(circle.get(4, 4), Some(Pixel::TRANSPARENT));
    assert_eq!(squircle.get(4, 4), Some(Pixel::rgba(0, 0, 0, 255)));
    // Both still agree at the centre and on the straight edges.
    assert_eq!(circle.get(20, 20), Some(Pixel::rgba(0, 0, 0, 255)));
    assert_eq!(squircle.get(20, 20), Some(Pixel::rgba(0, 0, 0, 255)));
}

#[test]
fn layer_opacity_fades_a_fill_in_linear_light() {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 8.0, 8.0), Color::WHITE);
    paint.with_opacity(0.5, |context| {
        context.fill_rect(rect(0.0, 0.0, 8.0, 8.0), Color::BLACK);
    });
    let pixels = render(&list, 8, 8);

    // Half alpha of black over white leaves half the linear light.
    assert_eq!(pixels.get(3, 3), Some(Pixel::rgba(188, 188, 188, 255)));
    assert_eq!(encoded(0.5), 188);
}

#[test]
fn nested_layer_opacity_multiplies() {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 8.0, 8.0), Color::WHITE);
    paint.with_opacity(0.5, |outer| {
        outer.with_opacity(0.5, |inner| {
            inner.fill_rect(rect(0.0, 0.0, 8.0, 8.0), Color::BLACK);
        });
    });
    let pixels = render(&list, 8, 8);

    assert_eq!(pixels.get(3, 3), Some(Pixel::rgba(225, 225, 225, 255)));
}

#[test]
fn save_and_restore_isolate_the_layer_opacity() {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 12.0, 6.0), Color::WHITE);
    paint.save();
    paint.with_opacity(0.5, |context| {
        context.fill_rect(rect(0.0, 0.0, 6.0, 6.0), Color::BLACK);
        // The restore returns to the opacity captured by the save, even
        // though the opacity scope is still open.
        context.restore();
        context.fill_rect(rect(6.0, 0.0, 6.0, 6.0), Color::BLACK);
    });
    let pixels = render(&list, 12, 6);

    assert_eq!(pixels.get(2, 2), Some(Pixel::rgba(188, 188, 188, 255)));
    assert_eq!(pixels.get(8, 2), Some(Pixel::rgba(0, 0, 0, 255)));
}

#[test]
fn zero_layer_opacity_paints_nothing() {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 6.0, 6.0), Color::WHITE);
    paint.push_opacity(0.0);
    paint.fill_rect(rect(0.0, 0.0, 6.0, 6.0), Color::BLACK);
    paint.pop_opacity();
    let mut white = DisplayList::new();
    PaintContext::new(&mut white).fill_rect(rect(0.0, 0.0, 6.0, 6.0), Color::WHITE);

    // The fully faded fill leaves every pixel, the partly covered edge
    // pixels included, exactly as the white fill alone painted them.
    assert_eq!(render(&list, 6, 6), render(&white, 6, 6));
}

#[test]
fn clamps_out_of_range_layer_opacity() {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.push_opacity(2.0);
    paint.fill_rect(rect(0.0, 0.0, 6.0, 6.0), Color::BLACK);
    paint.pop_opacity();
    paint.push_opacity(-1.0);
    paint.fill_rect(rect(0.0, 0.0, 6.0, 6.0), Color::WHITE);
    paint.pop_opacity();
    let pixels = render(&list, 6, 6);

    assert_eq!(pixels.get(2, 2), Some(Pixel::rgba(0, 0, 0, 255)));
}

#[test]
fn reports_an_unmatched_opacity_pop() {
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).pop_opacity();
    let mut pixels = PixelBuffer::new(1, 1).expect("small test buffer");

    assert_eq!(
        SoftwareRenderer.render(&list, &mut pixels),
        Err(RenderError::UnmatchedOpacityPop)
    );
}

#[test]
fn reports_non_finite_layer_opacity() {
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).push_opacity(f32::NAN);
    let mut pixels = PixelBuffer::new(1, 1).expect("small test buffer");

    assert_eq!(
        SoftwareRenderer.render(&list, &mut pixels),
        Err(RenderError::NonFiniteGeometry)
    );
}

#[test]
fn layer_opacity_fades_a_raster_image_in_linear_light() {
    let image = RasterImage::new(4, 4, [0, 0, 0, 255].repeat(16)).expect("valid RGBA image");
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 8.0, 8.0), Color::WHITE);
    paint.with_opacity(0.5, |context| {
        context.draw_image(image, rect(0.0, 0.0, 8.0, 8.0));
    });
    let pixels = render(&list, 8, 8);

    assert_eq!(pixels.get(3, 3), Some(Pixel::rgba(188, 188, 188, 255)));
}

#[test]
fn layer_opacity_fades_text_like_a_half_alpha_color() {
    // A composed glyph bitmap rounds its coverage to bytes before the layer
    // opacity is applied, as on the GPU, so the two differ by at most a
    // rounding step.
    let shaper = FontdueTextShaper::ubuntu_light();
    let opaque = shaper.layout("fade", &TextStyle::new(16.0, Color::BLACK), None);
    let half = shaper.layout(
        "fade",
        &TextStyle::new(16.0, Color::rgba(0.0, 0.0, 0.0, 0.5)),
        None,
    );
    let mut faded_list = DisplayList::new();
    PaintContext::new(&mut faded_list).with_opacity(0.5, |context| {
        context.draw_text(opaque, Point::ZERO);
    });
    let half_list = {
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).draw_text(half, Point::ZERO);
        list
    };
    let faded = render(&faded_list, 64, 24);
    let expected = render(&half_list, 64, 24);

    assert!(faded.pixels().iter().any(|pixel| pixel.alpha > 0));
    for (faded, expected) in faded.pixels().iter().zip(expected.pixels()) {
        assert!(
            faded.red.abs_diff(expected.red) <= 1
                && faded.green.abs_diff(expected.green) <= 1
                && faded.blue.abs_diff(expected.blue) <= 1
                && faded.alpha.abs_diff(expected.alpha) <= 1,
            "faded {faded:?} vs half alpha {expected:?}"
        );
    }
}

#[test]
fn rich_text_paints_each_run_in_its_own_color() {
    let shaper = FontdueTextShaper::ubuntu_light();
    let style = TextStyle::new(16.0, Color::BLACK);
    let text = "hello world";
    let plain = shaper.layout(text, &style, None);
    let rich = shaper.layout_rich(
        text,
        &style,
        None,
        &[TextSpan::colored(0..5, Color::rgb(1.0, 0.0, 0.0))],
    );

    let plain_list = {
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).draw_text(plain, Point::new(0.0, 0.0));
        list
    };
    let rich_list = {
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).draw_text(rich, Point::new(0.0, 0.0));
        list
    };
    let plain_pixels = render(&plain_list, 120, 24);
    let rich_pixels = render(&rich_list, 120, 24);

    let reddish = |buffer: &PixelBuffer| {
        buffer
            .pixels()
            .iter()
            .filter(|pixel| pixel.alpha > 0 && pixel.red > pixel.green && pixel.red > pixel.blue)
            .count()
    };
    assert_eq!(
        reddish(&plain_pixels),
        0,
        "plain black text has no red pixels"
    );
    assert!(reddish(&rich_pixels) > 0, "the red span paints red pixels");
    assert!(
        plain_pixels
            .pixels()
            .iter()
            .zip(rich_pixels.pixels())
            .any(|(plain, rich)| plain != rich),
        "the span recolors part of the text"
    );
}

#[test]
fn rasterizes_text_under_the_active_transform_and_clip() {
    let layout =
        FontdueTextShaper::ubuntu_light().layout("T", &TextStyle::new(20.0, Color::BLACK), None);
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.with_clip(rect(5.0, 0.0, 5.0, 24.0), |context| {
        context.translate(Point::new(4.0, 0.0));
        context.draw_text(layout, Point::new(1.0, 1.0));
    });
    let pixels = render(&list, 24, 24);

    assert!(pixels.pixels().iter().any(|pixel| pixel.alpha > 0));
    assert!(
        pixels.pixels().as_chunks::<24>().0.iter().all(|row| {
            row[..5].iter().all(|pixel| pixel.alpha == 0)
                && row[10..].iter().all(|pixel| pixel.alpha == 0)
        }),
        "no glyph pixel falls outside the clip"
    );
}

#[test]
fn renders_filled_rectangles_with_scoped_clips() {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 12.0, 12.0), Color::rgba8(255, 0, 0, 255));
    paint.with_clip(rect(1.0, 1.0, 4.0, 4.0), |context| {
        context.fill_rect(rect(0.0, 0.0, 12.0, 12.0), Color::rgba8(0, 0, 255, 255));
    });
    let pixels = render(&list, 12, 12);

    // The clip keeps pixels 1 to 4 on each axis; every pixel checked is
    // opaque in both fills, so only the clip decides which one shows.
    assert_eq!(pixels.get(2, 2), Some(Pixel::rgba(0, 0, 255, 255)));
    assert_eq!(pixels.get(4, 2), Some(Pixel::rgba(0, 0, 255, 255)));
    assert_eq!(pixels.get(6, 2), Some(Pixel::rgba(255, 0, 0, 255)));
    assert_eq!(pixels.get(6, 6), Some(Pixel::rgba(255, 0, 0, 255)));
}

#[test]
fn clips_round_out_to_whole_pixels_like_the_gpu_scissor() {
    // A clip from 2.6 to 5.4 keeps pixels 2 to 5, and the shape's own
    // antialiasing is unchanged inside it.
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).with_clip(rect(2.6, 3.0, 2.8, 2.0), |context| {
        context.fill_rounded_rect(rect(0.0, 0.0, 8.0, 8.0), 2.0, Color::BLACK);
    });
    let pixels = render(&list, 8, 8);

    for (x, y) in [(2, 3), (2, 4), (5, 4)] {
        assert_eq!(
            pixels.get(x, y),
            Some(Pixel::rgba(0, 0, 0, 255)),
            "pixel ({x}, {y})"
        );
    }
    for (x, y) in [(1, 4), (6, 4), (2, 5)] {
        assert_eq!(
            pixels.get(x, y),
            Some(Pixel::TRANSPARENT),
            "pixel ({x}, {y})"
        );
    }
}

#[test]
fn rounded_corners_stay_empty_under_a_covering_clip() {
    // The clip covers the whole shape; its corners must still stay partly
    // covered and its interior exactly opaque.
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).with_clip(rect(0.0, 0.0, 8.0, 8.0), |context| {
        context.fill_rounded_rect(rect(0.0, 0.0, 8.0, 8.0), 2.0, Color::BLACK);
    });
    let pixels = render(&list, 8, 8);

    for (x, y) in [(0, 0), (7, 7), (7, 0), (0, 7)] {
        let alpha = pixels.get(x, y).expect("in bounds").alpha;
        assert!(
            alpha > 0 && alpha < 255,
            "corner ({x}, {y}) is partly covered: {alpha}"
        );
    }
    for (x, y) in [(1, 3), (2, 3), (3, 3)] {
        assert_eq!(
            pixels.get(x, y),
            Some(Pixel::rgba(0, 0, 0, 255)),
            "pixel ({x}, {y})"
        );
    }
}

#[test]
fn clip_stack_snapshots_revive_popped_clips() {
    // Saved states share the clip stack instead of copying it, so a
    // snapshot must bring back even clips popped and replaced after the
    // save, not merely truncate the current stack.
    let left = super::scissor::Scissor::exact(0, 0, 2, 1);
    let right = super::scissor::Scissor::exact(2, 0, 4, 1);
    let mut stack = super::scissor::ClipStack::default();
    stack.push(left);
    let snapshot = stack.clone();
    stack.pop();
    stack.push(right);

    assert_eq!(stack.visible(), Some(right));
    assert_eq!(snapshot.visible(), Some(left));
    assert_eq!(stack.len(), 1);
    stack.pop();
    assert_eq!(stack.visible(), None, "an emptied stack clips nothing");
}

#[test]
fn restore_returns_to_the_saved_clip_snapshot() {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.clip_rect(rect(0.0, 0.0, 4.0, 4.0));
    paint.save();
    paint.clip_rect(rect(4.0, 0.0, 4.0, 4.0));
    paint.fill_rect(rect(0.0, 0.0, 8.0, 4.0), Color::BLACK);
    paint.restore();
    paint.fill_rect(rect(0.0, 0.0, 8.0, 4.0), Color::WHITE);
    let pixels = render(&list, 8, 4);

    assert_eq!(pixels.get(1, 1), Some(Pixel::rgba(255, 255, 255, 255)));
    assert_eq!(pixels.get(2, 2), Some(Pixel::rgba(255, 255, 255, 255)));
    assert_eq!(pixels.get(5, 2), Some(Pixel::TRANSPARENT));
}

#[test]
fn deeply_nested_clip_scopes_render_like_a_single_clip() {
    fn nest(paint: &mut PaintContext<'_>, depth: usize) {
        if depth == 0 {
            paint.fill_rect(rect(1.0, 1.0, 6.0, 6.0), Color::BLACK);
            return;
        }
        paint.with_clip(rect(0.0, 0.0, 8.0, 8.0), |context| nest(context, depth - 1));
    }

    let mut list = DisplayList::new();
    nest(&mut PaintContext::new(&mut list), 32);
    let pixels = render(&list, 8, 8);

    assert_eq!(pixels.get(3, 3), Some(Pixel::rgba(0, 0, 0, 255)));
    assert_eq!(pixels.get(4, 4), Some(Pixel::rgba(0, 0, 0, 255)));
    assert_eq!(pixels.get(0, 0), Some(Pixel::TRANSPARENT));
    assert_eq!(pixels.get(7, 7), Some(Pixel::TRANSPARENT));
}

#[test]
fn rotated_fills_shade_only_pixels_whose_centre_is_inside() {
    let rotation = Affine::translate(10.0, 10.0).then(Affine::rotate(0.5));
    let shape = rect(-6.0, -4.0, 12.0, 8.0);
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).with_transform(rotation, |context| {
        context.fill_rect(shape, Color::WHITE);
    });
    let pixels = render(&list, 20, 20);

    let inverse = rotation.inverse().expect("rotation is invertible");
    let mut partly_covered = 0;
    for y in 0..20 {
        for x in 0..20 {
            #[allow(clippy::cast_precision_loss)]
            let local = inverse.transform_point(Point::new(x as f32 + 0.5, y as f32 + 0.5));
            let alpha = pixels.get(x, y).expect("pixel is in bounds").alpha;
            if !shape.contains(local) {
                assert_eq!(alpha, 0, "pixel ({x}, {y}) is outside the shape");
            } else if local.x.abs() <= 4.0 && local.y.abs() <= 2.0 {
                assert_eq!(alpha, 255, "pixel ({x}, {y}) is deep inside the shape");
            } else {
                // A pixel whose centre is inside the quad is always shaded;
                // the band next to an edge is still fully covered, and only
                // the pixels the edge crosses are partly covered.
                assert!(alpha > 0, "pixel ({x}, {y}) is inside the shape's quad");
                if alpha < 255 {
                    partly_covered += 1;
                }
            }
        }
    }
    assert!(partly_covered > 20, "the rotated edges are antialiased");
}

#[test]
fn rasterizes_rounded_rectangles_and_borders() {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rounded_rect(rect(0.0, 0.0, 6.0, 6.0), 2.0, Color::WHITE);
    paint.stroke_rect(rect(1.5, 1.5, 3.0, 3.0), 1.0, Color::BLACK);
    let pixels = render(&list, 6, 6);

    let corner = pixels.get(0, 0).expect("in bounds");
    assert!(
        corner.alpha > 0 && corner.alpha < 255,
        "the rounded corner is partly covered: {corner:?}"
    );
    let border = pixels.get(1, 1).expect("in bounds");
    assert!(border.red < 128, "the border is mostly black: {border:?}");
    let core = pixels.get(3, 3).expect("in bounds");
    assert!(core.red > 200, "the hollow core stays light: {core:?}");
}

#[test]
fn rounded_rect_containment_accepts_unrepresentable_half_widths() {
    // `origin + radius` can land just past `right - radius` after f32
    // rounding; the clamp must not panic for shapes that are still valid.
    let shape = rect(0.1, 0.1, 0.01, 0.01);
    assert!(super::contains_rounded_rect(
        shape,
        0.005,
        Point::new(0.105, 0.105)
    ));
}

#[test]
fn renders_soft_shadows_with_a_falloff() {
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).draw_shadow(rect(3.0, 3.0, 4.0, 4.0), 1.0, 3.0, Color::BLACK);
    let pixels = render(&list, 12, 12);

    assert_eq!(
        pixels.get(5, 5).expect("pixel inside the shadow").alpha,
        255
    );
    let edge = pixels.get(1, 5).expect("pixel in the falloff");
    assert!(
        edge.alpha > 0 && edge.alpha < 255,
        "falloff pixel: {edge:?}"
    );
    assert_eq!(
        pixels.get(11, 11).expect("pixel outside the shadow"),
        Pixel::TRANSPARENT
    );
    // The falloff fades with the distance to the shape.
    let near = pixels.get(2, 5).expect("pixel near the shape").alpha;
    assert!(
        near > edge.alpha,
        "closer to the shape is darker: {near} vs {}",
        edge.alpha
    );
}

#[test]
fn maps_logical_geometry_to_a_high_dpi_target_once() {
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).fill_rect(rect(0.0, 0.0, 1.0, 1.0), Color::BLACK);
    let mut pixels = PixelBuffer::new(2, 2).expect("small test buffer");

    SoftwareRenderer
        .render_with_scale_factor(&list, &mut pixels, 2.0)
        .expect("valid display list");

    assert!(
        pixels
            .pixels()
            .iter()
            .all(|pixel| *pixel == Pixel::rgba(0, 0, 0, 255))
    );
}

fn red_blue_gradient(angle: f32) -> Gradient {
    Gradient::linear(
        angle,
        GradientStop::even(&[Color::rgb(1.0, 0.0, 0.0), Color::rgb(0.0, 0.0, 1.0)]),
    )
}

fn gradient_pixels(
    rect: Rect,
    radius: f32,
    gradient: Gradient,
    width: u32,
    height: u32,
) -> PixelBuffer {
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).fill_rounded_gradient(rect, radius, gradient);
    let mut pixels = PixelBuffer::new(width, height).expect("small test buffer");
    SoftwareRenderer
        .render(&list, &mut pixels)
        .expect("valid gradient");
    pixels
}

#[test]
fn linear_gradient_spans_the_rect_at_full_resolution() {
    let pixels = gradient_pixels(
        rect(0.0, 0.0, 64.0, 16.0),
        0.0,
        red_blue_gradient(0.0),
        64,
        16,
    );
    // The first and last columns partly cover their pixels, so the ends
    // are read two pixels in, where the ramp is 4 % from each stop.
    let left = pixels.get(2, 8).expect("in bounds");
    let right = pixels.get(61, 8).expect("in bounds");
    let middle = pixels.get(32, 8).expect("in bounds");
    assert!(left.red > 240 && left.blue < 15, "left is red: {left:?}");
    assert!(
        right.blue > 240 && right.red < 15,
        "right is blue: {right:?}"
    );
    assert!(
        middle.red > 110 && middle.red < 145 && middle.blue > 110 && middle.blue < 145,
        "middle blends both stops: {middle:?}"
    );
}

#[test]
fn radial_gradient_is_bright_at_the_center_and_dark_at_the_corner() {
    let gradient =
        Gradient::radial(GradientStop::even(&[Color::WHITE, Color::BLACK])).with_radius(0.5);
    let pixels = gradient_pixels(rect(0.0, 0.0, 32.0, 32.0), 0.0, gradient, 32, 32);

    let center = pixels.get(16, 16).expect("in bounds");
    let corner = pixels.get(0, 0).expect("in bounds");
    assert!(center.red > 240, "center is bright: {center:?}");
    assert!(corner.red < 25, "corner is dark: {corner:?}");
}

#[test]
fn gradient_alpha_blends_over_the_destination_in_linear_light() {
    let gradient = Gradient::linear(
        0.0,
        vec![
            GradientStop::new(0.0, Color::rgba(1.0, 0.0, 0.0, 0.0)),
            GradientStop::new(1.0, Color::rgba(1.0, 0.0, 0.0, 1.0)),
        ],
    );
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 8.0, 8.0), Color::WHITE);
    paint.fill_gradient(rect(0.0, 0.0, 8.0, 8.0), gradient);
    let pixels = render(&list, 8, 8);

    // Row 4 clears the horizontal edges by two pixels, so its pixels are
    // fully covered and show the ramp's alpha alone: the red stop turns
    // opaque from left to right over the white background.
    for x in 2..=5 {
        #[allow(clippy::cast_precision_loss)]
        let alpha = (x as f32 + 0.5) / 8.0;
        assert_eq!(
            pixels.get(x, 4),
            Some(blended(
                Pixel::rgba(255, 255, 255, 255),
                Color::rgb(1.0, 0.0, 0.0),
                alpha
            )),
            "pixel ({x}, 4)"
        );
    }
}

#[test]
fn rounded_gradient_corners_stay_empty() {
    let pixels = gradient_pixels(
        rect(0.0, 0.0, 16.0, 16.0),
        8.0,
        red_blue_gradient(0.0),
        16,
        16,
    );
    assert_eq!(pixels.get(0, 0).expect("in bounds").alpha, 0);
    assert_eq!(pixels.get(8, 8).expect("in bounds").alpha, 255);
}

#[test]
fn gradient_respects_transform_and_clip() {
    let mut list = DisplayList::new();
    {
        let mut paint = PaintContext::new(&mut list);
        paint.translate(Point::new(10.0, 5.0));
        paint.with_clip(rect(2.0, 0.0, 14.0, 8.0), |context| {
            context.fill_gradient(rect(0.0, 0.0, 16.0, 8.0), red_blue_gradient(0.0));
        });
    }
    let pixels = render(&list, 32, 16);

    // The clip starts at local x=2, so physical x=12 is the first painted
    // column; everything left of it stays untouched.
    assert_eq!(pixels.get(11, 9).expect("in bounds").alpha, 0);
    let first = pixels.get(12, 9).expect("in bounds");
    assert!(first.red > 200, "clipped left edge is still red: {first:?}");
    // The gradient ends at physical x=26: the last columns are blue and the
    // next pixel over the edge is never shaded.
    let far = pixels.get(24, 9).expect("in bounds");
    assert!(
        far.blue > 200 && far.red < 50,
        "right edge is blue: {far:?}"
    );
    assert_eq!(pixels.get(27, 9).expect("in bounds").alpha, 0);
}

#[test]
fn gradient_shades_correctly_at_scale_factor_two() {
    let list = {
        let mut list = DisplayList::new();
        PaintContext::new(&mut list)
            .fill_gradient(rect(0.0, 0.0, 64.0, 16.0), red_blue_gradient(0.0));
        list
    };
    let mut pixels = PixelBuffer::new(128, 32).expect("small test buffer");
    SoftwareRenderer
        .render_with_scale_factor(&list, &mut pixels, 2.0)
        .expect("valid gradient");

    let left = pixels.get(1, 16).expect("in bounds");
    let right = pixels.get(126, 16).expect("in bounds");
    assert!(left.red > 250 && left.blue < 5, "left is red: {left:?}");
    assert!(
        right.blue > 250 && right.red < 5,
        "right is blue: {right:?}"
    );
}

#[test]
fn draws_an_image_exactly_at_its_own_size() {
    let image = RasterImage::new(
        2,
        2,
        vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
        ],
    )
    .expect("valid RGBA image");
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).draw_image(image, rect(2.0, 1.0, 2.0, 2.0));
    let pixels = render(&list, 5, 5);

    assert_eq!(pixels.get(2, 1), Some(Pixel::rgba(255, 0, 0, 255)));
    assert_eq!(pixels.get(3, 1), Some(Pixel::rgba(0, 255, 0, 255)));
    assert_eq!(pixels.get(2, 2), Some(Pixel::rgba(0, 0, 255, 255)));
    assert_eq!(pixels.get(3, 2), Some(Pixel::rgba(255, 255, 0, 255)));
    assert_eq!(pixels.get(1, 1), Some(Pixel::TRANSPARENT));
    assert_eq!(pixels.get(4, 2), Some(Pixel::TRANSPARENT));
}

#[test]
fn filters_a_scaled_image_between_texels_in_encoded_space() {
    let image = RasterImage::new(
        2,
        1,
        vec![
            255, 0, 0, 255, // red
            0, 0, 255, 255, // blue
        ],
    )
    .expect("valid RGBA image");
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).draw_image(image, rect(0.0, 0.0, 4.0, 1.0));
    let pixels = render(&list, 4, 1);

    assert_eq!(pixels.get(0, 0), Some(Pixel::rgba(255, 0, 0, 255)));
    assert_eq!(pixels.get(1, 0), Some(Pixel::rgba(191, 0, 64, 255)));
    assert_eq!(pixels.get(2, 0), Some(Pixel::rgba(64, 0, 191, 255)));
    assert_eq!(pixels.get(3, 0), Some(Pixel::rgba(0, 0, 255, 255)));
}

#[test]
fn damaged_region_repaints_only_its_own_pixels() {
    let scene = |blue: bool| {
        let mut list = DisplayList::new();
        let mut paint = PaintContext::new(&mut list);
        paint.fill_rect(rect(0.0, 0.0, 8.0, 8.0), Color::rgba8(255, 0, 0, 255));
        if blue {
            paint.fill_rect(rect(4.0, 4.0, 4.0, 4.0), Color::rgba8(0, 0, 255, 255));
        }
        list
    };
    let mut pixels = render(&scene(true), 8, 8);
    let before = pixels.clone();
    let region = rect(4.0, 4.0, 4.0, 4.0);
    // The blue square disappears; only its old placement is damaged.
    SoftwareRenderer
        .render_with_damage(&scene(false), &mut pixels, 1.0, FrameDamage::Region(region))
        .expect("valid display list");
    let expected = render(&scene(false), 8, 8);

    for y in 0..8 {
        for x in 0..8 {
            let inside = (4..8).contains(&x) && (4..8).contains(&y);
            let reference = if inside { &expected } else { &before };
            assert_eq!(pixels.get(x, y), reference.get(x, y), "pixel ({x}, {y})");
        }
    }
}

#[test]
fn unchanged_damage_leaves_the_target_alone() {
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).fill_rect(rect(0.0, 0.0, 4.0, 4.0), Color::rgba8(0, 255, 0, 255));
    let mut pixels = PixelBuffer::new(4, 4).expect("small test buffer");
    SoftwareRenderer
        .render(&list, &mut pixels)
        .expect("valid display list");
    let before = pixels.clone();
    let mut changed = DisplayList::new();
    PaintContext::new(&mut changed)
        .fill_rect(rect(0.0, 0.0, 4.0, 4.0), Color::rgba8(255, 255, 255, 255));
    SoftwareRenderer
        .render_with_damage(&changed, &mut pixels, 1.0, FrameDamage::Unchanged)
        .expect("valid display list");
    assert_eq!(pixels, before);
}

#[test]
fn damaged_region_matches_a_full_render_inside_the_region() {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 8.0, 8.0), Color::rgba8(30, 60, 90, 255));
    paint.fill_rounded_rect(
        rect(2.0, 2.0, 4.0, 4.0),
        1.5,
        Color::rgba8(200, 100, 50, 128),
    );
    let region = rect(1.0, 1.0, 6.0, 6.0);
    let mut damaged = render(&list, 8, 8);
    SoftwareRenderer
        .render_with_damage(&list, &mut damaged, 1.0, FrameDamage::Region(region))
        .expect("valid display list");
    let full = render(&list, 8, 8);

    assert_eq!(
        damaged, full,
        "a repaint of an unchanged list reproduces the frame"
    );
}

#[test]
fn fractional_damage_edges_leave_no_cleared_pixels_behind() {
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).fill_rect(rect(0.0, 0.0, 4.0, 4.0), Color::rgba8(255, 0, 0, 255));
    let mut pixels = PixelBuffer::new(8, 8).expect("small test buffer");
    SoftwareRenderer
        .render_with_scale_factor(&list, &mut pixels, 2.0)
        .expect("valid display list");
    // The cleared physical span rounds outward past the logical region; the
    // repaint clip must cover exactly the cleared pixels.
    SoftwareRenderer
        .render_with_damage(
            &list,
            &mut pixels,
            2.0,
            FrameDamage::Region(rect(0.3, 0.3, 3.0, 3.0)),
        )
        .expect("valid display list");
    let mut full = PixelBuffer::new(8, 8).expect("small test buffer");
    SoftwareRenderer
        .render_with_scale_factor(&list, &mut full, 2.0)
        .expect("valid display list");

    assert_eq!(pixels, full);
}

#[test]
fn multiple_disjoint_damage_regions_repaint_only_those_rects() {
    use drawen_render::DamageRegion;

    let mut before = DisplayList::new();
    {
        let mut paint = PaintContext::new(&mut before);
        paint.fill_rect(rect(0.0, 0.0, 20.0, 20.0), Color::rgba8(10, 20, 30, 255));
    }
    let mut after = DisplayList::new();
    {
        let mut paint = PaintContext::new(&mut after);
        paint.fill_rect(rect(0.0, 0.0, 20.0, 20.0), Color::rgba8(10, 20, 30, 255));
        paint.fill_rect(rect(1.0, 1.0, 4.0, 4.0), Color::rgba8(220, 30, 30, 255));
        paint.fill_rect(rect(15.0, 15.0, 4.0, 4.0), Color::rgba8(30, 220, 30, 255));
    }
    let mut pixels = PixelBuffer::new(20, 20).expect("small test buffer");
    SoftwareRenderer
        .render(&before, &mut pixels)
        .expect("initial render");
    let mut regions = DamageRegion::EMPTY;
    regions.add(rect(1.0, 1.0, 4.0, 4.0));
    regions.add(rect(15.0, 15.0, 4.0, 4.0));
    SoftwareRenderer
        .render_with_damage(&after, &mut pixels, 1.0, FrameDamage::Regions(regions))
        .expect("multi-region render");

    let full = render(&after, 20, 20);
    assert_eq!(pixels, full);
}

#[test]
fn rejects_a_draw_under_a_singular_transform() {
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).with_transform(Affine::scale(0.0, 1.0), |context| {
        context.fill_rect(rect(0.0, 0.0, 4.0, 4.0), Color::BLACK);
    });
    let mut pixels = PixelBuffer::new(4, 4).expect("small test buffer");

    assert_eq!(
        SoftwareRenderer.render(&list, &mut pixels),
        Err(RenderError::SingularTransform)
    );
}

#[test]
fn rejects_external_gpu_textures() {
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).draw_texture(TextureId::new(1), rect(0.0, 0.0, 1.0, 1.0));
    let mut pixels = PixelBuffer::new(1, 1).expect("small test buffer");

    assert_eq!(
        SoftwareRenderer.render(&list, &mut pixels),
        Err(RenderError::UnsupportedExternalTexture)
    );
}

#[test]
fn transforms_are_isolated_by_save_restore() {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.with_transform(Affine::translate(6.0, 0.0), |context| {
        context.fill_rect(rect(0.0, 0.0, 6.0, 6.0), Color::BLACK);
    });
    paint.fill_rect(rect(0.0, 0.0, 6.0, 6.0), Color::WHITE);
    let pixels = render(&list, 14, 6);

    assert_eq!(pixels.get(2, 3), Some(Pixel::rgba(255, 255, 255, 255)));
    // The translated fill covers x=6 to 12 and ends there: the transform
    // does not leak into the fill that follows, nor the reverse.
    assert_eq!(pixels.get(8, 3), Some(Pixel::rgba(0, 0, 0, 255)));
    assert_eq!(pixels.get(13, 3), Some(Pixel::TRANSPARENT));
}

#[test]
#[cfg(feature = "cubex")]
fn renders_a_cubex_scene_through_the_software_fallback() {
    let mut scene = cubex::Scene::new().with_background(cubex::Color::from_srgb8(10, 20, 30, 255));
    scene.add(
        cubex::primitives::cube(1.0),
        cubex::Transform::IDENTITY,
        cubex::Material::new(cubex::Color::from_srgb8(230, 120, 40, 255)).with_unlit(true),
    );
    let camera = cubex::Camera::new(cubex::Vec3::new(0.0, 0.0, 4.0), cubex::Vec3::ZERO);
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).draw_scene(
        std::sync::Arc::new(scene),
        camera,
        rect(0.0, 0.0, 24.0, 24.0),
    );
    let pixels = render(&list, 24, 24);

    let center = pixels.get(12, 12).expect("center pixel");
    assert!(
        center.red > 100,
        "the cube should cover the center: {center:?}"
    );
    let corner = pixels.get(0, 0).expect("corner pixel");
    assert_eq!(
        (corner.red, corner.green, corner.blue),
        (10, 20, 30),
        "the scene background fills the destination"
    );
}

#[test]
fn reports_unmatched_restore_as_a_diagnostic() {
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).restore();
    let mut pixels = PixelBuffer::new(1, 1).expect("small test buffer");
    let mut diagnostics = Vec::new();

    assert_eq!(
        SoftwareRenderer.render_with_diagnostics(&list, &mut pixels, &mut diagnostics),
        Err(RenderError::UnmatchedRestore)
    );
    assert_eq!(diagnostics[0].severity(), DiagnosticSeverity::Error);
    assert_eq!(diagnostics[0].component(), "drawen-software");
}

#[test]
fn layer_composes_overlapping_siblings_before_fading() {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.with_layer(rect(0.0, 0.0, 8.0, 8.0), 0.0, 0.5, |paint| {
        paint.fill_rect(rect(0.0, 0.0, 6.0, 8.0), Color::rgba8(255, 0, 0, 255));
        paint.fill_rect(rect(2.0, 0.0, 6.0, 8.0), Color::rgba8(0, 255, 0, 255));
    });
    let pixels = render(&list, 8, 8);

    // The overlap is green inside the layer: the siblings compose once, then
    // the finished group fades. A per-command opacity would mix red and green.
    assert_eq!(pixels.get(3, 4), Some(Pixel::rgba(0, 255, 0, 128)));
    assert_eq!(pixels.get(1, 4), Some(Pixel::rgba(255, 0, 0, 128)));
    assert_eq!(pixels.get(5, 4), Some(Pixel::rgba(0, 255, 0, 128)));
}

#[test]
fn layer_opacity_fades_the_group_once_over_a_backdrop() {
    let red = Color::rgba8(200, 60, 30, 255);
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 8.0, 8.0), Color::rgba8(255, 255, 255, 255));
    paint.with_layer(rect(1.0, 1.0, 6.0, 6.0), 0.0, 0.5, |paint| {
        paint.fill_rect(rect(1.0, 1.0, 6.0, 6.0), red);
    });
    let pixels = render(&list, 8, 8);

    let white = Pixel::rgba(255, 255, 255, 255);
    assert_eq!(pixels.get(4, 4), Some(blended(white, red, 0.5)));
    assert_eq!(pixels.get(0, 0), Some(white));
}

#[test]
fn rounded_layer_clip_matches_a_painted_rounded_rect() {
    let color = Color::rgba8(40, 120, 200, 255);
    let mut layered = DisplayList::new();
    PaintContext::new(&mut layered).with_layer(rect(0.0, 0.0, 8.0, 8.0), 3.0, 1.0, |paint| {
        // Content overflowing the bounds leaves the buffer's edge texels
        // fully opaque, so the composite's mask is the only antialiased edge.
        paint.fill_rect(rect(-1.0, -1.0, 10.0, 10.0), color);
    });
    let mut painted = DisplayList::new();
    PaintContext::new(&mut painted).fill_rounded_rect(rect(0.0, 0.0, 8.0, 8.0), 3.0, color);

    // The composite runs the same distance field and linear blend as a fill,
    // so an opaque layer through a rounded clip matches painting the rounded
    // shape directly. The software block AA leaves a few steps of slack in
    // the buffer's bottom-right texels, which the composite inherits.
    let layered = render(&layered, 8, 8);
    let painted = render(&painted, 8, 8);
    for y in 0..8 {
        for x in 0..8 {
            let got = layered.get(x, y).expect("layer pixel");
            let want = painted.get(x, y).expect("painted pixel");
            assert_eq!(
                (got.red, got.green, got.blue),
                (want.red, want.green, want.blue)
            );
            let slack = if (x == 7 && y >= 6) || (y == 7 && x >= 6) {
                6
            } else {
                0
            };
            assert!(
                got.alpha.abs_diff(want.alpha) <= slack,
                "pixel ({x}, {y}): layer {got:?}, painted {want:?}"
            );
        }
    }
}

#[test]
fn square_opaque_layer_is_a_plain_clip() {
    let color = Color::rgba8(90, 160, 40, 255);
    let mut layered = DisplayList::new();
    PaintContext::new(&mut layered).with_layer(rect(1.0, 1.0, 4.0, 4.0), 0.0, 1.0, |paint| {
        paint.fill_rect(rect(0.0, 0.0, 8.0, 8.0), color);
    });
    let mut clipped = DisplayList::new();
    PaintContext::new(&mut clipped).with_clip(rect(1.0, 1.0, 4.0, 4.0), |paint| {
        paint.fill_rect(rect(0.0, 0.0, 8.0, 8.0), color);
    });

    assert_eq!(layered.stats().layers, 1);
    assert_eq!(render(&layered, 8, 8), render(&clipped, 8, 8));
}

#[test]
fn layer_bounds_outside_the_frame_clamp_to_the_target() {
    // A group fade inflates its bounds past the node by the effect margin, so
    // a fade at the frame origin opens a layer with a negative origin. The
    // offscreen target clamps to the frame and the composite still lands on
    // the right pixels, with no shift from the out-of-frame margin.
    let red = Color::rgba8(200, 60, 30, 255);
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 8.0, 8.0), Color::rgba8(255, 255, 255, 255));
    paint.with_layer(rect(-4.0, -4.0, 16.0, 16.0), 0.0, 0.5, |paint| {
        // Content overflowing the clamped target leaves every texel opaque.
        paint.fill_rect(rect(-4.0, -4.0, 16.0, 16.0), red);
    });
    let pixels = render(&list, 8, 8);
    assert_eq!(list.stats().layers, 1);
    let white = Pixel::rgba(255, 255, 255, 255);
    // The interior is exact; the buffer's bottom-right texels carry the usual
    // block-AA slack, so stay clear of the outer ring.
    for y in 1..6 {
        for x in 1..6 {
            assert_eq!(
                pixels.get(x, y),
                Some(blended(white, red, 0.5)),
                "pixel ({x}, {y})"
            );
        }
    }
}

#[test]
fn nested_layers_multiply_their_opacity() {
    let red = Color::rgba8(255, 0, 0, 255);
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 8.0, 8.0), Color::rgba8(255, 255, 255, 255));
    paint.with_layer(rect(0.0, 0.0, 8.0, 8.0), 0.0, 0.5, |paint| {
        paint.with_layer(rect(0.0, 0.0, 8.0, 8.0), 0.0, 0.5, |paint| {
            paint.fill_rect(rect(0.0, 0.0, 8.0, 8.0), red);
        });
    });
    let pixels = render(&list, 8, 8);

    // The intermediate layer stores 8-bit alpha, so the composed fade carries
    // one quantization step of slack against the analytic quarter fade.
    let white = Pixel::rgba(255, 255, 255, 255);
    let expected = blended(white, red, 0.25);
    let actual = pixels.get(4, 4).expect("center pixel");
    for (got, want) in [
        (actual.red, expected.red),
        (actual.green, expected.green),
        (actual.blue, expected.blue),
    ] {
        assert!(got.abs_diff(want) <= 1, "got {actual:?}, want {expected:?}");
    }
    assert_eq!(actual.alpha, 255);
}

#[test]
fn layer_state_is_isolated_and_outer_opacity_applies_once() {
    let red = Color::rgba8(255, 0, 0, 255);
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 8.0, 8.0), Color::rgba8(255, 255, 255, 255));
    paint.push_opacity(0.5);
    paint.with_layer(rect(0.0, 0.0, 8.0, 8.0), 2.0, 1.0, |paint| {
        paint.with_save(|paint| {
            paint.translate(Point::new(100.0, 100.0));
        });
        paint.with_clip(rect(0.0, 0.0, 8.0, 8.0), |_| {});
        paint.with_opacity(0.5, |_| {});
        paint.fill_rect(rect(0.0, 0.0, 8.0, 8.0), red);
    });
    paint.pop_opacity();
    paint.fill_rect(rect(0.0, 0.0, 2.0, 2.0), Color::rgba8(0, 255, 0, 255));
    let pixels = render(&list, 8, 8);

    // The layer composites with the outer opacity, once, over the backdrop;
    // nothing recorded inside leaks into the fill that follows.
    let white = Pixel::rgba(255, 255, 255, 255);
    assert_eq!(pixels.get(4, 4), Some(blended(white, red, 0.5)));
    assert_eq!(pixels.get(0, 0), Some(Pixel::rgba(0, 255, 0, 255)));
}

#[test]
fn clips_inside_a_layer_limit_the_composite() {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.with_layer(rect(0.0, 0.0, 8.0, 8.0), 0.0, 0.5, |paint| {
        paint.with_clip(rect(0.0, 0.0, 4.0, 8.0), |paint| {
            paint.fill_rect(rect(0.0, 0.0, 8.0, 8.0), Color::rgba8(255, 0, 0, 255));
        });
    });
    let pixels = render(&list, 8, 8);

    assert_eq!(pixels.get(2, 4), Some(Pixel::rgba(255, 0, 0, 128)));
    assert_eq!(pixels.get(6, 4), Some(Pixel::TRANSPARENT));
}

#[test]
fn layer_under_translation_and_scale_lands_on_the_right_pixels() {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.translate(Point::new(4.0, 3.0));
    paint.with_layer(rect(0.0, 0.0, 4.0, 4.0), 0.0, 0.5, |paint| {
        paint.fill_rect(rect(0.0, 0.0, 4.0, 4.0), Color::rgba8(255, 0, 0, 255));
    });
    let mut pixels = PixelBuffer::new(20, 16).expect("test buffer");
    SoftwareRenderer
        .render_with_scale_factor(&list, &mut pixels, 2.0)
        .expect("valid display list");

    // Logical (4,3)..(8,7) at scale 2 is physical (8,6)..(16,14).
    assert_eq!(pixels.get(10, 8), Some(Pixel::rgba(255, 0, 0, 128)));
    assert_eq!(pixels.get(17, 8), Some(Pixel::TRANSPARENT));
    assert_eq!(pixels.get(10, 15), Some(Pixel::TRANSPARENT));
}

#[test]
fn layer_under_an_outer_scale_transform_keeps_its_pixel_grid() {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.translate(Point::new(2.0, 1.0));
    paint.transform(Affine::scale(2.0, 2.0));
    paint.with_layer(rect(0.0, 0.0, 4.0, 4.0), 0.0, 0.5, |paint| {
        paint.fill_rect(rect(0.0, 0.0, 4.0, 4.0), Color::rgba8(255, 0, 0, 255));
    });
    let pixels = render(&list, 16, 12);

    // The layer spans logical (2,1)..(10,9) under the 2x transform. The
    // origin translation must apply after the outer transform, or the fill
    // lands shifted by the scaled origin inside the composite's mask.
    // Interior pixels only: the bottom-right texels carry the shape painter's
    // block-antialiasing slack, like every other painted shape.
    assert_eq!(pixels.get(5, 4), Some(Pixel::rgba(255, 0, 0, 128)));
    assert_eq!(pixels.get(6, 6), Some(Pixel::rgba(255, 0, 0, 128)));
    assert_eq!(pixels.get(1, 4), Some(Pixel::TRANSPARENT));
    assert_eq!(pixels.get(10, 4), Some(Pixel::TRANSPARENT));
    assert_eq!(pixels.get(5, 9), Some(Pixel::TRANSPARENT));
}

#[test]
fn nested_transforms_apply_inner_before_outer() {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.with_transform(Affine::translate(100.0, 100.0), |paint| {
        paint.with_transform(Affine::rotate(std::f32::consts::FRAC_PI_2), |paint| {
            paint.fill_rect(rect(0.0, 0.0, 10.0, 4.0), Color::rgba8(255, 0, 0, 255));
        });
    });
    let pixels = render(&list, 120, 120);

    // Rotating [0..10] x [0..4] by +pi/2 maps it to [-4..0] x [0..10], then
    // translating by (100, 100) lands on [96..100] x [100..110].
    assert_eq!(pixels.get(98, 105), Some(Pixel::rgba(255, 0, 0, 255)));
    assert_eq!(pixels.get(90, 105), Some(Pixel::TRANSPARENT));
    assert_eq!(pixels.get(105, 105), Some(Pixel::TRANSPARENT));
}

#[test]
fn damaged_layer_render_matches_a_full_render() {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 8.0, 8.0), Color::rgba8(255, 255, 255, 255));
    paint.with_layer(rect(1.0, 1.0, 6.0, 6.0), 2.0, 0.5, |paint| {
        paint.fill_rect(rect(0.0, 0.0, 5.0, 8.0), Color::rgba8(255, 0, 0, 255));
        paint.fill_rect(rect(3.0, 0.0, 5.0, 8.0), Color::rgba8(0, 0, 255, 255));
    });
    let mut pixels = PixelBuffer::new(8, 8).expect("test buffer");
    SoftwareRenderer
        .render(&list, &mut pixels)
        .expect("valid display list");
    SoftwareRenderer
        .render_with_damage(
            &list,
            &mut pixels,
            1.0,
            FrameDamage::Region(rect(2.0, 2.0, 4.0, 4.0)),
        )
        .expect("valid display list");

    assert_eq!(pixels, render(&list, 8, 8));
}

#[test]
fn zero_opacity_layer_paints_nothing_and_keeps_balance() {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.push_layer(rect(0.0, 0.0, 8.0, 8.0), 0.0, 0.0);
    paint.fill_rect(rect(0.0, 0.0, 8.0, 8.0), Color::rgba8(255, 0, 0, 255));
    paint.pop_layer();
    let pixels = render(&list, 8, 8);

    assert_eq!(pixels.get(4, 4), Some(Pixel::TRANSPARENT));
}

#[test]
fn unbalanced_layer_commands_are_errors() {
    let mut pop_only = DisplayList::new();
    PaintContext::new(&mut pop_only).pop_layer();
    let mut pixels = PixelBuffer::new(1, 1).expect("small test buffer");
    assert_eq!(
        SoftwareRenderer.render(&pop_only, &mut pixels),
        Err(RenderError::UnmatchedLayerPop)
    );

    let mut push_only = DisplayList::new();
    PaintContext::new(&mut push_only).push_layer(rect(0.0, 0.0, 1.0, 1.0), 0.0, 0.5);
    assert_eq!(
        SoftwareRenderer.render(&push_only, &mut pixels),
        Err(RenderError::UnmatchedLayerPush)
    );
}

#[test]
fn layer_pool_reuses_buffers_across_frames() {
    let mut list = DisplayList::new();
    PaintContext::new(&mut list).with_layer(rect(0.0, 0.0, 8.0, 8.0), 0.0, 0.5, |paint| {
        paint.fill_rect(rect(0.0, 0.0, 8.0, 8.0), Color::rgba8(255, 0, 0, 255));
    });
    let before = SoftwareRenderer::layer_cache_stats();
    render(&list, 8, 8);
    let first = SoftwareRenderer::layer_cache_stats();
    render(&list, 8, 8);
    let second = SoftwareRenderer::layer_cache_stats();

    assert_eq!(first.misses, before.misses + 1);
    assert_eq!(second.misses, first.misses);
    assert_eq!(second.hits, first.hits + 1);
    assert_eq!(second.slots, 1);
    assert!(second.bytes > 0);
    assert!(second.bytes <= second.budget);
}

/// A black/white split at `edge`, the backdrop blur's test pattern.
fn split_scene(edge: f32, width: f32, height: f32, blur: Option<Rect>) -> DisplayList {
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, edge, height), Color::rgba8(0, 0, 0, 255));
    paint.fill_rect(
        rect(edge, 0.0, width - edge, height),
        Color::rgba8(255, 255, 255, 255),
    );
    if let Some(bounds) = blur {
        paint.backdrop_blur(bounds, 0.0, 4.0);
    }
    list
}

#[test]
fn backdrop_blur_spreads_a_hard_edge_inside_its_bounds() {
    let list = split_scene(8.0, 16.0, 16.0, Some(rect(4.0, 0.0, 8.0, 16.0)));
    let pixels = render(&list, 16, 16);
    let plain = render(&split_scene(8.0, 16.0, 16.0, None), 16, 16);

    // Outside the bounds the content is untouched, antialiased edges included.
    assert_eq!(pixels.get(0, 8), plain.get(0, 8));
    assert_eq!(pixels.get(15, 8), plain.get(15, 8));
    // Across the edge the blur mixes black and white into grey, darker on
    // the black side, and stays grey (equal channels).
    let left = pixels.get(7, 8).expect("blurred pixel");
    let right = pixels.get(8, 8).expect("blurred pixel");
    assert!(left.red > 10 && left.red < 245, "left of edge: {left:?}");
    assert!(
        right.red > 10 && right.red < 245,
        "right of edge: {right:?}"
    );
    assert!(left.red < right.red);
    assert_eq!(left.red, left.green);
    assert_eq!(left.red, left.blue);
}

#[test]
fn backdrop_blur_of_a_uniform_color_is_the_identity() {
    let color = Color::rgba8(40, 120, 200, 255);
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 16.0, 16.0), color);
    // The capture stays inside the fill's opaque interior, clear of the
    // frame's antialiased outer ring.
    paint.backdrop_blur(rect(2.0, 2.0, 12.0, 12.0), 0.0, 8.0);
    let mut plain = DisplayList::new();
    PaintContext::new(&mut plain).fill_rect(rect(0.0, 0.0, 16.0, 16.0), color);

    // The Kawase weights sum to one and clamp-to-edge keeps a uniform field
    // uniform, so every pass round-trips the same bytes.
    assert_eq!(render(&list, 16, 16), render(&plain, 16, 16));
}

#[test]
fn backdrop_blur_respects_rounded_corners() {
    let bounds = rect(0.0, 0.0, 16.0, 16.0);
    let mut list = split_scene(8.0, 16.0, 16.0, None);
    PaintContext::new(&mut list).backdrop_blur(bounds, 6.0, 4.0);
    let pixels = render(&list, 16, 16);

    // The corner lies outside the rounded mask, so the blur is suppressed
    // there — only the mask's antialiased feather and the blur's far tail
    // touch it — while the centre is fully blurred.
    for (x, y) in [(0, 0), (1, 1)] {
        let got = pixels.get(x, y).expect("corner pixel");
        assert!(got.red <= 16, "corner ({x}, {y}) stays near black: {got:?}");
    }
    let centre = pixels.get(8, 8).expect("blurred pixel");
    assert!(centre.red > 100 && centre.red < 245);
}

#[test]
fn backdrop_blur_fades_with_the_current_opacity() {
    let bounds = rect(0.0, 0.0, 16.0, 16.0);
    let full = split_scene(8.0, 16.0, 16.0, Some(bounds));
    let mut faded = split_scene(8.0, 16.0, 16.0, None);
    PaintContext::new(&mut faded).with_opacity(0.5, |paint| {
        paint.backdrop_blur(bounds, 0.0, 4.0);
    });
    let plain = render(&split_scene(8.0, 16.0, 16.0, None), 16, 16);
    let blurred = render(&full, 16, 16);
    let faded = render(&faded, 16, 16);

    // A half-opacity backdrop cross-fades the blurred pixels with the
    // content beneath, in linear light.
    let mix = |under: Pixel, over: Pixel| {
        let channel = |a: u8, b: u8| {
            encoded(to_linear(f32::from(a) / 255.0) * 0.5 + to_linear(f32::from(b) / 255.0) * 0.5)
        };
        Pixel::rgba(
            channel(under.red, over.red),
            channel(under.green, over.green),
            channel(under.blue, over.blue),
            255,
        )
    };
    for (x, y) in [(5, 8), (6, 8), (9, 8), (10, 8)] {
        let got = faded.get(x, y).expect("faded pixel");
        let want = mix(
            plain.get(x, y).expect("plain pixel"),
            blurred.get(x, y).expect("blurred pixel"),
        );
        assert!(
            got.red.abs_diff(want.red) <= 1
                && got.green.abs_diff(want.green) <= 1
                && got.blue.abs_diff(want.blue) <= 1,
            "pixel ({x}, {y}): got {got:?}, want {want:?}"
        );
    }
}

#[test]
fn backdrop_blur_inside_a_layer_samples_the_layer_buffer() {
    let green = Color::rgba8(0, 180, 0, 255);
    let mut list = DisplayList::new();
    let mut paint = PaintContext::new(&mut list);
    paint.fill_rect(rect(0.0, 0.0, 8.0, 8.0), green);
    paint.with_layer(rect(0.0, 0.0, 8.0, 8.0), 0.0, 0.5, |paint| {
        paint.fill_rect(rect(0.0, 0.0, 4.0, 8.0), Color::rgba8(0, 0, 0, 255));
        paint.fill_rect(rect(4.0, 0.0, 4.0, 8.0), Color::rgba8(255, 255, 255, 255));
        paint.backdrop_blur(rect(0.0, 0.0, 8.0, 8.0), 0.0, 4.0);
    });
    let pixels = render(&list, 8, 8);

    // The blur mixes the layer's own black/white split, not the green frame
    // beneath; the finished group then fades over the green once.
    let mut isolated = DisplayList::new();
    let mut paint = PaintContext::new(&mut isolated);
    paint.fill_rect(rect(0.0, 0.0, 4.0, 8.0), Color::rgba8(0, 0, 0, 255));
    paint.fill_rect(rect(4.0, 0.0, 4.0, 8.0), Color::rgba8(255, 255, 255, 255));
    paint.backdrop_blur(rect(0.0, 0.0, 8.0, 8.0), 0.0, 4.0);
    let grey = render(&isolated, 8, 8).get(4, 4).expect("blurred pixel");
    // The layer's finished pixels fade over the opaque green once; the grey
    // sample carries its own alpha, so the mix is premultiplied.
    let fade = 0.5 * f32::from(grey.alpha) / 255.0;
    let channel = |under: u8, over: u8| {
        encoded(
            to_linear(f32::from(under) / 255.0) * (1.0 - fade)
                + to_linear(f32::from(over) / 255.0) * fade,
        )
    };
    let want = Pixel::rgba(
        channel(0, grey.red),
        channel(180, grey.green),
        channel(0, grey.blue),
        255,
    );
    let got = pixels.get(4, 4).expect("composited pixel");
    assert!(
        got.red.abs_diff(want.red) <= 1
            && got.green.abs_diff(want.green) <= 1
            && got.blue.abs_diff(want.blue) <= 1,
        "got {got:?}, want {want:?}"
    );
    assert_eq!(got.alpha, 255);
}

#[test]
fn damaged_backdrop_render_matches_a_full_render() {
    let bounds = rect(0.0, 0.0, 16.0, 16.0);
    let mut first = split_scene(8.0, 16.0, 16.0, Some(bounds));
    PaintContext::new(&mut first).fill_rect(bounds, Color::rgba8(0, 0, 0, 100));
    let mut second = DisplayList::new();
    let mut paint = PaintContext::new(&mut second);
    paint.fill_rect(rect(0.0, 0.0, 8.0, 16.0), Color::rgba8(0, 200, 40, 255));
    paint.fill_rect(rect(8.0, 0.0, 8.0, 16.0), Color::rgba8(240, 200, 0, 255));
    paint.backdrop_blur(bounds, 0.0, 4.0);
    paint.fill_rect(bounds, Color::rgba8(0, 0, 0, 100));

    let mut pixels = PixelBuffer::new(16, 16).expect("test buffer");
    SoftwareRenderer
        .render(&first, &mut pixels)
        .expect("valid display list");
    // The damage region covers only a corner of the backdrop bounds; the
    // repaint must grow to cover them all, or the blur samples the previous
    // frame's finished output and accumulates feedback.
    SoftwareRenderer
        .render_with_damage(
            &second,
            &mut pixels,
            1.0,
            FrameDamage::Region(rect(0.0, 0.0, 2.0, 2.0)),
        )
        .expect("valid display list");
    assert_eq!(pixels, render(&second, 16, 16));
}

#[test]
fn backdrop_blur_under_translation_lands_on_the_right_pixels() {
    let mut shifted = split_scene(8.0, 16.0, 16.0, None);
    PaintContext::new(&mut shifted).with_transform(Affine::translate(4.0, 0.0), |paint| {
        paint.backdrop_blur(rect(0.0, 0.0, 8.0, 16.0), 0.0, 4.0);
    });
    let direct = split_scene(8.0, 16.0, 16.0, Some(rect(4.0, 0.0, 8.0, 16.0)));
    assert_eq!(render(&shifted, 16, 16), render(&direct, 16, 16));
}

#[test]
fn backdrop_blur_at_scale_factor_two_spreads_the_physical_edge() {
    let list = split_scene(8.0, 16.0, 16.0, Some(rect(0.0, 0.0, 16.0, 16.0)));
    let mut pixels = PixelBuffer::new(32, 32).expect("test buffer");
    SoftwareRenderer
        .render_with_scale_factor(&list, &mut pixels, 2.0)
        .expect("valid display list");

    // Far from the split the colour mostly holds — only the blur's far tail
    // reaches the frame edge — while the physical edge itself is mixed.
    let left_edge = pixels.get(0, 16).expect("pixel");
    let right_edge = pixels.get(31, 16).expect("pixel");
    assert!(left_edge.red <= 16, "black side holds: {left_edge:?}");
    assert!(right_edge.red >= 239, "white side holds: {right_edge:?}");
    let left = pixels.get(15, 16).expect("blurred pixel");
    let right = pixels.get(16, 16).expect("blurred pixel");
    assert!(left.red > 10 && left.red < 245);
    assert!(right.red > 10 && right.red < 245);
    assert!(left.red < right.red);
}

#[test]
fn backdrop_blur_reports_non_finite_geometry() {
    let mut list = DisplayList::new();
    // A NaN radius is not `<= 0.0`, so the recorder keeps it for the backend
    // to report.
    PaintContext::new(&mut list).backdrop_blur(rect(0.0, 0.0, 8.0, 8.0), 0.0, f32::NAN);
    let mut pixels = PixelBuffer::new(8, 8).expect("test buffer");
    assert_eq!(
        SoftwareRenderer.render(&list, &mut pixels),
        Err(RenderError::NonFiniteGeometry)
    );

    // A singular transform collapses the capture to nothing: a quiet no-op,
    // like a zero-sized layer.
    let mut singular = DisplayList::new();
    let mut paint = PaintContext::new(&mut singular);
    paint.fill_rect(rect(0.0, 0.0, 8.0, 8.0), Color::rgba8(20, 40, 60, 255));
    paint.with_transform(Affine::scale(0.0, 1.0), |paint| {
        paint.backdrop_blur(rect(0.0, 0.0, 8.0, 8.0), 0.0, 4.0);
    });
    SoftwareRenderer
        .render(&singular, &mut pixels)
        .expect("a collapsed capture is a no-op");
}

#[test]
fn backdrop_glass_falls_back_to_kawase_blur_plus_rim_sheen() {
    let bounds = rect(0.0, 0.0, 24.0, 24.0);
    let mut plain = DisplayList::new();
    {
        let mut paint = PaintContext::new(&mut plain);
        paint.fill_rect(bounds, Color::rgba8(40, 60, 80, 255));
        paint.backdrop_blur(bounds, 4.0, 4.0);
    }
    let mut glass = DisplayList::new();
    {
        let mut paint = PaintContext::new(&mut glass);
        paint.fill_rect(bounds, Color::rgba8(40, 60, 80, 255));
        paint.backdrop_glass(bounds, 4.0, 4.0, 6.0, 1.25);
    }
    let plain_out = render(&plain, 24, 24);
    let glass_out = render(&glass, 24, 24);

    // The top rim receives a subtle Fresnel highlight while the center stays
    // untouched.
    let plain_top = plain_out.get(12, 1).expect("top pixel");
    let glass_top = glass_out.get(12, 1).expect("top pixel");
    assert!(glass_top.red > plain_top.red);
    assert_eq!(plain_out.get(12, 12), glass_out.get(12, 12));

    let mut bad = DisplayList::new();
    PaintContext::new(&mut bad).backdrop_glass(bounds, 0.0, 4.0, f32::NAN, 0.0);
    let mut pixels = PixelBuffer::new(24, 24).expect("test buffer");
    assert_eq!(
        SoftwareRenderer.render(&bad, &mut pixels),
        Err(RenderError::NonFiniteGeometry)
    );
}

#[test]
fn backdrop_pool_reuses_buffers_across_frames() {
    let list = split_scene(8.0, 16.0, 16.0, Some(rect(0.0, 0.0, 16.0, 16.0)));
    let before = SoftwareRenderer::layer_cache_stats();
    render(&list, 16, 16);
    let first = SoftwareRenderer::layer_cache_stats();
    render(&list, 16, 16);
    let second = SoftwareRenderer::layer_cache_stats();

    // Radius four runs two passes: the capture plus two halved buffers, the
    // up chain overwriting the down chain's own buffers.
    assert_eq!(first.misses, before.misses + 3);
    assert_eq!(second.misses, first.misses);
    assert_eq!(second.hits, first.hits + 3);
    assert_eq!(second.slots, 3);
    assert!(second.bytes > 0);
    assert!(second.bytes <= second.budget);
}

#[test]
fn backdrop_filter_applies_saturation_and_brightness_with_and_without_blur() {
    let bounds = rect(0.0, 0.0, 16.0, 16.0);
    let red = Color::rgba8(200, 40, 40, 255);

    // `saturate(0)` without blur desaturates to neutral gray in linear light.
    let mut gray = DisplayList::new();
    {
        let mut paint = PaintContext::new(&mut gray);
        paint.fill_rect(bounds, red);
        paint.backdrop_filter(
            bounds,
            0.0,
            drawen_render::BackdropFilter::NONE.with_saturation(0.0),
        );
    }
    let gray_out = render(&gray, 16, 16);
    let p = gray_out.get(8, 8).expect("center pixel");
    assert_eq!(p.red, p.green);
    assert_eq!(p.green, p.blue);
    assert!(p.red > 40 && p.red < 200);

    // `blur(4px) brightness(1.5)` brightens the blurred backdrop.
    let mut bright = DisplayList::new();
    {
        let mut paint = PaintContext::new(&mut bright);
        paint.fill_rect(bounds, Color::rgba8(80, 80, 80, 255));
        paint.backdrop_filter(
            bounds,
            0.0,
            drawen_render::BackdropFilter::NONE
                .with_blur(4.0)
                .with_brightness(1.5),
        );
    }
    let bright_out = render(&bright, 16, 16);
    assert!(bright_out.get(8, 8).expect("center pixel").red > 90);
}

#[test]
fn inset_shadow_paints_top_rim_inside_shape_and_leaves_center_clean() {
    let bounds = rect(4.0, 4.0, 24.0, 24.0);
    let mut list = DisplayList::new();
    {
        let mut paint = PaintContext::new(&mut list);
        paint.fill_rect(rect(0.0, 0.0, 32.0, 32.0), Color::rgba8(20, 20, 20, 255));
        paint.draw_inset_shadow(
            bounds,
            6.0,
            Point::new(0.0, 2.0),
            0.0,
            0.0,
            Color::rgba8(255, 255, 255, 255),
        );
    }
    let out = render(&list, 32, 32);
    // Top edge inside `bounds` (y = 4..6) receives the crisp white rim.
    assert!(out.get(16, 4).expect("top rim").red > 200);
    // Center and bottom inside `bounds` stay dark, and outside `bounds` stays dark.
    assert_eq!(out.get(16, 16).expect("center").red, 20);
    assert_eq!(out.get(16, 27).expect("bottom").red, 20);
    assert_eq!(out.get(16, 2).expect("above bounds").red, 20);
}
