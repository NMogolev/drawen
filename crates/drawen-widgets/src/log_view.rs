//! A virtualized log console with levels, filtering, and follow mode.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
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

const DEFAULT_WIDTH: f32 = 420.0;
const DEFAULT_HEIGHT: f32 = 240.0;
const DEFAULT_ROW_HEIGHT_COMPACT: f32 = 22.0;
const HORIZONTAL_PADDING: f32 = 10.0;
const LEVEL_WIDTH: f32 = 48.0;
const TIMESTAMP_GAP: f32 = 8.0;
const OVERSCAN: usize = 1;
const CACHE_LIMIT: usize = 2048;
const DEFAULT_CAPACITY: usize = 10_000;

/// Severity of a [`LogEntry`], ordered from least to most severe.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum LogLevel {
    /// Fine-grained tracing.
    Trace,
    /// Developer diagnostics.
    Debug,
    /// Normal operation.
    Info,
    /// Something unexpected but recoverable.
    Warn,
    /// A failure.
    Error,
}

impl LogLevel {
    /// The fixed-width tag painted in the level column.
    fn tag(self) -> &'static str {
        match self {
            Self::Trace => "TRACE",
            Self::Debug => "DEBUG",
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
        }
    }
}

/// One log line: a level, a message, and an optional application-supplied
/// timestamp.
///
/// The widget never reads the platform clock; format timestamps in the
/// application and pass them with [`Self::with_timestamp`].
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct LogEntry {
    level: LogLevel,
    message: String,
    timestamp: Option<String>,
}

impl LogEntry {
    /// Creates an entry without a timestamp.
    #[must_use]
    pub fn new(level: LogLevel, message: impl Into<String>) -> Self {
        Self {
            level,
            message: message.into(),
            timestamp: None,
        }
    }

    /// Returns this entry with a preformatted timestamp.
    #[must_use]
    pub fn with_timestamp(mut self, timestamp: impl Into<String>) -> Self {
        self.timestamp = Some(timestamp.into());
        self
    }

    /// Returns the entry's severity.
    #[must_use]
    pub fn level(&self) -> LogLevel {
        self.level
    }

    /// Returns the message text.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Returns the timestamp, when present.
    #[must_use]
    pub fn timestamp(&self) -> Option<&str> {
        self.timestamp.as_deref()
    }
}

/// Log storage shared between a [`LogView`] and its [`LogViewHandle`].
struct LogData {
    entries: VecDeque<LogEntry>,
    revision: u64,
    capacity: usize,
}

impl LogData {
    fn push(&mut self, entry: LogEntry) {
        self.entries.push_back(entry);
        while self.entries.len() > self.capacity {
            self.entries.pop_front();
        }
        self.revision += 1;
    }
}

/// A UI-thread handle for appending to a retained [`LogView`].
///
/// Write through the handle and call `UiRuntime::invalidate_layout` once per
/// batch. While [`LogView::follow`] is on, the next layout scrolls to the
/// newest entry; the oldest entries beyond the capacity are trimmed.
#[derive(Clone)]
pub struct LogViewHandle {
    data: Rc<RefCell<LogData>>,
}

impl LogViewHandle {
    /// Appends one entry, trimming the oldest beyond the capacity.
    pub fn push(&self, entry: LogEntry) {
        self.data.borrow_mut().push(entry);
    }

    /// Appends many entries in order, trimming the oldest beyond the
    /// capacity.
    pub fn extend(&self, entries: impl IntoIterator<Item = LogEntry>) {
        let mut data = self.data.borrow_mut();
        for entry in entries {
            data.push(entry);
        }
    }

    /// Removes every entry.
    pub fn clear(&self) {
        let mut data = self.data.borrow_mut();
        data.entries.clear();
        data.revision += 1;
    }

    /// Returns the number of stored entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.data.borrow().entries.len()
    }

    /// Returns whether no entries are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A shaped visible row ready to paint.
struct VisibleRow {
    index: usize,
    key: u64,
    tag: Arc<TextLayout>,
    timestamp: Option<Arc<TextLayout>>,
    message: Arc<TextLayout>,
    y: f32,
}

/// Shaped texts of one log row: level tag, optional timestamp, message.
type RowVisual = (Arc<TextLayout>, Option<Arc<TextLayout>>, Arc<TextLayout>);

/// A virtualized log console: level tags, optional timestamps, and messages
/// in a fixed-height scrolling body.
///
/// Entries are plain [`LogEntry`] data appended through the cloneable
/// [`LogViewHandle`] (`push`/`extend`/`clear`) followed by
/// `runtime.invalidate_layout()`. The widget never reads the platform clock;
/// timestamps are application-formatted strings. A bounded capacity
/// ([`Self::with_capacity`], default 10 000) trims the oldest entries, and
/// only the visible window is shaped into a bounded key-reuse cache.
///
/// Two bindable properties filter the view at layout — bind both with
/// `bind_layout`: [`Self::min_level`] hides entries below a severity, and
/// [`Self::query`] keeps messages containing a case-insensitive substring.
/// Compose the filter controls in the application (a `SegmentedControl` for
/// levels, a `SearchField` for the query) and bind them to these properties;
/// the console paints no chrome of its own.
///
/// [`Self::follow`] (default on) scrolls to the newest entry on every data
/// change. Scrolling up with the wheel or keyboard pauses follow; scrolling
/// back to the bottom resumes it. The selection is a
/// [`Property<Option<usize>>`] over the *filtered* rows, pruned at layout;
/// [`Self::selection_changed`] fires on user picks only, and Ctrl/Cmd+C
/// copies the selected message to the clipboard. Up/Down move the selection,
/// Home/End jump, PageUp/PageDown scroll a page, and the wheel scrolls a
/// bindable `offset()` (bind it with `bind_layout`). A secondary press selects
/// the row under the pointer and reports [`Self::context_menu_requested`]; the
/// press also bubbles, so wrapping the console in [`crate::ContextMenu`] opens
/// a menu without extra wiring.
pub struct LogView {
    data: Rc<RefCell<LogData>>,
    min_level: Property<LogLevel>,
    query: Property<String>,
    follow: Property<bool>,
    selection: Property<Option<usize>>,
    selection_changed: Signal<Option<usize>>,
    context_menu_requested: Signal<Point>,
    offset: Property<f32>,
    viewport: Size,
    row_height: f32,
    filtered: Vec<usize>,
    filter_key: Option<(u64, LogLevel, String)>,
    visible: Vec<VisibleRow>,
    cache: HashMap<u64, RowVisual>,
    cursor: Option<usize>,
    keyboard_focus: bool,
    label: Option<String>,
}

impl LogView {
    /// Creates an empty console with the default capacity and follow on.
    #[must_use]
    pub fn new() -> Self {
        Self::with_entries(Vec::new())
    }

    /// Creates a console over `entries`.
    #[must_use]
    pub fn with_entries(entries: Vec<LogEntry>) -> Self {
        let mut view = Self {
            data: Rc::new(RefCell::new(LogData {
                entries: entries.into(),
                revision: 0,
                capacity: DEFAULT_CAPACITY,
            })),
            min_level: Property::new(LogLevel::Trace),
            query: Property::new(String::new()),
            follow: Property::new(true),
            selection: Property::new(None),
            selection_changed: Signal::new(),
            context_menu_requested: Signal::new(),
            offset: Property::normalized(0.0, normalize_offset),
            viewport: Size::ZERO,
            row_height: DEFAULT_ROW_HEIGHT_COMPACT,
            filtered: Vec::new(),
            filter_key: None,
            visible: Vec::new(),
            cache: HashMap::new(),
            cursor: None,
            keyboard_focus: false,
            label: None,
        };
        view.rebuild_filter();
        view
    }

    /// Returns this console with a bounded entry capacity (at least 1).
    #[must_use]
    pub fn with_capacity(self, capacity: usize) -> Self {
        self.data.borrow_mut().capacity = capacity.max(1);
        self
    }

    /// Returns this console with an initial minimum level.
    #[must_use]
    pub fn with_min_level(self, level: LogLevel) -> Self {
        self.min_level.set(level);
        self
    }

    /// Returns this console with follow mode off.
    #[must_use]
    pub fn with_follow(self, follow: bool) -> Self {
        self.follow.set(follow);
        self
    }

    /// Returns this console with an accessible name.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns the minimum-level property shared with this console.
    ///
    /// Entries below the level are hidden at layout, so bind application
    /// state with `bind_layout`.
    pub fn min_level(&self) -> Property<LogLevel> {
        self.min_level.clone()
    }

    /// Returns the query property shared with this console.
    ///
    /// Messages must contain the query as a case-insensitive substring;
    /// an empty query keeps everything. Filtering happens at layout, so bind
    /// application state with `bind_layout`.
    pub fn query(&self) -> Property<String> {
        self.query.clone()
    }

    /// Returns the follow property shared with this console.
    ///
    /// While on, every data change scrolls to the newest entry at layout.
    /// User scrolling up pauses follow; scrolling back to the bottom resumes
    /// it. Bind application state with `bind` to mirror the mode in a toggle.
    pub fn follow(&self) -> Property<bool> {
        self.follow.clone()
    }

    /// Returns the selection property shared with this console.
    ///
    /// The stored value indexes the *filtered* rows, not the raw entries.
    /// Every write fires the property's `changed` signal;
    /// [`Self::selection_changed`] fires only on user interaction. A selection
    /// beyond the filtered count resolves to `None` on the next layout.
    pub fn selection(&self) -> Property<Option<usize>> {
        self.selection.clone()
    }

    /// Returns a signal emitted when the user selects a row.
    #[must_use]
    pub fn selection_changed(&self) -> Signal<Option<usize>> {
        self.selection_changed.clone()
    }

    /// Returns a signal emitted when a secondary press requests a context
    /// menu, with the press position in the console's local coordinates.
    ///
    /// The row under the press becomes selected. The event keeps bubbling, so
    /// a [`crate::ContextMenu`] wrapper opens its own menu; subscribe to this
    /// signal only for a custom overlay.
    #[must_use]
    pub fn context_menu_requested(&self) -> Signal<Point> {
        self.context_menu_requested.clone()
    }

    /// Returns the scroll offset property shared with this console.
    ///
    /// The stored value is finite and non-negative; the upper bound depends
    /// on the filtered count and viewport and is applied on the next layout.
    /// The offset selects the visible rows, so bind state with `bind_layout`.
    pub fn offset(&self) -> Property<f32> {
        self.offset.clone()
    }

    /// Returns a handle for appending entries on the retained widget.
    #[must_use]
    pub fn handle(&self) -> LogViewHandle {
        LogViewHandle {
            data: Rc::clone(&self.data),
        }
    }

    /// Appends one entry. Invalidate layout afterwards when retained.
    pub fn push(&mut self, entry: LogEntry) {
        self.handle().push(entry);
    }

    /// Removes every entry. Invalidate layout afterwards when retained.
    pub fn clear(&mut self) {
        self.handle().clear();
    }

    /// Returns the number of stored entries, before filtering.
    #[must_use]
    pub fn entry_count(&self) -> usize {
        self.data.borrow().entries.len()
    }

    /// Returns the number of rows passing the current filters.
    #[must_use]
    pub fn row_count(&self) -> usize {
        self.filtered.len()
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

    /// Selects a filtered row without emitting the user-only
    /// [`Self::selection_changed`]. `None` clears the selection.
    pub fn set_selection(&mut self, row: Option<usize>) {
        self.selection.set(row);
        self.cursor = row;
    }

    #[allow(clippy::cast_precision_loss)]
    fn max_scroll(&self) -> f32 {
        (self.filtered.len() as f32 * self.row_height - self.viewport.height()).max(0.0)
    }

    #[allow(clippy::cast_precision_loss)]
    fn index_offset(&self, index: usize) -> f32 {
        index as f32 * self.row_height
    }

    fn at_bottom(&self) -> bool {
        self.offset.get() >= self.max_scroll() - f32::EPSILON
    }

    /// Rebuilds the filtered index list when the data or a filter changed.
    fn rebuild_filter(&mut self) {
        let revision = self.data.borrow().revision;
        let level = self.min_level.get();
        let query = self.query.get();
        let key = (revision, level, query.clone());
        if self.filter_key.as_ref() == Some(&key) {
            return;
        }
        let needle = query.to_lowercase();
        let data = self.data.borrow();
        self.filtered = data
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                entry.level >= level
                    && (needle.is_empty() || entry.message.to_lowercase().contains(&needle))
            })
            .map(|(index, _)| index)
            .collect();
        self.filter_key = Some(key);
        if self
            .selection
            .get()
            .is_some_and(|row| row >= self.filtered.len())
        {
            self.selection.set(None);
        }
        if self
            .cursor
            .is_some_and(|cursor| cursor >= self.filtered.len())
        {
            self.cursor = self.filtered.len().checked_sub(1);
        }
    }

    fn first_visible(&self) -> usize {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let row = (self.offset.get() / self.row_height) as usize;
        row.saturating_sub(OVERSCAN).min(self.filtered.len())
    }

    fn last_visible(&self) -> usize {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let row = ((self.offset.get() + self.viewport.height()) / self.row_height).ceil() as usize;
        (row + OVERSCAN + 1).min(self.filtered.len())
    }

    /// Shapes the visible rows, reusing cached layouts keyed by content.
    fn refresh_visible(&mut self, environment: &UiEnvironment, text_style: &TextStyle) {
        self.visible.clear();
        let first = self.first_visible();
        let last = self.last_visible();
        let data = self.data.borrow();
        for (index, &entry_index) in self
            .filtered
            .iter()
            .enumerate()
            .skip(first)
            .take(last.saturating_sub(first))
        {
            let entry = &data.entries[entry_index];
            let key = row_key(entry);
            let (tag, timestamp, message) = if let Some(layouts) = self.cache.get(&key) {
                layouts.clone()
            } else {
                let tag = Arc::new(environment.text_shaper().layout(
                    entry.level.tag(),
                    text_style,
                    None,
                ));
                let timestamp = entry.timestamp.as_ref().map(|timestamp| {
                    Arc::new(
                        environment
                            .text_shaper()
                            .layout(timestamp, text_style, None),
                    )
                });
                let message = Arc::new(environment.text_shaper().layout(
                    &entry.message,
                    text_style,
                    None,
                ));
                self.cache.insert(
                    key,
                    (Arc::clone(&tag), timestamp.clone(), Arc::clone(&message)),
                );
                (tag, timestamp, message)
            };
            self.visible.push(VisibleRow {
                index,
                key,
                tag,
                timestamp,
                message,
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
        (index < self.filtered.len()).then_some(index)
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

    /// Scrolls so the row at `index` is fully visible, pausing or resuming
    /// follow with the resulting position. Returns whether the offset
    /// changed; the caller wakes layout in that case.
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
        let changed = self.offset.set(target);
        if changed {
            self.follow.set(self.at_bottom());
        }
        changed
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
            if let Some(row) = self.selection.get()
                && let Some(&entry) = self.filtered.get(row)
            {
                let message = self.data.borrow().entries[entry].message.clone();
                context.write_clipboard(&message);
            }
            return EventStatus::Handled;
        }
        if self.filtered.is_empty() {
            return EventStatus::Ignored;
        }
        let cursor = self
            .cursor
            .filter(|&cursor| cursor < self.filtered.len())
            .unwrap_or(0);
        // Keyboard navigation implies selection of the cursor row.
        self.select_row(cursor, context, true);
        match key.key {
            Key::Named(NamedKey::ArrowUp) => {
                self.select_row(cursor.saturating_sub(1), context, true);
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowDown) => {
                self.select_row((cursor + 1).min(self.filtered.len() - 1), context, true);
                EventStatus::Handled
            }
            Key::Named(NamedKey::Home) => {
                self.select_row(0, context, true);
                EventStatus::Handled
            }
            Key::Named(NamedKey::End) => {
                self.select_row(self.filtered.len() - 1, context, true);
                EventStatus::Handled
            }
            Key::Named(NamedKey::PageUp) => {
                let old = self.offset.get();
                self.offset
                    .set((old - self.viewport.height()).clamp(0.0, self.max_scroll()));
                self.follow.set(self.at_bottom());
                if (self.offset.get() - old).abs() > f32::EPSILON {
                    context.request_layout();
                }
                EventStatus::Handled
            }
            Key::Named(NamedKey::PageDown) => {
                let old = self.offset.get();
                self.offset
                    .set((old + self.viewport.height()).clamp(0.0, self.max_scroll()));
                self.follow.set(self.at_bottom());
                if (self.offset.get() - old).abs() > f32::EPSILON {
                    context.request_layout();
                }
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }
}

impl Default for LogView {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for LogView {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.min_level);
        properties.layout(&self.query);
        properties.layout(&self.follow);
        properties.layout(&self.selection);
        properties.layout(&self.offset);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("log-view")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        let environment = context.environment();
        self.row_height = environment.theme().row_height_compact();
        self.rebuild_filter();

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
        if self.follow.get() {
            self.offset.set(self.max_scroll());
        } else {
            self.offset.set(self.offset.get().min(self.max_scroll()));
        }

        let font = environment.font_for(&style);
        let text_style =
            TextStyle::new_with_font(font, style.foreground_or(environment.theme().foreground()));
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
        let bg = style.background_or(theme.surface());
        if !crate::glass::try_paint_glass_panel(context, bounds, radius, bg, theme) {
            context.fill_rounded_rect(bounds, radius, bg);
        }
        let selection = self.selection.get();
        let data = self.data.borrow();
        context.with_clip(bounds, |context| {
            for row in &self.visible {
                let entry = &data.entries[self.filtered[row.index]];
                let row_bounds = Rect::new(
                    Point::new(bounds.origin.x, bounds.origin.y + row.y),
                    size(bounds.size.width(), self.row_height),
                );
                let focused = self.keyboard_focus && self.cursor == Some(row.index);
                if selection == Some(row.index) {
                    context.fill_rect(row_bounds, theme.selection());
                } else if focused {
                    context.fill_rect(row_bounds, focus_tint(theme));
                }
                if focused {
                    paint_focus_bar(context, row_bounds, accent);
                }
                let y = row_bounds.origin.y + (self.row_height - row.message.size().height()) / 2.0;
                let level_color = match entry.level {
                    LogLevel::Trace | LogLevel::Debug => theme.muted_foreground(),
                    LogLevel::Info => foreground,
                    LogLevel::Warn => theme.warning(),
                    LogLevel::Error => theme.danger(),
                };
                let tag = if row.tag.color() == level_color {
                    Arc::clone(&row.tag)
                } else {
                    Arc::new((*row.tag).clone().with_color(level_color))
                };
                context.draw_text(tag, Point::new(row_bounds.origin.x + HORIZONTAL_PADDING, y));
                let mut x = row_bounds.origin.x + HORIZONTAL_PADDING + LEVEL_WIDTH;
                if let Some(timestamp) = &row.timestamp {
                    let width = timestamp.size().width();
                    let timestamp = if timestamp.color() == theme.muted_foreground() {
                        Arc::clone(timestamp)
                    } else {
                        Arc::new((**timestamp).clone().with_color(theme.muted_foreground()))
                    };
                    context.draw_text(timestamp, Point::new(x, y));
                    x += width + TIMESTAMP_GAP;
                }
                let message_cell = Rect::new(
                    Point::new(x, row_bounds.origin.y),
                    size(
                        (row_bounds.origin.x + row_bounds.size.width() - x - HORIZONTAL_PADDING)
                            .max(0.0),
                        self.row_height,
                    ),
                );
                context.with_clip(message_cell, |context| {
                    let message = if row.message.color() == foreground {
                        Arc::clone(&row.message)
                    } else {
                        Arc::new((*row.message).clone().with_color(foreground))
                    };
                    context.draw_text(message, Point::new(x, y));
                });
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
                self.select_row(index, context, true);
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
                self.follow.set(self.at_bottom());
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
        let value = self
            .selection
            .get()
            .and_then(|row| self.filtered.get(row).copied())
            .map_or_else(
                || format!("{} entries", self.filtered.len()),
                |entry| self.data.borrow().entries[entry].message.clone(),
            );
        let accessibility = Accessibility::new(AccessibilityRole::List)
            .with_value(value)
            .with_states(AccessibilityState::FOCUSABLE);
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility,
        }
    }
}

/// Convenience alias: a console view is a log view.
pub type ConsoleView = LogView;

/// Hashes the painted identity of an entry. Scrolling never changes the key.
fn row_key(entry: &LogEntry) -> u64 {
    let mut hasher = DefaultHasher::new();
    entry.hash(&mut hasher);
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

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0)).expect("log view sizes are non-negative and finite")
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use drawen_core::{Clipboard, Color, KeyCode, Modifiers, WheelDelta, WheelEvent};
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

    fn sample_entries() -> Vec<LogEntry> {
        vec![
            LogEntry::new(LogLevel::Info, "started").with_timestamp("12:00:00"),
            LogEntry::new(LogLevel::Warn, "disk nearly full"),
            LogEntry::new(LogLevel::Error, "write failed"),
        ]
    }

    fn painted(view: LogView, width: f32, height: f32) -> (UiRuntime, DisplayList) {
        let mut runtime = UiRuntime::new(view);
        runtime
            .layout(viewport(width, height))
            .expect("log view layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("log view paint succeeds");
        (runtime, list)
    }

    fn text_count(list: &DisplayList) -> usize {
        list.commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::DrawText { .. }))
            .count()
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

    fn wheel(delta_y: f32) -> InputEvent {
        InputEvent::Wheel(WheelEvent {
            position: Point::new(100.0, 50.0),
            delta: WheelDelta::Pixels(Point::new(0.0, delta_y)),
            modifiers: Modifiers::NONE,
        })
    }

    #[test]
    fn paints_tags_timestamps_and_messages() {
        let (_, list) = painted(LogView::with_entries(sample_entries()), 420.0, 240.0);
        // Three tags, one timestamp, three messages.
        assert_eq!(text_count(&list), 7);
        let texts = painted_texts(&list);
        assert!(texts.contains(&"INFO".to_string()));
        assert!(texts.contains(&"12:00:00".to_string()));
        assert!(texts.contains(&"write failed".to_string()));
    }

    #[test]
    fn follow_scrolls_to_the_newest_entry() {
        let entries: Vec<LogEntry> = (0..100)
            .map(|index| LogEntry::new(LogLevel::Info, format!("line {index}")))
            .collect();
        let view = LogView::with_entries(entries);
        let handle = view.handle();
        let offset = view.offset();
        let (mut runtime, _) = painted(view, 420.0, 100.0);
        let max = 100.0 * DEFAULT_ROW_HEIGHT_COMPACT - 100.0;
        assert!((offset.get() - max).abs() < f32::EPSILON);
        handle.push(LogEntry::new(LogLevel::Info, "line 100"));
        runtime.invalidate_layout();
        runtime
            .layout(viewport(420.0, 100.0))
            .expect("log view relayout succeeds");
        let max = 101.0 * DEFAULT_ROW_HEIGHT_COMPACT - 100.0;
        assert!((offset.get() - max).abs() < f32::EPSILON);
    }

    #[test]
    fn wheel_up_pauses_follow_and_the_bottom_resumes_it() {
        let entries: Vec<LogEntry> = (0..100)
            .map(|index| LogEntry::new(LogLevel::Info, format!("line {index}")))
            .collect();
        let view = LogView::with_entries(entries);
        let follow = view.follow();
        let (mut runtime, _) = painted(view, 420.0, 100.0);
        assert!(follow.get());
        runtime.dispatch_event(&wheel(300.0));
        assert!(!follow.get(), "scrolling up pauses follow");
        runtime
            .layout(viewport(420.0, 100.0))
            .expect("log view relayout succeeds");
        runtime.dispatch_event(&wheel(-100_000.0));
        assert!(follow.get(), "scrolling to the bottom resumes follow");
    }

    #[test]
    fn min_level_filter_hides_lower_severities() {
        let view = LogView::with_entries(sample_entries());
        let min_level = view.min_level();
        let state = Property::new(LogLevel::Trace);
        let mut runtime = UiRuntime::new(view);
        let _binding = runtime.bind_layout(&min_level, &state);
        runtime
            .layout(viewport(420.0, 240.0))
            .expect("log view layout succeeds");
        state.set(LogLevel::Warn);
        runtime
            .layout(viewport(420.0, 240.0))
            .expect("log view relayout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("log view paint succeeds");
        // Warn and Error only: two tags, two messages, no timestamp.
        assert_eq!(text_count(&list), 4);
        let texts = painted_texts(&list);
        assert!(!texts.contains(&"started".to_string()));
    }

    #[test]
    fn query_filter_matches_case_insensitively() {
        let view = LogView::with_entries(sample_entries());
        let query = view.query();
        let state = Property::new(String::new());
        let mut runtime = UiRuntime::new(view);
        let _binding = runtime.bind_layout(&query, &state);
        runtime
            .layout(viewport(420.0, 240.0))
            .expect("log view layout succeeds");
        state.set("FAILED".to_string());
        runtime
            .layout(viewport(420.0, 240.0))
            .expect("log view relayout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("log view paint succeeds");
        assert_eq!(text_count(&list), 2);
        assert!(painted_texts(&list).contains(&"write failed".to_string()));
    }

    #[test]
    fn capacity_trims_the_oldest_entries() {
        let view = LogView::new().with_capacity(3);
        let handle = view.handle();
        handle.extend((0..5).map(|index| LogEntry::new(LogLevel::Info, format!("line {index}"))));
        assert_eq!(handle.len(), 3);
        let (_, list) = painted(view, 420.0, 240.0);
        let texts = painted_texts(&list);
        assert!(!texts.contains(&"line 0".to_string()));
        assert!(!texts.contains(&"line 1".to_string()));
        assert!(texts.contains(&"line 2".to_string()));
        assert!(texts.contains(&"line 4".to_string()));
    }

    #[test]
    fn clear_empties_the_view_and_prunes_the_selection() {
        let mut view = LogView::with_entries(sample_entries());
        view.set_selection(Some(2));
        let selection = view.selection();
        let handle = view.handle();
        let (mut runtime, _) = painted(view, 420.0, 240.0);
        assert_eq!(selection.get(), Some(2));
        handle.clear();
        runtime.invalidate_layout();
        runtime
            .layout(viewport(420.0, 240.0))
            .expect("log view relayout succeeds");
        assert_eq!(selection.get(), None);
        assert!(handle.is_empty());
    }

    #[test]
    fn keyboard_selects_and_ctrl_c_copies_the_message() {
        let view = LogView::with_entries(sample_entries());
        let selection = view.selection();
        let mut runtime = UiRuntime::new(view);
        let mut clipboard = SharedClipboard::default();
        runtime.set_clipboard(clipboard.clone());
        runtime
            .layout(viewport(420.0, 240.0))
            .expect("log view layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("log view accepts focus");
        runtime.dispatch_event(&key_event(NamedKey::ArrowDown));
        assert_eq!(selection.get(), Some(1));
        let copy = InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Character("c".into()),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::CONTROL,
        });
        assert_eq!(runtime.dispatch_event(&copy), EventStatus::Handled);
        assert_eq!(clipboard.read_text().as_deref(), Some("disk nearly full"));
    }

    #[test]
    fn secondary_press_selects_the_row_and_requests_a_context_menu() {
        let view = LogView::with_entries(sample_entries());
        let requests = Rc::new(RefCell::new(Vec::new()));
        let _subscription = view.context_menu_requested().subscribe({
            let requests = Rc::clone(&requests);
            move |point| requests.borrow_mut().push(*point)
        });
        let selection = view.selection();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _selection_subscription = view.selection_changed().subscribe({
            let observed = Rc::clone(&observed);
            move |row| observed.borrow_mut().push(*row)
        });
        let (mut runtime, _) = painted(view, 420.0, 240.0);
        // The second row at the theme's 22px compact row height.
        let position = Point::new(100.0, 25.0);
        let event = InputEvent::PointerDown(drawen_core::PointerEvent {
            pointer_id: drawen_core::PointerId(1),
            position,
            button: Some(PointerButton::Secondary),
            buttons: drawen_core::PointerButtons::SECONDARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        });
        assert_eq!(runtime.dispatch_event(&event), EventStatus::Handled);
        assert_eq!(selection.get(), Some(1));
        assert_eq!(*observed.borrow(), vec![Some(1)]);
        assert_eq!(*requests.borrow(), vec![position]);
    }

    #[test]
    fn a_filter_hiding_the_selection_prunes_it() {
        let mut view = LogView::with_entries(sample_entries());
        view.set_selection(Some(2));
        let selection = view.selection();
        let min_level = view.min_level();
        let (mut runtime, _) = painted(view, 420.0, 240.0);
        min_level.set(LogLevel::Warn);
        runtime.invalidate_layout();
        runtime
            .layout(viewport(420.0, 240.0))
            .expect("log view relayout succeeds");
        assert_eq!(selection.get(), None);
    }

    #[test]
    fn page_keys_scroll_and_update_follow() {
        let entries: Vec<LogEntry> = (0..100)
            .map(|index| LogEntry::new(LogLevel::Info, format!("line {index}")))
            .collect();
        let view = LogView::with_entries(entries);
        let follow = view.follow();
        let offset = view.offset();
        let (mut runtime, _) = painted(view, 420.0, 100.0);
        runtime
            .focus_widget(runtime.root())
            .expect("log view accepts focus");
        runtime.dispatch_event(&key_event(NamedKey::PageUp));
        assert!(!follow.get());
        assert!(offset.get() < 100.0 * DEFAULT_ROW_HEIGHT_COMPACT - 100.0);
        runtime
            .layout(viewport(420.0, 100.0))
            .expect("log view relayout succeeds");
        runtime.dispatch_event(&key_event(NamedKey::End));
        assert!(follow.get());
    }

    #[test]
    fn virtualization_shapes_only_the_visible_window() {
        let entries: Vec<LogEntry> = (0..1000)
            .map(|index| LogEntry::new(LogLevel::Info, format!("line {index}")))
            .collect();
        let view = LogView::with_entries(entries).with_follow(false);
        let (_, list) = painted(view, 420.0, 100.0);
        assert!(text_count(&list) <= 16, "only the visible window is shaped");
    }

    #[test]
    fn accessibility_reports_the_selected_message() {
        let mut view = LogView::with_entries(sample_entries()).with_label("Console");
        view.set_selection(Some(2));
        let accessibility = view.accessibility();
        assert_eq!(accessibility.label.as_deref(), Some("Console"));
        assert_eq!(accessibility.value.as_deref(), Some("write failed"));
    }

    #[test]
    fn theme_compact_row_height_sets_the_laid_out_row_pitch() {
        let mut runtime = UiRuntime::with_environment(
            LogView::with_entries(sample_entries()),
            UiEnvironment::new(TallRows(LightTheme)),
        );
        runtime
            .layout(viewport(420.0, 240.0))
            .expect("log view layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("log view paint succeeds");
        // Adjacent messages sit one themed compact row height apart.
        let pitch = text_origin(&list, "disk nearly full").y - text_origin(&list, "started").y;
        assert!((pitch - TallRows(LightTheme).row_height_compact()).abs() < f32::EPSILON);
    }
}
