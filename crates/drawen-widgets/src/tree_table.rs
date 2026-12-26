//! A virtualized table whose first column is an expandable tree.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use drawen_core::{
    Constraints, InputEvent, Key, NamedKey, Point, PointerButton, Rect, Size, WheelDelta,
};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, DssStyle, EventContext, EventPhase, EventStatus, FocusStyle, LayoutContext,
    LayoutResult, Property, PropertyRegistration, Signal, StyleTarget, UiEnvironment, Widget,
};

use crate::row_focus::{focus_tint, paint_focus_bar};
use crate::tree_view::paint_twisty;
use crate::virtual_list::Column;

const DEFAULT_WIDTH: f32 = 320.0;
const DEFAULT_HEIGHT: f32 = 240.0;
const DEFAULT_ROW_HEIGHT: f32 = 28.0;
const DEFAULT_HEADER_HEIGHT: f32 = 30.0;
const HORIZONTAL_PADDING: f32 = 10.0;
const LEFT_PADDING: f32 = 8.0;
const INDENT: f32 = 16.0;
const TWISTY_WIDTH: f32 = 16.0;
const OVERSCAN: usize = 1;
const CACHE_LIMIT: usize = 2048;
const DOUBLE_CLICK_INTERVAL: Duration = Duration::from_millis(400);

/// One row of a [`TreeTable`]: a stable id, an optional parent id, and the
/// cell texts for every column.
///
/// Ids address selection and expansion, so they must be unique across the
/// whole table. Rows are given in display order — parents before children —
/// and the application owns that order, including any sorting among siblings.
/// A row whose parent is missing or appears later paints nothing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TreeTableRow {
    id: String,
    parent: Option<String>,
    cells: Vec<String>,
}

impl TreeTableRow {
    /// Creates a root row with one text per column.
    #[must_use]
    pub fn new(id: impl Into<String>, cells: Vec<String>) -> Self {
        Self {
            id: id.into(),
            parent: None,
            cells,
        }
    }

    /// Returns this row as a child of `parent`.
    #[must_use]
    pub fn with_parent(mut self, parent: impl Into<String>) -> Self {
        self.parent = Some(parent.into());
        self
    }

    /// Returns the row's stable id.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Returns the parent id, when this row is a child.
    #[must_use]
    pub fn parent(&self) -> Option<&str> {
        self.parent.as_deref()
    }

    /// Returns the cell texts, one per column.
    #[must_use]
    pub fn cells(&self) -> &[String] {
        &self.cells
    }
}

/// Row data shared between a [`TreeTable`] and its [`TreeTableHandle`].
struct RowData {
    rows: Vec<TreeTableRow>,
    revision: u64,
}

/// A UI-thread handle for replacing the rows of a retained [`TreeTable`].
///
/// Write through the handle and call `UiRuntime::invalidate_layout` once per
/// batch, exactly like [`crate::VirtualTable`]'s source. Expansion ids and a
/// selection that no longer exist are pruned on the next layout; a selection
/// hidden inside a collapsed branch keeps its id.
#[derive(Clone)]
pub struct TreeTableHandle {
    data: Rc<RefCell<RowData>>,
}

impl TreeTableHandle {
    /// Replaces every row, keeping the expansion state of surviving ids.
    pub fn set_rows(&self, rows: Vec<TreeTableRow>) {
        let mut data = self.data.borrow_mut();
        data.rows = rows;
        data.revision += 1;
    }
}

/// One visible row of the flattened tree.
struct FlatRow {
    source: usize,
    id: String,
    depth: usize,
    has_children: bool,
    expanded: bool,
    parent: Option<usize>,
}

/// A shaped visible row ready to paint.
struct VisibleRow {
    index: usize,
    key: u64,
    layouts: Vec<Arc<TextLayout>>,
    y: f32,
}

/// A virtualized table with a tree in its first column.
///
/// The widget combines [`crate::TreeView`]'s expand/collapse model with
/// [`crate::VirtualTable`]'s virtualized body: only the visible rows are
/// shaped and painted, the header stays pinned, and columns scale
/// proportionally to the table width. The first column indents each row by
/// its depth and paints a disclosure twisty for rows with children; clicking
/// the twisty toggles the branch, clicking anywhere else selects the row.
///
/// Rows are plain [`TreeTableRow`] data in display order (parents before
/// children); the application owns the order and writes replacements through
/// the cloneable [`TreeTableHandle`] followed by `runtime.invalidate_layout()`.
/// The selection is a [`Property<Option<String>>`] addressed by row id: bind
/// application state with `runtime.bind_layout(&table.selected(), &state.node)`,
/// because a bound write prunes vanished ids and moves the cursor during
/// layout.
/// [`Self::changed`] fires on user picks only, [`Self::activated`] on
/// double-click or Enter, and [`Self::toggled`] on user expand/collapse only.
///
/// Keyboard: Up/Down move the selection, `Home`/`End` jump to the ends,
/// Right expands a closed branch or steps into an open one, Left collapses
/// an open branch or steps to the parent, Space toggles, and Enter activates.
/// A secondary press selects the row under the pointer and reports
/// [`Self::context_menu_requested`]; the press also bubbles, so wrapping the
/// table in [`crate::ContextMenu`] opens a menu without extra wiring.
/// The wheel scrolls the body; the offset is a [`Property`] — bind it with
/// `bind_layout` because it selects the visible rows.
///
/// This surface deliberately omits the flat table's sort cycling, column
/// resize, inline editing, and row actions: tree order is application-owned.
/// Column metadata comes from [`Column`] (title and preferred width; the
/// sortable, pinned, and editable flags are ignored).
pub struct TreeTable {
    data: Rc<RefCell<RowData>>,
    columns: Vec<Column>,
    selected: Property<Option<String>>,
    changed: Signal<Option<String>>,
    activated: Signal<String>,
    toggled: Signal<(String, bool)>,
    context_menu_requested: Signal<Point>,
    expanded_ids: BTreeSet<String>,
    expansion_revision: u64,
    flat: Vec<FlatRow>,
    flat_key: Option<(u64, u64)>,
    offset: Property<f32>,
    viewport: Size,
    row_height: f32,
    header_height: f32,
    visible: Vec<VisibleRow>,
    cache: HashMap<u64, Vec<Arc<TextLayout>>>,
    header_cache: Option<(TextStyle, Vec<Arc<TextLayout>>)>,
    cursor: Option<usize>,
    keyboard_focus: bool,
    hovered_row: Option<usize>,
    last_click: Option<(Instant, Point)>,
    label: Option<String>,
}

impl TreeTable {
    /// Creates a tree table over `columns` and `rows`, every branch collapsed.
    #[must_use]
    pub fn new(columns: Vec<Column>, rows: Vec<TreeTableRow>) -> Self {
        let mut table = Self {
            data: Rc::new(RefCell::new(RowData { rows, revision: 0 })),
            columns,
            selected: Property::new(None),
            changed: Signal::new(),
            activated: Signal::new(),
            toggled: Signal::new(),
            context_menu_requested: Signal::new(),
            expanded_ids: BTreeSet::new(),
            expansion_revision: 0,
            flat: Vec::new(),
            flat_key: None,
            offset: Property::normalized(0.0, normalize_offset),
            viewport: Size::ZERO,
            row_height: DEFAULT_ROW_HEIGHT,
            header_height: DEFAULT_HEADER_HEIGHT,
            visible: Vec::new(),
            cache: HashMap::new(),
            header_cache: None,
            cursor: None,
            keyboard_focus: false,
            hovered_row: None,
            last_click: None,
            label: None,
        };
        table.rebuild_flat();
        table
    }

    /// Returns this table with an accessible name.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns the selection property shared with this table.
    ///
    /// The stored value is a row id or `None`. Every write fires the
    /// property's `changed` signal; [`Self::changed`] fires only on user
    /// interaction. A selection hidden inside a collapsed branch keeps its
    /// id; an id that no longer exists resolves to `None` on the next layout.
    pub fn selected(&self) -> Property<Option<String>> {
        self.selected.clone()
    }

    /// Returns a signal emitted when the user selects a row.
    #[must_use]
    pub fn changed(&self) -> Signal<Option<String>> {
        self.changed.clone()
    }

    /// Returns a signal emitted when the user double-clicks or presses Enter
    /// on a row.
    #[must_use]
    pub fn activated(&self) -> Signal<String> {
        self.activated.clone()
    }

    /// Returns a signal emitted when the user expands or collapses a branch,
    /// with the row id and its new expanded state.
    #[must_use]
    pub fn toggled(&self) -> Signal<(String, bool)> {
        self.toggled.clone()
    }

    /// Returns a signal emitted when a secondary press requests a context
    /// menu, with the press position in the table's local coordinates.
    ///
    /// The row under the press becomes selected; a press on the header keeps
    /// the selection. The event keeps bubbling, so a [`crate::ContextMenu`]
    /// wrapper opens its own menu; subscribe to this signal only for a custom
    /// overlay.
    #[must_use]
    pub fn context_menu_requested(&self) -> Signal<Point> {
        self.context_menu_requested.clone()
    }

    /// Returns the scroll offset property shared with this table.
    ///
    /// The stored value is finite and non-negative; the upper bound depends
    /// on the visible row count and viewport and is applied on the next
    /// layout. The offset selects the visible rows, so bind state with
    /// `bind_layout`.
    pub fn offset(&self) -> Property<f32> {
        self.offset.clone()
    }

    /// Returns a handle for replacing rows on the retained widget.
    #[must_use]
    pub fn handle(&self) -> TreeTableHandle {
        TreeTableHandle {
            data: Rc::clone(&self.data),
        }
    }

    /// Replaces every row. Invalidate layout afterwards when the widget is
    /// retained by a runtime.
    pub fn set_rows(&mut self, rows: Vec<TreeTableRow>) {
        self.handle().set_rows(rows);
        self.rebuild_flat();
    }

    /// Returns the number of visible rows after expansion.
    #[must_use]
    pub fn row_count(&self) -> usize {
        self.flat.len()
    }

    /// Returns the number of rows shaped for the current viewport.
    #[must_use]
    pub fn visible_row_count(&self) -> usize {
        self.visible.len()
    }

    /// Returns the number of shaped rows retained for key-based reuse.
    #[must_use]
    pub fn cached_row_count(&self) -> usize {
        self.cache.len()
    }

    /// Returns whether the branch `id` is expanded.
    #[must_use]
    pub fn is_expanded(&self, id: &str) -> bool {
        self.expanded_ids.contains(id)
    }

    /// Expands a branch without emitting the user-only [`Self::toggled`].
    /// Invalidate layout afterwards when the widget is retained.
    pub fn expand(&mut self, id: &str) {
        if self.expanded_ids.insert(id.to_string()) {
            self.expansion_revision += 1;
            self.rebuild_flat();
        }
    }

    /// Collapses a branch without emitting the user-only [`Self::toggled`].
    /// Invalidate layout afterwards when the widget is retained.
    pub fn collapse(&mut self, id: &str) {
        if self.expanded_ids.remove(id) {
            self.expansion_revision += 1;
            self.rebuild_flat();
        }
    }

    /// Expands every branch. Invalidate layout afterwards when retained.
    pub fn expand_all(&mut self) {
        let parents: Vec<String> = self
            .data
            .borrow()
            .rows
            .iter()
            .filter_map(|row| row.parent.clone())
            .collect();
        let before = self.expanded_ids.len();
        self.expanded_ids.extend(parents);
        if self.expanded_ids.len() != before {
            self.expansion_revision += 1;
            self.rebuild_flat();
        }
    }

    /// Collapses every branch. Invalidate layout afterwards when retained.
    pub fn collapse_all(&mut self) {
        if !self.expanded_ids.is_empty() {
            self.expanded_ids.clear();
            self.expansion_revision += 1;
            self.rebuild_flat();
        }
    }

    /// Selects a row by id without emitting the user-only [`Self::changed`].
    /// `None` clears the selection.
    pub fn set_selected(&mut self, id: Option<&str>) {
        self.selected.set(id.map(str::to_string));
        self.cursor = id.and_then(|id| self.flat.iter().position(|row| row.id == id));
    }

    /// Rebuilds the flattened visible rows when the data or expansion changed.
    fn rebuild_flat(&mut self) {
        let revision = self.data.borrow().revision;
        let key = (revision, self.expansion_revision);
        if self.flat_key == Some(key) {
            return;
        }
        let data = self.data.borrow();
        let ids: HashSet<&str> = data.rows.iter().map(|row| row.id.as_str()).collect();
        self.expanded_ids.retain(|id| ids.contains(id.as_str()));
        let parents: HashSet<String> = data
            .rows
            .iter()
            .filter_map(|row| row.parent.clone())
            .collect();
        let mut flat: Vec<FlatRow> = Vec::new();
        let mut index_of: HashMap<&str, usize> = HashMap::new();
        for (source, row) in data.rows.iter().enumerate() {
            let (depth, parent, visible) = match row.parent.as_deref() {
                None => (0, None, true),
                Some(parent) => match index_of.get(parent) {
                    Some(&index) => (flat[index].depth + 1, Some(index), flat[index].expanded),
                    None => continue,
                },
            };
            if !visible {
                continue;
            }
            let expanded = self.expanded_ids.contains(&row.id);
            index_of.insert(row.id.as_str(), flat.len());
            flat.push(FlatRow {
                source,
                id: row.id.clone(),
                depth,
                has_children: parents.contains(&row.id),
                expanded,
                parent,
            });
        }
        self.flat = flat;
        self.flat_key = Some(key);
        if self.cursor.is_some_and(|cursor| cursor >= self.flat.len()) {
            self.cursor = self.flat.len().checked_sub(1);
        }
    }

    fn body_height(&self) -> f32 {
        (self.viewport.height() - self.header_height).max(0.0)
    }

    #[allow(clippy::cast_precision_loss)]
    fn max_scroll(&self) -> f32 {
        (self.flat.len() as f32 * self.row_height - self.body_height()).max(0.0)
    }

    #[allow(clippy::cast_precision_loss)]
    fn index_offset(&self, index: usize) -> f32 {
        index as f32 * self.row_height
    }

    fn column_widths(&self, available: f32) -> Vec<f32> {
        let preferred: f32 = self.columns.iter().map(Column::width).sum();
        if preferred <= 0.0 {
            return vec![0.0; self.columns.len()];
        }
        let scale = if available > 0.0 {
            available / preferred
        } else {
            1.0
        };
        self.columns
            .iter()
            .map(|column| column.width() * scale)
            .collect()
    }

    fn column_origins(widths: &[f32]) -> Vec<f32> {
        let mut origins = Vec::with_capacity(widths.len());
        let mut x = 0.0;
        for width in widths {
            origins.push(x);
            x += width;
        }
        origins
    }

    fn first_visible(&self) -> usize {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let row = (self.offset.get() / self.row_height) as usize;
        row.saturating_sub(OVERSCAN).min(self.flat.len())
    }

    fn last_visible(&self) -> usize {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let row = ((self.offset.get() + self.body_height()) / self.row_height).ceil() as usize;
        (row + OVERSCAN + 1).min(self.flat.len())
    }

    /// Shapes the visible rows, reusing cached layouts keyed by row content.
    fn refresh_visible(&mut self, environment: &UiEnvironment, text_style: &TextStyle) {
        self.visible.clear();
        let data = self.data.borrow();
        for index in self.first_visible()..self.last_visible() {
            let row = &self.flat[index];
            let cells = data
                .rows
                .get(row.source)
                .map_or(&[] as &[String], |row| row.cells.as_slice());
            let key = row_key(row, cells);
            let layouts = if let Some(layouts) = self.cache.get(&key) {
                layouts.clone()
            } else {
                let layouts: Vec<Arc<TextLayout>> = (0..self.columns.len())
                    .map(|column| {
                        let text = cells.get(column).map_or("", String::as_str);
                        Arc::new(environment.text_shaper().layout(text, text_style, None))
                    })
                    .collect();
                self.cache.insert(key, layouts.clone());
                layouts
            };
            self.visible.push(VisibleRow {
                index,
                key,
                layouts,
                y: self.index_offset(index) - self.offset.get(),
            });
        }
        if self.cache.len() > CACHE_LIMIT {
            let visible: HashSet<u64> = self.visible.iter().map(|row| row.key).collect();
            self.cache.retain(|key, _| visible.contains(key));
        }
    }

    fn row_at(&self, position: Point) -> Option<usize> {
        if position.y < self.header_height {
            return None;
        }
        let local = position.y - self.header_height + self.offset.get();
        if local < 0.0 {
            return None;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let index = (local / self.row_height) as usize;
        (index < self.flat.len()).then_some(index)
    }

    fn twisty_at(&self, row: usize, position: Point) -> bool {
        let row = &self.flat[row];
        if !row.has_children {
            return false;
        }
        #[allow(clippy::cast_precision_loss)]
        let left = LEFT_PADDING + row.depth as f32 * INDENT;
        position.x >= left && position.x < left + TWISTY_WIDTH
    }

    fn select_row(&mut self, index: usize, context: &mut EventContext<'_>, user: bool) {
        let scrolled = self.select_row_inner(index, user);
        if scrolled {
            context.request_layout();
        } else {
            context.request_redraw();
        }
    }

    /// Selection without an event context, shared with accessibility actions.
    /// Returns whether scrolling changed the offset.
    fn select_row_inner(&mut self, index: usize, user: bool) -> bool {
        self.cursor = Some(index);
        let id = self.flat[index].id.clone();
        if self.selected.get().as_deref() != Some(id.as_str()) {
            self.selected.set(Some(id));
            if user {
                self.changed.emit(&self.selected.get());
            }
        }
        self.ensure_visible(index)
    }

    fn toggle_row(&mut self, index: usize, context: &mut EventContext<'_>, user: bool) {
        let row = &self.flat[index];
        if !row.has_children {
            return;
        }
        let id = row.id.clone();
        let expanded = if row.expanded {
            self.expanded_ids.remove(&id);
            false
        } else {
            self.expanded_ids.insert(id.clone());
            true
        };
        self.expansion_revision += 1;
        self.rebuild_flat();
        self.cursor = self.flat.iter().position(|row| row.id == id);
        if user {
            self.toggled.emit(&(id, expanded));
        }
        context.request_layout();
    }

    /// Scrolls the body so the row at `index` is fully visible. Returns
    /// whether the offset changed; the caller wakes layout in that case.
    fn ensure_visible(&mut self, index: usize) -> bool {
        let top = self.index_offset(index);
        let bottom = top + self.row_height;
        let offset = self.offset.get();
        let body = self.body_height();
        let target = if top < offset {
            top
        } else if bottom > offset + body {
            (bottom - body).min(self.max_scroll())
        } else {
            offset
        };
        self.offset.set(target)
    }

    fn handle_key(
        &mut self,
        key: &drawen_core::KeyEvent,
        context: &mut EventContext<'_>,
    ) -> EventStatus {
        if self.flat.is_empty() {
            return EventStatus::Ignored;
        }
        let cursor = self
            .cursor
            .filter(|&cursor| cursor < self.flat.len())
            .unwrap_or(0);
        match key.key {
            Key::Named(NamedKey::ArrowUp) => {
                self.select_row(cursor.saturating_sub(1), context, true);
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowDown) => {
                self.select_row((cursor + 1).min(self.flat.len() - 1), context, true);
                EventStatus::Handled
            }
            Key::Named(NamedKey::Home) => {
                self.select_row(0, context, true);
                EventStatus::Handled
            }
            Key::Named(NamedKey::End) => {
                self.select_row(self.flat.len() - 1, context, true);
                EventStatus::Handled
            }
            Key::Named(NamedKey::PageUp | NamedKey::PageDown) => {
                let page = (self.body_height() / self.row_height).floor().max(1.0);
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let page = page as usize;
                let row = if matches!(key.key, Key::Named(NamedKey::PageUp)) {
                    cursor.saturating_sub(page)
                } else {
                    (cursor + page).min(self.flat.len() - 1)
                };
                self.select_row(row, context, true);
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowRight) => {
                // Keyboard navigation implies selection of the cursor row, so
                // expand/collapse keys keep the branch selected while toggling it.
                self.select_row(cursor, context, true);
                let row = &self.flat[cursor];
                if row.has_children && !row.expanded {
                    self.toggle_row(cursor, context, true);
                } else if row.expanded
                    && self
                        .flat
                        .get(cursor + 1)
                        .is_some_and(|next| next.parent == Some(cursor))
                {
                    self.select_row(cursor + 1, context, true);
                }
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowLeft) => {
                self.select_row(cursor, context, true);
                let row = &self.flat[cursor];
                if row.has_children && row.expanded {
                    self.toggle_row(cursor, context, true);
                } else if let Some(parent) = row.parent {
                    self.select_row(parent, context, true);
                }
                EventStatus::Handled
            }
            Key::Named(NamedKey::Space) if !key.repeat => {
                self.select_row(cursor, context, true);
                self.toggle_row(cursor, context, true);
                EventStatus::Handled
            }
            Key::Named(NamedKey::Enter) if !key.repeat => {
                self.select_row(cursor, context, true);
                self.activated.emit(&self.flat[cursor].id.clone());
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }
}

impl Widget for TreeTable {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.selected);
        properties.layout(&self.offset);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("tree-table")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        let environment = context.environment();
        self.row_height = environment.theme().row_height();
        self.header_height = environment.theme().header_height();
        self.rebuild_flat();
        // Drop a selection whose id vanished from the data; a selection
        // hidden inside a collapsed branch keeps its id.
        let vanished = {
            let data = self.data.borrow();
            self.selected
                .get()
                .is_some_and(|id| !data.rows.iter().any(|row| row.id == id))
        };
        if vanished {
            self.selected.set(None);
        }
        if let Some(id) = self.selected.get()
            && let Some(index) = self.flat.iter().position(|row| row.id == id)
        {
            self.cursor = Some(index);
        }

        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width()
        } else {
            DEFAULT_WIDTH
        };
        let height = if max.height().is_finite() {
            max.height()
        } else {
            DEFAULT_HEIGHT
        };
        self.viewport = constraints.constrain(size(width, height));
        self.offset.set(self.offset.get().min(self.max_scroll()));

        let font = environment.font_for(&style);
        let text_style =
            TextStyle::new_with_font(font, style.foreground_or(environment.theme().foreground()));
        let header_stale = self.header_cache.as_ref().is_none_or(|(cached, layouts)| {
            *cached != text_style || layouts.len() != self.columns.len()
        });
        if header_stale {
            let layouts = self
                .columns
                .iter()
                .map(|column| {
                    Arc::new(
                        environment
                            .text_shaper()
                            .layout(column.title(), &text_style, None),
                    )
                })
                .collect();
            self.header_cache = Some((text_style.clone(), layouts));
        }
        self.refresh_visible(environment, &text_style);
        LayoutResult::new(self.viewport)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.paint_styled(context, environment, bounds, &DssStyle::default());
    }

    #[allow(clippy::too_many_lines)]
    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        let theme = environment.theme();
        let foreground = style.foreground_or(theme.foreground());
        let accent = style.accent_or(theme.accent());
        let radius = style.corner_radius_or(theme.corner_radius());
        let bg = style.background_or(theme.background());
        if !crate::glass::try_paint_glass_panel(context, bounds, radius, bg, theme) {
            context.fill_rounded_rect(bounds, radius, bg);
        }
        let width = bounds.size.width();
        let column_widths = self.column_widths(width);
        let origins = Self::column_origins(&column_widths);

        // Pinned header, reusing the titles shaped during layout when the
        // paint style matches; a differing style reshapes this frame.
        let header = Rect::new(bounds.origin, size(width, self.header_height));
        context.fill_rect(
            header,
            crate::glass::glass_tint(theme.control_background(), theme),
        );
        let header_style = TextStyle::new_with_font(environment.font_for(style), foreground);
        let cached = self
            .header_cache
            .as_ref()
            .filter(|(cached_style, layouts)| {
                *cached_style == header_style && layouts.len() == self.columns.len()
            })
            .map(|(_, layouts)| layouts);
        context.with_clip(header, |context| {
            for column in 0..self.columns.len() {
                let cell = Rect::new(
                    Point::new(bounds.origin.x + origins[column], bounds.origin.y),
                    size(column_widths[column], self.header_height),
                );
                let layout = cached.map_or_else(
                    || {
                        Arc::new(environment.text_shaper().layout(
                            self.columns[column].title(),
                            &header_style,
                            None,
                        ))
                    },
                    |layouts| Arc::clone(&layouts[column]),
                );
                context.with_clip(cell.inset(horizontal_insets()), |context| {
                    context.draw_text(
                        layout,
                        Point::new(cell.origin.x + HORIZONTAL_PADDING, cell.origin.y + 7.0),
                    );
                });
            }
        });

        // Virtualized body.
        let body = Rect::new(
            Point::new(bounds.origin.x, bounds.origin.y + self.header_height),
            size(width, self.body_height()),
        );
        let selected = self.selected.get();
        context.with_clip(body, |context| {
            for row in &self.visible {
                let flat = &self.flat[row.index];
                let row_bounds = Rect::new(
                    Point::new(body.origin.x, body.origin.y + row.y),
                    size(width, self.row_height),
                );
                let focused = self.keyboard_focus && self.cursor == Some(row.index);
                if selected.as_deref() == Some(flat.id.as_str()) {
                    context.fill_rect(row_bounds, theme.selection());
                } else if self.hovered_row == Some(row.index) {
                    context.fill_rect(row_bounds, theme.control_hover_background());
                } else if focused {
                    context.fill_rect(row_bounds, focus_tint(theme));
                }
                if focused {
                    paint_focus_bar(context, row_bounds, accent);
                }
                for (column, layout) in row.layouts.iter().enumerate() {
                    let cell = Rect::new(
                        Point::new(body.origin.x + origins[column], row_bounds.origin.y),
                        size(column_widths[column], self.row_height),
                    );
                    let layout = if layout.color() == foreground {
                        Arc::clone(layout)
                    } else {
                        Arc::new((**layout).clone().with_color(foreground))
                    };
                    let text_height = layout.size().height();
                    let y = cell.origin.y + (self.row_height - text_height) / 2.0;
                    if column == 0 {
                        #[allow(clippy::cast_precision_loss)]
                        let twisty_x = cell.origin.x + LEFT_PADDING + flat.depth as f32 * INDENT;
                        if flat.has_children {
                            paint_twisty(
                                context,
                                Point::new(
                                    twisty_x + (TWISTY_WIDTH - 8.0) / 2.0,
                                    row_bounds.origin.y + (self.row_height - 8.0) / 2.0,
                                ),
                                flat.expanded,
                                foreground,
                            );
                        }
                        context.with_clip(cell.inset(horizontal_insets()), |context| {
                            context.draw_text(layout, Point::new(twisty_x + TWISTY_WIDTH, y));
                        });
                    } else {
                        context.with_clip(cell.inset(horizontal_insets()), |context| {
                            context.draw_text(
                                layout,
                                Point::new(cell.origin.x + HORIZONTAL_PADDING, y),
                            );
                        });
                    }
                }
            }
        });
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer)
                if pointer.button == Some(PointerButton::Secondary) =>
            {
                context.request_focus();
                if let Some(index) = self.row_at(pointer.position) {
                    self.select_row(index, context, true);
                }
                self.context_menu_requested.emit(&pointer.position);
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                context.request_focus();
                let Some(index) = self.row_at(pointer.position) else {
                    return EventStatus::Ignored;
                };
                if self.twisty_at(index, pointer.position) {
                    self.toggle_row(index, context, true);
                    return EventStatus::Handled;
                }
                let now = Instant::now();
                let double = self.last_click.is_some_and(|(when, place)| {
                    now.duration_since(when) <= DOUBLE_CLICK_INTERVAL
                        && (pointer.position.x - place.x).abs() < 4.0
                        && (pointer.position.y - place.y).abs() < 4.0
                });
                self.last_click = Some((now, pointer.position));
                self.select_row(index, context, true);
                if double {
                    self.activated.emit(&self.flat[index].id.clone());
                }
                EventStatus::Handled
            }
            InputEvent::PointerMove(pointer) => {
                let hovered = self.row_at(pointer.position);
                if hovered != self.hovered_row {
                    self.hovered_row = hovered;
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::PointerLeave(_) => {
                if self.hovered_row.take().is_some() {
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::Wheel(wheel) => {
                let vertical = match wheel.delta {
                    WheelDelta::Pixels(delta) => delta.y,
                    WheelDelta::Lines(delta) => delta.y * self.row_height * 3.0,
                };
                let old = self.offset.get();
                self.offset
                    .set((old - vertical).clamp(0.0, self.max_scroll()));
                if (self.offset.get() - old).abs() <= f32::EPSILON {
                    return EventStatus::Ignored;
                }
                context.request_layout();
                // Consumed the scroll; do not also scroll an ancestor container.
                context.stop_propagation();
                EventStatus::Handled
            }
            InputEvent::KeyDown(key) => self.handle_key(key, context),
            InputEvent::FocusChanged(focus) => {
                self.keyboard_focus = focus.focused == Some(context.current_target());
                context.request_redraw();
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn focus_style(&self) -> Option<FocusStyle> {
        // The panel takes an accent focus border so keyboard focus shows even
        // with no focused row; the row keeps its tint and leading bar beneath.
        Some(FocusStyle::Border)
    }

    fn accessibility(&self) -> Accessibility {
        let value = self
            .selected
            .get()
            .and_then(|id| self.flat.iter().find(|row| row.id == id))
            .map(|row| {
                let data = self.data.borrow();
                let cells = data
                    .rows
                    .get(row.source)
                    .map(|row| row.cells.join(", "))
                    .unwrap_or_default();
                format!("{}: {cells}", row.id)
            })
            .unwrap_or_default();
        let accessibility = Accessibility::new(AccessibilityRole::Table)
            .with_value(value)
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(
                AccessibilityActions::FOCUS
                    | AccessibilityActions::SELECT
                    | AccessibilityActions::EXPAND
                    | AccessibilityActions::COLLAPSE
                    | AccessibilityActions::INCREMENT
                    | AccessibilityActions::DECREMENT,
            );
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility,
        }
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        if self.flat.is_empty() {
            return false;
        }
        if matches!(
            action,
            AccessibilityAction::Increment | AccessibilityAction::Decrement
        ) {
            // Like the arrow keys: walk the flattened rows from the cursor.
            let cursor = self
                .cursor
                .filter(|&cursor| cursor < self.flat.len())
                .unwrap_or(0);
            let next = if matches!(action, AccessibilityAction::Increment) {
                (cursor + 1).min(self.flat.len() - 1)
            } else {
                cursor.saturating_sub(1)
            };
            self.select_row_inner(next, true);
            return true;
        }
        let Some(cursor) = self.cursor else {
            return false;
        };
        let Some(row) = self.flat.get(cursor) else {
            return false;
        };
        match action {
            AccessibilityAction::Select => {
                let id = row.id.clone();
                if self.selected.get().as_deref() != Some(id.as_str()) {
                    self.selected.set(Some(id));
                }
                true
            }
            AccessibilityAction::Expand => {
                if !row.has_children || row.expanded {
                    return false;
                }
                let id = row.id.clone();
                self.expand(&id);
                true
            }
            AccessibilityAction::Collapse => {
                if !row.has_children || !row.expanded {
                    return false;
                }
                let id = row.id.clone();
                self.collapse(&id);
                true
            }
            _ => false,
        }
    }

    fn accessibility_children(&self) -> Vec<Accessibility> {
        // Only the visible window becomes semantic children; a huge source
        // must not materialize a node per row.
        let selected = self.selected.get();
        let data = self.data.borrow();
        let count = self.flat.len();
        (self.first_visible()..self.last_visible())
            .map(|index| {
                let row = &self.flat[index];
                let cells = data
                    .rows
                    .get(row.source)
                    .map_or(&[] as &[String], |row| row.cells.as_slice());
                let top = self.header_height + self.index_offset(index) - self.offset.get();
                let mut child = Accessibility::new(AccessibilityRole::Row)
                    .with_label(cells.join(", "))
                    .with_pos_in_set(index + 1, count)
                    .with_actions(AccessibilityActions::SELECT | AccessibilityActions::CLICK)
                    .with_bounds(Rect::new(
                        Point::new(0.0, top),
                        size(self.viewport.width(), self.row_height),
                    ));
                if selected.as_deref() == Some(row.id.as_str()) {
                    child.states |= AccessibilityState::SELECTED;
                }
                if row.has_children {
                    if row.expanded {
                        child.states |= AccessibilityState::EXPANDED;
                        child.actions |= AccessibilityActions::COLLAPSE;
                    } else {
                        child.states |= AccessibilityState::COLLAPSED;
                        child.actions |= AccessibilityActions::EXPAND;
                    }
                }
                child
            })
            .collect()
    }

    fn accessibility_child_action(&mut self, index: usize, action: &AccessibilityAction) -> bool {
        // Children cover the same visible window the snapshot was built from.
        let index = self.first_visible() + index;
        let Some(row) = self.flat.get(index) else {
            return false;
        };
        match action {
            AccessibilityAction::Select | AccessibilityAction::Click => {
                self.select_row_inner(index, matches!(action, AccessibilityAction::Click));
                true
            }
            AccessibilityAction::Expand | AccessibilityAction::Collapse => {
                let expand = matches!(action, AccessibilityAction::Expand);
                if !row.has_children || row.expanded == expand {
                    return false;
                }
                let id = row.id.clone();
                if expand {
                    self.expand(&id);
                } else {
                    self.collapse(&id);
                }
                self.cursor = self.flat.iter().position(|row| row.id == id);
                true
            }
            _ => false,
        }
    }
}

/// Hashes the painted identity of a row: its id, geometry, expansion state,
/// and cell texts. Moving the row or scrolling never changes the key.
fn row_key(row: &FlatRow, cells: &[String]) -> u64 {
    let mut hasher = DefaultHasher::new();
    row.id.hash(&mut hasher);
    row.depth.hash(&mut hasher);
    row.has_children.hash(&mut hasher);
    row.expanded.hash(&mut hasher);
    cells.hash(&mut hasher);
    hasher.finish()
}

/// Keeps a scroll offset finite and non-negative; the dynamic upper bound is
/// applied at layout once the content and viewport are measured.
fn normalize_offset(offset: f32) -> f32 {
    if offset.is_finite() {
        offset.max(0.0)
    } else {
        0.0
    }
}

fn horizontal_insets() -> drawen_core::Insets {
    drawen_core::Insets::new(0.0, HORIZONTAL_PADDING, 0.0, HORIZONTAL_PADDING)
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0))
        .expect("tree table sizes are non-negative and finite")
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use drawen_core::{
        Color, KeyCode, Modifiers, PointerButtons, PointerEvent, WheelDelta, WheelEvent,
    };
    use drawen_render::{DisplayCommand, DisplayList};
    use drawen_ui::{LightTheme, Theme, UiEnvironment, UiRuntime};

    use super::*;

    /// A light theme with taller rows, to prove the metrics drive geometry.
    struct TallRows(LightTheme);

    impl Theme for TallRows {
        fn background(&self) -> Color {
            self.0.background()
        }
        fn foreground(&self) -> Color {
            self.0.foreground()
        }
        fn accent(&self) -> Color {
            self.0.accent()
        }
        fn spacing(&self) -> f32 {
            self.0.spacing()
        }
        fn font_size(&self) -> f32 {
            self.0.font_size()
        }
        fn corner_radius(&self) -> f32 {
            self.0.corner_radius()
        }
        fn row_height(&self) -> f32 {
            40.0
        }
        fn header_height(&self) -> f32 {
            36.0
        }
    }

    fn pointer(position: Point) -> PointerEvent {
        PointerEvent {
            pointer_id: drawen_core::PointerId(1),
            position,
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        }
    }

    fn viewport(width: f32, height: f32) -> Constraints {
        Constraints::tight(size(width, height)).expect("valid viewport constraints")
    }

    fn key_event(key: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(key),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    fn repeat_key_event(key: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(key),
            code: KeyCode::Unidentified,
            repeat: true,
            modifiers: Modifiers::NONE,
        })
    }

    fn columns() -> Vec<Column> {
        vec![Column::new("Name", 200.0), Column::new("Size", 80.0)]
    }

    fn sample_table() -> TreeTable {
        TreeTable::new(
            columns(),
            vec![
                TreeTableRow::new("src", vec!["Source".into(), "—".into()]),
                TreeTableRow::new("main", vec!["main.rs".into(), "2 KB".into()]).with_parent("src"),
                TreeTableRow::new("lib", vec!["lib.rs".into(), "1 KB".into()]).with_parent("src"),
                TreeTableRow::new("docs", vec!["Docs".into(), "—".into()]),
            ],
        )
    }

    fn painted(table: TreeTable, width: f32, height: f32) -> (UiRuntime, DisplayList) {
        let mut runtime = UiRuntime::new(table);
        runtime
            .layout(viewport(width, height))
            .expect("tree table layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("tree table paint succeeds");
        (runtime, list)
    }

    fn text_count(list: &DisplayList) -> usize {
        list.commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::DrawText { .. }))
            .count()
    }

    fn text_origin(list: &DisplayList, text: &str) -> Point {
        list.commands()
            .iter()
            .find_map(|command| match command {
                DisplayCommand::DrawText { layout, origin } if layout.text() == text => {
                    Some(*origin)
                }
                _ => None,
            })
            .expect("the text is painted")
    }

    #[test]
    fn collapsed_branches_paint_only_roots() {
        let (_, list) = painted(sample_table(), 320.0, 240.0);
        // Two header titles plus two cells for each of the two root rows.
        assert_eq!(text_count(&list), 2 + 4);
    }

    #[test]
    fn clicking_the_twisty_expands_and_emits_toggled() {
        let table = sample_table();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = table.toggled().subscribe({
            let observed = Rc::clone(&observed);
            move |event| observed.borrow_mut().push(event.clone())
        });
        let (mut runtime, list) = painted(table, 320.0, 240.0);
        assert_eq!(text_count(&list), 6);
        // The twisty of the first root row sits at the left padding.
        let position = Point::new(
            LEFT_PADDING + 2.0,
            DEFAULT_HEADER_HEIGHT + DEFAULT_ROW_HEIGHT / 2.0,
        );
        let down = InputEvent::PointerDown(pointer(position));
        assert_eq!(runtime.dispatch_event(&down), EventStatus::Handled);
        assert_eq!(*observed.borrow(), vec![("src".to_string(), true)]);
        runtime
            .layout(viewport(320.0, 240.0))
            .expect("tree table relayout succeeds");
        let mut expanded = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut expanded))
            .expect("tree table repaint succeeds");
        // Four visible rows now: src, main, lib, docs.
        assert_eq!(text_count(&expanded), 2 + 8);
    }

    #[test]
    fn clicking_a_row_selects_it_and_emits_changed() {
        let table = sample_table();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = table.changed().subscribe({
            let observed = Rc::clone(&observed);
            move |selection| observed.borrow_mut().push(selection.clone())
        });
        let selected = table.selected();
        let (mut runtime, _) = painted(table, 320.0, 240.0);
        // The second root row (docs), well past the twisty zone.
        let position = Point::new(120.0, DEFAULT_HEADER_HEIGHT + DEFAULT_ROW_HEIGHT * 1.5);
        let down = InputEvent::PointerDown(pointer(position));
        assert_eq!(runtime.dispatch_event(&down), EventStatus::Handled);
        assert_eq!(selected.get().as_deref(), Some("docs"));
        assert_eq!(*observed.borrow(), vec![Some("docs".to_string())]);
    }

    #[test]
    fn secondary_press_selects_the_row_and_requests_a_context_menu() {
        let table = sample_table();
        let requests = Rc::new(RefCell::new(Vec::new()));
        let _subscription = table.context_menu_requested().subscribe({
            let requests = Rc::clone(&requests);
            move |point| requests.borrow_mut().push(*point)
        });
        let selected = table.selected();
        let (mut runtime, _) = painted(table, 320.0, 240.0);
        // The second root row (docs), well past the twisty zone.
        let position = Point::new(120.0, DEFAULT_HEADER_HEIGHT + DEFAULT_ROW_HEIGHT * 1.5);
        let mut event = pointer(position);
        event.button = Some(PointerButton::Secondary);
        event.buttons = PointerButtons::SECONDARY;
        assert_eq!(
            runtime.dispatch_event(&InputEvent::PointerDown(event)),
            EventStatus::Handled
        );
        assert_eq!(selected.get().as_deref(), Some("docs"));
        assert_eq!(*requests.borrow(), vec![position]);
    }

    #[test]
    fn double_click_activates_the_row() {
        let table = sample_table();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = table.activated().subscribe({
            let observed = Rc::clone(&observed);
            move |id| observed.borrow_mut().push(id.clone())
        });
        let (mut runtime, _) = painted(table, 320.0, 240.0);
        let position = Point::new(120.0, DEFAULT_HEADER_HEIGHT + DEFAULT_ROW_HEIGHT * 1.5);
        let down = InputEvent::PointerDown(pointer(position));
        runtime.dispatch_event(&down);
        runtime.dispatch_event(&down);
        assert_eq!(*observed.borrow(), vec!["docs".to_string()]);
    }

    #[test]
    fn unhandled_keys_leave_the_selection_alone() {
        let table = sample_table();
        let selected = table.selected();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = table.changed().subscribe({
            let observed = Rc::clone(&observed);
            move |id| observed.borrow_mut().push(id.clone())
        });
        let (mut runtime, _) = painted(table, 320.0, 240.0);
        runtime
            .focus_widget(runtime.root())
            .expect("tree table accepts focus");
        let character = InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Character("x".to_owned()),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        assert!(!runtime.dispatch_event(&character).is_handled());
        assert_eq!(selected.get(), None);
        assert!(observed.borrow().is_empty());
        // A navigation key still selects the row it lands on.
        runtime.dispatch_event(&key_event(NamedKey::ArrowDown));
        assert_eq!(selected.get().as_deref(), Some("docs"));
        assert_eq!(*observed.borrow(), vec![Some("docs".to_string())]);
    }

    #[test]
    fn arrow_repeat_keeps_stepping_while_activation_ignores_repeat() {
        let mut rows: Vec<TreeTableRow> = (0..5)
            .map(|index| {
                TreeTableRow::new(
                    format!("r{index}"),
                    vec![format!("Row {index}"), "—".into()],
                )
            })
            .collect();
        rows.push(TreeTableRow::new("child", vec!["Child".into(), "—".into()]).with_parent("r0"));
        let table = TreeTable::new(columns(), rows);
        let selected = table.selected();
        let activated = table.activated();
        let entered = Rc::new(RefCell::new(Vec::new()));
        let _subscription = activated.subscribe({
            let entered = Rc::clone(&entered);
            move |id| entered.borrow_mut().push(id.clone())
        });
        let toggled = table.toggled();
        let expansions = Rc::new(RefCell::new(Vec::new()));
        let _subscription = toggled.subscribe({
            let expansions = Rc::clone(&expansions);
            move |event| expansions.borrow_mut().push(event.clone())
        });
        let (mut runtime, _) = painted(table, 320.0, 240.0);
        runtime
            .focus_widget(runtime.root())
            .expect("tree table accepts focus");
        runtime.dispatch_event(&key_event(NamedKey::ArrowDown));
        runtime.dispatch_event(&repeat_key_event(NamedKey::ArrowDown));
        assert_eq!(selected.get().as_deref(), Some("r2"));
        runtime.dispatch_event(&key_event(NamedKey::Enter));
        runtime.dispatch_event(&repeat_key_event(NamedKey::Enter));
        assert_eq!(*entered.borrow(), vec!["r2".to_string()]);
        // Space expands the branch once; auto-repeat must not collapse it.
        runtime.dispatch_event(&key_event(NamedKey::Home));
        runtime.dispatch_event(&key_event(NamedKey::Space));
        runtime.dispatch_event(&repeat_key_event(NamedKey::Space));
        assert_eq!(*expansions.borrow(), vec![("r0".to_string(), true)]);
    }

    #[test]
    fn page_keys_step_through_the_flat_rows() {
        let rows: Vec<TreeTableRow> = (0..20)
            .map(|index| {
                TreeTableRow::new(
                    format!("r{index}"),
                    vec![format!("Row {index}"), "—".into()],
                )
            })
            .collect();
        let table = TreeTable::new(columns(), rows);
        let selected = table.selected();
        let (mut runtime, _) = painted(table, 320.0, 240.0);
        runtime
            .focus_widget(runtime.root())
            .expect("tree table accepts focus");
        // A 210-pixel body with 28-pixel rows pages seven rows at a time.
        runtime.dispatch_event(&key_event(NamedKey::PageDown));
        assert_eq!(selected.get().as_deref(), Some("r7"));
        runtime.dispatch_event(&key_event(NamedKey::PageDown));
        assert_eq!(selected.get().as_deref(), Some("r14"));
        runtime.dispatch_event(&key_event(NamedKey::PageUp));
        assert_eq!(selected.get().as_deref(), Some("r7"));
        runtime.dispatch_event(&key_event(NamedKey::End));
        assert_eq!(selected.get().as_deref(), Some("r19"));
        runtime.dispatch_event(&key_event(NamedKey::PageUp));
        assert_eq!(selected.get().as_deref(), Some("r12"));
        runtime.dispatch_event(&key_event(NamedKey::Home));
        assert_eq!(selected.get().as_deref(), Some("r0"));
    }

    #[test]
    fn arrow_keys_expand_collapse_and_step_through_the_tree() {
        let table = sample_table();
        let toggled = table.toggled();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = toggled.subscribe({
            let observed = Rc::clone(&observed);
            move |event| observed.borrow_mut().push(event.clone())
        });
        let selected = table.selected();
        let (mut runtime, _) = painted(table, 320.0, 240.0);
        runtime
            .focus_widget(runtime.root())
            .expect("tree table accepts focus");
        // Cursor starts at the first root; Right expands it.
        runtime.dispatch_event(&key_event(NamedKey::ArrowRight));
        assert_eq!(selected.get().as_deref(), Some("src"));
        assert_eq!(*observed.borrow(), vec![("src".to_string(), true)]);
        // Right again steps into the first child.
        runtime.dispatch_event(&key_event(NamedKey::ArrowRight));
        assert_eq!(selected.get().as_deref(), Some("main"));
        // Left on a leaf steps back to the parent.
        runtime.dispatch_event(&key_event(NamedKey::ArrowLeft));
        assert_eq!(selected.get().as_deref(), Some("src"));
        // Left on an open branch collapses it.
        runtime.dispatch_event(&key_event(NamedKey::ArrowLeft));
        assert_eq!(observed.borrow().last(), Some(&("src".to_string(), false)));
        // Down moves to the next root.
        runtime.dispatch_event(&key_event(NamedKey::ArrowDown));
        assert_eq!(selected.get().as_deref(), Some("docs"));
    }

    #[test]
    fn end_scrolls_to_the_last_row_and_home_returns() {
        let rows: Vec<TreeTableRow> = (0..40)
            .map(|index| TreeTableRow::new(format!("r{index}"), vec![format!("Row {index}")]))
            .collect();
        let table = TreeTable::new(vec![Column::new("Name", 200.0)], rows);
        let selected = table.selected();
        let offset = table.offset();
        let (mut runtime, _) = painted(table, 320.0, 100.0);
        runtime
            .focus_widget(runtime.root())
            .expect("tree table accepts focus");
        runtime.dispatch_event(&key_event(NamedKey::End));
        assert_eq!(selected.get().as_deref(), Some("r39"));
        assert!(offset.get() > 0.0, "the body scrolled to the last row");
        runtime.dispatch_event(&key_event(NamedKey::Home));
        assert_eq!(selected.get().as_deref(), Some("r0"));
        assert_eq!(offset.get(), 0.0);
    }

    #[test]
    fn wheel_scrolls_and_clamps_at_the_ends() {
        let rows: Vec<TreeTableRow> = (0..40)
            .map(|index| TreeTableRow::new(format!("r{index}"), vec![format!("Row {index}")]))
            .collect();
        let table = TreeTable::new(vec![Column::new("Name", 200.0)], rows);
        let offset = table.offset();
        let (mut runtime, _) = painted(table, 320.0, 100.0);
        let wheel = InputEvent::Wheel(WheelEvent {
            position: Point::new(160.0, 60.0),
            delta: WheelDelta::Pixels(Point::new(0.0, -5000.0)),
            modifiers: Modifiers::NONE,
        });
        assert_eq!(runtime.dispatch_event(&wheel), EventStatus::Handled);
        let max = 40.0 * DEFAULT_ROW_HEIGHT - (100.0 - DEFAULT_HEADER_HEIGHT);
        assert!(
            (offset.get() - max).abs() < f32::EPSILON,
            "clamped at the bottom"
        );
        // The wheel requested layout; the next frame lays out before events.
        runtime
            .layout(viewport(320.0, 100.0))
            .expect("tree table relayout succeeds");
        let up = InputEvent::Wheel(WheelEvent {
            position: Point::new(160.0, 60.0),
            delta: WheelDelta::Pixels(Point::new(0.0, 5000.0)),
            modifiers: Modifiers::NONE,
        });
        assert_eq!(runtime.dispatch_event(&up), EventStatus::Handled);
        assert_eq!(offset.get(), 0.0, "clamped at the top");
    }

    #[test]
    fn handle_replacement_prunes_vanished_selections_and_expansion() {
        let mut table = sample_table();
        table.expand("src");
        table.set_selected(Some("main"));
        let handle = table.handle();
        let selected = table.selected();
        let (mut runtime, _) = painted(table, 320.0, 240.0);
        assert_eq!(selected.get().as_deref(), Some("main"));
        handle.set_rows(vec![TreeTableRow::new("other", vec!["Other".into()])]);
        runtime.invalidate_layout();
        runtime
            .layout(viewport(320.0, 240.0))
            .expect("tree table relayout succeeds");
        assert_eq!(selected.get(), None);

        // Expansion ids prune on replacement too, even before layout.
        let mut table = sample_table();
        table.expand("src");
        assert!(table.is_expanded("src"));
        table.set_rows(vec![TreeTableRow::new("other", vec!["Other".into()])]);
        assert!(!table.is_expanded("src"));
        assert_eq!(table.row_count(), 1);
    }

    #[test]
    fn a_selection_hidden_by_collapse_keeps_its_id() {
        let mut table = sample_table();
        table.expand("src");
        table.set_selected(Some("main"));
        assert_eq!(table.row_count(), 4);
        table.collapse("src");
        assert_eq!(table.row_count(), 2);
        let selected = table.selected();
        let (_, _) = painted(table, 320.0, 240.0);
        assert_eq!(selected.get().as_deref(), Some("main"));
    }

    #[test]
    fn offset_normalizes_and_binds() {
        let state = Property::new(30.0_f32);
        let table = sample_table();
        let offset = table.offset();
        let mut runtime = UiRuntime::new(table);
        let _binding = runtime.bind_layout(&offset, &state);
        runtime
            .layout(viewport(320.0, 240.0))
            .expect("tree table layout succeeds");
        // Four collapsed roots fit the body; the offset clamps to zero.
        assert_eq!(offset.get(), 0.0);
        offset.set(-5.0);
        assert_eq!(offset.get(), 0.0);
        offset.set(f32::NAN);
        assert_eq!(offset.get(), 0.0);
    }

    #[test]
    fn repaint_reuses_shaped_rows_until_the_content_changes() {
        let table = sample_table();
        let handle = table.handle();
        let (mut runtime, first) = painted(table, 320.0, 240.0);
        let mut second = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut second))
            .expect("tree table repaint succeeds");
        let texts = |list: &DisplayList| -> Vec<Arc<TextLayout>> {
            list.commands()
                .iter()
                .filter_map(|command| match command {
                    DisplayCommand::DrawText { layout, .. } => Some(Arc::clone(layout)),
                    _ => None,
                })
                .collect()
        };
        let before = texts(&first);
        let after = texts(&second);
        assert!(before.iter().zip(&after).all(|(a, b)| Arc::ptr_eq(a, b)));
        handle.set_rows(vec![TreeTableRow::new("src", vec!["Changed".into()])]);
        runtime.invalidate_layout();
        runtime
            .layout(viewport(320.0, 240.0))
            .expect("tree table relayout succeeds");
        let mut third = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut third))
            .expect("tree table repaint succeeds");
        assert!(!Arc::ptr_eq(&texts(&first)[2], &texts(&third)[2]));
    }

    #[test]
    fn columns_scale_proportionally_to_the_width() {
        let table = sample_table();
        let widths = table.column_widths(280.0);
        assert_eq!(widths.len(), 2);
        assert!((widths[0] - 200.0).abs() < f32::EPSILON);
        assert!((widths[1] - 80.0).abs() < f32::EPSILON);
        let widths = table.column_widths(560.0);
        assert!((widths[0] - 400.0).abs() < f32::EPSILON);
        assert!((widths[1] - 160.0).abs() < f32::EPSILON);
    }

    #[test]
    fn accessibility_reports_the_selected_row() {
        let mut table = sample_table().with_label("Files");
        table.set_selected(Some("docs"));
        let accessibility = table.accessibility();
        assert_eq!(accessibility.label.as_deref(), Some("Files"));
        assert_eq!(accessibility.value.as_deref(), Some("docs: Docs, —"));
    }

    #[test]
    fn rows_are_named_tree_rows_with_expand_and_select_actions() {
        let table = sample_table();
        let selected = table.selected();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = table.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |id| changes.borrow_mut().push(id.clone())
        });
        let mut runtime = UiRuntime::new(table);
        runtime
            .layout(viewport(320.0, 240.0))
            .expect("tree table layout succeeds");
        let root = runtime.root();
        let snapshot = runtime.semantic_tree();
        let children = snapshot.node(root).expect("table").children().to_vec();
        // Collapsed branches expose only the two roots.
        assert_eq!(children.len(), 2);
        let src = snapshot.node(children[0]).expect("branch row");
        assert_eq!(src.label(), Some("Source, —"));
        assert!(src.states().contains(AccessibilityState::COLLAPSED));
        assert!(src.actions().contains(AccessibilityActions::EXPAND));

        // Expanding the branch reveals its child rows.
        assert!(runtime.perform_accessibility_action(children[0], &AccessibilityAction::Expand));
        let snapshot = runtime.semantic_tree();
        let children = snapshot.node(root).expect("table").children().to_vec();
        assert_eq!(children.len(), 4);
        assert_eq!(
            snapshot.node(children[1]).expect("child row").label(),
            Some("main.rs, 2 KB")
        );
        assert!(
            snapshot
                .node(children[0])
                .expect("branch row")
                .states()
                .contains(AccessibilityState::EXPANDED)
        );

        // Clicking a row selects it and emits the user-only signal.
        assert!(runtime.perform_accessibility_action(children[1], &AccessibilityAction::Click));
        assert_eq!(selected.get().as_deref(), Some("main"));
        assert_eq!(*changes.borrow(), vec![Some("main".to_owned())]);
        // Increment walks the flattened rows like ArrowDown.
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Increment));
        assert_eq!(selected.get().as_deref(), Some("lib"));

        // Collapsing hides the children again; a leaf declines Expand.
        assert!(runtime.perform_accessibility_action(children[0], &AccessibilityAction::Collapse));
        let snapshot = runtime.semantic_tree();
        let children = snapshot.node(root).expect("table").children().to_vec();
        assert_eq!(children.len(), 2);
        assert!(!runtime.perform_accessibility_action(children[1], &AccessibilityAction::Expand));
    }

    #[test]
    fn theme_row_height_sets_the_laid_out_row_pitch() {
        let mut runtime =
            UiRuntime::with_environment(sample_table(), UiEnvironment::new(TallRows(LightTheme)));
        runtime
            .layout(viewport(320.0, 240.0))
            .expect("tree table layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("tree table paint succeeds");
        // The two root rows sit one themed row height apart, not the default.
        let pitch = text_origin(&list, "Docs").y - text_origin(&list, "Source").y;
        assert!((pitch - TallRows(LightTheme).row_height()).abs() < f32::EPSILON);
    }
}
