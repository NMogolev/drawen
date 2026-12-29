//! Data-driven virtualized list and table controls.
//!
//! Unlike [`crate::ListView`], these controls own their row data. Only the rows
//! intersecting the viewport are shaped and painted, row visuals are cached by
//! stable key, and keyboard navigation keeps the focused row visible.

use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use drawen_core::{
    Color, Constraints, FocusChanged, InputEvent, Key, Modifiers, NamedKey, Point, PointerButton,
    PointerEvent, Rect, Size, WheelDelta,
};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, DssStyle, EventContext, EventPhase, EventStatus, FocusStyle, LayoutContext,
    LayoutResult, Property, PropertyRegistration, Scrollbar, ScrollbarAxis, ScrollbarGeometry,
    ScrollbarMetrics, ScrollbarPress, Signal, StyleTarget, Theme, UiEnvironment, Widget,
};

use crate::row_focus::{focus_tint, paint_focus_bar};
use crate::text_editor::TextEditor;

const DEFAULT_WIDTH: f32 = 240.0;
const DEFAULT_HEIGHT: f32 = 180.0;
const DEFAULT_ROW_HEIGHT: f32 = 28.0;
const DEFAULT_HEADER_HEIGHT: f32 = 30.0;
const HORIZONTAL_PADDING: f32 = 10.0;
const ROW_VERTICAL_PADDING: f32 = 4.0;
const OVERSCAN: usize = 1;
const CACHE_LIMIT: usize = 2048;
const MIN_COLUMN_WIDTH: f32 = 24.0;
const RESIZE_GRIP: f32 = 4.0;
const DOUBLE_CLICK_INTERVAL: Duration = Duration::from_millis(400);
const ACTION_PADDING: f32 = 8.0;

/// Fenwick tree over row heights: O(log n) offsets, updates, and row lookup.
///
/// Heights are stored in `f64` so a million-row content extent does not drift
/// the way repeated `f32` accumulation would.
#[derive(Default)]
struct HeightIndex {
    tree: Vec<f64>,
    len: usize,
}

impl HeightIndex {
    fn build(&mut self, heights: &[f64]) {
        self.len = heights.len();
        self.tree.clear();
        self.tree.resize(self.len + 1, 0.0);
        for (index, height) in heights.iter().enumerate() {
            self.tree[index + 1] = *height;
        }
        for index in 1..=self.len {
            let parent = index + (index & index.wrapping_neg());
            if parent <= self.len {
                self.tree[parent] += self.tree[index];
            }
        }
    }

    /// Appends `extra` zero-height rows, keeping existing partial sums valid.
    ///
    /// A new Fenwick node's range may reach back into the existing rows, so
    /// it starts from the sum of that overlap instead of zero; callers then
    /// [`Self::add`] each new row's height.
    fn extend(&mut self, extra: usize) {
        let old_len = self.len;
        self.tree.resize(old_len + extra + 1, 0.0);
        self.len = old_len + extra;
        for index in (old_len + 1)..=self.len {
            let lowbit = index & index.wrapping_neg();
            self.tree[index] =
                self.prefix(index.min(old_len)) - self.prefix((index - lowbit).min(old_len));
        }
    }

    /// Sum of the heights of rows `0..end`.
    fn prefix(&self, end: usize) -> f64 {
        let mut sum = 0.0;
        let mut index = end.min(self.len);
        while index > 0 {
            sum += self.tree[index];
            index -= index & index.wrapping_neg();
        }
        sum
    }

    fn total(&self) -> f64 {
        self.prefix(self.len)
    }

    fn add(&mut self, row: usize, delta: f64) {
        let mut index = row + 1;
        while index <= self.len {
            self.tree[index] += delta;
            index += index & index.wrapping_neg();
        }
    }

    /// Returns the row containing `y`, or `len` when `y` is past the content.
    fn row_at(&self, y: f64) -> usize {
        if y < 0.0 {
            return 0;
        }
        let mut index = 0usize;
        let mut remaining = y;
        let mut bit = (self.len + 1).next_power_of_two() >> 1;
        while bit > 0 {
            let next = index + bit;
            if next <= self.len && self.tree[next] <= remaining {
                remaining -= self.tree[next];
                index = next;
            }
            bit >>= 1;
        }
        index
    }
}

/// Pending scroll commands issued through a [`VirtualListHandle`].
#[derive(Default)]
struct ListCommands {
    prepended: usize,
    offset: Option<f32>,
    to_bottom: bool,
}

/// A UI-thread handle for scrolling and anchoring a [`VirtualList`].
///
/// The widget owns its data, so applications that prepend history or append
/// messages through a shared source (for example `Rc<RefCell<Vec<Message>>>`)
/// use this handle to keep the scroll position stable, then call
/// `UiRuntime::invalidate_layout` once per batch:
///
/// ```rust,ignore
/// messages.borrow_mut().splice(0..0, older);
/// list_handle.anchor_prepended(older_count);
/// runtime.invalidate_layout();
/// ```
#[derive(Clone)]
pub struct VirtualListHandle {
    commands: Rc<RefCell<ListCommands>>,
}

impl VirtualListHandle {
    /// Keeps the visible rows in place after `count` rows were prepended.
    ///
    /// The scroll offset grows by the prepended extent and selection indices
    /// shift with the data, so the row the user was reading does not jump.
    pub fn anchor_prepended(&self, count: usize) {
        self.commands.borrow_mut().prepended += count;
    }

    /// Requests an absolute scroll offset, clamped on the next layout.
    pub fn set_offset(&self, offset: f32) {
        self.commands.borrow_mut().offset = Some(offset);
    }

    /// Requests a scroll to the newest row on the next layout.
    pub fn scroll_to_bottom(&self) {
        self.commands.borrow_mut().to_bottom = true;
    }
}

/// Read-only data backing a [`VirtualList`].
pub trait VirtualDataSource {
    /// Returns the total number of rows.
    fn row_count(&self) -> usize;

    /// Returns a stable key for `row`.
    ///
    /// Keys must remain unchanged while the row's identity is unchanged. The
    /// control uses them to reuse shaped row visuals across frames.
    fn row_key(&self, row: usize) -> u64;

    /// Writes the row's display text into `buffer`.
    ///
    /// The control clears `buffer` before every call and reuses one allocation
    /// across rows and frames. Implementations should overwrite the buffer
    /// (`clone_from`, `push_str`, `write!`) instead of allocating a new string.
    fn row_text(&self, row: usize, buffer: &mut String);

    /// Returns an optional accessible name for the whole list.
    fn label(&self) -> Option<String> {
        None
    }
}

/// Read-only data backing a [`VirtualTable`].
pub trait VirtualTableSource {
    /// Returns the total number of rows.
    fn row_count(&self) -> usize;

    /// Returns a stable key for `row`.
    fn row_key(&self, row: usize) -> u64;

    /// Returns the total number of columns.
    fn column_count(&self) -> usize;

    /// Returns the column's header text.
    fn column_title(&self, column: usize) -> String;

    /// Returns the preferred column width in logical pixels.
    fn column_width(&self, column: usize) -> f32;

    /// Returns the text displayed in `row` and `column`.
    fn cell_text(&self, row: usize, column: usize) -> String;

    /// Returns an optional accessible name for the whole table.
    fn label(&self) -> Option<String> {
        None
    }
}

/// How a list or table interprets selection input.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub enum SelectionMode {
    /// Exactly zero or one row is selected.
    #[default]
    Single,
    /// Any number of rows can be selected with Control or Space.
    Multiple,
}

/// Selection and keyboard focus state shared by virtual list and table views.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SelectionModel {
    mode: SelectionMode,
    selected: BTreeSet<usize>,
    focused: Option<usize>,
    anchor: Option<usize>,
}

impl SelectionModel {
    /// Creates an empty single-selection model.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the selection mode.
    #[must_use]
    pub const fn mode(&self) -> SelectionMode {
        self.mode
    }

    /// Changes the selection mode, discarding extra selections when narrowing.
    pub fn set_mode(&mut self, mode: SelectionMode) {
        self.mode = mode;
        if mode == SelectionMode::Single && self.selected.len() > 1 {
            let retain = self
                .focused
                .or_else(|| self.selected.iter().next().copied());
            self.selected.clear();
            self.selected.extend(retain);
        }
    }

    /// Returns selected row indices in ascending order.
    #[must_use]
    pub fn selected(&self) -> &BTreeSet<usize> {
        &self.selected
    }

    /// Returns the row that owns keyboard focus.
    #[must_use]
    pub const fn focused(&self) -> Option<usize> {
        self.focused
    }

    /// Returns whether `row` is selected.
    #[must_use]
    pub fn contains(&self, row: usize) -> bool {
        self.selected.contains(&row)
    }

    /// Clears selection and focus.
    pub fn clear(&mut self) {
        self.selected.clear();
        self.focused = None;
        self.anchor = None;
    }

    /// Removes rows that no longer exist.
    pub fn retain(&mut self, count: usize) {
        self.selected.retain(|row| *row < count);
        if self.focused.is_some_and(|row| row >= count) {
            self.focused = count.checked_sub(1);
        }
        if self.anchor.is_some_and(|row| row >= count) {
            self.anchor = self.focused;
        }
    }

    /// Shifts every row index by `count`, for rows prepended to the data.
    pub fn shift(&mut self, count: usize) {
        self.selected = self.selected.iter().map(|row| row + count).collect();
        self.focused = self.focused.map(|row| row + count);
        self.anchor = self.anchor.map(|row| row + count);
    }

    /// Selects only `row` and moves keyboard focus to it.
    pub fn select_only(&mut self, row: usize) -> bool {
        let changed =
            self.focused != Some(row) || self.selected.len() != 1 || !self.selected.contains(&row);
        self.selected.clear();
        self.selected.insert(row);
        self.focused = Some(row);
        self.anchor = Some(row);
        changed
    }

    /// Extends the current range to `row`, preserving the range anchor.
    pub fn extend_to(&mut self, row: usize) -> bool {
        let anchor = self.anchor.unwrap_or(row);
        let range = anchor.min(row)..=anchor.max(row);
        let changed = self.focused != Some(row) || self.selected.len() != range.clone().count();
        self.selected.clear();
        self.selected.extend(range);
        self.focused = Some(row);
        changed
    }

    /// Toggles `row` without discarding the rest of the selection.
    pub fn toggle(&mut self, row: usize) -> bool {
        if self.selected.remove(&row) {
            if self.focused == Some(row) {
                self.focused = self.selected.iter().next_back().copied();
            }
        } else {
            self.selected.insert(row);
            self.focused = Some(row);
            self.anchor = Some(row);
        }
        true
    }

    /// Selects every row in `0..count`.
    pub fn select_all(&mut self, count: usize) -> bool {
        if count == 0 {
            return false;
        }
        self.selected = (0..count).collect();
        self.focused.get_or_insert(0);
        self.anchor = Some(self.focused.unwrap_or(0));
        true
    }

    /// Moves focus to `row`, selecting it in single-selection mode.
    pub fn focus(&mut self, row: usize, extend: bool) -> bool {
        if extend || self.mode == SelectionMode::Multiple {
            self.extend_to(row)
        } else {
            self.select_only(row)
        }
    }
}

/// A virtualized, selectable list backed by a [`VirtualDataSource`].
///
/// A secondary press selects the row under the pointer (unless it is already
/// part of the selection) and reports [`Self::context_menu_requested`]; the
/// press also bubbles, so wrapping the list in [`crate::ContextMenu`] opens a
/// menu without extra wiring.
///
/// By default every row uses the fixed height passed to [`Self::new`].
/// [`Self::with_variable_heights`] switches to measured, wrapped rows: the
/// height given at construction becomes the estimate for rows that have not
/// been shaped yet, a Fenwick tree keeps prefix offsets, and
/// [`VirtualListHandle::anchor_prepended`] preserves the reading position when
/// history is inserted above.
///
/// The scroll offset is a [`Property`]: bind application state to it with
/// `runtime.bind_layout(&list.offset(), &state.offset)`. The offset selects the
/// visible rows and their positions, so use `bind_layout`. The stored value is
/// kept finite and non-negative; the upper bound depends on the measured content
/// and viewport and is applied on the next layout. Read the scalar with
/// `list.offset().get()`. [`VirtualListHandle`] scroll commands and
/// [`Self::anchor_prepended`] write the same property, so a bound offset stays
/// consistent with programmatic scrolling. When the rows overflow, an overlay
/// scrollbar appears along the trailing edge: drag its thumb to scroll or
/// click the track to page by a viewport.
#[allow(clippy::struct_excessive_bools)]
pub struct VirtualList<D> {
    data: D,
    row_height: f32,
    offset: Property<f32>,
    viewport: Size,
    visible: Vec<VisibleRow>,
    cache: HashMap<u64, RowVisual>,
    /// Reusable scratch for `VirtualDataSource::row_text`, so refreshing the
    /// visible range never allocates a string per row per layout.
    text_buffer: String,
    selection: SelectionModel,
    selection_changed: Signal<BTreeSet<usize>>,
    activated: Signal<usize>,
    context_menu_requested: Signal<Point>,
    keyboard_focus: bool,
    dragging: bool,
    hovered_row: Option<usize>,
    bar: Scrollbar,
    bar_metrics: Option<ScrollbarMetrics>,
    variable: bool,
    measured: HashMap<u64, f32>,
    heights: HeightIndex,
    /// Row keys currently reflected in `heights`, so a refresh can tell an
    /// append or a value-only change from a structural shift.
    height_keys: Vec<u64>,
    /// Per-row heights currently reflected in `heights`; the Fenwick tree
    /// cannot read a single row cheaply, so deltas are computed against this.
    height_values: Vec<f64>,
    heights_dirty: bool,
    heights_snapshot: (usize, Option<u64>, Option<u64>),
    wrap_width: f32,
    commands: Rc<RefCell<ListCommands>>,
}

struct VisibleRow {
    index: usize,
    key: u64,
    layout: Arc<TextLayout>,
    y: f32,
    height: f32,
}

struct RowVisual {
    text: String,
    layout: Arc<TextLayout>,
}

impl<D: VirtualDataSource> VirtualList<D> {
    /// Creates a list backed by `data` with fixed row height.
    ///
    /// # Panics
    ///
    /// Panics when `row_height` is not finite and positive.
    #[must_use]
    pub fn new(data: D, row_height: f32) -> Self {
        assert!(
            row_height.is_finite() && row_height > 0.0,
            "virtual list row height must be finite and positive"
        );
        Self {
            data,
            row_height,
            offset: Property::normalized(0.0, normalize_offset),
            viewport: Size::ZERO,
            visible: Vec::new(),
            cache: HashMap::new(),
            text_buffer: String::new(),
            selection: SelectionModel::new(),
            selection_changed: Signal::new(),
            activated: Signal::new(),
            context_menu_requested: Signal::new(),
            keyboard_focus: false,
            dragging: false,
            hovered_row: None,
            bar: Scrollbar::new(),
            bar_metrics: None,
            variable: false,
            measured: HashMap::new(),
            heights: HeightIndex::default(),
            height_keys: Vec::new(),
            height_values: Vec::new(),
            heights_dirty: true,
            heights_snapshot: (0, None, None),
            wrap_width: 0.0,
            commands: Rc::new(RefCell::new(ListCommands::default())),
        }
    }

    /// Enables measured, wrapped rows with variable heights.
    ///
    /// The height passed to [`Self::new`] becomes the estimate for unmeasured
    /// rows. Visible rows wrap to the viewport width and their shaped height
    /// is retained by stable row key, so scrolling and prepending history keep
    /// using measured extents instead of re-estimating. Retention is bounded
    /// like the visual cache: rows evicted far outside the viewport fall back
    /// to the estimate when the height index is rebuilt.
    #[must_use]
    pub fn with_variable_heights(mut self, variable: bool) -> Self {
        self.variable = variable;
        self.heights_dirty = true;
        self
    }

    /// Returns a handle for scroll commands issued outside event handling.
    #[must_use]
    pub fn handle(&self) -> VirtualListHandle {
        VirtualListHandle {
            commands: Rc::clone(&self.commands),
        }
    }

    /// Returns the backing data.
    #[must_use]
    pub const fn data(&self) -> &D {
        &self.data
    }

    /// Returns mutable access to the backing data and invalidates row visuals.
    pub fn data_mut(&mut self) -> &mut D {
        self.cache.clear();
        self.heights_dirty = true;
        &mut self.data
    }

    /// Returns the selection model.
    #[must_use]
    pub const fn selection(&self) -> &SelectionModel {
        &self.selection
    }

    /// Returns mutable access to the selection model.
    pub fn selection_mut(&mut self) -> &mut SelectionModel {
        &mut self.selection
    }

    /// Emits the selected row set whenever selection changes.
    ///
    /// The signal borrows the live sorted set, so announcing even a million
    /// selected rows never copies them. Clone the set inside the listener to
    /// retain it beyond the callback.
    #[must_use]
    pub fn selection_changed(&self) -> Signal<BTreeSet<usize>> {
        self.selection_changed.clone()
    }

    /// Emits a row index when the user activates it with Enter or a double click.
    #[must_use]
    pub fn activated(&self) -> Signal<usize> {
        self.activated.clone()
    }

    /// Returns a signal emitted when a secondary press requests a context
    /// menu, with the press position in the list's local coordinates.
    ///
    /// The row under the press becomes selected unless it is already part of
    /// the selection. The event keeps bubbling, so a [`crate::ContextMenu`]
    /// wrapper opens its own menu; subscribe to this signal only for a custom
    /// overlay.
    #[must_use]
    pub fn context_menu_requested(&self) -> Signal<Point> {
        self.context_menu_requested.clone()
    }

    /// Returns the scroll offset property shared with this list.
    ///
    /// The stored value is finite and non-negative; the upper bound depends on
    /// the measured content and viewport and is applied on the next layout. Bind
    /// state with `runtime.bind_layout(&list.offset(), &state.offset)` and read
    /// the scalar with `list.offset().get()`. The property's `changed` signal
    /// fires on every write, including wheel scrolling, handle commands, and
    /// [`Self::anchor_prepended`].
    pub fn offset(&self) -> Property<f32> {
        self.offset.clone()
    }

    /// Returns the number of rows measured for the current viewport.
    #[must_use]
    pub fn visible_row_count(&self) -> usize {
        self.visible.len()
    }

    /// Returns the number of shaped rows retained for key-based reuse.
    #[must_use]
    pub fn cached_row_count(&self) -> usize {
        self.cache.len()
    }

    /// Returns the number of measured row heights retained for variable heights.
    #[must_use]
    pub fn measured_row_count(&self) -> usize {
        self.measured.len()
    }

    /// Sets the vertical scroll offset, clamped to the content bounds.
    ///
    /// Emits `offset().changed()` when the clamped offset differs. The upper bound
    /// is re-applied on the next layout once the content is measured.
    pub fn set_offset(&mut self, offset: f32) {
        let clamped = offset.clamp(0.0, self.max_offset());
        self.offset.set(clamped);
    }

    /// Keeps the visible rows in place after `count` rows were prepended.
    ///
    /// Prefer [`VirtualListHandle::anchor_prepended`] once the list has been
    /// appended to a runtime; this method serves the same purpose before that.
    pub fn anchor_prepended(&mut self, count: usize) {
        if count == 0 {
            return;
        }
        self.selection.shift(count);
        if self.variable {
            self.heights_dirty = true;
            self.sync_heights();
            #[allow(clippy::cast_possible_truncation)]
            {
                let extent = self.heights.prefix(count) as f32;
                self.offset.set(self.offset.get() + extent);
            }
        } else {
            self.offset
                .set(self.offset.get() + index_offset(count, self.row_height));
        }
    }

    /// Scrolls to the newest row.
    pub fn scroll_to_bottom(&mut self) {
        self.set_offset(f32::INFINITY);
    }

    fn max_offset(&mut self) -> f32 {
        self.sync_heights();
        (self.content_height() - self.viewport.height()).max(0.0)
    }

    /// A width change invalidates every wrapped measurement.
    fn invalidate_wrap_cache(&mut self) {
        if self.variable && (self.wrap_width - self.viewport.width()).abs() > f32::EPSILON {
            self.wrap_width = self.viewport.width();
            self.cache.clear();
            self.measured.clear();
            self.heights_dirty = true;
        }
    }

    /// Applies a user scroll, requesting layout only on a real change.
    fn scroll_user(&mut self, offset: f32, context: &mut EventContext<'_>) {
        let old = self.offset.get();
        self.set_offset(offset);
        if (self.offset.get() - old).abs() > f32::EPSILON {
            context.request_layout();
        }
    }

    /// The shared scrollbar geometry along the trailing edge, in local
    /// coordinates, present only while the rows overflow. Heights are synced
    /// by layout, so the paint path reads the index without mutating it.
    fn bar_geometry(&self) -> Option<ScrollbarGeometry> {
        ScrollbarGeometry::new(
            Rect::new(Point::ZERO, self.viewport),
            ScrollbarAxis::Vertical,
            self.bar_metrics?,
            self.offset.get(),
            (self.content_height() - self.viewport.height()).max(0.0),
            self.viewport.height(),
            self.content_height(),
        )
    }

    /// Handles a press on the scrollbar, which sits above the rows: it
    /// scrolls instead of selecting. Returns `Ignored` off the bar.
    fn press_bar(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if let InputEvent::PointerDown(pointer) = event {
            let max_offset = self.max_offset();
            if let Some(geometry) = self.bar_geometry()
                && let Some(press) =
                    self.bar
                        .press(pointer, &geometry, ScrollbarAxis::Vertical, max_offset)
            {
                context.request_focus();
                match press {
                    ScrollbarPress::Grab => {
                        context.capture_pointer(pointer.pointer_id);
                    }
                    ScrollbarPress::Track { direction, .. } => {
                        // A track click pages toward the click; the drag armed
                        // by the press is dropped because paging does not grab.
                        self.bar.cancel();
                        self.scroll_user(
                            self.offset.get() + direction * self.viewport.height(),
                            context,
                        );
                    }
                }
                context.stop_propagation();
                return EventStatus::Handled;
            }
        }
        EventStatus::Ignored
    }

    /// Extends a captured selection drag, or tracks the bar and row hover.
    fn move_pointer(
        &mut self,
        pointer: &PointerEvent,
        context: &mut EventContext<'_>,
    ) -> EventStatus {
        if self.bar.dragging_pointer() == Some(pointer.pointer_id) {
            self.drag_bar(pointer, context);
            return EventStatus::Handled;
        }
        if self.dragging && pointer.buttons.contains_button(PointerButton::Primary) {
            if let Some(row) = self.row_at(pointer.position) {
                let changed = self.selection.extend_to(row);
                self.set_selection(context, changed);
            }
            return EventStatus::Handled;
        }
        let mut redraw = self
            .bar
            .update_hover(Some(pointer.position), self.bar_geometry().as_ref());
        // The bar overlays the trailing edge: no row hover beneath it.
        let hovered = if self.bar.is_hovered() {
            None
        } else {
            self.row_at(pointer.position)
        };
        if hovered != self.hovered_row {
            self.hovered_row = hovered;
            redraw = true;
        }
        if redraw {
            context.request_redraw();
        }
        EventStatus::Ignored
    }

    /// Moves the offset with a captured thumb drag.
    fn drag_bar(&mut self, pointer: &PointerEvent, context: &mut EventContext<'_>) {
        if !pointer.buttons.contains_button(PointerButton::Primary) {
            self.bar.release(pointer.pointer_id);
            context.release_pointer(pointer.pointer_id);
            context.request_redraw();
            return;
        }
        let Some(geometry) = self.bar_geometry() else {
            return;
        };
        let max_offset = self.max_offset();
        if let Some(offset) =
            self.bar
                .drag_offset(pointer, &geometry, ScrollbarAxis::Vertical, max_offset)
        {
            self.scroll_user(offset, context);
        }
    }

    /// Refreshes the height index when the data changed since the last pass.
    ///
    /// Unchanged rows keep their tree entries: a value-only refresh applies
    /// per-row deltas, an append extends the tree, and only a structural
    /// shift (prepend, insert, removal) rebuilds it. All paths reuse the
    /// retained key/value buffers instead of allocating per sync.
    // Heights are exact f64 copies of f32 measurements; equality detects
    // change, not approximate equivalence.
    #[allow(clippy::float_cmp)]
    fn sync_heights(&mut self) {
        if !self.variable {
            return;
        }
        let count = self.data.row_count();
        let snapshot = (
            count,
            (count > 0).then(|| self.data.row_key(0)),
            (count > 0).then(|| self.data.row_key(count - 1)),
        );
        if snapshot != self.heights_snapshot {
            self.heights_dirty = true;
            self.heights_snapshot = snapshot;
        }
        if !self.heights_dirty {
            return;
        }
        let estimate = f64::from(self.row_height);
        let indexed = self.heights.len;
        let same_rows = count == indexed
            && (0..count).all(|row| self.height_keys[row] == self.data.row_key(row));
        if same_rows {
            // Count the changed rows first: one O(n) build beats many
            // O(log n) tree walks when most heights changed (for example a
            // width change dropped every measurement).
            let mut changed = 0usize;
            for row in 0..count {
                let desired = self.measured_or_estimate(self.height_keys[row], estimate);
                if desired != self.height_values[row] {
                    changed += 1;
                }
            }
            if changed.saturating_mul(8) > count {
                for row in 0..count {
                    self.height_values[row] =
                        self.measured_or_estimate(self.height_keys[row], estimate);
                }
                self.heights.build(&self.height_values);
            } else {
                for row in 0..count {
                    let desired = self.measured_or_estimate(self.height_keys[row], estimate);
                    let delta = desired - self.height_values[row];
                    if delta != 0.0 {
                        self.heights.add(row, delta);
                        self.height_values[row] = desired;
                    }
                }
            }
        } else if count > indexed
            && indexed > 0
            && (0..indexed).all(|row| self.height_keys[row] == self.data.row_key(row))
        {
            // Appended rows: extend the tree and add only the new rows.
            self.heights.extend(count - indexed);
            for row in indexed..count {
                let key = self.data.row_key(row);
                let value = self.measured_or_estimate(key, estimate);
                self.heights.add(row, value);
                self.height_keys.push(key);
                self.height_values.push(value);
            }
        } else {
            // Structural change (or first build): rebuild in place.
            self.height_keys.clear();
            self.height_values.clear();
            self.height_keys.reserve(count);
            self.height_values.reserve(count);
            for row in 0..count {
                let key = self.data.row_key(row);
                self.height_keys.push(key);
                self.height_values
                    .push(self.measured_or_estimate(key, estimate));
            }
            self.heights.build(&self.height_values);
        }
        self.heights_dirty = false;
    }

    fn measured_or_estimate(&self, key: u64, estimate: f64) -> f64 {
        self.measured
            .get(&key)
            .map_or(estimate, |height| f64::from(*height))
    }

    #[allow(clippy::cast_possible_truncation)]
    fn content_height(&self) -> f32 {
        if self.variable {
            self.heights.total() as f32
        } else {
            row_extent(self.data.row_count(), self.row_height)
        }
    }

    #[allow(clippy::cast_possible_truncation)]
    fn row_offset(&self, row: usize) -> f32 {
        if self.variable {
            self.heights.prefix(row) as f32
        } else {
            index_offset(row, self.row_height)
        }
    }

    fn row_height_of(&self, row: usize) -> f32 {
        if self.variable {
            self.measured
                .get(&self.data.row_key(row))
                .copied()
                .unwrap_or(self.row_height)
        } else {
            self.row_height
        }
    }

    /// Drops shaped visuals and measured heights beyond [`CACHE_LIMIT`],
    /// keeping the rows currently visible. Evicted rows fall back to the
    /// height estimate when the index is rebuilt, so a huge source never
    /// grows retention without bound.
    fn evict_retained_rows(&mut self) {
        if self.cache.len() <= CACHE_LIMIT && self.measured.len() <= CACHE_LIMIT {
            return;
        }
        let visible: BTreeSet<u64> = self.visible.iter().map(|row| row.key).collect();
        if self.cache.len() > CACHE_LIMIT {
            self.cache.retain(|key, _| visible.contains(key));
        }
        if self.measured.len() > CACHE_LIMIT {
            self.measured.retain(|key, _| visible.contains(key));
        }
    }

    fn announce_selection(&self) {
        self.selection_changed.emit(self.selection.selected());
    }

    fn set_selection(&mut self, context: &mut EventContext<'_>, changed: bool) {
        if changed {
            self.announce_selection();
            context.request_redraw();
        }
    }

    /// A secondary press selects the row under the pointer unless it is
    /// already part of the selection, and reports the menu request. The event
    /// keeps bubbling so a `ContextMenu` wrapper can open its own menu.
    fn request_context_menu(
        &mut self,
        context: &mut EventContext<'_>,
        pointer: &drawen_core::PointerEvent,
    ) -> EventStatus {
        context.request_focus();
        if let Some(row) = self.row_at(pointer.position)
            && !self.selection.selected().contains(&row)
        {
            let changed = self.selection.select_only(row);
            self.set_selection(context, changed);
        }
        self.context_menu_requested.emit(&pointer.position);
        context.request_redraw();
        EventStatus::Handled
    }

    fn ensure_visible(&mut self, row: usize) {
        let top = self.row_offset(row);
        let bottom = top + self.row_height_of(row);
        let height = self.viewport.height().max(self.row_height);
        let offset = self.offset.get();
        let target = if top < offset {
            top
        } else if bottom > offset + height {
            bottom - height
        } else {
            offset
        };
        self.set_offset(target);
    }

    fn row_at(&self, position: Point) -> Option<usize> {
        let y = position.y + self.offset.get();
        if y < 0.0 {
            return None;
        }
        let row = if self.variable {
            self.heights.row_at(f64::from(y))
        } else {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let row = (y / self.row_height) as usize;
            row
        };
        (row < self.data.row_count()).then_some(row)
    }

    fn move_focus(&mut self, context: &mut EventContext<'_>, target: Option<usize>, extend: bool) {
        let count = self.data.row_count();
        if count == 0 {
            return;
        }
        let row = target.unwrap_or(0).min(count - 1);
        let changed = self.selection.focus(row, extend);
        self.ensure_visible(row);
        self.set_selection(context, changed);
        context.request_layout();
    }

    fn handle_key(
        &mut self,
        context: &mut EventContext<'_>,
        key: &drawen_core::KeyEvent,
    ) -> EventStatus {
        let extend = key.modifiers.contains(Modifiers::SHIFT);
        let command =
            key.modifiers.contains(Modifiers::CONTROL) || key.modifiers.contains(Modifiers::META);
        let count = self.data.row_count();
        let focused = self.selection.focused();
        match &key.key {
            Key::Named(NamedKey::ArrowUp) => {
                self.move_focus(
                    context,
                    Some(focused.map_or(0, |row| row.saturating_sub(1))),
                    extend,
                );
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowDown) => {
                self.move_focus(
                    context,
                    Some(focused.map_or(0, |row| (row + 1).min(count.saturating_sub(1)))),
                    extend,
                );
                EventStatus::Handled
            }
            Key::Named(NamedKey::Home) => {
                self.move_focus(context, Some(0), extend);
                EventStatus::Handled
            }
            Key::Named(NamedKey::End) => {
                self.move_focus(context, Some(count.saturating_sub(1)), extend);
                EventStatus::Handled
            }
            Key::Named(NamedKey::PageUp | NamedKey::PageDown) => {
                let page = (self.viewport.height() / self.row_height).floor().max(1.0);
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let page = page as usize;
                let row = if matches!(key.key, Key::Named(NamedKey::PageUp)) {
                    focused.map_or(0, |row| row.saturating_sub(page))
                } else {
                    focused.map_or(0, |row| (row + page).min(count.saturating_sub(1)))
                };
                self.move_focus(context, Some(row), extend);
                EventStatus::Handled
            }
            Key::Named(NamedKey::Space) if !key.repeat => {
                if let Some(row) = focused {
                    let changed = self.selection.toggle(row);
                    self.set_selection(context, changed);
                }
                EventStatus::Handled
            }
            Key::Named(NamedKey::Enter) if !key.repeat => {
                if let Some(row) = focused {
                    self.activated.emit(&row);
                }
                EventStatus::Handled
            }
            Key::Character(character) if command && character.eq_ignore_ascii_case("a") => {
                if self.selection.select_all(count) {
                    self.announce_selection();
                    context.request_redraw();
                }
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }
}

impl<D: VirtualDataSource + 'static> Widget for VirtualList<D> {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.offset);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("virtual-list")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        let environment = context.environment();
        self.bar_metrics = Some(ScrollbarMetrics::from_theme(environment.theme()));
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
        let commands = std::mem::take(&mut *self.commands.borrow_mut());
        if commands.prepended > 0 {
            self.anchor_prepended(commands.prepended);
        }
        self.invalidate_wrap_cache();
        self.sync_heights();
        self.selection.retain(self.data.row_count());
        // Resolve handle commands against the freshly measured bounds: an
        // explicit offset is clamped, and `scroll_to_bottom`'s infinity sentinel
        // clamps to the content end. A bound offset is re-clamped the same way.
        let target = if commands.to_bottom {
            f32::INFINITY
        } else {
            commands.offset.unwrap_or_else(|| self.offset.get())
        };
        self.set_offset(target);

        let font = environment.font_for(&style);
        let text_style =
            TextStyle::new_with_font(font, style.foreground_or(environment.theme().foreground()));
        let wrap = self
            .variable
            .then_some((self.viewport.width() - HORIZONTAL_PADDING * 2.0).max(1.0));
        let first = self.first_visible();
        let last = self.last_visible();
        self.visible.clear();
        for row in first..last {
            let key = self.data.row_key(row);
            // Key-first lookup with a reused text buffer: a cached row whose
            // text is unchanged costs no allocation and no shaping.
            self.text_buffer.clear();
            self.data.row_text(row, &mut self.text_buffer);
            let cached = self
                .cache
                .get(&key)
                .filter(|visual| visual.text.as_str() == self.text_buffer.as_str())
                .map(|visual| Arc::clone(&visual.layout));
            let layout = if let Some(layout) = cached {
                layout
            } else {
                let layout = Arc::new(environment.text_shaper().layout(
                    &self.text_buffer,
                    &text_style,
                    wrap,
                ));
                self.cache.insert(
                    key,
                    RowVisual {
                        text: self.text_buffer.clone(),
                        layout: Arc::clone(&layout),
                    },
                );
                layout
            };
            let mut row_height = self.row_height;
            if self.variable {
                let measured = layout.size().height() + ROW_VERTICAL_PADDING * 2.0;
                self.measured.insert(key, measured);
                // The tree-tracked height is authoritative: after eviction the
                // measured map may have forgotten this row while the index
                // still holds its previous height.
                #[allow(clippy::cast_possible_truncation)]
                let previous = self.height_values[row] as f32;
                if (measured - previous).abs() > f32::EPSILON {
                    self.heights.add(row, f64::from(measured - previous));
                    self.height_values[row] = f64::from(measured);
                    // Scroll anchoring: a re-measured row fully above the
                    // viewport must not push the visible content around.
                    if self.row_offset(row) + measured <= self.offset.get() {
                        self.offset.set(self.offset.get() + measured - previous);
                    }
                }
                row_height = measured;
            }
            self.visible.push(VisibleRow {
                index: row,
                key,
                layout,
                y: 0.0,
                height: row_height,
            });
        }
        let offsets: Vec<f32> = self
            .visible
            .iter()
            .map(|row| self.row_offset(row.index))
            .collect();
        for (row, offset) in self.visible.iter_mut().zip(offsets) {
            row.y = offset - self.offset.get();
        }
        self.evict_retained_rows();
        LayoutResult::new(self.viewport)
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
        let foreground = style.foreground_or(theme.foreground());
        let accent = style.accent_or(theme.accent());
        let radius = style.corner_radius_or(theme.corner_radius());
        let bg = style.background_or(theme.background());
        if !crate::glass::try_paint_glass_panel(context, bounds, radius, bg, theme) {
            context.fill_rounded_rect(bounds, radius, bg);
        }
        let width = bounds.size.width();
        // Overscan rows extend past the viewport for smooth scrolling. This
        // widget paints rows itself (they are not child widgets), so clip the
        // whole pass to the widget bounds; `clips_children` would not cover it.
        context.with_clip(bounds, |context| {
            for row in &self.visible {
                let row_bounds = Rect::new(
                    Point::new(bounds.origin.x, bounds.origin.y + row.y),
                    size(width, row.height),
                );
                let focused = self.keyboard_focus && self.selection.focused() == Some(row.index);
                if self.selection.contains(row.index) {
                    context.fill_rect(row_bounds, theme.selection());
                } else if self.hovered_row == Some(row.index) {
                    context.fill_rect(row_bounds, theme.control_hover_background());
                } else if focused {
                    context.fill_rect(row_bounds, focus_tint(theme));
                }
                if focused {
                    paint_focus_bar(context, row_bounds, accent);
                }
                // The layout was shaped with this same foreground in the common
                // case; share it instead of cloning the whole shaped text just
                // to reapply an identical color.
                let layout = if row.layout.color() == foreground {
                    Arc::clone(&row.layout)
                } else {
                    Arc::new((*row.layout).clone().with_color(foreground))
                };
                let text_height = row.layout.size().height();
                context.with_clip(row_bounds.inset(default_insets()), |context| {
                    context.draw_text(
                        layout,
                        Point::new(
                            row_bounds.origin.x + HORIZONTAL_PADDING,
                            row_bounds.origin.y + (row.height - text_height) / 2.0,
                        ),
                    );
                });
            }
        });
    }

    fn paint_above_children(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
    ) {
        if let Some(geometry) = self.bar_geometry() {
            self.bar
                .paint(context, bounds.origin, &geometry, environment.theme());
        }
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        let status = self.press_bar(context, event);
        if status.is_handled() {
            return status;
        }
        match event {
            InputEvent::PointerDown(pointer) => {
                if pointer.button == Some(PointerButton::Secondary) {
                    return self.request_context_menu(context, pointer);
                }
                if pointer.button != Some(PointerButton::Primary) {
                    return EventStatus::Ignored;
                }
                let Some(row) = self.row_at(pointer.position) else {
                    return EventStatus::Ignored;
                };
                context.request_focus();
                context.capture_pointer(pointer.pointer_id);
                self.dragging = true;
                let changed = if pointer.modifiers.contains(Modifiers::CONTROL) {
                    self.selection.toggle(row)
                } else {
                    self.selection
                        .focus(row, pointer.modifiers.contains(Modifiers::SHIFT))
                };
                self.set_selection(context, changed);
                EventStatus::Handled
            }
            InputEvent::PointerMove(pointer) => self.move_pointer(pointer, context),
            InputEvent::PointerLeave(_) => {
                let mut redraw = self.bar.update_hover(None, None);
                if self.hovered_row.take().is_some() {
                    redraw = true;
                }
                if redraw {
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::PointerUp(pointer) | InputEvent::PointerCancel(pointer)
                if self.bar.dragging_pointer() == Some(pointer.pointer_id) =>
            {
                self.bar.release(pointer.pointer_id);
                context.release_pointer(pointer.pointer_id);
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerUp(pointer) => {
                if !self.dragging {
                    return EventStatus::Ignored;
                }
                self.dragging = false;
                context.release_pointer(pointer.pointer_id);
                EventStatus::Handled
            }
            InputEvent::PointerCancel(pointer) => {
                self.dragging = false;
                self.bar.cancel();
                context.release_pointer(pointer.pointer_id);
                EventStatus::Handled
            }
            InputEvent::Wheel(wheel) => {
                let delta = match wheel.delta {
                    WheelDelta::Pixels(delta) => delta.y,
                    WheelDelta::Lines(delta) => delta.y * self.row_height * 3.0,
                    _ => 0.0,
                };
                let old = self.offset.get();
                self.set_offset(old - delta);
                if (self.offset.get() - old).abs() <= f32::EPSILON {
                    return EventStatus::Ignored;
                }
                context.request_layout();
                // Consumed the scroll; do not also scroll an ancestor container.
                context.stop_propagation();
                EventStatus::Handled
            }
            InputEvent::KeyDown(key) => self.handle_key(context, key),
            InputEvent::FocusChanged(FocusChanged { focused }) => {
                self.keyboard_focus = *focused == Some(context.current_target());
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

    fn clips_children(&self) -> bool {
        true
    }

    fn accessibility(&self) -> Accessibility {
        let count = self.data.row_count();
        let selected = self.selection.selected().len();
        let mut accessibility = Accessibility::new(AccessibilityRole::List)
            .with_value(format!("{selected} of {count} selected"))
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(
                AccessibilityActions::FOCUS
                    | AccessibilityActions::SELECT
                    | AccessibilityActions::INCREMENT
                    | AccessibilityActions::DECREMENT,
            );
        if self.selection.mode() == SelectionMode::Multiple {
            accessibility = accessibility.with_states(AccessibilityState::MULTISELECTABLE);
        }
        if let Some(label) = self.data.label() {
            accessibility = accessibility.with_label(label);
        }
        accessibility
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        match action {
            AccessibilityAction::Select => {
                let row = self
                    .selection
                    .focused()
                    .or_else(|| (self.data.row_count() > 0).then_some(0));
                row.is_some_and(|row| {
                    let changed = self.selection.select_only(row);
                    if changed {
                        self.announce_selection();
                    }
                    changed
                })
            }
            AccessibilityAction::Increment | AccessibilityAction::Decrement => {
                let count = self.data.row_count();
                if count == 0 {
                    return false;
                }
                let focused = self.selection.focused().unwrap_or(0);
                let row = if matches!(action, AccessibilityAction::Increment) {
                    (focused + 1).min(count - 1)
                } else {
                    focused.saturating_sub(1)
                };
                let changed = self.selection.focus(row, false);
                self.ensure_visible(row);
                if changed {
                    self.announce_selection();
                }
                true
            }
            _ => false,
        }
    }

    fn accessibility_children(&self) -> Vec<Accessibility> {
        // Only the visible window becomes semantic children; a huge source
        // must not materialize a node per row.
        let count = self.data.row_count();
        let mut buffer = String::new();
        (self.first_visible()..self.last_visible())
            .map(|row| {
                buffer.clear();
                self.data.row_text(row, &mut buffer);
                let top = self.row_offset(row) - self.offset.get();
                let mut child = Accessibility::new(AccessibilityRole::ListItem)
                    .with_label(buffer.clone())
                    .with_pos_in_set(row + 1, count)
                    .with_actions(AccessibilityActions::CLICK | AccessibilityActions::SELECT)
                    .with_bounds(Rect::new(
                        Point::new(0.0, top),
                        size(self.viewport.width(), self.row_height_of(row)),
                    ));
                if self.selection.contains(row) {
                    child.states |= AccessibilityState::SELECTED;
                }
                child
            })
            .collect()
    }

    fn accessibility_child_action(&mut self, index: usize, action: &AccessibilityAction) -> bool {
        // Children cover the same visible window the snapshot was built from.
        let row = self.first_visible() + index;
        if row >= self.last_visible() {
            return false;
        }
        match action {
            AccessibilityAction::Select => {
                let changed = self.selection.select_only(row);
                if changed {
                    self.announce_selection();
                }
                changed
            }
            AccessibilityAction::Click => {
                if self.selection.select_only(row) {
                    self.announce_selection();
                }
                self.activated.emit(&row);
                true
            }
            _ => false,
        }
    }
}

impl<D: VirtualDataSource> VirtualList<D> {
    fn first_visible(&self) -> usize {
        let offset = self.offset.get();
        let row = if self.variable {
            self.heights.row_at(f64::from(offset))
        } else {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let row = (offset / self.row_height) as usize;
            row
        };
        row.saturating_sub(OVERSCAN).min(self.data.row_count())
    }

    fn last_visible(&self) -> usize {
        let bottom = self.offset.get() + self.viewport.height();
        let row = if self.variable {
            self.heights.row_at(f64::from(bottom)) + 1
        } else {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let row = (bottom / self.row_height).ceil() as usize;
            row
        };
        (row + OVERSCAN + 1).min(self.data.row_count())
    }
}

/// A virtualized, selectable table backed by a [`VirtualTableSource`].
///
/// A secondary press selects the row under the pointer (unless it is already
/// part of the selection) and reports [`Self::context_menu_requested`]; the
/// press also bubbles, so wrapping the table in [`crate::ContextMenu`] opens a
/// menu without extra wiring.
///
/// The header stays pinned above the scrolling body. Clicking a sortable
/// header cycles its sort state (ascending, descending, unsorted) and emits
/// [`Self::sort_changed`]; the table owns no row order, so the application
/// reorders its source to match and invalidates layout.
///
/// Columns scale proportionally to the table width until the user drags a
/// header boundary (or the application calls [`Self::set_column_width`]);
/// from then on widths are absolute and any overflow scrolls horizontally
/// with the wheel's horizontal axis or Shift+wheel. Columns marked
/// [`Column::with_pinned`] stay fixed at the left edge while the rest scroll
/// beneath them.
///
/// Columns marked [`Column::with_editable`] open an inline editor on
/// double-click or Enter; Enter commits, Escape cancels, and the committed
/// text is emitted through [`Self::cell_edited`] for the application to write
/// back into its source. [`Self::with_row_actions`] adds a strip of labeled
/// actions that appears at the right edge of the hovered row and emits
/// [`Self::row_action`] when clicked.
///
/// The scroll offset is a [`Property`]: bind application state to it with
/// `runtime.bind_layout(&table.offset(), &state.offset)`. The offset selects the
/// visible rows and their positions, so use `bind_layout`. The stored value is
/// kept finite and non-negative; the upper bound depends on the row count and
/// viewport and is applied on the next layout. Read the scalar with
/// `table.offset().get()`. The horizontal offset is a property too
/// ([`Self::horizontal_offset`]).
pub struct VirtualTable<D> {
    data: D,
    columns: Vec<Column>,
    row_height: f32,
    header_height: f32,
    offset: Property<f32>,
    viewport: Size,
    visible: Vec<VisibleTableRow>,
    cache: HashMap<u64, TableVisual>,
    /// Shaped header titles keyed by the text style they were shaped with.
    /// Columns are fixed at construction, so the cache only rebuilds when the
    /// resolved header style changes; painting never reshapes the titles.
    header_cache: Option<(TextStyle, Vec<Arc<TextLayout>>)>,
    selection: SelectionModel,
    focused_column: usize,
    selection_changed: Signal<BTreeSet<usize>>,
    activated: Signal<(usize, usize)>,
    context_menu_requested: Signal<Point>,
    sort: Option<TableSort>,
    sort_changed: Signal<Option<TableSort>>,
    keyboard_focus: bool,
    h_offset: Property<f32>,
    /// Once the user resizes a column (or the application sets a width), the
    /// effective widths freeze to absolute values and overflow scrolls
    /// horizontally instead of rescaling every column.
    widths_fixed: bool,
    resizing: Option<ResizeState>,
    edit: Option<CellEdit>,
    cell_edited: Signal<(usize, usize, String)>,
    last_click: Option<(Instant, Point)>,
    row_actions: Vec<String>,
    /// Shaped action labels keyed by the text style they were shaped with.
    action_cache: Option<(TextStyle, Vec<Arc<TextLayout>>)>,
    row_action: Signal<(usize, usize)>,
    hovered_row: Option<usize>,
}

/// An in-flight header boundary drag.
struct ResizeState {
    column: usize,
    start_x: f32,
    start_width: f32,
}

/// An in-flight inline cell edit.
struct CellEdit {
    row: usize,
    column: usize,
    editor: TextEditor,
    /// Shaped edit text; `None` marks it stale after a keystroke.
    layout: Option<TextLayout>,
    scroll_x: f32,
}

/// A table column's display metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    title: String,
    width: f32,
    sortable: bool,
    pinned: bool,
    editable: bool,
}

impl Column {
    /// Creates a sortable column with a title and preferred logical width.
    ///
    /// # Panics
    ///
    /// Panics when `width` is not finite and positive.
    #[must_use]
    pub fn new(title: impl Into<String>, width: f32) -> Self {
        assert!(
            width.is_finite() && width > 0.0,
            "table column width must be finite and positive"
        );
        Self {
            title: title.into(),
            width,
            sortable: true,
            pinned: false,
            editable: false,
        }
    }

    /// Returns the column title.
    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Returns the preferred column width.
    #[must_use]
    pub const fn width(&self) -> f32 {
        self.width
    }

    /// Returns whether clicking the header cycles this column's sort state.
    #[must_use]
    pub const fn sortable(&self) -> bool {
        self.sortable
    }

    /// Returns this column with an explicit sortable flag.
    ///
    /// A non-sortable column ignores header clicks and never paints a sort
    /// indicator.
    #[must_use]
    pub const fn with_sortable(mut self, sortable: bool) -> Self {
        self.sortable = sortable;
        self
    }

    /// Returns whether this column stays fixed while the body scrolls
    /// horizontally.
    #[must_use]
    pub const fn pinned(&self) -> bool {
        self.pinned
    }

    /// Returns this column with an explicit pinned flag.
    ///
    /// Pinned columns keep their place at the left edge of the table while the
    /// remaining columns scroll horizontally beneath them.
    #[must_use]
    pub const fn with_pinned(mut self, pinned: bool) -> Self {
        self.pinned = pinned;
        self
    }

    /// Returns whether this column's cells can be edited in place.
    #[must_use]
    pub const fn editable(&self) -> bool {
        self.editable
    }

    /// Returns this column with an explicit editable flag.
    ///
    /// Editable cells open an inline editor on double-click or Enter. The
    /// table emits the committed text through [`VirtualTable::cell_edited`];
    /// the application writes it back into its source.
    #[must_use]
    pub const fn with_editable(mut self, editable: bool) -> Self {
        self.editable = editable;
        self
    }
}

/// The direction a [`VirtualTable`] column is sorted in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum SortDirection {
    /// Smallest values first.
    Ascending,
    /// Largest values first.
    Descending,
}

/// The column and direction the user asked a [`VirtualTable`] to sort by.
///
/// The table owns no row order: it reports the requested sort through
/// [`VirtualTable::sort_changed`] and the application reorders its
/// [`VirtualTableSource`] to match.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TableSort {
    column: usize,
    direction: SortDirection,
}

impl TableSort {
    /// Creates an ascending sort request for `column`.
    #[must_use]
    pub const fn ascending(column: usize) -> Self {
        Self {
            column,
            direction: SortDirection::Ascending,
        }
    }

    /// Creates a descending sort request for `column`.
    #[must_use]
    pub const fn descending(column: usize) -> Self {
        Self {
            column,
            direction: SortDirection::Descending,
        }
    }

    /// Returns the column index to sort by.
    #[must_use]
    pub const fn column(&self) -> usize {
        self.column
    }

    /// Returns the sort direction.
    #[must_use]
    pub const fn direction(&self) -> SortDirection {
        self.direction
    }
}

struct VisibleTableRow {
    index: usize,
    key: u64,
    layouts: Vec<Arc<TextLayout>>,
    y: f32,
}

struct TableVisual {
    texts: Vec<String>,
    layouts: Vec<Arc<TextLayout>>,
}

impl<D: VirtualTableSource> VirtualTable<D> {
    /// Creates a table backed by `data` and explicit `columns`.
    #[must_use]
    pub fn new(data: D, columns: Vec<Column>) -> Self {
        Self {
            data,
            columns,
            row_height: DEFAULT_ROW_HEIGHT,
            header_height: DEFAULT_HEADER_HEIGHT,
            offset: Property::normalized(0.0, normalize_offset),
            viewport: Size::ZERO,
            visible: Vec::new(),
            cache: HashMap::new(),
            header_cache: None,
            selection: SelectionModel::new(),
            focused_column: 0,
            selection_changed: Signal::new(),
            activated: Signal::new(),
            context_menu_requested: Signal::new(),
            sort: None,
            sort_changed: Signal::new(),
            keyboard_focus: false,
            h_offset: Property::normalized(0.0, normalize_offset),
            widths_fixed: false,
            resizing: None,
            edit: None,
            cell_edited: Signal::new(),
            last_click: None,
            row_actions: Vec::new(),
            action_cache: None,
            row_action: Signal::new(),
            hovered_row: None,
        }
    }

    /// Returns the backing data.
    #[must_use]
    pub const fn data(&self) -> &D {
        &self.data
    }

    /// Returns mutable access to the backing data and invalidates cell visuals.
    pub fn data_mut(&mut self) -> &mut D {
        self.cache.clear();
        &mut self.data
    }

    /// Returns the table's columns.
    #[must_use]
    pub fn columns(&self) -> &[Column] {
        &self.columns
    }

    /// Returns the selection model.
    #[must_use]
    pub const fn selection(&self) -> &SelectionModel {
        &self.selection
    }

    /// Returns mutable access to the selection model.
    pub fn selection_mut(&mut self) -> &mut SelectionModel {
        &mut self.selection
    }

    /// Emits the selected row set whenever selection changes.
    ///
    /// The signal borrows the live sorted set, so announcing even a million
    /// selected rows never copies them. Clone the set inside the listener to
    /// retain it beyond the callback.
    #[must_use]
    pub fn selection_changed(&self) -> Signal<BTreeSet<usize>> {
        self.selection_changed.clone()
    }

    /// Emits a row and column when the user activates a cell.
    #[must_use]
    pub fn activated(&self) -> Signal<(usize, usize)> {
        self.activated.clone()
    }

    /// Returns a signal emitted when a secondary press requests a context
    /// menu, with the press position in the table's local coordinates.
    ///
    /// The row under the press becomes selected unless it is already part of
    /// the selection; a press on the header keeps the selection. The event
    /// keeps bubbling, so a [`crate::ContextMenu`] wrapper opens its own menu;
    /// subscribe to this signal only for a custom overlay.
    #[must_use]
    pub fn context_menu_requested(&self) -> Signal<Point> {
        self.context_menu_requested.clone()
    }

    /// Returns the sort state most recently requested by the user.
    #[must_use]
    pub const fn sort(&self) -> Option<TableSort> {
        self.sort
    }

    /// Emits the requested sort whenever the user clicks a sortable header.
    ///
    /// `None` means the user asked to clear the sort. The table does not
    /// reorder the application-owned source; subscribe, reorder the data, and
    /// call `UiRuntime::invalidate_layout`.
    #[must_use]
    pub fn sort_changed(&self) -> Signal<Option<TableSort>> {
        self.sort_changed.clone()
    }

    /// Sets the sort state programmatically without emitting `sort_changed`.
    ///
    /// Use this to restore a saved sort or to reflect an application-driven
    /// reorder; the header indicator updates on the next paint.
    pub fn set_sort(&mut self, sort: Option<TableSort>) {
        self.sort = sort;
    }

    fn cycle_sort(&mut self, column: usize) {
        self.sort = match self.sort {
            Some(current) if current.column() == column => match current.direction() {
                SortDirection::Ascending => Some(TableSort::descending(column)),
                SortDirection::Descending => None,
            },
            _ => Some(TableSort::ascending(column)),
        };
        self.sort_changed.emit(&self.sort);
    }

    /// Emits `(row, column, text)` when an inline cell edit is committed.
    ///
    /// The table does not write into the application-owned source; subscribe,
    /// update the data, and call `UiRuntime::invalidate_layout`.
    #[must_use]
    pub fn cell_edited(&self) -> Signal<(usize, usize, String)> {
        self.cell_edited.clone()
    }

    /// Returns the cell being edited inline, if any.
    #[must_use]
    pub fn editing_cell(&self) -> Option<(usize, usize)> {
        self.edit.as_ref().map(|edit| (edit.row, edit.column))
    }

    /// Opens an inline editor on an editable cell, selecting its text.
    ///
    /// Does nothing when the row or column is out of range or the column is
    /// not [`Column::with_editable`]. Any edit already in flight is committed
    /// first.
    pub fn begin_edit(&mut self, row: usize, column: usize) {
        if row >= self.data.row_count()
            || self
                .columns
                .get(column)
                .is_none_or(|column| !column.editable())
        {
            return;
        }
        self.commit_edit();
        let mut editor = TextEditor::with_text(false, self.data.cell_text(row, column));
        editor.select_all();
        self.edit = Some(CellEdit {
            row,
            column,
            editor,
            layout: None,
            scroll_x: 0.0,
        });
        self.focused_column = column;
        self.ensure_visible(row);
    }

    /// Commits the inline edit, emitting `cell_edited` with the current text.
    ///
    /// Does nothing when no edit is in flight.
    pub fn commit_edit(&mut self) {
        if let Some(edit) = self.edit.take() {
            self.cell_edited
                .emit(&(edit.row, edit.column, edit.editor.text().to_owned()));
        }
    }

    /// Discards the inline edit without emitting `cell_edited`.
    pub fn cancel_edit(&mut self) {
        self.edit = None;
    }

    /// Returns this table with a strip of labeled row actions.
    ///
    /// The strip appears at the right edge of the hovered (or keyboard-focused)
    /// row; clicking a label emits [`Self::row_action`] with the row and the
    /// action's index. Actions are pointer-driven overlays and do not reserve
    /// column space.
    #[must_use]
    pub fn with_row_actions(mut self, actions: Vec<String>) -> Self {
        self.row_actions = actions;
        self.action_cache = None;
        self
    }

    /// Emits `(row, action_index)` when the user clicks a row action.
    #[must_use]
    pub fn row_action(&self) -> Signal<(usize, usize)> {
        self.row_action.clone()
    }

    /// Total width of the row action strip, from the shaped labels.
    fn actions_width(&self) -> f32 {
        self.action_cache.as_ref().map_or(0.0, |(_, layouts)| {
            layouts
                .iter()
                .map(|layout| layout.size().width() + 2.0 * ACTION_PADDING)
                .sum()
        })
    }

    /// The action label under `position`, if the strip covers it.
    fn row_action_at(&self, position: Point) -> Option<usize> {
        let Some((_, layouts)) = &self.action_cache else {
            return None;
        };
        let strip = self.actions_width();
        if strip <= 0.0 || position.x < self.viewport.width() - strip {
            return None;
        }
        let mut x = self.viewport.width() - strip;
        for (index, layout) in layouts.iter().enumerate() {
            x += layout.size().width() + 2.0 * ACTION_PADDING;
            if position.x < x {
                return Some(index);
            }
        }
        None
    }

    /// Returns the horizontal scroll offset property shared with this table.
    ///
    /// The stored value is finite and non-negative; the upper bound depends on
    /// the absolute column widths and viewport and is applied on the next
    /// layout. While columns still scale to fit, the offset stays zero.
    pub fn horizontal_offset(&self) -> Property<f32> {
        self.h_offset.clone()
    }

    /// Sets the horizontal scroll offset, clamped to the content bounds.
    pub fn set_horizontal_offset(&mut self, offset: f32) {
        let clamped = offset.clamp(0.0, self.max_h_offset());
        self.h_offset.set(clamped);
    }

    /// Sets a column's absolute width, freezing all widths to fixed values.
    ///
    /// Widths below the 24-pixel minimum are clamped. After this call the
    /// columns no longer rescale to the table width; overflow scrolls
    /// horizontally.
    pub fn set_column_width(&mut self, column: usize, width: f32) {
        if column >= self.columns.len() {
            return;
        }
        self.freeze_widths();
        self.columns[column].width = if width.is_finite() {
            width.max(MIN_COLUMN_WIDTH)
        } else {
            MIN_COLUMN_WIDTH
        };
    }

    /// Snapshots the effective widths so later edits are absolute.
    fn freeze_widths(&mut self) {
        if !self.widths_fixed {
            let widths = self.column_widths(self.viewport.width());
            for (column, width) in self.columns.iter_mut().zip(widths) {
                column.width = width.max(MIN_COLUMN_WIDTH);
            }
            self.widths_fixed = true;
        }
    }

    fn max_h_offset(&self) -> f32 {
        if !self.widths_fixed {
            return 0.0;
        }
        let widths = self.column_widths(self.viewport.width());
        let pinned: f32 = widths
            .iter()
            .zip(&self.columns)
            .filter(|(_, column)| column.pinned())
            .map(|(width, _)| width)
            .sum();
        let scrolling: f32 = widths
            .iter()
            .zip(&self.columns)
            .filter(|(_, column)| !column.pinned())
            .map(|(width, _)| width)
            .sum();
        (scrolling - (self.viewport.width() - pinned).max(0.0)).max(0.0)
    }

    fn pinned_width(&self, widths: &[f32]) -> f32 {
        widths
            .iter()
            .zip(&self.columns)
            .filter(|(_, column)| column.pinned())
            .map(|(width, _)| width)
            .sum()
    }

    /// Left edge of every column in widget coordinates: pinned columns
    /// accumulate from zero, scrolling columns continue after them minus the
    /// horizontal offset.
    fn column_origins(&self, widths: &[f32]) -> Vec<f32> {
        let mut origins = vec![0.0; widths.len()];
        let mut pinned_x = 0.0;
        for (index, width) in widths.iter().enumerate() {
            if self.columns[index].pinned() {
                origins[index] = pinned_x;
                pinned_x += width;
            }
        }
        let mut x = pinned_x - self.h_offset.get();
        for (index, width) in widths.iter().enumerate() {
            if !self.columns[index].pinned() {
                origins[index] = x;
                x += width;
            }
        }
        origins
    }

    /// Returns the focused column index.
    #[must_use]
    pub const fn focused_column(&self) -> usize {
        self.focused_column
    }

    /// Returns the number of rows measured for the current viewport.
    #[must_use]
    pub fn visible_row_count(&self) -> usize {
        self.visible.len()
    }

    /// Returns the number of shaped rows retained for key-based reuse.
    #[must_use]
    pub fn cached_row_count(&self) -> usize {
        self.cache.len()
    }

    /// Returns the scroll offset property shared with this table.
    ///
    /// The stored value is finite and non-negative; the upper bound depends on
    /// the row count and viewport and is applied on the next layout. Bind state
    /// with `runtime.bind_layout(&table.offset(), &state.offset)` and read the
    /// scalar with `table.offset().get()`. The property's `changed` signal fires
    /// on every write, including wheel scrolling.
    pub fn offset(&self) -> Property<f32> {
        self.offset.clone()
    }

    /// Sets the vertical scroll offset, clamped to the content bounds.
    ///
    /// Emits `offset().changed()` when the clamped offset differs. The upper bound
    /// is re-applied on the next layout once the row count is measured.
    pub fn set_offset(&mut self, offset: f32) {
        let clamped = offset.clamp(0.0, self.max_offset());
        self.offset.set(clamped);
    }

    fn max_offset(&self) -> f32 {
        let content = row_extent(self.data.row_count(), self.row_height);
        (content - self.body_height()).max(0.0)
    }

    fn body_height(&self) -> f32 {
        (self.viewport.height() - self.header_height).max(0.0)
    }

    fn announce_selection(&self) {
        self.selection_changed.emit(self.selection.selected());
    }

    fn row_at(&self, position: Point) -> Option<usize> {
        let y = position.y - self.header_height + self.offset.get();
        if y < 0.0 {
            return None;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let row = (y / self.row_height) as usize;
        (row < self.data.row_count()).then_some(row)
    }

    fn ensure_visible(&mut self, row: usize) {
        let top = index_offset(row, self.row_height);
        let bottom = top + self.row_height;
        let height = self.body_height().max(self.row_height);
        let offset = self.offset.get();
        let target = if top < offset {
            top
        } else if bottom > offset + height {
            bottom - height
        } else {
            offset
        };
        self.set_offset(target);
    }

    fn move_focus(&mut self, context: &mut EventContext<'_>, row: usize, extend: bool) {
        let count = self.data.row_count();
        if count == 0 {
            return;
        }
        let row = row.min(count - 1);
        let changed = self.selection.focus(row, extend);
        self.ensure_visible(row);
        if changed {
            self.announce_selection();
        }
        context.request_redraw();
        context.request_layout();
    }

    fn handle_key(
        &mut self,
        context: &mut EventContext<'_>,
        key: &drawen_core::KeyEvent,
    ) -> EventStatus {
        let extend = key.modifiers.contains(Modifiers::SHIFT);
        let command =
            key.modifiers.contains(Modifiers::CONTROL) || key.modifiers.contains(Modifiers::META);
        let count = self.data.row_count();
        let focused = self.selection.focused().unwrap_or(0);
        match &key.key {
            Key::Named(NamedKey::ArrowUp) => {
                self.move_focus(context, focused.saturating_sub(1), extend);
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowDown) => {
                self.move_focus(context, (focused + 1).min(count.saturating_sub(1)), extend);
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowLeft) => {
                self.focused_column = self.focused_column.saturating_sub(1);
                let old = self.h_offset.get();
                self.ensure_column_visible(self.focused_column);
                if (self.h_offset.get() - old).abs() > f32::EPSILON {
                    context.request_layout();
                }
                context.request_redraw();
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowRight) => {
                self.focused_column =
                    (self.focused_column + 1).min(self.columns.len().saturating_sub(1));
                let old = self.h_offset.get();
                self.ensure_column_visible(self.focused_column);
                if (self.h_offset.get() - old).abs() > f32::EPSILON {
                    context.request_layout();
                }
                context.request_redraw();
                EventStatus::Handled
            }
            Key::Named(NamedKey::Home) => {
                self.move_focus(context, 0, extend);
                EventStatus::Handled
            }
            Key::Named(NamedKey::End) => {
                self.move_focus(context, count.saturating_sub(1), extend);
                EventStatus::Handled
            }
            Key::Named(NamedKey::PageUp | NamedKey::PageDown) => {
                let page = (self.body_height() / self.row_height).floor().max(1.0);
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let page = page as usize;
                let row = if matches!(key.key, Key::Named(NamedKey::PageUp)) {
                    focused.saturating_sub(page)
                } else {
                    (focused + page).min(count.saturating_sub(1))
                };
                self.move_focus(context, row, extend);
                EventStatus::Handled
            }
            Key::Named(NamedKey::Space) if !key.repeat => {
                if count > 0 {
                    let changed = self.selection.toggle(focused.min(count - 1));
                    if changed {
                        self.announce_selection();
                        context.request_redraw();
                    }
                }
                EventStatus::Handled
            }
            Key::Named(NamedKey::Enter) if !key.repeat => {
                if count > 0 {
                    let row = focused.min(count - 1);
                    if self
                        .columns
                        .get(self.focused_column)
                        .is_some_and(Column::editable)
                    {
                        self.begin_edit(row, self.focused_column);
                        context.request_layout();
                    } else {
                        self.activated.emit(&(row, self.focused_column));
                    }
                }
                EventStatus::Handled
            }
            Key::Character(character) if command && character.eq_ignore_ascii_case("a") => {
                if self.selection.select_all(count) {
                    self.announce_selection();
                    context.request_redraw();
                }
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    /// Reshapes the rows intersecting the viewport, reusing cached visuals
    /// keyed by row key, and evicts cached rows that scrolled out of view.
    fn refresh_visible(&mut self, environment: &UiEnvironment, text_style: &TextStyle) {
        let first = self.first_visible();
        let last = self.last_visible();
        self.visible.clear();
        for row in first..last {
            let key = self.data.row_key(row);
            let texts: Vec<String> = (0..self.columns.len())
                .map(|column| self.data.cell_text(row, column))
                .collect();
            let layouts = {
                let cached = self
                    .cache
                    .get(&key)
                    .filter(|visual| visual.texts == texts)
                    .map(|visual| visual.layouts.clone());
                if let Some(layouts) = cached {
                    layouts
                } else {
                    let layouts: Vec<Arc<TextLayout>> = texts
                        .iter()
                        .map(|text| {
                            Arc::new(environment.text_shaper().layout(text, text_style, None))
                        })
                        .collect();
                    self.cache.insert(
                        key,
                        TableVisual {
                            texts,
                            layouts: layouts.clone(),
                        },
                    );
                    layouts
                }
            };
            self.visible.push(VisibleTableRow {
                index: row,
                key,
                layouts,
                y: index_offset(row, self.row_height) - self.offset.get(),
            });
        }
        if self.cache.len() > CACHE_LIMIT {
            let visible: BTreeSet<u64> = self.visible.iter().map(|row| row.key).collect();
            self.cache.retain(|key, _| visible.contains(key));
        }
    }

    /// Handles input while an inline cell edit is active.
    ///
    /// Returns `Some` when the event is consumed. `None` falls through to the
    /// normal table handling; clicks outside the edit cell and wheel scrolls
    /// commit the edit first.
    fn handle_edit_input(
        &mut self,
        context: &mut EventContext<'_>,
        event: &InputEvent,
    ) -> Option<EventStatus> {
        self.edit.as_ref()?;
        match event {
            InputEvent::TextInput(text) => {
                self.apply_cell_edit(context, |editor| {
                    editor.insert(text);
                });
                Some(EventStatus::Handled)
            }
            InputEvent::KeyDown(key) => Some(self.handle_edit_key(context, key)),
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                if self.edit_cell_contains(pointer.position) {
                    self.place_edit_caret(pointer);
                    context.request_redraw();
                    return Some(EventStatus::Handled);
                }
                self.commit_edit();
                context.request_layout();
                None
            }
            InputEvent::Wheel(_) => {
                self.commit_edit();
                context.request_layout();
                None
            }
            _ => None,
        }
    }

    /// Handles a primary-button press: header sorting and resizing, row
    /// actions, selection, and double-click cell editing.
    fn handle_pointer_down(
        &mut self,
        context: &mut EventContext<'_>,
        pointer: &drawen_core::PointerEvent,
    ) -> EventStatus {
        if pointer.button == Some(PointerButton::Secondary) {
            context.request_focus();
            if let Some(row) = self.row_at(pointer.position)
                && !self.selection.selected().contains(&row)
            {
                let changed = self.selection.select_only(row);
                if changed {
                    self.announce_selection();
                }
            }
            self.context_menu_requested.emit(&pointer.position);
            context.request_redraw();
            return EventStatus::Handled;
        }
        if pointer.button != Some(PointerButton::Primary) {
            return EventStatus::Ignored;
        }
        if pointer.position.y >= 0.0 && pointer.position.y < self.header_height {
            if let Some(column) = self.resize_grip_at(pointer.position.x) {
                let widths = self.column_widths(self.viewport.width());
                self.freeze_widths();
                self.resizing = Some(ResizeState {
                    column,
                    start_x: pointer.position.x,
                    start_width: widths[column],
                });
                context.capture_pointer(pointer.pointer_id);
                context.request_redraw();
                return EventStatus::Handled;
            }
            let Some(column) = self.column_at(pointer.position) else {
                return EventStatus::Ignored;
            };
            if !self.columns[column].sortable() {
                return EventStatus::Ignored;
            }
            self.cycle_sort(column);
            context.request_redraw();
            return EventStatus::Handled;
        }
        let Some(row) = self.row_at(pointer.position) else {
            return EventStatus::Ignored;
        };
        if let Some(action) = self.row_action_at(pointer.position) {
            self.row_action.emit(&(row, action));
            context.request_redraw();
            return EventStatus::Handled;
        }
        context.request_focus();
        context.capture_pointer(pointer.pointer_id);
        if let Some(column) = self.column_at(pointer.position) {
            self.focused_column = column;
        }
        let changed = if pointer.modifiers.contains(Modifiers::CONTROL) {
            self.selection.toggle(row)
        } else {
            self.selection
                .focus(row, pointer.modifiers.contains(Modifiers::SHIFT))
        };
        if changed {
            self.announce_selection();
        }
        let now = Instant::now();
        let double_click = self.last_click.is_some_and(|(time, last)| {
            now.duration_since(time) <= DOUBLE_CLICK_INTERVAL
                && (last.x - pointer.position.x).abs() <= 4.0
                && (last.y - pointer.position.y).abs() <= 4.0
        });
        self.last_click = Some((now, pointer.position));
        if double_click
            && let Some(column) = self.column_at(pointer.position)
            && self.columns[column].editable()
        {
            self.begin_edit(row, column);
            context.request_layout();
        }
        context.request_redraw();
        EventStatus::Handled
    }
}

impl<D: VirtualTableSource + 'static> Widget for VirtualTable<D> {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.offset);
        properties.layout(&self.h_offset);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("virtual-table")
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
        self.selection.retain(self.data.row_count());
        self.focused_column = self
            .focused_column
            .min(self.columns.len().saturating_sub(1));
        self.set_offset(self.offset.get());
        self.set_horizontal_offset(self.h_offset.get());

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
                            .layout(&column.title, &text_style, None),
                    )
                })
                .collect();
            self.header_cache = Some((text_style.clone(), layouts));
        }
        let action_stale = !self.row_actions.is_empty()
            && self.action_cache.as_ref().is_none_or(|(cached, layouts)| {
                *cached != text_style || layouts.len() != self.row_actions.len()
            });
        if action_stale {
            let layouts = self
                .row_actions
                .iter()
                .map(|label| Arc::new(environment.text_shaper().layout(label, &text_style, None)))
                .collect();
            self.action_cache = Some((text_style.clone(), layouts));
        }
        if self.row_actions.is_empty() {
            self.action_cache = None;
        }
        if self
            .edit
            .as_ref()
            .is_some_and(|edit| edit.row >= self.data.row_count())
        {
            self.edit = None;
        }
        let edit_inner_width = self.edit.as_ref().map(|edit| {
            let widths = self.column_widths(self.viewport.width());
            (widths[edit.column] - 2.0 * HORIZONTAL_PADDING).max(0.0)
        });
        if let (Some(edit), Some(inner_width)) = (&mut self.edit, edit_inner_width) {
            if edit.layout.is_none() {
                edit.layout = Some(environment.text_shaper().layout(
                    edit.editor.text(),
                    &text_style,
                    None,
                ));
            }
            if let Some(layout) = &edit.layout {
                let caret = layout.caret_rect(edit.editor.focus(), 1.0).origin.x;
                if caret < edit.scroll_x {
                    edit.scroll_x = caret;
                } else if caret + 1.0 > edit.scroll_x + inner_width {
                    edit.scroll_x = caret + 1.0 - inner_width;
                }
                let max_scroll = (layout.size().width() - inner_width).max(0.0);
                edit.scroll_x = edit.scroll_x.clamp(0.0, max_scroll);
            }
        }
        self.refresh_visible(environment, &text_style);
        LayoutResult::new(self.viewport)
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
        let foreground = style.foreground_or(theme.foreground());
        let accent = style.accent_or(theme.accent());
        let radius = style.corner_radius_or(theme.corner_radius());
        let bg = style.background_or(theme.background());
        if !crate::glass::try_paint_glass_panel(context, bounds, radius, bg, theme) {
            context.fill_rounded_rect(bounds, radius, bg);
        }
        let width = bounds.size.width();
        let column_widths = self.column_widths(width);
        self.paint_header(context, environment, bounds, style, &column_widths);

        let body = Rect::new(
            Point::new(bounds.origin.x, bounds.origin.y + self.header_height),
            size(width, self.body_height()),
        );
        let origins = self.column_origins(&column_widths);
        let pinned = self.pinned_width(&column_widths);
        let background = style.background_or(theme.background());
        let scroll_region = Rect::new(
            Point::new(body.origin.x + pinned, body.origin.y),
            size((width - pinned).max(0.0), self.body_height()),
        );
        context.with_clip(body, |context| {
            for row in &self.visible {
                let row_bounds = Rect::new(
                    Point::new(body.origin.x, body.origin.y + row.y),
                    size(width, self.row_height),
                );
                let selected = self.selection.contains(row.index);
                let hovered = self.hovered_row == Some(row.index);
                let focused = self.keyboard_focus && self.selection.focused() == Some(row.index);
                self.paint_row_highlight(context, row_bounds, row.index, theme);
                context.with_clip(scroll_region, |context| {
                    for (column, layout) in row.layouts.iter().enumerate() {
                        if self.columns[column].pinned() || self.is_editing(row.index, column) {
                            continue;
                        }
                        let cell = Rect::new(
                            Point::new(body.origin.x + origins[column], row_bounds.origin.y),
                            size(column_widths[column], self.row_height),
                        );
                        self.paint_cell_text(context, layout, &cell, foreground);
                    }
                });
                for (column, layout) in row.layouts.iter().enumerate() {
                    if !self.columns[column].pinned() || self.is_editing(row.index, column) {
                        continue;
                    }
                    let cell = Rect::new(
                        Point::new(body.origin.x + origins[column], row_bounds.origin.y),
                        size(column_widths[column], self.row_height),
                    );
                    context.fill_rect(cell, background);
                    if selected {
                        context.fill_rect(cell, theme.selection());
                    } else if hovered {
                        context.fill_rect(cell, theme.control_hover_background());
                    } else if focused {
                        context.fill_rect(cell, focus_tint(theme));
                    }
                    self.paint_cell_text(context, layout, &cell, foreground);
                }
                if focused {
                    paint_focus_bar(context, row_bounds, accent);
                }
                if self.keyboard_focus && self.selection.focused() == Some(row.index) {
                    let column = self
                        .focused_column
                        .min(column_widths.len().saturating_sub(1));
                    if let Some(cell_width) = column_widths.get(column) {
                        let cell = Rect::new(
                            Point::new(body.origin.x + origins[column], row_bounds.origin.y),
                            size(*cell_width, self.row_height),
                        );
                        if self.columns[column].pinned() {
                            context.stroke_rect(cell, 2.0, accent);
                        } else {
                            context.with_clip(scroll_region, |context| {
                                context.stroke_rect(cell, 2.0, accent);
                            });
                        }
                    }
                }
                if let Some(edit) = &self.edit
                    && edit.row == row.index
                {
                    let cell = Rect::new(
                        Point::new(body.origin.x + origins[edit.column], row_bounds.origin.y),
                        size(column_widths[edit.column], self.row_height),
                    );
                    self.paint_edit_cell(context, environment, style, &cell);
                }
                if !self.row_actions.is_empty()
                    && (self.hovered_row == Some(row.index)
                        || (self.keyboard_focus && self.selection.focused() == Some(row.index)))
                {
                    self.paint_row_actions(context, environment, style, row_bounds);
                }
            }
        });
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        if let Some(status) = self.handle_edit_input(context, event) {
            return status;
        }
        match event {
            InputEvent::PointerDown(pointer) => self.handle_pointer_down(context, pointer),
            InputEvent::PointerMove(pointer) => {
                let Some((column, start_x, start_width)) = self
                    .resizing
                    .as_ref()
                    .map(|resize| (resize.column, resize.start_x, resize.start_width))
                else {
                    let hovered = if pointer.position.y < self.header_height {
                        None
                    } else {
                        self.row_at(pointer.position)
                    };
                    if hovered != self.hovered_row {
                        self.hovered_row = hovered;
                        context.request_redraw();
                    }
                    return EventStatus::Ignored;
                };
                if !pointer.buttons.contains_button(PointerButton::Primary) {
                    // The primary button went up without a PointerUp reaching
                    // us (for example after a window switch); stop resizing
                    // instead of following a button-less pointer.
                    self.resizing = None;
                    context.release_pointer(pointer.pointer_id);
                    context.request_redraw();
                    return EventStatus::Ignored;
                }
                self.columns[column].width =
                    (start_width + (pointer.position.x - start_x)).max(MIN_COLUMN_WIDTH);
                context.request_layout();
                EventStatus::Handled
            }
            InputEvent::PointerLeave(_) => {
                if self.hovered_row.take().is_some() {
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::PointerUp(pointer) => {
                self.resizing = None;
                context.release_pointer(pointer.pointer_id);
                EventStatus::Handled
            }
            InputEvent::PointerCancel(pointer) => {
                self.resizing = None;
                context.release_pointer(pointer.pointer_id);
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::Wheel(wheel) => {
                let (dx, dy) = match wheel.delta {
                    WheelDelta::Pixels(delta) => (delta.x, delta.y),
                    WheelDelta::Lines(delta) => (
                        delta.x * self.row_height * 3.0,
                        delta.y * self.row_height * 3.0,
                    ),
                    _ => (0.0, 0.0),
                };
                let shift = wheel.modifiers.contains(Modifiers::SHIFT);
                let horizontal = if shift { dy } else { dx };
                let vertical = if shift { 0.0 } else { dy };
                let old_h = self.h_offset.get();
                self.set_horizontal_offset(old_h - horizontal);
                let old_v = self.offset.get();
                self.set_offset(old_v - vertical);
                if (self.h_offset.get() - old_h).abs() <= f32::EPSILON
                    && (self.offset.get() - old_v).abs() <= f32::EPSILON
                {
                    return EventStatus::Ignored;
                }
                context.request_layout();
                // Consumed the scroll; do not also scroll an ancestor container.
                context.stop_propagation();
                EventStatus::Handled
            }
            InputEvent::KeyDown(key) => self.handle_key(context, key),
            InputEvent::FocusChanged(FocusChanged { focused }) => {
                self.keyboard_focus = *focused == Some(context.current_target());
                if !self.keyboard_focus && self.edit.is_some() {
                    self.commit_edit();
                    context.request_layout();
                }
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

    fn clips_children(&self) -> bool {
        true
    }

    fn accessibility(&self) -> Accessibility {
        let count = self.data.row_count();
        let selected = self.selection.selected().len();
        let mut accessibility = Accessibility::new(AccessibilityRole::Table)
            .with_value(format!("{selected} of {count} selected"))
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(
                AccessibilityActions::FOCUS
                    | AccessibilityActions::SELECT
                    | AccessibilityActions::INCREMENT
                    | AccessibilityActions::DECREMENT,
            );
        if self.selection.mode() == SelectionMode::Multiple {
            accessibility = accessibility.with_states(AccessibilityState::MULTISELECTABLE);
        }
        if let Some(label) = self.data.label() {
            accessibility = accessibility.with_label(label);
        }
        accessibility
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        match action {
            AccessibilityAction::Select => {
                let row = self
                    .selection
                    .focused()
                    .or_else(|| (self.data.row_count() > 0).then_some(0));
                row.is_some_and(|row| {
                    let changed = self.selection.select_only(row);
                    if changed {
                        self.announce_selection();
                    }
                    changed
                })
            }
            AccessibilityAction::Increment | AccessibilityAction::Decrement => {
                let count = self.data.row_count();
                if count == 0 {
                    return false;
                }
                let focused = self.selection.focused().unwrap_or(0);
                let row = if matches!(action, AccessibilityAction::Increment) {
                    (focused + 1).min(count - 1)
                } else {
                    focused.saturating_sub(1)
                };
                let changed = self.selection.focus(row, false);
                self.ensure_visible(row);
                if changed {
                    self.announce_selection();
                }
                true
            }
            _ => false,
        }
    }

    fn accessibility_children(&self) -> Vec<Accessibility> {
        // Only the visible window becomes semantic children; a huge source
        // must not materialize a node per row.
        let count = self.data.row_count();
        let columns = self.data.column_count();
        (self.first_visible()..self.last_visible())
            .map(|row| {
                let label = (0..columns)
                    .map(|column| self.data.cell_text(row, column))
                    .collect::<Vec<_>>()
                    .join(" ");
                let top =
                    self.header_height + index_offset(row, self.row_height) - self.offset.get();
                let mut child = Accessibility::new(AccessibilityRole::Row)
                    .with_label(label)
                    .with_pos_in_set(row + 1, count)
                    .with_actions(AccessibilityActions::CLICK | AccessibilityActions::SELECT)
                    .with_bounds(Rect::new(
                        Point::new(0.0, top),
                        size(self.viewport.width(), self.row_height),
                    ));
                if self.selection.contains(row) {
                    child.states |= AccessibilityState::SELECTED;
                }
                child
            })
            .collect()
    }

    fn accessibility_child_action(&mut self, index: usize, action: &AccessibilityAction) -> bool {
        // Children cover the same visible window the snapshot was built from.
        let row = self.first_visible() + index;
        if row >= self.last_visible() {
            return false;
        }
        match action {
            AccessibilityAction::Select => {
                let changed = self.selection.select_only(row);
                if changed {
                    self.announce_selection();
                }
                changed
            }
            AccessibilityAction::Click => {
                if self.selection.select_only(row) {
                    self.announce_selection();
                }
                self.activated.emit(&(row, self.focused_column));
                true
            }
            _ => false,
        }
    }
}

impl<D: VirtualTableSource> VirtualTable<D> {
    fn first_visible(&self) -> usize {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let row = (self.offset.get() / self.row_height) as usize;
        row.saturating_sub(OVERSCAN)
    }

    fn last_visible(&self) -> usize {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let row = ((self.offset.get() + self.body_height()) / self.row_height).ceil() as usize;
        (row + OVERSCAN + 1).min(self.data.row_count())
    }

    fn column_widths(&self, available: f32) -> Vec<f32> {
        if self.widths_fixed {
            return self.columns.iter().map(Column::width).collect();
        }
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
            .map(|column| column.width * scale)
            .collect()
    }

    /// Paints the fixed header, reusing the titles shaped during layout.
    fn paint_header(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
        column_widths: &[f32],
    ) {
        let theme = environment.theme();
        let foreground = style.foreground_or(theme.foreground());
        let accent = style.accent_or(theme.accent());
        let header = Rect::new(bounds.origin, size(bounds.size.width(), self.header_height));
        let header_bg = crate::glass::glass_tint(theme.control_background(), theme);
        context.fill_rect(header, header_bg);
        let origins = self.column_origins(column_widths);
        let pinned = self.pinned_width(column_widths);
        let scroll_region = Rect::new(
            Point::new(bounds.origin.x + pinned, bounds.origin.y),
            size((bounds.size.width() - pinned).max(0.0), self.header_height),
        );
        let header_style = TextStyle::new_with_font(environment.font_for(style), foreground);
        // Reuse the titles shaped during layout when the paint style
        // matches; a differing style falls back to shaping this frame.
        let cached = self
            .header_cache
            .as_ref()
            .filter(|(cached_style, layouts)| {
                *cached_style == header_style && layouts.len() == self.columns.len()
            })
            .map(|(_, layouts)| layouts);
        let paint_cell = |context: &mut PaintContext<'_>, index: usize| {
            let cell = Rect::new(
                Point::new(bounds.origin.x + origins[index], bounds.origin.y),
                size(column_widths[index], self.header_height),
            );
            let layout = cached.map_or_else(
                || {
                    Arc::new(environment.text_shaper().layout(
                        &self.columns[index].title,
                        &header_style,
                        None,
                    ))
                },
                |layouts| Arc::clone(&layouts[index]),
            );
            context.with_clip(cell.inset(default_insets()), |context| {
                context.draw_text(
                    layout,
                    Point::new(cell.origin.x + HORIZONTAL_PADDING, cell.origin.y + 7.0),
                );
            });
            if let Some(sort) = self.sort.filter(|sort| sort.column() == index) {
                paint_sort_indicator(context, &cell, sort.direction(), accent);
            }
            context.fill_rect(
                Rect::new(
                    Point::new(cell.origin.x + cell.size.width() - 1.0, bounds.origin.y),
                    size(1.0, self.header_height),
                ),
                theme.control_background(),
            );
        };
        context.with_clip(header, |context| {
            context.with_clip(scroll_region, |context| {
                for (index, column) in self.columns.iter().enumerate() {
                    if !column.pinned() {
                        paint_cell(context, index);
                    }
                }
            });
            for index in 0..self.columns.len() {
                if self.columns[index].pinned() {
                    let cell = Rect::new(
                        Point::new(bounds.origin.x + origins[index], bounds.origin.y),
                        size(column_widths[index], self.header_height),
                    );
                    context.fill_rect(cell, header_bg);
                    paint_cell(context, index);
                }
            }
            if let Some(resize) = &self.resizing {
                let boundary =
                    bounds.origin.x + origins[resize.column] + column_widths[resize.column];
                context.fill_rect(
                    Rect::new(
                        Point::new(boundary - 1.0, bounds.origin.y),
                        size(2.0, self.header_height),
                    ),
                    accent,
                );
            }
        });
    }

    /// Paints a body row's selection tint or hover tint, or the weaker focus
    /// tint when the row holds the keyboard cursor. The leading focus bar is
    /// painted separately, above the pinned cell fills.
    fn paint_row_highlight(
        &self,
        context: &mut PaintContext<'_>,
        row_bounds: Rect,
        index: usize,
        theme: &dyn Theme,
    ) {
        if self.selection.contains(index) {
            context.fill_rect(row_bounds, theme.selection());
        } else if self.hovered_row == Some(index) {
            context.fill_rect(row_bounds, theme.control_hover_background());
        } else if self.keyboard_focus && self.selection.focused() == Some(index) {
            context.fill_rect(row_bounds, focus_tint(theme));
        }
    }

    /// Paints one body cell's text, clipped to the cell and vertically centered.
    fn paint_cell_text(
        &self,
        context: &mut PaintContext<'_>,
        layout: &Arc<TextLayout>,
        cell: &Rect,
        foreground: Color,
    ) {
        context.with_clip(cell.inset(default_insets()), |context| {
            let layout = if layout.color() == foreground {
                Arc::clone(layout)
            } else {
                Arc::new((**layout).clone().with_color(foreground))
            };
            let text_height = layout.size().height();
            context.draw_text(
                layout,
                Point::new(
                    cell.origin.x + HORIZONTAL_PADDING,
                    cell.origin.y + (self.row_height - text_height) / 2.0,
                ),
            );
        });
    }

    /// Whether the inline editor is open on this cell.
    fn is_editing(&self, row: usize, column: usize) -> bool {
        self.edit
            .as_ref()
            .is_some_and(|edit| edit.row == row && edit.column == column)
    }

    /// Paints the inline editor over its cell: surface, accent border,
    /// selection, text, and caret, scrolled to keep the caret visible.
    fn paint_edit_cell(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        style: &DssStyle,
        cell: &Rect,
    ) {
        let Some(edit) = &self.edit else {
            return;
        };
        let Some(layout) = &edit.layout else {
            return;
        };
        let theme = environment.theme();
        let foreground = style.foreground_or(theme.foreground());
        let accent = style.accent_or(theme.accent());
        context.fill_rect(*cell, crate::glass::glass_tint(theme.background(), theme));
        context.stroke_rect(*cell, 1.0, accent);
        let inner = cell.inset(default_insets());
        let text_height = layout.size().height();
        let origin = Point::new(
            inner.origin.x - edit.scroll_x,
            cell.origin.y + (self.row_height - text_height) / 2.0,
        );
        context.with_clip(inner, |context| {
            let layout = if layout.color() == foreground {
                layout.clone()
            } else {
                layout.clone().with_color(foreground)
            };
            if edit.editor.has_selection() {
                for rect in layout.selection_rects(edit.editor.selection()) {
                    context.fill_rect(
                        Rect::new(
                            Point::new(rect.origin.x + origin.x, rect.origin.y + origin.y),
                            rect.size,
                        ),
                        theme.selection(),
                    );
                }
            }
            context.draw_text(layout.clone(), origin);
            let caret = layout.caret_rect(edit.editor.focus(), 1.0);
            context.fill_rect(
                Rect::new(
                    Point::new(caret.origin.x + origin.x, inner.origin.y),
                    size(1.0, inner.size.height().max(caret.size.height())),
                ),
                accent,
            );
        });
    }

    /// Paints the action strip at the right edge of a hovered or focused row.
    fn paint_row_actions(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        style: &DssStyle,
        row_bounds: Rect,
    ) {
        let strip = self.actions_width();
        let Some((_, layouts)) = &self.action_cache else {
            return;
        };
        if strip <= 0.0 {
            return;
        }
        let theme = environment.theme();
        let accent = style.accent_or(theme.accent());
        let x0 = row_bounds.origin.x + (row_bounds.size.width() - strip).max(0.0);
        context.fill_rect(
            Rect::new(
                Point::new(x0, row_bounds.origin.y),
                size(strip.min(row_bounds.size.width()), self.row_height),
            ),
            theme.background(),
        );
        let mut x = x0;
        for layout in layouts {
            let width = layout.size().width();
            let text_height = layout.size().height();
            let layout = if layout.color() == accent {
                Arc::clone(layout)
            } else {
                Arc::new((**layout).clone().with_color(accent))
            };
            context.draw_text(
                layout,
                Point::new(
                    x + ACTION_PADDING,
                    row_bounds.origin.y + (self.row_height - text_height) / 2.0,
                ),
            );
            x += width + 2.0 * ACTION_PADDING;
        }
    }

    fn column_at(&self, position: Point) -> Option<usize> {
        let widths = self.column_widths(self.viewport.width());
        let origins = self.column_origins(&widths);
        let pinned = self.pinned_width(&widths);
        for (index, width) in widths.iter().enumerate() {
            let origin = origins[index];
            if position.x >= origin && position.x < origin + width {
                if self.columns[index].pinned() || position.x >= pinned {
                    return Some(index);
                }
                return None;
            }
        }
        None
    }

    /// The header boundary within resize grip range of `x`, if any.
    fn resize_grip_at(&self, x: f32) -> Option<usize> {
        let widths = self.column_widths(self.viewport.width());
        let origins = self.column_origins(&widths);
        let pinned = self.pinned_width(&widths);
        for (index, width) in widths.iter().enumerate() {
            let boundary = origins[index] + width;
            if (boundary - x).abs() <= RESIZE_GRIP
                && boundary >= 0.0
                && boundary <= self.viewport.width()
                && (self.columns[index].pinned() || boundary >= pinned)
            {
                return Some(index);
            }
        }
        None
    }

    /// Scrolls horizontally so the focused non-pinned column stays in view.
    fn ensure_column_visible(&mut self, column: usize) {
        if self.columns.get(column).is_none_or(Column::pinned) {
            return;
        }
        let widths = self.column_widths(self.viewport.width());
        let origins = self.column_origins(&widths);
        let pinned = self.pinned_width(&widths);
        let left = origins[column];
        let right = left + widths[column];
        let offset = self.h_offset.get();
        let target = if left < pinned {
            offset - (pinned - left)
        } else if right > self.viewport.width() {
            offset + (right - self.viewport.width())
        } else {
            offset
        };
        self.set_horizontal_offset(target);
    }

    /// Applies an editor operation to the inline edit and marks its shaped
    /// text stale so the next layout reshapes it and keeps the caret visible.
    fn apply_cell_edit(
        &mut self,
        context: &mut EventContext<'_>,
        operation: impl FnOnce(&mut TextEditor),
    ) {
        if let Some(edit) = &mut self.edit {
            operation(&mut edit.editor);
            edit.layout = None;
        }
        context.request_layout();
        context.request_redraw();
    }

    /// Whether `position` falls inside the cell being edited.
    fn edit_cell_contains(&self, position: Point) -> bool {
        let Some(edit) = &self.edit else {
            return false;
        };
        let widths = self.column_widths(self.viewport.width());
        let origins = self.column_origins(&widths);
        let pinned = self.pinned_width(&widths);
        let x = origins[edit.column];
        let y = self.header_height + index_offset(edit.row, self.row_height) - self.offset.get();
        if !self.columns[edit.column].pinned() && position.x < pinned {
            return false;
        }
        position.x >= x
            && position.x < x + widths[edit.column]
            && position.y >= y
            && position.y < y + self.row_height
    }

    /// Moves the inline edit caret to the pointer position.
    fn place_edit_caret(&mut self, pointer: &drawen_core::PointerEvent) {
        let widths = self.column_widths(self.viewport.width());
        let origins = self.column_origins(&widths);
        let offset = self.offset.get();
        let header_height = self.header_height;
        let row_height = self.row_height;
        let Some(edit) = &mut self.edit else {
            return;
        };
        let Some(layout) = &edit.layout else {
            return;
        };
        let cell_x = origins[edit.column];
        let cell_y = header_height + index_offset(edit.row, row_height) - offset;
        let text_y = cell_y + (row_height - layout.size().height()) / 2.0;
        let byte = layout.byte_at_point(Point::new(
            pointer.position.x - (cell_x + HORIZONTAL_PADDING) + edit.scroll_x,
            pointer.position.y - text_y,
        ));
        if pointer.modifiers.contains(Modifiers::SHIFT) {
            edit.editor.move_to(byte, true);
        } else {
            edit.editor.set_caret(byte);
        }
    }

    /// Keyboard handling while an inline cell edit is active.
    fn handle_edit_key(
        &mut self,
        context: &mut EventContext<'_>,
        key: &drawen_core::KeyEvent,
    ) -> EventStatus {
        let extend = key.modifiers.contains(Modifiers::SHIFT);
        let command =
            key.modifiers.contains(Modifiers::CONTROL) || key.modifiers.contains(Modifiers::META);
        match &key.key {
            Key::Named(NamedKey::Enter) => {
                self.commit_edit();
                context.request_layout();
            }
            Key::Named(NamedKey::Escape) => {
                self.cancel_edit();
                context.request_redraw();
            }
            Key::Named(NamedKey::ArrowUp) => {
                if let Some(edit) = &self.edit {
                    let row = edit.row.saturating_sub(1);
                    self.commit_edit();
                    self.move_focus(context, row, false);
                }
            }
            Key::Named(NamedKey::ArrowDown) => {
                if let Some(edit) = &self.edit {
                    let row = edit.row + 1;
                    self.commit_edit();
                    self.move_focus(context, row, false);
                }
            }
            Key::Named(NamedKey::Backspace) => {
                self.apply_cell_edit(context, |editor| {
                    editor.backspace(command);
                });
            }
            Key::Named(NamedKey::Delete) => {
                self.apply_cell_edit(context, |editor| {
                    editor.delete(command);
                });
            }
            Key::Named(NamedKey::ArrowLeft) => {
                self.apply_cell_edit(context, |editor| {
                    editor.move_horizontal(false, command, extend);
                });
            }
            Key::Named(NamedKey::ArrowRight) => {
                self.apply_cell_edit(context, |editor| {
                    editor.move_horizontal(true, command, extend);
                });
            }
            Key::Named(NamedKey::Home) => {
                self.apply_cell_edit(context, |editor| {
                    editor.move_to(0, extend);
                });
            }
            Key::Named(NamedKey::End) => {
                self.apply_cell_edit(context, |editor| {
                    let end = editor.text().len();
                    editor.move_to(end, extend);
                });
            }
            Key::Character(character) if command && character.eq_ignore_ascii_case("a") => {
                self.apply_cell_edit(context, TextEditor::select_all);
            }
            Key::Character(character) if command && character.eq_ignore_ascii_case("c") => {
                if let Some(edit) = &self.edit
                    && let Some(selection) = edit.editor.selected_text()
                {
                    context.write_clipboard(selection);
                }
            }
            Key::Character(character) if command && character.eq_ignore_ascii_case("x") => {
                if let Some(edit) = &self.edit
                    && let Some(selection) = edit.editor.selected_text()
                {
                    context.write_clipboard(selection);
                }
                self.apply_cell_edit(context, |editor| {
                    editor.delete_selection();
                });
            }
            Key::Character(character) if command && character.eq_ignore_ascii_case("v") => {
                if let Some(text) = context.read_clipboard() {
                    self.apply_cell_edit(context, |editor| {
                        editor.insert(&text);
                    });
                }
            }
            Key::Character(character) if command && character.eq_ignore_ascii_case("z") => {
                self.apply_cell_edit(context, |editor| {
                    editor.undo();
                });
            }
            Key::Character(character) if command && character.eq_ignore_ascii_case("y") => {
                self.apply_cell_edit(context, |editor| {
                    editor.redo();
                });
            }
            _ => {}
        }
        EventStatus::Handled
    }
}

#[allow(clippy::cast_precision_loss)]
fn row_extent(count: usize, row_height: f32) -> f32 {
    count as f32 * row_height
}

#[allow(clippy::cast_precision_loss)]
fn index_offset(index: usize, row_height: f32) -> f32 {
    index as f32 * row_height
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

fn default_insets() -> drawen_core::Insets {
    drawen_core::Insets::new(0.0, HORIZONTAL_PADDING, 0.0, HORIZONTAL_PADDING)
}

/// Paints a small triangular sort indicator at the right edge of a header cell.
///
/// The triangle is four stacked bars, narrow end first for ascending and wide
/// end first for descending, so it needs no path or glyph support.
#[allow(clippy::cast_precision_loss)]
fn paint_sort_indicator(
    context: &mut PaintContext<'_>,
    cell: &Rect,
    direction: SortDirection,
    color: Color,
) {
    const BAR_HEIGHT: f32 = 1.5;
    const BAR_GAP: f32 = 0.5;
    const WIDTHS: [f32; 4] = [2.0, 4.0, 6.0, 8.0];
    let total_height = WIDTHS.len() as f32 * BAR_HEIGHT + (WIDTHS.len() - 1) as f32 * BAR_GAP;
    let center_x = cell.origin.x + cell.size.width() - HORIZONTAL_PADDING - 4.0;
    let mut y = cell.origin.y + (cell.size.height() - total_height) / 2.0;
    for (index, width) in WIDTHS.iter().enumerate() {
        let width = match direction {
            SortDirection::Ascending => *width,
            SortDirection::Descending => WIDTHS[WIDTHS.len() - 1 - index],
        };
        context.fill_rect(
            Rect::new(
                Point::new(center_x - width / 2.0, y),
                size(width, BAR_HEIGHT),
            ),
            color,
        );
        y += BAR_HEIGHT + BAR_GAP;
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height)
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_core::{
        Constraints, InputEvent, Key, KeyCode, Modifiers, NamedKey, Point, PointerButton,
        PointerButtons, PointerEvent, PointerId, Size,
    };
    use drawen_render::{DisplayCommand, DisplayList, PaintContext};
    use drawen_ui::{LightTheme, Theme, UiRuntime};

    use super::*;
    use crate::{ContextMenu, Menu, MenuEntry};

    struct Rows(usize);

    impl VirtualDataSource for Rows {
        fn row_count(&self) -> usize {
            self.0
        }

        fn row_key(&self, row: usize) -> u64 {
            u64::try_from(row).expect("test rows fit u64")
        }

        fn row_text(&self, row: usize, buffer: &mut String) {
            use std::fmt::Write;
            write!(buffer, "Row {row}").expect("writing to a String cannot fail");
        }
    }

    impl VirtualTableSource for Rows {
        fn row_count(&self) -> usize {
            self.0
        }

        fn row_key(&self, row: usize) -> u64 {
            u64::try_from(row).expect("test rows fit u64")
        }

        fn column_count(&self) -> usize {
            3
        }

        fn column_title(&self, column: usize) -> String {
            format!("Column {column}")
        }

        fn column_width(&self, _: usize) -> f32 {
            60.0
        }

        fn cell_text(&self, row: usize, column: usize) -> String {
            format!("{row}:{column}")
        }
    }

    fn viewport(width: f32, height: f32) -> Constraints {
        Constraints::tight(Size::new(width, height)).expect("valid tight constraints")
    }

    fn pointer_down(x: f32, y: f32) -> InputEvent {
        InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(x, y),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn secondary_down(x: f32, y: f32) -> InputEvent {
        InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(x, y),
            button: Some(PointerButton::Secondary),
            buttons: PointerButtons::SECONDARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn key(named: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(named),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    fn repeat_key(named: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(named),
            code: KeyCode::Unidentified,
            repeat: true,
            modifiers: Modifiers::NONE,
        })
    }

    fn draw_text_count(list: &DisplayList) -> usize {
        list.commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::DrawText { .. }))
            .count()
    }

    /// Thirty rows of 10px in a 100x100 viewport: content 300, max offset
    /// 200, track y 2..98, thumb 32px tall at y 2..34 when unscrolled.
    fn bar_list() -> UiRuntime {
        let mut runtime = UiRuntime::new(VirtualList::new(Rows(30), 10.0));
        runtime
            .layout(viewport(100.0, 100.0))
            .expect("layout succeeds");
        runtime
    }

    fn list_selection(runtime: &UiRuntime) -> BTreeSet<usize> {
        runtime
            .widget_as::<VirtualList<Rows>>(runtime.root())
            .expect("root is the list")
            .selection
            .selected()
            .clone()
    }

    #[test]
    fn scrollbar_thumb_drag_scrolls_without_selecting() {
        let mut runtime = bar_list();
        let offset = runtime
            .widget_as::<VirtualList<Rows>>(runtime.root())
            .expect("root is the list")
            .offset();

        // Press the thumb (strip x 92..100, thumb y 2..34 at offset zero).
        assert!(
            runtime
                .dispatch_event(&pointer_down(95.0, 10.0))
                .is_handled()
        );
        assert!(
            list_selection(&runtime).is_empty(),
            "the bar press must not select"
        );
        // Drag so the thumb origin moves from 2 to 58: 56/64 of the travel.
        assert!(
            runtime
                .dispatch_event(&pointer_move(95.0, 66.0))
                .is_handled()
        );
        assert!((offset.get() - 175.0).abs() <= f32::EPSILON);
        assert!(runtime.dispatch_event(&pointer_up(95.0, 66.0)).is_handled());

        // A press outside the bar still selects the row under the pointer.
        runtime
            .layout(viewport(100.0, 100.0))
            .expect("relayout succeeds");
        assert!(
            runtime
                .dispatch_event(&pointer_down(10.0, 15.0))
                .is_handled()
        );
        assert_eq!(list_selection(&runtime), BTreeSet::from([19]));
    }

    #[test]
    fn track_click_pages_toward_the_click() {
        let mut runtime = bar_list();
        let offset = runtime
            .widget_as::<VirtualList<Rows>>(runtime.root())
            .expect("root is the list")
            .offset();

        // Click below the thumb: page down by a viewport.
        assert!(
            runtime
                .dispatch_event(&pointer_down(95.0, 90.0))
                .is_handled()
        );
        assert!((offset.get() - 100.0).abs() <= f32::EPSILON);
        assert!(list_selection(&runtime).is_empty());
        // Click above the moved thumb (now y 34..66): page back up.
        runtime
            .layout(viewport(100.0, 100.0))
            .expect("relayout succeeds");
        assert!(
            runtime
                .dispatch_event(&pointer_down(95.0, 5.0))
                .is_handled()
        );
        assert!(offset.get().abs() <= f32::EPSILON);
    }

    #[test]
    fn scrollbar_paints_only_when_the_rows_overflow() {
        let mut runtime = bar_list();
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        let bars = list
            .commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::FillRoundedRect { .. }))
            .count();
        assert_eq!(bars, 3, "the background, the track, and the thumb");

        let mut runtime = UiRuntime::new(VirtualList::new(Rows(10), 10.0));
        runtime
            .layout(viewport(100.0, 100.0))
            .expect("layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        let bars = list
            .commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::FillRoundedRect { .. }))
            .count();
        assert_eq!(bars, 1, "only the background without overflow");
    }

    #[test]
    fn keyboard_focused_row_paints_a_bar_under_the_runtime_focus_border() {
        let mut runtime = UiRuntime::new(VirtualList::new(Rows(100), 20.0));
        runtime
            .layout(viewport(200.0, 100.0))
            .expect("layout succeeds");
        runtime.focus_widget(runtime.root()).expect("list focuses");
        assert!(
            runtime
                .dispatch_event(&key(NamedKey::ArrowDown))
                .is_handled()
        );
        runtime
            .layout(viewport(200.0, 100.0))
            .expect("layout succeeds");
        runtime.settle_animations();
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");

        // The cursor row carries the leading accent bar...
        assert!(list.commands().iter().any(|command| matches!(
            command,
            DisplayCommand::FillRoundedRect { rect, color, .. }
                if *rect == Rect::new(Point::new(2.0, 4.0), size(3.0, 12.0))
                    && *color == LightTheme.accent()
        )));
        // ...and the runtime hugs the panel with an accent focus border.
        assert!(list.commands().iter().any(|command| matches!(
            command,
            DisplayCommand::StrokeRoundedRect { color, .. }
                if *color == LightTheme.focus_ring()
        )));

        // With the selection cleared the cursor row falls back to the weaker
        // focus tint instead of the selection tint. `clear` drops the cursor
        // too, so restore it to keep the keyboard focus on row 0.
        let model = runtime
            .widget_mut_as::<VirtualList<Rows>>(runtime.root())
            .expect("root is the list")
            .selection_mut();
        model.clear();
        model.focused = Some(0);
        runtime
            .layout(viewport(200.0, 100.0))
            .expect("layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        let selection = LightTheme.selection();
        let tint = selection.with_alpha(selection.alpha * 0.6);
        assert!(list.commands().iter().any(|command| matches!(
            command,
            DisplayCommand::FillRect { rect, color }
                if *rect == Rect::new(Point::ZERO, size(200.0, 20.0)) && *color == tint
        )));
    }

    #[test]
    fn empty_list_focus_still_paints_the_focus_border() {
        let mut runtime = UiRuntime::new(VirtualList::new(Rows(0), 20.0));
        runtime
            .layout(viewport(200.0, 100.0))
            .expect("layout succeeds");
        runtime.focus_widget(runtime.root()).expect("list focuses");
        runtime.settle_animations();
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        // No row exists to carry a cursor tint, so the panel border is the
        // only keyboard-focus indicator.
        assert!(list.commands().iter().any(|command| matches!(
            command,
            DisplayCommand::StrokeRoundedRect { rect, color, .. }
                if *rect == Rect::new(Point::new(0.75, 0.75), size(198.5, 98.5))
                    && *color == LightTheme.focus_ring()
        )));
    }

    #[test]
    fn virtual_list_shapes_only_the_visible_window_and_reuses_keys() {
        let mut runtime = UiRuntime::new(VirtualList::new(Rows(10_000), 20.0));
        runtime
            .layout(viewport(200.0, 100.0))
            .expect("layout succeeds");
        let mut first = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut first))
            .expect("paint succeeds");
        let visible = draw_text_count(&first);
        assert!(
            (1..=8).contains(&visible),
            "unexpected visible rows: {visible}"
        );

        let scroll = InputEvent::Wheel(drawen_core::WheelEvent {
            position: Point::new(10.0, 10.0),
            delta: drawen_core::WheelDelta::Pixels(Point::new(0.0, -60.0)),
            modifiers: Modifiers::NONE,
        });
        assert!(runtime.dispatch_event(&scroll).is_handled());
        runtime
            .layout(viewport(200.0, 100.0))
            .expect("layout succeeds");
        let mut second = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut second))
            .expect("paint succeeds");
        let scrolled = draw_text_count(&second);
        assert!(
            (1..=8).contains(&scrolled),
            "unexpected visible rows after scrolling: {scrolled}"
        );
    }

    #[test]
    fn keyboard_navigation_moves_and_extends_selection() {
        let list = VirtualList::new(Rows(100), 20.0);
        let selection = list.selection_changed();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let subscription = selection.subscribe({
            let observed = Rc::clone(&observed);
            move |rows| observed.borrow_mut().push(rows.clone())
        });
        let mut runtime = UiRuntime::new(list);
        runtime
            .layout(viewport(200.0, 100.0))
            .expect("layout succeeds");
        let _ = runtime.dispatch_event(&pointer_down(10.0, 10.0));
        runtime
            .layout(viewport(200.0, 100.0))
            .expect("layout succeeds");
        assert!(
            runtime
                .dispatch_event(&key(NamedKey::ArrowDown))
                .is_handled()
        );
        runtime
            .layout(viewport(200.0, 100.0))
            .expect("layout succeeds");

        assert_eq!(
            *observed.borrow(),
            vec![BTreeSet::from([0]), BTreeSet::from([1])]
        );
        drop(subscription);
        drop(selection);
    }

    #[test]
    fn page_keys_step_the_table_by_a_viewport() {
        let table = VirtualTable::new(Rows(100), vec![Column::new("A", 60.0)]);
        let selection = table.selection_changed();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = selection.subscribe({
            let observed = Rc::clone(&observed);
            move |rows| observed.borrow_mut().push(rows.clone())
        });
        let mut runtime = UiRuntime::new(table);
        // A 90-pixel body with 28-pixel rows pages three rows at a time.
        runtime
            .layout(viewport(180.0, 120.0))
            .expect("layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("table accepts focus");
        assert!(
            runtime
                .dispatch_event(&key(NamedKey::PageDown))
                .is_handled()
        );
        assert!(
            runtime
                .dispatch_event(&key(NamedKey::PageDown))
                .is_handled()
        );
        assert!(runtime.dispatch_event(&key(NamedKey::PageUp)).is_handled());
        assert!(runtime.dispatch_event(&key(NamedKey::End)).is_handled());
        assert!(runtime.dispatch_event(&key(NamedKey::PageUp)).is_handled());
        assert!(runtime.dispatch_event(&key(NamedKey::Home)).is_handled());
        assert_eq!(
            *observed.borrow(),
            vec![
                BTreeSet::from([3]),
                BTreeSet::from([6]),
                BTreeSet::from([3]),
                BTreeSet::from([99]),
                BTreeSet::from([96]),
                BTreeSet::from([0]),
            ]
        );
    }

    fn shift_key(named: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(named),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::SHIFT,
        })
    }

    #[test]
    fn list_activation_keys_ignore_auto_repeat() {
        let list = VirtualList::new(Rows(10), 10.0);
        let activated = list.activated();
        let seen = Rc::new(RefCell::new(Vec::new()));
        let _subscription = activated.subscribe({
            let seen = Rc::clone(&seen);
            move |row| seen.borrow_mut().push(*row)
        });
        let mut runtime = UiRuntime::new(list);
        runtime
            .layout(viewport(100.0, 100.0))
            .expect("layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("list accepts focus");

        assert!(
            runtime
                .dispatch_event(&key(NamedKey::ArrowDown))
                .is_handled()
        );
        assert!(runtime.dispatch_event(&key(NamedKey::Enter)).is_handled());
        assert_eq!(*seen.borrow(), vec![0]);
        // A held Enter must not activate the row again.
        assert!(
            !runtime
                .dispatch_event(&repeat_key(NamedKey::Enter))
                .is_handled()
        );
        assert_eq!(*seen.borrow(), vec![0]);
        // Space toggles the focused row once; repeat must not toggle it back.
        assert!(runtime.dispatch_event(&key(NamedKey::Space)).is_handled());
        assert!(list_selection(&runtime).is_empty());
        assert!(
            !runtime
                .dispatch_event(&repeat_key(NamedKey::Space))
                .is_handled()
        );
        assert!(list_selection(&runtime).is_empty());
    }

    #[test]
    fn table_activation_keys_ignore_auto_repeat() {
        let table = VirtualTable::new(Rows(10), vec![Column::new("A", 60.0)]);
        let activated = table.activated();
        let seen = Rc::new(RefCell::new(Vec::new()));
        let _subscription = activated.subscribe({
            let seen = Rc::clone(&seen);
            move |cell| seen.borrow_mut().push(*cell)
        });
        let mut runtime = UiRuntime::new(table);
        runtime
            .layout(viewport(180.0, 120.0))
            .expect("layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("table accepts focus");

        assert!(runtime.dispatch_event(&key(NamedKey::Enter)).is_handled());
        assert_eq!(*seen.borrow(), vec![(0, 0)]);
        // A held Enter must not activate the cell again.
        assert!(
            !runtime
                .dispatch_event(&repeat_key(NamedKey::Enter))
                .is_handled()
        );
        assert_eq!(*seen.borrow(), vec![(0, 0)]);
        // Space selects the focused row once; repeat must not deselect it.
        assert!(runtime.dispatch_event(&key(NamedKey::Space)).is_handled());
        let selected = runtime
            .widget_as::<VirtualTable<Rows>>(runtime.root())
            .expect("root is the table")
            .selection()
            .selected()
            .clone();
        assert_eq!(selected, BTreeSet::from([0]));
        assert!(
            !runtime
                .dispatch_event(&repeat_key(NamedKey::Space))
                .is_handled()
        );
        let selected = runtime
            .widget_as::<VirtualTable<Rows>>(runtime.root())
            .expect("root is the table")
            .selection()
            .selected()
            .clone();
        assert_eq!(selected, BTreeSet::from([0]));
    }

    #[test]
    fn accessibility_select_announces_the_list_selection() {
        let mut list = VirtualList::new(Rows(100), 20.0);
        list.selection_mut().set_mode(SelectionMode::Multiple);
        let selection = list.selection_changed();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = selection.subscribe({
            let observed = Rc::clone(&observed);
            move |rows| observed.borrow_mut().push(rows.clone())
        });
        let mut runtime = UiRuntime::new(list);
        runtime
            .layout(viewport(200.0, 100.0))
            .expect("layout succeeds");
        let root = runtime.root();
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Select));
        assert_eq!(*observed.borrow(), vec![BTreeSet::from([0])]);
        // Selecting the already-focused row again is a silent no-op.
        assert!(!runtime.perform_accessibility_action(root, &AccessibilityAction::Select));
        assert_eq!(observed.borrow().len(), 1);
        // After a range extension the action collapses onto the focused row
        // and announces the new selection.
        runtime.focus_widget(root).expect("list accepts focus");
        let _ = runtime.dispatch_event(&shift_key(NamedKey::ArrowDown));
        assert_eq!(
            *observed.borrow(),
            vec![BTreeSet::from([0]), BTreeSet::from([0, 1])]
        );
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Select));
        assert_eq!(
            *observed.borrow(),
            vec![
                BTreeSet::from([0]),
                BTreeSet::from([0, 1]),
                BTreeSet::from([1])
            ]
        );
    }

    #[test]
    fn accessibility_select_announces_the_table_selection() {
        let mut table = VirtualTable::new(Rows(100), vec![Column::new("A", 60.0)]);
        table.selection_mut().set_mode(SelectionMode::Multiple);
        let selection = table.selection_changed();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = selection.subscribe({
            let observed = Rc::clone(&observed);
            move |rows| observed.borrow_mut().push(rows.clone())
        });
        let mut runtime = UiRuntime::new(table);
        runtime
            .layout(viewport(180.0, 120.0))
            .expect("layout succeeds");
        let root = runtime.root();
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Select));
        assert_eq!(*observed.borrow(), vec![BTreeSet::from([0])]);
        assert!(!runtime.perform_accessibility_action(root, &AccessibilityAction::Select));
        assert_eq!(observed.borrow().len(), 1);
        runtime.focus_widget(root).expect("table accepts focus");
        let _ = runtime.dispatch_event(&shift_key(NamedKey::ArrowDown));
        assert_eq!(
            *observed.borrow(),
            vec![BTreeSet::from([0]), BTreeSet::from([0, 1])]
        );
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Select));
        assert_eq!(
            *observed.borrow(),
            vec![
                BTreeSet::from([0]),
                BTreeSet::from([0, 1]),
                BTreeSet::from([1])
            ]
        );
    }

    #[test]
    fn visible_rows_are_named_list_items_that_select_and_activate() {
        let list = VirtualList::new(Rows(100), 20.0);
        let activated = list.activated();
        let seen = Rc::new(RefCell::new(Vec::new()));
        let _subscription = activated.subscribe({
            let seen = Rc::clone(&seen);
            move |row| seen.borrow_mut().push(*row)
        });
        let mut runtime = UiRuntime::new(list);
        runtime
            .layout(viewport(200.0, 100.0))
            .expect("layout succeeds");
        let root = runtime.root();
        let tree = runtime.semantic_tree();
        let children = tree
            .node(root)
            .expect("list is semantic")
            .children()
            .to_vec();
        // A 100-pixel viewport of 20-pixel rows exposes only the visible
        // window plus overscan, never all 100 rows.
        assert_eq!(children.len(), 7);
        let row = tree.node(children[2]).expect("row exists");
        assert_eq!(row.label(), Some("Row 2"));
        assert_eq!(row.role(), AccessibilityRole::ListItem);
        assert!(!row.states().contains(AccessibilityState::SELECTED));

        assert!(runtime.perform_accessibility_action(children[2], &AccessibilityAction::Select));
        let selected = runtime
            .widget_as::<VirtualList<Rows>>(root)
            .expect("root is the list")
            .selection()
            .selected()
            .clone();
        assert_eq!(selected, BTreeSet::from([2]));
        let tree = runtime.semantic_tree();
        assert!(
            tree.node(children[2])
                .expect("row exists")
                .states()
                .contains(AccessibilityState::SELECTED)
        );

        assert!(runtime.perform_accessibility_action(children[3], &AccessibilityAction::Click));
        assert_eq!(*seen.borrow(), vec![3]);
        // Increment/Decrement walk the focus like the arrow keys.
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Increment));
        let selected = runtime
            .widget_as::<VirtualList<Rows>>(root)
            .expect("root is the list")
            .selection()
            .selected()
            .clone();
        assert_eq!(selected, BTreeSet::from([4]));
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Decrement));
        // Unrelated actions are declined.
        assert!(
            !runtime.perform_accessibility_action(
                children[3],
                &AccessibilityAction::SetValue("x".into())
            )
        );
    }

    #[test]
    fn visible_rows_are_named_table_rows_that_select_and_activate() {
        let table = VirtualTable::new(Rows(100), vec![Column::new("A", 60.0)]);
        let activated = table.activated();
        let seen = Rc::new(RefCell::new(Vec::new()));
        let _subscription = activated.subscribe({
            let seen = Rc::clone(&seen);
            move |cell| seen.borrow_mut().push(*cell)
        });
        let mut runtime = UiRuntime::new(table);
        runtime
            .layout(viewport(180.0, 120.0))
            .expect("layout succeeds");
        let root = runtime.root();
        let tree = runtime.semantic_tree();
        let children = tree
            .node(root)
            .expect("table is semantic")
            .children()
            .to_vec();
        assert!(children.len() < 100, "only the visible window is exposed");
        let row = tree.node(children[0]).expect("row exists");
        assert_eq!(row.label(), Some("0:0 0:1 0:2"));
        assert_eq!(row.role(), AccessibilityRole::Row);

        assert!(runtime.perform_accessibility_action(children[1], &AccessibilityAction::Select));
        let selected = runtime
            .widget_as::<VirtualTable<Rows>>(root)
            .expect("root is the table")
            .selection()
            .selected()
            .clone();
        assert_eq!(selected, BTreeSet::from([1]));
        assert!(runtime.perform_accessibility_action(children[2], &AccessibilityAction::Click));
        assert_eq!(*seen.borrow(), vec![(2, 0)]);
        // Increment walks the focused row like ArrowDown.
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Increment));
        let selected = runtime
            .widget_as::<VirtualTable<Rows>>(root)
            .expect("root is the table")
            .selection()
            .selected()
            .clone();
        assert_eq!(selected, BTreeSet::from([3]));
    }

    #[test]
    fn secondary_press_selects_the_row_and_requests_a_context_menu() {
        let list = VirtualList::new(Rows(10), 20.0);
        let requests = Rc::new(RefCell::new(Vec::new()));
        let _subscription = list.context_menu_requested().subscribe({
            let requests = Rc::clone(&requests);
            move |point| requests.borrow_mut().push(*point)
        });
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _selection_subscription = list.selection_changed().subscribe({
            let observed = Rc::clone(&observed);
            move |rows| observed.borrow_mut().push(rows.clone())
        });
        let mut runtime = UiRuntime::new(list);
        runtime
            .layout(viewport(200.0, 100.0))
            .expect("layout succeeds");
        let root = runtime.root();

        // Right-clicking row 2 makes it the only selected row.
        assert!(
            runtime
                .dispatch_event(&secondary_down(50.0, 45.0))
                .is_handled()
        );
        assert_eq!(
            runtime
                .widget_as::<VirtualList<Rows>>(root)
                .expect("root is the list")
                .selection()
                .selected(),
            &BTreeSet::from([2])
        );
        assert_eq!(*requests.borrow(), vec![Point::new(50.0, 45.0)]);
        assert_eq!(*observed.borrow(), vec![BTreeSet::from([2])]);

        // Right-clicking a row already inside a multi-selection keeps the set.
        runtime
            .widget_mut_as::<VirtualList<Rows>>(root)
            .expect("root is the list")
            .selection_mut()
            .toggle(4);
        runtime
            .layout(viewport(200.0, 100.0))
            .expect("relayout succeeds");
        assert!(
            runtime
                .dispatch_event(&secondary_down(50.0, 85.0))
                .is_handled()
        );
        assert_eq!(
            runtime
                .widget_as::<VirtualList<Rows>>(root)
                .expect("root is the list")
                .selection()
                .selected(),
            &BTreeSet::from([2, 4])
        );
        assert_eq!(requests.borrow().len(), 2);
        assert_eq!(observed.borrow().len(), 1);
    }

    #[test]
    fn context_menu_wrapper_opens_on_a_secondary_press_over_the_list() {
        let menu = ContextMenu::new();
        let opened = Rc::new(RefCell::new(0));
        let _subscription = menu.opened().subscribe({
            let opened = Rc::clone(&opened);
            move |()| *opened.borrow_mut() += 1
        });
        let mut runtime = UiRuntime::new(menu);
        let root = runtime.root();
        let list = runtime
            .append_child(root, VirtualList::new(Rows(10), 20.0))
            .expect("list child");
        runtime
            .append_child(root, Menu::new([MenuEntry::item("Copy")]))
            .expect("menu child");
        runtime
            .layout(viewport(200.0, 100.0))
            .expect("layout succeeds");

        assert!(
            runtime
                .dispatch_event(&secondary_down(50.0, 45.0))
                .is_handled()
        );
        runtime
            .layout(viewport(200.0, 100.0))
            .expect("relayout succeeds");
        assert_eq!(*opened.borrow(), 1);
        assert_eq!(
            runtime
                .widget_as::<VirtualList<Rows>>(list)
                .expect("list child")
                .selection()
                .selected(),
            &BTreeSet::from([2])
        );
    }

    #[test]
    fn table_secondary_press_selects_the_row_and_requests_a_context_menu() {
        let table = VirtualTable::new(Rows(10), vec![Column::new("A", 60.0)]);
        let requests = Rc::new(RefCell::new(Vec::new()));
        let _subscription = table.context_menu_requested().subscribe({
            let requests = Rc::clone(&requests);
            move |point| requests.borrow_mut().push(*point)
        });
        let mut runtime = UiRuntime::new(table);
        runtime
            .layout(viewport(180.0, 120.0))
            .expect("layout succeeds");
        let root = runtime.root();

        // Row 1 sits below the 30px header at the theme's 28px row height.
        assert!(
            runtime
                .dispatch_event(&secondary_down(10.0, 72.0))
                .is_handled()
        );
        assert_eq!(
            runtime
                .widget_as::<VirtualTable<Rows>>(root)
                .expect("root is the table")
                .selection()
                .selected(),
            &BTreeSet::from([1])
        );
        // A press on the header keeps the selection but still reports the request.
        assert!(
            runtime
                .dispatch_event(&secondary_down(10.0, 10.0))
                .is_handled()
        );
        assert_eq!(
            runtime
                .widget_as::<VirtualTable<Rows>>(root)
                .expect("root is the table")
                .selection()
                .selected(),
            &BTreeSet::from([1])
        );
        assert_eq!(requests.borrow().len(), 2);
    }

    #[test]
    fn select_all_announces_the_live_selection_without_copying_it() {
        let mut list = VirtualList::new(Rows(1_000_000), 20.0);
        list.selection_mut().set_mode(SelectionMode::Multiple);
        let selection = list.selection_changed();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let subscription = selection.subscribe({
            let observed = Rc::clone(&observed);
            move |rows| observed.borrow_mut().push(rows.len())
        });
        let mut runtime = UiRuntime::new(list);
        runtime
            .layout(viewport(200.0, 100.0))
            .expect("layout succeeds");
        let _ = runtime.dispatch_event(&pointer_down(10.0, 10.0));
        runtime
            .layout(viewport(200.0, 100.0))
            .expect("layout succeeds");
        let select_all = InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Character("a".to_owned()),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::CONTROL,
        });
        assert!(runtime.dispatch_event(&select_all).is_handled());

        assert_eq!(*observed.borrow(), vec![1, 1_000_000]);
        drop(subscription);
        drop(selection);
    }

    #[test]
    fn virtual_table_keeps_headers_and_rows_virtualized() {
        let mut runtime = UiRuntime::new(VirtualTable::new(
            Rows(10_000),
            vec![
                Column::new("A", 60.0),
                Column::new("B", 60.0),
                Column::new("C", 60.0),
            ],
        ));
        runtime
            .layout(viewport(180.0, 120.0))
            .expect("layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        let draws = draw_text_count(&list);
        assert!((3..=24).contains(&draws), "unexpected table draws: {draws}");

        let _ = runtime.dispatch_event(&pointer_down(80.0, 40.0));
        let semantics = runtime.semantic_tree();
        let table = semantics
            .nodes()
            .iter()
            .find(|node| node.role() == AccessibilityRole::Table)
            .expect("table is exposed");
        assert_eq!(table.value(), Some("1 of 10000 selected"));
    }

    fn fill_rect_count(list: &DisplayList) -> usize {
        list.commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::FillRect { .. }))
            .count()
    }

    #[test]
    fn header_click_cycles_sort_and_emits_requests() {
        let table = VirtualTable::new(
            Rows(100),
            vec![
                Column::new("A", 60.0),
                Column::new("B", 60.0),
                Column::new("C", 60.0),
            ],
        );
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = table.sort_changed().subscribe({
            let observed = Rc::clone(&observed);
            move |sort| observed.borrow_mut().push(*sort)
        });
        let mut runtime = UiRuntime::new(table);
        runtime
            .layout(viewport(180.0, 120.0))
            .expect("layout succeeds");
        for _ in 0..3 {
            assert!(
                runtime
                    .dispatch_event(&pointer_down(30.0, 10.0))
                    .is_handled()
            );
        }
        assert_eq!(
            *observed.borrow(),
            vec![
                Some(TableSort::ascending(0)),
                Some(TableSort::descending(0)),
                None,
            ]
        );
    }

    #[test]
    fn clicking_another_column_restarts_ascending() {
        let table = VirtualTable::new(
            Rows(100),
            vec![Column::new("A", 60.0), Column::new("B", 60.0)],
        );
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = table.sort_changed().subscribe({
            let observed = Rc::clone(&observed);
            move |sort| observed.borrow_mut().push(*sort)
        });
        let mut runtime = UiRuntime::new(table);
        runtime
            .layout(viewport(120.0, 120.0))
            .expect("layout succeeds");
        let _ = runtime.dispatch_event(&pointer_down(30.0, 10.0));
        let _ = runtime.dispatch_event(&pointer_down(30.0, 10.0));
        let _ = runtime.dispatch_event(&pointer_down(90.0, 10.0));
        assert_eq!(
            *observed.borrow(),
            vec![
                Some(TableSort::ascending(0)),
                Some(TableSort::descending(0)),
                Some(TableSort::ascending(1)),
            ]
        );
    }

    #[test]
    fn non_sortable_headers_ignore_clicks() {
        let table = VirtualTable::new(
            Rows(100),
            vec![
                Column::new("A", 60.0).with_sortable(false),
                Column::new("B", 60.0),
            ],
        );
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = table.sort_changed().subscribe({
            let observed = Rc::clone(&observed);
            move |sort| observed.borrow_mut().push(*sort)
        });
        let mut runtime = UiRuntime::new(table);
        runtime
            .layout(viewport(120.0, 120.0))
            .expect("layout succeeds");
        assert!(
            !runtime
                .dispatch_event(&pointer_down(30.0, 10.0))
                .is_handled()
        );
        assert!(observed.borrow().is_empty());
        assert!(
            runtime
                .dispatch_event(&pointer_down(90.0, 10.0))
                .is_handled()
        );
        assert_eq!(*observed.borrow(), vec![Some(TableSort::ascending(1))]);
    }

    #[test]
    fn programmatic_sort_paints_the_indicator_without_emitting() {
        let mut sorted = VirtualTable::new(Rows(100), vec![Column::new("A", 60.0)]);
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = sorted.sort_changed().subscribe({
            let observed = Rc::clone(&observed);
            move |sort| observed.borrow_mut().push(*sort)
        });
        sorted.set_sort(Some(TableSort::ascending(0)));
        assert!(observed.borrow().is_empty());
        assert_eq!(sorted.sort(), Some(TableSort::ascending(0)));

        let mut sorted_runtime = UiRuntime::new(sorted);
        sorted_runtime
            .layout(viewport(60.0, 120.0))
            .expect("layout succeeds");
        let mut sorted_list = DisplayList::new();
        sorted_runtime
            .paint(&mut PaintContext::new(&mut sorted_list))
            .expect("paint succeeds");

        let mut plain_runtime =
            UiRuntime::new(VirtualTable::new(Rows(100), vec![Column::new("A", 60.0)]));
        plain_runtime
            .layout(viewport(60.0, 120.0))
            .expect("layout succeeds");
        let mut plain_list = DisplayList::new();
        plain_runtime
            .paint(&mut PaintContext::new(&mut plain_list))
            .expect("paint succeeds");
        // The indicator adds four bars; the plain table paints none.
        assert_eq!(
            fill_rect_count(&sorted_list) - fill_rect_count(&plain_list),
            4
        );
    }

    fn pointer_move(x: f32, y: f32) -> InputEvent {
        InputEvent::PointerMove(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(x, y),
            button: None,
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn pointer_up(x: f32, y: f32) -> InputEvent {
        InputEvent::PointerUp(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(x, y),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::NONE,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn pointer_move_without_button(x: f32, y: f32) -> InputEvent {
        InputEvent::PointerMove(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(x, y),
            button: None,
            buttons: PointerButtons::NONE,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn pointer_cancel() -> InputEvent {
        InputEvent::PointerCancel(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::ZERO,
            button: None,
            buttons: PointerButtons::NONE,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn wheel(dx: f32, dy: f32, modifiers: Modifiers) -> InputEvent {
        InputEvent::Wheel(drawen_core::WheelEvent {
            position: Point::new(10.0, 40.0),
            delta: drawen_core::WheelDelta::Pixels(Point::new(dx, dy)),
            modifiers,
        })
    }

    fn header_title_xs(list: &DisplayList) -> Vec<f32> {
        let mut xs: Vec<f32> = list
            .commands()
            .iter()
            .filter_map(|command| match command {
                DisplayCommand::DrawText { origin, .. }
                    if (origin.y - 7.0).abs() <= f32::EPSILON =>
                {
                    Some(origin.x)
                }
                _ => None,
            })
            .collect();
        xs.sort_by(f32::total_cmp);
        xs
    }

    #[test]
    fn resize_drag_freezes_widths_and_enables_horizontal_scroll() {
        let table = VirtualTable::new(
            Rows(100),
            vec![
                Column::new("A", 60.0),
                Column::new("B", 60.0),
                Column::new("C", 60.0),
            ],
        );
        let h_offset = table.horizontal_offset();
        let mut runtime = UiRuntime::new(table);
        runtime
            .layout(viewport(180.0, 120.0))
            .expect("layout succeeds");
        // Grab the boundary between columns A and B and drag it right.
        assert!(
            runtime
                .dispatch_event(&pointer_down(58.0, 10.0))
                .is_handled()
        );
        assert!(
            runtime
                .dispatch_event(&pointer_move(80.0, 10.0))
                .is_handled()
        );
        assert!(runtime.dispatch_event(&pointer_up(80.0, 10.0)).is_handled());
        runtime
            .layout(viewport(180.0, 120.0))
            .expect("layout succeeds");
        // A is now 82 wide; the 202-wide content overflows by 22. Shift+wheel
        // scrolls horizontally and clamps at the content end.
        assert!(
            runtime
                .dispatch_event(&wheel(0.0, -100.0, Modifiers::SHIFT))
                .is_handled()
        );
        assert_eq!(h_offset.get(), 22.0);
    }

    #[test]
    fn resize_stops_on_pointer_cancel() {
        let table = VirtualTable::new(
            Rows(100),
            vec![
                Column::new("A", 60.0),
                Column::new("B", 60.0),
                Column::new("C", 60.0),
            ],
        );
        let mut runtime = UiRuntime::new(table);
        runtime
            .layout(viewport(180.0, 120.0))
            .expect("layout succeeds");
        assert!(
            runtime
                .dispatch_event(&pointer_down(58.0, 10.0))
                .is_handled()
        );
        assert!(
            runtime
                .dispatch_event(&pointer_move(80.0, 10.0))
                .is_handled()
        );
        // Losing the capture (a window switch) delivers PointerCancel.
        assert!(runtime.dispatch_event(&pointer_cancel()).is_handled());
        let width = runtime
            .widget_as::<VirtualTable<Rows>>(runtime.root())
            .expect("root is the table")
            .columns()[0]
            .width();
        // A later move must not keep resizing the column.
        assert!(
            !runtime
                .dispatch_event(&pointer_move(140.0, 10.0))
                .is_handled()
        );
        let width_after = runtime
            .widget_as::<VirtualTable<Rows>>(runtime.root())
            .expect("root is the table")
            .columns()[0]
            .width();
        assert_eq!(width, width_after);
    }

    #[test]
    fn resize_stops_when_the_primary_button_is_no_longer_held() {
        let table = VirtualTable::new(
            Rows(100),
            vec![
                Column::new("A", 60.0),
                Column::new("B", 60.0),
                Column::new("C", 60.0),
            ],
        );
        let mut runtime = UiRuntime::new(table);
        runtime
            .layout(viewport(180.0, 120.0))
            .expect("layout succeeds");
        assert!(
            runtime
                .dispatch_event(&pointer_down(58.0, 10.0))
                .is_handled()
        );
        assert!(
            runtime
                .dispatch_event(&pointer_move(80.0, 10.0))
                .is_handled()
        );
        let width = runtime
            .widget_as::<VirtualTable<Rows>>(runtime.root())
            .expect("root is the table")
            .columns()[0]
            .width();
        // A button-less move (the button went up outside our view) ends the
        // resize instead of dragging the column further.
        assert!(
            !runtime
                .dispatch_event(&pointer_move_without_button(140.0, 10.0))
                .is_handled()
        );
        let width_after = runtime
            .widget_as::<VirtualTable<Rows>>(runtime.root())
            .expect("root is the table")
            .columns()[0]
            .width();
        assert_eq!(width, width_after);
        // Even a later primary-button move does not resume the stale resize.
        assert!(
            !runtime
                .dispatch_event(&pointer_move(160.0, 10.0))
                .is_handled()
        );
        let width_final = runtime
            .widget_as::<VirtualTable<Rows>>(runtime.root())
            .expect("root is the table")
            .columns()[0]
            .width();
        assert_eq!(width, width_final);
    }

    #[test]
    fn pinned_column_stays_while_the_rest_scrolls() {
        let mut table = VirtualTable::new(
            Rows(100),
            vec![
                Column::new("A", 60.0).with_pinned(true),
                Column::new("B", 60.0),
                Column::new("C", 60.0),
            ],
        );
        table.set_column_width(1, 100.0);
        table.set_column_width(2, 100.0);
        let h_offset = table.horizontal_offset();
        let mut runtime = UiRuntime::new(table);
        runtime
            .layout(viewport(180.0, 120.0))
            .expect("layout succeeds");
        let mut before = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut before))
            .expect("paint succeeds");
        assert_eq!(header_title_xs(&before), vec![10.0, 70.0, 170.0]);

        assert!(
            runtime
                .dispatch_event(&wheel(-40.0, 0.0, Modifiers::NONE))
                .is_handled()
        );
        assert_eq!(h_offset.get(), 40.0);
        runtime
            .layout(viewport(180.0, 120.0))
            .expect("layout succeeds");
        let mut after = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut after))
            .expect("paint succeeds");
        // Pinned A keeps its title at x=10; B and C slide left by the offset.
        assert_eq!(header_title_xs(&after), vec![10.0, 30.0, 130.0]);
    }

    #[test]
    fn arrow_keys_scroll_the_focused_column_into_view() {
        let mut table = VirtualTable::new(
            Rows(100),
            vec![
                Column::new("A", 60.0),
                Column::new("B", 60.0),
                Column::new("C", 60.0),
            ],
        );
        for column in 0..3 {
            table.set_column_width(column, 100.0);
        }
        let h_offset = table.horizontal_offset();
        let mut runtime = UiRuntime::new(table);
        runtime
            .layout(viewport(180.0, 120.0))
            .expect("layout succeeds");
        assert!(
            runtime
                .dispatch_event(&pointer_down(10.0, 40.0))
                .is_handled()
        );
        assert!(
            runtime
                .dispatch_event(&key(NamedKey::ArrowRight))
                .is_handled()
        );
        assert!(
            runtime
                .dispatch_event(&key(NamedKey::ArrowRight))
                .is_handled()
        );
        assert_eq!(h_offset.get(), 120.0);
        assert!(
            runtime
                .dispatch_event(&key(NamedKey::ArrowLeft))
                .is_handled()
        );
        assert!(
            runtime
                .dispatch_event(&key(NamedKey::ArrowLeft))
                .is_handled()
        );
        assert_eq!(h_offset.get(), 0.0);
    }

    #[test]
    fn set_column_width_clamps_to_the_minimum() {
        let mut table = VirtualTable::new(
            Rows(10),
            vec![Column::new("A", 60.0), Column::new("B", 60.0)],
        );
        table.set_column_width(0, 5.0);
        table.set_column_width(1, f32::NAN);
        table.set_column_width(9, 100.0);
        assert_eq!(table.columns()[0].width(), MIN_COLUMN_WIDTH);
        assert_eq!(table.columns()[1].width(), MIN_COLUMN_WIDTH);
        assert_eq!(table.columns().len(), 2);
    }

    fn editable_table() -> VirtualTable<Rows> {
        VirtualTable::new(
            Rows(100),
            vec![
                Column::new("A", 60.0),
                Column::new("B", 60.0).with_editable(true),
                Column::new("C", 60.0).with_editable(true),
            ],
        )
    }

    /// Committed cell edits recorded by [`observe_edits`]: (row, column, text).
    type ObservedEdits = Rc<RefCell<Vec<(usize, usize, String)>>>;

    fn observe_edits(table: &VirtualTable<Rows>) -> (ObservedEdits, drawen_ui::Subscription) {
        let observed = Rc::new(RefCell::new(Vec::new()));
        let subscription = table.cell_edited().subscribe({
            let observed = Rc::clone(&observed);
            move |edit| observed.borrow_mut().push(edit.clone())
        });
        (observed, subscription)
    }

    #[test]
    fn double_click_opens_the_editor_and_enter_commits() {
        let table = editable_table();
        let (observed, _subscription) = observe_edits(&table);
        let mut runtime = UiRuntime::new(table);
        runtime
            .layout(viewport(180.0, 120.0))
            .expect("layout succeeds");
        assert!(
            runtime
                .dispatch_event(&pointer_down(90.0, 40.0))
                .is_handled()
        );
        assert!(
            runtime
                .dispatch_event(&pointer_down(90.0, 40.0))
                .is_handled()
        );
        // The editor opens with the whole value selected, so typing replaces it.
        let _ = runtime.dispatch_event(&InputEvent::TextInput("X".into()));
        assert!(runtime.dispatch_event(&key(NamedKey::Enter)).is_handled());
        assert_eq!(*observed.borrow(), vec![(0, 1, "X".to_owned())]);
    }

    #[test]
    fn escape_cancels_the_edit_without_emitting() {
        let table = editable_table();
        let (observed, _subscription) = observe_edits(&table);
        let mut runtime = UiRuntime::new(table);
        runtime
            .layout(viewport(180.0, 120.0))
            .expect("layout succeeds");
        let _ = runtime.dispatch_event(&pointer_down(90.0, 40.0));
        let _ = runtime.dispatch_event(&pointer_down(90.0, 40.0));
        let _ = runtime.dispatch_event(&InputEvent::TextInput("X".into()));
        assert!(runtime.dispatch_event(&key(NamedKey::Escape)).is_handled());
        assert!(observed.borrow().is_empty());
        // Reopening shows the untouched source value again.
        let _ = runtime.dispatch_event(&pointer_down(90.0, 40.0));
        let _ = runtime.dispatch_event(&pointer_down(90.0, 40.0));
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        assert_eq!(*observed.borrow(), vec![(0, 1, "0:1".to_owned())]);
    }

    #[test]
    fn enter_opens_the_editor_on_a_focused_editable_cell() {
        let table = editable_table();
        let (observed, _subscription) = observe_edits(&table);
        let mut runtime = UiRuntime::new(table);
        runtime
            .layout(viewport(180.0, 120.0))
            .expect("layout succeeds");
        assert!(
            runtime
                .dispatch_event(&pointer_down(90.0, 40.0))
                .is_handled()
        );
        assert!(runtime.dispatch_event(&key(NamedKey::Enter)).is_handled());
        let _ = runtime.dispatch_event(&InputEvent::TextInput("9".into()));
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        assert_eq!(*observed.borrow(), vec![(0, 1, "9".to_owned())]);
    }

    #[test]
    fn clicking_outside_the_edited_cell_commits_it() {
        let table = editable_table();
        let (observed, _subscription) = observe_edits(&table);
        let mut runtime = UiRuntime::new(table);
        runtime
            .layout(viewport(180.0, 120.0))
            .expect("layout succeeds");
        let _ = runtime.dispatch_event(&pointer_down(90.0, 40.0));
        let _ = runtime.dispatch_event(&pointer_down(90.0, 40.0));
        let _ = runtime.dispatch_event(&InputEvent::TextInput("X".into()));
        assert!(
            runtime
                .dispatch_event(&pointer_down(30.0, 40.0))
                .is_handled()
        );
        assert_eq!(*observed.borrow(), vec![(0, 1, "X".to_owned())]);
    }

    #[test]
    fn double_clicking_another_editable_cell_commits_and_moves_the_editor() {
        let table = editable_table();
        let (observed, _subscription) = observe_edits(&table);
        let mut runtime = UiRuntime::new(table);
        runtime
            .layout(viewport(180.0, 120.0))
            .expect("layout succeeds");
        let _ = runtime.dispatch_event(&pointer_down(90.0, 40.0));
        let _ = runtime.dispatch_event(&pointer_down(90.0, 40.0));
        let _ = runtime.dispatch_event(&InputEvent::TextInput("X".into()));
        // The first press outside the edited cell commits it; the second
        // press of the double-click opens the editor on the new cell.
        let _ = runtime.dispatch_event(&pointer_down(150.0, 40.0));
        let _ = runtime.dispatch_event(&pointer_down(150.0, 40.0));
        let _ = runtime.dispatch_event(&InputEvent::TextInput("Y".into()));
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        assert_eq!(
            *observed.borrow(),
            vec![(0, 1, "X".to_owned()), (0, 2, "Y".to_owned())]
        );
    }

    #[test]
    fn editing_paints_a_caret_bar_in_the_cell() {
        let mut runtime = UiRuntime::new(editable_table());
        runtime
            .layout(viewport(180.0, 120.0))
            .expect("layout succeeds");
        let narrow_fills = |list: &DisplayList| {
            list.commands()
                .iter()
                .filter(|command| {
                    matches!(command, DisplayCommand::FillRect { rect, .. }
                        if (rect.size.width() - 1.0).abs() <= f32::EPSILON)
                })
                .count()
        };
        let mut plain = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut plain))
            .expect("paint succeeds");
        let _ = runtime.dispatch_event(&pointer_down(90.0, 40.0));
        let _ = runtime.dispatch_event(&pointer_down(90.0, 40.0));
        runtime
            .layout(viewport(180.0, 120.0))
            .expect("layout succeeds");
        let mut editing = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut editing))
            .expect("paint succeeds");
        // The three header separators are one pixel wide; the editor adds the
        // caret bar on top of them.
        assert_eq!(narrow_fills(&plain), 3);
        assert_eq!(narrow_fills(&editing), 4);
    }

    #[test]
    fn row_action_click_emits_without_selecting() {
        let table = VirtualTable::new(Rows(100), vec![Column::new("A", 60.0)])
            .with_row_actions(vec!["Delete".to_owned()]);
        let actions = Rc::new(RefCell::new(Vec::new()));
        let _action_subscription = table.row_action().subscribe({
            let actions = Rc::clone(&actions);
            move |action| actions.borrow_mut().push(*action)
        });
        let selections = Rc::new(RefCell::new(Vec::new()));
        let _selection_subscription = table.selection_changed().subscribe({
            let selections = Rc::clone(&selections);
            move |selected| selections.borrow_mut().push(selected.clone())
        });
        let mut runtime = UiRuntime::new(table);
        runtime
            .layout(viewport(180.0, 120.0))
            .expect("layout succeeds");
        // Hovering the row reveals the strip; clicking its label emits.
        let _ = runtime.dispatch_event(&pointer_move(170.0, 40.0));
        assert!(
            runtime
                .dispatch_event(&pointer_down(175.0, 40.0))
                .is_handled()
        );
        assert_eq!(*actions.borrow(), vec![(0, 0)]);
        assert!(selections.borrow().is_empty());
        // Clicking away from the strip still selects the row.
        assert!(
            runtime
                .dispatch_event(&pointer_down(30.0, 40.0))
                .is_handled()
        );
        assert_eq!(actions.borrow().len(), 1);
        assert_eq!(selections.borrow().len(), 1);
    }

    #[derive(Clone)]
    struct Messages(Rc<RefCell<Vec<(u64, String)>>>);

    impl VirtualDataSource for Messages {
        fn row_count(&self) -> usize {
            self.0.borrow().len()
        }

        fn row_key(&self, row: usize) -> u64 {
            self.0.borrow()[row].0
        }

        fn row_text(&self, row: usize, buffer: &mut String) {
            buffer.clone_from(&self.0.borrow()[row].1);
        }
    }

    fn messages(keys: std::ops::Range<u64>) -> Messages {
        Messages(Rc::new(RefCell::new(
            keys.map(|key| (key, format!("Message {key}"))).collect(),
        )))
    }

    #[test]
    #[allow(clippy::float_cmp)]
    fn height_index_maps_offsets_and_survives_updates() {
        let mut index = HeightIndex::default();
        index.build(&[10.0, 20.0, 30.0]);
        assert_eq!(index.total(), 60.0);
        assert_eq!(index.prefix(2), 30.0);
        assert_eq!(index.row_at(-5.0), 0);
        assert_eq!(index.row_at(0.0), 0);
        assert_eq!(index.row_at(9.9), 0);
        assert_eq!(index.row_at(10.0), 1);
        assert_eq!(index.row_at(29.9), 1);
        assert_eq!(index.row_at(30.0), 2);
        assert_eq!(index.row_at(60.0), 3);

        index.add(0, 5.0);
        assert_eq!(index.total(), 65.0);
        assert_eq!(index.row_at(14.9), 0);
        assert_eq!(index.row_at(15.0), 1);
        assert_eq!(index.prefix(1), 15.0);
    }

    #[test]
    fn height_index_extend_matches_a_full_rebuild() {
        for base in 1..9usize {
            let heights: Vec<f64> = (1..=base)
                .map(|value| f64::from(u32::try_from(value).expect("small base")))
                .collect();
            for extra in 1..5usize {
                let mut index = HeightIndex::default();
                index.build(&heights);
                index.extend(extra);
                let mut all = heights.clone();
                for row in base..base + extra {
                    let value = f64::from(u32::try_from(row).expect("small row")) * 1.5;
                    index.add(row, value);
                    all.push(value);
                }
                let mut rebuilt = HeightIndex::default();
                rebuilt.build(&all);
                for end in 0..=all.len() {
                    assert!(
                        (index.prefix(end) - rebuilt.prefix(end)).abs() < 1e-9,
                        "base={base} extra={extra} end={end}"
                    );
                }
                let middle = index.total() / 2.0;
                assert_eq!(index.row_at(middle), rebuilt.row_at(middle));
            }
        }
    }

    #[test]
    #[allow(clippy::float_cmp)]
    fn appending_rows_extends_the_height_index() {
        let mut list = VirtualList::new(messages(100..110), 20.0).with_variable_heights(true);
        list.measured.insert(100, 60.0);
        list.sync_heights();
        assert_eq!(list.heights.total(), 60.0 + 9.0 * 20.0);

        list.data_mut().0.borrow_mut().extend([
            (110, "Message 110".to_owned()),
            (111, "Message 111".to_owned()),
        ]);
        list.measured.insert(111, 40.0);
        list.sync_heights();
        // The old rows keep their entries; only the two new rows are added.
        assert_eq!(list.heights.total(), 300.0);
        assert_eq!(list.heights.prefix(10), 240.0);
        assert_eq!(list.heights.len, 12);
        assert_eq!(list.height_values.len(), 12);
        assert_eq!(list.row_at(Point::new(5.0, 260.0)), Some(11));
    }

    #[test]
    #[allow(clippy::float_cmp)]
    fn value_only_refresh_updates_just_the_changed_rows() {
        let mut list = VirtualList::new(messages(100..110), 20.0).with_variable_heights(true);
        list.sync_heights();
        assert_eq!(list.heights.total(), 200.0);

        // Same keys, one measured height changed: the delta path keeps the
        // other nine tree entries untouched.
        list.measured.insert(105, 50.0);
        list.heights_dirty = true;
        list.sync_heights();
        assert_eq!(list.heights.total(), 230.0);
        assert_eq!(list.heights.prefix(5), 100.0);
        assert_eq!(list.heights.prefix(6), 150.0);
        assert_eq!(list.height_values[5], 50.0);
    }

    #[test]
    fn measured_heights_share_the_visual_cache_retention_limit() {
        let mut list = VirtualList::new(Rows(100_000), 20.0).with_variable_heights(true);
        let empty = Arc::new(TextLayout::empty("", drawen_core::Color::BLACK));
        for row in 0..(CACHE_LIMIT + 512) {
            let key = u64::try_from(row).expect("test rows fit u64");
            list.measured.insert(key, 24.0);
            list.cache.insert(
                key,
                RowVisual {
                    text: format!("Row {row}"),
                    layout: Arc::clone(&empty),
                },
            );
        }
        list.visible.push(VisibleRow {
            index: 0,
            key: 0,
            layout: Arc::clone(&empty),
            y: 0.0,
            height: 24.0,
        });

        // A million-row source must not grow the height map without bound:
        // eviction keeps the visible rows and drops the rest, like the cache.
        assert!(list.measured_row_count() > CACHE_LIMIT);
        list.evict_retained_rows();
        assert_eq!(list.measured_row_count(), 1);
        assert_eq!(list.cached_row_count(), 1);
        assert!(list.measured.contains_key(&0));
        assert!(list.cache.contains_key(&0));
    }

    #[test]
    fn variable_rows_hit_test_against_measured_extents() {
        let mut list = VirtualList::new(messages(100..110), 20.0).with_variable_heights(true);
        // Row 100 is a tall wrapped message; the rest keep the estimate.
        list.measured.insert(100, 60.0);
        list.sync_heights();
        assert_eq!(list.row_at(Point::new(5.0, 59.0)), Some(0));
        assert_eq!(list.row_at(Point::new(5.0, 60.0)), Some(1));
        assert_eq!(list.row_at(Point::new(5.0, 79.0)), Some(1));
        assert_eq!(list.row_at(Point::new(5.0, 80.0)), Some(2));
        assert_eq!(list.row_at(Point::new(5.0, 500.0)), None);
    }

    #[test]
    #[allow(clippy::float_cmp)]
    fn anchor_prepended_shifts_offset_and_selection() {
        let mut list = VirtualList::new(messages(100..110), 20.0);
        list.viewport = size(200.0, 100.0);
        list.set_offset(60.0);
        list.selection_mut().select_only(5);
        list.anchor_prepended(3);
        assert_eq!(list.offset().get(), 120.0);
        assert_eq!(list.selection().focused(), Some(8));

        let mut variable = VirtualList::new(messages(100..110), 20.0).with_variable_heights(true);
        variable.viewport = size(200.0, 100.0);
        variable.measured.insert(100, 60.0);
        variable.set_offset(80.0);
        variable
            .data
            .0
            .borrow_mut()
            .splice(0..0, [(98, "a".into()), (99, "b".into())]);
        variable.anchor_prepended(2);
        // Two unmeasured rows at the 20px estimate extend the content by 40.
        assert_eq!(variable.offset().get(), 120.0);
    }

    #[test]
    fn prepending_history_through_the_handle_keeps_the_reading_position() {
        let data = messages(100..130);
        let list = VirtualList::new(data.clone(), 20.0).with_variable_heights(true);
        let handle = list.handle();
        let selection = list.selection_changed();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let subscription = selection.subscribe({
            let observed = Rc::clone(&observed);
            move |rows| observed.borrow_mut().push(rows.clone())
        });
        let activated = list.activated();
        let activated_observed = Rc::new(RefCell::new(Vec::new()));
        let activated_subscription = activated.subscribe({
            let activated_observed = Rc::clone(&activated_observed);
            move |row| activated_observed.borrow_mut().push(*row)
        });
        let mut runtime = UiRuntime::new(list);
        runtime
            .layout(viewport(200.0, 100.0))
            .expect("layout succeeds");

        let scroll = InputEvent::Wheel(drawen_core::WheelEvent {
            position: Point::new(10.0, 10.0),
            delta: drawen_core::WheelDelta::Pixels(Point::new(0.0, -120.0)),
            modifiers: Modifiers::NONE,
        });
        assert!(runtime.dispatch_event(&scroll).is_handled());
        runtime
            .layout(viewport(200.0, 100.0))
            .expect("layout succeeds");
        assert!(
            runtime
                .dispatch_event(&pointer_down(10.0, 10.0))
                .is_handled()
        );
        let before = observed
            .borrow()
            .last()
            .cloned()
            .expect("a row was selected");
        let first_before = *before.iter().next().expect("one selected row");
        let key_before = data.row_key(first_before);

        // Prepend older history above the viewport and anchor the position.
        let older: Vec<(u64, String)> = (200..206).map(|key| (key, format!("Old {key}"))).collect();
        data.0.borrow_mut().splice(0..0, older);
        handle.anchor_prepended(6);
        runtime.invalidate_layout();
        runtime
            .layout(viewport(200.0, 100.0))
            .expect("layout succeeds");

        assert!(
            runtime
                .dispatch_event(&pointer_down(10.0, 10.0))
                .is_handled()
        );
        // The anchored click re-selects the shifted row without a selection
        // change; Enter activates the focused row and proves which one it is.
        assert!(runtime.dispatch_event(&key(NamedKey::Enter)).is_handled());
        let after = activated_observed
            .borrow()
            .last()
            .copied()
            .expect("a row was activated");
        assert_eq!(
            after,
            first_before + 6,
            "indices shift with the prepended rows"
        );
        assert_eq!(
            data.row_key(after),
            key_before,
            "the same message stays under the pointer"
        );

        drop(subscription);
        drop(selection);
        drop(activated_subscription);
        drop(activated);
    }

    #[test]
    fn bound_offset_is_clamped_to_the_content_bounds() {
        let state = Property::new(0.0_f32);
        let list = VirtualList::new(Rows(100), 20.0);
        let offset = list.offset();
        let mut runtime = UiRuntime::new(list);
        let _binding = runtime.bind_layout(&offset, &state);
        runtime
            .layout(viewport(200.0, 100.0))
            .expect("layout succeeds");

        // content = 100 rows * 20 = 2000, viewport 100, so the upper bound is 1900.
        state.set(5000.0);
        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint after a bound offset change succeeds");
        assert!((offset.get() - 1900.0).abs() <= f32::EPSILON);

        // Negative writes normalize to zero even before the next layout.
        state.set(-5.0);
        assert!(offset.get().abs() <= f32::EPSILON);
    }

    #[test]
    fn wheel_scrolling_emits_the_offset_property() {
        let list = VirtualList::new(Rows(100), 20.0);
        let offset = list.offset();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = offset.subscribe({
            let changes = Rc::clone(&changes);
            move |value| changes.borrow_mut().push(*value)
        });
        let mut runtime = UiRuntime::new(list);
        runtime
            .layout(viewport(200.0, 100.0))
            .expect("layout succeeds");

        let wheel = InputEvent::Wheel(drawen_core::WheelEvent {
            position: Point::new(10.0, 10.0),
            delta: drawen_core::WheelDelta::Pixels(Point::new(0.0, -60.0)),
            modifiers: Modifiers::NONE,
        });
        assert!(runtime.dispatch_event(&wheel).is_handled());
        assert!((offset.get() - 60.0).abs() <= f32::EPSILON);
        assert_eq!(changes.borrow().len(), 1);
    }

    #[test]
    fn handle_scroll_to_bottom_clamps_to_the_content_end() {
        let list = VirtualList::new(Rows(100), 20.0);
        let offset = list.offset();
        let handle = list.handle();
        let mut runtime = UiRuntime::new(list);
        runtime
            .layout(viewport(200.0, 100.0))
            .expect("layout succeeds");

        // The infinity sentinel must still clamp to the content end now that the
        // offset is a property whose normalizer rejects non-finite writes.
        handle.scroll_to_bottom();
        runtime.invalidate_layout();
        runtime
            .layout(viewport(200.0, 100.0))
            .expect("layout succeeds");
        assert!((offset.get() - 1900.0).abs() <= f32::EPSILON);
    }

    #[test]
    fn anchor_prepended_emits_the_offset_property() {
        let list = VirtualList::new(Rows(100), 20.0);
        let offset = list.offset();
        let handle = list.handle();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = offset.subscribe({
            let changes = Rc::clone(&changes);
            move |value| changes.borrow_mut().push(*value)
        });
        let mut runtime = UiRuntime::new(list);
        runtime
            .layout(viewport(200.0, 100.0))
            .expect("layout succeeds");
        offset.set(60.0);
        changes.borrow_mut().clear();

        // Prepending 3 rows at 20px shifts the offset by 60 and emits the property.
        handle.anchor_prepended(3);
        runtime.invalidate_layout();
        runtime
            .layout(viewport(200.0, 100.0))
            .expect("layout succeeds");
        assert!((offset.get() - 120.0).abs() <= f32::EPSILON);
        assert_eq!(changes.borrow().len(), 1);
    }

    #[test]
    fn bound_table_offset_is_clamped_to_the_content_bounds() {
        let state = Property::new(0.0_f32);
        let table = VirtualTable::new(Rows(100), vec![Column::new("A", 60.0)]);
        let offset = table.offset();
        let mut runtime = UiRuntime::new(table);
        let _binding = runtime.bind_layout(&offset, &state);
        runtime
            .layout(viewport(180.0, 120.0))
            .expect("layout succeeds");

        // content = 100 * 28 = 2800, body = 120 - 30 header = 90, upper bound 2710.
        state.set(5000.0);
        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint after a bound offset change succeeds");
        assert!((offset.get() - 2710.0).abs() <= f32::EPSILON);

        state.set(-5.0);
        assert!(offset.get().abs() <= f32::EPSILON);
    }

    #[test]
    fn table_wheel_scrolling_emits_the_offset_property() {
        let table = VirtualTable::new(Rows(100), vec![Column::new("A", 60.0)]);
        let offset = table.offset();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = offset.subscribe({
            let changes = Rc::clone(&changes);
            move |value| changes.borrow_mut().push(*value)
        });
        let mut runtime = UiRuntime::new(table);
        runtime
            .layout(viewport(180.0, 120.0))
            .expect("layout succeeds");

        let wheel = InputEvent::Wheel(drawen_core::WheelEvent {
            position: Point::new(10.0, 40.0),
            delta: drawen_core::WheelDelta::Pixels(Point::new(0.0, -56.0)),
            modifiers: Modifiers::NONE,
        });
        assert!(runtime.dispatch_event(&wheel).is_handled());
        assert!((offset.get() - 56.0).abs() <= f32::EPSILON);
        assert_eq!(changes.borrow().len(), 1);
    }

    #[test]
    fn table_header_layouts_are_reused_across_paints() {
        let table = VirtualTable::new(Rows(100), vec![Column::new("A", 60.0)]);
        let mut runtime = UiRuntime::new(table);
        runtime
            .layout(viewport(180.0, 120.0))
            .expect("layout succeeds");

        // The header paints before the body, so its title is the first text
        // command; repainting must share the shaped layout, not reshape it.
        let header_layout = |list: &DisplayList| {
            list.commands()
                .iter()
                .find_map(|command| match command {
                    DisplayCommand::DrawText { layout, .. } => Some(Arc::clone(layout)),
                    _ => None,
                })
                .expect("header text is drawn")
        };
        let mut first = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut first))
            .expect("first paint succeeds");
        // Drop the runtime's retained paint so the widget really repaints.
        runtime.invalidate_paint();
        let mut second = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut second))
            .expect("second paint succeeds");
        assert!(Arc::ptr_eq(&header_layout(&first), &header_layout(&second)));
    }
}
