use std::sync::Arc;

use drawen_core::{Affine, Color, Point, Rect, ShapeCorners};

use crate::{Gradient, RasterImage, TextLayout};

/// Per-command counters for one [`DisplayList`].
///
/// Backends use these counters to understand where a frame's draw work comes
/// from before optimizing batching or caching. They are cheap to compute and do
/// not allocate.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DisplayListStats {
    /// Number of [`DisplayCommand::FillRect`] operations.
    pub fills: usize,
    /// Number of [`DisplayCommand::FillRoundedRect`] operations.
    pub rounded_fills: usize,
    /// Number of [`DisplayCommand::StrokeRect`] operations.
    pub strokes: usize,
    /// Number of [`DisplayCommand::StrokeRoundedRect`] operations.
    pub rounded_strokes: usize,
    /// Number of [`DisplayCommand::Shadow`] operations.
    pub shadows: usize,
    /// Number of [`DisplayCommand::FillGradient`] operations.
    pub gradients: usize,
    /// Number of [`DisplayCommand::DrawText`] operations.
    pub text_runs: usize,
    /// Number of [`DisplayCommand::DrawImage`] operations.
    pub images: usize,
    /// Number of [`DisplayCommand::DrawTexture`] operations.
    pub textures: usize,
    /// Number of 3D scene (`DrawScene`) operations.
    pub scenes: usize,
    /// Number of clipping regions pushed.
    pub clips: usize,
    /// Number of offscreen layers pushed.
    pub layers: usize,
    /// Number of save/restore and transform state operations.
    pub state_changes: usize,
}

impl DisplayListStats {
    /// Every counter zeroed; usable in `const` contexts.
    const EMPTY: Self = Self {
        fills: 0,
        rounded_fills: 0,
        strokes: 0,
        rounded_strokes: 0,
        shadows: 0,
        gradients: 0,
        text_runs: 0,
        images: 0,
        textures: 0,
        scenes: 0,
        clips: 0,
        layers: 0,
        state_changes: 0,
    };

    /// Returns the total number of recorded commands.
    #[must_use]
    pub const fn commands(self) -> usize {
        self.fills
            + self.rounded_fills
            + self.strokes
            + self.rounded_strokes
            + self.shadows
            + self.gradients
            + self.text_runs
            + self.images
            + self.textures
            + self.scenes
            + self.clips
            + self.layers
            + self.state_changes
    }
}

/// An ordered, backend-neutral sequence of paint operations.
///
/// Commands live in an owned buffer while recording and can be frozen into
/// shared storage once a frame is complete. Appending a frozen list into an
/// empty list then shares the commands behind [`Arc`] instead of copying
/// them, which is how retained runtimes hand unchanged frames to backends
/// without a per-frame memcpy.
#[derive(Clone, Debug, Default)]
pub struct DisplayList {
    commands: CommandBuffer,
    /// Conservative union of command bounds, accumulated as commands are
    /// recorded so damage tracking never rescans the whole list.
    bounds: Option<Rect>,
    /// Per-command counters, accumulated as commands are recorded so frame
    /// diagnostics stay O(1) even when the cached list is reused unchanged.
    stats: DisplayListStats,
}

/// Owned recording buffer, or frozen commands shared between lists.
#[derive(Clone, Debug)]
enum CommandBuffer {
    Owned(Vec<DisplayCommand>),
    Shared(Arc<[DisplayCommand]>),
}

impl Default for CommandBuffer {
    fn default() -> Self {
        Self::Owned(Vec::new())
    }
}

impl PartialEq for DisplayList {
    fn eq(&self, other: &Self) -> bool {
        self.commands() == other.commands()
    }
}

/// The part of a frame that differs from the previously presented frame.
///
/// Retained runtimes report this alongside each display list so backends can
/// rasterize only what changed. [`FrameDamage::Full`] is the conservative
/// default and is always correct; a backend that cannot honor partial damage
/// may treat every value as `Full`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum FrameDamage {
    /// Rasterize the whole frame.
    #[default]
    Full,
    /// Only this logical-pixel region changed; the rest of the frame keeps its
    /// previous pixels. The region must cover every touched pixel, including
    /// effect overhang and the old placement of anything that moved.
    Region(Rect),
    /// The frame is identical to the previous one; no rasterization is needed.
    /// Backends still present the retained frame so the surface stays valid.
    Unchanged,
}

impl From<Option<Rect>> for FrameDamage {
    fn from(value: Option<Rect>) -> Self {
        match value {
            Some(rect) if !rect.is_empty() => Self::Region(rect),
            _ => Self::Unchanged,
        }
    }
}

impl DisplayList {
    /// Creates an empty display list.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            commands: CommandBuffer::Owned(Vec::new()),
            bounds: None,
            stats: DisplayListStats::EMPTY,
        }
    }

    /// Creates an empty display list with room for `capacity` commands.
    ///
    /// Retained runtimes can pre-size their frame buffer to avoid reallocating
    /// on the first frames of a new scene.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            commands: CommandBuffer::Owned(Vec::with_capacity(capacity)),
            bounds: None,
            stats: DisplayListStats::EMPTY,
        }
    }

    /// Removes every recorded command.
    ///
    /// An owned buffer keeps its allocated capacity, so reusing one display
    /// list across frames does not reallocate. A frozen list releases its
    /// shared handle and returns to an empty owned buffer.
    pub fn clear(&mut self) {
        match &mut self.commands {
            CommandBuffer::Owned(commands) => commands.clear(),
            CommandBuffer::Shared(_) => self.commands = CommandBuffer::Owned(Vec::new()),
        }
        self.bounds = None;
        self.stats = DisplayListStats::EMPTY;
    }

    /// Reserves capacity for at least `additional` more commands.
    pub fn reserve(&mut self, additional: usize) {
        self.owned_commands().reserve(additional);
    }

    /// Returns the paint commands in recording order.
    #[must_use]
    pub fn commands(&self) -> &[DisplayCommand] {
        match &self.commands {
            CommandBuffer::Owned(commands) => commands,
            CommandBuffer::Shared(commands) => commands,
        }
    }

    /// Returns the number of recorded commands.
    #[must_use]
    pub fn len(&self) -> usize {
        self.commands().len()
    }

    /// Returns whether no commands have been recorded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.commands().is_empty()
    }

    /// Returns per-command counters for profiling.
    #[must_use]
    pub fn stats(&self) -> DisplayListStats {
        self.stats
    }

    /// Returns a conservative bounding rectangle for all recorded paint.
    ///
    /// The result unions command bounds without applying transforms, so it is
    /// never smaller than the truly painted area. It is suitable for damage
    /// tracking and diagnostics, not for exact culling.
    #[must_use]
    pub fn bounds(&self) -> Option<Rect> {
        self.bounds
    }

    /// Appends all commands from `other` in recording order.
    ///
    /// When this list is empty and `other` is frozen, the commands are shared
    /// behind [`Arc`] instead of copied — the fast path for retained runtimes
    /// presenting an unchanged frame. Otherwise the commands are appended by
    /// value, preserving any already recorded here.
    pub fn extend_from(&mut self, other: &Self) {
        if self.is_empty()
            && let CommandBuffer::Shared(shared) = &other.commands
        {
            self.commands = CommandBuffer::Shared(Arc::clone(shared));
            self.bounds = other.bounds;
            self.stats = other.stats;
            return;
        }
        self.owned_commands().extend_from_slice(other.commands());
        self.bounds = match (self.bounds, other.bounds) {
            (Some(existing), Some(other)) => Some(existing.union(other)),
            (Some(existing), None) => Some(existing),
            (None, other) => other,
        };
        self.stats = merge_stats(self.stats, other.stats);
    }

    /// Freezes the recorded commands into shared storage.
    ///
    /// After freezing, cloning this list or appending it into an empty list
    /// shares the commands without copying them. Recording again transparently
    /// returns to an owned buffer (copy-on-write), leaving every shared copy
    /// untouched.
    pub fn freeze(&mut self) {
        let commands = std::mem::replace(&mut self.commands, CommandBuffer::Owned(Vec::new()));
        self.commands = match commands {
            CommandBuffer::Owned(commands) => CommandBuffer::Shared(Arc::from(commands)),
            shared @ CommandBuffer::Shared(_) => shared,
        };
    }

    pub(crate) fn push(&mut self, command: DisplayCommand) {
        count_command(&mut self.stats, &command);
        if let Some(rect) = command_bounds(&command) {
            self.bounds = Some(match self.bounds {
                Some(existing) => existing.union(rect),
                None => rect,
            });
        }
        self.owned_commands().push(command);
    }

    /// Returns the owned recording buffer, copying frozen commands once when
    /// a shared list is about to be mutated.
    fn owned_commands(&mut self) -> &mut Vec<DisplayCommand> {
        if let CommandBuffer::Shared(shared) = &self.commands {
            self.commands = CommandBuffer::Owned(shared.to_vec());
        }
        match &mut self.commands {
            CommandBuffer::Owned(commands) => commands,
            CommandBuffer::Shared(_) => {
                unreachable!("shared commands were just copied to an owned buffer")
            }
        }
    }
}

fn count_command(stats: &mut DisplayListStats, command: &DisplayCommand) {
    match command {
        DisplayCommand::FillRect { .. } => stats.fills += 1,
        DisplayCommand::FillRoundedRect { .. } => stats.rounded_fills += 1,
        DisplayCommand::StrokeRect { .. } => stats.strokes += 1,
        DisplayCommand::StrokeRoundedRect { .. } => stats.rounded_strokes += 1,
        DisplayCommand::Shadow { .. } => stats.shadows += 1,
        DisplayCommand::FillGradient { .. } => stats.gradients += 1,
        DisplayCommand::DrawText { .. } => stats.text_runs += 1,
        DisplayCommand::DrawImage { .. } => stats.images += 1,
        DisplayCommand::DrawTexture { .. } => stats.textures += 1,
        #[cfg(feature = "cubex")]
        DisplayCommand::DrawScene { .. } => stats.scenes += 1,
        DisplayCommand::PushClip { .. } => stats.clips += 1,
        DisplayCommand::PushLayer { .. } => stats.layers += 1,
        DisplayCommand::Save
        | DisplayCommand::Restore
        | DisplayCommand::Transform { .. }
        | DisplayCommand::PushOpacity { .. }
        | DisplayCommand::PopClip
        | DisplayCommand::PopOpacity
        | DisplayCommand::PopLayer => stats.state_changes += 1,
    }
}

fn merge_stats(a: DisplayListStats, b: DisplayListStats) -> DisplayListStats {
    DisplayListStats {
        fills: a.fills + b.fills,
        rounded_fills: a.rounded_fills + b.rounded_fills,
        strokes: a.strokes + b.strokes,
        rounded_strokes: a.rounded_strokes + b.rounded_strokes,
        shadows: a.shadows + b.shadows,
        gradients: a.gradients + b.gradients,
        text_runs: a.text_runs + b.text_runs,
        images: a.images + b.images,
        textures: a.textures + b.textures,
        scenes: a.scenes + b.scenes,
        clips: a.clips + b.clips,
        layers: a.layers + b.layers,
        state_changes: a.state_changes + b.state_changes,
    }
}

fn command_bounds(command: &DisplayCommand) -> Option<Rect> {
    match command {
        DisplayCommand::FillRect { rect, .. }
        | DisplayCommand::FillRoundedRect { rect, .. }
        | DisplayCommand::FillGradient { rect, .. }
        | DisplayCommand::PushClip { rect }
        | DisplayCommand::DrawImage {
            destination: rect, ..
        }
        | DisplayCommand::DrawTexture {
            destination: rect, ..
        } => Some(*rect),
        #[cfg(feature = "cubex")]
        DisplayCommand::DrawScene {
            destination: rect, ..
        } => Some(*rect),
        DisplayCommand::StrokeRect { rect, width, .. }
        | DisplayCommand::StrokeRoundedRect { rect, width, .. } => {
            Some(inflate(*rect, width * 0.5))
        }
        DisplayCommand::Shadow { rect, blur, .. } => Some(inflate(*rect, *blur)),
        DisplayCommand::DrawText { layout, origin } => Some(Rect::new(*origin, layout.size())),
        DisplayCommand::Save
        | DisplayCommand::Restore
        | DisplayCommand::Transform { .. }
        | DisplayCommand::PushOpacity { .. }
        | DisplayCommand::PopClip
        | DisplayCommand::PopOpacity
        // Layers are state: a culled push would orphan its pop, and the
        // commands inside contribute their own bounds.
        | DisplayCommand::PushLayer { .. }
        | DisplayCommand::PopLayer => None,
    }
}

fn inflate(rect: Rect, amount: f32) -> Rect {
    Rect::new(
        Point::new(rect.origin.x - amount, rect.origin.y - amount),
        drawen_core::Size::new(
            rect.size.width() + amount * 2.0,
            rect.size.height() + amount * 2.0,
        )
        .expect("inflating a finite rectangle stays valid"),
    )
}

/// One backend-neutral paint operation.
#[derive(Clone, Debug, PartialEq)]
pub enum DisplayCommand {
    /// Saves the current clip, transform, and opacity state.
    Save,
    /// Restores the most recently saved clip, transform, and opacity state.
    Restore,
    /// Concatenates an affine transform with the current transform.
    Transform {
        /// Transform expressed in logical-pixel coordinates.
        transform: Affine,
    },
    /// Paints a filled axis-aligned rectangle using source-over composition.
    FillRect {
        /// Bounds of the rectangle in logical pixels.
        rect: Rect,
        /// Unpremultiplied sRGBA source color.
        color: Color,
    },
    /// Paints a filled rectangle with rounded corners.
    FillRoundedRect {
        /// Bounds of the rectangle in logical pixels.
        rect: Rect,
        /// Corner radii and curve; a plain radius converts into uniform
        /// circular corners.
        corners: ShapeCorners,
        /// Unpremultiplied sRGBA source color.
        color: Color,
    },
    /// Paints an inside-and-outside centered rectangular border.
    StrokeRect {
        /// Bounds of the rectangle's centerline in logical pixels.
        rect: Rect,
        /// Border width in logical pixels.
        width: f32,
        /// Unpremultiplied sRGBA source color.
        color: Color,
    },
    /// Paints an inside-and-outside centered rounded rectangular border.
    StrokeRoundedRect {
        /// Bounds of the rounded rectangle's centerline in logical pixels.
        rect: Rect,
        /// Corner radii and curve on the centerline; a plain radius converts
        /// into uniform circular corners.
        corners: ShapeCorners,
        /// Border width in logical pixels.
        width: f32,
        /// Unpremultiplied sRGBA source color.
        color: Color,
    },
    /// Paints a soft drop shadow behind a rounded rectangle.
    ///
    /// The shape at `rect` is filled fully, then fades to transparent over
    /// `blur` logical pixels beyond its edge. Backends render this with an
    /// analytic blur rather than by compositing many stacked rectangles, so one
    /// shadow command stays cheap enough for hover states and popups.
    Shadow {
        /// Bounds of the solid part of the shadow in logical pixels.
        rect: Rect,
        /// Corner radii and curve; a plain radius converts into uniform
        /// circular corners.
        corners: ShapeCorners,
        /// Width of the soft falloff outside `rect`, in logical pixels.
        blur: f32,
        /// Unpremultiplied sRGBA shadow color.
        color: Color,
    },
    /// Paints a filled rectangle with a gradient, optionally with rounded
    /// corners.
    ///
    /// The gradient is shared with the caller so repainting an unchanged
    /// background does not copy its stop list. Backends shade gradients at
    /// full resolution: the software renderer evaluates every pixel
    /// analytically, and GPU renderers sample a small ramp texture per
    /// fragment.
    FillGradient {
        /// Bounds of the rectangle in logical pixels.
        rect: Rect,
        /// Corner radii and curve; a plain radius converts into uniform
        /// circular corners.
        corners: ShapeCorners,
        /// Gradient geometry and stops, shared with the caller.
        gradient: Arc<Gradient>,
    },
    /// Restricts all subsequent paint operations to the supplied rectangle.
    PushClip {
        /// Bounds of the clip in logical pixels.
        rect: Rect,
    },
    /// Removes the most recently pushed clip.
    PopClip,
    /// Multiplies the alpha of every subsequent draw command by `opacity`.
    ///
    /// Scopes nest multiplicatively. Backends clamp the value to `0.0..=1.0`
    /// and report a non-finite value as an error. [`DisplayCommand::Save`]
    /// snapshots the current opacity and [`DisplayCommand::Restore`] returns
    /// to it, while push/pop maintain their own nesting.
    PushOpacity {
        /// Alpha multiplier applied to every following draw command.
        opacity: f32,
    },
    /// Restores the opacity in effect before the most recent
    /// [`DisplayCommand::PushOpacity`].
    PopOpacity,
    /// Renders the following commands into an offscreen layer, then composites
    /// it once over the current target.
    ///
    /// The layer covers `bounds` in the current transform's logical pixels.
    /// Every command up to the matching [`DisplayCommand::PopLayer`] paints
    /// into the layer instead of the target; the pop blends the finished layer
    /// over the target with `opacity`, clipped to the rounded shape `corners`
    /// describes. Because the group is composed before it is faded, overlapping
    /// translucent siblings blend exactly once — the correctness
    /// [`DisplayCommand::PushOpacity`] cannot offer.
    ///
    /// A layer isolates state like [`DisplayCommand::Save`]: the transform,
    /// clips, and opacity in effect at the push continue inside, and the pop
    /// restores them. Layers nest. Backends clamp `opacity` to `0.0..=1.0` and
    /// report non-finite geometry as an error; an opacity of at least one with
    /// square corners is a plain rectangular clip and costs no offscreen.
    /// Content that ends exactly at `bounds` meets the clip edge with its own
    /// antialiasing, so the two coverages multiply there on every backend.
    PushLayer {
        /// Bounds of the layer in logical pixels.
        bounds: Rect,
        /// Corner radii and curve of the clip shape; a plain radius converts
        /// into uniform circular corners.
        corners: ShapeCorners,
        /// Alpha multiplier applied once to the composed layer.
        opacity: f32,
    },
    /// Composites the most recently pushed layer and restores the state in
    /// effect before its [`DisplayCommand::PushLayer`].
    PopLayer,
    /// Draws pre-laid-out text at the supplied top-left origin.
    DrawText {
        /// Pre-laid-out text data, shared with the caller so repainting an
        /// unchanged layout does not copy its glyph runs.
        layout: Arc<TextLayout>,
        /// Top-left text origin in logical pixels.
        origin: Point,
    },
    /// Draws a raster image scaled into the supplied destination rectangle.
    DrawImage {
        /// Source pixels in 8-bit sRGBA format, shared with the caller so
        /// repainting an unchanged image does not copy its pixel buffer.
        image: Arc<RasterImage>,
        /// Destination rectangle in logical pixels.
        destination: Rect,
    },
    /// Draws a GPU texture registered with the backend out of band.
    ///
    /// The software renderer cannot resolve these textures; it reports an
    /// unsupported-operation error instead.
    DrawTexture {
        /// Identifier previously registered with the GPU renderer.
        texture: TextureId,
        /// Destination rectangle in logical pixels.
        destination: Rect,
    },
    /// Draws a `CubeX` scene with a backend that understands 3D content.
    ///
    /// The GPU renderer rasterizes the scene with a depth-tested 3D pipeline and
    /// composites the result into `destination`. The software renderer keeps a
    /// deterministic fallback by rendering the same scene on the CPU.
    ///
    /// The scene is shared with the caller, so animating a camera or repainting
    /// an unchanged scene never copies mesh data.
    #[cfg(feature = "cubex")]
    DrawScene {
        /// Scene to render, shared with the caller.
        scene: Arc<cubex::Scene>,
        /// Camera that views the scene.
        camera: cubex::Camera,
        /// Destination rectangle in logical pixels.
        destination: Rect,
    },
}

/// Antialiasing slack added to shape bounds for damage culling.
const SHAPE_CULL_MARGIN: f32 = 2.0;

impl DisplayCommand {
    /// Returns conservative bounds of the pixels this command can touch,
    /// mapped through `transform`.
    ///
    /// The bounds include stroke width, shadow falloff, antialiasing slack,
    /// and the transform, so a backend may safely skip a command whose bounds
    /// do not intersect its damage region. Returns `None` for state commands
    /// and for geometry that cannot be bounded, such as a non-finite
    /// transform; callers must not cull in that case.
    #[must_use]
    pub fn conservative_bounds(&self, transform: Affine) -> Option<Rect> {
        let (bounds, margin) = match self {
            Self::FillRect { rect, .. }
            | Self::FillRoundedRect { rect, .. }
            | Self::FillGradient { rect, .. } => (*rect, SHAPE_CULL_MARGIN),
            Self::StrokeRect { rect, width, .. } | Self::StrokeRoundedRect { rect, width, .. } => {
                (*rect, width * 0.5 + SHAPE_CULL_MARGIN)
            }
            Self::Shadow { rect, blur, .. } => (*rect, blur + SHAPE_CULL_MARGIN),
            Self::DrawText { layout, origin } => {
                // Glyph bitmaps can overshoot the advance-based layout size
                // (negative bearings, italic overhang), so text gets a margin
                // proportional to its line height instead of a fixed slack.
                let margin = layout.size().height() * 0.5 + SHAPE_CULL_MARGIN;
                (Rect::new(*origin, layout.size()), margin)
            }
            Self::DrawImage { destination, .. } | Self::DrawTexture { destination, .. } => {
                (*destination, SHAPE_CULL_MARGIN)
            }
            #[cfg(feature = "cubex")]
            Self::DrawScene { destination, .. } => (*destination, SHAPE_CULL_MARGIN),
            Self::Save
            | Self::Restore
            | Self::Transform { .. }
            | Self::PushClip { .. }
            | Self::PopClip
            | Self::PushOpacity { .. }
            | Self::PopOpacity
            | Self::PushLayer { .. }
            | Self::PopLayer => return None,
        };
        let bounds = inflate(bounds, margin);
        let points = [
            bounds.origin,
            Point::new(bounds.right(), bounds.origin.y),
            Point::new(bounds.origin.x, bounds.bottom()),
            Point::new(bounds.right(), bounds.bottom()),
        ]
        .map(|point| transform.transform_point(point));
        let min_x = points
            .iter()
            .map(|point| point.x)
            .fold(f32::INFINITY, f32::min);
        let min_y = points
            .iter()
            .map(|point| point.y)
            .fold(f32::INFINITY, f32::min);
        let max_x = points
            .iter()
            .map(|point| point.x)
            .fold(f32::NEG_INFINITY, f32::max);
        let max_y = points
            .iter()
            .map(|point| point.y)
            .fold(f32::NEG_INFINITY, f32::max);
        if !min_x.is_finite() || !min_y.is_finite() || !max_x.is_finite() || !max_y.is_finite() {
            return None;
        }
        Some(Rect::new(
            Point::new(min_x, min_y),
            drawen_core::Size::new(max_x - min_x, max_y - min_y).ok()?,
        ))
    }
}

/// Identifies a GPU texture supplied to a renderer outside the display list.
///
/// Drawen's browser layer allocates a shared Servo texture and registers it with
/// the GPU renderer under one of these identifiers. Display lists then refer to
/// the texture without owning it.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TextureId(u64);

impl TextureId {
    /// Wraps a raw identifier supplied by a renderer or browser layer.
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the raw identifier.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use drawen_core::{Color, Point, Rect, Size};

    use super::{CommandBuffer, DisplayCommand, DisplayList, DisplayListStats};

    fn rect() -> Rect {
        Rect::new(Point::ZERO, Size::new(1.0, 1.0).expect("valid test size"))
    }

    fn owned_capacity(list: &DisplayList) -> usize {
        match &list.commands {
            CommandBuffer::Owned(commands) => commands.capacity(),
            CommandBuffer::Shared(_) => panic!("expected an owned recording buffer"),
        }
    }

    fn shared_handle(list: &DisplayList) -> std::sync::Arc<[DisplayCommand]> {
        match &list.commands {
            CommandBuffer::Shared(commands) => std::sync::Arc::clone(commands),
            CommandBuffer::Owned(_) => panic!("expected frozen shared commands"),
        }
    }

    #[test]
    fn clear_retains_the_command_buffer_for_reuse() {
        let mut list = DisplayList::with_capacity(16);
        assert!(owned_capacity(&list) >= 16);
        list.push(DisplayCommand::FillRect {
            rect: rect(),
            color: Color::BLACK,
        });
        let capacity = owned_capacity(&list);

        list.clear();

        assert!(list.is_empty());
        assert_eq!(owned_capacity(&list), capacity);
        list.push(DisplayCommand::FillRect {
            rect: rect(),
            color: Color::WHITE,
        });
        assert_eq!(list.len(), 1);
        assert_eq!(owned_capacity(&list), capacity);
    }

    #[test]
    fn appending_a_frozen_list_into_an_empty_list_shares_the_commands() {
        let mut retained = DisplayList::new();
        retained.push(DisplayCommand::FillRect {
            rect: rect(),
            color: Color::BLACK,
        });
        retained.freeze();
        let handle = shared_handle(&retained);

        let mut frame = DisplayList::new();
        frame.extend_from(&retained);

        assert!(std::sync::Arc::ptr_eq(&handle, &shared_handle(&frame)));
        assert_eq!(frame, retained);
        // A second retained frame shares the same allocation again.
        let mut next_frame = DisplayList::new();
        next_frame.extend_from(&retained);
        assert!(std::sync::Arc::ptr_eq(&handle, &shared_handle(&next_frame)));
    }

    #[test]
    fn appending_after_recorded_commands_copies_instead_of_sharing() {
        let mut retained = DisplayList::new();
        retained.push(DisplayCommand::FillRect {
            rect: rect(),
            color: Color::BLACK,
        });
        retained.freeze();

        let mut frame = DisplayList::new();
        frame.push(DisplayCommand::Save);
        frame.extend_from(&retained);

        assert_eq!(frame.len(), 2);
        assert!(matches!(frame.commands, CommandBuffer::Owned(_)));
    }

    #[test]
    fn recording_into_a_frozen_list_copies_on_write() {
        let mut retained = DisplayList::new();
        retained.push(DisplayCommand::FillRect {
            rect: rect(),
            color: Color::BLACK,
        });
        retained.freeze();
        let mut frame = DisplayList::new();
        frame.extend_from(&retained);

        frame.push(DisplayCommand::Restore);

        assert_eq!(frame.len(), 2);
        assert_eq!(retained.len(), 1);
        assert!(matches!(frame.commands, CommandBuffer::Owned(_)));
        assert!(matches!(retained.commands, CommandBuffer::Shared(_)));
    }

    #[test]
    fn clearing_a_frozen_list_releases_the_shared_handle() {
        let mut retained = DisplayList::new();
        retained.push(DisplayCommand::FillRect {
            rect: rect(),
            color: Color::BLACK,
        });
        retained.freeze();
        let handle = shared_handle(&retained);
        let mut frame = DisplayList::new();
        frame.extend_from(&retained);

        frame.clear();

        assert!(frame.is_empty());
        assert_eq!(std::sync::Arc::strong_count(&handle), 2);
    }

    #[test]
    fn bounds_accumulate_incrementally_across_record_share_and_clear() {
        let a = Rect::new(Point::ZERO, Size::new(10.0, 10.0).expect("valid size"));
        let b = Rect::new(
            Point::new(20.0, 5.0),
            Size::new(10.0, 10.0).expect("valid size"),
        );
        let mut list = DisplayList::new();
        assert_eq!(list.bounds(), None);
        list.push(DisplayCommand::FillRect {
            rect: a,
            color: Color::BLACK,
        });
        assert_eq!(list.bounds(), Some(a));
        // A state command contributes no region.
        list.push(DisplayCommand::Save);
        list.push(DisplayCommand::FillRect {
            rect: b,
            color: Color::WHITE,
        });
        let union = a.union(b);
        assert_eq!(list.bounds(), Some(union));

        // Freezing and sharing into an empty frame preserves the region.
        list.freeze();
        let mut frame = DisplayList::new();
        frame.extend_from(&list);
        assert_eq!(frame.bounds(), Some(union));

        // Recording into the shared frame copies on write and unions the new rect.
        let c = Rect::new(
            Point::new(-5.0, 30.0),
            Size::new(4.0, 4.0).expect("valid size"),
        );
        frame.push(DisplayCommand::FillRect {
            rect: c,
            color: Color::BLACK,
        });
        assert_eq!(frame.bounds(), Some(union.union(c)));

        frame.clear();
        assert_eq!(frame.bounds(), None);
    }

    #[test]
    fn stats_accumulate_incrementally_and_merge_on_append() {
        let mut list = DisplayList::new();
        assert_eq!(list.stats(), DisplayListStats::default());
        list.push(DisplayCommand::FillRect {
            rect: rect(),
            color: Color::BLACK,
        });
        list.push(DisplayCommand::Save);
        list.push(DisplayCommand::PushClip { rect: rect() });
        let stats = list.stats();
        assert_eq!(stats.fills, 1);
        assert_eq!(stats.state_changes, 1);
        assert_eq!(stats.clips, 1);
        assert_eq!(stats.commands(), list.len());

        // Sharing a frozen frame carries its counters without a rescan.
        list.freeze();
        let mut frame = DisplayList::new();
        frame.extend_from(&list);
        assert_eq!(frame.stats(), stats);

        frame.push(DisplayCommand::FillRect {
            rect: rect(),
            color: Color::WHITE,
        });
        assert_eq!(frame.stats().fills, 2);
        assert_eq!(frame.stats().commands(), frame.len());

        frame.clear();
        assert_eq!(frame.stats(), DisplayListStats::default());
    }

    #[test]
    fn stroke_bounds_include_the_border_width() {
        let mut list = DisplayList::new();
        list.push(DisplayCommand::StrokeRect {
            rect: Rect::new(
                Point::new(10.0, 10.0),
                Size::new(20.0, 20.0).expect("valid size"),
            ),
            width: 4.0,
            color: Color::WHITE,
        });
        assert_eq!(
            list.bounds(),
            Some(Rect::new(
                Point::new(8.0, 8.0),
                Size::new(24.0, 24.0).expect("valid size")
            ))
        );
    }

    #[test]
    fn conservative_bounds_apply_transform_and_margin() {
        let command = DisplayCommand::FillRect {
            rect: Rect::new(Point::ZERO, Size::new(10.0, 10.0).expect("valid size")),
            color: Color::WHITE,
        };
        let bounds = command
            .conservative_bounds(drawen_core::Affine::translate(100.0, 50.0))
            .expect("finite geometry is bounded");
        assert_eq!(
            bounds,
            Rect::new(
                Point::new(98.0, 48.0),
                Size::new(14.0, 14.0).expect("valid size")
            )
        );
        assert!(
            command
                .conservative_bounds(drawen_core::Affine::IDENTITY)
                .is_some()
        );
    }

    #[test]
    fn conservative_bounds_skip_state_commands() {
        assert!(
            DisplayCommand::Save
                .conservative_bounds(drawen_core::Affine::IDENTITY)
                .is_none()
        );
        assert!(
            DisplayCommand::PushClip { rect: rect() }
                .conservative_bounds(drawen_core::Affine::IDENTITY)
                .is_none()
        );
    }

    #[test]
    fn frame_damage_maps_optional_regions() {
        use super::FrameDamage;
        assert_eq!(FrameDamage::from(None), FrameDamage::Unchanged);
        assert_eq!(FrameDamage::from(Some(Rect::ZERO)), FrameDamage::Unchanged);
        assert_eq!(FrameDamage::from(Some(rect())), FrameDamage::Region(rect()));
    }
}
