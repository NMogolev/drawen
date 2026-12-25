//! CPU preparation: display list → clip-space vertices and scissored draws.
//!
//! This is the port of drawen-wgpu's `PreparedFrame`. Geometry, validation,
//! clipping, and damage culling follow the same rules so both executors
//! rasterize identical pixels. Shapes, text, images, and external textures
//! interleave in display list order through [`PreparedOperation`]; scenes
//! arrive in a later milestone.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::sync::Arc;

use drawen_core::{Affine, Color, CornerRadii, Point, Rect, ShapeCorners};
use drawen_render::{
    DisplayCommand, DisplayList, Gradient, GradientKind, RasterImage, TextLayout, TextureId,
    backdrop_passes, compose_text_bitmap,
};

use crate::error::{Error, Result};
use crate::text_bitmap::{TextBitmapCache, TextBitmapKey};

/// One shape vertex, laid out exactly like the wgpu executor's `ShapeVertex`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct ShapeVertex {
    pub position: [f32; 2],
    pub local_position: [f32; 2],
    pub size: [f32; 2],
    /// Corner radii in screen order: top-left, top-right, bottom-right,
    /// bottom-left.
    pub radii: [f32; 4],
    /// The Lp exponent of the corner curve; 2 is a circular arc.
    pub squircle: f32,
    pub stroke_width: f32,
    pub color: [f32; 4],
    pub blur: f32,
}

/// A scissored range of shape vertices, merged with neighbours when possible.
#[derive(Clone)]
pub(crate) struct ShapeDraw {
    pub vertices: Range<u32>,
    pub scissor: Scissor,
}

/// One textured-quad vertex, laid out exactly like the wgpu executor's
/// `TextVertex` (shared by text, images, and external-texture quads).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct QuadVertex {
    pub position: [f32; 2],
    pub uv: [f32; 2],
    /// Layer opacity multiplied into the sampled alpha in the fragment stage,
    /// so faded text reuses the opacity-free cached bitmap.
    pub opacity: f32,
}

/// One gradient vertex, laid out exactly like the wgpu executor's
/// `GradientVertex`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct GradientVertex {
    pub position: [f32; 2],
    pub local_position: [f32; 2],
    pub size: [f32; 2],
    /// Corner radii in screen order: top-left, top-right, bottom-right,
    /// bottom-left.
    pub radii: [f32; 4],
    /// The Lp exponent of the corner curve; 2 is a circular arc.
    pub squircle: f32,
    /// dx, dy, `half_extent`, kind (0 = linear, 1 = radial).
    pub axis: [f32; 4],
    /// cx, cy, `radius_px`, unused.
    pub radial: [f32; 4],
    /// Layer opacity multiplied into the sampled ramp alpha.
    pub opacity: f32,
}

/// One corner of a layer composite quad: the destination in the parent
/// target, the sample position in the layer texture, and the rounded clip
/// the fragment shader measures its coverage against. Laid out exactly like
/// the wgpu executor's `LayerVertex`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct LayerVertex {
    pub position: [f32; 2],
    pub uv: [f32; 2],
    pub local_position: [f32; 2],
    pub size: [f32; 2],
    /// Corner radii in screen order: top-left, top-right, bottom-right,
    /// bottom-left.
    pub radii: [f32; 4],
    /// The Lp exponent of the corner curve; 2 is a circular arc.
    pub squircle: f32,
    /// Layer opacity times the opacity in effect at the push.
    pub opacity: f32,
    /// Liquid-glass parameters in logical pixels: `[refraction, chromatic]`.
    pub glass: [f32; 2],
}

/// One full-screen quad of a backdrop blur chain: the capture blit or a
/// Kawase down/up pass. Laid out exactly like the wgpu executor's
/// `BackdropVertex`; `texel_size` is one texel of the sampled source in uv
/// units, constant across the quad.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct BackdropVertex {
    pub position: [f32; 2],
    pub uv: [f32; 2],
    pub texel_size: [f32; 2],
}

/// A raster image drawn as a textured quad, kept shared so repainting an
/// unchanged image does not copy its pixels.
#[derive(Clone)]
pub(crate) struct PreparedImage {
    pub image: Arc<RasterImage>,
    pub vertices: [QuadVertex; 6],
    pub scissor: Scissor,
}

/// A gradient fill drawn as one quad whose fragment shader computes the
/// gradient coordinate and samples the cached stop-list ramp.
#[derive(Clone)]
pub(crate) struct PreparedGradient {
    /// The 256x1 stop-list ramp sampled by the gradient shader.
    pub ramp: Arc<RasterImage>,
    pub vertices: [GradientVertex; 6],
    pub scissor: Scissor,
}

/// A text run drawn as a textured quad sampling the glyph atlas. The composed
/// bitmap is shared so an unchanged run is neither recomposed nor re-uploaded.
#[derive(Clone)]
pub(crate) struct PreparedText {
    /// Layout identity, color, and scale — the atlas placement key. Equal keys
    /// mean identical pixels, so an atlas hit never re-uploads.
    pub key: TextBitmapKey,
    pub width: u32,
    pub height: u32,
    pub pixels: Arc<[u8]>,
    pub vertices: [QuadVertex; 6],
    pub scissor: Scissor,
}

/// An external texture drawn as a textured quad. The pixels live in a texture
/// registered with the renderer; preparation only records where to sample it.
#[derive(Clone)]
pub(crate) struct PreparedTexture {
    pub texture: TextureId,
    pub vertices: [QuadVertex; 6],
    pub scissor: Scissor,
}

/// One recorded `PushLayer` scope: everything the encoder needs to switch
/// targets, composite the finished layer, and restore the parent state.
#[derive(Clone)]
pub(crate) struct PreparedLayer {
    pub bounds: Rect,
    pub corners: ShapeCorners,
    pub opacity: f32,
    /// The layer target's top-left in the parent target's physical pixels.
    pub origin: (u32, u32),
    pub width: u32,
    pub height: u32,
    /// False for the square, fully opaque fast path: a plain clip, no
    /// offscreen target and no operations in the stream.
    pub offscreen: bool,
    /// True when nothing inside can paint: zero opacity, an empty device
    /// rectangle, or a culled ancestor. State commands still record.
    pub culled: bool,
    /// Pool index, assigned before encoding.
    pub target: usize,
    pub composite_vertices: Range<u32>,
    pub composite_scissor: Scissor,
    outer_state: RenderState,
    outer_saved: Vec<RenderState>,
    outer_opacities: Vec<f32>,
    /// Parent target dimensions, restored at the pop so the composite quad
    /// is baked into the parent's NDC space.
    outer_target: (u32, u32),
}

/// One recorded `BackdropBlur`: everything the encoder needs to capture the
/// parent's pixels, run the Kawase chain, and composite the result back.
/// Unlike a layer this isolates no state, so nothing is saved or restored.
#[derive(Clone)]
pub(crate) struct PreparedBackdrop {
    /// Kawase iterations; the chain holds `passes + 1` targets.
    pub passes: usize,
    /// Capture size first, then each halved size. The up chain renders back
    /// into these same targets, overwriting buffers the down chain consumed.
    pub sizes: Vec<(u32, u32)>,
    /// Pool indices, one per size, assigned before encoding.
    pub targets: Vec<usize>,
    /// Full-screen quads in the backdrop vertex buffer: the capture first,
    /// then `passes` downsamples and `passes` upsamples.
    pub quads: Vec<Range<u32>>,
    /// The composite quad lives in the layer vertex buffer and rides the
    /// layer pipeline, exactly like a finished layer.
    pub composite_vertices: Range<u32>,
    pub composite_scissor: Scissor,
    /// True when nothing can paint: an empty device rectangle, zero opacity,
    /// or a culled ancestor. No operation reaches the stream.
    pub culled: bool,
}

/// One paint operation in display-list order. Shapes reference the shape
/// vertex buffer; text, images, and external textures index
/// [`PreparedFrame::texts`] / [`PreparedFrame::images`] /
/// [`PreparedFrame::textures`] and reference the shared quad vertex buffer.
/// `BeginLayer`/`EndLayer` index [`PreparedFrame::layers`] and switch the
/// render target; the composite quad references the layer vertex buffer.
/// `Backdrop` indexes [`PreparedFrame::backdrops`] and blurs in place.
#[derive(Clone)]
pub(crate) enum PreparedOperation {
    Shape(ShapeDraw),
    Text(usize),
    Image(usize),
    Gradient(usize),
    Texture(usize),
    BeginLayer(usize),
    EndLayer(usize),
    /// Captures, blurs, and composites `backdrops[index]` in place, then
    /// resumes the same target with its pixels intact.
    Backdrop(usize),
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
            transform: Affine::IDENTITY,
            clips: ClipStack::default(),
            opacity: 1.0,
        }
    }
}

#[derive(Clone, Copy)]
struct Clip {
    rect: Rect,
    transform: Affine,
}

/// Persistent clip stack shared between saved states.
///
/// `Save` snapshots the whole render state, so a copying clip vector made
/// nested saves quadratic in clip depth. Here a snapshot only clones one
/// `Arc`, matching the wgpu executor.
#[derive(Clone, Default)]
struct ClipStack {
    top: Option<Arc<ClipNode>>,
}

struct ClipNode {
    clip: Clip,
    parent: Option<Arc<ClipNode>>,
}

impl ClipStack {
    fn push(&mut self, clip: Clip) {
        self.top = Some(Arc::new(ClipNode {
            clip,
            parent: self.top.take(),
        }));
    }

    fn pop(&mut self) -> Option<Clip> {
        let top = self.top.take()?;
        self.top.clone_from(&top.parent);
        Some(top.clip)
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

/// A device-pixel rectangle used for scissoring and damage.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Scissor {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Scissor {
    pub const fn full(width: u32, height: u32) -> Self {
        Self {
            x: 0,
            y: 0,
            width,
            height,
        }
    }

    pub fn from_rect(
        rect: Rect,
        transform: Affine,
        scale_factor: f32,
        width: u32,
        height: u32,
    ) -> Self {
        let points = [
            rect.origin,
            Point::new(rect.right(), rect.origin.y),
            Point::new(rect.origin.x, rect.bottom()),
            Point::new(rect.right(), rect.bottom()),
        ]
        .map(|point| transform.transform_point(point));
        let min_x = points
            .iter()
            .map(|point| point.x)
            .fold(f32::INFINITY, f32::min)
            * scale_factor;
        let min_y = points
            .iter()
            .map(|point| point.y)
            .fold(f32::INFINITY, f32::min)
            * scale_factor;
        let max_x = points
            .iter()
            .map(|point| point.x)
            .fold(f32::NEG_INFINITY, f32::max)
            * scale_factor;
        let max_y = points
            .iter()
            .map(|point| point.y)
            .fold(f32::NEG_INFINITY, f32::max)
            * scale_factor;
        let left = clamp_pixel(min_x.floor(), width);
        let top = clamp_pixel(min_y.floor(), height);
        let right = clamp_pixel(max_x.ceil(), width);
        let bottom = clamp_pixel(max_y.ceil(), height);
        Self {
            x: left,
            y: top,
            width: right.saturating_sub(left),
            height: bottom.saturating_sub(top),
        }
    }

    pub fn intersect(self, other: Self) -> Self {
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = self
            .x
            .saturating_add(self.width)
            .min(other.x.saturating_add(other.width));
        let bottom = self
            .y
            .saturating_add(self.height)
            .min(other.y.saturating_add(other.height));
        Self {
            x: left,
            y: top,
            width: right.saturating_sub(left),
            height: bottom.saturating_sub(top),
        }
    }

    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }
}

/// Reusable per-frame CPU buffers: vertices, operations, and paint state.
pub(crate) struct PreparedFrame {
    width: u32,
    height: u32,
    scale_factor: f32,
    pub shape_vertices: Vec<ShapeVertex>,
    pub quad_vertices: Vec<QuadVertex>,
    pub gradient_vertices: Vec<GradientVertex>,
    pub operations: Vec<PreparedOperation>,
    pub texts: Vec<PreparedText>,
    pub images: Vec<PreparedImage>,
    pub gradients: Vec<PreparedGradient>,
    // Ramp textures persist across frames: an unchanged background keeps its
    // `Arc<Gradient>` identity, so its stop list is rasterized only once.
    pub gradient_ramps: GradientRampCache,
    pub textures: Vec<PreparedTexture>,
    state: RenderState,
    saved_states: Vec<RenderState>,
    opacities: Vec<f32>,
    /// Dimensions of the target draws currently record into: the frame, or
    /// the innermost open offscreen layer. `ndc` and `scissor` bake against
    /// these, so layer content lands in the layer's pixel grid.
    target_width: u32,
    target_height: u32,
    pub layers: Vec<PreparedLayer>,
    layer_stack: Vec<usize>,
    pub layer_vertices: Vec<LayerVertex>,
    pub backdrops: Vec<PreparedBackdrop>,
    pub backdrop_vertices: Vec<BackdropVertex>,
    pub max_texture_dimension_2d: u32,
}

impl PreparedFrame {
    pub fn new() -> Self {
        Self {
            width: 0,
            height: 0,
            scale_factor: 1.0,
            shape_vertices: Vec::new(),
            quad_vertices: Vec::new(),
            gradient_vertices: Vec::new(),
            operations: Vec::new(),
            texts: Vec::new(),
            images: Vec::new(),
            gradients: Vec::new(),
            gradient_ramps: GradientRampCache::default(),
            textures: Vec::new(),
            state: RenderState::default(),
            saved_states: Vec::new(),
            opacities: Vec::new(),
            target_width: 0,
            target_height: 0,
            layers: Vec::new(),
            layer_stack: Vec::new(),
            layer_vertices: Vec::new(),
            backdrops: Vec::new(),
            backdrop_vertices: Vec::new(),
            max_texture_dimension_2d: u32::MAX,
        }
    }

    /// Clears the frame for reuse at a new size, keeping every allocation.
    pub fn reset(&mut self, width: u32, height: u32, scale_factor: f32) {
        self.width = width;
        self.height = height;
        self.scale_factor = scale_factor;
        self.shape_vertices.clear();
        self.quad_vertices.clear();
        self.gradient_vertices.clear();
        self.operations.clear();
        self.texts.clear();
        self.images.clear();
        self.gradients.clear();
        self.textures.clear();
        self.state = RenderState::default();
        self.saved_states.clear();
        self.opacities.clear();
        self.target_width = width;
        self.target_height = height;
        self.layers.clear();
        self.layer_stack.clear();
        self.layer_vertices.clear();
        self.backdrops.clear();
        self.backdrop_vertices.clear();
    }

    /// Records the display list, culling draws outside `damage` when given.
    #[allow(clippy::too_many_lines)]
    pub fn record(
        &mut self,
        display_list: &DisplayList,
        damage: Option<Rect>,
        text_bitmaps: &mut TextBitmapCache,
    ) -> Result<()> {
        for command in display_list.commands() {
            // Commands whose conservative bounds miss the damage region cannot
            // change any repainted pixel, so skip their vertex generation.
            // State commands always run. Inside a layer the offscreen target
            // starts empty, so every draw runs; the composite is clipped to
            // the damage region instead.
            if self.layer_stack.is_empty()
                && let Some(damage) = damage
                && let Some(bounds) = command.conservative_bounds(self.state.transform)
                && bounds.intersection(damage).is_empty()
            {
                continue;
            }
            // A culled layer runs state commands so balance errors still
            // surface, but records no draws.
            if self
                .layer_stack
                .last()
                .is_some_and(|&index| self.layers[index].culled)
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
                DisplayCommand::Save => self.saved_states.push(self.state.clone()),
                DisplayCommand::Restore => {
                    self.state = self.saved_states.pop().ok_or(Error::UnmatchedRestore)?;
                }
                DisplayCommand::PopClip => {
                    self.state.clips.pop().ok_or(Error::UnmatchedClipPop)?;
                }
                DisplayCommand::PushOpacity { opacity } => {
                    if !opacity.is_finite() {
                        return Err(Error::NonFiniteGeometry);
                    }
                    self.opacities.push(self.state.opacity);
                    self.state.opacity *= opacity.clamp(0.0, 1.0);
                }
                DisplayCommand::PopOpacity => {
                    self.state.opacity = self.opacities.pop().ok_or(Error::UnmatchedOpacityPop)?;
                }
                DisplayCommand::PushLayer {
                    bounds,
                    corners,
                    opacity,
                } => self.push_layer(*bounds, *corners, *opacity)?,
                DisplayCommand::PopLayer => self.pop_layer()?,
                DisplayCommand::BackdropBlur {
                    bounds,
                    corners,
                    radius,
                    refraction,
                    chromatic,
                } => self.backdrop_blur(*bounds, *corners, *radius, *refraction, *chromatic)?,
                DisplayCommand::Transform { transform } => {
                    if !transform.is_finite() {
                        return Err(Error::NonFiniteGeometry);
                    }
                    self.state.transform = self.state.transform.then(*transform);
                }
                DisplayCommand::PushClip { rect } => {
                    validate_rect(*rect)?;
                    self.state.clips.push(Clip {
                        rect: *rect,
                        transform: self.state.transform,
                    });
                }
                DisplayCommand::PushRoundedClip { rect, .. } => {
                    validate_rect(*rect)?;
                    self.state.clips.push(Clip {
                        rect: *rect,
                        transform: self.state.transform,
                    });
                }
                DisplayCommand::PushPathClip { path, .. } => {
                    if let Some(rect) = path.bounds() {
                        validate_rect(rect)?;
                        self.state.clips.push(Clip {
                            rect,
                            transform: self.state.transform,
                        });
                    }
                }
                DisplayCommand::FillRect { rect, color } => {
                    self.add_shape(*rect, ShapeCorners::uniform(0.0), 0.0, 0.0, *color)?;
                }
                DisplayCommand::FillRoundedRect {
                    rect,
                    corners,
                    color,
                } => {
                    self.add_shape(*rect, *corners, 0.0, 0.0, *color)?;
                }
                DisplayCommand::Shadow {
                    rect,
                    corners,
                    blur,
                    color,
                } => {
                    self.add_shape(*rect, *corners, 0.0, *blur, *color)?;
                }
                DisplayCommand::FillGradient {
                    rect,
                    corners,
                    gradient,
                } => {
                    self.add_gradient(*rect, *corners, gradient)?;
                }
                DisplayCommand::StrokeRect { rect, width, color } => {
                    self.add_shape(*rect, ShapeCorners::uniform(0.0), *width, 0.0, *color)?;
                }
                DisplayCommand::StrokeRoundedRect {
                    rect,
                    corners,
                    width,
                    color,
                } => {
                    self.add_shape(*rect, *corners, *width, 0.0, *color)?;
                }
                DisplayCommand::DrawText { layout, origin } => {
                    self.add_text(layout, *origin, text_bitmaps)?;
                }
                DisplayCommand::DrawImage { image, destination } => {
                    self.add_image(Arc::clone(image), *destination)?;
                }
                DisplayCommand::DrawImageRegion {
                    image, destination, ..
                } => {
                    self.add_image(Arc::clone(image), *destination)?;
                }
                DisplayCommand::FillCircle {
                    center,
                    radius,
                    color,
                } => {
                    let r = radius.max(0.0);
                    if let Ok(size) = drawen_core::Size::new(r * 2.0, r * 2.0) {
                        let rect = Rect::new(Point::new(center.x - r, center.y - r), size);
                        self.add_shape(rect, ShapeCorners::uniform(r), 0.0, 0.0, *color)?;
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
                        self.add_shape(rect, ShapeCorners::uniform(r), stroke.width, 0.0, *color)?;
                    }
                }
                DisplayCommand::FillEllipse { rect, color } => {
                    let r = rect.size.width().min(rect.size.height()) * 0.5;
                    self.add_shape(*rect, ShapeCorners::uniform(r), 0.0, 0.0, *color)?;
                }
                DisplayCommand::StrokeEllipse {
                    rect,
                    stroke,
                    color,
                } => {
                    let r = rect.size.width().min(rect.size.height()) * 0.5;
                    self.add_shape(*rect, ShapeCorners::uniform(r), stroke.width, 0.0, *color)?;
                }
                DisplayCommand::DrawLine {
                    from,
                    to,
                    stroke,
                    color,
                } => {
                    let dx = to.x - from.x;
                    let dy = to.y - from.y;
                    let len = dx.hypot(dy);
                    let w = stroke.width.max(0.0);
                    if len > 0.0
                        && w > 0.0
                        && let Ok(size) = drawen_core::Size::new(len, w)
                    {
                        let angle = dy.atan2(dx);
                        let saved = self.state.transform;
                        self.state.transform = Affine::rotate(angle)
                            .then(Affine::translate(from.x, from.y))
                            .then(saved);
                        let rect = Rect::new(Point::new(0.0, -w * 0.5), size);
                        let radius = if matches!(stroke.cap, drawen_render::LineCap::Round) {
                            w * 0.5
                        } else {
                            0.0
                        };
                        self.add_shape(rect, ShapeCorners::uniform(radius), 0.0, 0.0, *color)?;
                        self.state.transform = saved;
                    }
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
                    let w = stroke.width.max(0.0);
                    for (points, closed) in path.flatten(1.0) {
                        let count = if closed {
                            points.len()
                        } else {
                            points.len().saturating_sub(1)
                        };
                        for i in 0..count {
                            let from = points[i];
                            let to = points[(i + 1) % points.len()];
                            let dx = to.x - from.x;
                            let dy = to.y - from.y;
                            let len = dx.hypot(dy);
                            if len > 0.0
                                && w > 0.0
                                && let Ok(size) = drawen_core::Size::new(len, w)
                            {
                                let angle = dy.atan2(dx);
                                let saved = self.state.transform;
                                self.state.transform = Affine::rotate(angle)
                                    .then(Affine::translate(from.x, from.y))
                                    .then(saved);
                                let rect = Rect::new(Point::new(0.0, -w * 0.5), size);
                                self.add_shape(
                                    rect,
                                    ShapeCorners::uniform(w * 0.5),
                                    0.0,
                                    0.0,
                                    *color,
                                )?;
                                self.state.transform = saved;
                            }
                        }
                    }
                }
                DisplayCommand::FillPath { path, color, .. } => {
                    if let Some(rect) = path.bounds() {
                        self.add_shape(rect, ShapeCorners::uniform(0.0), 0.0, 0.0, *color)?;
                    }
                }
                DisplayCommand::StrokePath {
                    path,
                    stroke,
                    color,
                } => {
                    let w = stroke.width.max(0.0);
                    for (points, closed) in path.flatten(1.0) {
                        let count = if closed {
                            points.len()
                        } else {
                            points.len().saturating_sub(1)
                        };
                        for i in 0..count {
                            let from = points[i];
                            let to = points[(i + 1) % points.len()];
                            let dx = to.x - from.x;
                            let dy = to.y - from.y;
                            let len = dx.hypot(dy);
                            if len > 0.0
                                && w > 0.0
                                && let Ok(size) = drawen_core::Size::new(len, w)
                            {
                                let angle = dy.atan2(dx);
                                let saved = self.state.transform;
                                self.state.transform = Affine::rotate(angle)
                                    .then(Affine::translate(from.x, from.y))
                                    .then(saved);
                                let rect = Rect::new(Point::new(0.0, -w * 0.5), size);
                                self.add_shape(rect, ShapeCorners::uniform(0.0), 0.0, 0.0, *color)?;
                                self.state.transform = saved;
                            }
                        }
                    }
                }
                DisplayCommand::DrawTexture {
                    texture,
                    destination,
                } => {
                    self.add_texture(*texture, *destination)?;
                }
                #[cfg(feature = "cubex")]
                DisplayCommand::DrawScene { .. } => {
                    return Err(Error::UnsupportedCommand("scene"));
                }
                // Without the `cubex` feature the scene variant may still exist
                // in drawen-render (another crate enabled it); the wildcard
                // keeps this executor exhaustive in every feature combination.
                #[cfg(not(feature = "cubex"))]
                #[allow(unreachable_patterns, clippy::match_wildcard_for_single_variants)]
                _ => return Err(Error::UnsupportedCommand("scene")),
            }
        }
        if !self.layer_stack.is_empty() {
            return Err(Error::UnmatchedLayerPush);
        }
        if !self.saved_states.is_empty() {
            return Err(Error::UnmatchedSave);
        }
        Ok(())
    }

    /// Opens a layer scope. The square, fully opaque case stays a plain
    /// rectangular clip; anything else retargets recording into an offscreen
    /// pixel grid whose origin is the layer's device-space top-left.
    fn push_layer(&mut self, bounds: Rect, corners: ShapeCorners, opacity: f32) -> Result<()> {
        validate_rect(bounds)?;
        validate_corners(corners)?;
        if !opacity.is_finite() {
            return Err(Error::NonFiniteGeometry);
        }
        let opacity = opacity.clamp(0.0, 1.0);
        let outer_state = self.state.clone();
        let outer_saved = std::mem::take(&mut self.saved_states);
        let outer_opacities = std::mem::take(&mut self.opacities);
        let outer_target = (self.target_width, self.target_height);
        let parent_culled = self
            .layer_stack
            .last()
            .is_some_and(|&index| self.layers[index].culled);
        let index = self.layers.len();
        let mut layer = PreparedLayer {
            bounds,
            corners,
            opacity,
            origin: (0, 0),
            width: 0,
            height: 0,
            offscreen: true,
            culled: parent_culled,
            target: 0,
            composite_vertices: 0..0,
            composite_scissor: Scissor::full(0, 0),
            outer_state,
            outer_saved,
            outer_opacities,
            outer_target,
        };
        if opacity >= 1.0 && corners.radii == CornerRadii::ZERO {
            // Square and fully opaque: a plain rectangular clip costs no
            // offscreen target and leaves the operation stream untouched.
            layer.offscreen = false;
            self.state.clips.push(Clip {
                rect: bounds,
                transform: self.state.transform,
            });
            self.layers.push(layer);
            self.layer_stack.push(index);
            return Ok(());
        }
        let bbox = Scissor::from_rect(
            bounds,
            self.state.transform,
            self.scale_factor,
            self.target_width,
            self.target_height,
        );
        layer.origin = (bbox.x, bbox.y);
        layer.width = bbox.width;
        layer.height = bbox.height;
        if parent_culled || bbox.width == 0 || bbox.height == 0 || opacity <= 0.0 {
            layer.culled = true;
            self.layers.push(layer);
            self.layer_stack.push(index);
            self.state = RenderState::default();
            return Ok(());
        }
        if bbox.width > self.max_texture_dimension_2d || bbox.height > self.max_texture_dimension_2d
        {
            return Err(Error::LayerTooLarge);
        }
        // The layer's pixel grid is the parent's grid shifted by the device
        // origin, so the inner transform only needs a translation; rotation
        // and scale stay baked into draws. The translation applies after the
        // outer transform, in the parent's logical coordinates.
        let offset = Affine::translate(
            -u32_to_f32(bbox.x) / self.scale_factor,
            -u32_to_f32(bbox.y) / self.scale_factor,
        );
        // The clip stack is a persistent Arc list, so translating the open
        // clips rebuilds it once per layer push.
        let translated: Vec<Clip> = self
            .state
            .clips
            .iter()
            .map(|clip| Clip {
                rect: clip.rect,
                transform: clip.transform.then(offset),
            })
            .collect();
        let mut clips = ClipStack::default();
        for clip in translated.into_iter().rev() {
            clips.push(clip);
        }
        self.state.clips = clips;
        self.state.transform = self.state.transform.then(offset);
        self.state.opacity = 1.0;
        self.target_width = bbox.width;
        self.target_height = bbox.height;
        self.layers.push(layer);
        self.layer_stack.push(index);
        self.operations.push(PreparedOperation::BeginLayer(index));
        Ok(())
    }

    /// Composites the most recently opened layer and restores its parent
    /// state, baking the composite quad into the parent's NDC space.
    fn pop_layer(&mut self) -> Result<()> {
        let index = self.layer_stack.pop().ok_or(Error::UnmatchedLayerPop)?;
        if !self.saved_states.is_empty() {
            return Err(Error::UnmatchedSave);
        }
        let layer = &mut self.layers[index];
        self.state = layer.outer_state.clone();
        self.saved_states = std::mem::take(&mut layer.outer_saved);
        self.opacities = std::mem::take(&mut layer.outer_opacities);
        self.target_width = layer.outer_target.0;
        self.target_height = layer.outer_target.1;
        let (offscreen, culled) = (layer.offscreen, layer.culled);
        let (bounds, corners, origin) = (layer.bounds, layer.corners, layer.origin);
        let (layer_width, layer_height) = (layer.width, layer.height);
        let fade = layer.opacity * self.state.opacity;
        if !offscreen || culled {
            return Ok(());
        }
        let composite_vertices =
            self.push_composite_quad(
                bounds,
                corners,
                origin,
                (layer_width, layer_height),
                fade,
                [0.0, 0.0],
            )?;
        let scissor = self.scissor();
        let layer = &mut self.layers[index];
        layer.composite_vertices = composite_vertices;
        layer.composite_scissor = scissor;
        self.operations.push(PreparedOperation::EndLayer(index));
        Ok(())
    }

    /// Bakes one composite quad into the layer vertex buffer: the destination
    /// in the current target's NDC space, the uv mapping onto the finished
    /// buffer's texel grid, and the rounded clip the layer shader measures
    /// its coverage against. Layers and backdrop blurs share the pipeline.
    fn push_composite_quad(
        &mut self,
        bounds: Rect,
        corners: ShapeCorners,
        origin: (u32, u32),
        dims: (u32, u32),
        fade: f32,
        glass: [f32; 2],
    ) -> Result<Range<u32>> {
        let start =
            u32::try_from(self.layer_vertices.len()).map_err(|_| Error::NonFiniteGeometry)?;
        let size = [bounds.size.width(), bounds.size.height()];
        let radii = corners.radii.clamped(size[0].min(size[1]) * 0.5);
        let radii = [
            radii.top_left,
            radii.top_right,
            radii.bottom_right,
            radii.bottom_left,
        ];
        let dims = [u32_to_f32(dims.0), u32_to_f32(dims.1)];
        let origin = [u32_to_f32(origin.0), u32_to_f32(origin.1)];
        for (x, y) in [
            (0.0, 0.0),
            (1.0, 0.0),
            (0.0, 1.0),
            (0.0, 1.0),
            (1.0, 0.0),
            (1.0, 1.0),
        ] {
            let local = Point::new(x * size[0], y * size[1]);
            let point = self.state.transform.transform_point(Point::new(
                bounds.origin.x + local.x,
                bounds.origin.y + local.y,
            ));
            // The uv maps parent physical pixels onto the buffer's texel grid
            // one-to-one, so an unscaled composite samples texel centres exactly.
            let physical = [point.x * self.scale_factor, point.y * self.scale_factor];
            self.layer_vertices.push(LayerVertex {
                position: self.ndc(point),
                uv: [
                    (physical[0] - origin[0]) / dims[0],
                    (physical[1] - origin[1]) / dims[1],
                ],
                local_position: [local.x, local.y],
                size,
                radii,
                squircle: corners.squircle,
                opacity: fade,
                glass,
            });
        }
        let end = start.checked_add(6).ok_or(Error::NonFiniteGeometry)?;
        Ok(start..end)
    }

    /// Records a Kawase backdrop blur: the capture blit, the down/up chain,
    /// and the composite quad, all baked against the current target. The
    /// effect isolates no state, so nothing is saved or restored.
    fn backdrop_blur(
        &mut self,
        bounds: Rect,
        corners: ShapeCorners,
        radius: f32,
        refraction: f32,
        chromatic: f32,
    ) -> Result<()> {
        validate_rect(bounds)?;
        validate_corners(corners)?;
        if !radius.is_finite() || !refraction.is_finite() || !chromatic.is_finite() {
            return Err(Error::NonFiniteGeometry);
        }
        let parent_culled = self
            .layer_stack
            .last()
            .is_some_and(|&index| self.layers[index].culled);
        let bbox = Scissor::from_rect(
            bounds,
            self.state.transform,
            self.scale_factor,
            self.target_width,
            self.target_height,
        );
        let passes = backdrop_passes(radius, self.scale_factor, bbox.width, bbox.height);
        let index = self.backdrops.len();
        let mut backdrop = PreparedBackdrop {
            passes,
            sizes: Vec::new(),
            targets: Vec::new(),
            quads: Vec::new(),
            composite_vertices: 0..0,
            composite_scissor: Scissor::full(0, 0),
            culled: true,
        };
        if parent_culled || passes == 0 || self.state.opacity <= 0.0 {
            self.backdrops.push(backdrop);
            return Ok(());
        }
        if bbox.width > self.max_texture_dimension_2d || bbox.height > self.max_texture_dimension_2d
        {
            return Err(Error::LayerTooLarge);
        }
        backdrop.culled = false;
        backdrop.sizes.push((bbox.width, bbox.height));
        for _ in 0..passes {
            let (w, h) = *backdrop
                .sizes
                .last()
                .expect("the chain starts at the capture size");
            backdrop.sizes.push((1.max(w / 2), 1.max(h / 2)));
        }
        // The capture maps the parent's subregion onto the buffer one-to-one;
        // the fragment centres land on exact texel centres, so the parent's
        // sampler copies verbatim.
        let parent = [
            u32_to_f32(self.target_width),
            u32_to_f32(self.target_height),
        ];
        backdrop.quads.push(push_backdrop_quad(
            &mut self.backdrop_vertices,
            (
                u32_to_f32(bbox.x) / parent[0],
                u32_to_f32(bbox.y) / parent[1],
            ),
            (
                u32_to_f32(bbox.width) / parent[0],
                u32_to_f32(bbox.height) / parent[1],
            ),
            [0.0, 0.0],
        ));
        for step in 0..passes {
            let source = backdrop.sizes[step];
            backdrop.quads.push(push_backdrop_quad(
                &mut self.backdrop_vertices,
                (0.0, 0.0),
                (1.0, 1.0),
                [1.0 / u32_to_f32(source.0), 1.0 / u32_to_f32(source.1)],
            ));
        }
        // The up chain renders back into the down chain's targets: step
        // `step` samples `sizes[step]` and overwrites `sizes[step - 1]`.
        for step in (1..=passes).rev() {
            let source = backdrop.sizes[step];
            backdrop.quads.push(push_backdrop_quad(
                &mut self.backdrop_vertices,
                (0.0, 0.0),
                (1.0, 1.0),
                [1.0 / u32_to_f32(source.0), 1.0 / u32_to_f32(source.1)],
            ));
        }
        backdrop.composite_vertices = self.push_composite_quad(
            bounds,
            corners,
            (bbox.x, bbox.y),
            (bbox.width, bbox.height),
            self.state.opacity,
            [refraction.max(0.0), chromatic.max(0.0)],
        )?;
        backdrop.composite_scissor = self.scissor();
        self.backdrops.push(backdrop);
        self.operations.push(PreparedOperation::Backdrop(index));
        Ok(())
    }

    /// Clips recorded draws to the damage region so retained pixels outside
    /// are never repainted (a translucent shape would otherwise composite
    /// twice). Draws inside an offscreen layer record into the layer's own
    /// pixel grid, which starts cleared; only the composite meets the frame's
    /// damage.
    pub fn restrict_to_damage(&mut self, damage: Scissor) {
        let mut depth = 0_usize;
        for operation_index in 0..self.operations.len() {
            match &mut self.operations[operation_index] {
                PreparedOperation::BeginLayer(_) => depth += 1,
                PreparedOperation::EndLayer(index) => {
                    depth -= 1;
                    if depth == 0 {
                        let layer = &mut self.layers[*index];
                        layer.composite_scissor = layer.composite_scissor.intersect(damage);
                    }
                }
                PreparedOperation::Backdrop(index) => {
                    // The blur chain renders into its own targets; only the
                    // composite meets the frame's damage.
                    if depth == 0 {
                        let backdrop = &mut self.backdrops[*index];
                        backdrop.composite_scissor = backdrop.composite_scissor.intersect(damage);
                    }
                }
                PreparedOperation::Shape(draw) => {
                    if depth == 0 {
                        draw.scissor = draw.scissor.intersect(damage);
                    }
                }
                PreparedOperation::Text(index) => {
                    if depth == 0 {
                        let text = &mut self.texts[*index];
                        text.scissor = text.scissor.intersect(damage);
                    }
                }
                PreparedOperation::Image(index) => {
                    if depth == 0 {
                        let image = &mut self.images[*index];
                        image.scissor = image.scissor.intersect(damage);
                    }
                }
                PreparedOperation::Gradient(index) => {
                    if depth == 0 {
                        let gradient = &mut self.gradients[*index];
                        gradient.scissor = gradient.scissor.intersect(damage);
                    }
                }
                PreparedOperation::Texture(index) => {
                    if depth == 0 {
                        let texture = &mut self.textures[*index];
                        texture.scissor = texture.scissor.intersect(damage);
                    }
                }
            }
        }
    }

    fn add_shape(
        &mut self,
        rect: Rect,
        corners: ShapeCorners,
        stroke_width: f32,
        blur: f32,
        color: Color,
    ) -> Result<()> {
        validate_rect(rect)?;
        validate_corners(corners)?;
        validate_stroke_width(stroke_width)?;
        validate_blur(blur)?;
        validate_color(color)?;
        // Layer opacity fades the shape color at record time; the shape shader
        // keeps its premultiplied output unchanged.
        let alpha = color.alpha * self.state.opacity;
        if rect.size.width() == 0.0
            || rect.size.height() == 0.0
            || stroke_width == 0.0 && alpha <= 0.0
        {
            return Ok(());
        }
        let (rect, radii) = if stroke_width > 0.0 {
            let half = stroke_width * 0.5;
            let limit =
                (rect.size.width() + stroke_width).min(rect.size.height() + stroke_width) * 0.5;
            (
                Rect::new(
                    Point::new(rect.origin.x - half, rect.origin.y - half),
                    drawen_core::Size::new(
                        rect.size.width() + stroke_width,
                        rect.size.height() + stroke_width,
                    )
                    .expect("validated finite stroke expansion"),
                ),
                corners.radii.expanded(half).clamped(limit),
            )
        } else {
            (
                rect,
                corners
                    .radii
                    .clamped(rect.size.width().min(rect.size.height()) * 0.5),
            )
        };
        let start =
            u32::try_from(self.shape_vertices.len()).map_err(|_| Error::NonFiniteGeometry)?;
        let size = [rect.size.width(), rect.size.height()];
        let radii = [
            radii.top_left,
            radii.top_right,
            radii.bottom_right,
            radii.bottom_left,
        ];
        // The quad grows by `blur` on every side, while `local_position` stays
        // relative to the original shape so the fragment shader evaluates the
        // same rounded box and only the falloff changes.
        let quad_size = [
            rect.size.width() + blur * 2.0,
            rect.size.height() + blur * 2.0,
        ];
        for (x, y) in [
            (0.0, 0.0),
            (1.0, 0.0),
            (0.0, 1.0),
            (0.0, 1.0),
            (1.0, 0.0),
            (1.0, 1.0),
        ] {
            let local = Point::new(x * quad_size[0] - blur, y * quad_size[1] - blur);
            let point = self
                .state
                .transform
                .transform_point(Point::new(rect.origin.x + local.x, rect.origin.y + local.y));
            self.shape_vertices.push(ShapeVertex {
                position: self.ndc(point),
                local_position: [local.x, local.y],
                size,
                radii,
                squircle: corners.squircle,
                stroke_width,
                color: [color.red, color.green, color.blue, alpha],
                blur,
            });
        }
        let end = start.checked_add(6).ok_or(Error::NonFiniteGeometry)?;
        self.push_shape_draw(start..end, self.scissor());
        Ok(())
    }

    /// Records a text run as a textured quad. The composed bitmap is cached by
    /// layout identity, color, and scale; the quad's UVs are unit placeholders
    /// rewritten to atlas coordinates at batch time. Text never merges with a
    /// neighbouring shape or image, only with adjacent text.
    fn add_text(
        &mut self,
        layout: &Arc<TextLayout>,
        origin: Point,
        text_bitmaps: &mut TextBitmapCache,
    ) -> Result<()> {
        if !origin.x.is_finite() || !origin.y.is_finite() {
            return Err(Error::NonFiniteGeometry);
        }
        validate_color(layout.color())?;
        if let Some(colors) = layout.run_colors() {
            for &color in colors {
                validate_color(color)?;
            }
        }
        // Fold the fractional destination into the composition and keep the
        // quad on the integer grid, so the GPU samples the bitmap 1:1 instead
        // of antialiasing it a second time at a fractional offset.
        let dest_x = origin.x * self.scale_factor;
        let dest_y = origin.y * self.scale_factor;
        if !dest_x.is_finite() || !dest_y.is_finite() {
            return Err(Error::NonFiniteGeometry);
        }
        let frac_x = dest_x - dest_x.floor();
        let frac_y = dest_y - dest_y.floor();
        let width = logical_to_pixel(layout.size().width(), self.scale_factor)? + 1;
        let height = logical_to_pixel(layout.size().height(), self.scale_factor)? + 1;
        // Rich layouts carry a color per run (unspanned runs use the base
        // color), so visibility is decided over those rather than the base alone.
        let paint_visible = layout
            .run_colors()
            .map_or(layout.color().alpha > 0.0, |colors| {
                colors.iter().any(|color| color.alpha > 0.0)
            });
        if width == 0 || height == 0 || !paint_visible {
            return Ok(());
        }
        // Unchanged text keeps the same layout identity across frames, so a
        // composed bitmap keyed by identity, color, scale, and destination
        // fraction is reusable.
        let color = layout.color();
        let key = (
            layout.identity(),
            [
                color.red.to_bits(),
                color.green.to_bits(),
                color.blue.to_bits(),
                color.alpha.to_bits(),
            ],
            self.scale_factor.to_bits(),
            frac_x.to_bits(),
            frac_y.to_bits(),
        );
        let pixels = if let Some(pixels) = text_bitmaps.get(key) {
            pixels
        } else {
            let composed: Arc<[u8]> =
                compose_text_bitmap(layout, self.scale_factor, width, height, frac_x, frac_y)
                    .map_err(|_| Error::NonFiniteGeometry)?
                    .into();
            text_bitmaps.insert(key, Arc::clone(&composed));
            composed
        };
        let logical_size = Point::new(
            usize_to_f32(usize::try_from(width).unwrap_or(usize::MAX)) / self.scale_factor,
            usize_to_f32(usize::try_from(height).unwrap_or(usize::MAX)) / self.scale_factor,
        );
        let origin = Point::new(
            dest_x.floor() / self.scale_factor,
            dest_y.floor() / self.scale_factor,
        );
        let positions = [
            Point::new(origin.x, origin.y),
            Point::new(origin.x + logical_size.x, origin.y),
            Point::new(origin.x, origin.y + logical_size.y),
            Point::new(origin.x, origin.y + logical_size.y),
            Point::new(origin.x + logical_size.x, origin.y),
            Point::new(origin.x + logical_size.x, origin.y + logical_size.y),
        ];
        let uvs = [
            [0.0, 0.0],
            [1.0, 0.0],
            [0.0, 1.0],
            [0.0, 1.0],
            [1.0, 0.0],
            [1.0, 1.0],
        ];
        let mut vertices = [QuadVertex {
            position: [0.0; 2],
            uv: [0.0; 2],
            opacity: self.state.opacity,
        }; 6];
        for (vertex, (position, uv)) in vertices.iter_mut().zip(positions.into_iter().zip(uvs)) {
            *vertex = QuadVertex {
                position: self.ndc(self.state.transform.transform_point(position)),
                uv,
                opacity: self.state.opacity,
            };
        }
        let index = self.texts.len();
        self.texts.push(PreparedText {
            key,
            width,
            height,
            pixels,
            vertices,
            scissor: self.scissor(),
        });
        self.operations.push(PreparedOperation::Text(index));
        Ok(())
    }

    /// Records a raster image as a textured quad. The quad is built in logical
    /// coordinates with unit UVs; the image's pixels are uploaded to a GPU
    /// texture at batch time. Images never merge with neighbouring draws.
    fn add_image(&mut self, image: Arc<RasterImage>, destination: Rect) -> Result<()> {
        validate_rect(destination)?;
        if image.width() == 0
            || image.height() == 0
            || destination.size.width() == 0.0
            || destination.size.height() == 0.0
        {
            return Ok(());
        }
        let mut vertices = [QuadVertex {
            position: [0.0; 2],
            uv: [0.0; 2],
            opacity: self.state.opacity,
        }; 6];
        for (vertex, (x, y, uv)) in vertices.iter_mut().zip([
            (0.0, 0.0, [0.0, 0.0]),
            (1.0, 0.0, [1.0, 0.0]),
            (0.0, 1.0, [0.0, 1.0]),
            (0.0, 1.0, [0.0, 1.0]),
            (1.0, 0.0, [1.0, 0.0]),
            (1.0, 1.0, [1.0, 1.0]),
        ]) {
            let point = self.state.transform.transform_point(Point::new(
                destination.origin.x + x * destination.size.width(),
                destination.origin.y + y * destination.size.height(),
            ));
            vertex.position = self.ndc(point);
            vertex.uv = uv;
        }
        let index = self.images.len();
        self.images.push(PreparedImage {
            image,
            vertices,
            scissor: self.scissor(),
        });
        self.operations.push(PreparedOperation::Image(index));
        Ok(())
    }

    /// Records a gradient fill: one quad whose fragment shader computes the
    /// gradient coordinate and samples the cached stop-list ramp, matching the
    /// wgpu executor.
    fn add_gradient(
        &mut self,
        rect: Rect,
        corners: ShapeCorners,
        gradient: &Arc<Gradient>,
    ) -> Result<()> {
        validate_rect(rect)?;
        validate_corners(corners)?;
        if rect.size.width() == 0.0 || rect.size.height() == 0.0 {
            return Ok(());
        }
        let width = rect.size.width();
        let height = rect.size.height();
        let radii = corners.radii.clamped(width.min(height) * 0.5);
        let radii = [
            radii.top_left,
            radii.top_right,
            radii.bottom_right,
            radii.bottom_left,
        ];
        // Hoist the geometry math into vertex attributes so the fragment only
        // projects or measures a distance, matching `Gradient::sampler`.
        let (axis, radial) = match gradient.kind() {
            GradientKind::Linear { angle } => {
                let theta = angle.to_radians();
                let (dx, dy) = (theta.cos(), theta.sin());
                let half_extent = (width * 0.5) * dx.abs() + (height * 0.5) * dy.abs();
                ([dx, dy, half_extent, 0.0], [0.0; 4])
            }
            GradientKind::Radial {
                center,
                radius: fraction,
            } => {
                let radius_px = (fraction * width.max(height)).max(1.0);
                (
                    [0.0, 0.0, 0.0, 1.0],
                    [center.0 * width, center.1 * height, radius_px, 0.0],
                )
            }
        };
        let ramp = self.gradient_ramps.get_or_insert(gradient);
        let size = [width, height];
        let mut vertices = [GradientVertex {
            position: [0.0; 2],
            local_position: [0.0; 2],
            size,
            radii,
            squircle: corners.squircle,
            axis,
            radial,
            opacity: self.state.opacity,
        }; 6];
        for (vertex, (x, y)) in vertices.iter_mut().zip([
            (0.0, 0.0),
            (1.0, 0.0),
            (0.0, 1.0),
            (0.0, 1.0),
            (1.0, 0.0),
            (1.0, 1.0),
        ]) {
            let local_position = [x * width, y * height];
            let point = self.state.transform.transform_point(Point::new(
                rect.origin.x + local_position[0],
                rect.origin.y + local_position[1],
            ));
            vertex.position = self.ndc(point);
            vertex.local_position = local_position;
        }
        let index = self.gradients.len();
        self.gradients.push(PreparedGradient {
            ramp,
            vertices,
            scissor: self.scissor(),
        });
        self.operations.push(PreparedOperation::Gradient(index));
        Ok(())
    }

    /// Records an external texture as a textured quad with unit UVs. The pixels
    /// live in a texture registered with the renderer; whether the identifier
    /// resolves is validated at batch time, before any GPU work is encoded.
    fn add_texture(&mut self, texture: TextureId, destination: Rect) -> Result<()> {
        validate_rect(destination)?;
        if destination.size.width() == 0.0 || destination.size.height() == 0.0 {
            return Ok(());
        }
        let mut vertices = [QuadVertex {
            position: [0.0; 2],
            uv: [0.0; 2],
            opacity: self.state.opacity,
        }; 6];
        for (vertex, (x, y, uv)) in vertices.iter_mut().zip([
            (0.0, 0.0, [0.0, 0.0]),
            (1.0, 0.0, [1.0, 0.0]),
            (0.0, 1.0, [0.0, 1.0]),
            (0.0, 1.0, [0.0, 1.0]),
            (1.0, 0.0, [1.0, 0.0]),
            (1.0, 1.0, [1.0, 1.0]),
        ]) {
            let point = self.state.transform.transform_point(Point::new(
                destination.origin.x + x * destination.size.width(),
                destination.origin.y + y * destination.size.height(),
            ));
            vertex.position = self.ndc(point);
            vertex.uv = uv;
        }
        let index = self.textures.len();
        self.textures.push(PreparedTexture {
            texture,
            vertices,
            scissor: self.scissor(),
        });
        self.operations.push(PreparedOperation::Texture(index));
        Ok(())
    }

    /// Appends a solid quad covering `scissor` with sRGB `color`, drawn without
    /// blending to reset the damaged region before it is repainted.
    pub fn push_damage_clear(&mut self, scissor: Scissor, color: [f32; 4]) -> Result<Range<u32>> {
        let start =
            u32::try_from(self.shape_vertices.len()).map_err(|_| Error::NonFiniteGeometry)?;
        let width = u32_to_f32(self.width);
        let height = u32_to_f32(self.height);
        let left = u32_to_f32(scissor.x);
        let top = u32_to_f32(scissor.y);
        let right = u32_to_f32(scissor.x.saturating_add(scissor.width));
        let bottom = u32_to_f32(scissor.y.saturating_add(scissor.height));
        let size = [right - left, bottom - top];
        let ndc = |x: f32, y: f32| [x / width * 2.0 - 1.0, 1.0 - y / height * 2.0];
        for (x, y, local) in [
            (left, top, [0.0, 0.0]),
            (right, top, [size[0], 0.0]),
            (left, bottom, [0.0, size[1]]),
            (left, bottom, [0.0, size[1]]),
            (right, top, [size[0], 0.0]),
            (right, bottom, size),
        ] {
            self.shape_vertices.push(ShapeVertex {
                position: ndc(x, y),
                local_position: local,
                size,
                radii: [0.0; 4],
                squircle: 2.0,
                stroke_width: 0.0,
                color,
                blur: 0.0,
            });
        }
        let end = start.checked_add(6).ok_or(Error::NonFiniteGeometry)?;
        Ok(start..end)
    }

    fn push_shape_draw(&mut self, vertices: Range<u32>, scissor: Scissor) {
        if let Some(PreparedOperation::Shape(previous)) = self.operations.last_mut()
            && previous.scissor == scissor
            && previous.vertices.end == vertices.start
        {
            previous.vertices.end = vertices.end;
            return;
        }
        self.operations
            .push(PreparedOperation::Shape(ShapeDraw { vertices, scissor }));
    }

    fn ndc(&self, point: Point) -> [f32; 2] {
        let width = u32_to_f32(self.target_width);
        let height = u32_to_f32(self.target_height);
        [
            point.x * self.scale_factor / width * 2.0 - 1.0,
            1.0 - point.y * self.scale_factor / height * 2.0,
        ]
    }

    fn scissor(&self) -> Scissor {
        self.state.clips.iter().fold(
            Scissor::full(self.target_width, self.target_height),
            |current, clip| {
                current.intersect(Scissor::from_rect(
                    clip.rect,
                    clip.transform,
                    self.scale_factor,
                    self.target_width,
                    self.target_height,
                ))
            },
        )
    }
}

/// Gradient ramps are 256x1 texel strips (1 KiB each); 64 KiB keeps 64 distinct
/// stop lists resident, far more than a typical window paints.
const GRADIENT_RAMP_SAMPLES: u32 = 256;
const GRADIENT_RAMP_CACHE_BYTES: usize = 64 * 1024;

/// A bounded LRU of gradient stop-list ramps, keyed by `Arc<Gradient>`
/// identity, ported from the wgpu executor. Keeping the gradient Arc alive
/// prevents allocator address reuse from associating a new stop list with a
/// stale ramp.
pub(crate) struct GradientRampCache {
    entries: HashMap<usize, CachedGradientRamp>,
    recency: BTreeSet<(u64, usize)>,
    bytes: usize,
    budget: usize,
    next_access: u64,
}

struct CachedGradientRamp {
    _gradient: Arc<Gradient>,
    ramp: Arc<RasterImage>,
    last_used: u64,
}

impl Default for GradientRampCache {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            recency: BTreeSet::new(),
            bytes: 0,
            budget: GRADIENT_RAMP_CACHE_BYTES,
            next_access: 0,
        }
    }
}

impl GradientRampCache {
    /// Returns the ramp for `gradient`, rasterizing its stop list on a miss.
    fn get_or_insert(&mut self, gradient: &Arc<Gradient>) -> Arc<RasterImage> {
        let key = Arc::as_ptr(gradient) as usize;
        if let Some(entry) = self.entries.get_mut(&key) {
            let last_used = entry.last_used;
            self.recency.remove(&(last_used, key));
            self.next_access = self.next_access.wrapping_add(1);
            entry.last_used = self.next_access;
            self.recency.insert((self.next_access, key));
            return Arc::clone(&entry.ramp);
        }
        let ramp = Arc::new(gradient.ramp(GRADIENT_RAMP_SAMPLES));
        let byte_count = ramp.pixels().len();
        while self.bytes.saturating_add(byte_count) > self.budget {
            let Some(&(_, oldest)) = self.recency.first() else {
                break;
            };
            self.remove(oldest);
        }
        self.next_access = self.next_access.wrapping_add(1);
        self.bytes = self.bytes.saturating_add(byte_count);
        self.recency.insert((self.next_access, key));
        self.entries.insert(
            key,
            CachedGradientRamp {
                _gradient: Arc::clone(gradient),
                ramp: Arc::clone(&ramp),
                last_used: self.next_access,
            },
        );
        ramp
    }

    fn remove(&mut self, key: usize) {
        if let Some(entry) = self.entries.remove(&key) {
            self.recency.remove(&(entry.last_used, key));
            self.bytes = self.bytes.saturating_sub(entry.ramp.pixels().len());
        }
    }

    pub fn entries(&self) -> usize {
        self.entries.len()
    }

    pub const fn bytes(&self) -> usize {
        self.bytes
    }
}

fn validate_rect(rect: Rect) -> Result<()> {
    if rect.origin.x.is_finite()
        && rect.origin.y.is_finite()
        && rect.size.width().is_finite()
        && rect.size.height().is_finite()
    {
        Ok(())
    } else {
        Err(Error::NonFiniteGeometry)
    }
}

fn validate_corners(corners: ShapeCorners) -> Result<()> {
    let radii = corners.radii;
    let radii_valid = [
        radii.top_left,
        radii.top_right,
        radii.bottom_right,
        radii.bottom_left,
    ]
    .iter()
    .all(|radius| radius.is_finite() && *radius >= 0.0);
    (radii_valid && corners.squircle.is_finite() && corners.squircle >= 2.0)
        .then_some(())
        .ok_or(Error::NonFiniteGeometry)
}

fn validate_stroke_width(width: f32) -> Result<()> {
    (width.is_finite() && width >= 0.0)
        .then_some(())
        .ok_or(Error::NonFiniteGeometry)
}

fn validate_blur(blur: f32) -> Result<()> {
    (blur.is_finite() && blur >= 0.0)
        .then_some(())
        .ok_or(Error::NonFiniteGeometry)
}

fn validate_color(color: Color) -> Result<()> {
    (color.red.is_finite()
        && color.green.is_finite()
        && color.blue.is_finite()
        && color.alpha.is_finite())
    .then_some(())
    .ok_or(Error::NonFiniteGeometry)
}

fn clamp_pixel(value: f32, limit: u32) -> u32 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        value.clamp(0.0, u32_to_f32(limit)) as u32
    }
}

fn u32_to_f32(value: u32) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    {
        value as f32
    }
}

fn usize_to_f32(value: usize) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    {
        value as f32
    }
}

/// Converts a logical length to a whole device-pixel count, rounding up.
fn logical_to_pixel(value: f32, scale_factor: f32) -> Result<u32> {
    if !value.is_finite() || value < 0.0 {
        return Err(Error::NonFiniteGeometry);
    }
    let value = (value * scale_factor).ceil();
    if !value.is_finite() || value >= 4_294_967_296.0 {
        return Err(Error::NonFiniteGeometry);
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Ok(value as u32)
}

/// Appends one full-screen backdrop quad: NDC covers the destination target,
/// uv spans `uv_origin..uv_origin + uv_span` of the sampled source, and
/// `texel_size` carries one source texel in uv units for the Kawase offsets.
fn push_backdrop_quad(
    vertices: &mut Vec<BackdropVertex>,
    uv_origin: (f32, f32),
    uv_span: (f32, f32),
    texel_size: [f32; 2],
) -> Range<u32> {
    let start = u32::try_from(vertices.len()).unwrap_or(u32::MAX);
    for (x, y) in [
        (0.0, 0.0),
        (1.0, 0.0),
        (0.0, 1.0),
        (0.0, 1.0),
        (1.0, 0.0),
        (1.0, 1.0),
    ] {
        vertices.push(BackdropVertex {
            position: [x * 2.0 - 1.0, 1.0 - y * 2.0],
            uv: [uv_origin.0 + x * uv_span.0, uv_origin.1 + y * uv_span.1],
            texel_size,
        });
    }
    start..start.saturating_add(6)
}

#[cfg(test)]
mod tests {
    use drawen_core::{Affine, Color, Point, Rect, Size};
    use drawen_render::{
        FontdueTextShaper, Gradient, GradientStop, PaintContext, RasterImage, TextStyle, TextureId,
    };

    use super::{
        DisplayList, GradientRampCache, PreparedFrame, PreparedOperation, Scissor, TextBitmapCache,
    };
    use crate::error::Error;

    fn test_rect(width: f32, height: f32) -> Rect {
        Rect::new(Point::ZERO, Size::new(width, height).expect("valid size"))
    }

    fn test_gradient(angle: f32) -> std::sync::Arc<Gradient> {
        std::sync::Arc::new(Gradient::linear(
            angle,
            GradientStop::even(&[Color::rgb(1.0, 0.0, 0.0), Color::rgb(0.0, 0.0, 1.0)]),
        ))
    }

    #[test]
    fn records_gradients_with_geometry_and_a_ramp() {
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).fill_rounded_gradient(
            test_rect(100.0, 100.0),
            8.0,
            test_gradient(90.0),
        );
        let mut frame = PreparedFrame::new();
        frame.reset(100, 100, 1.0);
        frame
            .record(&list, None, &mut TextBitmapCache::default())
            .expect("valid display list");
        assert!(matches!(
            frame.operations[0],
            PreparedOperation::Gradient(0)
        ));
        let prepared = &frame.gradients[0];
        assert_eq!((prepared.ramp.width(), prepared.ramp.height()), (256, 1));
        let vertex = prepared.vertices[0];
        assert_eq!(vertex.size, [100.0, 100.0]);
        assert_eq!(vertex.radii, [8.0, 8.0, 8.0, 8.0]);
        assert_eq!(vertex.squircle, 2.0);
        assert!(vertex.axis[0].abs() < 1.0e-5, "{:?}", vertex.axis);
        assert!((vertex.axis[1] - 1.0).abs() < 1.0e-5, "{:?}", vertex.axis);
        assert!((vertex.axis[2] - 50.0).abs() < 1.0e-4, "{:?}", vertex.axis);
        assert!(vertex.axis[3].abs() < f32::EPSILON);
        assert_eq!(frame.gradient_ramps.entries(), 1);
        assert_eq!(frame.gradient_ramps.bytes(), 256 * 4);
        // The frame reset keeps the ramp cache but clears the recorded draws.
        frame.reset(100, 100, 1.0);
        assert!(frame.gradients.is_empty());
        assert_eq!(frame.gradient_ramps.entries(), 1);
    }

    #[test]
    fn radial_gradient_vertices_carry_center_and_radius() {
        let gradient = std::sync::Arc::new(
            Gradient::radial(GradientStop::even(&[Color::WHITE, Color::BLACK]))
                .with_center(0.25, 0.5)
                .with_radius(0.5),
        );
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).fill_gradient(test_rect(40.0, 20.0), gradient);
        let mut frame = PreparedFrame::new();
        frame.reset(40, 20, 1.0);
        frame
            .record(&list, None, &mut TextBitmapCache::default())
            .expect("valid display list");
        let vertex = frame.gradients[0].vertices[0];
        assert!((vertex.axis[3] - 1.0).abs() < f32::EPSILON, "radial kind");
        assert!(
            (vertex.radial[0] - 10.0).abs() < 1.0e-4,
            "{:?}",
            vertex.radial
        );
        assert!(
            (vertex.radial[1] - 10.0).abs() < 1.0e-4,
            "{:?}",
            vertex.radial
        );
        assert!(
            (vertex.radial[2] - 20.0).abs() < 1.0e-4,
            "{:?}",
            vertex.radial
        );
    }

    #[test]
    fn gradient_ramps_reuse_identity_and_evict_over_budget() {
        let mut cache = GradientRampCache::default();
        let gradient = test_gradient(0.0);
        let first = cache.get_or_insert(&gradient);
        let second = cache.get_or_insert(&gradient);
        assert!(std::sync::Arc::ptr_eq(&first, &second));
        assert_eq!(cache.entries(), 1);

        cache.budget = 2 * 256 * 4;
        cache.get_or_insert(&test_gradient(45.0));
        cache.get_or_insert(&test_gradient(90.0));
        assert_eq!(cache.entries(), 2);
        assert!(cache.bytes() <= cache.budget);
        let rebuilt = cache.get_or_insert(&gradient);
        assert!(!std::sync::Arc::ptr_eq(&first, &rebuilt));
    }

    #[test]
    fn gradient_scissor_follows_the_clip_stack() {
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            paint.with_clip(test_rect(10.0, 10.0), |context| {
                context.fill_gradient(test_rect(100.0, 100.0), test_gradient(0.0));
            });
        }
        let mut frame = PreparedFrame::new();
        frame.reset(100, 100, 1.0);
        frame
            .record(&list, None, &mut TextBitmapCache::default())
            .expect("valid display list");
        assert_eq!(
            frame.gradients[0].scissor,
            Scissor {
                x: 0,
                y: 0,
                width: 10,
                height: 10,
            }
        );
    }

    #[test]
    fn records_layer_opacity_into_every_draw_kind() {
        let rect = test_rect(10.0, 10.0);
        let layout = FontdueTextShaper::ubuntu_light().layout(
            "T",
            &TextStyle::new(16.0, Color::WHITE),
            None,
        );
        let image = RasterImage::new(1, 1, vec![255, 255, 255, 255]).expect("valid image");
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            paint.with_opacity(0.5, |paint| {
                paint.fill_rect(rect, Color::BLACK);
                paint.fill_gradient(rect, test_gradient(90.0));
                paint.draw_text(layout, Point::ZERO);
                paint.draw_image(image, rect);
                paint.draw_texture(TextureId::new(1), rect);
            });
            // The scope ended: this fill records at full alpha again.
            paint.fill_rect(rect, Color::BLACK);
        }
        let mut frame = PreparedFrame::new();
        frame.reset(100, 100, 1.0);

        frame
            .record(&list, None, &mut TextBitmapCache::default())
            .expect("valid display list");

        assert!((frame.shape_vertices[0].color[3] - 0.5).abs() < f32::EPSILON);
        assert!((frame.shape_vertices[6].color[3] - 1.0).abs() < f32::EPSILON);
        assert!((frame.gradients[0].vertices[0].opacity - 0.5).abs() < f32::EPSILON);
        assert!((frame.texts[0].vertices[0].opacity - 0.5).abs() < f32::EPSILON);
        assert!((frame.images[0].vertices[0].opacity - 0.5).abs() < f32::EPSILON);
        assert!((frame.textures[0].vertices[0].opacity - 0.5).abs() < f32::EPSILON);
        assert_eq!(frame.opacities.len(), 0);
        assert!((frame.state.opacity - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn layer_opacity_nests_multiplicatively_and_save_restore_isolates_it() {
        let rect = test_rect(10.0, 10.0);
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            paint.push_opacity(0.5);
            paint.push_opacity(0.5);
            paint.fill_rect(rect, Color::BLACK);
            paint.pop_opacity();
            paint.fill_rect(rect, Color::BLACK);
            paint.save();
            paint.push_opacity(0.5);
            paint.restore();
            paint.fill_rect(rect, Color::BLACK);
            // Zero opacity emits no fill vertices at all.
            paint.push_opacity(0.0);
            paint.fill_rect(rect, Color::BLACK);
            paint.pop_opacity();
            paint.pop_opacity();
        }
        let mut frame = PreparedFrame::new();
        frame.reset(100, 100, 1.0);

        frame
            .record(&list, None, &mut TextBitmapCache::default())
            .expect("valid display list");

        assert_eq!(frame.shape_vertices.len(), 18);
        assert!((frame.shape_vertices[0].color[3] - 0.25).abs() < f32::EPSILON);
        assert!((frame.shape_vertices[6].color[3] - 0.5).abs() < f32::EPSILON);
        assert!((frame.shape_vertices[12].color[3] - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn reports_unmatched_and_non_finite_layer_opacity() {
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).pop_opacity();
        let mut frame = PreparedFrame::new();
        frame.reset(100, 100, 1.0);
        assert!(matches!(
            frame.record(&list, None, &mut TextBitmapCache::default()),
            Err(Error::UnmatchedOpacityPop)
        ));

        let mut list = DisplayList::new();
        PaintContext::new(&mut list).push_opacity(f32::NAN);
        assert!(matches!(
            frame.record(&list, None, &mut TextBitmapCache::default()),
            Err(Error::NonFiniteGeometry)
        ));
    }

    #[test]
    fn reset_restores_full_opacity_and_clears_the_opacity_stack() {
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            paint.push_opacity(0.5);
            paint.fill_rect(test_rect(10.0, 10.0), Color::BLACK);
        }
        let mut frame = PreparedFrame::new();
        frame.reset(100, 100, 1.0);
        frame
            .record(&list, None, &mut TextBitmapCache::default())
            .expect("valid display list");
        assert_eq!(frame.opacities.len(), 1);

        frame.reset(100, 100, 1.0);

        assert_eq!(frame.opacities.len(), 0);
        assert!((frame.state.opacity - 1.0).abs() < f32::EPSILON);
    }

    fn layer_frame(width: u32, height: u32, scale_factor: f32) -> PreparedFrame {
        let mut frame = PreparedFrame::new();
        frame.reset(width, height, scale_factor);
        frame
    }

    #[test]
    fn square_opaque_layer_records_a_plain_clip() {
        let bounds = Rect::new(
            Point::new(10.0, 10.0),
            Size::new(20.0, 20.0).expect("valid size"),
        );
        let full = test_rect(100.0, 100.0);
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            paint.with_layer(bounds, 0.0, 1.0, |paint| {
                paint.fill_rect(full, Color::BLACK);
            });
            paint.fill_rect(full, Color::WHITE);
        }
        let mut frame = layer_frame(100, 100, 1.0);

        frame
            .record(&list, None, &mut TextBitmapCache::default())
            .expect("valid display list");

        // No offscreen target, no composite, no operations beyond the draws.
        assert!(frame.operations.iter().all(|operation| !matches!(
            operation,
            PreparedOperation::BeginLayer(_) | PreparedOperation::EndLayer(_)
        )));
        assert_eq!(frame.layers.len(), 1);
        assert!(!frame.layers[0].offscreen);
        assert!(frame.layer_vertices.is_empty());
        let PreparedOperation::Shape(inner) = &frame.operations[0] else {
            panic!("first draw should be a shape");
        };
        assert_eq!(
            inner.scissor,
            Scissor::from_rect(bounds, Affine::IDENTITY, 1.0, 100, 100)
        );
        let PreparedOperation::Shape(outer) = &frame.operations[1] else {
            panic!("second draw should be a shape");
        };
        assert_eq!(outer.scissor, Scissor::full(100, 100));
        assert_eq!(frame.state.clips.iter().count(), 0);
    }

    #[test]
    fn rounded_layer_retargets_recording_and_composites_once() {
        let bounds = Rect::new(
            Point::new(10.0, 10.0),
            Size::new(20.0, 20.0).expect("valid size"),
        );
        let full = test_rect(100.0, 100.0);
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).with_layer(bounds, 4.0, 0.5, |paint| {
            paint.fill_rect(full, Color::WHITE);
            paint.fill_rect(full, Color::WHITE);
        });
        let mut frame = layer_frame(100, 100, 1.0);

        frame
            .record(&list, None, &mut TextBitmapCache::default())
            .expect("valid display list");

        assert!(matches!(
            frame.operations[0],
            PreparedOperation::BeginLayer(0)
        ));
        // Adjacent shapes with one scissor merge into a single draw.
        assert!(matches!(frame.operations[1], PreparedOperation::Shape(_)));
        assert!(matches!(
            frame.operations[2],
            PreparedOperation::EndLayer(0)
        ));
        assert_eq!(frame.operations.len(), 3);
        assert_eq!(frame.shape_vertices.len(), 12);
        let layer = &frame.layers[0];
        assert!(layer.offscreen && !layer.culled);
        assert_eq!(layer.origin, (10, 10));
        assert_eq!((layer.width, layer.height), (20, 20));
        // Content records at full alpha into the layer's own pixel grid: the
        // origin translation moves (0,0) to (-10,-10) in a 20x20 target.
        assert!((frame.shape_vertices[0].color[3] - 1.0).abs() < f32::EPSILON);
        assert_eq!(frame.shape_vertices[0].position, [-2.0, 2.0]);
        // The composite fades the composed group once, in the parent's NDC
        // space, sampling the layer one-to-one.
        assert_eq!(frame.layer_vertices.len(), 6);
        let first = frame.layer_vertices[0];
        let far_corner = frame.layer_vertices[5];
        assert!((first.opacity - 0.5).abs() < f32::EPSILON);
        assert_eq!(first.position, [-0.8, 0.8]);
        assert_eq!(first.uv, [0.0, 0.0]);
        assert_eq!(far_corner.uv, [1.0, 1.0]);
        assert_eq!(first.radii, [4.0, 4.0, 4.0, 4.0]);
        assert_eq!(layer.composite_vertices, 0..6);
        // The parent state is restored exactly.
        assert_eq!(frame.target_width, 100);
        assert_eq!(frame.target_height, 100);
        assert_eq!(frame.state.clips.iter().count(), 0);
        assert!((frame.state.opacity - 1.0).abs() < f32::EPSILON);
        assert_eq!(frame.state.transform, Affine::IDENTITY);
    }

    #[test]
    fn nested_layers_fade_once_per_level() {
        let outer = test_rect(40.0, 40.0);
        let inner = Rect::new(
            Point::new(10.0, 10.0),
            Size::new(20.0, 20.0).expect("valid size"),
        );
        let full = test_rect(100.0, 100.0);
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            paint.push_opacity(0.5);
            paint.with_layer(outer, 0.0, 0.5, |paint| {
                paint.with_layer(inner, 4.0, 0.5, |paint| {
                    paint.fill_rect(full, Color::WHITE);
                });
            });
            paint.pop_opacity();
        }
        let mut frame = layer_frame(100, 100, 1.0);

        frame
            .record(&list, None, &mut TextBitmapCache::default())
            .expect("valid display list");

        assert!(matches!(
            frame.operations[0],
            PreparedOperation::BeginLayer(0)
        ));
        assert!(matches!(
            frame.operations[1],
            PreparedOperation::BeginLayer(1)
        ));
        assert!(matches!(frame.operations[2], PreparedOperation::Shape(_)));
        assert!(matches!(
            frame.operations[3],
            PreparedOperation::EndLayer(1)
        ));
        assert!(matches!(
            frame.operations[4],
            PreparedOperation::EndLayer(0)
        ));
        // The inner layer's origin is relative to the outer layer's grid.
        assert_eq!(frame.layers[1].origin, (10, 10));
        assert_eq!((frame.layers[1].width, frame.layers[1].height), (20, 20));
        // Each composite carries only its own fade times the opacity in
        // effect at its push; the nesting multiplies them on the GPU.
        assert!((frame.layer_vertices[0].opacity - 0.5).abs() < f32::EPSILON);
        assert!((frame.layer_vertices[6].opacity - 0.25).abs() < f32::EPSILON);
        assert!((frame.shape_vertices[0].color[3] - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn culled_layers_run_state_commands_but_no_draws() {
        let bounds = test_rect(8.0, 8.0);
        let full = test_rect(100.0, 100.0);
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            // Zero opacity, an off-frame rectangle, and a culled parent all
            // skip draws while keeping the command stream balanced.
            paint.push_layer(bounds, 4.0, 0.0);
            paint.fill_rect(full, Color::WHITE);
            paint.pop_layer();
            paint.push_layer(
                Rect::new(
                    Point::new(200.0, 200.0),
                    Size::new(10.0, 10.0).expect("valid size"),
                ),
                4.0,
                0.5,
            );
            paint.fill_rect(full, Color::WHITE);
            paint.pop_layer();
            paint.push_layer(bounds, 4.0, 0.0);
            paint.with_layer(bounds, 4.0, 0.5, |paint| {
                paint.fill_rect(full, Color::WHITE);
            });
            paint.pop_layer();
        }
        let mut frame = layer_frame(100, 100, 1.0);

        frame
            .record(&list, None, &mut TextBitmapCache::default())
            .expect("valid display list");

        assert!(frame.operations.is_empty());
        assert!(frame.shape_vertices.is_empty());
        assert!(frame.layer_vertices.is_empty());
        assert!(frame.layers.iter().all(|layer| layer.culled));

        // A state imbalance inside a culled layer still surfaces.
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            paint.push_layer(bounds, 4.0, 0.0);
            paint.save();
            paint.pop_layer();
        }
        assert!(matches!(
            frame.record(&list, None, &mut TextBitmapCache::default()),
            Err(Error::UnmatchedSave)
        ));
    }

    #[test]
    fn reports_unmatched_and_invalid_layers() {
        let bounds = test_rect(8.0, 8.0);
        let mut frame = layer_frame(100, 100, 1.0);

        let mut list = DisplayList::new();
        PaintContext::new(&mut list).pop_layer();
        assert!(matches!(
            frame.record(&list, None, &mut TextBitmapCache::default()),
            Err(Error::UnmatchedLayerPop)
        ));

        let mut list = DisplayList::new();
        PaintContext::new(&mut list).push_layer(bounds, 4.0, 0.5);
        assert!(matches!(
            frame.record(&list, None, &mut TextBitmapCache::default()),
            Err(Error::UnmatchedLayerPush)
        ));

        let mut list = DisplayList::new();
        PaintContext::new(&mut list).push_layer(bounds, 4.0, f32::NAN);
        assert!(matches!(
            frame.record(&list, None, &mut TextBitmapCache::default()),
            Err(Error::NonFiniteGeometry)
        ));

        let mut list = DisplayList::new();
        PaintContext::new(&mut list).with_layer(bounds, 4.0, 0.5, |_| {});
        frame.max_texture_dimension_2d = 4;
        assert!(matches!(
            frame.record(&list, None, &mut TextBitmapCache::default()),
            Err(Error::LayerTooLarge)
        ));
    }

    #[test]
    fn layer_state_is_isolated_from_the_parent() {
        let bounds = test_rect(8.0, 8.0);
        let full = test_rect(100.0, 100.0);
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            paint.push_opacity(0.5);
            paint.save();
            paint.with_layer(bounds, 4.0, 0.5, |paint| {
                paint.transform(Affine::translate(100.0, 100.0));
                paint.push_opacity(0.25);
                paint.fill_rect(full, Color::WHITE);
            });
            // The layer's transform and opacity never leak out; the outer
            // opacity applies to the composite and to this fill alike.
            paint.fill_rect(full, Color::BLACK);
            paint.restore();
            paint.pop_opacity();
            paint.fill_rect(full, Color::BLACK);
        }
        let mut frame = layer_frame(100, 100, 1.0);

        frame
            .record(&list, None, &mut TextBitmapCache::default())
            .expect("valid display list");

        // The inner opacity push applies inside the layer's restarted stack.
        assert!((frame.shape_vertices[0].color[3] - 0.25).abs() < f32::EPSILON);
        assert!((frame.shape_vertices[6].color[3] - 0.5).abs() < f32::EPSILON);
        assert!((frame.shape_vertices[12].color[3] - 1.0).abs() < f32::EPSILON);
        assert!((frame.layer_vertices[0].opacity - 0.25).abs() < f32::EPSILON);
        assert_eq!(frame.state.transform, Affine::IDENTITY);
        assert_eq!(frame.saved_states.len(), 0);
        assert_eq!(frame.opacities.len(), 0);
    }

    #[test]
    fn damage_clips_the_composite_not_the_layer_content() {
        let bounds = Rect::new(
            Point::new(10.0, 10.0),
            Size::new(20.0, 20.0).expect("valid size"),
        );
        let full = test_rect(100.0, 100.0);
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).with_layer(bounds, 4.0, 0.5, |paint| {
            paint.fill_rect(full, Color::WHITE);
        });
        let mut frame = layer_frame(100, 100, 1.0);
        let damage = Rect::new(
            Point::new(60.0, 60.0),
            Size::new(10.0, 10.0).expect("valid size"),
        );

        frame
            .record(&list, Some(damage), &mut TextBitmapCache::default())
            .expect("valid display list");

        // The layer target starts cleared, so its content records in full.
        let PreparedOperation::Shape(inner) = &frame.operations[1] else {
            panic!("layer content should be a shape");
        };
        let inner_scissor = inner.scissor;
        assert_eq!(inner_scissor, Scissor::full(20, 20));
        let damage_scissor = Scissor::from_rect(damage, Affine::IDENTITY, 1.0, 100, 100);
        frame.restrict_to_damage(damage_scissor);
        let PreparedOperation::Shape(inner) = &frame.operations[1] else {
            panic!("layer content should be a shape");
        };
        assert_eq!(inner.scissor, inner_scissor);
        assert_eq!(frame.layers[0].composite_scissor, damage_scissor);
    }

    #[test]
    fn transformed_layer_bakes_origin_uv_and_translated_clips() {
        let bounds = Rect::new(
            Point::new(10.0, 10.0),
            Size::new(20.0, 20.0).expect("valid size"),
        );
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            paint.transform(Affine::scale(2.0, 2.0));
            paint.push_clip(test_rect(15.0, 15.0));
            paint.with_layer(bounds, 4.0, 0.5, |paint| {
                paint.fill_rect(bounds, Color::WHITE);
            });
            paint.pop_clip();
        }
        // 200x200 physical pixels at scale 2: the layer spans logical
        // (20,20)..(60,60), physical (40,40)..(120,120).
        let mut frame = layer_frame(200, 200, 2.0);

        frame
            .record(&list, None, &mut TextBitmapCache::default())
            .expect("valid display list");

        let layer = &frame.layers[0];
        assert_eq!(layer.origin, (40, 40));
        assert_eq!((layer.width, layer.height), (80, 80));
        // The open clip keeps its rectangle but gains the origin translation
        // after the outer transform: physical (0,0)..(60,60) shifted by
        // (-40,-40) intersects the 80x80 target as (0,0)..(20,20).
        let PreparedOperation::Shape(inner) = &frame.operations[1] else {
            panic!("layer content should be a shape");
        };
        assert_eq!(
            inner.scissor,
            Scissor {
                x: 0,
                y: 0,
                width: 20,
                height: 20,
            }
        );
        // The composite samples the layer one-to-one in parent physical
        // pixels, despite the 2x transform.
        assert_eq!(frame.layer_vertices[0].uv, [0.0, 0.0]);
        assert_eq!(frame.layer_vertices[5].uv, [1.0, 1.0]);
        assert_eq!(frame.layer_vertices[0].position, [-0.6, 0.6]);
    }

    #[test]
    fn backdrop_blur_records_a_kawase_chain() {
        let mut list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut list);
            paint.fill_rect(test_rect(8.0, 16.0), Color::BLACK);
            paint.fill_rect(
                Rect::new(
                    Point::new(8.0, 0.0),
                    Size::new(8.0, 16.0).expect("valid size"),
                ),
                Color::WHITE,
            );
            paint.backdrop_blur(
                Rect::new(
                    Point::new(4.0, 0.0),
                    Size::new(8.0, 16.0).expect("valid size"),
                ),
                0.0,
                4.0,
            );
        }
        let mut frame = PreparedFrame::new();
        frame.reset(16, 16, 1.0);
        frame
            .record(&list, None, &mut TextBitmapCache::default())
            .expect("valid display list");

        assert_eq!(frame.backdrops.len(), 1);
        let backdrop = &frame.backdrops[0];
        assert!(!backdrop.culled);
        assert_eq!(backdrop.passes, 2);
        assert_eq!(backdrop.sizes, [(8, 16), (4, 8), (2, 4)]);
        // One capture blit, two downsamples, two upsamples.
        assert_eq!(backdrop.quads.len(), 5);
        assert!(backdrop.quads.iter().all(|quad| quad.len() == 6));
        assert_eq!(backdrop.composite_vertices.len(), 6);
        assert_eq!(frame.backdrop_vertices.len(), 30);
        // Targets are assigned at render time, not record time.
        assert_eq!(backdrop.targets, [] as [usize; 0]);
        assert!(matches!(
            frame.operations.last(),
            Some(PreparedOperation::Backdrop(0))
        ));
        // The capture quad samples the parent's subregion one-to-one.
        assert_eq!(frame.backdrop_vertices[0].uv, [0.25, 0.0]);
        assert_eq!(frame.backdrop_vertices[5].uv, [0.75, 1.0]);
        // The composite fades with the opacity in effect, like a layer.
        assert_eq!(frame.layer_vertices[0].opacity, 1.0);
    }

    #[test]
    fn backdrop_blur_reports_invalid_geometry_and_culls() {
        let bounds = test_rect(8.0, 8.0);
        // A NaN radius reaches the executor, which reports it.
        let mut invalid = DisplayList::new();
        PaintContext::new(&mut invalid).backdrop_blur(bounds, 0.0, f32::NAN);
        let mut frame = PreparedFrame::new();
        frame.reset(16, 16, 1.0);
        assert!(matches!(
            frame.record(&invalid, None, &mut TextBitmapCache::default()),
            Err(Error::NonFiniteGeometry)
        ));

        // Zero opacity culls the effect: no chain, no operation. The explicit
        // push reaches the recorder (`with_opacity` would discard the scope).
        let mut faded = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut faded);
            paint.push_opacity(0.0);
            paint.backdrop_blur(bounds, 0.0, 4.0);
            paint.pop_opacity();
        }
        let mut frame = PreparedFrame::new();
        frame.reset(16, 16, 1.0);
        frame
            .record(&faded, None, &mut TextBitmapCache::default())
            .expect("valid display list");
        assert!(frame.backdrops[0].culled);
        assert!(
            frame
                .operations
                .iter()
                .all(|operation| !matches!(operation, PreparedOperation::Backdrop(_)))
        );

        // A backdrop inside a culled layer is culled with it.
        let mut nested = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut nested);
            paint.push_layer(bounds, 0.0, 0.0);
            paint.backdrop_blur(bounds, 0.0, 4.0);
            paint.pop_layer();
        }
        let mut frame = PreparedFrame::new();
        frame.reset(16, 16, 1.0);
        frame
            .record(&nested, None, &mut TextBitmapCache::default())
            .expect("valid display list");
        assert!(frame.backdrops[0].culled);
        assert!(
            frame
                .operations
                .iter()
                .all(|operation| !matches!(operation, PreparedOperation::Backdrop(_)))
        );
    }

    #[test]
    fn damage_clips_the_backdrop_composite_not_the_chain() {
        let mut list = DisplayList::new();
        PaintContext::new(&mut list).backdrop_blur(test_rect(16.0, 16.0), 0.0, 4.0);
        let mut frame = PreparedFrame::new();
        frame.reset(16, 16, 1.0);
        frame
            .record(&list, None, &mut TextBitmapCache::default())
            .expect("valid display list");
        let quads = frame.backdrops[0].quads.clone();

        frame.restrict_to_damage(Scissor {
            x: 0,
            y: 0,
            width: 4,
            height: 16,
        });

        // The chain renders into its own targets and stays whole; only the
        // composite meets the frame's damage.
        assert_eq!(frame.backdrops[0].quads, quads);
        assert_eq!(
            frame.backdrops[0].composite_scissor,
            Scissor {
                x: 0,
                y: 0,
                width: 4,
                height: 16,
            }
        );
    }

    #[test]
    fn draw_line_stroke_arc_and_stroke_path_compose_transforms_in_drawing_order() {
        use drawen_render::{Path, StrokeStyle};

        let ndc_to_px = |position: [f32; 2], width: f32, height: f32| {
            Point::new(
                f32::midpoint(position[0], 1.0) * width,
                f32::midpoint(-position[1], 1.0) * height,
            )
        };

        let mut line_list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut line_list);
            paint.transform(Affine::translate(10.0, 20.0));
            paint.draw_line(
                Point::new(30.0, 40.0),
                Point::new(30.0, 60.0),
                4.0,
                Color::WHITE,
            );
        }
        let mut frame = PreparedFrame::new();
        frame.reset(200, 200, 1.0);
        frame
            .record(&line_list, None, &mut TextBitmapCache::default())
            .expect("valid display list");
        assert_eq!(frame.shape_vertices.len(), 6);
        let points: Vec<Point> = frame
            .shape_vertices
            .iter()
            .map(|vertex| ndc_to_px(vertex.position, 200.0, 200.0))
            .collect();
        let min_x = points.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
        let max_x = points.iter().map(|p| p.x).fold(f32::NEG_INFINITY, f32::max);
        let min_y = points.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
        let max_y = points.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max);
        assert!((min_x - 38.0).abs() < 1.0e-3, "min_x={min_x}");
        assert!((max_x - 42.0).abs() < 1.0e-3, "max_x={max_x}");
        assert!((min_y - 60.0).abs() < 1.0e-3, "min_y={min_y}");
        assert!((max_y - 80.0).abs() < 1.0e-3, "max_y={max_y}");

        let mut arc_list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut arc_list);
            paint.transform(Affine::translate(10.0, 20.0));
            paint.stroke_arc(
                Point::new(50.0, 60.0),
                10.0,
                0.0,
                std::f32::consts::FRAC_PI_2,
                StrokeStyle::new(2.0),
                Color::WHITE,
            );
        }
        let mut frame = PreparedFrame::new();
        frame.reset(200, 200, 1.0);
        frame
            .record(&arc_list, None, &mut TextBitmapCache::default())
            .expect("valid display list");
        assert!(!frame.shape_vertices.is_empty());
        for vertex in &frame.shape_vertices {
            let p = ndc_to_px(vertex.position, 200.0, 200.0);
            assert!(
                (58.0..=72.0).contains(&p.x) && (78.0..=92.0).contains(&p.y),
                "arc vertex out of bounds: {p:?}"
            );
        }

        let mut path = Path::new();
        path.move_to(Point::new(30.0, 40.0));
        path.line_to(Point::new(30.0, 60.0));
        let mut path_list = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut path_list);
            paint.transform(Affine::translate(10.0, 20.0));
            paint.stroke_path(std::sync::Arc::new(path), StrokeStyle::new(4.0), Color::WHITE);
        }
        let mut frame = PreparedFrame::new();
        frame.reset(200, 200, 1.0);
        frame
            .record(&path_list, None, &mut TextBitmapCache::default())
            .expect("valid display list");
        assert_eq!(frame.shape_vertices.len(), 6);
        for vertex in &frame.shape_vertices {
            let p = ndc_to_px(vertex.position, 200.0, 200.0);
            assert!(
                (37.9..=42.1).contains(&p.x) && (59.9..=80.1).contains(&p.y),
                "path vertex out of bounds: {p:?}"
            );
        }
    }
}
