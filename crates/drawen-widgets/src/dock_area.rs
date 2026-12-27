use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::Arc,
    time::Instant,
};

use drawen_core::{
    Constraints, CornerRadii, CursorIcon, InputEvent, Key, Modifiers, NamedKey, Point,
    PointerButton, PointerId, Rect, Size, WheelDelta,
};
use drawen_render::{Font, PaintContext, RasterImage};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, ChildLayout, DssStyle, EventContext, EventPhase, EventStatus,
    LayoutContext, LayoutResult, Property, PropertyRegistration, Signal, StyleTarget,
    UiEnvironment, Widget,
};
use drawen_workspace::{
    DockAxis, DocumentId, LayoutNode, PanelId, SplitPlacement, WorkspaceBounds, WorkspaceError,
    WorkspaceLayout,
};

use crate::tab_strip::{self, TabTextCache};

pub use crate::tab_strip::TabTextCacheStats;

const SPLITTER_THICKNESS: f32 = 4.0;
const SPLITTER_HIT_EXTENT: f32 = 3.0;
const TAB_MIN_WIDTH: f32 = 90.0;
const TAB_MAX_WIDTH: f32 = 220.0;
const DRAG_THRESHOLD: f32 = 4.0;
const CLOSE_SIZE: f32 = 16.0;
const CHEVRON_WIDTH: f32 = 24.0;
const EDGE_FRACTION: f32 = 0.25;
const DOUBLE_CLICK_MS: u128 = 400;
const MENU_ENTRY_HEIGHT: f32 = 24.0;
const MENU_WIDTH: f32 = 160.0;
const FLOAT_WIDTH: f32 = 280.0;
const FLOAT_HEIGHT: f32 = 200.0;

/// Stable workspace item represented by one direct child of a [`DockArea`].
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum DockItem {
    /// A tool panel identified by [`PanelId`].
    Panel(PanelId),
    /// A document identified by [`DocumentId`].
    Document(DocumentId),
}

impl DockItem {
    /// Returns the identifier text shown when no title is registered.
    #[must_use]
    pub fn label(&self) -> &str {
        match self {
            Self::Panel(id) => id.as_str(),
            Self::Document(id) => id.as_str(),
        }
    }
}

/// Presentation metadata for a registered panel.
///
/// Register with [`DockArea::register_panel_with`] to give a panel a
/// human-readable tab title, an icon, a close affordance, or a minimum size.
/// [`DockArea::register_panel`] is sugar for the default metadata: the ID as
/// the title, no icon, closeable, no minimum size.
#[derive(Clone, Debug)]
pub struct PanelMeta {
    /// Tab title; the panel ID is shown when absent.
    pub title: Option<String>,
    /// Optional icon painted before the tab label at 16×16 logical pixels.
    pub icon: Option<Arc<RasterImage>>,
    /// Whether the tab offers a close button and a Close menu entry.
    pub closeable: bool,
    /// Minimum content size requested when the panel is floated.
    pub min_size: Option<Size>,
}

impl Default for PanelMeta {
    fn default() -> Self {
        Self {
            title: None,
            icon: None,
            closeable: true,
            min_size: None,
        }
    }
}

impl PanelMeta {
    /// Sets the tab title.
    #[must_use]
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Sets the tab icon.
    #[must_use]
    pub fn with_icon(mut self, icon: impl Into<Arc<RasterImage>>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Sets whether the panel offers a close affordance.
    #[must_use]
    pub const fn with_closeable(mut self, closeable: bool) -> Self {
        self.closeable = closeable;
        self
    }

    /// Sets the minimum floating size.
    #[must_use]
    pub const fn with_min_size(mut self, size: Size) -> Self {
        self.min_size = Some(size);
        self
    }
}

/// Where a dragged item will land when the pointer is released.
#[derive(Clone, Debug, PartialEq)]
pub enum DockTarget {
    /// Join the tab group containing this item.
    Tabs(DockItem),
    /// Split the branch containing this item along an axis.
    Split {
        /// The item whose branch is split.
        anchor: DockItem,
        /// Split orientation.
        axis: DockAxis,
        /// Which branch receives the dragged item.
        placement: SplitPlacement,
    },
    /// Leave the docked tree as a floating window.
    Float,
}

/// A user-driven workspace change reported by [`DockArea::changed`].
///
/// Programmatic transactions applied by the application never emit this
/// signal; subscribe to it to persist the layout after every user edit.
#[derive(Clone, Debug, PartialEq)]
pub enum DockChange {
    /// The user activated a different tab.
    TabActivated(DockItem),
    /// The user finished resizing a split.
    SplitterResized {
        /// A panel inside the resized split.
        panel: PanelId,
        /// The committed first-branch proportion.
        ratio: f32,
    },
    /// The user dropped a dragged tab or document.
    PanelDropped {
        /// The moved item.
        item: DockItem,
        /// Where it landed.
        target: DockTarget,
    },
    /// The user closed (hid) a panel.
    PanelClosed(PanelId),
    /// The user closed a document.
    DocumentClosed(DocumentId),
}

/// Why adding an item binding to a [`DockArea`] failed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DockAreaError {
    /// The item already has a direct-child binding.
    DuplicateItem(DockItem),
}

impl core::fmt::Display for DockAreaError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::DuplicateItem(item) => write!(formatter, "dock item `{item:?}` is already bound"),
        }
    }
}

impl std::error::Error for DockAreaError {}

/// Projects a persistent [`WorkspaceLayout`] onto retained direct-child widgets.
///
/// The application owns the shared layout and updates it with the transaction
/// methods on [`WorkspaceLayout`]. Call [`drawen_ui::UiRuntime::layout`] after a
/// change to project the new tree. Each registered item corresponds to the
/// direct child at the same index, so register all items before appending their
/// widgets to the runtime. Inactive tabs, hidden items, and floating items stay
/// retained but are not painted or hit tested by this dock area; floating items
/// are presented by a `FloatingHost` sharing the same layout.
///
/// # Interaction
///
/// Tabs activate on click and drag with a 4px threshold: the strip center
/// previews a tab join, the outer quarters preview a split, and anywhere else
/// previews a floating drop. Release applies exactly one workspace transaction
/// and emits [`Self::changed`]; Escape cancels without touching the layout.
/// Splitters resize live, reset to an even split on double click, and report
/// the committed ratio on release. Right-clicking a tab opens a context menu;
/// an overflowing strip offers a chevron menu and wheel scrolling. Transaction
/// failures are reported through [`Self::failed`] instead of being swallowed.
pub struct DockArea {
    layout: Rc<RefCell<WorkspaceLayout>>,
    items: Vec<DockItem>,
    meta: HashMap<PanelId, PanelMeta>,
    dirty: HashSet<DockItem>,
    changed: Signal<DockChange>,
    failed: Signal<WorkspaceError>,
    restore_requested: Signal<DockItem>,
    /// Bumped by accessibility actions, which mutate the shared layout without
    /// an `EventContext`; registered as a layout property so the runtime
    /// reprojects the tree.
    revision: Property<u64>,
    size: Size,
    item_bounds: Vec<Option<Rect>>,
    missing: Vec<Missing>,
    splitters: Vec<Splitter>,
    strips: Vec<Strip>,
    tabs: Vec<Tab>,
    regions: Vec<Region>,
    drag: Drag,
    menu: Option<Menu>,
    hovered_tab: Option<usize>,
    hovered_splitter: Option<usize>,
    hovered_chevron: Option<usize>,
    keyboard_strip: Option<usize>,
    last_cursor: Option<CursorIcon>,
    last_click: Option<(Instant, Point)>,
    cache: RefCell<TabTextCache>,
}

#[derive(Clone, Debug)]
struct Splitter {
    bounds: Rect,
    hit: Rect,
    resize_panel: Option<PanelId>,
    axis: DockAxis,
    content_origin: f32,
    content_length: f32,
}

#[derive(Clone, Debug)]
struct Tab {
    bounds: Rect,
    close: Rect,
    item: DockItem,
    active: bool,
    strip: usize,
    index: usize,
    natural_width: f32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StripKind {
    Panels,
    Documents,
}

#[derive(Clone, Debug)]
struct Strip {
    bounds: Rect,
    kind: StripKind,
    items: Vec<DockItem>,
    scroll: f32,
    max_scroll: f32,
    chevron: Option<Rect>,
}

#[derive(Clone, Debug)]
struct Region {
    bounds: Rect,
    anchor: DockItem,
}

#[derive(Clone, Debug)]
struct Missing {
    bounds: Rect,
    item: DockItem,
    restore: Option<Rect>,
}

#[derive(Clone, Debug)]
enum Drag {
    Idle,
    TabPress {
        pointer: PointerId,
        item: DockItem,
        origin: Point,
    },
    Dragging {
        pointer: PointerId,
        item: DockItem,
        position: Point,
        drop: Option<DropPreview>,
    },
    Splitter {
        pointer: PointerId,
        splitter: Splitter,
        last_ratio: Option<f32>,
    },
}

#[derive(Clone, Debug)]
enum DropTarget {
    Reorder {
        strip: usize,
        to: usize,
    },
    Tabs {
        anchor: PanelId,
        index: usize,
    },
    Split {
        anchor: PanelId,
        axis: DockAxis,
        placement: SplitPlacement,
    },
    Float,
}

#[derive(Clone, Debug)]
struct DropPreview {
    target: DropTarget,
    rect: Rect,
    caret: Option<f32>,
}

#[derive(Clone, Debug)]
struct Menu {
    bounds: Rect,
    entries: Vec<MenuEntry>,
    hover: Option<usize>,
}

#[derive(Clone, Debug)]
struct MenuEntry {
    label: String,
    bounds: Rect,
    action: MenuAction,
}

#[derive(Clone, Debug)]
enum MenuAction {
    Activate(DockItem),
    Float(DockItem),
    Hide(PanelId),
    Close(DockItem),
    Split {
        panel: PanelId,
        axis: DockAxis,
        placement: SplitPlacement,
    },
}

impl DockArea {
    /// Creates a projector for the shared workspace layout.
    #[must_use]
    pub fn new(layout: Rc<RefCell<WorkspaceLayout>>) -> Self {
        Self {
            layout,
            items: Vec::new(),
            meta: HashMap::new(),
            dirty: HashSet::new(),
            changed: Signal::new(),
            failed: Signal::new(),
            restore_requested: Signal::new(),
            revision: Property::new(0),
            size: Size::ZERO,
            item_bounds: Vec::new(),
            missing: Vec::new(),
            splitters: Vec::new(),
            strips: Vec::new(),
            tabs: Vec::new(),
            regions: Vec::new(),
            drag: Drag::Idle,
            menu: None,
            hovered_tab: None,
            hovered_splitter: None,
            hovered_chevron: None,
            keyboard_strip: None,
            last_cursor: None,
            last_click: None,
            cache: RefCell::new(TabTextCache::new()),
        }
    }

    /// Returns the layout projected by this area.
    #[must_use]
    pub fn workspace_layout(&self) -> &Rc<RefCell<WorkspaceLayout>> {
        &self.layout
    }

    /// Returns item bindings in direct-child order.
    #[must_use]
    pub fn items(&self) -> &[DockItem] {
        &self.items
    }

    /// Binds the next direct child to `panel` with default metadata.
    ///
    /// Append that child to the `DockArea` in the runtime after all bindings
    /// have been registered.
    ///
    /// # Errors
    ///
    /// Returns [`DockAreaError::DuplicateItem`] when `panel` is already bound.
    pub fn register_panel(&mut self, panel: PanelId) -> Result<(), DockAreaError> {
        self.register_panel_with(panel, PanelMeta::default())
    }

    /// Binds the next direct child to `panel` with presentation metadata.
    ///
    /// # Errors
    ///
    /// Returns [`DockAreaError::DuplicateItem`] when `panel` is already bound.
    pub fn register_panel_with(
        &mut self,
        panel: PanelId,
        meta: PanelMeta,
    ) -> Result<(), DockAreaError> {
        self.register_item(DockItem::Panel(panel.clone()))?;
        self.meta.insert(panel, meta);
        Ok(())
    }

    /// Binds the next direct child to `document`.
    ///
    /// Append that child to the `DockArea` in the runtime after all bindings
    /// have been registered.
    ///
    /// # Errors
    ///
    /// Returns [`DockAreaError::DuplicateItem`] when `document` is already bound.
    pub fn register_document(&mut self, document: DocumentId) -> Result<(), DockAreaError> {
        self.register_item(DockItem::Document(document))
    }

    fn register_item(&mut self, item: DockItem) -> Result<(), DockAreaError> {
        if self.items.contains(&item) {
            return Err(DockAreaError::DuplicateItem(item));
        }
        self.items.push(item);
        Ok(())
    }

    /// Returns a signal emitted after every user-driven workspace change.
    ///
    /// Programmatic transactions never emit it. Subscribe to auto-persist the
    /// shared layout: each emission means the layout already changed.
    #[must_use]
    pub fn changed(&self) -> Signal<DockChange> {
        self.changed.clone()
    }

    /// Returns a signal emitted when a user transaction fails.
    ///
    /// The layout is left untouched by a failed transaction; the application
    /// can surface the error or log it.
    #[must_use]
    pub fn failed(&self) -> Signal<WorkspaceError> {
        self.failed.clone()
    }

    /// Returns a signal emitted when the user clicks Restore on a missing
    /// panel placeholder.
    ///
    /// The dock area cannot create widgets; the application owns panel
    /// factories and should register and append the requested item, then
    /// request a layout pass.
    #[must_use]
    pub fn restore_requested(&self) -> Signal<DockItem> {
        self.restore_requested.clone()
    }

    /// Marks an item dirty (unsaved changes) or clean.
    ///
    /// A dirty tab paints a dot instead of its close button until hovered.
    /// The caller requests a paint pass, or the write is picked up by the next
    /// layout.
    pub fn mark_dirty(&mut self, item: DockItem, dirty: bool) {
        if dirty {
            self.dirty.insert(item);
        } else {
            self.dirty.remove(&item);
        }
        self.bump_revision();
    }

    /// Returns whether an item is marked dirty.
    #[must_use]
    pub fn is_dirty(&self, item: &DockItem) -> bool {
        self.dirty.contains(item)
    }

    /// Returns shaped-label cache statistics for diagnostics.
    #[must_use]
    pub fn tab_text_cache_stats(&self) -> TabTextCacheStats {
        self.cache.borrow().stats()
    }

    fn bump_revision(&self) {
        self.revision.set(self.revision.get() + 1);
    }

    fn label(&self, item: &DockItem) -> String {
        match item {
            DockItem::Panel(id) => self
                .meta
                .get(id)
                .and_then(|meta| meta.title.clone())
                .unwrap_or_else(|| id.as_str().to_owned()),
            DockItem::Document(id) => id.as_str().to_owned(),
        }
    }

    fn closeable(&self, item: &DockItem) -> bool {
        match item {
            DockItem::Panel(id) => self.meta.get(id).is_none_or(|meta| meta.closeable),
            DockItem::Document(_) => true,
        }
    }

    fn tab_at(&self, position: Point) -> Option<usize> {
        self.tabs.iter().position(|tab| {
            tab.bounds.contains(position)
                && self.strips[tab.strip].bounds.contains(position)
                && !self.strips[tab.strip]
                    .chevron
                    .is_some_and(|chevron| chevron.contains(position))
        })
    }

    fn splitter_at(&self, position: Point) -> Option<usize> {
        self.splitters
            .iter()
            .position(|splitter| splitter.hit.contains(position))
    }

    fn close_hit(&self, position: Point) -> Option<usize> {
        self.tabs.iter().enumerate().position(|(index, tab)| {
            (tab.active || self.hovered_tab == Some(index))
                && self.closeable(&tab.item)
                && tab.close.contains(position)
                && self.strips[tab.strip].bounds.contains(position)
        })
    }

    fn set_cursor(&mut self, context: &mut EventContext<'_>, cursor: CursorIcon) {
        if self.last_cursor != Some(cursor) {
            self.last_cursor = Some(cursor);
            context.request_cursor(cursor);
        }
    }

    fn item_active(&self, item: &DockItem) -> bool {
        fn scan(node: &LayoutNode, item: &DockItem) -> Option<bool> {
            match (node, item) {
                (LayoutNode::Split { first, second, .. }, _) => {
                    scan(first, item).or_else(|| scan(second, item))
                }
                (LayoutNode::Tabs { items, active }, DockItem::Panel(panel)) => items
                    .contains(panel)
                    .then_some(active.as_ref() == Some(panel)),
                (LayoutNode::Documents { items, active, .. }, DockItem::Document(document)) => {
                    items
                        .contains(document)
                        .then_some(active.as_ref() == Some(document))
                }
                (LayoutNode::Panel { id }, DockItem::Panel(panel)) => (id == panel).then_some(true),
                _ => None,
            }
        }
        scan(self.layout.borrow().root(), item).unwrap_or(false)
    }

    fn activate(&mut self, item: &DockItem, context: &mut EventContext<'_>) -> bool {
        if self.item_active(item) {
            return true;
        }
        let result = match item {
            DockItem::Panel(panel) => self.layout.borrow_mut().activate_panel(panel),
            DockItem::Document(document) => self.layout.borrow_mut().activate_document(document),
        };
        match result {
            Ok(()) => {
                self.changed.emit(&DockChange::TabActivated(item.clone()));
                context.request_layout();
                true
            }
            Err(error) => {
                self.failed.emit(&error);
                false
            }
        }
    }

    fn close_item(&mut self, item: &DockItem, context: &mut EventContext<'_>) {
        let result = match item {
            DockItem::Panel(panel) => self.layout.borrow_mut().hide_panel(panel),
            DockItem::Document(document) => self.layout.borrow_mut().close_document(document),
        };
        match result {
            Ok(()) => {
                self.dirty.remove(item);
                let change = match item {
                    DockItem::Panel(panel) => DockChange::PanelClosed(panel.clone()),
                    DockItem::Document(document) => DockChange::DocumentClosed(document.clone()),
                };
                self.changed.emit(&change);
                context.request_layout();
            }
            Err(error) => self.failed.emit(&error),
        }
    }

    fn float_bounds(
        &self,
        item: &DockItem,
        position: Point,
    ) -> Result<WorkspaceBounds, WorkspaceError> {
        let min = match item {
            DockItem::Panel(id) => self.meta.get(id).and_then(|meta| meta.min_size),
            DockItem::Document(_) => None,
        };
        let width = min.map_or(FLOAT_WIDTH, |size| size.width().max(FLOAT_WIDTH));
        let height = min.map_or(FLOAT_HEIGHT, |size| size.height().max(FLOAT_HEIGHT));
        let x = (position.x - width / 2.0).clamp(0.0, (self.size.width() - width).max(0.0));
        let y = (position.y - 12.0).clamp(0.0, (self.size.height() - height).max(0.0));
        WorkspaceBounds::new(x, y, width, height)
    }

    fn apply_drop(
        &mut self,
        item: DockItem,
        preview: &DropPreview,
        context: &mut EventContext<'_>,
    ) {
        let public_target = match &preview.target {
            DropTarget::Reorder { strip, .. } => self.strips[*strip]
                .items
                .first()
                .cloned()
                .map(DockTarget::Tabs),
            DropTarget::Tabs { anchor, .. } => {
                Some(DockTarget::Tabs(DockItem::Panel(anchor.clone())))
            }
            DropTarget::Split {
                anchor,
                axis,
                placement,
            } => Some(DockTarget::Split {
                anchor: DockItem::Panel(anchor.clone()),
                axis: *axis,
                placement: *placement,
            }),
            DropTarget::Float => Some(DockTarget::Float),
        };
        let result = match (&item, &preview.target) {
            (DockItem::Panel(panel), DropTarget::Reorder { strip, to }) => {
                let from = self
                    .tabs
                    .iter()
                    .find(|tab| tab.strip == *strip && tab.item == DockItem::Panel(panel.clone()));
                match (from, self.strips[*strip].items.first()) {
                    (Some(tab), Some(DockItem::Panel(anchor))) if tab.index != *to => {
                        self.layout.borrow_mut().reorder_tab(anchor, tab.index, *to)
                    }
                    _ => Ok(()),
                }
            }
            (DockItem::Document(_), DropTarget::Reorder { strip, to }) => {
                let from = self
                    .tabs
                    .iter()
                    .find(|tab| tab.strip == *strip && tab.item == item);
                match from {
                    Some(tab) if tab.index != *to => {
                        self.layout.borrow_mut().reorder_document(tab.index, *to)
                    }
                    _ => Ok(()),
                }
            }
            (DockItem::Panel(panel), DropTarget::Tabs { anchor, index }) => self
                .layout
                .borrow_mut()
                .move_to_tabs_at(anchor, panel.clone(), *index),
            (
                DockItem::Panel(panel),
                DropTarget::Split {
                    anchor,
                    axis,
                    placement,
                },
            ) => {
                self.layout
                    .borrow_mut()
                    .split_panel(anchor, panel.clone(), *axis, 0.5, *placement)
            }
            (DockItem::Panel(panel), DropTarget::Float) => self
                .float_bounds(&item, preview.rect.origin)
                .and_then(|bounds| self.layout.borrow_mut().float_panel(panel, bounds)),
            (DockItem::Document(document), DropTarget::Float) => self
                .float_bounds(&item, preview.rect.origin)
                .and_then(|bounds| self.layout.borrow_mut().float_document(document, bounds)),
            _ => Ok(()),
        };
        match result {
            Ok(()) => {
                if let Some(target) = public_target {
                    self.changed
                        .emit(&DockChange::PanelDropped { item, target });
                }
                context.request_layout();
            }
            Err(error) => self.failed.emit(&error),
        }
    }

    /// Resolves the drop preview for a dragged item at a local position.
    #[allow(clippy::too_many_lines)]
    fn resolve_drop(&self, item: &DockItem, position: Point) -> Option<DropPreview> {
        for (index, strip) in self.strips.iter().enumerate() {
            if !strip.bounds.contains(position) {
                continue;
            }
            let own = strip.items.contains(item);
            if own {
                let mut to = 0;
                let mut caret = strip.bounds.origin.x;
                for tab in self
                    .tabs
                    .iter()
                    .filter(|tab| tab.strip == index && &tab.item != item)
                {
                    if tab.bounds.origin.x + tab.bounds.size.width() / 2.0 < position.x {
                        to += 1;
                        caret = tab.bounds.right();
                    }
                }
                if strip
                    .chevron
                    .is_some_and(|chevron| chevron.contains(position))
                {
                    return None;
                }
                return Some(DropPreview {
                    target: DropTarget::Reorder { strip: index, to },
                    rect: strip.bounds,
                    caret: Some(caret),
                });
            }
            match (item, strip.kind) {
                (DockItem::Panel(_), StripKind::Panels) => {
                    let Some(DockItem::Panel(anchor)) = strip.items.first().cloned() else {
                        return None;
                    };
                    let mut index_at = 0;
                    let mut caret = strip.bounds.origin.x;
                    for tab in self.tabs.iter().filter(|tab| tab.strip == index) {
                        if tab.bounds.origin.x + tab.bounds.size.width() / 2.0 < position.x {
                            index_at += 1;
                            caret = tab.bounds.right();
                        }
                    }
                    return Some(DropPreview {
                        target: DropTarget::Tabs {
                            anchor,
                            index: index_at,
                        },
                        rect: strip.bounds,
                        caret: Some(caret),
                    });
                }
                _ => return None,
            }
        }
        for region in &self.regions {
            if !region.bounds.contains(position) {
                continue;
            }
            let DockItem::Panel(anchor) = region.anchor.clone() else {
                return None;
            };
            if matches!(item, DockItem::Document(_)) {
                return None;
            }
            let width = region.bounds.size.width().max(1.0);
            let height = region.bounds.size.height().max(1.0);
            let rx = (position.x - region.bounds.origin.x) / width;
            let ry = (position.y - region.bounds.origin.y) / height;
            let edges = [
                (rx, DockAxis::Horizontal, SplitPlacement::First),
                (1.0 - rx, DockAxis::Horizontal, SplitPlacement::Second),
                (ry, DockAxis::Vertical, SplitPlacement::First),
                (1.0 - ry, DockAxis::Vertical, SplitPlacement::Second),
            ];
            let (fraction, axis, placement) = edges
                .iter()
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .copied()
                .expect("four edges");
            if fraction < EDGE_FRACTION {
                let rect = match (axis, placement) {
                    (DockAxis::Horizontal, SplitPlacement::First) => rect(
                        region.bounds.origin.x,
                        region.bounds.origin.y,
                        region.bounds.size.width() * EDGE_FRACTION,
                        region.bounds.size.height(),
                    ),
                    (DockAxis::Horizontal, _) => rect(
                        region.bounds.right() - region.bounds.size.width() * EDGE_FRACTION,
                        region.bounds.origin.y,
                        region.bounds.size.width() * EDGE_FRACTION,
                        region.bounds.size.height(),
                    ),
                    (DockAxis::Vertical, SplitPlacement::First) => rect(
                        region.bounds.origin.x,
                        region.bounds.origin.y,
                        region.bounds.size.width(),
                        region.bounds.size.height() * EDGE_FRACTION,
                    ),
                    (DockAxis::Vertical, _) => rect(
                        region.bounds.origin.x,
                        region.bounds.bottom() - region.bounds.size.height() * EDGE_FRACTION,
                        region.bounds.size.width(),
                        region.bounds.size.height() * EDGE_FRACTION,
                    ),
                };
                return Some(DropPreview {
                    target: DropTarget::Split {
                        anchor,
                        axis,
                        placement,
                    },
                    rect,
                    caret: None,
                });
            }
            return Some(DropPreview {
                target: DropTarget::Tabs {
                    anchor,
                    index: usize::MAX,
                },
                rect: region.bounds,
                caret: None,
            });
        }
        // Outside every strip and region: float. The ghost rect is centered on
        // the pointer and clamped into the dock area.
        let width = FLOAT_WIDTH.min(self.size.width());
        let height = FLOAT_HEIGHT.min(self.size.height());
        let x = (position.x - width / 2.0).clamp(0.0, (self.size.width() - width).max(0.0));
        let y = (position.y - 12.0).clamp(0.0, (self.size.height() - height).max(0.0));
        Some(DropPreview {
            target: DropTarget::Float,
            rect: rect(x, y, width, height),
            caret: None,
        })
    }

    fn press_splitter(
        &mut self,
        index: usize,
        pointer: &drawen_core::PointerEvent,
        context: &mut EventContext<'_>,
    ) -> EventStatus {
        let splitter = self.splitters[index].clone();
        if splitter.resize_panel.is_none() || splitter.content_length <= 0.0 {
            return EventStatus::Ignored;
        }
        let now = Instant::now();
        if let Some((time, position)) = self.last_click
            && now.duration_since(time).as_millis() < DOUBLE_CLICK_MS
            && (position.x - pointer.position.x).abs() < DRAG_THRESHOLD
            && (position.y - pointer.position.y).abs() < DRAG_THRESHOLD
        {
            self.last_click = None;
            if let Some(panel) = &splitter.resize_panel {
                let result = self.layout.borrow_mut().resize_split_for_panel(panel, 0.5);
                match result {
                    Ok(()) => {
                        self.changed.emit(&DockChange::SplitterResized {
                            panel: panel.clone(),
                            ratio: 0.5,
                        });
                        context.request_layout();
                    }
                    Err(error) => self.failed.emit(&error),
                }
            }
            return EventStatus::Handled;
        }
        self.last_click = Some((now, pointer.position));
        self.drag = Drag::Splitter {
            pointer: pointer.pointer_id,
            splitter,
            last_ratio: None,
        };
        context.capture_pointer(pointer.pointer_id);
        let cursor = match self.splitters[index].axis {
            DockAxis::Horizontal => CursorIcon::EwResize,
            DockAxis::Vertical => CursorIcon::NsResize,
        };
        self.set_cursor(context, cursor);
        EventStatus::Handled
    }

    fn open_context_menu(&mut self, item: &DockItem, position: Point) {
        let mut entries = Vec::new();
        match item {
            DockItem::Panel(panel) => {
                entries.push(("Float".to_owned(), MenuAction::Float(item.clone())));
                entries.push(("Hide".to_owned(), MenuAction::Hide(panel.clone())));
                if self.closeable(item) {
                    entries.push(("Close".to_owned(), MenuAction::Close(item.clone())));
                }
                entries.push((
                    "Split Left".to_owned(),
                    MenuAction::Split {
                        panel: panel.clone(),
                        axis: DockAxis::Horizontal,
                        placement: SplitPlacement::First,
                    },
                ));
                entries.push((
                    "Split Right".to_owned(),
                    MenuAction::Split {
                        panel: panel.clone(),
                        axis: DockAxis::Horizontal,
                        placement: SplitPlacement::Second,
                    },
                ));
            }
            DockItem::Document(_) => {
                entries.push(("Float".to_owned(), MenuAction::Float(item.clone())));
                entries.push(("Close".to_owned(), MenuAction::Close(item.clone())));
            }
        }
        self.open_menu(entries, MENU_WIDTH, position);
    }

    fn open_overflow_menu(&mut self, strip: usize, position: Point) {
        let width = self
            .tabs
            .iter()
            .filter(|tab| tab.strip == strip)
            .fold(MENU_WIDTH, |widest, tab| {
                widest.max(tab.natural_width + 16.0)
            })
            .min(260.0);
        let entries = self.strips[strip]
            .items
            .iter()
            .map(|item| (self.label(item), MenuAction::Activate(item.clone())))
            .collect();
        self.open_menu(entries, width, position);
    }

    #[allow(clippy::cast_precision_loss)]
    fn open_menu(&mut self, entries: Vec<(String, MenuAction)>, width: f32, position: Point) {
        let height = entries.len() as f32 * MENU_ENTRY_HEIGHT + 8.0;
        let x = position.x.min((self.size.width() - width).max(0.0));
        let y = position.y.min((self.size.height() - height).max(0.0));
        let bounds = rect(x, y, width, height);
        let entries = entries
            .into_iter()
            .enumerate()
            .map(|(index, (label, action))| MenuEntry {
                label,
                bounds: rect(
                    x + 4.0,
                    y + 4.0 + index as f32 * MENU_ENTRY_HEIGHT,
                    width - 8.0,
                    MENU_ENTRY_HEIGHT,
                ),
                action,
            })
            .collect();
        self.menu = Some(Menu {
            bounds,
            entries,
            hover: None,
        });
        self.drag = Drag::Idle;
    }

    fn apply_menu_action(&mut self, action: MenuAction, context: &mut EventContext<'_>) {
        match action {
            MenuAction::Activate(item) => {
                self.activate(&item, context);
            }
            MenuAction::Float(item) => {
                let position = self
                    .menu
                    .as_ref()
                    .map_or(Point::ZERO, |menu| menu.bounds.origin);
                let result = self.float_bounds(&item, position).and_then(|bounds| {
                    let mut layout = self.layout.borrow_mut();
                    match &item {
                        DockItem::Panel(panel) => layout.float_panel(panel, bounds),
                        DockItem::Document(document) => layout.float_document(document, bounds),
                    }
                });
                match result {
                    Ok(()) => {
                        self.changed.emit(&DockChange::PanelDropped {
                            item,
                            target: DockTarget::Float,
                        });
                        context.request_layout();
                    }
                    Err(error) => self.failed.emit(&error),
                }
            }
            MenuAction::Hide(panel) => {
                let result = self.layout.borrow_mut().hide_panel(&panel);
                match result {
                    Ok(()) => {
                        self.changed.emit(&DockChange::PanelClosed(panel));
                        context.request_layout();
                    }
                    Err(error) => self.failed.emit(&error),
                }
            }
            MenuAction::Close(item) => self.close_item(&item, context),
            MenuAction::Split {
                panel,
                axis,
                placement,
            } => {
                // Split beside a sibling in the panel's own tab group: the
                // model splits the branch containing the anchor, and a strip
                // always holds at least two panels (single-item groups
                // normalize to plain panels).
                let strip = self.tabs.iter().find_map(|tab| match &tab.item {
                    DockItem::Panel(other) if other == &panel => Some(tab.strip),
                    _ => None,
                });
                let anchor = strip.and_then(|strip| {
                    self.tabs.iter().find_map(|tab| match &tab.item {
                        DockItem::Panel(other) if tab.strip == strip && other != &panel => {
                            Some(other.clone())
                        }
                        _ => None,
                    })
                });
                let Some(anchor) = anchor else {
                    self.failed.emit(&WorkspaceError::PanelNotFound(panel));
                    return;
                };
                let result = self.layout.borrow_mut().split_panel(
                    &anchor,
                    panel.clone(),
                    axis,
                    0.5,
                    placement,
                );
                match result {
                    Ok(()) => {
                        self.changed.emit(&DockChange::PanelDropped {
                            item: DockItem::Panel(panel),
                            target: DockTarget::Split {
                                anchor: DockItem::Panel(anchor),
                                axis,
                                placement,
                            },
                        });
                        context.request_layout();
                    }
                    Err(error) => self.failed.emit(&error),
                }
            }
        }
    }

    fn handle_menu_event(
        &mut self,
        context: &mut EventContext<'_>,
        event: &InputEvent,
    ) -> Option<EventStatus> {
        match event {
            InputEvent::PointerDown(pointer) => {
                let menu = self.menu.as_ref()?;
                let entry = menu
                    .entries
                    .iter()
                    .find(|entry| entry.bounds.contains(pointer.position))
                    .map(|entry| entry.action.clone());
                let inside = menu.bounds.contains(pointer.position);
                self.menu = None;
                if inside && let Some(action) = entry {
                    self.apply_menu_action(action, context);
                }
                context.stop_propagation();
                context.request_redraw();
                Some(EventStatus::Handled)
            }
            InputEvent::PointerMove(pointer) => {
                let menu = self.menu.as_mut()?;
                let hover = menu
                    .entries
                    .iter()
                    .position(|entry| entry.bounds.contains(pointer.position));
                if menu.hover != hover {
                    menu.hover = hover;
                    context.request_redraw();
                }
                let cursor = if hover.is_some() {
                    CursorIcon::Pointer
                } else {
                    CursorIcon::Default
                };
                self.set_cursor(context, cursor);
                context.stop_propagation();
                Some(EventStatus::Handled)
            }
            InputEvent::PointerUp(_) | InputEvent::PointerCancel(_) => {
                context.stop_propagation();
                Some(EventStatus::Handled)
            }
            InputEvent::KeyDown(key) if key.key == Key::Named(NamedKey::Escape) => {
                self.menu = None;
                context.stop_propagation();
                context.request_redraw();
                Some(EventStatus::Handled)
            }
            _ => None,
        }
    }

    #[allow(clippy::too_many_lines)]
    fn handle_drag_event(
        &mut self,
        context: &mut EventContext<'_>,
        event: &InputEvent,
    ) -> EventStatus {
        match event {
            InputEvent::PointerMove(pointer) => match self.drag.clone() {
                Drag::TabPress {
                    pointer: id,
                    item,
                    origin,
                } if id == pointer.pointer_id => {
                    let dx = pointer.position.x - origin.x;
                    let dy = pointer.position.y - origin.y;
                    if dx * dx + dy * dy > DRAG_THRESHOLD * DRAG_THRESHOLD {
                        let drop = self.resolve_drop(&item, pointer.position);
                        self.drag = Drag::Dragging {
                            pointer: id,
                            item,
                            position: pointer.position,
                            drop,
                        };
                        self.set_cursor(context, CursorIcon::Grabbing);
                        context.request_redraw();
                    }
                    EventStatus::Handled
                }
                Drag::Dragging {
                    pointer: id, item, ..
                } if id == pointer.pointer_id => {
                    let drop = self.resolve_drop(&item, pointer.position);
                    let cursor = if drop.is_some() {
                        CursorIcon::Grabbing
                    } else {
                        CursorIcon::NotAllowed
                    };
                    self.set_cursor(context, cursor);
                    if let Drag::Dragging {
                        position,
                        drop: slot,
                        ..
                    } = &mut self.drag
                    {
                        *position = pointer.position;
                        *slot = drop;
                    }
                    context.request_redraw();
                    EventStatus::Handled
                }
                Drag::Splitter {
                    pointer: id,
                    splitter,
                    ..
                } if id == pointer.pointer_id => {
                    let coordinate = match splitter.axis {
                        DockAxis::Horizontal => pointer.position.x,
                        DockAxis::Vertical => pointer.position.y,
                    };
                    let ratio = (coordinate - splitter.content_origin) / splitter.content_length;
                    if let Some(panel) = &splitter.resize_panel {
                        let result = self
                            .layout
                            .borrow_mut()
                            .resize_split_for_panel(panel, ratio);
                        match result {
                            Ok(()) => {
                                if let Drag::Splitter { last_ratio, .. } = &mut self.drag {
                                    *last_ratio = Some(ratio.clamp(0.1, 0.9));
                                }
                                context.request_layout();
                            }
                            Err(error) => self.failed.emit(&error),
                        }
                    }
                    EventStatus::Handled
                }
                _ => EventStatus::Ignored,
            },
            InputEvent::PointerUp(pointer) if pointer.button == Some(PointerButton::Primary) => {
                let drag = std::mem::replace(&mut self.drag, Drag::Idle);
                context.release_pointer(pointer.pointer_id);
                self.set_cursor(context, CursorIcon::Default);
                match drag {
                    Drag::TabPress {
                        pointer: id, item, ..
                    } if id == pointer.pointer_id => {
                        self.activate(&item, context);
                        EventStatus::Handled
                    }
                    Drag::Dragging {
                        pointer: id,
                        item,
                        drop,
                        ..
                    } if id == pointer.pointer_id => {
                        if let Some(preview) = drop {
                            self.apply_drop(item, &preview, context);
                        }
                        context.request_redraw();
                        EventStatus::Handled
                    }
                    Drag::Splitter {
                        pointer: id,
                        splitter,
                        last_ratio,
                    } if id == pointer.pointer_id => {
                        if let (Some(panel), Some(ratio)) = (splitter.resize_panel, last_ratio) {
                            self.changed
                                .emit(&DockChange::SplitterResized { panel, ratio });
                        }
                        EventStatus::Handled
                    }
                    _ => EventStatus::Ignored,
                }
            }
            InputEvent::PointerCancel(pointer) => {
                let drag = std::mem::replace(&mut self.drag, Drag::Idle);
                let matches = match &drag {
                    Drag::TabPress { pointer: id, .. }
                    | Drag::Dragging { pointer: id, .. }
                    | Drag::Splitter { pointer: id, .. } => *id == pointer.pointer_id,
                    Drag::Idle => false,
                };
                if matches {
                    context.release_pointer(pointer.pointer_id);
                    context.request_redraw();
                    EventStatus::Handled
                } else {
                    self.drag = drag;
                    EventStatus::Ignored
                }
            }
            InputEvent::KeyDown(key) if key.key == Key::Named(NamedKey::Escape) => {
                let pointer = match &self.drag {
                    Drag::TabPress { pointer, .. }
                    | Drag::Dragging { pointer, .. }
                    | Drag::Splitter { pointer, .. } => Some(*pointer),
                    Drag::Idle => None,
                };
                if let Some(pointer) = pointer {
                    self.drag = Drag::Idle;
                    context.release_pointer(pointer);
                    context.request_redraw();
                    EventStatus::Handled
                } else {
                    EventStatus::Ignored
                }
            }
            _ => EventStatus::Ignored,
        }
    }

    fn update_hover(&mut self, context: &mut EventContext<'_>, position: Point) -> EventStatus {
        let tab = self.tab_at(position);
        let splitter = self.splitter_at(position);
        let chevron = self.strips.iter().position(|strip| {
            strip
                .chevron
                .is_some_and(|chevron| chevron.contains(position))
        });
        let mut status = EventStatus::Ignored;
        if self.hovered_tab != tab {
            if let Some(old) = self.hovered_tab {
                context.request_redraw_in(self.tabs[old].bounds);
            }
            if let Some(new) = tab {
                context.request_redraw_in(self.tabs[new].bounds);
            }
            self.hovered_tab = tab;
            status = EventStatus::Handled;
        }
        if self.hovered_splitter != splitter {
            if let Some(old) = self.hovered_splitter {
                context.request_redraw_in(self.splitters[old].hit);
            }
            if let Some(new) = splitter {
                context.request_redraw_in(self.splitters[new].hit);
            }
            self.hovered_splitter = splitter;
            status = EventStatus::Handled;
        }
        if self.hovered_chevron != chevron {
            if let Some(old) = self.hovered_chevron
                && let Some(chevron) = self.strips[old].chevron
            {
                context.request_redraw_in(chevron);
            }
            if let Some(new) = chevron
                && let Some(chevron) = self.strips[new].chevron
            {
                context.request_redraw_in(chevron);
            }
            self.hovered_chevron = chevron;
            status = EventStatus::Handled;
        }
        let cursor = if let Some(index) = splitter {
            match self.splitters[index].axis {
                DockAxis::Horizontal => CursorIcon::EwResize,
                DockAxis::Vertical => CursorIcon::NsResize,
            }
        } else if chevron.is_some() || self.close_hit(position).is_some() {
            CursorIcon::Pointer
        } else {
            CursorIcon::Default
        };
        self.set_cursor(context, cursor);
        status
    }

    fn keyboard_strip(&self) -> Option<usize> {
        self.keyboard_strip
            .filter(|index| *index < self.strips.len())
            .or_else(|| {
                self.strips.iter().enumerate().find_map(|(index, _)| {
                    self.tabs
                        .iter()
                        .any(|tab| tab.strip == index && self.item_active(&tab.item))
                        .then_some(index)
                })
            })
            .or_else(|| (!self.strips.is_empty()).then_some(0))
    }

    fn step_tab(&mut self, offset: isize, wrap: bool, context: &mut EventContext<'_>) -> bool {
        let Some(strip) = self.keyboard_strip() else {
            return false;
        };
        let tabs: Vec<usize> = self
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, tab)| tab.strip == strip)
            .map(|(index, _)| index)
            .collect();
        if tabs.is_empty() {
            return false;
        }
        let current = tabs
            .iter()
            .position(|index| self.item_active(&self.tabs[*index].item))
            .unwrap_or(0);
        let count = tabs.len();
        let next = if wrap {
            (current.cast_signed() + offset)
                .rem_euclid(count.cast_signed())
                .cast_unsigned()
        } else {
            (current.cast_signed() + offset)
                .clamp(0, count.cast_signed() - 1)
                .cast_unsigned()
        };
        let item = self.tabs[tabs[next]].item.clone();
        self.keyboard_strip = Some(strip);
        self.activate(&item, context)
    }
}

impl Widget for DockArea {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.revision);
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let size = available_size(constraints);
        self.size = size;
        let style = context.style();
        let environment = context.environment();
        let font = environment.font_for(&style);
        let font_size = font.pixel_size(environment.logical_dpi());
        let tab_height = tab_strip::tab_height(font_size).min(size.height());
        let root = self.layout.borrow().root().clone();
        self.item_bounds.clear();
        self.item_bounds.resize(self.items.len(), None);
        self.missing.clear();
        self.splitters.clear();
        self.strips.clear();
        self.tabs.clear();
        self.regions.clear();
        let area = Rect::new(Point::ZERO, size);
        self.project_node(&root, area, environment, &font, tab_height);
        if let Drag::Dragging { item, position, .. } = self.drag.clone() {
            let drop = self.resolve_drop(&item, position);
            if let Drag::Dragging { drop: slot, .. } = &mut self.drag {
                *slot = drop;
            }
        }

        let mut children = Vec::with_capacity(context.child_count());
        for index in 0..context.child_count() {
            let bounds = self.item_bounds.get(index).copied().flatten();
            let child_constraints = bounds.map_or(Constraints::ZERO, |rect| {
                Constraints::tight(rect.size).expect("projected dock bounds are finite")
            });
            let (id, _) = context
                .layout_child(index, child_constraints)
                .expect("runtime child index is valid");
            let origin = bounds.map_or(Point::ZERO, |rect| rect.origin);
            children.push(ChildLayout::with_visibility(id, origin, bounds.is_some()));
        }

        LayoutResult::with_children(size, children)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("dock-area")
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.paint_styled(context, environment, bounds, &DssStyle::default());
    }

    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        let theme = environment.theme();
        let radius = style.corner_radius_or(0.0);
        let background = style.background_or(theme.surface());
        if !crate::glass::try_paint_glass_panel(context, bounds, radius, background, theme) {
            if radius == CornerRadii::ZERO {
                context.fill_rect(bounds, background);
            } else {
                context.fill_rounded_rect(bounds, radius, background);
            }
        }
        if let Some(border) = style.border {
            if radius == CornerRadii::ZERO {
                context.stroke_rect(bounds, border.width, border.color);
            } else {
                context.stroke_rounded_rect(
                    bounds,
                    crate::glass::glass_corners(radius, theme),
                    border.width,
                    border.color,
                );
            }
        }
        self.paint_splitters(context, environment, bounds, style);
        self.paint_tabs(context, environment, bounds, style);
        self.paint_missing(context, environment, bounds, style);
        if matches!(self.layout.borrow().root(), LayoutNode::Empty) {
            let font = environment.font_for(style);
            let text = environment.text_shaper().layout(
                "Drag a panel here",
                &tab_strip::label_style(font, theme.muted_foreground(), false),
                None,
            );
            let text_size = text.size();
            context.draw_text(
                text,
                Point::new(
                    bounds.origin.x + (bounds.size.width() - text_size.width()) / 2.0,
                    bounds.origin.y + (bounds.size.height() - text_size.height()) / 2.0,
                ),
            );
        }
    }

    fn paints_floating(&self) -> bool {
        true
    }

    #[allow(clippy::too_many_lines)]
    fn paint_floating(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
    ) {
        let theme = environment.theme();
        if let Some(menu) = &self.menu {
            let menu_bounds = offset_rect(menu.bounds, bounds.origin);
            if !crate::glass::try_paint_glass_floating(
                context,
                menu_bounds,
                6.0,
                theme.raised_surface(),
                8.0,
                theme,
            ) {
                context.draw_elevation(menu_bounds, 6.0, 8.0, theme.shadow());
                context.fill_rounded_rect(menu_bounds, 6.0, theme.raised_surface());
            }
            context.stroke_rounded_rect(
                menu_bounds,
                crate::glass::glass_corners(6.0, theme),
                1.0,
                theme.border(),
            );
            let font = environment.font_for(&DssStyle::default());
            for (index, entry) in menu.entries.iter().enumerate() {
                let entry_bounds = offset_rect(entry.bounds, bounds.origin);
                if menu.hover == Some(index) {
                    context.fill_rounded_rect(entry_bounds, 4.0, theme.control_hover_background());
                }
                let text = self.cache.borrow_mut().get(
                    environment,
                    &entry.label,
                    &font,
                    theme.foreground(),
                    Some(entry_bounds.size.width() - 16.0),
                    true,
                );
                context.draw_text(
                    text,
                    Point::new(entry_bounds.origin.x + 8.0, entry_bounds.origin.y + 4.0),
                );
            }
        }
        if let Drag::Dragging {
            item,
            position,
            drop,
            ..
        } = &self.drag
        {
            let preview_color = theme.dock_drop_preview();
            if let Some(preview) = drop {
                let rect = offset_rect(preview.rect, bounds.origin);
                if matches!(preview.target, DropTarget::Float) {
                    if !crate::glass::try_paint_glass_floating(
                        context,
                        rect,
                        6.0,
                        theme.raised_surface(),
                        8.0,
                        theme,
                    ) {
                        context.fill_rounded_rect(
                            rect,
                            6.0,
                            theme.raised_surface().with_alpha(0.9),
                        );
                    }
                    context.stroke_rounded_rect(
                        rect,
                        crate::glass::glass_corners(6.0, theme),
                        1.0,
                        theme.accent(),
                    );
                } else {
                    context.fill_rect(rect, preview_color);
                    if let Some(caret) = preview.caret {
                        context
                            .fill_rect(rect_offset_x(caret, bounds.origin, rect), theme.accent());
                    }
                }
            }
            // Drag ghost: a small tab-shaped label following the pointer.
            let font = environment.font_for(&DssStyle::default());
            let label = self.label(item);
            let text = self.cache.borrow_mut().get(
                environment,
                &label,
                &font,
                theme.foreground(),
                Some(TAB_MAX_WIDTH - 20.0),
                true,
            );
            let ghost_width = (text.size().width() + 20.0).min(TAB_MAX_WIDTH);
            let ghost = rect(
                position.x + 12.0 + bounds.origin.x,
                position.y + 12.0 + bounds.origin.y,
                ghost_width,
                24.0,
            );
            if !crate::glass::try_paint_glass_floating(
                context,
                ghost,
                4.0,
                theme.raised_surface(),
                6.0,
                theme,
            ) {
                context.fill_rounded_rect(ghost, 4.0, theme.raised_surface().with_alpha(0.92));
            }
            context.stroke_rounded_rect(
                ghost,
                crate::glass::glass_corners(4.0, theme),
                1.0,
                theme.border(),
            );
            context.draw_text(
                text,
                Point::new(ghost.origin.x + 10.0, ghost.origin.y + 4.0),
            );
        }
    }

    #[allow(clippy::too_many_lines)]
    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        let phase = context.phase();
        // An open menu intercepts pointers before any panel child sees them.
        // Capture covers descendant targets; Target covers the dock area itself.
        if self.menu.is_some()
            && matches!(phase, EventPhase::Capture | EventPhase::Target)
            && let Some(status) = self.handle_menu_event(context, event)
        {
            return status;
        }
        if !matches!(self.drag, Drag::Idle) && phase == EventPhase::Target {
            return self.handle_drag_event(context, event);
        }
        // The splitter hit zone extends a few pixels over panel edges; claim
        // those presses in Capture so content children cannot swallow them.
        if phase == EventPhase::Capture {
            if let InputEvent::PointerDown(pointer) = event
                && pointer.button == Some(PointerButton::Primary)
                && self.menu.is_none()
                && matches!(self.drag, Drag::Idle)
                && let Some(index) = self.splitter_at(pointer.position)
            {
                let status = self.press_splitter(index, pointer, context);
                if status.is_handled() {
                    context.stop_propagation();
                }
                return status;
            }
            return EventStatus::Ignored;
        }
        if phase != EventPhase::Target {
            return EventStatus::Ignored;
        }

        match event {
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                for missing in &self.missing {
                    if let Some(restore) = missing.restore
                        && restore.contains(pointer.position)
                    {
                        self.restore_requested.emit(&missing.item);
                        return EventStatus::Handled;
                    }
                }
                if let Some(index) = self.close_hit(pointer.position) {
                    let item = self.tabs[index].item.clone();
                    self.close_item(&item, context);
                    return EventStatus::Handled;
                }
                if let Some(index) = self.strips.iter().position(|strip| {
                    strip
                        .chevron
                        .is_some_and(|chevron| chevron.contains(pointer.position))
                }) {
                    self.open_overflow_menu(index, pointer.position);
                    context.request_redraw();
                    return EventStatus::Handled;
                }
                if let Some(index) = self.tab_at(pointer.position) {
                    let tab = &self.tabs[index];
                    context.request_focus();
                    context.capture_pointer(pointer.pointer_id);
                    self.keyboard_strip = Some(tab.strip);
                    self.drag = Drag::TabPress {
                        pointer: pointer.pointer_id,
                        item: tab.item.clone(),
                        origin: pointer.position,
                    };
                    return EventStatus::Handled;
                }
                if let Some(index) = self.splitter_at(pointer.position) {
                    return self.press_splitter(index, pointer, context);
                }
                EventStatus::Ignored
            }
            InputEvent::PointerDown(pointer)
                if pointer.button == Some(PointerButton::Secondary) =>
            {
                if let Some(index) = self.tab_at(pointer.position) {
                    let item = self.tabs[index].item.clone();
                    self.open_context_menu(&item, pointer.position);
                    context.request_redraw();
                    return EventStatus::Handled;
                }
                EventStatus::Ignored
            }
            InputEvent::PointerMove(pointer) => self.update_hover(context, pointer.position),
            InputEvent::PointerLeave(_) => {
                let status = self.update_hover(context, Point::new(f32::INFINITY, f32::INFINITY));
                self.set_cursor(context, CursorIcon::Default);
                status
            }
            InputEvent::Wheel(wheel) => {
                let delta = match wheel.delta {
                    WheelDelta::Pixels(point) => point.y + point.x,
                    WheelDelta::Lines(point) => (point.y + point.x) * 24.0,
                };
                for index in 0..self.strips.len() {
                    let (max_scroll, bounds, current) = {
                        let strip = &self.strips[index];
                        (strip.max_scroll, strip.bounds, strip.scroll)
                    };
                    if max_scroll > 0.0 && bounds.contains(wheel.position) {
                        let scroll = (current + delta).clamp(0.0, max_scroll);
                        #[allow(clippy::float_cmp)] // equal-write dedup, not geometry
                        if scroll != current {
                            self.strips[index].scroll = scroll;
                            context.request_redraw_in(bounds);
                        }
                        return EventStatus::Handled;
                    }
                }
                EventStatus::Ignored
            }
            InputEvent::KeyDown(key) => self.handle_key(key, context),
            _ => EventStatus::Ignored,
        }
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn accessibility(&self) -> Accessibility {
        let mut accessibility = Accessibility::new(AccessibilityRole::TabList)
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(
                AccessibilityActions::FOCUS
                    | AccessibilityActions::SET_VALUE
                    | AccessibilityActions::INCREMENT
                    | AccessibilityActions::DECREMENT,
            );
        if let Some(strip) = self.keyboard_strip()
            && let Some(tab) = self
                .tabs
                .iter()
                .find(|tab| tab.strip == strip && tab.active)
        {
            accessibility = accessibility.with_value(self.label(&tab.item));
        }
        accessibility
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        match action {
            AccessibilityAction::SetValue(value) => {
                let item = self
                    .tabs
                    .iter()
                    .find_map(|tab| (self.label(&tab.item) == *value).then(|| tab.item.clone()));
                let Some(item) = item else {
                    return false;
                };
                if self.item_active(&item) {
                    return true;
                }
                let result = match &item {
                    DockItem::Panel(panel) => self.layout.borrow_mut().activate_panel(panel),
                    DockItem::Document(document) => {
                        self.layout.borrow_mut().activate_document(document)
                    }
                };
                match result {
                    Ok(()) => {
                        self.changed.emit(&DockChange::TabActivated(item));
                        self.bump_revision();
                        true
                    }
                    Err(error) => {
                        self.failed.emit(&error);
                        false
                    }
                }
            }
            AccessibilityAction::Increment => self.accessibility_step(1),
            AccessibilityAction::Decrement => self.accessibility_step(-1),
            _ => false,
        }
    }
}

impl DockArea {
    fn handle_key(
        &mut self,
        key: &drawen_core::KeyEvent,
        context: &mut EventContext<'_>,
    ) -> EventStatus {
        let control = key.modifiers.contains(Modifiers::CONTROL);
        match &key.key {
            Key::Named(NamedKey::Tab) if control => {
                let offset = if key.modifiers.contains(Modifiers::SHIFT) {
                    -1
                } else {
                    1
                };
                if self.step_tab(offset, true, context) {
                    EventStatus::Handled
                } else {
                    EventStatus::Ignored
                }
            }
            Key::Named(NamedKey::ArrowRight) if !control => {
                if self.step_tab(1, false, context) {
                    EventStatus::Handled
                } else {
                    EventStatus::Ignored
                }
            }
            Key::Named(NamedKey::ArrowLeft) if !control => {
                if self.step_tab(-1, false, context) {
                    EventStatus::Handled
                } else {
                    EventStatus::Ignored
                }
            }
            Key::Character(character) if control && character.eq_ignore_ascii_case("w") => {
                let Some(strip) = self.keyboard_strip() else {
                    return EventStatus::Ignored;
                };
                let active = self
                    .tabs
                    .iter()
                    .find(|tab| tab.strip == strip && self.item_active(&tab.item));
                if let Some(tab) = active
                    && matches!(tab.item, DockItem::Document(_))
                {
                    let item = tab.item.clone();
                    self.close_item(&item, context);
                    return EventStatus::Handled;
                }
                EventStatus::Ignored
            }
            _ => EventStatus::Ignored,
        }
    }

    fn accessibility_step(&mut self, offset: isize) -> bool {
        let Some(strip) = self.keyboard_strip() else {
            return false;
        };
        let tabs: Vec<usize> = self
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, tab)| tab.strip == strip)
            .map(|(index, _)| index)
            .collect();
        if tabs.is_empty() {
            return false;
        }
        let current = tabs
            .iter()
            .position(|index| self.item_active(&self.tabs[*index].item))
            .unwrap_or(0);
        let next = (current.cast_signed() + offset)
            .clamp(0, tabs.len().cast_signed() - 1)
            .cast_unsigned();
        let item = self.tabs[tabs[next]].item.clone();
        if self.item_active(&item) {
            return true;
        }
        let result = match &item {
            DockItem::Panel(panel) => self.layout.borrow_mut().activate_panel(panel),
            DockItem::Document(document) => self.layout.borrow_mut().activate_document(document),
        };
        match result {
            Ok(()) => {
                self.changed.emit(&DockChange::TabActivated(item));
                self.bump_revision();
                true
            }
            Err(error) => {
                self.failed.emit(&error);
                false
            }
        }
    }

    fn paint_splitters(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        _style: &DssStyle,
    ) {
        let theme = environment.theme();
        for (index, splitter) in self.splitters.iter().enumerate() {
            let dragging = matches!(&self.drag, Drag::Splitter { splitter: active, .. } if active.bounds == splitter.bounds);
            let hot = self.hovered_splitter == Some(index) || dragging;
            let color = if hot {
                theme.dock_splitter_hover()
            } else {
                theme.dock_splitter()
            };
            let band = offset_rect(splitter.bounds, bounds.origin);
            let line = match splitter.axis {
                DockAxis::Horizontal => rect(
                    band.origin.x + (band.size.width() - 1.0) / 2.0,
                    band.origin.y,
                    1.0,
                    band.size.height(),
                ),
                DockAxis::Vertical => rect(
                    band.origin.x,
                    band.origin.y + (band.size.height() - 1.0) / 2.0,
                    band.size.width(),
                    1.0,
                ),
            };
            context.fill_rect(line, color);
            // Grip dots centered on the line.
            let center = Point::new(
                band.origin.x + band.size.width() / 2.0,
                band.origin.y + band.size.height() / 2.0,
            );
            for offset in [-5.0_f32, 0.0, 5.0] {
                let dot = match splitter.axis {
                    DockAxis::Horizontal => rect(center.x - 1.0, center.y + offset - 1.0, 2.0, 2.0),
                    DockAxis::Vertical => rect(center.x + offset - 1.0, center.y - 1.0, 2.0, 2.0),
                };
                context.fill_rounded_rect(dot, 1.0, color);
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    fn paint_tabs(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        let theme = environment.theme();
        let foreground = style.foreground_or(theme.foreground());
        let muted = theme.muted_foreground();
        let accent = style.accent_or(theme.accent());
        let font = environment.font_for(style);
        for (strip_index, strip) in self.strips.iter().enumerate() {
            let strip_bounds = offset_rect(strip.bounds, bounds.origin);
            context.with_clip(strip_bounds, |context| {
                let strip_tabs: Vec<&Tab> = self
                    .tabs
                    .iter()
                    .filter(|tab| tab.strip == strip_index)
                    .collect();
                for (position, tab) in strip_tabs.iter().enumerate() {
                    let tab_bounds = offset_rect(tab.bounds, bounds.origin);
                    let hovered = self
                        .hovered_tab
                        .is_some_and(|index| self.tabs[index].bounds == tab.bounds);
                    // Separator between adjacent inactive tabs.
                    let next_active = strip_tabs.get(position + 1).is_some_and(|next| next.active);
                    if !tab.active && !next_active && position + 1 < strip_tabs.len() {
                        let height = tab_bounds.size.height() * 0.5;
                        context.fill_rect(
                            rect(
                                tab_bounds.right() - 1.0,
                                tab_bounds.origin.y + (tab_bounds.size.height() - height) / 2.0,
                                1.0,
                                height,
                            ),
                            theme.border(),
                        );
                    }
                    if tab.active {
                        if !crate::glass::try_paint_glass_control(
                            context,
                            tab_bounds,
                            6.0,
                            theme.raised_surface(),
                            theme,
                        ) {
                            context.fill_rounded_rect(tab_bounds, 6.0, theme.raised_surface());
                            context.fill_rect(
                                rect(
                                    tab_bounds.origin.x,
                                    tab_bounds.origin.y + 6.0,
                                    tab_bounds.size.width(),
                                    (tab_bounds.size.height() - 6.0).max(0.0),
                                ),
                                theme.raised_surface(),
                            );
                        }
                    } else if hovered {
                        context.fill_rect(tab_bounds, theme.dock_tab_hover());
                    }
                    let mut text_x = tab_bounds.origin.x + tab_strip::HORIZONTAL_PADDING;
                    let mut inner_width =
                        tab_bounds.size.width() - tab_strip::HORIZONTAL_PADDING * 2.0;
                    if let DockItem::Panel(panel) = &tab.item
                        && let Some(icon) = self.meta.get(panel).and_then(|meta| meta.icon.clone())
                    {
                        let icon_rect = rect(
                            text_x,
                            tab_bounds.origin.y + (tab_bounds.size.height() - 16.0) / 2.0,
                            16.0,
                            16.0,
                        );
                        context.draw_image(icon, icon_rect);
                        text_x += 20.0;
                        inner_width -= 20.0;
                    }
                    let closeable = self.closeable(&tab.item);
                    if closeable {
                        inner_width -= CLOSE_SIZE + 4.0;
                    }
                    let label = self.label(&tab.item);
                    let text = self.cache.borrow_mut().get(
                        environment,
                        &label,
                        &font,
                        if tab.active { foreground } else { muted },
                        Some(inner_width.max(0.0)),
                        true,
                    );
                    context.draw_text(
                        text,
                        Point::new(
                            text_x,
                            tab_bounds.origin.y + tab_strip::VERTICAL_TEXT_OFFSET,
                        ),
                    );
                    if closeable {
                        let close = offset_rect(tab.close, bounds.origin);
                        let show_close = tab.active || hovered;
                        if self.dirty.contains(&tab.item) && !show_close {
                            context.fill_rounded_rect(
                                rect(
                                    close.origin.x + CLOSE_SIZE / 2.0 - 3.0,
                                    close.origin.y + CLOSE_SIZE / 2.0 - 3.0,
                                    6.0,
                                    6.0,
                                ),
                                3.0,
                                muted,
                            );
                        } else if show_close {
                            let cross = self.cache.borrow_mut().get(
                                environment,
                                "×",
                                &font,
                                if hovered { foreground } else { muted },
                                None,
                                false,
                            );
                            let cross_size = cross.size();
                            context.draw_text(
                                cross,
                                Point::new(
                                    close.origin.x + (CLOSE_SIZE - cross_size.width()) / 2.0,
                                    close.origin.y + (CLOSE_SIZE - cross_size.height()) / 2.0,
                                ),
                            );
                        }
                    }
                    if tab.active {
                        tab_strip::paint_underline(context, tab_bounds, accent);
                    }
                }
            });
            if let Some(chevron) = strip.chevron {
                let chevron = offset_rect(chevron, bounds.origin);
                if self.hovered_chevron == Some(strip_index) {
                    context.fill_rect(chevron, theme.control_hover_background());
                }
                // Vertical ellipsis: three dots, no font glyph dependency.
                let center_x = chevron.origin.x + chevron.size.width() / 2.0;
                let center_y = chevron.origin.y + chevron.size.height() / 2.0;
                for offset in [-5.0_f32, 0.0, 5.0] {
                    context.fill_rounded_rect(
                        rect(center_x - 1.0, center_y + offset - 1.0, 2.0, 2.0),
                        1.0,
                        muted,
                    );
                }
            }
        }
    }

    fn paint_missing(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        let theme = environment.theme();
        let font = environment.font_for(style);
        for missing in &self.missing {
            let area = offset_rect(missing.bounds, bounds.origin);
            let tint = theme.dock_missing();
            context.fill_rect(area, tint.with_alpha(0.12));
            context.stroke_rect(area, 1.0, tint.with_alpha(0.6));
            let kind = match missing.item {
                DockItem::Panel(_) => "Panel",
                DockItem::Document(_) => "Document",
            };
            let message = format!("{kind} {} missing", self.label(&missing.item));
            let text = environment.text_shaper().layout(
                &message,
                &tab_strip::label_style(font.clone(), tint, false),
                Some((area.size.width() - 20.0).max(0.0)),
            );
            context.draw_text(text, Point::new(area.origin.x + 10.0, area.origin.y + 8.0));
            if let Some(restore) = missing.restore {
                let button = offset_rect(restore, bounds.origin);
                context.fill_rounded_rect(button, 4.0, theme.control_background());
                context.stroke_rounded_rect(button, 4.0, 1.0, theme.border());
                let label = environment.text_shaper().layout(
                    "Restore",
                    &tab_strip::label_style(font.clone(), theme.foreground(), false),
                    None,
                );
                context.draw_text(
                    label,
                    Point::new(button.origin.x + 8.0, button.origin.y + 4.0),
                );
            }
        }
    }

    fn project_node(
        &mut self,
        node: &LayoutNode,
        bounds: Rect,
        environment: &UiEnvironment,
        font: &Font,
        tab_height: f32,
    ) {
        match node {
            LayoutNode::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let (first_bounds, splitter, second_bounds) = split_bounds(bounds, *axis, *ratio);
                let (content_origin, content_length) = match axis {
                    DockAxis::Horizontal => (
                        bounds.origin.x,
                        (bounds.size.width() - splitter.size.width()).max(0.0),
                    ),
                    DockAxis::Vertical => (
                        bounds.origin.y,
                        (bounds.size.height() - splitter.size.height()).max(0.0),
                    ),
                };
                let hit = match axis {
                    DockAxis::Horizontal => rect(
                        splitter.origin.x - SPLITTER_HIT_EXTENT,
                        splitter.origin.y,
                        splitter.size.width() + SPLITTER_HIT_EXTENT * 2.0,
                        splitter.size.height(),
                    ),
                    DockAxis::Vertical => rect(
                        splitter.origin.x,
                        splitter.origin.y - SPLITTER_HIT_EXTENT,
                        splitter.size.width(),
                        splitter.size.height() + SPLITTER_HIT_EXTENT * 2.0,
                    ),
                };
                self.splitters.push(Splitter {
                    bounds: splitter,
                    hit,
                    resize_panel: first_panel(first).or_else(|| first_panel(second)),
                    axis: *axis,
                    content_origin,
                    content_length,
                });
                self.project_node(first, first_bounds, environment, font, tab_height);
                self.project_node(second, second_bounds, environment, font, tab_height);
            }
            LayoutNode::Tabs { items, active } => {
                let dock_items: Vec<DockItem> =
                    items.iter().cloned().map(DockItem::Panel).collect();
                let active_item = active.as_ref().map(|panel| DockItem::Panel(panel.clone()));
                self.project_tabs(
                    &dock_items,
                    active_item,
                    StripKind::Panels,
                    bounds,
                    environment,
                    font,
                    tab_height,
                );
            }
            LayoutNode::Panel { id } => {
                let item = DockItem::Panel(id.clone());
                self.regions.push(Region {
                    bounds,
                    anchor: item.clone(),
                });
                self.project_item(&item, bounds);
            }
            LayoutNode::Documents {
                items,
                active,
                presentation,
            } => {
                if *presentation == drawen_workspace::DocumentPresentation::Freeform {
                    // Freeform documents are presented by the FloatingHost.
                    return;
                }
                let dock_items: Vec<DockItem> =
                    items.iter().cloned().map(DockItem::Document).collect();
                let active_item = active
                    .as_ref()
                    .map(|document| DockItem::Document(document.clone()));
                self.project_tabs(
                    &dock_items,
                    active_item,
                    StripKind::Documents,
                    bounds,
                    environment,
                    font,
                    tab_height,
                );
            }
            LayoutNode::Empty => {}
        }
    }

    #[allow(clippy::too_many_arguments, clippy::cast_precision_loss)]
    fn project_tabs(
        &mut self,
        items: &[DockItem],
        active: Option<DockItem>,
        kind: StripKind,
        bounds: Rect,
        environment: &UiEnvironment,
        font: &Font,
        tab_height: f32,
    ) {
        if items.is_empty() {
            return;
        }
        let strip_height = bounds.size.height().min(tab_height);
        let strip_bounds = rect(
            bounds.origin.x,
            bounds.origin.y,
            bounds.size.width(),
            strip_height,
        );
        let strip_index = self.strips.len();
        let foreground = environment.theme().foreground();
        let naturals: Vec<f32> = items
            .iter()
            .map(|item| {
                let label = self.label(item);
                let text =
                    self.cache
                        .borrow_mut()
                        .get(environment, &label, font, foreground, None, false);
                let mut width = text.size().width() + tab_strip::HORIZONTAL_PADDING * 2.0;
                if let DockItem::Panel(panel) = item
                    && self.meta.get(panel).is_some_and(|meta| meta.icon.is_some())
                {
                    width += 20.0;
                }
                if self.closeable(item) {
                    width += CLOSE_SIZE + 4.0;
                }
                width.clamp(TAB_MIN_WIDTH, TAB_MAX_WIDTH)
            })
            .collect();
        let count = items.len();
        let overflow = TAB_MIN_WIDTH * count as f32 > bounds.size.width();
        let available = if overflow {
            (bounds.size.width() - CHEVRON_WIDTH).max(0.0)
        } else {
            bounds.size.width()
        };
        let widths = tab_strip::distribute_widths(&naturals, available, TAB_MIN_WIDTH);
        let content_width: f32 = widths.iter().sum();
        let max_scroll = (content_width - available).max(0.0);
        let scroll = 0.0_f32.clamp(0.0, max_scroll);
        let chevron = overflow.then(|| {
            rect(
                bounds.origin.x + bounds.size.width() - CHEVRON_WIDTH,
                bounds.origin.y,
                CHEVRON_WIDTH,
                strip_height,
            )
        });
        self.strips.push(Strip {
            bounds: strip_bounds,
            kind,
            items: items.to_vec(),
            scroll,
            max_scroll,
            chevron,
        });
        let mut x = bounds.origin.x - scroll;
        for (index, (item, width)) in items.iter().zip(&widths).enumerate() {
            let tab_bounds = rect(x, bounds.origin.y, *width, strip_height);
            let close = rect(
                tab_bounds.right() - CLOSE_SIZE - 4.0,
                tab_bounds.origin.y + (strip_height - CLOSE_SIZE) / 2.0,
                CLOSE_SIZE,
                CLOSE_SIZE,
            );
            self.tabs.push(Tab {
                bounds: tab_bounds,
                close,
                item: item.clone(),
                active: active.as_ref() == Some(item),
                strip: strip_index,
                index,
                natural_width: naturals[index],
            });
            x += width;
        }
        let body = rect(
            bounds.origin.x,
            bounds.origin.y + strip_height,
            bounds.size.width(),
            (bounds.size.height() - strip_height).max(0.0),
        );
        if let Some(active) = active {
            self.regions.push(Region {
                bounds: body,
                anchor: active.clone(),
            });
            self.project_item(&active, body);
        }
    }

    fn project_item(&mut self, item: &DockItem, bounds: Rect) {
        if let Some(index) = self.items.iter().position(|candidate| candidate == item) {
            self.item_bounds[index] = Some(bounds);
        } else {
            let restore = (bounds.size.height() >= 64.0 && bounds.size.width() >= 96.0)
                .then(|| rect(bounds.origin.x + 10.0, bounds.origin.y + 32.0, 76.0, 24.0));
            self.missing.push(Missing {
                bounds,
                item: item.clone(),
                restore,
            });
        }
    }
}

fn rect_offset_x(caret: f32, origin: Point, strip: Rect) -> Rect {
    rect(
        caret + origin.x - 1.0,
        strip.origin.y,
        2.0,
        strip.size.height(),
    )
}

fn available_size(constraints: Constraints) -> Size {
    let max = constraints.max();
    let min = constraints.min();
    let width = if max.width().is_finite() {
        max.width()
    } else {
        min.width()
    };
    let height = if max.height().is_finite() {
        max.height()
    } else {
        min.height()
    };
    constraints.constrain(Size::new(width, height).expect("constraint extents are valid"))
}

fn first_panel(node: &LayoutNode) -> Option<PanelId> {
    match node {
        LayoutNode::Split { first, second, .. } => {
            first_panel(first).or_else(|| first_panel(second))
        }
        LayoutNode::Tabs { items, .. } => items.first().cloned(),
        LayoutNode::Panel { id } => Some(id.clone()),
        LayoutNode::Documents { .. } | LayoutNode::Empty => None,
    }
}

fn split_bounds(bounds: Rect, axis: DockAxis, ratio: f32) -> (Rect, Rect, Rect) {
    let length = match axis {
        DockAxis::Horizontal => bounds.size.width(),
        DockAxis::Vertical => bounds.size.height(),
    };
    let splitter_length = length.min(SPLITTER_THICKNESS);
    let content_length = (length - splitter_length).max(0.0);
    let first_length = content_length * ratio;
    let second_length = content_length - first_length;
    match axis {
        DockAxis::Horizontal => {
            let first = rect(
                bounds.origin.x,
                bounds.origin.y,
                first_length,
                bounds.size.height(),
            );
            let splitter = rect(
                bounds.origin.x + first_length,
                bounds.origin.y,
                splitter_length,
                bounds.size.height(),
            );
            let second = rect(
                splitter.right(),
                bounds.origin.y,
                second_length,
                bounds.size.height(),
            );
            (first, splitter, second)
        }
        DockAxis::Vertical => {
            let first = rect(
                bounds.origin.x,
                bounds.origin.y,
                bounds.size.width(),
                first_length,
            );
            let splitter = rect(
                bounds.origin.x,
                bounds.origin.y + first_length,
                bounds.size.width(),
                splitter_length,
            );
            let second = rect(
                bounds.origin.x,
                splitter.bottom(),
                bounds.size.width(),
                second_length,
            );
            (first, splitter, second)
        }
    }
}

fn offset_rect(rect: Rect, offset: Point) -> Rect {
    Rect::new(
        Point::new(rect.origin.x + offset.x, rect.origin.y + offset.y),
        rect.size,
    )
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect::new(
        Point::new(x, y),
        Size::new(width, height).expect("projected dock rectangle extents are non-negative"),
    )
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };

    use drawen_core::{
        Color, Constraints, CursorIcon, InputEvent, Key, KeyCode, KeyEvent, Modifiers, NamedKey,
        Point, PointerButton, PointerButtons, PointerEvent, PointerId, Rect, Size,
    };
    use drawen_render::{DisplayCommand, DisplayList, PaintContext};
    use drawen_ui::{
        EventContext, EventStatus, LayoutContext, LayoutResult, LightTheme, Theme, UiRuntime,
        Widget, WindowCommand,
    };
    use drawen_workspace::{DockAxis, LayoutNode, PanelId, SplitPlacement, WorkspaceLayout};

    use super::{DockArea, DockChange, DockItem, DockTarget};

    struct Fill(Color);

    impl Widget for Fill {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(Size::ZERO))
        }

        fn paint(
            &self,
            context: &mut PaintContext<'_>,
            _: &drawen_ui::UiEnvironment,
            bounds: Rect,
        ) {
            context.fill_rect(bounds, self.0);
        }
    }

    struct EventFill(Rc<Cell<u32>>);

    impl Widget for EventFill {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(Size::ZERO))
        }

        fn handle_event(&mut self, _: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
            if matches!(event, InputEvent::PointerDown(_)) {
                self.0.set(self.0.get() + 1);
                EventStatus::Handled
            } else {
                EventStatus::Ignored
            }
        }
    }

    fn panel(id: &str) -> PanelId {
        PanelId::from(id)
    }

    fn size(width: f32, height: f32) -> Size {
        Size::new(width, height).expect("valid test size")
    }

    fn pointer(kind: fn(PointerEvent) -> InputEvent, x: f32, y: f32) -> InputEvent {
        kind(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(x, y),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn down(x: f32, y: f32) -> InputEvent {
        pointer(InputEvent::PointerDown, x, y)
    }

    fn moved(x: f32, y: f32) -> InputEvent {
        let mut event = pointer(InputEvent::PointerMove, x, y);
        if let InputEvent::PointerMove(pointer) = &mut event {
            pointer.button = None;
        }
        event
    }

    fn up(x: f32, y: f32) -> InputEvent {
        pointer(InputEvent::PointerUp, x, y)
    }

    fn ctrl_tab(shift: bool) -> InputEvent {
        InputEvent::KeyDown(KeyEvent {
            key: Key::Named(NamedKey::Tab),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: if shift {
                Modifiers::CONTROL | Modifiers::SHIFT
            } else {
                Modifiers::CONTROL
            },
        })
    }

    fn changes(dock: &DockArea) -> (Rc<RefCell<Vec<DockChange>>>, drawen_ui::Subscription) {
        let changes = Rc::new(RefCell::new(Vec::new()));
        let subscription = dock.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |change| changes.borrow_mut().push(change.clone())
        });
        (changes, subscription)
    }

    fn tabs_workspace(ids: &[&str]) -> Rc<RefCell<WorkspaceLayout>> {
        Rc::new(RefCell::new(
            WorkspaceLayout::new(LayoutNode::tabs(ids.iter().map(|id| panel(id)).collect()))
                .expect("valid workspace"),
        ))
    }

    fn dock_with_tabs(layout: &Rc<RefCell<WorkspaceLayout>>, ids: &[&str]) -> UiRuntime {
        let mut dock = DockArea::new(Rc::clone(layout));
        for id in ids {
            dock.register_panel(panel(id)).expect("unique binding");
        }
        let mut runtime = UiRuntime::new(dock);
        let root = runtime.root();
        for _ in ids {
            runtime
                .append_child(root, Fill(Color::BLACK))
                .expect("root exists");
        }
        runtime
    }

    #[test]
    fn golden_paint_of_a_single_panel_is_background_then_child() {
        let layout = Rc::new(RefCell::new(
            WorkspaceLayout::new(LayoutNode::Panel { id: panel("only") }).expect("valid workspace"),
        ));
        let mut dock = DockArea::new(layout);
        dock.register_panel(panel("only")).expect("unique binding");
        let mut runtime = UiRuntime::new(dock);
        let root = runtime.root();
        runtime
            .append_child(root, Fill(Color::rgba8(10, 20, 30, 255)))
            .expect("root exists");
        runtime
            .layout(Constraints::tight(size(100.0, 60.0)).expect("tight canvas"))
            .expect("layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        assert!(matches!(
            list.commands(),
            [
                DisplayCommand::FillRect { color: background, .. },
                DisplayCommand::FillRect { color: child, .. },
            ] if *background == LightTheme.surface() && *child == Color::rgba8(10, 20, 30, 255)
        ));
    }

    #[test]
    fn projects_splits_and_only_the_active_tab() {
        let left = panel("left");
        let first_tab = panel("first-tab");
        let active_tab = panel("active-tab");
        let layout = Rc::new(RefCell::new(
            WorkspaceLayout::new(LayoutNode::split(
                DockAxis::Horizontal,
                0.25,
                LayoutNode::Panel { id: left.clone() },
                LayoutNode::Tabs {
                    items: vec![first_tab.clone(), active_tab.clone()],
                    active: Some(active_tab.clone()),
                },
            ))
            .expect("valid workspace"),
        ));
        let mut dock = DockArea::new(layout);
        dock.register_panel(left).expect("unique binding");
        dock.register_panel(first_tab).expect("unique binding");
        dock.register_panel(active_tab).expect("unique binding");
        let mut runtime = UiRuntime::new(dock);
        let root = runtime.root();
        let left_widget = runtime
            .append_child(root, Fill(Color::BLACK))
            .expect("root exists");
        let inactive_widget = runtime
            .append_child(root, Fill(Color::WHITE))
            .expect("root exists");
        let active_widget = runtime
            .append_child(root, Fill(Color::BLACK))
            .expect("root exists");
        runtime
            .layout(Constraints::tight(size(100.0, 60.0)).expect("tight canvas"))
            .expect("layout succeeds");
        assert_eq!(
            runtime.bounds(left_widget),
            Some(Rect::new(Point::ZERO, size(24.0, 60.0)))
        );
        assert_eq!(runtime.bounds(inactive_widget), Some(Rect::ZERO));
        // The 72px strip cannot fit two 90px minimum tabs, so both compress to
        // the minimum and the strip overflows; the active content still fills
        // the body below the font-metric strip height.
        assert_eq!(
            runtime.bounds(active_widget),
            Some(Rect::new(Point::new(28.0, 30.0), size(72.0, 30.0)))
        );
    }

    #[test]
    fn shared_layout_reprojects_after_the_active_panel_changes() {
        let layout = tabs_workspace(&["first", "second"]);
        let mut dock = DockArea::new(Rc::clone(&layout));
        dock.register_panel(panel("first")).expect("unique binding");
        dock.register_panel(panel("second"))
            .expect("unique binding");
        let mut runtime = UiRuntime::new(dock);
        let root = runtime.root();
        let first_widget = runtime
            .append_child(root, Fill(Color::BLACK))
            .expect("root exists");
        let second_widget = runtime
            .append_child(root, Fill(Color::WHITE))
            .expect("root exists");
        let canvas = Constraints::tight(size(240.0, 40.0)).expect("tight canvas");
        runtime.layout(canvas).expect("initial layout succeeds");
        assert_eq!(
            runtime.bounds(first_widget),
            Some(Rect::new(Point::new(0.0, 30.0), size(240.0, 10.0)))
        );
        assert_eq!(runtime.bounds(second_widget), Some(Rect::ZERO));

        layout
            .borrow_mut()
            .activate_panel(&panel("second"))
            .expect("second panel is docked");
        runtime.invalidate_layout();
        runtime.layout(canvas).expect("updated layout succeeds");
        assert_eq!(runtime.bounds(first_widget), Some(Rect::ZERO));
        assert_eq!(
            runtime.bounds(second_widget),
            Some(Rect::new(Point::new(0.0, 30.0), size(240.0, 10.0)))
        );
    }

    #[test]
    fn inactive_tabs_are_excluded_from_hit_testing() {
        let layout = tabs_workspace(&["first", "second"]);
        let mut dock = DockArea::new(Rc::clone(&layout));
        dock.register_panel(panel("first")).expect("unique binding");
        dock.register_panel(panel("second"))
            .expect("unique binding");
        let mut runtime = UiRuntime::new(dock);
        let first_events = Rc::new(Cell::new(0));
        let second_events = Rc::new(Cell::new(0));
        let root = runtime.root();
        runtime
            .append_child(root, EventFill(Rc::clone(&first_events)))
            .expect("root exists");
        runtime
            .append_child(root, EventFill(Rc::clone(&second_events)))
            .expect("root exists");
        let canvas = Constraints::tight(size(240.0, 40.0)).expect("tight canvas");
        let content_click = down(20.0, 35.0);

        runtime.layout(canvas).expect("initial layout succeeds");
        assert!(runtime.dispatch_event(&content_click).is_handled());
        assert_eq!(first_events.get(), 1);
        assert_eq!(second_events.get(), 0);

        layout
            .borrow_mut()
            .activate_panel(&panel("second"))
            .expect("second panel is docked");
        runtime.invalidate_layout();
        runtime.layout(canvas).expect("updated layout succeeds");
        assert!(runtime.dispatch_event(&content_click).is_handled());
        assert_eq!(first_events.get(), 1);
        assert_eq!(second_events.get(), 1);
    }

    #[test]
    fn clicking_a_tab_activates_its_registered_panel() {
        let layout = tabs_workspace(&["first", "second"]);
        let mut runtime = dock_with_tabs(&layout, &["first", "second"]);
        runtime
            .layout(Constraints::tight(size(240.0, 80.0)).expect("tight canvas"))
            .expect("layout succeeds");
        // Minimum tab width is 90px: the second tab spans 90..180.
        assert!(runtime.dispatch_event(&down(135.0, 10.0)).is_handled());
        assert!(runtime.dispatch_event(&up(135.0, 10.0)).is_handled());
        assert!(matches!(
            layout.borrow().root(),
            LayoutNode::Tabs { active: Some(active), .. } if active == &panel("second")
        ));
    }

    #[test]
    fn dragging_a_splitter_updates_the_ratio_and_reports_on_release() {
        let layout = Rc::new(RefCell::new(
            WorkspaceLayout::new(LayoutNode::split(
                DockAxis::Horizontal,
                0.5,
                LayoutNode::Panel { id: panel("left") },
                LayoutNode::Panel { id: panel("right") },
            ))
            .expect("valid workspace"),
        ));
        let mut dock = DockArea::new(Rc::clone(&layout));
        dock.register_panel(panel("left")).expect("unique binding");
        dock.register_panel(panel("right")).expect("unique binding");
        let (recorded, _subscription) = changes(&dock);
        let mut runtime = UiRuntime::new(dock);
        let root = runtime.root();
        runtime
            .append_child(root, Fill(Color::BLACK))
            .expect("root exists");
        runtime
            .append_child(root, Fill(Color::WHITE))
            .expect("root exists");
        runtime
            .layout(Constraints::tight(size(100.0, 80.0)).expect("tight canvas"))
            .expect("layout succeeds");

        assert!(runtime.dispatch_event(&down(49.0, 20.0)).is_handled());
        assert!(runtime.dispatch_event(&moved(86.0, 20.0)).is_handled());
        assert!(matches!(
            layout.borrow().root(),
            LayoutNode::Split { ratio, .. } if (*ratio - (86.0 / 96.0)).abs() < f32::EPSILON
        ));
        assert!(recorded.borrow().is_empty());
        assert!(runtime.dispatch_event(&up(86.0, 20.0)).is_handled());
        assert!(matches!(
            recorded.borrow().as_slice(),
            [DockChange::SplitterResized { panel: id, ratio }]
                if id == &panel("left") && (*ratio - (86.0 / 96.0)).abs() < f32::EPSILON
        ));
    }

    #[test]
    fn double_clicking_a_splitter_resets_the_ratio() {
        let layout = Rc::new(RefCell::new(
            WorkspaceLayout::new(LayoutNode::split(
                DockAxis::Horizontal,
                0.8,
                LayoutNode::Panel { id: panel("left") },
                LayoutNode::Panel { id: panel("right") },
            ))
            .expect("valid workspace"),
        ));
        let mut runtime = dock_with_tabs(&layout, &["left", "right"]);
        runtime
            .layout(Constraints::tight(size(100.0, 80.0)).expect("tight canvas"))
            .expect("layout succeeds");
        // The 0.8 split places the band at 76.8..80.8.
        assert!(runtime.dispatch_event(&down(78.0, 20.0)).is_handled());
        assert!(runtime.dispatch_event(&up(78.0, 20.0)).is_handled());
        assert!(runtime.dispatch_event(&down(79.0, 21.0)).is_handled());
        assert!(matches!(
            layout.borrow().root(),
            LayoutNode::Split { ratio, .. } if (*ratio - 0.5).abs() < f32::EPSILON
        ));
    }

    #[test]
    fn dragging_a_tab_to_another_group_applies_one_transaction() {
        let layout = Rc::new(RefCell::new(
            WorkspaceLayout::new(LayoutNode::split(
                DockAxis::Horizontal,
                0.5,
                LayoutNode::tabs(vec![panel("a"), panel("b")]),
                LayoutNode::Panel { id: panel("c") },
            ))
            .expect("valid workspace"),
        ));
        let mut dock = DockArea::new(Rc::clone(&layout));
        for id in ["a", "b", "c"] {
            dock.register_panel(panel(id)).expect("unique binding");
        }
        let (recorded, _subscription) = changes(&dock);
        let mut runtime = UiRuntime::new(dock);
        let root = runtime.root();
        for _ in 0..3 {
            runtime
                .append_child(root, Fill(Color::BLACK))
                .expect("root exists");
        }
        runtime
            .layout(Constraints::tight(size(400.0, 100.0)).expect("tight canvas"))
            .expect("layout succeeds");

        assert!(runtime.dispatch_event(&down(45.0, 15.0)).is_handled());
        assert!(runtime.dispatch_event(&moved(300.0, 50.0)).is_handled());
        assert!(runtime.dispatch_event(&up(300.0, 50.0)).is_handled());

        let layout = layout.borrow();
        let LayoutNode::Split { second, .. } = layout.root() else {
            panic!("root stays a split");
        };
        assert!(matches!(
            second.as_ref(),
            LayoutNode::Tabs { items, active: Some(active) }
                if items == &vec![panel("c"), panel("a")] && active == &panel("a")
        ));
        assert!(matches!(
            recorded.borrow().as_slice(),
            [DockChange::PanelDropped { item: DockItem::Panel(id), target: DockTarget::Tabs(DockItem::Panel(anchor)) }]
                if id == &panel("a") && anchor == &panel("c")
        ));
    }

    #[test]
    fn escape_cancels_a_tab_drag_without_touching_the_layout() {
        let layout = Rc::new(RefCell::new(
            WorkspaceLayout::new(LayoutNode::split(
                DockAxis::Horizontal,
                0.5,
                LayoutNode::tabs(vec![panel("a"), panel("b")]),
                LayoutNode::Panel { id: panel("c") },
            ))
            .expect("valid workspace"),
        ));
        let mut dock = DockArea::new(Rc::clone(&layout));
        for id in ["a", "b", "c"] {
            dock.register_panel(panel(id)).expect("unique binding");
        }
        let (recorded, _subscription) = changes(&dock);
        let mut runtime = UiRuntime::new(dock);
        let root = runtime.root();
        for _ in 0..3 {
            runtime
                .append_child(root, Fill(Color::BLACK))
                .expect("root exists");
        }
        runtime
            .layout(Constraints::tight(size(400.0, 100.0)).expect("tight canvas"))
            .expect("layout succeeds");
        let before = layout.borrow().clone();

        assert!(runtime.dispatch_event(&down(45.0, 15.0)).is_handled());
        assert!(runtime.dispatch_event(&moved(300.0, 50.0)).is_handled());
        let escape = InputEvent::KeyDown(KeyEvent {
            key: Key::Named(NamedKey::Escape),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        assert!(runtime.dispatch_event(&escape).is_handled());
        let _ = runtime.dispatch_event(&up(300.0, 50.0));

        assert_eq!(*layout.borrow(), before);
        assert!(recorded.borrow().is_empty());
    }

    #[test]
    fn dragging_a_tab_within_its_strip_reorders_on_release() {
        let layout = tabs_workspace(&["a", "b", "c"]);
        let mut dock = DockArea::new(Rc::clone(&layout));
        for id in ["a", "b", "c"] {
            dock.register_panel(panel(id)).expect("unique binding");
        }
        let (recorded, _subscription) = changes(&dock);
        let mut runtime = UiRuntime::new(dock);
        let root = runtime.root();
        for _ in 0..3 {
            runtime
                .append_child(root, Fill(Color::BLACK))
                .expect("root exists");
        }
        runtime
            .layout(Constraints::tight(size(400.0, 80.0)).expect("tight canvas"))
            .expect("layout succeeds");

        // Tab c spans 180..270; drag it before tab a (midpoint 45).
        assert!(runtime.dispatch_event(&down(225.0, 15.0)).is_handled());
        assert!(runtime.dispatch_event(&moved(20.0, 15.0)).is_handled());
        assert!(runtime.dispatch_event(&up(20.0, 15.0)).is_handled());

        assert!(matches!(
            layout.borrow().root(),
            LayoutNode::Tabs { items, .. } if items == &vec![panel("c"), panel("a"), panel("b")]
        ));
        assert_eq!(recorded.borrow().len(), 1);
    }

    #[test]
    fn programmatic_transactions_do_not_emit_changed() {
        let layout = tabs_workspace(&["first", "second"]);
        let mut dock = DockArea::new(Rc::clone(&layout));
        dock.register_panel(panel("first")).expect("unique binding");
        dock.register_panel(panel("second"))
            .expect("unique binding");
        let (recorded, _subscription) = changes(&dock);
        let mut runtime = UiRuntime::new(dock);
        let root = runtime.root();
        runtime
            .append_child(root, Fill(Color::BLACK))
            .expect("root exists");
        runtime
            .append_child(root, Fill(Color::WHITE))
            .expect("root exists");
        let canvas = Constraints::tight(size(240.0, 40.0)).expect("tight canvas");
        runtime.layout(canvas).expect("layout succeeds");

        layout
            .borrow_mut()
            .activate_panel(&panel("second"))
            .expect("docked panel");
        runtime.invalidate_layout();
        runtime.layout(canvas).expect("layout succeeds");
        assert!(recorded.borrow().is_empty());
    }

    #[test]
    fn overflow_chevron_menu_activates_a_scrolled_tab() {
        let layout = tabs_workspace(&["a", "b", "c"]);
        let mut runtime = dock_with_tabs(&layout, &["a", "b", "c"]);
        runtime
            .layout(Constraints::tight(size(200.0, 80.0)).expect("tight canvas"))
            .expect("layout succeeds");
        // Three 90px minimum tabs overflow the 200px strip: chevron at 176..200.
        assert!(runtime.dispatch_event(&down(188.0, 15.0)).is_handled());
        // The menu opens at (40, 0); entry c occupies y 52..76.
        assert!(runtime.dispatch_event(&down(60.0, 60.0)).is_handled());
        assert!(matches!(
            layout.borrow().root(),
            LayoutNode::Tabs { active: Some(active), .. } if active == &panel("c")
        ));
    }

    #[test]
    fn tab_context_menu_floats_the_panel() {
        let layout = tabs_workspace(&["a", "b"]);
        let mut dock = DockArea::new(Rc::clone(&layout));
        dock.register_panel(panel("a")).expect("unique binding");
        dock.register_panel(panel("b")).expect("unique binding");
        let (recorded, _subscription) = changes(&dock);
        let mut runtime = UiRuntime::new(dock);
        let root = runtime.root();
        runtime
            .append_child(root, Fill(Color::BLACK))
            .expect("root exists");
        runtime
            .append_child(root, Fill(Color::WHITE))
            .expect("root exists");
        runtime
            .layout(Constraints::tight(size(300.0, 100.0)).expect("tight canvas"))
            .expect("layout succeeds");

        let right_click = InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(45.0, 15.0),
            button: Some(PointerButton::Secondary),
            buttons: PointerButtons::SECONDARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        });
        assert!(runtime.dispatch_event(&right_click).is_handled());
        // Menu opens at (45, 0); the Float entry occupies y 4..28.
        assert!(runtime.dispatch_event(&down(60.0, 10.0)).is_handled());
        assert!(
            layout
                .borrow()
                .floating()
                .iter()
                .any(|f| f.id == panel("a"))
        );
        assert!(matches!(
            recorded.borrow().as_slice(),
            [DockChange::PanelDropped { item: DockItem::Panel(id), target: DockTarget::Float }]
                if id == &panel("a")
        ));
    }

    #[test]
    fn hovering_a_tab_reveals_a_close_button_that_hides_the_panel() {
        let layout = tabs_workspace(&["a", "b"]);
        let mut dock = DockArea::new(Rc::clone(&layout));
        dock.register_panel(panel("a")).expect("unique binding");
        dock.register_panel(panel("b")).expect("unique binding");
        let (recorded, _subscription) = changes(&dock);
        let mut runtime = UiRuntime::new(dock);
        let root = runtime.root();
        runtime
            .append_child(root, Fill(Color::BLACK))
            .expect("root exists");
        runtime
            .append_child(root, Fill(Color::WHITE))
            .expect("root exists");
        runtime
            .layout(Constraints::tight(size(300.0, 100.0)).expect("tight canvas"))
            .expect("layout succeeds");

        assert!(runtime.dispatch_event(&moved(45.0, 15.0)).is_handled());
        // Tab a spans 0..90; its close button sits at x 70..86, y 7..23.
        assert!(runtime.dispatch_event(&down(78.0, 15.0)).is_handled());
        assert!(layout.borrow().hidden().contains(&panel("a")));
        assert!(matches!(
            recorded.borrow().as_slice(),
            [DockChange::PanelClosed(id)] if id == &panel("a")
        ));
    }

    #[test]
    fn missing_panel_reports_restore_intent() {
        let layout = Rc::new(RefCell::new(
            WorkspaceLayout::new(LayoutNode::Panel { id: panel("ghost") })
                .expect("valid workspace"),
        ));
        let dock = DockArea::new(Rc::clone(&layout));
        let restores = Rc::new(RefCell::new(Vec::new()));
        let _subscription = dock.restore_requested().subscribe({
            let restores = Rc::clone(&restores);
            move |item| restores.borrow_mut().push(item.clone())
        });
        let mut runtime = UiRuntime::new(dock);
        runtime
            .layout(Constraints::tight(size(200.0, 100.0)).expect("tight canvas"))
            .expect("layout succeeds");
        // Restore button at (10, 32, 76, 24).
        assert!(runtime.dispatch_event(&down(20.0, 40.0)).is_handled());
        assert_eq!(
            restores.borrow().as_slice(),
            [DockItem::Panel(panel("ghost"))]
        );
    }

    #[test]
    fn hovering_a_splitter_requests_a_resize_cursor() {
        let layout = Rc::new(RefCell::new(
            WorkspaceLayout::new(LayoutNode::split(
                DockAxis::Horizontal,
                0.5,
                LayoutNode::Panel { id: panel("left") },
                LayoutNode::Panel { id: panel("right") },
            ))
            .expect("valid workspace"),
        ));
        let mut runtime = dock_with_tabs(&layout, &["left", "right"]);
        runtime
            .layout(Constraints::tight(size(100.0, 80.0)).expect("tight canvas"))
            .expect("layout succeeds");
        assert!(runtime.dispatch_event(&moved(49.0, 20.0)).is_handled());
        assert!(
            runtime
                .take_window_commands()
                .contains(&WindowCommand::SetCursor(CursorIcon::EwResize))
        );
    }

    #[test]
    fn ctrl_tab_cycles_the_active_strip() {
        let layout = tabs_workspace(&["a", "b"]);
        let mut runtime = dock_with_tabs(&layout, &["a", "b"]);
        runtime
            .layout(Constraints::tight(size(300.0, 80.0)).expect("tight canvas"))
            .expect("layout succeeds");
        // Focus the dock area by pressing the first tab.
        assert!(runtime.dispatch_event(&down(45.0, 15.0)).is_handled());
        assert!(runtime.dispatch_event(&up(45.0, 15.0)).is_handled());
        assert!(runtime.dispatch_event(&ctrl_tab(false)).is_handled());
        assert!(matches!(
            layout.borrow().root(),
            LayoutNode::Tabs { active: Some(active), .. } if active == &panel("b")
        ));
        assert!(runtime.dispatch_event(&ctrl_tab(true)).is_handled());
        assert!(matches!(
            layout.borrow().root(),
            LayoutNode::Tabs { active: Some(active), .. } if active == &panel("a")
        ));
    }

    #[test]
    fn split_preview_targets_the_edge_quarter() {
        let layout = Rc::new(RefCell::new(
            WorkspaceLayout::new(LayoutNode::split(
                DockAxis::Horizontal,
                0.5,
                LayoutNode::tabs(vec![panel("a"), panel("b")]),
                LayoutNode::Panel { id: panel("c") },
            ))
            .expect("valid workspace"),
        ));
        let mut dock = DockArea::new(Rc::clone(&layout));
        for id in ["a", "b", "c"] {
            dock.register_panel(panel(id)).expect("unique binding");
        }
        let (recorded, _subscription) = changes(&dock);
        let mut runtime = UiRuntime::new(dock);
        let root = runtime.root();
        for _ in 0..3 {
            runtime
                .append_child(root, Fill(Color::BLACK))
                .expect("root exists");
        }
        runtime
            .layout(Constraints::tight(size(400.0, 100.0)).expect("tight canvas"))
            .expect("layout succeeds");

        // Drop near the right edge of panel c's region (x > 0.75 * width).
        assert!(runtime.dispatch_event(&down(45.0, 15.0)).is_handled());
        assert!(runtime.dispatch_event(&moved(390.0, 50.0)).is_handled());
        assert!(runtime.dispatch_event(&up(390.0, 50.0)).is_handled());
        assert!(matches!(
            recorded.borrow().as_slice(),
            [DockChange::PanelDropped {
                item: DockItem::Panel(id),
                target: DockTarget::Split { anchor: DockItem::Panel(anchor), axis: DockAxis::Horizontal, placement: SplitPlacement::Second },
            }] if id == &panel("a") && anchor == &panel("c")
        ));
    }

    #[test]
    fn tab_text_cache_stays_within_its_budget() {
        let layout = tabs_workspace(&["alpha", "beta", "gamma"]);
        let mut runtime = dock_with_tabs(&layout, &["alpha", "beta", "gamma"]);
        runtime
            .layout(Constraints::tight(size(400.0, 80.0)).expect("tight canvas"))
            .expect("layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        let dock = runtime
            .widget_as::<DockArea>(runtime.root())
            .expect("root is a dock area");
        let stats = dock.tab_text_cache_stats();
        assert!(stats.entries > 0);
        assert!(stats.bytes <= stats.budget);
        // A second paint serves the same labels from the cache; invalidate the
        // runtime's display-list cache so the widget actually repaints.
        runtime.invalidate_paint();
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        let dock = runtime
            .widget_as::<DockArea>(runtime.root())
            .expect("root is a dock area");
        assert!(dock.tab_text_cache_stats().hits > stats.hits);
    }
}
