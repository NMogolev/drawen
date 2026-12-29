//! A virtualized diff viewer with unified and side-by-side modes.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use drawen_core::{
    Constraints, InputEvent, Key, Modifiers, NamedKey, Point, PointerButton, Rect, Size, WheelDelta,
};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityRole, AccessibilityState, DssStyle, EventContext, EventPhase,
    EventStatus, FocusStyle, LayoutContext, LayoutResult, Property, PropertyRegistration, Signal,
    StyleTarget, UiEnvironment, Widget,
};

use crate::row_focus::{focus_tint, paint_focus_bar};

const DEFAULT_WIDTH: f32 = 560.0;
const DEFAULT_HEIGHT: f32 = 280.0;
const DEFAULT_ROW_HEIGHT_COMPACT: f32 = 22.0;
const HORIZONTAL_PADDING: f32 = 8.0;
const NUMBER_WIDTH: f32 = 44.0;
const NUMBER_GAP: f32 = 4.0;
const OVERSCAN: usize = 1;
const CACHE_LIMIT: usize = 2048;
/// Total line budget for the exact Myers diff; larger inputs fall back to a
/// whole-file replace block.
const MAX_TOTAL_LINES: usize = 4000;
/// Edit-distance budget for the exact Myers diff; farther-apart inputs fall
/// back to a whole-file replace block.
const MAX_EDIT_DISTANCE: usize = 1024;

/// How a [`DiffView`] presents the two texts.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[non_exhaustive]
pub enum DiffMode {
    /// One column: deletions, insertions, and context in script order.
    Unified,
    /// Two columns: the old text on the left, the new text on the right,
    /// with delete/insert runs paired into change rows.
    SideBySide,
}

/// The role of one unified diff row.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[non_exhaustive]
pub enum DiffKind {
    /// Present in both texts.
    Equal,
    /// Only in the new text.
    Insert,
    /// Only in the old text.
    Delete,
}

/// Line counts of a computed diff.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DiffStats {
    /// Lines only in the new text.
    pub added: usize,
    /// Lines only in the old text.
    pub removed: usize,
    /// Lines present in both texts.
    pub unchanged: usize,
}

/// One step of the line edit script.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Op {
    Equal(usize, usize),
    Delete(usize),
    Insert(usize),
}

/// One row of the unified presentation.
struct UnifiedRow {
    kind: DiffKind,
    old_number: Option<usize>,
    new_number: Option<usize>,
    text: String,
}

/// How one side-by-side row pairs the two texts.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
enum SideKind {
    Equal,
    Change,
    Delete,
    Insert,
}

/// One row of the side-by-side presentation.
struct SideRow {
    kind: SideKind,
    left: Option<(usize, String)>,
    right: Option<(usize, String)>,
}

/// The two texts shared between a [`DiffView`] and its [`DiffViewHandle`].
struct DiffData {
    old: String,
    new: String,
    revision: u64,
}

/// A UI-thread handle for replacing the texts of a retained [`DiffView`].
///
/// Write through the handle and call `UiRuntime::invalidate_layout`; the
/// diff recomputes on the next layout and a selection beyond the new row
/// count resolves to `None`.
#[derive(Clone)]
pub struct DiffViewHandle {
    data: Rc<RefCell<DiffData>>,
}

impl DiffViewHandle {
    /// Replaces both texts.
    pub fn set_texts(&self, old: impl Into<String>, new: impl Into<String>) {
        let mut data = self.data.borrow_mut();
        data.old = old.into();
        data.new = new.into();
        data.revision += 1;
    }
}

/// A shaped visible row ready to paint. Empty texts are shaped but skipped
/// at paint time.
struct VisibleRow {
    index: usize,
    key: u64,
    texts: Vec<Arc<TextLayout>>,
    y: f32,
}

/// A virtualized diff viewer over two texts.
///
/// The widget computes a line diff once per text replacement (Myers edit
/// script, bounded to a few thousand lines and a bounded edit distance;
/// larger or farther-apart inputs fall back to a whole-file replace block)
/// and presents it in either [`DiffMode::Unified`] or
/// [`DiffMode::SideBySide`]. The mode is a bindable property — bind it with
/// `bind_layout`; switching modes clears the selection because row indices
/// differ. Only the visible rows are shaped and painted into a bounded
/// key-reuse cache, with native line-number gutters and success/danger
/// tints for insertions and deletions.
///
/// Replace the texts through the cloneable [`DiffViewHandle`] followed by
/// `runtime.invalidate_layout()`. [`Self::stats`] reports added, removed,
/// and unchanged line counts. The selection is a
/// [`Property<Option<usize>>`] over the current mode's rows with user-only
/// [`Self::selection_changed`]; Ctrl/Cmd+C copies the selected row's text.
/// Up/Down move the selection, PageUp/PageDown move it by a viewport,
/// Home/End jump, and the wheel scrolls a bindable `offset()` (bind it with
/// `bind_layout`).
pub struct DiffView {
    data: Rc<RefCell<DiffData>>,
    mode: Property<DiffMode>,
    unified: Vec<UnifiedRow>,
    side: Vec<SideRow>,
    stats: DiffStats,
    diff_revision: Option<u64>,
    last_mode: Option<DiffMode>,
    selection: Property<Option<usize>>,
    selection_changed: Signal<Option<usize>>,
    offset: Property<f32>,
    viewport: Size,
    row_height: f32,
    visible: Vec<VisibleRow>,
    cache: HashMap<u64, Vec<Arc<TextLayout>>>,
    cursor: Option<usize>,
    keyboard_focus: bool,
    label: Option<String>,
}

impl DiffView {
    /// Creates a unified diff of `old` against `new`.
    #[must_use]
    pub fn new(old: impl Into<String>, new: impl Into<String>) -> Self {
        let mut view = Self {
            data: Rc::new(RefCell::new(DiffData {
                old: old.into(),
                new: new.into(),
                revision: 0,
            })),
            mode: Property::new(DiffMode::Unified),
            unified: Vec::new(),
            side: Vec::new(),
            stats: DiffStats::default(),
            diff_revision: None,
            last_mode: None,
            selection: Property::new(None),
            selection_changed: Signal::new(),
            offset: Property::normalized(0.0, normalize_offset),
            viewport: Size::ZERO,
            row_height: DEFAULT_ROW_HEIGHT_COMPACT,
            visible: Vec::new(),
            cache: HashMap::new(),
            cursor: None,
            keyboard_focus: false,
            label: None,
        };
        view.rebuild_diff();
        view
    }

    /// Returns this view in `mode`.
    #[must_use]
    pub fn with_mode(self, mode: DiffMode) -> Self {
        self.mode.set(mode);
        self
    }

    /// Returns this view with an accessible name.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns the mode property shared with this view.
    ///
    /// The mode selects which rows are laid out, so bind application state
    /// with `bind_layout`. Switching modes clears the selection.
    pub fn mode(&self) -> Property<DiffMode> {
        self.mode.clone()
    }

    /// Returns the selection property shared with this view.
    ///
    /// The stored value indexes the current mode's rows. Every write fires
    /// the property's `changed` signal; [`Self::selection_changed`] fires
    /// only on user interaction. A selection beyond the row count resolves
    /// to `None` on the next layout.
    pub fn selection(&self) -> Property<Option<usize>> {
        self.selection.clone()
    }

    /// Returns a signal emitted when the user selects a row.
    #[must_use]
    pub fn selection_changed(&self) -> Signal<Option<usize>> {
        self.selection_changed.clone()
    }

    /// Returns the scroll offset property shared with this view.
    ///
    /// The stored value is finite and non-negative; the upper bound depends
    /// on the row count and viewport and is applied on the next layout.
    /// The offset selects the visible rows, so bind state with `bind_layout`.
    pub fn offset(&self) -> Property<f32> {
        self.offset.clone()
    }

    /// Returns a handle for replacing the texts on the retained widget.
    #[must_use]
    pub fn handle(&self) -> DiffViewHandle {
        DiffViewHandle {
            data: Rc::clone(&self.data),
        }
    }

    /// Replaces both texts and recomputes the diff. Invalidate layout
    /// afterwards when the widget is retained by a runtime.
    pub fn set_texts(&mut self, old: impl Into<String>, new: impl Into<String>) {
        self.handle().set_texts(old, new);
        self.rebuild_diff();
    }

    /// Returns the line counts of the computed diff.
    #[must_use]
    pub fn stats(&self) -> DiffStats {
        self.stats
    }

    /// Returns the number of rows in the current mode.
    #[must_use]
    pub fn row_count(&self) -> usize {
        match self.mode.get() {
            DiffMode::Unified => self.unified.len(),
            DiffMode::SideBySide => self.side.len(),
        }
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

    /// Selects a row without emitting the user-only
    /// [`Self::selection_changed`]. `None` clears the selection.
    pub fn set_selection(&mut self, row: Option<usize>) {
        self.selection.set(row);
        self.cursor = row;
    }

    /// Recomputes the diff when the texts changed.
    fn rebuild_diff(&mut self) {
        let revision = self.data.borrow().revision;
        if self.diff_revision == Some(revision) {
            return;
        }
        let data = self.data.borrow();
        let old_lines: Vec<&str> = data.old.lines().collect();
        let new_lines: Vec<&str> = data.new.lines().collect();
        let ops = myers(&old_lines, &new_lines);
        self.stats = DiffStats::default();
        self.unified = Vec::with_capacity(ops.len());
        self.side = Vec::new();
        let mut deletes: Vec<usize> = Vec::new();
        let mut inserts: Vec<usize> = Vec::new();
        for op in &ops {
            match *op {
                Op::Equal(old_index, new_index) => {
                    flush_side(
                        &mut self.side,
                        &old_lines,
                        &new_lines,
                        &mut deletes,
                        &mut inserts,
                    );
                    self.stats.unchanged += 1;
                    self.unified.push(UnifiedRow {
                        kind: DiffKind::Equal,
                        old_number: Some(old_index + 1),
                        new_number: Some(new_index + 1),
                        text: old_lines[old_index].to_string(),
                    });
                    self.side.push(SideRow {
                        kind: SideKind::Equal,
                        left: Some((old_index + 1, old_lines[old_index].to_string())),
                        right: Some((new_index + 1, new_lines[new_index].to_string())),
                    });
                }
                Op::Delete(old_index) => {
                    self.stats.removed += 1;
                    self.unified.push(UnifiedRow {
                        kind: DiffKind::Delete,
                        old_number: Some(old_index + 1),
                        new_number: None,
                        text: old_lines[old_index].to_string(),
                    });
                    deletes.push(old_index);
                }
                Op::Insert(new_index) => {
                    self.stats.added += 1;
                    self.unified.push(UnifiedRow {
                        kind: DiffKind::Insert,
                        old_number: None,
                        new_number: Some(new_index + 1),
                        text: new_lines[new_index].to_string(),
                    });
                    inserts.push(new_index);
                }
            }
        }
        flush_side(
            &mut self.side,
            &old_lines,
            &new_lines,
            &mut deletes,
            &mut inserts,
        );
        self.diff_revision = Some(revision);
        if self
            .selection
            .get()
            .is_some_and(|row| row >= self.row_count())
        {
            self.selection.set(None);
        }
        if self.cursor.is_some_and(|cursor| cursor >= self.row_count()) {
            self.cursor = self.row_count().checked_sub(1);
        }
    }

    #[allow(clippy::cast_precision_loss)]
    fn max_scroll(&self) -> f32 {
        (self.row_count() as f32 * self.row_height - self.viewport.height()).max(0.0)
    }

    #[allow(clippy::cast_precision_loss)]
    fn index_offset(&self, index: usize) -> f32 {
        index as f32 * self.row_height
    }

    fn first_visible(&self) -> usize {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let row = (self.offset.get() / self.row_height) as usize;
        row.saturating_sub(OVERSCAN).min(self.row_count())
    }

    fn last_visible(&self) -> usize {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let row = ((self.offset.get() + self.viewport.height()) / self.row_height).ceil() as usize;
        (row + OVERSCAN + 1).min(self.row_count())
    }

    /// The painted texts of one row in the current mode, in paint order.
    fn row_texts(&self, index: usize) -> Vec<String> {
        match self.mode.get() {
            DiffMode::Unified => {
                let row = &self.unified[index];
                vec![
                    row.old_number.map_or_else(String::new, |n| n.to_string()),
                    row.new_number.map_or_else(String::new, |n| n.to_string()),
                    row.text.clone(),
                ]
            }
            DiffMode::SideBySide => {
                let row = &self.side[index];
                vec![
                    row.left
                        .as_ref()
                        .map_or_else(String::new, |(n, _)| n.to_string()),
                    row.left
                        .as_ref()
                        .map_or_else(String::new, |(_, text)| text.clone()),
                    row.right
                        .as_ref()
                        .map_or_else(String::new, |(n, _)| n.to_string()),
                    row.right
                        .as_ref()
                        .map_or_else(String::new, |(_, text)| text.clone()),
                ]
            }
        }
    }

    /// Shapes the visible rows, reusing cached layouts keyed by content.
    fn refresh_visible(&mut self, environment: &UiEnvironment, text_style: &TextStyle) {
        self.visible.clear();
        let mode = self.mode.get();
        for index in self.first_visible()..self.last_visible() {
            let texts = self.row_texts(index);
            let key = row_key(mode, index, &self.unified, &self.side, &texts);
            let layouts = if let Some(layouts) = self.cache.get(&key) {
                layouts.clone()
            } else {
                let layouts: Vec<Arc<TextLayout>> = texts
                    .iter()
                    .map(|text| Arc::new(environment.text_shaper().layout(text, text_style, None)))
                    .collect();
                self.cache.insert(key, layouts.clone());
                layouts
            };
            self.visible.push(VisibleRow {
                index,
                key,
                texts: layouts,
                y: self.index_offset(index) - self.offset.get(),
            });
        }
        if self.cache.len() > CACHE_LIMIT {
            let visible: HashSet<u64> = self.visible.iter().map(|row| row.key).collect();
            self.cache.retain(|key, _| visible.contains(key));
        }
    }

    fn row_at(&self, position: Point) -> Option<usize> {
        if position.y < 0.0 {
            return None;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let index = ((position.y + self.offset.get()) / self.row_height) as usize;
        (index < self.row_count()).then_some(index)
    }

    fn select_row(&mut self, index: usize, context: &mut EventContext<'_>, user: bool) {
        self.cursor = Some(index);
        if self.selection.get() != Some(index) {
            self.selection.set(Some(index));
            if user {
                self.selection_changed.emit(&Some(index));
            }
        }
        if self.ensure_visible(index) {
            context.request_layout();
        } else {
            context.request_redraw();
        }
    }

    /// Scrolls so the row at `index` is fully visible. Returns whether the
    /// offset changed; the caller wakes layout in that case.
    fn ensure_visible(&mut self, index: usize) -> bool {
        let top = self.index_offset(index);
        let bottom = top + self.row_height;
        let offset = self.offset.get();
        let target = if top < offset {
            top
        } else if bottom > offset + self.viewport.height() {
            (bottom - self.viewport.height()).min(self.max_scroll())
        } else {
            offset
        };
        self.offset.set(target)
    }

    /// The text copied for the selected row.
    fn selected_text(&self) -> Option<String> {
        let row = self.selection.get()?;
        match self.mode.get() {
            DiffMode::Unified => self.unified.get(row).map(|row| row.text.clone()),
            DiffMode::SideBySide => self.side.get(row).map(|row| {
                let mut text = String::new();
                if let Some((_, left)) = &row.left {
                    text.push_str(left);
                }
                if let Some((_, right)) = &row.right {
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(right);
                }
                text
            }),
        }
    }

    fn handle_key(
        &mut self,
        context: &mut EventContext<'_>,
        key: &drawen_core::KeyEvent,
    ) -> EventStatus {
        let command =
            key.modifiers.contains(Modifiers::CONTROL) || key.modifiers.contains(Modifiers::META);
        if let Key::Character(character) = &key.key
            && command
            && character.eq_ignore_ascii_case("c")
        {
            if let Some(text) = self.selected_text() {
                context.write_clipboard(&text);
            }
            return EventStatus::Handled;
        }
        if self.row_count() == 0 {
            return EventStatus::Ignored;
        }
        let cursor = self
            .cursor
            .filter(|&cursor| cursor < self.row_count())
            .unwrap_or(0);
        match key.key {
            Key::Named(NamedKey::ArrowUp) => {
                self.select_row(cursor.saturating_sub(1), context, true);
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowDown) => {
                self.select_row((cursor + 1).min(self.row_count() - 1), context, true);
                EventStatus::Handled
            }
            Key::Named(NamedKey::Home) => {
                self.select_row(0, context, true);
                EventStatus::Handled
            }
            Key::Named(NamedKey::End) => {
                self.select_row(self.row_count() - 1, context, true);
                EventStatus::Handled
            }
            Key::Named(NamedKey::PageUp | NamedKey::PageDown) => {
                let page = (self.viewport.height() / self.row_height).floor().max(1.0);
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let page = page as usize;
                let row = if matches!(key.key, Key::Named(NamedKey::PageUp)) {
                    cursor.saturating_sub(page)
                } else {
                    (cursor + page).min(self.row_count() - 1)
                };
                self.select_row(row, context, true);
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }
}

impl Widget for DiffView {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.mode);
        properties.layout(&self.selection);
        properties.layout(&self.offset);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("diff-view")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        let environment = context.environment();
        self.row_height = environment.theme().row_height_compact();
        self.rebuild_diff();
        let mode = self.mode.get();
        if self.last_mode.is_some() && self.last_mode != Some(mode) {
            // Row indices differ between modes; the selection does not carry.
            self.selection.set(None);
            self.cursor = None;
            self.offset.set(0.0);
        }
        self.last_mode = Some(mode);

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
        let bg = style.background_or(theme.surface());
        if !crate::glass::try_paint_glass_panel(context, bounds, radius, bg, theme) {
            context.fill_rounded_rect(bounds, radius, bg);
        }
        let insert_tint = theme.success().with_alpha(0.16);
        let delete_tint = theme.danger().with_alpha(0.16);
        let selection = self.selection.get();
        let width = bounds.size.width();
        let half = width / 2.0;
        context.with_clip(bounds, |context| {
            if self.mode.get() == DiffMode::SideBySide {
                context.fill_rect(
                    Rect::new(
                        Point::new(bounds.origin.x + half, bounds.origin.y),
                        size(1.0, bounds.size.height()),
                    ),
                    theme.border(),
                );
            }
            for row in &self.visible {
                let row_bounds = Rect::new(
                    Point::new(bounds.origin.x, bounds.origin.y + row.y),
                    size(width, self.row_height),
                );
                // Tints per mode and row kind.
                match self.mode.get() {
                    DiffMode::Unified => {
                        let tint = match self.unified[row.index].kind {
                            DiffKind::Insert => Some(insert_tint),
                            DiffKind::Delete => Some(delete_tint),
                            DiffKind::Equal => None,
                        };
                        if let Some(tint) = tint {
                            context.fill_rect(row_bounds, tint);
                        }
                    }
                    DiffMode::SideBySide => {
                        let kind = self.side[row.index].kind;
                        let left = Rect::new(row_bounds.origin, size(half, self.row_height));
                        let right = Rect::new(
                            Point::new(row_bounds.origin.x + half, row_bounds.origin.y),
                            size(half, self.row_height),
                        );
                        match kind {
                            SideKind::Change => {
                                context.fill_rect(left, delete_tint);
                                context.fill_rect(right, insert_tint);
                            }
                            SideKind::Delete => context.fill_rect(left, delete_tint),
                            SideKind::Insert => context.fill_rect(right, insert_tint),
                            SideKind::Equal => {}
                        }
                    }
                }
                let focused = self.keyboard_focus && self.cursor == Some(row.index);
                if selection == Some(row.index) {
                    context.fill_rect(row_bounds, theme.selection());
                } else if focused {
                    context.fill_rect(row_bounds, focus_tint(theme));
                }
                if focused {
                    paint_focus_bar(context, row_bounds, accent);
                }
                let y = row_bounds.origin.y
                    + (self.row_height - row.texts.last().map_or(0.0, |t| t.size().height())) / 2.0;
                match self.mode.get() {
                    DiffMode::Unified => {
                        paint_number(context, &row.texts[0], row_bounds.origin.x, y, theme);
                        paint_number(
                            context,
                            &row.texts[1],
                            row_bounds.origin.x + NUMBER_WIDTH,
                            y,
                            theme,
                        );
                        let text_x = row_bounds.origin.x + 2.0 * NUMBER_WIDTH + HORIZONTAL_PADDING;
                        let cell = Rect::new(
                            Point::new(text_x, row_bounds.origin.y),
                            size(
                                (row_bounds.origin.x + width - text_x - HORIZONTAL_PADDING)
                                    .max(0.0),
                                self.row_height,
                            ),
                        );
                        paint_text(context, &row.texts[2], cell, foreground);
                    }
                    DiffMode::SideBySide => {
                        paint_number(context, &row.texts[0], row_bounds.origin.x, y, theme);
                        let left_x = row_bounds.origin.x + NUMBER_WIDTH + HORIZONTAL_PADDING;
                        let left_cell = Rect::new(
                            Point::new(left_x, row_bounds.origin.y),
                            size(
                                (half - NUMBER_WIDTH - 2.0 * HORIZONTAL_PADDING).max(0.0),
                                self.row_height,
                            ),
                        );
                        paint_text(context, &row.texts[1], left_cell, foreground);
                        let right_origin = row_bounds.origin.x + half;
                        paint_number(context, &row.texts[2], right_origin, y, theme);
                        let right_x = right_origin + NUMBER_WIDTH + HORIZONTAL_PADDING;
                        let right_cell = Rect::new(
                            Point::new(right_x, row_bounds.origin.y),
                            size(
                                (half - NUMBER_WIDTH - 2.0 * HORIZONTAL_PADDING).max(0.0),
                                self.row_height,
                            ),
                        );
                        paint_text(context, &row.texts[3], right_cell, foreground);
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
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                context.request_focus();
                let Some(index) = self.row_at(pointer.position) else {
                    return EventStatus::Ignored;
                };
                self.select_row(index, context, true);
                EventStatus::Handled
            }
            InputEvent::Wheel(wheel) => {
                let vertical = match wheel.delta {
                    WheelDelta::Pixels(delta) => delta.y,
                    WheelDelta::Lines(delta) => delta.y * self.row_height * 3.0,
                    _ => 0.0,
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
            InputEvent::KeyDown(key) => self.handle_key(context, key),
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
        let value = self.selected_text().unwrap_or_else(|| {
            format!(
                "{} added, {} removed, {} unchanged",
                self.stats.added, self.stats.removed, self.stats.unchanged
            )
        });
        let accessibility = Accessibility::new(AccessibilityRole::List)
            .with_value(value)
            .with_states(AccessibilityState::FOCUSABLE);
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility,
        }
    }
}

/// Pairs pending delete/insert runs into side-by-side rows.
fn flush_side(
    side: &mut Vec<SideRow>,
    old_lines: &[&str],
    new_lines: &[&str],
    deletes: &mut Vec<usize>,
    inserts: &mut Vec<usize>,
) {
    let paired = deletes.len().min(inserts.len());
    for index in 0..paired {
        side.push(SideRow {
            kind: SideKind::Change,
            left: Some((deletes[index] + 1, old_lines[deletes[index]].to_string())),
            right: Some((inserts[index] + 1, new_lines[inserts[index]].to_string())),
        });
    }
    for &old_index in deletes.iter().skip(paired) {
        side.push(SideRow {
            kind: SideKind::Delete,
            left: Some((old_index + 1, old_lines[old_index].to_string())),
            right: None,
        });
    }
    for &new_index in inserts.iter().skip(paired) {
        side.push(SideRow {
            kind: SideKind::Insert,
            left: None,
            right: Some((new_index + 1, new_lines[new_index].to_string())),
        });
    }
    deletes.clear();
    inserts.clear();
}

/// Myers shortest edit script over lines, with bounded time and memory.
///
/// Inputs beyond [`MAX_TOTAL_LINES`] total lines or [`MAX_EDIT_DISTANCE`]
/// edits fall back to a whole-file replace block (every old line deleted,
/// every new line inserted), keeping the widget frugal on pathological
/// inputs.
// Standard Myers notation (n/m/d/k/x/y/v); every index is bounded by the
// line budget and the diagonal invariant, so the casts are lossless.
#[allow(
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]
fn myers(old: &[&str], new: &[&str]) -> Vec<Op> {
    let n = old.len();
    let m = new.len();
    let fallback = || {
        let mut ops: Vec<Op> = (0..n).map(Op::Delete).collect();
        ops.extend((0..m).map(Op::Insert));
        ops
    };
    if n + m == 0 {
        return Vec::new();
    }
    if n + m > MAX_TOTAL_LINES {
        return fallback();
    }
    let max = n + m;
    let offset = max as i32;
    let mut v = vec![0i32; 2 * max + 1];
    // One trimmed snapshot per depth: diagonal k lives at index d + k.
    let mut trace: Vec<Vec<i32>> = Vec::new();
    for d in 0..=max {
        if d > MAX_EDIT_DISTANCE {
            return fallback();
        }
        let d = d as i32;
        let start = (offset - d) as usize;
        let end = (offset + d) as usize;
        trace.push(v[start..=end].to_vec());
        let mut k = -d;
        while k <= d {
            let index = (offset + k) as usize;
            let down =
                k == -d || (k != d && v[(offset + k - 1) as usize] < v[(offset + k + 1) as usize]);
            let mut x = if down {
                v[(offset + k + 1) as usize]
            } else {
                v[(offset + k - 1) as usize] + 1
            };
            let mut y = x - k;
            while x < n as i32 && y < m as i32 && old[x as usize] == new[y as usize] {
                x += 1;
                y += 1;
            }
            v[index] = x;
            if x >= n as i32 && y >= m as i32 {
                return backtrack(&trace, n as i32, m as i32);
            }
            k += 2;
        }
    }
    fallback()
}

/// Walks the trimmed snapshots back into an edit script in display order.
// Standard Myers notation; coordinates stay within the bounded line counts.
#[allow(
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]
fn backtrack(trace: &[Vec<i32>], n: i32, m: i32) -> Vec<Op> {
    let mut ops = Vec::new();
    let mut x = n;
    let mut y = m;
    for d in (0..trace.len()).rev() {
        let snapshot = &trace[d];
        let center = d as i32;
        let d = d as i32;
        let k = x - y;
        let at = |diagonal: i32| snapshot[(center + diagonal) as usize];
        // Depth zero has no previous frontier: the path is the initial snake.
        let (prev_x, prev_y) = if d == 0 {
            (0, 0)
        } else {
            let down = k == -d || (k != d && at(k - 1) < at(k + 1));
            let prev_k = if down { k + 1 } else { k - 1 };
            let prev_x = at(prev_k);
            (prev_x, prev_x - prev_k)
        };
        while x > prev_x && y > prev_y {
            ops.push(Op::Equal((x - 1) as usize, (y - 1) as usize));
            x -= 1;
            y -= 1;
        }
        if d > 0 {
            if x == prev_x {
                ops.push(Op::Insert(prev_y as usize));
            } else {
                ops.push(Op::Delete(prev_x as usize));
            }
        }
        x = prev_x;
        y = prev_y;
    }
    ops.reverse();
    ops
}

/// Hashes the painted identity of a row: mode, kind, numbers, and texts.
fn row_key(
    mode: DiffMode,
    index: usize,
    unified: &[UnifiedRow],
    side: &[SideRow],
    texts: &[String],
) -> u64 {
    let mut hasher = DefaultHasher::new();
    mode.hash(&mut hasher);
    match mode {
        DiffMode::Unified => unified[index].kind.hash(&mut hasher),
        DiffMode::SideBySide => side[index].kind.hash(&mut hasher),
    }
    texts.hash(&mut hasher);
    hasher.finish()
}

/// Paints a right-aligned line number, skipping empty gutters.
fn paint_number(
    context: &mut PaintContext<'_>,
    layout: &Arc<TextLayout>,
    column_x: f32,
    y: f32,
    theme: &dyn drawen_ui::Theme,
) {
    if layout.text().is_empty() {
        return;
    }
    let layout = if layout.color() == theme.muted_foreground() {
        Arc::clone(layout)
    } else {
        Arc::new((**layout).clone().with_color(theme.muted_foreground()))
    };
    let x = column_x + NUMBER_WIDTH - layout.size().width() - NUMBER_GAP;
    context.draw_text(layout, Point::new(x, y));
}

/// Paints a clipped cell text, skipping empty cells.
fn paint_text(
    context: &mut PaintContext<'_>,
    layout: &Arc<TextLayout>,
    cell: Rect,
    foreground: drawen_core::Color,
) {
    if layout.text().is_empty() {
        return;
    }
    context.with_clip(cell, |context| {
        let layout = if layout.color() == foreground {
            Arc::clone(layout)
        } else {
            Arc::new((**layout).clone().with_color(foreground))
        };
        context.draw_text(layout, cell.origin);
    });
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

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use drawen_core::{
        Clipboard, Color, KeyCode, Modifiers, PointerButtons, PointerEvent, WheelDelta, WheelEvent,
    };
    use drawen_render::{DisplayCommand, DisplayList};
    use drawen_ui::{LightTheme, Theme, UiEnvironment, UiRuntime};

    use super::*;

    /// A light theme with taller compact rows, to prove the metric drives geometry.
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
        fn row_height_compact(&self) -> f32 {
            30.0
        }
    }

    #[derive(Clone, Default)]
    struct SharedClipboard(Rc<RefCell<String>>);

    impl Clipboard for SharedClipboard {
        fn read_text(&mut self) -> Option<String> {
            let text = self.0.borrow();
            (!text.is_empty()).then(|| text.clone())
        }

        fn write_text(&mut self, text: &str) {
            text.clone_into(&mut self.0.borrow_mut());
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

    fn numbered_lines(prefix: &str, count: usize) -> String {
        let mut text = String::new();
        for index in 0..count {
            text.push_str(prefix);
            text.push_str(&index.to_string());
            text.push('\n');
        }
        text
    }

    fn painted(view: DiffView, width: f32, height: f32) -> (UiRuntime, DisplayList) {
        let mut runtime = UiRuntime::new(view);
        runtime
            .layout(viewport(width, height))
            .expect("diff view layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("diff view paint succeeds");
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

    fn painted_texts(list: &DisplayList) -> Vec<String> {
        list.commands()
            .iter()
            .filter_map(|command| match command {
                DisplayCommand::DrawText { layout, .. } => Some(layout.text().to_string()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn equal_texts_have_no_changes() {
        let view = DiffView::new("a\nb\nc", "a\nb\nc");
        assert_eq!(
            view.stats(),
            DiffStats {
                added: 0,
                removed: 0,
                unchanged: 3
            }
        );
        assert_eq!(view.row_count(), 3);
    }

    #[test]
    fn unified_rows_carry_kinds_and_line_numbers() {
        let view = DiffView::new("a\nb\nc", "a\nB\nc");
        assert_eq!(
            view.stats(),
            DiffStats {
                added: 1,
                removed: 1,
                unchanged: 2
            }
        );
        assert_eq!(view.row_count(), 4);
        let (_, list) = painted(view, 560.0, 280.0);
        let texts = painted_texts(&list);
        assert!(texts.contains(&"b".to_string()));
        assert!(texts.contains(&"B".to_string()));
        // Equal rows paint two numbers, delete/insert rows one each.
        assert_eq!(text_count(&list), 4 + 6);
    }

    #[test]
    fn side_by_side_pairs_delete_insert_runs_into_changes() {
        let view = DiffView::new("a\nb\nc", "a\nB\nc").with_mode(DiffMode::SideBySide);
        assert_eq!(view.row_count(), 3);
        assert_eq!(view.side[1].kind, SideKind::Change);
        assert_eq!(view.side[1].left.as_ref().unwrap().1, "b");
        assert_eq!(view.side[1].right.as_ref().unwrap().1, "B");
        let (_, list) = painted(view, 560.0, 280.0);
        // Three rows, each with two numbers and two texts.
        assert_eq!(text_count(&list), 12);
    }

    #[test]
    fn unpaired_runs_keep_their_own_rows() {
        let view = DiffView::new("a\nb\nc\nd", "a\nX").with_mode(DiffMode::SideBySide);
        // a equal; b/c/d deleted vs X inserted: one change, two deletes.
        assert_eq!(view.row_count(), 4);
        assert_eq!(view.side[1].kind, SideKind::Change);
        assert_eq!(view.side[2].kind, SideKind::Delete);
        assert_eq!(view.side[3].kind, SideKind::Delete);
        assert!(view.side[2].right.is_none());
    }

    #[test]
    fn mode_property_switches_the_presentation_and_clears_selection() {
        let mut view = DiffView::new("a\nb\nc", "a\nB\nc");
        view.set_selection(Some(3));
        let mode = view.mode();
        let selection = view.selection();
        let state = Property::new(DiffMode::Unified);
        let mut runtime = UiRuntime::new(view);
        let _binding = runtime.bind_layout(&mode, &state);
        runtime
            .layout(viewport(560.0, 280.0))
            .expect("diff view layout succeeds");
        assert_eq!(selection.get(), Some(3));
        state.set(DiffMode::SideBySide);
        runtime.invalidate_layout();
        runtime
            .layout(viewport(560.0, 280.0))
            .expect("diff view relayout succeeds");
        assert_eq!(selection.get(), None);
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("diff view paint succeeds");
        assert_eq!(text_count(&list), 12);
    }

    #[test]
    fn large_inputs_fall_back_to_a_replace_block() {
        let old = numbered_lines("old ", 3000);
        let new = numbered_lines("new ", 3000);
        let view = DiffView::new(old, new);
        assert_eq!(
            view.stats(),
            DiffStats {
                added: 3000,
                removed: 3000,
                unchanged: 0
            }
        );
        assert_eq!(view.row_count(), 6000);
    }

    #[test]
    fn handle_replacement_recomputes_and_prunes_the_selection() {
        let mut view = DiffView::new("a\nb\nc", "a\nB\nc");
        view.set_selection(Some(3));
        let handle = view.handle();
        let selection = view.selection();
        let (mut runtime, _) = painted(view, 560.0, 280.0);
        handle.set_texts("x", "x");
        runtime.invalidate_layout();
        runtime
            .layout(viewport(560.0, 280.0))
            .expect("diff view relayout succeeds");
        assert_eq!(selection.get(), None);
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("diff view repaint succeeds");
        assert_eq!(
            painted_texts(&list),
            vec!["1".to_string(), "1".to_string(), "x".to_string()]
        );
    }

    #[test]
    fn keyboard_selects_and_ctrl_c_copies_the_row() {
        let view = DiffView::new("a\nb\nc", "a\nB\nc");
        let selection = view.selection();
        let mut runtime = UiRuntime::new(view);
        let mut clipboard = SharedClipboard::default();
        runtime.set_clipboard(clipboard.clone());
        runtime
            .layout(viewport(560.0, 280.0))
            .expect("diff view layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("diff view accepts focus");
        runtime.dispatch_event(&key_event(NamedKey::ArrowDown));
        assert_eq!(selection.get(), Some(1));
        let copy = InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Character("c".into()),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::CONTROL,
        });
        assert_eq!(runtime.dispatch_event(&copy), EventStatus::Handled);
        assert_eq!(clipboard.read_text().as_deref(), Some("b"));
    }

    #[test]
    fn page_keys_move_the_selection_by_a_viewport() {
        let lines = numbered_lines("line ", 100);
        let view = DiffView::new(lines.clone(), lines);
        let selection = view.selection();
        let offset = view.offset();
        let (mut runtime, _) = painted(view, 560.0, 100.0);
        runtime
            .focus_widget(runtime.root())
            .expect("diff view accepts focus");

        // A 100-pixel viewport with 22-pixel rows pages four rows at a time.
        assert!(
            runtime
                .dispatch_event(&key_event(NamedKey::PageDown))
                .is_handled()
        );
        assert_eq!(selection.get(), Some(4));
        assert!(
            runtime
                .dispatch_event(&key_event(NamedKey::PageDown))
                .is_handled()
        );
        assert_eq!(selection.get(), Some(8));
        assert!(
            runtime
                .dispatch_event(&key_event(NamedKey::PageUp))
                .is_handled()
        );
        assert_eq!(selection.get(), Some(4));
        assert!(
            runtime
                .dispatch_event(&key_event(NamedKey::End))
                .is_handled()
        );
        assert_eq!(selection.get(), Some(99));
        // The jumped-to row is scrolled into view.
        let max = 100.0 * DEFAULT_ROW_HEIGHT_COMPACT - 100.0;
        assert!((offset.get() - max).abs() < f32::EPSILON);
        assert!(
            runtime
                .dispatch_event(&key_event(NamedKey::PageUp))
                .is_handled()
        );
        assert_eq!(selection.get(), Some(95));
        assert!(
            runtime
                .dispatch_event(&key_event(NamedKey::Home))
                .is_handled()
        );
        assert_eq!(selection.get(), Some(0));
        // Paging clamps at the ends.
        assert!(
            runtime
                .dispatch_event(&key_event(NamedKey::PageUp))
                .is_handled()
        );
        assert_eq!(selection.get(), Some(0));
    }

    #[test]
    fn unrelated_keys_leave_the_selection_untouched() {
        let view = DiffView::new("a\nb\nc", "a\nB\nc");
        let selection = view.selection();
        let (mut runtime, _) = painted(view, 560.0, 280.0);
        runtime
            .focus_widget(runtime.root())
            .expect("diff view accepts focus");
        assert!(
            !runtime
                .dispatch_event(&key_event(NamedKey::ArrowRight))
                .is_handled()
        );
        assert_eq!(selection.get(), None);
    }

    #[test]
    fn wheel_scrolls_and_clamps_at_the_ends() {
        let old = numbered_lines("line ", 100);
        let view = DiffView::new(old.clone(), old);
        let offset = view.offset();
        let (mut runtime, _) = painted(view, 560.0, 100.0);
        let wheel = InputEvent::Wheel(WheelEvent {
            position: Point::new(200.0, 50.0),
            delta: WheelDelta::Pixels(Point::new(0.0, -100_000.0)),
            modifiers: Modifiers::NONE,
        });
        assert_eq!(runtime.dispatch_event(&wheel), EventStatus::Handled);
        let max = 100.0 * DEFAULT_ROW_HEIGHT_COMPACT - 100.0;
        assert!((offset.get() - max).abs() < f32::EPSILON);
        runtime
            .layout(viewport(560.0, 100.0))
            .expect("diff view relayout succeeds");
        let up = InputEvent::Wheel(WheelEvent {
            position: Point::new(200.0, 50.0),
            delta: WheelDelta::Pixels(Point::new(0.0, 100_000.0)),
            modifiers: Modifiers::NONE,
        });
        runtime.dispatch_event(&up);
        assert_eq!(offset.get(), 0.0);
    }

    #[test]
    fn clicking_a_row_selects_it() {
        let view = DiffView::new("a\nb\nc", "a\nB\nc");
        let selection = view.selection();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = view.selection_changed().subscribe({
            let observed = Rc::clone(&observed);
            move |row| observed.borrow_mut().push(*row)
        });
        let (mut runtime, _) = painted(view, 560.0, 280.0);
        let down = InputEvent::PointerDown(PointerEvent {
            pointer_id: drawen_core::PointerId(1),
            position: Point::new(200.0, DEFAULT_ROW_HEIGHT_COMPACT * 2.5),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        });
        assert_eq!(runtime.dispatch_event(&down), EventStatus::Handled);
        assert_eq!(selection.get(), Some(2));
        assert_eq!(*observed.borrow(), vec![Some(2)]);
    }

    #[test]
    fn virtualization_shapes_only_the_visible_window() {
        let old = numbered_lines("line ", 1000);
        let view = DiffView::new(old.clone(), old);
        let (_, list) = painted(view, 560.0, 100.0);
        assert!(text_count(&list) <= 24, "only the visible window is shaped");
    }

    #[test]
    fn empty_inputs_paint_nothing() {
        let view = DiffView::new("", "");
        assert_eq!(view.row_count(), 0);
        assert_eq!(view.stats(), DiffStats::default());
        let (_, list) = painted(view, 560.0, 280.0);
        assert_eq!(text_count(&list), 0);
    }

    #[test]
    fn accessibility_reports_the_diff_stats() {
        let view = DiffView::new("a\nb", "a\nB").with_label("Changes");
        let accessibility = view.accessibility();
        assert_eq!(accessibility.label.as_deref(), Some("Changes"));
        assert_eq!(
            accessibility.value.as_deref(),
            Some("1 added, 1 removed, 1 unchanged")
        );
    }

    #[test]
    fn theme_compact_row_height_sets_the_laid_out_row_pitch() {
        let text = numbered_lines("line ", 10);
        let mut runtime = UiRuntime::with_environment(
            DiffView::new(text.clone(), text),
            UiEnvironment::new(TallRows(LightTheme)),
        );
        runtime
            .layout(viewport(560.0, 280.0))
            .expect("diff view layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("diff view paint succeeds");
        // Adjacent unchanged rows sit one themed compact row height apart.
        let pitch = text_origin(&list, "line 1").y - text_origin(&list, "line 0").y;
        assert!((pitch - TallRows(LightTheme).row_height_compact()).abs() < f32::EPSILON);
    }
}
