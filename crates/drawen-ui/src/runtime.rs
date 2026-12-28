use std::{
    any::Any,
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    fmt,
    marker::PhantomData,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use drawen_core::{
    Affine, Clipboard, Color, Constraints, CornerRadii, Diagnostic, DiagnosticReporter,
    FocusChanged, InputEvent, Insets, Key, Modifiers, NamedKey, Point, PointerButton, PointerId,
    Rect, Size, WidgetId,
};
use drawen_render::{
    DamageRegion, DisplayCommand, DisplayList, DisplayListStats, Easing, FrameDamage, PaintContext,
    PaintTransition, TextLayoutCacheStats,
};
use drawen_signals::{Binding, Property, PropertyDamage, Signal, Subscription, SubscriptionGroup};

use crate::{
    AccessibilityAction, AccessibilityActions, AccessibilityRole, AccessibilityState,
    DismissPolicy, DragEnd, DragEvent, DragSnapshot, DropEffect, DssStyle, EventContext,
    EventPhase, EventStatus, FocusStyle, Gem, KeyboardCommand, LayoutResult, OverlayOptions,
    OverlaySide, PlacedGem, PropertyRegistration, PseudoClass, SemanticTree, SemanticsBuilder,
    StratagemError, StyleTarget, Theme, UiEnvironment, Widget, WindowCommand,
    drag::{DragRequest, DragSession},
    event, overlay,
    stratagem::MAX_EXPANSION_DEPTH,
    widget::target_to_widget_id,
};
use event::{EventEffects, FocusRequest};

const MAX_RETAINED_DIAGNOSTICS: usize = 256;
const FOCUS_RING_WIDTH: f32 = 2.0;
const FOCUS_RING_GAP: f32 = 2.0;
/// Conservative margin added to local damage regions.
///
/// Covers the standard effect overhang: soft shadows (blur plus the downward
/// offset, up to ~22 logical pixels for the largest built-in elevation), the
/// animated focus ring, and stroke widths. Widgets whose effects exceed this
/// margin must keep full-frame damage instead of opting into local damage.
const EFFECT_DAMAGE_MARGIN: f32 = 24.0;
const ANIMATION_FRAME_INTERVAL: Duration = Duration::from_millis(16);
const BACKGROUND_FRAME_INTERVAL: Duration = Duration::from_millis(100);
const TRANSITION_EPSILON: f32 = 0.000_1;

/// Paint damage accumulated by one animation pass.
///
/// `full` wins over `region`: once any change cannot be localized, the whole
/// frame must be repainted to stay correct.
#[derive(Default)]
struct AnimationDamage {
    changed: bool,
    full: bool,
    region: DamageRegion,
    /// Nodes whose subtrees produced local damage and can be patched
    /// incrementally without rebuilding the whole display list.
    nodes: Vec<WidgetId>,
}

impl AnimationDamage {
    fn add_node(&mut self, id: WidgetId, rect: Rect) {
        self.changed = true;
        self.region.add(rect);
        if !self.full {
            self.nodes.push(id);
        }
    }

    fn add_full(&mut self) {
        self.changed = true;
        self.full = true;
        self.nodes.clear();
    }
}

/// Timings, damage, and output counters collected by [`UiRuntime`].
///
/// Durations describe the most recently completed layout or paint pass. The
/// counters are lifetime totals for this runtime, while the command counters
/// describe the most recent paint pass only. Backend execution time is
/// intentionally excluded because presentation may be asynchronous.
///
/// A frame that reuses retained output reports `last_layout_reused` or
/// `last_paint_reused`, which distinguishes cache hits from newly generated
/// work when profiling interactive scenes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameDiagnostics {
    layout_passes: u64,
    paint_passes: u64,
    last_layout_time: Duration,
    last_paint_time: Duration,
    last_paint_command_count: usize,
    last_layout_reused: bool,
    last_paint_reused: bool,
    last_paint_patched: bool,
    last_display_stats: DisplayListStats,
    last_damage: DamageRegion,
    last_text_cache: TextLayoutCacheStats,
}

/// Backwards-compatible name for [`FrameDiagnostics`].
pub type RuntimeStats = FrameDiagnostics;

impl FrameDiagnostics {
    /// Returns the number of completed layout passes.
    #[must_use]
    pub const fn layout_passes(self) -> u64 {
        self.layout_passes
    }

    /// Returns the number of completed paint passes.
    #[must_use]
    pub const fn paint_passes(self) -> u64 {
        self.paint_passes
    }

    /// Returns the duration of the most recent layout pass.
    #[must_use]
    pub const fn last_layout_time(self) -> Duration {
        self.last_layout_time
    }

    /// Returns the duration of the most recent paint pass.
    #[must_use]
    pub const fn last_paint_time(self) -> Duration {
        self.last_paint_time
    }

    /// Returns the display commands emitted by the most recent paint pass.
    #[must_use]
    pub const fn last_paint_command_count(self) -> usize {
        self.last_paint_command_count
    }

    /// Returns whether the most recent layout request reused cached geometry.
    #[must_use]
    pub const fn last_layout_reused(self) -> bool {
        self.last_layout_reused
    }

    /// Returns whether the most recent paint request reused a cached display list.
    #[must_use]
    pub const fn last_paint_reused(self) -> bool {
        self.last_paint_reused
    }

    /// Returns whether the most recent paint pass patched the retained display
    /// list incrementally instead of rebuilding the whole tree.
    #[must_use]
    pub const fn last_paint_patched(self) -> bool {
        self.last_paint_patched
    }

    /// Returns per-command counters for the most recent painted display list.
    #[must_use]
    pub const fn last_display_stats(self) -> DisplayListStats {
        self.last_display_stats
    }

    /// Returns the conservative bounding box requiring repaint in the most
    /// recent frame.
    ///
    /// `None` means the frame reused retained output and needed no new damage.
    /// For the individual disjoint damaged rectangles, see
    /// [`Self::last_damage_region`].
    #[must_use]
    pub fn last_damage(self) -> Option<Rect> {
        self.last_damage.bounds()
    }

    /// Returns the disjoint logical-pixel rectangles damaged in the most recent
    /// frame, or [`DamageRegion::EMPTY`] when the frame reused retained output.
    #[must_use]
    pub const fn last_damage_region(self) -> DamageRegion {
        self.last_damage
    }

    /// Returns text-layout cache counters sampled during the most recent paint.
    #[must_use]
    pub const fn last_text_cache(self) -> TextLayoutCacheStats {
        self.last_text_cache
    }

    fn record_layout(&mut self, elapsed: Duration, reused: bool) {
        if !reused {
            self.layout_passes = self.layout_passes.saturating_add(1);
            self.last_layout_time = elapsed;
        }
        self.last_layout_reused = reused;
    }

    #[allow(clippy::too_many_arguments)]
    fn record_paint(
        &mut self,
        elapsed: Duration,
        command_count: usize,
        reused: bool,
        patched: bool,
        display: DisplayListStats,
        damage: DamageRegion,
        text_cache: TextLayoutCacheStats,
    ) {
        if !reused {
            self.paint_passes = self.paint_passes.saturating_add(1);
            self.last_paint_time = elapsed;
        }
        self.last_paint_reused = reused;
        self.last_paint_patched = patched;
        self.last_paint_command_count = command_count;
        self.last_display_stats = display;
        self.last_damage = damage;
        self.last_text_cache = text_cache;
    }
}

/// Context through which a widget measures its direct runtime-owned children.
pub struct LayoutContext<'a> {
    runtime: &'a mut UiRuntime,
    parent: WidgetId,
    parent_origin: Point,
}

impl LayoutContext<'_> {
    /// Returns the handle of the node currently being laid out.
    ///
    /// Shared-state controls use it to register themselves with a group handle
    /// (for example a radio button with its [`crate::UiRuntime`]-independent
    /// group) so later events can address sibling members.
    #[must_use]
    pub const fn widget_id(&self) -> WidgetId {
        self.parent
    }

    /// Returns the current layout pass number.
    ///
    /// The counter advances once per full layout pass and stays stable while
    /// the pass runs, so every widget laid out in the same pass observes the
    /// same value. Group registries use it to tell members that were laid out
    /// recently from members that were removed or skipped by their container.
    #[must_use]
    pub const fn layout_pass(&self) -> u64 {
        self.runtime.layout_pass
    }

    /// Returns the runtime-wide environment for the current layout pass.
    #[must_use]
    pub fn environment(&self) -> &UiEnvironment {
        &self.runtime.environment
    }

    /// Returns the style resolved for the node currently being laid out.
    ///
    /// The value includes inherited `color`, `font-size`, and `accent-color`.
    /// It is sparse; widgets should use their semantic theme for missing
    /// values. The style is shared behind [`Arc`], so asking for it on every
    /// layout pass does not copy the resolved values.
    #[must_use]
    pub fn style(&self) -> Arc<DssStyle> {
        self.runtime
            .node(self.parent)
            .map_or_else(Arc::default, |node| Arc::clone(&node.style))
    }

    /// Returns the number of direct children owned by the runtime.
    #[must_use]
    pub fn child_count(&self) -> usize {
        self.runtime
            .node(self.parent)
            .map_or(0, |node| node.children.len())
    }

    /// Returns the flex parameters declared by the child at `index`.
    ///
    /// A flex container ([`crate::Row`], [`crate::Column`]) reads this before
    /// measuring to resolve grow/shrink/basis. An out-of-range index or a child
    /// that declares nothing yields [`crate::FlexParams::NONE`], keeping the
    /// natural layout.
    #[must_use]
    pub fn child_flex(&self, index: usize) -> crate::FlexParams {
        self.runtime
            .node(self.parent)
            .and_then(|node| node.children.get(index))
            .and_then(|id| self.runtime.node(*id))
            .and_then(|node| node.widget.as_ref())
            .map_or(crate::FlexParams::NONE, crate::Widget::flex_params)
    }

    /// Measures the child at `index` and returns its stable handle and result.
    ///
    /// The widget must include each direct child once in its [`LayoutResult`].
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::InvalidWidgetId`] when `index` does not name a
    /// direct child, or when a child handle became invalid during layout.
    pub fn layout_child(
        &mut self,
        index: usize,
        constraints: Constraints,
    ) -> Result<(WidgetId, LayoutResult), UiRuntimeError> {
        let id = *self
            .runtime
            .node(self.parent)
            .and_then(|node| node.children.get(index))
            .ok_or(UiRuntimeError::InvalidWidgetId)?;
        let result = self
            .runtime
            .layout_node(id, constraints, self.parent_origin)?;
        Ok((id, result))
    }

    /// Returns the absolute origin assigned to the node currently being laid out.
    ///
    /// This is the origin the parent requested, before the node's final size is
    /// known. Floating widgets use it to translate local anchor rectangles into
    /// viewport coordinates during measurement.
    #[must_use]
    pub const fn origin(&self) -> Point {
        self.parent_origin
    }

    /// Returns the window rectangle used for overlay collision detection.
    ///
    /// The value is `None` while the runtime is laid out with unbounded
    /// constraints, which lets headless tests place floating content without a
    /// window.
    #[must_use]
    pub const fn viewport(&self) -> Option<Rect> {
        self.runtime.viewport
    }

    /// Measures the child at `index` and lays it out as a floating overlay.
    ///
    /// `anchor` is expressed in the parent's local coordinates. The child is
    /// measured with `constraints`, placed against the anchor using
    /// `options.placement`, flipped or clamped so it stays inside the runtime
    /// viewport, and marked for painting above the normal tree. When the
    /// measured content is larger than the space available on the resolved
    /// side, the child is re-measured with constraints capped to that space so
    /// scrollable content (such as a long [`crate::Menu`]-style list) shrinks
    /// instead of covering the anchor.
    ///
    /// Returns the child handle, its layout, the origin relative to the parent
    /// (pass it to [`crate::ChildLayout::new`] exactly like
    /// [`Self::layout_child`]), and the resolved [`OverlaySide`] after
    /// flipping, for anchor-facing decorations such as tooltip nibs.
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::InvalidWidgetId`] when `index` does not name a
    /// direct child, or when a child handle became invalid during layout.
    pub fn layout_child_overlay(
        &mut self,
        index: usize,
        constraints: Constraints,
        anchor: Rect,
        options: OverlayOptions,
    ) -> Result<(WidgetId, LayoutResult, Point, OverlaySide), UiRuntimeError> {
        let id = *self
            .runtime
            .node(self.parent)
            .and_then(|node| node.children.get(index))
            .ok_or(UiRuntimeError::InvalidWidgetId)?;
        let absolute_anchor = Rect::new(
            Point::new(
                self.parent_origin.x + anchor.origin.x,
                self.parent_origin.y + anchor.origin.y,
            ),
            anchor.size,
        );
        let constraints = self
            .runtime
            .overlay_constraints(constraints, options.margin);
        // Register the root before measuring so nested overlays created by the
        // content are painted after it.
        self.runtime.remember_overlay_focus(id);
        self.runtime.overlay_roots.push(id);
        self.runtime.remember_overlay_owner(id, self.parent);
        let mut result = self.runtime.layout_node(id, constraints, Point::ZERO)?;
        let mut resolved = overlay::place_overlay(
            absolute_anchor,
            result.size(),
            self.runtime.viewport,
            options,
        );
        if result.size().width() > resolved.available.width()
            || result.size().height() > resolved.available.height()
        {
            let max = Size::new(
                constraints
                    .max()
                    .width()
                    .min(resolved.available.width())
                    .max(0.0),
                constraints
                    .max()
                    .height()
                    .min(resolved.available.height())
                    .max(0.0),
            )
            .unwrap_or(Size::ZERO);
            let min = constraints.min();
            let min = Size::new(min.width().min(max.width()), min.height().min(max.height()))
                .unwrap_or(Size::ZERO);
            if let Ok(capped) = Constraints::new(min, max) {
                result = self.runtime.layout_node(id, capped, Point::ZERO)?;
                resolved = overlay::place_overlay(
                    absolute_anchor,
                    result.size(),
                    self.runtime.viewport,
                    options,
                );
            }
        }
        let origin = resolved.origin;
        self.runtime.translate_subtree(id, origin);
        if let Some(node) = self.runtime.node_mut(id) {
            node.overlay = Some(OverlayRecord {
                // Kept in parent-local coordinates so ancestor translation
                // cannot stale the rectangle used for outside-click tests.
                anchor: Some(anchor),
                dismiss: options.dismiss,
                modal: false,
                modal_origin: None,
                options,
            });
        }
        let relative = Point::new(
            origin.x - self.parent_origin.x,
            origin.y - self.parent_origin.y,
        );
        Ok((id, result, relative, resolved.side))
    }

    /// Measures the child at `index` and lays it out as a modal overlay.
    ///
    /// The child is centered in the runtime viewport, registered as a modal
    /// overlay root, and painted above the normal tree over a themed scrim.
    /// While a modal is visible it blocks pointer input to everything behind it
    /// and confines sequential focus traversal to its subtree. When the modal
    /// closes, focus returns to the widget that held it when the modal opened.
    ///
    /// Pass loose constraints bounded by the viewport so the child can choose
    /// its own size. The returned origin is relative to the parent and should
    /// be passed to [`crate::ChildLayout::new`] exactly like
    /// [`Self::layout_child`].
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::InvalidWidgetId`] when `index` does not name a
    /// direct child, or when a child handle became invalid during layout.
    pub fn layout_child_modal(
        &mut self,
        index: usize,
        constraints: Constraints,
        dismiss: DismissPolicy,
    ) -> Result<(WidgetId, LayoutResult, Point), UiRuntimeError> {
        self.layout_modal_child(
            index,
            constraints,
            dismiss,
            |size, viewport| {
                viewport.map_or(Point::ZERO, |viewport| {
                    Point::new(
                        viewport.origin.x + (viewport.size.width() - size.width()) / 2.0,
                        viewport.origin.y + (viewport.size.height() - size.height()) / 2.0,
                    )
                })
            },
            false,
        )
    }

    /// Measures the child at `index` and lays it out as a modal overlay pinned
    /// to an absolute window origin.
    ///
    /// Identical to [`Self::layout_child_modal`] — themed scrim, input blocking,
    /// focus trap, and focus restore — except the panel is placed by `place`
    /// instead of centered. `place` receives the measured panel size and the
    /// runtime viewport (`None` when the root constraints are unbounded) and
    /// returns the panel's absolute top-left origin. Edge-anchored surfaces
    /// such as drawers and bottom sheets use this to hug a window edge.
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::InvalidWidgetId`] when `index` does not name a
    /// direct child, or when a child handle became invalid during layout.
    pub fn layout_child_modal_at(
        &mut self,
        index: usize,
        constraints: Constraints,
        dismiss: DismissPolicy,
        place: impl FnOnce(Size, Option<Rect>) -> Point,
    ) -> Result<(WidgetId, LayoutResult, Point), UiRuntimeError> {
        self.layout_modal_child(index, constraints, dismiss, place, true)
    }

    fn layout_modal_child(
        &mut self,
        index: usize,
        constraints: Constraints,
        dismiss: DismissPolicy,
        place: impl FnOnce(Size, Option<Rect>) -> Point,
        pinned: bool,
    ) -> Result<(WidgetId, LayoutResult, Point), UiRuntimeError> {
        let id = *self
            .runtime
            .node(self.parent)
            .and_then(|node| node.children.get(index))
            .ok_or(UiRuntimeError::InvalidWidgetId)?;
        // Register the root before measuring so nested overlays created by the
        // content are painted after it.
        self.runtime.remember_overlay_focus(id);
        self.runtime.overlay_roots.push(id);
        self.runtime.remember_overlay_owner(id, self.parent);
        let result = self.runtime.layout_node(id, constraints, Point::ZERO)?;
        let origin = place(result.size(), self.runtime.viewport);
        self.runtime.translate_subtree(id, origin);
        if let Some(node) = self.runtime.node_mut(id) {
            node.overlay = Some(OverlayRecord {
                anchor: None,
                dismiss,
                modal: true,
                modal_origin: pinned.then_some(origin),
                options: OverlayOptions {
                    dismiss,
                    ..OverlayOptions::default()
                },
            });
        }
        let relative = Point::new(
            origin.x - self.parent_origin.x,
            origin.y - self.parent_origin.y,
        );
        Ok((id, result, relative))
    }
}

/// Retained display-list freshness state.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum PaintInvalidation {
    /// Retained display list is valid and can be reused untouched.
    Clean,
    /// Only subtrees marked dirty on `Node::paint_dirty` need re-styling and
    /// re-painting; clean subtrees reuse their retained command slices.
    Partial,
    /// Retained display list must be rebuilt from scratch.
    #[default]
    Full,
}

impl PaintInvalidation {
    const fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::Full, _) | (_, Self::Full) => Self::Full,
            (Self::Partial, _) | (_, Self::Partial) => Self::Partial,
            (Self::Clean, Self::Clean) => Self::Clean,
        }
    }
}

/// Per-node retained paint invalidation flags.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct PaintDirty {
    /// This node's own paint must be re-recorded, while clean children can
    /// still reuse their retained command slices (set by `invalidate_rect`).
    self_dirty: bool,
    /// This node and its entire subtree must be re-styled and re-painted
    /// (set by `invalidate_paint_for`, transitions, and local animations).
    subtree_full: bool,
    /// At least one descendant has `self_dirty` or `subtree_full`.
    has_dirty_descendant: bool,
}

impl PaintDirty {
    const fn any(self) -> bool {
        self.self_dirty || self.subtree_full || self.has_dirty_descendant
    }
}

/// Cached semantic snapshot plus its AccessKit conversion. Both are rebuilt
/// together only after a paint, layout, or focus change invalidates them.
struct SemanticCache {
    tree: SemanticTree,
    accesskit: accesskit::TreeUpdate,
}

/// Retained UI runtime responsible for tree ownership, layout, painting, input routing, and focus.
///
/// Every widget occupies a generational arena slot. Nodes own their parent and
/// child relationships, absolute layout bounds, invalidation state, and routing
/// metadata; widgets themselves only implement behavior.
// The runtime flags are independent invalidation and presentation states, not
// one state machine; each is written by exactly one mechanism.
#[allow(clippy::struct_excessive_bools)]
pub struct UiRuntime {
    nodes: Vec<ArenaSlot>,
    free_slots: Vec<u32>,
    root: WidgetId,
    layout: Option<LayoutResult>,
    last_constraints: Option<Constraints>,
    /// Monotonic layout pass counter, advanced once per full pass so group
    /// registries can detect members that stopped being laid out.
    layout_pass: u64,
    /// Set when a global layout invalidation (`invalidate_layout`) requires
    /// every node to bypass its per-node `LayoutResult` cache.
    all_layouts_dirty: bool,
    /// Relayout boundaries queued for localized relayout without discarding
    /// `self.layout` for the whole window.
    dirty_relayout_boundaries: Vec<WidgetId>,
    cached_display_list: Option<DisplayList>,
    /// Command index in `cached_display_list` where the main tree ends and
    /// the tail (overlays, floating painters, focus ring, drag preview) begins.
    cached_tree_command_end: usize,
    /// Freshness of `cached_display_list`.
    paint_invalidation: PaintInvalidation,
    /// Whether an environment-wide change requires every node to recompute its
    /// resolved DSS style on the next style pass.
    all_styles_dirty: bool,
    /// Whether any node currently has `PaintDirty::self_dirty` (from
    /// `invalidate_rect`), which disables the whole-subtree in-place fast path.
    has_self_dirty_nodes: bool,
    diagnostics: Vec<Diagnostic>,
    reporter: Option<Box<dyn DiagnosticReporter>>,
    pointer_capture: HashMap<PointerId, WidgetId>,
    hovered: HashMap<PointerId, WidgetId>,
    /// Reverse index of hovered nodes, refreshed whenever `hovered` changes so
    /// hover membership is O(1) per node instead of scanning every pointer.
    /// Rebuilt from the tiny pointer map on change, never per frame.
    hovered_nodes: HashSet<WidgetId>,
    focused: Option<WidgetId>,
    pressed: Option<WidgetId>,
    /// Reusable ancestor-route buffer for event dispatch, taken during a
    /// dispatch and returned afterwards so routing never allocates per event.
    route_buffer: Vec<WidgetId>,
    /// Cached sequential focus order; `None` marks it stale. Tree, layout,
    /// and overlay changes invalidate it, so repeated tab-order queries reuse
    /// one walk instead of rescanning and resorting the arena every time.
    focus_order: RefCell<Option<Vec<WidgetId>>>,
    /// Cached semantic snapshot and its AccessKit conversion; `None` marks
    /// them stale. Paint, layout, and focus changes invalidate them, so
    /// accessibility refreshes between changes reuse one build.
    semantics: RefCell<Option<SemanticCache>>,
    commands: Vec<KeyboardCommand>,
    window_commands: Vec<WindowCommand>,
    redraw_requested: bool,
    property_damage: Rc<PropertyDamage>,
    environment: UiEnvironment,
    overlay_roots: Vec<WidgetId>,
    /// Widgets that record floating paint, kept in arena-index order so the
    /// floating pass visits only them instead of every node each frame.
    floating_painters: Vec<WidgetId>,
    /// Nodes whose hover/press/focus transition has not reached its target.
    /// A node is added when an interaction changes its target (the old and new
    /// hover/press/focus owners) and pruned once it settles, so the transition
    /// pass visits O(active) nodes instead of the whole arena. Hidden nodes stay
    /// in the set, frozen, until they are revealed and can finish.
    transition_active: Vec<WidgetId>,
    /// Nodes with an in-flight DSS property transition (`opacity`, `elevation`,
    /// `backdrop-blur`, `transform`) or `@keyframes` animation.
    style_motion_active: Vec<WidgetId>,
    /// Focus target to restore when each open overlay root closes, captured
    /// when the root first registers. Keys are overlay roots, not owners.
    overlay_restore_focus: HashMap<WidgetId, WidgetId>,
    /// Nearest ancestor overlay root for each open overlay root. Closing an
    /// overlay cascades to the overlays opened from inside its subtree.
    overlay_owner: HashMap<WidgetId, WidgetId>,
    viewport: Option<Rect>,
    clipboard: Rc<RefCell<Box<dyn Clipboard>>>,
    stats: FrameDiagnostics,
    pending_damage: DamageRegion,
    last_animation_tick: Instant,
    animating: bool,
    presented: bool,
    /// Widgets known to report live animation, maintained by the advance pass
    /// so frame scheduling and ticking skip the arena-wide scan on steady
    /// frames. `animation_discovery_pending` marks it stale after external
    /// activity (input, invalidation, tree edits) that can start an animation
    /// through a shared handle without going through the advance pass.
    animating_widgets: Vec<WidgetId>,
    animation_discovery_pending: Cell<bool>,
    /// Current gem expansion nesting, incremented around each stratagem
    /// recipe so a recipe cycle fails instead of recursing forever.
    gem_expansion_depth: u32,
    /// When true, frames that re-record paint over a retained layout verify
    /// the paint-only contract by re-laying out and comparing the output.
    layout_audit: bool,
    /// Set when retained paint is discarded without discarding layout, and
    /// cleared by every real layout pass. Gates the layout audit so it checks
    /// exactly the frames whose freshness rests on a paint-only declaration.
    paint_only_damage: bool,
    /// Active internal widget-to-widget drag-and-drop session, if any.
    drag: Option<DragSession>,
    /// Subscriptions and bindings kept alive for the lifetime of this runtime.
    retained: SubscriptionGroup,
    /// Keyed child maps maintained by [`Self::sync_children`], indexed by
    /// parent [`WidgetId`]. Allocated lazily and cleaned up on subtree removal.
    sync_keys: HashMap<WidgetId, Box<dyn Any>>,
}

struct ArenaSlot {
    generation: u32,
    node: Option<Node>,
}

/// Private trait stored behind `Box<dyn StoredWidget>` in each arena [`Node`]
/// so the runtime can downcast to *both* the concrete mounted type (e.g.
/// `Styled<Button>`, `Box<Button>`) and the inner type forwarded by
/// [`Widget::as_any`] (e.g. `Button`).
trait StoredWidget: Widget + Any {
    fn as_widget_mut(&mut self) -> &mut (dyn Widget + 'static);
    fn as_concrete_any(&self) -> &dyn Any;
    fn as_concrete_any_mut(&mut self) -> &mut dyn Any;
}

impl<W: Widget + 'static> StoredWidget for W {
    fn as_widget_mut(&mut self) -> &mut (dyn Widget + 'static) {
        self
    }

    fn as_concrete_any(&self) -> &dyn Any {
        self
    }

    fn as_concrete_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[allow(clippy::struct_excessive_bools)]
struct Node {
    widget: Option<Box<dyn StoredWidget>>,
    parent: Option<WidgetId>,
    children: Vec<WidgetId>,
    /// Position among the parent's children, maintained on append and removal
    /// so style resolution reads it in O(1) instead of searching the siblings.
    child_index: usize,
    bounds: Rect,
    /// Parent-offered constraints from the most recent layout of this node
    /// (before applying this node's own DSS size constraints).
    last_offered_constraints: Option<Constraints>,
    /// Effective constraints (`style_constraints(last_offered_constraints)`)
    /// paired with `last_layout_result` for per-node layout caching.
    last_layout_constraints: Option<Constraints>,
    last_layout_result: Option<LayoutResult>,
    /// This node must re-run `Widget::layout` on the next layout pass.
    layout_dirty: bool,
    /// At least one descendant has `layout_dirty == true`.
    subtree_layout_dirty: bool,
    /// True when parent-offered constraints were tight and finite (or this is
    /// the root), so layout changes inside this subtree cannot affect outside
    /// geometry.
    is_relayout_boundary: bool,
    /// Union of this node's bounds and its visible descendants' bounds,
    /// refreshed at the end of every layout pass for O(1) damage lookup and
    /// O(log N) rect-damage pruning.
    subtree_bounds: Rect,
    /// Largest DSS `elevation` in this node's subtree (including itself),
    /// refreshed bottom-up during the style pass so group-fade layers read it
    /// in O(1) instead of walking the subtree every paint.
    max_subtree_elevation: f32,
    visible: bool,
    /// Command range `[paint_start..paint_end)` produced by `paint_node` inside
    /// `UiRuntime::cached_display_list`.
    paint_start: u32,
    paint_end: u32,
    /// Deferred offset to push down to direct children when descending into
    /// this node after an earlier sibling changed command count.
    paint_range_shift: i32,
    paint_dirty: PaintDirty,
    /// Explicit sibling paint order from the parent's last layout; `0` keeps
    /// widget-tree order. Only floating-window hosts set nonzero values.
    paint_order: i32,
    accepts_focus: bool,
    /// Application-set focus indicator, winning over DSS and the widget's own
    /// opinion. `None` keeps the cascade in charge.
    focus_style: Option<FocusStyle>,
    style_target: StyleTarget,
    style: Arc<DssStyle>,
    /// This node's resolved `style_target` and `style` must be recomputed on
    /// the next style pass.
    style_dirty: bool,
    /// At least one descendant has `style_dirty == true`.
    subtree_style_dirty: bool,
    /// True after this node has resolved its initial DSS style at least once,
    /// so initial mount snaps instead of transitioning from defaults.
    style_initialized: bool,
    transition: NodeTransition,
    /// Lazily allocated state for DSS property transitions and `@keyframes`
    /// animations; `None` for static nodes.
    style_motion: Option<Box<NodeStyleMotion>>,
    overlay: Option<OverlayRecord>,
    /// Application-set style metadata, merged over the widget's own target.
    /// Allocated lazily: nodes nobody restyles carry only this empty option.
    style_overrides: Option<Box<StyleOverrides>>,
    /// Subscriptions and bindings tied to this widget's lifetime.
    /// Allocated lazily and dropped automatically when `remove_subtree` frees the node.
    retained: Option<Box<SubscriptionGroup>>,
}

/// Runtime-side style metadata set through `UiRuntime::set_classes` and
/// friends, merged over the widget's `style_target()` on every style pass.
///
/// Singular fields (`type_name`, `id`) replace the widget's value when
/// present; classes and states are additive. Position and ancestry stay
/// runtime-owned and are never overridden.
#[derive(Debug, Default, PartialEq)]
struct StyleOverrides {
    type_name: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
    states: Vec<PseudoClass>,
}

impl StyleOverrides {
    fn is_empty(&self) -> bool {
        self.type_name.is_none()
            && self.id.is_none()
            && self.classes.is_empty()
            && self.states.is_empty()
    }
}

/// Runtime-owned placement and dismissal metadata for a floating overlay root.
#[derive(Clone, Copy, Debug)]
struct OverlayRecord {
    /// Anchor in the owner's local coordinates. Modals have no anchor.
    anchor: Option<Rect>,
    dismiss: DismissPolicy,
    /// Whether the overlay blocks the rest of the window and traps focus.
    modal: bool,
    /// Absolute placement for a modal pinned by [`LayoutContext::layout_child_modal_at`].
    /// `None` keeps the default behavior: center in the viewport.
    modal_origin: Option<Point>,
    /// Placement request kept so the post-layout settlement pass can re-resolve
    /// the overlay against its owner's final bounds. Unused for modals, which
    /// center in the viewport unless pinned.
    options: OverlayOptions,
}

/// Per-node interaction progress in linear `0.0..=1.0` space.
///
/// Values are advanced toward the runtime's hover, press, and focus targets.
/// [`NodeTransition::eased`] converts them through the node's timing curve
/// before they reach widgets during paint.
#[derive(Clone, Copy, Debug, Default)]
struct NodeTransition {
    hover: f32,
    press: f32,
    focus: f32,
}

impl NodeTransition {
    /// Returns the progress eased with `curve`.
    fn eased(self, curve: Easing) -> PaintTransition {
        PaintTransition::new(self.hover, self.press, self.focus).with_curve(curve)
    }

    fn is_animating(self, targets: (f32, f32, f32)) -> bool {
        (self.hover - targets.0).abs() > TRANSITION_EPSILON
            || (self.press - targets.1).abs() > TRANSITION_EPSILON
            || (self.focus - targets.2).abs() > TRANSITION_EPSILON
    }
}

/// One in-flight scalar property transition (`opacity`, `elevation`,
/// `backdrop-blur`).
#[derive(Clone, Copy, Debug)]
struct ScalarTransition {
    from: f32,
    to: f32,
    progress: f32,
    duration_ms: f32,
    curve: Easing,
}

impl ScalarTransition {
    fn new(from: f32, to: f32, duration_ms: f32, curve: Easing) -> Self {
        Self {
            from,
            to,
            progress: 0.0,
            duration_ms,
            curve,
        }
    }

    fn current(self) -> f32 {
        let t = self.curve.at(self.progress.clamp(0.0, 1.0));
        self.from + (self.to - self.from) * t
    }

    fn advance(&mut self, delta_ms: f32, immediate: bool) -> (bool, bool) {
        let prev = self.progress;
        if immediate || self.duration_ms <= 0.0 {
            self.progress = 1.0;
        } else {
            self.progress = (self.progress + delta_ms / self.duration_ms).clamp(0.0, 1.0);
        }
        (
            (self.progress - prev).abs() > f32::EPSILON,
            self.progress >= 1.0,
        )
    }
}

/// One in-flight `transform` property transition.
#[derive(Clone, Copy, Debug)]
struct TransformTransition {
    from: crate::TransformStyle,
    to: crate::TransformStyle,
    progress: f32,
    duration_ms: f32,
    curve: Easing,
}

impl TransformTransition {
    fn new(
        from: crate::TransformStyle,
        to: crate::TransformStyle,
        duration_ms: f32,
        curve: Easing,
    ) -> Self {
        Self {
            from,
            to,
            progress: 0.0,
            duration_ms,
            curve,
        }
    }

    fn current(self) -> crate::TransformStyle {
        let t = self.curve.at(self.progress.clamp(0.0, 1.0));
        self.from.lerp(self.to, t)
    }

    fn advance(&mut self, delta_ms: f32, immediate: bool) -> (bool, bool) {
        let prev = self.progress;
        if immediate || self.duration_ms <= 0.0 {
            self.progress = 1.0;
        } else {
            self.progress = (self.progress + delta_ms / self.duration_ms).clamp(0.0, 1.0);
        }
        (
            (self.progress - prev).abs() > f32::EPSILON,
            self.progress >= 1.0,
        )
    }
}

/// Active playback state of a DSS `animation` referencing an `@keyframes` block.
#[derive(Clone, Debug)]
struct KeyframePlayback {
    animation: crate::AnimationStyle,
    elapsed_ms: f32,
    finished: bool,
    sampled: Option<DssStyle>,
}

impl KeyframePlayback {
    fn start(animation: crate::AnimationStyle, base: &DssStyle) -> Self {
        let mut playback = Self {
            animation,
            elapsed_ms: 0.0,
            finished: false,
            sampled: None,
        };
        playback.refresh_sample(base);
        playback
    }

    fn is_running(&self) -> bool {
        !self.finished && !self.animation.is_none()
    }

    fn advance(
        &mut self,
        delta_ms: f32,
        immediate: bool,
        animations_enabled: bool,
        base: &DssStyle,
    ) -> bool {
        let Some(_) = self.animation.keyframes.as_ref() else {
            self.finished = true;
            self.sampled = None;
            return false;
        };
        if !animations_enabled {
            // Respect OS reduced-motion preference: decorative infinite loops
            // stop scheduling frames and rest at their base style; finite
            // animations settle immediately to their end state.
            match self.animation.iterations {
                crate::AnimationIterations::Infinite => {
                    let had_sample = self.sampled.take().is_some();
                    self.finished = true;
                    return had_sample;
                }
                crate::AnimationIterations::Count(count) => {
                    self.elapsed_ms =
                        self.animation.delay_ms + self.animation.duration_ms * count.max(0.0);
                    self.finished = true;
                    return self.refresh_sample(base);
                }
            }
        }
        if immediate {
            if let crate::AnimationIterations::Count(count) = self.animation.iterations {
                self.elapsed_ms =
                    self.animation.delay_ms + self.animation.duration_ms * count.max(0.0);
                self.finished = true;
                return self.refresh_sample(base);
            }
            return false;
        }
        if self.finished {
            return false;
        }
        self.elapsed_ms += delta_ms.max(0.0);
        self.refresh_sample(base)
    }

    fn refresh_sample(&mut self, base: &DssStyle) -> bool {
        let Some(keyframes) = self.animation.keyframes.as_ref() else {
            let changed = self.sampled.is_some();
            self.sampled = None;
            self.finished = true;
            return changed;
        };
        let duration = self.animation.duration_ms.max(f32::EPSILON);
        let delay = self.animation.delay_ms.max(0.0);
        let active_ms = self.elapsed_ms - delay;

        let new_sample = if active_ms < 0.0 {
            if matches!(
                self.animation.fill_mode,
                crate::AnimationFillMode::Backwards | crate::AnimationFillMode::Both
            ) {
                let t = directed_progress(self.animation.direction, 0, 0.0);
                Some(keyframes.sample(self.animation.curve.at(t), base))
            } else {
                None
            }
        } else {
            match self.animation.iterations {
                crate::AnimationIterations::Infinite => {
                    let cycle = active_ms / duration;
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let iteration = cycle.floor() as u32;
                    let frac = cycle - cycle.floor();
                    let t = directed_progress(self.animation.direction, iteration, frac);
                    Some(keyframes.sample(self.animation.curve.at(t), base))
                }
                crate::AnimationIterations::Count(count) => {
                    let total_ms = duration * count.max(0.0);
                    if active_ms >= total_ms || total_ms <= 0.0 {
                        self.finished = true;
                        if matches!(
                            self.animation.fill_mode,
                            crate::AnimationFillMode::Forwards | crate::AnimationFillMode::Both
                        ) && count > 0.0
                        {
                            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                            let last_iter = (count.ceil() as u32).saturating_sub(1);
                            let frac = if (count - count.floor()).abs() <= f32::EPSILON {
                                1.0
                            } else {
                                count - count.floor()
                            };
                            let t = directed_progress(self.animation.direction, last_iter, frac);
                            Some(keyframes.sample(self.animation.curve.at(t), base))
                        } else {
                            None
                        }
                    } else {
                        let cycle = active_ms / duration;
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        let iteration = cycle.floor() as u32;
                        let frac = cycle - cycle.floor();
                        let t = directed_progress(self.animation.direction, iteration, frac);
                        Some(keyframes.sample(self.animation.curve.at(t), base))
                    }
                }
            }
        };
        let changed = self.sampled != new_sample;
        self.sampled = new_sample;
        changed
    }
}

fn directed_progress(direction: crate::AnimationDirection, iteration: u32, frac: f32) -> f32 {
    let frac = frac.clamp(0.0, 1.0);
    match direction {
        crate::AnimationDirection::Normal => frac,
        crate::AnimationDirection::Reverse => 1.0 - frac,
        crate::AnimationDirection::Alternate => {
            if iteration.is_multiple_of(2) {
                frac
            } else {
                1.0 - frac
            }
        }
        crate::AnimationDirection::AlternateReverse => {
            if iteration.is_multiple_of(2) {
                1.0 - frac
            } else {
                frac
            }
        }
    }
}

/// Lazily allocated motion state on a [`Node`]: in-flight DSS property
/// transitions (`opacity`, `elevation`, `backdrop-blur`, `transform`) plus
/// optional `@keyframes` playback.
#[derive(Clone, Debug, Default)]
struct NodeStyleMotion {
    opacity: Option<ScalarTransition>,
    elevation: Option<ScalarTransition>,
    backdrop_blur: Option<ScalarTransition>,
    transform: Option<TransformTransition>,
    keyframes: Option<KeyframePlayback>,
}

impl NodeStyleMotion {
    fn is_animating(&self) -> bool {
        self.opacity.is_some()
            || self.elevation.is_some()
            || self.backdrop_blur.is_some()
            || self.transform.is_some()
            || self
                .keyframes
                .as_ref()
                .is_some_and(KeyframePlayback::is_running)
    }

    fn is_empty(&self) -> bool {
        self.opacity.is_none()
            && self.elevation.is_none()
            && self.backdrop_blur.is_none()
            && self.transform.is_none()
            && self
                .keyframes
                .as_ref()
                .is_none_or(|k| !k.is_running() && k.sampled.is_none())
    }

    fn keyframe_sample(&self) -> Option<&DssStyle> {
        self.keyframes.as_ref().and_then(|k| k.sampled.as_ref())
    }
}

fn effective_opacity(node: &Node) -> f32 {
    if let Some(motion) = node.style_motion.as_deref() {
        if let Some(v) = motion.keyframe_sample().and_then(|s| s.opacity) {
            return v.clamp(0.0, 1.0);
        }
        if let Some(tr) = motion.opacity {
            return tr.current().clamp(0.0, 1.0);
        }
    }
    node.style.opacity.unwrap_or(1.0)
}

fn effective_elevation(node: &Node) -> f32 {
    if let Some(motion) = node.style_motion.as_deref() {
        if let Some(v) = motion.keyframe_sample().and_then(|s| s.elevation) {
            return v.max(0.0);
        }
        if let Some(tr) = motion.elevation {
            return tr.current().max(0.0);
        }
    }
    node.style.elevation.unwrap_or(0.0)
}

fn effective_backdrop_blur(node: &Node) -> f32 {
    if let Some(motion) = node.style_motion.as_deref() {
        if let Some(v) = motion.keyframe_sample().and_then(|s| s.backdrop_blur) {
            return v.max(0.0);
        }
        if let Some(tr) = motion.backdrop_blur {
            return tr.current().max(0.0);
        }
    }
    node.style.backdrop_blur.unwrap_or(0.0)
}

fn effective_transform(node: &Node) -> Affine {
    let dss_tr = if let Some(motion) = node.style_motion.as_deref() {
        if let Some(v) = motion.keyframe_sample().and_then(|s| s.transform) {
            v
        } else if let Some(tr) = motion.transform {
            tr.current()
        } else {
            node.style
                .transform
                .unwrap_or(crate::TransformStyle::IDENTITY)
        }
    } else {
        node.style
            .transform
            .unwrap_or(crate::TransformStyle::IDENTITY)
    };
    let origin = node.style.transform_origin.unwrap_or((0.5, 0.5));
    dss_tr.to_affine(node.bounds, origin)
}

fn effective_paint_style(node: &Node) -> std::borrow::Cow<'_, DssStyle> {
    if let Some(sample) = node
        .style_motion
        .as_deref()
        .and_then(NodeStyleMotion::keyframe_sample)
        && (sample.background.is_some() || sample.foreground.is_some() || sample.border.is_some())
    {
        let mut merged = (*node.style).clone();
        if sample.background.is_some() {
            merged.background = sample.background;
            merged.background_gradient = None;
        }
        if sample.foreground.is_some() {
            merged.foreground = sample.foreground;
        }
        if sample.border.is_some() {
            merged.border = sample.border;
            merged.border_sides = sample.border_sides;
        }
        return std::borrow::Cow::Owned(merged);
    }
    std::borrow::Cow::Borrowed(&node.style)
}

#[allow(clippy::too_many_lines)]
fn update_node_style_motion(node: &mut Node, style: &DssStyle, animations_enabled: bool) -> bool {
    let mut activate_motion = false;
    if node.style_initialized {
        let transition = style.transition.or(node.style.transition);
        if animations_enabled
            && let Some(tr) = transition
            && tr.duration > 0.0
        {
            let old_opacity = effective_opacity(node);
            let new_opacity = style.opacity.unwrap_or(1.0);
            if (old_opacity - new_opacity).abs() > TRANSITION_EPSILON {
                node.style_motion
                    .get_or_insert_with(Box::<NodeStyleMotion>::default)
                    .opacity = Some(ScalarTransition::new(
                    old_opacity,
                    new_opacity,
                    tr.duration,
                    tr.curve,
                ));
                activate_motion = true;
            }
            let old_elev = effective_elevation(node);
            let new_elev = style.elevation.unwrap_or(0.0);
            if (old_elev - new_elev).abs() > TRANSITION_EPSILON {
                node.style_motion
                    .get_or_insert_with(Box::<NodeStyleMotion>::default)
                    .elevation = Some(ScalarTransition::new(
                    old_elev,
                    new_elev,
                    tr.duration,
                    tr.curve,
                ));
                activate_motion = true;
            }
            let old_blur = effective_backdrop_blur(node);
            let new_blur = style.backdrop_blur.unwrap_or(0.0);
            if (old_blur - new_blur).abs() > TRANSITION_EPSILON {
                node.style_motion
                    .get_or_insert_with(Box::<NodeStyleMotion>::default)
                    .backdrop_blur = Some(ScalarTransition::new(
                    old_blur,
                    new_blur,
                    tr.duration,
                    tr.curve,
                ));
                activate_motion = true;
            }
            let old_tr = node
                .style_motion
                .as_deref()
                .and_then(|m| m.transform.map(TransformTransition::current))
                .or(node.style.transform)
                .unwrap_or(crate::TransformStyle::IDENTITY);
            let new_tr = style.transform.unwrap_or(crate::TransformStyle::IDENTITY);
            if old_tr != new_tr {
                node.style_motion
                    .get_or_insert_with(Box::<NodeStyleMotion>::default)
                    .transform = Some(TransformTransition::new(
                    old_tr,
                    new_tr,
                    tr.duration,
                    tr.curve,
                ));
                activate_motion = true;
            }
        } else if let Some(motion) = node.style_motion.as_deref_mut() {
            motion.opacity = None;
            motion.elevation = None;
            motion.backdrop_blur = None;
            motion.transform = None;
        }
    }
    match style.animation.as_ref() {
        Some(anim) if !anim.is_none() => {
            let same_running = node
                .style_motion
                .as_deref()
                .and_then(|m| m.keyframes.as_ref())
                .is_some_and(|k| k.animation == *anim);
            if !same_running {
                let playback = KeyframePlayback::start(anim.clone(), style);
                let running = playback.is_running();
                node.style_motion
                    .get_or_insert_with(Box::<NodeStyleMotion>::default)
                    .keyframes = Some(playback);
                if running {
                    activate_motion = true;
                }
            }
        }
        _ => {
            if let Some(motion) = node.style_motion.as_deref_mut() {
                motion.keyframes = None;
            }
        }
    }
    if node
        .style_motion
        .as_deref()
        .is_some_and(NodeStyleMotion::is_empty)
    {
        node.style_motion = None;
    }
    activate_motion
}

/// Returns the curve of a node's hover, press, and focus transition.
///
/// The node's own DSS `transition` curve wins; every other node follows the
/// theme's [`Theme::motion_curve`].
fn transition_curve(style: &DssStyle, theme: &dyn Theme) -> Easing {
    style
        .transition
        .map_or_else(|| theme.motion_curve(), |transition| transition.curve)
}

/// Returns the duration of a node's hover, press, and focus transition.
///
/// The node's own DSS `transition` duration wins; every other node follows
/// the theme's [`Theme::animation_duration`].
fn transition_duration(style: &DssStyle, theme_duration: Duration) -> Duration {
    style.transition.map_or(theme_duration, |transition| {
        Duration::from_secs_f32(transition.duration / 1000.0)
    })
}

/// Returns the linear progress a transition of `duration` covers in `delta`.
/// A zero duration completes the transition in a single pass.
fn transition_step(delta: Duration, duration: Duration) -> f32 {
    if duration.is_zero() {
        1.0
    } else {
        (delta.as_secs_f32() / duration.as_secs_f32()).clamp(0.0, 1.0)
    }
}

/// Returns how far beyond its node a DSS `elevation` shadow can reach.
///
/// The three-layer shadow's widest halo fades beyond the node by its blur,
/// offset, and spread; the standard effect margin covers small elevations.
fn shadow_reach(elevation: f32) -> f32 {
    EFFECT_DAMAGE_MARGIN.max(drawen_render::elevation_reach(elevation))
}

fn offset_rect(rect: Rect, offset: Point) -> Rect {
    Rect::new(
        Point::new(rect.origin.x + offset.x, rect.origin.y + offset.y),
        rect.size,
    )
}

fn shrink_constraints_by_insets(constraints: Constraints, insets: Insets) -> Constraints {
    let h = insets.horizontal();
    let v = insets.vertical();
    let min_w = (constraints.min().width() - h).max(0.0);
    let min_h = (constraints.min().height() - v).max(0.0);
    let max_w = if constraints.max().width().is_finite() {
        (constraints.max().width() - h).max(min_w)
    } else {
        f32::INFINITY
    };
    let max_h = if constraints.max().height().is_finite() {
        (constraints.max().height() - v).max(min_h)
    } else {
        f32::INFINITY
    };
    let (Ok(min), Ok(max)) = (Size::new(min_w, min_h), Size::new(max_w, max_h)) else {
        return constraints;
    };
    Constraints::new(min, max).unwrap_or(constraints)
}

fn viewport_for(constraints: Constraints) -> Option<Rect> {
    let max = constraints.max();
    (max.width().is_finite() && max.height().is_finite() && max.width() > 0.0 && max.height() > 0.0)
        .then(|| Rect::new(Point::ZERO, max))
}

fn is_tight_finite(constraints: Constraints) -> bool {
    let min = constraints.min();
    let max = constraints.max();
    min == max && max.width().is_finite() && max.height().is_finite()
}

/// Resolves one axis of the DSS width/height properties into layout bounds.
fn resolve_style_axis(
    parent_min: f32,
    parent_max: f32,
    preferred: Option<f32>,
    minimum: Option<f32>,
    maximum: Option<f32>,
) -> (f32, f32) {
    let mut min = parent_min;
    let mut max = parent_max;
    if let Some(preferred) = preferred {
        min = preferred;
        max = preferred;
    }
    if let Some(minimum) = minimum {
        min = min.max(minimum);
    }
    if let Some(maximum) = maximum {
        max = max.min(maximum);
    }
    // `min-width` wins over `max-width` and over an explicit `width`, as it
    // does in CSS.
    if max < min {
        max = min;
    }
    let min = min.clamp(parent_min, parent_max);
    let max = max.clamp(min, parent_max);
    (min, max)
}

// Exact comparisons are intentional: current values are only ever assigned from
// these exact targets or from clamped arithmetic, so equality marks a settled
// transition without accumulating a tolerance band.
#[allow(clippy::float_cmp)]
fn approach(current: &mut f32, target: f32, step: f32) -> bool {
    if *current == target {
        return false;
    }
    let next = if step >= 1.0 {
        target
    } else if *current < target {
        (*current + step).min(target)
    } else {
        (*current - step).max(target)
    };
    if next == *current {
        return false;
    }
    *current = next;
    true
}

/// Returns `rect` grown by `margin` on every side.
fn inflate_rect(rect: Rect, margin: f32) -> Rect {
    Rect::new(
        Point::new(rect.origin.x - margin, rect.origin.y - margin),
        Size::new(
            rect.size.width() + margin * 2.0,
            rect.size.height() + margin * 2.0,
        )
        .expect("damage inflation stays finite"),
    )
}

/// Unions two rectangles, ignoring empty ones so a zero-sized node at the
/// origin never stretches the damage region.
fn union_non_empty(left: Rect, right: Rect) -> Rect {
    match (left.is_empty(), right.is_empty()) {
        (true, _) => right,
        (_, true) => left,
        _ => left.union(right),
    }
}

/// Why a [`UiRuntime`] operation could not be completed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UiRuntimeError {
    /// Application widget code panicked during the requested operation.
    WidgetPanicked,
    /// A widget supplied child layouts that do not match its retained children.
    InvalidLayout,
    /// A requested node handle is stale or does not belong to this runtime.
    InvalidWidgetId,
    /// A tree move would create a cycle or move a runtime-managed overlay root.
    InvalidMove,
}

impl fmt::Display for UiRuntimeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::WidgetPanicked => "application widget panicked; inspect runtime diagnostics",
            Self::InvalidLayout => {
                "widget layout must position distinct direct children in tree order"
            }
            Self::InvalidWidgetId => "widget handle is stale or does not belong to this runtime",
            Self::InvalidMove => "tree move would create a cycle or move an overlay root",
        })
    }
}

impl std::error::Error for UiRuntimeError {}

/// Borrowed parent handle passed to [`UiRuntime::sync_children`] and
/// [`NodeScope::sync_children`] for mounting newly arrived keyed items.
///
/// Mirrors [`NodeScope`]'s child-mounting methods (`add`, `add_with`, `child`,
/// `place`) without requiring the caller to know the parent's concrete widget
/// type.
pub struct ChildBuilder<'a> {
    runtime: &'a mut UiRuntime,
    parent: WidgetId,
}

impl ChildBuilder<'_> {
    /// Returns the parent [`WidgetId`] receiving newly mounted children.
    #[must_use]
    pub const fn parent(&self) -> WidgetId {
        self.parent
    }

    /// Returns shared access to the underlying [`UiRuntime`].
    #[must_use]
    pub const fn runtime(&self) -> &UiRuntime {
        self.runtime
    }

    /// Returns mutable access to the underlying [`UiRuntime`].
    pub const fn runtime_mut(&mut self) -> &mut UiRuntime {
        self.runtime
    }

    /// Appends `child` under the parent and returns its [`WidgetId`].
    ///
    /// # Panics
    ///
    /// Panics only if the parent was removed from the runtime during the mount.
    pub fn add(&mut self, child: impl Widget + 'static) -> WidgetId {
        self.runtime
            .append_child(self.parent, child)
            .expect("sync_children parent node is still mounted")
    }

    /// Appends `child` under the parent and returns its [`NodeScope`].
    ///
    /// # Panics
    ///
    /// Panics only if the parent was removed from the runtime during the mount.
    pub fn child<C: Widget + 'static>(&mut self, child: C) -> NodeScope<'_, C> {
        self.runtime
            .mount(self.parent, child)
            .expect("sync_children parent node is still mounted")
    }

    /// Appends `child` under the parent, runs `configure` on its
    /// [`NodeScope`], and returns its [`WidgetId`].
    ///
    /// # Panics
    ///
    /// Panics only if the parent was removed from the runtime during the mount.
    pub fn add_with<C: Widget + 'static>(
        &mut self,
        child: C,
        configure: impl FnOnce(&mut NodeScope<'_, C>),
    ) -> WidgetId {
        self.runtime
            .append_with(self.parent, child, configure)
            .expect("sync_children parent node is still mounted")
    }

    /// Places a [`crate::Gem`] under the parent and returns the
    /// [`crate::PlacedGem`].
    ///
    /// # Errors
    ///
    /// Returns [`crate::StratagemError`] if expansion fails.
    pub fn place(
        &mut self,
        gem: impl Into<crate::Gem>,
    ) -> Result<crate::PlacedGem, crate::StratagemError> {
        self.runtime.place(self.parent, gem)
    }
}

/// A widget that exposes a bindable value [`Property`] paired with a user-only
/// change [`Signal`].
///
/// Implementing this trait enables [`NodeScope::sync`] and
/// [`NodeScope::sync_layout`], which wire one-way state binding into the widget
/// and forward user intent back into application state in a single call.
pub trait ValueControl<T: Clone + PartialEq + 'static> {
    /// Returns the widget's value property.
    fn value_property(&self) -> Property<T>;

    /// Returns the user-only signal emitted when the user changes the value.
    fn value_changed(&self) -> Signal<T>;
}

impl<T, W> ValueControl<T> for Box<W>
where
    T: Clone + PartialEq + 'static,
    W: ValueControl<T> + ?Sized,
{
    fn value_property(&self) -> Property<T> {
        (**self).value_property()
    }

    fn value_changed(&self) -> Signal<T> {
        (**self).value_changed()
    }
}

/// Borrowed configuration handle for a newly mounted widget of type `W`.
///
/// Returned by [`UiRuntime::mount`], [`UiRuntime::root_scope`], and
/// [`crate::GemContext::mount`], and passed to [`UiRuntime::build`],
/// [`UiRuntime::append_with`], [`Self::add_with`], and
/// [`crate::GemContext::append_with`]. Gives typed access to the mounted
/// widget, child mounting, runtime styling, signal/state wiring, stratagem
/// placement, and bindings/subscriptions automatically tied to this node's
/// lifetime via [`UiRuntime::retain_for`].
pub struct NodeScope<'a, W: Widget + 'static> {
    runtime: &'a mut UiRuntime,
    id: WidgetId,
    _marker: PhantomData<fn() -> W>,
}

impl<W: Widget + 'static> NodeScope<'_, W> {
    /// Returns the mounted widget's [`WidgetId`].
    #[must_use]
    pub const fn id(&self) -> WidgetId {
        self.id
    }

    /// Returns shared typed access to the mounted widget.
    ///
    /// Works for both concrete widgets and transparent wrappers such as
    /// [`crate::Styled`] and [`Box`] that forward [`Widget::as_any`] to an
    /// inner widget.
    ///
    /// # Panics
    ///
    /// Panics only if this scope's node was removed from the runtime, or if
    /// [`UiRuntime::root_scope`] was called with a type `W` that matches
    /// neither the root widget's concrete type nor its `as_any()` target.
    #[must_use]
    pub fn widget(&self) -> &W {
        self.runtime
            .widget_as::<W>(self.id)
            .expect("mounted node widget matches its concrete type")
    }

    /// Returns mutable typed access to the mounted widget and invalidates its
    /// layout.
    ///
    /// # Panics
    ///
    /// Panics under the same conditions as [`Self::widget`].
    pub fn widget_mut(&mut self) -> &mut W {
        self.runtime
            .widget_mut_as::<W>(self.id)
            .expect("mounted node widget matches its concrete type")
    }

    /// Downcasts the mounted widget to `T`, forwarding through wrappers such as
    /// `Styled<T>`.
    #[must_use]
    pub fn widget_as<T: Widget + 'static>(&self) -> Option<&T> {
        self.runtime.widget_as::<T>(self.id)
    }

    /// Mutably downcasts the mounted widget to `T`, forwarding through wrappers
    /// such as `Styled<T>` and invalidating its layout.
    pub fn widget_mut_as<T: Widget + 'static>(&mut self) -> Option<&mut T> {
        self.runtime.widget_mut_as::<T>(self.id)
    }

    /// Returns shared access to the underlying [`UiRuntime`].
    #[must_use]
    pub const fn runtime(&self) -> &UiRuntime {
        self.runtime
    }

    /// Returns mutable access to the underlying [`UiRuntime`].
    pub const fn runtime_mut(&mut self) -> &mut UiRuntime {
        self.runtime
    }

    /// Appends `child` under this node and returns its [`WidgetId`].
    ///
    /// # Panics
    ///
    /// Panics only if this scope's node was explicitly removed from the runtime
    /// before calling `add`.
    pub fn add(&mut self, child: impl Widget + 'static) -> WidgetId {
        self.append(child)
            .expect("NodeScope target node is still mounted")
    }

    /// Appends `child` under this node and returns its [`NodeScope`].
    ///
    /// # Panics
    ///
    /// Panics only if this scope's node was explicitly removed from the runtime
    /// before calling `child`.
    pub fn child<C: Widget + 'static>(&mut self, child: C) -> NodeScope<'_, C> {
        self.mount(child)
            .expect("NodeScope target node is still mounted")
    }

    /// Appends `child` under this node, runs `configure` on its [`NodeScope`],
    /// and returns its [`WidgetId`].
    ///
    /// # Panics
    ///
    /// Panics only if this scope's node was explicitly removed from the runtime
    /// before calling `add_with`.
    pub fn add_with<C: Widget + 'static>(
        &mut self,
        child: C,
        configure: impl FnOnce(&mut NodeScope<'_, C>),
    ) -> WidgetId {
        self.append_with(child, configure)
            .expect("NodeScope target node is still mounted")
    }

    /// Synchronizes this node's direct children against `items` by stable key
    /// `K`. See [`UiRuntime::sync_children`].
    ///
    /// # Panics
    ///
    /// Panics only if this scope's node was explicitly removed from the runtime.
    pub fn sync_children<T, K: Eq + std::hash::Hash + 'static>(
        &mut self,
        items: impl IntoIterator<Item = T>,
        key_fn: impl FnMut(&T) -> K,
        mount_fn: impl FnMut(&mut ChildBuilder<'_>, T) -> WidgetId,
    ) -> &mut Self {
        self.runtime
            .sync_children(self.id, items, key_fn, mount_fn)
            .expect("NodeScope target node is still mounted");
        self
    }

    /// Places a [`crate::Gem`] under this node and returns the
    /// [`crate::PlacedGem`].
    ///
    /// # Errors
    ///
    /// Returns [`crate::StratagemError`] if expansion fails or this node was
    /// removed.
    pub fn place(
        &mut self,
        gem: impl Into<crate::Gem>,
    ) -> Result<crate::PlacedGem, crate::StratagemError> {
        self.runtime.place(self.id, gem)
    }

    /// Appends `child` under this node and returns its [`WidgetId`].
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::InvalidWidgetId`] if this node was removed.
    pub fn append(&mut self, child: impl Widget + 'static) -> Result<WidgetId, UiRuntimeError> {
        self.runtime.append_child(self.id, child)
    }

    /// Appends `child` under this node and returns its [`NodeScope`].
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::InvalidWidgetId`] if this node was removed.
    pub fn mount<C: Widget + 'static>(
        &mut self,
        child: C,
    ) -> Result<NodeScope<'_, C>, UiRuntimeError> {
        self.runtime.mount(self.id, child)
    }

    /// Appends `child` under this node, runs `configure` on its [`NodeScope`],
    /// and returns its [`WidgetId`].
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::InvalidWidgetId`] if this node was removed.
    pub fn append_with<C: Widget + 'static>(
        &mut self,
        child: C,
        configure: impl FnOnce(&mut NodeScope<'_, C>),
    ) -> Result<WidgetId, UiRuntimeError> {
        self.runtime.append_with(self.id, child, configure)
    }

    /// Watches `property` so each changed value invalidates retained paint.
    pub fn watch<T: Clone + PartialEq + 'static>(&mut self, property: &Property<T>) -> &mut Self {
        self.runtime.watch(property);
        self
    }

    /// Watches `property` so each changed value invalidates layout and paint.
    pub fn watch_layout<T: Clone + PartialEq + 'static>(
        &mut self,
        property: &Property<T>,
    ) -> &mut Self {
        self.runtime.watch_layout(property);
        self
    }

    /// Creates a one-way paint binding and ties it to this node's lifetime.
    pub fn bind<T: Clone + PartialEq + 'static>(
        &mut self,
        target: &Property<T>,
        source: &Property<T>,
    ) -> &mut Self {
        let binding = self.runtime.bind(target, source);
        let _ = self.runtime.retain_for(self.id, binding);
        self
    }

    /// Creates a one-way layout binding and ties it to this node's lifetime.
    pub fn bind_layout<T: Clone + PartialEq + 'static>(
        &mut self,
        target: &Property<T>,
        source: &Property<T>,
    ) -> &mut Self {
        let binding = self.runtime.bind_layout(target, source);
        let _ = self.runtime.retain_for(self.id, binding);
        self
    }

    /// Creates a two-way paint binding and ties it to this node's lifetime.
    pub fn bind_two_way<T: Clone + PartialEq + 'static>(
        &mut self,
        a: &Property<T>,
        b: &Property<T>,
    ) -> &mut Self {
        let binding = self.runtime.bind_two_way(a, b);
        let _ = self.runtime.retain_for(self.id, binding);
        self
    }

    /// Creates a two-way layout binding and ties it to this node's lifetime.
    pub fn bind_two_way_layout<T: Clone + PartialEq + 'static>(
        &mut self,
        a: &Property<T>,
        b: &Property<T>,
    ) -> &mut Self {
        let binding = self.runtime.bind_two_way_layout(a, b);
        let _ = self.runtime.retain_for(self.id, binding);
        self
    }

    /// Extracts a target property from the mounted widget, creates a one-way
    /// paint binding to `source`, and ties it to this node's lifetime.
    pub fn bind_prop<T: Clone + PartialEq + 'static>(
        &mut self,
        target: impl FnOnce(&W) -> Property<T>,
        source: &Property<T>,
    ) -> &mut Self {
        let property = target(self.widget());
        self.bind(&property, source)
    }

    /// Extracts a target property from the mounted widget, creates a one-way
    /// layout binding to `source`, and ties it to this node's lifetime.
    pub fn bind_layout_prop<T: Clone + PartialEq + 'static>(
        &mut self,
        target: impl FnOnce(&W) -> Property<T>,
        source: &Property<T>,
    ) -> &mut Self {
        let property = target(self.widget());
        self.bind_layout(&property, source)
    }

    /// Derives a [`Property`] by mapping `source` through `f` and ties the
    /// underlying subscription to this node's lifetime.
    pub fn map<S: Clone + PartialEq + 'static, T: Clone + PartialEq + 'static>(
        &mut self,
        source: &Property<S>,
        f: impl Fn(&S) -> T + 'static,
    ) -> Property<T> {
        let (derived, subscription) = source.map(f);
        let _ = self.runtime.retain_for(self.id, subscription);
        derived
    }

    /// Derives a [`Property`] by combining `a` and `b` through `f` and ties the
    /// underlying subscription to this node's lifetime.
    pub fn combine<
        A: Clone + PartialEq + 'static,
        B: Clone + PartialEq + 'static,
        R: Clone + PartialEq + 'static,
    >(
        &mut self,
        a: &Property<A>,
        b: &Property<B>,
        f: impl Fn(&A, &B) -> R + 'static,
    ) -> Property<R> {
        let (derived, subscription) = a.combine(b, f);
        let _ = self.runtime.retain_for(self.id, subscription);
        derived
    }

    /// Maps `source` through `f`, binds the derived value into a widget
    /// property with a one-way paint binding, and ties both handles to this
    /// node's lifetime.
    pub fn bind_mapped<S: Clone + PartialEq + 'static, T: Clone + PartialEq + 'static>(
        &mut self,
        target: impl FnOnce(&W) -> Property<T>,
        source: &Property<S>,
        f: impl Fn(&S) -> T + 'static,
    ) -> &mut Self {
        let derived = self.map(source, f);
        self.bind_prop(target, &derived)
    }

    /// Maps `source` through `f`, binds the derived value into a widget
    /// property with a one-way layout binding, and ties both handles to this
    /// node's lifetime.
    pub fn bind_layout_mapped<S: Clone + PartialEq + 'static, T: Clone + PartialEq + 'static>(
        &mut self,
        target: impl FnOnce(&W) -> Property<T>,
        source: &Property<S>,
        f: impl Fn(&S) -> T + 'static,
    ) -> &mut Self {
        let derived = self.map(source, f);
        self.bind_layout_prop(target, &derived)
    }

    /// Subscribes `handler` to a [`Signal`] exposed by the mounted widget and
    /// ties the subscription to this node's lifetime.
    pub fn on<T: 'static>(
        &mut self,
        signal: impl FnOnce(&W) -> Signal<T>,
        handler: impl FnMut(&T) + 'static,
    ) -> &mut Self {
        let subscription = signal(self.widget()).subscribe(handler);
        self.retain(subscription)
    }

    /// Forwards a [`Signal`] exposed by the mounted widget into `target` and
    /// ties the subscription to this node's lifetime.
    pub fn forward<T: Clone + PartialEq + 'static>(
        &mut self,
        signal: impl FnOnce(&W) -> Signal<T>,
        target: &Property<T>,
    ) -> &mut Self {
        let subscription = signal(self.widget()).forward_to(target);
        self.retain(subscription)
    }

    /// Synchronizes a widget [`Property`] and its user-only [`Signal`] with
    /// application `state`: copies `state` into the widget (one-way paint
    /// binding) and forwards user intent from `signal` back into `state`.
    ///
    /// Both handles are tied to this node's lifetime. Because `signal` is
    /// user-only, programmatic writes to `state` never loop back.
    pub fn sync_prop<T: Clone + PartialEq + 'static>(
        &mut self,
        prop: impl FnOnce(&W) -> Property<T>,
        signal: impl FnOnce(&W) -> Signal<T>,
        state: &Property<T>,
    ) -> &mut Self {
        let (property, sig) = {
            let widget = self.widget();
            (prop(widget), signal(widget))
        };
        let binding = self.runtime.bind(&property, state);
        let subscription = sig.forward_to(state);
        let _ = self.runtime.retain_for(self.id, binding);
        let _ = self.runtime.retain_for(self.id, subscription);
        self
    }

    /// Like [`Self::sync_prop`], but uses a layout binding when changes to the
    /// property affect the widget's geometry.
    pub fn sync_layout_prop<T: Clone + PartialEq + 'static>(
        &mut self,
        prop: impl FnOnce(&W) -> Property<T>,
        signal: impl FnOnce(&W) -> Signal<T>,
        state: &Property<T>,
    ) -> &mut Self {
        let (property, sig) = {
            let widget = self.widget();
            (prop(widget), signal(widget))
        };
        let binding = self.runtime.bind_layout(&property, state);
        let subscription = sig.forward_to(state);
        let _ = self.runtime.retain_for(self.id, binding);
        let _ = self.runtime.retain_for(self.id, subscription);
        self
    }

    /// Synchronizes a [`ValueControl`] widget with `state` via a one-way paint
    /// binding and user-only signal forwarding, tied to this node's lifetime.
    pub fn sync<T: Clone + PartialEq + 'static>(&mut self, state: &Property<T>) -> &mut Self
    where
        W: ValueControl<T>,
    {
        self.sync_prop(W::value_property, W::value_changed, state)
    }

    /// Synchronizes a [`ValueControl`] widget with `state` via a one-way layout
    /// binding and user-only signal forwarding, tied to this node's lifetime.
    pub fn sync_layout<T: Clone + PartialEq + 'static>(&mut self, state: &Property<T>) -> &mut Self
    where
        W: ValueControl<T>,
    {
        self.sync_layout_prop(W::value_property, W::value_changed, state)
    }

    /// Creates a handle from the mounted widget (such as a signal subscription
    /// or `forward_to`) and ties it to this node's lifetime.
    pub fn retain_with<S: Into<Subscription>>(&mut self, make: impl FnOnce(&W) -> S) -> &mut Self {
        let handle = make(self.widget());
        self.retain(handle)
    }

    /// Keeps a [`Subscription`], [`Binding`], or [`SubscriptionGroup`] alive
    /// for as long as this node remains in the tree.
    pub fn retain(&mut self, handle: impl Into<Subscription>) -> &mut Self {
        let _ = self.runtime.retain_for(self.id, handle);
        self
    }

    /// Adds a runtime DSS class to this node.
    pub fn add_class(&mut self, class: impl Into<String>) -> &mut Self {
        let _ = self.runtime.add_class(self.id, class);
        self
    }

    /// Sets this node's runtime DSS style id.
    pub fn set_style_id(&mut self, id: impl Into<String>) -> &mut Self {
        let _ = self.runtime.set_style_id(self.id, Some(id.into()));
        self
    }

    /// Toggles a custom runtime DSS pseudo-class on this node.
    pub fn set_state(&mut self, state: PseudoClass, active: bool) -> &mut Self {
        let _ = self.runtime.set_state(self.id, state, active);
        self
    }
}

impl UiRuntime {
    /// Creates a runtime whose arena root is `root`.
    #[must_use]
    pub fn new(root: impl Widget + 'static) -> Self {
        Self::with_environment(root, UiEnvironment::default())
    }

    /// Creates a runtime sharing its theme, stylesheet, and font/layout caches
    /// with `shared`.
    #[must_use]
    pub fn with_shared(root: impl Widget + 'static, shared: &crate::SharedUiContext) -> Self {
        Self::with_environment(root, shared.environment())
    }

    /// Creates a runtime from `shared` and configures its root subtree inline.
    #[must_use]
    pub fn build_with_shared<W: Widget + 'static>(
        root: W,
        shared: &crate::SharedUiContext,
        build: impl FnOnce(&mut NodeScope<'_, W>),
    ) -> Self {
        Self::build_with_environment(root, shared.environment(), build)
    }

    /// Synchronizes theme, stylesheet, text shaper, locale, and motion settings
    /// from `shared` when `shared.revision()` has changed.
    ///
    /// Returns `true` (and marks styles + layout dirty) if anything changed, or
    /// `false` in O(1) when already up to date.
    pub fn sync_shared(&mut self, shared: &crate::SharedUiContext) -> bool {
        if self.environment.sync_from_shared(shared) {
            self.mark_all_styles_dirty();
            self.invalidate_layout();
            true
        } else {
            false
        }
    }

    /// Creates a runtime whose arena root is `root` and configures the root
    /// subtree through a [`NodeScope`].
    #[must_use]
    pub fn build<W: Widget + 'static>(
        root: W,
        configure: impl FnOnce(&mut NodeScope<'_, W>),
    ) -> Self {
        Self::build_with_environment(root, UiEnvironment::default(), configure)
    }

    /// Creates a runtime with `root` and `environment` and configures the root
    /// subtree through a [`NodeScope`].
    #[must_use]
    pub fn build_with_environment<W: Widget + 'static>(
        root: W,
        environment: UiEnvironment,
        configure: impl FnOnce(&mut NodeScope<'_, W>),
    ) -> Self {
        let mut runtime = Self::with_environment(root, environment);
        let mut scope = runtime.root_scope::<W>();
        configure(&mut scope);
        runtime
    }

    /// Returns a [`NodeScope`] targeting the arena root.
    ///
    /// Type parameter `W` should match the root widget's concrete type when
    /// calling [`NodeScope::widget`], [`NodeScope::on`], or
    /// [`NodeScope::bind_prop`].
    pub fn root_scope<W: Widget + 'static>(&mut self) -> NodeScope<'_, W> {
        let id = self.root;
        NodeScope {
            runtime: self,
            id,
            _marker: PhantomData,
        }
    }

    /// Creates a runtime whose arena root is `root` and which owns `environment`.
    #[must_use]
    pub fn with_environment(root: impl Widget + 'static, environment: UiEnvironment) -> Self {
        let mut runtime = Self {
            nodes: Vec::new(),
            free_slots: Vec::new(),
            root: WidgetId::new(0, 0),
            layout: None,
            last_constraints: None,
            layout_pass: 0,
            all_layouts_dirty: true,
            dirty_relayout_boundaries: Vec::new(),
            cached_display_list: None,
            cached_tree_command_end: 0,
            paint_invalidation: PaintInvalidation::Full,
            all_styles_dirty: true,
            has_self_dirty_nodes: false,
            diagnostics: Vec::new(),
            reporter: None,
            pointer_capture: HashMap::new(),
            hovered: HashMap::new(),
            hovered_nodes: HashSet::new(),
            focused: None,
            pressed: None,
            route_buffer: Vec::new(),
            focus_order: RefCell::new(None),
            semantics: RefCell::new(None),
            commands: Vec::new(),
            window_commands: Vec::new(),
            redraw_requested: true,
            property_damage: Rc::new(PropertyDamage::new()),
            environment,
            overlay_roots: Vec::new(),
            floating_painters: Vec::new(),
            transition_active: Vec::new(),
            style_motion_active: Vec::new(),
            overlay_restore_focus: HashMap::new(),
            overlay_owner: HashMap::new(),
            viewport: None,
            clipboard: Rc::new(RefCell::new(Box::new(drawen_core::MemoryClipboard::new()))),
            stats: RuntimeStats::default(),
            pending_damage: DamageRegion::EMPTY,
            last_animation_tick: Instant::now(),
            animating: false,
            presented: true,
            animating_widgets: Vec::new(),
            animation_discovery_pending: Cell::new(true),
            gem_expansion_depth: 0,
            layout_audit: cfg!(debug_assertions),
            paint_only_damage: false,
            drag: None,
            retained: SubscriptionGroup::new(),
            sync_keys: HashMap::new(),
        };
        runtime.root = runtime.insert_node(Box::new(root), None);
        runtime
    }

    /// Returns the environment shared by all widgets in this runtime.
    #[must_use]
    pub const fn environment(&self) -> &UiEnvironment {
        &self.environment
    }

    /// Returns the runtime's latest performance telemetry.
    #[must_use]
    pub const fn stats(&self) -> RuntimeStats {
        self.stats
    }

    /// Returns timings, damage, and output counters from the most recent frame.
    ///
    /// This is the same snapshot as [`Self::stats`], named for profiling call
    /// sites that display a per-frame diagnostics overlay.
    #[must_use]
    pub const fn frame_diagnostics(&self) -> FrameDiagnostics {
        self.stats
    }

    /// Returns the region a backend must rasterize for the most recent frame.
    ///
    /// Call this immediately after [`Self::paint`] and forward the result to
    /// the backend alongside the display list. A reused display list reports
    /// [`FrameDamage::Unchanged`]; a rebuilt one reports its recorded damage,
    /// or [`FrameDamage::Full`] when no region is known (including before the
    /// first paint), which is always safe.
    #[must_use]
    pub fn frame_damage(&self) -> FrameDamage {
        if self.stats.last_paint_reused() && self.stats.paint_passes() > 0 {
            return FrameDamage::Unchanged;
        }
        let regions = self.stats.last_damage_region();
        match regions.rects() {
            [] => FrameDamage::Full,
            [only] => FrameDamage::Region(*only),
            _ => FrameDamage::Regions(regions),
        }
    }

    /// Returns mutable access to the shared environment and invalidates layout.
    ///
    /// Theme and scale changes can affect a widget's intrinsic size, so the
    /// retained layout is cleared before the environment is exposed.
    pub fn environment_mut(&mut self) -> &mut UiEnvironment {
        self.mark_all_styles_dirty();
        self.invalidate_layout();
        &mut self.environment
    }

    /// Returns whether the layout audit verifies paint-only frames.
    #[must_use]
    pub const fn layout_audit(&self) -> bool {
        self.layout_audit
    }

    /// Enables or disables the layout audit.
    ///
    /// The audit verifies the one convention the retained model cannot enforce
    /// by construction: a frame that re-records paint over a retained layout
    /// claims nothing read during [`Widget::layout`] changed. When enabled,
    /// such a frame re-runs layout and records a second display list. A
    /// difference emits an error diagnostic naming the widget whose placement
    /// or paint output changed, and the fresh output paints instead of the
    /// stale one; a clean frame keeps its original output.
    ///
    /// The audit is on by default in debug builds and off in release, where it
    /// costs nothing. While on, every paint-only dirty frame pays one extra
    /// layout and paint pass, so tests that assert exact pass or widget-call
    /// counts across a paint-only invalidation may disable it. It never
    /// schedules extra frames and never runs on idle or layout-damaged frames.
    /// Like a sanitizer, it can change behavior of an already-buggy widget:
    /// the verification pass reconciles layout-read state one frame early.
    pub fn set_layout_audit(&mut self, enabled: bool) {
        self.layout_audit = enabled;
    }

    /// Invalidates retained paint output without recomputing layout.
    ///
    /// Use this when external state read by [`Widget::paint`] changed but it
    /// cannot affect geometry, such as a clock or performance counter. The
    /// whole frame is damaged; prefer [`Self::invalidate_paint_for`] or
    /// [`Self::invalidate_rect`] when the change is confined to a region.
    pub fn invalidate_paint(&mut self) {
        self.mark_full_damage();
        self.discard_retained_paint();
        self.note_animation_discovery();
    }

    /// Invalidates retained paint output for one widget's subtree.
    ///
    /// The next frame repaints only the subtree's bounds plus the standard
    /// effect margin (shadows, focus ring, stroke overhang), so backends can
    /// rasterize a small region instead of the whole window. Use this when a
    /// widget's appearance changed but its geometry did not; geometry changes
    /// must go through [`Self::invalidate_layout`] because the old placement
    /// must be repainted too.
    ///
    /// Stale handles are ignored: removing a subtree already invalidates the
    /// tree. A widget that has not been laid out yet falls back to full-frame
    /// damage. Widgets that paint through [`Widget::paint_floating`] or draw
    /// effects larger than the margin must use [`Self::invalidate_paint`]
    /// instead.
    pub fn invalidate_paint_for(&mut self, id: WidgetId) {
        let Some(bounds) = self.subtree_bounds(id) else {
            return;
        };
        if bounds.is_empty() {
            self.invalidate_paint();
            return;
        }
        self.damage_rect(inflate_rect(bounds, EFFECT_DAMAGE_MARGIN));
        self.track_if_animating(id);
        if self.cached_display_list.is_some() && self.paint_invalidation != PaintInvalidation::Full
        {
            self.mark_subtree_paint_dirty(id);
            self.mark_partial_paint_damage();
        } else {
            self.discard_retained_paint();
        }
    }

    /// Invalidates retained paint output inside an explicit logical region.
    ///
    /// The caller owns the region's correctness: it must cover every pixel the
    /// change can touch, including shadow and glow overhang, the old placement
    /// of anything that moved, and translucent content that depends on the
    /// background. When in doubt, use [`Self::invalidate_paint`], which is
    /// always correct. Empty rectangles are ignored.
    pub fn invalidate_rect(&mut self, rect: Rect) {
        if rect.is_empty() {
            return;
        }
        self.damage_rect(rect);
        if self.cached_display_list.is_some() && self.paint_invalidation != PaintInvalidation::Full
        {
            self.mark_rect_paint_dirty(self.root, rect);
            let overlay_count = self.overlay_roots.len();
            for index in 0..overlay_count {
                let overlay = self.overlay_roots[index];
                self.mark_rect_paint_dirty(overlay, rect);
            }
            self.mark_partial_paint_damage();
        } else {
            self.discard_retained_paint();
        }
    }

    fn discard_retained_paint(&mut self) {
        self.cached_display_list = None;
        self.cached_tree_command_end = 0;
        self.paint_invalidation = PaintInvalidation::Full;
        self.has_self_dirty_nodes = false;
        self.paint_only_damage = true;
        self.redraw_requested = true;
        self.invalidate_semantics();
        // Appearance changes can move a roving tabindex (a radio group's
        // single tab stop follows its selection); the order rebuilds lazily
        // on the next tab-order query, never per frame.
        self.invalidate_focus_order();
    }

    fn mark_partial_paint_damage(&mut self) {
        self.paint_invalidation = self.paint_invalidation.merge(PaintInvalidation::Partial);
        self.paint_only_damage = true;
        self.redraw_requested = true;
        self.invalidate_semantics();
        self.invalidate_focus_order();
    }

    fn mark_subtree_paint_dirty(&mut self, id: WidgetId) {
        let Some(node) = self.node_mut(id) else {
            return;
        };
        node.paint_dirty.subtree_full = true;
        let mut current = id;
        while !self.is_overlay_root(current) {
            let Some(parent) = self.node(current).and_then(|node| node.parent) else {
                break;
            };
            let Some(parent_node) = self.node_mut(parent) else {
                break;
            };
            if parent_node.paint_dirty.has_dirty_descendant {
                break;
            }
            parent_node.paint_dirty.has_dirty_descendant = true;
            current = parent;
        }
    }

    fn mark_rect_paint_dirty(&mut self, id: WidgetId, rect: Rect) -> bool {
        let Some(node) = self.node(id) else {
            return false;
        };
        if !node.visible {
            return false;
        }
        let margin = EFFECT_DAMAGE_MARGIN.max(shadow_reach(node.max_subtree_elevation));
        if !node.subtree_bounds.is_empty()
            && inflate_rect(node.subtree_bounds, margin)
                .intersection(rect)
                .is_empty()
        {
            return false;
        }
        let self_hits = !node.bounds.is_empty()
            && !inflate_rect(node.bounds, margin)
                .intersection(rect)
                .is_empty();
        let child_count = node.children.len();
        let mut any_child = false;
        for index in 0..child_count {
            let child = self.node(id).expect("node is live").children[index];
            if self.is_overlay_root(child) {
                continue;
            }
            any_child |= self.mark_rect_paint_dirty(child, rect);
        }
        if self_hits || any_child {
            let node = self.node_mut(id).expect("node is live");
            if self_hits {
                node.paint_dirty.self_dirty = true;
            }
            if any_child {
                node.paint_dirty.has_dirty_descendant = true;
            }
            if self_hits {
                self.has_self_dirty_nodes = true;
            }
            return true;
        }
        false
    }

    fn damage_rect(&mut self, rect: Rect) {
        self.pending_damage.add(rect);
    }

    /// Returns the cached union of a node's bounds and its visible descendants'.
    fn subtree_bounds(&self, id: WidgetId) -> Option<Rect> {
        Some(self.node(id)?.subtree_bounds)
    }

    /// Refreshes cached `subtree_bounds` bottom-up after layout and overlay
    /// settlement complete.
    fn refresh_subtree_bounds(&mut self, id: WidgetId) -> Rect {
        let Some(node) = self.node(id) else {
            return Rect::ZERO;
        };
        let mut bounds = if node.visible {
            node.bounds
        } else {
            Rect::ZERO
        };
        let child_count = node.children.len();
        for index in 0..child_count {
            let child = self.node(id).expect("node is live").children[index];
            let child_bounds = self.refresh_subtree_bounds(child);
            bounds = union_non_empty(bounds, child_bounds);
        }
        if let Some(node) = self.node_mut(id) {
            node.subtree_bounds = bounds;
        }
        bounds
    }

    /// Watches `property` so each changed value invalidates retained paint.
    ///
    /// The property keeps a weak handle to this runtime's damage flag, so
    /// writes from application code or signal handlers wake the next
    /// [`Self::take_redraw_request`], [`Self::tick`], or [`Self::paint`]
    /// without an explicit invalidation call. Use [`Self::watch_layout`]
    /// when the value participates in layout.
    pub fn watch<T: Clone + PartialEq + 'static>(&self, property: &Property<T>) {
        property.watch(&self.property_damage, false);
    }

    /// Watches `property` so each changed value invalidates layout and paint.
    ///
    /// Use this for values a widget reads during [`Widget::layout`], such as
    /// content that changes an intrinsic size. The next [`Self::paint`]
    /// re-runs layout automatically when the retained layout was cleared.
    /// Layout damage implies paint damage, so this is also correct for a value
    /// that affects both geometry and appearance; use [`Self::watch`] only for
    /// paint-only values.
    pub fn watch_layout<T: Clone + PartialEq + 'static>(&self, property: &Property<T>) {
        property.watch(&self.property_damage, true);
    }

    /// Binds `target` to follow `source`, synchronizing the current value now.
    ///
    /// Damage scope is derived automatically:
    /// - If `target` is already registered by a mounted widget's
    ///   [`Widget::register_properties`], its declared `paint` vs `layout`
    ///   scope is preserved (so paint-only properties produce localized paint
    ///   damage and layout properties produce localized layout damage).
    /// - If `target` is unregistered (or not mounted yet), an automatic
    ///   fallback invalidates layout so geometry never silently goes stale in
    ///   release builds, and refines to the widget's declared scope once
    ///   mounted.
    ///
    /// Equal writes are silent, so chains and cycles of bindings converge
    /// instead of looping. Keep the binding alive exactly like a
    /// [`Subscription`](crate::Subscription). Prefer `bind` over
    /// [`Self::bind_layout`] unless forcing a layout upgrade on a property
    /// registered as paint-only.
    pub fn bind<T: Clone + PartialEq + 'static>(
        &self,
        target: &Property<T>,
        source: &Property<T>,
    ) -> Binding {
        target.watch_fallback_auto(&self.property_damage);
        target.set(source.get());
        let target = target.clone();
        Binding::new(source.changed().subscribe(move |value| {
            target.set(value.clone());
        }))
    }

    /// Binds `target` to follow `source`, explicitly forcing layout
    /// invalidation on each change.
    ///
    /// [`Self::bind`] already honors layout-registered properties and safely
    /// defaults unregistered properties to layout invalidation; use
    /// `bind_layout` only when forcing a layout upgrade on a property that a
    /// widget registered as paint-only.
    pub fn bind_layout<T: Clone + PartialEq + 'static>(
        &self,
        target: &Property<T>,
        source: &Property<T>,
    ) -> Binding {
        target.watch_fallback(&self.property_damage, true);
        target.set(source.get());
        let target = target.clone();
        Binding::new(source.changed().subscribe(move |value| {
            target.set(value.clone());
        }))
    }

    /// Keeps two properties equal in both directions.
    ///
    /// Sugar for two opposite one-way binds: `a` is first synchronized from
    /// `b` (so `b`'s current value wins at setup, exactly like
    /// [`Self::bind`]`(a, b)`), then each side follows every change of the
    /// other. There is no two-way magic underneath — equal writes are silent,
    /// so the cycle converges instead of looping, and a widget property that
    /// normalizes writes pulls the other side to the normalized value. User
    /// edits of a widget property flow back into application state without
    /// re-writing the widget, which keeps text carets stable.
    ///
    /// Keep the returned [`Binding`] alive like a [`Subscription`]; dropping it
    /// disconnects both directions. Use [`Self::bind_two_way_layout`] when
    /// either side participates in layout.
    pub fn bind_two_way<T: Clone + PartialEq + 'static>(
        &self,
        a: &Property<T>,
        b: &Property<T>,
    ) -> Binding {
        self.bind(a, b).merge(self.bind(b, a))
    }

    /// Two-way binding whose copies invalidate layout, for layout-read sides.
    ///
    /// This is [`Self::bind_two_way`] built from [`Self::bind_layout`] in both
    /// directions: every copied change clears the retained layout so the next
    /// paint re-measures the tree. Prefer it whenever either property is read
    /// or reconciled during layout, such as a text field's content.
    pub fn bind_two_way_layout<T: Clone + PartialEq + 'static>(
        &self,
        a: &Property<T>,
        b: &Property<T>,
    ) -> Binding {
        self.bind_layout(a, b).merge(self.bind_layout(b, a))
    }

    /// Derives a [`Property`] by mapping `source` through `f` and keeps the
    /// underlying subscription alive for the lifetime of this runtime.
    pub fn map<S: Clone + PartialEq + 'static, T: Clone + PartialEq + 'static>(
        &mut self,
        source: &Property<S>,
        f: impl Fn(&S) -> T + 'static,
    ) -> Property<T> {
        let (derived, subscription) = source.map(f);
        self.retain(subscription);
        derived
    }

    /// Derives a [`Property`] by combining `a` and `b` through `f` and keeps
    /// the underlying subscription alive for the lifetime of this runtime.
    pub fn combine<
        A: Clone + PartialEq + 'static,
        B: Clone + PartialEq + 'static,
        R: Clone + PartialEq + 'static,
    >(
        &mut self,
        a: &Property<A>,
        b: &Property<B>,
        f: impl Fn(&A, &B) -> R + 'static,
    ) -> Property<R> {
        let (derived, subscription) = a.combine(b, f);
        self.retain(subscription);
        derived
    }

    /// Keeps a [`Subscription`], [`Binding`], or [`SubscriptionGroup`] alive
    /// for the lifetime of this runtime.
    ///
    /// Use this for application-wide handles instead of storing `_bindings` and
    /// `_subscriptions` fields alongside the runtime. For handles tied to a
    /// dynamic subtree, prefer [`Self::retain_for`] so they disconnect
    /// automatically when [`Self::remove_subtree`] removes that widget.
    pub fn retain(&mut self, handle: impl Into<Subscription>) {
        self.retained.push(handle);
    }

    /// Keeps a [`Subscription`], [`Binding`], or [`SubscriptionGroup`] alive
    /// for as long as `node` remains in the tree.
    ///
    /// The handle disconnects automatically when `node` (or any ancestor) is
    /// removed with [`Self::remove_subtree`], or when the runtime is dropped.
    /// Moving `node` with [`Self::move_child`] keeps the handle alive.
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::InvalidWidgetId`] when `node` is stale.
    pub fn retain_for(
        &mut self,
        node: WidgetId,
        handle: impl Into<Subscription>,
    ) -> Result<(), UiRuntimeError> {
        let node = self.node_mut(node).ok_or(UiRuntimeError::InvalidWidgetId)?;
        node.retained
            .get_or_insert_with(|| Box::new(SubscriptionGroup::new()))
            .push(handle);
        Ok(())
    }

    fn drain_property_damage(&mut self) {
        let layout = self.property_damage.take_layout();
        let paint = self.property_damage.take_paint();
        let layout_targets = self.property_damage.take_layout_targets();
        let paint_targets = self.property_damage.take_paint_targets();
        let has_stylesheet = self.environment.stylesheet().is_some();

        if layout {
            if has_stylesheet {
                // Bound properties can toggle widget accessibility states
                // (`:disabled`, `:checked`, `:selected`) that feed DSS selectors.
                self.mark_all_styles_dirty();
            }
            self.invalidate_layout();
            return;
        }

        for raw in layout_targets {
            let id = target_to_widget_id(raw);
            if self.node(id).is_none() {
                continue;
            }
            if has_stylesheet {
                self.mark_style_dirty(id);
                self.mark_children_style_dirty(id);
            }
            self.track_if_animating(id);
            self.invalidate_layout_for(id);
        }

        if paint {
            if has_stylesheet {
                self.mark_all_styles_dirty();
            }
            self.invalidate_paint();
            return;
        }

        for raw in paint_targets {
            let id = target_to_widget_id(raw);
            if self.node(id).is_none() {
                continue;
            }
            if has_stylesheet {
                self.mark_style_dirty(id);
                self.mark_children_style_dirty(id);
            }
            if self.floating_painters.contains(&id) {
                self.invalidate_paint();
            } else {
                self.invalidate_paint_for(id);
            }
        }
    }

    /// Flushes widget-queued deferred deliveries at a frame boundary, outside
    /// display-list recording. Only the maintained animating set is visited:
    /// widgets with pending delivery keep `is_animating` true by contract.
    fn deliver_deferred_widgets(&mut self) {
        if self.animating_widgets.is_empty() {
            return;
        }
        let ids = self.animating_widgets.clone();
        for id in ids {
            let Some(node) = self.node_mut(id) else {
                continue;
            };
            let Some(widget) = node.widget.as_deref_mut() else {
                continue;
            };
            widget.deliver_deferred();
        }
    }

    /// Advances hover, press, focus, and widget-owned animations by `delta`.
    ///
    /// [`Self::paint`] calls this automatically with the wall-clock time since
    /// the previous frame. Call it directly to drive deterministic animation in
    /// tests or custom render loops.
    pub fn advance_animations(&mut self, delta: Duration) {
        self.last_animation_tick = Instant::now();
        self.advance_animations_with(delta, false);
    }

    /// Immediately completes every pending interaction transition.
    ///
    /// This is useful for tests, screenshots, and applications that switch to a
    /// reduced-motion mode while a transition is in flight.
    pub fn settle_animations(&mut self) {
        self.advance_animations_with(Duration::ZERO, true);
        self.deliver_deferred_widgets();
        self.drain_property_damage();
    }

    /// Records whether the native window can present pixels.
    ///
    /// Platform adapters report the value from `WindowPresentation`. When the
    /// window is minimized, hidden, or fully occluded, [`Self::next_frame_in`]
    /// stops scheduling visual frames and [`Self::tick`] advances only the work
    /// that must continue in the background. Restoring the window invalidates
    /// paint so the first presented frame is complete.
    pub fn set_presented(&mut self, presented: bool) {
        if self.presented == presented {
            return;
        }
        self.presented = presented;
        self.last_animation_tick = Instant::now();
        if presented {
            self.mark_full_damage();
            self.discard_retained_paint();
        } else {
            self.redraw_requested = false;
        }
    }

    /// Returns whether the runtime currently expects its window to present.
    #[must_use]
    pub const fn is_presented(&self) -> bool {
        self.presented
    }

    /// Advances time without building a display list.
    ///
    /// Return `true` from
    /// `WindowApplication::tick` when this reports that a repaint is needed
    /// after the window becomes visible again.
    pub fn tick(&mut self, delta: Duration) -> bool {
        self.drain_property_damage();
        self.advance_animations(delta);
        self.deliver_deferred_widgets();
        self.drain_property_damage();
        self.redraw_requested || self.animating
    }

    /// Returns how long to wait before painting the next animation frame.
    ///
    /// Platform adapters should schedule a redraw after this delay when it is
    /// `Some`. The result becomes `None` once every transition has settled and
    /// no widget reports live animation through [`Widget::is_animating`].
    /// A live loop that contributes no pixels — scrolled offscreen, clipped
    /// away, collapsed, or under a modal scrim — does not schedule frames
    /// unless the widget opts in through [`Widget::advances_while_hidden`].
    /// Continuous animations keep the standard frame cadence; a widget that
    /// changes only at discrete moments reports its wait through
    /// [`Widget::next_animation_change_in`] and sleeps until then, so a
    /// blinking caret schedules one frame per blink instead of a full loop.
    /// When animation is disabled while a transition is in flight, this returns
    /// `Some(Duration::ZERO)` so the next paint can snap it to its target.
    #[must_use]
    pub fn next_frame_in(&self) -> Option<Duration> {
        if !self.presented {
            // Visual transitions freeze while the window is hidden. Only
            // widgets that keep a media clock alive need a low-frequency tick.
            return self
                .background_animating()
                .then_some(BACKGROUND_FRAME_INTERVAL);
        }
        let widget_delay = self.widget_frame_delay();
        let modal = self.modal_overlay();
        let theme_duration = self.environment.theme().animation_duration();
        let mut timed_transition = false;
        let transition_animating = self.transition_active.iter().any(|id| {
            self.node(*id).is_some_and(|node| {
                let animating = node.transition.is_animating(self.transition_targets(*id))
                    && self.animation_visible(*id, modal);
                timed_transition |=
                    animating && !transition_duration(&node.style, theme_duration).is_zero();
                animating
            })
        });
        let style_motion_animating = self.style_motion_active.iter().any(|id| {
            self.node(*id).is_some_and(|node| {
                node.style_motion
                    .as_deref()
                    .is_some_and(NodeStyleMotion::is_animating)
                    && self.animation_visible(*id, modal)
            })
        });
        let any_transition = transition_animating || style_motion_animating;
        if let Some(delay) = widget_delay {
            // Media playback runs on a steady frame cadence regardless of the
            // reduced-motion setting used for interaction transitions. A
            // discrete animation waits for its next change unless a transition
            // needs frames sooner.
            return Some(if any_transition {
                delay.min(ANIMATION_FRAME_INTERVAL)
            } else {
                delay
            });
        }
        if !any_transition {
            return None;
        }
        // A zero theme duration snaps every transition that relies on it;
        // only a node that declares its own DSS `transition` or `animation`
        // keeps moving.
        if !self.environment.animations_enabled()
            || (theme_duration.is_zero() && !timed_transition && !style_motion_animating)
        {
            // Schedule one frame so the next paint snaps every transition to
            // its target instead of leaving a half-faded control on screen.
            return Some(Duration::ZERO);
        }
        Some(ANIMATION_FRAME_INTERVAL)
    }

    /// The shortest wait any animating widget needs before its next frame.
    ///
    /// Steady frames consult the maintained set; an idle tree or pending
    /// discovery forces one arena scan so a shared handle that started an
    /// animation without invalidating is still discovered. Continuous
    /// animations fall back to the standard frame interval; a discrete
    /// animation reports its own wait through
    /// [`Widget::next_animation_change_in`].
    fn widget_frame_delay(&self) -> Option<Duration> {
        let modal = self.modal_overlay();
        let mut delay: Option<Duration> = None;
        let mut any_animating = false;
        let mut consider = |widget: &dyn Widget, id: WidgetId| {
            if widget.is_animating() {
                any_animating = true;
                if widget.advances_while_hidden() || self.animation_visible(id, modal) {
                    let next = widget
                        .next_animation_change_in()
                        .unwrap_or(ANIMATION_FRAME_INTERVAL);
                    delay = Some(delay.map_or(next, |existing: Duration| existing.min(next)));
                }
            }
        };
        if self.animation_discovery_pending.get() || self.property_damage.has_global() {
            for (index, slot) in self.nodes.iter().enumerate() {
                let Some(node) = &slot.node else {
                    continue;
                };
                let Ok(index) = u32::try_from(index) else {
                    continue;
                };
                let id = WidgetId::new(index, slot.generation);
                let Some(widget) = node.widget.as_deref() else {
                    continue;
                };
                consider(widget, id);
            }
            if !any_animating {
                self.animation_discovery_pending.set(false);
            }
        } else {
            for id in &self.animating_widgets {
                if let Some(widget) = self.node(*id).and_then(|node| node.widget.as_deref()) {
                    consider(widget, *id);
                }
            }
            self.property_damage.for_each_target(|raw| {
                let id = target_to_widget_id(raw);
                if let Some(widget) = self.node(id).and_then(|node| node.widget.as_deref()) {
                    consider(widget, id);
                }
            });
        }
        delay
    }

    /// Whether a background clock keeps ticking while the window is hidden.
    fn background_animating(&self) -> bool {
        if self.animation_discovery_pending.get() || self.property_damage.has_global() {
            let mut any_animating = false;
            for slot in &self.nodes {
                let Some(widget) = slot.node.as_ref().and_then(|node| node.widget.as_deref())
                else {
                    continue;
                };
                if widget.is_animating() {
                    any_animating = true;
                    if widget.advances_while_hidden() {
                        return true;
                    }
                }
            }
            if !any_animating {
                self.animation_discovery_pending.set(false);
            }
            return false;
        }
        if self.animating_widgets.iter().any(|id| {
            self.node(*id)
                .and_then(|node| node.widget.as_deref())
                .is_some_and(|widget| widget.is_animating() && widget.advances_while_hidden())
        }) {
            return true;
        }
        let mut found = false;
        self.property_damage.for_each_target(|raw| {
            if found {
                return;
            }
            let id = target_to_widget_id(raw);
            if self
                .node(id)
                .and_then(|node| node.widget.as_deref())
                .is_some_and(|widget| widget.is_animating() && widget.advances_while_hidden())
            {
                found = true;
            }
        });
        found
    }

    /// Marks that external activity may have changed which widgets animate, so
    /// the next frame query or advance pass rediscovers them from the arena.
    fn note_animation_discovery(&self) {
        self.animation_discovery_pending.set(true);
    }

    fn track_animating_widget(&mut self, id: WidgetId) {
        if !self.animating_widgets.contains(&id) {
            self.animating_widgets.push(id);
        }
    }

    fn track_if_animating(&mut self, id: WidgetId) {
        let animating = self
            .node(id)
            .and_then(|node| node.widget.as_deref())
            .is_some_and(Widget::is_animating);
        if animating {
            self.track_animating_widget(id);
        }
    }

    /// Rebuilds the maintained animating set from the live arena and clears the
    /// discovery flag.
    fn rebuild_animating_widgets(&mut self) {
        self.animating_widgets.clear();
        for slot_index in 0..self.nodes.len() {
            let Ok(index) = u32::try_from(slot_index) else {
                continue;
            };
            let id = WidgetId::new(index, self.nodes[slot_index].generation);
            if self
                .node(id)
                .and_then(|node| node.widget.as_deref())
                .is_some_and(Widget::is_animating)
            {
                self.animating_widgets.push(id);
            }
        }
        self.animation_discovery_pending.set(false);
    }

    fn begin_animation(&mut self) {
        if !self.animating {
            self.last_animation_tick = Instant::now();
            self.animating = true;
        }
    }

    /// Marks a node's interaction transition as in flight and wakes the
    /// animation clock. Called with both the old and new owner whenever hover,
    /// press, or focus changes so the node approaches its new target.
    fn wake_transition(&mut self, id: WidgetId) {
        if !self.transition_active.contains(&id) {
            self.transition_active.push(id);
        }
        self.begin_animation();
    }

    /// Refreshes the reverse hover index after the pointer→node map changes.
    fn refresh_hovered_nodes(&mut self) {
        self.hovered_nodes.clear();
        self.hovered_nodes.extend(self.hovered.values().copied());
    }

    fn transition_targets(&self, id: WidgetId) -> (f32, f32, f32) {
        let hover = self.hovered_nodes.contains(&id);
        let press = self.pressed == Some(id);
        let focus = self.focused == Some(id);
        (
            if hover { 1.0 } else { 0.0 },
            if press { 1.0 } else { 0.0 },
            if focus { 1.0 } else { 0.0 },
        )
    }

    fn advance_animations_with(&mut self, delta: Duration, settle: bool) {
        let theme_duration = self.environment.theme().animation_duration();
        // Visibility is resolved lazily, only for nodes that actually animate,
        // so a large mostly-static tree does not pay an ancestor walk per node.
        // The widget pass ticks a maintained animating set; a shared handle
        // (toast queue, media session) can start an animation without
        // invalidating, so external activity marks discovery pending and the
        // next pass rebuilds the set from the arena before ticking it.
        let (transitions, transitions_pending) =
            self.advance_transitions(delta, theme_duration, settle);
        let (style_motions, style_motions_pending) = self.advance_style_motions(delta, settle);
        let (widgets, widgets_animating) = self.advance_widget_animations(delta, settle);
        if transitions.changed || style_motions.changed || widgets.changed {
            if transitions.full || style_motions.full || widgets.full {
                self.mark_full_damage();
                self.cached_display_list = None;
                self.cached_tree_command_end = 0;
                self.paint_invalidation = PaintInvalidation::Full;
                self.has_self_dirty_nodes = false;
            } else {
                self.pending_damage.extend(&transitions.region);
                self.pending_damage.extend(&style_motions.region);
                self.pending_damage.extend(&widgets.region);
                if self.cached_display_list.is_some()
                    && self.paint_invalidation != PaintInvalidation::Full
                {
                    for id in transitions
                        .nodes
                        .into_iter()
                        .chain(style_motions.nodes)
                        .chain(widgets.nodes)
                    {
                        self.mark_subtree_paint_dirty(id);
                    }
                    self.paint_invalidation =
                        self.paint_invalidation.merge(PaintInvalidation::Partial);
                } else {
                    self.cached_display_list = None;
                    self.cached_tree_command_end = 0;
                    self.paint_invalidation = PaintInvalidation::Full;
                    self.has_self_dirty_nodes = false;
                }
            }
            self.paint_only_damage = true;
            self.redraw_requested = true;
        }
        self.animating = widgets_animating
            || (transitions_pending && transitions.changed)
            || (style_motions_pending && style_motions.changed);
    }

    /// Advances every in-flight DSS property transition (`opacity`,
    /// `elevation`, `backdrop-blur`, `transform`) and `@keyframes` animation.
    fn advance_style_motions(&mut self, delta: Duration, settle: bool) -> (AnimationDamage, bool) {
        let mut damage = AnimationDamage::default();
        let mut pending = false;
        let animations_enabled = self.environment.animations_enabled();
        let immediate = settle || !animations_enabled;
        if (delta.is_zero() && !immediate) || (!self.presented && !settle) {
            return (damage, pending);
        }
        let delta_ms = delta.as_secs_f32() * 1000.0;
        let modal = self.modal_overlay();
        let active = std::mem::take(&mut self.style_motion_active);
        for id in active {
            if self.node(id).is_none() {
                continue;
            }
            if !settle && !self.animation_visible(id, modal) {
                self.style_motion_active.push(id);
                continue;
            }
            let (changed, still_active, max_elev) = {
                let node = self.node_mut(id).expect("node is live");
                let mut changed = false;
                let mut max_elev = node.style.elevation.unwrap_or(0.0);
                if let Some(motion) = node.style_motion.as_deref_mut() {
                    if let Some(tr) = motion.opacity.as_mut() {
                        let (step_changed, done) = tr.advance(delta_ms, immediate);
                        changed |= step_changed;
                        if done {
                            motion.opacity = None;
                        }
                    }
                    if let Some(tr) = motion.elevation.as_mut() {
                        max_elev = max_elev.max(tr.from).max(tr.to);
                        let (step_changed, done) = tr.advance(delta_ms, immediate);
                        changed |= step_changed;
                        if done {
                            motion.elevation = None;
                        }
                    }
                    if let Some(tr) = motion.backdrop_blur.as_mut() {
                        let (step_changed, done) = tr.advance(delta_ms, immediate);
                        changed |= step_changed;
                        if done {
                            motion.backdrop_blur = None;
                        }
                    }
                    if let Some(tr) = motion.transform.as_mut() {
                        let (step_changed, done) = tr.advance(delta_ms, immediate);
                        changed |= step_changed;
                        if done {
                            motion.transform = None;
                        }
                    }
                    if let Some(kf) = motion.keyframes.as_mut() {
                        changed |= kf.advance(delta_ms, settle, animations_enabled, &node.style);
                        if let Some(e) = kf.sampled.as_ref().and_then(|s| s.elevation) {
                            max_elev = max_elev.max(e);
                        }
                    }
                    let still = motion.is_animating();
                    if motion.is_empty() {
                        node.style_motion = None;
                    }
                    (changed, still, max_elev)
                } else {
                    (false, false, max_elev)
                }
            };
            if still_active {
                pending = true;
                self.style_motion_active.push(id);
            }
            if changed {
                let margin = EFFECT_DAMAGE_MARGIN.max(shadow_reach(max_elev));
                match self.subtree_bounds(id) {
                    Some(bounds) if !bounds.is_empty() => {
                        damage.add_node(id, inflate_rect(bounds, margin));
                    }
                    _ => damage.add_full(),
                }
            }
        }
        (damage, pending)
    }

    /// Advances every in-flight interaction transition by `delta`.
    ///
    /// A node moves by the share of its own transition duration that `delta`
    /// covers, or of `theme_duration` when it declares none. The second item
    /// reports whether any transition still had a way to go, which keeps the
    /// animation clock awake for the node's next pass.
    #[allow(clippy::float_cmp)]
    fn advance_transitions(
        &mut self,
        delta: Duration,
        theme_duration: Duration,
        settle: bool,
    ) -> (AnimationDamage, bool) {
        let mut damage = AnimationDamage::default();
        let mut pending = false;
        let immediate = settle || !self.environment.animations_enabled();
        if (delta.is_zero() && !immediate) || (!self.presented && !settle) {
            return (damage, pending);
        }
        let focused = self.focused;
        let pressed = self.pressed;
        let modal = self.modal_overlay();
        let active = std::mem::take(&mut self.transition_active);
        for id in active {
            if self.node(id).is_none() {
                continue;
            }
            let hover = if self.hovered_nodes.contains(&id) {
                1.0
            } else {
                0.0
            };
            let press = if pressed == Some(id) { 1.0 } else { 0.0 };
            let focus = if focused == Some(id) { 1.0 } else { 0.0 };
            if !settle && !self.animation_visible(id, modal) {
                // Frozen offscreen: keep it pending until it is revealed.
                self.transition_active.push(id);
                continue;
            }
            let (changed, settled, stepped) = {
                let node = self.node_mut(id).expect("node is live");
                let step = if immediate {
                    1.0
                } else {
                    transition_step(delta, transition_duration(&node.style, theme_duration))
                };
                let mut changed = approach(&mut node.transition.hover, hover, step);
                changed |= approach(&mut node.transition.press, press, step);
                changed |= approach(&mut node.transition.focus, focus, step);
                let settled = node.transition.hover == hover
                    && node.transition.press == press
                    && node.transition.focus == focus;
                (changed, settled, step < 1.0)
            };
            pending |= stepped;
            if !settled {
                self.transition_active.push(id);
            }
            if changed {
                // A transition restyles the node and everything its state
                // cascades to, so damage the whole subtree plus the effect
                // margin. A node without bounds cannot be localized safely.
                match self.subtree_bounds(id) {
                    Some(bounds) if !bounds.is_empty() => {
                        damage.add_node(id, inflate_rect(bounds, EFFECT_DAMAGE_MARGIN));
                    }
                    _ => damage.add_full(),
                }
            }
        }
        (damage, pending)
    }

    fn advance_widget_animations(
        &mut self,
        delta: Duration,
        settle: bool,
    ) -> (AnimationDamage, bool) {
        if settle {
            // Settling must finalize every widget, including ones not currently
            // animating, so walk the whole arena once and refresh the set.
            let result = self.advance_all_widget_animations(delta, true);
            self.rebuild_animating_widgets();
            return result;
        }
        if self.animating_widgets.is_empty() || self.animation_discovery_pending.get() {
            // An idle tree or external activity needs a fresh discovery scan: a
            // shared handle (toast queue, media session) can start an animation
            // without invalidating. Steady animation ticks the maintained set
            // without walking the arena.
            let result = self.advance_all_widget_animations(delta, false);
            self.rebuild_animating_widgets();
            return result;
        }
        self.advance_animating_widgets(delta)
    }

    /// Ticks only the maintained animating set, skipping the arena-wide scan on
    /// steady frames. Frozen offscreen widgets stay in the set until revealed.
    fn advance_animating_widgets(&mut self, delta: Duration) -> (AnimationDamage, bool) {
        let mut damage = AnimationDamage::default();
        let mut widgets_animating = false;
        let presented = self.presented;
        let modal = self.modal_overlay();
        let active = std::mem::take(&mut self.animating_widgets);
        let mut kept = Vec::with_capacity(active.len());
        for id in active {
            let Some(node) = self.node(id) else {
                continue;
            };
            let Some(widget) = node.widget.as_deref() else {
                continue;
            };
            if !widget.is_animating() {
                // Settled since the last pass; drop it from the set.
                continue;
            }
            let advances_hidden = widget.advances_while_hidden();
            let local = widget.local_animation_damage();
            let bounds = node.bounds;
            if !advances_hidden && (!presented || !self.animation_visible(id, modal)) {
                // Frozen offscreen: keep it pending until it is revealed.
                kept.push(id);
                continue;
            }
            let Some(node) = self.node_mut(id) else {
                continue;
            };
            let Some(widget) = node.widget.as_deref_mut() else {
                continue;
            };
            if widget.advance_animation(delta, false) {
                if local && !bounds.is_empty() {
                    damage.add_node(id, inflate_rect(bounds, EFFECT_DAMAGE_MARGIN));
                } else {
                    damage.add_full();
                }
            }
            if widget.is_animating() {
                kept.push(id);
            }
            widgets_animating |= widget.is_animating();
        }
        self.animating_widgets = kept;
        (damage, widgets_animating)
    }

    /// Walks every live widget once. Used for settling and as the discovery
    /// reference; steady frames tick the maintained set instead.
    fn advance_all_widget_animations(
        &mut self,
        delta: Duration,
        settle: bool,
    ) -> (AnimationDamage, bool) {
        let mut damage = AnimationDamage::default();
        let mut widgets_animating = false;
        let presented = self.presented;
        let modal = self.modal_overlay();
        for slot_index in 0..self.nodes.len() {
            let Ok(index) = u32::try_from(slot_index) else {
                continue;
            };
            let id = WidgetId::new(index, self.nodes[slot_index].generation);
            let Some(node) = self.node(id) else {
                continue;
            };
            let Some(widget) = node.widget.as_deref() else {
                continue;
            };
            // Only animating widgets need the visibility walk and a tick; a
            // static widget costs a cheap is_animating call, nothing more.
            if !settle && !widget.is_animating() {
                continue;
            }
            let advances_hidden = widget.advances_while_hidden();
            let local = widget.local_animation_damage();
            let bounds = node.bounds;
            // Freeze purely visual animation when the window cannot present or
            // the widget contributes no pixels. Media and state clocks opt back
            // in through `advances_while_hidden`; `settle` completes everything.
            if !settle && !advances_hidden && (!presented || !self.animation_visible(id, modal)) {
                continue;
            }
            let Some(node) = self.node_mut(id) else {
                continue;
            };
            let Some(widget) = node.widget.as_deref_mut() else {
                continue;
            };
            if widget.advance_animation(delta, settle) {
                if local && !bounds.is_empty() {
                    damage.add_node(id, inflate_rect(bounds, EFFECT_DAMAGE_MARGIN));
                } else {
                    damage.add_full();
                }
            }
            widgets_animating |= widget.is_animating();
        }
        (damage, widgets_animating)
    }

    fn mark_full_damage(&mut self) {
        let Some(bounds) = self.node(self.root).map(|node| node.bounds) else {
            return;
        };
        self.damage_rect(bounds);
    }

    /// Returns the stable handle of the root node.
    #[must_use]
    pub const fn root(&self) -> WidgetId {
        self.root
    }

    /// Appends `child` to `parent` and returns its stable generational handle.
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::InvalidWidgetId`] when `parent` is stale.
    pub fn append_child(
        &mut self,
        parent: WidgetId,
        child: impl Widget + 'static,
    ) -> Result<WidgetId, UiRuntimeError> {
        if self.node(parent).is_none() {
            return Err(UiRuntimeError::InvalidWidgetId);
        }
        let id = self.insert_node(Box::new(child), Some(parent));
        self.node_mut(parent)
            .ok_or(UiRuntimeError::InvalidWidgetId)?
            .children
            .push(id);
        self.mark_children_style_dirty(parent);
        self.invalidate_layout();
        Ok(id)
    }

    /// Appends `child` to `parent` and returns a borrowed [`NodeScope`] handle
    /// for configuring the mounted widget inline.
    ///
    /// Bindings and subscriptions registered through the returned scope are
    /// tied to the mounted node's lifetime via [`Self::retain_for`].
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::InvalidWidgetId`] when `parent` is stale.
    pub fn mount<W: Widget + 'static>(
        &mut self,
        parent: WidgetId,
        child: W,
    ) -> Result<NodeScope<'_, W>, UiRuntimeError> {
        let id = self.append_child(parent, child)?;
        Ok(NodeScope {
            runtime: self,
            id,
            _marker: PhantomData,
        })
    }

    /// Appends `child` to `parent`, runs `configure` on its [`NodeScope`], and
    /// returns the new [`WidgetId`].
    ///
    /// This avoids extracting `Property` and `Signal` handles into temporary
    /// local variables before mounting, and automatically scopes any bindings
    /// or subscriptions created inside `configure` to the new node's lifetime.
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::InvalidWidgetId`] when `parent` is stale.
    pub fn append_with<W: Widget + 'static>(
        &mut self,
        parent: WidgetId,
        child: W,
        configure: impl FnOnce(&mut NodeScope<'_, W>),
    ) -> Result<WidgetId, UiRuntimeError> {
        let mut scope = self.mount(parent, child)?;
        configure(&mut scope);
        Ok(scope.id())
    }

    /// Inserts `child` into `parent` at `index` and returns its stable handle.
    ///
    /// `index` is clamped to the parent's child count, so `usize::MAX` appends
    /// exactly like [`Self::append_child`]. Existing children at or after
    /// `index` shift right and keep their handles; style resolution reads the
    /// refreshed positions on the next pass.
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::InvalidWidgetId`] when `parent` is stale.
    pub fn insert_child(
        &mut self,
        parent: WidgetId,
        index: usize,
        child: impl Widget + 'static,
    ) -> Result<WidgetId, UiRuntimeError> {
        if self.node(parent).is_none() {
            return Err(UiRuntimeError::InvalidWidgetId);
        }
        let id = self.insert_node(Box::new(child), Some(parent));
        let parent_node = self
            .node_mut(parent)
            .ok_or(UiRuntimeError::InvalidWidgetId)?;
        let index = index.min(parent_node.children.len());
        parent_node.children.insert(index, id);
        self.refresh_child_indices(parent);
        self.mark_children_style_dirty(parent);
        self.invalidate_layout();
        Ok(id)
    }

    /// Expands a gem into a fresh widget subtree under `parent`.
    ///
    /// This is the framework calling the gem: the stratagem's recipe runs
    /// once, appending ordinary widgets through the same arena as
    /// [`Self::append_child`], and returns the subtree root plus the
    /// per-instance output the recipe stored. After placement the subtree is
    /// indistinguishable from hand-built code; nothing stratagem-specific is
    /// retained per frame.
    ///
    /// `gem` accepts a [`Gem`] or a `&Stratagem` (which places an un-forked
    /// instance). Fork overrides are validated against the declared slots
    /// before the recipe runs.
    ///
    /// # Errors
    ///
    /// Returns [`StratagemError::Runtime`] when `parent` is stale or the
    /// recipe returns a root outside `parent`, [`StratagemError::UnknownSlot`]
    /// or [`StratagemError::SlotType`] for invalid forks or slot reads, and
    /// [`StratagemError::ExpansionTooDeep`] when nested expansion exceeds
    /// [`crate::MAX_EXPANSION_DEPTH`].
    pub fn place(
        &mut self,
        parent: WidgetId,
        gem: impl Into<Gem>,
    ) -> Result<PlacedGem, StratagemError> {
        gem.into().expand(self, parent)
    }

    /// Guards one gem expansion level; pairs with [`Self::end_gem_expansion`].
    pub(crate) fn begin_gem_expansion(&mut self) -> Result<(), StratagemError> {
        if self.gem_expansion_depth >= MAX_EXPANSION_DEPTH {
            return Err(StratagemError::ExpansionTooDeep);
        }
        self.gem_expansion_depth += 1;
        Ok(())
    }

    /// Releases one gem expansion level, including after a failed expansion.
    pub(crate) fn end_gem_expansion(&mut self) {
        self.gem_expansion_depth = self.gem_expansion_depth.saturating_sub(1);
    }

    /// Removes `node` and all of its descendants, invalidating their handles.
    ///
    /// The root cannot be removed.
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::InvalidWidgetId`] when `node` is stale or is
    /// the runtime root.
    pub fn remove_subtree(&mut self, node: WidgetId) -> Result<(), UiRuntimeError> {
        if node == self.root {
            return Err(UiRuntimeError::InvalidWidgetId);
        }
        if self.node(node).is_none() {
            return Err(UiRuntimeError::InvalidWidgetId);
        }
        let parent = self
            .node(node)
            .and_then(|node| node.parent)
            .ok_or(UiRuntimeError::InvalidWidgetId)?;
        self.node_mut(parent)
            .ok_or(UiRuntimeError::InvalidWidgetId)?
            .children
            .retain(|id| *id != node);
        // Retain shifts the survivors; refresh their stored positions so style
        // resolution keeps reading the correct child index.
        self.refresh_child_indices(parent);
        self.deallocate_subtree(node);
        self.mark_style_dirty(parent);
        self.mark_children_style_dirty(parent);
        self.invalidate_layout();
        Ok(())
    }

    /// Removes `node` and all of its descendants.
    ///
    /// This is an alias for [`Self::remove_subtree`]. Prefer that method when
    /// the fact that descendants are removed matters to the calling code.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::remove_subtree`].
    pub fn remove(&mut self, node: WidgetId) -> Result<(), UiRuntimeError> {
        self.remove_subtree(node)
    }

    /// Moves `node` and its whole subtree to `new_parent` at `index`.
    ///
    /// The subtree keeps its handles: every `WidgetId` inside it stays valid,
    /// focus on a moved widget is preserved, and bindings and watches keep
    /// working because they address properties, not tree positions. `index`
    /// is clamped to the new parent's child count and names the position in
    /// the final child list, so moving within one parent reorders: the node
    /// is detached first, then inserted. Both parents' remaining children
    /// keep their handles and get refreshed style positions.
    ///
    /// Overlay roots are runtime-managed floating surfaces and cannot be
    /// moved; move their owner instead, or close and reopen the overlay.
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::InvalidWidgetId`] when `node` or `new_parent`
    /// is stale or `node` is the root, and [`UiRuntimeError::InvalidMove`]
    /// when `node` is an overlay root, or when `new_parent` is `node` itself
    /// or one of its descendants (which would create a cycle).
    pub fn move_child(
        &mut self,
        node: WidgetId,
        new_parent: WidgetId,
        index: usize,
    ) -> Result<(), UiRuntimeError> {
        if node == self.root || self.node(node).is_none() || self.node(new_parent).is_none() {
            return Err(UiRuntimeError::InvalidWidgetId);
        }
        if self.overlay_roots.contains(&node) {
            return Err(UiRuntimeError::InvalidMove);
        }
        // Walking up from the destination catches both moving a node into
        // itself and moving it into its own subtree.
        let mut ancestor = Some(new_parent);
        while let Some(current) = ancestor {
            if current == node {
                return Err(UiRuntimeError::InvalidMove);
            }
            ancestor = self.node(current).and_then(|node| node.parent);
        }
        let old_parent = self
            .node(node)
            .and_then(|node| node.parent)
            .ok_or(UiRuntimeError::InvalidWidgetId)?;
        self.node_mut(old_parent)
            .ok_or(UiRuntimeError::InvalidWidgetId)?
            .children
            .retain(|id| *id != node);
        self.refresh_child_indices(old_parent);
        let new_parent_node = self
            .node_mut(new_parent)
            .ok_or(UiRuntimeError::InvalidWidgetId)?;
        let index = index.min(new_parent_node.children.len());
        new_parent_node.children.insert(index, node);
        if let Some(moved) = self.node_mut(node) {
            moved.parent = Some(new_parent);
        }
        self.refresh_child_indices(new_parent);
        self.mark_style_dirty(old_parent);
        self.mark_children_style_dirty(old_parent);
        if new_parent != old_parent {
            self.mark_style_dirty(new_parent);
            self.mark_children_style_dirty(new_parent);
        }
        self.invalidate_layout();
        Ok(())
    }

    /// Rewrites every direct child's stored position after an insert, removal,
    /// or move so style resolution reads `child_index` in O(1).
    fn refresh_child_indices(&mut self, parent: WidgetId) {
        let sibling_count = self.node(parent).map_or(0, |node| node.children.len());
        for index in 0..sibling_count {
            let child = self
                .node(parent)
                .and_then(|node| node.children.get(index).copied());
            if let Some(child) = child
                && let Some(node) = self.node_mut(child)
            {
                node.child_index = index;
            }
        }
    }

    /// Synchronizes the direct children of `parent` against `items` by stable
    /// key `K`.
    ///
    /// - Existing children whose keys are no longer in `items` are removed via
    ///   [`Self::remove_subtree`], automatically dropping any `retain_for`
    ///   bindings and subscriptions attached to them.
    /// - Existing children whose keys remain are kept in place (preserving
    ///   `WidgetId`, focus, hover, scroll, and local widget state) and moved
    ///   via [`Self::move_child`] only when their position changed.
    /// - New keys are mounted via `mount_fn(&mut ChildBuilder, item)`, which
    ///   returns the newly mounted child's [`WidgetId`].
    ///
    /// When `items` matches the previously synced keys in the same order, no
    /// nodes are created, removed, or moved, and layout is not invalidated.
    /// Duplicate keys in `items` keep only the first occurrence.
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::InvalidWidgetId`] when `parent` is stale.
    pub fn sync_children<T, K: Eq + std::hash::Hash + 'static>(
        &mut self,
        parent: WidgetId,
        items: impl IntoIterator<Item = T>,
        mut key_fn: impl FnMut(&T) -> K,
        mut mount_fn: impl FnMut(&mut ChildBuilder<'_>, T) -> WidgetId,
    ) -> Result<(), UiRuntimeError> {
        if self.node(parent).is_none() {
            return Err(UiRuntimeError::InvalidWidgetId);
        }

        // Collect unique keyed items in display order.
        let mut entries: Vec<(K, T)> = Vec::new();
        for item in items {
            let key = key_fn(&item);
            if !entries.iter().any(|(existing_key, _)| existing_key == &key) {
                entries.push((key, item));
            }
        }

        // Recover previously synced key map for `parent`, pruning any nodes
        // removed or reparented outside `sync_children`.
        let mut existing: HashMap<K, WidgetId> = self
            .sync_keys
            .remove(&parent)
            .and_then(|boxed| boxed.downcast::<HashMap<K, WidgetId>>().ok())
            .map(|boxed| *boxed)
            .unwrap_or_default();
        existing.retain(|_, id| self.parent(*id) == Some(parent));

        // Remove children whose keys disappeared.
        let mut stale_ids = Vec::new();
        existing.retain(|key, id| {
            let keep = entries.iter().any(|(desired_key, _)| desired_key == key);
            if !keep {
                stale_ids.push(*id);
            }
            keep
        });
        for id in stale_ids {
            let _ = self.remove_subtree(id);
        }

        // Reuse existing children and mount new ones.
        let mut desired_order = Vec::with_capacity(entries.len());
        let mut new_map: HashMap<K, WidgetId> = HashMap::with_capacity(entries.len());
        for (key, item) in entries {
            let id = if let Some(existing_id) = existing.remove(&key) {
                existing_id
            } else {
                let mut builder = ChildBuilder {
                    runtime: self,
                    parent,
                };
                mount_fn(&mut builder, item)
            };
            if self.parent(id) == Some(parent) {
                desired_order.push(id);
                new_map.insert(key, id);
            }
        }

        // Reconcile order in place, calling `move_child` only when needed so an
        // unchanged list triggers zero layout invalidations.
        for (target_index, &child_id) in desired_order.iter().enumerate() {
            let current_at_target = self
                .children(parent)
                .and_then(|children| children.get(target_index).copied());
            if current_at_target != Some(child_id) {
                self.move_child(child_id, parent, target_index)?;
            }
        }

        self.sync_keys.insert(parent, Box::new(new_map));
        Ok(())
    }

    /// Returns a node's parent, if its handle is live.
    #[must_use]
    pub fn parent(&self, node: WidgetId) -> Option<WidgetId> {
        self.node(node).and_then(|node| node.parent)
    }

    /// Returns direct child handles in display order, if `node` is live.
    #[must_use]
    pub fn children(&self, node: WidgetId) -> Option<&[WidgetId]> {
        self.node(node).map(|node| node.children.as_slice())
    }

    /// Returns the last absolute bounds assigned to a live node.
    #[must_use]
    pub fn bounds(&self, node: WidgetId) -> Option<Rect> {
        self.node(node).map(|node| node.bounds)
    }

    /// Returns the style most recently resolved for a live node.
    ///
    /// The style is refreshed before each layout pass and before each paint
    /// pass, so it reflects the node's current type/id/class metadata and the
    /// runtime-owned `:hover` and `:focus` states. The value is shared behind
    /// [`Arc`] with the retained node.
    #[must_use]
    pub fn computed_style(&self, node: WidgetId) -> Option<Arc<DssStyle>> {
        self.node(node).map(|node| Arc::clone(&node.style))
    }

    /// Returns the style target most recently resolved for a live node.
    #[must_use]
    pub fn style_target(&self, node: WidgetId) -> Option<&StyleTarget> {
        self.node(node).map(|node| &node.style_target)
    }

    /// Replaces the node's runtime classes, matched by `.class` selectors.
    ///
    /// Classes set here are additive with the widget's own target (including
    /// [`crate::Styled`] metadata): this call replaces only the runtime side.
    /// Duplicates are dropped, insertion order is kept, and an equal set —
    /// regardless of order — is a silent no-op. A change invalidates layout,
    /// because DSS rules may size widgets, and returns `true`.
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::InvalidWidgetId`] when `node` is stale.
    pub fn set_classes(
        &mut self,
        node: WidgetId,
        classes: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<bool, UiRuntimeError> {
        let mut next: Vec<String> = Vec::new();
        for class in classes {
            let class = class.into();
            if !next.contains(&class) {
                next.push(class);
            }
        }
        let retained = self.node_mut(node).ok_or(UiRuntimeError::InvalidWidgetId)?;
        let current = retained
            .style_overrides
            .as_ref()
            .map_or(&[][..], |overrides| overrides.classes.as_slice());
        if current.len() == next.len() && next.iter().all(|class| current.contains(class)) {
            return Ok(false);
        }
        if next.is_empty() {
            if let Some(overrides) = retained.style_overrides.as_deref_mut() {
                overrides.classes.clear();
            }
        } else {
            retained
                .style_overrides
                .get_or_insert_with(Box::default)
                .classes = next;
        }
        Self::prune_style_overrides(retained);
        self.mark_style_dirty(node);
        self.invalidate_layout_for(node);
        Ok(true)
    }

    /// Adds one runtime class matched by `.class` selectors.
    ///
    /// Adding a class the runtime side already carries is a silent no-op
    /// returning `false`; a real addition invalidates layout.
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::InvalidWidgetId`] when `node` is stale.
    pub fn add_class(
        &mut self,
        node: WidgetId,
        class: impl Into<String>,
    ) -> Result<bool, UiRuntimeError> {
        let class = class.into();
        let retained = self.node_mut(node).ok_or(UiRuntimeError::InvalidWidgetId)?;
        let overrides = retained.style_overrides.get_or_insert_with(Box::default);
        if overrides.classes.contains(&class) {
            return Ok(false);
        }
        overrides.classes.push(class);
        self.mark_style_dirty(node);
        self.invalidate_layout_for(node);
        Ok(true)
    }

    /// Removes one runtime class; widget-provided classes are untouched.
    ///
    /// Removing a class the runtime side does not carry is a silent no-op
    /// returning `false`; a real removal invalidates layout.
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::InvalidWidgetId`] when `node` is stale.
    pub fn remove_class(&mut self, node: WidgetId, class: &str) -> Result<bool, UiRuntimeError> {
        let retained = self.node_mut(node).ok_or(UiRuntimeError::InvalidWidgetId)?;
        let Some(overrides) = retained.style_overrides.as_deref_mut() else {
            return Ok(false);
        };
        let before = overrides.classes.len();
        overrides.classes.retain(|candidate| candidate != class);
        if overrides.classes.len() == before {
            return Ok(false);
        }
        Self::prune_style_overrides(retained);
        self.mark_style_dirty(node);
        self.invalidate_layout_for(node);
        Ok(true)
    }

    /// Overrides the node's id matched by `#id` selectors.
    ///
    /// `Some(id)` replaces the widget's own id (including a [`crate::Styled`]
    /// id) for style resolution; `None` clears the override and falls back to
    /// the widget's. An equal write is a silent no-op returning `false`.
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::InvalidWidgetId`] when `node` is stale.
    pub fn set_style_id(
        &mut self,
        node: WidgetId,
        id: Option<String>,
    ) -> Result<bool, UiRuntimeError> {
        let retained = self.node_mut(node).ok_or(UiRuntimeError::InvalidWidgetId)?;
        let same = retained
            .style_overrides
            .as_ref()
            .and_then(|overrides| overrides.id.as_ref())
            == id.as_ref();
        if same {
            return Ok(false);
        }
        if id.is_none() {
            if let Some(overrides) = retained.style_overrides.as_deref_mut() {
                overrides.id = None;
            }
        } else {
            retained.style_overrides.get_or_insert_with(Box::default).id = id;
        }
        Self::prune_style_overrides(retained);
        self.mark_style_dirty(node);
        self.invalidate_layout_for(node);
        Ok(true)
    }

    /// Activates or clears a pseudo-class state on the node.
    ///
    /// This is the "state → styling" channel for application states such as
    /// `PseudoClass::custom("invalid")`: while active, `:invalid` selectors
    /// match the node. Built-in states work too, but the runtime and widget
    /// accessibility metadata keep driving `:hover`, `:focus`, `:disabled`,
    /// `:checked`, and `:selected` automatically. An equal write is a silent
    /// no-op returning `false`; a change invalidates layout.
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::InvalidWidgetId`] when `node` is stale.
    pub fn set_state(
        &mut self,
        node: WidgetId,
        state: PseudoClass,
        active: bool,
    ) -> Result<bool, UiRuntimeError> {
        let retained = self.node_mut(node).ok_or(UiRuntimeError::InvalidWidgetId)?;
        if active {
            let overrides = retained.style_overrides.get_or_insert_with(Box::default);
            if overrides.states.contains(&state) {
                return Ok(false);
            }
            overrides.states.push(state);
        } else {
            let Some(overrides) = retained.style_overrides.as_deref_mut() else {
                return Ok(false);
            };
            let before = overrides.states.len();
            overrides.states.retain(|candidate| *candidate != state);
            if overrides.states.len() == before {
                return Ok(false);
            }
        }
        Self::prune_style_overrides(retained);
        self.mark_style_dirty(node);
        self.invalidate_layout_for(node);
        Ok(true)
    }

    /// Replaces the node's runtime style metadata in bulk.
    ///
    /// Only the target's metadata is kept — type name, id, classes, and
    /// states; child position and ancestry stay runtime-owned and are
    /// ignored. Singular fields replace the widget's values when present,
    /// classes and states merge additively, exactly like the granular
    /// setters. An equal override is a silent no-op returning `false`; a
    /// change invalidates layout. Passing an empty target clears every
    /// runtime override.
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::InvalidWidgetId`] when `node` is stale.
    pub fn set_style_target(
        &mut self,
        node: WidgetId,
        target: &StyleTarget,
    ) -> Result<bool, UiRuntimeError> {
        let next = StyleOverrides {
            type_name: target.type_name().map(str::to_owned),
            id: target.id().map(str::to_owned),
            classes: target.classes().to_vec(),
            states: target.states().to_vec(),
        };
        let retained = self.node_mut(node).ok_or(UiRuntimeError::InvalidWidgetId)?;
        if retained.style_overrides.as_deref() == Some(&next) {
            return Ok(false);
        }
        retained.style_overrides = if next.is_empty() {
            None
        } else {
            Some(Box::new(next))
        };
        self.mark_style_dirty(node);
        self.invalidate_layout_for(node);
        Ok(true)
    }

    /// Overrides the focus indicator for one node.
    ///
    /// The override wins over the DSS `focus-style` declaration, the widget's
    /// own [`Widget::focus_style`] opinion, and the theme default. An equal
    /// write is a silent no-op returning `false`; a change invalidates paint.
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::InvalidWidgetId`] when `node` is stale.
    pub fn set_focus_style(
        &mut self,
        node: WidgetId,
        style: FocusStyle,
    ) -> Result<bool, UiRuntimeError> {
        let retained = self.node_mut(node).ok_or(UiRuntimeError::InvalidWidgetId)?;
        if retained.focus_style == Some(style) {
            return Ok(false);
        }
        retained.focus_style = Some(style);
        self.invalidate_paint();
        Ok(true)
    }

    /// Removes a [`Self::set_focus_style`] override, returning the node to the
    /// DSS, widget, and theme cascade.
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::InvalidWidgetId`] when `node` is stale.
    pub fn clear_focus_style(&mut self, node: WidgetId) -> Result<bool, UiRuntimeError> {
        let retained = self.node_mut(node).ok_or(UiRuntimeError::InvalidWidgetId)?;
        if retained.focus_style.take().is_none() {
            return Ok(false);
        }
        self.invalidate_paint();
        Ok(true)
    }

    /// Returns the focus indicator resolved for a node.
    ///
    /// The cascade is: runtime override, DSS `focus-style`, the widget's
    /// [`Widget::focus_style`] opinion, then [`crate::Theme::focus_style`].
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::InvalidWidgetId`] when `node` is stale.
    pub fn focus_style(&self, node: WidgetId) -> Result<FocusStyle, UiRuntimeError> {
        let retained = self.node(node).ok_or(UiRuntimeError::InvalidWidgetId)?;
        Ok(self.resolved_focus_style(retained))
    }

    fn resolved_focus_style(&self, node: &Node) -> FocusStyle {
        node.focus_style
            .or(node.style.focus_style)
            .or_else(|| node.widget.as_deref().and_then(Widget::focus_style))
            .unwrap_or_else(|| self.environment.theme().focus_style())
    }

    /// Drops an override record once every field is empty again, so nodes
    /// nobody restyles carry no allocation.
    fn prune_style_overrides(retained: &mut Node) {
        if retained
            .style_overrides
            .as_ref()
            .is_some_and(|overrides| overrides.is_empty())
        {
            retained.style_overrides = None;
        }
    }

    /// Returns mutable access to a widget and invalidates the retained layout.
    pub fn widget_mut(&mut self, node: WidgetId) -> Option<&mut (dyn Widget + 'static)> {
        self.mark_style_dirty(node);
        self.invalidate_layout_for(node);
        self.node_mut(node)?
            .widget
            .as_deref_mut()
            .map(StoredWidget::as_widget_mut)
    }

    /// Returns a live node's widget downcast to `T`, without invalidating.
    ///
    /// Returns `None` when the handle is stale or the widget is not a `T`.
    /// Matches both the concrete mounted type (such as `Styled<Button>`) and
    /// the inner type forwarded by [`Widget::as_any`] (such as `Button`).
    pub fn widget_as<T: Widget + 'static>(&self, node: WidgetId) -> Option<&T> {
        let widget = self.node(node)?.widget.as_deref()?;
        widget
            .as_concrete_any()
            .downcast_ref::<T>()
            .or_else(|| widget.as_any().downcast_ref::<T>())
    }

    /// Returns mutable access to a live node's widget downcast to `T`.
    ///
    /// Like [`Self::widget_mut`], this invalidates the retained layout even
    /// when the handle is stale or the downcast fails, so a setter called
    /// through it always repaints. Returns `None` when the handle is stale or
    /// the widget is not a `T`; matches both the concrete mounted type and the
    /// inner type forwarded by [`Widget::as_any_mut`].
    pub fn widget_mut_as<T: Widget + 'static>(&mut self, node: WidgetId) -> Option<&mut T> {
        self.mark_style_dirty(node);
        self.invalidate_layout_for(node);
        let widget = self.node_mut(node)?.widget.as_deref_mut()?;
        if widget.as_concrete_any().is::<T>() {
            widget.as_concrete_any_mut().downcast_mut::<T>()
        } else {
            widget.as_any_mut().downcast_mut::<T>()
        }
    }

    /// Returns mutable access to the root widget and invalidates the retained layout.
    ///
    /// # Panics
    ///
    /// Panics only if the runtime's internally retained root node was corrupted.
    pub fn root_mut(&mut self) -> &mut (dyn Widget + 'static) {
        self.widget_mut(self.root)
            .expect("runtime root is always live")
    }

    /// Replaces the clipboard used by editable widgets and accessibility actions.
    ///
    /// Platform adapters provide an operating-system clipboard; headless runtimes
    /// keep the default in-memory clipboard so text editing remains testable.
    pub fn set_clipboard(&mut self, clipboard: impl Clipboard + 'static) {
        self.clipboard = Rc::new(RefCell::new(Box::new(clipboard)));
    }

    /// Returns the clipboard's current plain text, if any.
    ///
    /// This is the same clipboard editable widgets use, so application code
    /// can drive Cut/Copy/Paste commands (for example from a context menu)
    /// without an [`crate::EventContext`].
    pub fn read_clipboard(&self) -> Option<String> {
        self.clipboard.borrow_mut().read_text()
    }

    /// Replaces the clipboard's plain-text contents.
    pub fn write_clipboard(&mut self, text: &str) {
        self.clipboard.borrow_mut().write_text(text);
    }

    /// Sets a reporter that receives every runtime diagnostic.
    pub fn set_diagnostic_reporter(&mut self, reporter: impl DiagnosticReporter + 'static) {
        self.reporter = Some(Box::new(reporter));
    }

    /// Removes the external diagnostic reporter, if one is configured.
    pub fn clear_diagnostic_reporter(&mut self) {
        self.reporter = None;
    }

    /// Returns up to the 256 most recent diagnostics emitted by the runtime.
    ///
    /// Older diagnostics are discarded so a repeatedly failing application widget
    /// cannot make the runtime retain unbounded error messages. An external
    /// [`DiagnosticReporter`] still receives every emitted diagnostic.
    #[must_use]
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// Drains and returns diagnostics emitted by the runtime.
    #[must_use]
    pub fn take_diagnostics(&mut self) -> Vec<Diagnostic> {
        std::mem::take(&mut self.diagnostics)
    }

    /// Lays out the tree under tight constraints for `size`.
    ///
    /// Non-finite extents are floored to `0.0` so native window resize
    /// callbacks can pass a [`Size`] directly without manually building
    /// [`Constraints::tight`].
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::layout`].
    pub fn resize(&mut self, size: Size) -> Result<&LayoutResult, UiRuntimeError> {
        let finite = Size::new_clamped(
            if size.width().is_finite() {
                size.width()
            } else {
                0.0
            },
            if size.height().is_finite() {
                size.height()
            } else {
                0.0
            },
        );
        let constraints = Constraints::tight(finite).unwrap_or(Constraints::ZERO);
        self.layout(constraints)
    }

    /// Paints the tree into a fresh [`DisplayList`].
    ///
    /// Shorthand for allocating a [`DisplayList`], running [`Self::paint`] with
    /// a [`PaintContext`], and returning the list — the standard body of
    /// `WindowApplication::redraw`. If painting fails (for example, a widget
    /// panicked), the diagnostic is recorded as usual and whatever commands
    /// were recorded are returned.
    #[must_use]
    pub fn paint_display_list(&mut self) -> DisplayList {
        let mut display_list = DisplayList::new();
        let _ = self.paint(&mut PaintContext::new(&mut display_list));
        display_list
    }

    /// Lays out the retained tree and returns the computed root layout.
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::WidgetPanicked`] when widget code panics, or
    /// [`UiRuntimeError::InvalidLayout`] when a container positions an unknown,
    /// duplicate, or out-of-order child.
    pub fn layout(&mut self, constraints: Constraints) -> Result<&LayoutResult, UiRuntimeError> {
        self.drain_property_damage();
        let same_constraints = self.last_constraints == Some(constraints) && self.layout.is_some();
        if same_constraints && self.dirty_relayout_boundaries.is_empty() {
            self.stats.record_layout(Duration::ZERO, true);
            return self.layout.as_ref().ok_or(UiRuntimeError::InvalidLayout);
        }
        if same_constraints && !self.dirty_relayout_boundaries.is_empty() {
            return self.layout_dirty_boundaries();
        }
        self.dirty_relayout_boundaries.clear();
        self.invalidate_focus_order();
        self.invalidate_semantics();
        let force_all = std::mem::take(&mut self.all_layouts_dirty);
        if force_all || self.layout_pass == 0 {
            self.layout_pass = self.layout_pass.wrapping_add(1);
        }
        // Keep the previous stacking order: overlay roots register in tree
        // order during layout, but the layer must stay LIFO by open time so a
        // surface opened later paints and hit tests above earlier ones.
        let previous_roots = std::mem::take(&mut self.overlay_roots);
        self.viewport = viewport_for(constraints);
        let viewport_width = constraints
            .max()
            .width()
            .is_finite()
            .then_some(constraints.max().width());
        if self.environment.set_viewport_width(viewport_width) {
            self.mark_style_dirty(self.root);
            if let Some(node) = self.node_mut(self.root) {
                node.layout_dirty = true;
            }
        }
        for slot in &mut self.nodes {
            if let Some(node) = &mut slot.node {
                node.overlay = None;
                if force_all {
                    node.layout_dirty = true;
                }
            }
        }
        if !force_all {
            // Only the branch owning each previously open overlay needs to
            // re-run layout so it can re-register its overlay entry; clean
            // sibling subtrees keep their cached LayoutResult.
            for &overlay_id in &previous_roots {
                let mut current = Some(overlay_id);
                while let Some(id) = current {
                    let Some(node) = self.node_mut(id) else {
                        break;
                    };
                    node.layout_dirty = true;
                    current = node.parent;
                }
            }
        }
        let started = Instant::now();
        match catch_unwind(AssertUnwindSafe(|| {
            self.style_tree();
            self.layout_node(self.root, constraints, Point::ZERO)
        })) {
            Ok(Ok(layout)) => {
                let registered = std::mem::take(&mut self.overlay_roots);
                // Ancestors' `apply_layout` dragged every overlay subtree by its
                // flow offset after the overlay placed itself in absolute
                // coordinates. Re-anchor each root against the now-final owner
                // bounds so a modal centers in the window and a popover tracks
                // its anchor regardless of nesting or scroll.
                self.settle_overlay_positions(&registered);
                let root = self.root;
                self.refresh_subtree_bounds(root);
                let mut ordered: Vec<WidgetId> = previous_roots
                    .iter()
                    .copied()
                    .filter(|id| registered.contains(id))
                    .collect();
                for id in registered {
                    if !ordered.contains(&id) {
                        ordered.push(id);
                    }
                }
                let closed: Vec<WidgetId> = previous_roots
                    .into_iter()
                    .filter(|id| !ordered.contains(id))
                    .collect();
                self.overlay_roots = ordered;
                self.settle_closed_overlays(closed);
                self.layout = Some(layout);
                self.last_constraints = Some(constraints);
                self.cached_display_list = None;
                self.cached_tree_command_end = 0;
                self.paint_invalidation = PaintInvalidation::Full;
                self.has_self_dirty_nodes = false;
                self.paint_only_damage = false;
                self.redraw_requested = true;
                self.stats.record_layout(started.elapsed(), false);
                self.layout.as_ref().ok_or(UiRuntimeError::InvalidLayout)
            }
            Ok(Err(error)) => {
                self.clear_layout_state();
                self.stats.record_layout(started.elapsed(), false);
                Err(error)
            }
            Err(payload) => {
                self.clear_layout_state();
                self.report_panic("layout", payload);
                self.stats.record_layout(started.elapsed(), false);
                Err(UiRuntimeError::WidgetPanicked)
            }
        }
    }

    /// Lays out only the queued relayout boundaries whose sizes are fixed by
    /// tight parent-offered constraints, keeping `self.layout` and clean
    /// subtrees untouched.
    fn layout_dirty_boundaries(&mut self) -> Result<&LayoutResult, UiRuntimeError> {
        self.invalidate_focus_order();
        self.invalidate_semantics();
        let boundaries = std::mem::take(&mut self.dirty_relayout_boundaries);
        let started = Instant::now();
        let result = catch_unwind(AssertUnwindSafe(|| -> Result<(), UiRuntimeError> {
            self.style_tree();
            for boundary in boundaries {
                let Some((dirty, offered, origin)) = self.node(boundary).map(|node| {
                    (
                        node.layout_dirty || node.subtree_layout_dirty,
                        node.last_offered_constraints,
                        node.bounds.origin,
                    )
                }) else {
                    continue;
                };
                if !dirty {
                    continue;
                }
                let Some(offered) = offered else {
                    continue;
                };
                let _ = self.layout_node(boundary, offered, origin)?;
                self.refresh_subtree_bounds(boundary);
            }
            Ok(())
        }));
        match result {
            Ok(Ok(())) => {
                self.paint_only_damage = false;
                self.redraw_requested = true;
                self.stats.record_layout(started.elapsed(), false);
                self.layout.as_ref().ok_or(UiRuntimeError::InvalidLayout)
            }
            Ok(Err(error)) => {
                self.clear_layout_state();
                self.stats.record_layout(started.elapsed(), false);
                Err(error)
            }
            Err(payload) => {
                self.clear_layout_state();
                self.report_panic("layout", payload);
                self.stats.record_layout(started.elapsed(), false);
                Err(UiRuntimeError::WidgetPanicked)
            }
        }
    }

    /// Re-runs layout with the last constraints when invalidation discarded it.
    ///
    /// Agent bridges and headless tests call this after performing actions so
    /// semantic bounds reflect the new state without recording a paint pass.
    /// Does nothing while the layout is current or before the first layout.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::layout`] when a rebuild is needed.
    pub fn ensure_layout(&mut self) -> Result<(), UiRuntimeError> {
        if (self.layout.is_none() || !self.dirty_relayout_boundaries.is_empty())
            && let Some(constraints) = self.last_constraints
        {
            self.layout(constraints)?;
        }
        Ok(())
    }

    /// Returns the most recently computed root layout, if any.
    #[must_use]
    pub const fn last_layout(&self) -> Option<&LayoutResult> {
        self.layout.as_ref()
    }

    /// Clamps overlay measurement to the current viewport minus `margin`.
    fn overlay_constraints(&self, constraints: Constraints, margin: f32) -> Constraints {
        let Some(viewport) = self.viewport else {
            return constraints;
        };
        let margin = margin.max(0.0);
        let max = Size::new(
            (viewport.size.width() - margin * 2.0).max(0.0),
            (viewport.size.height() - margin * 2.0).max(0.0),
        )
        .unwrap_or(Size::ZERO);
        let min = constraints.min();
        let min = Size::new(min.width().min(max.width()), min.height().min(max.height()))
            .unwrap_or(Size::ZERO);
        Constraints::new(min, max).unwrap_or(constraints)
    }

    /// Returns the widget currently receiving keyboard input.
    #[must_use]
    pub const fn focused_widget(&self) -> Option<WidgetId> {
        self.focused
    }

    /// Returns the focused widget's IME caret area in window coordinates.
    ///
    /// Platform adapters forward this to the native window so the input-method
    /// candidate window opens next to the insertion point. Returns `None`
    /// when nothing focused reports a caret area through
    /// [`Widget::ime_cursor_area`].
    #[must_use]
    pub fn ime_cursor_area(&self) -> Option<Rect> {
        let node = self.node(self.focused?)?;
        let local = node.widget.as_ref()?.ime_cursor_area()?;
        Some(Rect::new(
            Point::new(
                node.bounds.origin.x + local.origin.x,
                node.bounds.origin.y + local.origin.y,
            ),
            local.size,
        ))
    }

    /// Moves keyboard focus to `node` when it accepts focus.
    ///
    /// Passing a stale handle or a widget that does not accept focus clears
    /// the current focus. This is the programmatic equivalent of clicking a
    /// control or invoking its accessibility `Focus` action.
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::InvalidWidgetId`] when `node` is stale.
    pub fn focus_widget(&mut self, node: WidgetId) -> Result<(), UiRuntimeError> {
        let Some(current) = self.node(node) else {
            return Err(UiRuntimeError::InvalidWidgetId);
        };
        if current.accepts_focus {
            self.set_focus(Some(node));
        } else {
            self.set_focus(None);
        }
        Ok(())
    }

    /// Removes keyboard focus from the retained tree.
    pub fn clear_focus(&mut self) {
        self.set_focus(None);
    }

    /// Returns the semantic snapshot of the currently laid-out tree.
    ///
    /// The tree includes roles, accessible names and values, states, actions,
    /// absolute bounds, and tab order for every visible widget. Assistive
    /// technology adapters publish [`SemanticTree::to_accesskit`] or consume
    /// the typed nodes directly.
    #[must_use]
    pub fn semantic_tree(&self) -> SemanticTree {
        self.cached_semantics().tree.clone()
    }

    /// Returns an AccessKit tree update for the current runtime state.
    #[must_use]
    pub fn accessibility_tree(&self) -> accesskit::TreeUpdate {
        self.cached_semantics().accesskit.clone()
    }

    /// Returns the cached snapshot, rebuilding it first when stale.
    fn cached_semantics(&self) -> std::cell::Ref<'_, SemanticCache> {
        self.refresh_semantics();
        std::cell::Ref::map(self.semantics.borrow(), |cache| {
            cache.as_ref().expect("semantics are cached")
        })
    }

    /// Rebuilds the semantic snapshot and its AccessKit conversion only when
    /// a tree, paint, or focus change marked the cache stale.
    fn refresh_semantics(&self) {
        let mut cache = self.semantics.borrow_mut();
        if cache.is_none() {
            let mut builder = SemanticsBuilder::new(self.focused);
            self.collect_semantics(self.root, None, None, &mut builder);
            let tree = builder.finish(Some(self.root));
            let accesskit = tree.to_accesskit();
            *cache = Some(SemanticCache { tree, accesskit });
        }
    }

    fn invalidate_semantics(&self) {
        *self.semantics.borrow_mut() = None;
    }

    /// Returns widget handles in sequential focus order.
    ///
    /// Widgets with positive tab indices come first in ascending order, then
    /// widgets with zero or no explicit index in tree order. Negative indices
    /// are omitted from sequential traversal.
    #[must_use]
    pub fn tab_order(&self) -> Vec<WidgetId> {
        self.focusable_nodes()
    }

    /// Performs an action requested by an assistive technology.
    ///
    /// Focus requests are handled by the runtime; the result reports whether
    /// focus actually landed on the target, so a disabled or non-focusable
    /// widget declines just like any other refused action. Other actions are
    /// offered to the target widget. A `Click` the widget declines is retried
    /// as `Select` when the widget declares [`AccessibilityActions::SELECT`]:
    /// AccessKit models selection through its default Click action. Synthetic
    /// child handles route to the owning widget's
    /// [`crate::Widget::accessibility_child_action`]. Returns whether the
    /// runtime or widget handled the action.
    pub fn perform_accessibility_action(
        &mut self,
        node: WidgetId,
        action: &AccessibilityAction,
    ) -> bool {
        if self.node(node).is_none() {
            return self.perform_synthetic_accessibility_action(node, action);
        }
        self.note_animation_discovery();
        if matches!(action, AccessibilityAction::Focus) {
            return self.focus_widget(node).is_ok() && self.focused == Some(node);
        }
        let handled = self
            .node_mut(node)
            .and_then(|node| node.widget.as_deref_mut())
            .is_some_and(|widget| {
                if widget.accessibility_action(action) {
                    return true;
                }
                matches!(action, AccessibilityAction::Click)
                    && widget
                        .accessibility()
                        .actions
                        .contains(AccessibilityActions::SELECT)
                    && widget.accessibility_action(&AccessibilityAction::Select)
            });
        if handled {
            self.invalidate_layout();
        }
        handled
    }

    /// Routes an action on a synthetic child node to its owning widget.
    fn perform_synthetic_accessibility_action(
        &mut self,
        node: WidgetId,
        action: &AccessibilityAction,
    ) -> bool {
        let owner = self.cached_semantics().tree.synthetic_owner(node);
        let Some((owner, ordinal)) = owner else {
            return false;
        };
        if self.node(owner).is_none() {
            return false;
        }
        self.note_animation_discovery();
        if matches!(action, AccessibilityAction::Focus) {
            // Synthetic items never take focus themselves; their owner does.
            return self.focus_widget(owner).is_ok() && self.focused == Some(owner);
        }
        let handled = self
            .node_mut(owner)
            .and_then(|node| node.widget.as_deref_mut())
            .is_some_and(|widget| widget.accessibility_child_action(ordinal, action));
        if handled {
            self.invalidate_layout();
        }
        handled
    }

    fn collect_semantics(
        &self,
        id: WidgetId,
        parent: Option<WidgetId>,
        description_hint: Option<&str>,
        builder: &mut SemanticsBuilder,
    ) {
        let Some(node) = self.node(id) else {
            return;
        };
        if !node.visible {
            return;
        }
        let Some(widget) = node.widget.as_ref() else {
            return;
        };
        let mut accessibility = widget.accessibility();
        if accessibility.description.is_none()
            && let Some(hint) = description_hint
        {
            accessibility.description = Some(hint.to_owned());
        }
        if accessibility.label.is_none() && node.accepts_focus {
            // A control whose label is a child widget (a button with a Text
            // child) takes the child text as its accessible name.
            let mut name = String::new();
            self.collect_label_text(id, &mut name);
            if !name.is_empty() {
                accessibility.label = Some(name);
            }
        }
        if accessibility.role == AccessibilityRole::GenericContainer
            && accessibility.label.is_none()
            && accessibility.value.is_none()
            && node.children.is_empty()
        {
            // Empty structural leaves add noise to platform trees.
            return;
        }
        // A Tooltip wrapper describes its anchor: the hint becomes the
        // anchor's accessible description whether or not the bubble shows.
        let tooltip_hint = if accessibility.role == AccessibilityRole::Tooltip {
            accessibility.label.clone()
        } else {
            None
        };
        let hint = tooltip_hint.as_deref().or(description_hint);
        if accessibility.hidden {
            // A hidden wrapper (a decorative surface, an idle tooltip bubble)
            // still owns real children: keep them under the wrapper's parent.
            for child in &node.children {
                self.collect_semantics(*child, parent, hint, builder);
            }
            return;
        }
        if node.accepts_focus {
            accessibility.states |= AccessibilityState::FOCUSABLE;
        }
        if accessibility.tab_index.is_none() {
            accessibility.tab_index = widget.tab_index();
        }
        if accessibility.actions.contains(AccessibilityActions::CLICK)
            || accessibility.actions.contains(AccessibilityActions::TOGGLE)
        {
            accessibility.actions |= AccessibilityActions::FOCUS;
        }
        builder.push(id, parent, node.bounds, accessibility);
        for child in &node.children {
            self.collect_semantics(*child, Some(id), hint, builder);
        }
        for (ordinal, child) in widget.accessibility_children().into_iter().enumerate() {
            builder.push_synthetic(id, node.bounds, ordinal, child);
        }
    }

    /// Concatenates the displayed text of visible non-focusable descendants
    /// in tree order. Focusable subtrees keep their text for their own name.
    fn collect_label_text(&self, id: WidgetId, name: &mut String) {
        let Some(node) = self.node(id) else {
            return;
        };
        for child in &node.children {
            let Some(child_node) = self.node(*child) else {
                continue;
            };
            if !child_node.visible || child_node.accepts_focus {
                continue;
            }
            if let Some(widget) = child_node.widget.as_ref()
                && let Some(text) = widget.accessible_text()
            {
                if !name.is_empty() {
                    name.push(' ');
                }
                name.push_str(&text);
            }
            self.collect_label_text(*child, name);
        }
    }

    /// Returns the widget currently capturing `pointer_id`, if any.
    #[must_use]
    pub fn pointer_capture(&self, pointer_id: PointerId) -> Option<WidgetId> {
        self.pointer_capture.get(&pointer_id).copied()
    }

    /// Removes a previously registered keyboard command.
    ///
    /// Returns `true` if a matching command registration was removed.
    pub fn unregister_command(&mut self, command: &KeyboardCommand) -> bool {
        let before = self.commands.len();
        self.commands
            .retain(|existing| !existing.same_command(command));
        self.commands.len() != before
    }

    /// Removes all registered keyboard commands.
    pub fn clear_commands(&mut self) {
        self.commands.clear();
    }

    /// Removes the damage watch installed by [`Self::watch`] or
    /// [`Self::watch_layout`] for `property`.
    pub fn unwatch<T: Clone + PartialEq + 'static>(&self, property: &Property<T>) -> bool {
        property.unwatch(&self.property_damage)
    }

    /// Translates `point` from `node`'s local coordinates to window coordinates.
    #[must_use]
    pub fn local_to_window(&self, node: WidgetId, point: Point) -> Option<Point> {
        let origin = self.node(node)?.bounds.origin;
        Some(Point::new(point.x + origin.x, point.y + origin.y))
    }

    /// Translates `point` from window coordinates to `node`'s local coordinates.
    #[must_use]
    pub fn window_to_local(&self, node: WidgetId, point: Point) -> Option<Point> {
        let origin = self.node(node)?.bounds.origin;
        Some(Point::new(point.x - origin.x, point.y - origin.y))
    }

    /// Scrolls any scrollable ancestors of `id` so the node's bounds become visible.
    ///
    /// Returns `true` if at least one ancestor changed its scroll offset.
    pub fn ensure_visible(&mut self, id: WidgetId) -> bool {
        let Some(child_bounds) = self.bounds(id) else {
            return false;
        };
        let mut ancestors = Vec::new();
        let mut current = self.node(id).and_then(|node| node.parent);
        while let Some(ancestor) = current {
            ancestors.push(ancestor);
            current = self.node(ancestor).and_then(|node| node.parent);
        }
        let mut scrolled = false;
        for ancestor in ancestors {
            let Some(container_bounds) = self.bounds(ancestor) else {
                continue;
            };
            let Some(mut widget) = self.node_mut(ancestor).and_then(|node| node.widget.take())
            else {
                continue;
            };
            let changed = catch_unwind(AssertUnwindSafe(|| {
                widget.scroll_into_view(child_bounds, container_bounds)
            }));
            if let Some(node) = self.node_mut(ancestor) {
                node.widget = Some(widget);
            }
            match changed {
                Ok(true) => scrolled = true,
                Ok(false) => {}
                Err(payload) => self.report_panic("scroll_into_view", payload),
            }
        }
        if scrolled {
            self.invalidate_layout();
        }
        scrolled
    }

    /// Registers an application keyboard command.
    pub fn register_command(&mut self, command: KeyboardCommand) {
        self.commands.push(command);
    }

    /// Returns whether a handler, property update, or invalidation requires
    /// repainting a new frame.
    ///
    /// Drains any pending property damage so direct writes to watched or
    /// mounted widget properties are reflected immediately. Unlike
    /// [`Self::take_redraw_request`], this does not clear the dirty state —
    /// [`Self::paint`] / [`Self::paint_display_list`] clears it once the frame
    /// is recorded.
    pub fn needs_redraw(&mut self) -> bool {
        self.drain_property_damage();
        self.redraw_requested
            || self.cached_display_list.is_none()
            || self.paint_invalidation != PaintInvalidation::Clean
            || self.layout.is_none()
            || !self.dirty_relayout_boundaries.is_empty()
    }

    /// Returns the most recently laid-out root viewport size, or `None` before
    /// the first [`Self::layout`] / [`Self::resize`].
    #[must_use]
    pub fn viewport_size(&self) -> Option<Size> {
        self.layout.as_ref().map(LayoutResult::size)
    }

    /// Returns whether any widget currently holds pointer capture (for example
    /// during a slider drag or window-decoration resize).
    #[must_use]
    pub fn has_pointer_capture(&self) -> bool {
        !self.pointer_capture.is_empty()
    }

    /// Returns whether a modal overlay is currently open (capturing pointer
    /// and keyboard input for the shell layer).
    #[must_use]
    pub fn has_modal_overlay(&self) -> bool {
        self.modal_overlay().is_some()
    }

    /// Returns whether a handler requested another frame since the last call.
    pub fn take_redraw_request(&mut self) -> bool {
        self.drain_property_damage();
        std::mem::replace(&mut self.redraw_requested, false)
    }

    /// Drains native window operations requested by widgets.
    ///
    /// Host applications translate these intents into their platform adapter's
    /// window actions. The vector preserves request order.
    #[must_use]
    pub fn take_window_commands(&mut self) -> Vec<WindowCommand> {
        std::mem::take(&mut self.window_commands)
    }

    /// Records paint operations for the retained tree.
    ///
    /// # Errors
    ///
    /// Returns [`UiRuntimeError::WidgetPanicked`] when widget paint code panics.
    pub fn paint(&mut self, context: &mut PaintContext<'_>) -> Result<(), UiRuntimeError> {
        // Deferred deliveries flush at the frame boundary before animations
        // advance or the display list is recorded, so listener-driven property
        // writes are drained into this frame's invalidation below.
        self.deliver_deferred_widgets();
        self.drain_property_damage();
        if (self.layout.is_none() || !self.dirty_relayout_boundaries.is_empty())
            && let Some(constraints) = self.last_constraints
        {
            self.layout(constraints)?;
        }
        if self.layout.is_none() {
            return Ok(());
        }
        let now = Instant::now();
        let delta = now.saturating_duration_since(self.last_animation_tick);
        self.last_animation_tick = now;
        self.advance_animations(delta);
        // Widget-owned transitions may mark layout damage while advancing (an
        // overlay exit completing drops its panel). Drain again and re-lay out
        // so this frame records the settled tree, not a stale one.
        self.drain_property_damage();
        if (self.layout.is_none() || !self.dirty_relayout_boundaries.is_empty())
            && let Some(constraints) = self.last_constraints
        {
            self.layout(constraints)?;
        }
        let command_count_before = context.command_count();
        let started = Instant::now();
        if self.paint_invalidation == PaintInvalidation::Clean
            && let Some(cached) = &self.cached_display_list
        {
            context.append_display_list(cached);
            let command_count = context.command_count().saturating_sub(command_count_before);
            let display = cached.stats();
            let text_cache = self.environment.text_shaper().cache_stats();
            self.stats.record_paint(
                started.elapsed(),
                command_count,
                true,
                false,
                display,
                DamageRegion::EMPTY,
                text_cache,
            );
            return Ok(());
        }
        let partial = self.paint_invalidation == PaintInvalidation::Partial
            && self.cached_display_list.is_some();
        let mut patched = false;
        let recorded = if partial {
            self.paint_partial(&mut patched)
        } else {
            self.paint_full()
        };
        let result = match recorded {
            Ok(mut cached) => {
                // A paint-only frame claims the retained layout is still
                // honest. When the audit is on, verify that claim before
                // freezing the recording; a mismatch heals the frame and
                // reports the widget that broke the contract.
                let audited = if self.layout_audit && self.paint_only_damage {
                    self.audit_retained_layout(&cached)
                } else {
                    Ok(None)
                };
                match audited {
                    Ok(fresh) => {
                        if let Some(fresh) = fresh {
                            cached = fresh;
                            patched = false;
                        }
                        // Freeze once per dirty frame so every later retained
                        // frame hands the backend a shared handle instead of
                        // copying the whole command buffer.
                        cached.freeze();
                        context.append_display_list(&cached);
                        self.cached_display_list = Some(cached);
                        self.paint_invalidation = PaintInvalidation::Clean;
                        self.has_self_dirty_nodes = false;
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            Err(error) => {
                self.cached_display_list = None;
                self.cached_tree_command_end = 0;
                self.paint_invalidation = PaintInvalidation::Full;
                self.has_self_dirty_nodes = false;
                Err(error)
            }
        };
        let command_count = context.command_count().saturating_sub(command_count_before);
        let display = self
            .cached_display_list
            .as_ref()
            .map_or_else(DisplayListStats::default, DisplayList::stats);
        let damage = self.take_frame_damage();
        let text_cache = self.environment.text_shaper().cache_stats();
        self.stats.record_paint(
            started.elapsed(),
            command_count,
            false,
            patched,
            display,
            damage,
            text_cache,
        );
        result
    }

    fn take_frame_damage(&mut self) -> DamageRegion {
        let mut damage = std::mem::take(&mut self.pending_damage);
        if damage.is_empty()
            && let Some(bounds) = self
                .cached_display_list
                .as_ref()
                .and_then(DisplayList::bounds)
        {
            damage.add(bounds);
        }
        damage
    }

    fn paint_full(&mut self) -> Result<DisplayList, UiRuntimeError> {
        let mut cached = DisplayList::new();
        let root = self.root;
        match catch_unwind(AssertUnwindSafe(|| {
            self.style_tree();
            let mut paint = PaintContext::new(&mut cached);
            self.paint_node_full(root, &mut paint);
            let tree_end = paint.command_count();
            self.paint_overlay_layer(&mut paint);
            self.paint_floating(&mut paint);
            self.paint_focus_ring(&mut paint);
            self.paint_drag_preview(&mut paint);
            tree_end
        })) {
            Ok(tree_end) => {
                self.cached_tree_command_end = tree_end;
                Ok(cached)
            }
            Err(payload) => {
                self.report_panic("paint", payload);
                Err(UiRuntimeError::WidgetPanicked)
            }
        }
    }

    fn paint_partial(&mut self, patched: &mut bool) -> Result<DisplayList, UiRuntimeError> {
        let Some(mut previous) = self.cached_display_list.take() else {
            return self.paint_full();
        };
        let can_patch_in_place = !self.has_self_dirty_nodes
            && previous.is_unique()
            && self.overlay_roots.is_empty()
            && self.drag.is_none();
        let root = self.root;
        if can_patch_in_place {
            match catch_unwind(AssertUnwindSafe(|| {
                self.style_tree();
                self.try_patch_in_place(root, &mut previous)
            })) {
                Ok(true) => {
                    *patched = true;
                    return Ok(previous);
                }
                Ok(false) => {
                    // Command count changed or a focus ring / tail needed
                    // updating; fall through to the splicing partial pass.
                }
                Err(payload) => {
                    self.report_panic("paint", payload);
                    return Err(UiRuntimeError::WidgetPanicked);
                }
            }
        }
        let mut next = DisplayList::with_capacity(previous.len());
        match catch_unwind(AssertUnwindSafe(|| {
            if !can_patch_in_place {
                self.style_tree();
            }
            let prev_commands = previous.commands();
            let mut paint = PaintContext::new(&mut next);
            self.paint_node_partial(root, prev_commands, &mut paint);
            let tree_end = paint.command_count();
            self.paint_overlay_layer(&mut paint);
            self.paint_floating(&mut paint);
            self.paint_focus_ring(&mut paint);
            self.paint_drag_preview(&mut paint);
            tree_end
        })) {
            Ok(tree_end) => {
                self.cached_tree_command_end = tree_end;
                *patched = true;
                Ok(next)
            }
            Err(payload) => {
                self.report_panic("paint", payload);
                Err(UiRuntimeError::WidgetPanicked)
            }
        }
    }

    /// Patches dirty subtrees directly inside `target` when each dirty subtree
    /// produces the same number of commands as in the previous frame and the
    /// focus-ring tail (if any) keeps the same length.
    ///
    /// Returns `true` when every dirty subtree was patched in place and all
    /// dirty flags were cleared. Returns `false` if any subtree changed its
    /// command count, leaving remaining dirty flags intact so the caller can
    /// fall back to splicing a fresh `DisplayList`.
    fn try_patch_in_place(&mut self, id: WidgetId, target: &mut DisplayList) -> bool {
        let ok = self.try_patch_node_in_place(id, target);
        if !ok {
            return false;
        }
        // Re-record the floating + focus-ring tail in place; if its length
        // changed (e.g. a tooltip appeared/disappeared or focus moved), fall
        // back to splicing.
        let tail_range = self.cached_tree_command_end..target.len();
        let mut tail = DisplayList::new();
        {
            let mut paint = PaintContext::new(&mut tail);
            self.paint_floating(&mut paint);
            self.paint_focus_ring(&mut paint);
        }
        tail_range.len() == tail.len() && (tail.is_empty() || target.patch_range(tail_range, &tail))
    }

    fn try_patch_node_in_place(&mut self, id: WidgetId, target: &mut DisplayList) -> bool {
        let Some((visible, dirty)) = self.node(id).map(|node| (node.visible, node.paint_dirty))
        else {
            return true;
        };
        if !dirty.any() {
            return true;
        }
        if !visible {
            self.clear_paint_dirty_subtree(id);
            return true;
        }
        self.push_paint_range_shift(id);
        if dirty.subtree_full {
            let (start, end) = {
                let node = self.node(id).expect("node is live");
                (node.paint_start as usize, node.paint_end as usize)
            };
            let mut scratch = DisplayList::with_capacity(end.saturating_sub(start));
            {
                let mut paint = PaintContext::new(&mut scratch);
                self.paint_node_full(id, &mut paint);
            }
            if scratch.len() != end.saturating_sub(start)
                || !target.patch_range(start..end, &scratch)
            {
                // Restore this node's old range and `subtree_full` so the
                // splicing fallback sees consistent ranges and re-records it.
                if let Some(node) = self.node_mut(id) {
                    node.paint_start = u32::try_from(start).unwrap_or(u32::MAX);
                    node.paint_end = u32::try_from(end).unwrap_or(u32::MAX);
                    node.paint_range_shift = 0;
                    node.paint_dirty.subtree_full = true;
                }
                return false;
            }
            // `paint_node_full` recorded ranges starting at 0; shift this
            // subtree's recorded ranges back to `start`.
            let offset = i32::try_from(start).unwrap_or(0);
            if offset != 0
                && let Some(node) = self.node_mut(id)
            {
                node.paint_start = node.paint_start.wrapping_add_signed(offset);
                node.paint_end = node.paint_end.wrapping_add_signed(offset);
                node.paint_range_shift = node.paint_range_shift.wrapping_add(offset);
            }
            return true;
        }
        if dirty.has_dirty_descendant {
            let child_count = self.node(id).map_or(0, |node| node.children.len());
            for index in 0..child_count {
                let child = self.node(id).expect("node is live").children[index];
                if self.is_overlay_root(child) {
                    continue;
                }
                if !self.try_patch_node_in_place(child, target) {
                    return false;
                }
            }
            if let Some(node) = self.node_mut(id) {
                node.paint_dirty.has_dirty_descendant = false;
            }
        }
        true
    }

    fn clear_paint_dirty_subtree(&mut self, id: WidgetId) {
        let child_count = if let Some(node) = self.node_mut(id) {
            node.paint_dirty = PaintDirty::default();
            node.children.len()
        } else {
            return;
        };
        for index in 0..child_count {
            let child = self.node(id).expect("node is live").children[index];
            self.clear_paint_dirty_subtree(child);
        }
    }

    /// Pushes a deferred command-range shift down to direct children in O(deg).
    fn push_paint_range_shift(&mut self, id: WidgetId) {
        let (shift, child_count) = match self.node_mut(id) {
            Some(node) if node.paint_range_shift != 0 => {
                let shift = node.paint_range_shift;
                node.paint_range_shift = 0;
                (shift, node.children.len())
            }
            _ => return,
        };
        for index in 0..child_count {
            let child = self.node(id).expect("node is live").children[index];
            if self.is_overlay_root(child) {
                continue;
            }
            if let Some(child_node) = self.node_mut(child) {
                child_node.paint_start = child_node.paint_start.wrapping_add_signed(shift);
                child_node.paint_end = child_node.paint_end.wrapping_add_signed(shift);
                child_node.paint_range_shift = child_node.paint_range_shift.wrapping_add(shift);
            }
        }
    }

    /// Verifies a paint-only frame by re-laying out and re-recording paint.
    ///
    /// Returns `Ok(None)` when the retained layout was honest and the caller
    /// keeps the original recording, `Ok(Some(fresh))` when the audit found a
    /// desync and the fresh output must paint instead, and `Err` when the
    /// verification pass itself failed. The extra layout pass is real: it
    /// advances the pass counter and reconciles layout-read widget state, so
    /// a misdeclared property heals one frame early while the audit is on.
    fn audit_retained_layout(
        &mut self,
        retained: &DisplayList,
    ) -> Result<Option<DisplayList>, UiRuntimeError> {
        let Some(constraints) = self.last_constraints else {
            return Ok(None);
        };
        // Snapshot placement so a mismatch can name the widget that moved.
        let placement: Vec<(WidgetId, Rect, bool, i32)> = self
            .nodes
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| {
                let node = slot.node.as_ref()?;
                let id = WidgetId::new(u32::try_from(index).ok()?, slot.generation);
                Some((id, node.bounds, node.visible, node.paint_order))
            })
            .collect();
        self.layout = None;
        self.all_layouts_dirty = true;
        self.dirty_relayout_boundaries.clear();
        self.layout(constraints)?;
        let mut fresh = DisplayList::new();
        let root = self.root;
        match catch_unwind(AssertUnwindSafe(|| {
            self.style_tree();
            let mut paint = PaintContext::new(&mut fresh);
            self.paint_node_full(root, &mut paint);
            let tree_end = paint.command_count();
            self.paint_overlay_layer(&mut paint);
            self.paint_floating(&mut paint);
            self.paint_focus_ring(&mut paint);
            self.paint_drag_preview(&mut paint);
            tree_end
        })) {
            Ok(tree_end) => {
                self.cached_tree_command_end = tree_end;
            }
            Err(payload) => {
                self.report_panic("paint (layout audit)", payload);
                return Err(UiRuntimeError::WidgetPanicked);
            }
        }
        if fresh == *retained {
            return Ok(None);
        }
        let culprit = placement.iter().find(|(id, bounds, visible, order)| {
            self.node(*id).is_some_and(|node| {
                node.bounds != *bounds || node.visible != *visible || node.paint_order != *order
            })
        });
        let message = match culprit {
            Some((id, ..)) => {
                let name = self
                    .node(*id)
                    .and_then(|node| node.style_target.type_name())
                    .unwrap_or("widget");
                format!(
                    "layout audit: {name} (node {id:?}) changed placement after a paint-only \
                     invalidation; state read during layout must invalidate layout \
                     (PropertyRegistration::layout, watch_layout/bind_layout, or \
                     PropertyDamage::mark_layout from advance_animation)"
                )
            }
            None => String::from(
                "layout audit: paint output changed after re-layout with unchanged geometry; \
                 a layout-derived cache is stale (check the widget's layout memo key and \
                 property declarations)",
            ),
        };
        self.push_diagnostic(Diagnostic::error("drawen-ui", message));
        // The stale output may already have painted pixels: cover both the
        // discarded and the healed recording, including floating paint.
        match (retained.bounds(), fresh.bounds()) {
            (Some(stale), Some(healed)) => self.damage_rect(union_non_empty(stale, healed)),
            (Some(bounds), None) | (None, Some(bounds)) => self.damage_rect(bounds),
            (None, None) => self.mark_full_damage(),
        }
        Ok(Some(fresh))
    }

    /// Paints the overlay layer above the tree, scrim first for modal roots.
    ///
    /// The overlay stack only changes during layout, so painting walks it by
    /// index instead of snapshotting a copy; a panicking widget must not leave
    /// the runtime with a taken-away stack either.
    fn paint_overlay_layer(&self, paint: &mut PaintContext<'_>) {
        let mut overlay = 0;
        while overlay < self.overlay_roots.len() {
            let id = self.overlay_roots[overlay];
            overlay += 1;
            if !self.is_visible(id) {
                continue;
            }
            // The overlay host (Modal, Popover, Drawer) is the root's tree
            // parent; it drives enter and exit transitions, fading and
            // shifting the panel and the scrim together.
            let (opacity, transform) = self
                .node(id)
                .and_then(|node| node.parent)
                .and_then(|owner| self.node(owner))
                .map_or((1.0, Affine::IDENTITY), |node| {
                    let widget = node
                        .widget
                        .as_ref()
                        .expect("widget is present outside layout call");
                    (
                        widget.subtree_opacity(),
                        widget.subtree_transform(node.bounds),
                    )
                });
            if self
                .node(id)
                .is_some_and(|node| node.overlay.is_some_and(|record| record.modal))
                && let Some(viewport) = self.viewport
            {
                let scrim = self.environment.theme().scrim();
                let fade = opacity.clamp(0.0, 1.0);
                // Frost the content beneath the overlay before tinting it. The
                // blur composites with the overlay's fade so enter and exit
                // transitions match the scrim; the default radius records
                // nothing, leaving the plain fill byte-identical.
                let radius = self.environment.theme().backdrop_blur();
                if radius > 0.0 && fade > 0.0 {
                    if fade < 1.0 {
                        paint.with_opacity(fade, |paint| {
                            paint.backdrop_blur(viewport, 0.0, radius);
                        });
                    } else {
                        paint.backdrop_blur(viewport, 0.0, radius);
                    }
                }
                paint.fill_rect(viewport, scrim.with_alpha(scrim.alpha * fade));
            }
            if opacity >= 1.0 && transform == Affine::IDENTITY {
                self.paint_node(id, paint);
            } else {
                paint.with_save(|paint| {
                    if transform != Affine::IDENTITY {
                        paint.transform(transform);
                    }
                    if opacity < 1.0 {
                        paint.with_opacity(opacity, |paint| self.paint_node(id, paint));
                    } else {
                        self.paint_node(id, paint);
                    }
                });
            }
        }
    }

    fn handle_early_event(&mut self, event: &InputEvent) -> Option<EventStatus> {
        if matches!(event, InputEvent::WindowFocusChanged(false)) {
            self.cancel_interactions();
            return Some(EventStatus::Handled);
        }
        if let InputEvent::PointerDown(pointer) = event
            && pointer.button == Some(PointerButton::Primary)
        {
            self.dismiss_overlays_at(pointer.position);
        }
        if let InputEvent::KeyDown(key) = event
            && key.key == Key::Named(NamedKey::Escape)
            && self.drag.is_some()
        {
            self.cancel_drag();
            return Some(EventStatus::Handled);
        }
        if let InputEvent::KeyDown(key) = event
            && key.key == Key::Named(NamedKey::Escape)
            && self.dismiss_top_overlay()
        {
            return Some(EventStatus::Handled);
        }
        if let Some(status) = self.handle_active_drag(event) {
            return Some(status);
        }
        if let InputEvent::PointerLeave(pointer) = event {
            let handled = self.clear_hover(pointer);
            if handled.is_handled() {
                self.invalidate_paint();
            }
            return Some(handled);
        }
        if let InputEvent::KeyDown(key) = event
            && self.dispatch_command(key)
        {
            return Some(EventStatus::Handled);
        }
        None
    }

    /// Delivers an input event through capture, target, and bubble phases.
    ///
    /// Paint output is invalidated only when the event actually changes
    /// something: a widget handles it, requests a redraw or layout, or the
    /// runtime's own hover, press, focus, or overlay state moves. An ignored
    /// pointer move over unchanged content reuses the retained display list.
    pub fn dispatch_event(&mut self, event: &InputEvent) -> EventStatus {
        if let Some(status) = self.handle_early_event(event) {
            return status;
        }
        // Tab reaches the focused widget first; a handler that stops
        // propagation consumes it, otherwise sequential focus advances after
        // routing.
        let tab_navigation = Self::tab_navigation_direction(event);
        // Resolve the pointer hit once; hover tracking and target selection both
        // reuse it instead of walking the tree twice per pointer move.
        let pointer_hit =
            event::pointer_position(event).and_then(|position| self.hit_test(position));
        self.update_hover(event, pointer_hit);
        let Some(target) = self.select_target(event, pointer_hit) else {
            if let Some(backward) = tab_navigation
                && self.advance_tab_focus(backward)
            {
                return EventStatus::Handled;
            }
            return EventStatus::Ignored;
        };
        let mut route = std::mem::take(&mut self.route_buffer);
        self.route_into(target, &mut route);
        let mut effects = EventEffects {
            propagation_stopped: false,
            pointer_capture: std::mem::take(&mut self.pointer_capture),
            focused: self.focused,
            focus_request: None,
            overlay_dismiss_target: None,
            layout_requested: false,
            redraw_requested: false,
            redraw_rects: Vec::new(),
            window_commands: Vec::new(),
            drag_start: None,
            drag_cancel: false,
        };
        let mut handled = EventStatus::Ignored;
        let mut handled_node: Option<WidgetId> = None;
        let mut capture_stopped = false;

        for id in route.iter().take(route.len().saturating_sub(1)) {
            let status = self.dispatch_to(*id, target, EventPhase::Capture, event, &mut effects);
            if status.is_handled() && handled_node.is_none() {
                handled_node = Some(*id);
            }
            handled = merge_status(handled, status);
            if effects.propagation_stopped {
                capture_stopped = true;
                break;
            }
        }
        if !capture_stopped {
            let status = self.dispatch_to(target, target, EventPhase::Target, event, &mut effects);
            if status.is_handled() && handled_node.is_none() {
                handled_node = Some(target);
            }
            handled = merge_status(handled, status);
            if !effects.propagation_stopped {
                for id in route.iter().rev().skip(1) {
                    let status =
                        self.dispatch_to(*id, target, EventPhase::Bubble, event, &mut effects);
                    if status.is_handled() {
                        // Prefer the outermost ancestor in the route that
                        // handled the event so its subtree covers all inner
                        // handlers.
                        handled_node = Some(*id);
                    }
                    handled = merge_status(handled, status);
                    if effects.propagation_stopped {
                        break;
                    }
                }
            }
        }
        if handled.is_handled() && self.environment.stylesheet().is_some() {
            for &id in &route {
                self.mark_style_dirty(id);
            }
        }
        self.route_buffer = route;
        let tab_consumed = effects.propagation_stopped;
        let had_explicit_damage = effects.redraw_requested
            || !effects.redraw_rects.is_empty()
            || effects.layout_requested;
        self.finish_event(event, effects);
        if let Some(backward) = tab_navigation
            && !tab_consumed
            && self.advance_tab_focus(backward)
        {
            handled = EventStatus::Handled;
        }
        if !capture_stopped && handled.is_handled() {
            // Leave queued property damage undrained until the next layout or
            // paint pass so consecutive events in the same frame (such as a
            // double-click) keep the current layout for hit testing.
            let already_damaged = had_explicit_damage
                || self.property_damage.has_pending()
                || self.paint_invalidation != PaintInvalidation::Clean
                || self.layout.is_none()
                || !self.dirty_relayout_boundaries.is_empty();
            if !already_damaged {
                // A handler returned `Handled` without an explicit redraw
                // request or property write; invalidate its subtree locally.
                self.invalidate_paint_for(handled_node.unwrap_or(target));
            }
        }
        handled
    }

    fn cancel_interactions(&mut self) {
        self.cancel_drag();
        let captures: Vec<_> = self
            .pointer_capture
            .iter()
            .map(|(id, target)| (*id, *target))
            .collect();
        for (pointer_id, target) in captures {
            let event = InputEvent::PointerCancel(drawen_core::PointerEvent {
                pointer_id,
                position: Point::ZERO,
                button: None,
                buttons: drawen_core::PointerButtons::NONE,
                modifiers: Modifiers::NONE,
                ..Default::default()
            });
            let _ = self.dispatch_synthetic_pointer(target, &event);
        }
        self.pointer_capture.clear();
        let previous_pressed = self.pressed;
        self.pressed = None;
        let hovered: Vec<_> = self.hovered.drain().collect();
        self.refresh_hovered_nodes();
        for target in previous_pressed
            .into_iter()
            .chain(hovered.iter().map(|(_, target)| *target))
        {
            self.wake_transition(target);
        }
        for &(_, target) in &hovered {
            self.mark_style_dirty(target);
        }
        for (pointer_id, target) in hovered {
            let event = InputEvent::PointerLeave(drawen_core::PointerEvent {
                pointer_id,
                position: Point::ZERO,
                button: None,
                buttons: drawen_core::PointerButtons::NONE,
                modifiers: Modifiers::NONE,
                ..Default::default()
            });
            let _ = self.dispatch_synthetic_pointer(target, &event);
        }
        self.set_focus(None);
        self.dismiss_all_overlays();
        // Focus loss cancels presses and hovers even when no widget requests a
        // redraw, so the settled interaction states must reach the next frame.
        self.invalidate_paint();
    }

    fn dismiss_all_overlays(&mut self) {
        let mut changed = false;
        let mut index = self.overlay_roots.len();
        while index > 0 {
            index -= 1;
            let id = self.overlay_roots[index];
            if !self.is_visible(id) {
                continue;
            }
            let Some(record) = self.node(id).and_then(|node| node.overlay) else {
                continue;
            };
            if record.dismiss == DismissPolicy::None {
                continue;
            }
            let Some(owner) = self.node(id).and_then(|node| node.parent) else {
                continue;
            };
            let dismissed = self
                .node_mut(owner)
                .and_then(|node| node.widget.as_deref_mut())
                .is_some_and(Widget::dismiss_overlay);
            if dismissed {
                self.release_overlay_focus(id);
                changed = true;
                changed |= self.dismiss_owned_overlays(id);
            }
        }
        if changed {
            self.invalidate_layout();
        }
    }

    /// Asks light-dismissible overlays to close after a click at `position`.
    ///
    /// A click inside any open overlay is delivered normally and closes
    /// nothing. A click on an overlay's own anchor is also left to that
    /// overlay's trigger logic so a toggle can close and reopen it in one step.
    fn dismiss_overlays_at(&mut self, position: Point) {
        // Walk the stack top-down. A click inside the topmost overlay at this
        // position is delivered normally; overlays behind the topmost modal are
        // covered by its scrim and must not suppress light dismissal.
        let top_modal = self.modal_overlay();
        for id in self.overlay_roots.iter().rev().copied() {
            if !self.is_visible(id) {
                continue;
            }
            if self
                .node(id)
                .is_some_and(|node| node.bounds.contains(position))
            {
                return;
            }
            if top_modal == Some(id) {
                break;
            }
        }
        // While a modal is open, only the modal and overlays opened from inside
        // it may react to a click on the scrim. Surfaces behind it stay open.
        let mut passed_modal = false;
        let mut changed = false;
        let mut index = self.overlay_roots.len();
        while index > 0 {
            index -= 1;
            let id = self.overlay_roots[index];
            if !self.is_visible(id) {
                continue;
            }
            if passed_modal {
                continue;
            }
            let Some((anchor, dismiss, modal, owner)) = self.node(id).and_then(|node| {
                node.overlay
                    .map(|overlay| (overlay.anchor, overlay.dismiss, overlay.modal, node.parent))
            }) else {
                continue;
            };
            if modal {
                passed_modal = true;
            }
            let Some(owner) = owner else {
                continue;
            };
            let anchor_hit = anchor.is_some_and(|anchor| {
                let anchor = self
                    .node(owner)
                    .map_or(anchor, |node| offset_rect(anchor, node.bounds.origin));
                anchor.contains(position)
            });
            if dismiss != DismissPolicy::Light || anchor_hit {
                continue;
            }
            let dismissed = self
                .node_mut(owner)
                .and_then(|node| node.widget.as_deref_mut())
                .is_some_and(Widget::dismiss_overlay);
            if dismissed {
                self.release_overlay_focus(id);
                changed = true;
                changed |= self.dismiss_owned_overlays(id);
            }
        }
        if changed {
            self.invalidate_layout();
        }
    }

    /// Asks the topmost dismissible overlay to close after Escape.
    ///
    /// Returns whether a widget accepted the dismissal. Overlays that own the
    /// key, such as a text field inside a dialog, can leave their owner's
    /// policy as [`DismissPolicy::None`] and handle Escape themselves.
    fn dismiss_top_overlay(&mut self) -> bool {
        let mut index = self.overlay_roots.len();
        while index > 0 {
            index -= 1;
            let id = self.overlay_roots[index];
            if !self.is_visible(id) {
                continue;
            }
            let Some(record) = self.node(id).and_then(|node| node.overlay) else {
                continue;
            };
            if record.dismiss == DismissPolicy::None {
                if record.modal {
                    // A modal without light dismissal owns Escape. Do not fall
                    // through and close a surface behind it instead.
                    return false;
                }
                continue;
            }
            let Some(owner) = self.node(id).and_then(|node| node.parent) else {
                continue;
            };
            let dismissed = self
                .node_mut(owner)
                .and_then(|node| node.widget.as_deref_mut())
                .is_some_and(Widget::dismiss_overlay);
            if dismissed {
                self.release_overlay_focus(id);
                self.dismiss_owned_overlays(id);
                self.invalidate_layout();
                return true;
            }
        }
        false
    }

    /// Dismisses the nearest overlay that contains `target`.
    ///
    /// Used by widgets that complete an action inside a menu or dialog and ask
    /// the runtime to close the surrounding surface without a second click.
    fn dismiss_overlay_containing(&mut self, target: WidgetId) {
        let mut current = Some(target);
        while let Some(id) = current {
            let Some(node) = self.node(id) else {
                return;
            };
            let is_overlay = node.overlay.is_some();
            let parent = node.parent;
            if is_overlay {
                let Some(owner) = parent else {
                    return;
                };
                let dismissed = self
                    .node_mut(owner)
                    .and_then(|node| node.widget.as_deref_mut())
                    .is_some_and(Widget::dismiss_overlay);
                if dismissed {
                    self.release_overlay_focus(id);
                    self.dismiss_owned_overlays(id);
                    self.invalidate_layout();
                }
                return;
            }
            current = parent;
        }
    }

    fn clear_hover(&mut self, pointer: &drawen_core::PointerEvent) -> EventStatus {
        let Some(target) = self.hovered.remove(&pointer.pointer_id) else {
            return EventStatus::Ignored;
        };
        self.refresh_hovered_nodes();
        self.wake_transition(target);
        self.mark_style_dirty(target);
        self.invalidate_paint_for(target);
        self.dispatch_synthetic_pointer(target, &InputEvent::PointerLeave(pointer.clone()))
    }

    fn mark_style_dirty(&mut self, id: WidgetId) {
        if self.all_styles_dirty {
            return;
        }
        let Some(node) = self.node_mut(id) else {
            return;
        };
        node.style_dirty = true;
        let mut current = id;
        while let Some(parent) = self.node(current).and_then(|node| node.parent) {
            let Some(parent_node) = self.node_mut(parent) else {
                break;
            };
            if parent_node.subtree_style_dirty {
                break;
            }
            parent_node.subtree_style_dirty = true;
            current = parent;
        }
    }

    fn mark_children_style_dirty(&mut self, parent: WidgetId) {
        if self.all_styles_dirty {
            return;
        }
        let child_count = self.node(parent).map_or(0, |node| node.children.len());
        for index in 0..child_count {
            let child = self.node(parent).expect("node is live").children[index];
            self.mark_style_dirty(child);
        }
    }

    fn mark_all_styles_dirty(&mut self) {
        self.all_styles_dirty = true;
    }

    fn style_tree(&mut self) {
        let root = self.root;
        let force_all = std::mem::take(&mut self.all_styles_dirty);
        if !force_all {
            let Some(root_node) = self.node(root) else {
                return;
            };
            if !root_node.style_dirty && !root_node.subtree_style_dirty {
                return;
            }
        }
        self.compute_style_node(root, None, force_all);
    }

    fn compute_style_node(&mut self, id: WidgetId, parent: Option<WidgetId>, force: bool) {
        let Some((self_dirty, subtree_dirty, child_count)) = self.node(id).map(|node| {
            (
                node.style_dirty,
                node.subtree_style_dirty,
                node.children.len(),
            )
        }) else {
            return;
        };
        if !force && !self_dirty && !subtree_dirty {
            return;
        }
        let mut force_children = force;
        if force || self_dirty {
            let mut target = self.style_target_for(id);
            // Read the parent's resolved style and target in place; the root
            // inherits from the environment. Borrowing the parent node here
            // avoids cloning its target for every child.
            let style = if let Some(parent_node) = parent.and_then(|parent| self.node(parent)) {
                target = target.with_parent(&parent_node.style_target);
                let resolved = self
                    .environment
                    .style_for_with_vars(&target, parent_node.style.custom_properties.as_deref());
                Self::inherit_style(resolved, &parent_node.style)
            } else {
                let inherited = self.environment.root_style();
                let resolved = self
                    .environment
                    .style_for_with_vars(&target, inherited.custom_properties.as_deref());
                Self::inherit_style(resolved, &inherited)
            };
            let animations_enabled = self.environment.animations_enabled();
            let mut activate_motion = false;
            let mut moved_shadow = None;
            if let Some(node) = self.node_mut(id) {
                let target_changed = node.style_target != target;
                let style_changed = !Arc::ptr_eq(&node.style, &style) && *node.style != *style;
                if target_changed || style_changed {
                    force_children = true;
                }
                // A changed DSS `elevation` moves the node's drop shadow, which
                // reaches past the node's bounds: repaint where the old and the
                // new shadow were, or pixels of the larger one would stay behind.
                if (node.style.elevation != style.elevation
                    || node.style.box_shadows != style.box_shadows)
                    && !node.bounds.is_empty()
                {
                    let elevation = node
                        .style
                        .elevation
                        .unwrap_or(0.0)
                        .max(style.elevation.unwrap_or(0.0));
                    let reach = shadow_reach(elevation)
                        .max(node.style.outer_box_shadow_reach())
                        .max(style.outer_box_shadow_reach());
                    moved_shadow = Some(inflate_rect(node.bounds, reach));
                }
                activate_motion = update_node_style_motion(node, &style, animations_enabled);
                node.style_target = target;
                node.style = style;
                node.style_initialized = true;
                node.style_dirty = false;
                node.subtree_style_dirty = false;
            }
            if activate_motion && !self.style_motion_active.contains(&id) {
                self.style_motion_active.push(id);
            }
            if let Some(rect) = moved_shadow {
                self.damage_rect(rect);
            }
        } else if let Some(node) = self.node_mut(id) {
            node.subtree_style_dirty = false;
        }
        // The child list is stable during the style pass, so walk it by index
        // and let each child re-read this node's stored target and style.
        if force_children || subtree_dirty {
            for index in 0..child_count {
                let child = self.node(id).expect("node is live").children[index];
                self.compute_style_node(child, Some(id), force_children);
            }
        }
        // Maintain cached `max_subtree_elevation` bottom-up so group-fade
        // layers read it in O(1) during paint without walking the subtree.
        let mut max_elevation = self.node(id).map_or(0.0, |node| {
            node.style
                .elevation
                .unwrap_or(0.0)
                .max(node.style.outer_box_shadow_reach())
        });
        for index in 0..child_count {
            let child = self.node(id).expect("node is live").children[index];
            if let Some(child_node) = self.node(child) {
                max_elevation = max_elevation.max(child_node.max_subtree_elevation);
            }
        }
        if let Some(node) = self.node_mut(id) {
            node.max_subtree_elevation = max_elevation;
        }
    }

    /// Applies inheritance to a resolved cascade without copying when the
    /// parent has nothing left to contribute, so siblings that resolve the
    /// same rule share one style allocation.
    fn inherit_style(resolved: Arc<DssStyle>, inherited: &DssStyle) -> Arc<DssStyle> {
        if !resolved.needs_inheritance(inherited) {
            return resolved;
        }
        let mut style = (*resolved).clone();
        style.inherit_from(inherited);
        Arc::new(style)
    }

    fn style_target_for(&self, id: WidgetId) -> StyleTarget {
        let Some(node) = self.node(id) else {
            return StyleTarget::empty();
        };
        let Some(widget) = node.widget.as_ref() else {
            return StyleTarget::empty();
        };
        let mut target = widget.style_target();
        if let Some(overrides) = node.style_overrides.as_deref() {
            if let Some(type_name) = &overrides.type_name {
                target = target.with_type_name(type_name.clone());
            }
            if let Some(id) = &overrides.id {
                target = target.with_id(id.clone());
            }
            for class in &overrides.classes {
                target = target.with_class(class.clone());
            }
            for state in &overrides.states {
                target = target.with_state(state.clone());
            }
        }
        let stylesheet = self.environment.stylesheet();
        if stylesheet.is_none_or(crate::StyleSheet::uses_structural_pseudo_classes)
            && let Some(parent) = node.parent.and_then(|parent| self.node(parent))
        {
            target = target.with_child_position(node.child_index, parent.children.len());
        }
        if self.hovered_nodes.contains(&id) {
            target = target.with_state(PseudoClass::Hover);
        }
        if self.focused == Some(id) {
            target = target.with_state(PseudoClass::Focus);
        }
        if stylesheet.is_some_and(crate::StyleSheet::uses_semantic_states) {
            let states = widget.accessibility_states();
            if states.contains(AccessibilityState::DISABLED) {
                target = target.with_state(PseudoClass::Disabled);
            }
            if states.contains(AccessibilityState::CHECKED)
                || states.contains(AccessibilityState::MIXED)
            {
                target = target.with_state(PseudoClass::Checked);
            }
            if states.contains(AccessibilityState::SELECTED) {
                target = target.with_state(PseudoClass::Selected);
            }
        }
        target
    }

    /// Applies DSS size properties to the constraints offered to `id`.
    ///
    /// `width`/`height` become tight preferences, `min-*` and `max-*` clamp
    /// them, and every result stays inside the range the parent actually
    /// offers so style rules cannot break the layout invariants.
    fn style_constraints(&self, id: WidgetId, constraints: Constraints) -> Constraints {
        let Some(style) = self.node(id).map(|node| &node.style) else {
            return constraints;
        };
        let parent_min = constraints.min();
        let parent_max = constraints.max();
        let (min_width, max_width) = resolve_style_axis(
            parent_min.width(),
            parent_max.width(),
            style.width,
            style.min_width,
            style.max_width,
        );
        let (min_height, max_height) = resolve_style_axis(
            parent_min.height(),
            parent_max.height(),
            style.height,
            style.min_height,
            style.max_height,
        );
        let (Ok(min), Ok(max)) = (
            Size::new(min_width, min_height),
            Size::new(max_width, max_height),
        ) else {
            return constraints;
        };
        Constraints::new(min, max).unwrap_or(constraints)
    }

    fn layout_node(
        &mut self,
        id: WidgetId,
        offered: Constraints,
        origin: Point,
    ) -> Result<LayoutResult, UiRuntimeError> {
        let margin = self
            .node(id)
            .and_then(|node| node.style.margin)
            .unwrap_or(Insets::ZERO);
        let has_margin = margin != Insets::ZERO;
        let inner_offered = if has_margin {
            shrink_constraints_by_insets(offered, margin)
        } else {
            offered
        };
        let inner_origin = if has_margin {
            Point::new(origin.x + margin.left, origin.y + margin.top)
        } else {
            origin
        };
        let constraints = self.style_constraints(id, inner_offered);
        let is_boundary = id == self.root || is_tight_finite(offered);
        if let Some(node) = self.node(id)
            && !node.layout_dirty
            && !node.subtree_layout_dirty
            && node.last_layout_constraints == Some(constraints)
            && let Some(cached) = node.last_layout_result.clone()
        {
            let needs_translate = node.bounds.origin != inner_origin;
            if let Some(node) = self.node_mut(id) {
                node.last_offered_constraints = Some(offered);
                node.is_relayout_boundary = is_boundary;
            }
            if needs_translate {
                self.translate_subtree(id, inner_origin);
            }
            return Ok(cached);
        }
        let mut widget = self
            .node_mut(id)
            .ok_or(UiRuntimeError::InvalidWidgetId)?
            .widget
            .take()
            .expect("widget is present outside layout call");
        let result = catch_unwind(AssertUnwindSafe(|| {
            let mut context = LayoutContext {
                runtime: self,
                parent: id,
                parent_origin: inner_origin,
            };
            widget.layout(&mut context, constraints)
        }));
        self.node_mut(id).expect("node survives layout").widget = Some(widget);
        let result = match result {
            Ok(result) => result,
            Err(payload) => resume_unwind(payload),
        };

        self.apply_layout(id, inner_origin, &result)?;
        let outer_result = if has_margin {
            let outer_size = Size::new(
                result.size().width() + margin.horizontal(),
                result.size().height() + margin.vertical(),
            )
            .map_or_else(|_| result.size(), |s| offered.constrain(s));
            LayoutResult::with_children(outer_size, result.children().to_vec())
        } else {
            result
        };
        if let Some(node) = self.node_mut(id) {
            node.last_offered_constraints = Some(offered);
            node.last_layout_constraints = Some(constraints);
            node.last_layout_result = Some(outer_result.clone());
            node.layout_dirty = false;
            node.subtree_layout_dirty = false;
            node.is_relayout_boundary = is_boundary;
        }
        Ok(outer_result)
    }

    fn apply_layout(
        &mut self,
        id: WidgetId,
        origin: Point,
        result: &LayoutResult,
    ) -> Result<(), UiRuntimeError> {
        if self.node(id).is_none() {
            return Err(UiRuntimeError::InvalidWidgetId);
        }
        // Each node stores its parent and sibling index in O(1), so verifying
        // ownership and strict tree order stays O(k) instead of O(k^2) on large
        // unvirtualized containers.
        let mut next_child = 0;
        for layout in result.children() {
            let Some(child_node) = self.node(layout.id()) else {
                return Err(UiRuntimeError::InvalidLayout);
            };
            if child_node.parent != Some(id) || child_node.child_index < next_child {
                return Err(UiRuntimeError::InvalidLayout);
            }
            next_child = child_node.child_index + 1;
        }

        let accepts_focus = self
            .node(id)
            .expect("node was validated")
            .widget
            .as_ref()
            .is_some_and(Widget::accepts_focus);
        let node = self.node_mut(id).expect("node was validated");
        node.bounds = Rect::new(origin, result.size());
        node.accepts_focus = accepts_focus;
        let child_count = self.node(id).expect("node was validated").children.len();
        for index in 0..child_count {
            let child = self.node(id).expect("node was validated").children[index];
            self.node_mut(child).expect("child was validated").visible = false;
        }
        for child in result.children() {
            let target_origin =
                Point::new(origin.x + child.origin().x, origin.y + child.origin().y);
            let node = self.node_mut(child.id()).expect("child was validated");
            node.visible = child.is_visible();
            node.paint_order = child.paint_order();
            if node.bounds.origin != target_origin {
                self.translate_subtree(child.id(), target_origin);
            }
        }
        Ok(())
    }

    fn translate_subtree(&mut self, id: WidgetId, origin: Point) {
        let Some(node) = self.node(id) else {
            return;
        };
        let old = node.bounds.origin;
        if old == origin {
            return;
        }
        let delta = Point::new(origin.x - old.x, origin.y - old.y);
        let node = self.node_mut(id).expect("node is live");
        node.bounds.origin = origin;
        if delta == Point::ZERO {
            return;
        }
        let child_count = node.children.len();
        // Moving bounds never reshapes the tree, so walk the child list by
        // index instead of cloning it for every node in the subtree.
        for index in 0..child_count {
            let child = self.node(id).expect("node is live").children[index];
            self.translate_subtree_by(child, delta);
        }
    }

    fn translate_subtree_by(&mut self, id: WidgetId, delta: Point) {
        let Some(node) = self.node_mut(id) else {
            return;
        };
        node.bounds.origin.x += delta.x;
        node.bounds.origin.y += delta.y;
        let child_count = node.children.len();
        for index in 0..child_count {
            let child = self.node(id).expect("node is live").children[index];
            self.translate_subtree_by(child, delta);
        }
    }

    /// Paints a subtree in full while recording each node's command range
    /// `[paint_start..paint_end)` and clearing its dirty flags.
    fn paint_node_full(&mut self, id: WidgetId, context: &mut PaintContext<'_>) {
        let start = u32::try_from(context.command_count()).unwrap_or(u32::MAX);
        let Some(visible) = self.node(id).map(|node| node.visible) else {
            return;
        };
        if !visible {
            if let Some(node) = self.node_mut(id) {
                node.paint_start = start;
                node.paint_end = start;
                node.paint_range_shift = 0;
                node.paint_dirty = PaintDirty::default();
            }
            return;
        }
        let (opacity, transform, bounds, has_overlay_child) = {
            let node = self.node(id).expect("paint tree contains live nodes");
            let widget = node
                .widget
                .as_ref()
                .expect("widget is present outside layout call");
            let opacity = widget.subtree_opacity() * effective_opacity(node);
            let transform = widget
                .subtree_transform(node.bounds)
                .then(effective_transform(node));
            let has_overlay_child = (opacity < 1.0 || transform != Affine::IDENTITY)
                && node
                    .children
                    .iter()
                    .any(|child| self.is_overlay_root(*child));
            (opacity, transform, node.bounds, has_overlay_child)
        };
        if (opacity >= 1.0 && transform == Affine::IDENTITY) || has_overlay_child {
            self.paint_node_content_full(id, context);
        } else {
            context.with_save(|context| {
                if transform != Affine::IDENTITY {
                    context.transform(transform);
                }
                if opacity < 1.0 && !bounds.is_empty() {
                    let elevation = self
                        .node(id)
                        .expect("paint tree contains live nodes")
                        .max_subtree_elevation;
                    let margin = EFFECT_DAMAGE_MARGIN.max(shadow_reach(elevation));
                    let layer_bounds = inflate_rect(bounds, margin);
                    context.with_layer(layer_bounds, CornerRadii::ZERO, opacity, |context| {
                        self.paint_node_content_full(id, context);
                    });
                } else if opacity < 1.0 {
                    context.with_opacity(opacity, |context| {
                        self.paint_node_content_full(id, context);
                    });
                } else {
                    self.paint_node_content_full(id, context);
                }
            });
        }
        let end = u32::try_from(context.command_count()).unwrap_or(u32::MAX);
        if let Some(node) = self.node_mut(id) {
            node.paint_start = start;
            node.paint_end = end;
            node.paint_range_shift = 0;
            node.paint_dirty = PaintDirty::default();
        }
    }

    fn paint_node_content_full(&mut self, id: WidgetId, context: &mut PaintContext<'_>) {
        let (clips_children, corners, bounds, ordered) = {
            let node = self.node(id).expect("paint tree contains live nodes");
            let theme = self.environment.theme();
            context.set_transition(node.transition.eased(transition_curve(&node.style, theme)));
            Self::paint_elevation(node, context, theme);
            Self::paint_backdrop_blur(node, context);
            let widget = node
                .widget
                .as_ref()
                .expect("widget is present outside layout call");
            let paint_style = effective_paint_style(node);
            widget.paint_styled(context, &self.environment, node.bounds, &paint_style);
            Self::paint_inset_shadows(node, context, theme);
            let clips_children = widget.clips_children();
            let corners = node
                .style
                .apply_squircle(node.style.corner_radius.unwrap_or(CornerRadii::ZERO));
            let ordered = self.ordered_children(node);
            (clips_children, corners, node.bounds, ordered)
        };
        if clips_children {
            if corners.radii.max() > 0.0 {
                context.with_layer(bounds, corners, 1.0, |context| {
                    self.paint_visible_children_full(id, ordered.as_deref(), context);
                    self.paint_above_children_by_id(id, context);
                });
            } else {
                context.with_clip(bounds, |context| {
                    self.paint_visible_children_full(id, ordered.as_deref(), context);
                    self.paint_above_children_by_id(id, context);
                });
            }
        } else {
            self.paint_visible_children_full(id, ordered.as_deref(), context);
            self.paint_above_children_by_id(id, context);
        }
    }

    fn paint_visible_children_full(
        &mut self,
        parent: WidgetId,
        ordered: Option<&[WidgetId]>,
        context: &mut PaintContext<'_>,
    ) {
        if let Some(children) = ordered {
            for &child in children {
                if self.is_overlay_root(child) {
                    continue;
                }
                self.paint_node_full(child, context);
            }
            return;
        }
        let child_count = self.node(parent).map_or(0, |node| node.children.len());
        for index in 0..child_count {
            let child = self.node(parent).expect("node is live").children[index];
            if self.is_overlay_root(child) {
                continue;
            }
            self.paint_node_full(child, context);
        }
    }

    /// Incrementally builds a fresh display list by splicing clean subtrees
    /// directly from `prev_commands` and re-recording only dirty nodes.
    fn paint_node_partial(
        &mut self,
        id: WidgetId,
        prev_commands: &[DisplayCommand],
        context: &mut PaintContext<'_>,
    ) {
        let Some((visible, dirty, old_start, old_end)) = self.node(id).map(|node| {
            (
                node.visible,
                node.paint_dirty,
                node.paint_start as usize,
                node.paint_end as usize,
            )
        }) else {
            return;
        };
        if !dirty.any() {
            let new_start = context.command_count();
            if visible && old_start <= old_end && old_end <= prev_commands.len() {
                context.append_commands(&prev_commands[old_start..old_end]);
            }
            let new_end = context.command_count();
            let shift = i32::try_from(new_start)
                .unwrap_or(0)
                .wrapping_sub(i32::try_from(old_start).unwrap_or(0));
            if let Some(node) = self.node_mut(id) {
                node.paint_start = u32::try_from(new_start).unwrap_or(u32::MAX);
                node.paint_end = u32::try_from(new_end).unwrap_or(u32::MAX);
                node.paint_range_shift = node.paint_range_shift.wrapping_add(shift);
            }
            return;
        }
        if dirty.subtree_full {
            self.paint_node_full(id, context);
            return;
        }
        let start = u32::try_from(context.command_count()).unwrap_or(u32::MAX);
        if !visible {
            self.clear_paint_dirty_subtree(id);
            if let Some(node) = self.node_mut(id) {
                node.paint_start = start;
                node.paint_end = start;
                node.paint_range_shift = 0;
            }
            return;
        }
        self.push_paint_range_shift(id);
        let (opacity, transform, bounds, has_overlay_child) = {
            let node = self.node(id).expect("paint tree contains live nodes");
            let widget = node
                .widget
                .as_ref()
                .expect("widget is present outside layout call");
            let opacity = widget.subtree_opacity() * effective_opacity(node);
            let transform = widget
                .subtree_transform(node.bounds)
                .then(effective_transform(node));
            let has_overlay_child = (opacity < 1.0 || transform != Affine::IDENTITY)
                && node
                    .children
                    .iter()
                    .any(|child| self.is_overlay_root(*child));
            (opacity, transform, node.bounds, has_overlay_child)
        };
        if (opacity >= 1.0 && transform == Affine::IDENTITY) || has_overlay_child {
            self.paint_node_content_partial(id, prev_commands, context);
        } else {
            context.with_save(|context| {
                if transform != Affine::IDENTITY {
                    context.transform(transform);
                }
                if opacity < 1.0 && !bounds.is_empty() {
                    let elevation = self
                        .node(id)
                        .expect("paint tree contains live nodes")
                        .max_subtree_elevation;
                    let margin = EFFECT_DAMAGE_MARGIN.max(shadow_reach(elevation));
                    let layer_bounds = inflate_rect(bounds, margin);
                    context.with_layer(layer_bounds, CornerRadii::ZERO, opacity, |context| {
                        self.paint_node_content_partial(id, prev_commands, context);
                    });
                } else if opacity < 1.0 {
                    context.with_opacity(opacity, |context| {
                        self.paint_node_content_partial(id, prev_commands, context);
                    });
                } else {
                    self.paint_node_content_partial(id, prev_commands, context);
                }
            });
        }
        let end = u32::try_from(context.command_count()).unwrap_or(u32::MAX);
        if let Some(node) = self.node_mut(id) {
            node.paint_start = start;
            node.paint_end = end;
            node.paint_range_shift = 0;
            node.paint_dirty = PaintDirty::default();
        }
    }

    fn paint_node_content_partial(
        &mut self,
        id: WidgetId,
        prev_commands: &[DisplayCommand],
        context: &mut PaintContext<'_>,
    ) {
        let (clips_children, corners, bounds, ordered) = {
            let node = self.node(id).expect("paint tree contains live nodes");
            let theme = self.environment.theme();
            context.set_transition(node.transition.eased(transition_curve(&node.style, theme)));
            Self::paint_elevation(node, context, theme);
            Self::paint_backdrop_blur(node, context);
            let widget = node
                .widget
                .as_ref()
                .expect("widget is present outside layout call");
            let paint_style = effective_paint_style(node);
            widget.paint_styled(context, &self.environment, node.bounds, &paint_style);
            Self::paint_inset_shadows(node, context, theme);
            let clips_children = widget.clips_children();
            let corners = node
                .style
                .apply_squircle(node.style.corner_radius.unwrap_or(CornerRadii::ZERO));
            let ordered = self.ordered_children(node);
            (clips_children, corners, node.bounds, ordered)
        };
        if clips_children {
            if corners.radii.max() > 0.0 {
                context.with_layer(bounds, corners, 1.0, |context| {
                    self.paint_visible_children_partial(
                        id,
                        ordered.as_deref(),
                        prev_commands,
                        context,
                    );
                    self.paint_above_children_by_id(id, context);
                });
            } else {
                context.with_clip(bounds, |context| {
                    self.paint_visible_children_partial(
                        id,
                        ordered.as_deref(),
                        prev_commands,
                        context,
                    );
                    self.paint_above_children_by_id(id, context);
                });
            }
        } else {
            self.paint_visible_children_partial(id, ordered.as_deref(), prev_commands, context);
            self.paint_above_children_by_id(id, context);
        }
    }

    fn paint_visible_children_partial(
        &mut self,
        parent: WidgetId,
        ordered: Option<&[WidgetId]>,
        prev_commands: &[DisplayCommand],
        context: &mut PaintContext<'_>,
    ) {
        if let Some(children) = ordered {
            for &child in children {
                if self.is_overlay_root(child) {
                    continue;
                }
                self.paint_node_partial(child, prev_commands, context);
            }
            return;
        }
        let child_count = self.node(parent).map_or(0, |node| node.children.len());
        for index in 0..child_count {
            let child = self.node(parent).expect("node is live").children[index];
            if self.is_overlay_root(child) {
                continue;
            }
            self.paint_node_partial(child, prev_commands, context);
        }
    }

    fn paint_above_children_by_id(&self, id: WidgetId, context: &mut PaintContext<'_>) {
        let node = self.node(id).expect("paint tree contains live nodes");
        self.paint_above_children(node, context);
    }

    fn paint_node(&self, id: WidgetId, context: &mut PaintContext<'_>) {
        let node = self.node(id).expect("paint tree contains live nodes");
        if !node.visible {
            return;
        }
        let widget = node
            .widget
            .as_ref()
            .expect("widget is present outside layout call");
        // A DSS `opacity` fades the node and its descendants the same way a
        // widget-reported fade does, so the two multiply into one group.
        let opacity = widget.subtree_opacity() * effective_opacity(node);
        let transform = widget
            .subtree_transform(node.bounds)
            .then(effective_transform(node));
        if opacity >= 1.0 && transform == Affine::IDENTITY {
            self.paint_node_content(node, context);
            return;
        }
        // An overlay host's fade and shift belong to its floating panel in the
        // overlay layer, not to the in-tree anchor; only scan for that rare
        // case when the widget actually reports an effect.
        if node
            .children
            .iter()
            .any(|child| self.is_overlay_root(*child))
        {
            self.paint_node_content(node, context);
            return;
        }
        // Subtree effects (overlay fades, pressed scales) wrap the widget and
        // every descendant; the common unaffected case pays no state commands.
        context.with_save(|context| {
            if transform != Affine::IDENTITY {
                context.transform(transform);
            }
            if opacity < 1.0 && !node.bounds.is_empty() {
                // A fade composites the whole subtree once, so overlapping
                // children blend as a group instead of each draw fading
                // separately. The offscreen bounds cover the subtree's widest
                // shadow reach plus the standard effect margin, so nothing the
                // subtree paints is clipped away.
                let margin = EFFECT_DAMAGE_MARGIN.max(shadow_reach(node.max_subtree_elevation));
                let bounds = inflate_rect(node.bounds, margin);
                context.with_layer(bounds, CornerRadii::ZERO, opacity, |context| {
                    self.paint_node_content(node, context);
                });
            } else if opacity < 1.0 {
                context.with_opacity(opacity, |context| {
                    self.paint_node_content(node, context);
                });
            } else {
                self.paint_node_content(node, context);
            }
        });
    }

    fn paint_node_content(&self, node: &Node, context: &mut PaintContext<'_>) {
        let theme = self.environment.theme();
        context.set_transition(node.transition.eased(transition_curve(&node.style, theme)));
        Self::paint_elevation(node, context, theme);
        Self::paint_backdrop_blur(node, context);
        let paint_style = effective_paint_style(node);
        node.widget
            .as_ref()
            .expect("widget is present outside layout call")
            .paint_styled(context, &self.environment, node.bounds, &paint_style);
        Self::paint_inset_shadows(node, context, theme);
        let clips_children = node
            .widget
            .as_ref()
            .expect("widget is present outside layout call")
            .clips_children();
        // Explicit sibling paint order is rare (floating-window hosts); the
        // common all-zero case walks the retained child list without cloning.
        let ordered = self.ordered_children(node);
        let children: &[WidgetId] = ordered.as_deref().unwrap_or(&node.children);
        if clips_children {
            // An explicit DSS `border-radius` rounds the clip. The theme's
            // default radius only shapes the widget's own background, so a
            // clipping widget without a declared radius keeps the plain
            // rectangular clip and its offscreen-free, byte-identical path.
            let corners = node
                .style
                .apply_squircle(node.style.corner_radius.unwrap_or(CornerRadii::ZERO));
            if corners.radii.max() > 0.0 {
                context.with_layer(node.bounds, corners, 1.0, |context| {
                    self.paint_visible_children(children, context);
                    self.paint_above_children(node, context);
                });
            } else {
                context.with_clip(node.bounds, |context| {
                    self.paint_visible_children(children, context);
                    self.paint_above_children(node, context);
                });
            }
        } else {
            self.paint_visible_children(children, context);
            self.paint_above_children(node, context);
        }
    }

    /// Records the node's above-children pass inside the same clip as its
    /// children, so indicators stay within the viewport and below later
    /// siblings and overlays. The default hook records nothing.
    fn paint_above_children(&self, node: &Node, context: &mut PaintContext<'_>) {
        node.widget
            .as_ref()
            .expect("widget is present outside layout call")
            .paint_above_children_styled(context, &self.environment, node.bounds, &node.style);
    }

    /// Paints the in-tree children, skipping overlay roots (they paint in the
    /// overlay layer above the tree).
    fn paint_visible_children(&self, children: &[WidgetId], context: &mut PaintContext<'_>) {
        for child in children {
            if self.is_overlay_root(*child) {
                continue;
            }
            self.paint_node(*child, context);
        }
    }

    /// Paints the drop shadow of a node styled with DSS `elevation`.
    ///
    /// The shadow is recorded before the node's own paint so its surface
    /// covers the shadow's center. It is the three-layer elevation shadow
    /// (ambient halo, penumbra, umbra core) from the render crate's table,
    /// following the node's corner radius. A node without an elevation
    /// records nothing.
    fn paint_elevation(node: &Node, context: &mut PaintContext<'_>, theme: &dyn Theme) {
        let bounds = node.bounds;
        if bounds.is_empty() {
            return;
        }
        let elevation = effective_elevation(node);
        let has_outer_shadows = node
            .style
            .box_shadows
            .as_deref()
            .is_some_and(|list| list.iter().any(|s| !s.inset));
        if elevation <= 0.0 && !has_outer_shadows {
            return;
        }
        let corners = node.style.shape_corners_or(theme.corner_radius());
        if elevation > 0.0 {
            context.draw_elevation(bounds, corners, elevation, theme.shadow_color());
        }
        if let Some(shadows) = node.style.box_shadows.as_deref() {
            // CSS paints shadows in reverse list order so the first listed
            // shadow sits on top of later ones.
            for shadow in shadows.iter().rev().filter(|s| !s.inset) {
                let color = shadow.color.unwrap_or_else(|| theme.shadow_color());
                context.draw_box_shadow(
                    bounds,
                    corners,
                    Point::new(shadow.offset_x, shadow.offset_y),
                    shadow.blur,
                    shadow.spread,
                    color,
                );
            }
        }
    }

    /// Paints `inset` layers from DSS `box-shadow` inside the node's rounded
    /// shape, right above its surface fill and below its children.
    fn paint_inset_shadows(node: &Node, context: &mut PaintContext<'_>, theme: &dyn Theme) {
        let bounds = node.bounds;
        if bounds.is_empty() {
            return;
        }
        let Some(shadows) = node.style.box_shadows.as_deref() else {
            return;
        };
        if !shadows.iter().any(|s| s.inset) {
            return;
        }
        let corners = node.style.shape_corners_or(theme.corner_radius());
        for shadow in shadows.iter().rev().filter(|s| s.inset) {
            let color = shadow.color.unwrap_or_else(|| theme.shadow_color());
            context.draw_inset_shadow(
                bounds,
                corners,
                Point::new(shadow.offset_x, shadow.offset_y),
                shadow.blur,
                shadow.spread,
                color,
            );
        }
    }

    /// Applies the backdrop filter (`backdrop-blur`, `backdrop-filter`,
    /// `backdrop-refraction`, `backdrop-chromatic`) beneath a node.
    ///
    /// Recorded before the node's own paint so its translucent surface and
    /// border composite over the filtered backdrop. An identity filter records
    /// nothing.
    fn paint_backdrop_blur(node: &Node, context: &mut PaintContext<'_>) {
        let bounds = node.bounds;
        if bounds.is_empty() {
            return;
        }
        let mut filter = node.style.backdrop_filter();
        filter.blur = effective_backdrop_blur(node);
        if filter.is_identity() {
            return;
        }
        let corners = node
            .style
            .apply_squircle(node.style.corner_radius.unwrap_or(CornerRadii::ZERO));
        context.backdrop_filter(bounds, corners, filter);
    }

    /// Returns the children sorted by explicit paint order, or `None` when
    /// every child keeps the default tree order.
    fn ordered_children(&self, node: &Node) -> Option<Vec<WidgetId>> {
        if !node
            .children
            .iter()
            .any(|child| self.node(*child).is_some_and(|node| node.paint_order != 0))
        {
            return None;
        }
        let mut ordered = node.children.clone();
        ordered.sort_by_key(|child| self.node(*child).map_or(0, |node| node.paint_order));
        Some(ordered)
    }

    /// Paints widget-owned content that must float above the retained tree.
    ///
    /// Tooltips use this hook instead of owning an overlay subtree: their
    /// bubble is non-interactive and positioned relative to the node's final
    /// bounds, but must not be clipped or covered by later siblings.
    /// Returns a read-only snapshot of the active internal drag session, if any.
    #[must_use]
    pub fn active_drag(&self) -> Option<DragSnapshot> {
        self.drag.as_ref().map(DragSession::snapshot)
    }

    /// Cancels the active internal drag session, notifying the hovered target
    /// and the drag source widget.
    pub fn cancel_drag(&mut self) {
        let Some(session) = self.drag.take() else {
            return;
        };
        if let Some(target) = session.hovered_target {
            self.call_on_drag_leave(target, &session.payload);
        }
        self.call_on_drag_end(
            session.source,
            DragEnd {
                effect: DropEffect::None,
                target: None,
                cancelled: true,
            },
        );
        self.invalidate_paint();
    }

    fn start_drag_session(&mut self, request: DragRequest, event: &InputEvent) {
        if self.drag.is_some() {
            self.cancel_drag();
        }
        let position = event::pointer_position(event).unwrap_or(Point::ZERO);
        self.drag = Some(DragSession {
            source: request.source,
            pointer_id: request.pointer_id,
            payload: request.payload,
            preview: request.preview,
            origin: position,
            position,
            hovered_target: None,
            effect: DropEffect::None,
        });
        self.invalidate_paint();
    }

    fn handle_active_drag(&mut self, event: &InputEvent) -> Option<EventStatus> {
        let active_pointer = self.drag.as_ref()?.pointer_id;
        match event {
            InputEvent::PointerMove(pointer) if pointer.pointer_id == active_pointer => {
                self.update_drag_target(pointer.position, pointer.modifiers);
                self.invalidate_paint();
                Some(EventStatus::Handled)
            }
            InputEvent::PointerUp(pointer) if pointer.pointer_id == active_pointer => {
                self.finish_drag_drop(pointer.position, pointer.modifiers);
                Some(EventStatus::Handled)
            }
            InputEvent::PointerCancel(pointer) if pointer.pointer_id == active_pointer => {
                self.cancel_drag();
                Some(EventStatus::Handled)
            }
            _ => None,
        }
    }

    fn update_drag_target(&mut self, window_position: Point, modifiers: Modifiers) {
        let Some((source, origin, payload, previous_target)) = self.drag.as_ref().map(|session| {
            (
                session.source,
                session.origin,
                session.payload.clone(),
                session.hovered_target,
            )
        }) else {
            return;
        };

        let mut next_target = None;
        let mut next_effect = DropEffect::None;
        if let Some(hit) = self.hit_test(window_position) {
            let mut route = Vec::new();
            self.route_into(hit, &mut route);
            for &candidate in route.iter().rev() {
                let local_origin = self
                    .node(candidate)
                    .map_or(Point::ZERO, |node| node.bounds.origin);
                let drag_event = DragEvent {
                    payload: payload.clone(),
                    source,
                    position: Point::new(
                        window_position.x - local_origin.x,
                        window_position.y - local_origin.y,
                    ),
                    window_position,
                    origin,
                    modifiers,
                };
                let effect = self.call_on_drag_over(candidate, &drag_event);
                if effect.is_accepted() {
                    next_target = Some(candidate);
                    next_effect = effect;
                    break;
                }
            }
        }

        if previous_target != next_target
            && let Some(prev) = previous_target
        {
            self.call_on_drag_leave(prev, &payload);
        }

        if let Some(session) = self.drag.as_mut() {
            session.position = window_position;
            session.hovered_target = next_target;
            session.effect = next_effect;
        }
    }

    fn finish_drag_drop(&mut self, window_position: Point, modifiers: Modifiers) {
        let Some(session) = self.drag.take() else {
            return;
        };
        if let Some(target) = session.hovered_target
            && session.effect.is_accepted()
        {
            let local_origin = self
                .node(target)
                .map_or(Point::ZERO, |node| node.bounds.origin);
            let drag_event = DragEvent {
                payload: session.payload,
                source: session.source,
                position: Point::new(
                    window_position.x - local_origin.x,
                    window_position.y - local_origin.y,
                ),
                window_position,
                origin: session.origin,
                modifiers,
            };
            if self.call_on_drop(target, &drag_event) {
                self.invalidate_layout();
            }
            self.call_on_drag_end(
                session.source,
                DragEnd {
                    effect: session.effect,
                    target: Some(target),
                    cancelled: false,
                },
            );
        } else {
            self.call_on_drag_end(
                session.source,
                DragEnd {
                    effect: DropEffect::None,
                    target: None,
                    cancelled: true,
                },
            );
        }
        self.invalidate_paint();
    }

    fn call_on_drag_over(&mut self, id: WidgetId, event: &DragEvent) -> DropEffect {
        let Some(mut widget) = self.node_mut(id).and_then(|node| node.widget.take()) else {
            return DropEffect::None;
        };
        let result = catch_unwind(AssertUnwindSafe(|| widget.on_drag_over(event)));
        if let Some(node) = self.node_mut(id) {
            node.widget = Some(widget);
        }
        match result {
            Ok(effect) => effect,
            Err(payload) => {
                self.report_panic("on_drag_over", payload);
                DropEffect::None
            }
        }
    }

    fn call_on_drag_leave(&mut self, id: WidgetId, drag_payload: &crate::DragPayload) {
        let Some(mut widget) = self.node_mut(id).and_then(|node| node.widget.take()) else {
            return;
        };
        let result = catch_unwind(AssertUnwindSafe(|| widget.on_drag_leave(drag_payload)));
        if let Some(node) = self.node_mut(id) {
            node.widget = Some(widget);
        }
        if let Err(payload) = result {
            self.report_panic("on_drag_leave", payload);
        }
    }

    fn call_on_drop(&mut self, id: WidgetId, event: &DragEvent) -> bool {
        let Some(mut widget) = self.node_mut(id).and_then(|node| node.widget.take()) else {
            return false;
        };
        let result = catch_unwind(AssertUnwindSafe(|| widget.on_drop(event)));
        if let Some(node) = self.node_mut(id) {
            node.widget = Some(widget);
        }
        match result {
            Ok(changed) => changed,
            Err(payload) => {
                self.report_panic("on_drop", payload);
                false
            }
        }
    }

    fn call_on_drag_end(&mut self, id: WidgetId, end: DragEnd) {
        let Some(mut widget) = self.node_mut(id).and_then(|node| node.widget.take()) else {
            return;
        };
        let result = catch_unwind(AssertUnwindSafe(|| widget.on_drag_end(end)));
        if let Some(node) = self.node_mut(id) {
            node.widget = Some(widget);
        }
        if let Err(payload) = result {
            self.report_panic("on_drag_end", payload);
        }
    }

    fn paint_drag_preview(&self, context: &mut PaintContext<'_>) {
        let Some(session) = self.drag.as_ref() else {
            return;
        };
        let Some(preview) = session.preview.as_ref() else {
            return;
        };
        preview.paint(
            context,
            &self.environment,
            session.position,
            session.effect.is_accepted(),
        );
    }

    fn paint_floating(&self, context: &mut PaintContext<'_>) {
        for &id in &self.floating_painters {
            let Some(node) = self.node(id) else {
                continue;
            };
            if !node.visible || !self.is_visible(id) {
                continue;
            }
            let Some(widget) = node.widget.as_ref() else {
                continue;
            };
            widget.paint_floating(context, &self.environment, node.bounds);
        }
    }

    fn is_overlay_root(&self, id: WidgetId) -> bool {
        self.node(id).is_some_and(|node| node.overlay.is_some())
    }

    /// Returns the topmost visible modal overlay root, if one is open.
    fn modal_overlay(&self) -> Option<WidgetId> {
        self.overlay_roots.iter().rev().copied().find(|id| {
            self.is_visible(*id)
                && self
                    .node(*id)
                    .is_some_and(|node| node.overlay.is_some_and(|record| record.modal))
        })
    }

    /// Paints the keyboard focus indicator around the focused control.
    ///
    /// The indicator belongs to the runtime rather than each widget so custom
    /// controls gain an accessible, theme-aware focus marker for free. It is
    /// recorded after the tree and is therefore never covered by descendants.
    /// The resolved [`FocusStyle`] picks the shape: an outer ring, a border
    /// hugging the bounds, a leading bar, a bottom underline, or nothing for
    /// widgets that paint their own.
    fn paint_focus_ring(&self, context: &mut PaintContext<'_>) {
        let Some(id) = self.focused else {
            return;
        };
        let Some(node) = self.node(id) else {
            return;
        };
        if !node.visible || node.bounds.size.width() <= 0.0 || node.bounds.size.height() <= 0.0 {
            return;
        }
        let Some(widget) = node.widget.as_ref() else {
            return;
        };
        if !widget.accepts_focus() {
            return;
        }
        let style = self.resolved_focus_style(node);
        if style == FocusStyle::None {
            return;
        }
        let theme = self.environment.theme();
        let progress = node
            .transition
            .eased(transition_curve(&node.style, theme))
            .focus();
        if progress <= TRANSITION_EPSILON {
            return;
        }
        let bounds = node.bounds;
        // The indicator is painted above the whole tree, so it must re-apply
        // the ancestor clips the tree paint used; otherwise a control scrolled
        // under a sticky header draws its marker over that header.
        let clip = self.visible_clip(id);
        if let Some(region) = clip
            && bounds.intersection(region).is_empty()
        {
            return;
        }
        let corners = node.style.corner_radius_or(theme.corner_radius());
        let color = theme.focus_ring();
        let halo = theme.shadow_subtle();
        let paint_indicator = |context: &mut PaintContext<'_>| {
            Self::paint_focus_shape(context, style, bounds, corners, progress, color, halo);
        };
        if let Some(region) = clip {
            context.with_clip(region, paint_indicator);
        } else {
            paint_indicator(context);
        }
    }

    /// Draws one focus indicator shape; the caller applies the ancestor clip.
    fn paint_focus_shape(
        context: &mut PaintContext<'_>,
        style: FocusStyle,
        bounds: Rect,
        corners: CornerRadii,
        progress: f32,
        color: Color,
        halo: Color,
    ) {
        let alpha = color.alpha * progress;
        match style {
            FocusStyle::Ring => {
                let gap = FOCUS_RING_GAP + (1.0 - progress) * 3.0;
                let ring = Rect::new(
                    Point::new(bounds.origin.x - gap, bounds.origin.y - gap),
                    Size::new(
                        bounds.size.width() + gap * 2.0,
                        bounds.size.height() + gap * 2.0,
                    )
                    .expect("focus ring inflation stays finite"),
                );
                Self::paint_focus_halo(context, ring, corners.expanded(gap), halo, progress);
                let width = FOCUS_RING_WIDTH * (0.5 + progress * 0.5);
                context.stroke_rounded_rect(
                    ring,
                    corners.expanded(gap),
                    width,
                    color.with_alpha(alpha),
                );
            }
            FocusStyle::Border => {
                // The stroke is inset by half its width so it hugs the bounds
                // from the inside, and its outer corner follows the widget's
                // own radius.
                let width = 1.5 * (0.5 + progress * 0.5);
                let inset = width / 2.0;
                let border = Rect::new(
                    Point::new(bounds.origin.x + inset, bounds.origin.y + inset),
                    Size::new(
                        (bounds.size.width() - width).max(0.0),
                        (bounds.size.height() - width).max(0.0),
                    )
                    .expect("focus border stays finite"),
                );
                context.stroke_rounded_rect(
                    border,
                    corners.expanded(-inset).floored(0.0),
                    width,
                    color.with_alpha(alpha),
                );
            }
            FocusStyle::Bar => {
                let height = bounds.size.height();
                let inset = (height * 0.2).clamp(2.0, 6.0);
                let thickness = 3.0 * (0.5 + progress * 0.5);
                let bar = Rect::new(
                    Point::new(bounds.origin.x + 2.0, bounds.origin.y + inset),
                    Size::new(thickness, (height - inset * 2.0).max(1.0))
                        .expect("focus bar stays finite"),
                );
                context.fill_rounded_rect(bar, thickness / 2.0, color.with_alpha(alpha));
            }
            FocusStyle::Underline => {
                let span = (bounds.size.width() - 8.0).max(0.0) * progress;
                if span <= TRANSITION_EPSILON {
                    return;
                }
                let underline = Rect::new(
                    Point::new(
                        bounds.origin.x + (bounds.size.width() - span) / 2.0,
                        bounds.origin.y + bounds.size.height() - 3.0,
                    ),
                    Size::new(span, 2.0).expect("focus underline stays finite"),
                );
                context.fill_rounded_rect(underline, 1.0, color.with_alpha(alpha));
            }
            FocusStyle::None => {}
        }
    }

    /// Paints the soft halo around a focus ring without tinting the control.
    ///
    /// A shadow is a filled blurred rectangle, so the halo records it four
    /// times, each clipped to a band outside the ring: the filled core never
    /// lands on the focused control, only the soft falloff around it does.
    fn paint_focus_halo(
        context: &mut PaintContext<'_>,
        ring: Rect,
        corners: CornerRadii,
        color: Color,
        progress: f32,
    ) {
        const ELEVATION: f32 = 3.0;
        let color = color.with_alpha(color.alpha * progress);
        if color.alpha <= 0.0 {
            return;
        }
        // The blur plus the downward cast offset bounds every band.
        let reach = ELEVATION * 1.35;
        let left = ring.origin.x - reach;
        let top = ring.origin.y - reach;
        let right = ring.right() + reach;
        let bottom = ring.bottom() + reach;
        let band = |x: f32, y: f32, width: f32, height: f32| {
            Rect::new(
                Point::new(x, y),
                Size::new(width, height).expect("focus halo band stays finite"),
            )
        };
        let bands = [
            band(left, top, right - left, ring.origin.y - top),
            band(left, ring.bottom(), right - left, bottom - ring.bottom()),
            band(
                left,
                ring.origin.y,
                ring.origin.x - left,
                ring.size.height(),
            ),
            band(
                ring.right(),
                ring.origin.y,
                right - ring.right(),
                ring.size.height(),
            ),
        ];
        for region in bands {
            context.with_clip(region, |context| {
                context.draw_shadow(ring, corners, ELEVATION, color);
            });
        }
    }

    fn select_target(&self, event: &InputEvent, hit: Option<WidgetId>) -> Option<WidgetId> {
        if let Some(pointer_id) = pointer_id(event) {
            return self
                .pointer_capture
                .get(&pointer_id)
                .copied()
                .filter(|id| self.is_visible(*id))
                .or(hit);
        }
        if matches!(
            event,
            InputEvent::Wheel(_) | InputEvent::Pinch(_) | InputEvent::Rotation(_)
        ) {
            return hit;
        }
        self.focused.filter(|id| self.is_visible(*id))
    }

    fn update_hover(&mut self, event: &InputEvent, hit: Option<WidgetId>) {
        let InputEvent::PointerMove(pointer) = event else {
            return;
        };
        let next = hit;
        let previous = self.hovered.get(&pointer.pointer_id).copied();
        if previous == next {
            return;
        }
        if let Some(previous) = previous {
            self.wake_transition(previous);
        }
        if let Some(next) = next {
            self.wake_transition(next);
        }
        // Hover is a style state even for widgets that do not request a redraw
        // themselves, so the runtime always invalidates the affected subtrees
        // and schedules the next frame.
        if let Some(previous) = previous {
            self.mark_style_dirty(previous);
            self.invalidate_paint_for(previous);
        }
        if let Some(next) = next {
            self.mark_style_dirty(next);
            self.invalidate_paint_for(next);
        }
        if let Some(previous) = previous.filter(|id| self.is_visible(*id)) {
            self.dispatch_synthetic_pointer(previous, &InputEvent::PointerLeave(pointer.clone()));
        }
        if let Some(next) = next {
            self.hovered.insert(pointer.pointer_id, next);
            self.refresh_hovered_nodes();
            self.dispatch_synthetic_pointer(next, &InputEvent::PointerEnter(pointer.clone()));
        } else {
            self.hovered.remove(&pointer.pointer_id);
            self.refresh_hovered_nodes();
        }
    }

    fn dispatch_synthetic_pointer(&mut self, target: WidgetId, event: &InputEvent) -> EventStatus {
        let mut effects = EventEffects {
            propagation_stopped: false,
            pointer_capture: std::mem::take(&mut self.pointer_capture),
            focused: self.focused,
            focus_request: None,
            overlay_dismiss_target: None,
            layout_requested: false,
            redraw_requested: false,
            redraw_rects: Vec::new(),
            window_commands: Vec::new(),
            drag_start: None,
            drag_cancel: false,
        };
        let mut route = std::mem::take(&mut self.route_buffer);
        self.route_into(target, &mut route);
        let mut handled = EventStatus::Ignored;
        let mut capture_stopped = false;
        for id in route.iter().take(route.len().saturating_sub(1)) {
            handled = merge_status(
                handled,
                self.dispatch_to(*id, target, EventPhase::Capture, event, &mut effects),
            );
            if effects.propagation_stopped {
                capture_stopped = true;
                break;
            }
        }
        if !capture_stopped {
            handled = merge_status(
                handled,
                self.dispatch_to(target, target, EventPhase::Target, event, &mut effects),
            );
            if !effects.propagation_stopped {
                for id in route.iter().rev().skip(1) {
                    handled = merge_status(
                        handled,
                        self.dispatch_to(*id, target, EventPhase::Bubble, event, &mut effects),
                    );
                    if effects.propagation_stopped {
                        break;
                    }
                }
            }
        }
        self.route_buffer = route;
        self.finish_event(event, effects);
        handled
    }

    fn dispatch_command(&mut self, key: &drawen_core::KeyEvent) -> bool {
        let focused = self.focused;
        let Some(command) = self.commands.iter().find(|command| {
            if !command.is_enabled() || !command.shortcut().matches(key) {
                return false;
            }
            match command.scope() {
                None => true,
                Some(scope) => {
                    focused.is_some_and(|target| self.is_descendant_or_self(target, scope))
                }
            }
        }) else {
            return false;
        };
        command.activate();
        // The callback may mutate application state without touching the event
        // effects, so a triggered command always invalidates paint.
        self.invalidate_paint();
        true
    }

    fn is_descendant_or_self(&self, target: WidgetId, ancestor: WidgetId) -> bool {
        let mut current = Some(target);
        while let Some(id) = current {
            if id == ancestor {
                return true;
            }
            current = self.node(id).and_then(|node| node.parent);
        }
        false
    }

    /// Returns the traversal direction of a navigational Tab press:
    /// `Some(true)` for Shift+Tab (backward), `Some(false)` for Tab, and
    /// `None` for any other event.
    fn tab_navigation_direction(event: &InputEvent) -> Option<bool> {
        match event {
            InputEvent::KeyDown(key)
                if !key.repeat
                    && key.key == Key::Named(NamedKey::Tab)
                    && (key.modifiers == Modifiers::NONE || key.modifiers == Modifiers::SHIFT) =>
            {
                Some(key.modifiers == Modifiers::SHIFT)
            }
            _ => None,
        }
    }

    /// Moves sequential focus to the next (or previous) focusable node.
    /// Returns false when nothing can take focus.
    fn advance_tab_focus(&mut self, backward: bool) -> bool {
        // A roving tabindex may have moved since the last frame; drain pending
        // property damage so the order reflects the current selection.
        self.drain_property_damage();
        let focusable = self.focusable_nodes();
        if focusable.is_empty() {
            return false;
        }
        let current = self
            .focused
            .and_then(|focused| focusable.iter().position(|id| *id == focused));
        let index = match (current, backward) {
            (Some(index), false) => (index + 1) % focusable.len(),
            (Some(0), true) => focusable.len() - 1,
            (Some(index), true) => index - 1,
            (None, _) => 0,
        };
        self.set_focus(Some(focusable[index]));
        true
    }

    fn focusable_nodes(&self) -> Vec<WidgetId> {
        let mut cache = self.focus_order.borrow_mut();
        if cache.is_none() {
            let mut result = Vec::new();
            // A visible modal traps sequential focus inside its subtree.
            if let Some(modal) = self.modal_overlay() {
                self.collect_focusable(modal, &mut result);
            } else {
                self.collect_focusable(self.root, &mut result);
            }
            // Positive tab indices sort before zero/unspecified values; equal
            // indices retain tree order thanks to the stable sort. The index
            // reads live so a roving tabindex takes effect without a relayout.
            result.sort_by_key(|id| {
                let index = self.node_tab_index(*id).unwrap_or(0);
                (i32::from(index <= 0), index)
            });
            *cache = Some(result);
        }
        cache.as_ref().expect("focus order is populated").clone()
    }

    /// Marks the cached focus order stale after a tree, layout, or overlay
    /// change. The next tab-order query rebuilds it from the live arena.
    fn invalidate_focus_order(&self) {
        *self.focus_order.borrow_mut() = None;
    }

    fn collect_focusable(&self, id: WidgetId, result: &mut Vec<WidgetId>) {
        let Some(node) = self.node(id) else {
            return;
        };
        if !node.visible {
            return;
        }
        if node.accepts_focus && self.node_tab_index(id).is_none_or(|index| index >= 0) {
            result.push(id);
        }
        for child in &node.children {
            self.collect_focusable(*child, result);
        }
    }

    /// Reads a widget's tab index live, so roving tabindex changes (a radio
    /// group moving its single tab stop) take effect without a layout pass.
    fn node_tab_index(&self, id: WidgetId) -> Option<i32> {
        self.node(id)
            .and_then(|node| node.widget.as_ref())
            .and_then(Widget::tab_index)
    }

    /// Returns whether logical `position` hits an interactive shell surface
    /// rather than empty transparent background space.
    ///
    /// Returns `true` if a widget holds pointer capture, a modal overlay is
    /// open, or `position` hits an overlay, floating painter, or non-root
    /// interactive widget (or a childless root). If `position` falls on a
    /// container root's empty background (even when the root widget itself
    /// participates in hit-testing), returns `false` so a compositor can pass
    /// the pointer event straight through to client windows underneath.
    #[must_use]
    pub fn hits_interactive(&self, position: Point) -> bool {
        if self.has_pointer_capture() || self.has_modal_overlay() {
            return true;
        }
        match self.hit_test(position) {
            None => false,
            Some(id) if id == self.root => self
                .node(self.root)
                .is_none_or(|node| node.children.is_empty()),
            Some(_) => true,
        }
    }

    /// Returns the logical bounding rectangles of all visible interactive
    /// top-level surfaces (direct visible children of the root plus visible
    /// overlay roots, or the full viewport when a modal overlay is open).
    ///
    /// Useful for compositors publishing explicit Wayland `wl_region` input
    /// masks for shell layers without manually tracking overlay geometry.
    #[must_use]
    pub fn input_region(&self) -> Vec<Rect> {
        let Some(layout) = self.layout.as_ref() else {
            return Vec::new();
        };
        if self.modal_overlay().is_some() {
            return vec![Rect::new(Point::ZERO, layout.size())];
        }
        let mut rects = Vec::new();
        if let Some(root) = self.node(self.root) {
            if root.children.is_empty() {
                if root.visible
                    && !root.bounds.is_empty()
                    && root
                        .widget
                        .as_ref()
                        .is_some_and(Widget::participates_in_hit_test)
                {
                    rects.push(root.bounds);
                }
            } else {
                for &child_id in &root.children {
                    if self.is_overlay_root(child_id) {
                        continue;
                    }
                    if let Some(child) = self.node(child_id)
                        && child.visible
                        && !child.bounds.is_empty()
                    {
                        rects.push(child.bounds);
                    }
                }
            }
        }
        for &overlay_id in &self.overlay_roots {
            if self.is_visible(overlay_id)
                && let Some(node) = self.node(overlay_id)
                && !node.bounds.is_empty()
            {
                rects.push(node.bounds);
            }
        }
        rects
    }

    /// Returns the topmost interactive widget at logical `position`, or `None`
    /// if `position` falls outside the tree or only over hit-test-transparent
    /// containers.
    ///
    /// Useful for embedded and compositor shell layers (bars, launchers, OSDs,
    /// decorations) deciding whether a pointer event hits the UI layer or
    /// should pass through to a client window underneath.
    #[must_use]
    pub fn hit_test(&self, position: Point) -> Option<WidgetId> {
        self.layout.as_ref()?;
        // Floating painters sit above overlays and the tree. Those that opt in
        // through `hit_test_floating` own their painted regions; the topmost
        // (painted last) wins.
        for &id in self.floating_painters.iter().rev() {
            if !self.is_visible(id) {
                continue;
            }
            if self
                .node(id)
                .and_then(|node| node.widget.as_ref())
                .is_some_and(|widget| widget.hit_test_floating(position))
            {
                return Some(id);
            }
        }
        for id in self.overlay_roots.iter().rev().copied() {
            if !self.is_visible(id) {
                continue;
            }
            if let Some(hit) = self.hit_test_node(id, position) {
                return Some(hit);
            }
        }
        if let Some(modal) = self.modal_overlay() {
            // A modal owns every pointer position in the window, including the
            // scrim around its panel, so clicks never reach the tree behind it.
            return Some(modal);
        }
        self.hit_test_node(self.root, position)
    }

    fn hit_test_node(&self, id: WidgetId, position: Point) -> Option<WidgetId> {
        let node = self.node(id)?;
        if !node.visible || !node.bounds.contains(position) {
            return None;
        }
        let ordered = self.ordered_children(node);
        let children: &[WidgetId] = ordered.as_deref().unwrap_or(&node.children);
        for child in children.iter().rev() {
            if self.is_overlay_root(*child) {
                continue;
            }
            if let Some(hit) = self.hit_test_node(*child, position) {
                return Some(hit);
            }
        }
        node.widget
            .as_ref()
            .expect("widget is present outside layout call")
            .participates_in_hit_test()
            .then_some(id)
    }

    fn route_into(&self, target: WidgetId, route: &mut Vec<WidgetId>) {
        route.clear();
        let mut current = Some(target);
        while let Some(id) = current {
            route.push(id);
            current = self.node(id).and_then(|node| node.parent);
        }
        route.reverse();
    }

    /// Returns whether `id` and all of its ancestors are visible.
    #[must_use]
    pub fn is_visible(&self, id: WidgetId) -> bool {
        let mut current = Some(id);
        while let Some(node_id) = current {
            let Some(node) = self.node(node_id) else {
                return false;
            };
            if !node.visible {
                return false;
            }
            current = node.parent;
        }
        true
    }

    /// Returns whether the node currently contributes pixels to the frame.
    ///
    /// A widget is animation-visible when its retained subtree is laid out
    /// ([`Self::is_visible`]), its bounds carry positive area, they intersect
    /// the viewport and every clipping ancestor, and no modal scrim covers
    /// them. This is the tree-level notion of "on screen": a sticker scrolled
    /// out of a list, a row inside a collapsed expander, a tab whose content is
    /// not laid out, or a spinner dimmed behind a modal dialog all report
    /// `false` even though the window itself is presented. Overlay roots float
    /// free of ancestor clips, so a popover or modal animates regardless of
    /// where its owner sits. Purely visual animations freeze while this is
    /// `false`; widgets that opt in through [`Widget::advances_while_hidden`]
    /// keep their state or media clock running regardless.
    ///
    /// The caller resolves the topmost modal once per pass and passes it in,
    /// so a whole animation pass shares one modality lookup instead of
    /// repeating it per node.
    fn animation_visible(&self, id: WidgetId, modal: Option<WidgetId>) -> bool {
        if !self.is_visible(id) {
            return false;
        }
        let Some(node) = self.node(id) else {
            return false;
        };
        let bounds = node.bounds;
        if bounds.is_empty() || self.under_scrim(id, modal) {
            // Overlay hosts (Modal, Drawer) have empty bounds and sit under
            // the scrim they own, yet their panel paints above it: the host
            // animates whenever its overlay root is visible at or above the
            // topmost modal.
            return self.overlay_host_visible(id, modal);
        }
        match self.visible_clip(id) {
            Some(region) => !bounds.intersection(region).is_empty(),
            None => true,
        }
    }

    /// Whether `id` owns a visible overlay root painting at or above the
    /// topmost modal scrim, so its enter/exit transition keeps advancing.
    fn overlay_host_visible(&self, id: WidgetId, modal: Option<WidgetId>) -> bool {
        let modal_position =
            modal.and_then(|top| self.overlay_roots.iter().position(|root| *root == top));
        self.overlay_roots
            .iter()
            .enumerate()
            .any(|(position, root)| {
                self.node(*root).and_then(|node| node.parent) == Some(id)
                    && self.is_visible(*root)
                    && modal_position.is_none_or(|top| position >= top)
            })
    }

    /// Returns the region a node's pixels are confined to: the viewport
    /// intersected with every clipping ancestor, or `None` when nothing clips.
    ///
    /// Overlay roots escape the normal-tree clips above their owner, matching
    /// the paint order. A missing ancestor yields an empty region so callers
    /// treat the node as hidden rather than unclipped.
    fn visible_clip(&self, id: WidgetId) -> Option<Rect> {
        let node = self.node(id)?;
        let mut clip = self.viewport;
        let mut floating = self.is_overlay_root(id);
        let mut current = node.parent;
        while let Some(ancestor_id) = current {
            let Some(ancestor) = self.node(ancestor_id) else {
                return Some(Rect::ZERO);
            };
            if !floating
                && ancestor
                    .widget
                    .as_deref()
                    .is_some_and(Widget::clips_children)
            {
                let region = ancestor.bounds;
                clip = Some(match clip {
                    Some(existing) => existing.intersection(region),
                    None => region,
                });
            }
            if self.is_overlay_root(ancestor_id) {
                // Above an overlay root the normal-tree clips no longer apply.
                floating = true;
            }
            current = ancestor.parent;
        }
        clip
    }

    /// Returns whether the topmost visible modal's scrim covers the node.
    ///
    /// The overlay layer paints roots in open order and fills the viewport
    /// with a themed scrim before each modal root, so everything painted
    /// before the topmost modal — the normal tree and surfaces opened earlier
    /// — is visually blocked. The modal itself and surfaces opened after it
    /// paint above the scrim and stay animation-visible.
    fn under_scrim(&self, id: WidgetId, modal: Option<WidgetId>) -> bool {
        let Some(modal) = modal else {
            return false;
        };
        let Some(modal_position) = self.overlay_roots.iter().position(|root| *root == modal) else {
            return false;
        };
        let mut current = Some(id);
        while let Some(node_id) = current {
            if let Some(position) = self.overlay_roots.iter().position(|root| *root == node_id) {
                return position < modal_position;
            }
            current = self.node(node_id).and_then(|node| node.parent);
        }
        // Normal-tree content paints below every overlay root.
        true
    }

    /// Returns whether keyboard focus currently sits inside `ancestor`.
    fn focus_within(&self, ancestor: WidgetId) -> bool {
        let mut current = self.focused;
        while let Some(id) = current {
            if id == ancestor {
                return true;
            }
            current = self.node(id).and_then(|node| node.parent);
        }
        false
    }

    /// Moves focus out of an overlay that is about to disappear, restoring it
    /// to the widget that held focus when the overlay opened.
    fn release_overlay_focus(&mut self, overlay: WidgetId) {
        if !self.focus_within(overlay) {
            return;
        }
        let restore = self.overlay_restore_focus.get(&overlay).copied();
        let target = self.overlay_restore_target(restore);
        self.set_focus(target);
    }

    /// Picks a live focus target for a closing overlay.
    ///
    /// The remembered opener may have been removed or hidden while the overlay
    /// was open (a list row scrolled away, a parent deleted). Restoring to a
    /// dead handle would focus nothing, so fall back to the root when it can
    /// take focus, and clear focus otherwise.
    fn overlay_restore_target(&self, restore: Option<WidgetId>) -> Option<WidgetId> {
        let usable = |id: WidgetId| {
            self.is_visible(id) && self.node(id).is_some_and(|node| node.accepts_focus)
        };
        restore
            .filter(|id| usable(*id))
            .or_else(|| usable(self.root).then_some(self.root))
    }

    /// Records the nearest ancestor overlay root that owns `overlay`.
    ///
    /// Ownership follows the retained tree: an overlay opened from inside a
    /// modal or popover subtree closes with that surface. Ancestors register
    /// before descendants during layout, so the walk sees this pass's roots.
    fn remember_overlay_owner(&mut self, overlay: WidgetId, parent: WidgetId) {
        let mut current = Some(parent);
        while let Some(id) = current {
            if self.overlay_roots.contains(&id) {
                self.overlay_owner.insert(overlay, id);
                return;
            }
            current = self.node(id).and_then(|node| node.parent);
        }
        self.overlay_owner.remove(&overlay);
    }

    /// Whether `overlay` is transitively owned by `ancestor` in the layer.
    fn overlay_owned_by(&self, overlay: WidgetId, ancestor: WidgetId) -> bool {
        let mut current = self.overlay_owner.get(&overlay).copied();
        while let Some(owner) = current {
            if owner == ancestor {
                return true;
            }
            current = self.overlay_owner.get(&owner).copied();
        }
        false
    }

    /// Closes still-open overlays owned by a surface that just closed.
    ///
    /// LIFO stacking orders the layer but does not own it: a popover opened
    /// inside a modal must not outlive the modal. Returns whether any owner
    /// widget changed state.
    fn dismiss_owned_overlays(&mut self, closed: WidgetId) -> bool {
        let owned_roots: Vec<WidgetId> = self
            .overlay_roots
            .iter()
            .copied()
            .filter(|id| self.overlay_owned_by(*id, closed))
            .collect();
        let mut changed = false;
        for id in owned_roots {
            let Some(owner) = self.node(id).and_then(|node| node.parent) else {
                continue;
            };
            let dismissed = self
                .node_mut(owner)
                .and_then(|node| node.widget.as_deref_mut())
                .is_some_and(Widget::dismiss_overlay);
            if dismissed {
                self.release_overlay_focus(id);
                changed = true;
            }
        }
        changed
    }

    /// Records the focus target to restore when `overlay` closes.
    ///
    /// Captured once, when the overlay root first registers; later layouts keep
    /// the original opener even after focus moves inside the overlay.
    fn remember_overlay_focus(&mut self, overlay: WidgetId) {
        if self.overlay_restore_focus.contains_key(&overlay) {
            return;
        }
        if let Some(focused) = self.focused
            && !self.focus_within(overlay)
        {
            self.overlay_restore_focus.insert(overlay, focused);
        }
    }

    /// Settles overlays that closed outside the dismissal path.
    ///
    /// Application code can close a surface through its own handle; the next
    /// layout then drops the overlay root without calling `dismiss_overlay`.
    /// Overlays owned by the closed subtree drop with it, but their owner
    /// widgets still hold stale open flags, so ask them to dismiss as well.
    /// Focus restores outermost-first: the outer restore target sits outside
    /// the whole closed chain, and `focus_within` then skips the inner roots.
    /// Also prunes ownership and restore entries for roots no longer open.
    /// Re-resolves every overlay root against the final bounds of its owner.
    ///
    /// During layout an overlay places itself in absolute viewport coordinates,
    /// but each ancestor's `apply_layout` then translates its subtree by the
    /// flow offset, dragging the overlay away from where it was placed. This
    /// pass runs once the whole tree has settled: modals re-center in the
    /// viewport and anchored surfaces re-run [`overlay::place_overlay`] against
    /// the owner's final bounds. Roots are visited in registration order (outer
    /// before inner) so a nested overlay is re-resolved against its owner after
    /// the enclosing overlay has been corrected.
    fn settle_overlay_positions(&mut self, roots: &[WidgetId]) {
        for &id in roots {
            let Some((record, size, parent, current)) = self.node(id).and_then(|node| {
                node.overlay
                    .map(|record| (record, node.bounds.size, node.parent, node.bounds.origin))
            }) else {
                continue;
            };
            let target = if record.modal {
                record.modal_origin.unwrap_or_else(|| {
                    self.viewport.map_or(current, |viewport| {
                        Point::new(
                            viewport.origin.x + (viewport.size.width() - size.width()) / 2.0,
                            viewport.origin.y + (viewport.size.height() - size.height()) / 2.0,
                        )
                    })
                })
            } else if let Some(anchor) = record.anchor {
                let owner_origin = parent
                    .and_then(|owner| self.node(owner))
                    .map_or(Point::ZERO, |owner| owner.bounds.origin);
                let absolute = Rect::new(
                    Point::new(
                        owner_origin.x + anchor.origin.x,
                        owner_origin.y + anchor.origin.y,
                    ),
                    anchor.size,
                );
                overlay::place_overlay(absolute, size, self.viewport, record.options).origin
            } else {
                current
            };
            if current != target {
                self.translate_subtree(id, target);
            }
        }
    }

    fn settle_closed_overlays(&mut self, closed: Vec<WidgetId>) {
        let mut closed: Vec<WidgetId> = closed
            .into_iter()
            .chain(self.overlay_restore_focus.keys().copied())
            .chain(self.overlay_owner.keys().copied())
            .filter(|id| !self.overlay_roots.contains(id))
            .collect();
        closed.sort_unstable();
        closed.dedup();
        // Owners before descendants so focus chains outward deterministically.
        closed.sort_by_key(|id| self.overlay_owner_depth(*id));
        let mut changed = false;
        for id in closed {
            let owned_roots: Vec<WidgetId> = self
                .overlay_owner
                .keys()
                .copied()
                .filter(|child| *child != id && self.overlay_owned_by(*child, id))
                .collect();
            for child in owned_roots {
                if self.overlay_roots.contains(&child) {
                    continue;
                }
                let Some(owner) = self.node(child).and_then(|node| node.parent) else {
                    continue;
                };
                let dismissed = self
                    .node_mut(owner)
                    .and_then(|node| node.widget.as_deref_mut())
                    .is_some_and(Widget::dismiss_overlay);
                changed |= dismissed;
            }
            if self.focus_within(id) {
                let restore = self.overlay_restore_focus.get(&id).copied();
                let target = self.overlay_restore_target(restore);
                self.set_focus(target);
            }
        }
        if changed {
            self.invalidate_layout();
        }
        self.overlay_restore_focus
            .retain(|id, _| self.overlay_roots.contains(id));
        self.overlay_owner
            .retain(|id, _| self.overlay_roots.contains(id));
    }

    /// Number of overlay ancestors above `id` in the ownership chain.
    fn overlay_owner_depth(&self, id: WidgetId) -> usize {
        let mut depth = 0;
        let mut current = self.overlay_owner.get(&id).copied();
        while let Some(owner) = current {
            depth += 1;
            current = self.overlay_owner.get(&owner).copied();
        }
        depth
    }

    fn dispatch_to(
        &mut self,
        id: WidgetId,
        target: WidgetId,
        phase: EventPhase,
        event: &InputEvent,
        effects: &mut EventEffects,
    ) -> EventStatus {
        // A handler may start an animation through a shared handle without
        // invalidating, so rediscover animating widgets before the next frame.
        self.note_animation_discovery();
        let clipboard = Rc::clone(&self.clipboard);
        let origin = self
            .node(id)
            .expect("route contains live nodes")
            .bounds
            .origin;
        let local_event = event::with_local_position(event, origin);
        let result = catch_unwind(AssertUnwindSafe(|| {
            let widget = self
                .node_mut(id)
                .expect("route contains live nodes")
                .widget
                .as_deref_mut()
                .expect("widget is present outside layout call");
            let mut context = EventContext::new(phase, target, id, effects, &clipboard);
            widget.handle_event(&mut context, &local_event)
        }));
        match result {
            Ok(status) => status,
            Err(payload) => {
                effects.propagation_stopped = true;
                self.report_panic("event handler", payload);
                EventStatus::Ignored
            }
        }
    }

    fn finish_event(&mut self, event: &InputEvent, mut effects: EventEffects) {
        if let Some(pointer_id) = pointer_id(event)
            && matches!(
                event,
                InputEvent::PointerUp(_) | InputEvent::PointerCancel(_)
            )
        {
            effects.pointer_capture.remove(&pointer_id);
        }
        self.pointer_capture = effects.pointer_capture;
        let previous_pressed = self.pressed;
        match event {
            InputEvent::PointerDown(_) => {
                self.pressed = pointer_id(event)
                    .and_then(|pointer| self.pointer_capture.get(&pointer).copied());
            }
            InputEvent::PointerUp(_) | InputEvent::PointerCancel(_) => self.pressed = None,
            _ => {}
        }
        if self.pressed != previous_pressed {
            for target in previous_pressed.into_iter().chain(self.pressed) {
                self.wake_transition(target);
            }
        }
        if effects.redraw_requested {
            self.invalidate_paint();
        } else {
            for (id, rect) in effects.redraw_rects {
                let Some(origin) = self.node(id).map(|node| node.bounds.origin) else {
                    continue;
                };
                self.invalidate_rect(Rect::new(
                    Point::new(rect.origin.x + origin.x, rect.origin.y + origin.y),
                    rect.size,
                ));
            }
        }
        self.window_commands.append(&mut effects.window_commands);
        if effects.layout_requested {
            self.invalidate_layout();
        }
        if let Some(target) = effects.overlay_dismiss_target {
            self.dismiss_overlay_containing(target);
        }
        if effects.drag_cancel {
            self.cancel_drag();
        } else if let Some(request) = effects.drag_start {
            self.start_drag_session(request, event);
        }
        let Some(request) = effects.focus_request else {
            return;
        };
        let requested = match request {
            FocusRequest::Set(id) => self
                .node(id)
                .is_some_and(|node| node.accepts_focus)
                .then_some(id),
            FocusRequest::Clear => None,
        };
        self.set_focus(requested);
    }

    fn set_focus(&mut self, requested: Option<WidgetId>) {
        if requested == self.focused {
            return;
        }
        let previous = self.focused;
        self.focused = requested;
        if previous == requested {
            self.redraw_requested = true;
        } else {
            for target in previous.into_iter().chain(requested) {
                self.wake_transition(target);
                self.mark_style_dirty(target);
                self.invalidate_paint_for(target);
            }
        }
        let event = InputEvent::FocusChanged(FocusChanged { focused: requested });
        for target in previous.into_iter().chain(requested) {
            let mut focus_effects = EventEffects {
                propagation_stopped: false,
                pointer_capture: std::mem::take(&mut self.pointer_capture),
                focused: self.focused,
                focus_request: None,
                overlay_dismiss_target: None,
                layout_requested: false,
                redraw_requested: false,
                redraw_rects: Vec::new(),
                window_commands: Vec::new(),
                drag_start: None,
                drag_cancel: false,
            };
            let _ = self.dispatch_to(
                target,
                target,
                EventPhase::Target,
                &event,
                &mut focus_effects,
            );
            // Ancestors observe the transition too: a wrapper such as a
            // Tooltip shows its hint when the anchor gains focus without
            // owning focus itself.
            if !focus_effects.propagation_stopped {
                let mut route = Vec::new();
                self.route_into(target, &mut route);
                for id in route.iter().rev().skip(1) {
                    let _ = self.dispatch_to(
                        *id,
                        target,
                        EventPhase::Bubble,
                        &event,
                        &mut focus_effects,
                    );
                    if focus_effects.propagation_stopped {
                        break;
                    }
                }
            }
            self.pointer_capture = focus_effects.pointer_capture;
            if focus_effects.redraw_requested {
                self.invalidate_paint();
            }
            // A focus change can move geometry: a control that closes its
            // floating list on focus loss requests layout here. Honor it like
            // the normal event path does, or the dropped overlay stays painted.
            if focus_effects.layout_requested {
                self.invalidate_layout();
            }
        }
    }

    fn insert_node(&mut self, widget: Box<dyn StoredWidget>, parent: Option<WidgetId>) -> WidgetId {
        let id = if let Some(index) = self.free_slots.pop() {
            let generation = self.nodes[usize::try_from(index).expect("u32 fits usize")].generation;
            WidgetId::new(index, generation)
        } else {
            let index =
                u32::try_from(self.nodes.len()).expect("widget arena exceeds WidgetId capacity");
            self.nodes.push(ArenaSlot {
                generation: 0,
                node: None,
            });
            WidgetId::new(index, 0)
        };
        // One registration per node entry: append_child, gem expansion, and
        // overlay mounts all funnel through here. Passing `id` lets property
        // changes record localized damage for this widget instead of invalidating
        // the entire frame. Watching is idempotent, so a later watch/bind on
        // the same property only upgrades the damage.
        widget.register_properties(&PropertyRegistration::new(&self.property_damage, id));
        let paints_floating = widget.paints_floating();
        let initially_animating = widget.is_animating();
        let child_index = parent
            .and_then(|parent| self.node(parent))
            .map_or(0, |node| node.children.len());
        let node = Node {
            widget: Some(widget),
            parent,
            children: Vec::new(),
            child_index,
            bounds: Rect::ZERO,
            last_offered_constraints: None,
            last_layout_constraints: None,
            last_layout_result: None,
            layout_dirty: true,
            subtree_layout_dirty: false,
            is_relayout_boundary: false,
            subtree_bounds: Rect::ZERO,
            max_subtree_elevation: 0.0,
            visible: true,
            paint_start: 0,
            paint_end: 0,
            paint_range_shift: 0,
            paint_dirty: PaintDirty::default(),
            paint_order: 0,
            accepts_focus: false,
            focus_style: None,
            style_target: StyleTarget::empty(),
            style: Arc::default(),
            style_dirty: true,
            subtree_style_dirty: false,
            style_initialized: false,
            transition: NodeTransition::default(),
            style_motion: None,
            overlay: None,
            style_overrides: None,
            retained: None,
        };
        self.nodes[usize::try_from(id.index()).expect("u32 fits usize")].node = Some(node);
        if paints_floating {
            // Keep arena-index order so overlapping floating content paints in
            // the same sequence as a full-tree walk would.
            let position = self
                .floating_painters
                .partition_point(|painter| painter.index() < id.index());
            self.floating_painters.insert(position, id);
        }
        self.invalidate_focus_order();
        if initially_animating {
            self.track_animating_widget(id);
        }
        id
    }

    fn deallocate_subtree(&mut self, id: WidgetId) {
        // Collect the whole subtree once, then sweep each interaction index a
        // single time. Retaining per node would rescan every index for each
        // removed widget, turning a k-node removal into O(k·n) arena work.
        let mut removed = Vec::new();
        self.collect_subtree_ids(id, &mut removed);
        for &id in &removed {
            let index = usize::try_from(id.index()).expect("u32 fits usize");
            let slot = &mut self.nodes[index];
            slot.node = None;
            if let Some(next_generation) = slot.generation.checked_add(1) {
                slot.generation = next_generation;
                self.free_slots.push(id.index());
            }
        }
        let removed: HashSet<WidgetId> = removed.into_iter().collect();
        self.pointer_capture
            .retain(|_, captured| !removed.contains(captured));
        self.hovered.retain(|_, hovered| !removed.contains(hovered));
        self.refresh_hovered_nodes();
        self.overlay_roots
            .retain(|overlay| !removed.contains(overlay));
        self.floating_painters
            .retain(|painter| !removed.contains(painter));
        self.transition_active
            .retain(|transition| !removed.contains(transition));
        self.style_motion_active
            .retain(|motion| !removed.contains(motion));
        self.animating_widgets
            .retain(|widget| !removed.contains(widget));
        for id in &removed {
            self.overlay_restore_focus.remove(id);
            self.overlay_owner.remove(id);
            self.sync_keys.remove(id);
        }
        self.overlay_owner
            .retain(|_, owner| !removed.contains(owner));
        if self
            .focused
            .is_some_and(|focused| removed.contains(&focused))
        {
            self.focused = None;
        }
        self.invalidate_focus_order();
    }

    /// Records `id` and its descendants in post-order, the same order in
    /// which the arena slots are freed.
    fn collect_subtree_ids(&self, id: WidgetId, removed: &mut Vec<WidgetId>) {
        let node = self.node(id).expect("node is live");
        for &child in &node.children {
            self.collect_subtree_ids(child, removed);
        }
        removed.push(id);
    }

    fn node(&self, id: WidgetId) -> Option<&Node> {
        let index = usize::try_from(id.index()).ok()?;
        let slot = self.nodes.get(index)?;
        (slot.generation == id.generation()).then_some(slot.node.as_ref()?)
    }

    fn node_mut(&mut self, id: WidgetId) -> Option<&mut Node> {
        let index = usize::try_from(id.index()).ok()?;
        let slot = self.nodes.get_mut(index)?;
        (slot.generation == id.generation()).then_some(slot.node.as_mut()?)
    }

    /// Forces the next layout and paint pass to rebuild retained output.
    ///
    /// [`Self::layout`] deliberately reuses its cached layout when the
    /// constraints are unchanged. Call this after mutating widget state that
    /// participates in layout outside the event system, such as an external
    /// workspace model, data source, or theme.
    pub fn invalidate_layout(&mut self) {
        self.mark_full_damage();
        self.layout = None;
        self.all_layouts_dirty = true;
        self.dirty_relayout_boundaries.clear();
        self.cached_display_list = None;
        self.cached_tree_command_end = 0;
        self.paint_invalidation = PaintInvalidation::Full;
        self.has_self_dirty_nodes = false;
        self.redraw_requested = true;
        self.invalidate_focus_order();
        self.invalidate_semantics();
        self.note_animation_discovery();
    }

    /// Invalidates layout for `id`, stopping at its nearest relayout boundary.
    ///
    /// A node whose size is fixed by tight finite parent constraints (or the
    /// root) is a relayout boundary: changes inside its subtree cannot move
    /// siblings outside it. When a nested boundary catches the invalidation,
    /// `self.layout` and the retained display list outside the boundary stay
    /// intact and only that boundary re-lays out and repaints. When no nested
    /// boundary applies (or overlays are open, or the node has not been laid
    /// out yet), layout walks from the root while clean subtrees with matching
    /// constraints still reuse their cached [`LayoutResult`].
    ///
    /// Stale handles are ignored.
    pub fn invalidate_layout_for(&mut self, id: WidgetId) {
        if self.node(id).is_none() {
            return;
        }
        if self.layout.is_none() || self.all_layouts_dirty {
            self.invalidate_layout();
            return;
        }
        // Walk upward from `id`, marking every node up to the nearest tight
        // relayout boundary dirty so ancestors that depend on `id`'s size
        // re-measure while siblings outside the boundary keep their cached
        // `LayoutResult`.
        let mut current = id;
        let mut boundary = loop {
            let Some(node) = self.node_mut(current) else {
                self.invalidate_layout();
                return;
            };
            node.layout_dirty = true;
            if current != id {
                node.subtree_layout_dirty = true;
            }
            if node.is_relayout_boundary && node.visible && node.last_offered_constraints.is_some()
            {
                break current;
            }
            let Some(parent) = node.parent else {
                break current;
            };
            current = parent;
        };
        // If this nested boundary contains an open overlay root, escalate to
        // the root so overlay anchoring and registration re-run while clean
        // sibling subtrees still reuse their cached `LayoutResult`.
        if boundary != self.root
            && !self.overlay_roots.is_empty()
            && self
                .overlay_roots
                .iter()
                .any(|&overlay| self.is_descendant_or_self(overlay, boundary))
        {
            let mut climb = self.node(boundary).and_then(|node| node.parent);
            while let Some(ancestor) = climb {
                let Some(node) = self.node_mut(ancestor) else {
                    break;
                };
                node.layout_dirty = true;
                node.subtree_layout_dirty = true;
                climb = node.parent;
            }
            boundary = self.root;
        }
        if boundary == self.root {
            // Re-layout from root, but keep `all_layouts_dirty = false` so
            // clean siblings with unchanged constraints hit their per-node
            // `LayoutResult` cache.
            self.mark_full_damage();
            self.layout = None;
            self.dirty_relayout_boundaries.clear();
            self.cached_display_list = None;
            self.cached_tree_command_end = 0;
            self.paint_invalidation = PaintInvalidation::Full;
            self.has_self_dirty_nodes = false;
            self.redraw_requested = true;
            self.invalidate_focus_order();
            self.invalidate_semantics();
            self.note_animation_discovery();
            return;
        }
        if !self.dirty_relayout_boundaries.contains(&boundary) {
            self.dirty_relayout_boundaries.push(boundary);
        }
        self.invalidate_paint_for(boundary);
    }

    fn clear_layout_state(&mut self) {
        self.layout = None;
        self.all_layouts_dirty = true;
        self.dirty_relayout_boundaries.clear();
        self.cached_display_list = None;
        self.cached_tree_command_end = 0;
        self.paint_invalidation = PaintInvalidation::Full;
        self.has_self_dirty_nodes = false;
        self.paint_only_damage = false;
        self.pointer_capture.clear();
        self.invalidate_focus_order();
        self.invalidate_semantics();
        self.note_animation_discovery();
        // The interaction state is about to be dropped; let the affected nodes
        // transition back to their rest state instead of freezing mid-flight.
        let hovered: Vec<WidgetId> = self.hovered.values().copied().collect();
        for target in hovered.into_iter().chain(self.focused) {
            self.wake_transition(target);
            self.mark_style_dirty(target);
        }
        self.hovered.clear();
        self.refresh_hovered_nodes();
        self.overlay_roots.clear();
        self.overlay_restore_focus.clear();
        self.overlay_owner.clear();
        self.focused = None;
    }

    fn report_panic(&mut self, operation: &str, payload: Box<dyn Any + Send>) {
        let message = format!(
            "application widget panicked during {operation}: {}",
            panic_message(payload)
        );
        self.push_diagnostic(Diagnostic::error("drawen-ui", message));
    }

    /// Reports a diagnostic to the external reporter and the retained ring.
    fn push_diagnostic(&mut self, diagnostic: Diagnostic) {
        if let Some(reporter) = &mut self.reporter {
            reporter.report(&diagnostic);
        }
        if self.diagnostics.len() == MAX_RETAINED_DIAGNOSTICS {
            self.diagnostics.remove(0);
        }
        self.diagnostics.push(diagnostic);
    }
}

fn pointer_id(event: &InputEvent) -> Option<PointerId> {
    match event {
        InputEvent::PointerDown(event)
        | InputEvent::PointerMove(event)
        | InputEvent::PointerEnter(event)
        | InputEvent::PointerLeave(event)
        | InputEvent::PointerUp(event)
        | InputEvent::PointerCancel(event) => Some(event.pointer_id),
        InputEvent::PointerMotion(_)
        | InputEvent::Wheel(_)
        | InputEvent::Pinch(_)
        | InputEvent::Rotation(_)
        | InputEvent::KeyDown(_)
        | InputEvent::KeyUp(_)
        | InputEvent::TextInput(_)
        | InputEvent::TextPreedit(_)
        | InputEvent::FocusChanged(_)
        | InputEvent::WindowFocusChanged(_)
        | InputEvent::ModifiersChanged(_)
        | InputEvent::HoveredFile(_)
        | InputEvent::DroppedFile(_)
        | InputEvent::HoveredFileCancelled => None,
    }
}

fn merge_status(left: EventStatus, right: EventStatus) -> EventStatus {
    if left.is_handled() || right.is_handled() {
        EventStatus::Handled
    } else {
        EventStatus::Ignored
    }
}

fn panic_message(payload: Box<dyn Any + Send>) -> String {
    match payload.downcast::<String>() {
        Ok(message) => *message,
        Err(payload) => match payload.downcast::<&'static str>() {
            Ok(message) => (*message).to_owned(),
            Err(_) => "non-string panic payload".to_owned(),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
        sync::Arc,
        time::Duration,
    };

    use drawen_core::{
        Color, Constraints, CornerRadii, InputEvent, Key, Modifiers, NamedKey, Point,
        PointerButton, PointerButtons, PointerEvent, PointerId, Rect, Size, WidgetId,
    };
    use drawen_render::{DisplayCommand, DisplayList, Easing, FrameDamage, PaintContext};

    use crate::{
        Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
        AccessibilityState, ChildLayout, DismissPolicy, EventContext, EventPhase, EventStatus,
        FocusStyle, LayoutContext, LayoutResult, LightTheme, Property, PropertyRegistration,
        PseudoClass, Row, Signal, StyleTarget, Styled, Theme, TransitionStyle, UiEnvironment,
        UiRuntime, UiRuntimeError, Widget, event,
    };

    type EventRecord = (&'static str, EventPhase, Point);
    type Events = Rc<RefCell<Vec<EventRecord>>>;

    struct Recorder {
        size: Size,
        name: &'static str,
        events: Events,
        capture_on_down: bool,
        focus_on_down: bool,
    }

    struct TypedRecorder;

    impl Widget for TypedRecorder {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(Size::ZERO))
        }

        fn style_target(&self) -> StyleTarget {
            StyleTarget::new("button")
        }
    }

    #[test]
    fn clipboard_accessors_share_the_widget_clipboard() {
        let mut runtime = UiRuntime::new(Row::new());
        assert_eq!(runtime.read_clipboard(), None);
        runtime.write_clipboard("hello");
        assert_eq!(runtime.read_clipboard().as_deref(), Some("hello"));
    }

    /// A focusable member whose tab stop roves with a shared selection and
    /// which reports its position within a fixed-size set.
    struct RovingMember {
        index: usize,
        selection: Property<usize>,
        observed: Rc<RefCell<Vec<(WidgetId, u64)>>>,
    }

    impl Widget for RovingMember {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn register_properties(&self, properties: &PropertyRegistration<'_>) {
            properties.paint(&self.selection);
        }

        fn layout(
            &mut self,
            context: &mut LayoutContext<'_>,
            constraints: Constraints,
        ) -> LayoutResult {
            self.observed
                .borrow_mut()
                .push((context.widget_id(), context.layout_pass()));
            LayoutResult::new(constraints.constrain(size(10.0, 10.0)))
        }

        fn accepts_focus(&self) -> bool {
            true
        }

        fn tab_index(&self) -> Option<i32> {
            Some(if self.selection.get() == self.index {
                0
            } else {
                -1
            })
        }

        fn accessibility(&self) -> crate::Accessibility {
            crate::Accessibility::new(crate::AccessibilityRole::RadioButton)
                .with_pos_in_set(self.index + 1, 3)
        }
    }

    type LayoutObservations = Rc<RefCell<Vec<(WidgetId, u64)>>>;
    type RovingFixture = (
        UiRuntime,
        Property<usize>,
        Vec<WidgetId>,
        LayoutObservations,
    );

    fn roving_runtime() -> RovingFixture {
        let selection = Property::new(0_usize);
        let observed = Rc::new(RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::new(Row::new());
        let root = runtime.root();
        let mut ids = Vec::new();
        for index in 0..3 {
            ids.push(
                runtime
                    .append_child(
                        root,
                        RovingMember {
                            index,
                            selection: selection.clone(),
                            observed: Rc::clone(&observed),
                        },
                    )
                    .expect("append member"),
            );
        }
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        (runtime, selection, ids, observed)
    }

    #[test]
    fn layout_context_exposes_the_widget_id_and_a_shared_pass() {
        let (_runtime, _selection, ids, observed) = roving_runtime();
        let observed = observed.borrow();
        assert_eq!(observed.len(), 3);
        for (index, (id, pass)) in observed.iter().enumerate() {
            assert_eq!(*id, ids[index]);
            assert_eq!(*pass, observed[0].1);
        }
        assert!(observed[0].1 > 0);
    }

    #[test]
    fn layout_pass_advances_only_on_a_real_pass() {
        let (mut runtime, _selection, _ids, observed) = roving_runtime();
        let first = observed.borrow().last().expect("a layout pass").1;
        // Same constraints reuse the cached layout: no new pass is recorded.
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        assert_eq!(observed.borrow().last().unwrap().1, first);
        runtime.invalidate_layout();
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        assert!(observed.borrow().last().unwrap().1 > first);
    }

    #[test]
    fn roving_tab_index_moves_the_single_tab_stop_without_relayout() {
        let (mut runtime, selection, ids, _observed) = roving_runtime();
        assert_eq!(runtime.tab_order(), vec![ids[0]]);
        // A paint-only property write refreshes the tab order at the frame
        // boundary, without a layout pass.
        selection.set(2);
        let _ = runtime.take_redraw_request();
        assert_eq!(runtime.tab_order(), vec![ids[2]]);
        selection.set(1);
        let _ = runtime.take_redraw_request();
        assert_eq!(runtime.tab_order(), vec![ids[1]]);
    }

    #[test]
    fn pos_in_set_and_set_size_reach_the_semantic_tree() {
        let (runtime, _selection, ids, _observed) = roving_runtime();
        let tree = runtime.semantic_tree();
        for (index, id) in ids.iter().enumerate() {
            let node = tree.node(*id).expect("member is semantic");
            assert_eq!(node.pos_in_set(), Some(index + 1));
            assert_eq!(node.set_size(), Some(3));
        }
    }

    /// Records focus transitions with the phase they arrived in and whether
    /// the event target is the widget that gained focus.
    type FocusRecord = (&'static str, EventPhase, bool);
    type FocusEvents = Rc<RefCell<Vec<FocusRecord>>>;

    struct FocusWatcher {
        name: &'static str,
        focusable: bool,
        stop: bool,
        observed: FocusEvents,
    }

    impl Widget for FocusWatcher {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(
            &mut self,
            context: &mut LayoutContext<'_>,
            constraints: Constraints,
        ) -> LayoutResult {
            let mut children = Vec::with_capacity(context.child_count());
            for index in 0..context.child_count() {
                let (child, _) = context
                    .layout_child(index, Constraints::loose(constraints.max()))
                    .expect("valid child");
                children.push(ChildLayout::new(child, Point::ZERO));
            }
            LayoutResult::with_children(constraints.constrain(size(10.0, 10.0)), children)
        }

        fn handle_event(
            &mut self,
            context: &mut EventContext<'_>,
            event: &InputEvent,
        ) -> EventStatus {
            if let InputEvent::FocusChanged(focus) = event {
                self.observed.borrow_mut().push((
                    self.name,
                    context.phase(),
                    focus.focused == Some(context.target()),
                ));
                if self.stop && context.phase() == EventPhase::Target {
                    context.stop_propagation();
                }
            }
            EventStatus::Ignored
        }

        fn accepts_focus(&self) -> bool {
            self.focusable
        }
    }

    fn focus_watcher_runtime(stop: bool) -> (UiRuntime, WidgetId, FocusEvents) {
        let observed = Rc::new(RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::new(FocusWatcher {
            name: "root",
            focusable: false,
            stop: false,
            observed: Rc::clone(&observed),
        });
        let anchor = runtime
            .append_child(
                runtime.root(),
                FocusWatcher {
                    name: "anchor",
                    focusable: true,
                    stop,
                    observed: Rc::clone(&observed),
                },
            )
            .expect("add anchor");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        (runtime, anchor, observed)
    }

    #[test]
    fn focus_changed_bubbles_to_ancestors() {
        let (mut runtime, anchor, observed) = focus_watcher_runtime(false);
        runtime.focus_widget(anchor).expect("anchor accepts focus");
        assert_eq!(
            *observed.borrow(),
            vec![
                ("anchor", EventPhase::Target, true),
                ("root", EventPhase::Bubble, true),
            ]
        );
        observed.borrow_mut().clear();
        runtime.clear_focus();
        assert_eq!(
            *observed.borrow(),
            vec![
                ("anchor", EventPhase::Target, false),
                ("root", EventPhase::Bubble, false),
            ]
        );
    }

    #[test]
    fn stopped_focus_change_does_not_bubble() {
        let (mut runtime, anchor, observed) = focus_watcher_runtime(true);
        runtime.focus_widget(anchor).expect("anchor accepts focus");
        assert_eq!(
            *observed.borrow(),
            vec![("anchor", EventPhase::Target, true)]
        );
    }

    /// A semantic node with a configurable role, label, and hidden flag.
    struct SemanticMock {
        role: AccessibilityRole,
        label: Option<&'static str>,
        hidden: bool,
    }

    impl Widget for SemanticMock {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(
            &mut self,
            context: &mut LayoutContext<'_>,
            constraints: Constraints,
        ) -> LayoutResult {
            let mut children = Vec::with_capacity(context.child_count());
            for index in 0..context.child_count() {
                let (child, _) = context
                    .layout_child(index, Constraints::loose(constraints.max()))
                    .expect("valid child");
                children.push(ChildLayout::new(child, Point::ZERO));
            }
            LayoutResult::with_children(constraints.constrain(size(10.0, 10.0)), children)
        }

        fn accepts_focus(&self) -> bool {
            self.role == AccessibilityRole::Button
        }

        fn accessibility(&self) -> Accessibility {
            let mut accessibility = Accessibility::new(self.role);
            if let Some(label) = self.label {
                accessibility = accessibility.with_label(label);
            }
            accessibility.hidden = self.hidden;
            accessibility
        }
    }

    /// A label-like widget that displays plain text for name collection.
    struct TextMock {
        text: &'static str,
    }

    impl Widget for TextMock {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(
            &mut self,
            _context: &mut LayoutContext<'_>,
            constraints: Constraints,
        ) -> LayoutResult {
            LayoutResult::new(constraints.constrain(size(10.0, 10.0)))
        }

        fn accessibility(&self) -> Accessibility {
            Accessibility::new(AccessibilityRole::Label).with_value(self.text)
        }

        fn accessible_text(&self) -> Option<String> {
            Some(self.text.to_owned())
        }
    }

    #[test]
    fn unlabeled_control_takes_its_child_text_as_name() {
        let mut runtime = UiRuntime::new(SemanticMock {
            role: AccessibilityRole::GenericContainer,
            label: None,
            hidden: false,
        });
        let root = runtime.root();
        let button = runtime
            .append_child(
                root,
                SemanticMock {
                    role: AccessibilityRole::Button,
                    label: None,
                    hidden: false,
                },
            )
            .expect("add button");
        runtime
            .append_child(button, TextMock { text: "Save" })
            .expect("add label");
        runtime
            .append_child(button, TextMock { text: "now" })
            .expect("add second label");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let tree = runtime.semantic_tree();
        assert_eq!(
            tree.node(button).expect("button is semantic").label(),
            Some("Save now")
        );
        // A plain container stays unnamed: collection only names controls.
        assert_eq!(tree.node(root).expect("root is semantic").label(), None);
    }

    #[test]
    fn name_collection_skips_focusable_subtrees_and_explicit_labels_win() {
        let mut runtime = UiRuntime::new(SemanticMock {
            role: AccessibilityRole::Button,
            label: Some("Explicit"),
            hidden: false,
        });
        let root = runtime.root();
        runtime
            .append_child(root, TextMock { text: "Ignored" })
            .expect("add label");
        let inner = runtime
            .append_child(
                root,
                SemanticMock {
                    role: AccessibilityRole::Button,
                    label: None,
                    hidden: false,
                },
            )
            .expect("add inner button");
        runtime
            .append_child(inner, TextMock { text: "Inner" })
            .expect("add inner label");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let tree = runtime.semantic_tree();
        assert_eq!(
            tree.node(root).expect("root is semantic").label(),
            Some("Explicit")
        );
        assert_eq!(
            tree.node(inner).expect("inner is semantic").label(),
            Some("Inner")
        );
    }

    #[test]
    fn hidden_tooltip_wrapper_keeps_and_describes_its_anchor() {
        let mut runtime = UiRuntime::new(SemanticMock {
            role: AccessibilityRole::GenericContainer,
            label: None,
            hidden: false,
        });
        let root = runtime.root();
        let wrapper = runtime
            .append_child(
                root,
                SemanticMock {
                    role: AccessibilityRole::Tooltip,
                    label: Some("Refresh the list"),
                    hidden: true,
                },
            )
            .expect("add wrapper");
        let anchor = runtime
            .append_child(
                wrapper,
                SemanticMock {
                    role: AccessibilityRole::Button,
                    label: Some("Refresh"),
                    hidden: false,
                },
            )
            .expect("add anchor");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let tree = runtime.semantic_tree();
        assert!(
            tree.node(wrapper).is_none(),
            "the idle bubble stays out of the tree"
        );
        let node = tree.node(anchor).expect("the anchor stays semantic");
        assert_eq!(node.description(), Some("Refresh the list"));
        assert_eq!(node.parent(), Some(root));
        assert_eq!(
            tree.node(root).expect("root is semantic").children(),
            &[anchor]
        );
        // A showing bubble joins the tree; the anchor keeps its description.
        runtime
            .widget_mut_as::<SemanticMock>(wrapper)
            .expect("wrapper is a mock")
            .hidden = false;
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("relayout succeeds");
        let tree = runtime.semantic_tree();
        assert!(tree.node(wrapper).is_some());
        assert_eq!(
            tree.node(anchor).expect("anchor is semantic").description(),
            Some("Refresh the list")
        );
    }

    /// A selection container that paints two items itself and records the
    /// child actions routed to it.
    struct SyntheticMenu {
        selected: Rc<RefCell<Option<usize>>>,
        child_actions: Rc<RefCell<Vec<(usize, AccessibilityAction)>>>,
    }

    impl Widget for SyntheticMenu {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(size(100.0, 40.0)))
        }

        fn accepts_focus(&self) -> bool {
            true
        }

        fn accessibility(&self) -> Accessibility {
            Accessibility::new(AccessibilityRole::List)
                .with_label("Menu")
                .with_actions(AccessibilityActions::FOCUS | AccessibilityActions::SELECT)
        }

        fn accessibility_children(&self) -> Vec<Accessibility> {
            (0..2)
                .map(|index| {
                    #[allow(clippy::cast_precision_loss)]
                    let top = index as f32 * 20.0;
                    let mut child = Accessibility::new(AccessibilityRole::MenuItem)
                        .with_label(format!("Item {index}"))
                        .with_actions(AccessibilityActions::CLICK)
                        .with_bounds(Rect::new(Point::new(0.0, top), size(100.0, 20.0)));
                    if *self.selected.borrow() == Some(index) {
                        child.states |= AccessibilityState::SELECTED;
                    }
                    child
                })
                .collect()
        }

        fn accessibility_child_action(
            &mut self,
            index: usize,
            action: &AccessibilityAction,
        ) -> bool {
            if index >= 2 {
                return false;
            }
            self.child_actions
                .borrow_mut()
                .push((index, action.clone()));
            if matches!(
                action,
                AccessibilityAction::Click | AccessibilityAction::Select
            ) {
                *self.selected.borrow_mut() = Some(index);
                return true;
            }
            false
        }
    }

    #[test]
    fn synthetic_children_route_actions_and_focus_to_the_owner() {
        let selected = Rc::new(RefCell::new(None));
        let child_actions = Rc::new(RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::new(SyntheticMenu {
            selected: Rc::clone(&selected),
            child_actions: Rc::clone(&child_actions),
        });
        let root = runtime.root();
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let tree = runtime.semantic_tree();
        let children = tree
            .node(root)
            .expect("menu is semantic")
            .children()
            .to_vec();
        assert_eq!(children.len(), 2);
        assert_eq!(
            tree.node(children[1]).expect("item exists").label(),
            Some("Item 1")
        );
        // Synthetic children stay out of the tab order; the owner keeps focus.
        assert_eq!(runtime.tab_order(), vec![root]);

        // A Click on the second item routes to the owner and selects it.
        assert!(runtime.perform_accessibility_action(children[1], &AccessibilityAction::Click));
        assert_eq!(*selected.borrow(), Some(1));
        assert_eq!(
            *child_actions.borrow(),
            vec![(1, AccessibilityAction::Click)]
        );
        // Focus on a synthetic child lands on the owning widget.
        assert!(runtime.perform_accessibility_action(children[0], &AccessibilityAction::Focus));
        assert_eq!(runtime.focused_widget(), Some(root));
        // An out-of-range ordinal is declined, not panicked.
        let stale = WidgetId::new(99, u32::MAX - 1);
        assert!(!runtime.perform_accessibility_action(stale, &AccessibilityAction::Click));
    }

    /// A container that declares SELECT and only handles the Select action.
    struct SelectOnly {
        seen: Rc<RefCell<Vec<AccessibilityAction>>>,
    }

    impl Widget for SelectOnly {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(Size::ZERO))
        }

        fn accepts_focus(&self) -> bool {
            true
        }

        fn accessibility(&self) -> Accessibility {
            Accessibility::new(AccessibilityRole::List).with_actions(AccessibilityActions::SELECT)
        }

        fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
            self.seen.borrow_mut().push(action.clone());
            matches!(action, AccessibilityAction::Select)
        }
    }

    #[test]
    fn click_falls_back_to_select_for_selection_containers() {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::new(SelectOnly {
            seen: Rc::clone(&seen),
        });
        let root = runtime.root();
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        // AccessKit models selection through its default Click action; the
        // runtime retries a declined Click as Select for SELECT containers.
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Click));
        assert_eq!(
            *seen.borrow(),
            vec![AccessibilityAction::Click, AccessibilityAction::Select]
        );
        // Unrelated actions are offered once and declined.
        assert!(!runtime.perform_accessibility_action(root, &AccessibilityAction::Increment));
        assert_eq!(seen.borrow().len(), 3);
    }

    /// A zero-size floating painter that owns a fixed window-space card.
    struct FloatingCard {
        hits: Rc<RefCell<Vec<Point>>>,
    }

    impl Widget for FloatingCard {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, _: Constraints) -> LayoutResult {
            LayoutResult::new(Size::ZERO)
        }

        fn paints_floating(&self) -> bool {
            true
        }

        fn hit_test_floating(&self, position: Point) -> bool {
            Rect::new(Point::new(10.0, 10.0), size(50.0, 20.0)).contains(position)
        }

        fn handle_event(&mut self, _: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
            if let InputEvent::PointerDown(pointer) = event {
                self.hits.borrow_mut().push(pointer.position);
                EventStatus::Handled
            } else {
                EventStatus::Ignored
            }
        }
    }

    #[test]
    fn floating_hit_test_owns_pointer_input_over_a_zero_size_node() {
        let hits = Rc::new(RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::new(FloatingCard {
            hits: Rc::clone(&hits),
        });
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        // Inside the painted card: the zero-size node still receives the click.
        assert_eq!(
            runtime.dispatch_event(&pointer(Point::new(20.0, 15.0), true)),
            EventStatus::Handled
        );
        assert_eq!(*hits.borrow(), vec![Point::new(20.0, 15.0)]);
        // Outside the card: nothing is hit.
        assert_eq!(
            runtime.dispatch_event(&pointer(Point::new(200.0, 200.0), true)),
            EventStatus::Ignored
        );
        assert_eq!(hits.borrow().len(), 1);
    }

    /// On any key press, forwards focus to a target handle supplied later.
    struct FocusForwarder {
        target: Rc<Cell<Option<WidgetId>>>,
    }

    impl Widget for FocusForwarder {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(size(10.0, 10.0)))
        }

        fn accepts_focus(&self) -> bool {
            true
        }

        fn handle_event(
            &mut self,
            context: &mut EventContext<'_>,
            event: &InputEvent,
        ) -> EventStatus {
            if matches!(event, InputEvent::KeyDown(_)) {
                if let Some(target) = self.target.get() {
                    context.focus_widget(target);
                }
                return EventStatus::Handled;
            }
            EventStatus::Ignored
        }
    }

    #[test]
    fn focus_widget_retargets_focus_and_ignores_stale_handles() {
        let target = Rc::new(Cell::new(None));
        let mut runtime = UiRuntime::new(Row::new());
        let root = runtime.root();
        let forwarder = runtime
            .append_child(
                root,
                FocusForwarder {
                    target: Rc::clone(&target),
                },
            )
            .expect("append forwarder");
        let events = Rc::new(RefCell::new(Vec::new()));
        let second = runtime
            .append_child(
                root,
                Recorder {
                    size: size(10.0, 10.0),
                    name: "second",
                    events,
                    capture_on_down: false,
                    focus_on_down: true,
                },
            )
            .expect("append second");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        runtime.focus_widget(forwarder).expect("focus forwarder");
        target.set(Some(second));
        let key = InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(NamedKey::ArrowDown),
            code: drawen_core::KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        let _ = runtime.dispatch_event(&key);
        assert_eq!(runtime.focused_widget(), Some(second));

        // A stale handle clears focus instead of moving it.
        runtime.remove_subtree(second).expect("remove second");
        runtime.focus_widget(forwarder).expect("refocus forwarder");
        let _ = runtime.dispatch_event(&key);
        assert_eq!(runtime.focused_widget(), None);
    }

    #[test]
    fn node_styles_share_the_environment_cache_allocation() {
        let environment =
            UiEnvironment::from_dss(LightTheme, "button { color: #010203; }").expect("valid DSS");
        let mut runtime = UiRuntime::with_environment(Row::new(), environment);
        let button = runtime
            .append_child(runtime.root(), TypedRecorder)
            .expect("root exists");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");

        let target = runtime
            .style_target(button)
            .expect("button is live")
            .clone();
        let resolved = runtime.environment.style_for(&target);
        let node_style = runtime.computed_style(button).expect("button is live");
        // The rule defines every inheritable value the root could contribute,
        // so the node keeps the cached Arc instead of copying the style.
        assert!(Arc::ptr_eq(&resolved, &node_style));
    }

    struct EnvironmentRecorder {
        observed: Rc<RefCell<Vec<(Color, f32, String)>>>,
    }

    struct RepeatedlyPanickingWidget {
        panic_count: Rc<Cell<usize>>,
    }

    struct PaintRecorder;

    struct PropertyView {
        value: Property<u32>,
        painted: Rc<Cell<u32>>,
    }

    struct SizedByProperty {
        width: Property<u32>,
    }

    struct CountingPaintRecorder {
        paints: Rc<Cell<usize>>,
    }

    /// Every `(hover, press, focus)` transition a recorder widget was painted with.
    type ObservedTransitions = Rc<RefCell<Vec<(f32, f32, f32)>>>;

    struct TransitionRecorder {
        observed: ObservedTransitions,
    }

    /// A `card`-typed widget that fills its bounds and records the transition
    /// it was painted with.
    struct Card {
        observed: ObservedTransitions,
    }

    struct TimelineRecorder {
        remaining: std::time::Duration,
        background: bool,
    }

    impl Widget for EnvironmentRecorder {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(
            &mut self,
            context: &mut LayoutContext<'_>,
            constraints: Constraints,
        ) -> LayoutResult {
            let environment = context.environment();
            self.observed.borrow_mut().push((
                environment.theme().background(),
                environment.scale_factor(),
                environment.locale().to_owned(),
            ));
            LayoutResult::new(constraints.constrain(Size::ZERO))
        }

        fn paint(&self, _: &mut PaintContext<'_>, environment: &UiEnvironment, _: Rect) {
            self.observed.borrow_mut().push((
                environment.theme().background(),
                environment.scale_factor(),
                environment.locale().to_owned(),
            ));
        }
    }

    impl Widget for RepeatedlyPanickingWidget {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, _: Constraints) -> LayoutResult {
            self.panic_count.set(self.panic_count.get() + 1);
            panic!("repeated application failure")
        }
    }

    impl Widget for PaintRecorder {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(Size::ZERO))
        }

        fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, _: Rect) {
            context.fill_rect(Rect::ZERO, Color::BLACK);
        }
    }

    impl Widget for PropertyView {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(Size::ZERO))
        }

        fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, _: Rect) {
            self.painted.set(self.value.get());
            context.fill_rect(Rect::ZERO, Color::BLACK);
        }
    }

    impl Widget for SizedByProperty {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            let width = f32::from(u16::try_from(self.width.get()).expect("test width fits"));
            LayoutResult::new(
                constraints.constrain(Size::new(width, 10.0).expect("test size is valid")),
            )
        }
    }

    struct RegisteredProperties {
        tone: Property<u32>,
        width: Property<u32>,
        painted: Rc<Cell<u32>>,
        layouts: Rc<Cell<usize>>,
    }

    impl Widget for RegisteredProperties {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            self.layouts.set(self.layouts.get() + 1);
            let width = f32::from(u16::try_from(self.width.get()).expect("test width fits"));
            LayoutResult::new(
                constraints.constrain(Size::new(width, 10.0).expect("test size is valid")),
            )
        }

        fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, _: Rect) {
            self.painted.set(self.tone.get());
            context.fill_rect(Rect::ZERO, Color::BLACK);
        }

        fn register_properties(&self, properties: &PropertyRegistration<'_>) {
            properties.paint(&self.tone);
            properties.layout(&self.width);
        }
    }

    impl Widget for CountingPaintRecorder {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(Size::ZERO))
        }

        fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, _: Rect) {
            self.paints.set(self.paints.get() + 1);
            context.fill_rect(Rect::ZERO, Color::BLACK);
        }
    }

    impl Widget for TransitionRecorder {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(Size::ZERO))
        }

        fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, _: Rect) {
            let transition = context.transition();
            self.observed.borrow_mut().push((
                transition.hover(),
                transition.press(),
                transition.focus(),
            ));
        }

        fn handle_event(
            &mut self,
            context: &mut EventContext<'_>,
            event: &InputEvent,
        ) -> EventStatus {
            if context.phase() == EventPhase::Target
                && let InputEvent::PointerDown(pointer) = event
            {
                context.capture_pointer(pointer.pointer_id);
                context.request_focus();
            }
            EventStatus::Handled
        }

        fn accepts_focus(&self) -> bool {
            true
        }
    }

    impl Widget for Card {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(
            &mut self,
            context: &mut LayoutContext<'_>,
            constraints: Constraints,
        ) -> LayoutResult {
            let mut children = Vec::with_capacity(context.child_count());
            for index in 0..context.child_count() {
                let (child, _) = context
                    .layout_child(index, Constraints::loose(constraints.max()))
                    .expect("valid child");
                children.push(ChildLayout::new(child, Point::ZERO));
            }
            LayoutResult::with_children(constraints.constrain(size(20.0, 20.0)), children)
        }

        fn style_target(&self) -> StyleTarget {
            StyleTarget::new("card")
        }

        fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
            let transition = context.transition();
            self.observed.borrow_mut().push((
                transition.hover(),
                transition.press(),
                transition.focus(),
            ));
            context.fill_rect(bounds, Color::BLACK);
        }
    }

    impl Widget for TimelineRecorder {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(Size::ZERO))
        }

        fn advance_animation(&mut self, delta: std::time::Duration, _settle: bool) -> bool {
            if self.remaining.is_zero() {
                return false;
            }
            self.remaining = self.remaining.saturating_sub(delta);
            true
        }

        fn is_animating(&self) -> bool {
            !self.remaining.is_zero()
        }

        fn advances_while_hidden(&self) -> bool {
            self.background
        }
    }

    impl Widget for Recorder {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(
            &mut self,
            context: &mut LayoutContext<'_>,
            constraints: Constraints,
        ) -> LayoutResult {
            let mut children = Vec::with_capacity(context.child_count());
            for index in 0..context.child_count() {
                let (child, _) = context
                    .layout_child(index, Constraints::loose(constraints.max()))
                    .expect("valid child");
                children.push(ChildLayout::new(child, Point::ZERO));
            }
            LayoutResult::with_children(constraints.constrain(self.size), children)
        }
        fn handle_event(
            &mut self,
            context: &mut EventContext<'_>,
            event: &InputEvent,
        ) -> EventStatus {
            if let Some(position) = event::pointer_position(event) {
                self.events
                    .borrow_mut()
                    .push((self.name, context.phase(), position));
            }
            if self.capture_on_down
                && context.phase() == EventPhase::Target
                && let InputEvent::PointerDown(pointer) = event
            {
                context.capture_pointer(pointer.pointer_id);
            }
            if self.focus_on_down
                && matches!(event, InputEvent::PointerDown(_))
                && context.phase() == EventPhase::Target
            {
                context.request_focus();
            }
            EventStatus::Handled
        }
        fn accepts_focus(&self) -> bool {
            self.focus_on_down
        }
    }

    fn size(width: f32, height: f32) -> Size {
        Size::new(width, height).expect("valid test size")
    }
    fn pointer(position: Point, down: bool) -> InputEvent {
        let event = PointerEvent {
            pointer_id: PointerId(1),
            position,
            button: Some(PointerButton::Primary),
            buttons: if down {
                PointerButtons::PRIMARY
            } else {
                PointerButtons::NONE
            },
            modifiers: Modifiers::NONE,
            ..Default::default()
        };
        if down {
            InputEvent::PointerDown(event)
        } else {
            InputEvent::PointerUp(event)
        }
    }

    fn pointer_move(position: Point) -> InputEvent {
        InputEvent::PointerMove(PointerEvent {
            pointer_id: PointerId(1),
            position,
            button: None,
            buttons: PointerButtons::NONE,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    #[test]
    fn adding_a_sibling_preserves_existing_widget_ids() {
        let mut runtime = UiRuntime::new(Row::new());
        let root = runtime.root();
        let first = runtime
            .append_child(
                root,
                Recorder {
                    size: size(1.0, 1.0),
                    name: "first",
                    events: Rc::new(RefCell::new(Vec::new())),
                    capture_on_down: false,
                    focus_on_down: false,
                },
            )
            .expect("valid parent");
        let second = runtime
            .append_child(
                root,
                Recorder {
                    size: size(1.0, 1.0),
                    name: "second",
                    events: Rc::new(RefCell::new(Vec::new())),
                    capture_on_down: false,
                    focus_on_down: false,
                },
            )
            .expect("valid parent");

        assert_eq!(runtime.parent(first), Some(root));
        assert_eq!(runtime.children(root), Some([first, second].as_slice()));
        assert_ne!(first, second);
    }

    fn named_leaf(name: &'static str) -> Recorder {
        Recorder {
            size: size(1.0, 1.0),
            name,
            events: Rc::new(RefCell::new(Vec::new())),
            capture_on_down: false,
            focus_on_down: false,
        }
    }

    #[test]
    fn insert_child_places_at_index_and_clamps_out_of_range() {
        let mut runtime = UiRuntime::new(Row::new());
        let root = runtime.root();
        let first = runtime
            .append_child(root, named_leaf("first"))
            .expect("valid parent");
        let third = runtime
            .append_child(root, named_leaf("third"))
            .expect("valid parent");

        let second = runtime
            .insert_child(root, 1, named_leaf("second"))
            .expect("valid parent");
        assert_eq!(
            runtime.children(root),
            Some([first, second, third].as_slice())
        );

        let last = runtime
            .insert_child(root, usize::MAX, named_leaf("last"))
            .expect("clamped index appends");
        assert_eq!(runtime.children(root).map(<[WidgetId]>::len), Some(4));
        assert_eq!(
            runtime.children(root).and_then(<[WidgetId]>::last),
            Some(&last)
        );

        let zeroth = runtime
            .insert_child(root, 0, named_leaf("zeroth"))
            .expect("valid parent");
        assert_eq!(
            runtime.children(root).and_then(<[WidgetId]>::first),
            Some(&zeroth)
        );
        assert_eq!(runtime.parent(second), Some(root));

        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout after inserts succeeds");
        let stale = WidgetId::new(999, 0);
        assert_eq!(
            runtime.insert_child(stale, 0, named_leaf("orphan")),
            Err(UiRuntimeError::InvalidWidgetId)
        );
    }

    #[test]
    fn move_child_reparents_preserving_handles_focus_and_bindings() {
        let mut runtime = UiRuntime::new(Row::new());
        let root = runtime.root();
        let left = runtime
            .append_child(root, Row::new())
            .expect("valid parent");
        let right = runtime
            .append_child(root, Row::new())
            .expect("valid parent");
        let leaf = runtime
            .append_child(
                left,
                Recorder {
                    size: size(2.0, 2.0),
                    name: "leaf",
                    events: Rc::new(RefCell::new(Vec::new())),
                    capture_on_down: false,
                    focus_on_down: true,
                },
            )
            .expect("valid parent");
        let grandchild = runtime
            .append_child(leaf, named_leaf("grandchild"))
            .expect("valid parent");
        let source = Property::new(10_u32);
        let width = Property::new(10_u32);
        let view = runtime
            .append_child(
                leaf,
                RegisteredProperties {
                    tone: Property::new(1_u32),
                    width: width.clone(),
                    painted: Rc::new(Cell::new(0)),
                    layouts: Rc::new(Cell::new(0)),
                },
            )
            .expect("valid parent");
        let _binding = runtime.bind_layout(&width, &source);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        runtime.focus_widget(leaf).expect("leaf is live");
        assert_eq!(runtime.focused_widget(), Some(leaf));
        let _ = runtime.take_redraw_request();

        runtime.move_child(leaf, right, 0).expect("move succeeds");
        assert_eq!(runtime.parent(leaf), Some(right));
        assert_eq!(runtime.parent(grandchild), Some(leaf));
        assert_eq!(runtime.parent(view), Some(leaf));
        assert_eq!(runtime.children(right), Some([leaf].as_slice()));
        assert_eq!(runtime.children(left), Some([].as_slice()));
        assert_eq!(runtime.focused_widget(), Some(leaf));
        assert!(runtime.take_redraw_request(), "move invalidates");

        // The binding addresses properties, not tree positions: it survives.
        source.set(48);
        assert!(runtime.take_redraw_request());
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout after move succeeds");
        assert!(
            (runtime.bounds(view).expect("view is laid out").size.width() - 48.0).abs()
                < f32::EPSILON
        );
        assert_eq!(runtime.focused_widget(), Some(leaf));
    }

    #[test]
    fn move_child_reorders_within_one_parent() {
        let mut runtime = UiRuntime::new(Row::new());
        let root = runtime.root();
        let a = runtime.append_child(root, named_leaf("a")).expect("root");
        let b = runtime.append_child(root, named_leaf("b")).expect("root");
        let c = runtime.append_child(root, named_leaf("c")).expect("root");

        runtime.move_child(a, root, 2).expect("reorder succeeds");
        assert_eq!(runtime.children(root), Some([b, c, a].as_slice()));
        runtime.move_child(a, root, 0).expect("reorder succeeds");
        assert_eq!(runtime.children(root), Some([a, b, c].as_slice()));
        runtime
            .move_child(c, root, usize::MAX)
            .expect("clamped index is a no-op at the end");
        assert_eq!(runtime.children(root), Some([a, b, c].as_slice()));
    }

    #[test]
    fn move_child_rejects_cycles_the_root_and_overlay_roots() {
        let mut runtime = UiRuntime::new(Row::new());
        let root = runtime.root();
        let branch = runtime.append_child(root, Row::new()).expect("root");
        let leaf = runtime
            .append_child(branch, named_leaf("leaf"))
            .expect("branch");

        assert_eq!(
            runtime.move_child(root, branch, 0),
            Err(UiRuntimeError::InvalidWidgetId)
        );
        assert_eq!(
            runtime.move_child(branch, branch, 0),
            Err(UiRuntimeError::InvalidMove)
        );
        assert_eq!(
            runtime.move_child(branch, leaf, 0),
            Err(UiRuntimeError::InvalidMove)
        );
        let stale = WidgetId::new(999, 0);
        assert_eq!(
            runtime.move_child(stale, root, 0),
            Err(UiRuntimeError::InvalidWidgetId)
        );
        assert_eq!(
            runtime.move_child(leaf, stale, 0),
            Err(UiRuntimeError::InvalidWidgetId)
        );
        runtime.overlay_roots.push(leaf);
        assert_eq!(
            runtime.move_child(leaf, root, 0),
            Err(UiRuntimeError::InvalidMove)
        );
        assert_eq!(
            runtime.parent(leaf),
            Some(branch),
            "rejected moves change nothing"
        );
    }

    #[test]
    fn removing_a_node_invalidates_its_generation() {
        let mut runtime = UiRuntime::new(Row::new());
        let root = runtime.root();
        let first = runtime
            .append_child(
                root,
                Recorder {
                    size: size(1.0, 1.0),
                    name: "first",
                    events: Rc::new(RefCell::new(Vec::new())),
                    capture_on_down: false,
                    focus_on_down: false,
                },
            )
            .expect("valid parent");
        runtime.remove_subtree(first).expect("remove child");
        let second = runtime
            .append_child(
                root,
                Recorder {
                    size: size(1.0, 1.0),
                    name: "second",
                    events: Rc::new(RefCell::new(Vec::new())),
                    capture_on_down: false,
                    focus_on_down: false,
                },
            )
            .expect("valid parent");

        assert_eq!(first.index(), second.index());
        assert_ne!(first.generation(), second.generation());
        assert_ne!(first, second);
        assert!(runtime.bounds(first).is_none());
        assert_eq!(
            runtime.remove_subtree(first),
            Err(UiRuntimeError::InvalidWidgetId)
        );
    }

    #[test]
    fn removing_a_subtree_clears_focus_and_pointer_capture() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::new(Recorder {
            size: size(10.0, 10.0),
            name: "root",
            events: Rc::clone(&events),
            capture_on_down: false,
            focus_on_down: false,
        });
        let branch = runtime
            .append_child(
                runtime.root(),
                Recorder {
                    size: size(10.0, 10.0),
                    name: "branch",
                    events: Rc::clone(&events),
                    capture_on_down: false,
                    focus_on_down: false,
                },
            )
            .expect("add branch");
        let target = runtime
            .append_child(
                branch,
                Recorder {
                    size: size(10.0, 10.0),
                    name: "target",
                    events,
                    capture_on_down: true,
                    focus_on_down: true,
                },
            )
            .expect("add target");

        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let _ = runtime.dispatch_event(&pointer(Point::new(5.0, 5.0), true));
        assert_eq!(runtime.focused_widget(), Some(target));
        assert_eq!(runtime.pointer_capture(PointerId(1)), Some(target));

        runtime
            .remove_subtree(branch)
            .expect("remove focused branch");

        assert_eq!(runtime.focused_widget(), None);
        assert_eq!(runtime.pointer_capture(PointerId(1)), None);
    }

    #[test]
    fn routes_events_through_runtime_owned_tree_with_local_coordinates() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::new(Recorder {
            size: size(20.0, 10.0),
            name: "root",
            events: Rc::clone(&events),
            capture_on_down: false,
            focus_on_down: false,
        });
        let parent = runtime
            .append_child(
                runtime.root(),
                Recorder {
                    size: size(20.0, 10.0),
                    name: "parent",
                    events: Rc::clone(&events),
                    capture_on_down: false,
                    focus_on_down: false,
                },
            )
            .expect("add parent");
        runtime
            .append_child(
                parent,
                Recorder {
                    size: size(20.0, 10.0),
                    name: "target",
                    events: Rc::clone(&events),
                    capture_on_down: false,
                    focus_on_down: false,
                },
            )
            .expect("add target");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        assert_eq!(
            runtime.dispatch_event(&pointer(Point::new(15.0, 5.0), true)),
            EventStatus::Handled
        );
        assert_eq!(
            *events.borrow(),
            vec![
                ("root", EventPhase::Capture, Point::new(15.0, 5.0)),
                ("parent", EventPhase::Capture, Point::new(15.0, 5.0)),
                ("target", EventPhase::Target, Point::new(15.0, 5.0)),
                ("parent", EventPhase::Bubble, Point::new(15.0, 5.0)),
                ("root", EventPhase::Bubble, Point::new(15.0, 5.0)),
            ]
        );
    }

    #[test]
    fn routes_events_through_the_updated_tree_after_a_removal() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::new(Recorder {
            size: size(10.0, 10.0),
            name: "root",
            events: Rc::clone(&events),
            capture_on_down: false,
            focus_on_down: false,
        });
        let removed = runtime
            .append_child(
                runtime.root(),
                Recorder {
                    size: size(10.0, 10.0),
                    name: "removed",
                    events: Rc::clone(&events),
                    capture_on_down: false,
                    focus_on_down: false,
                },
            )
            .expect("add first child");
        runtime
            .append_child(
                runtime.root(),
                Recorder {
                    size: size(10.0, 10.0),
                    name: "remaining",
                    events: Rc::clone(&events),
                    capture_on_down: false,
                    focus_on_down: false,
                },
            )
            .expect("add second child");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("initial layout succeeds");
        let _ = runtime.dispatch_event(&pointer(Point::new(5.0, 5.0), true));
        assert_eq!(events.borrow()[1].0, "remaining");
        events.borrow_mut().clear();

        runtime.remove_subtree(removed).expect("remove first child");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("updated layout succeeds");
        assert_eq!(
            runtime.dispatch_event(&pointer(Point::new(5.0, 5.0), true)),
            EventStatus::Handled
        );
        assert_eq!(
            *events.borrow(),
            vec![
                ("root", EventPhase::Capture, Point::new(5.0, 5.0)),
                ("remaining", EventPhase::Target, Point::new(5.0, 5.0)),
                ("root", EventPhase::Bubble, Point::new(5.0, 5.0)),
            ]
        );
    }

    #[test]
    fn captured_pointer_routes_outside_original_bounds() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::new(Row::new());
        let root = runtime.root();
        runtime
            .append_child(
                root,
                Recorder {
                    size: size(10.0, 10.0),
                    name: "capturing",
                    events: Rc::clone(&events),
                    capture_on_down: true,
                    focus_on_down: false,
                },
            )
            .expect("add child");
        runtime
            .append_child(
                root,
                Recorder {
                    size: size(10.0, 10.0),
                    name: "other",
                    events: Rc::clone(&events),
                    capture_on_down: false,
                    focus_on_down: false,
                },
            )
            .expect("add child");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let _ = runtime.dispatch_event(&pointer(Point::new(5.0, 5.0), true));
        let _ = runtime.dispatch_event(&pointer(Point::new(15.0, 5.0), false));
        assert!(runtime.pointer_capture(PointerId(1)).is_none());
        assert_eq!(
            events.borrow().last().map(|event| event.0),
            Some("capturing")
        );
    }

    #[test]
    fn window_focus_loss_cancels_captures_clears_hover_and_focus() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::new(Recorder {
            size: size(10.0, 10.0),
            name: "root",
            events: Rc::clone(&events),
            capture_on_down: true,
            focus_on_down: true,
        });
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let _ = runtime.dispatch_event(&pointer(Point::new(5.0, 5.0), true));
        let _ = runtime.dispatch_event(&InputEvent::PointerMove(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(5.0, 5.0),
            button: None,
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        }));
        assert_eq!(runtime.pointer_capture(PointerId(1)), Some(runtime.root()));
        assert_eq!(runtime.focused_widget(), Some(runtime.root()));
        let events_before_loss = events.borrow().len();

        assert_eq!(
            runtime.dispatch_event(&InputEvent::WindowFocusChanged(false)),
            EventStatus::Handled
        );

        assert!(runtime.pointer_capture(PointerId(1)).is_none());
        assert!(runtime.focused_widget().is_none());
        let events = events.borrow();
        assert_eq!(events.len(), events_before_loss + 2);
        assert_eq!(events[events_before_loss].2, Point::ZERO);
        assert_eq!(events[events_before_loss + 1].2, Point::ZERO);
    }

    #[test]
    fn paints_a_focus_ring_outside_the_focused_widget() {
        let mut runtime = UiRuntime::new(Recorder {
            size: size(10.0, 10.0),
            name: "root",
            events: Rc::new(RefCell::new(Vec::new())),
            capture_on_down: false,
            focus_on_down: true,
        });
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let _ = runtime.dispatch_event(&pointer(Point::new(5.0, 5.0), true));
        assert_eq!(runtime.focused_widget(), Some(runtime.root()));
        runtime.settle_animations();

        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");

        let ring_rect = Rect::new(Point::new(-2.0, -2.0), size(14.0, 14.0));
        let mut shadows = 0;
        let mut stroke = None;
        let mut clip: Option<Rect> = None;
        for command in display_list.commands() {
            match command {
                DisplayCommand::PushClip { rect } => clip = Some(*rect),
                DisplayCommand::PopClip => clip = None,
                DisplayCommand::Shadow { blur, color, .. } => {
                    shadows += 1;
                    assert!(*blur > 0.0);
                    assert_eq!(*color, LightTheme.shadow_subtle());
                    let region = clip.expect("halo shadow is clipped");
                    assert!(
                        region.intersection(ring_rect).is_empty(),
                        "halo band must stay outside the ring"
                    );
                }
                DisplayCommand::StrokeRoundedRect {
                    rect,
                    corners,
                    width,
                    color,
                } => {
                    assert!(stroke.is_none(), "expected exactly one focus ring stroke");
                    assert!(corners.is_uniform_circle());
                    stroke = Some((*rect, corners.radii.top_left, *width, *color));
                }
                _ => {}
            }
        }
        assert_eq!(shadows, 4, "halo paints one clipped shadow per outer band");
        let (rect, radius, width, color) = stroke.expect("focus ring stroke");
        assert_eq!(rect, ring_rect);
        assert!((radius - 10.0).abs() < f32::EPSILON);
        assert!((width - 2.0).abs() < f32::EPSILON);
        assert_eq!(color, LightTheme.focus_ring());
    }

    fn focused_recorder() -> UiRuntime {
        let mut runtime = UiRuntime::new(Recorder {
            size: size(10.0, 10.0),
            name: "root",
            events: Rc::new(RefCell::new(Vec::new())),
            capture_on_down: false,
            focus_on_down: true,
        });
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let _ = runtime.dispatch_event(&pointer(Point::new(5.0, 5.0), true));
        runtime.settle_animations();
        runtime
    }

    fn painted_commands(runtime: &mut UiRuntime) -> DisplayList {
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        list
    }

    #[test]
    fn focus_style_border_hugs_the_bounds_with_the_widget_radius() {
        let mut runtime = focused_recorder();
        runtime
            .set_focus_style(runtime.root(), FocusStyle::Border)
            .expect("root is live");
        let list = painted_commands(&mut runtime);
        let [
            DisplayCommand::StrokeRoundedRect {
                rect,
                corners,
                width,
                color,
            },
        ] = list.commands()
        else {
            panic!("expected exactly one focus border stroke");
        };
        assert_eq!(*rect, Rect::new(Point::new(0.75, 0.75), size(8.5, 8.5)));
        assert!(corners.is_uniform_circle());
        assert!(
            (corners.radii.top_left - (LightTheme.corner_radius() - 0.75)).abs() < f32::EPSILON
        );
        assert!((*width - 1.5).abs() < f32::EPSILON);
        assert_eq!(*color, LightTheme.focus_ring());
    }

    #[test]
    fn focus_style_bar_paints_a_leading_bar_inside_the_bounds() {
        let mut runtime = focused_recorder();
        runtime
            .set_focus_style(runtime.root(), FocusStyle::Bar)
            .expect("root is live");
        let list = painted_commands(&mut runtime);
        let [
            DisplayCommand::FillRoundedRect {
                rect,
                corners,
                color,
            },
        ] = list.commands()
        else {
            panic!("expected exactly one focus bar fill");
        };
        assert_eq!(*rect, Rect::new(Point::new(2.0, 2.0), size(3.0, 6.0)));
        assert!(corners.is_uniform_circle());
        assert!((corners.radii.top_left - 1.5).abs() < f32::EPSILON);
        assert_eq!(*color, LightTheme.focus_ring());
    }

    #[test]
    fn focus_style_underline_paints_along_the_bottom_edge() {
        let mut runtime = focused_recorder();
        runtime
            .set_focus_style(runtime.root(), FocusStyle::Underline)
            .expect("root is live");
        let list = painted_commands(&mut runtime);
        let [
            DisplayCommand::FillRoundedRect {
                rect,
                corners,
                color,
            },
        ] = list.commands()
        else {
            panic!("expected exactly one focus underline fill");
        };
        assert_eq!(*rect, Rect::new(Point::new(4.0, 7.0), size(2.0, 2.0)));
        assert!(corners.is_uniform_circle());
        assert!((corners.radii.top_left - 1.0).abs() < f32::EPSILON);
        assert_eq!(*color, LightTheme.focus_ring());
    }

    #[test]
    fn focus_style_none_paints_no_indicator() {
        let mut runtime = focused_recorder();
        runtime
            .set_focus_style(runtime.root(), FocusStyle::None)
            .expect("root is live");
        assert_eq!(painted_commands(&mut runtime).commands(), []);
    }

    struct OwnFocus;

    impl Widget for OwnFocus {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(size(10.0, 10.0)))
        }

        fn style_target(&self) -> StyleTarget {
            StyleTarget::new("own-focus")
        }

        fn accepts_focus(&self) -> bool {
            true
        }

        fn focus_style(&self) -> Option<FocusStyle> {
            Some(FocusStyle::None)
        }
    }

    #[test]
    fn widget_focus_opinion_suppresses_the_ring_and_dss_overrides_it() {
        let mut runtime = UiRuntime::new(OwnFocus);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        runtime.focus_widget(runtime.root()).expect("root focuses");
        runtime.settle_animations();
        assert_eq!(
            runtime.focus_style(runtime.root()).expect("root is live"),
            FocusStyle::None
        );
        assert_eq!(painted_commands(&mut runtime).commands(), []);

        // An explicit DSS declaration wins over the widget's opinion.
        let environment = UiEnvironment::from_dss(LightTheme, "own-focus { focus-style: ring; }")
            .expect("valid DSS");
        let mut styled = UiRuntime::with_environment(OwnFocus, environment);
        styled
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        styled.focus_widget(styled.root()).expect("root focuses");
        styled.settle_animations();
        assert_eq!(
            styled.focus_style(styled.root()).expect("root is live"),
            FocusStyle::Ring
        );
        let list = painted_commands(&mut styled);
        let ring_strokes = |list: &DisplayList| {
            list.commands()
                .iter()
                .filter(|command| matches!(command, DisplayCommand::StrokeRoundedRect { .. }))
                .count()
        };
        assert_eq!(ring_strokes(&list), 1);

        // The runtime override wins over DSS, and clearing restores it.
        styled
            .set_focus_style(styled.root(), FocusStyle::None)
            .expect("root is live");
        assert_eq!(painted_commands(&mut styled).commands(), []);
        styled
            .clear_focus_style(styled.root())
            .expect("root is live");
        assert_eq!(ring_strokes(&painted_commands(&mut styled)), 1);
    }

    #[test]
    fn root_focus_style_token_feeds_the_theme_default() {
        let environment = UiEnvironment::from_dss(LightTheme, ":root { focus-style: underline; }")
            .expect("valid DSS");
        assert_eq!(environment.theme().focus_style(), FocusStyle::Underline);
        let mut runtime = UiRuntime::with_environment(
            Recorder {
                size: size(10.0, 10.0),
                name: "root",
                events: Rc::new(RefCell::new(Vec::new())),
                capture_on_down: false,
                focus_on_down: true,
            },
            environment,
        );
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let _ = runtime.dispatch_event(&pointer(Point::new(5.0, 5.0), true));
        runtime.settle_animations();
        assert!(matches!(
            painted_commands(&mut runtime).commands(),
            [DisplayCommand::FillRoundedRect { .. }]
        ));
    }

    #[test]
    fn ime_cursor_area_offsets_the_focused_caret_by_node_bounds() {
        struct OffsetHost;
        struct CaretReporter;

        impl Widget for OffsetHost {
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }

            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }

            fn layout(
                &mut self,
                context: &mut LayoutContext<'_>,
                constraints: Constraints,
            ) -> LayoutResult {
                let (child, _) = context
                    .layout_child(0, Constraints::loose(constraints.max()))
                    .expect("valid child");
                LayoutResult::with_children(
                    constraints.constrain(size(200.0, 100.0)),
                    vec![ChildLayout::new(child, Point::new(30.0, 40.0))],
                )
            }
        }

        impl Widget for CaretReporter {
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }

            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }

            fn layout(
                &mut self,
                _: &mut LayoutContext<'_>,
                constraints: Constraints,
            ) -> LayoutResult {
                LayoutResult::new(constraints.constrain(size(60.0, 20.0)))
            }

            fn accepts_focus(&self) -> bool {
                true
            }

            fn ime_cursor_area(&self) -> Option<Rect> {
                Some(Rect::new(Point::new(5.0, 7.0), size(1.0, 12.0)))
            }
        }

        let mut runtime = UiRuntime::new(OffsetHost);
        let root = runtime.root();
        let caret = runtime
            .append_child(root, CaretReporter)
            .expect("child appends");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");

        assert_eq!(runtime.ime_cursor_area(), None, "no focus, no caret area");
        runtime.focus_widget(caret).expect("focus succeeds");
        assert_eq!(
            runtime.ime_cursor_area(),
            Some(Rect::new(Point::new(35.0, 47.0), size(1.0, 12.0)))
        );
        runtime.clear_focus();
        assert_eq!(runtime.ime_cursor_area(), None);
    }

    struct Surface {
        open: Rc<Cell<bool>>,
        modal: bool,
        size: Size,
    }

    impl Widget for Surface {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(
            &mut self,
            context: &mut LayoutContext<'_>,
            constraints: Constraints,
        ) -> LayoutResult {
            let mut children = Vec::new();
            if self.open.get() && context.child_count() > 0 {
                if self.modal {
                    let (panel, _, origin) = context
                        .layout_child_modal(0, Constraints::loose(self.size), DismissPolicy::Light)
                        .expect("modal child");
                    children.push(ChildLayout::new(panel, origin));
                    return LayoutResult::with_children(Size::ZERO, children);
                }
                let (panel, _, origin, _) = context
                    .layout_child_overlay(
                        0,
                        Constraints::loose(self.size),
                        Rect::new(Point::ZERO, self.size),
                        super::OverlayOptions::new(super::overlay::OverlayPlacement::bottom()),
                    )
                    .expect("overlay child");
                children.push(ChildLayout::new(panel, origin));
            }
            // Remaining children (an action row) stay in normal layout.
            for index in 1..context.child_count() {
                let (child, _) = context
                    .layout_child(index, Constraints::loose(constraints.max()))
                    .expect("normal child");
                children.push(ChildLayout::new(child, Point::ZERO));
            }
            LayoutResult::with_children(constraints.constrain(self.size), children)
        }

        fn dismiss_overlay(&mut self) -> bool {
            if self.open.get() {
                self.open.set(false);
                true
            } else {
                false
            }
        }

        fn accepts_focus(&self) -> bool {
            true
        }
    }

    struct Action;

    impl Widget for Action {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(size(40.0, 10.0)))
        }

        fn handle_event(
            &mut self,
            context: &mut EventContext<'_>,
            event: &InputEvent,
        ) -> EventStatus {
            if context.phase() == EventPhase::Target && matches!(event, InputEvent::PointerDown(_))
            {
                context.request_overlay_dismiss();
                return EventStatus::Handled;
            }
            EventStatus::Ignored
        }
    }

    #[test]
    fn closing_a_surface_cascades_to_overlays_opened_inside_it() {
        let modal_open = Rc::new(Cell::new(true));
        let popover_open = Rc::new(Cell::new(true));
        let mut runtime = UiRuntime::new(Surface {
            open: Rc::clone(&modal_open),
            modal: true,
            size: size(120.0, 80.0),
        });
        let root = runtime.root();
        let popover = runtime
            .append_child(
                root,
                Surface {
                    open: Rc::clone(&popover_open),
                    modal: false,
                    size: size(60.0, 20.0),
                },
            )
            .expect("popover host");
        let content = runtime
            .append_child(
                popover,
                Solid {
                    size: size(60.0, 40.0),
                    color: Color::BLACK,
                    name: "content",
                    hits: Rc::new(RefCell::new(Vec::new())),
                },
            )
            .expect("content");
        let action = runtime.append_child(popover, Action).expect("action");
        let viewport = Constraints::tight(size(320.0, 240.0)).expect("valid constraints");
        runtime.layout(viewport).expect("layout succeeds");
        runtime.focus_widget(content).expect("content focuses");

        // The action sits inside the modal but outside the popover; dismissing
        // its surrounding surface must close the popover in the same pass.
        let bounds = runtime.bounds(action).expect("action has bounds");
        let _ = runtime.dispatch_event(&pointer(
            Point::new(bounds.origin.x + 5.0, bounds.origin.y + 5.0),
            true,
        ));
        assert!(!modal_open.get(), "modal closes");
        assert!(
            !popover_open.get(),
            "popover inside the modal closes with it"
        );

        // Reopening the modal must not resurrect the stale popover.
        modal_open.set(true);
        runtime.invalidate_layout();
        runtime.layout(viewport).expect("reopen layout succeeds");
        assert!(!popover_open.get());

        // Closing through the handle (no dismiss call) also cascades.
        popover_open.set(true);
        runtime.invalidate_layout();
        runtime
            .layout(viewport)
            .expect("popover opens inside the modal");
        modal_open.set(false);
        runtime.invalidate_layout();
        runtime
            .layout(viewport)
            .expect("modal closes through the handle");
        assert!(
            !popover_open.get(),
            "settle pass dismisses overlays orphaned by a handle close"
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn a_removed_opener_falls_back_to_the_root_for_focus() {
        use std::cell::Cell;

        struct Host;

        impl Widget for Host {
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }

            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }

            fn layout(
                &mut self,
                context: &mut LayoutContext<'_>,
                constraints: Constraints,
            ) -> LayoutResult {
                let mut children = Vec::new();
                for index in 0..context.child_count() {
                    let (child, _) = context
                        .layout_child(index, Constraints::loose(constraints.max()))
                        .expect("child");
                    #[allow(clippy::cast_precision_loss)]
                    let y = index as f32 * 30.0;
                    children.push(ChildLayout::new(child, Point::new(0.0, y)));
                }
                LayoutResult::with_children(constraints.constrain(size(320.0, 240.0)), children)
            }

            fn accepts_focus(&self) -> bool {
                true
            }
        }

        struct Focusable;

        impl Widget for Focusable {
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }

            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }

            fn layout(
                &mut self,
                _: &mut LayoutContext<'_>,
                constraints: Constraints,
            ) -> LayoutResult {
                LayoutResult::new(constraints.constrain(size(60.0, 20.0)))
            }

            fn accepts_focus(&self) -> bool {
                true
            }
        }

        struct OverlayHost {
            open: Rc<Cell<bool>>,
        }

        impl Widget for OverlayHost {
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }

            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }

            fn layout(
                &mut self,
                context: &mut LayoutContext<'_>,
                constraints: Constraints,
            ) -> LayoutResult {
                let own = constraints.constrain(size(60.0, 20.0));
                let mut children = Vec::new();
                if self.open.get() && context.child_count() > 0 {
                    let (panel, _, origin, _) = context
                        .layout_child_overlay(
                            0,
                            Constraints::loose(size(60.0, 40.0)),
                            Rect::new(Point::ZERO, own),
                            super::OverlayOptions::new(super::overlay::OverlayPlacement::bottom()),
                        )
                        .expect("overlay child");
                    children.push(ChildLayout::new(panel, origin));
                }
                LayoutResult::with_children(own, children)
            }

            fn dismiss_overlay(&mut self) -> bool {
                if self.open.get() {
                    self.open.set(false);
                    true
                } else {
                    false
                }
            }
        }

        let open = Rc::new(Cell::new(false));
        let mut runtime = UiRuntime::new(Host);
        let root = runtime.root();
        let opener = runtime.append_child(root, Focusable).expect("opener");
        let host = runtime
            .append_child(
                root,
                OverlayHost {
                    open: Rc::clone(&open),
                },
            )
            .expect("overlay host");
        let content = runtime.append_child(host, Focusable).expect("content");
        let viewport = Constraints::tight(size(320.0, 240.0)).expect("valid constraints");
        runtime.layout(viewport).expect("layout succeeds");
        runtime.focus_widget(opener).expect("opener focuses");
        open.set(true);
        runtime.invalidate_layout();
        runtime.layout(viewport).expect("overlay opens");
        runtime.focus_widget(content).expect("content focuses");

        // The opener disappears while the overlay is open (a list row removed,
        // a parent deleted). Closing must not focus a dead handle.
        runtime.remove(opener).expect("opener removed");
        open.set(false);
        runtime.invalidate_layout();
        runtime.layout(viewport).expect("overlay closes");
        assert_eq!(
            runtime.focused_widget(),
            Some(root),
            "focus falls back to the live root instead of the removed opener"
        );
    }

    #[test]
    fn oversized_overlay_content_is_capped_to_the_available_space() {
        struct TallHost;

        impl Widget for TallHost {
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }

            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }

            fn layout(
                &mut self,
                context: &mut LayoutContext<'_>,
                constraints: Constraints,
            ) -> LayoutResult {
                let anchor = Rect::new(Point::new(100.0, 170.0), size(80.0, 20.0));
                let (panel, panel_layout, origin, side) = context
                    .layout_child_overlay(
                        0,
                        Constraints::loose(size(400.0, 400.0)),
                        anchor,
                        super::OverlayOptions::new(super::overlay::OverlayPlacement::bottom())
                            .with_margin(8.0),
                    )
                    .expect("overlay child");
                assert_eq!(side, super::overlay::OverlaySide::Top);
                // Above the anchor: 170 - 4 (gap) - 8 (margin) = 158.
                assert!((panel_layout.size().height() - 158.0).abs() < f32::EPSILON);
                LayoutResult::with_children(
                    constraints.constrain(size(320.0, 200.0)),
                    vec![ChildLayout::new(panel, origin)],
                )
            }
        }

        struct TallContent;

        impl Widget for TallContent {
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }

            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }

            fn layout(
                &mut self,
                _: &mut LayoutContext<'_>,
                constraints: Constraints,
            ) -> LayoutResult {
                LayoutResult::new(constraints.constrain(size(120.0, 300.0)))
            }
        }

        let mut runtime = UiRuntime::new(TallHost);
        let root = runtime.root();
        let content = runtime.append_child(root, TallContent).expect("content");
        runtime
            .layout(Constraints::tight(size(320.0, 200.0)).expect("valid constraints"))
            .expect("layout succeeds");
        let bounds = runtime.bounds(content).expect("content has bounds");
        assert!(bounds.origin.y >= 8.0, "overlay stays inside the margin");
        assert!(
            bounds.bottom() <= 170.0,
            "shrunk overlay does not cover its anchor"
        );
    }

    /// A focusable widget that can consume Tab instead of letting focus advance.
    struct TabConsumer {
        consume: bool,
    }

    impl Widget for TabConsumer {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(size(10.0, 10.0)))
        }

        fn handle_event(
            &mut self,
            context: &mut EventContext<'_>,
            event: &InputEvent,
        ) -> EventStatus {
            if self.consume
                && context.phase() == EventPhase::Target
                && matches!(event, InputEvent::KeyDown(key) if key.key == Key::Named(NamedKey::Tab))
            {
                context.stop_propagation();
                return EventStatus::Handled;
            }
            EventStatus::Ignored
        }

        fn accepts_focus(&self) -> bool {
            true
        }
    }

    #[test]
    fn a_widget_that_stops_tab_propagation_consumes_the_key() {
        let mut runtime = UiRuntime::new(Row::new());
        let root = runtime.root();
        let first = runtime
            .append_child(root, TabConsumer { consume: true })
            .expect("add first stop");
        let second = runtime
            .append_child(root, TabConsumer { consume: false })
            .expect("add second stop");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let tab = |modifiers| {
            InputEvent::KeyDown(drawen_core::KeyEvent {
                key: Key::Named(NamedKey::Tab),
                code: drawen_core::KeyCode::Unidentified,
                repeat: false,
                modifiers,
            })
        };

        // With nothing focused, Tab still lands on the first stop.
        assert!(runtime.dispatch_event(&tab(Modifiers::NONE)).is_handled());
        assert_eq!(runtime.focused_widget(), Some(first));
        // The focused consumer keeps the key; sequential focus stays put.
        assert!(runtime.dispatch_event(&tab(Modifiers::NONE)).is_handled());
        assert_eq!(runtime.focused_widget(), Some(first));
        assert!(runtime.dispatch_event(&tab(Modifiers::SHIFT)).is_handled());
        assert_eq!(runtime.focused_widget(), Some(first));
        // Once the widget lets Tab through, focus advances again.
        runtime
            .widget_mut_as::<TabConsumer>(first)
            .expect("first stop")
            .consume = false;
        assert!(runtime.dispatch_event(&tab(Modifiers::NONE)).is_handled());
        assert_eq!(runtime.focused_widget(), Some(second));
    }

    #[test]
    fn tab_and_shift_tab_cycle_focusable_widgets_in_tree_order() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::new(Row::new());
        let root = runtime.root();
        let first = runtime
            .append_child(
                root,
                Recorder {
                    size: size(10.0, 10.0),
                    name: "first",
                    events: Rc::clone(&events),
                    capture_on_down: false,
                    focus_on_down: true,
                },
            )
            .expect("add first focusable widget");
        let second = runtime
            .append_child(
                root,
                Recorder {
                    size: size(10.0, 10.0),
                    name: "second",
                    events,
                    capture_on_down: false,
                    focus_on_down: true,
                },
            )
            .expect("add second focusable widget");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let tab = |modifiers| {
            InputEvent::KeyDown(drawen_core::KeyEvent {
                key: Key::Named(NamedKey::Tab),
                code: drawen_core::KeyCode::Unidentified,
                repeat: false,
                modifiers,
            })
        };

        let _ = runtime.dispatch_event(&tab(Modifiers::NONE));
        assert_eq!(runtime.focused_widget(), Some(first));
        let _ = runtime.dispatch_event(&tab(Modifiers::NONE));
        assert_eq!(runtime.focused_widget(), Some(second));
        let _ = runtime.dispatch_event(&tab(Modifiers::SHIFT));
        assert_eq!(runtime.focused_widget(), Some(first));
    }

    #[test]
    fn tab_order_cache_tracks_tree_changes() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::new(Row::new());
        let root = runtime.root();
        let first = runtime
            .append_child(
                root,
                Recorder {
                    size: size(10.0, 10.0),
                    name: "first",
                    events: Rc::clone(&events),
                    capture_on_down: false,
                    focus_on_down: true,
                },
            )
            .expect("add first focusable widget");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        assert_eq!(runtime.tab_order(), vec![first]);

        let second = runtime
            .append_child(
                root,
                Recorder {
                    size: size(10.0, 10.0),
                    name: "second",
                    events,
                    capture_on_down: false,
                    focus_on_down: true,
                },
            )
            .expect("add second focusable widget");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        assert_eq!(runtime.tab_order(), vec![first, second]);

        runtime.remove_subtree(first).expect("remove first");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        assert_eq!(runtime.tab_order(), vec![second]);
    }

    #[test]
    fn semantic_cache_tracks_focus_and_tree_changes() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::new(Row::new());
        let root = runtime.root();
        let first = runtime
            .append_child(
                root,
                Recorder {
                    size: size(10.0, 10.0),
                    name: "first",
                    events,
                    capture_on_down: false,
                    focus_on_down: true,
                },
            )
            .expect("add focusable widget");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let initial = runtime.semantic_tree();
        assert_eq!(runtime.semantic_tree(), initial);
        assert_eq!(initial.focused(), None);

        let tab = InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(NamedKey::Tab),
            code: drawen_core::KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        let _ = runtime.dispatch_event(&tab);
        assert_eq!(runtime.semantic_tree().focused(), Some(first));

        runtime.remove_subtree(first).expect("remove widget");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let removed = runtime.semantic_tree();
        assert_eq!(removed.focused(), None);
        assert_ne!(removed, initial);
    }

    #[test]
    fn moving_a_subtree_translates_every_descendant() {
        struct OffsetHost {
            offset: Rc<Cell<Point>>,
        }
        impl Widget for OffsetHost {
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }

            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }

            fn layout(
                &mut self,
                context: &mut LayoutContext<'_>,
                constraints: Constraints,
            ) -> LayoutResult {
                let mut children = Vec::with_capacity(context.child_count());
                for index in 0..context.child_count() {
                    let (child, _) = context
                        .layout_child(index, Constraints::loose(constraints.max()))
                        .expect("valid child");
                    children.push(ChildLayout::new(child, self.offset.get()));
                }
                LayoutResult::with_children(constraints.constrain(size(100.0, 100.0)), children)
            }
        }

        let offset = Rc::new(Cell::new(Point::new(10.0, 10.0)));
        let mut runtime = UiRuntime::new(OffsetHost {
            offset: Rc::clone(&offset),
        });
        let root = runtime.root();
        let inner = runtime
            .append_child(
                root,
                OffsetHost {
                    offset: Rc::new(Cell::new(Point::new(5.0, 5.0))),
                },
            )
            .expect("add inner host");
        let leaf = runtime
            .append_child(inner, TypedRecorder)
            .expect("add leaf");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        assert_eq!(
            runtime.bounds(leaf).expect("leaf has bounds").origin,
            Point::new(15.0, 15.0)
        );

        offset.set(Point::new(40.0, 20.0));
        runtime.invalidate_layout();
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        assert_eq!(
            runtime.bounds(inner).expect("inner has bounds").origin,
            Point::new(40.0, 20.0)
        );
        assert_eq!(
            runtime.bounds(leaf).expect("leaf has bounds").origin,
            Point::new(45.0, 25.0)
        );
    }

    #[test]
    fn child_positions_reindex_after_removal() {
        let mut runtime = UiRuntime::new(Row::new());
        let root = runtime.root();
        let first = runtime
            .append_child(root, TypedRecorder)
            .expect("add first");
        let second = runtime
            .append_child(root, TypedRecorder)
            .expect("add second");
        let third = runtime
            .append_child(root, TypedRecorder)
            .expect("add third");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let position = |runtime: &UiRuntime, id| {
            runtime
                .style_target(id)
                .expect("node is live")
                .child_position()
                .expect("has a parent")
        };
        assert_eq!(position(&runtime, first), crate::ChildPosition::new(0, 3));
        assert_eq!(position(&runtime, second), crate::ChildPosition::new(1, 3));
        assert_eq!(position(&runtime, third), crate::ChildPosition::new(2, 3));

        runtime.remove_subtree(first).expect("remove first");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        assert_eq!(position(&runtime, second), crate::ChildPosition::new(0, 2));
        assert_eq!(position(&runtime, third), crate::ChildPosition::new(1, 2));
    }

    #[test]
    fn exposes_the_same_environment_to_layout_and_paint() {
        let observed = Rc::new(RefCell::new(Vec::new()));
        let mut environment = UiEnvironment::new(LightTheme);
        environment.set_scale_factor(1.5);
        environment.set_locale("ru-RU");
        let expected = (
            LightTheme.background(),
            environment.scale_factor(),
            environment.locale().to_owned(),
        );
        let mut runtime = UiRuntime::with_environment(
            EnvironmentRecorder {
                observed: Rc::clone(&observed),
            },
            environment,
        );
        let mut display_list = DisplayList::new();

        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");

        assert_eq!(*observed.borrow(), vec![expected.clone(), expected]);
    }

    #[test]
    fn records_runtime_stats_for_layout_and_paint() {
        let mut runtime = UiRuntime::new(PaintRecorder);
        let mut display_list = DisplayList::new();

        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");

        let stats = runtime.stats();
        assert_eq!(stats.layout_passes(), 1);
        assert_eq!(stats.paint_passes(), 1);
        assert_eq!(stats.last_paint_command_count(), 1);
    }

    #[test]
    fn reuses_layout_when_constraints_are_unchanged() {
        let observed = Rc::new(RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::new(EnvironmentRecorder {
            observed: Rc::clone(&observed),
        });

        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("initial layout succeeds");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("cached layout succeeds");

        assert_eq!(observed.borrow().len(), 1);
        assert_eq!(runtime.stats().layout_passes(), 1);
    }

    #[test]
    fn reuses_display_list_until_the_runtime_is_invalidated() {
        let paints = Rc::new(Cell::new(0));
        let mut runtime = UiRuntime::new(CountingPaintRecorder {
            paints: Rc::clone(&paints),
        });
        let mut first = DisplayList::new();
        let mut second = DisplayList::new();

        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut first))
            .expect("initial paint succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut second))
            .expect("cached paint succeeds");

        assert_eq!(paints.get(), 1);
        assert_eq!(first, second);
        let stats = runtime.stats();
        assert_eq!(stats.paint_passes(), 1);
        assert!(stats.last_paint_reused());
    }

    #[test]
    fn paint_invalidation_rebuilds_the_cached_display_list() {
        let paints = Rc::new(Cell::new(0));
        let mut runtime = UiRuntime::new(CountingPaintRecorder {
            paints: Rc::clone(&paints),
        });
        runtime.set_layout_audit(false);
        let mut display_list = DisplayList::new();

        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("initial paint succeeds");
        assert!(runtime.take_redraw_request());
        runtime.invalidate_paint();
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("invalidated paint succeeds");

        assert_eq!(paints.get(), 2);
        assert!(runtime.take_redraw_request());
    }

    #[test]
    fn deallocating_a_subtree_sweeps_interaction_indexes_once() {
        let mut runtime = UiRuntime::new(PaintRecorder);
        let parent = runtime
            .append_child(runtime.root(), PaintRecorder)
            .expect("root exists");
        let child = runtime
            .append_child(parent, PaintRecorder)
            .expect("parent exists");
        let grandchild = runtime
            .append_child(child, PaintRecorder)
            .expect("child exists");
        let unrelated = runtime
            .append_child(runtime.root(), PaintRecorder)
            .expect("root exists");
        runtime.hovered.insert(PointerId(1), child);
        runtime.hovered.insert(PointerId(2), unrelated);
        runtime.pointer_capture.insert(PointerId(1), grandchild);
        runtime.overlay_roots.push(child);
        runtime.floating_painters.push(grandchild);
        runtime.transition_active.push(child);
        runtime.overlay_owner.insert(grandchild, child);
        runtime.overlay_restore_focus.insert(child, unrelated);
        runtime.focused = Some(grandchild);

        runtime.deallocate_subtree(parent);

        assert!(runtime.node(parent).is_none());
        assert!(runtime.node(child).is_none());
        assert!(runtime.node(grandchild).is_none());
        assert!(runtime.node(unrelated).is_some());
        assert_eq!(runtime.hovered.get(&PointerId(2)), Some(&unrelated));
        assert_eq!(runtime.hovered.len(), 1);
        assert!(runtime.pointer_capture.is_empty());
        assert_eq!(runtime.overlay_roots, []);
        assert_eq!(runtime.floating_painters, []);
        assert_eq!(runtime.transition_active, []);
        assert!(runtime.overlay_owner.is_empty());
        assert!(runtime.overlay_restore_focus.is_empty());
        assert_eq!(runtime.focused, None);
    }

    struct SizedPaintCounter {
        size: Size,
        paints: Rc<Cell<usize>>,
        handles_moves: bool,
        redraw_on_key: bool,
    }

    impl Widget for SizedPaintCounter {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(self.size))
        }

        fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
            self.paints.set(self.paints.get() + 1);
            context.fill_rect(bounds, Color::BLACK);
        }

        fn handle_event(
            &mut self,
            context: &mut EventContext<'_>,
            event: &InputEvent,
        ) -> EventStatus {
            if context.phase() != EventPhase::Target {
                return EventStatus::Ignored;
            }
            if self.handles_moves && matches!(event, InputEvent::PointerMove(_)) {
                return EventStatus::Handled;
            }
            if self.redraw_on_key && matches!(event, InputEvent::KeyDown(_)) {
                context.request_redraw();
            }
            EventStatus::Ignored
        }

        fn accepts_focus(&self) -> bool {
            self.redraw_on_key
        }
    }

    fn counted_runtime(paints: &Rc<Cell<usize>>, handles_moves: bool) -> UiRuntime {
        let mut runtime = UiRuntime::new(SizedPaintCounter {
            size: size(100.0, 100.0),
            paints: Rc::clone(paints),
            handles_moves,
            redraw_on_key: false,
        });
        // These tests pin the un-audited invalidation mechanism; the layout
        // audit deliberately re-lays out and re-paints paint-only frames.
        runtime.set_layout_audit(false);
        runtime.environment_mut().set_animations_enabled(false);
        runtime
            .layout(Constraints::tight(size(100.0, 100.0)).expect("valid constraints"))
            .expect("layout succeeds");
        runtime
    }

    #[test]
    fn ignored_pointer_moves_reuse_the_retained_display_list() {
        let paints = Rc::new(Cell::new(0));
        let mut runtime = counted_runtime(&paints, false);
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("initial paint succeeds");
        assert_eq!(paints.get(), 1);

        // Entering the panel changes hover, which is a runtime-owned state.
        let _ = runtime.dispatch_event(&pointer_move(Point::new(5.0, 5.0)));
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("hover paint succeeds");
        assert_eq!(paints.get(), 2);

        // Further moves inside the same hover target change nothing.
        for x in [6.0, 7.0, 8.0] {
            let _ = runtime.dispatch_event(&pointer_move(Point::new(x, 5.0)));
            runtime
                .paint(&mut PaintContext::new(&mut DisplayList::new()))
                .expect("cached paint succeeds");
        }
        assert_eq!(paints.get(), 2);
        let stats = runtime.stats();
        assert_eq!(stats.paint_passes(), 2);
        assert!(stats.last_paint_reused());
    }

    #[test]
    fn handled_events_invalidate_paint() {
        let paints = Rc::new(Cell::new(0));
        let mut runtime = counted_runtime(&paints, true);
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("initial paint succeeds");

        for x in [5.0, 6.0, 7.0] {
            let _ = runtime.dispatch_event(&pointer_move(Point::new(x, 5.0)));
            runtime
                .paint(&mut PaintContext::new(&mut DisplayList::new()))
                .expect("invalidated paint succeeds");
        }
        assert_eq!(paints.get(), 4);
    }

    #[test]
    fn request_redraw_invalidates_even_when_the_event_is_ignored() {
        let paints = Rc::new(Cell::new(0));
        let mut runtime = UiRuntime::new(SizedPaintCounter {
            size: size(100.0, 100.0),
            paints: Rc::clone(&paints),
            handles_moves: false,
            redraw_on_key: true,
        });
        runtime.set_layout_audit(false);
        runtime.environment_mut().set_animations_enabled(false);
        runtime
            .layout(Constraints::tight(size(100.0, 100.0)).expect("valid constraints"))
            .expect("layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("root accepts focus");
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("initial paint succeeds");
        assert_eq!(paints.get(), 1);

        let _ = runtime.dispatch_event(&InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Character("a".to_owned()),
            code: drawen_core::KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        }));
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("invalidated paint succeeds");
        assert_eq!(paints.get(), 2);
    }

    /// Requests layout when it loses focus, counting layout passes so a test
    /// can observe whether the focus change actually re-laid out the tree.
    struct FocusLayoutRequester {
        layouts: Rc<Cell<usize>>,
    }

    impl Widget for FocusLayoutRequester {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            self.layouts.set(self.layouts.get() + 1);
            LayoutResult::new(constraints.constrain(Size::ZERO))
        }

        fn paint(&self, _: &mut PaintContext<'_>, _: &UiEnvironment, _: Rect) {}

        fn accepts_focus(&self) -> bool {
            true
        }

        fn handle_event(
            &mut self,
            context: &mut EventContext<'_>,
            event: &InputEvent,
        ) -> EventStatus {
            if let InputEvent::FocusChanged(change) = event
                && change.focused != Some(context.current_target())
            {
                context.request_layout();
            }
            EventStatus::Ignored
        }
    }

    #[test]
    fn focus_loss_honors_a_layout_request() {
        let layouts = Rc::new(Cell::new(0));
        let mut runtime = UiRuntime::new(FocusLayoutRequester {
            layouts: Rc::clone(&layouts),
        });
        let constraints = Constraints::tight(size(100.0, 100.0)).expect("valid constraints");
        runtime.layout(constraints).expect("layout succeeds");
        assert_eq!(layouts.get(), 1);
        runtime
            .focus_widget(runtime.root())
            .expect("root accepts focus");

        // Losing focus requests layout; the runtime must re-lay out instead of
        // reusing the cached pass. A control that closes its floating list on
        // focus loss relies on this to drop the overlay.
        runtime.clear_focus();
        runtime.layout(constraints).expect("relayout succeeds");
        assert_eq!(layouts.get(), 2, "focus loss must honor the layout request");
    }

    /// Places one 20x20 child at (30, 40) inside a 200x100 panel.
    struct PanelHost;

    impl Widget for PanelHost {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(
            &mut self,
            context: &mut LayoutContext<'_>,
            constraints: Constraints,
        ) -> LayoutResult {
            let (child, _) = context
                .layout_child(0, Constraints::loose(constraints.max()))
                .expect("valid child");
            LayoutResult::with_children(
                constraints.constrain(size(200.0, 100.0)),
                vec![ChildLayout::new(child, Point::new(30.0, 40.0))],
            )
        }
    }

    struct AnimationProbe {
        local: bool,
        change_pending: bool,
    }

    impl Widget for AnimationProbe {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(size(20.0, 20.0)))
        }

        fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
            context.fill_rect(bounds, Color::BLACK);
        }

        fn advance_animation(&mut self, _: Duration, _: bool) -> bool {
            let changed = self.change_pending;
            self.change_pending = false;
            changed
        }

        fn is_animating(&self) -> bool {
            self.change_pending
        }

        fn local_animation_damage(&self) -> bool {
            self.local
        }
    }

    fn panel_runtime(child: impl Widget + 'static) -> (UiRuntime, WidgetId) {
        let mut runtime = UiRuntime::new(PanelHost);
        let root = runtime.root();
        let child = runtime
            .append_child(root, child)
            .expect("child is appended");
        runtime
            .layout(Constraints::tight(size(200.0, 100.0)).expect("valid constraints"))
            .expect("layout succeeds");
        (runtime, child)
    }

    #[test]
    fn invalidate_paint_for_damages_only_the_subtree_plus_margin() {
        let paints = Rc::new(Cell::new(0));
        let (mut runtime, child) = panel_runtime(SizedPaintCounter {
            size: size(20.0, 20.0),
            paints: Rc::clone(&paints),
            handles_moves: false,
            redraw_on_key: false,
        });
        runtime.set_layout_audit(false);
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("initial paint succeeds");

        runtime.invalidate_paint_for(child);
        assert!(runtime.take_redraw_request());
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("localized paint succeeds");

        assert_eq!(paints.get(), 2);
        // Child bounds (30, 40, 20, 20) grown by the 24px effect margin.
        assert_eq!(
            runtime.stats().last_damage(),
            Some(Rect::new(Point::new(6.0, 16.0), size(68.0, 68.0)))
        );
        assert!(runtime.stats().last_paint_patched());
    }

    #[test]
    fn invalidate_paint_for_patches_only_the_dirty_subtree_and_skips_clean_siblings() {
        let mut runtime = UiRuntime::new(Row::new());
        runtime.set_layout_audit(false);
        let root = runtime.root();
        let left_paints = Rc::new(Cell::new(0));
        let right_paints = Rc::new(Cell::new(0));
        let left = runtime
            .append_child(
                root,
                SizedPaintCounter {
                    size: size(40.0, 20.0),
                    paints: Rc::clone(&left_paints),
                    handles_moves: false,
                    redraw_on_key: false,
                },
            )
            .expect("left child");
        let _right = runtime
            .append_child(
                root,
                SizedPaintCounter {
                    size: size(40.0, 20.0),
                    paints: Rc::clone(&right_paints),
                    handles_moves: false,
                    redraw_on_key: false,
                },
            )
            .expect("right child");
        runtime
            .layout(Constraints::tight(size(200.0, 40.0)).expect("valid constraints"))
            .expect("layout succeeds");

        let mut initial = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut initial))
            .expect("initial paint succeeds");
        assert_eq!(left_paints.get(), 1);
        assert_eq!(right_paints.get(), 1);
        assert!(!runtime.stats().last_paint_patched());
        drop(initial);

        runtime.invalidate_paint_for(left);
        let mut patched = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut patched))
            .expect("patched paint succeeds");
        assert_eq!(left_paints.get(), 2);
        assert_eq!(right_paints.get(), 1);
        assert!(runtime.stats().last_paint_patched());
        assert!(!runtime.stats().last_paint_reused());

        // A full rebuild must produce the exact same command sequence.
        runtime.invalidate_paint();
        let mut full = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut full))
            .expect("full paint succeeds");
        assert_eq!(patched, full);
        assert!(!runtime.stats().last_paint_patched());
    }

    #[test]
    fn invalidate_paint_for_splices_when_dirty_subtree_changes_command_count() {
        struct VariablePaint {
            extra: Rc<Cell<bool>>,
            paints: Rc<Cell<usize>>,
        }

        impl Widget for VariablePaint {
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }

            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }

            fn layout(
                &mut self,
                _: &mut LayoutContext<'_>,
                constraints: Constraints,
            ) -> LayoutResult {
                LayoutResult::new(constraints.constrain(size(40.0, 20.0)))
            }

            fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
                self.paints.set(self.paints.get() + 1);
                context.fill_rect(bounds, Color::WHITE);
                if self.extra.get() {
                    context.stroke_rect(bounds, 1.0, Color::BLACK);
                }
            }
        }

        let mut runtime = UiRuntime::new(Row::new());
        runtime.set_layout_audit(false);
        let root = runtime.root();
        let extra = Rc::new(Cell::new(false));
        let left_paints = Rc::new(Cell::new(0));
        let right_paints = Rc::new(Cell::new(0));
        let left = runtime
            .append_child(
                root,
                VariablePaint {
                    extra: Rc::clone(&extra),
                    paints: Rc::clone(&left_paints),
                },
            )
            .expect("left child");
        let right = runtime
            .append_child(
                root,
                SizedPaintCounter {
                    size: size(40.0, 20.0),
                    paints: Rc::clone(&right_paints),
                    handles_moves: false,
                    redraw_on_key: false,
                },
            )
            .expect("right child");
        runtime
            .layout(Constraints::tight(size(200.0, 40.0)).expect("valid constraints"))
            .expect("layout succeeds");

        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("initial paint succeeds");
        assert_eq!(left_paints.get(), 1);
        assert_eq!(right_paints.get(), 1);

        // Growing left's command count falls back to splicing without
        // re-painting the clean right sibling.
        extra.set(true);
        runtime.invalidate_paint_for(left);
        let mut spliced = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut spliced))
            .expect("spliced paint succeeds");
        assert_eq!(right_paints.get(), 1);
        assert!(runtime.stats().last_paint_patched());

        // Subsequent in-place patch of the shifted right sibling must still
        // locate its new range accurately.
        drop(spliced);
        runtime.invalidate_paint_for(right);
        let mut after_right = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut after_right))
            .expect("right patch succeeds");
        assert_eq!(right_paints.get(), 2);
        assert!(runtime.stats().last_paint_patched());

        runtime.invalidate_paint();
        let mut full = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut full))
            .expect("full paint succeeds");
        assert_eq!(after_right, full);
    }

    #[test]
    fn invalidate_rect_skips_clean_subtrees_outside_the_region() {
        let mut runtime = UiRuntime::new(Row::new());
        runtime.set_layout_audit(false);
        let root = runtime.root();
        let first_paints = Rc::new(Cell::new(0));
        let second_paints = Rc::new(Cell::new(0));
        let _first = runtime
            .append_child(
                root,
                SizedPaintCounter {
                    size: size(40.0, 40.0),
                    paints: Rc::clone(&first_paints),
                    handles_moves: false,
                    redraw_on_key: false,
                },
            )
            .expect("first child");
        let _second = runtime
            .append_child(
                root,
                SizedPaintCounter {
                    size: size(40.0, 40.0),
                    paints: Rc::clone(&second_paints),
                    handles_moves: false,
                    redraw_on_key: false,
                },
            )
            .expect("second child");
        runtime
            .layout(Constraints::tight(size(300.0, 40.0)).expect("valid constraints"))
            .expect("layout succeeds");

        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("initial paint succeeds");
        assert_eq!(first_paints.get(), 1);
        assert_eq!(second_paints.get(), 1);

        // A region far to the right of the second child (x=200..220) misses
        // both children (0..40 and 40..80 plus 24px margin = 104).
        let far = Rect::new(Point::new(200.0, 0.0), size(20.0, 20.0));
        runtime.invalidate_rect(far);
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("localized rect paint succeeds");
        assert_eq!(first_paints.get(), 1);
        assert_eq!(second_paints.get(), 1);
        assert!(runtime.stats().last_paint_patched());
    }

    #[test]
    fn hover_patches_only_hovered_sibling_without_repainting_clean_siblings() {
        let mut runtime = UiRuntime::new(Row::new());
        runtime.set_layout_audit(false);
        let root = runtime.root();
        let first_paints = Rc::new(Cell::new(0));
        let second_paints = Rc::new(Cell::new(0));
        let _first = runtime
            .append_child(
                root,
                SizedPaintCounter {
                    size: size(40.0, 40.0),
                    paints: Rc::clone(&first_paints),
                    handles_moves: false,
                    redraw_on_key: false,
                },
            )
            .expect("first child");
        let _second = runtime
            .append_child(
                root,
                SizedPaintCounter {
                    size: size(40.0, 40.0),
                    paints: Rc::clone(&second_paints),
                    handles_moves: false,
                    redraw_on_key: false,
                },
            )
            .expect("second child");
        runtime
            .layout(Constraints::tight(size(200.0, 40.0)).expect("valid constraints"))
            .expect("layout succeeds");

        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("initial paint succeeds");
        assert_eq!(first_paints.get(), 1);
        assert_eq!(second_paints.get(), 1);

        let _ = runtime.dispatch_event(&pointer_move(Point::new(10.0, 10.0)));
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("hover paint succeeds");
        assert_eq!(first_paints.get(), 2);
        assert_eq!(second_paints.get(), 1);
        assert!(runtime.stats().last_paint_patched());
    }

    #[test]
    fn paint_invalidation_skips_style_resolution_when_styles_are_clean() {
        let env = UiEnvironment::from_dss(
            crate::LightTheme,
            "panel { background: #102030; } .accent { color: #ff0000; }",
        )
        .expect("valid DSS");
        let mut runtime = UiRuntime::with_environment(Row::new(), env);
        runtime.set_layout_audit(false);
        let root = runtime.root();
        let mut children = Vec::new();
        for _ in 0..8 {
            let child = runtime
                .append_child(
                    root,
                    SizedPaintCounter {
                        size: size(20.0, 20.0),
                        paints: Rc::new(Cell::new(0)),
                        handles_moves: false,
                        redraw_on_key: false,
                    },
                )
                .expect("child");
            children.push(child);
        }
        runtime
            .layout(Constraints::tight(size(200.0, 40.0)).expect("valid constraints"))
            .expect("layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("initial paint succeeds");

        let stats_before = runtime.environment().style_cache_stats();
        let lookups_before = stats_before.hits + stats_before.misses;

        runtime.invalidate_paint();
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("full paint succeeds");
        let stats_after_full = runtime.environment().style_cache_stats();
        assert_eq!(
            stats_after_full.hits + stats_after_full.misses,
            lookups_before,
            "paint-only full invalidation must not re-resolve clean styles"
        );

        runtime.invalidate_paint_for(children[0]);
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("local paint succeeds");
        let stats_after_local = runtime.environment().style_cache_stats();
        assert_eq!(
            stats_after_local.hits + stats_after_local.misses,
            lookups_before,
            "local paint invalidation must not re-resolve clean styles"
        );
    }

    #[test]
    fn state_and_class_changes_restyle_only_the_dirty_branch() {
        let env = UiEnvironment::from_dss(
            crate::LightTheme,
            ".accent { color: #ff0000; } *:hover { background: #112233; }",
        )
        .expect("valid DSS");
        let mut runtime = UiRuntime::with_environment(Row::new(), env);
        runtime.set_layout_audit(false);
        let root = runtime.root();
        let mut children = Vec::new();
        for _ in 0..16 {
            let child = runtime
                .append_child(
                    root,
                    SizedPaintCounter {
                        size: size(10.0, 20.0),
                        paints: Rc::new(Cell::new(0)),
                        handles_moves: false,
                        redraw_on_key: false,
                    },
                )
                .expect("child");
            children.push(child);
        }
        runtime
            .layout(Constraints::tight(size(200.0, 40.0)).expect("valid constraints"))
            .expect("layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("initial paint succeeds");

        let before_hover = {
            let s = runtime.environment().style_cache_stats();
            s.hits + s.misses
        };
        let _ = runtime.dispatch_event(&pointer_move(Point::new(5.0, 5.0)));
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("hover paint succeeds");
        let after_hover = {
            let s = runtime.environment().style_cache_stats();
            s.hits + s.misses
        };
        assert_eq!(
            after_hover - before_hover,
            1,
            "hovering one leaf must re-resolve only that leaf, not all siblings"
        );

        let target = children[10];
        runtime.add_class(target, "accent").expect("live node");
        runtime
            .layout(Constraints::tight(size(200.0, 40.0)).expect("valid constraints"))
            .expect("relayout succeeds");
        let after_class = {
            let s = runtime.environment().style_cache_stats();
            s.hits + s.misses
        };
        assert_eq!(
            after_class - after_hover,
            1,
            "adding a class to one leaf must re-resolve only that leaf"
        );
        assert_eq!(
            runtime.computed_style(target).expect("live").foreground,
            Some(Color::rgba8(255, 0, 0, 255))
        );
    }

    #[test]
    fn parent_style_change_cascades_to_descendants_while_skipping_clean_siblings() {
        let env = UiEnvironment::from_dss(crate::LightTheme, ".parent-accent { color: #123456; }")
            .expect("valid DSS");
        let mut runtime = UiRuntime::with_environment(Row::new(), env);
        runtime.set_layout_audit(false);
        let root = runtime.root();
        let left = runtime.append_child(root, Row::new()).expect("left row");
        let left_a = runtime
            .append_child(
                left,
                SizedPaintCounter {
                    size: size(10.0, 10.0),
                    paints: Rc::new(Cell::new(0)),
                    handles_moves: false,
                    redraw_on_key: false,
                },
            )
            .expect("left_a");
        let left_b = runtime
            .append_child(
                left,
                SizedPaintCounter {
                    size: size(10.0, 10.0),
                    paints: Rc::new(Cell::new(0)),
                    handles_moves: false,
                    redraw_on_key: false,
                },
            )
            .expect("left_b");
        let right = runtime.append_child(root, Row::new()).expect("right row");
        for _ in 0..10 {
            runtime
                .append_child(
                    right,
                    SizedPaintCounter {
                        size: size(10.0, 10.0),
                        paints: Rc::new(Cell::new(0)),
                        handles_moves: false,
                        redraw_on_key: false,
                    },
                )
                .expect("right child");
        }
        runtime
            .layout(Constraints::tight(size(200.0, 40.0)).expect("valid constraints"))
            .expect("layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("initial paint succeeds");

        let before = {
            let s = runtime.environment().style_cache_stats();
            s.hits + s.misses
        };
        runtime.add_class(left, "parent-accent").expect("live node");
        runtime
            .layout(Constraints::tight(size(200.0, 40.0)).expect("valid constraints"))
            .expect("relayout succeeds");
        let after = {
            let s = runtime.environment().style_cache_stats();
            s.hits + s.misses
        };
        // Only `left`, `left_a`, and `left_b` are re-resolved (3 nodes); `right`
        // and its 10 children stay untouched.
        assert_eq!(after - before, 3);
        let expected = Some(Color::rgba8(0x12, 0x34, 0x56, 255));
        assert_eq!(
            runtime.computed_style(left).expect("live").foreground,
            expected
        );
        assert_eq!(
            runtime.computed_style(left_a).expect("live").foreground,
            expected
        );
        assert_eq!(
            runtime.computed_style(left_b).expect("live").foreground,
            expected
        );
        assert_eq!(
            runtime.computed_style(right).expect("live").foreground,
            None
        );
    }

    #[test]
    fn environment_mut_recomputes_styles_for_the_whole_tree() {
        let mut runtime = UiRuntime::new(Row::new());
        runtime.set_layout_audit(false);
        let root = runtime.root();
        let child = runtime
            .append_child(
                root,
                SizedPaintCounter {
                    size: size(20.0, 20.0),
                    paints: Rc::new(Cell::new(0)),
                    handles_moves: false,
                    redraw_on_key: false,
                },
            )
            .expect("child");
        runtime
            .layout(Constraints::tight(size(100.0, 40.0)).expect("valid constraints"))
            .expect("layout succeeds");
        assert_eq!(
            runtime.computed_style(child).expect("live").foreground,
            None
        );

        let sheet = crate::StyleSheet::parse("* { color: #abcdef; }").expect("valid DSS");
        runtime.environment_mut().set_stylesheet(Some(sheet));
        runtime
            .layout(Constraints::tight(size(100.0, 40.0)).expect("valid constraints"))
            .expect("relayout succeeds");
        assert_eq!(
            runtime.computed_style(child).expect("live").foreground,
            Some(Color::rgba8(0xab, 0xcd, 0xef, 255))
        );
    }

    #[test]
    fn invalidate_layout_for_reuses_clean_siblings_when_constraints_match() {
        struct LayoutCounter {
            layouts: Rc<Cell<usize>>,
            preferred: Size,
        }

        impl Widget for LayoutCounter {
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }

            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }

            fn layout(
                &mut self,
                _: &mut LayoutContext<'_>,
                constraints: Constraints,
            ) -> LayoutResult {
                self.layouts.set(self.layouts.get() + 1);
                LayoutResult::new(constraints.constrain(self.preferred))
            }

            fn paint(&self, _: &mut PaintContext<'_>, _: &UiEnvironment, _: Rect) {}
        }

        let mut runtime = UiRuntime::new(Row::new());
        runtime.set_layout_audit(false);
        let root = runtime.root();
        let left_layouts = Rc::new(Cell::new(0));
        let right_layouts = Rc::new(Cell::new(0));
        let left = runtime
            .append_child(
                root,
                LayoutCounter {
                    layouts: Rc::clone(&left_layouts),
                    preferred: size(40.0, 20.0),
                },
            )
            .expect("left");
        let _right = runtime
            .append_child(
                root,
                LayoutCounter {
                    layouts: Rc::clone(&right_layouts),
                    preferred: size(40.0, 20.0),
                },
            )
            .expect("right");
        let constraints = Constraints::tight(size(200.0, 40.0)).expect("valid");
        runtime.layout(constraints).expect("initial layout");
        assert_eq!(left_layouts.get(), 1);
        assert_eq!(right_layouts.get(), 1);

        // `Row` offers loose constraints to its children, so `left` bubbles up
        // to `root`, yet clean `right` receives identical constraints and hits
        // its per-node `LayoutResult` cache.
        runtime.invalidate_layout_for(left);
        runtime.layout(constraints).expect("relayout");
        assert_eq!(left_layouts.get(), 2);
        assert_eq!(right_layouts.get(), 1);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn tight_relayout_boundary_relays_out_locally_without_touching_root_or_siblings() {
        struct TightHost {
            root_layouts: Rc<Cell<usize>>,
        }

        impl Widget for TightHost {
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }

            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }

            fn layout(
                &mut self,
                context: &mut LayoutContext<'_>,
                constraints: Constraints,
            ) -> LayoutResult {
                self.root_layouts.set(self.root_layouts.get() + 1);
                let tight = Constraints::tight(size(80.0, 40.0)).expect("tight");
                let mut children = Vec::new();
                for index in 0..context.child_count() {
                    let (id, _) = context.layout_child(index, tight).expect("child lays out");
                    #[allow(clippy::cast_precision_loss)]
                    let x = (index as f32) * 80.0;
                    children.push(crate::ChildLayout::new(id, Point::new(x, 0.0)));
                }
                LayoutResult::with_children(constraints.constrain(size(160.0, 40.0)), children)
            }

            fn paint(&self, _: &mut PaintContext<'_>, _: &UiEnvironment, _: Rect) {}
        }

        struct BoundaryLeaf {
            layouts: Rc<Cell<usize>>,
            paints: Rc<Cell<usize>>,
        }

        impl Widget for BoundaryLeaf {
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }

            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }

            fn layout(
                &mut self,
                _: &mut LayoutContext<'_>,
                constraints: Constraints,
            ) -> LayoutResult {
                self.layouts.set(self.layouts.get() + 1);
                LayoutResult::new(constraints.constrain(size(20.0, 20.0)))
            }

            fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
                self.paints.set(self.paints.get() + 1);
                context.fill_rect(bounds, Color::WHITE);
            }
        }

        let root_layouts = Rc::new(Cell::new(0));
        let mut runtime = UiRuntime::new(TightHost {
            root_layouts: Rc::clone(&root_layouts),
        });
        runtime.set_layout_audit(false);
        let root = runtime.root();
        let left_box = runtime.append_child(root, Row::new()).expect("left box");
        let right_box = runtime.append_child(root, Row::new()).expect("right box");
        let left_layouts = Rc::new(Cell::new(0));
        let left_paints = Rc::new(Cell::new(0));
        let right_layouts = Rc::new(Cell::new(0));
        let right_paints = Rc::new(Cell::new(0));
        let left_leaf = runtime
            .append_child(
                left_box,
                BoundaryLeaf {
                    layouts: Rc::clone(&left_layouts),
                    paints: Rc::clone(&left_paints),
                },
            )
            .expect("left leaf");
        let _right_leaf = runtime
            .append_child(
                right_box,
                BoundaryLeaf {
                    layouts: Rc::clone(&right_layouts),
                    paints: Rc::clone(&right_paints),
                },
            )
            .expect("right leaf");

        let constraints = Constraints::tight(size(160.0, 40.0)).expect("valid");
        runtime.layout(constraints).expect("initial layout");
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("initial paint");
        assert_eq!(root_layouts.get(), 1);
        assert_eq!(left_layouts.get(), 1);
        assert_eq!(right_layouts.get(), 1);

        // `left_box` received tight finite constraints from `TightHost`, so it
        // acts as a relayout boundary: invalidating `left_leaf` re-lays out and
        // repaints only `left_box` without touching `root` or `right_box`.
        runtime.invalidate_layout_for(left_leaf);
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("localized relayout + paint");
        assert_eq!(root_layouts.get(), 1);
        assert_eq!(left_layouts.get(), 2);
        assert_eq!(right_layouts.get(), 1);
        assert_eq!(left_paints.get(), 2);
        assert_eq!(right_paints.get(), 1);
        assert!(runtime.stats().last_paint_patched());
    }

    #[test]
    fn invalidate_paint_for_falls_back_to_full_damage_before_layout() {
        let mut runtime = UiRuntime::new(PanelHost);
        let root = runtime.root();
        let child = runtime
            .append_child(
                root,
                AnimationProbe {
                    local: true,
                    change_pending: false,
                },
            )
            .expect("child is appended");
        runtime.invalidate_paint_for(child);
        runtime
            .layout(Constraints::tight(size(200.0, 100.0)).expect("valid constraints"))
            .expect("layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("paint succeeds");
        // Nothing was laid out when the damage was requested, so the rebuild
        // falls back to the bounds of everything the display list draws.
        assert_eq!(
            runtime.stats().last_damage(),
            Some(Rect::new(Point::new(30.0, 40.0), size(20.0, 20.0)))
        );
    }

    #[test]
    fn invalidate_rect_limits_damage_to_the_region() {
        let (mut runtime, _child) = panel_runtime(AnimationProbe {
            local: true,
            change_pending: false,
        });
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("initial paint succeeds");

        let region = Rect::new(Point::new(10.0, 10.0), size(30.0, 30.0));
        runtime.invalidate_rect(region);
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("localized paint succeeds");
        assert_eq!(runtime.stats().last_damage(), Some(region));
        assert!(runtime.take_redraw_request());

        // Empty regions change nothing and must not schedule a frame.
        runtime.invalidate_rect(Rect::ZERO);
        assert!(!runtime.take_redraw_request());
    }

    #[test]
    fn frame_damage_reports_region_then_unchanged() {
        let (mut runtime, _child) = panel_runtime(AnimationProbe {
            local: true,
            change_pending: false,
        });
        assert_eq!(runtime.frame_damage(), FrameDamage::Full);
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("initial paint succeeds");

        let region = Rect::new(Point::new(10.0, 10.0), size(30.0, 30.0));
        runtime.invalidate_rect(region);
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("localized paint succeeds");
        assert_eq!(runtime.frame_damage(), FrameDamage::Region(region));

        // Two disjoint regions stay separate instead of inflating to the whole
        // bounding box.
        let top_left = Rect::new(Point::new(0.0, 0.0), size(20.0, 20.0));
        let bottom_right = Rect::new(Point::new(160.0, 70.0), size(20.0, 20.0));
        runtime.invalidate_rect(top_left);
        runtime.invalidate_rect(bottom_right);
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("multi-region paint succeeds");
        match runtime.frame_damage() {
            FrameDamage::Regions(regions) => {
                assert_eq!(regions.len(), 2);
                assert!(regions.rects().contains(&top_left));
                assert!(regions.rects().contains(&bottom_right));
            }
            other => panic!("expected FrameDamage::Regions, got {other:?}"),
        }

        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("reused paint succeeds");
        assert_eq!(runtime.frame_damage(), FrameDamage::Unchanged);
    }

    #[test]
    fn hover_transitions_damage_only_the_hovered_subtree() {
        let (mut runtime, _child) = panel_runtime(AnimationProbe {
            local: true,
            change_pending: false,
        });
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("initial paint succeeds");

        // Entering the child invalidates the whole frame once; consume that
        // damage so only the transition's own damage remains.
        let _ = runtime.dispatch_event(&pointer_move(Point::new(35.0, 45.0)));
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("hover paint succeeds");

        runtime.advance_animations(Duration::from_millis(16));
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("transition paint succeeds");

        assert_eq!(
            runtime.stats().last_damage(),
            Some(Rect::new(Point::new(6.0, 16.0), size(68.0, 68.0)))
        );
    }

    #[test]
    fn hover_index_tracks_multiple_pointers_independently() {
        let mut runtime = UiRuntime::new(Row::new());
        let root = runtime.root();
        let events = Rc::new(RefCell::new(Vec::new()));
        let first = runtime
            .append_child(
                root,
                Recorder {
                    size: size(40.0, 40.0),
                    name: "first",
                    events: Rc::clone(&events),
                    capture_on_down: false,
                    focus_on_down: false,
                },
            )
            .expect("first child");
        let second = runtime
            .append_child(
                root,
                Recorder {
                    size: size(40.0, 40.0),
                    name: "second",
                    events: Rc::clone(&events),
                    capture_on_down: false,
                    focus_on_down: false,
                },
            )
            .expect("second child");
        runtime
            .layout(Constraints::tight(size(200.0, 100.0)).expect("valid constraints"))
            .expect("layout succeeds");

        let center = |bounds: Rect| {
            Point::new(
                bounds.origin.x + bounds.size.width() / 2.0,
                bounds.origin.y + bounds.size.height() / 2.0,
            )
        };
        let first_center = center(runtime.bounds(first).expect("first bounds"));
        let second_center = center(runtime.bounds(second).expect("second bounds"));
        let move_event = |pointer: u64, position: Point| {
            InputEvent::PointerMove(PointerEvent {
                pointer_id: PointerId(pointer),
                position,
                button: None,
                buttons: PointerButtons::NONE,
                modifiers: Modifiers::NONE,
                ..Default::default()
            })
        };

        // Two pointers hovering two widgets: the reverse index holds both.
        let _ = runtime.dispatch_event(&move_event(1, first_center));
        let _ = runtime.dispatch_event(&move_event(2, second_center));
        assert!(runtime.hovered_nodes.contains(&first));
        assert!(runtime.hovered_nodes.contains(&second));
        assert_eq!(runtime.hovered_nodes.len(), 2);

        // Leaving with one pointer removes only its node, not the other's.
        let _ = runtime.dispatch_event(&move_event(1, Point::new(500.0, 500.0)));
        assert!(!runtime.hovered_nodes.contains(&first));
        assert!(runtime.hovered_nodes.contains(&second));

        // The last pointer leaving empties the index.
        let _ = runtime.dispatch_event(&move_event(2, Point::new(500.0, 500.0)));
        assert!(runtime.hovered_nodes.is_empty());
    }

    #[test]
    fn local_widget_animation_damage_stays_inside_the_bounds() {
        let (mut runtime, _child) = panel_runtime(AnimationProbe {
            local: true,
            change_pending: true,
        });

        runtime.advance_animations(Duration::from_millis(16));
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("animated paint succeeds");

        assert_eq!(
            runtime.stats().last_damage(),
            Some(Rect::new(Point::new(6.0, 16.0), size(68.0, 68.0)))
        );
    }

    #[test]
    fn widget_animation_without_opt_in_keeps_full_damage() {
        let (mut runtime, _child) = panel_runtime(AnimationProbe {
            local: false,
            change_pending: true,
        });

        runtime.advance_animations(Duration::from_millis(16));
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("animated paint succeeds");

        assert_eq!(
            runtime.stats().last_damage(),
            Some(Rect::new(Point::ZERO, size(200.0, 100.0)))
        );
    }

    /// A probe that animates continuously (`wait: None`) or sleeps until a
    /// discrete change (`wait: Some`), mirroring the caret/debounce contract.
    struct DiscreteProbe {
        wait: Option<Duration>,
    }

    impl Widget for DiscreteProbe {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(size(20.0, 20.0)))
        }

        fn is_animating(&self) -> bool {
            true
        }

        fn next_animation_change_in(&self) -> Option<Duration> {
            self.wait
        }
    }

    fn two_probe_runtime(first: DiscreteProbe, second: DiscreteProbe) -> UiRuntime {
        let mut runtime = UiRuntime::new(TwoChildHost);
        let root = runtime.root();
        runtime
            .append_child(root, first)
            .expect("first child is appended");
        runtime
            .append_child(root, second)
            .expect("second child is appended");
        runtime
            .layout(Constraints::tight(size(200.0, 100.0)).expect("valid constraints"))
            .expect("layout succeeds");
        runtime
    }

    /// A host that lays out both children at visible positions, so two
    /// animating probes are both eligible to schedule frames.
    struct TwoChildHost;

    impl Widget for TwoChildHost {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(
            &mut self,
            context: &mut LayoutContext<'_>,
            constraints: Constraints,
        ) -> LayoutResult {
            let (first, _) = context
                .layout_child(0, Constraints::loose(constraints.max()))
                .expect("valid child");
            let (second, _) = context
                .layout_child(1, Constraints::loose(constraints.max()))
                .expect("valid child");
            LayoutResult::with_children(
                constraints.constrain(size(200.0, 100.0)),
                vec![
                    ChildLayout::new(first, Point::new(10.0, 10.0)),
                    ChildLayout::new(second, Point::new(50.0, 10.0)),
                ],
            )
        }
    }

    #[test]
    fn discrete_animation_sleeps_until_its_next_change() {
        let runtime = two_probe_runtime(
            DiscreteProbe {
                wait: Some(Duration::from_millis(530)),
            },
            DiscreteProbe { wait: None },
        );
        // The continuous probe keeps the standard cadence...
        assert_eq!(
            runtime.next_frame_in(),
            Some(super::ANIMATION_FRAME_INTERVAL)
        );

        let runtime = two_probe_runtime(
            DiscreteProbe {
                wait: Some(Duration::from_millis(530)),
            },
            DiscreteProbe {
                wait: Some(Duration::from_millis(200)),
            },
        );
        // ...while two discrete animations wait for the sooner change.
        assert_eq!(runtime.next_frame_in(), Some(Duration::from_millis(200)));
    }

    #[test]
    fn idle_tree_schedules_no_frames() {
        let mut runtime = UiRuntime::new(PanelHost);
        let root = runtime.root();
        runtime
            .append_child(
                root,
                AnimationProbe {
                    local: true,
                    change_pending: false,
                },
            )
            .expect("child is appended");
        runtime
            .layout(Constraints::tight(size(200.0, 100.0)).expect("valid constraints"))
            .expect("layout succeeds");
        assert_eq!(runtime.next_frame_in(), None);
    }

    /// A probe that queues a delivery in `advance_animation` and emits it only
    /// from `deliver_deferred`, mirroring the debounced-signal contract.
    struct DeferredProbe {
        countdown: Option<Duration>,
        queued: Option<u32>,
        delivered: Signal<u32>,
    }

    impl Widget for DeferredProbe {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(Size::ZERO))
        }

        fn advance_animation(&mut self, delta: Duration, settle: bool) -> bool {
            if let Some(remaining) = &mut self.countdown {
                if settle || *remaining <= delta {
                    self.countdown = None;
                    self.queued = Some(7);
                } else {
                    *remaining = remaining.saturating_sub(delta);
                }
            }
            false
        }

        fn is_animating(&self) -> bool {
            self.countdown.is_some() || self.queued.is_some()
        }

        fn advances_while_hidden(&self) -> bool {
            self.is_animating()
        }

        fn deliver_deferred(&mut self) {
            if let Some(value) = self.queued.take() {
                self.delivered.emit(&value);
            }
        }
    }

    #[test]
    fn deferred_deliveries_flush_at_frame_boundaries_not_during_advance() {
        let probe = DeferredProbe {
            countdown: Some(Duration::from_millis(100)),
            queued: None,
            delivered: Signal::new(),
        };
        let seen = Rc::new(RefCell::new(Vec::new()));
        let _subscription = probe.delivered.subscribe({
            let seen = Rc::clone(&seen);
            move |value| seen.borrow_mut().push(*value)
        });
        let mut runtime = UiRuntime::new(probe);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");

        // Advancing alone queues the delivery but must not emit it.
        runtime.advance_animations(Duration::from_millis(100));
        assert!(seen.borrow().is_empty());

        // The next tick flushes the queue after advancing.
        runtime.tick(Duration::ZERO);
        assert_eq!(*seen.borrow(), vec![7]);

        // Flushed deliveries do not repeat, and an idle probe schedules no frames.
        runtime.tick(Duration::from_millis(100));
        assert_eq!(*seen.borrow(), vec![7]);
        runtime.settle_animations();
        assert_eq!(runtime.next_frame_in(), None);
    }

    #[test]
    fn settle_and_paint_entry_flush_deferred_deliveries() {
        let probe = DeferredProbe {
            countdown: Some(Duration::from_millis(100)),
            queued: None,
            delivered: Signal::new(),
        };
        let seen = Rc::new(RefCell::new(Vec::new()));
        let _subscription = probe.delivered.subscribe({
            let seen = Rc::clone(&seen);
            move |value| seen.borrow_mut().push(*value)
        });
        let mut runtime = UiRuntime::new(probe);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");

        // Settling jumps the countdown to its end and flushes immediately.
        runtime.settle_animations();
        assert_eq!(*seen.borrow(), vec![7]);

        // A delivery queued by an advance flushes at the next paint entry,
        // before the display list is recorded.
        let probe = DeferredProbe {
            countdown: Some(Duration::from_millis(100)),
            queued: None,
            delivered: Signal::new(),
        };
        let seen = Rc::new(RefCell::new(Vec::new()));
        let _subscription = probe.delivered.subscribe({
            let seen = Rc::clone(&seen);
            move |value| seen.borrow_mut().push(*value)
        });
        let mut runtime = UiRuntime::new(probe);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        runtime.advance_animations(Duration::from_millis(100));
        assert!(seen.borrow().is_empty());
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("paint succeeds");
        assert_eq!(*seen.borrow(), vec![7]);
    }

    #[test]
    fn deferred_deliveries_drain_while_hidden() {
        let probe = DeferredProbe {
            countdown: Some(Duration::from_millis(100)),
            queued: None,
            delivered: Signal::new(),
        };
        let seen = Rc::new(RefCell::new(Vec::new()));
        let _subscription = probe.delivered.subscribe({
            let seen = Rc::clone(&seen);
            move |value| seen.borrow_mut().push(*value)
        });
        let mut runtime = UiRuntime::new(probe);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        runtime.set_presented(false);

        runtime.tick(Duration::from_millis(100));
        assert_eq!(*seen.borrow(), vec![7]);
    }

    #[test]
    fn watched_property_wakes_the_redraw_path() {
        let value = Property::new(1_u32);
        let painted = Rc::new(Cell::new(0));
        let mut runtime = UiRuntime::new(PropertyView {
            value: value.clone(),
            painted: Rc::clone(&painted),
        });
        runtime.watch(&value);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("initial paint succeeds");
        assert_eq!(painted.get(), 1);
        assert!(runtime.take_redraw_request());

        value.set(2);

        assert!(runtime.take_redraw_request());
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("invalidated paint succeeds");
        assert_eq!(painted.get(), 2);
    }

    #[test]
    fn unwatched_property_does_not_request_redraw() {
        let value = Property::new(1_u32);
        let painted = Rc::new(Cell::new(0));
        let mut runtime = UiRuntime::new(PropertyView {
            value: value.clone(),
            painted: Rc::clone(&painted),
        });
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("initial paint succeeds");
        assert!(runtime.take_redraw_request());

        value.set(2);

        assert!(!runtime.take_redraw_request());
    }

    type RegisteredViewParts = (
        UiRuntime,
        Property<u32>,
        Property<u32>,
        Rc<Cell<u32>>,
        Rc<Cell<usize>>,
        WidgetId,
    );

    fn registered_view() -> RegisteredViewParts {
        let tone = Property::new(1_u32);
        let width = Property::new(10_u32);
        let painted = Rc::new(Cell::new(0));
        let layouts = Rc::new(Cell::new(0));
        let mut runtime = UiRuntime::new(Row::new());
        let id = runtime
            .append_child(
                runtime.root(),
                RegisteredProperties {
                    tone: tone.clone(),
                    width: width.clone(),
                    painted: Rc::clone(&painted),
                    layouts: Rc::clone(&layouts),
                },
            )
            .expect("root exists");
        (runtime, tone, width, painted, layouts, id)
    }

    #[test]
    fn registered_paint_property_wakes_redraw_without_explicit_watch() {
        let (mut runtime, tone, _width, painted, layouts, _id) = registered_view();
        runtime.set_layout_audit(false);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("initial paint succeeds");
        assert_eq!(painted.get(), 1);
        assert!(runtime.take_redraw_request());
        let layout_passes = layouts.get();

        tone.set(2);

        assert!(runtime.take_redraw_request());
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("invalidated paint succeeds");
        assert_eq!(painted.get(), 2);
        assert_eq!(
            layouts.get(),
            layout_passes,
            "paint-only damage must not re-run layout"
        );
        let _ = runtime.take_redraw_request();

        // Equal writes stay silent through the registered watch.
        assert!(!tone.set(2));
        assert!(!runtime.take_redraw_request());
    }

    #[test]
    fn registered_layout_property_relays_out_through_paint() {
        let (mut runtime, _tone, width, _painted, _layouts, id) = registered_view();
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        assert!(
            (runtime.bounds(id).expect("view is laid out").size.width() - 10.0).abs()
                < f32::EPSILON
        );
        assert!(runtime.take_redraw_request());

        width.set(48);

        assert!(runtime.take_redraw_request());
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("layout-damaged paint succeeds");
        assert!(
            (runtime.bounds(id).expect("view is laid out").size.width() - 48.0).abs()
                < f32::EPSILON
        );
    }

    #[test]
    fn styled_wrapper_forwards_property_registration() {
        let tone = Property::new(1_u32);
        let painted = Rc::new(Cell::new(0));
        let mut runtime = UiRuntime::new(Row::new());
        runtime
            .append_child(
                runtime.root(),
                crate::Styled::new(RegisteredProperties {
                    tone: tone.clone(),
                    width: Property::new(10_u32),
                    painted: Rc::clone(&painted),
                    layouts: Rc::new(Cell::new(0)),
                }),
            )
            .expect("root exists");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("initial paint succeeds");
        assert!(runtime.take_redraw_request());

        tone.set(2);

        assert!(runtime.take_redraw_request());
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("invalidated paint succeeds");
        assert_eq!(painted.get(), 2);
    }

    #[test]
    fn registration_combines_with_a_later_bind() {
        let (mut runtime, tone, _width, painted, _layouts, _id) = registered_view();
        let source = Property::new(7_u32);
        let _binding = runtime.bind(&tone, &source);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("initial paint succeeds");
        assert_eq!(painted.get(), 7);
        assert!(runtime.take_redraw_request());

        source.set(9);

        assert!(runtime.take_redraw_request());
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("bound paint succeeds");
        assert_eq!(painted.get(), 9);
    }

    #[test]
    fn widget_as_downcasts_a_live_node() {
        let (runtime, _tone, _width, _painted, _layouts, id) = registered_view();
        let view = runtime
            .widget_as::<RegisteredProperties>(id)
            .expect("view is live");
        assert_eq!(view.tone.get(), 1);
        assert!(runtime.widget_as::<Row>(id).is_none(), "wrong type");
        let stale = WidgetId::new(999, 0);
        assert!(runtime.widget_as::<RegisteredProperties>(stale).is_none());
    }

    #[test]
    fn widget_mut_as_downcasts_through_styled_and_invalidates_layout() {
        let mut runtime = UiRuntime::new(Row::new());
        let id = runtime
            .append_child(
                runtime.root(),
                crate::Styled::new(RegisteredProperties {
                    tone: Property::new(1_u32),
                    width: Property::new(10_u32),
                    painted: Rc::new(Cell::new(0)),
                    layouts: Rc::new(Cell::new(0)),
                }),
            )
            .expect("root exists");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        assert!(
            (runtime.bounds(id).expect("view is laid out").size.width() - 10.0).abs()
                < f32::EPSILON
        );
        assert!(runtime.take_redraw_request());

        let view = runtime
            .widget_mut_as::<RegisteredProperties>(id)
            .expect("Styled forwards the downcast");
        view.width.set(48);

        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("mutated paint succeeds");
        assert!(
            (runtime.bounds(id).expect("view is laid out").size.width() - 48.0).abs()
                < f32::EPSILON
        );
        assert!(runtime.widget_mut_as::<Row>(id).is_none(), "wrong type");
        let stale = WidgetId::new(999, 0);
        assert!(
            runtime
                .widget_mut_as::<RegisteredProperties>(stale)
                .is_none()
        );
    }

    fn styled_runtime(source: &str) -> (UiRuntime, WidgetId) {
        let environment = UiEnvironment::from_dss(LightTheme, source).expect("valid DSS");
        let mut runtime = UiRuntime::with_environment(Row::new(), environment);
        let id = runtime
            .append_child(runtime.root(), TypedRecorder)
            .expect("root exists");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let _ = runtime.take_redraw_request();
        (runtime, id)
    }

    fn repaint(runtime: &mut UiRuntime) {
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("paint succeeds");
        let _ = runtime.take_redraw_request();
    }

    #[test]
    fn runtime_classes_restyle_a_mounted_node() {
        let (mut runtime, id) =
            styled_runtime("button { background: #111111; } button.error { background: #ff0000; }");
        assert_eq!(
            runtime.computed_style(id).expect("live").background,
            Some(Color::rgba8(17, 17, 17, 255))
        );

        assert!(runtime.add_class(id, "error").expect("live"));
        assert!(runtime.take_redraw_request());
        repaint(&mut runtime);
        assert_eq!(
            runtime.computed_style(id).expect("live").background,
            Some(Color::rgba8(255, 0, 0, 255))
        );

        assert!(!runtime.add_class(id, "error").expect("live"));
        assert!(!runtime.take_redraw_request(), "equal writes stay silent");
        assert!(runtime.remove_class(id, "error").expect("live"));
        assert!(!runtime.remove_class(id, "error").expect("live"));
        repaint(&mut runtime);
        assert_eq!(
            runtime.computed_style(id).expect("live").background,
            Some(Color::rgba8(17, 17, 17, 255))
        );
    }

    #[test]
    fn set_classes_replaces_only_the_runtime_side() {
        let environment = UiEnvironment::from_dss(
            LightTheme,
            ".base { color: #010203; } .a { background: #111111; } .c { background: #333333; }",
        )
        .expect("valid DSS");
        let mut runtime = UiRuntime::with_environment(Row::new(), environment);
        let id = runtime
            .append_child(
                runtime.root(),
                Styled::new(TypedRecorder).with_class("base"),
            )
            .expect("root exists");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let _ = runtime.take_redraw_request();

        assert!(runtime.set_classes(id, ["a", "b"]).expect("live"));
        let _ = runtime.take_redraw_request();
        assert!(
            !runtime.set_classes(id, ["b", "a"]).expect("live"),
            "an equal set in another order is silent"
        );
        assert!(!runtime.take_redraw_request());

        assert!(runtime.set_classes(id, ["c"]).expect("live"));
        repaint(&mut runtime);
        let style = runtime.computed_style(id).expect("live");
        assert_eq!(style.background, Some(Color::rgba8(51, 51, 51, 255)));
        assert_eq!(
            style.foreground,
            Some(Color::rgba8(1, 2, 3, 255)),
            "the widget's own class survives"
        );

        assert!(runtime.set_classes(id, [] as [&str; 0]).expect("live"));
        repaint(&mut runtime);
        let style = runtime.computed_style(id).expect("live");
        assert_eq!(style.background, None);
        assert_eq!(style.foreground, Some(Color::rgba8(1, 2, 3, 255)));
    }

    #[test]
    fn set_style_id_and_custom_states_restyle() {
        let (mut runtime, id) =
            styled_runtime("#save { background: #123456; } button:invalid { color: #ff0000; }");
        assert!(
            runtime
                .set_style_id(id, Some("save".to_owned()))
                .expect("live")
        );
        assert!(
            !runtime
                .set_style_id(id, Some("save".to_owned()))
                .expect("live")
        );
        repaint(&mut runtime);
        assert_eq!(
            runtime.computed_style(id).expect("live").background,
            Some(Color::rgba8(18, 52, 86, 255))
        );
        assert!(runtime.set_style_id(id, None).expect("live"));

        let invalid = PseudoClass::custom("invalid");
        assert!(runtime.set_state(id, invalid.clone(), true).expect("live"));
        assert!(!runtime.set_state(id, invalid.clone(), true).expect("live"));
        repaint(&mut runtime);
        let style = runtime.computed_style(id).expect("live");
        assert_eq!(style.foreground, Some(Color::rgba8(255, 0, 0, 255)));
        assert_eq!(style.background, None, "the id override is cleared");

        assert!(runtime.set_state(id, invalid.clone(), false).expect("live"));
        assert!(!runtime.set_state(id, invalid, false).expect("live"));
        repaint(&mut runtime);
        assert_eq!(runtime.computed_style(id).expect("live").foreground, None);
    }

    #[test]
    fn set_style_target_overrides_metadata_in_bulk() {
        let (mut runtime, id) = styled_runtime(
            r"
                button { color: #111111; }
                link { color: #00ff00; }
                link:first-child { background: #555555; }
                #bulk.x:done { background: #444444; }
            ",
        );
        // Position and ancestry stay runtime-owned: the fake position is
        // ignored and the node still matches :first-child as the first child.
        assert!(
            runtime
                .set_style_target(id, &StyleTarget::new("link").with_child_position(7, 9))
                .expect("live")
        );
        repaint(&mut runtime);
        let style = runtime.computed_style(id).expect("live");
        assert_eq!(style.foreground, Some(Color::rgba8(0, 255, 0, 255)));
        assert_eq!(style.background, Some(Color::rgba8(85, 85, 85, 255)));

        let bulk = StyleTarget::new("link")
            .with_id("bulk")
            .with_class("x")
            .with_state(PseudoClass::custom("done"));
        assert!(runtime.set_style_target(id, &bulk).expect("live"));
        assert!(!runtime.set_style_target(id, &bulk).expect("live"));
        repaint(&mut runtime);
        assert_eq!(
            runtime.computed_style(id).expect("live").background,
            Some(Color::rgba8(68, 68, 68, 255))
        );

        assert!(
            runtime
                .set_style_target(id, &StyleTarget::empty())
                .expect("live")
        );
        repaint(&mut runtime);
        let style = runtime.computed_style(id).expect("live");
        assert_eq!(style.foreground, Some(Color::rgba8(17, 17, 17, 255)));
        assert_eq!(style.background, None);
    }

    #[test]
    fn style_setters_reject_stale_handles() {
        let (mut runtime, _id) = styled_runtime("button { color: #111111; }");
        let stale = WidgetId::new(999, 0);
        assert_eq!(
            runtime.set_classes(stale, ["x"]),
            Err(UiRuntimeError::InvalidWidgetId)
        );
        assert_eq!(
            runtime.add_class(stale, "x"),
            Err(UiRuntimeError::InvalidWidgetId)
        );
        assert_eq!(
            runtime.remove_class(stale, "x"),
            Err(UiRuntimeError::InvalidWidgetId)
        );
        assert_eq!(
            runtime.set_style_id(stale, Some("x".to_owned())),
            Err(UiRuntimeError::InvalidWidgetId)
        );
        assert_eq!(
            runtime.set_state(stale, PseudoClass::custom("x"), true),
            Err(UiRuntimeError::InvalidWidgetId)
        );
        assert_eq!(
            runtime.set_style_target(stale, &StyleTarget::empty()),
            Err(UiRuntimeError::InvalidWidgetId)
        );
    }

    #[test]
    fn style_overrides_survive_move_child() {
        let environment = UiEnvironment::from_dss(
            LightTheme,
            ".left button.error { color: #ff0000; } .right button.error { color: #00ff00; }",
        )
        .expect("valid DSS");
        let mut runtime = UiRuntime::with_environment(Row::new(), environment);
        let root = runtime.root();
        let left = runtime
            .append_child(root, Styled::new(Row::new()).with_class("left"))
            .expect("root exists");
        let right = runtime
            .append_child(root, Styled::new(Row::new()).with_class("right"))
            .expect("root exists");
        let leaf = runtime
            .append_child(left, TypedRecorder)
            .expect("left exists");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        assert!(runtime.add_class(leaf, "error").expect("live"));
        repaint(&mut runtime);
        assert_eq!(
            runtime.computed_style(leaf).expect("live").foreground,
            Some(Color::rgba8(255, 0, 0, 255))
        );

        runtime.move_child(leaf, right, 0).expect("move succeeds");
        repaint(&mut runtime);
        assert_eq!(
            runtime.computed_style(leaf).expect("live").foreground,
            Some(Color::rgba8(0, 255, 0, 255)),
            "the class survived the move and resolves against the new parent"
        );
    }

    #[test]
    fn class_change_relays_out_through_layout() {
        let (mut runtime, id) = styled_runtime("button.wide { width: 40px; }");
        assert!(runtime.bounds(id).expect("laid out").size.width() < f32::EPSILON);
        assert!(runtime.add_class(id, "wide").expect("live"));
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        assert!(
            (runtime.bounds(id).expect("laid out").size.width() - 40.0).abs() < f32::EPSILON,
            "DSS sizes apply after a class change"
        );
    }

    #[test]
    fn bind_synchronizes_now_and_follows_source_changes() {
        let source = Property::new(7_u32);
        let target = Property::new(0_u32);
        let painted = Rc::new(Cell::new(0));
        let mut runtime = UiRuntime::new(PropertyView {
            value: target.clone(),
            painted: Rc::clone(&painted),
        });
        let binding = runtime.bind(&target, &source);
        assert_eq!(target.get(), 7);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("initial paint succeeds");
        assert_eq!(painted.get(), 7);

        source.set(9);
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("bound paint succeeds");
        assert_eq!(painted.get(), 9);

        drop(binding);
        source.set(11);
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("unbound paint succeeds");
        assert_eq!(painted.get(), 9);
    }

    #[test]
    fn bind_layout_relays_out_through_paint() {
        let source = Property::new(20_u32);
        let width = Property::new(10_u32);
        let mut runtime = UiRuntime::new(SizedByProperty {
            width: width.clone(),
        });
        let _binding = runtime.bind_layout(&width, &source);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let root = runtime.root();
        assert!(
            (runtime.bounds(root).expect("root is laid out").size.width() - 20.0).abs()
                < f32::EPSILON
        );

        source.set(48);
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("bound paint succeeds");

        assert!(
            (runtime.bounds(root).expect("root is laid out").size.width() - 48.0).abs()
                < f32::EPSILON
        );
    }

    #[test]
    fn bind_safely_relays_out_unregistered_properties_and_keeps_registered_paint_localized() {
        // 1. Unregistered property bound with plain `bind` still relays out even
        //    with layout_audit disabled (release-build behavior).
        let source = Property::new(20_u32);
        let width = Property::new(10_u32);
        let mut runtime = UiRuntime::new(SizedByProperty {
            width: width.clone(),
        });
        runtime.set_layout_audit(false);
        let _binding = runtime.bind(&width, &source);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let root = runtime.root();
        assert!(
            (runtime.bounds(root).expect("root is laid out").size.width() - 20.0).abs()
                < f32::EPSILON
        );

        source.set(48);
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("bound paint succeeds");
        assert!(
            (runtime.bounds(root).expect("root is laid out").size.width() - 48.0).abs()
                < f32::EPSILON
        );

        // 2. Registered paint-only property bound with `bind` stays paint-only (no extra layout).
        let (mut runtime, tone, _width, painted, layouts, _id) = registered_view();
        runtime.set_layout_audit(false);
        let tone_source = Property::new(3_u32);
        let _tone_binding = runtime.bind(&tone, &tone_source);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("initial paint succeeds");
        let layouts_before = layouts.get();
        assert_eq!(painted.get(), 3);

        tone_source.set(8);
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("bound paint succeeds");
        assert_eq!(painted.get(), 8);
        assert_eq!(
            layouts.get(),
            layouts_before,
            "registered paint property bound via `bind` must not trigger relayout"
        );
    }

    #[test]
    fn cyclic_bindings_converge() {
        let left = Property::new(0_u32);
        let right = Property::new(0_u32);
        let runtime = UiRuntime::new(PaintRecorder);
        let _left_binding = runtime.bind(&left, &right);
        let _right_binding = runtime.bind(&right, &left);

        right.set(5);

        assert_eq!(left.get(), 5);
        assert_eq!(right.get(), 5);
    }

    #[test]
    fn bind_two_way_syncs_both_directions_and_stays_silent_on_equal_writes() {
        let widget = Property::new("old".to_owned());
        let state = Property::new("initial".to_owned());
        let mut runtime = UiRuntime::new(PaintRecorder);
        let _binding = runtime.bind_two_way(&widget, &state);
        assert_eq!(widget.get(), "initial", "the second side wins at setup");
        let _ = runtime.take_redraw_request();

        // Widget-side edit flows back into application state.
        widget.set("typed".to_owned());
        assert_eq!(state.get(), "typed");
        assert!(runtime.take_redraw_request());
        let _ = runtime.take_redraw_request();

        // State-side write flows into the widget.
        state.set("pushed".to_owned());
        assert_eq!(widget.get(), "pushed");
        assert!(runtime.take_redraw_request());
        let _ = runtime.take_redraw_request();

        // The cycle converged: an equal write re-triggers nothing.
        assert!(!widget.set("pushed".to_owned()));
        assert!(!runtime.take_redraw_request());
    }

    #[test]
    fn dropping_two_way_binding_disconnects_both_directions() {
        let widget = Property::new(0_u32);
        let state = Property::new(0_u32);
        let runtime = UiRuntime::new(PaintRecorder);
        let binding = runtime.bind_two_way(&widget, &state);
        state.set(3);
        assert_eq!(widget.get(), 3);
        widget.set(7);
        assert_eq!(state.get(), 7);

        drop(binding);
        widget.set(9);
        assert_eq!(state.get(), 7, "reverse direction is gone");
        state.set(11);
        assert_eq!(widget.get(), 9, "forward direction is gone");
    }

    #[test]
    fn bind_two_way_converges_to_a_normalized_value() {
        let clamped = Property::normalized(0_u32, |value| value.min(10));
        let state = Property::new(0_u32);
        let runtime = UiRuntime::new(PaintRecorder);
        let _binding = runtime.bind_two_way(&clamped, &state);

        state.set(50);

        assert_eq!(clamped.get(), 10);
        assert_eq!(state.get(), 10, "normalization pulls the state back");
    }

    #[test]
    fn bind_two_way_layout_relays_out_in_both_directions() {
        let source = Property::new(20_u32);
        let width = Property::new(10_u32);
        let mut runtime = UiRuntime::new(SizedByProperty {
            width: width.clone(),
        });
        let _binding = runtime.bind_two_way_layout(&width, &source);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let root = runtime.root();
        assert!(
            (runtime.bounds(root).expect("root is laid out").size.width() - 20.0).abs()
                < f32::EPSILON
        );
        let _ = runtime.take_redraw_request();

        // A widget-side write invalidates layout and reaches the source.
        width.set(48);
        assert_eq!(source.get(), 48);
        assert!(runtime.take_redraw_request());
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("bound paint succeeds");
        assert!(
            (runtime.bounds(root).expect("root is laid out").size.width() - 48.0).abs()
                < f32::EPSILON
        );
    }

    #[test]
    fn retain_keeps_bindings_and_subscriptions_alive_until_runtime_drop() {
        let source = Property::new(1_u32);
        let target = Property::new(0_u32);
        let signal = drawen_signals::Signal::new();
        let observed = Rc::new(Cell::new(0_u32));

        {
            let mut runtime = UiRuntime::new(PaintRecorder);
            let binding = runtime.bind(&target, &source);
            runtime.retain(binding);
            runtime.retain(signal.subscribe({
                let observed = Rc::clone(&observed);
                move |value: &u32| observed.set(observed.get() + *value)
            }));

            source.set(4);
            signal.emit(&5);
            assert_eq!(target.get(), 4);
            assert_eq!(observed.get(), 5);
        }

        source.set(9);
        signal.emit(&10);
        assert_eq!(target.get(), 4, "retained binding disconnects with runtime");
        assert_eq!(
            observed.get(),
            5,
            "retained subscription disconnects with runtime"
        );
    }

    #[test]
    fn retain_for_disconnects_on_remove_subtree_and_survives_move_child() {
        let source = Property::new(1_u32);
        let target = Property::new(0_u32);
        let signal = drawen_signals::Signal::new();
        let received = Property::new(0_u32);

        let mut runtime = UiRuntime::new(PaintRecorder);
        let root = runtime.root();
        let branch_a = runtime
            .append_child(root, PaintRecorder)
            .expect("append branch_a");
        let branch_b = runtime
            .append_child(root, PaintRecorder)
            .expect("append branch_b");
        let leaf = runtime
            .append_child(branch_a, PaintRecorder)
            .expect("append leaf");

        let binding = runtime.bind(&target, &source);
        runtime
            .retain_for(leaf, binding)
            .expect("retain_for on live leaf");
        runtime
            .retain_for(leaf, signal.forward_to(&received))
            .expect("retain_for subscription on live leaf");

        // Moving the leaf to another parent keeps its retained handles alive.
        runtime
            .move_child(leaf, branch_b, 0)
            .expect("move leaf to branch_b");
        source.set(7);
        signal.emit(&3);
        assert_eq!(target.get(), 7);
        assert_eq!(received.get(), 3);

        // Removing an ancestor disconnects the descendant's retained handles.
        runtime.remove_subtree(branch_b).expect("remove branch_b");
        source.set(12);
        signal.emit(&8);
        assert_eq!(target.get(), 7);
        assert_eq!(received.get(), 3);

        // Stale handles are rejected.
        assert_eq!(
            runtime.retain_for(leaf, signal.forward_to(&received)),
            Err(UiRuntimeError::InvalidWidgetId)
        );
    }

    #[test]
    fn registered_paint_property_produces_local_damage_and_skips_clean_siblings() {
        struct LocalPaintWidget {
            value: Property<u32>,
            paints: Rc<Cell<usize>>,
        }

        impl Widget for LocalPaintWidget {
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }

            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }

            fn register_properties(&self, properties: &PropertyRegistration<'_>) {
                properties.paint(&self.value);
            }

            fn layout(&mut self, _: &mut LayoutContext<'_>, _: Constraints) -> LayoutResult {
                LayoutResult::new(size(40.0, 20.0))
            }

            fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
                self.paints.set(self.paints.get() + 1);
                let red = u8::try_from(self.value.get().min(255)).expect("clamped");
                context.fill_rect(bounds, Color::rgba8(red, 0, 0, 255));
            }
        }

        let mut runtime = UiRuntime::new(Row::new());
        runtime.set_layout_audit(false);
        let root = runtime.root();

        let left_prop = Property::new(1_u32);
        let left_paints = Rc::new(Cell::new(0));
        let right_paints = Rc::new(Cell::new(0));

        // Bind BEFORE mount to verify fallback refinement into targeted damage.
        let source = Property::new(1_u32);
        let binding = runtime.bind(&left_prop, &source);
        runtime.retain(binding);

        runtime
            .append_child(
                root,
                LocalPaintWidget {
                    value: left_prop.clone(),
                    paints: Rc::clone(&left_paints),
                },
            )
            .expect("left child");
        runtime
            .append_child(
                root,
                SizedPaintCounter {
                    size: size(40.0, 20.0),
                    paints: Rc::clone(&right_paints),
                    handles_moves: false,
                    redraw_on_key: false,
                },
            )
            .expect("right child");

        runtime
            .layout(Constraints::tight(size(200.0, 100.0)).expect("valid constraints"))
            .expect("layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("initial paint succeeds");
        assert_eq!(left_paints.get(), 1);
        assert_eq!(right_paints.get(), 1);

        // Updating via the bound source triggers localized damage and skips the clean sibling.
        source.set(42);
        assert!(runtime.take_redraw_request());
        assert!(
            matches!(runtime.frame_damage(), FrameDamage::Region(_)),
            "expected localized Region damage, got {:?}",
            runtime.frame_damage()
        );
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("localized paint succeeds");

        assert_eq!(left_paints.get(), 2);
        assert_eq!(right_paints.get(), 1, "clean sibling must not repaint");
        assert!(runtime.stats().last_paint_patched());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn registered_layout_property_in_tight_boundary_produces_local_damage() {
        struct TightSlot;

        impl Widget for TightSlot {
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }

            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }

            fn layout(
                &mut self,
                context: &mut LayoutContext<'_>,
                constraints: Constraints,
            ) -> LayoutResult {
                let slot_size = size(60.0, 40.0);
                let tight = Constraints::tight(slot_size).expect("valid tight constraints");
                let mut children = Vec::new();
                for index in 0..context.child_count() {
                    let (id, _) = context
                        .layout_child(index, tight)
                        .expect("slot child exists");
                    children.push(ChildLayout::new(id, Point::new(0.0, 0.0)));
                }
                LayoutResult::with_children(constraints.constrain(slot_size), children)
            }

            fn paint(&self, _: &mut PaintContext<'_>, _: &UiEnvironment, _: Rect) {}
        }

        struct LocalLayoutWidget {
            width: Property<f32>,
            paints: Rc<Cell<usize>>,
        }

        impl Widget for LocalLayoutWidget {
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }

            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }

            fn register_properties(&self, properties: &PropertyRegistration<'_>) {
                properties.layout(&self.width);
            }

            fn layout(
                &mut self,
                _: &mut LayoutContext<'_>,
                constraints: Constraints,
            ) -> LayoutResult {
                let w = 10.0 + self.width.get().clamp(0.0, 40.0);
                LayoutResult::new(constraints.constrain(size(w, 20.0)))
            }

            fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
                self.paints.set(self.paints.get() + 1);
                context.fill_rect(bounds, Color::BLACK);
            }
        }

        let mut runtime = UiRuntime::new(Row::new());
        runtime.set_layout_audit(false);
        let root = runtime.root();
        let slot = runtime.append_child(root, TightSlot).expect("slot");
        let width = Property::new(5.0_f32);
        let left_paints = Rc::new(Cell::new(0));
        let right_paints = Rc::new(Cell::new(0));

        runtime
            .append_child(
                slot,
                LocalLayoutWidget {
                    width: width.clone(),
                    paints: Rc::clone(&left_paints),
                },
            )
            .expect("inner widget");
        runtime
            .append_child(
                root,
                SizedPaintCounter {
                    size: size(40.0, 20.0),
                    paints: Rc::clone(&right_paints),
                    handles_moves: false,
                    redraw_on_key: false,
                },
            )
            .expect("clean sibling");

        runtime
            .layout(Constraints::tight(size(200.0, 100.0)).expect("valid constraints"))
            .expect("initial layout");
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("initial paint");
        assert_eq!(left_paints.get(), 1);
        assert_eq!(right_paints.get(), 1);

        width.set(25.0);
        assert!(runtime.take_redraw_request());
        assert!(
            matches!(runtime.frame_damage(), FrameDamage::Region(_)),
            "expected localized Region damage for tight relayout boundary, got {:?}",
            runtime.frame_damage()
        );
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("localized layout + paint");

        assert_eq!(left_paints.get(), 2);
        assert_eq!(
            right_paints.get(),
            1,
            "clean sibling outside tight boundary must not repaint"
        );
    }

    #[test]
    fn mount_and_append_with_configure_children_and_scope_bindings_to_node_lifetime() {
        struct ConfiguredWidget {
            value: Property<u32>,
            fired: drawen_signals::Signal<u32>,
        }

        impl Widget for ConfiguredWidget {
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }

            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }

            fn register_properties(&self, properties: &PropertyRegistration<'_>) {
                properties.paint(&self.value);
            }

            fn layout(&mut self, _: &mut LayoutContext<'_>, _: Constraints) -> LayoutResult {
                LayoutResult::new(size(20.0, 20.0))
            }

            fn paint(&self, _: &mut PaintContext<'_>, _: &UiEnvironment, _: Rect) {}
        }

        let mut runtime = UiRuntime::new(Row::new());
        let root = runtime.root();
        let source = Property::new(10_u32);
        let received = Property::new(0_u32);
        let fired = drawen_signals::Signal::new();

        let id = runtime
            .append_with(
                root,
                ConfiguredWidget {
                    value: Property::new(0_u32),
                    fired: fired.clone(),
                },
                |node| {
                    node.bind_prop(|w| w.value.clone(), &source)
                        .retain_with(|w| w.fired.forward_to(&received))
                        .add_class("primary")
                        .set_style_id("configured");
                    let _ = node.append(PaintRecorder);
                },
            )
            .expect("append_with succeeds");

        assert_eq!(
            runtime
                .widget_as::<ConfiguredWidget>(id)
                .expect("widget exists")
                .value
                .get(),
            10
        );
        assert_eq!(runtime.children(id).expect("children").len(), 1);

        source.set(25);
        fired.emit(&7);
        assert_eq!(
            runtime
                .widget_as::<ConfiguredWidget>(id)
                .expect("widget exists")
                .value
                .get(),
            25
        );
        assert_eq!(received.get(), 7);

        // Removing the subtree disconnects the bindings and subscriptions attached via NodeScope.
        runtime.remove_subtree(id).expect("remove subtree");
        fired.emit(&99);
        assert_eq!(received.get(), 7);
    }

    #[test]
    fn build_and_node_scope_compositional_helpers_wire_children_signals_and_sync() {
        struct SyncWidget {
            value: Property<u32>,
            changed: drawen_signals::Signal<u32>,
            clicked: drawen_signals::Signal<()>,
        }

        impl Widget for SyncWidget {
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }

            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }

            fn register_properties(&self, properties: &PropertyRegistration<'_>) {
                properties.paint(&self.value);
            }

            fn layout(&mut self, _: &mut LayoutContext<'_>, _: Constraints) -> LayoutResult {
                LayoutResult::new(size(20.0, 20.0))
            }

            fn paint(&self, _: &mut PaintContext<'_>, _: &UiEnvironment, _: Rect) {}
        }

        impl super::ValueControl<u32> for SyncWidget {
            fn value_property(&self) -> Property<u32> {
                self.value.clone()
            }

            fn value_changed(&self) -> drawen_signals::Signal<u32> {
                self.changed.clone()
            }
        }

        let state = Property::new(42_u32);
        let clicks = Rc::new(Cell::new(0_u32));
        let changed = drawen_signals::Signal::new();
        let clicked = drawen_signals::Signal::new();
        let mut child_id = None;

        let mut runtime = UiRuntime::build(Row::new(), |root| {
            let id = root.add_with(
                SyncWidget {
                    value: Property::new(0_u32),
                    changed: changed.clone(),
                    clicked: clicked.clone(),
                },
                |node| {
                    let clicks = Rc::clone(&clicks);
                    node.sync(&state).on(
                        |w| w.clicked.clone(),
                        move |()| clicks.set(clicks.get() + 1),
                    );
                    node.add(PaintRecorder);
                },
            );
            child_id = Some(id);
            let mut extra = root.child(Row::new());
            extra.add(PaintRecorder);
        });

        let id = child_id.expect("child_id set");
        assert_eq!(runtime.children(runtime.root()).expect("root").len(), 2);
        assert_eq!(runtime.children(id).expect("child").len(), 1);
        assert_eq!(
            runtime
                .widget_as::<SyncWidget>(id)
                .expect("widget")
                .value
                .get(),
            42
        );

        // State -> widget
        state.set(100);
        assert_eq!(
            runtime
                .widget_as::<SyncWidget>(id)
                .expect("widget")
                .value
                .get(),
            100
        );

        // User signal -> state -> widget
        changed.emit(&77);
        assert_eq!(state.get(), 77);
        assert_eq!(
            runtime
                .widget_as::<SyncWidget>(id)
                .expect("widget")
                .value
                .get(),
            77
        );

        // `on` callback
        clicked.emit(&());
        assert_eq!(clicks.get(), 1);

        // `root_scope` attaches directly to the root without passing root id.
        runtime.root_scope::<Row>().add(PaintRecorder);
        assert_eq!(runtime.children(runtime.root()).expect("root").len(), 3);

        // Removing the node drops all subscriptions/bindings created via sync/on.
        runtime.remove_subtree(id).expect("remove subtree");
        changed.emit(&5);
        clicked.emit(&());
        assert_eq!(state.get(), 77);
        assert_eq!(clicks.get(), 1);
    }

    struct WrappedTestWidget {
        value: Property<u32>,
        extra: Property<bool>,
        changed: drawen_signals::Signal<u32>,
        clicked: drawen_signals::Signal<()>,
        tag: u32,
    }

    impl WrappedTestWidget {
        fn new(
            changed: &drawen_signals::Signal<u32>,
            clicked: &drawen_signals::Signal<()>,
        ) -> Self {
            Self {
                value: Property::new(0_u32),
                extra: Property::new(false),
                changed: changed.clone(),
                clicked: clicked.clone(),
                tag: 0,
            }
        }
    }

    impl Widget for WrappedTestWidget {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn register_properties(&self, properties: &PropertyRegistration<'_>) {
            properties.paint(&self.value);
            properties.paint(&self.extra);
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, _: Constraints) -> LayoutResult {
            LayoutResult::new(size(20.0, 20.0))
        }

        fn paint(&self, _: &mut PaintContext<'_>, _: &UiEnvironment, _: Rect) {}
    }

    impl super::ValueControl<u32> for WrappedTestWidget {
        fn value_property(&self) -> Property<u32> {
            self.value.clone()
        }

        fn value_changed(&self) -> drawen_signals::Signal<u32> {
            self.changed.clone()
        }
    }

    #[test]
    fn node_scope_works_with_styled_wrapper() {
        let (state, flag) = (Property::new(10_u32), Property::new(true));
        let (changed, clicked) = (drawen_signals::Signal::new(), drawen_signals::Signal::new());
        let clicks = Rc::new(Cell::new(0_u32));
        let mut styled_id = None;

        let mut runtime = UiRuntime::build(Row::new(), |root| {
            styled_id = Some(
                root.add_with(
                    crate::Styled::new(WrappedTestWidget::new(&changed, &clicked))
                        .with_class("primary"),
                    |node| {
                        let clicks = Rc::clone(&clicks);
                        node.sync(&state).bind_prop(|w| w.extra.clone(), &flag).on(
                            |w| w.clicked.clone(),
                            move |()| clicks.set(clicks.get() + 1),
                        );
                        assert_eq!(node.widget().value.get(), 10);
                        node.widget_mut().tag = 7;
                    },
                ),
            );
        });

        let styled_id = styled_id.expect("styled_id set");
        assert_eq!(
            runtime
                .widget_as::<crate::Styled<WrappedTestWidget>>(styled_id)
                .expect("Styled")
                .tag,
            7
        );
        assert_eq!(
            runtime
                .widget_as::<WrappedTestWidget>(styled_id)
                .expect("inner")
                .tag,
            7
        );
        assert!(
            runtime
                .widget_mut_as::<crate::Styled<WrappedTestWidget>>(styled_id)
                .is_some()
        );
        assert!(
            runtime
                .widget_mut_as::<WrappedTestWidget>(styled_id)
                .is_some()
        );

        state.set(25);
        flag.set(false);
        let inner = runtime
            .widget_as::<WrappedTestWidget>(styled_id)
            .expect("inner");
        assert_eq!(inner.value.get(), 25);
        assert!(!inner.extra.get());
        changed.emit(&99);
        assert_eq!(state.get(), 99);
        clicked.emit(&());
        assert_eq!(clicks.get(), 1);
    }

    #[test]
    fn node_scope_works_with_boxed_and_nested_styled_wrappers() {
        let (boxed_state, boxed_changed) = (Property::new(5_u32), drawen_signals::Signal::new());
        let nested_clicked = drawen_signals::Signal::new();
        let nested_clicks = Rc::new(Cell::new(0_u32));
        let (mut boxed_id, mut nested_id) = (None, None);

        let runtime = UiRuntime::build(Row::new(), |root| {
            boxed_id = Some(root.add_with(
                Box::new(WrappedTestWidget::new(
                    &boxed_changed,
                    &drawen_signals::Signal::new(),
                )),
                |node| {
                    node.sync(&boxed_state);
                    assert_eq!(node.widget().value.get(), 5);
                },
            ));
            nested_id = Some(
                root.add_with(
                    crate::Styled::new(
                        crate::Styled::new(WrappedTestWidget::new(
                            &drawen_signals::Signal::new(),
                            &nested_clicked,
                        ))
                        .with_class("inner"),
                    )
                    .with_class("outer"),
                    |node| {
                        let nested_clicks = Rc::clone(&nested_clicks);
                        node.on(
                            |w| w.clicked.clone(),
                            move |()| {
                                nested_clicks.set(nested_clicks.get() + 1);
                            },
                        );
                    },
                ),
            );
        });

        let boxed_id = boxed_id.expect("boxed_id set");
        let nested_id = nested_id.expect("nested_id set");

        boxed_changed.emit(&33);
        assert_eq!(boxed_state.get(), 33);
        assert!(
            runtime
                .widget_as::<Box<WrappedTestWidget>>(boxed_id)
                .is_some()
        );
        assert!(runtime.widget_as::<WrappedTestWidget>(boxed_id).is_some());

        nested_clicked.emit(&());
        assert_eq!(nested_clicks.get(), 1);
        assert!(
            runtime
                .widget_as::<crate::Styled<crate::Styled<WrappedTestWidget>>>(nested_id)
                .is_some()
        );
        assert!(runtime.widget_as::<WrappedTestWidget>(nested_id).is_some());
    }

    #[test]
    fn node_scope_watch_and_default_widget_as_any_work_without_boilerplate() {
        struct MinimalWidget {
            tag: u32,
        }

        // No `as_any` or `as_any_mut` override needed.
        impl Widget for MinimalWidget {
            fn layout(&mut self, _: &mut LayoutContext<'_>, _: Constraints) -> LayoutResult {
                LayoutResult::new(size(10.0, 10.0))
            }

            fn paint(&self, _: &mut PaintContext<'_>, _: &UiEnvironment, _: Rect) {}
        }

        let watched_paint = Property::new(1_u32);
        let watched_layout = Property::new(2_u32);
        let (mut direct_id, mut styled_id) = (None, None);

        let mut runtime = UiRuntime::build(Row::new(), |root| {
            root.watch(&watched_paint).watch_layout(&watched_layout);
            direct_id = Some(root.add_with(MinimalWidget { tag: 1 }, |node| {
                assert_eq!(node.widget().tag, 1);
                node.widget_mut().tag = 11;
            }));
            styled_id = Some(root.add_with(
                crate::Styled::new(MinimalWidget { tag: 2 }).with_class("card"),
                |node| {
                    assert_eq!(node.widget().tag, 2);
                    node.widget_mut().tag = 22;
                },
            ));
        });

        let direct_id = direct_id.expect("direct_id");
        let styled_id = styled_id.expect("styled_id");
        assert_eq!(
            runtime
                .widget_as::<MinimalWidget>(direct_id)
                .expect("direct")
                .tag,
            11
        );
        assert_eq!(
            runtime
                .widget_as::<MinimalWidget>(styled_id)
                .expect("styled inner")
                .tag,
            22
        );
        assert_eq!(
            runtime
                .widget_mut_as::<MinimalWidget>(styled_id)
                .expect("styled inner mut")
                .tag,
            22
        );

        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let _ = runtime.take_redraw_request();

        watched_paint.set(10);
        assert!(runtime.take_redraw_request());
        watched_layout.set(20);
        assert!(runtime.take_redraw_request());
    }

    #[test]
    fn runtime_and_node_scope_derived_properties_update_and_cleanup() {
        struct DisplayWidget {
            label: Property<String>,
            enabled: Property<bool>,
        }

        impl Widget for DisplayWidget {
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }

            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }

            fn register_properties(&self, properties: &PropertyRegistration<'_>) {
                properties.layout(&self.label);
                properties.paint(&self.enabled);
            }

            fn layout(&mut self, _: &mut LayoutContext<'_>, _: Constraints) -> LayoutResult {
                LayoutResult::new(size(20.0, 20.0))
            }

            fn paint(&self, _: &mut PaintContext<'_>, _: &UiEnvironment, _: Rect) {}
        }

        let name = Property::new(String::new());
        let agreed = Property::new(false);
        let count = Property::new(0_u32);
        let mut widget_id = None;

        let mut runtime = UiRuntime::build(Row::new(), |root| {
            let valid = root.combine(&name, &agreed, |n, a| !n.trim().is_empty() && *a);
            widget_id = Some(root.add_with(
                DisplayWidget {
                    label: Property::new(String::new()),
                    enabled: Property::new(false),
                },
                |node| {
                    node.bind_layout_mapped(|w| w.label.clone(), &count, |n| format!("Count: {n}"))
                        .bind_mapped(|w| w.enabled.clone(), &valid, |v| *v);
                },
            ));
        });

        let id = widget_id.expect("widget_id");
        let doubled = runtime.map(&count, |n| n * 2);
        let summary = runtime.combine(&name, &count, |n, c| format!("{n}:{c}"));

        assert_eq!(
            runtime
                .widget_as::<DisplayWidget>(id)
                .expect("widget")
                .label
                .get(),
            "Count: 0"
        );
        assert!(
            !runtime
                .widget_as::<DisplayWidget>(id)
                .expect("widget")
                .enabled
                .get()
        );
        assert_eq!(doubled.get(), 0);
        assert_eq!(summary.get(), ":0");

        name.set(String::from("Ada"));
        agreed.set(true);
        count.set(3);

        assert_eq!(
            runtime
                .widget_as::<DisplayWidget>(id)
                .expect("widget")
                .label
                .get(),
            "Count: 3"
        );
        assert!(
            runtime
                .widget_as::<DisplayWidget>(id)
                .expect("widget")
                .enabled
                .get()
        );
        assert_eq!(doubled.get(), 6);
        assert_eq!(summary.get(), "Ada:3");

        // Removing the child disconnects its node-scoped mapped bindings,
        // while runtime-scoped derived properties continue updating.
        let label_prop = runtime
            .widget_as::<DisplayWidget>(id)
            .expect("widget")
            .label
            .clone();
        runtime.remove_subtree(id).expect("remove subtree");
        count.set(10);
        assert_eq!(label_prop.get(), "Count: 3");
        assert_eq!(doubled.get(), 20);
        assert_eq!(summary.get(), "Ada:10");
    }

    #[test]
    fn sync_children_reconciles_by_key_reorders_and_cleans_up_removed_subtrees() {
        struct KeyedLeaf {
            key: &'static str,
        }

        impl Widget for KeyedLeaf {
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }

            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }

            fn layout(&mut self, _: &mut LayoutContext<'_>, _: Constraints) -> LayoutResult {
                LayoutResult::new(size(10.0, 10.0))
            }
        }

        let mounts = Rc::new(Cell::new(0_usize));
        let signal = drawen_signals::Signal::<&'static str>::new();
        let heard = Rc::new(RefCell::new(Vec::<&'static str>::new()));

        let mut runtime = UiRuntime::build(Row::new(), |root| {
            let mounts = Rc::clone(&mounts);
            let signal = signal.clone();
            let heard = Rc::clone(&heard);
            root.sync_children(
                ["a", "b", "c"],
                |k| *k,
                move |parent, key| {
                    mounts.set(mounts.get() + 1);
                    let heard = Rc::clone(&heard);
                    let signal = signal.clone();
                    parent.add_with(KeyedLeaf { key }, move |node| {
                        node.retain(signal.subscribe(move |msg| {
                            if *msg == key {
                                heard.borrow_mut().push(key);
                            }
                        }));
                    })
                },
            );
        });

        let root = runtime.root();
        let initial_ids: Vec<WidgetId> = runtime.children(root).expect("root").to_vec();
        assert_eq!(initial_ids.len(), 3);
        assert_eq!(mounts.get(), 3);

        // Re-syncing identical keys in identical order mounts nothing and keeps all IDs.
        runtime
            .sync_children(
                root,
                ["a", "b", "c"],
                |k| *k,
                |parent, key| {
                    mounts.set(mounts.get() + 1);
                    parent.add(KeyedLeaf { key })
                },
            )
            .expect("sync succeeds");
        assert_eq!(mounts.get(), 3);
        assert_eq!(
            runtime.children(root).expect("root"),
            initial_ids.as_slice()
        );

        // Reorder [c, a], drop b, insert d at index 1 -> [c, d, a].
        runtime
            .sync_children(
                root,
                ["c", "d", "a"],
                |k| *k,
                |parent, key| {
                    mounts.set(mounts.get() + 1);
                    parent.add(KeyedLeaf { key })
                },
            )
            .expect("sync succeeds");
        assert_eq!(mounts.get(), 4, "only new key `d` should be mounted");

        let synced_ids: Vec<WidgetId> = runtime.children(root).expect("root").to_vec();
        assert_eq!(synced_ids.len(), 3);
        assert_eq!(synced_ids[0], initial_ids[2], "`c` keeps its WidgetId");
        assert_eq!(synced_ids[2], initial_ids[0], "`a` keeps its WidgetId");
        assert_eq!(
            runtime
                .widget_as::<KeyedLeaf>(synced_ids[1])
                .expect("d")
                .key,
            "d"
        );

        // Subscription attached to removed key `b` was automatically dropped,
        // while `a` and `c` still receive events.
        signal.emit(&"b");
        signal.emit(&"a");
        signal.emit(&"c");
        assert_eq!(*heard.borrow(), vec!["a", "c"]);
    }

    #[test]
    fn tick_drains_property_damage_while_hidden() {
        let value = Property::new(1_u32);
        let painted = Rc::new(Cell::new(0));
        let mut runtime = UiRuntime::new(PropertyView {
            value: value.clone(),
            painted: Rc::clone(&painted),
        });
        runtime.watch(&value);
        runtime.set_presented(false);
        assert!(!runtime.take_redraw_request());

        value.set(2);

        assert!(runtime.tick(std::time::Duration::ZERO));
    }

    #[test]
    fn dropped_runtime_leaves_bound_properties_usable() {
        let source = Property::new(1_u32);
        let target = Property::new(0_u32);
        let binding = {
            let runtime = UiRuntime::new(PaintRecorder);
            runtime.bind(&target, &source)
        };
        assert!(source.set(3));
        assert_eq!(target.get(), 3);
        drop(binding);
        assert!(source.set(4));
        assert_eq!(target.get(), 3);
    }

    #[test]
    fn retains_a_bounded_history_of_repeated_widget_panics() {
        let panic_count = Rc::new(Cell::new(0));
        let mut runtime = UiRuntime::new(RepeatedlyPanickingWidget {
            panic_count: Rc::clone(&panic_count),
        });

        for _ in 0..=super::MAX_RETAINED_DIAGNOSTICS {
            assert_eq!(
                runtime.layout(Constraints::UNBOUNDED),
                Err(UiRuntimeError::WidgetPanicked)
            );
        }

        assert_eq!(panic_count.get(), super::MAX_RETAINED_DIAGNOSTICS + 1);
        assert_eq!(runtime.diagnostics().len(), super::MAX_RETAINED_DIAGNOSTICS);
        assert_eq!(
            runtime.take_diagnostics().len(),
            super::MAX_RETAINED_DIAGNOSTICS
        );
    }

    #[test]
    fn advances_hover_press_and_focus_transitions() {
        let observed = Rc::new(RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::with_environment(
            TransitionRecorder {
                observed: Rc::clone(&observed),
            },
            UiEnvironment::new(LightTheme),
        );
        runtime
            .layout(Constraints::tight(size(20.0, 20.0)).expect("valid constraints"))
            .expect("layout succeeds");
        let duration = LightTheme.animation_duration();

        let _ = runtime.dispatch_event(&pointer_move(Point::new(5.0, 5.0)));
        assert!(runtime.next_frame_in().is_some());
        runtime.advance_animations(duration / 2);
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("paint succeeds");

        let (hover, press, focus) = observed.borrow().last().copied().expect("painted once");
        assert!((hover - 0.5).abs() < 0.05, "hover progress was {hover}");
        assert!((press - 0.0).abs() < f32::EPSILON);
        assert!((focus - 0.0).abs() < f32::EPSILON);

        let _ = runtime.dispatch_event(&pointer(Point::new(5.0, 5.0), true));
        runtime.advance_animations(duration);
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("paint succeeds");

        let (hover, press, focus) = observed.borrow().last().copied().expect("painted twice");
        assert!((hover - 1.0).abs() < f32::EPSILON);
        assert!((press - 1.0).abs() < f32::EPSILON);
        assert!((focus - 1.0).abs() < f32::EPSILON);
        assert!(runtime.next_frame_in().is_none());
    }

    #[test]
    fn settle_animations_completes_transitions_immediately() {
        let observed = Rc::new(RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::with_environment(
            TransitionRecorder {
                observed: Rc::clone(&observed),
            },
            UiEnvironment::new(LightTheme),
        );
        runtime
            .layout(Constraints::tight(size(20.0, 20.0)).expect("valid constraints"))
            .expect("layout succeeds");
        let _ = runtime.dispatch_event(&pointer_move(Point::new(5.0, 5.0)));
        assert!(runtime.next_frame_in().is_some());

        runtime.settle_animations();
        assert!(runtime.next_frame_in().is_none());
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("paint succeeds");

        let (hover, _, _) = observed.borrow().last().copied().expect("painted once");
        assert!((hover - 1.0).abs() < f32::EPSILON);
    }

    /// Builds a runtime whose root is a `card` styled by `source`, lays it out
    /// at a fixed size, and paints it once into the returned display list so
    /// the node's style is resolved before it animates.
    fn card_runtime(source: &str) -> (UiRuntime, ObservedTransitions, DisplayList) {
        let observed = Rc::new(RefCell::new(Vec::new()));
        let environment = UiEnvironment::from_dss(LightTheme, source).expect("valid DSS");
        let mut runtime = UiRuntime::with_environment(
            Card {
                observed: Rc::clone(&observed),
            },
            environment,
        );
        runtime
            .layout(Constraints::tight(size(20.0, 20.0)).expect("valid constraints"))
            .expect("layout succeeds");
        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");
        (runtime, observed, display_list)
    }

    fn last_hover(observed: &ObservedTransitions) -> f32 {
        observed.borrow().last().copied().expect("painted").0
    }

    #[test]
    fn transition_property_sets_its_own_duration_and_curve() {
        let (mut runtime, observed, _) = card_runtime("card { transition: 80ms ease-out; }");
        assert_eq!(
            runtime
                .computed_style(runtime.root())
                .expect("live")
                .transition,
            Some(TransitionStyle {
                duration: 80.0,
                curve: Easing::EASE_OUT,
            })
        );
        let _ = runtime.dispatch_event(&pointer_move(Point::new(5.0, 5.0)));
        assert_eq!(
            runtime.next_frame_in(),
            Some(super::ANIMATION_FRAME_INTERVAL)
        );

        // Half of the node's own 80ms. The paint that records the value adds
        // only the wall-clock time since the advance, so allow a little more.
        runtime.advance_animations(Duration::from_millis(40));
        repaint(&mut runtime);
        let hover = last_hover(&observed);
        assert!(
            hover >= Easing::EASE_OUT.at(0.5) - 1e-3 && hover <= Easing::EASE_OUT.at(0.6) + 1e-3,
            "hover was {hover}"
        );
        assert!(
            hover > Easing::SMOOTH.at(0.5) + 0.1,
            "ease-out runs ahead of the theme's smooth curve"
        );

        // 80ms in total completes what the theme's 140ms default would not.
        runtime.advance_animations(Duration::from_millis(40));
        repaint(&mut runtime);
        assert!((last_hover(&observed) - 1.0).abs() < f32::EPSILON);
        assert!(runtime.next_frame_in().is_none());
    }

    #[test]
    fn own_transition_duration_keeps_scheduling_frames() {
        let (mut runtime, observed, _) =
            card_runtime(":root { animation-duration: 0ms; } card { transition: 80ms linear; }");
        let _ = runtime.dispatch_event(&pointer_move(Point::new(5.0, 5.0)));
        assert_eq!(
            runtime.next_frame_in(),
            Some(super::ANIMATION_FRAME_INTERVAL)
        );

        runtime.advance_animations(Duration::from_millis(40));
        repaint(&mut runtime);
        assert!(
            (last_hover(&observed) - 0.5).abs() < 0.05,
            "hover was {}",
            last_hover(&observed)
        );
        assert_eq!(
            runtime.next_frame_in(),
            Some(super::ANIMATION_FRAME_INTERVAL)
        );

        runtime.advance_animations(Duration::from_millis(40));
        repaint(&mut runtime);
        assert!((last_hover(&observed) - 1.0).abs() < f32::EPSILON);
        assert!(runtime.next_frame_in().is_none());
    }

    #[test]
    fn transition_rules_resolve_again_for_each_state() {
        let (mut runtime, observed, _) = card_runtime(
            "card { transition: 200ms linear; } card:hover { transition: 40ms linear; }",
        );
        let _ = runtime.dispatch_event(&pointer_move(Point::new(5.0, 5.0)));
        repaint(&mut runtime);
        assert_eq!(
            runtime
                .computed_style(runtime.root())
                .expect("live")
                .transition,
            Some(TransitionStyle {
                duration: 40.0,
                curve: Easing::LINEAR,
            })
        );

        // 20ms is half of the hovered rule and a tenth of the resting one.
        runtime.advance_animations(Duration::from_millis(20));
        repaint(&mut runtime);
        assert!(
            (last_hover(&observed) - 0.5).abs() < 0.05,
            "hover was {}",
            last_hover(&observed)
        );
    }

    #[test]
    fn opacity_wraps_a_node_and_its_children_in_one_group() {
        let environment =
            UiEnvironment::from_dss(LightTheme, ".faded { opacity: 50%; }").expect("valid DSS");
        let observed = Rc::new(RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::with_environment(
            Styled::new(Card {
                observed: Rc::clone(&observed),
            })
            .with_class("faded"),
            environment,
        );
        let child = runtime
            .append_child(
                runtime.root(),
                Card {
                    observed: Rc::clone(&observed),
                },
            )
            .expect("root exists");
        runtime
            .layout(Constraints::tight(size(20.0, 20.0)).expect("valid constraints"))
            .expect("layout succeeds");
        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");

        assert_eq!(
            runtime
                .computed_style(runtime.root())
                .expect("live")
                .opacity,
            Some(0.5)
        );
        assert_eq!(
            runtime.computed_style(child).expect("live").opacity,
            None,
            "opacity never inherits"
        );

        let commands = display_list.commands();
        let group = commands
            .iter()
            .position(
                |command| matches!(command, DisplayCommand::PushLayer { opacity, .. } if (*opacity - 0.5).abs() < f32::EPSILON),
            )
            .expect("a layer group");
        let close = commands
            .iter()
            .position(|command| matches!(command, DisplayCommand::PopLayer))
            .expect("the group closes");
        let fills: Vec<usize> = commands
            .iter()
            .enumerate()
            .filter(|(_, command)| matches!(command, DisplayCommand::FillRect { .. }))
            .map(|(index, _)| index)
            .collect();
        assert_eq!(fills.len(), 2, "the node and its child both painted");
        assert!(
            fills.iter().all(|&index| group < index && index < close),
            "one layer wraps the whole subtree"
        );
        // The fade is a true group composite, not a per-draw opacity push.
        assert!(
            !commands
                .iter()
                .any(|command| matches!(command, DisplayCommand::PushOpacity { .. })),
            "no per-draw opacity push remains"
        );
    }

    /// Collects every layer group's bounds, corner radii, and opacity in order.
    fn layer_groups(commands: &[DisplayCommand]) -> Vec<(Rect, CornerRadii, f32)> {
        commands
            .iter()
            .filter_map(|command| match command {
                DisplayCommand::PushLayer {
                    bounds,
                    corners,
                    opacity,
                } => Some((*bounds, corners.radii, *opacity)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn rounded_clip_composites_children_through_a_layer() {
        let environment = UiEnvironment::from_dss(LightTheme, ".rounded { border-radius: 12px; }")
            .expect("valid DSS");
        let mut runtime = UiRuntime::with_environment(
            Styled::new(ClipHost {
                offset: Rc::new(Cell::new(0.0)),
            })
            .with_class("rounded"),
            environment,
        );
        runtime
            .append_child(
                runtime.root(),
                Card {
                    observed: Rc::new(RefCell::new(Vec::new())),
                },
            )
            .expect("child");
        runtime
            .layout(Constraints::tight(size(100.0, 100.0)).expect("valid constraints"))
            .expect("layout succeeds");
        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");
        let commands = display_list.commands();
        let layers = layer_groups(commands);
        assert_eq!(layers.len(), 1, "one rounded clip layer");
        assert_eq!(layers[0].0, Rect::new(Point::ZERO, size(100.0, 100.0)));
        assert_eq!(layers[0].1, CornerRadii::all(12.0));
        assert!(
            (layers[0].2 - 1.0).abs() < f32::EPSILON,
            "the clip is fully opaque"
        );
        assert!(
            !commands
                .iter()
                .any(|command| matches!(command, DisplayCommand::PushClip { .. })),
            "the rounded clip replaces the rectangular one"
        );
        assert!(
            commands
                .iter()
                .any(|command| matches!(command, DisplayCommand::PopLayer))
        );
    }

    #[test]
    fn square_clip_stays_rectangular_and_offscreen_free() {
        let mut runtime = UiRuntime::new(ClipHost {
            offset: Rc::new(Cell::new(0.0)),
        });
        runtime
            .append_child(
                runtime.root(),
                Card {
                    observed: Rc::new(RefCell::new(Vec::new())),
                },
            )
            .expect("child");
        runtime
            .layout(Constraints::tight(size(100.0, 100.0)).expect("valid constraints"))
            .expect("layout succeeds");
        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");
        let commands = display_list.commands();
        assert!(
            commands
                .iter()
                .any(|command| matches!(command, DisplayCommand::PushClip { .. })),
            "the default clip stays rectangular"
        );
        assert!(
            !commands
                .iter()
                .any(|command| matches!(command, DisplayCommand::PushLayer { .. })),
            "no offscreen layer without a declared radius"
        );
    }

    #[test]
    fn fade_layer_bounds_cover_the_subtree_shadow_reach() {
        let (_, _, display_list) = card_runtime("card { opacity: 50%; elevation: 24px; }");
        let layers = layer_groups(display_list.commands());
        assert_eq!(layers.len(), 1, "one group-fade layer");
        let reach = super::shadow_reach(24.0);
        let expected = super::inflate_rect(Rect::new(Point::ZERO, size(20.0, 20.0)), reach);
        assert_eq!(layers[0].0, expected, "bounds cover the shadow reach");
        assert_eq!(
            layers[0].1,
            CornerRadii::ZERO,
            "the fade does not clip corners"
        );
        assert!((layers[0].2 - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn fade_and_rounded_clip_nest_two_layers() {
        let environment = UiEnvironment::from_dss(
            LightTheme,
            ".surface { opacity: 50%; border-radius: 12px; }",
        )
        .expect("valid DSS");
        let mut runtime = UiRuntime::with_environment(
            Styled::new(ClipHost {
                offset: Rc::new(Cell::new(0.0)),
            })
            .with_class("surface"),
            environment,
        );
        runtime
            .append_child(
                runtime.root(),
                Card {
                    observed: Rc::new(RefCell::new(Vec::new())),
                },
            )
            .expect("child");
        runtime
            .layout(Constraints::tight(size(100.0, 100.0)).expect("valid constraints"))
            .expect("layout succeeds");
        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");
        let commands = display_list.commands();
        let layers = layer_groups(commands);
        assert_eq!(layers.len(), 2, "an outer fade and an inner rounded clip");
        // Outer: the group fade, square, inflated past the bounds by the margin.
        assert!((layers[0].2 - 0.5).abs() < f32::EPSILON);
        assert_eq!(layers[0].1, CornerRadii::ZERO);
        assert_eq!(
            layers[0].0,
            super::inflate_rect(
                Rect::new(Point::ZERO, size(100.0, 100.0)),
                super::EFFECT_DAMAGE_MARGIN
            )
        );
        // Inner: the rounded clip at full opacity, exactly the node bounds.
        assert!((layers[1].2 - 1.0).abs() < f32::EPSILON);
        assert_eq!(layers[1].1, CornerRadii::all(12.0));
        assert_eq!(layers[1].0, Rect::new(Point::ZERO, size(100.0, 100.0)));
        assert_eq!(
            commands
                .iter()
                .filter(|command| matches!(command, DisplayCommand::PopLayer))
                .count(),
            2
        );
    }

    #[test]
    fn elevation_paints_a_shadow_before_the_node() {
        let (_, _, display_list) = card_runtime("card { elevation: 4px; border-radius: 6px; }");
        let commands = display_list.commands();
        // The DSS shadow is the same three-layer elevation shadow a widget
        // draws for its own surface.
        let mut expected = DisplayList::new();
        PaintContext::new(&mut expected).draw_elevation(
            Rect::new(Point::new(0.0, 0.0), size(20.0, 20.0)),
            6.0,
            4.0,
            LightTheme.shadow_color(),
        );
        assert_eq!(expected.commands().len(), 3);
        for (index, expected) in expected.commands().iter().enumerate() {
            let DisplayCommand::Shadow {
                rect,
                corners,
                blur,
                color,
            } = expected
            else {
                unreachable!("every layer is an analytic shadow");
            };
            let Some(DisplayCommand::Shadow {
                rect: painted_rect,
                corners: painted_corners,
                blur: painted_blur,
                color: painted_color,
            }) = commands.get(index)
            else {
                panic!("layer {index} is recorded before the node");
            };
            assert_eq!(painted_rect, rect);
            assert_eq!(painted_corners, corners);
            assert_eq!(painted_blur, blur);
            assert_eq!(painted_color, color);
        }
        assert!(matches!(
            commands.get(3),
            Some(DisplayCommand::FillRect { .. })
        ));

        let (_, _, flat) = card_runtime("card { elevation: 0; }");
        assert!(
            !flat
                .commands()
                .iter()
                .any(|command| matches!(command, DisplayCommand::Shadow { .. })),
            "zero elevation records no shadow"
        );

        let (_, _, clamped) = card_runtime("card { elevation: 200px; }");
        let Some(DisplayCommand::Shadow { blur, .. }) = clamped.commands().first() else {
            panic!("a clamped shadow is still painted");
        };
        // Elevation is clamped at 64; above the tallest knot the ambient
        // halo's 26 px falloff scales with the height.
        assert!(
            (*blur - 26.0 * 64.0 / 24.0).abs() < 1e-3,
            "elevation is clamped at 64, blur was {blur}"
        );
    }

    #[test]
    fn elevation_follows_per_corner_border_radius() {
        let (_, _, display_list) =
            card_runtime("card { elevation: 4px; border-radius: 8px 0 0 8px; }");
        let corners = CornerRadii::new(8.0, 0.0, 0.0, 8.0);
        let mut expected = DisplayList::new();
        PaintContext::new(&mut expected).draw_elevation(
            Rect::new(Point::new(0.0, 0.0), size(20.0, 20.0)),
            corners,
            4.0,
            LightTheme.shadow_color(),
        );
        assert_eq!(expected.commands().len(), 3);
        for (index, expected) in expected.commands().iter().enumerate() {
            assert_eq!(
                display_list.commands().get(index),
                Some(expected),
                "layer {index} follows the node's own corners"
            );
        }
    }

    #[test]
    fn elevation_change_repaints_the_enlarged_shadow_area() {
        let (mut runtime, _, _) =
            card_runtime("card { elevation: 2px; } card:hover { elevation: 20px; }");
        let _ = runtime.dispatch_event(&pointer_move(Point::new(5.0, 5.0)));
        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");
        let Some(DisplayCommand::Shadow { blur, .. }) = display_list.commands().first() else {
            panic!("hovering paints the raised shadow");
        };
        // The ambient halo at 20 px: halfway between the 16 and 24 knots.
        assert!(
            (*blur - 22.0).abs() <= f32::EPSILON,
            "hovering raises the elevation, blur was {blur}"
        );

        // The card ends at y = 20 while its shadow reaches further down and
        // sideways; the root bounds alone would stop at the card.
        let reach = super::shadow_reach(20.0);
        let damage = runtime
            .stats()
            .last_damage()
            .expect("hovering reports damage");
        assert!(
            damage.origin.y + damage.size.height() >= 20.0 + reach - f32::EPSILON,
            "damage was {damage:?}"
        );
        assert!(damage.origin.y <= 20.0 - reach + f32::EPSILON);
        assert!(damage.origin.x <= -reach + f32::EPSILON);
    }

    #[test]
    fn backdrop_blur_records_before_the_node_and_skips_when_zero() {
        let (_, _, display_list) =
            card_runtime("card { backdrop-blur: 12px; border-radius: 6px; }");
        let commands = display_list.commands();
        assert!(matches!(
            commands.first(),
            Some(DisplayCommand::BackdropBlur {
                bounds,
                corners,
                radius,
                refraction,
                chromatic,
                ..
            }) if *bounds == Rect::new(Point::new(0.0, 0.0), size(20.0, 20.0))
                && corners.radii == CornerRadii::all(6.0)
                && (*radius - 12.0).abs() <= f32::EPSILON
                && *refraction == 0.0
                && *chromatic == 0.0
        ));
        assert!(matches!(
            commands.get(1),
            Some(DisplayCommand::FillRect { .. })
        ));

        let (_, _, filter_list) =
            card_runtime("card { backdrop-filter: blur(8px); border-radius: 8px 0 0 8px; }");
        assert!(matches!(
            filter_list.commands().first(),
            Some(DisplayCommand::BackdropBlur { corners, radius, .. })
                if corners.radii == CornerRadii::new(8.0, 0.0, 0.0, 8.0)
                    && (*radius - 8.0).abs() <= f32::EPSILON
        ));

        let (_, _, sharp) = card_runtime("card { backdrop-filter: blur(10px); }");
        assert!(matches!(
            sharp.commands().first(),
            Some(DisplayCommand::BackdropBlur { corners, radius, .. })
                if corners.radii == CornerRadii::ZERO
                    && (*radius - 10.0).abs() <= f32::EPSILON
        ));

        for dss in [
            "card {}",
            "card { backdrop-blur: 0; }",
            "card { backdrop-blur: none; }",
            "card { backdrop-filter: none; }",
            "card { backdrop-filter: blur(0px); }",
        ] {
            let (_, _, list) = card_runtime(dss);
            assert!(
                !list
                    .commands()
                    .iter()
                    .any(|command| matches!(command, DisplayCommand::BackdropBlur { .. })),
                "`{dss}` must record no BackdropBlur"
            );
        }
    }

    #[test]
    fn backdrop_blur_updates_on_hover_state_change() {
        let (mut runtime, _, initial) =
            card_runtime("card { backdrop-blur: 0; } card:hover { backdrop-filter: blur(16px); }");
        assert!(
            !initial
                .commands()
                .iter()
                .any(|command| matches!(command, DisplayCommand::BackdropBlur { .. }))
        );

        let _ = runtime.dispatch_event(&pointer_move(Point::new(5.0, 5.0)));
        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");
        assert!(matches!(
            display_list.commands().first(),
            Some(DisplayCommand::BackdropBlur { radius, .. })
                if (*radius - 16.0).abs() <= f32::EPSILON
        ));
    }

    #[test]
    fn dss_transition_animates_opacity_elevation_backdrop_blur_and_transform() {
        let (mut runtime, _, _) = card_runtime(
            r"
                card {
                    opacity: 0.4;
                    elevation: 0;
                    backdrop-blur: 0;
                    transform: translateY(0px) scale(1);
                    transition: 100ms linear;
                }
                card.active {
                    opacity: 1.0;
                    elevation: 16px;
                    backdrop-blur: 12px;
                    transform: translateY(-10px) scale(1.2);
                }
            ",
        );
        let card = runtime.root();
        // Idle after initial mount (no transition on first mount).
        assert_eq!(runtime.next_frame_in(), None);

        runtime
            .add_class(card, "active")
            .expect("add_class succeeds");
        let _ = runtime.layout(Constraints::tight(size(20.0, 20.0)).expect("valid"));
        assert!(
            runtime.next_frame_in().is_some(),
            "transition scheduled frames"
        );

        // Halfway through 100ms linear transition: all four properties are mid-flight.
        runtime.advance_animations(std::time::Duration::from_millis(50));
        let mut mid = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut mid))
            .expect("mid paint succeeds");
        assert!(mid.commands().iter().any(|c| matches!(
            c,
            DisplayCommand::PushLayer { opacity, .. } if (*opacity - 0.7).abs() < 0.05
        )));
        assert!(mid.commands().iter().any(|c| matches!(
            c,
            DisplayCommand::BackdropBlur { radius, .. } if (*radius - 6.0).abs() < 0.5
        )));
        assert!(mid.commands().iter().any(|c| matches!(
            c,
            DisplayCommand::Transform { transform } if (transform.xx - 1.1).abs() < 0.05
        )));
        assert!(
            mid.commands()
                .iter()
                .any(|c| matches!(c, DisplayCommand::Shadow { .. }))
        );

        // Finish the transition and verify the runtime returns to idle.
        runtime.advance_animations(std::time::Duration::from_millis(60));
        assert_eq!(runtime.next_frame_in(), None);
        let mut end = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut end))
            .expect("end paint succeeds");
        assert!(end.commands().iter().any(|c| matches!(
            c,
            DisplayCommand::BackdropBlur { radius, .. } if (*radius - 12.0).abs() < 1e-4
        )));
    }

    #[test]
    fn dss_keyframes_animation_runs_alternates_and_respects_reduced_motion() {
        let (mut runtime, _, _) = card_runtime(
            r"
                @keyframes pulse {
                    0% { opacity: 0.2; transform: scale(0.8); }
                    100% { opacity: 1.0; transform: scale(1.2); }
                }
                card {
                    animation: pulse 100ms linear infinite alternate;
                }
            ",
        );
        assert!(runtime.next_frame_in().is_some());

        // Advance to 50ms -> halfway through forward iteration (opacity ~0.6, scale ~1.0).
        runtime.advance_animations(std::time::Duration::from_millis(50));
        let mut half = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut half))
            .expect("paint succeeds");
        assert!(half.commands().iter().any(|c| matches!(
            c,
            DisplayCommand::PushLayer { opacity, .. } if (*opacity - 0.6).abs() < 0.05
        )));

        // Advance another 100ms (total 150ms) -> halfway through reversed iteration (opacity ~0.6).
        runtime.advance_animations(std::time::Duration::from_millis(100));
        let mut rev = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut rev))
            .expect("paint succeeds");
        assert!(rev.commands().iter().any(|c| matches!(
            c,
            DisplayCommand::PushLayer { opacity, .. } if (*opacity - 0.6).abs() < 0.05
        )));

        // Turning off animations stops decorative infinite loops.
        runtime.environment_mut().set_animations_enabled(false);
        runtime.advance_animations(std::time::Duration::from_millis(16));
        assert_eq!(runtime.next_frame_in(), None);
    }

    #[test]
    fn dss_margin_insets_node_bounds_and_grows_parent_outer_size() {
        let env = UiEnvironment::from_dss(
            LightTheme,
            ".card { width: 20px; height: 10px; margin: 4px 6px 8px 2px; }",
        )
        .expect("valid DSS");
        let mut runtime =
            UiRuntime::with_environment(Styled::new(crate::Column::new()).with_class("card"), env);
        let root = runtime.root();
        let layout = runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        // Outer size = (20 + 2 + 6, 10 + 4 + 8) = (28, 22).
        assert_eq!(layout.size(), size(28.0, 22.0));
        // Visual bounds are offset by (margin.left, margin.top) = (2, 4).
        let bounds = runtime.bounds(root).expect("root bounds");
        assert_eq!(bounds.origin, Point::new(2.0, 4.0));
        assert_eq!(bounds.size, size(20.0, 10.0));
    }

    #[test]
    fn dss_media_queries_react_to_theme_and_viewport_width() {
        let env = UiEnvironment::from_dss(
            crate::DarkTheme,
            r"
                .card { width: 100px; height: 20px; }
                @media (prefers-color-scheme: light) {
                    .card { height: 40px; }
                }
                @media (max-width: 500px) {
                    .card { width: 50px; }
                }
            ",
        )
        .expect("valid DSS");
        let mut runtime =
            UiRuntime::with_environment(Styled::new(crate::Column::new()).with_class("card"), env);
        let root = runtime.root();
        runtime
            .layout(Constraints::loose(size(800.0, 600.0)))
            .expect("wide dark layout");
        assert_eq!(runtime.bounds(root).unwrap().size, size(100.0, 20.0));

        // Crossing `max-width: 500px` re-resolves `@media`.
        runtime
            .layout(Constraints::loose(size(400.0, 600.0)))
            .expect("narrow dark layout");
        assert_eq!(runtime.bounds(root).unwrap().size, size(50.0, 20.0));

        // Switching to LightTheme activates `@media (prefers-color-scheme: light)`.
        runtime.environment_mut().set_theme(LightTheme);
        runtime
            .layout(Constraints::loose(size(400.0, 600.0)))
            .expect("narrow light layout");
        assert_eq!(runtime.bounds(root).unwrap().size, size(50.0, 40.0));
    }

    #[test]
    fn schedules_frames_for_widget_owned_animations() {
        let mut runtime = UiRuntime::new(TimelineRecorder {
            remaining: std::time::Duration::from_millis(20),
            background: false,
        });
        runtime
            .layout(Constraints::tight(size(10.0, 10.0)).expect("valid constraints"))
            .expect("layout succeeds");

        assert_eq!(
            runtime.next_frame_in(),
            Some(super::ANIMATION_FRAME_INTERVAL)
        );
        runtime.advance_animations(std::time::Duration::from_millis(30));
        assert!(runtime.next_frame_in().is_none());
    }

    #[test]
    fn discovers_animation_started_through_a_shared_handle() {
        struct SharedClock {
            live: Rc<Cell<bool>>,
        }
        impl Widget for SharedClock {
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }

            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }

            fn layout(
                &mut self,
                _: &mut LayoutContext<'_>,
                constraints: Constraints,
            ) -> LayoutResult {
                LayoutResult::new(constraints.constrain(Size::ZERO))
            }
            fn is_animating(&self) -> bool {
                self.live.get()
            }
            fn advances_while_hidden(&self) -> bool {
                true
            }
        }
        struct Starter {
            live: Rc<Cell<bool>>,
        }
        impl Widget for Starter {
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }

            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }

            fn layout(
                &mut self,
                context: &mut LayoutContext<'_>,
                constraints: Constraints,
            ) -> LayoutResult {
                let (child, _) = context
                    .layout_child(0, Constraints::loose(constraints.max()))
                    .expect("valid child");
                LayoutResult::with_children(
                    constraints.constrain(size(10.0, 10.0)),
                    vec![ChildLayout::new(child, Point::ZERO)],
                )
            }
            fn handle_event(
                &mut self,
                _: &mut EventContext<'_>,
                event: &InputEvent,
            ) -> EventStatus {
                // Start the shared clock without requesting a redraw or
                // invalidating anything: only the dispatch hook can reveal it.
                if matches!(event, InputEvent::KeyDown(_)) {
                    self.live.set(true);
                }
                EventStatus::Handled
            }
            fn accepts_focus(&self) -> bool {
                true
            }
        }

        let live = Rc::new(Cell::new(false));
        let mut runtime = UiRuntime::new(Starter {
            live: Rc::clone(&live),
        });
        let root = runtime.root();
        runtime
            .append_child(
                root,
                SharedClock {
                    live: Rc::clone(&live),
                },
            )
            .expect("add clock");
        runtime
            .layout(Constraints::tight(size(10.0, 10.0)).expect("valid constraints"))
            .expect("layout succeeds");
        runtime.focus_widget(root).expect("focus starter");
        runtime.settle_animations();
        assert!(runtime.next_frame_in().is_none());

        let key = InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(NamedKey::Space),
            code: drawen_core::KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        let _ = runtime.dispatch_event(&key);
        assert_eq!(
            runtime.next_frame_in(),
            Some(super::ANIMATION_FRAME_INTERVAL)
        );

        runtime.advance_animations(std::time::Duration::from_millis(16));
        assert!(runtime.next_frame_in().is_some());
        live.set(false);
        runtime.advance_animations(std::time::Duration::from_millis(16));
        assert!(runtime.next_frame_in().is_none());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn steady_frames_tick_the_set_and_discover_new_animators_mid_flight() {
        struct Clock {
            active: Rc<Cell<bool>>,
            ticks: Rc<Cell<u32>>,
        }
        impl Widget for Clock {
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }

            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }

            fn layout(
                &mut self,
                _: &mut LayoutContext<'_>,
                constraints: Constraints,
            ) -> LayoutResult {
                LayoutResult::new(constraints.constrain(Size::ZERO))
            }
            fn advance_animation(&mut self, _: Duration, _: bool) -> bool {
                if self.active.get() {
                    self.ticks.set(self.ticks.get() + 1);
                    true
                } else {
                    false
                }
            }
            fn is_animating(&self) -> bool {
                self.active.get()
            }
            fn advances_while_hidden(&self) -> bool {
                true
            }
        }
        struct Starter {
            a: Rc<Cell<bool>>,
            b: Rc<Cell<bool>>,
        }
        impl Widget for Starter {
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }

            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }

            fn layout(
                &mut self,
                context: &mut LayoutContext<'_>,
                constraints: Constraints,
            ) -> LayoutResult {
                let mut children = Vec::with_capacity(context.child_count());
                for index in 0..context.child_count() {
                    let (child, _) = context
                        .layout_child(index, Constraints::loose(constraints.max()))
                        .expect("valid child");
                    children.push(ChildLayout::new(child, Point::ZERO));
                }
                LayoutResult::with_children(constraints.constrain(size(10.0, 10.0)), children)
            }
            fn handle_event(
                &mut self,
                _: &mut EventContext<'_>,
                event: &InputEvent,
            ) -> EventStatus {
                if let InputEvent::KeyDown(key) = event {
                    match &key.key {
                        Key::Character(c) if c == "a" => self.a.set(true),
                        Key::Character(c) if c == "b" => self.b.set(true),
                        _ => {}
                    }
                }
                EventStatus::Handled
            }
            fn accepts_focus(&self) -> bool {
                true
            }
        }

        let a = Rc::new(Cell::new(false));
        let b = Rc::new(Cell::new(false));
        let a_ticks = Rc::new(Cell::new(0));
        let b_ticks = Rc::new(Cell::new(0));
        let mut runtime = UiRuntime::new(Starter {
            a: Rc::clone(&a),
            b: Rc::clone(&b),
        });
        let root = runtime.root();
        runtime
            .append_child(
                root,
                Clock {
                    active: Rc::clone(&a),
                    ticks: Rc::clone(&a_ticks),
                },
            )
            .expect("add clock a");
        runtime
            .append_child(
                root,
                Clock {
                    active: Rc::clone(&b),
                    ticks: Rc::clone(&b_ticks),
                },
            )
            .expect("add clock b");
        runtime
            .layout(Constraints::tight(size(10.0, 10.0)).expect("valid constraints"))
            .expect("layout succeeds");
        runtime.focus_widget(root).expect("focus starter");
        runtime.settle_animations();

        let press = |c: &str| {
            InputEvent::KeyDown(drawen_core::KeyEvent {
                key: Key::Character(c.to_owned()),
                code: drawen_core::KeyCode::Unidentified,
                repeat: false,
                modifiers: Modifiers::NONE,
            })
        };
        let _ = runtime.dispatch_event(&press("a"));
        runtime.advance_animations(std::time::Duration::from_millis(16));
        let after_first = a_ticks.get();
        assert!(after_first > 0, "clock a started");

        // Steady frame: no external activity, the set is ticked without a scan.
        runtime.advance_animations(std::time::Duration::from_millis(16));
        assert!(a_ticks.get() > after_first, "clock a keeps ticking");
        assert_eq!(b_ticks.get(), 0, "clock b is still idle");

        // A second animation starts mid-flight through a handler; discovery
        // pending must fold it into the running set.
        let _ = runtime.dispatch_event(&press("b"));
        runtime.advance_animations(std::time::Duration::from_millis(16));
        assert!(b_ticks.get() > 0, "clock b discovered while a runs");
        assert!(a_ticks.get() > after_first, "clock a still ticking");
    }

    #[test]
    fn idle_next_frame_in_and_targeted_invalidation_do_not_scan_the_arena() {
        struct CountingLeaf {
            checks: Rc<Cell<usize>>,
        }
        impl Widget for CountingLeaf {
            fn layout(&mut self, _: &mut LayoutContext<'_>, _: Constraints) -> LayoutResult {
                LayoutResult::new(size(10.0, 10.0))
            }
            fn paint(&self, _: &mut PaintContext<'_>, _: &UiEnvironment, _: Rect) {}
            fn is_animating(&self) -> bool {
                self.checks.set(self.checks.get() + 1);
                false
            }
        }

        let checks = Rc::new(Cell::new(0));
        let mut leaves = Vec::new();
        let mut runtime = UiRuntime::build(Row::new(), |root| {
            for _ in 0..32 {
                leaves.push(root.add(CountingLeaf {
                    checks: Rc::clone(&checks),
                }));
            }
        });
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        runtime.settle_animations();
        let _ = runtime.paint_display_list();

        // Idle next_frame_in() (presented and hidden) must not scan the arena.
        checks.set(0);
        assert!(runtime.next_frame_in().is_none());
        assert!(runtime.next_frame_in().is_none());
        runtime.set_presented(false);
        assert!(runtime.next_frame_in().is_none());
        runtime.set_presented(true);
        assert_eq!(checks.get(), 0, "idle next_frame_in must be O(1)");

        // Targeted invalidate_paint_for only checks the invalidated node, not the whole arena.
        runtime.invalidate_paint_for(leaves[0]);
        assert!(runtime.next_frame_in().is_none());
        assert_eq!(
            checks.get(),
            1,
            "targeted invalidate_paint_for must not trigger an O(N) arena scan"
        );
    }

    #[test]
    fn in_place_partial_paint_works_with_idle_floating_painter_mounted() {
        struct IdleFloating;
        impl Widget for IdleFloating {
            fn layout(&mut self, _: &mut LayoutContext<'_>, _: Constraints) -> LayoutResult {
                LayoutResult::new(size(10.0, 10.0))
            }
            fn paint(&self, _: &mut PaintContext<'_>, _: &UiEnvironment, _: Rect) {}
            fn paints_floating(&self) -> bool {
                true
            }
        }
        struct CountedBox(Rc<Cell<usize>>);
        impl Widget for CountedBox {
            fn layout(&mut self, _: &mut LayoutContext<'_>, _: Constraints) -> LayoutResult {
                LayoutResult::new(size(20.0, 20.0))
            }
            fn paint(&self, ctx: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
                self.0.set(self.0.get() + 1);
                ctx.fill_rect(bounds, Color::WHITE);
            }
        }

        let (paints_a, paints_b) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        let mut id_a = None;
        let mut runtime = UiRuntime::build(Row::new(), |root| {
            id_a = Some(root.add(CountedBox(Rc::clone(&paints_a))));
            root.add(CountedBox(Rc::clone(&paints_b)));
            root.add(IdleFloating);
        });
        runtime.set_layout_audit(false);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let _ = runtime.paint_display_list();
        assert_eq!((paints_a.get(), paints_b.get()), (1, 1));

        runtime.invalidate_paint_for(id_a.expect("id_a"));
        let _ = runtime.paint_display_list();
        assert_eq!(paints_a.get(), 2, "dirty sibling repaints");
        assert_eq!(paints_b.get(), 1, "clean sibling is skipped");
        assert!(
            runtime.stats().last_paint_patched,
            "partial paint succeeds even with an idle floating painter mounted"
        );
    }

    #[test]
    fn handled_input_event_preserves_localized_damage_and_skips_clean_siblings() {
        struct RectDamagingWidget {
            paints: Rc<Cell<usize>>,
        }
        impl Widget for RectDamagingWidget {
            fn layout(&mut self, _: &mut LayoutContext<'_>, _: Constraints) -> LayoutResult {
                LayoutResult::new(size(40.0, 40.0))
            }
            fn paint(&self, ctx: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
                self.paints.set(self.paints.get() + 1);
                ctx.fill_rect(bounds, Color::WHITE);
            }
            fn handle_event(
                &mut self,
                ctx: &mut EventContext<'_>,
                event: &InputEvent,
            ) -> EventStatus {
                if matches!(event, InputEvent::PointerDown(_)) {
                    ctx.request_redraw_in(Rect::new(Point::new(2.0, 2.0), size(10.0, 10.0)));
                    return EventStatus::Handled;
                }
                EventStatus::Ignored
            }
        }

        let (paints_a, paints_b) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        let mut runtime = UiRuntime::build(Row::new(), |root| {
            root.add(RectDamagingWidget {
                paints: Rc::clone(&paints_a),
            });
            root.add(RectDamagingWidget {
                paints: Rc::clone(&paints_b),
            });
        });
        runtime.set_layout_audit(false);
        runtime.environment_mut().set_animations_enabled(false);
        runtime
            .layout(Constraints::tight(size(80.0, 40.0)).expect("tight"))
            .expect("layout succeeds");
        let _ = runtime.paint_display_list();
        assert_eq!((paints_a.get(), paints_b.get()), (1, 1));

        let click = InputEvent::PointerDown(drawen_core::PointerEvent {
            pointer_id: drawen_core::PointerId(0),
            position: Point::new(10.0, 10.0),
            button: Some(drawen_core::PointerButton::Primary),
            buttons: drawen_core::PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        });
        assert_eq!(runtime.dispatch_event(&click), EventStatus::Handled);
        let _ = runtime.paint_display_list();

        assert!(
            matches!(runtime.frame_damage(), FrameDamage::Region(_)),
            "handled event with redraw_rect must preserve localized Region damage"
        );
        assert_eq!(paints_a.get(), 2, "target widget repaints");
        assert_eq!(paints_b.get(), 1, "clean sibling must not repaint");
    }

    #[test]
    fn open_overlay_preserves_layout_cache_for_clean_siblings() {
        struct CountedLayout(Rc<Cell<usize>>);
        impl Widget for CountedLayout {
            fn layout(&mut self, _: &mut LayoutContext<'_>, _: Constraints) -> LayoutResult {
                self.0.set(self.0.get() + 1);
                LayoutResult::new(size(30.0, 30.0))
            }
            fn paint(&self, _: &mut PaintContext<'_>, _: &UiEnvironment, _: Rect) {}
        }
        struct OverlayOwner;
        impl Widget for OverlayOwner {
            fn layout(&mut self, ctx: &mut LayoutContext<'_>, _: Constraints) -> LayoutResult {
                let _ = ctx.layout_child_overlay(
                    0,
                    Constraints::loose(size(20.0, 20.0)),
                    Rect::new(Point::ZERO, size(30.0, 30.0)),
                    crate::OverlayOptions::default(),
                );
                LayoutResult::new(size(30.0, 30.0))
            }
            fn paint(&self, _: &mut PaintContext<'_>, _: &UiEnvironment, _: Rect) {}
        }

        let (clean_layouts, dirty_layouts) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        let mut dirty_id = None;
        let mut runtime = UiRuntime::build(Row::new(), |root| {
            root.add(CountedLayout(Rc::clone(&clean_layouts)));
            dirty_id = Some(root.add(CountedLayout(Rc::clone(&dirty_layouts))));
            root.add_with(OverlayOwner, |owner| {
                owner.add(PaintRecorder);
            });
        });
        runtime.set_layout_audit(false);
        let tight = Constraints::tight(size(120.0, 40.0)).expect("tight");
        runtime.layout(tight).expect("initial layout");
        assert_eq!(runtime.overlay_roots.len(), 1);
        assert_eq!((clean_layouts.get(), dirty_layouts.get()), (1, 1));

        runtime.invalidate_layout_for(dirty_id.expect("dirty_id"));
        runtime.layout(tight).expect("second layout");
        assert_eq!(runtime.overlay_roots.len(), 1, "overlay stays registered");
        assert_eq!(dirty_layouts.get(), 2, "invalidated sibling re-lays out");
        assert_eq!(
            clean_layouts.get(),
            1,
            "clean sibling must reuse its cached LayoutResult even with an open overlay"
        );
    }

    #[test]
    fn list_siblings_share_one_style_cache_entry_without_structural_pseudo_classes() {
        let env =
            UiEnvironment::from_dss(crate::DarkTheme, "typed-recorder { background: #223344; }")
                .expect("valid DSS");
        let mut runtime = UiRuntime::build_with_environment(Row::new(), env, |root| {
            for _ in 0..64 {
                root.add(TypedRecorder);
            }
        });
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");

        let stats = runtime.environment().style_cache_stats();
        // Root + :root + 1 shared entry for all 64 identical siblings.
        assert!(
            stats.entries <= 3,
            "64 identical siblings should share one style cache entry, got {} entries",
            stats.entries
        );
        assert!(
            stats.hits >= 63,
            "expected >=63 cache hits, got {}",
            stats.hits
        );
    }

    #[test]
    fn hidden_runtimes_tick_widgets_without_presenting_frames() {
        let mut runtime = UiRuntime::new(TimelineRecorder {
            remaining: std::time::Duration::from_millis(20),
            background: true,
        });
        runtime
            .layout(Constraints::tight(size(10.0, 10.0)).expect("valid constraints"))
            .expect("layout succeeds");

        runtime.set_presented(false);
        assert!(!runtime.is_presented());
        assert_eq!(
            runtime.next_frame_in(),
            Some(super::BACKGROUND_FRAME_INTERVAL)
        );
        assert!(runtime.tick(std::time::Duration::from_millis(20)));
        assert!(runtime.next_frame_in().is_none());

        runtime.set_presented(true);
        assert!(runtime.is_presented());
        assert!(runtime.take_redraw_request());
    }

    #[test]
    fn hidden_runtimes_freeze_visual_widget_animations() {
        let mut runtime = UiRuntime::new(TimelineRecorder {
            remaining: std::time::Duration::from_millis(20),
            background: false,
        });
        runtime
            .layout(Constraints::tight(size(10.0, 10.0)).expect("valid constraints"))
            .expect("layout succeeds");

        runtime.set_presented(false);
        assert!(runtime.next_frame_in().is_none());
        assert!(!runtime.tick(std::time::Duration::from_millis(10)));

        runtime.set_presented(true);
        assert_eq!(
            runtime.next_frame_in(),
            Some(super::ANIMATION_FRAME_INTERVAL)
        );
    }

    #[test]
    fn hidden_runtimes_freeze_interaction_transitions() {
        let observed = Rc::new(RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::with_environment(
            TransitionRecorder {
                observed: Rc::clone(&observed),
            },
            UiEnvironment::new(LightTheme),
        );
        runtime
            .layout(Constraints::tight(size(20.0, 20.0)).expect("valid constraints"))
            .expect("layout succeeds");
        let _ = runtime.dispatch_event(&pointer_move(Point::new(5.0, 5.0)));
        assert!(runtime.next_frame_in().is_some());

        runtime.set_presented(false);
        assert!(runtime.next_frame_in().is_none());
        runtime.advance_animations(LightTheme.animation_duration() / 2);

        runtime.set_presented(true);
        assert!(runtime.next_frame_in().is_some());
        runtime.advance_animations(LightTheme.animation_duration() / 2);
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("paint succeeds");
        let (hover, _, _) = observed.borrow().last().copied().expect("painted once");
        assert!((hover - 0.5).abs() < 0.05, "hover progress was {hover}");
    }

    struct WakeLoop {
        active: Rc<Cell<bool>>,
        ticks: Rc<Cell<u32>>,
    }

    impl Widget for WakeLoop {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(size(40.0, 40.0)))
        }

        fn advance_animation(&mut self, _: Duration, _: bool) -> bool {
            if self.active.get() {
                self.ticks.set(self.ticks.get() + 1);
                true
            } else {
                false
            }
        }

        fn is_animating(&self) -> bool {
            self.active.get()
        }
    }

    #[test]
    fn an_animation_started_without_invalidation_still_advances() {
        let active = Rc::new(Cell::new(false));
        let ticks = Rc::new(Cell::new(0));
        let mut runtime = UiRuntime::new(WakeLoop {
            active: Rc::clone(&active),
            ticks: Rc::clone(&ticks),
        });
        runtime
            .layout(Constraints::loose(size(100.0, 100.0)))
            .expect("layout succeeds");
        runtime.settle_animations();
        assert!(
            runtime.next_frame_in().is_none(),
            "idle tree schedules nothing"
        );
        runtime.advance_animations(std::time::Duration::from_millis(16));
        assert_eq!(ticks.get(), 0, "a static widget does not tick");

        // A shared handle can start an animation without invalidating paint —
        // the toast queue does exactly this — so the advance pass must still
        // discover it by scanning is_animating rather than trusting an idle flag.
        active.set(true);
        runtime.advance_animations(std::time::Duration::from_millis(16));
        assert!(ticks.get() > 0, "an externally started animation advances");
    }

    struct VisibilityLoop {
        ticks: Rc<Cell<u32>>,
        media: bool,
    }

    impl Widget for VisibilityLoop {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(size(40.0, 40.0)))
        }

        fn advance_animation(&mut self, _delta: std::time::Duration, _settle: bool) -> bool {
            self.ticks.set(self.ticks.get() + 1);
            true
        }

        fn is_animating(&self) -> bool {
            true
        }

        fn advances_while_hidden(&self) -> bool {
            self.media
        }
    }

    struct ClipHost {
        offset: Rc<Cell<f32>>,
    }

    impl Widget for ClipHost {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(
            &mut self,
            context: &mut LayoutContext<'_>,
            constraints: Constraints,
        ) -> LayoutResult {
            let own = constraints.constrain(size(100.0, 100.0));
            let (child, _) = context
                .layout_child(0, Constraints::loose(size(40.0, 40.0)))
                .expect("loop child");
            LayoutResult::with_children(
                own,
                vec![ChildLayout::new(child, Point::new(0.0, self.offset.get()))],
            )
        }

        fn clips_children(&self) -> bool {
            true
        }
    }

    struct CollapseHost {
        open: Rc<Cell<bool>>,
    }

    impl Widget for CollapseHost {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(
            &mut self,
            context: &mut LayoutContext<'_>,
            constraints: Constraints,
        ) -> LayoutResult {
            let own = constraints.constrain(size(100.0, 100.0));
            let mut children = Vec::new();
            if self.open.get() && context.child_count() > 0 {
                let (child, _) = context
                    .layout_child(0, Constraints::loose(size(40.0, 40.0)))
                    .expect("loop child");
                children.push(ChildLayout::new(child, Point::ZERO));
            }
            LayoutResult::with_children(own, children)
        }
    }

    #[test]
    fn a_loop_scrolled_out_of_its_clip_freezes_and_resumes() {
        let ticks = Rc::new(Cell::new(0));
        let offset = Rc::new(Cell::new(0.0));
        let mut runtime = UiRuntime::new(ClipHost {
            offset: Rc::clone(&offset),
        });
        let root = runtime.root();
        runtime
            .append_child(
                root,
                VisibilityLoop {
                    ticks: Rc::clone(&ticks),
                    media: false,
                },
            )
            .expect("loop");
        let viewport = Constraints::loose(size(200.0, 200.0));
        runtime.layout(viewport).expect("layout succeeds");

        // On screen inside the clip: frames are scheduled and the loop advances.
        assert!(runtime.next_frame_in().is_some());
        runtime.advance_animations(std::time::Duration::from_millis(16));
        let on_screen = ticks.get();
        assert!(on_screen > 0);

        // Scroll the loop past the clipping host while it stays inside the
        // viewport: the window is presented, but the widget contributes no pixels.
        offset.set(150.0);
        runtime.invalidate_layout();
        runtime.layout(viewport).expect("relayout succeeds");
        assert!(
            runtime.next_frame_in().is_none(),
            "a clipped-away loop must not schedule frames"
        );
        runtime.advance_animations(std::time::Duration::from_millis(16));
        assert_eq!(ticks.get(), on_screen, "a clipped-away loop is frozen");

        // Scrolling it back resumes from the frozen state.
        offset.set(0.0);
        runtime.invalidate_layout();
        runtime.layout(viewport).expect("relayout succeeds");
        assert!(runtime.next_frame_in().is_some());
        runtime.advance_animations(std::time::Duration::from_millis(16));
        assert!(
            ticks.get() > on_screen,
            "the loop resumes when visible again"
        );
    }

    #[test]
    fn a_collapsed_subtree_freezes_its_loops() {
        let ticks = Rc::new(Cell::new(0));
        let open = Rc::new(Cell::new(true));
        let mut runtime = UiRuntime::new(CollapseHost {
            open: Rc::clone(&open),
        });
        let root = runtime.root();
        runtime
            .append_child(
                root,
                VisibilityLoop {
                    ticks: Rc::clone(&ticks),
                    media: false,
                },
            )
            .expect("loop");
        let viewport = Constraints::loose(size(200.0, 200.0));
        runtime.layout(viewport).expect("layout succeeds");
        assert!(runtime.next_frame_in().is_some());
        runtime.advance_animations(std::time::Duration::from_millis(16));
        let expanded = ticks.get();
        assert!(expanded > 0);

        // Collapsing drops the child from layout, so it stops animating.
        open.set(false);
        runtime.invalidate_layout();
        runtime.layout(viewport).expect("collapse layout succeeds");
        assert!(runtime.next_frame_in().is_none());
        runtime.advance_animations(std::time::Duration::from_millis(16));
        assert_eq!(ticks.get(), expanded, "a collapsed loop is frozen");

        open.set(true);
        runtime.invalidate_layout();
        runtime.layout(viewport).expect("expand layout succeeds");
        assert!(runtime.next_frame_in().is_some());
        runtime.advance_animations(std::time::Duration::from_millis(16));
        assert!(ticks.get() > expanded);
    }

    #[test]
    fn media_clocks_keep_ticking_while_offscreen() {
        let ticks = Rc::new(Cell::new(0));
        let offset = Rc::new(Cell::new(150.0));
        let mut runtime = UiRuntime::new(ClipHost {
            offset: Rc::clone(&offset),
        });
        let root = runtime.root();
        runtime
            .append_child(
                root,
                VisibilityLoop {
                    ticks: Rc::clone(&ticks),
                    media: true,
                },
            )
            .expect("media loop");
        let viewport = Constraints::loose(size(200.0, 200.0));
        runtime.layout(viewport).expect("layout succeeds");

        // Offscreen, but a media/state clock opts back in: audio must not stop.
        assert!(runtime.next_frame_in().is_some());
        runtime.advance_animations(std::time::Duration::from_millis(16));
        assert!(ticks.get() > 0, "media clocks keep running offscreen");
    }

    struct ScrimHost {
        open: Rc<Cell<bool>>,
    }

    impl Widget for ScrimHost {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(
            &mut self,
            context: &mut LayoutContext<'_>,
            constraints: Constraints,
        ) -> LayoutResult {
            let own = constraints.constrain(size(200.0, 200.0));
            let mut children = Vec::new();
            // The background loops stay in normal layout even while the modal
            // is open, so only the scrim can freeze them.
            for index in 0..2 {
                let (child, _) = context
                    .layout_child(index, Constraints::loose(size(40.0, 40.0)))
                    .expect("background loop");
                children.push(ChildLayout::new(child, Point::ZERO));
            }
            if self.open.get() {
                let (panel, _, origin) = context
                    .layout_child_modal(
                        2,
                        Constraints::loose(size(60.0, 40.0)),
                        DismissPolicy::None,
                    )
                    .expect("modal panel");
                children.push(ChildLayout::new(panel, origin));
            }
            LayoutResult::with_children(own, children)
        }
    }

    #[test]
    fn a_modal_scrim_freezes_visual_loops_but_not_media_clocks() {
        let visual = Rc::new(Cell::new(0));
        let media = Rc::new(Cell::new(0));
        let panel = Rc::new(Cell::new(0));
        let open = Rc::new(Cell::new(false));
        let mut runtime = UiRuntime::new(ScrimHost {
            open: Rc::clone(&open),
        });
        let root = runtime.root();
        runtime
            .append_child(
                root,
                VisibilityLoop {
                    ticks: Rc::clone(&visual),
                    media: false,
                },
            )
            .expect("visual loop");
        runtime
            .append_child(
                root,
                VisibilityLoop {
                    ticks: Rc::clone(&media),
                    media: true,
                },
            )
            .expect("media loop");
        runtime
            .append_child(
                root,
                VisibilityLoop {
                    ticks: Rc::clone(&panel),
                    media: false,
                },
            )
            .expect("panel loop");
        let viewport = Constraints::loose(size(200.0, 200.0));
        runtime.layout(viewport).expect("layout succeeds");

        // Closed: the background loops animate; the panel is not laid out.
        runtime.advance_animations(std::time::Duration::from_millis(16));
        let visual_before = visual.get();
        let media_before = media.get();
        assert!(visual_before > 0);
        assert!(media_before > 0);
        assert_eq!(panel.get(), 0, "a closed modal panel is not laid out");

        // Open: the scrim covers the normal tree. Visual loops freeze, media
        // clocks opt back in, and the modal panel animates above its scrim.
        open.set(true);
        runtime.invalidate_layout();
        runtime.layout(viewport).expect("modal layout succeeds");
        assert!(runtime.next_frame_in().is_some());
        runtime.advance_animations(std::time::Duration::from_millis(16));
        assert_eq!(
            visual.get(),
            visual_before,
            "a scrim-covered loop is frozen"
        );
        assert!(
            media.get() > media_before,
            "media clocks keep running under a scrim"
        );
        assert!(panel.get() > 0, "the modal panel animates above its scrim");

        // Close: the background resumes from the frozen state.
        open.set(false);
        runtime.invalidate_layout();
        runtime.layout(viewport).expect("closed layout succeeds");
        runtime.advance_animations(std::time::Duration::from_millis(16));
        assert!(
            visual.get() > visual_before,
            "the loop resumes when the scrim closes"
        );
    }

    #[test]
    fn disabling_animations_snaps_transitions_and_stops_frame_scheduling() {
        let observed = Rc::new(RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::with_environment(
            TransitionRecorder {
                observed: Rc::clone(&observed),
            },
            UiEnvironment::new(LightTheme),
        );
        runtime
            .layout(Constraints::tight(size(20.0, 20.0)).expect("valid constraints"))
            .expect("layout succeeds");
        let _ = runtime.dispatch_event(&pointer_move(Point::new(5.0, 5.0)));
        runtime.environment_mut().set_animations_enabled(false);
        assert_eq!(runtime.next_frame_in(), Some(std::time::Duration::ZERO));

        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("paint succeeds");

        let (hover, _, _) = observed.borrow().last().copied().expect("painted once");
        assert!((hover - 1.0).abs() < f32::EPSILON);
        assert!(runtime.next_frame_in().is_none());
    }

    struct Solid {
        size: Size,
        color: Color,
        name: &'static str,
        hits: Rc<RefCell<Vec<&'static str>>>,
    }

    impl Widget for Solid {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(self.size))
        }

        fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
            context.fill_rect(bounds, self.color);
        }

        fn handle_event(
            &mut self,
            context: &mut EventContext<'_>,
            event: &InputEvent,
        ) -> EventStatus {
            if context.phase() == EventPhase::Target && matches!(event, InputEvent::PointerDown(_))
            {
                self.hits.borrow_mut().push(self.name);
                return EventStatus::Handled;
            }
            EventStatus::Ignored
        }
    }

    struct FloatingProbe;

    impl Widget for FloatingProbe {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(
            &mut self,
            context: &mut LayoutContext<'_>,
            constraints: Constraints,
        ) -> LayoutResult {
            let anchor_size = size(10.0, 10.0);
            let (anchor, _) = context
                .layout_child(
                    0,
                    Constraints::tight(anchor_size).expect("valid tight size"),
                )
                .expect("anchor child");
            let (sibling, _) = context
                .layout_child(
                    1,
                    Constraints::tight(size(50.0, 50.0)).expect("valid tight size"),
                )
                .expect("sibling child");
            let (overlay, _, origin, _) = context
                .layout_child_overlay(
                    2,
                    Constraints::loose(size(50.0, 50.0)),
                    Rect::new(Point::ZERO, anchor_size),
                    super::OverlayOptions::new(
                        super::overlay::OverlayPlacement::new(
                            super::overlay::OverlaySide::Bottom,
                            super::overlay::OverlayAlign::Start,
                        )
                        .with_offset(0.0),
                    )
                    .with_margin(0.0),
                )
                .expect("overlay child");
            LayoutResult::with_children(
                constraints.constrain(anchor_size),
                vec![
                    ChildLayout::new(anchor, Point::ZERO),
                    ChildLayout::new(sibling, Point::ZERO),
                    ChildLayout::new(overlay, origin),
                ],
            )
        }

        fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
            context.fill_rect(bounds, Color::BLACK);
        }
    }

    #[test]
    fn paints_floating_children_above_later_siblings_and_hit_tests_them_first() {
        let hits = Rc::new(RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::new(FloatingProbe);
        let root = runtime.root();
        runtime
            .append_child(
                root,
                Solid {
                    size: size(10.0, 10.0),
                    color: Color::rgba8(255, 0, 0, 255),
                    name: "anchor",
                    hits: Rc::clone(&hits),
                },
            )
            .expect("anchor");
        runtime
            .append_child(
                root,
                Solid {
                    size: size(50.0, 50.0),
                    color: Color::rgba8(0, 255, 0, 255),
                    name: "sibling",
                    hits: Rc::clone(&hits),
                },
            )
            .expect("sibling");
        let overlay = runtime
            .append_child(
                root,
                Solid {
                    size: size(50.0, 50.0),
                    color: Color::rgba8(0, 0, 255, 255),
                    name: "overlay",
                    hits: Rc::clone(&hits),
                },
            )
            .expect("overlay");

        runtime
            .layout(Constraints::tight(size(100.0, 100.0)).expect("valid constraints"))
            .expect("layout succeeds");

        assert_eq!(
            runtime.bounds(overlay),
            Some(Rect::new(Point::new(0.0, 10.0), size(50.0, 50.0)))
        );
        assert_eq!(
            runtime.dispatch_event(&pointer(Point::new(30.0, 30.0), true)),
            EventStatus::Handled
        );
        assert_eq!(*hits.borrow(), vec!["overlay"]);

        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");
        let last_fill = display_list.commands().iter().rev().find_map(|command| {
            if let DisplayCommand::FillRect { color, .. } = command {
                Some(*color)
            } else {
                None
            }
        });
        assert_eq!(last_fill, Some(Color::rgba8(0, 0, 255, 255)));
    }

    struct IndicatorHost;

    impl Widget for IndicatorHost {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, context: &mut LayoutContext<'_>, _: Constraints) -> LayoutResult {
            let (child, _) = context
                .layout_child(
                    0,
                    Constraints::tight(size(40.0, 40.0)).expect("valid constraints"),
                )
                .expect("host child");
            LayoutResult::with_children(
                size(40.0, 40.0),
                vec![ChildLayout::new(child, Point::ZERO)],
            )
        }

        fn clips_children(&self) -> bool {
            true
        }

        fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
            context.fill_rect(bounds, Color::rgba8(255, 255, 255, 255));
        }

        fn paint_above_children(
            &self,
            context: &mut PaintContext<'_>,
            _: &UiEnvironment,
            bounds: Rect,
        ) {
            // A marker wider than the host: the shared clip must trim it.
            context.fill_rect(
                Rect::new(bounds.origin, size(bounds.size.width() + 20.0, 10.0)),
                Color::rgba8(0, 0, 255, 255),
            );
        }
    }

    #[test]
    fn above_children_paint_covers_content_inside_the_clip_but_not_later_siblings() {
        let hits = Rc::new(RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::new(FloatingStack);
        let root = runtime.root();
        let host = runtime.append_child(root, IndicatorHost).expect("host");
        runtime
            .append_child(
                host,
                Solid {
                    size: size(40.0, 40.0),
                    color: Color::rgba8(255, 0, 0, 255),
                    name: "content",
                    hits: Rc::clone(&hits),
                },
            )
            .expect("content");
        runtime
            .append_child(
                root,
                Solid {
                    size: size(40.0, 40.0),
                    color: Color::rgba8(0, 255, 0, 255),
                    name: "sibling",
                    hits: Rc::clone(&hits),
                },
            )
            .expect("sibling");
        runtime
            .layout(Constraints::tight(size(100.0, 100.0)).expect("valid constraints"))
            .expect("layout succeeds");

        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");
        let fills: Vec<Color> = display_list
            .commands()
            .iter()
            .filter_map(|command| {
                if let DisplayCommand::FillRect { color, .. } = command {
                    Some(*color)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(
            fills,
            vec![
                Color::rgba8(255, 255, 255, 255), // host background
                Color::rgba8(255, 0, 0, 255),     // content
                Color::rgba8(0, 0, 255, 255),     // indicator above the content
                Color::rgba8(0, 255, 0, 255),     // later sibling above the indicator
            ]
        );

        // The indicator is recorded inside the host clip, not above the tree.
        let host_clip = Rect::new(Point::ZERO, size(40.0, 40.0));
        let mut clipped = false;
        let mut indicator_inside_clip = false;
        for command in display_list.commands() {
            match command {
                DisplayCommand::PushClip { rect } => clipped = *rect == host_clip,
                DisplayCommand::PopClip => clipped = false,
                DisplayCommand::FillRect { color, .. }
                    if *color == Color::rgba8(0, 0, 255, 255) =>
                {
                    indicator_inside_clip = clipped;
                }
                _ => {}
            }
        }
        assert!(indicator_inside_clip);
    }

    struct FloatingStack;

    impl Widget for FloatingStack {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(
            &mut self,
            context: &mut LayoutContext<'_>,
            constraints: Constraints,
        ) -> LayoutResult {
            let mut children = Vec::new();
            let mut y = 0.0;
            for index in 0..context.child_count() {
                let (child, child_size) = context
                    .layout_child(index, Constraints::UNBOUNDED)
                    .expect("stack child");
                children.push(ChildLayout::new(child, Point::new(0.0, y)));
                y += child_size.size().height();
            }
            LayoutResult::with_children(constraints.constrain(size(100.0, y)), children)
        }
    }

    struct FloatingBadge;

    impl Widget for FloatingBadge {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, _: Constraints) -> LayoutResult {
            LayoutResult::new(size(20.0, 20.0))
        }

        fn paints_floating(&self) -> bool {
            true
        }

        fn paint_floating(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
            context.fill_rect(bounds, Color::rgba8(0, 255, 0, 255));
        }
    }

    #[test]
    fn floating_registry_paints_non_overlay_widgets_and_forgets_removed_ones() {
        let mut runtime = UiRuntime::new(FloatingStack);
        let root = runtime.root();
        runtime
            .append_child(
                root,
                Solid {
                    size: size(30.0, 30.0),
                    color: Color::rgba8(255, 0, 0, 255),
                    name: "plain",
                    hits: Rc::new(RefCell::new(Vec::new())),
                },
            )
            .expect("plain child");
        let badge = runtime
            .append_child(root, FloatingBadge)
            .expect("badge child");
        runtime
            .layout(Constraints::tight(size(100.0, 100.0)).expect("valid constraints"))
            .expect("layout succeeds");

        let last_fill = |runtime: &mut UiRuntime| {
            let mut display_list = DisplayList::new();
            runtime
                .paint(&mut PaintContext::new(&mut display_list))
                .expect("paint succeeds");
            display_list.commands().iter().rev().find_map(|command| {
                if let DisplayCommand::FillRect { color, .. } = command {
                    Some(*color)
                } else {
                    None
                }
            })
        };
        // The badge is not an overlay root, yet its floating paint lands above
        // the earlier sibling because the registry still visits it.
        assert_eq!(last_fill(&mut runtime), Some(Color::rgba8(0, 255, 0, 255)));

        runtime.remove(badge).expect("badge removes");
        runtime
            .layout(Constraints::tight(size(100.0, 100.0)).expect("valid constraints"))
            .expect("relayout succeeds");
        assert_eq!(last_fill(&mut runtime), Some(Color::rgba8(255, 0, 0, 255)));
    }

    struct ClipBox {
        child_origin: Point,
    }

    impl Widget for ClipBox {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(
            &mut self,
            context: &mut LayoutContext<'_>,
            constraints: Constraints,
        ) -> LayoutResult {
            let (child, _) = context
                .layout_child(
                    0,
                    Constraints::tight(size(80.0, 80.0)).expect("valid tight size"),
                )
                .expect("clip child");
            LayoutResult::with_children(
                constraints.constrain(size(100.0, 100.0)),
                vec![ChildLayout::new(child, self.child_origin)],
            )
        }

        fn clips_children(&self) -> bool {
            true
        }
    }

    struct FocusLeaf;

    impl Widget for FocusLeaf {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, _: Constraints) -> LayoutResult {
            LayoutResult::new(size(80.0, 80.0))
        }

        fn accepts_focus(&self) -> bool {
            true
        }

        fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
            context.fill_rect(bounds, Color::BLACK);
        }
    }

    #[test]
    fn focus_ring_is_clipped_to_scrolled_ancestors_and_hidden_when_offscreen() {
        let count = |list: &DisplayList, push_clip: bool| {
            list.commands()
                .iter()
                .filter(|command| {
                    if push_clip {
                        matches!(command, DisplayCommand::PushClip { .. })
                    } else {
                        matches!(command, DisplayCommand::StrokeRoundedRect { .. })
                    }
                })
                .count()
        };

        // Partially scrolled above the clipping container: the ring must be
        // wrapped in the ancestor clip instead of drawing over the header.
        let mut runtime = UiRuntime::new(ClipBox {
            child_origin: Point::new(0.0, -50.0),
        });
        let root = runtime.root();
        let leaf = runtime.append_child(root, FocusLeaf).expect("leaf");
        runtime
            .layout(Constraints::tight(size(100.0, 100.0)).expect("valid constraints"))
            .expect("layout succeeds");
        runtime.focus_widget(leaf).expect("focus");
        runtime.settle_animations();
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        assert_eq!(count(&list, false), 1, "ring is drawn");
        assert_eq!(
            count(&list, true),
            6,
            "tree clip, ring clip, four halo bands"
        );

        // Fully scrolled out: no ring at all, only the tree's own clip.
        let mut runtime = UiRuntime::new(ClipBox {
            child_origin: Point::new(0.0, -200.0),
        });
        let root = runtime.root();
        let leaf = runtime.append_child(root, FocusLeaf).expect("leaf");
        runtime
            .layout(Constraints::tight(size(100.0, 100.0)).expect("valid constraints"))
            .expect("layout succeeds");
        runtime.focus_widget(leaf).expect("focus");
        runtime.settle_animations();
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        assert_eq!(count(&list, false), 0, "offscreen ring is skipped");
        assert_eq!(count(&list, true), 1, "only the tree clip remains");
    }

    struct ModalProbe {
        open: Rc<Cell<bool>>,
        dismiss: DismissPolicy,
        dismissed: Rc<Cell<usize>>,
    }

    impl Widget for ModalProbe {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(
            &mut self,
            context: &mut LayoutContext<'_>,
            constraints: Constraints,
        ) -> LayoutResult {
            let (under, _) = context
                .layout_child(
                    0,
                    Constraints::tight(size(100.0, 100.0)).expect("valid tight size"),
                )
                .expect("under child");
            let mut children = vec![ChildLayout::new(under, Point::ZERO)];
            if self.open.get() {
                let (panel, _, origin) = context
                    .layout_child_modal(1, Constraints::loose(size(100.0, 100.0)), self.dismiss)
                    .expect("modal child");
                children.push(ChildLayout::new(panel, origin));
            }
            LayoutResult::with_children(constraints.constrain(size(100.0, 100.0)), children)
        }

        fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
            context.fill_rect(bounds, Color::BLACK);
        }

        fn dismiss_overlay(&mut self) -> bool {
            self.dismissed.set(self.dismissed.get() + 1);
            self.open.set(false);
            true
        }
    }

    fn escape() -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(NamedKey::Escape),
            code: drawen_core::KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    fn modal_runtime(
        open: &Rc<Cell<bool>>,
        dismiss: DismissPolicy,
        dismissed: &Rc<Cell<usize>>,
        hits: &Rc<RefCell<Vec<&'static str>>>,
    ) -> (UiRuntime, drawen_core::WidgetId, drawen_core::WidgetId) {
        let mut runtime = UiRuntime::new(ModalProbe {
            open: Rc::clone(open),
            dismiss,
            dismissed: Rc::clone(dismissed),
        });
        let root = runtime.root();
        let under = runtime
            .append_child(
                root,
                Solid {
                    size: size(100.0, 100.0),
                    color: Color::rgba8(255, 0, 0, 255),
                    name: "under",
                    hits: Rc::clone(hits),
                },
            )
            .expect("under");
        let panel = runtime
            .append_child(
                root,
                Solid {
                    size: size(40.0, 20.0),
                    color: Color::rgba8(0, 0, 255, 255),
                    name: "panel",
                    hits: Rc::clone(hits),
                },
            )
            .expect("panel");
        runtime
            .layout(Constraints::tight(size(100.0, 100.0)).expect("valid constraints"))
            .expect("layout succeeds");
        (runtime, under, panel)
    }

    #[test]
    fn modal_paints_a_scrim_before_its_panel() {
        let open = Rc::new(Cell::new(true));
        let dismissed = Rc::new(Cell::new(0));
        let hits = Rc::new(RefCell::new(Vec::new()));
        let (mut runtime, _, panel) = modal_runtime(&open, DismissPolicy::None, &dismissed, &hits);
        assert_eq!(
            runtime.bounds(panel),
            Some(Rect::new(Point::new(30.0, 40.0), size(40.0, 20.0)))
        );

        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");
        let scrim = LightTheme.scrim();
        let commands = display_list.commands();
        let scrim_index = commands.iter().position(
            |command| matches!(command, DisplayCommand::FillRect { color, .. } if *color == scrim),
        );
        let panel_index = commands.iter().position(|command| {
            matches!(
                command,
                DisplayCommand::FillRect { color, .. }
                    if *color == Color::rgba8(0, 0, 255, 255)
            )
        });
        let scrim_index = scrim_index.expect("scrim is painted");
        let panel_index = panel_index.expect("panel is painted");
        assert!(scrim_index < panel_index, "scrim must be painted first");
    }

    #[test]
    fn modal_backdrop_blur_defaults_to_a_plain_scrim() {
        let open = Rc::new(Cell::new(true));
        let dismissed = Rc::new(Cell::new(0));
        let hits = Rc::new(RefCell::new(Vec::new()));
        let (mut runtime, _, _) = modal_runtime(&open, DismissPolicy::None, &dismissed, &hits);
        let list = painted_commands(&mut runtime);
        assert!(
            !list
                .commands()
                .iter()
                .any(|command| matches!(command, DisplayCommand::BackdropBlur { .. })),
            "the default theme records no backdrop blur"
        );
        // The scrim still paints, byte-identical to the unblurred default.
        let scrim = LightTheme.scrim();
        assert!(list.commands().iter().any(
            |command| matches!(command, DisplayCommand::FillRect { color, .. } if *color == scrim)
        ));
    }

    #[test]
    fn modal_backdrop_blur_records_before_the_scrim() {
        struct FrostedTheme;
        impl Theme for FrostedTheme {
            fn background(&self) -> Color {
                LightTheme.background()
            }
            fn foreground(&self) -> Color {
                LightTheme.foreground()
            }
            fn accent(&self) -> Color {
                LightTheme.accent()
            }
            fn spacing(&self) -> f32 {
                LightTheme.spacing()
            }
            fn font_size(&self) -> f32 {
                LightTheme.font_size()
            }
            fn corner_radius(&self) -> f32 {
                LightTheme.corner_radius()
            }
            fn scrim(&self) -> Color {
                LightTheme.scrim()
            }
            fn backdrop_blur(&self) -> f32 {
                12.0
            }
        }
        let open = Rc::new(Cell::new(true));
        let dismissed = Rc::new(Cell::new(0));
        let hits = Rc::new(RefCell::new(Vec::new()));
        let (mut runtime, _, _) = modal_runtime(&open, DismissPolicy::None, &dismissed, &hits);
        runtime.environment_mut().set_theme(FrostedTheme);
        let list = painted_commands(&mut runtime);
        let commands = list.commands();
        let blur_index = commands
            .iter()
            .position(|command| matches!(command, DisplayCommand::BackdropBlur { .. }))
            .expect("the frosted theme records a backdrop blur");
        let Some(DisplayCommand::BackdropBlur { bounds, radius, .. }) = commands.get(blur_index)
        else {
            panic!("backdrop blur command");
        };
        assert_eq!(*bounds, Rect::new(Point::ZERO, size(100.0, 100.0)));
        assert!((*radius - 12.0).abs() < f32::EPSILON);
        let scrim = LightTheme.scrim();
        let scrim_index = commands
            .iter()
            .position(
                |command| matches!(command, DisplayCommand::FillRect { color, .. } if *color == scrim),
            )
            .expect("scrim is painted");
        assert!(
            blur_index < scrim_index,
            "the blur must precede the scrim tint"
        );
    }

    #[test]
    fn modal_blocks_pointer_input_to_the_tree_behind_it() {
        let open = Rc::new(Cell::new(true));
        let dismissed = Rc::new(Cell::new(0));
        let hits = Rc::new(RefCell::new(Vec::new()));
        let (mut runtime, _, _) = modal_runtime(&open, DismissPolicy::None, &dismissed, &hits);

        // Outside the panel but inside the tree behind it: the modal still owns
        // the position, so the underlying widget never sees the click.
        let _ = runtime.dispatch_event(&pointer(Point::new(5.0, 5.0), true));
        assert_eq!(*hits.borrow(), vec!["panel"]);

        hits.borrow_mut().clear();
        let _ = runtime.dispatch_event(&pointer(Point::new(50.0, 50.0), true));
        assert_eq!(*hits.borrow(), vec!["panel"]);
    }

    #[test]
    fn escape_dismisses_a_light_modal() {
        let open = Rc::new(Cell::new(true));
        let dismissed = Rc::new(Cell::new(0));
        let hits = Rc::new(RefCell::new(Vec::new()));
        let (mut runtime, _, _) = modal_runtime(&open, DismissPolicy::Light, &dismissed, &hits);

        let _ = runtime.dispatch_event(&escape());
        assert_eq!(dismissed.get(), 1);
        assert!(!open.get());
    }

    struct TwoPopupsProbe {
        open_a: Rc<Cell<bool>>,
        open_b: Rc<Cell<bool>>,
    }

    impl Widget for TwoPopupsProbe {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(
            &mut self,
            context: &mut LayoutContext<'_>,
            constraints: Constraints,
        ) -> LayoutResult {
            let anchor_size = size(10.0, 10.0);
            let options = super::OverlayOptions::new(
                super::overlay::OverlayPlacement::new(
                    super::overlay::OverlaySide::Bottom,
                    super::overlay::OverlayAlign::Start,
                )
                .with_offset(0.0),
            )
            .with_margin(0.0);
            let (anchor_a, _) = context
                .layout_child(
                    0,
                    Constraints::tight(anchor_size).expect("valid tight size"),
                )
                .expect("anchor a");
            let mut children = vec![ChildLayout::new(anchor_a, Point::ZERO)];
            if self.open_a.get() {
                let (popup, _, origin, _) = context
                    .layout_child_overlay(
                        1,
                        Constraints::loose(size(60.0, 60.0)),
                        Rect::new(Point::ZERO, anchor_size),
                        options,
                    )
                    .expect("popup a");
                children.push(ChildLayout::new(popup, origin));
            }
            let (anchor_b, _) = context
                .layout_child(
                    2,
                    Constraints::tight(anchor_size).expect("valid tight size"),
                )
                .expect("anchor b");
            children.push(ChildLayout::new(anchor_b, Point::new(0.0, 40.0)));
            if self.open_b.get() {
                let (popup, _, origin, _) = context
                    .layout_child_overlay(
                        3,
                        Constraints::loose(size(60.0, 60.0)),
                        Rect::new(Point::new(0.0, 40.0), anchor_size),
                        options,
                    )
                    .expect("popup b");
                children.push(ChildLayout::new(popup, origin));
            }
            LayoutResult::with_children(constraints.constrain(size(100.0, 140.0)), children)
        }

        fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
            context.fill_rect(bounds, Color::BLACK);
        }
    }

    #[test]
    fn later_opened_overlay_stacks_above_earlier_ones() {
        let open_a = Rc::new(Cell::new(false));
        let open_b = Rc::new(Cell::new(false));
        let hits = Rc::new(RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::new(TwoPopupsProbe {
            open_a: Rc::clone(&open_a),
            open_b: Rc::clone(&open_b),
        });
        let root = runtime.root();
        for (name, color) in [
            ("anchor-a", Color::rgba8(128, 128, 128, 255)),
            ("popup-a", Color::rgba8(0, 0, 255, 255)),
            ("anchor-b", Color::rgba8(128, 128, 128, 255)),
            ("popup-b", Color::rgba8(0, 255, 0, 255)),
        ] {
            let side = if name.starts_with("anchor") {
                10.0
            } else {
                60.0
            };
            runtime
                .append_child(
                    root,
                    Solid {
                        size: size(side, side),
                        color,
                        name,
                        hits: Rc::clone(&hits),
                    },
                )
                .expect("child");
        }
        let constraints = Constraints::tight(size(100.0, 140.0)).expect("valid constraints");
        runtime.layout(constraints).expect("layout succeeds");

        // Open popup B first even though popup A comes earlier in the tree.
        open_b.set(true);
        runtime.invalidate_layout();
        runtime.layout(constraints).expect("layout succeeds");
        open_a.set(true);
        runtime.invalidate_layout();
        runtime.layout(constraints).expect("layout succeeds");

        // Both popups cover (20, 60); the one opened later must win.
        let _ = runtime.dispatch_event(&pointer(Point::new(20.0, 60.0), true));
        assert_eq!(*hits.borrow(), vec!["popup-a"]);

        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");
        let last_fill = display_list.commands().iter().rev().find_map(|command| {
            if let DisplayCommand::FillRect { color, .. } = command {
                Some(*color)
            } else {
                None
            }
        });
        assert_eq!(last_fill, Some(Color::rgba8(0, 0, 255, 255)));
    }

    struct StackingProbe {
        modal_open: Rc<Cell<bool>>,
        popup_open: Rc<Cell<bool>>,
        dismissed: Rc<Cell<usize>>,
    }

    impl Widget for StackingProbe {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(
            &mut self,
            context: &mut LayoutContext<'_>,
            constraints: Constraints,
        ) -> LayoutResult {
            let mut children = Vec::new();
            if self.modal_open.get() {
                let (panel, _, origin) = context
                    .layout_child_modal(
                        0,
                        Constraints::loose(size(40.0, 20.0)),
                        DismissPolicy::Light,
                    )
                    .expect("modal child");
                children.push(ChildLayout::new(panel, origin));
            }
            let (anchor, _) = context
                .layout_child(
                    1,
                    Constraints::tight(size(10.0, 10.0)).expect("valid tight size"),
                )
                .expect("anchor child");
            children.push(ChildLayout::new(anchor, Point::ZERO));
            if self.popup_open.get() {
                let (popup, _, origin, _) = context
                    .layout_child_overlay(
                        2,
                        Constraints::loose(size(60.0, 60.0)),
                        Rect::new(Point::ZERO, size(10.0, 10.0)),
                        super::OverlayOptions::new(
                            super::overlay::OverlayPlacement::new(
                                super::overlay::OverlaySide::Bottom,
                                super::overlay::OverlayAlign::Start,
                            )
                            .with_offset(0.0),
                        )
                        .with_margin(0.0),
                    )
                    .expect("popup child");
                children.push(ChildLayout::new(popup, origin));
            }
            LayoutResult::with_children(constraints.constrain(size(100.0, 100.0)), children)
        }

        fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
            context.fill_rect(bounds, Color::BLACK);
        }

        fn dismiss_overlay(&mut self) -> bool {
            self.dismissed.set(self.dismissed.get() + 1);
            self.modal_open.set(false);
            true
        }
    }

    #[test]
    fn scrim_click_dismisses_modal_over_a_background_overlay() {
        let modal_open = Rc::new(Cell::new(false));
        let popup_open = Rc::new(Cell::new(true));
        let dismissed = Rc::new(Cell::new(0));
        let hits = Rc::new(RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::new(StackingProbe {
            modal_open: Rc::clone(&modal_open),
            popup_open: Rc::clone(&popup_open),
            dismissed: Rc::clone(&dismissed),
        });
        let root = runtime.root();
        runtime
            .append_child(
                root,
                Solid {
                    size: size(40.0, 20.0),
                    color: Color::rgba8(0, 0, 255, 255),
                    name: "panel",
                    hits: Rc::clone(&hits),
                },
            )
            .expect("panel");
        runtime
            .append_child(
                root,
                Solid {
                    size: size(10.0, 10.0),
                    color: Color::rgba8(255, 0, 0, 255),
                    name: "anchor",
                    hits: Rc::clone(&hits),
                },
            )
            .expect("anchor");
        runtime
            .append_child(
                root,
                Solid {
                    size: size(60.0, 60.0),
                    color: Color::rgba8(0, 255, 0, 255),
                    name: "popup",
                    hits: Rc::clone(&hits),
                },
            )
            .expect("popup");
        let constraints = Constraints::tight(size(100.0, 100.0)).expect("valid constraints");
        runtime.layout(constraints).expect("popup layout succeeds");

        // The modal opens after the popup but sits earlier in the tree; it must
        // still stack on top, and its scrim must receive the click.
        modal_open.set(true);
        runtime.invalidate_layout();
        runtime.layout(constraints).expect("modal layout succeeds");

        // (5, 50) is on the scrim, inside the background popup's bounds but
        // outside the centered panel (30, 40, 40x20).
        let _ = runtime.dispatch_event(&pointer(Point::new(5.0, 50.0), true));
        assert_eq!(dismissed.get(), 1, "scrim click must dismiss the modal");
        assert!(!modal_open.get());
        assert!(popup_open.get(), "surface behind the modal stays open");
        assert!(hits.borrow().is_empty(), "dismissing click is consumed");
    }
}

#[cfg(test)]
mod layout_audit_tests {
    use std::time::Duration;

    use drawen_core::{Color, Constraints, Point, Rect, Size};
    use drawen_render::{DisplayCommand, DisplayList, PaintContext};

    use crate::{
        ChildLayout, LayoutContext, LayoutResult, Property, PropertyRegistration, StyleTarget,
        UiEnvironment, UiRuntime, Widget,
    };

    fn size(width: f32, height: f32) -> Size {
        Size::new(width, height).expect("valid test size")
    }

    fn painted(runtime: &mut UiRuntime) -> DisplayList {
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        list
    }

    fn fill(width: f32, color: Color) -> DisplayCommand {
        DisplayCommand::FillRect {
            rect: Rect::new(Point::ZERO, size(width, 10.0)),
            color,
        }
    }

    /// Reads its width property during layout but declares it paint-only:
    /// the exact misdeclaration the audit exists to catch.
    struct MisdeclaredSize {
        width: Property<f32>,
    }

    impl Widget for MisdeclaredSize {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn register_properties(&self, properties: &PropertyRegistration<'_>) {
            properties.paint(&self.width);
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(size(self.width.get(), 10.0)))
        }

        fn style_target(&self) -> StyleTarget {
            StyleTarget::new("misdeclared-size")
        }

        fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
            context.fill_rect(bounds, Color::BLACK);
        }
    }

    /// Caches a layout-read value in a plain field consumed by paint, with a
    /// fixed size: the desync changes content, not geometry.
    struct StaleCache {
        source: Property<Color>,
        cached: Color,
    }

    impl Widget for StaleCache {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn register_properties(&self, properties: &PropertyRegistration<'_>) {
            properties.paint(&self.source);
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, _: Constraints) -> LayoutResult {
            self.cached = self.source.get();
            LayoutResult::new(size(10.0, 10.0))
        }

        fn style_target(&self) -> StyleTarget {
            StyleTarget::new("stale-cache")
        }

        fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
            context.fill_rect(bounds, self.cached);
        }
    }

    /// Reads its paint-only property during paint only: the honest contract.
    struct HonestPaint {
        color: Property<Color>,
    }

    impl Widget for HonestPaint {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn register_properties(&self, properties: &PropertyRegistration<'_>) {
            properties.paint(&self.color);
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, _: Constraints) -> LayoutResult {
            LayoutResult::new(size(10.0, 10.0))
        }

        fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
            context.fill_rect(bounds, self.color.get());
        }
    }

    /// Grows layout-read state in `advance_animation` without `mark_layout`.
    struct GrowingAnimation {
        width: f32,
    }

    impl Widget for GrowingAnimation {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(size(self.width, 10.0)))
        }

        fn style_target(&self) -> StyleTarget {
            StyleTarget::new("growing-animation")
        }

        fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
            context.fill_rect(bounds, Color::BLACK);
        }

        fn advance_animation(&mut self, _: Duration, _: bool) -> bool {
            self.width += 1.0;
            true
        }

        fn is_animating(&self) -> bool {
            true
        }
    }

    /// A fixed-size container that positions its single child at the origin,
    /// so only the child's placement changes when the child misbehaves.
    struct Holder;

    impl Widget for Holder {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(
            &mut self,
            context: &mut LayoutContext<'_>,
            constraints: Constraints,
        ) -> LayoutResult {
            let (id, _layout) = context
                .layout_child(0, constraints)
                .expect("holder has one child");
            LayoutResult::with_children(size(100.0, 10.0), vec![ChildLayout::new(id, Point::ZERO)])
        }
    }

    #[test]
    fn audit_defaults_to_debug_builds() {
        let runtime = UiRuntime::new(HonestPaint {
            color: Property::new(Color::BLACK),
        });
        assert_eq!(runtime.layout_audit(), cfg!(debug_assertions));
    }

    #[test]
    fn audit_reports_and_heals_a_misdeclared_layout_property() {
        let width = Property::new(20.0_f32);
        let mut runtime = UiRuntime::new(MisdeclaredSize {
            width: width.clone(),
        });
        runtime.set_layout_audit(true);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        assert_eq!(
            painted(&mut runtime).commands(),
            &[fill(20.0, Color::BLACK)]
        );
        assert_eq!(runtime.diagnostics(), &[]);

        // The paint-only declaration hides a layout dependency.
        assert!(width.set(60.0));
        let list = painted(&mut runtime);
        assert_eq!(
            list.commands(),
            &[fill(60.0, Color::BLACK)],
            "the audit heals the frame with the fresh layout"
        );
        let diagnostics = runtime.diagnostics();
        assert_eq!(diagnostics.len(), 1);
        assert!(diagnostics[0].message().contains("layout audit"));
        assert!(diagnostics[0].message().contains("misdeclared-size"));
    }

    #[test]
    fn audit_names_the_child_that_changed_placement() {
        let width = Property::new(20.0_f32);
        let mut runtime = UiRuntime::new(Holder);
        runtime.set_layout_audit(true);
        let child = runtime
            .append_child(
                runtime.root(),
                MisdeclaredSize {
                    width: width.clone(),
                },
            )
            .expect("child appends");
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let _ = painted(&mut runtime);

        assert!(width.set(60.0));
        let _ = painted(&mut runtime);
        let diagnostics = runtime.diagnostics();
        assert_eq!(diagnostics.len(), 1);
        assert!(
            diagnostics[0].message().contains("misdeclared-size"),
            "the diagnostic names the culprit, not the container"
        );
        assert!(diagnostics[0].message().contains(&format!("{child:?}")));
    }

    #[test]
    fn audit_reports_a_stale_cache_with_unchanged_geometry() {
        let source = Property::new(Color::BLACK);
        let mut runtime = UiRuntime::new(StaleCache {
            source: source.clone(),
            cached: Color::BLACK,
        });
        runtime.set_layout_audit(true);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let _ = painted(&mut runtime);

        assert!(source.set(Color::rgb(1.0, 0.0, 0.0)));
        let list = painted(&mut runtime);
        assert_eq!(
            list.commands(),
            &[DisplayCommand::FillRect {
                rect: Rect::new(Point::ZERO, size(10.0, 10.0)),
                color: Color::rgb(1.0, 0.0, 0.0),
            }],
            "the audit heals stale content even when bounds never move"
        );
        let diagnostics = runtime.diagnostics();
        assert_eq!(diagnostics.len(), 1);
        assert!(diagnostics[0].message().contains("unchanged geometry"));
    }

    #[test]
    fn audit_stays_silent_for_an_honest_paint_only_property() {
        let color = Property::new(Color::BLACK);
        let mut runtime = UiRuntime::new(HonestPaint {
            color: color.clone(),
        });
        runtime.set_layout_audit(true);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let _ = painted(&mut runtime);

        assert!(color.set(Color::rgb(1.0, 0.0, 0.0)));
        let list = painted(&mut runtime);
        assert_eq!(
            list.commands(),
            &[DisplayCommand::FillRect {
                rect: Rect::new(Point::ZERO, size(10.0, 10.0)),
                color: Color::rgb(1.0, 0.0, 0.0),
            }]
        );
        assert_eq!(runtime.diagnostics(), &[]);
        // The verification pass is real work and counts honestly: one extra
        // layout pass, while the frame itself stays one paint pass.
        let stats = runtime.stats();
        assert_eq!(stats.layout_passes(), 2);
        assert_eq!(stats.paint_passes(), 2);

        // An idle frame reuses the retained list without auditing again.
        let _ = painted(&mut runtime);
        let stats = runtime.stats();
        assert_eq!(stats.layout_passes(), 2);
        assert_eq!(stats.paint_passes(), 2);
        assert!(stats.last_paint_reused());
    }

    #[test]
    fn disabled_audit_keeps_the_stale_frame() {
        let width = Property::new(20.0_f32);
        let mut runtime = UiRuntime::new(MisdeclaredSize {
            width: width.clone(),
        });
        runtime.set_layout_audit(false);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let _ = painted(&mut runtime);

        assert!(width.set(60.0));
        let list = painted(&mut runtime);
        assert_eq!(
            list.commands(),
            &[fill(20.0, Color::BLACK)],
            "without the audit the misdeclaration paints stale geometry"
        );
        assert_eq!(runtime.diagnostics(), &[]);
    }

    #[test]
    fn audit_catches_animation_state_that_skips_mark_layout() {
        let mut runtime = UiRuntime::new(GrowingAnimation { width: 20.0 });
        runtime.set_layout_audit(true);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");

        // The advance pass grows layout-read state and reports paint damage
        // only; the audit must catch the missing layout mark on this frame.
        let list = painted(&mut runtime);
        assert_eq!(list.commands(), &[fill(21.0, Color::BLACK)]);
        let diagnostics = runtime.diagnostics();
        assert_eq!(diagnostics.len(), 1);
        assert!(diagnostics[0].message().contains("growing-animation"));
    }

    #[test]
    fn audit_skips_layout_damaged_frames() {
        let mut runtime = UiRuntime::new(HonestPaint {
            color: Property::new(Color::BLACK),
        });
        runtime.set_layout_audit(true);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("layout succeeds");
        let _ = painted(&mut runtime);

        // A real layout pass is fresh by construction: no verification pass.
        runtime.invalidate_layout();
        let _ = painted(&mut runtime);
        let stats = runtime.stats();
        assert_eq!(stats.layout_passes(), 2);
        assert_eq!(stats.paint_passes(), 2);
        assert_eq!(runtime.diagnostics(), &[]);
    }
}
