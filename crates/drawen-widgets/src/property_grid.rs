//! A two-column property inspector with typed inline editors.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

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
use crate::text_editor::TextEditor;
use crate::tree_view::paint_twisty;

const DEFAULT_WIDTH: f32 = 280.0;
const DEFAULT_HEIGHT: f32 = 240.0;
const DEFAULT_ROW_HEIGHT: f32 = 28.0;
const HORIZONTAL_PADDING: f32 = 10.0;
const DEFAULT_LABEL_WIDTH: f32 = 140.0;
const MIN_LABEL_WIDTH: f32 = 24.0;
const CHECKBOX_SIZE: f32 = 12.0;
const CHECKBOX_GAP: f32 = 6.0;
const OVERSCAN: usize = 1;
const CACHE_LIMIT: usize = 2048;
const DOUBLE_CLICK_INTERVAL: Duration = Duration::from_millis(400);

/// The typed value of one [`PropertyEntry`].
///
/// The variant selects the editor: `Text` and `Number` open an inline text
/// editor, `Bool` toggles on click or Space, and `Choice` cycles its options
/// on click, Space, or Left/Right. Values normalize on every write including
/// handle copies: a `Number` rejects non-finite input to `0.0`, and a
/// `Choice` clamps its index into the option list.
#[derive(Clone, Debug, PartialEq)]
pub enum PropertyValue {
    /// Free-form text, edited inline.
    Text(String),
    /// A number, edited inline and parsed back on commit; unparseable text
    /// reverts to the previous value.
    Number(f64),
    /// A checkbox-style toggle.
    Bool(bool),
    /// One of a fixed option list; an empty list paints nothing and never
    /// cycles.
    Choice {
        /// The option labels, in display order.
        options: Vec<String>,
        /// The selected option index, clamped into `options`.
        selected: usize,
    },
}

impl PropertyValue {
    /// Creates a choice value, clamping `selected` into `options`.
    #[must_use]
    pub fn choice(options: Vec<String>, selected: usize) -> Self {
        Self::Choice { options, selected }.normalized()
    }

    /// Applies the variant's normalization rules.
    fn normalized(self) -> Self {
        match self {
            Self::Number(value) => Self::Number(if value.is_finite() { value } else { 0.0 }),
            Self::Choice { options, selected } => Self::Choice {
                selected: selected.min(options.len().saturating_sub(1)),
                options,
            },
            other => other,
        }
    }

    /// The text painted in the value column.
    fn display_text(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Number(value) => format!("{value}"),
            Self::Bool(value) => if *value { "true" } else { "false" }.to_string(),
            Self::Choice { options, selected } => {
                options.get(*selected).cloned().unwrap_or_default()
            }
        }
    }

    /// Hashes the painted identity of the value.
    fn hash_value(&self, hasher: &mut DefaultHasher) {
        match self {
            Self::Text(text) => text.hash(hasher),
            Self::Number(value) => value.to_bits().hash(hasher),
            Self::Bool(value) => value.hash(hasher),
            Self::Choice { options, selected } => {
                options.hash(hasher);
                selected.hash(hasher);
            }
        }
    }
}

/// One row of a [`PropertyGrid`]: a stable id, a label, and a typed value.
///
/// Ids address selection and edit signals, so they must be unique across the
/// grid. Read-only entries paint muted and refuse every user edit.
#[derive(Clone, Debug, PartialEq)]
pub struct PropertyEntry {
    id: String,
    label: String,
    value: PropertyValue,
    read_only: bool,
}

impl PropertyEntry {
    /// Creates an editable entry; the value normalizes on construction.
    #[must_use]
    pub fn new(id: impl Into<String>, label: impl Into<String>, value: PropertyValue) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            value: value.normalized(),
            read_only: false,
        }
    }

    /// Returns this entry with its read-only flag set.
    #[must_use]
    pub fn with_read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    /// Returns the entry's stable id.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Returns the label painted in the left column.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Returns the typed value.
    #[must_use]
    pub fn value(&self) -> &PropertyValue {
        &self.value
    }

    /// Returns whether user edits are refused.
    #[must_use]
    pub fn read_only(&self) -> bool {
        self.read_only
    }
}

/// Entry data shared between a [`PropertyGrid`] and its [`PropertyGridHandle`].
struct EntryData {
    entries: Vec<PropertyEntry>,
    revision: u64,
}

/// A UI-thread handle for replacing entries on a retained [`PropertyGrid`].
///
/// Write through the handle and call `UiRuntime::invalidate_layout` once per
/// batch. A selection whose id vanished resolves to `None` on the next
/// layout; an edit in flight on a vanished entry is discarded.
#[derive(Clone)]
pub struct PropertyGridHandle {
    data: Rc<RefCell<EntryData>>,
}

impl PropertyGridHandle {
    /// Replaces every entry.
    pub fn set_entries(&self, entries: Vec<PropertyEntry>) {
        let mut data = self.data.borrow_mut();
        data.entries = entries;
        data.revision += 1;
    }

    /// Replaces the value of the entry with `id`, normalizing it. Returns
    /// whether the id was found.
    #[must_use]
    pub fn set_value(&self, id: &str, value: PropertyValue) -> bool {
        let mut data = self.data.borrow_mut();
        let Some(entry) = data.entries.iter_mut().find(|entry| entry.id == id) else {
            return false;
        };
        entry.value = value.normalized();
        data.revision += 1;
        true
    }
}

/// A shaped visible row ready to paint.
struct VisibleRow {
    index: usize,
    key: u64,
    label: Arc<TextLayout>,
    value: Arc<TextLayout>,
    y: f32,
}

/// An inline edit in flight on a text or number entry.
struct EntryEdit {
    index: usize,
    id: String,
    editor: TextEditor,
    layout: Option<TextLayout>,
    scroll_x: f32,
}

/// A two-column property inspector: labels on the left, typed editors on the
/// right.
///
/// The grid owns plain [`PropertyEntry`] data and virtualizes like
/// [`crate::VirtualTable`]: only the visible rows are shaped and painted into
/// a bounded key-reuse cache, so thousands of entries stay cheap. The label
/// column has a fixed width ([`Self::with_label_width`]); the value column
/// takes the rest.
///
/// User edits apply to the grid's own entries and emit [`Self::changed`]
/// with `(id, PropertyValue)`; write them back into application state, or
/// replace entries through the cloneable [`PropertyGridHandle`] followed by
/// `runtime.invalidate_layout()`. `Bool` toggles on click or Space, `Choice`
/// cycles on click (Shift reverses), Space, or Left/Right, and `Text` /
/// `Number` open an inline editor on double-click or Enter — Enter
/// commits, Escape cancels, and an unparseable number reverts. Read-only
/// entries refuse every edit.
///
/// The selection is a [`Property<Option<String>>`] addressed by entry id:
/// bind application state with `runtime.bind(&grid.selected(), &state.field)`.
/// [`Self::selection_changed`] fires on user picks only. Up/Down move the
/// selection, Home/End jump, and the wheel scrolls a bindable `offset()`
/// (bind it with `bind_layout` because it selects the visible rows).
///
/// The grid is a plain content surface: dock it inside a `DockArea` item or
/// place it in any layout like other widgets.
pub struct PropertyGrid {
    data: Rc<RefCell<EntryData>>,
    label_width: f32,
    selected: Property<Option<String>>,
    selection_changed: Signal<Option<String>>,
    changed: Signal<(String, PropertyValue)>,
    offset: Property<f32>,
    viewport: Size,
    row_height: f32,
    visible: Vec<VisibleRow>,
    cache: HashMap<u64, (Arc<TextLayout>, Arc<TextLayout>)>,
    cursor: Option<usize>,
    keyboard_focus: bool,
    edit: Option<EntryEdit>,
    last_click: Option<(Instant, Point)>,
    label: Option<String>,
}

impl PropertyGrid {
    /// Creates a grid over `entries` with the default label column width.
    #[must_use]
    pub fn new(entries: Vec<PropertyEntry>) -> Self {
        Self {
            data: Rc::new(RefCell::new(EntryData {
                entries,
                revision: 0,
            })),
            label_width: DEFAULT_LABEL_WIDTH,
            selected: Property::new(None),
            selection_changed: Signal::new(),
            changed: Signal::new(),
            offset: Property::normalized(0.0, normalize_offset),
            viewport: Size::ZERO,
            row_height: DEFAULT_ROW_HEIGHT,
            visible: Vec::new(),
            cache: HashMap::new(),
            cursor: None,
            keyboard_focus: false,
            edit: None,
            last_click: None,
            label: None,
        }
    }

    /// Returns this grid with a fixed label column width (at least 24 px).
    #[must_use]
    pub fn with_label_width(mut self, width: f32) -> Self {
        self.label_width = if width.is_finite() {
            width.max(MIN_LABEL_WIDTH)
        } else {
            DEFAULT_LABEL_WIDTH
        };
        self
    }

    /// Returns this grid with an accessible name.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns the selection property shared with this grid.
    ///
    /// The stored value is an entry id or `None`. Every write fires the
    /// property's `changed` signal; [`Self::selection_changed`] fires only on
    /// user interaction. An id that no longer exists resolves to `None` on
    /// the next layout.
    pub fn selected(&self) -> Property<Option<String>> {
        self.selected.clone()
    }

    /// Returns a signal emitted when the user selects an entry.
    #[must_use]
    pub fn selection_changed(&self) -> Signal<Option<String>> {
        self.selection_changed.clone()
    }

    /// Returns a signal emitted when a user edit commits, with the entry id
    /// and its new normalized value. The grid already applied the value to
    /// its own entries; write it back into application state.
    #[must_use]
    pub fn changed(&self) -> Signal<(String, PropertyValue)> {
        self.changed.clone()
    }

    /// Returns the scroll offset property shared with this grid.
    ///
    /// The stored value is finite and non-negative; the upper bound depends
    /// on the entry count and viewport and is applied on the next layout.
    /// The offset selects the visible rows, so bind state with `bind_layout`.
    pub fn offset(&self) -> Property<f32> {
        self.offset.clone()
    }

    /// Returns a handle for replacing entries on the retained widget.
    #[must_use]
    pub fn handle(&self) -> PropertyGridHandle {
        PropertyGridHandle {
            data: Rc::clone(&self.data),
        }
    }

    /// Replaces every entry. Invalidate layout afterwards when the widget is
    /// retained by a runtime.
    pub fn set_entries(&mut self, entries: Vec<PropertyEntry>) {
        self.handle().set_entries(entries);
    }

    /// Replaces one entry's value, normalizing it. Returns whether the id
    /// was found. Invalidate layout afterwards when retained.
    #[must_use]
    pub fn set_value(&mut self, id: &str, value: PropertyValue) -> bool {
        self.handle().set_value(id, value)
    }

    /// Returns the number of entries.
    #[must_use]
    pub fn row_count(&self) -> usize {
        self.data.borrow().entries.len()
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

    /// Returns the current value of the entry with `id`, when it exists.
    #[must_use]
    pub fn value(&self, id: &str) -> Option<PropertyValue> {
        self.data
            .borrow()
            .entries
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| entry.value.clone())
    }

    /// Returns the id of the entry being edited, when an edit is in flight.
    #[must_use]
    pub fn editing(&self) -> Option<String> {
        self.edit.as_ref().map(|edit| edit.id.clone())
    }

    /// Selects an entry by id without emitting the user-only
    /// [`Self::selection_changed`]. `None` clears the selection.
    pub fn set_selected(&mut self, id: Option<&str>) {
        self.selected.set(id.map(str::to_string));
        self.cursor = id.and_then(|id| self.data.borrow().entries.iter().position(|e| e.id == id));
    }

    /// Opens an inline editor on a text or number entry, selecting its text.
    ///
    /// Does nothing for unknown ids, read-only entries, or `Bool`/`Choice`
    /// values. Any edit already in flight is committed first.
    pub fn begin_edit(&mut self, id: &str) {
        let index = {
            let data = self.data.borrow();
            data.entries.iter().position(|entry| {
                entry.id == id
                    && !entry.read_only
                    && matches!(
                        entry.value,
                        PropertyValue::Text(_) | PropertyValue::Number(_)
                    )
            })
        };
        let Some(index) = index else {
            return;
        };
        self.commit_edit();
        let text = self.data.borrow().entries[index].value.display_text();
        let mut editor = TextEditor::with_text(false, text);
        editor.select_all();
        self.edit = Some(EntryEdit {
            index,
            id: id.to_string(),
            editor,
            layout: None,
            scroll_x: 0.0,
        });
        self.cursor = Some(index);
        self.ensure_visible(index);
    }

    /// Commits the inline edit, applying the parsed value and emitting
    /// [`Self::changed`]. An unparseable number reverts without a signal.
    /// Does nothing when no edit is in flight.
    pub fn commit_edit(&mut self) {
        let Some(edit) = self.edit.take() else {
            return;
        };
        let mut data = self.data.borrow_mut();
        let Some(entry) = data.entries.get_mut(edit.index) else {
            return;
        };
        if entry.id != edit.id {
            return;
        }
        let text = edit.editor.text();
        let value = match &entry.value {
            PropertyValue::Text(_) => PropertyValue::Text(text.to_string()),
            PropertyValue::Number(previous) => match text.trim().parse::<f64>() {
                Ok(parsed) if parsed.is_finite() => PropertyValue::Number(parsed),
                _ => PropertyValue::Number(*previous),
            },
            _ => return,
        };
        let changed = entry.value != value;
        entry.value = value.clone();
        data.revision += 1;
        drop(data);
        if changed {
            self.changed.emit(&(edit.id, value));
        }
    }

    /// Discards the inline edit without emitting [`Self::changed`].
    pub fn cancel_edit(&mut self) {
        self.edit = None;
    }

    #[allow(clippy::cast_precision_loss)]
    fn max_scroll(&self) -> f32 {
        let count = self.data.borrow().entries.len() as f32;
        (count * self.row_height - self.viewport.height()).max(0.0)
    }

    #[allow(clippy::cast_precision_loss)]
    fn index_offset(&self, index: usize) -> f32 {
        index as f32 * self.row_height
    }

    fn first_visible(&self) -> usize {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let row = (self.offset.get() / self.row_height) as usize;
        row.saturating_sub(OVERSCAN)
            .min(self.data.borrow().entries.len())
    }

    fn last_visible(&self) -> usize {
        let count = self.data.borrow().entries.len();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let row = ((self.offset.get() + self.viewport.height()) / self.row_height).ceil() as usize;
        (row + OVERSCAN + 1).min(count)
    }

    /// Shapes the visible rows, reusing cached layouts keyed by content.
    fn refresh_visible(&mut self, environment: &UiEnvironment, text_style: &TextStyle) {
        self.visible.clear();
        let first = self.first_visible();
        let last = self.last_visible();
        let data = self.data.borrow();
        for (index, entry) in data
            .entries
            .iter()
            .enumerate()
            .skip(first)
            .take(last.saturating_sub(first))
        {
            let key = row_key(entry);
            let (label, value) = if let Some(layouts) = self.cache.get(&key) {
                layouts.clone()
            } else {
                let label = Arc::new(environment.text_shaper().layout(
                    &entry.label,
                    text_style,
                    None,
                ));
                let value = Arc::new(environment.text_shaper().layout(
                    &entry.value.display_text(),
                    text_style,
                    None,
                ));
                self.cache
                    .insert(key, (Arc::clone(&label), Arc::clone(&value)));
                (label, value)
            };
            self.visible.push(VisibleRow {
                index,
                key,
                label,
                value,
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
        (index < self.data.borrow().entries.len()).then_some(index)
    }

    fn select_row(&mut self, index: usize, context: &mut EventContext<'_>, user: bool) {
        self.cursor = Some(index);
        let id = self.data.borrow().entries[index].id.clone();
        if self.selected.get().as_deref() != Some(id.as_str()) {
            self.selected.set(Some(id));
            if user {
                self.selection_changed.emit(&self.selected.get());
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

    /// Applies a user edit to the entry and emits [`Self::changed`].
    fn apply_user_value(&mut self, index: usize, value: PropertyValue) {
        let (id, value) = {
            let mut data = self.data.borrow_mut();
            let entry = &mut data.entries[index];
            entry.value = value.normalized();
            let result = (entry.id.clone(), entry.value.clone());
            data.revision += 1;
            result
        };
        self.changed.emit(&(id, value));
    }

    /// Toggles a bool entry or cycles a choice entry under the cursor.
    fn activate_value(&mut self, index: usize, forward: bool) {
        let value = {
            let data = self.data.borrow();
            let entry = &data.entries[index];
            if entry.read_only {
                return;
            }
            match &entry.value {
                PropertyValue::Bool(current) => PropertyValue::Bool(!current),
                PropertyValue::Choice { options, selected } if !options.is_empty() => {
                    let len = options.len();
                    let next = if forward {
                        (selected + 1) % len
                    } else {
                        (selected + len - 1) % len
                    };
                    PropertyValue::Choice {
                        options: options.clone(),
                        selected: next,
                    }
                }
                _ => return,
            }
        };
        self.apply_user_value(index, value);
    }

    /// Whether `position` falls inside the value cell being edited.
    fn edit_cell_contains(&self, position: Point) -> bool {
        let Some(edit) = &self.edit else {
            return false;
        };
        let y = self.index_offset(edit.index) - self.offset.get();
        position.x >= self.label_width && position.y >= y && position.y < y + self.row_height
    }

    /// Moves the inline edit caret to the pointer position.
    fn place_edit_caret(&mut self, pointer: &drawen_core::PointerEvent) {
        let Some(edit) = &mut self.edit else {
            return;
        };
        let Some(layout) = &edit.layout else {
            return;
        };
        // `edit` mutably borrows `self.edit`; read the disjoint row-height and
        // offset fields directly instead of calling `self.index_offset`.
        #[allow(clippy::cast_precision_loss)]
        let cell_y = edit.index as f32 * self.row_height - self.offset.get();
        let text_y = cell_y + (self.row_height - layout.size().height()) / 2.0;
        let byte = layout.byte_at_point(Point::new(
            pointer.position.x - (self.label_width + HORIZONTAL_PADDING) + edit.scroll_x,
            pointer.position.y - text_y,
        ));
        if pointer.modifiers.contains(Modifiers::SHIFT) {
            edit.editor.move_to(byte, true);
        } else {
            edit.editor.set_caret(byte);
        }
    }

    /// Applies an editor operation and marks its shaped text stale so the
    /// next layout reshapes it and keeps the caret visible.
    fn apply_edit(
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

    /// Keyboard handling while an inline edit is active.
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
                    let row = edit.index.saturating_sub(1);
                    self.commit_edit();
                    self.select_row(row, context, true);
                }
            }
            Key::Named(NamedKey::ArrowDown) => {
                if let Some(edit) = &self.edit {
                    let row = (edit.index + 1).min(self.row_count().saturating_sub(1));
                    self.commit_edit();
                    self.select_row(row, context, true);
                }
            }
            Key::Named(NamedKey::Backspace) => {
                self.apply_edit(context, |editor| {
                    editor.backspace(command);
                });
            }
            Key::Named(NamedKey::Delete) => {
                self.apply_edit(context, |editor| {
                    editor.delete(command);
                });
            }
            Key::Named(NamedKey::ArrowLeft) => {
                self.apply_edit(context, |editor| {
                    editor.move_horizontal(false, command, extend);
                });
            }
            Key::Named(NamedKey::ArrowRight) => {
                self.apply_edit(context, |editor| {
                    editor.move_horizontal(true, command, extend);
                });
            }
            Key::Named(NamedKey::Home) => {
                self.apply_edit(context, |editor| {
                    editor.move_to(0, extend);
                });
            }
            Key::Named(NamedKey::End) => {
                self.apply_edit(context, |editor| {
                    let end = editor.text().len();
                    editor.move_to(end, extend);
                });
            }
            Key::Character(character) if command && character.eq_ignore_ascii_case("a") => {
                self.apply_edit(context, TextEditor::select_all);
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
                self.apply_edit(context, |editor| {
                    editor.delete_selection();
                });
            }
            Key::Character(character) if command && character.eq_ignore_ascii_case("v") => {
                if let Some(text) = context.read_clipboard() {
                    self.apply_edit(context, |editor| {
                        editor.insert(&text);
                    });
                }
            }
            Key::Character(character) if command && character.eq_ignore_ascii_case("z") => {
                self.apply_edit(context, |editor| {
                    editor.undo();
                });
            }
            Key::Character(character) if command && character.eq_ignore_ascii_case("y") => {
                self.apply_edit(context, |editor| {
                    editor.redo();
                });
            }
            _ => {}
        }
        EventStatus::Handled
    }

    /// Keyboard handling while no edit is in flight.
    fn handle_key(
        &mut self,
        context: &mut EventContext<'_>,
        key: &drawen_core::KeyEvent,
    ) -> EventStatus {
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
            Key::Named(NamedKey::Enter) if !key.repeat => {
                // Keyboard activation implies selection of the cursor row.
                self.select_row(cursor, context, true);
                let id = self.data.borrow().entries[cursor].id.clone();
                self.begin_edit(&id);
                context.request_layout();
                EventStatus::Handled
            }
            Key::Named(NamedKey::Space) if !key.repeat => {
                self.select_row(cursor, context, true);
                self.activate_value(cursor, true);
                context.request_layout();
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowRight) => {
                self.select_row(cursor, context, true);
                self.activate_value(cursor, true);
                context.request_layout();
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowLeft) => {
                self.select_row(cursor, context, true);
                self.activate_value(cursor, false);
                context.request_layout();
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }
}

impl Widget for PropertyGrid {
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
        StyleTarget::new("property-grid")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        let environment = context.environment();
        self.row_height = environment.theme().row_height();
        // Drop a selection whose id vanished from the entries.
        let vanished = {
            let data = self.data.borrow();
            self.selected
                .get()
                .is_some_and(|id| !data.entries.iter().any(|entry| entry.id == id))
        };
        if vanished {
            self.selected.set(None);
        }
        if let Some(id) = self.selected.get() {
            self.cursor = self
                .data
                .borrow()
                .entries
                .iter()
                .position(|entry| entry.id == id);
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

        // An edit whose entry vanished or changed kind is discarded.
        let edit_stale = self.edit.as_ref().is_some_and(|edit| {
            let data = self.data.borrow();
            data.entries.get(edit.index).is_none_or(|entry| {
                entry.id != edit.id
                    || entry.read_only
                    || !matches!(
                        entry.value,
                        PropertyValue::Text(_) | PropertyValue::Number(_)
                    )
            })
        });
        if edit_stale {
            self.edit = None;
        }

        let font = environment.font_for(&style);
        let text_style =
            TextStyle::new_with_font(font, style.foreground_or(environment.theme().foreground()));
        let inner_width =
            (self.viewport.width() - self.label_width - 2.0 * HORIZONTAL_PADDING).max(0.0);
        if let Some(edit) = &mut self.edit {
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
        let selected = self.selected.get();
        let data = self.data.borrow();
        context.with_clip(bounds, |context| {
            // Column divider.
            context.fill_rect(
                Rect::new(
                    Point::new(bounds.origin.x + self.label_width, bounds.origin.y),
                    size(1.0, bounds.size.height()),
                ),
                theme.border(),
            );
            for row in &self.visible {
                let entry = &data.entries[row.index];
                let row_bounds = Rect::new(
                    Point::new(bounds.origin.x, bounds.origin.y + row.y),
                    size(bounds.size.width(), self.row_height),
                );
                let focused = self.keyboard_focus && self.cursor == Some(row.index);
                if selected.as_deref() == Some(entry.id.as_str()) {
                    context.fill_rect(row_bounds, theme.selection());
                } else if focused {
                    context.fill_rect(row_bounds, focus_tint(theme));
                }
                if focused {
                    paint_focus_bar(context, row_bounds, accent);
                }
                let text_height = row.label.size().height();
                let y = row_bounds.origin.y + (self.row_height - text_height) / 2.0;
                // Label column.
                let label_cell =
                    Rect::new(row_bounds.origin, size(self.label_width, self.row_height));
                context.with_clip(label_cell.inset(horizontal_insets()), |context| {
                    let label = if row.label.color() == theme.muted_foreground() {
                        Arc::clone(&row.label)
                    } else {
                        Arc::new((*row.label).clone().with_color(theme.muted_foreground()))
                    };
                    context.draw_text(
                        label,
                        Point::new(row_bounds.origin.x + HORIZONTAL_PADDING, y),
                    );
                });
                // Value column.
                let value_cell = Rect::new(
                    Point::new(row_bounds.origin.x + self.label_width, row_bounds.origin.y),
                    size(
                        (bounds.size.width() - self.label_width).max(0.0),
                        self.row_height,
                    ),
                );
                if self
                    .edit
                    .as_ref()
                    .is_some_and(|edit| edit.index == row.index)
                {
                    self.paint_edit_cell(context, environment, style, &value_cell);
                    continue;
                }
                let value_color = if entry.read_only {
                    theme.disabled_foreground()
                } else {
                    foreground
                };
                let mut text_x = value_cell.origin.x + HORIZONTAL_PADDING;
                if let PropertyValue::Bool(value) = &entry.value {
                    let check = Rect::new(
                        Point::new(
                            text_x,
                            row_bounds.origin.y + (self.row_height - CHECKBOX_SIZE) / 2.0,
                        ),
                        size(CHECKBOX_SIZE, CHECKBOX_SIZE),
                    );
                    if *value {
                        context.fill_rounded_rect(check, 2.0, accent);
                    } else {
                        context.stroke_rounded_rect(check, 2.0, 1.0, theme.border());
                    }
                    text_x += CHECKBOX_SIZE + CHECKBOX_GAP;
                }
                let inner = Rect::new(
                    Point::new(text_x, value_cell.origin.y),
                    size(
                        (value_cell.origin.x + value_cell.size.width()
                            - text_x
                            - HORIZONTAL_PADDING)
                            .max(0.0),
                        self.row_height,
                    ),
                );
                context.with_clip(inner, |context| {
                    let layout = if row.value.color() == value_color {
                        Arc::clone(&row.value)
                    } else {
                        Arc::new((*row.value).clone().with_color(value_color))
                    };
                    context.draw_text(layout, Point::new(text_x, y));
                });
                if matches!(entry.value, PropertyValue::Choice { .. }) && !entry.read_only {
                    // A down caret hints that the value cycles.
                    paint_twisty(
                        context,
                        Point::new(
                            value_cell.origin.x + value_cell.size.width()
                                - HORIZONTAL_PADDING
                                - 8.0,
                            row_bounds.origin.y + (self.row_height - 8.0) / 2.0,
                        ),
                        true,
                        theme.muted_foreground(),
                    );
                }
            }
        });
    }

    #[allow(clippy::too_many_lines)]
    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                context.request_focus();
                if self.edit.is_some() {
                    if self.edit_cell_contains(pointer.position) {
                        self.place_edit_caret(pointer);
                        context.request_redraw();
                        return EventStatus::Handled;
                    }
                    self.commit_edit();
                    context.request_layout();
                }
                let Some(index) = self.row_at(pointer.position) else {
                    return EventStatus::Ignored;
                };
                self.select_row(index, context, true);
                if pointer.position.x >= self.label_width {
                    let reverse = pointer.modifiers.contains(Modifiers::SHIFT);
                    let kind = {
                        let data = self.data.borrow();
                        let entry = &data.entries[index];
                        if entry.read_only {
                            return EventStatus::Handled;
                        }
                        match &entry.value {
                            PropertyValue::Bool(_) => PropertyValue::Bool(false),
                            PropertyValue::Choice { .. } => PropertyValue::Choice {
                                options: Vec::new(),
                                selected: 0,
                            },
                            other => other.clone(),
                        }
                    };
                    match kind {
                        PropertyValue::Bool(_) | PropertyValue::Choice { .. } => {
                            self.activate_value(index, !reverse);
                            context.request_layout();
                        }
                        _ => {
                            let now = Instant::now();
                            let double = self.last_click.is_some_and(|(when, place)| {
                                now.duration_since(when) <= DOUBLE_CLICK_INTERVAL
                                    && (pointer.position.x - place.x).abs() < 4.0
                                    && (pointer.position.y - place.y).abs() < 4.0
                            });
                            self.last_click = Some((now, pointer.position));
                            if double {
                                let id = self.data.borrow().entries[index].id.clone();
                                self.begin_edit(&id);
                                context.request_layout();
                            }
                        }
                    }
                }
                EventStatus::Handled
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
            InputEvent::TextInput(text) => {
                if self.edit.is_some() {
                    let text = text.clone();
                    self.apply_edit(context, |editor| {
                        editor.insert(&text);
                    });
                    EventStatus::Handled
                } else {
                    EventStatus::Ignored
                }
            }
            InputEvent::KeyDown(key) => {
                if self.edit.is_some() {
                    self.handle_edit_key(context, key)
                } else {
                    self.handle_key(context, key)
                }
            }
            InputEvent::FocusChanged(focus) => {
                self.keyboard_focus = focus.focused == Some(context.current_target());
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

    fn accessibility(&self) -> Accessibility {
        let value = self
            .selected
            .get()
            .and_then(|id| {
                let data = self.data.borrow();
                data.entries
                    .iter()
                    .find(|entry| entry.id == id)
                    .map(|entry| format!("{}: {}", entry.label, entry.value.display_text()))
            })
            .unwrap_or_default();
        let accessibility = Accessibility::new(AccessibilityRole::Table)
            .with_value(value)
            .with_states(AccessibilityState::FOCUSABLE);
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility,
        }
    }
}

impl PropertyGrid {
    /// Paints the inline editor over the value cell of the edited row.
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
        let inner = cell.inset(horizontal_insets());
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
}

/// Convenience alias: an inspector is a property grid.
pub type Inspector = PropertyGrid;

/// Hashes the painted identity of an entry: its id, label, read-only flag,
/// and value. Scrolling never changes the key.
fn row_key(entry: &PropertyEntry) -> u64 {
    let mut hasher = DefaultHasher::new();
    entry.id.hash(&mut hasher);
    entry.label.hash(&mut hasher);
    entry.read_only.hash(&mut hasher);
    entry.value.hash_value(&mut hasher);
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
        .expect("property grid sizes are non-negative and finite")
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

    /// A light theme with taller rows, to prove the metric drives geometry.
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

    fn sample_entries() -> Vec<PropertyEntry> {
        vec![
            PropertyEntry::new("name", "Name", PropertyValue::Text("Alice".into())),
            PropertyEntry::new("scale", "Scale", PropertyValue::Number(2.0)),
            PropertyEntry::new("visible", "Visible", PropertyValue::Bool(true)),
            PropertyEntry::new(
                "mode",
                "Mode",
                PropertyValue::choice(vec!["fast".into(), "safe".into()], 0),
            ),
        ]
    }

    fn painted(grid: PropertyGrid, width: f32, height: f32) -> (UiRuntime, DisplayList) {
        let mut runtime = UiRuntime::new(grid);
        runtime
            .layout(viewport(width, height))
            .expect("property grid layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("property grid paint succeeds");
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

    #[allow(clippy::cast_precision_loss)]
    fn value_position(row: usize) -> Point {
        Point::new(
            DEFAULT_LABEL_WIDTH + HORIZONTAL_PADDING + 2.0,
            row as f32 * DEFAULT_ROW_HEIGHT + DEFAULT_ROW_HEIGHT / 2.0,
        )
    }

    #[test]
    fn paints_labels_and_values_for_every_entry() {
        let (_, list) = painted(PropertyGrid::new(sample_entries()), 280.0, 240.0);
        // One label and one value text per entry; the bool paints its text too.
        assert_eq!(text_count(&list), 8);
    }

    #[test]
    fn clicking_a_bool_value_toggles_and_emits_changed() {
        let grid = PropertyGrid::new(sample_entries());
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = grid.changed().subscribe({
            let observed = Rc::clone(&observed);
            move |event| observed.borrow_mut().push(event.clone())
        });
        let (mut runtime, _) = painted(grid, 280.0, 240.0);
        let down = InputEvent::PointerDown(pointer(value_position(2)));
        assert_eq!(runtime.dispatch_event(&down), EventStatus::Handled);
        assert_eq!(
            *observed.borrow(),
            vec![("visible".to_string(), PropertyValue::Bool(false))]
        );
    }

    #[test]
    fn clicking_a_choice_cycles_and_shift_reverses() {
        let grid = PropertyGrid::new(sample_entries());
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = grid.changed().subscribe({
            let observed = Rc::clone(&observed);
            move |event| observed.borrow_mut().push(event.clone())
        });
        let (mut runtime, _) = painted(grid, 280.0, 240.0);
        let down = InputEvent::PointerDown(pointer(value_position(3)));
        runtime.dispatch_event(&down);
        assert_eq!(
            observed.borrow().last(),
            Some(&(
                "mode".to_string(),
                PropertyValue::choice(vec!["fast".into(), "safe".into()], 1)
            ))
        );
        runtime
            .layout(viewport(280.0, 240.0))
            .expect("property grid relayout succeeds");
        let mut shift = pointer(value_position(3));
        shift.modifiers = Modifiers::SHIFT;
        runtime.dispatch_event(&InputEvent::PointerDown(shift));
        assert_eq!(
            observed.borrow().last(),
            Some(&(
                "mode".to_string(),
                PropertyValue::choice(vec!["fast".into(), "safe".into()], 0)
            ))
        );
    }

    #[test]
    fn double_click_edits_text_and_enter_commits() {
        let grid = PropertyGrid::new(sample_entries());
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = grid.changed().subscribe({
            let observed = Rc::clone(&observed);
            move |event| observed.borrow_mut().push(event.clone())
        });
        let (mut runtime, _) = painted(grid, 280.0, 240.0);
        let down = InputEvent::PointerDown(pointer(value_position(0)));
        runtime.dispatch_event(&down);
        runtime.dispatch_event(&down);
        runtime.dispatch_event(&InputEvent::TextInput("Bob".into()));
        runtime.dispatch_event(&key_event(NamedKey::Enter));
        assert_eq!(
            *observed.borrow(),
            vec![("name".to_string(), PropertyValue::Text("Bob".into()))]
        );
    }

    #[test]
    fn escape_cancels_the_edit_without_emitting() {
        let grid = PropertyGrid::new(sample_entries());
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = grid.changed().subscribe({
            let observed = Rc::clone(&observed);
            move |event| observed.borrow_mut().push(event.clone())
        });
        let (mut runtime, _) = painted(grid, 280.0, 240.0);
        let down = InputEvent::PointerDown(pointer(value_position(0)));
        runtime.dispatch_event(&down);
        runtime.dispatch_event(&down);
        runtime.dispatch_event(&InputEvent::TextInput("Bob".into()));
        runtime.dispatch_event(&key_event(NamedKey::Escape));
        runtime.dispatch_event(&key_event(NamedKey::Enter));
        assert!(observed.borrow().is_empty());
    }

    #[test]
    fn number_edits_parse_and_invalid_text_reverts() {
        let grid = PropertyGrid::new(sample_entries());
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = grid.changed().subscribe({
            let observed = Rc::clone(&observed);
            move |event| observed.borrow_mut().push(event.clone())
        });
        let (mut runtime, _) = painted(grid, 280.0, 240.0);
        runtime
            .focus_widget(runtime.root())
            .expect("property grid accepts focus");
        // Select the number row and open its editor with Enter.
        runtime.dispatch_event(&key_event(NamedKey::ArrowDown));
        runtime.dispatch_event(&key_event(NamedKey::Enter));
        runtime.dispatch_event(&InputEvent::TextInput("42.5".into()));
        runtime.dispatch_event(&key_event(NamedKey::Enter));
        assert_eq!(
            *observed.borrow(),
            vec![("scale".to_string(), PropertyValue::Number(42.5))]
        );
        // An unparseable number reverts without a signal.
        runtime
            .layout(viewport(280.0, 240.0))
            .expect("property grid relayout succeeds");
        runtime.dispatch_event(&key_event(NamedKey::Enter));
        runtime.dispatch_event(&InputEvent::TextInput("abc".into()));
        runtime.dispatch_event(&key_event(NamedKey::Enter));
        assert_eq!(observed.borrow().len(), 1);
    }

    #[test]
    fn read_only_entries_ignore_clicks_and_keys() {
        let entries = vec![
            PropertyEntry::new("fixed", "Fixed", PropertyValue::Bool(true)).with_read_only(true),
        ];
        let grid = PropertyGrid::new(entries);
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = grid.changed().subscribe({
            let observed = Rc::clone(&observed);
            move |event| observed.borrow_mut().push(event.clone())
        });
        let (mut runtime, _) = painted(grid, 280.0, 240.0);
        runtime.dispatch_event(&InputEvent::PointerDown(pointer(value_position(0))));
        runtime
            .focus_widget(runtime.root())
            .expect("property grid accepts focus");
        runtime.dispatch_event(&key_event(NamedKey::Space));
        assert!(observed.borrow().is_empty());
    }

    #[test]
    fn unhandled_keys_leave_the_selection_alone() {
        let grid = PropertyGrid::new(sample_entries());
        let selected = grid.selected();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = grid.selection_changed().subscribe({
            let observed = Rc::clone(&observed);
            move |id| observed.borrow_mut().push(id.clone())
        });
        let (mut runtime, _) = painted(grid, 280.0, 240.0);
        runtime
            .focus_widget(runtime.root())
            .expect("property grid accepts focus");
        let character = InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Character("x".to_owned()),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        assert!(!runtime.dispatch_event(&character).is_handled());
        assert_eq!(selected.get(), None);
        assert!(observed.borrow().is_empty());
        // An activation key still selects the cursor row before acting.
        runtime.dispatch_event(&key_event(NamedKey::Space));
        assert_eq!(selected.get().as_deref(), Some("name"));
        assert_eq!(*observed.borrow(), vec![Some("name".to_string())]);
    }

    #[test]
    fn activation_ignores_auto_repeat() {
        let grid = PropertyGrid::new(sample_entries());
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = grid.changed().subscribe({
            let observed = Rc::clone(&observed);
            move |event| observed.borrow_mut().push(event.clone())
        });
        let (mut runtime, _) = painted(grid, 280.0, 240.0);
        runtime
            .focus_widget(runtime.root())
            .expect("property grid accepts focus");
        runtime.dispatch_event(&key_event(NamedKey::ArrowDown));
        runtime.dispatch_event(&key_event(NamedKey::ArrowDown));
        runtime.dispatch_event(&key_event(NamedKey::Space));
        runtime.dispatch_event(&repeat_key_event(NamedKey::Space));
        assert_eq!(
            *observed.borrow(),
            vec![("visible".to_string(), PropertyValue::Bool(false))]
        );
    }

    #[test]
    fn page_keys_step_through_the_entries() {
        let entries: Vec<PropertyEntry> = (0..20)
            .map(|index| {
                PropertyEntry::new(
                    format!("p{index}"),
                    format!("Prop {index}"),
                    PropertyValue::Bool(false),
                )
            })
            .collect();
        let grid = PropertyGrid::new(entries);
        let selected = grid.selected();
        let (mut runtime, _) = painted(grid, 280.0, 240.0);
        runtime
            .focus_widget(runtime.root())
            .expect("property grid accepts focus");
        // A 240-pixel viewport with 28-pixel rows pages eight rows at a time.
        runtime.dispatch_event(&key_event(NamedKey::PageDown));
        assert_eq!(selected.get().as_deref(), Some("p8"));
        runtime.dispatch_event(&key_event(NamedKey::PageDown));
        assert_eq!(selected.get().as_deref(), Some("p16"));
        runtime.dispatch_event(&key_event(NamedKey::PageUp));
        assert_eq!(selected.get().as_deref(), Some("p8"));
        runtime.dispatch_event(&key_event(NamedKey::End));
        assert_eq!(selected.get().as_deref(), Some("p19"));
        runtime.dispatch_event(&key_event(NamedKey::PageUp));
        assert_eq!(selected.get().as_deref(), Some("p11"));
        runtime.dispatch_event(&key_event(NamedKey::Home));
        assert_eq!(selected.get().as_deref(), Some("p0"));
    }

    #[test]
    fn arrow_keys_move_selection_and_space_toggles() {
        let grid = PropertyGrid::new(sample_entries());
        let selected = grid.selected();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = grid.changed().subscribe({
            let observed = Rc::clone(&observed);
            move |event| observed.borrow_mut().push(event.clone())
        });
        let (mut runtime, _) = painted(grid, 280.0, 240.0);
        runtime
            .focus_widget(runtime.root())
            .expect("property grid accepts focus");
        runtime.dispatch_event(&key_event(NamedKey::ArrowDown));
        runtime.dispatch_event(&key_event(NamedKey::ArrowDown));
        assert_eq!(selected.get().as_deref(), Some("visible"));
        runtime.dispatch_event(&key_event(NamedKey::Space));
        assert_eq!(
            *observed.borrow(),
            vec![("visible".to_string(), PropertyValue::Bool(false))]
        );
        runtime.dispatch_event(&key_event(NamedKey::End));
        assert_eq!(selected.get().as_deref(), Some("mode"));
        runtime.dispatch_event(&key_event(NamedKey::ArrowRight));
        assert_eq!(
            observed.borrow().last(),
            Some(&(
                "mode".to_string(),
                PropertyValue::choice(vec!["fast".into(), "safe".into()], 1)
            ))
        );
    }

    #[test]
    fn handle_replacement_prunes_vanished_selections_and_edits() {
        let mut grid = PropertyGrid::new(sample_entries());
        grid.set_selected(Some("name"));
        grid.begin_edit("name");
        assert_eq!(grid.editing().as_deref(), Some("name"));
        let handle = grid.handle();
        let selected = grid.selected();
        let (mut runtime, _) = painted(grid, 280.0, 240.0);
        handle.set_entries(vec![PropertyEntry::new(
            "other",
            "Other",
            PropertyValue::Text("x".into()),
        )]);
        runtime.invalidate_layout();
        runtime
            .layout(viewport(280.0, 240.0))
            .expect("property grid relayout succeeds");
        assert_eq!(selected.get(), None);
        assert!(handle.set_value("other", PropertyValue::Number(f64::NAN)));
        assert!(!handle.set_value("missing", PropertyValue::Bool(true)));
    }

    #[test]
    fn virtualization_shapes_only_the_visible_window() {
        let entries: Vec<PropertyEntry> = (0..1000)
            .map(|index| {
                PropertyEntry::new(
                    format!("p{index}"),
                    format!("Property {index}"),
                    PropertyValue::Number(f64::from(index)),
                )
            })
            .collect();
        let grid = PropertyGrid::new(entries);
        let (mut runtime, list) = painted(grid, 280.0, 100.0);
        assert!(text_count(&list) <= 16, "only the visible window is shaped");
        runtime
            .layout(viewport(280.0, 100.0))
            .expect("property grid relayout succeeds");
        let offset = 500.0 * DEFAULT_ROW_HEIGHT;
        let wheel = InputEvent::Wheel(WheelEvent {
            position: Point::new(140.0, 50.0),
            delta: WheelDelta::Pixels(Point::new(0.0, -offset)),
            modifiers: Modifiers::NONE,
        });
        assert_eq!(runtime.dispatch_event(&wheel), EventStatus::Handled);
        runtime
            .layout(viewport(280.0, 100.0))
            .expect("property grid relayout succeeds");
        let mut scrolled = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut scrolled))
            .expect("property grid repaint succeeds");
        assert!(text_count(&scrolled) <= 16);
    }

    #[test]
    fn values_normalize_on_every_write() {
        let choice = PropertyValue::choice(vec!["a".into(), "b".into()], 99);
        assert_eq!(
            choice,
            PropertyValue::Choice {
                options: vec!["a".into(), "b".into()],
                selected: 1
            }
        );
        let mut grid = PropertyGrid::new(sample_entries());
        assert!(grid.set_value("scale", PropertyValue::Number(f64::NAN)));
        assert_eq!(grid.value("scale"), Some(PropertyValue::Number(0.0)));
        let handle = grid.handle();
        assert!(handle.set_value("scale", PropertyValue::Number(f64::INFINITY)));
        assert_eq!(grid.value("scale"), Some(PropertyValue::Number(0.0)));
        assert_eq!(grid.value("missing"), None);
    }

    #[test]
    fn accessibility_reports_the_selected_entry() {
        let mut grid = PropertyGrid::new(sample_entries()).with_label("Inspector");
        grid.set_selected(Some("visible"));
        let accessibility = grid.accessibility();
        assert_eq!(accessibility.label.as_deref(), Some("Inspector"));
        assert_eq!(accessibility.value.as_deref(), Some("Visible: true"));
    }

    #[test]
    fn theme_row_height_sets_the_laid_out_row_pitch() {
        let mut runtime = UiRuntime::with_environment(
            PropertyGrid::new(sample_entries()),
            UiEnvironment::new(TallRows(LightTheme)),
        );
        runtime
            .layout(viewport(280.0, 240.0))
            .expect("property grid layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("property grid paint succeeds");
        // Adjacent value cells sit one themed row height apart.
        let pitch = text_origin(&list, "2").y - text_origin(&list, "Alice").y;
        assert!((pitch - TallRows(LightTheme).row_height()).abs() < f32::EPSILON);
    }
}
