use std::sync::Arc;

use drawen_core::{Affine, Color, CornerRadii, Point, Rect, ShapeCorners};

use crate::{FillRule, Gradient, ImageFilter, Path, RasterImage, StrokeStyle, TextLayout};

/// The maximum number of Kawase down/up iterations a backdrop blur runs.
///
/// Each iteration doubles the blur's reach, so eight cover a physical radius
/// of 256 pixels — far past any scrim — while bounding the pass count and the
/// pooled targets a single blur can hold.
pub const BACKDROP_MAX_PASSES: usize = 8;

/// Returns the Kawase iteration count for a backdrop blur of `radius` logical
/// pixels at `scale_factor`, captured into a `width` by `height` physical
/// buffer.
///
/// Every backend derives its pass count here so the software reference and
/// the GPU executors blur identically: one iteration per doubling of the
/// physical radius, clamped to `1..=`[`BACKDROP_MAX_PASSES`] and to the number
/// of times the buffer can halve before a dimension would reach zero. A
/// non-positive radius or an empty buffer returns zero.
#[must_use]
pub fn backdrop_passes(radius: f32, scale_factor: f32, width: u32, height: u32) -> usize {
    let physical = radius * scale_factor;
    if physical.is_nan() || physical <= 0.0 || width == 0 || height == 0 {
        return 0;
    }
    let mut passes = 1;
    let mut reach = 2.0;
    while reach < physical && passes < BACKDROP_MAX_PASSES {
        reach *= 2.0;
        passes += 1;
    }
    let smaller = width.min(height);
    while passes > 1 && (smaller >> (passes - 1)) == 0 {
        passes -= 1;
    }
    passes
}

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
    /// Number of backdrop blurs recorded.
    pub backdrops: usize,
    /// Number of save/restore and transform state operations.
    pub state_changes: usize,
    /// Number of line, circle, ellipse, and arc primitives recorded.
    pub primitives: usize,
    /// Number of vector path fill/stroke operations recorded.
    pub paths: usize,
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
        backdrops: 0,
        state_changes: 0,
        primitives: 0,
        paths: 0,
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
            + self.backdrops
            + self.state_changes
            + self.primitives
            + self.paths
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
    Shared(Arc<Vec<DisplayCommand>>),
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

/// Maximum number of disjoint damage rectangles tracked before coalescing.
///
/// Eight rectangles cover simultaneous local updates (a caret in an editor, a
/// status-bar readout, hover transitions, progress indicators) without heap
/// allocation. Once full, adding another rectangle merges the pair whose union
/// adds the least wasted area.
pub const MAX_DAMAGE_RECTS: usize = 8;

/// A bounded, stack-allocated set of non-empty disjoint damage rectangles.
///
/// Kept `Copy` so frame diagnostics and [`FrameDamage`] stay cheap value types
/// with zero heap allocations. Overlapping or touching rectangles coalesce
/// automatically so no pixel is cleared or repainted twice; when more than
/// [`MAX_DAMAGE_RECTS`] disjoint rectangles accumulate, the pair whose union
/// wastes the least area merges so the set stays bounded.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DamageRegion {
    rects: [Rect; MAX_DAMAGE_RECTS],
    len: u8,
}

impl Default for DamageRegion {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl DamageRegion {
    /// An empty damage set containing no rectangles.
    pub const EMPTY: Self = Self {
        rects: [Rect::ZERO; MAX_DAMAGE_RECTS],
        len: 0,
    };

    /// Creates a damage set containing `rect`, or [`Self::EMPTY`] when `rect`
    /// is empty.
    #[must_use]
    pub fn from_rect(rect: Rect) -> Self {
        let mut region = Self::EMPTY;
        region.add(rect);
        region
    }

    /// Returns whether no damaged rectangles are recorded.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns the number of disjoint damaged rectangles recorded.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len as usize
    }

    /// Returns the recorded disjoint damaged rectangles.
    #[must_use]
    pub fn rects(&self) -> &[Rect] {
        &self.rects[..self.len as usize]
    }

    /// Returns the bounding box covering every recorded rectangle, or `None`
    /// when empty.
    #[must_use]
    pub fn bounds(&self) -> Option<Rect> {
        let mut iter = self.rects().iter().copied();
        let first = iter.next()?;
        Some(iter.fold(first, Rect::union))
    }

    /// Adds `rect` to the set, coalescing any overlapping or touching
    /// rectangles and merging the least-wasteful pair when full.
    pub fn add(&mut self, mut rect: Rect) {
        if rect.is_empty() {
            return;
        }
        // Coalesce with every existing rectangle that overlaps or touches
        // `rect`, repeating after each union because the enlarged box may now
        // meet another rectangle.
        let mut index = 0;
        while index < self.len as usize {
            if rects_overlap_or_touch(rect, self.rects[index]) {
                rect = rect.union(self.rects[index]);
                self.len -= 1;
                self.rects[index] = self.rects[self.len as usize];
                index = 0;
            } else {
                index += 1;
            }
        }
        if (self.len as usize) < MAX_DAMAGE_RECTS {
            self.rects[self.len as usize] = rect;
            self.len += 1;
            return;
        }
        // At capacity: pick the pair among the `MAX_DAMAGE_RECTS + 1`
        // candidates whose union wastes the least area.
        let mut candidates = [Rect::ZERO; MAX_DAMAGE_RECTS + 1];
        candidates[..MAX_DAMAGE_RECTS].copy_from_slice(&self.rects);
        candidates[MAX_DAMAGE_RECTS] = rect;
        let mut best_pair = (0usize, 1usize);
        let mut best_waste = f32::INFINITY;
        let mut best_union_area = f32::INFINITY;
        for i in 0..candidates.len() {
            let area_i = rect_area(candidates[i]);
            for j in (i + 1)..candidates.len() {
                let union = candidates[i].union(candidates[j]);
                let union_area = rect_area(union);
                let waste = union_area - area_i - rect_area(candidates[j]);
                if waste < best_waste
                    || ((waste - best_waste).abs() <= f32::EPSILON && union_area < best_union_area)
                {
                    best_waste = waste;
                    best_union_area = union_area;
                    best_pair = (i, j);
                }
            }
        }
        let merged = candidates[best_pair.0].union(candidates[best_pair.1]);
        self.len = 0;
        for (i, &candidate) in candidates.iter().enumerate() {
            if i != best_pair.0 && i != best_pair.1 {
                self.rects[self.len as usize] = candidate;
                self.len += 1;
            }
        }
        // Re-insert `merged` through `add` so any newly created overlap is also
        // coalesced, preserving strict disjointness.
        self.add(merged);
    }

    /// Adds every rectangle from `other` into this set.
    pub fn extend(&mut self, other: &Self) {
        for &rect in other.rects() {
            self.add(rect);
        }
    }

    /// Clears every recorded rectangle.
    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// Returns whether `rect` intersects any rectangle in this set.
    #[must_use]
    pub fn intersects_rect(&self, rect: Rect) -> bool {
        if rect.is_empty() {
            return false;
        }
        self.rects()
            .iter()
            .any(|&damage| !damage.intersection(rect).is_empty())
    }
}

fn rects_overlap_or_touch(a: Rect, b: Rect) -> bool {
    a.origin.x <= b.right()
        && b.origin.x <= a.right()
        && a.origin.y <= b.bottom()
        && b.origin.y <= a.bottom()
}

fn rect_area(rect: Rect) -> f32 {
    rect.size.width() * rect.size.height()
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
    /// Multiple disjoint logical-pixel regions changed; pixels outside these
    /// rectangles keep their previous values.
    Regions(DamageRegion),
    /// The frame is identical to the previous one; no rasterization is needed.
    /// Backends still present the retained frame so the surface stays valid.
    Unchanged,
}

impl FrameDamage {
    /// Returns the bounding box covering all damaged regions, or `None` for
    /// [`Self::Full`] and [`Self::Unchanged`].
    #[must_use]
    pub fn bounds(self) -> Option<Rect> {
        match self {
            Self::Region(rect) if !rect.is_empty() => Some(rect),
            Self::Regions(region) => region.bounds(),
            _ => None,
        }
    }
}

impl From<Option<Rect>> for FrameDamage {
    fn from(value: Option<Rect>) -> Self {
        match value {
            Some(rect) if !rect.is_empty() => Self::Region(rect),
            _ => Self::Unchanged,
        }
    }
}

impl From<DamageRegion> for FrameDamage {
    fn from(region: DamageRegion) -> Self {
        match region.rects() {
            [] => Self::Unchanged,
            [only] => Self::Region(*only),
            _ => Self::Regions(region),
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
    /// list across frames does not reallocate. A uniquely-held frozen list
    /// unwraps its `Arc<Vec<_>>` and reuses its capacity too; a shared frozen
    /// list releases its handle and returns to an empty owned buffer.
    pub fn clear(&mut self) {
        let current = std::mem::replace(&mut self.commands, CommandBuffer::Owned(Vec::new()));
        self.commands = match current {
            CommandBuffer::Owned(mut commands) => {
                commands.clear();
                CommandBuffer::Owned(commands)
            }
            CommandBuffer::Shared(shared) => match Arc::try_unwrap(shared) {
                Ok(mut commands) => {
                    commands.clear();
                    CommandBuffer::Owned(commands)
                }
                Err(_) => CommandBuffer::Owned(Vec::new()),
            },
        };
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

    /// Returns the union of logical bounds of every backdrop blur that samples
    /// the frame target, or `None` when the list records none.
    ///
    /// A backdrop blur samples pixels painted earlier in the same frame, so
    /// backends union these bounds into the frame's repaint region: outside it
    /// the target retains the previous frame's finished output — including the
    /// previous blur and scrim — and sampling that would accumulate feedback.
    /// Backdrops inside offscreen layers sample the layer buffer, which is
    /// repainted in full every frame, so they do not expand frame damage.
    /// Bounds map through the recorded transforms; clips are ignored, so the
    /// result is conservative.
    #[must_use]
    pub fn backdrop_damage_bounds(&self) -> Option<Rect> {
        if self.stats.backdrops == 0 {
            return None;
        }
        let mut transform = Affine::IDENTITY;
        let mut saved = Vec::new();
        // One entry per open layer: whether it isolates draws offscreen.
        let mut layers: Vec<bool> = Vec::new();
        let mut union: Option<Rect> = None;
        for command in self.commands() {
            match command {
                DisplayCommand::Save => saved.push(transform),
                DisplayCommand::Restore => {
                    if let Some(previous) = saved.pop() {
                        transform = previous;
                    }
                }
                DisplayCommand::Transform { transform: next } => {
                    transform = next.then(transform);
                }
                DisplayCommand::PushLayer {
                    corners, opacity, ..
                } => {
                    saved.push(transform);
                    layers.push(!(*opacity >= 1.0 && corners.radii == CornerRadii::ZERO));
                }
                DisplayCommand::PopLayer => {
                    if let Some(previous) = saved.pop() {
                        transform = previous;
                    }
                    layers.pop();
                }
                DisplayCommand::BackdropBlur { .. } => {
                    if layers.iter().any(|offscreen| *offscreen) || !transform.is_finite() {
                        continue;
                    }
                    if let Some(rect) = command.conservative_bounds(transform) {
                        union = Some(match union {
                            Some(existing) => existing.union(rect),
                            None => rect,
                        });
                    }
                }
                _ => {}
            }
        }
        union
    }

    /// Collects the transform-aware logical bounds of every backdrop blur that
    /// samples the frame target (skipping backdrops isolated inside offscreen
    /// layers).
    fn frame_backdrop_rects(&self) -> Vec<Rect> {
        let mut rects = Vec::new();
        if self.stats.backdrops == 0 {
            return rects;
        }
        let mut transform = Affine::IDENTITY;
        let mut saved = Vec::new();
        // One entry per open layer: whether it isolates draws offscreen.
        let mut layers: Vec<bool> = Vec::new();
        for command in self.commands() {
            match command {
                DisplayCommand::Save => saved.push(transform),
                DisplayCommand::Restore => {
                    if let Some(previous) = saved.pop() {
                        transform = previous;
                    }
                }
                DisplayCommand::Transform { transform: next } => {
                    transform = next.then(transform);
                }
                DisplayCommand::PushLayer {
                    corners, opacity, ..
                } => {
                    saved.push(transform);
                    layers.push(!(*opacity >= 1.0 && corners.radii == CornerRadii::ZERO));
                }
                DisplayCommand::PopLayer => {
                    if let Some(previous) = saved.pop() {
                        transform = previous;
                    }
                    layers.pop();
                }
                DisplayCommand::BackdropBlur { .. } => {
                    if layers.iter().any(|offscreen| *offscreen) || !transform.is_finite() {
                        continue;
                    }
                    if let Some(rect) = command.conservative_bounds(transform) {
                        rects.push(rect);
                    }
                }
                _ => {}
            }
        }
        rects
    }

    /// Expands a single logical damage rectangle so every frame-level backdrop
    /// blur that intersects it is fully covered, repeating transitively if an
    /// expanded rectangle meets another backdrop.
    ///
    /// Backdrops that do not intersect the damage are left out: their finished
    /// blur is already preserved in the retained target and backends cull them
    /// instead of re-blurring them.
    #[must_use]
    pub fn expand_damage_rect_for_backdrops(&self, mut damage: Rect) -> Rect {
        if self.stats.backdrops == 0 || damage.is_empty() {
            return damage;
        }
        let mut backdrops = self.frame_backdrop_rects();
        let mut changed = true;
        while changed {
            changed = false;
            let mut index = 0;
            while index < backdrops.len() {
                if damage.intersection(backdrops[index]).is_empty() {
                    index += 1;
                } else {
                    damage = damage.union(backdrops.swap_remove(index));
                    changed = true;
                }
            }
        }
        damage
    }

    /// Expands a [`DamageRegion`] so every frame-level backdrop blur that
    /// intersects any damaged rectangle is fully covered, repeating
    /// transitively if an expanded region meets another backdrop.
    pub fn expand_damage_for_backdrops(&self, regions: &mut DamageRegion) {
        if self.stats.backdrops == 0 || regions.is_empty() {
            return;
        }
        let mut backdrops = self.frame_backdrop_rects();
        let mut changed = true;
        while changed {
            changed = false;
            let mut index = 0;
            while index < backdrops.len() {
                if regions.intersects_rect(backdrops[index]) {
                    regions.add(backdrops.swap_remove(index));
                    changed = true;
                } else {
                    index += 1;
                }
            }
        }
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

    /// Appends `other` wrapped in a `Save` / `Transform(Affine::translate(offset))` /
    /// `Restore` scope, enabling cheap multi-layer frame assembly (wallpaper →
    /// client windows → shell UI surfaces from multiple `UiRuntime`s).
    ///
    /// No-op when `other` is empty; omits the transform scope when `offset` is
    /// [`Point::ZERO`].
    pub fn append_translated(&mut self, other: &Self, offset: Point) {
        if other.is_empty() {
            return;
        }
        if offset == Point::ZERO {
            self.extend_from(other);
            return;
        }
        self.append_transformed(other, Affine::translate(offset.x, offset.y));
    }

    /// Appends `other` wrapped in a `Save` / `Transform(transform)` / `Restore`
    /// scope.
    ///
    /// No-op when `other` is empty; omits the scope when `transform` is
    /// [`Affine::IDENTITY`].
    pub fn append_transformed(&mut self, other: &Self, transform: Affine) {
        if other.is_empty() {
            return;
        }
        if transform == Affine::IDENTITY {
            self.extend_from(other);
            return;
        }
        self.push(DisplayCommand::Save);
        self.push(DisplayCommand::Transform { transform });
        self.extend_from(other);
        self.push(DisplayCommand::Restore);
    }

    /// Appends a contiguous slice of commands in recording order.
    ///
    /// Used by retained runtimes to splice unchanged subtrees from a previous
    /// frame's display list without re-recording their widgets.
    pub fn extend_from_slice(&mut self, commands: &[DisplayCommand]) {
        if commands.is_empty() {
            return;
        }
        for command in commands {
            count_command(&mut self.stats, command);
            if let Some(rect) = command_bounds(command) {
                self.bounds = Some(match self.bounds {
                    Some(existing) => existing.union(rect),
                    None => rect,
                });
            }
        }
        self.owned_commands().extend_from_slice(commands);
    }

    /// Returns whether this list has exclusive ownership of its command buffer.
    ///
    /// A frozen list is still uniquely owned once every previous frame's handle
    /// has been dropped, allowing [`Self::patch_range`] to update a dirty
    /// subtree in place without copying unchanged commands.
    #[must_use]
    pub fn is_unique(&self) -> bool {
        match &self.commands {
            CommandBuffer::Owned(_) => true,
            CommandBuffer::Shared(shared) => {
                Arc::strong_count(shared) == 1 && Arc::weak_count(shared) == 0
            }
        }
    }

    /// Replaces `range` in place with `replacement`'s commands when the lengths
    /// match and this list owns its buffer exclusively.
    ///
    /// Returns `true` when the range was patched in place, and `false` when the
    /// lengths differ, the range is out of bounds, or another clone shares the
    /// frozen buffer (leaving this list untouched).
    pub fn patch_range(&mut self, range: std::ops::Range<usize>, replacement: &Self) -> bool {
        if range.len() != replacement.len() || range.end > self.len() {
            return false;
        }
        let commands: &mut [DisplayCommand] = match &mut self.commands {
            CommandBuffer::Owned(vec) => vec.as_mut_slice(),
            CommandBuffer::Shared(arc) => {
                let Some(slice) = Arc::get_mut(arc) else {
                    return false;
                };
                slice
            }
        };
        let target = &mut commands[range];
        let source = replacement.commands();
        if target == source {
            return true;
        }
        for command in target.iter() {
            uncount_command(&mut self.stats, command);
        }
        self.stats = merge_stats(self.stats, replacement.stats);
        if let Some(rect) = replacement.bounds {
            self.bounds = Some(match self.bounds {
                Some(existing) => existing.union(rect),
                None => rect,
            });
        }
        target.clone_from_slice(source);
        true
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
            CommandBuffer::Owned(commands) => CommandBuffer::Shared(Arc::new(commands)),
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

    /// Returns the owned recording buffer, unwrapping a uniquely-held shared
    /// list without copying or cloning frozen commands once when shared.
    fn owned_commands(&mut self) -> &mut Vec<DisplayCommand> {
        if matches!(self.commands, CommandBuffer::Shared(_)) {
            let current = std::mem::replace(&mut self.commands, CommandBuffer::Owned(Vec::new()));
            self.commands = match current {
                CommandBuffer::Shared(shared) => match Arc::try_unwrap(shared) {
                    Ok(commands) => CommandBuffer::Owned(commands),
                    Err(shared) => CommandBuffer::Owned((*shared).clone()),
                },
                owned @ CommandBuffer::Owned(_) => owned,
            };
        }
        match &mut self.commands {
            CommandBuffer::Owned(commands) => commands,
            CommandBuffer::Shared(_) => {
                unreachable!("shared commands were just unwrapped or copied to an owned buffer")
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
        DisplayCommand::Shadow { .. } | DisplayCommand::InsetShadow(_) => stats.shadows += 1,
        DisplayCommand::FillGradient { .. } => stats.gradients += 1,
        DisplayCommand::DrawText { .. } => stats.text_runs += 1,
        DisplayCommand::DrawImage { .. } | DisplayCommand::DrawImageRegion { .. } => {
            stats.images += 1;
        }
        DisplayCommand::DrawTexture { .. } => stats.textures += 1,
        #[cfg(feature = "cubex")]
        DisplayCommand::DrawScene { .. } => stats.scenes += 1,
        DisplayCommand::PushClip { .. }
        | DisplayCommand::PushRoundedClip { .. }
        | DisplayCommand::PushPathClip { .. } => stats.clips += 1,
        DisplayCommand::PushLayer { .. } => stats.layers += 1,
        DisplayCommand::BackdropBlur { .. } => stats.backdrops += 1,
        DisplayCommand::DrawLine { .. }
        | DisplayCommand::FillCircle { .. }
        | DisplayCommand::StrokeCircle { .. }
        | DisplayCommand::FillEllipse { .. }
        | DisplayCommand::StrokeEllipse { .. }
        | DisplayCommand::StrokeArc { .. } => stats.primitives += 1,
        DisplayCommand::FillPath { .. } | DisplayCommand::StrokePath { .. } => stats.paths += 1,
        DisplayCommand::Save
        | DisplayCommand::Restore
        | DisplayCommand::Transform { .. }
        | DisplayCommand::PushOpacity { .. }
        | DisplayCommand::PopClip
        | DisplayCommand::PopOpacity
        | DisplayCommand::PopLayer => stats.state_changes += 1,
    }
}

fn uncount_command(stats: &mut DisplayListStats, command: &DisplayCommand) {
    match command {
        DisplayCommand::FillRect { .. } => stats.fills = stats.fills.saturating_sub(1),
        DisplayCommand::FillRoundedRect { .. } => {
            stats.rounded_fills = stats.rounded_fills.saturating_sub(1);
        }
        DisplayCommand::StrokeRect { .. } => stats.strokes = stats.strokes.saturating_sub(1),
        DisplayCommand::StrokeRoundedRect { .. } => {
            stats.rounded_strokes = stats.rounded_strokes.saturating_sub(1);
        }
        DisplayCommand::Shadow { .. } | DisplayCommand::InsetShadow(_) => {
            stats.shadows = stats.shadows.saturating_sub(1);
        }
        DisplayCommand::FillGradient { .. } => {
            stats.gradients = stats.gradients.saturating_sub(1);
        }
        DisplayCommand::DrawText { .. } => stats.text_runs = stats.text_runs.saturating_sub(1),
        DisplayCommand::DrawImage { .. } | DisplayCommand::DrawImageRegion { .. } => {
            stats.images = stats.images.saturating_sub(1);
        }
        DisplayCommand::DrawTexture { .. } => stats.textures = stats.textures.saturating_sub(1),
        #[cfg(feature = "cubex")]
        DisplayCommand::DrawScene { .. } => stats.scenes = stats.scenes.saturating_sub(1),
        DisplayCommand::PushClip { .. }
        | DisplayCommand::PushRoundedClip { .. }
        | DisplayCommand::PushPathClip { .. } => stats.clips = stats.clips.saturating_sub(1),
        DisplayCommand::PushLayer { .. } => stats.layers = stats.layers.saturating_sub(1),
        DisplayCommand::BackdropBlur { .. } => {
            stats.backdrops = stats.backdrops.saturating_sub(1);
        }
        DisplayCommand::DrawLine { .. }
        | DisplayCommand::FillCircle { .. }
        | DisplayCommand::StrokeCircle { .. }
        | DisplayCommand::FillEllipse { .. }
        | DisplayCommand::StrokeEllipse { .. }
        | DisplayCommand::StrokeArc { .. } => {
            stats.primitives = stats.primitives.saturating_sub(1);
        }
        DisplayCommand::FillPath { .. } | DisplayCommand::StrokePath { .. } => {
            stats.paths = stats.paths.saturating_sub(1);
        }
        DisplayCommand::Save
        | DisplayCommand::Restore
        | DisplayCommand::Transform { .. }
        | DisplayCommand::PushOpacity { .. }
        | DisplayCommand::PopClip
        | DisplayCommand::PopOpacity
        | DisplayCommand::PopLayer => stats.state_changes = stats.state_changes.saturating_sub(1),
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
        backdrops: a.backdrops + b.backdrops,
        state_changes: a.state_changes + b.state_changes,
        primitives: a.primitives + b.primitives,
        paths: a.paths + b.paths,
    }
}

fn command_bounds(command: &DisplayCommand) -> Option<Rect> {
    match command {
        DisplayCommand::FillRect { rect, .. }
        | DisplayCommand::FillRoundedRect { rect, .. }
        | DisplayCommand::FillGradient { rect, .. }
        | DisplayCommand::FillEllipse { rect, .. }
        | DisplayCommand::PushClip { rect }
        | DisplayCommand::PushRoundedClip { rect, .. }
        | DisplayCommand::BackdropBlur { bounds: rect, .. }
        | DisplayCommand::DrawImage {
            destination: rect, ..
        }
        | DisplayCommand::DrawImageRegion {
            destination: rect, ..
        }
        | DisplayCommand::DrawTexture {
            destination: rect, ..
        } => Some(*rect),
        DisplayCommand::StrokeEllipse { rect, stroke, .. } => {
            Some(inflate(*rect, stroke.width * 0.5))
        }
        DisplayCommand::FillCircle { center, radius, .. } => {
            let r = radius.max(0.0);
            drawen_core::Size::try_new(r * 2.0, r * 2.0)
                .ok()
                .map(|size| Rect::new(Point::new(center.x - r, center.y - r), size))
        }
        DisplayCommand::StrokeCircle {
            center,
            radius,
            stroke,
            ..
        }
        | DisplayCommand::StrokeArc {
            center,
            radius,
            stroke,
            ..
        } => {
            let r = radius.max(0.0) + stroke.width * 0.5;
            drawen_core::Size::try_new(r * 2.0, r * 2.0)
                .ok()
                .map(|size| Rect::new(Point::new(center.x - r, center.y - r), size))
        }
        DisplayCommand::DrawLine {
            from, to, stroke, ..
        } => {
            let min_x = from.x.min(to.x);
            let min_y = from.y.min(to.y);
            let max_x = from.x.max(to.x);
            let max_y = from.y.max(to.y);
            let pad = stroke.width * 0.5;
            drawen_core::Size::try_new((max_x - min_x + pad * 2.0).max(0.0), (max_y - min_y + pad * 2.0).max(0.0))
                .ok()
                .map(|size| Rect::new(Point::new(min_x - pad, min_y - pad), size))
        }
        DisplayCommand::FillPath { path, .. } | DisplayCommand::PushPathClip { path, .. } => {
            path.bounds()
        }
        DisplayCommand::StrokePath { path, stroke, .. } => {
            path.bounds().map(|bounds| inflate(bounds, stroke.width * 0.5))
        }
        #[cfg(feature = "cubex")]
        DisplayCommand::DrawScene {
            destination: rect, ..
        } => Some(*rect),
        DisplayCommand::StrokeRect { rect, width, .. }
        | DisplayCommand::StrokeRoundedRect { rect, width, .. } => {
            Some(inflate(*rect, width * 0.5))
        }
        DisplayCommand::Shadow { rect, blur, .. } => Some(inflate(*rect, *blur)),
        DisplayCommand::InsetShadow(shadow) => Some(shadow.rect),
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
        ),
    )
}

/// One backend-neutral paint operation.
/// 90°-step rotation and horizontal flip matching Wayland `wl_output_transform`.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum BufferTransform {
    /// Identity (no rotation, no flip).
    #[default]
    Normal,
    /// Rotated 90° counter-clockwise.
    Rotate90,
    /// Rotated 180°.
    Rotate180,
    /// Rotated 270° counter-clockwise (90° clockwise).
    Rotate270,
    /// Flipped horizontally around the vertical axis.
    Flipped,
    /// Flipped horizontally, then rotated 90° counter-clockwise.
    Flipped90,
    /// Flipped horizontally, then rotated 180° (vertical flip).
    Flipped180,
    /// Flipped horizontally, then rotated 270° counter-clockwise.
    Flipped270,
}

/// Per-draw options for [`DisplayCommand::DrawTexture`] (Wayland client
/// surfaces, `wp_viewporter` crops, window fade animations, output transforms).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextureDrawOptions {
    /// Optional normalized UV crop rectangle in `[0, 1] × [0, 1]` (`None` draws
    /// the full texture). Use [`Self::with_source_pixels`] for pixel coordinates.
    pub source: Option<Rect>,
    /// Per-draw opacity in `0.0..=1.0`, multiplied with the active paint
    /// opacity without allocating an offscreen layer.
    pub opacity: f32,
    /// Buffer rotation/reflection (`wl_output_transform`).
    pub transform: BufferTransform,
    /// Optional per-draw opaque override (`Some(true)` forces `alpha = 1.0`,
    /// `Some(false)` uses texture alpha, `None` inherits the registered texture
    /// descriptor).
    pub opaque: Option<bool>,
    /// Optional per-draw sampling filter override (`None` inherits the
    /// registered texture descriptor).
    pub filter: Option<ImageFilter>,
}

impl Default for TextureDrawOptions {
    fn default() -> Self {
        Self {
            source: None,
            opacity: 1.0,
            transform: BufferTransform::Normal,
            opaque: None,
            filter: None,
        }
    }
}

impl TextureDrawOptions {
    /// Sets a normalized UV crop rectangle in `[0, 1] × [0, 1]`.
    #[must_use]
    pub const fn with_source(mut self, source: Rect) -> Self {
        self.source = Some(source);
        self
    }

    /// Sets a crop rectangle given in buffer pixel coordinates against a
    /// texture of `texture_width × texture_height` pixels.
    #[must_use]
    pub fn with_source_pixels(
        mut self,
        source_pixels: Rect,
        texture_width: f32,
        texture_height: f32,
    ) -> Self {
        if texture_width > 0.0 && texture_height > 0.0 {
            let u = source_pixels.origin.x / texture_width;
            let v = source_pixels.origin.y / texture_height;
            let w = source_pixels.size.width() / texture_width;
            let h = source_pixels.size.height() / texture_height;
            self.source = Some(Rect::new(Point::new(u, v), drawen_core::Size::new(w, h)));
        }
        self
    }

    /// Sets per-draw opacity (clamped to `0.0..=1.0`).
    #[must_use]
    pub const fn with_opacity(mut self, opacity: f32) -> Self {
        self.opacity = opacity.clamp(0.0, 1.0);
        self
    }

    /// Sets the Wayland-style buffer transform (rotation / horizontal flip).
    #[must_use]
    pub const fn with_transform(mut self, transform: BufferTransform) -> Self {
        self.transform = transform;
        self
    }

    /// Overrides whether the texture is treated as opaque (`alpha = 1.0`).
    #[must_use]
    pub const fn with_opaque(mut self, opaque: bool) -> Self {
        self.opaque = Some(opaque);
        self
    }

    /// Overrides the sampling filter (`ImageFilter::Nearest` or `Linear`).
    #[must_use]
    pub const fn with_filter(mut self, filter: ImageFilter) -> Self {
        self.filter = Some(filter);
        self
    }
}

/// Parameters for a backdrop filter pass behind a rounded surface.
///
/// Combines Kawase blur, linear-light color adjustments (`saturation`,
/// `brightness`), and liquid-glass rim effects (`refraction`, `chromatic`) in
/// one self-contained [`DisplayCommand::BackdropBlur`] command.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BackdropFilter {
    /// Kawase blur radius in logical pixels (`0.0` disables blur).
    pub blur: f32,
    /// Linear-light saturation multiplier (`1.0` leaves colors unchanged,
    /// `0.0` is grayscale, `> 1.0` boosts vibrancy).
    pub saturation: f32,
    /// Linear-light brightness multiplier (`1.0` leaves colors unchanged).
    pub brightness: f32,
    /// Edge lens refraction displacement in logical pixels (`0.0` disables).
    pub refraction: f32,
    /// Edge chromatic aberration offset in logical pixels (`0.0` disables).
    pub chromatic: f32,
}

impl Default for BackdropFilter {
    fn default() -> Self {
        Self::NONE
    }
}

impl BackdropFilter {
    /// Identity filter that records no backdrop pass.
    pub const NONE: Self = Self {
        blur: 0.0,
        saturation: 1.0,
        brightness: 1.0,
        refraction: 0.0,
        chromatic: 0.0,
    };

    /// Returns whether every parameter is finite and at its identity value.
    #[must_use]
    pub fn is_identity(&self) -> bool {
        self.blur.is_finite()
            && self.saturation.is_finite()
            && self.brightness.is_finite()
            && self.refraction.is_finite()
            && self.chromatic.is_finite()
            && self.blur <= 0.0
            && (self.saturation - 1.0).abs() <= f32::EPSILON
            && (self.brightness - 1.0).abs() <= f32::EPSILON
            && self.refraction <= 0.0
            && self.chromatic <= 0.0
    }

    /// Returns whether any color-adjustment parameter differs from identity.
    #[must_use]
    pub fn has_color_filter(&self) -> bool {
        (self.saturation - 1.0).abs() > f32::EPSILON || (self.brightness - 1.0).abs() > f32::EPSILON
    }

    /// Returns this filter with `blur` set.
    #[must_use]
    pub const fn with_blur(mut self, blur: f32) -> Self {
        self.blur = blur;
        self
    }

    /// Returns this filter with `saturation` set.
    #[must_use]
    pub const fn with_saturation(mut self, saturation: f32) -> Self {
        self.saturation = saturation;
        self
    }

    /// Returns this filter with `brightness` set.
    #[must_use]
    pub const fn with_brightness(mut self, brightness: f32) -> Self {
        self.brightness = brightness;
        self
    }

    /// Returns this filter with `refraction` set.
    #[must_use]
    pub const fn with_refraction(mut self, refraction: f32) -> Self {
        self.refraction = refraction;
        self
    }

    /// Returns this filter with `chromatic` set.
    #[must_use]
    pub const fn with_chromatic(mut self, chromatic: f32) -> Self {
        self.chromatic = chromatic;
        self
    }
}

/// Geometry and appearance of an inner shadow clipped to a rounded shape.
///
/// Boxed inside [`DisplayCommand::InsetShadow`] so [`DisplayCommand`] stays
/// within a single 64-byte cache line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InsetShadow {
    /// Outer bounds of the element receiving the inner shadow.
    pub rect: Rect,
    /// Corner radii and squircle curve of the element.
    pub corners: ShapeCorners,
    /// Shadow offset inside the element in logical pixels.
    pub offset: Point,
    /// Soft falloff width in logical pixels (`0.0` draws a crisp inner rim).
    pub blur: f32,
    /// Amount the inner cutout shrinks (`> 0`) or expands (`< 0`).
    pub spread: f32,
    /// Unpremultiplied sRGBA shadow color.
    pub color: Color,
}

/// One retained paint instruction recorded into a [`DisplayList`].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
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
    /// Paints an inner shadow clipped to the rounded shape of `rect` and
    /// `corners`.
    ///
    /// Boxed to keep [`DisplayCommand`] within 64 bytes.
    InsetShadow(Box<InsetShadow>),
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
    /// Restricts all subsequent paint operations to a rounded rectangle without
    /// requiring an offscreen layer.
    PushRoundedClip {
        /// Bounds of the clip in logical pixels.
        rect: Rect,
        /// Corner radii and curve.
        corners: ShapeCorners,
    },
    /// Restricts all subsequent paint operations to an arbitrary vector path
    /// without requiring an offscreen layer.
    PushPathClip {
        /// Shared vector path geometry.
        path: Arc<Path>,
        /// Winding rule for the clip mask.
        rule: FillRule,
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
    /// Blurs the content painted so far beneath `bounds`, in place.
    ///
    /// The backend samples the current target within `bounds`, runs a Kawase
    /// blur of `radius` logical pixels over the captured pixels, and composites
    /// the result back through the rounded shape `corners` describes — a
    /// backdrop blur for scrims and floating surfaces. Commands recorded after
    /// it paint over the blurred content. Unlike a layer this is a single
    /// self-contained effect: it isolates no state and nests nothing.
    ///
    /// Because the effect samples its own target, backends expand the frame's
    /// repaint region to `bounds` (see [`DisplayList::backdrop_damage_bounds`])
    /// so every sampled pixel is fresh this frame instead of retained output
    /// from the previous one. A non-positive radius records nothing through
    /// [`PaintContext::backdrop_blur`](crate::PaintContext::backdrop_blur);
    /// backends clamp the radius and report non-finite geometry as an error.
    BackdropBlur {
        /// Bounds of the blurred region in logical pixels.
        bounds: Rect,
        /// Corner radii and curve of the clip shape; a plain radius converts
        /// into uniform circular corners.
        corners: ShapeCorners,
        /// Blur radius in logical pixels; the pass count derives from it.
        radius: f32,
        /// Edge lens refraction displacement in logical pixels (`0.0` keeps a
        /// plain Kawase blur with zero extra work).
        refraction: f32,
        /// Edge chromatic aberration offset in logical pixels (`0.0` disables
        /// R/G/B channel splitting).
        chromatic: f32,
        /// Linear-light saturation multiplier (`1.0` leaves colors unchanged).
        saturation: f32,
        /// Linear-light brightness multiplier (`1.0` leaves colors unchanged).
        brightness: f32,
    },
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
    /// Draws a sub-rectangle of a raster image with an explicit sampling filter.
    DrawImageRegion {
        /// Source pixels in 8-bit sRGBA format.
        image: Arc<RasterImage>,
        /// Optional crop rectangle in source image pixel coordinates.
        source: Option<Rect>,
        /// Destination rectangle in logical pixels.
        destination: Rect,
        /// Resampling filter mode.
        filter: ImageFilter,
    },
    /// Draws a straight line segment.
    DrawLine {
        /// Start point in logical pixels.
        from: Point,
        /// End point in logical pixels.
        to: Point,
        /// Stroke width, cap, join, and dash pattern (boxed to keep `DisplayCommand` compact).
        stroke: Box<StrokeStyle>,
        /// Unpremultiplied sRGBA color.
        color: Color,
    },
    /// Fills a vector path using `rule`.
    FillPath {
        /// Shared vector path geometry.
        path: Arc<Path>,
        /// Winding rule.
        rule: FillRule,
        /// Unpremultiplied sRGBA color.
        color: Color,
    },
    /// Strokes a vector path using `stroke`.
    StrokePath {
        /// Shared vector path geometry.
        path: Arc<Path>,
        /// Stroke width, cap, join, and dash pattern (boxed to keep `DisplayCommand` compact).
        stroke: Box<StrokeStyle>,
        /// Unpremultiplied sRGBA color.
        color: Color,
    },
    /// Fills a circle centered at `center` with `radius`.
    FillCircle {
        /// Center in logical pixels.
        center: Point,
        /// Radius in logical pixels.
        radius: f32,
        /// Unpremultiplied sRGBA color.
        color: Color,
    },
    /// Strokes a circle centered at `center` with `radius`.
    StrokeCircle {
        /// Center in logical pixels.
        center: Point,
        /// Radius in logical pixels.
        radius: f32,
        /// Stroke width, cap, join, and dash pattern (boxed to keep `DisplayCommand` compact).
        stroke: Box<StrokeStyle>,
        /// Unpremultiplied sRGBA color.
        color: Color,
    },
    /// Fills an axis-aligned ellipse inscribed in `rect`.
    FillEllipse {
        /// Bounding rectangle in logical pixels.
        rect: Rect,
        /// Unpremultiplied sRGBA color.
        color: Color,
    },
    /// Strokes an axis-aligned ellipse inscribed in `rect`.
    StrokeEllipse {
        /// Bounding rectangle in logical pixels.
        rect: Rect,
        /// Stroke width, cap, join, and dash pattern (boxed to keep `DisplayCommand` compact).
        stroke: Box<StrokeStyle>,
        /// Unpremultiplied sRGBA color.
        color: Color,
    },
    /// Strokes a circular arc centered at `center`.
    StrokeArc {
        /// Center in logical pixels.
        center: Point,
        /// Radius in logical pixels.
        radius: f32,
        /// Starting angle in radians (clockwise from +X).
        start_angle: f32,
        /// Angular sweep in radians (clockwise positive).
        sweep_angle: f32,
        /// Stroke width, cap, join, and dash pattern (boxed to keep `DisplayCommand` compact).
        stroke: Box<StrokeStyle>,
        /// Unpremultiplied sRGBA color.
        color: Color,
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
        /// Optional normalized UV crop rectangle in `[0, 1] × [0, 1]` (`None`
        /// draws the entire texture).
        source: Option<Rect>,
        /// Per-draw opacity in `0.0..=1.0`, multiplied with the active layer
        /// opacity without allocating an offscreen layer.
        opacity: f32,
        /// Buffer rotation/reflection (`wl_output_transform`).
        transform: BufferTransform,
        /// Optional per-draw opaque override (`Some(true)` forces `alpha = 1.0`).
        opaque: Option<bool>,
        /// Optional per-draw sampling filter (`Nearest` or `Linear`).
        filter: Option<ImageFilter>,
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
        /// Camera that views the scene (boxed to keep `DisplayCommand` compact).
        camera: Box<cubex::Camera>,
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
        let (bounds, margin) = self.local_bounds_and_margin()?;
        transform_bounds(inflate(bounds, margin), transform)
    }

    fn local_bounds_and_margin(&self) -> Option<(Rect, f32)> {
        let (bounds, margin) = match self {
            Self::FillRect { rect, .. }
            | Self::FillRoundedRect { rect, .. }
            | Self::FillGradient { rect, .. } => (*rect, SHAPE_CULL_MARGIN),
            Self::BackdropBlur { bounds, .. } => (*bounds, SHAPE_CULL_MARGIN),
            Self::StrokeRect { rect, width, .. } | Self::StrokeRoundedRect { rect, width, .. } => {
                (*rect, width * 0.5 + SHAPE_CULL_MARGIN)
            }
            Self::Shadow { rect, blur, .. } => (*rect, blur + SHAPE_CULL_MARGIN),
            Self::InsetShadow(shadow) => (shadow.rect, SHAPE_CULL_MARGIN),
            Self::DrawText { layout, origin } => {
                // Glyph bitmaps can overshoot the advance-based layout size
                // (negative bearings, italic overhang), so text gets a margin
                // proportional to its line height instead of a fixed slack.
                let margin = layout.size().height() * 0.5 + SHAPE_CULL_MARGIN;
                (Rect::new(*origin, layout.size()), margin)
            }
            Self::DrawImage { destination, .. }
            | Self::DrawImageRegion { destination, .. }
            | Self::DrawTexture { destination, .. } => (*destination, SHAPE_CULL_MARGIN),
            Self::FillEllipse { rect, .. } => (*rect, SHAPE_CULL_MARGIN),
            Self::StrokeEllipse { rect, stroke, .. } => {
                (*rect, stroke.width * 0.5 + SHAPE_CULL_MARGIN)
            }
            Self::FillCircle { center, radius, .. } => {
                let r = radius.max(0.0);
                let size = drawen_core::Size::try_new(r * 2.0, r * 2.0).ok()?;
                (
                    Rect::new(Point::new(center.x - r, center.y - r), size),
                    SHAPE_CULL_MARGIN,
                )
            }
            Self::StrokeCircle {
                center,
                radius,
                stroke,
                ..
            }
            | Self::StrokeArc {
                center,
                radius,
                stroke,
                ..
            } => {
                let r = radius.max(0.0);
                let size = drawen_core::Size::try_new(r * 2.0, r * 2.0).ok()?;
                (
                    Rect::new(Point::new(center.x - r, center.y - r), size),
                    stroke.width * 0.5 + SHAPE_CULL_MARGIN,
                )
            }
            Self::DrawLine {
                from, to, stroke, ..
            } => {
                let min_x = from.x.min(to.x);
                let min_y = from.y.min(to.y);
                let max_x = from.x.max(to.x);
                let max_y = from.y.max(to.y);
                let size =
                    drawen_core::Size::try_new((max_x - min_x).max(0.0), (max_y - min_y).max(0.0))
                        .ok()?;
                (
                    Rect::new(Point::new(min_x, min_y), size),
                    stroke.width * 0.5 + SHAPE_CULL_MARGIN,
                )
            }
            Self::FillPath { path, .. } => (path.bounds()?, SHAPE_CULL_MARGIN),
            Self::StrokePath { path, stroke, .. } => {
                (path.bounds()?, stroke.width * 0.5 + SHAPE_CULL_MARGIN)
            }
            #[cfg(feature = "cubex")]
            Self::DrawScene { destination, .. } => (*destination, SHAPE_CULL_MARGIN),
            Self::Save
            | Self::Restore
            | Self::Transform { .. }
            | Self::PushClip { .. }
            | Self::PushRoundedClip { .. }
            | Self::PushPathClip { .. }
            | Self::PopClip
            | Self::PushOpacity { .. }
            | Self::PopOpacity
            | Self::PushLayer { .. }
            | Self::PopLayer => return None,
        };
        Some((bounds, margin))
    }
}

fn transform_bounds(bounds: Rect, transform: Affine) -> Option<Rect> {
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
        drawen_core::Size::try_new(max_x - min_x, max_y - min_y).ok()?,
    ))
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
        Rect::new(Point::ZERO, Size::new(1.0, 1.0))
    }

    fn owned_capacity(list: &DisplayList) -> usize {
        match &list.commands {
            CommandBuffer::Owned(commands) => commands.capacity(),
            CommandBuffer::Shared(_) => panic!("expected an owned recording buffer"),
        }
    }

    fn shared_handle(list: &DisplayList) -> std::sync::Arc<Vec<DisplayCommand>> {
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
    fn display_command_fits_in_a_single_cache_line_and_freeze_clear_reuses_capacity() {
        assert!(
            std::mem::size_of::<DisplayCommand>() <= 64,
            "DisplayCommand grew to {} bytes (> 64)",
            std::mem::size_of::<DisplayCommand>()
        );

        let mut list = DisplayList::with_capacity(32);
        list.push(DisplayCommand::FillRect {
            rect: rect(),
            color: Color::BLACK,
        });
        let ptr_before = list.commands().as_ptr();
        list.freeze();
        assert_eq!(
            list.commands().as_ptr(),
            ptr_before,
            "freeze() must move the Vec into Arc without copying commands"
        );

        // Clearing a uniquely-held frozen list unwraps the Vec and retains its capacity.
        list.clear();
        assert!(list.is_empty());
        assert!(owned_capacity(&list) >= 32);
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
        let a = Rect::new(Point::ZERO, Size::new(10.0, 10.0));
        let b = Rect::new(Point::new(20.0, 5.0), Size::new(10.0, 10.0));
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
        let c = Rect::new(Point::new(-5.0, 30.0), Size::new(4.0, 4.0));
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
            rect: Rect::new(Point::new(10.0, 10.0), Size::new(20.0, 20.0)),
            width: 4.0,
            color: Color::WHITE,
        });
        assert_eq!(
            list.bounds(),
            Some(Rect::new(Point::new(8.0, 8.0), Size::new(24.0, 24.0)))
        );
    }

    #[test]
    fn conservative_bounds_apply_transform_and_margin() {
        let command = DisplayCommand::FillRect {
            rect: Rect::new(Point::ZERO, Size::new(10.0, 10.0)),
            color: Color::WHITE,
        };
        let bounds = command
            .conservative_bounds(drawen_core::Affine::translate(100.0, 50.0))
            .expect("finite geometry is bounded");
        assert_eq!(
            bounds,
            Rect::new(Point::new(98.0, 48.0), Size::new(14.0, 14.0))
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

    fn backdrop(bounds: Rect, radius: f32) -> DisplayCommand {
        DisplayCommand::BackdropBlur {
            bounds,
            corners: 0.0.into(),
            radius,
            refraction: 0.0,
            chromatic: 0.0,
            saturation: 1.0,
            brightness: 1.0,
        }
    }

    #[test]
    fn backdrop_blur_counts_and_bounds_like_a_draw() {
        let mut list = DisplayList::new();
        list.push(backdrop(rect(), 8.0));
        assert_eq!(list.stats().backdrops, 1);
        assert_eq!(list.stats().commands(), 1);
        assert_eq!(list.bounds(), Some(rect()));
        let bounds = backdrop(rect(), 8.0)
            .conservative_bounds(drawen_core::Affine::translate(10.0, 20.0))
            .expect("a backdrop has bounds");
        assert!(bounds.origin.x <= 8.0 && bounds.origin.y <= 18.0);
        assert!(bounds.right() >= 13.0 && bounds.bottom() >= 23.0);
    }

    #[test]
    fn backdrop_passes_double_with_radius_and_cap() {
        use super::{BACKDROP_MAX_PASSES, backdrop_passes};
        assert_eq!(backdrop_passes(0.0, 1.0, 64, 64), 0);
        assert_eq!(backdrop_passes(8.0, 1.0, 0, 64), 0);
        assert_eq!(backdrop_passes(1.0, 1.0, 64, 64), 1);
        assert_eq!(backdrop_passes(2.0, 1.0, 64, 64), 1);
        assert_eq!(backdrop_passes(3.0, 1.0, 64, 64), 2);
        assert_eq!(backdrop_passes(8.0, 1.0, 64, 64), 3);
        assert_eq!(backdrop_passes(8.0, 2.0, 64, 64), 4);
        assert_eq!(
            backdrop_passes(1000.0, 1.0, 4096, 4096),
            BACKDROP_MAX_PASSES
        );
        // A small buffer caps the chain before a dimension halves to zero.
        assert_eq!(backdrop_passes(64.0, 1.0, 3, 64), 2);
        assert_eq!(backdrop_passes(64.0, 1.0, 1, 64), 1);
    }

    #[test]
    fn backdrop_damage_bounds_unions_transformed_blurs() {
        let area = Rect::new(Point::ZERO, Size::new(10.0, 10.0));
        let mut list = DisplayList::new();
        list.push(backdrop(area, 8.0));
        list.push(DisplayCommand::Save);
        list.push(DisplayCommand::Transform {
            transform: drawen_core::Affine::translate(50.0, 0.0),
        });
        list.push(backdrop(area, 8.0));
        list.push(DisplayCommand::Restore);
        let union = list.backdrop_damage_bounds().expect("two frame backdrops");
        assert!(union.origin.x <= 0.0);
        assert!(union.right() >= 60.0, "the translated blur joins the union");
        // Without backdrops the scan is free.
        assert!(DisplayList::new().backdrop_damage_bounds().is_none());
    }

    #[test]
    fn backdrop_damage_bounds_applies_nested_transforms_inner_before_outer() {
        let area = Rect::new(Point::ZERO, Size::new(10.0, 4.0));
        let mut list = DisplayList::new();
        list.push(DisplayCommand::Save);
        list.push(DisplayCommand::Transform {
            transform: drawen_core::Affine::translate(100.0, 100.0),
        });
        list.push(DisplayCommand::Save);
        list.push(DisplayCommand::Transform {
            transform: drawen_core::Affine::rotate(std::f32::consts::FRAC_PI_2),
        });
        list.push(backdrop(area, 4.0));
        list.push(DisplayCommand::Restore);
        list.push(DisplayCommand::Restore);
        let bounds = list
            .backdrop_damage_bounds()
            .expect("nested transformed backdrop");
        assert!(
            bounds.origin.x > 80.0 && bounds.right() < 120.0,
            "backdrop bounds should stay near x=100, got {bounds:?}"
        );
        assert!(
            bounds.origin.y > 80.0 && bounds.bottom() < 125.0,
            "backdrop bounds should stay near y=100, got {bounds:?}"
        );
    }

    #[test]
    fn backdrop_damage_bounds_skips_offscreen_layers() {
        let area = Rect::new(Point::ZERO, Size::new(10.0, 10.0));
        let mut isolated = DisplayList::new();
        isolated.push(DisplayCommand::PushLayer {
            bounds: area,
            corners: 0.0.into(),
            opacity: 0.5,
        });
        isolated.push(backdrop(area, 8.0));
        isolated.push(DisplayCommand::PopLayer);
        assert!(
            isolated.backdrop_damage_bounds().is_none(),
            "a layer backdrop samples the layer buffer, repainted in full"
        );

        let mut clipped = DisplayList::new();
        clipped.push(DisplayCommand::PushLayer {
            bounds: area,
            corners: 0.0.into(),
            opacity: 1.0,
        });
        clipped.push(backdrop(area, 8.0));
        clipped.push(DisplayCommand::PopLayer);
        assert!(
            clipped.backdrop_damage_bounds().is_some(),
            "a square opaque layer is a plain clip over the frame target"
        );
    }

    #[test]
    fn expand_damage_only_absorbs_intersecting_backdrops_transitively() {
        let top_bar = Rect::new(Point::ZERO, Size::new(1280.0, 48.0));
        let sidebar = Rect::new(Point::new(0.0, 48.0), Size::new(240.0, 600.0));
        let card_a = Rect::new(Point::new(400.0, 200.0), Size::new(200.0, 100.0));
        // Overlaps card_a so transitive expansion must absorb it when card_a is hit.
        let card_b = Rect::new(Point::new(550.0, 250.0), Size::new(150.0, 100.0));
        let far_card = Rect::new(Point::new(900.0, 500.0), Size::new(200.0, 100.0));

        let mut list = DisplayList::new();
        for rect in [top_bar, sidebar, card_a, card_b, far_card] {
            list.push(backdrop(rect, 12.0));
        }

        // A blinking caret away from all glass surfaces leaves damage untouched.
        let caret = Rect::new(Point::new(300.0, 500.0), Size::new(2.0, 18.0));
        assert_eq!(list.expand_damage_rect_for_backdrops(caret), caret);

        // A small hover inside card_a expands to card_a + overlapping card_b,
        // without touching top_bar, sidebar, or far_card.
        let hover = Rect::new(Point::new(420.0, 220.0), Size::new(40.0, 24.0));
        let expanded = list.expand_damage_rect_for_backdrops(hover);
        let expected = card_a.union(card_b);
        assert!(expanded.origin.x <= expected.origin.x);
        assert!(expanded.origin.y <= expected.origin.y);
        assert!(expanded.right() >= expected.right());
        assert!(expanded.bottom() >= expected.bottom());
        assert!(expanded.intersection(top_bar).is_empty());
        assert!(expanded.intersection(sidebar).is_empty());
        assert!(expanded.intersection(far_card).is_empty());

        // Multi-rect DamageRegion keeps disjoint areas separate and only
        // expands the rect that intersects a backdrop.
        let mut regions = super::DamageRegion::from_rect(caret);
        regions.add(hover);
        list.expand_damage_for_backdrops(&mut regions);
        assert_eq!(regions.len(), 2);
        assert!(regions.intersects_rect(caret));
        assert!(regions.intersects_rect(card_a));
        assert!(regions.intersects_rect(card_b));
        assert!(!regions.intersects_rect(top_bar));
        assert!(!regions.intersects_rect(sidebar));
        assert!(!regions.intersects_rect(far_card));
    }

    #[test]
    fn extend_from_slice_appends_commands_with_stats_and_bounds() {
        let mut source = DisplayList::new();
        source.push(DisplayCommand::FillRect {
            rect: rect(),
            color: Color::WHITE,
        });
        source.push(DisplayCommand::StrokeRect {
            rect: rect(),
            width: 2.0,
            color: Color::BLACK,
        });

        let mut target = DisplayList::new();
        target.extend_from_slice(&source.commands()[1..2]);
        assert_eq!(target.len(), 1);
        assert_eq!(target.stats().strokes, 1);
        assert_eq!(target.stats().fills, 0);
        assert!(target.bounds().is_some());
    }

    #[test]
    fn patch_range_updates_unique_frozen_lists_in_place_and_refuses_shared_ones() {
        let mut list = DisplayList::new();
        list.push(DisplayCommand::FillRect {
            rect: rect(),
            color: Color::WHITE,
        });
        list.push(DisplayCommand::FillRect {
            rect: rect(),
            color: Color::BLACK,
        });
        list.freeze();
        assert!(list.is_unique());

        let mut replacement = DisplayList::new();
        replacement.push(DisplayCommand::StrokeRect {
            rect: rect(),
            width: 1.0,
            color: Color::rgba8(220, 40, 40, 255),
        });

        assert!(list.patch_range(1..2, &replacement));
        assert_eq!(list.stats().fills, 1);
        assert_eq!(list.stats().strokes, 1);
        assert_eq!(list.commands()[1], replacement.commands()[0]);

        // Sharing the frozen buffer prevents in-place mutation.
        let shared = list.clone();
        assert!(!list.is_unique());
        assert!(!list.patch_range(0..1, &replacement));
        assert_eq!(shared.commands()[0], list.commands()[0]);
    }

    #[test]
    fn damage_region_keeps_disjoint_rects_coalesces_overlaps_and_caps_at_limit() {
        use super::{DamageRegion, FrameDamage, MAX_DAMAGE_RECTS};

        let mut region = DamageRegion::EMPTY;
        assert!(region.is_empty());
        assert_eq!(FrameDamage::from(region), FrameDamage::Unchanged);

        let a = Rect::new(Point::new(0.0, 0.0), Size::new(20.0, 20.0));
        let b = Rect::new(Point::new(1000.0, 800.0), Size::new(20.0, 20.0));
        region.add(a);
        assert_eq!(FrameDamage::from(region), FrameDamage::Region(a));
        region.add(b);
        assert_eq!(region.len(), 2);
        assert!(matches!(FrameDamage::from(region), FrameDamage::Regions(_)));

        // Adding a rect overlapping `a` coalesces with `a` without touching `b`.
        let a_ext = Rect::new(Point::new(15.0, 0.0), Size::new(20.0, 20.0));
        region.add(a_ext);
        assert_eq!(region.len(), 2);
        assert!(region.rects().contains(&a.union(a_ext)));
        assert!(region.rects().contains(&b));

        // Exceeding `MAX_DAMAGE_RECTS` merges the least-wasteful pair and keeps
        // the set bounded and strictly disjoint.
        let mut many = DamageRegion::EMPTY;
        for i in 0..=(MAX_DAMAGE_RECTS + 2) {
            #[allow(clippy::cast_precision_loss)]
            let x = (i as f32) * 50.0;
            many.add(Rect::new(Point::new(x, 0.0), Size::new(10.0, 10.0)));
        }
        assert!(many.len() <= MAX_DAMAGE_RECTS);
        for i in 0..many.len() {
            for j in (i + 1)..many.len() {
                assert!(many.rects()[i].intersection(many.rects()[j]).is_empty());
            }
        }
    }
}
