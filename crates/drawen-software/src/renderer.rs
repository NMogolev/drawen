use core::fmt;

use drawen_core::{
    Affine, CornerRadii, Diagnostic, DiagnosticReporter, Point, Rect, ShapeCorners, Size,
};
use drawen_render::{DamageRegion, DisplayCommand, DisplayList, FrameDamage};

use crate::{Pixel, PixelBuffer};

/// Deterministic reference renderer for Drawen display lists.
#[derive(Debug, Default)]
pub struct SoftwareRenderer;

impl SoftwareRenderer {
    /// Counters for the pool of reusable offscreen buffers.
    ///
    /// Layers (rounded clips and group opacity) and backdrop blurs render
    /// into pooled buffers with a byte budget and LRU eviction; these
    /// counters show how much is resident and how often a frame reuses it.
    #[must_use]
    pub fn layer_cache_stats() -> LayerPoolStats {
        layer::stats()
    }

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
    /// resets the region to transparency and repaints it; the region grows to
    /// cover any backdrop blur's bounds, whose sampled pixels must be fresh.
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
        let mut regions = match damage {
            FrameDamage::Full => {
                return Self::render_commands(display_list, target, scale_factor, None);
            }
            FrameDamage::Unchanged => return Ok(()),
            FrameDamage::Region(rect) => DamageRegion::from_rect(rect),
            FrameDamage::Regions(regions) => regions,
        };
        // Expand only to cover frame-level backdrop blurs that intersect the
        // damaged region (transitively); untouched backdrops keep their
        // finished pixels in the retained target and are culled.
        display_list.expand_damage_for_backdrops(&mut regions);
        if regions.is_empty() {
            return Ok(());
        }
        // Map each logical rectangle to physical pixel bounds and coalesce any
        // pairs whose rounded physical spans overlap, so no pixel is cleared or
        // composited twice.
        let mut scissors: Vec<(u32, u32, u32, u32)> = Vec::with_capacity(regions.len());
        for &rect in regions.rects() {
            let mut span = physical_bounds(rect, Affine::IDENTITY, target, scale_factor);
            if span.0 == span.2 || span.1 == span.3 {
                continue;
            }
            let mut index = 0;
            while index < scissors.len() {
                let other = scissors[index];
                if span.0 <= other.2 && other.0 <= span.2 && span.1 <= other.3 && other.1 <= span.3
                {
                    span = (
                        span.0.min(other.0),
                        span.1.min(other.1),
                        span.2.max(other.2),
                        span.3.max(other.3),
                    );
                    scissors.swap_remove(index);
                    index = 0;
                } else {
                    index += 1;
                }
            }
            scissors.push(span);
        }
        let mut scratch = Scratch::default();
        let mut saved_states = Vec::new();
        let mut opacities = Vec::new();
        let mut layers: Vec<LayerFrame> = Vec::new();
        for (start_x, start_y, end_x, end_y) in scissors {
            for y in start_y..end_y {
                if let Some(row) = target.row_mut(y) {
                    for pixel in &mut row[start_x as usize..end_x as usize] {
                        *pixel = Pixel::TRANSPARENT;
                    }
                }
            }
            // The repaint is clipped to the exact pixels that were cleared, so
            // no translucent content composites a second time over a retained
            // pixel. Reuse the scratch and state stacks across disjoint damage
            // regions to avoid per-region allocations.
            Self::render_commands_with_scratch(
                display_list,
                target,
                scale_factor,
                Some(Scissor::exact(start_x, start_y, end_x, end_y)),
                &mut saved_states,
                &mut opacities,
                &mut layers,
                &mut scratch,
            )?;
        }
        Ok(())
    }

    fn render_commands(
        display_list: &DisplayList,
        target: &mut PixelBuffer,
        scale_factor: f32,
        damage: Option<Scissor>,
    ) -> Result<(), RenderError> {
        let mut saved_states = Vec::new();
        let mut opacities = Vec::new();
        let mut layers: Vec<LayerFrame> = Vec::new();
        let mut scratch = Scratch::default();
        Self::render_commands_with_scratch(
            display_list,
            target,
            scale_factor,
            damage,
            &mut saved_states,
            &mut opacities,
            &mut layers,
            &mut scratch,
        )
    }

    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    fn render_commands_with_scratch(
        display_list: &DisplayList,
        target: &mut PixelBuffer,
        scale_factor: f32,
        damage: Option<Scissor>,
        saved_states: &mut Vec<RenderState>,
        opacities: &mut Vec<f32>,
        layers: &mut Vec<LayerFrame>,
        scratch: &mut Scratch,
    ) -> Result<(), RenderError> {
        if !scale_factor.is_finite() || scale_factor <= 0.0 {
            return Err(RenderError::InvalidScaleFactor);
        }
        saved_states.clear();
        opacities.clear();
        layers.clear();
        let mut state = RenderState::default();
        if display_list.stats().layers > 0 || display_list.stats().backdrops > 0 {
            layer::begin_frame();
        }
        // The damage scissor as a logical rectangle with a pixel of margin.
        // Commands whose conservative bounds miss it cannot change any
        // repainted pixel.
        let damage_bounds = damage.map(|scissor| scissor.logical_outset(scale_factor));
        if let Some(scissor) = damage {
            // Renderer-owned base clip: no repainted pixel may fall outside the
            // damage region, or translucent content would composite over the
            // retained pixels a second time.
            state.clips.push(scissor);
        }

        for command in display_list.commands() {
            // Inside a layer the offscreen buffer starts empty, so every draw
            // runs; the composite is clipped to the damage region instead.
            if layers.is_empty()
                && let Some(damage) = damage_bounds
                && let Some(bounds) = command.conservative_bounds(state.transform)
                && bounds.intersection(damage).is_empty()
            {
                continue;
            }
            // A culled layer (zero opacity or an empty device rectangle) runs
            // state commands so balance errors still surface, but no draws.
            if layers.last().is_some_and(|frame| frame.culled)
                && !matches!(
                    command,
                    DisplayCommand::Save
                        | DisplayCommand::Restore
                        | DisplayCommand::Transform { .. }
                        | DisplayCommand::PushClip { .. }
                        | DisplayCommand::PushRoundedClip { .. }
                        | DisplayCommand::PushPathClip { .. }
                        | DisplayCommand::PopClip
                        | DisplayCommand::PushOpacity { .. }
                        | DisplayCommand::PopOpacity
                        | DisplayCommand::PushLayer { .. }
                        | DisplayCommand::PopLayer
                        | DisplayCommand::BackdropBlur { .. }
                )
            {
                continue;
            }
            match command {
                DisplayCommand::PushLayer {
                    bounds,
                    corners,
                    opacity,
                } => {
                    validate_rect(*bounds)?;
                    validate_corners(*corners)?;
                    if !opacity.is_finite() {
                        return Err(RenderError::NonFiniteGeometry);
                    }
                    let opacity = opacity.clamp(0.0, 1.0);
                    let outer_state = state.clone();
                    let outer_saved = std::mem::take(saved_states);
                    let outer_opacities = std::mem::take(opacities);
                    let parent_culled = layers.last().is_some_and(|frame| frame.culled);
                    let base_clip = layers
                        .last()
                        .map_or(damage.is_some(), |frame| frame.has_base_clip);
                    if opacity >= 1.0 && corners.radii == CornerRadii::ZERO {
                        // Square and fully opaque: a plain rectangular clip
                        // costs no offscreen buffer.
                        let target = current_target(layers, target);
                        state.clips.push(Scissor::from_rect(
                            *bounds,
                            state.transform,
                            scale_factor,
                            target.width(),
                            target.height(),
                        ));
                        layers.push(LayerFrame {
                            surface: None,
                            culled: parent_culled,
                            origin: (0, 0),
                            bounds: *bounds,
                            corners: *corners,
                            opacity,
                            outer_state,
                            outer_saved,
                            outer_opacities,
                            has_base_clip: base_clip,
                        });
                        continue;
                    }
                    let (start_x, start_y, end_x, end_y) = physical_bounds(
                        *bounds,
                        state.transform,
                        current_target(layers, target),
                        scale_factor,
                    );
                    let width = end_x - start_x;
                    let height = end_y - start_y;
                    let in_frame_space = layers.iter().all(|frame| frame.surface.is_none());
                    let damage_culled = in_frame_space
                        && damage.is_some_and(|damage_scissor| {
                            let (l, t, r, b) = Scissor::exact(start_x, start_y, end_x, end_y)
                                .intersect(damage_scissor)
                                .bounds();
                            l == r || t == b
                        });
                    if parent_culled || damage_culled || width == 0 || height == 0 || opacity <= 0.0
                    {
                        layers.push(LayerFrame {
                            surface: None,
                            culled: true,
                            origin: (start_x, start_y),
                            bounds: *bounds,
                            corners: *corners,
                            opacity,
                            outer_state,
                            outer_saved,
                            outer_opacities,
                            has_base_clip: false,
                        });
                        state = RenderState::default();
                        continue;
                    }
                    let (slot, buffer) = layer::acquire(width, height)?;
                    // The layer's pixel grid is the parent's grid shifted by
                    // the device origin, so the inner transform only needs a
                    // translation; rotation and scale stay baked into draws.
                    // The translation applies after the outer transform, in
                    // the parent's logical coordinates.
                    let offset = Affine::translate(
                        -(as_logical_coordinate(start_x)) / scale_factor,
                        -(as_logical_coordinate(start_y)) / scale_factor,
                    );
                    let mut clips = ClipStack::default();
                    let has_base_clip = state.clips.visible().is_some();
                    if let Some(visible) = state.clips.visible() {
                        clips.push(
                            visible
                                .translated(start_x, start_y)
                                .intersect(Scissor::exact(0, 0, width, height)),
                        );
                    }
                    let transform = state.transform.then(offset);
                    layers.push(LayerFrame {
                        surface: Some((slot, buffer)),
                        culled: false,
                        origin: (start_x, start_y),
                        bounds: *bounds,
                        corners: *corners,
                        opacity,
                        outer_state,
                        outer_saved,
                        outer_opacities,
                        has_base_clip,
                    });
                    state = RenderState {
                        transform,
                        clips,
                        opacity: 1.0,
                    };
                    continue;
                }
                DisplayCommand::PopLayer => {
                    let mut frame = layers.pop().ok_or(RenderError::UnmatchedLayerPop)?;
                    if !saved_states.is_empty() {
                        return Err(RenderError::UnmatchedSave);
                    }
                    if let Some((slot, buffer)) = frame.surface.take() {
                        {
                            let parent = current_target_mut(layers, &mut *target);
                            layer::composite(
                                parent,
                                &layer::Composite {
                                    state: &frame.outer_state,
                                    bounds: frame.bounds,
                                    corners: frame.corners,
                                    origin: frame.origin,
                                    fade: frame.opacity,
                                    buffer: &buffer,
                                    premultiplied: false,
                                },
                                scale_factor,
                                scratch,
                            )?;
                        }
                        layer::release(slot, buffer);
                    }
                    state = frame.outer_state;
                    *saved_states = frame.outer_saved;
                    *opacities = frame.outer_opacities;
                    continue;
                }
                _ => {}
            }
            let target = current_target_mut(layers, &mut *target);
            match command {
                DisplayCommand::Save => saved_states.push(state.clone()),
                DisplayCommand::Restore => {
                    state = saved_states.pop().ok_or(RenderError::UnmatchedRestore)?;
                }
                DisplayCommand::PopClip => {
                    // The damage clip is renderer-owned, and so is a layer's
                    // translated base clip; an unbalanced display list must
                    // still fail instead of popping either.
                    let base = layers
                        .last()
                        .map_or(usize::from(damage.is_some()), |frame| {
                            usize::from(frame.has_base_clip)
                        });
                    if state.clips.len() <= base {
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
                    state.clips.push(Scissor::from_rect(
                        *rect,
                        state.transform,
                        scale_factor,
                        target.width(),
                        target.height(),
                    ));
                }
                DisplayCommand::PushRoundedClip { rect, .. } => {
                    validate_rect(*rect)?;
                    state.clips.push(Scissor::from_rect(
                        *rect,
                        state.transform,
                        scale_factor,
                        target.width(),
                        target.height(),
                    ));
                }
                DisplayCommand::PushPathClip { path, .. } => {
                    if let Some(rect) = path.bounds() {
                        validate_rect(rect)?;
                        state.clips.push(Scissor::from_rect(
                            rect,
                            state.transform,
                            scale_factor,
                            target.width(),
                            target.height(),
                        ));
                    }
                }
                DisplayCommand::FillRect { rect, color } => {
                    Self::fill_shape(
                        target,
                        &state,
                        scale_factor,
                        *color,
                        Shape::fill(*rect, 0.0),
                        scratch,
                    )?;
                }
                DisplayCommand::FillRoundedRect {
                    rect,
                    corners,
                    color,
                } => {
                    Self::fill_shape(
                        target,
                        &state,
                        scale_factor,
                        *color,
                        Shape::fill(*rect, *corners),
                        scratch,
                    )?;
                }
                DisplayCommand::FillGradient {
                    rect,
                    corners,
                    gradient,
                } => {
                    Self::fill_gradient(
                        target,
                        &state,
                        scale_factor,
                        *rect,
                        *corners,
                        gradient,
                        scratch,
                    )?;
                }
                DisplayCommand::Shadow {
                    rect,
                    corners,
                    blur,
                    color,
                } => {
                    Self::fill_shape(
                        target,
                        &state,
                        scale_factor,
                        *color,
                        Shape::shadow(*rect, *corners, *blur),
                        scratch,
                    )?;
                }
                DisplayCommand::InsetShadow(shadow) => {
                    Self::fill_inset_shadow(target, &state, scale_factor, shadow)?;
                }
                DisplayCommand::StrokeRect { rect, width, color } => {
                    Self::fill_shape(
                        target,
                        &state,
                        scale_factor,
                        *color,
                        Shape::stroke(*rect, 0.0, *width),
                        scratch,
                    )?;
                }
                DisplayCommand::StrokeRoundedRect {
                    rect,
                    corners,
                    width,
                    color,
                } => {
                    Self::fill_shape(
                        target,
                        &state,
                        scale_factor,
                        *color,
                        Shape::stroke(*rect, *corners, *width),
                        scratch,
                    )?;
                }
                DisplayCommand::DrawText { layout, origin } => {
                    Self::draw_text(target, layout, *origin, &state, scale_factor)?;
                }
                DisplayCommand::DrawImage { image, destination } => {
                    Self::draw_image(target, image, *destination, &state, scale_factor)?;
                }
                DisplayCommand::DrawImageRegion {
                    image,
                    source,
                    destination,
                    filter,
                } => {
                    Self::draw_image_region(
                        target,
                        image,
                        *source,
                        *destination,
                        *filter,
                        &state,
                        scale_factor,
                    );
                }
                DisplayCommand::FillCircle {
                    center,
                    radius,
                    color,
                } => {
                    let r = radius.max(0.0);
                    if let Ok(size) = drawen_core::Size::new(r * 2.0, r * 2.0) {
                        let rect = Rect::new(Point::new(center.x - r, center.y - r), size);
                        Self::fill_shape(
                            target,
                            &state,
                            scale_factor,
                            *color,
                            Shape::fill(rect, r),
                            scratch,
                        )?;
                    }
                }
                DisplayCommand::StrokeCircle {
                    center,
                    radius,
                    stroke,
                    color,
                } => {
                    let r = radius.max(0.0);
                    if let Ok(size) = drawen_core::Size::new(r * 2.0, r * 2.0) {
                        let rect = Rect::new(Point::new(center.x - r, center.y - r), size);
                        Self::fill_shape(
                            target,
                            &state,
                            scale_factor,
                            *color,
                            Shape::stroke(rect, r, stroke.width),
                            scratch,
                        )?;
                    }
                }
                DisplayCommand::FillEllipse { rect, color } => {
                    let r = rect.size.width().min(rect.size.height()) * 0.5;
                    Self::fill_shape(
                        target,
                        &state,
                        scale_factor,
                        *color,
                        Shape::fill(*rect, r),
                        scratch,
                    )?;
                }
                DisplayCommand::StrokeEllipse {
                    rect,
                    stroke,
                    color,
                } => {
                    let r = rect.size.width().min(rect.size.height()) * 0.5;
                    Self::fill_shape(
                        target,
                        &state,
                        scale_factor,
                        *color,
                        Shape::stroke(*rect, r, stroke.width),
                        scratch,
                    )?;
                }
                DisplayCommand::DrawLine {
                    from,
                    to,
                    stroke,
                    color,
                } => {
                    Self::draw_line(target, *from, *to, stroke, *color, &state, scale_factor);
                }
                DisplayCommand::StrokeArc {
                    center,
                    radius,
                    start_angle,
                    sweep_angle,
                    stroke,
                    color,
                } => {
                    let mut path = drawen_render::Path::new();
                    path.arc(*center, *radius, *start_angle, *sweep_angle);
                    Self::stroke_path(target, &path, stroke, *color, &state, scale_factor);
                }
                DisplayCommand::FillPath { path, rule, color } => {
                    Self::fill_path(target, path, *rule, *color, &state, scale_factor);
                }
                DisplayCommand::StrokePath {
                    path,
                    stroke,
                    color,
                } => {
                    Self::stroke_path(target, path, stroke, *color, &state, scale_factor);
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
                    Self::draw_scene(target, scene, **camera, *destination, &state, scale_factor)?;
                }
                DisplayCommand::BackdropBlur {
                    bounds,
                    corners,
                    radius,
                    refraction,
                    chromatic,
                    saturation,
                    brightness,
                } => {
                    backdrop::apply(
                        target,
                        &state,
                        *bounds,
                        *corners,
                        *radius,
                        *refraction,
                        *chromatic,
                        *saturation,
                        *brightness,
                        scale_factor,
                        scratch,
                    )?;
                }
                // The layer commands are handled by the match above, which
                // always continues; they never reach the draw executor.
                DisplayCommand::PushLayer { .. } | DisplayCommand::PopLayer => {
                    unreachable!("layer commands are handled before the draw match")
                }
                // drawen-render may carry the scene variant while this build
                // opted out of cubex; the wildcard keeps the executor
                // exhaustive in every feature combination.
                #[cfg(not(feature = "cubex"))]
                #[allow(unreachable_patterns, clippy::match_wildcard_for_single_variants)]
                _ => return Err(RenderError::UnsupportedScene),
            }
        }

        if !layers.is_empty() {
            return Err(RenderError::UnmatchedLayerPush);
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
        let image =
            drawen_render::RasterImage::new(width, height, renderer.frame().pixels().to_vec())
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

/// One open `PushLayer` scope: the state to restore at its pop, and either an
/// offscreen buffer or the square-clip fast path's plain scissor.
struct LayerFrame {
    /// The pool slot and buffer of an offscreen layer; `None` for the clip
    /// fast path and for culled layers.
    surface: Option<(usize, PixelBuffer)>,
    /// True when nothing inside can paint: zero opacity, an empty device
    /// rectangle, or a culled ancestor. State commands still run.
    culled: bool,
    /// The layer buffer's top-left in the parent target's physical pixels.
    origin: (u32, u32),
    bounds: Rect,
    corners: ShapeCorners,
    opacity: f32,
    outer_state: RenderState,
    outer_saved: Vec<RenderState>,
    outer_opacities: Vec<f32>,
    /// Whether the clip stack in effect starts with a renderer-owned base
    /// clip that an unbalanced `PopClip` must not remove.
    has_base_clip: bool,
}

/// The buffer draws currently paint into: the innermost offscreen layer, or
/// the render target when no open layer owns one.
fn current_target<'a>(layers: &'a [LayerFrame], fallback: &'a PixelBuffer) -> &'a PixelBuffer {
    layers
        .iter()
        .rev()
        .find_map(|frame| frame.surface.as_ref().map(|(_, buffer)| buffer))
        .unwrap_or(fallback)
}

/// [`current_target`], mutably.
fn current_target_mut<'a>(
    layers: &'a mut [LayerFrame],
    fallback: &'a mut PixelBuffer,
) -> &'a mut PixelBuffer {
    layers
        .iter_mut()
        .rev()
        .find_map(|frame| frame.surface.as_mut().map(|(_, buffer)| buffer))
        .unwrap_or(fallback)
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
    /// A layer pop was issued without a preceding layer push.
    UnmatchedLayerPop,
    /// Rendering ended with a layer that was never popped.
    UnmatchedLayerPush,
    /// A layer could not be allocated at the requested pixel size.
    LayerTooLarge,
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
            Self::UnmatchedLayerPop => "display list popped an empty layer stack",
            Self::UnmatchedLayerPush => "display list ended with an unpopped layer",
            Self::LayerTooLarge => "software renderer could not allocate the layer buffer",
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

fn validate_corners(corners: drawen_core::ShapeCorners) -> Result<(), RenderError> {
    let radii = corners.radii;
    let radii_valid = [
        radii.top_left,
        radii.top_right,
        radii.bottom_right,
        radii.bottom_left,
    ]
    .iter()
    .all(|radius| radius.is_finite() && *radius >= 0.0);
    if radii_valid && corners.squircle.is_finite() && corners.squircle >= 2.0 {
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

/// A pixel whose centre maps to `local` in the drawn shape's coordinates.
#[derive(Clone, Copy)]
struct Sample {
    x: u32,
    y: u32,
    local: Point,
}

/// Returns row `y` of the target and the range of its pixel columns that is
/// both inside `start_x..end_x` and visible through every clip, or `None`
/// when nothing on the row can be painted.
fn visible_row<'a>(
    target: &'a mut PixelBuffer,
    state: &RenderState,
    y: u32,
    start_x: u32,
    end_x: u32,
) -> Option<(&'a mut [Pixel], u32, u32)> {
    let (clip_start, clip_end) = match state.clips.visible() {
        Some(scissor) => scissor.row(y)?,
        None => (0, target.width()),
    };
    let first = start_x.max(clip_start);
    let last = end_x.min(clip_end);
    if first >= last {
        return None;
    }
    let row = target.row_mut(y)?;
    Some((row, first, last))
}

/// The local coordinates of the pixel centres of one row, which lie on a
/// line: each pixel's centre is so many columns' worth of `step` from the
/// centre of the first column of the row.
pub(super) struct RowLine {
    /// The column whose centre `origin` is.
    first: u32,
    origin: Point,
    /// The local offset of one column to the right.
    step: Point,
    /// The local offset of one row down.
    down: Point,
}

impl RowLine {
    fn new(inverse: Affine, first: u32, y: u32, scale_factor: f32) -> Self {
        Self {
            first,
            origin: inverse.transform_point(logical_pixel_center(first, y, scale_factor)),
            step: Point::new(inverse.xx / scale_factor, inverse.xy / scale_factor),
            down: Point::new(inverse.yx / scale_factor, inverse.yy / scale_factor),
        }
    }

    /// The centre of the pixel in column `x`.
    #[inline]
    pub(super) fn at(&self, x: u32) -> Point {
        #[allow(clippy::cast_precision_loss)]
        let columns = (x - self.first) as f32;
        Point::new(
            self.origin.x + columns * self.step.x,
            self.origin.y + columns * self.step.y,
        )
    }

    /// The sample of the pixel `(x, y)` of the row.
    fn sample(&self, x: u32, y: u32) -> Sample {
        Sample {
            x,
            y,
            local: self.at(x),
        }
    }

    /// The centre of the pixel one column to the right of `local`.
    #[inline]
    pub(super) fn right(&self, local: Point) -> Point {
        Point::new(local.x + self.step.x, local.y + self.step.y)
    }

    /// The centre of the pixel one column to the left of `local`.
    #[inline]
    pub(super) fn left(&self, local: Point) -> Point {
        Point::new(local.x - self.step.x, local.y - self.step.y)
    }

    /// The centre of the pixel one row below `local`.
    #[inline]
    pub(super) fn below(&self, local: Point) -> Point {
        Point::new(local.x + self.down.x, local.y + self.down.y)
    }

    /// The centre of the pixel one row above `local`.
    #[inline]
    pub(super) fn above(&self, local: Point) -> Point {
        Point::new(local.x - self.down.x, local.y - self.down.y)
    }
}

/// Calls `shade` with every row of the pixels inside `bounds` that is visible
/// through every clip, its index, the line of its pixel centres, and the range
/// of its visible columns.
fn visible_rows(
    target: &mut PixelBuffer,
    state: &RenderState,
    bounds: (u32, u32, u32, u32),
    inverse: Affine,
    scale_factor: f32,
    shade: &mut impl FnMut(&mut [Pixel], u32, &RowLine, u32, u32),
) {
    let (start_x, start_y, end_x, end_y) = bounds;
    for y in start_y..end_y {
        let Some((row, first, last)) = visible_row(target, state, y, start_x, end_x) else {
            continue;
        };
        let line = RowLine::new(inverse, first, y, scale_factor);
        shade(row, y, &line, first, last);
    }
}

/// Calls `shade` for every pixel whose centre lies on the transformed `quad`
/// and is visible through every clip.
fn shade_quad(
    target: &mut PixelBuffer,
    state: &RenderState,
    quad: &Rect,
    inverse: Affine,
    scale_factor: f32,
    shade: &mut impl FnMut(&mut Pixel, Sample),
) {
    let bounds = physical_bounds(*quad, state.transform, target, scale_factor);
    visible_rows(
        target,
        state,
        bounds,
        inverse,
        scale_factor,
        &mut |row, y, line, first, last| {
            for x in first..last {
                let local = line.at(x);
                if quad.contains(local) {
                    shade(&mut row[x as usize], Sample { x, y, local });
                }
            }
        },
    );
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

fn component(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn as_logical_coordinate(value: u32) -> f32 {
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

mod backdrop;
mod layer;
mod quad;
mod scissor;
mod shape;
mod vector;

#[cfg(test)]
mod tests;

pub use layer::LayerPoolStats;
use scissor::{ClipStack, Scissor};
use shape::{Scratch, Shape};
