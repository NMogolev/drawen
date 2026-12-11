use core::fmt;
use std::sync::Arc;

use drawen_core::{Affine, Color, Diagnostic, DiagnosticReporter, Point, Rect, Size};
use drawen_render::{
    DisplayCommand, DisplayList, FrameDamage, Gradient, RasterImage, SubpixelGlyphBitmap,
    TextLayout, quantize_subpixel,
};

use crate::{Pixel, PixelBuffer};

/// Deterministic reference renderer for Drawen display lists.
#[derive(Debug, Default)]
pub struct SoftwareRenderer;

impl SoftwareRenderer {
    /// Renders `display_list` into `target` at one physical pixel per logical pixel.
    ///
    /// For a high-DPI target, use [`Self::render_with_scale_factor`].
    ///
    /// # Errors
    ///
    /// Returns [`RenderError`] for invalid geometry or unbalanced state commands.
    pub fn render(
        &self,
        display_list: &DisplayList,
        target: &mut PixelBuffer,
    ) -> Result<(), RenderError> {
        self.render_with_scale_factor(display_list, target, 1.0)
    }

    /// Renders logical-pixel display commands into a physical-pixel `target`.
    ///
    /// All display-list geometry, including text sizes and transforms, remains
    /// in device-independent logical pixels. `scale_factor` is applied exactly
    /// once while sampling the physical target.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError::InvalidScaleFactor`] for a non-finite or
    /// non-positive scale factor, and other errors for invalid commands.
    pub fn render_with_scale_factor(
        &self,
        display_list: &DisplayList,
        target: &mut PixelBuffer,
        scale_factor: f32,
    ) -> Result<(), RenderError> {
        Self::render_commands(display_list, target, scale_factor, None)
    }

    /// Renders `display_list`, touching only the pixels reported by `damage`.
    ///
    /// The target must already hold the previous frame. [`FrameDamage::Region`]
    /// resets the region to transparency and repaints it;
    /// [`FrameDamage::Unchanged`] leaves the target untouched;
    /// [`FrameDamage::Full`] repaints everything without clearing, matching
    /// [`Self::render_with_scale_factor`].
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::render_with_scale_factor`].
    pub fn render_with_damage(
        &self,
        display_list: &DisplayList,
        target: &mut PixelBuffer,
        scale_factor: f32,
        damage: FrameDamage,
    ) -> Result<(), RenderError> {
        if !scale_factor.is_finite() || scale_factor <= 0.0 {
            return Err(RenderError::InvalidScaleFactor);
        }
        let region = match damage {
            FrameDamage::Full => {
                return Self::render_commands(display_list, target, scale_factor, None);
            }
            FrameDamage::Unchanged => return Ok(()),
            FrameDamage::Region(rect) => rect,
        };
        if region.is_empty() {
            return Ok(());
        }
        let (start_x, start_y, end_x, end_y) =
            physical_bounds(region, Affine::IDENTITY, target, scale_factor);
        if start_x == end_x || start_y == end_y {
            return Ok(());
        }
        for y in start_y..end_y {
            if let Some(row) = target.row_mut(y) {
                for pixel in &mut row[start_x as usize..end_x as usize] {
                    *pixel = Pixel::TRANSPARENT;
                }
            }
        }
        // Align the repaint clip to the cleared pixels: a fractional region
        // edge must not leave pixels that were cleared but fall outside the
        // logical clip and would stay transparent.
        let origin = Point::new(
            as_logical_coordinate(start_x) / scale_factor,
            as_logical_coordinate(start_y) / scale_factor,
        );
        let size = Size::new(
            as_logical_coordinate(end_x - start_x) / scale_factor,
            as_logical_coordinate(end_y - start_y) / scale_factor,
        )
        .map_err(|_| RenderError::NonFiniteGeometry)?;
        Self::render_commands(
            display_list,
            target,
            scale_factor,
            Some(Rect::new(origin, size)),
        )
    }

    #[allow(clippy::too_many_lines)]
    fn render_commands(
        display_list: &DisplayList,
        target: &mut PixelBuffer,
        scale_factor: f32,
        damage: Option<Rect>,
    ) -> Result<(), RenderError> {
        if !scale_factor.is_finite() || scale_factor <= 0.0 {
            return Err(RenderError::InvalidScaleFactor);
        }
        let mut state = RenderState::default();
        let mut saved_states = Vec::new();
        let mut opacities = Vec::new();
        if let Some(damage) = damage {
            // Renderer-owned base clip: no repainted pixel may fall outside
            // the damage region, or translucent content would composite over
            // the retained pixels a second time.
            state.clips.push(Clip {
                rect: damage,
                inverse: Affine::IDENTITY,
            });
        }

        for command in display_list.commands() {
            // Commands whose conservative bounds miss the damage region cannot
            // change any repainted pixel. State commands always run.
            if let Some(damage) = damage
                && let Some(bounds) = command.conservative_bounds(state.transform)
                && bounds.intersection(damage).is_empty()
            {
                continue;
            }
            match command {
                DisplayCommand::Save => saved_states.push(state.clone()),
                DisplayCommand::Restore => {
                    state = saved_states.pop().ok_or(RenderError::UnmatchedRestore)?;
                }
                DisplayCommand::PopClip => {
                    // The damage clip is renderer-owned; an unbalanced display
                    // list must still fail instead of popping it.
                    if state.clips.len() <= usize::from(damage.is_some()) {
                        return Err(RenderError::UnmatchedClipPop);
                    }
                    state.clips.pop();
                }
                DisplayCommand::PushOpacity { opacity } => {
                    if !opacity.is_finite() {
                        return Err(RenderError::NonFiniteGeometry);
                    }
                    opacities.push(state.opacity);
                    state.opacity *= opacity.clamp(0.0, 1.0);
                }
                DisplayCommand::PopOpacity => {
                    state.opacity = opacities.pop().ok_or(RenderError::UnmatchedOpacityPop)?;
                }
                DisplayCommand::Transform { transform } => {
                    if !transform.is_finite() {
                        return Err(RenderError::NonFiniteGeometry);
                    }
                    state.transform = state.transform.then(*transform);
                }
                DisplayCommand::PushClip { rect } => {
                    validate_rect(*rect)?;
                    state.clips.push(Clip {
                        rect: *rect,
                        inverse: state
                            .transform
                            .inverse()
                            .ok_or(RenderError::SingularTransform)?,
                    });
                }
                DisplayCommand::FillRect { rect, color } => {
                    Self::fill_shape(
                        target,
                        &state,
                        scale_factor,
                        *color,
                        Shape::fill(*rect, 0.0),
                    )?;
                }
                DisplayCommand::FillRoundedRect {
                    rect,
                    radius,
                    color,
                } => {
                    Self::fill_shape(
                        target,
                        &state,
                        scale_factor,
                        *color,
                        Shape::fill(*rect, *radius),
                    )?;
                }
                DisplayCommand::FillGradient {
                    rect,
                    radius,
                    gradient,
                } => {
                    Self::fill_gradient(target, &state, scale_factor, *rect, *radius, gradient)?;
                }
                DisplayCommand::Shadow {
                    rect,
                    radius,
                    blur,
                    color,
                } => {
                    Self::fill_shape(
                        target,
                        &state,
                        scale_factor,
                        *color,
                        Shape::shadow(*rect, *radius, *blur),
                    )?;
                }
                DisplayCommand::StrokeRect { rect, width, color } => {
                    Self::fill_shape(
                        target,
                        &state,
                        scale_factor,
                        *color,
                        Shape::stroke(*rect, 0.0, *width),
                    )?;
                }
                DisplayCommand::StrokeRoundedRect {
                    rect,
                    radius,
                    width,
                    color,
                } => {
                    Self::fill_shape(
                        target,
                        &state,
                        scale_factor,
                        *color,
                        Shape::stroke(*rect, *radius, *width),
                    )?;
                }
                DisplayCommand::DrawText { layout, origin } => {
                    Self::draw_text(target, layout, *origin, &state, scale_factor)?;
                }
                DisplayCommand::DrawImage { image, destination } => {
                    Self::draw_image(target, image, *destination, &state, scale_factor)?;
                }
                DisplayCommand::DrawTexture { .. } => {
                    return Err(RenderError::UnsupportedExternalTexture);
                }
                #[cfg(feature = "cubex")]
                DisplayCommand::DrawScene {
                    scene,
                    camera,
                    destination,
                } => {
                    Self::draw_scene(target, scene, *camera, *destination, &state, scale_factor)?;
                }
                // drawen-render may carry the scene variant while this build
                // opted out of cubex; the wildcard keeps the executor
                // exhaustive in every feature combination.
                #[cfg(not(feature = "cubex"))]
                #[allow(unreachable_patterns, clippy::match_wildcard_for_single_variants)]
                _ => return Err(RenderError::UnsupportedScene),
            }
        }

        if saved_states.is_empty() {
            Ok(())
        } else {
            Err(RenderError::UnmatchedSave)
        }
    }

    /// Renders a display list and reports a diagnostic if rendering fails.
    ///
    /// # Errors
    ///
    /// Returns the same [`RenderError`] as [`Self::render`] after reporting an
    /// error diagnostic.
    pub fn render_with_diagnostics(
        &self,
        display_list: &DisplayList,
        target: &mut PixelBuffer,
        reporter: &mut dyn DiagnosticReporter,
    ) -> Result<(), RenderError> {
        let result = self.render(display_list, target);
        if let Err(error) = result {
            reporter.report(&Diagnostic::error("drawen-software", error.to_string()));
        }
        result
    }

    fn fill_shape(
        target: &mut PixelBuffer,
        state: &RenderState,
        scale_factor: f32,
        color: Color,
        shape: Shape,
    ) -> Result<(), RenderError> {
        validate_rect(shape.rect)?;
        validate_radius(shape.radius)?;
        validate_stroke_width(shape.stroke_width)?;
        validate_blur(shape.blur)?;
        let inverse = state
            .transform
            .inverse()
            .ok_or(RenderError::SingularTransform)?;
        let bounds = if shape.blur > 0.0 {
            expand(shape.rect, shape.blur)
        } else {
            shape
                .stroke_width
                .map_or(shape.rect, |width| expand(shape.rect, width * 0.5))
        };
        let (start_x, start_y, end_x, end_y) =
            physical_bounds(bounds, state.transform, target, scale_factor);
        if start_x >= end_x || start_y >= end_y {
            return Ok(());
        }

        // Hard-edged fills are convex, so their intersection with a scanline is
        // one contiguous span. Find that span with a binary search instead of
        // running the full shape test on every pixel.
        if shape.blur == 0.0 && shape.stroke_width.is_none() {
            fill_convex_shape(
                target,
                state,
                scale_factor,
                shape,
                inverse,
                (start_x, start_y, end_x, end_y),
                |target, y, first, last| fill_row(target, y, first, last, color, state.opacity),
            );
            return Ok(());
        }

        // A hard-edged stroke is a convex ring (outer minus inner rounded rect),
        // so each scanline meets it in at most two spans. Resolve those spans
        // instead of testing every pixel of the bounding box, hollow core
        // included, with a freshly rebuilt stroke geometry.
        if shape.blur == 0.0 && shape.stroke_width.is_some() {
            stroke_convex_shape(
                target,
                state,
                scale_factor,
                color,
                shape,
                inverse,
                (start_x, start_y, end_x, end_y),
            );
            return Ok(());
        }

        // General paths step through logical and local coordinates incrementally;
        // the affine transform is linear, so each pixel only needs two adds.
        let inv_scale = scale_factor.recip();
        let step_local_x = inverse.xx * inv_scale;
        let step_local_y = inverse.xy * inv_scale;
        let has_clips = !state.clips.is_empty();
        let solid_source = (shape.blur == 0.0).then(|| SourceOver::new(color, state.opacity));

        let mut point_y = logical_pixel_center(0, start_y, scale_factor).y;
        for y in start_y..end_y {
            let mut point_x = logical_pixel_center(start_x, 0, scale_factor).x;
            let mut local = inverse.transform_point(Point::new(point_x, point_y));
            for x in start_x..end_x {
                if !has_clips || is_visible(Point::new(point_x, point_y), state) {
                    if shape.blur > 0.0 {
                        let coverage = shadow_coverage(shape.rect, shape.radius, shape.blur, local);
                        if coverage > 0.0 {
                            blend_pixel(
                                target,
                                x,
                                y,
                                color.with_alpha(color.alpha * coverage),
                                state.opacity,
                            );
                        }
                    } else {
                        let inside = match shape.stroke_width {
                            None => contains_rounded_rect(shape.rect, shape.radius, local),
                            Some(width) => contains_stroke(shape.rect, shape.radius, width, local),
                        };
                        if inside {
                            if let Some(source) = solid_source {
                                blend_pixel_source(target, x, y, source);
                            } else {
                                blend_pixel(target, x, y, color, state.opacity);
                            }
                        }
                    }
                }
                point_x += inv_scale;
                local.x += step_local_x;
                local.y += step_local_y;
            }
            point_y += inv_scale;
        }
        Ok(())
    }

    /// Shades a gradient-filled rounded rect analytically, one pixel at a time.
    ///
    /// The convex span walker locates each row's inside interval exactly as for
    /// a solid fill; only the row shading differs. The gradient sampler hoists
    /// the geometry math out of the pixel loop, and the affine transform is
    /// stepped incrementally, so a full-resolution gradient costs no cache and
    /// no allocation.
    fn fill_gradient(
        target: &mut PixelBuffer,
        state: &RenderState,
        scale_factor: f32,
        rect: Rect,
        radius: f32,
        gradient: &Gradient,
    ) -> Result<(), RenderError> {
        validate_rect(rect)?;
        validate_radius(radius)?;
        let inverse = state
            .transform
            .inverse()
            .ok_or(RenderError::SingularTransform)?;
        let (start_x, start_y, end_x, end_y) =
            physical_bounds(rect, state.transform, target, scale_factor);
        if start_x >= end_x || start_y >= end_y {
            return Ok(());
        }
        let sampler = gradient.sampler(rect);
        let inv_scale = scale_factor.recip();
        let step_local_x = inverse.xx * inv_scale;
        let step_local_y = inverse.xy * inv_scale;
        let shape = Shape::fill(rect, radius);
        fill_convex_shape(
            target,
            state,
            scale_factor,
            shape,
            inverse,
            (start_x, start_y, end_x, end_y),
            |target, y, first, last| {
                let mut local =
                    inverse.transform_point(logical_pixel_center(first, y, scale_factor));
                for x in first..last {
                    blend_pixel(target, x, y, sampler.sample(local), state.opacity);
                    local.x += step_local_x;
                    local.y += step_local_y;
                }
            },
        );
        Ok(())
    }

    fn draw_text(
        target: &mut PixelBuffer,
        layout: &TextLayout,
        origin: Point,
        state: &RenderState,
        scale_factor: f32,
    ) -> Result<(), RenderError> {
        if !origin.x.is_finite() || !origin.y.is_finite() {
            return Err(RenderError::NonFiniteGeometry);
        }
        let inverse = state
            .transform
            .inverse()
            .ok_or(RenderError::SingularTransform)?;
        let inv_scale = scale_factor.recip();
        let step_local_x = inverse.xx * inv_scale;
        let step_local_y = inverse.xy * inv_scale;
        let has_clips = !state.clips.is_empty();
        let text_color = layout.color();
        let source_red = component(text_color.red);
        let source_green = component(text_color.green);
        let source_blue = component(text_color.blue);
        let source_alpha = component(text_color.alpha);
        let base_source = GlyphSource::new(
            source_red,
            source_green,
            source_blue,
            source_alpha * state.opacity,
        );
        let run_colors = layout.run_colors();
        // Match the GPU compose: fold the fractional destination origin into
        // the glyph placement and keep every bitmap on the integer physical
        // grid, so untransformed text agrees with the GPU pixel-for-pixel.
        let dest_x = origin.x * scale_factor;
        let dest_y = origin.y * scale_factor;
        let frac_x = dest_x - dest_x.floor();
        let frac_y = dest_y - dest_y.floor();

        for (run_index, run) in layout.glyph_runs().iter().enumerate() {
            if !run.font_size().is_finite() || run.font_size() <= 0.0 {
                continue;
            }
            let raster_size = run.font_size() * scale_factor;
            if !raster_size.is_finite() || raster_size <= 0.0 {
                return Err(RenderError::NonFiniteGeometry);
            }
            // Rich text paints each run in its own color; plain text reuses the
            // single layout color for every run.
            let glyph_source = run_colors.map_or(base_source, |colors| {
                let color = colors[run_index];
                GlyphSource::new(
                    component(color.red),
                    component(color.green),
                    component(color.blue),
                    component(color.alpha) * state.opacity,
                )
            });
            for glyph in run.glyphs() {
                let pen = glyph.pen();
                let pen_x = pen.x * scale_factor + frac_x;
                let pen_y = pen.y * scale_factor + frac_y;
                if !pen_x.is_finite() || !pen_y.is_finite() {
                    return Err(RenderError::NonFiniteGeometry);
                }
                // Bake the quarter-pixel phase of the physical pen into the
                // raster; the bitmap then blits 1:1 with no resampling blur.
                let (base_x, phase_x) = quantize_subpixel(pen_x);
                let (base_y, phase_y) = quantize_subpixel(pen_y);
                let bitmap = run.font().rasterize_cached_subpixel(
                    glyph.glyph_id(),
                    raster_size,
                    phase_x,
                    phase_y,
                );
                #[allow(clippy::cast_precision_loss)]
                let anchor_x = dest_x.floor() + base_x + bitmap.offset_x() as f32;
                #[allow(clippy::cast_precision_loss)]
                let anchor_y = dest_y.floor() + base_y + bitmap.offset_y() as f32;
                let glyph_rect = Rect::new(
                    Point::new(anchor_x / scale_factor, anchor_y / scale_factor),
                    Size::new(
                        as_logical_coordinate_usize(bitmap.width()) / scale_factor,
                        as_logical_coordinate_usize(bitmap.height()) / scale_factor,
                    )
                    .map_err(|_| RenderError::NonFiniteGeometry)?,
                );
                let (start_x, start_y, end_x, end_y) =
                    physical_bounds(glyph_rect, state.transform, target, scale_factor);
                let mut point_y = logical_pixel_center(0, start_y, scale_factor).y;
                for y in start_y..end_y {
                    let mut point_x = logical_pixel_center(start_x, 0, scale_factor).x;
                    let mut local = inverse.transform_point(Point::new(point_x, point_y));
                    for x in start_x..end_x {
                        if !has_clips || is_visible(Point::new(point_x, point_y), state) {
                            // Bitmap-space coordinates: one texel per physical
                            // pixel, so the sample area is exactly one texel
                            // (half = 0.5) regardless of the scale factor.
                            let coverage = sample_glyph_coverage(
                                &bitmap,
                                local.x * scale_factor - anchor_x,
                                local.y * scale_factor - anchor_y,
                                0.5,
                            );
                            if coverage > 0.0 {
                                glyph_source.apply(target, x, y, coverage);
                            }
                        }
                        point_x += inv_scale;
                        local.x += step_local_x;
                        local.y += step_local_y;
                    }
                    point_y += inv_scale;
                }
            }
        }
        Ok(())
    }

    fn draw_image(
        target: &mut PixelBuffer,
        image: &RasterImage,
        destination: Rect,
        state: &RenderState,
        scale_factor: f32,
    ) -> Result<(), RenderError> {
        validate_rect(destination)?;
        if image.width() == 0
            || image.height() == 0
            || destination.size.width() == 0.0
            || destination.size.height() == 0.0
        {
            return Ok(());
        }
        let inverse = state
            .transform
            .inverse()
            .ok_or(RenderError::SingularTransform)?;
        let inv_scale = scale_factor.recip();
        let step_local_x = inverse.xx * inv_scale;
        let step_local_y = inverse.xy * inv_scale;
        let has_clips = !state.clips.is_empty();
        let (start_x, start_y, end_x, end_y) =
            physical_bounds(destination, state.transform, target, scale_factor);
        let mut point_y = logical_pixel_center(0, start_y, scale_factor).y;
        for y in start_y..end_y {
            let mut point_x = logical_pixel_center(start_x, 0, scale_factor).x;
            let mut local = inverse.transform_point(Point::new(point_x, point_y));
            for x in start_x..end_x {
                if (!has_clips || is_visible(Point::new(point_x, point_y), state))
                    && destination.contains(local)
                {
                    let source_x = image_coordinate(
                        (local.x - destination.origin.x) / destination.size.width(),
                        image.width(),
                    );
                    let source_y = image_coordinate(
                        (local.y - destination.origin.y) / destination.size.height(),
                        image.height(),
                    );
                    let offset = source_y
                        .saturating_mul(usize::try_from(image.width()).unwrap_or(usize::MAX))
                        .saturating_add(source_x)
                        .saturating_mul(4);
                    if let Some(rgba) = image.pixels().get(offset..offset.saturating_add(4)) {
                        blend_pixel_rgba8(
                            target,
                            x,
                            y,
                            [rgba[0], rgba[1], rgba[2], rgba[3]],
                            state.opacity,
                        );
                    }
                }
                point_x += inv_scale;
                local.x += step_local_x;
                local.y += step_local_y;
            }
            point_y += inv_scale;
        }
        Ok(())
    }

    /// Renders a `CubeX` scene with the deterministic CPU rasterizer, then
    /// composites the resulting pixels through the normal image path.
    ///
    /// The scene is rasterized at the destination's physical pixel size so the
    /// fallback matches the GPU backend's resolution.
    #[cfg(feature = "cubex")]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn draw_scene(
        target: &mut PixelBuffer,
        scene: &cubex::Scene,
        camera: cubex::Camera,
        destination: Rect,
        state: &RenderState,
        scale_factor: f32,
    ) -> Result<(), RenderError> {
        validate_rect(destination)?;
        if destination.size.width() <= 0.0 || destination.size.height() <= 0.0 {
            return Ok(());
        }
        let width = (destination.size.width() * scale_factor).ceil();
        let height = (destination.size.height() * scale_factor).ceil();
        if !width.is_finite() || !height.is_finite() || width < 1.0 || height < 1.0 {
            return Err(RenderError::NonFiniteGeometry);
        }
        let width = u32::try_from(width as u64).map_err(|_| RenderError::SceneTooLarge)?;
        let height = u32::try_from(height as u64).map_err(|_| RenderError::SceneTooLarge)?;
        let mut renderer =
            cubex::Renderer::new(width, height).map_err(|_| RenderError::SceneTooLarge)?;
        renderer.render(scene, &camera);
        let image = RasterImage::new(width, height, renderer.frame().pixels().to_vec())
            .map_err(|_| RenderError::SceneTooLarge)?;
        Self::draw_image(target, &image, destination, state, scale_factor)
    }
}

#[derive(Clone)]
struct RenderState {
    transform: Affine,
    clips: ClipStack,
    opacity: f32,
}

impl Default for RenderState {
    fn default() -> Self {
        Self {
            transform: Affine::default(),
            clips: ClipStack::default(),
            opacity: 1.0,
        }
    }
}

#[derive(Clone, Copy)]
struct Clip {
    rect: Rect,
    inverse: Affine,
}

/// Persistent clip stack shared between saved states.
///
/// `Save` snapshots the whole render state, so a copying clip vector made
/// nested saves quadratic in clip depth. Here a snapshot only clones one
/// `Arc`: pushing allocates a single immutable node, and popping or
/// restoring moves pointers, even for unbalanced display lists.
#[derive(Clone, Default)]
struct ClipStack {
    top: Option<Arc<ClipNode>>,
}

struct ClipNode {
    clip: Clip,
    parent: Option<Arc<ClipNode>>,
    len: usize,
}

impl ClipStack {
    fn push(&mut self, clip: Clip) {
        let len = self.len() + 1;
        self.top = Some(Arc::new(ClipNode {
            clip,
            parent: self.top.take(),
            len,
        }));
    }

    fn pop(&mut self) -> Option<Clip> {
        let top = self.top.take()?;
        self.top.clone_from(&top.parent);
        Some(top.clip)
    }

    fn len(&self) -> usize {
        self.top.as_ref().map_or(0, |node| node.len)
    }

    fn is_empty(&self) -> bool {
        self.top.is_none()
    }

    /// Iterates clips from the innermost to the outermost.
    fn iter(&self) -> impl Iterator<Item = &Clip> {
        let mut next = self.top.as_deref();
        std::iter::from_fn(move || {
            let node = next?;
            next = node.parent.as_deref();
            Some(&node.clip)
        })
    }
}

#[derive(Clone, Copy)]
struct Shape {
    rect: Rect,
    radius: f32,
    stroke_width: Option<f32>,
    blur: f32,
}

impl Shape {
    const fn fill(rect: Rect, radius: f32) -> Self {
        Self {
            rect,
            radius,
            stroke_width: None,
            blur: 0.0,
        }
    }

    const fn stroke(rect: Rect, radius: f32, width: f32) -> Self {
        Self {
            rect,
            radius,
            stroke_width: Some(width),
            blur: 0.0,
        }
    }

    const fn shadow(rect: Rect, radius: f32, blur: f32) -> Self {
        Self {
            rect,
            radius,
            stroke_width: None,
            blur,
        }
    }
}

/// Why a [`SoftwareRenderer`] could not execute a display list.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RenderError {
    /// A coordinate, radius, width, or transform component was not finite.
    NonFiniteGeometry,
    /// A scale factor was not finite and positive.
    InvalidScaleFactor,
    /// A transformed operation required an inverse of a singular transform.
    SingularTransform,
    /// A restore was issued without a preceding save.
    UnmatchedRestore,
    /// A clip pop was issued without a preceding clip.
    UnmatchedClipPop,
    /// An opacity pop was issued without a preceding opacity push.
    UnmatchedOpacityPop,
    /// Rendering ended with a state that was never restored.
    UnmatchedSave,
    /// The display list referenced a GPU texture that the software renderer
    /// cannot sample.
    UnsupportedExternalTexture,
    /// A `CubeX` scene could not be allocated at the requested pixel size.
    #[cfg(feature = "cubex")]
    SceneTooLarge,
    /// The display list contained a 3D scene, but this build was compiled
    /// without the `cubex` feature.
    UnsupportedScene,
}

impl fmt::Display for RenderError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::NonFiniteGeometry => "renderer received non-finite or negative geometry",
            Self::InvalidScaleFactor => "render scale factor must be finite and positive",
            Self::SingularTransform => "renderer received a singular transform",
            Self::UnmatchedRestore => "display list restored an empty state stack",
            Self::UnmatchedClipPop => "display list popped an empty clip stack",
            Self::UnmatchedOpacityPop => "display list popped an empty opacity stack",
            Self::UnmatchedSave => "display list ended with an unbalanced save",
            Self::UnsupportedExternalTexture => {
                "software renderer cannot sample GPU external textures"
            }
            #[cfg(feature = "cubex")]
            Self::SceneTooLarge => "software renderer could not allocate the 3D scene frame",
            Self::UnsupportedScene => "software renderer was built without cubex scene support",
        })
    }
}

impl std::error::Error for RenderError {}

fn validate_rect(rect: Rect) -> Result<(), RenderError> {
    if !rect.origin.x.is_finite()
        || !rect.origin.y.is_finite()
        || !rect.size.width().is_finite()
        || !rect.size.height().is_finite()
    {
        Err(RenderError::NonFiniteGeometry)
    } else {
        Ok(())
    }
}

fn validate_radius(radius: f32) -> Result<(), RenderError> {
    if radius.is_finite() && radius >= 0.0 {
        Ok(())
    } else {
        Err(RenderError::NonFiniteGeometry)
    }
}

fn validate_stroke_width(width: Option<f32>) -> Result<(), RenderError> {
    if width.is_none_or(|value| value.is_finite() && value >= 0.0) {
        Ok(())
    } else {
        Err(RenderError::NonFiniteGeometry)
    }
}

fn validate_blur(blur: f32) -> Result<(), RenderError> {
    if blur.is_finite() && blur >= 0.0 {
        Ok(())
    } else {
        Err(RenderError::NonFiniteGeometry)
    }
}

fn shadow_coverage(rect: Rect, radius: f32, blur: f32, point: Point) -> f32 {
    let distance = rounded_rect_distance(rect, radius, point);
    if distance <= 0.0 {
        return 1.0;
    }
    1.0 - smoothstep(0.0, blur, distance)
}

fn rounded_rect_distance(rect: Rect, radius: f32, point: Point) -> f32 {
    let half_width = rect.size.width() * 0.5;
    let half_height = rect.size.height() * 0.5;
    let radius = radius.max(0.0).min(half_width.min(half_height));
    let center = Point::new(rect.origin.x + half_width, rect.origin.y + half_height);
    let offset_x = (point.x - center.x).abs() - (half_width - radius);
    let offset_y = (point.y - center.y).abs() - (half_height - radius);
    let outside = offset_x.max(0.0).hypot(offset_y.max(0.0));
    outside + offset_x.max(offset_y).min(0.0) - radius
}

fn smoothstep(edge_start: f32, edge_end: f32, value: f32) -> f32 {
    if edge_end <= edge_start {
        return if value < edge_start { 0.0 } else { 1.0 };
    }
    let t = ((value - edge_start) / (edge_end - edge_start)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn expand(rect: Rect, amount: f32) -> Rect {
    Rect::new(
        Point::new(rect.origin.x - amount, rect.origin.y - amount),
        Size::new(
            rect.size.width() + amount * 2.0,
            rect.size.height() + amount * 2.0,
        )
        .expect("expanding a finite non-negative rectangle stays valid"),
    )
}

fn contains_stroke(rect: Rect, radius: f32, width: f32, point: Point) -> bool {
    if width == 0.0 {
        return false;
    }
    let outer = expand(rect, width * 0.5);
    let inner = Rect::new(
        Point::new(rect.origin.x + width * 0.5, rect.origin.y + width * 0.5),
        Size::new(
            (rect.size.width() - width).max(0.0),
            (rect.size.height() - width).max(0.0),
        )
        .expect("clamped stroke interior is valid"),
    );
    let outer_radius =
        (radius + width * 0.5).min(outer.size.width().min(outer.size.height()) * 0.5);
    let inner_radius = (radius - width * 0.5)
        .max(0.0)
        .min(inner.size.width().min(inner.size.height()) * 0.5);
    contains_rounded_rect(outer, outer_radius, point)
        && !contains_rounded_rect(inner, inner_radius, point)
}

fn contains_rounded_rect(rect: Rect, radius: f32, point: Point) -> bool {
    if rect.size.width() <= 0.0 || rect.size.height() <= 0.0 {
        return false;
    }
    if !rect.contains(point) {
        return false;
    }
    let radius = radius.min(rect.size.width().min(rect.size.height()) * 0.5);
    if radius == 0.0 {
        return true;
    }
    let left = rect.origin.x + radius;
    let right = rect.right() - radius;
    let top = rect.origin.y + radius;
    let bottom = rect.bottom() - radius;
    let closest_x = point.x.clamp(left, right.max(left));
    let closest_y = point.y.clamp(top, bottom.max(top));
    let dx = point.x - closest_x;
    let dy = point.y - closest_y;
    dx * dx + dy * dy <= radius * radius
}

fn is_visible(point: Point, state: &RenderState) -> bool {
    state
        .clips
        .iter()
        .all(|clip| clip.rect.contains(clip.inverse.transform_point(point)))
}

#[allow(clippy::too_many_arguments)]
fn fill_convex_shape(
    target: &mut PixelBuffer,
    state: &RenderState,
    scale_factor: f32,
    shape: Shape,
    inverse: Affine,
    (start_x, start_y, end_x, end_y): (u32, u32, u32, u32),
    mut shade_row: impl FnMut(&mut PixelBuffer, u32, u32, u32),
) {
    let clipped = !state.clips.is_empty();
    for y in start_y..end_y {
        // Clips are convex, so their intersection with this row is one
        // interval. Resolve it before looking for the shape edges: a clipped
        // row then searches the visible span instead of the whole shape
        // bounds, and a row the shape covers end to end needs no search at all.
        let (row_start, row_end) = if clipped {
            let Some(span) = clip_row_span(state, y, start_x, end_x, scale_factor) else {
                continue;
            };
            span
        } else {
            (start_x, end_x)
        };
        let Some((first, last)) = convex_row_span(
            shape.rect,
            shape.radius,
            inverse,
            y,
            row_start,
            row_end,
            scale_factor,
        ) else {
            continue;
        };
        if !clipped {
            shade_row(target, y, first, last);
            continue;
        }
        // The clip span is a conservative superset of the visible pixels, so
        // trim the boundary with the exact clip test.
        let (mut first, mut last) = (first, last);
        while first < last && !is_visible(logical_pixel_center(first, y, scale_factor), state) {
            first += 1;
        }
        while last > first && !is_visible(logical_pixel_center(last - 1, y, scale_factor), state) {
            last -= 1;
        }
        shade_row(target, y, first, last);
    }
}

/// Returns the exact inside span of a convex rounded rect on row `y`, searched
/// within `row_start..row_end`, or `None` when the row misses the shape.
///
/// Containment is convex, so the inside pixels form one interval; a seed pixel
/// plus two binary searches locate its edges without testing every pixel.
#[allow(clippy::too_many_arguments)]
fn convex_row_span(
    rect: Rect,
    radius: f32,
    inverse: Affine,
    y: u32,
    row_start: u32,
    row_end: u32,
    scale_factor: f32,
) -> Option<(u32, u32)> {
    if row_start >= row_end {
        return None;
    }
    let inside = |x: u32| {
        let point = logical_pixel_center(x, y, scale_factor);
        contains_rounded_rect(rect, radius, inverse.transform_point(point))
    };
    if inside(row_start) && inside(row_end - 1) {
        // A convex shape contains every pixel between two inside pixels.
        return Some((row_start, row_end));
    }
    let seed = rounded_rect_seed(rect, radius, inverse, y, row_start, row_end, scale_factor)?;
    let first = first_true(row_start, seed + 1, inside);
    let last = first_true(seed, row_end, |x| !inside(x));
    (first < last).then_some((first, last))
}

/// Renders a hard-edged rounded-rect stroke as two scanline spans per row.
///
/// The stroke is the outer rounded rect minus the inner one, both convex, so a
/// row meets it in `[outer_first, inner_first)` and `[inner_last, outer_last)`.
/// Geometry is built once per command, and the hollow core and exterior are
/// never visited pixel by pixel.
#[allow(clippy::too_many_arguments)]
fn stroke_convex_shape(
    target: &mut PixelBuffer,
    state: &RenderState,
    scale_factor: f32,
    color: Color,
    shape: Shape,
    inverse: Affine,
    (start_x, start_y, end_x, end_y): (u32, u32, u32, u32),
) {
    let Some(width) = shape.stroke_width else {
        return;
    };
    if width <= 0.0 {
        return;
    }
    let outer = expand(shape.rect, width * 0.5);
    let inner = Rect::new(
        Point::new(
            shape.rect.origin.x + width * 0.5,
            shape.rect.origin.y + width * 0.5,
        ),
        Size::new(
            (shape.rect.size.width() - width).max(0.0),
            (shape.rect.size.height() - width).max(0.0),
        )
        .expect("clamped stroke interior is valid"),
    );
    let outer_radius =
        (shape.radius + width * 0.5).min(outer.size.width().min(outer.size.height()) * 0.5);
    let inner_radius = (shape.radius - width * 0.5)
        .max(0.0)
        .min(inner.size.width().min(inner.size.height()) * 0.5);
    let clipped = !state.clips.is_empty();
    for y in start_y..end_y {
        let (row_start, row_end) = if clipped {
            let Some(span) = clip_row_span(state, y, start_x, end_x, scale_factor) else {
                continue;
            };
            span
        } else {
            (start_x, end_x)
        };
        let Some((mut outer_first, mut outer_last)) = convex_row_span(
            outer,
            outer_radius,
            inverse,
            y,
            row_start,
            row_end,
            scale_factor,
        ) else {
            continue;
        };
        if clipped {
            while outer_first < outer_last
                && !is_visible(logical_pixel_center(outer_first, y, scale_factor), state)
            {
                outer_first += 1;
            }
            while outer_last > outer_first
                && !is_visible(logical_pixel_center(outer_last - 1, y, scale_factor), state)
            {
                outer_last -= 1;
            }
        }
        if outer_first >= outer_last {
            continue;
        }
        // After trimming, the whole outer span is clip-visible, and the hole
        // lies inside it, so both edge spans need no further clip tests.
        let inner_inside = |x: u32| {
            let point = logical_pixel_center(x, y, scale_factor);
            contains_rounded_rect(inner, inner_radius, inverse.transform_point(point))
        };
        // The ring is centered, so the middle of the outer span is inside the
        // hole on every row the hole exists. Use it as a seed and binary-search
        // both edges instead of running the general seed search per row.
        let middle = outer_first + (outer_last - outer_first) / 2;
        let (inner_first, inner_last) = if inner_inside(middle) {
            let first = first_true(outer_first, middle + 1, inner_inside);
            let last = first_true(middle, outer_last, |x| !inner_inside(x));
            (first, last)
        } else {
            convex_row_span(
                inner,
                inner_radius,
                inverse,
                y,
                outer_first,
                outer_last,
                scale_factor,
            )
            .unwrap_or((outer_first, outer_first))
        };
        fill_row(target, y, outer_first, inner_first, color, state.opacity);
        fill_row(target, y, inner_last, outer_last, color, state.opacity);
    }
}

/// Returns the integer x range on row `y` where every active clip is visible.
///
/// The result is a conservative superset: callers must still test the two edge
/// pixels with [`is_visible`]. The clip rectangles are convex and their inverse
/// transforms are affine, so each row is an interval.
fn clip_row_span(
    state: &RenderState,
    y: u32,
    start_x: u32,
    end_x: u32,
    scale_factor: f32,
) -> Option<(u32, u32)> {
    let row_y = (as_logical_coordinate(y) + 0.5) / scale_factor;
    let x_scale = scale_factor.recip();
    let mut low = as_logical_coordinate(start_x) - 1.0;
    let mut high = as_logical_coordinate(end_x) + 1.0;
    for clip in state.clips.iter() {
        let inverse = clip.inverse;
        // local_x(x) = inverse.xx * (x + 0.5) / scale + inverse.yx * row_y + inverse.dx
        let x_slope = inverse.xx * x_scale;
        let x_offset = inverse.xx * 0.5 * x_scale + inverse.yx * row_y + inverse.dx;
        let y_slope = inverse.xy * x_scale;
        let y_offset = inverse.xy * 0.5 * x_scale + inverse.yy * row_y + inverse.dy;
        for (slope, offset, from, to) in [
            (x_slope, x_offset, clip.rect.origin.x, clip.rect.right()),
            (y_slope, y_offset, clip.rect.origin.y, clip.rect.bottom()),
        ] {
            let (clip_low, clip_high) = linear_band(slope, offset, from, to)?;
            low = low.max(clip_low);
            high = high.min(clip_high);
            if low >= high {
                return None;
            }
        }
    }
    let first = floor_to_pixel(low - 0.5, end_x).max(start_x);
    let last = ceil_to_pixel(high - 0.5 + 1.0, end_x).max(first);
    (first < last).then_some((first, last))
}

/// Solves `low <= slope * x + offset < high` for a continuous x interval.
fn linear_band(slope: f32, offset: f32, low: f32, high: f32) -> Option<(f32, f32)> {
    if slope == 0.0 {
        return (offset >= low && offset < high).then_some((f32::NEG_INFINITY, f32::INFINITY));
    }
    let first = (low - offset) / slope;
    let second = (high - offset) / slope;
    Some(if slope > 0.0 {
        (first, second)
    } else {
        (second, first)
    })
}

fn first_true(mut low: u32, mut high: u32, predicate: impl Fn(u32) -> bool) -> u32 {
    while low < high {
        let middle = low + (high - low) / 2;
        if predicate(middle) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    low
}

#[allow(clippy::too_many_arguments)]
fn rounded_rect_seed(
    rect: Rect,
    radius: f32,
    inverse: Affine,
    y: u32,
    start_x: u32,
    end_x: u32,
    scale_factor: f32,
) -> Option<u32> {
    if start_x >= end_x {
        return None;
    }
    let radius = radius.min(rect.size.width().min(rect.size.height()) * 0.5);
    let left = rect.origin.x + radius;
    let right = rect.right() - radius;
    let top = rect.origin.y + radius;
    let bottom = rect.bottom() - radius;
    let row_y = (as_logical_coordinate(y) + 0.5) / scale_factor;
    let x_scale = scale_factor.recip();
    let local_x = (inverse.xx * x_scale, inverse.yx * row_y + inverse.dx);
    let local_y = (inverse.xy * x_scale, inverse.yy * row_y + inverse.dy);
    let lower = as_logical_coordinate(start_x) + 0.5;
    let upper = as_logical_coordinate(end_x.saturating_sub(1)) + 0.5;
    let mut boundaries = [lower, upper, lower, upper, lower, upper];
    let mut boundary_count = 2;
    for (slope, offset, first, second) in [
        (local_x.0, local_x.1, left, right),
        (local_y.0, local_y.1, top, bottom),
    ] {
        if slope != 0.0 {
            for boundary in [first, second] {
                let position = (boundary - offset) / slope;
                if position > lower && position < upper {
                    boundaries[boundary_count] = position;
                    boundary_count += 1;
                }
            }
        }
    }
    boundaries[..boundary_count].sort_by(f32::total_cmp);
    let mut candidates = [lower; 11];
    let mut candidate_count = 0;
    for boundary in &boundaries[..boundary_count] {
        candidates[candidate_count] = *boundary;
        candidate_count += 1;
    }
    for window in boundaries[..boundary_count].windows(2) {
        let start = window[0];
        let end = window[1];
        let middle = start.midpoint(end);
        let (x_active, x_boundary) =
            active_distance_term(local_x.0 * middle + local_x.1, left, right);
        let (y_active, y_boundary) =
            active_distance_term(local_y.0 * middle + local_y.1, top, bottom);
        let coefficient = if x_active { local_x.0 * local_x.0 } else { 0.0 }
            + if y_active { local_y.0 * local_y.0 } else { 0.0 };
        let linear = if x_active {
            local_x.0 * (local_x.1 - x_boundary)
        } else {
            0.0
        } + if y_active {
            local_y.0 * (local_y.1 - y_boundary)
        } else {
            0.0
        };
        if coefficient > 0.0 {
            candidates[candidate_count] = (-linear / coefficient).clamp(start, end);
            candidate_count += 1;
        }
    }
    for candidate in &candidates[..candidate_count] {
        let nearest = (candidate - 0.5).round();
        for offset in [-1.0, 0.0, 1.0] {
            let pixel = nearest + offset;
            if pixel >= as_logical_coordinate(start_x) && pixel < as_logical_coordinate(end_x) {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let pixel = pixel as u32;
                let point = logical_pixel_center(pixel, y, scale_factor);
                if contains_rounded_rect(rect, radius, inverse.transform_point(point)) {
                    return Some(pixel);
                }
            }
        }
    }
    None
}

fn active_distance_term(value: f32, low: f32, high: f32) -> (bool, f32) {
    if value < low {
        (true, low)
    } else if value > high {
        (true, high)
    } else {
        (false, value)
    }
}

fn fill_row(
    target: &mut PixelBuffer,
    y: u32,
    start_x: u32,
    end_x: u32,
    color: Color,
    opacity: f32,
) {
    let width = target.width();
    let start = usize::try_from(start_x.min(width)).unwrap_or(usize::MAX);
    let end = usize::try_from(end_x.min(width)).unwrap_or(usize::MAX);
    if start >= end {
        return;
    }
    let Some(row) = target.row_mut(y) else {
        return;
    };
    let Some(span) = row.get_mut(start..end) else {
        return;
    };
    let alpha = color.alpha * opacity;
    if alpha.is_finite() && alpha >= 1.0 {
        // Source-over with an opaque source ignores the destination entirely.
        let pixel = Pixel::rgba(to_u8(color.red), to_u8(color.green), to_u8(color.blue), 255);
        span.fill(pixel);
    } else {
        let source = SourceOver::new(color, opacity);
        for destination in span {
            *destination = source.apply(*destination);
        }
    }
}

fn physical_bounds(
    rect: Rect,
    transform: Affine,
    target: &PixelBuffer,
    scale_factor: f32,
) -> (u32, u32, u32, u32) {
    let corners = [
        rect.origin,
        Point::new(rect.right(), rect.origin.y),
        Point::new(rect.origin.x, rect.bottom()),
        Point::new(rect.right(), rect.bottom()),
    ];
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for corner in corners {
        let point = transform.transform_point(corner);
        min_x = min_x.min(point.x);
        min_y = min_y.min(point.y);
        max_x = max_x.max(point.x);
        max_y = max_y.max(point.y);
    }
    (
        floor_to_pixel(min_x * scale_factor, target.width()),
        floor_to_pixel(min_y * scale_factor, target.height()),
        ceil_to_pixel(max_x * scale_factor, target.width()),
        ceil_to_pixel(max_y * scale_factor, target.height()),
    )
}

fn logical_pixel_center(x: u32, y: u32, scale_factor: f32) -> Point {
    Point::new(
        (as_logical_coordinate(x) + 0.5) / scale_factor,
        (as_logical_coordinate(y) + 0.5) / scale_factor,
    )
}

fn blend_pixel(target: &mut PixelBuffer, x: u32, y: u32, color: Color, opacity: f32) {
    if let Some(pixel) = target.get_mut(x, y) {
        *pixel = blend(*pixel, color, opacity);
    }
}

fn blend_pixel_source(target: &mut PixelBuffer, x: u32, y: u32, source: SourceOver) {
    if let Some(pixel) = target.get_mut(x, y) {
        *pixel = source.apply(*pixel);
    }
}

fn blend_pixel_rgba8(target: &mut PixelBuffer, x: u32, y: u32, rgba: [u8; 4], opacity: f32) {
    if let Some(pixel) = target.get_mut(x, y) {
        if pixel.alpha == 255 && opacity >= 1.0 {
            // An unfaded blit over an opaque destination stays on the
            // integer-only source-over path.
            *pixel = Pixel::rgba(
                blend_opaque_channel(rgba[0], rgba[3], pixel.red),
                blend_opaque_channel(rgba[1], rgba[3], pixel.green),
                blend_opaque_channel(rgba[2], rgba[3], pixel.blue),
                255,
            );
        } else {
            *pixel = blend(
                *pixel,
                Color::rgba8(rgba[0], rgba[1], rgba[2], rgba[3]),
                opacity,
            );
        }
    }
}

fn blend(destination: Pixel, source: Color, opacity: f32) -> Pixel {
    SourceOver::new(source, opacity).apply(destination)
}

/// Source-over terms that stay constant for one draw color.
#[derive(Clone, Copy)]
struct SourceOver {
    alpha: f32,
    inverse_alpha: f32,
    red: f32,
    green: f32,
    blue: f32,
    alpha_byte: u8,
    red_byte: u8,
    green_byte: u8,
    blue_byte: u8,
}

impl SourceOver {
    /// Builds terms from `source`, scaling its alpha by the layer `opacity`.
    fn new(source: Color, opacity: f32) -> Self {
        Self::from_components(
            component(source.red),
            component(source.green),
            component(source.blue),
            component(source.alpha) * opacity,
        )
    }

    /// Builds terms from components that are already finite and clamped.
    fn from_components(red: f32, green: f32, blue: f32, alpha: f32) -> Self {
        Self {
            alpha,
            inverse_alpha: 1.0 - alpha,
            red: red * alpha,
            green: green * alpha,
            blue: blue * alpha,
            alpha_byte: to_u8(alpha),
            red_byte: to_u8(red),
            green_byte: to_u8(green),
            blue_byte: to_u8(blue),
        }
    }

    fn apply(self, destination: Pixel) -> Pixel {
        // The UI framebuffer is opaque almost everywhere. With a fully opaque
        // destination the output alpha is 1 and source-over needs no
        // unpremultiply and no division at all.
        if destination.alpha == 255 {
            return Pixel::rgba(
                blend_opaque_channel(self.red_byte, self.alpha_byte, destination.red),
                blend_opaque_channel(self.green_byte, self.alpha_byte, destination.green),
                blend_opaque_channel(self.blue_byte, self.alpha_byte, destination.blue),
                255,
            );
        }

        // Keep the reference float path bit-identical: divide rather than
        // multiply by a reciprocal, and apply the destination scale in the
        // same order as the original blender.
        let destination_alpha = f32::from(destination.alpha) / 255.0;
        let output_alpha = self.alpha + destination_alpha * self.inverse_alpha;

        let destination_red = f32::from(destination.red) / 255.0 * destination_alpha;
        let destination_green = f32::from(destination.green) / 255.0 * destination_alpha;
        let destination_blue = f32::from(destination.blue) / 255.0 * destination_alpha;

        let (red, green, blue) = if output_alpha == 0.0 {
            (0.0, 0.0, 0.0)
        } else {
            (
                (self.red + destination_red * self.inverse_alpha) / output_alpha,
                (self.green + destination_green * self.inverse_alpha) / output_alpha,
                (self.blue + destination_blue * self.inverse_alpha) / output_alpha,
            )
        };
        Pixel::rgba(to_u8(red), to_u8(green), to_u8(blue), to_u8(output_alpha))
    }
}

/// Source terms shared by every covered pixel in one text layout.
#[derive(Clone, Copy)]
struct GlyphSource {
    red: f32,
    green: f32,
    blue: f32,
    alpha: f32,
    red_byte: u8,
    green_byte: u8,
    blue_byte: u8,
}

impl GlyphSource {
    /// Builds terms from finite, clamped color components.
    fn new(red: f32, green: f32, blue: f32, alpha: f32) -> Self {
        Self {
            red,
            green,
            blue,
            alpha,
            red_byte: to_u8_clamped(red),
            green_byte: to_u8_clamped(green),
            blue_byte: to_u8_clamped(blue),
        }
    }

    fn apply(self, target: &mut PixelBuffer, x: u32, y: u32, coverage: f32) {
        let Some(destination) = target.get_mut(x, y) else {
            return;
        };
        let alpha = self.alpha * coverage;
        let alpha_byte = to_u8_clamped(alpha);
        if destination.alpha == 255 {
            *destination = Pixel::rgba(
                blend_opaque_channel(self.red_byte, alpha_byte, destination.red),
                blend_opaque_channel(self.green_byte, alpha_byte, destination.green),
                blend_opaque_channel(self.blue_byte, alpha_byte, destination.blue),
                255,
            );
            return;
        }

        let inverse_alpha = 1.0 - alpha;
        let destination_alpha = f32::from(destination.alpha) / 255.0;
        let output_alpha = alpha + destination_alpha * inverse_alpha;
        let destination_red = f32::from(destination.red) / 255.0 * destination_alpha;
        let destination_green = f32::from(destination.green) / 255.0 * destination_alpha;
        let destination_blue = f32::from(destination.blue) / 255.0 * destination_alpha;
        let (red, green, blue) = if output_alpha == 0.0 {
            (0.0, 0.0, 0.0)
        } else {
            (
                (self.red * alpha + destination_red * inverse_alpha) / output_alpha,
                (self.green * alpha + destination_green * inverse_alpha) / output_alpha,
                (self.blue * alpha + destination_blue * inverse_alpha) / output_alpha,
            )
        };
        *destination = Pixel::rgba(to_u8(red), to_u8(green), to_u8(blue), to_u8(output_alpha));
    }
}

fn blend_opaque_channel(source: u8, source_alpha: u8, destination: u8) -> u8 {
    let source_alpha = u32::from(source_alpha);
    let inverse_alpha = 255 - source_alpha;
    let scaled = u32::from(source) * source_alpha + u32::from(destination) * inverse_alpha + 127;
    #[allow(clippy::cast_possible_truncation)]
    {
        (scaled / 255) as u8
    }
}

fn component(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn to_u8(value: f32) -> u8 {
    // Every input is non-negative after `component`, so truncating
    // `scaled + 0.5` matches `round()` without a libm call on baseline x86-64.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        (component(value) * 255.0 + 0.5) as u8
    }
}

fn to_u8_clamped(value: f32) -> u8 {
    // Callers have already validated that `value` is finite and within 0..=1.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        (value * 255.0 + 0.5) as u8
    }
}

fn as_logical_coordinate(value: u32) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    {
        value as f32
    }
}

fn as_logical_coordinate_usize(value: usize) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    {
        value as f32
    }
}

fn floor_to_pixel(coordinate: f32, limit: u32) -> u32 {
    coordinate_to_pixel(coordinate.floor(), limit)
}

fn ceil_to_pixel(coordinate: f32, limit: u32) -> u32 {
    coordinate_to_pixel(coordinate.ceil(), limit)
}

fn coordinate_to_pixel(coordinate: f32, limit: u32) -> u32 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        coordinate.clamp(0.0, as_logical_coordinate(limit)) as u32
    }
}

/// Averages glyph coverage over one destination pixel's area in bitmap
/// coordinates: the square of half-extent `half` centered at `(x, y)`.
///
/// This is the gather twin of the GPU executors' area-overlap splat. At scale
/// 1 the square is exactly one texel, so the rasterizer's subpixel
/// antialiasing stays crisp; at fractional scales it averages the texels the
/// pixel touches, weighted by overlap, so no glyph snaps to the grid
/// independently of its neighbours.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn sample_glyph_coverage(bitmap: &SubpixelGlyphBitmap, x: f32, y: f32, half: f32) -> f32 {
    if !x.is_finite() || !y.is_finite() || !half.is_finite() || half <= 0.0 {
        return 0.0;
    }
    let width = bitmap.width();
    let height = bitmap.height();
    let x0 = x - half;
    let x1 = x + half;
    let y0 = y - half;
    let y1 = y + half;
    if x1 <= 0.0 || y1 <= 0.0 {
        return 0.0;
    }
    let col_start = x0.floor().max(0.0) as usize;
    let row_start = y0.floor().max(0.0) as usize;
    let col_end = x1.ceil().min(as_logical_coordinate_usize(width)) as usize;
    let row_end = y1.ceil().min(as_logical_coordinate_usize(height)) as usize;
    let mut sum = 0.0;
    for iy in row_start..row_end {
        let wy = y1.min(iy as f32 + 1.0) - y0.max(iy as f32);
        if wy <= 0.0 {
            continue;
        }
        for ix in col_start..col_end {
            let wx = x1.min(ix as f32 + 1.0) - x0.max(ix as f32);
            if wx <= 0.0 {
                continue;
            }
            let index = iy.saturating_mul(width).saturating_add(ix);
            if let Some(&coverage) = bitmap.coverage().get(index) {
                sum += f32::from(coverage) / 255.0 * wx * wy;
            }
        }
    }
    (sum / (4.0 * half * half)).clamp(0.0, 1.0)
}

fn image_coordinate(position: f32, length: u32) -> usize {
    let coordinate = (position * as_logical_coordinate(length)).floor();
    let coordinate = coordinate.clamp(0.0, as_logical_coordinate(length.saturating_sub(1)));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        coordinate as usize
    }
}

#[cfg(test)]
mod tests {
    use drawen_core::{Affine, Color, DiagnosticSeverity, Point, Rect, Size};
    use drawen_render::{
        DisplayCommand, DisplayList, FontdueTextShaper, FrameDamage, Gradient, GradientStop,
        PaintContext, RasterImage, TextSpan, TextStyle, TextureId,
    };

    use super::{Pixel, PixelBuffer, RenderError, SoftwareRenderer};

    /// Reference renderer for the randomized fill test. It evaluates every
    /// pixel center independently instead of using the scanline binary search,
    /// so it has no monotonicity assumption to violate.
    fn render_reference(
        display_list: &DisplayList,
        target: &mut PixelBuffer,
        scale_factor: f32,
    ) -> Result<(), RenderError> {
        let mut state = super::RenderState::default();
        let mut saved_states = Vec::new();
        let mut opacities = Vec::new();
        for command in display_list.commands() {
            match command {
                DisplayCommand::Save => saved_states.push(state.clone()),
                DisplayCommand::Restore => {
                    state = saved_states.pop().ok_or(RenderError::UnmatchedRestore)?;
                }
                DisplayCommand::PopClip => {
                    state.clips.pop().ok_or(RenderError::UnmatchedClipPop)?;
                }
                DisplayCommand::PushOpacity { opacity } => {
                    if !opacity.is_finite() {
                        return Err(RenderError::NonFiniteGeometry);
                    }
                    opacities.push(state.opacity);
                    state.opacity *= opacity.clamp(0.0, 1.0);
                }
                DisplayCommand::PopOpacity => {
                    state.opacity = opacities.pop().ok_or(RenderError::UnmatchedOpacityPop)?;
                }
                DisplayCommand::Transform { transform } => {
                    state.transform = state.transform.then(*transform);
                }
                DisplayCommand::PushClip { rect } => state.clips.push(super::Clip {
                    rect: *rect,
                    inverse: state
                        .transform
                        .inverse()
                        .ok_or(RenderError::SingularTransform)?,
                }),
                DisplayCommand::FillRect { rect, color } => {
                    reference_fill(target, &state, scale_factor, *rect, 0.0, *color);
                }
                DisplayCommand::FillRoundedRect {
                    rect,
                    radius,
                    color,
                } => {
                    reference_fill(target, &state, scale_factor, *rect, *radius, *color);
                }
                DisplayCommand::StrokeRect { rect, width, color } => {
                    reference_stroke(target, &state, scale_factor, *rect, 0.0, *width, *color);
                }
                DisplayCommand::StrokeRoundedRect {
                    rect,
                    radius,
                    width,
                    color,
                } => {
                    reference_stroke(target, &state, scale_factor, *rect, *radius, *width, *color);
                }
                _ => panic!("reference renderer only supports the commands used by this test"),
            }
        }
        if saved_states.is_empty() {
            Ok(())
        } else {
            Err(RenderError::UnmatchedSave)
        }
    }

    fn reference_fill(
        target: &mut PixelBuffer,
        state: &super::RenderState,
        scale_factor: f32,
        rect: Rect,
        radius: f32,
        color: Color,
    ) {
        let inverse = state
            .transform
            .inverse()
            .expect("test transforms are invertible");
        let (start_x, start_y, end_x, end_y) =
            super::physical_bounds(rect, state.transform, target, scale_factor);
        for y in start_y..end_y {
            for x in start_x..end_x {
                let point = super::logical_pixel_center(x, y, scale_factor);
                if !state.clips.is_empty() && !super::is_visible(point, state) {
                    continue;
                }
                if super::contains_rounded_rect(rect, radius, inverse.transform_point(point)) {
                    super::blend_pixel(target, x, y, color, state.opacity);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn reference_stroke(
        target: &mut PixelBuffer,
        state: &super::RenderState,
        scale_factor: f32,
        rect: Rect,
        radius: f32,
        width: f32,
        color: Color,
    ) {
        let inverse = state
            .transform
            .inverse()
            .expect("test transforms are invertible");
        let bounds = super::expand(rect, width * 0.5);
        let (start_x, start_y, end_x, end_y) =
            super::physical_bounds(bounds, state.transform, target, scale_factor);
        for y in start_y..end_y {
            for x in start_x..end_x {
                let point = super::logical_pixel_center(x, y, scale_factor);
                if !state.clips.is_empty() && !super::is_visible(point, state) {
                    continue;
                }
                if super::contains_stroke(rect, radius, width, inverse.transform_point(point)) {
                    super::blend_pixel(target, x, y, color, state.opacity);
                }
            }
        }
    }

    /// Deterministic xorshift so the test is reproducible without a proptest
    /// dependency. A single fixed seed covers all cases.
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

        fn signed_scale(&mut self) -> f32 {
            let magnitude = self.range(0.5, 2.0);
            if self.below(2) == 0 {
                -magnitude
            } else {
                magnitude
            }
        }
    }

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect::new(
            Point::new(x, y),
            Size::new(width, height).expect("valid test size"),
        )
    }

    #[test]
    fn convex_fill_fast_path_matches_reference_for_randomized_geometry() {
        let mut random = XorShift::new(0x5EED_C0DE_D15A_1A7E);
        for iteration in 0..500 {
            let mut list = DisplayList::new();
            let transform = Affine::scale(random.signed_scale(), random.signed_scale()).then(
                Affine::translate(random.range(-12.0, 12.0), random.range(-12.0, 12.0)),
            );
            let outer_clip = rect(
                random.range(-8.0, 8.0),
                random.range(-8.0, 8.0),
                random.range(2.0, 18.0),
                random.range(2.0, 18.0),
            );
            let inner_clip = rect(
                random.range(-8.0, 8.0),
                random.range(-8.0, 8.0),
                random.range(2.0, 18.0),
                random.range(2.0, 18.0),
            );
            PaintContext::new(&mut list).with_transform(transform, |paint| {
                paint.with_clip(outer_clip, |paint| {
                    paint.with_clip(inner_clip, |paint| {
                        for _ in 0..=random.below(6) {
                            let width = random.range(0.1, 16.0);
                            let height = random.range(0.1, 16.0);
                            let shape = rect(
                                random.range(-12.0, 12.0),
                                random.range(-12.0, 12.0),
                                width,
                                height,
                            );
                            let color = Color::rgba8(
                                random.byte(),
                                random.byte(),
                                random.byte(),
                                random.byte(),
                            );
                            if random.below(2) == 0 {
                                paint.fill_rect(shape, color);
                            } else {
                                paint.fill_rounded_rect(
                                    shape,
                                    random.range(0.0, width.min(height) * 0.5),
                                    color,
                                );
                            }
                        }
                    });
                });
            });
            let scale_factor = random.range(0.5, 2.0);
            let mut actual = PixelBuffer::new(32, 24).expect("small test buffer");
            let mut expected = PixelBuffer::new(32, 24).expect("small test buffer");

            SoftwareRenderer
                .render_with_scale_factor(&list, &mut actual, scale_factor)
                .expect("randomized display list is valid");
            render_reference(&list, &mut expected, scale_factor)
                .expect("randomized display list is valid");

            assert_eq!(
                actual.pixels(),
                expected.pixels(),
                "randomized iteration {iteration}"
            );
        }
    }

    #[test]
    fn blends_translucent_fill_over_opaque_destination_with_integer_lerp() {
        let mut list = DisplayList::new();
        let mut paint = PaintContext::new(&mut list);
        paint.fill_rect(rect(0.0, 0.0, 1.0, 1.0), Color::WHITE);
        paint.fill_rect(rect(0.0, 0.0, 1.0, 1.0), Color::rgba8(32, 96, 160, 128));
        let mut pixels = PixelBuffer::new(1, 1).expect("small test buffer");

        SoftwareRenderer
            .render(&list, &mut pixels)
            .expect("valid display list");

        assert_eq!(pixels.get(0, 0), Some(Pixel::rgba(143, 175, 207, 255)));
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

        let mut plain_list = DisplayList::new();
        PaintContext::new(&mut plain_list).draw_text(plain, Point::new(0.0, 0.0));
        let mut rich_list = DisplayList::new();
        PaintContext::new(&mut rich_list).draw_text(rich, Point::new(0.0, 0.0));

        let mut plain_pixels = PixelBuffer::new(120, 24).expect("test buffer");
        let mut rich_pixels = PixelBuffer::new(120, 24).expect("test buffer");
        SoftwareRenderer
            .render(&plain_list, &mut plain_pixels)
            .expect("valid display list");
        SoftwareRenderer
            .render(&rich_list, &mut rich_pixels)
            .expect("valid display list");

        let reddish = |buffer: &PixelBuffer| {
            buffer
                .pixels()
                .iter()
                .filter(|pixel| {
                    pixel.alpha > 0 && pixel.red > pixel.green && pixel.red > pixel.blue
                })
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
    fn damaged_region_repaints_only_its_own_pixels() {
        let mut list = DisplayList::new();
        let mut paint = PaintContext::new(&mut list);
        paint.fill_rect(rect(0.0, 0.0, 4.0, 4.0), Color::rgba8(255, 0, 0, 255));
        paint.fill_rect(rect(2.0, 2.0, 2.0, 2.0), Color::rgba8(0, 0, 255, 255));
        let mut pixels = PixelBuffer::new(4, 4).expect("small test buffer");
        SoftwareRenderer
            .render(&list, &mut pixels)
            .expect("valid display list");

        // The blue square disappears; only its old placement is damaged.
        let mut moved = DisplayList::new();
        PaintContext::new(&mut moved)
            .fill_rect(rect(0.0, 0.0, 4.0, 4.0), Color::rgba8(255, 0, 0, 255));
        SoftwareRenderer
            .render_with_damage(
                &moved,
                &mut pixels,
                1.0,
                FrameDamage::Region(rect(2.0, 2.0, 2.0, 2.0)),
            )
            .expect("valid display list");

        assert_eq!(pixels.get(0, 0), Some(Pixel::rgba(255, 0, 0, 255)));
        assert_eq!(pixels.get(2, 2), Some(Pixel::rgba(255, 0, 0, 255)));
        assert_eq!(pixels.get(3, 3), Some(Pixel::rgba(255, 0, 0, 255)));
    }

    #[test]
    fn unchanged_damage_leaves_the_target_alone() {
        let mut list = DisplayList::new();
        PaintContext::new(&mut list)
            .fill_rect(rect(0.0, 0.0, 4.0, 4.0), Color::rgba8(0, 255, 0, 255));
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
            Color::rgba8(200, 100, 50, 255),
        );
        let region = rect(1.0, 1.0, 6.0, 6.0);
        let mut damaged = PixelBuffer::new(8, 8).expect("small test buffer");
        SoftwareRenderer
            .render(&list, &mut damaged)
            .expect("valid display list");
        SoftwareRenderer
            .render_with_damage(&list, &mut damaged, 1.0, FrameDamage::Region(region))
            .expect("valid display list");
        let mut full = PixelBuffer::new(8, 8).expect("small test buffer");
        SoftwareRenderer
            .render(&list, &mut full)
            .expect("valid display list");
        for y in 1..7 {
            for x in 1..7 {
                assert_eq!(damaged.get(x, y), full.get(x, y), "pixel ({x}, {y})");
            }
        }
    }

    #[test]
    fn fractional_damage_edges_leave_no_cleared_pixels_behind() {
        let mut list = DisplayList::new();
        PaintContext::new(&mut list)
            .fill_rect(rect(0.0, 0.0, 4.0, 4.0), Color::rgba8(255, 0, 0, 255));
        let mut pixels = PixelBuffer::new(8, 8).expect("small test buffer");
        SoftwareRenderer
            .render_with_scale_factor(&list, &mut pixels, 2.0)
            .expect("valid display list");
        // The cleared physical span rounds outward past the logical region;
        // the repaint clip must cover every cleared pixel center.
        SoftwareRenderer
            .render_with_damage(
                &list,
                &mut pixels,
                2.0,
                FrameDamage::Region(rect(0.3, 0.3, 3.0, 3.0)),
            )
            .expect("valid display list");
        for y in 0..8 {
            for x in 0..8 {
                assert_eq!(
                    pixels.get(x, y),
                    Some(Pixel::rgba(255, 0, 0, 255)),
                    "pixel ({x}, {y})"
                );
            }
        }
    }

    #[test]
    fn renders_filled_rectangles_with_scoped_clips() {
        let mut list = DisplayList::new();
        let mut paint = PaintContext::new(&mut list);
        paint.fill_rect(rect(0.0, 0.0, 4.0, 4.0), Color::rgba8(255, 0, 0, 255));
        paint.with_clip(rect(1.0, 1.0, 2.0, 2.0), |context| {
            context.fill_rect(rect(0.0, 0.0, 4.0, 4.0), Color::rgba8(0, 0, 255, 255));
        });
        let mut pixels = PixelBuffer::new(4, 4).expect("small test buffer");

        SoftwareRenderer
            .render(&list, &mut pixels)
            .expect("valid display list");

        assert_eq!(pixels.get(0, 0), Some(Pixel::rgba(255, 0, 0, 255)));
        assert_eq!(pixels.get(1, 1), Some(Pixel::rgba(0, 0, 255, 255)));
        assert_eq!(pixels.get(3, 3), Some(Pixel::rgba(255, 0, 0, 255)));
    }

    #[test]
    fn clip_that_covers_the_row_still_respects_rounded_corners() {
        // The clip covers the whole shape, so every row is filled end to end by
        // the coverage shortcut except at the rounded corners, which must stay
        // transparent.
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).with_clip(rect(0.0, 0.0, 8.0, 8.0), |context| {
            context.fill_rounded_rect(rect(0.0, 0.0, 8.0, 8.0), 2.0, Color::BLACK);
        });
        let mut pixels = PixelBuffer::new(8, 8).expect("small test buffer");

        SoftwareRenderer
            .render(&list, &mut pixels)
            .expect("valid display list");

        assert_eq!(pixels.get(0, 0), Some(Pixel::TRANSPARENT));
        assert_eq!(pixels.get(7, 7), Some(Pixel::TRANSPARENT));
        assert_eq!(pixels.get(7, 0), Some(Pixel::TRANSPARENT));
        assert_eq!(pixels.get(3, 3), Some(Pixel::rgba(0, 0, 0, 255)));
        assert_eq!(pixels.get(0, 3), Some(Pixel::rgba(0, 0, 0, 255)));
    }

    #[test]
    fn clip_that_cuts_the_shape_limits_both_edges() {
        // The clip is inside the shape, so the fill starts and ends at the clip
        // boundary. A clip larger than the shape must still stop at the shape
        // and leave the corners transparent.
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).with_clip(rect(2.6, 3.0, 2.8, 2.0), |context| {
            context.fill_rounded_rect(rect(0.0, 0.0, 8.0, 8.0), 2.0, Color::BLACK);
        });
        let mut clipped = PixelBuffer::new(8, 8).expect("small test buffer");
        SoftwareRenderer
            .render(&list, &mut clipped)
            .expect("valid display list");

        assert_eq!(clipped.get(2, 4), Some(Pixel::TRANSPARENT));
        assert_eq!(clipped.get(3, 4), Some(Pixel::rgba(0, 0, 0, 255)));
        assert_eq!(clipped.get(4, 4), Some(Pixel::rgba(0, 0, 0, 255)));
        assert_eq!(clipped.get(5, 4), Some(Pixel::TRANSPARENT));
        assert_eq!(clipped.get(6, 4), Some(Pixel::TRANSPARENT));

        let mut list = DisplayList::new();
        PaintContext::new(&mut list).with_clip(rect(-4.0, -4.0, 16.0, 16.0), |context| {
            context.fill_rounded_rect(rect(0.0, 0.0, 8.0, 8.0), 2.0, Color::BLACK);
        });
        let mut widened = PixelBuffer::new(8, 8).expect("small test buffer");
        SoftwareRenderer
            .render(&list, &mut widened)
            .expect("valid display list");

        assert_eq!(widened.get(0, 0), Some(Pixel::TRANSPARENT));
        assert_eq!(widened.get(7, 7), Some(Pixel::TRANSPARENT));
        assert_eq!(widened.get(4, 4), Some(Pixel::rgba(0, 0, 0, 255)));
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
        paint.with_transform(Affine::translate(2.0, 0.0), |context| {
            context.fill_rect(rect(0.0, 0.0, 1.0, 1.0), Color::BLACK);
        });
        paint.fill_rect(rect(0.0, 0.0, 1.0, 1.0), Color::WHITE);
        let mut pixels = PixelBuffer::new(3, 1).expect("small test buffer");

        SoftwareRenderer
            .render(&list, &mut pixels)
            .expect("valid display list");

        assert_eq!(pixels.get(0, 0), Some(Pixel::rgba(255, 255, 255, 255)));
        assert_eq!(pixels.get(1, 0), Some(Pixel::TRANSPARENT));
        assert_eq!(pixels.get(2, 0), Some(Pixel::rgba(0, 0, 0, 255)));
    }

    #[test]
    fn clip_stack_snapshots_revive_popped_clips() {
        // Saved states share the clip stack instead of copying it, so a
        // snapshot must bring back even clips popped and replaced after the
        // save, not merely truncate the current stack.
        let left = super::Clip {
            rect: rect(0.0, 0.0, 2.0, 1.0),
            inverse: Affine::IDENTITY,
        };
        let right = super::Clip {
            rect: rect(2.0, 0.0, 2.0, 1.0),
            inverse: Affine::IDENTITY,
        };
        let mut stack = super::ClipStack::default();
        stack.push(left);
        let snapshot = stack.clone();
        stack.pop();
        stack.push(right);

        assert_eq!(stack.len(), 1);
        assert_eq!(stack.iter().next().expect("one clip").rect, right.rect);
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot.iter().next().expect("one clip").rect, left.rect);
    }

    #[test]
    fn restore_returns_to_the_saved_clip_snapshot() {
        let mut list = DisplayList::new();
        let mut paint = PaintContext::new(&mut list);
        paint.clip_rect(rect(0.0, 0.0, 2.0, 1.0));
        paint.save();
        paint.clip_rect(rect(2.0, 0.0, 2.0, 1.0));
        paint.fill_rect(rect(0.0, 0.0, 4.0, 1.0), Color::BLACK);
        paint.restore();
        paint.fill_rect(rect(0.0, 0.0, 4.0, 1.0), Color::WHITE);
        let mut pixels = PixelBuffer::new(4, 1).expect("small test buffer");

        SoftwareRenderer
            .render(&list, &mut pixels)
            .expect("valid display list");

        assert_eq!(pixels.get(0, 0), Some(Pixel::rgba(255, 255, 255, 255)));
        assert_eq!(pixels.get(1, 0), Some(Pixel::rgba(255, 255, 255, 255)));
        assert_eq!(pixels.get(2, 0), Some(Pixel::TRANSPARENT));
        assert_eq!(pixels.get(3, 0), Some(Pixel::TRANSPARENT));
    }

    #[test]
    fn deeply_nested_clip_scopes_render_like_a_single_clip() {
        fn nest(paint: &mut PaintContext<'_>, depth: usize) {
            if depth == 0 {
                paint.fill_rect(rect(3.0, 3.0, 2.0, 2.0), Color::BLACK);
                return;
            }
            paint.with_clip(rect(0.0, 0.0, 8.0, 8.0), |context| nest(context, depth - 1));
        }

        let mut list = DisplayList::new();
        nest(&mut PaintContext::new(&mut list), 32);
        let mut pixels = PixelBuffer::new(8, 8).expect("small test buffer");

        SoftwareRenderer
            .render(&list, &mut pixels)
            .expect("valid display list");

        assert_eq!(pixels.get(3, 3), Some(Pixel::rgba(0, 0, 0, 255)));
        assert_eq!(pixels.get(4, 4), Some(Pixel::rgba(0, 0, 0, 255)));
        assert_eq!(pixels.get(0, 0), Some(Pixel::TRANSPARENT));
        assert_eq!(pixels.get(7, 7), Some(Pixel::TRANSPARENT));
    }

    #[test]
    fn rotated_fills_match_per_pixel_containment() {
        // The scanline fast path finds one span per row; a rotated fill is still
        // convex, so the span must agree with testing every pixel center.
        let rotation = Affine::rotate(0.5);
        let shape = rect(-2.0, -1.0, 4.0, 2.0);
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).with_transform(rotation, |context| {
            context.fill_rect(shape, Color::WHITE);
        });
        let mut pixels = PixelBuffer::new(20, 20).expect("small test buffer");

        SoftwareRenderer
            .render(&list, &mut pixels)
            .expect("valid display list");

        let inverse = rotation.inverse().expect("rotation is invertible");
        for y in 0..20 {
            for x in 0..20 {
                let point = Point::new(as_test_coordinate(x) + 0.5, as_test_coordinate(y) + 0.5);
                let expected = if shape.contains(inverse.transform_point(point)) {
                    255
                } else {
                    0
                };
                assert_eq!(
                    pixels.get(x, y).expect("pixel is in bounds").alpha,
                    expected,
                    "pixel ({x}, {y})"
                );
            }
        }
    }

    #[test]
    fn scanline_fast_path_matches_per_pixel_reference() {
        scanline_matches_reference(0x9E37_79B9_7F4A_7C15, record_fill);
    }

    #[test]
    fn stroke_scanline_matches_per_pixel_reference() {
        scanline_matches_reference(0x243F_6A88_85A3_08D3, record_stroke);
    }

    #[allow(clippy::too_many_lines)]
    fn scanline_matches_reference(
        seed: u64,
        record: fn(&mut PaintContext<'_>, Rect, f32, bool, Color),
    ) {
        let mut rng = XorShift::new(seed);
        let scale_factors = [0.5_f32, 1.0, 1.25, 2.0];
        let alphas = [0_u8, 64, 128, 200, 255];

        for case in 0..256 {
            let width = 1 + rng.below(40);
            let height = 1 + rng.below(40);
            let scale_factor = scale_factors[usize::try_from(rng.below(4)).expect("small index")];
            let logical_width = as_test_coordinate(width) / scale_factor;
            let logical_height = as_test_coordinate(height) / scale_factor;

            let transform = loop {
                let xx = rng.signed_scale();
                let yy = rng.signed_scale();
                let yx = rng.range(-0.9, 0.9);
                let xy = rng.range(-0.9, 0.9);
                if (xx * yy - yx * xy).abs() > 0.3 {
                    break Affine::new(
                        xx,
                        yx,
                        xy,
                        yy,
                        logical_width * 0.5 + rng.range(-4.0, 4.0),
                        logical_height * 0.5 + rng.range(-4.0, 4.0),
                    );
                }
            };

            let shape = rect(
                rng.range(-12.0, 0.0),
                rng.range(-12.0, 0.0),
                rng.range(1.0, 20.0),
                rng.range(1.0, 20.0),
            );
            let rounded = rng.below(2) == 0;
            let radius = if rounded {
                rng.range(0.0, shape.size.width().min(shape.size.height()) * 0.5)
            } else {
                0.0
            };
            let color = Color::rgba(
                rng.unit(),
                rng.unit(),
                rng.unit(),
                f32::from(alphas[usize::try_from(rng.below(5)).expect("small index")]) / 255.0,
            );

            let transform_first = rng.below(2) == 1;
            let clip_count = rng.below(3);
            let mut clips = Vec::new();
            for _ in 0..clip_count {
                let clip = if transform_first {
                    rect(
                        rng.range(
                            shape.origin.x - 6.0,
                            shape.origin.x + shape.size.width() * 0.5,
                        ),
                        rng.range(
                            shape.origin.y - 6.0,
                            shape.origin.y + shape.size.height() * 0.5,
                        ),
                        rng.range(1.0, shape.size.width() + 12.0),
                        rng.range(1.0, shape.size.height() + 12.0),
                    )
                } else {
                    rect(
                        rng.range(-6.0, logical_width * 0.5),
                        rng.range(-6.0, logical_height * 0.5),
                        rng.range(1.0, logical_width + 12.0),
                        rng.range(1.0, logical_height + 12.0),
                    )
                };
                clips.push(clip);
            }

            let mut list = DisplayList::new();
            let mut paint = PaintContext::new(&mut list);
            paint.save();
            if transform_first {
                paint.with_transform(transform, |context| {
                    for clip in &clips {
                        context.push_clip(*clip);
                    }
                    record(context, shape, radius, rounded, color);
                    for _ in &clips {
                        context.pop_clip();
                    }
                });
            } else {
                for clip in &clips {
                    paint.push_clip(*clip);
                }
                paint.with_transform(transform, |context| {
                    record(context, shape, radius, rounded, color);
                });
                for _ in &clips {
                    paint.pop_clip();
                }
            }
            paint.restore();

            let mut fast = PixelBuffer::new(width, height).expect("small test buffer");
            let mut reference = PixelBuffer::new(width, height).expect("small test buffer");
            for y in 0..height {
                for x in 0..width {
                    let alpha = if rng.below(4) == 0 { rng.byte() } else { 255 };
                    let pixel = Pixel::rgba(rng.byte(), rng.byte(), rng.byte(), alpha);
                    *fast.get_mut(x, y).expect("seed pixel is in bounds") = pixel;
                    *reference.get_mut(x, y).expect("seed pixel is in bounds") = pixel;
                }
            }

            SoftwareRenderer
                .render_with_scale_factor(&list, &mut fast, scale_factor)
                .expect("valid fast-path display list");
            render_reference(&list, &mut reference, scale_factor)
                .expect("valid reference display list");

            assert_eq!(
                fast.pixels(),
                reference.pixels(),
                "scanline fast path diverged from the per-pixel reference: \
                 case {case}, {width}x{height}, scale {scale_factor}, \
                 rounded {rounded}, radius {radius}, clips {clip_count}, \
                 transform {transform:?}"
            );
        }
    }

    fn test_rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect::new(
            Point::new(x, y),
            Size::new(width, height).expect("valid size"),
        )
    }

    fn red_blue_gradient(angle: f32) -> Gradient {
        Gradient::linear(
            angle,
            GradientStop::even(&[Color::rgb(1.0, 0.0, 0.0), Color::rgb(0.0, 0.0, 1.0)]),
        )
    }

    fn gradient_list(rect: Rect, radius: f32, gradient: Gradient) -> DisplayList {
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).fill_rounded_gradient(rect, radius, gradient);
        list
    }

    #[test]
    fn linear_gradient_spans_the_rect_at_full_resolution() {
        let list = gradient_list(test_rect(0.0, 0.0, 64.0, 16.0), 0.0, red_blue_gradient(0.0));
        let mut pixels = PixelBuffer::new(64, 16).expect("small test buffer");
        SoftwareRenderer
            .render(&list, &mut pixels)
            .expect("valid gradient");
        let left = pixels.get(0, 8).expect("in bounds");
        let right = pixels.get(63, 8).expect("in bounds");
        let middle = pixels.get(32, 8).expect("in bounds");
        assert!(left.red > 250 && left.blue < 5, "left is red: {left:?}");
        assert!(
            right.blue > 250 && right.red < 5,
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
        let list = gradient_list(test_rect(0.0, 0.0, 32.0, 32.0), 0.0, gradient);
        let mut pixels = PixelBuffer::new(32, 32).expect("small test buffer");
        SoftwareRenderer
            .render(&list, &mut pixels)
            .expect("valid gradient");
        let center = pixels.get(16, 16).expect("in bounds");
        let corner = pixels.get(0, 0).expect("in bounds");
        assert!(center.red > 240, "center is bright: {center:?}");
        assert!(corner.red < 25, "corner is dark: {corner:?}");
    }

    #[test]
    fn gradient_alpha_blends_over_the_destination() {
        let gradient = Gradient::linear(
            0.0,
            vec![
                GradientStop::new(0.0, Color::rgba(1.0, 0.0, 0.0, 0.0)),
                GradientStop::new(1.0, Color::rgba(1.0, 0.0, 0.0, 1.0)),
            ],
        );
        let list = gradient_list(test_rect(0.0, 0.0, 8.0, 1.0), 0.0, gradient);
        let mut pixels = PixelBuffer::new(8, 1).expect("small test buffer");
        for x in 0..8 {
            *pixels.get_mut(x, 0).expect("in bounds") = Pixel::rgba(255, 255, 255, 255);
        }
        SoftwareRenderer
            .render(&list, &mut pixels)
            .expect("valid gradient");
        let left = pixels.get(0, 0).expect("in bounds");
        let right = pixels.get(7, 0).expect("in bounds");
        // Pixel centers sit half a pixel inside the rect, so the ends are not
        // exactly t=0 and t=1; allow for that small offset.
        assert!(
            left.green > 230,
            "transparent end stays mostly white: {left:?}"
        );
        assert!(
            right.red > 240 && right.green < 25,
            "opaque end is red: {right:?}"
        );
    }

    #[test]
    fn rounded_gradient_corners_stay_empty() {
        let list = gradient_list(test_rect(0.0, 0.0, 16.0, 16.0), 8.0, red_blue_gradient(0.0));
        let mut pixels = PixelBuffer::new(16, 16).expect("small test buffer");
        SoftwareRenderer
            .render(&list, &mut pixels)
            .expect("valid gradient");
        assert_eq!(pixels.get(0, 0).expect("in bounds").alpha, 0);
        assert_eq!(pixels.get(8, 8).expect("in bounds").alpha, 255);
    }

    #[test]
    fn gradient_respects_transform_and_clip() {
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            paint.translate(Point::new(10.0, 5.0));
            paint.with_clip(test_rect(2.0, 0.0, 14.0, 8.0), |context| {
                context.fill_gradient(test_rect(0.0, 0.0, 16.0, 8.0), red_blue_gradient(0.0));
            });
        }
        let mut pixels = PixelBuffer::new(32, 16).expect("small test buffer");
        SoftwareRenderer
            .render(&list, &mut pixels)
            .expect("valid gradient");
        // The clip starts at local x=2, so physical x=12 is the first painted
        // column; everything left of it stays untouched.
        assert_eq!(pixels.get(11, 9).expect("in bounds").alpha, 0);
        let first = pixels.get(12, 9).expect("in bounds");
        assert!(first.red > 200, "clipped left edge is still red: {first:?}");
        let far = pixels.get(25, 9).expect("in bounds");
        assert!(far.blue > 240, "right edge is blue: {far:?}");
        assert_eq!(pixels.get(27, 9).expect("in bounds").alpha, 0);
    }

    #[test]
    fn gradient_shades_correctly_at_scale_factor_two() {
        let list = gradient_list(test_rect(0.0, 0.0, 64.0, 16.0), 0.0, red_blue_gradient(0.0));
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
    fn scanline_gradient_matches_a_per_pixel_reference() {
        let rect = test_rect(0.0, 0.0, 24.0, 18.0);
        let gradient = red_blue_gradient(33.0);
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            paint.translate(Point::new(2.0, 1.0));
            paint.fill_rounded_gradient(rect, 4.0, gradient.clone());
        }

        let mut fast = PixelBuffer::new(28, 21).expect("small test buffer");
        SoftwareRenderer
            .render(&list, &mut fast)
            .expect("valid gradient");

        // Naive reference: evaluate every pixel center independently.
        let mut reference = PixelBuffer::new(28, 21).expect("small test buffer");
        let transform = Affine::translate(2.0, 1.0);
        let inverse = transform.inverse().expect("invertible");
        for y in 0..21 {
            for x in 0..28 {
                let center = super::logical_pixel_center(x, y, 1.0);
                let local = inverse.transform_point(center);
                if super::contains_rounded_rect(rect, 4.0, local) {
                    super::blend_pixel(&mut reference, x, y, gradient.sample(rect, local), 1.0);
                }
            }
        }
        for y in 0..21 {
            for x in 0..28 {
                let actual = fast.get(x, y).expect("in bounds");
                let expected = reference.get(x, y).expect("in bounds");
                for (a, e) in [
                    (actual.red, expected.red),
                    (actual.green, expected.green),
                    (actual.blue, expected.blue),
                    (actual.alpha, expected.alpha),
                ] {
                    assert!(
                        a.abs_diff(e) <= 1,
                        "pixel ({x}, {y}) diverged: {actual:?} vs {expected:?}"
                    );
                }
            }
        }
    }

    fn record_fill(
        paint: &mut PaintContext<'_>,
        shape: Rect,
        radius: f32,
        rounded: bool,
        color: Color,
    ) {
        if rounded {
            paint.fill_rounded_rect(shape, radius, color);
        } else {
            paint.fill_rect(shape, color);
        }
    }

    fn record_stroke(
        paint: &mut PaintContext<'_>,
        shape: Rect,
        radius: f32,
        rounded: bool,
        color: Color,
    ) {
        // Sweep thin to thick strokes, including ones wider than the shape so
        // the hollow core collapses and the ring becomes a solid blob.
        let width = 0.5 + radius.max(1.0) * 0.75;
        if rounded {
            paint.stroke_rounded_rect(shape, radius, width, color);
        } else {
            paint.stroke_rect(shape, width, color);
        }
    }

    fn as_test_coordinate(value: u32) -> f32 {
        #[allow(clippy::cast_precision_loss)]
        {
            value as f32
        }
    }

    #[test]
    fn rasterizes_rounded_rectangles_and_borders() {
        let mut list = DisplayList::new();
        let mut paint = PaintContext::new(&mut list);
        paint.fill_rounded_rect(rect(0.0, 0.0, 6.0, 6.0), 2.0, Color::WHITE);
        paint.stroke_rect(rect(1.5, 1.5, 3.0, 3.0), 1.0, Color::BLACK);
        let mut pixels = PixelBuffer::new(6, 6).expect("small test buffer");

        SoftwareRenderer
            .render(&list, &mut pixels)
            .expect("valid display list");

        assert_eq!(pixels.get(0, 0), Some(Pixel::TRANSPARENT));
        assert_eq!(pixels.get(1, 1), Some(Pixel::rgba(0, 0, 0, 255)));
        assert_eq!(pixels.get(3, 3), Some(Pixel::rgba(255, 255, 255, 255)));
    }

    #[test]
    fn rounded_rect_containment_accepts_unrepresentable_half_widths() {
        // `origin + radius` can land just past `right - radius` after f32
        // rounding; the clamp must not panic for shapes that are still valid.
        let shape = rect(0.1, 0.1, 0.01, 0.01);
        let radius = 0.005;
        let point = Point::new(0.105, 0.105);

        assert!(super::contains_rounded_rect(shape, radius, point));
    }

    #[test]
    fn renders_soft_shadows_with_a_falloff() {
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).draw_shadow(rect(3.0, 3.0, 4.0, 4.0), 1.0, 3.0, Color::BLACK);
        let mut pixels = PixelBuffer::new(12, 12).expect("small test buffer");

        SoftwareRenderer
            .render(&list, &mut pixels)
            .expect("valid shadow display list");

        let inside = pixels.get(5, 5).expect("pixel inside the shadow");
        assert_eq!(inside.alpha, 255);
        let edge = pixels.get(1, 5).expect("pixel in the falloff");
        assert!(edge.alpha > 0 && edge.alpha < 255);
        assert_eq!(
            pixels.get(11, 11).expect("pixel outside the shadow"),
            Pixel::TRANSPARENT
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

    #[test]
    fn scales_and_rasterizes_images() {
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
        let mut pixels = PixelBuffer::new(4, 1).expect("small test buffer");

        SoftwareRenderer
            .render(&list, &mut pixels)
            .expect("valid image display list");

        assert_eq!(pixels.get(0, 0), Some(Pixel::rgba(255, 0, 0, 255)));
        assert_eq!(pixels.get(1, 0), Some(Pixel::rgba(255, 0, 0, 255)));
        assert_eq!(pixels.get(2, 0), Some(Pixel::rgba(0, 0, 255, 255)));
        assert_eq!(pixels.get(3, 0), Some(Pixel::rgba(0, 0, 255, 255)));
    }

    #[test]
    fn rasterizes_text_under_the_active_transform_and_clip() {
        let layout = FontdueTextShaper::ubuntu_light().layout(
            "T",
            &TextStyle::new(20.0, Color::BLACK),
            None,
        );
        let mut list = DisplayList::new();
        let mut paint = PaintContext::new(&mut list);
        paint.with_clip(rect(5.0, 0.0, 5.0, 24.0), |context| {
            context.translate(Point::new(4.0, 0.0));
            context.draw_text(layout, Point::new(1.0, 1.0));
        });
        let mut pixels = PixelBuffer::new(24, 24).expect("small test buffer");

        SoftwareRenderer
            .render(&list, &mut pixels)
            .expect("valid text display list");

        assert!(pixels.pixels().iter().any(|pixel| pixel.alpha > 0));
        assert!(pixels.pixels().as_chunks::<24>().0.iter().all(|row| {
            row[..5].iter().all(|pixel| pixel.alpha == 0)
                && row[10..].iter().all(|pixel| pixel.alpha == 0)
        }));
    }

    #[test]
    #[cfg(feature = "cubex")]
    fn renders_a_cubex_scene_through_the_software_fallback() {
        let mut scene =
            cubex::Scene::new().with_background(cubex::Color::from_srgb8(10, 20, 30, 255));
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
            Rect::new(Point::ZERO, Size::new(24.0, 24.0).expect("valid size")),
        );
        let mut pixels = PixelBuffer::new(24, 24).expect("small test buffer");

        SoftwareRenderer
            .render(&list, &mut pixels)
            .expect("valid scene display list");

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
    fn layer_opacity_fades_a_fill_over_a_known_background() {
        let mut list = DisplayList::new();
        let mut paint = PaintContext::new(&mut list);
        paint.fill_rect(rect(0.0, 0.0, 1.0, 1.0), Color::WHITE);
        paint.with_opacity(0.5, |context| {
            context.fill_rect(rect(0.0, 0.0, 1.0, 1.0), Color::BLACK);
        });
        let mut pixels = PixelBuffer::new(1, 1).expect("small test buffer");

        SoftwareRenderer
            .render(&list, &mut pixels)
            .expect("valid display list");

        // Half-alpha black over white lands halfway between the two.
        assert_eq!(pixels.get(0, 0), Some(Pixel::rgba(127, 127, 127, 255)));
    }

    #[test]
    fn nested_layer_opacity_multiplies() {
        let mut list = DisplayList::new();
        let mut paint = PaintContext::new(&mut list);
        paint.fill_rect(rect(0.0, 0.0, 1.0, 1.0), Color::WHITE);
        paint.with_opacity(0.5, |outer| {
            outer.with_opacity(0.5, |inner| {
                inner.fill_rect(rect(0.0, 0.0, 1.0, 1.0), Color::BLACK);
            });
        });
        let mut pixels = PixelBuffer::new(1, 1).expect("small test buffer");

        SoftwareRenderer
            .render(&list, &mut pixels)
            .expect("valid display list");

        // 0.5 * 0.5 == 0.25 alpha black over white.
        assert_eq!(pixels.get(0, 0), Some(Pixel::rgba(191, 191, 191, 255)));
    }

    #[test]
    fn save_and_restore_isolate_the_layer_opacity() {
        let mut list = DisplayList::new();
        let mut paint = PaintContext::new(&mut list);
        paint.fill_rect(rect(0.0, 0.0, 3.0, 1.0), Color::WHITE);
        paint.save();
        paint.with_opacity(0.5, |context| {
            context.fill_rect(rect(0.0, 0.0, 1.0, 1.0), Color::BLACK);
            // The restore returns to the opacity captured by the save, even
            // though the opacity scope is still open.
            context.restore();
            context.fill_rect(rect(1.0, 0.0, 1.0, 1.0), Color::BLACK);
        });
        paint.fill_rect(rect(2.0, 0.0, 1.0, 1.0), Color::BLACK);
        let mut pixels = PixelBuffer::new(3, 1).expect("small test buffer");

        SoftwareRenderer
            .render(&list, &mut pixels)
            .expect("valid display list");

        assert_eq!(pixels.get(0, 0), Some(Pixel::rgba(127, 127, 127, 255)));
        assert_eq!(pixels.get(1, 0), Some(Pixel::rgba(0, 0, 0, 255)));
        assert_eq!(pixels.get(2, 0), Some(Pixel::rgba(0, 0, 0, 255)));
    }

    #[test]
    fn zero_layer_opacity_paints_nothing() {
        let mut list = DisplayList::new();
        let mut paint = PaintContext::new(&mut list);
        paint.fill_rect(rect(0.0, 0.0, 2.0, 2.0), Color::WHITE);
        paint.push_opacity(0.0);
        paint.fill_rect(rect(0.0, 0.0, 2.0, 2.0), Color::BLACK);
        paint.pop_opacity();
        let mut pixels = PixelBuffer::new(2, 2).expect("small test buffer");

        SoftwareRenderer
            .render(&list, &mut pixels)
            .expect("valid display list");

        assert!(
            pixels
                .pixels()
                .iter()
                .all(|pixel| *pixel == Pixel::rgba(255, 255, 255, 255))
        );
    }

    #[test]
    fn clamps_out_of_range_layer_opacity() {
        let mut list = DisplayList::new();
        let mut paint = PaintContext::new(&mut list);
        paint.push_opacity(2.0);
        paint.fill_rect(rect(0.0, 0.0, 1.0, 1.0), Color::BLACK);
        paint.pop_opacity();
        paint.push_opacity(-1.0);
        paint.fill_rect(rect(0.0, 0.0, 1.0, 1.0), Color::WHITE);
        paint.pop_opacity();
        let mut pixels = PixelBuffer::new(1, 1).expect("small test buffer");

        SoftwareRenderer
            .render(&list, &mut pixels)
            .expect("valid display list");

        assert_eq!(pixels.get(0, 0), Some(Pixel::rgba(0, 0, 0, 255)));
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
    fn layer_opacity_fades_a_raster_image() {
        let image = RasterImage::new(1, 1, vec![0, 0, 0, 255]).expect("valid RGBA image");
        let mut list = DisplayList::new();
        let mut paint = PaintContext::new(&mut list);
        paint.fill_rect(rect(0.0, 0.0, 1.0, 1.0), Color::WHITE);
        paint.with_opacity(0.5, |context| {
            context.draw_image(image, rect(0.0, 0.0, 1.0, 1.0));
        });
        let mut pixels = PixelBuffer::new(1, 1).expect("small test buffer");

        SoftwareRenderer
            .render(&list, &mut pixels)
            .expect("valid display list");

        assert_eq!(pixels.get(0, 0), Some(Pixel::rgba(127, 127, 127, 255)));
    }

    #[test]
    fn layer_opacity_fades_text_like_a_half_alpha_color() {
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
        let mut half_list = DisplayList::new();
        PaintContext::new(&mut half_list).draw_text(half, Point::ZERO);
        let mut faded = PixelBuffer::new(64, 24).expect("test buffer");
        let mut expected = PixelBuffer::new(64, 24).expect("test buffer");

        SoftwareRenderer
            .render(&faded_list, &mut faded)
            .expect("valid display list");
        SoftwareRenderer
            .render(&half_list, &mut expected)
            .expect("valid display list");

        assert_eq!(faded, expected);
        assert!(faded.pixels().iter().any(|pixel| pixel.alpha > 0));
    }
}
