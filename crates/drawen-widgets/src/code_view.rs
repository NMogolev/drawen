//! A syntax-highlighted code view with optional inline editing and line numbers.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use drawen_core::{
    Constraints, InputEvent, Key, Modifiers, NamedKey, Point, PointerButton, PointerEvent, Rect,
    Size, WheelDelta,
};
use drawen_render::{FontFamily, PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityRole, AccessibilityState, DssStyle, EventContext, EventPhase,
    EventStatus, FocusStyle, LayoutContext, LayoutResult, Property, PropertyRegistration,
    Scrollbar, ScrollbarAxis, ScrollbarGeometry, ScrollbarMetrics, ScrollbarPress, Signal,
    StyleTarget, UiEnvironment, Widget,
};

use crate::row_focus::{focus_tint, paint_focus_bar};

const DEFAULT_WIDTH: f32 = 560.0;
const DEFAULT_HEIGHT: f32 = 280.0;
const DEFAULT_ROW_HEIGHT_COMPACT: f32 = 22.0;
const NUMBER_GAP: f32 = 8.0;
const OVERSCAN: usize = 1;
const CACHE_LIMIT: usize = 2048;
const BLINK_INTERVAL: Duration = Duration::from_millis(530);
const CARET_WIDTH: f32 = 1.5;
const TAB_SPACES: &str = "    ";

/// The language whose syntax a [`CodeView`] highlights.
///
/// Highlighting is a modest line-based tokenizer: keywords, strings,
/// numbers, comments (including block comments carried across lines), and
/// capitalized type names. Multi-line strings are not tracked.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum CodeLanguage {
    /// No highlighting; every token is plain.
    #[default]
    Plain,
    /// Rust, including char literals and macro names.
    Rust,
    /// Python with `#` comments.
    Python,
    /// JavaScript with `//` and `/* */` comments.
    JavaScript,
    /// JSON literals, strings, and numbers.
    Json,
    /// TOML with `#` comments.
    Toml,
}

/// The role of one highlighted token.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
enum TokenKind {
    Plain,
    Keyword,
    String,
    Number,
    Comment,
    Type,
}

/// One highlighted run of a source line.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Token {
    text: String,
    kind: TokenKind,
}

/// The tokenizer configuration of a language.
struct Syntax {
    line_comment: Option<&'static str>,
    block_comment: Option<(&'static str, &'static str)>,
    keywords: &'static [&'static str],
    single_quotes: bool,
    char_literals: bool,
    macros: bool,
}

const RUST_KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub",
    "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type",
    "unsafe", "use", "where", "while", "yield",
];
const PYTHON_KEYWORDS: &[&str] = &[
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif",
    "else", "except", "False", "finally", "for", "from", "global", "if", "import", "in", "is",
    "lambda", "None", "nonlocal", "not", "or", "pass", "raise", "return", "True", "try", "while",
    "with", "yield",
];
const JAVASCRIPT_KEYWORDS: &[&str] = &[
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "let",
    "new",
    "null",
    "return",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "yield",
];
const JSON_KEYWORDS: &[&str] = &["true", "false", "null"];
const TOML_KEYWORDS: &[&str] = &["true", "false"];

/// Returns the tokenizer configuration of `language`.
fn syntax_for(language: CodeLanguage) -> Syntax {
    match language {
        CodeLanguage::Plain => Syntax {
            line_comment: None,
            block_comment: None,
            keywords: &[],
            single_quotes: false,
            char_literals: false,
            macros: false,
        },
        CodeLanguage::Rust => Syntax {
            line_comment: Some("//"),
            block_comment: Some(("/*", "*/")),
            keywords: RUST_KEYWORDS,
            single_quotes: false,
            char_literals: true,
            macros: true,
        },
        CodeLanguage::Python => Syntax {
            line_comment: Some("#"),
            block_comment: None,
            keywords: PYTHON_KEYWORDS,
            single_quotes: true,
            char_literals: false,
            macros: false,
        },
        CodeLanguage::JavaScript => Syntax {
            line_comment: Some("//"),
            block_comment: Some(("/*", "*/")),
            keywords: JAVASCRIPT_KEYWORDS,
            single_quotes: true,
            char_literals: false,
            macros: false,
        },
        CodeLanguage::Json => Syntax {
            line_comment: None,
            block_comment: None,
            keywords: JSON_KEYWORDS,
            single_quotes: false,
            char_literals: false,
            macros: false,
        },
        CodeLanguage::Toml => Syntax {
            line_comment: Some("#"),
            block_comment: None,
            keywords: TOML_KEYWORDS,
            single_quotes: true,
            char_literals: false,
            macros: false,
        },
    }
}

/// The source shared between a [`CodeView`] and its [`CodeViewHandle`].
struct CodeData {
    source: String,
    revision: u64,
}

/// A UI-thread handle for replacing the source of a retained [`CodeView`].
///
/// Write through the handle and call `UiRuntime::invalidate_layout`; the
/// source retokenizes on the next layout and a selection beyond the new
/// line count resolves to `None`.
#[derive(Clone)]
pub struct CodeViewHandle {
    data: Rc<RefCell<CodeData>>,
}

impl CodeViewHandle {
    /// Replaces the source text.
    pub fn set_source(&self, source: impl Into<String>) {
        let mut data = self.data.borrow_mut();
        data.source = source.into();
        data.revision += 1;
    }

    /// Returns the current source text.
    #[must_use]
    pub fn source(&self) -> String {
        self.data.borrow().source.clone()
    }
}

/// One shaped token fragment positioned within a row.
#[derive(Clone)]
struct Fragment {
    layout: Arc<TextLayout>,
    kind: TokenKind,
    x: f32,
}

/// Shaped visuals of one line: the gutter number and token fragments.
type LineVisual = (Arc<TextLayout>, Vec<Fragment>);

/// A visible line positioned for paint.
struct VisibleLine {
    index: usize,
    key: u64,
    number: Arc<TextLayout>,
    fragments: Vec<Fragment>,
    y: f32,
}

/// A read-only code viewer with syntax highlighting and line numbers.
///
/// The source is plain text tokenized once per source or language change
/// into keywords, strings, numbers, comments, and capitalized type names
/// for [`CodeLanguage`] presets (Rust, Python, JavaScript, JSON, TOML, or
/// plain). Block comments carry across lines; multi-line strings are not
/// tracked. The language is a bindable property — bind it with
/// `bind_layout`.
///
/// Rows are fixed-height and virtualized like `VirtualTable`: only the
/// visible window is shaped into a bounded key-reuse cache, with a
/// right-aligned muted line-number gutter sized to the digit count and a
/// monospace family request with fallback. Long lines clip horizontally.
/// Replace the source through the cloneable [`CodeViewHandle`] followed by
/// `runtime.invalidate_layout()`.
///
/// The selection is a [`Property<Option<usize>>`] over line indices with
/// user-only [`Self::selection_changed`]; Ctrl/Cmd+C copies the selected
/// line. Up/Down move the selection, Home/End jump, PageUp/PageDown scroll
/// a page without moving the selection, and the wheel scrolls a bindable
/// `offset()` (bind it with `bind_layout`). When the lines overflow, an
/// overlay scrollbar appears along the trailing edge: drag its thumb to
/// scroll or click the track to page by a viewport.
pub struct CodeView {
    data: Rc<RefCell<CodeData>>,
    language: Property<CodeLanguage>,
    editable: Property<bool>,
    lines: Vec<String>,
    lines_revision: Option<u64>,
    tokens: Vec<Vec<Token>>,
    tokens_key: Option<(u64, CodeLanguage)>,
    selection: Property<Option<usize>>,
    selection_changed: Signal<Option<usize>>,
    source_changed: Signal<String>,
    offset: Property<f32>,
    viewport: Size,
    gutter: f32,
    row_height: f32,
    visible: Vec<VisibleLine>,
    cache: HashMap<u64, LineVisual>,
    cursor: Option<usize>,
    caret_col: usize,
    blink_elapsed: Duration,
    blink_enabled: bool,
    keyboard_focus: bool,
    label: Option<String>,
    bar: Scrollbar,
    bar_metrics: Option<ScrollbarMetrics>,
}

impl CodeView {
    /// Creates a plain-text editable code view over `source`.
    #[must_use]
    pub fn new(source: impl Into<String>) -> Self {
        let mut view = Self {
            data: Rc::new(RefCell::new(CodeData {
                source: source.into(),
                revision: 0,
            })),
            language: Property::new(CodeLanguage::Plain),
            editable: Property::new(true),
            lines: Vec::new(),
            lines_revision: None,
            tokens: Vec::new(),
            tokens_key: None,
            selection: Property::new(None),
            selection_changed: Signal::new(),
            source_changed: Signal::new(),
            offset: Property::normalized(0.0, normalize_offset),
            viewport: Size::ZERO,
            gutter: 0.0,
            row_height: DEFAULT_ROW_HEIGHT_COMPACT,
            visible: Vec::new(),
            cache: HashMap::new(),
            cursor: None,
            caret_col: 0,
            blink_elapsed: Duration::ZERO,
            blink_enabled: true,
            keyboard_focus: false,
            label: None,
            bar: Scrollbar::new(),
            bar_metrics: None,
        };
        view.rebuild();
        view
    }

    /// Returns this view with inline editing enabled or disabled.
    #[must_use]
    pub fn with_editable(self, editable: bool) -> Self {
        self.editable.set(editable);
        self
    }

    /// Enables or disables inline editing.
    pub fn set_editable(&mut self, editable: bool) {
        self.editable.set(editable);
    }

    /// Returns the editable property shared with this view.
    pub fn editable(&self) -> Property<bool> {
        self.editable.clone()
    }

    /// Returns the current source text.
    #[must_use]
    pub fn source(&self) -> String {
        self.data.borrow().source.clone()
    }

    /// Returns a signal emitted with the full source after each user edit.
    #[must_use]
    pub fn source_changed(&self) -> Signal<String> {
        self.source_changed.clone()
    }

    /// Returns this view highlighting `language`.
    #[must_use]
    pub fn with_language(self, language: CodeLanguage) -> Self {
        self.language.set(language);
        self
    }

    /// Returns this view with an accessible name.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns the language property shared with this view.
    ///
    /// The language selects the tokenizer, so bind application state with
    /// `bind_layout`.
    pub fn language(&self) -> Property<CodeLanguage> {
        self.language.clone()
    }

    /// Returns the selection property shared with this view.
    ///
    /// The stored value indexes source lines. Every write fires the
    /// property's `changed` signal; [`Self::selection_changed`] fires only
    /// on user interaction. A selection beyond the line count resolves to
    /// `None` on the next layout.
    pub fn selection(&self) -> Property<Option<usize>> {
        self.selection.clone()
    }

    /// Returns a signal emitted when the user selects a line.
    #[must_use]
    pub fn selection_changed(&self) -> Signal<Option<usize>> {
        self.selection_changed.clone()
    }

    /// Returns the scroll offset property shared with this view.
    ///
    /// The stored value is finite and non-negative; the upper bound depends
    /// on the line count and viewport and is applied on the next layout.
    /// The offset selects the visible rows, so bind state with `bind_layout`.
    pub fn offset(&self) -> Property<f32> {
        self.offset.clone()
    }

    /// Returns a handle for replacing the source on the retained widget.
    #[must_use]
    pub fn handle(&self) -> CodeViewHandle {
        CodeViewHandle {
            data: Rc::clone(&self.data),
        }
    }

    /// Replaces the source text and retokenizes. Invalidate layout
    /// afterwards when the widget is retained by a runtime.
    pub fn set_source(&mut self, source: impl Into<String>) {
        self.handle().set_source(source);
        self.rebuild();
    }

    /// Returns the number of source lines.
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    /// Returns the number of lines shaped for the current viewport.
    #[must_use]
    pub fn visible_line_count(&self) -> usize {
        self.visible.len()
    }

    /// Returns the number of shaped lines retained for key-based reuse.
    #[must_use]
    pub fn cached_line_count(&self) -> usize {
        self.cache.len()
    }

    /// Selects a line without emitting the user-only
    /// [`Self::selection_changed`]. `None` clears the selection.
    pub fn set_selection(&mut self, line: Option<usize>) {
        self.selection.set(line);
        self.cursor = line;
    }

    /// Resplits and retokenizes the source when it or the language changed.
    fn rebuild(&mut self) {
        let revision = self.data.borrow().revision;
        if self.lines_revision != Some(revision) {
            let data = self.data.borrow();
            self.lines = split_lines(&data.source, self.editable.get());
            self.lines_revision = Some(revision);
            self.tokens_key = None;
            if self
                .selection
                .get()
                .is_some_and(|line| line >= self.lines.len())
            {
                self.selection.set(None);
            }
            if self.cursor.is_some_and(|cursor| cursor >= self.lines.len()) {
                self.cursor = self.lines.len().checked_sub(1);
            }
            drop(data);
            self.clamp_caret_col();
        }
        let language = self.language.get();
        if self.tokens_key != Some((revision, language)) {
            let lines = self.lines.clone();
            self.tokens = tokenize_lines(&lines, language);
            self.tokens_key = Some((revision, language));
        }
    }

    fn caret_visible(&self) -> bool {
        if !self.blink_enabled {
            return true;
        }
        (self.blink_elapsed.as_millis() / BLINK_INTERVAL.as_millis()).is_multiple_of(2)
    }

    fn reset_blink(&mut self) {
        self.blink_elapsed = Duration::ZERO;
    }

    fn line_len_chars(&self, index: usize) -> usize {
        self.lines.get(index).map_or(0, |line| line.chars().count())
    }

    fn clamp_caret_col(&mut self) {
        if let Some(line) = self.cursor {
            self.caret_col = self.caret_col.min(self.line_len_chars(line));
        } else {
            self.caret_col = 0;
        }
    }

    fn ensure_caret_row(&mut self) -> usize {
        if self.lines.is_empty() {
            self.lines.push(String::new());
        }
        let row = self
            .cursor
            .filter(|&cursor| cursor < self.lines.len())
            .unwrap_or(0);
        self.cursor = Some(row);
        self.clamp_caret_col();
        row
    }

    fn caret_x_for_line(line: &VisibleLine, col: usize) -> f32 {
        let mut remaining_chars = col;
        for fragment in &line.fragments {
            let frag_text = fragment.layout.text();
            let frag_chars = frag_text.chars().count();
            if remaining_chars <= frag_chars {
                let local_byte = char_to_byte(frag_text, remaining_chars);
                return fragment.x + fragment.layout.caret_x(local_byte);
            }
            remaining_chars -= frag_chars;
        }
        line.fragments
            .last()
            .map_or(0.0, |frag| frag.x + frag.layout.size().width())
    }

    fn col_at_x(&self, line_index: usize, window_x: f32) -> usize {
        let target_x = (window_x - self.gutter).max(0.0);
        let Some(visible) = self.visible.iter().find(|line| line.index == line_index) else {
            return self.line_len_chars(line_index);
        };
        let mut best_col = 0;
        let mut best_dist = target_x;
        let mut char_offset = 0;
        for fragment in &visible.fragments {
            let frag_text = fragment.layout.text();
            for (local_idx, (byte, _)) in frag_text.char_indices().enumerate() {
                let x = fragment.x + fragment.layout.caret_x(byte);
                let dist = (target_x - x).abs();
                if dist < best_dist {
                    best_dist = dist;
                    best_col = char_offset + local_idx;
                }
            }
            char_offset += frag_text.chars().count();
            let end_x = fragment.x + fragment.layout.size().width();
            let end_dist = (target_x - end_x).abs();
            if end_dist < best_dist {
                best_dist = end_dist;
                best_col = char_offset;
            }
        }
        best_col
    }

    fn commit_edit(&mut self, context: &mut EventContext<'_>) {
        let source = self.lines.join("\n");
        let revision = {
            let mut data = self.data.borrow_mut();
            data.revision += 1;
            data.source.clone_from(&source);
            data.revision
        };
        self.lines_revision = Some(revision);
        let language = self.language.get();
        self.tokens = tokenize_lines(&self.lines, language);
        self.tokens_key = Some((revision, language));
        let row = self.ensure_caret_row();
        if self.selection.get() != Some(row) {
            self.selection.set(Some(row));
            self.selection_changed.emit(&Some(row));
        }
        self.reset_blink();
        self.ensure_visible(row);
        self.source_changed.emit(&source);
        context.request_layout();
    }

    fn insert_text(&mut self, text: &str, context: &mut EventContext<'_>) {
        if text.is_empty() {
            return;
        }
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        let mut row = self.ensure_caret_row();
        let mut col = self.caret_col;
        let parts: Vec<&str> = normalized.split('\n').collect();
        if parts.len() == 1 {
            let line = &mut self.lines[row];
            let byte = char_to_byte(line, col);
            line.insert_str(byte, parts[0]);
            col += parts[0].chars().count();
        } else {
            let line = &mut self.lines[row];
            let byte = char_to_byte(line, col);
            let tail = line.split_off(byte);
            line.push_str(parts[0]);
            for middle in &parts[1..parts.len() - 1] {
                row += 1;
                self.lines.insert(row, (*middle).to_string());
            }
            let last = parts[parts.len() - 1];
            let mut new_last = last.to_string();
            new_last.push_str(&tail);
            row += 1;
            self.lines.insert(row, new_last);
            col = last.chars().count();
        }
        self.cursor = Some(row);
        self.caret_col = col;
        self.commit_edit(context);
    }

    fn insert_newline(&mut self, context: &mut EventContext<'_>) {
        let row = self.ensure_caret_row();
        let col = self.caret_col;
        let indent: String = self.lines[row]
            .chars()
            .take_while(|ch| *ch == ' ' || *ch == '\t')
            .collect();
        let line = &mut self.lines[row];
        let byte = char_to_byte(line, col);
        let tail = line.split_off(byte);
        let mut next_line = indent.clone();
        next_line.push_str(&tail);
        self.lines.insert(row + 1, next_line);
        self.cursor = Some(row + 1);
        self.caret_col = indent.chars().count();
        self.commit_edit(context);
    }

    fn delete_backward(&mut self, context: &mut EventContext<'_>) {
        let row = self.ensure_caret_row();
        if self.caret_col > 0 {
            let line = &mut self.lines[row];
            let end = char_to_byte(line, self.caret_col);
            let start = char_to_byte(line, self.caret_col - 1);
            line.replace_range(start..end, "");
            self.caret_col -= 1;
            self.commit_edit(context);
        } else if row > 0 {
            let current = self.lines.remove(row);
            let prev = &mut self.lines[row - 1];
            let new_col = prev.chars().count();
            prev.push_str(&current);
            self.cursor = Some(row - 1);
            self.caret_col = new_col;
            self.commit_edit(context);
        }
    }

    fn delete_forward(&mut self, context: &mut EventContext<'_>) {
        let row = self.ensure_caret_row();
        let len = self.line_len_chars(row);
        if self.caret_col < len {
            let line = &mut self.lines[row];
            let start = char_to_byte(line, self.caret_col);
            let end = char_to_byte(line, self.caret_col + 1);
            line.replace_range(start..end, "");
            self.commit_edit(context);
        } else if row + 1 < self.lines.len() {
            let next = self.lines.remove(row + 1);
            self.lines[row].push_str(&next);
            self.commit_edit(context);
        }
    }

    fn paste(&mut self, context: &mut EventContext<'_>) -> EventStatus {
        if let Some(text) = context.read_clipboard() {
            self.insert_text(&text, context);
        }
        EventStatus::Handled
    }

    fn move_caret_left(&mut self, context: &mut EventContext<'_>) -> EventStatus {
        let row = self.ensure_caret_row();
        if self.caret_col > 0 {
            self.caret_col -= 1;
            self.reset_blink();
            context.request_redraw();
        } else if row > 0 {
            self.caret_col = self.line_len_chars(row - 1);
            self.select_row(row - 1, context, true);
        }
        EventStatus::Handled
    }

    fn move_caret_right(&mut self, context: &mut EventContext<'_>) -> EventStatus {
        let row = self.ensure_caret_row();
        if self.caret_col < self.line_len_chars(row) {
            self.caret_col += 1;
            self.reset_blink();
            context.request_redraw();
        } else if row + 1 < self.lines.len() {
            self.caret_col = 0;
            self.select_row(row + 1, context, true);
        }
        EventStatus::Handled
    }

    fn max_scroll(&self) -> f32 {
        (self.content_height() - self.viewport.height()).max(0.0)
    }

    #[allow(clippy::cast_precision_loss)]
    fn index_offset(&self, index: usize) -> f32 {
        index as f32 * self.row_height
    }

    fn first_visible(&self) -> usize {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let row = (self.offset.get() / self.row_height) as usize;
        row.saturating_sub(OVERSCAN).min(self.lines.len())
    }

    fn last_visible(&self) -> usize {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let row = ((self.offset.get() + self.viewport.height()) / self.row_height).ceil() as usize;
        (row + OVERSCAN + 1).min(self.lines.len())
    }

    /// Shapes the visible lines, reusing cached visuals keyed by content.
    fn refresh_visible(&mut self, environment: &UiEnvironment, text_style: &TextStyle) {
        self.visible.clear();
        let first = self.first_visible();
        let last = self.last_visible();
        let language = self.language.get();
        let shaper = environment.text_shaper();
        for (index, line) in self
            .lines
            .iter()
            .enumerate()
            .skip(first)
            .take(last.saturating_sub(first))
        {
            let key = line_key(line, language, index);
            let (number, fragments) = if let Some(visual) = self.cache.get(&key) {
                visual.clone()
            } else {
                let number = Arc::new(shaper.layout(&(index + 1).to_string(), text_style, None));
                let mut fragments = Vec::new();
                let mut x = 0.0;
                for token in &self.tokens[index] {
                    let layout = shaper.layout(&token.text, text_style, None);
                    let width = layout.size().width();
                    fragments.push(Fragment {
                        layout: Arc::new(layout),
                        kind: token.kind,
                        x,
                    });
                    x += width;
                }
                self.cache
                    .insert(key, (Arc::clone(&number), fragments.clone()));
                (number, fragments)
            };
            self.visible.push(VisibleLine {
                index,
                key,
                number,
                fragments,
                y: self.index_offset(index) - self.offset.get(),
            });
        }
        if self.cache.len() > CACHE_LIMIT {
            let visible: HashSet<u64> = self.visible.iter().map(|line| line.key).collect();
            self.cache.retain(|key, _| visible.contains(key));
        }
    }

    fn row_at(&self, position: Point) -> Option<usize> {
        if position.y < 0.0 {
            return None;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let index = ((position.y + self.offset.get()) / self.row_height) as usize;
        (index < self.lines.len()).then_some(index)
    }

    fn select_row(&mut self, index: usize, context: &mut EventContext<'_>, user: bool) {
        self.cursor = Some(index);
        self.clamp_caret_col();
        self.reset_blink();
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

    fn handle_key(
        &mut self,
        context: &mut EventContext<'_>,
        key: &drawen_core::KeyEvent,
    ) -> EventStatus {
        let command =
            key.modifiers.contains(Modifiers::CONTROL) || key.modifiers.contains(Modifiers::META);
        let editable = self.editable.get();
        if let Key::Character(character) = &key.key
            && command
        {
            if character.eq_ignore_ascii_case("c") {
                if let Some(line) = self.selection.get()
                    && let Some(text) = self.lines.get(line)
                {
                    let text = text.clone();
                    context.write_clipboard(&text);
                }
                return EventStatus::Handled;
            }
            if editable && character.eq_ignore_ascii_case("v") {
                return self.paste(context);
            }
        }
        if self.lines.is_empty() && !editable {
            return EventStatus::Ignored;
        }
        // Page keys scroll the viewport without moving the selection or
        // snapping back to the cursor row, so paging can travel past it.
        match key.key {
            Key::Named(NamedKey::PageUp) => {
                return self.scroll_page(-self.viewport.height(), context);
            }
            Key::Named(NamedKey::PageDown) => {
                return self.scroll_page(self.viewport.height(), context);
            }
            _ => {}
        }
        if editable {
            match key.key {
                Key::Named(NamedKey::Backspace) => {
                    self.delete_backward(context);
                    return EventStatus::Handled;
                }
                Key::Named(NamedKey::Delete) => {
                    self.delete_forward(context);
                    return EventStatus::Handled;
                }
                Key::Named(NamedKey::Enter) => {
                    self.insert_newline(context);
                    return EventStatus::Handled;
                }
                Key::Named(NamedKey::Tab) => {
                    self.insert_text(TAB_SPACES, context);
                    return EventStatus::Handled;
                }
                Key::Named(NamedKey::ArrowLeft) => {
                    return self.move_caret_left(context);
                }
                Key::Named(NamedKey::ArrowRight) => {
                    return self.move_caret_right(context);
                }
                _ => {}
            }
        }
        if self.lines.is_empty() {
            return EventStatus::Ignored;
        }
        let cursor = self
            .cursor
            .filter(|&cursor| cursor < self.lines.len())
            .unwrap_or(0);
        // Keyboard navigation implies selection of the cursor row.
        self.select_row(cursor, context, true);
        match key.key {
            Key::Named(NamedKey::ArrowUp) => {
                self.select_row(cursor.saturating_sub(1), context, true);
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowDown) => {
                self.select_row((cursor + 1).min(self.lines.len() - 1), context, true);
                EventStatus::Handled
            }
            Key::Named(NamedKey::Home) => {
                self.caret_col = 0;
                self.select_row(0, context, true);
                EventStatus::Handled
            }
            Key::Named(NamedKey::End) => {
                let last = self.lines.len() - 1;
                self.caret_col = self.line_len_chars(last);
                self.select_row(last, context, true);
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn scroll_page(&mut self, delta: f32, context: &mut EventContext<'_>) -> EventStatus {
        let old = self.offset.get();
        self.offset.set((old + delta).clamp(0.0, self.max_scroll()));
        if (self.offset.get() - old).abs() <= f32::EPSILON {
            return EventStatus::Ignored;
        }
        context.request_layout();
        EventStatus::Handled
    }

    /// The shared scrollbar geometry along the trailing edge, in local
    /// coordinates, present only while the lines overflow.
    fn bar_geometry(&self) -> Option<ScrollbarGeometry> {
        ScrollbarGeometry::new(
            Rect::new(Point::ZERO, self.viewport),
            ScrollbarAxis::Vertical,
            self.bar_metrics?,
            self.offset.get(),
            self.max_scroll(),
            self.viewport.height(),
            self.content_height(),
        )
    }

    #[allow(clippy::cast_precision_loss)]
    fn content_height(&self) -> f32 {
        self.lines.len() as f32 * self.row_height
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
        if let Some(offset) = self.bar.drag_offset(
            pointer,
            &geometry,
            ScrollbarAxis::Vertical,
            self.max_scroll(),
        ) {
            self.scroll_page(offset - self.offset.get(), context);
        }
    }
}

impl Widget for CodeView {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.language);
        properties.layout(&self.editable);
        properties.layout(&self.selection);
        properties.layout(&self.offset);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("code-view")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        let environment = context.environment();
        self.bar_metrics = Some(ScrollbarMetrics::from_theme(environment.theme()));
        self.row_height = environment.theme().row_height_compact();
        self.blink_enabled = environment.animations_enabled();
        self.rebuild();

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

        let mut font = environment.font_for(&style);
        font.set_families([
            FontFamily::new("Consolas"),
            FontFamily::new("Menlo"),
            FontFamily::new("DejaVu Sans Mono"),
            FontFamily::new("monospace"),
        ]);
        let text_style =
            TextStyle::new_with_font(font, style.foreground_or(environment.theme().foreground()));
        let digit_width = environment
            .text_shaper()
            .layout("0", &text_style, None)
            .size()
            .width();
        let digits = self.lines.len().max(1).to_string().len();
        #[allow(clippy::cast_precision_loss)]
        {
            self.gutter = digits as f32 * digit_width + 2.0 * NUMBER_GAP;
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
        let bg = style.background_or(theme.surface());
        if !crate::glass::try_paint_glass_panel(context, bounds, radius, bg, theme) {
            context.fill_rounded_rect(bounds, radius, bg);
        }
        let selection = self.selection.get();
        context.with_clip(bounds, |context| {
            for line in &self.visible {
                let row_bounds = Rect::new(
                    Point::new(bounds.origin.x, bounds.origin.y + line.y),
                    size(bounds.size.width(), self.row_height),
                );
                let focused = self.keyboard_focus && self.cursor == Some(line.index);
                if selection == Some(line.index) {
                    context.fill_rect(row_bounds, theme.selection());
                } else if focused {
                    context.fill_rect(row_bounds, focus_tint(theme));
                }
                if focused {
                    paint_focus_bar(context, row_bounds, accent);
                }
                let y = row_bounds.origin.y + (self.row_height - line.number.size().height()) / 2.0;
                let number = tinted(&line.number, theme.muted_foreground());
                let number_x =
                    row_bounds.origin.x + self.gutter - NUMBER_GAP - number.size().width();
                context.draw_text(number, Point::new(number_x, y));
                let text_x = row_bounds.origin.x + self.gutter;
                let cell = Rect::new(
                    Point::new(text_x, row_bounds.origin.y),
                    size(
                        (row_bounds.origin.x + row_bounds.size.width() - text_x).max(0.0),
                        self.row_height,
                    ),
                );
                context.with_clip(cell, |context| {
                    for fragment in &line.fragments {
                        let color = match fragment.kind {
                            TokenKind::Keyword => accent,
                            TokenKind::String => theme.success(),
                            TokenKind::Number => theme.warning(),
                            TokenKind::Comment => theme.muted_foreground(),
                            TokenKind::Type => theme.danger(),
                            TokenKind::Plain => foreground,
                        };
                        context.draw_text(
                            tinted(&fragment.layout, color),
                            Point::new(text_x + fragment.x, y),
                        );
                    }
                    if focused && self.editable.get() && self.caret_visible() {
                        let caret_x = Self::caret_x_for_line(line, self.caret_col);
                        let caret_inset = 3.0;
                        let caret_height = (self.row_height - 2.0 * caret_inset).max(2.0);
                        context.fill_rect(
                            Rect::new(
                                Point::new(text_x + caret_x, row_bounds.origin.y + caret_inset),
                                size(CARET_WIDTH, caret_height),
                            ),
                            accent,
                        );
                    }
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
        // The bar sits above the lines: a press on it scrolls instead of
        // selecting.
        if let InputEvent::PointerDown(pointer) = event
            && let Some(geometry) = self.bar_geometry()
            && let Some(press) = self.bar.press(
                pointer,
                &geometry,
                ScrollbarAxis::Vertical,
                self.max_scroll(),
            )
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
                    self.scroll_page(direction * self.viewport.height(), context);
                }
            }
            context.stop_propagation();
            return EventStatus::Handled;
        }
        match event {
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                context.request_focus();
                let Some(index) = self.row_at(pointer.position) else {
                    return EventStatus::Ignored;
                };
                self.caret_col = self.col_at_x(index, pointer.position.x);
                self.select_row(index, context, true);
                EventStatus::Handled
            }
            InputEvent::PointerMove(pointer) => {
                if self.bar.dragging_pointer() == Some(pointer.pointer_id) {
                    self.drag_bar(pointer, context);
                    return EventStatus::Handled;
                }
                if self
                    .bar
                    .update_hover(Some(pointer.position), self.bar_geometry().as_ref())
                {
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::PointerLeave(_) => {
                if self.bar.update_hover(None, None) {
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
            InputEvent::Wheel(wheel) => {
                let vertical = match wheel.delta {
                    WheelDelta::Pixels(delta) => delta.y,
                    WheelDelta::Lines(delta) => delta.y * self.row_height * 3.0,
                };
                let status = self.scroll_page(-vertical, context);
                if status == EventStatus::Handled {
                    // Consumed the scroll; do not also scroll an ancestor.
                    context.stop_propagation();
                }
                status
            }
            InputEvent::TextInput(text) => {
                if !self.editable.get() {
                    return EventStatus::Ignored;
                }
                self.insert_text(text, context);
                EventStatus::Handled
            }
            InputEvent::KeyDown(key) => self.handle_key(context, key),
            InputEvent::FocusChanged(focus) => {
                self.keyboard_focus = focus.focused == Some(context.current_target());
                if self.keyboard_focus {
                    self.reset_blink();
                }
                context.request_redraw();
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn advance_animation(&mut self, delta: Duration, settle: bool) -> bool {
        if !settle && self.keyboard_focus && self.editable.get() && self.blink_enabled {
            let before = self.caret_visible();
            self.blink_elapsed = self.blink_elapsed.saturating_add(delta);
            return before != self.caret_visible();
        }
        false
    }

    fn is_animating(&self) -> bool {
        self.keyboard_focus && self.editable.get() && self.blink_enabled
    }

    fn next_animation_change_in(&self) -> Option<Duration> {
        if !self.is_animating() {
            return None;
        }
        let interval = BLINK_INTERVAL.as_millis();
        let wait = interval - self.blink_elapsed.as_millis() % interval;
        Some(Duration::from_millis(u64::try_from(wait).unwrap_or(0)))
    }

    fn local_animation_damage(&self) -> bool {
        true
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn focus_style(&self) -> Option<FocusStyle> {
        // The panel takes an accent focus border so keyboard focus shows even
        // with no focused line; the line keeps its tint and leading bar beneath.
        Some(FocusStyle::Border)
    }

    fn accessibility(&self) -> Accessibility {
        let value = self
            .selection
            .get()
            .and_then(|line| self.lines.get(line).cloned())
            .unwrap_or_else(|| format!("{} lines", self.lines.len()));
        let accessibility = Accessibility::new(AccessibilityRole::List)
            .with_value(value)
            .with_states(AccessibilityState::FOCUSABLE);
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility,
        }
    }
}

/// Returns the layout recolored when needed; recoloring clones cheaply.
fn tinted(layout: &Arc<TextLayout>, color: drawen_core::Color) -> Arc<TextLayout> {
    if layout.color() == color {
        Arc::clone(layout)
    } else {
        Arc::new((**layout).clone().with_color(color))
    }
}

/// Splits source into logical lines, treating a single trailing newline as a
/// line terminator (matching `str::lines`) while preserving an empty buffer as
/// one editable line when `keep_empty` is set.
fn split_lines(source: &str, keep_empty: bool) -> Vec<String> {
    if source.is_empty() {
        return if keep_empty {
            vec![String::new()]
        } else {
            Vec::new()
        };
    }
    let trimmed = source.strip_suffix('\n').unwrap_or(source);
    let trimmed = trimmed.strip_suffix('\r').unwrap_or(trimmed);
    trimmed
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line).to_string())
        .collect()
}

/// Converts a char index within `text` into a UTF-8 byte offset.
fn char_to_byte(text: &str, char_index: usize) -> usize {
    text.char_indices()
        .nth(char_index)
        .map_or(text.len(), |(byte, _)| byte)
}

/// Tokenizes pre-split lines, carrying block-comment state across lines.
fn tokenize_lines(lines: &[String], language: CodeLanguage) -> Vec<Vec<Token>> {
    if language == CodeLanguage::Plain {
        return lines
            .iter()
            .map(|line| {
                if line.is_empty() {
                    Vec::new()
                } else {
                    vec![Token {
                        text: line.clone(),
                        kind: TokenKind::Plain,
                    }]
                }
            })
            .collect();
    }
    let syntax = syntax_for(language);
    let mut out = Vec::with_capacity(lines.len());
    let mut in_block = false;
    for line in lines {
        let (tokens, still_open) = tokenize_line(line, &syntax, in_block);
        in_block = still_open;
        out.push(tokens);
    }
    out
}

/// Tokenizes the whole source, carrying block-comment state across lines.
#[cfg(test)]
fn tokenize(source: &str, language: CodeLanguage) -> Vec<Vec<Token>> {
    let lines = split_lines(source, false);
    tokenize_lines(&lines, language)
}

/// Tokenizes one line; returns the tokens and whether a block comment stays
/// open at the end of the line.
fn tokenize_line(line: &str, syntax: &Syntax, mut in_block: bool) -> (Vec<Token>, bool) {
    let chars: Vec<char> = line.chars().collect();
    let mut tokens: Vec<Token> = Vec::new();
    let mut plain = String::new();
    let mut index = 0;
    while index < chars.len() {
        if in_block {
            let end = syntax
                .block_comment
                .and_then(|(_, close)| find_marker(&chars, index, close).map(|pos| (pos, close)));
            let stop = end.map_or(chars.len(), |(pos, close)| pos + close.chars().count());
            flush_plain(&mut tokens, &mut plain);
            tokens.push(Token {
                text: chars[index..stop].iter().collect(),
                kind: TokenKind::Comment,
            });
            index = stop;
            in_block = end.is_none();
            continue;
        }
        if let Some(marker) = syntax.line_comment
            && starts_with(&chars, index, marker)
        {
            flush_plain(&mut tokens, &mut plain);
            tokens.push(Token {
                text: chars[index..].iter().collect(),
                kind: TokenKind::Comment,
            });
            break;
        }
        if let Some((open, close)) = syntax.block_comment
            && starts_with(&chars, index, open)
        {
            flush_plain(&mut tokens, &mut plain);
            let from = index + open.chars().count();
            if let Some(pos) = find_marker(&chars, from, close) {
                let stop = pos + close.chars().count();
                tokens.push(Token {
                    text: chars[index..stop].iter().collect(),
                    kind: TokenKind::Comment,
                });
                index = stop;
            } else {
                tokens.push(Token {
                    text: chars[index..].iter().collect(),
                    kind: TokenKind::Comment,
                });
                index = chars.len();
                in_block = true;
            }
            continue;
        }
        let character = chars[index];
        if let Some(stop) = quoted_stop(&chars, index, syntax) {
            flush_plain(&mut tokens, &mut plain);
            tokens.push(Token {
                text: chars[index..stop].iter().collect(),
                kind: TokenKind::String,
            });
            index = stop;
            continue;
        }
        if character.is_ascii_digit()
            || (character == '.' && chars.get(index + 1).is_some_and(char::is_ascii_digit))
        {
            flush_plain(&mut tokens, &mut plain);
            let mut stop = index;
            while stop < chars.len()
                && (chars[stop].is_ascii_alphanumeric() || chars[stop] == '_' || chars[stop] == '.')
            {
                stop += 1;
            }
            tokens.push(Token {
                text: chars[index..stop].iter().collect(),
                kind: TokenKind::Number,
            });
            index = stop;
            continue;
        }
        if character.is_alphabetic() || character == '_' {
            let (token, stop) = scan_identifier(&chars, index, syntax);
            flush_plain(&mut tokens, &mut plain);
            tokens.push(token);
            index = stop;
            continue;
        }
        plain.push(character);
        index += 1;
    }
    flush_plain(&mut tokens, &mut plain);
    (tokens, in_block)
}

/// Returns the end of a string or char literal starting at `index`.
fn quoted_stop(chars: &[char], index: usize, syntax: &Syntax) -> Option<usize> {
    let character = chars[index];
    if character == '"' || (syntax.single_quotes && character == '\'') {
        return Some(scan_string(chars, index, character));
    }
    if syntax.char_literals && character == '\'' && is_char_literal(chars, index) {
        return Some(scan_string(chars, index, '\''));
    }
    None
}

/// Scans an identifier, classifying keywords, macros, and type names.
fn scan_identifier(chars: &[char], index: usize, syntax: &Syntax) -> (Token, usize) {
    let mut stop = index;
    while stop < chars.len() && (chars[stop].is_alphanumeric() || chars[stop] == '_') {
        stop += 1;
    }
    let mut word: String = chars[index..stop].iter().collect();
    let mut kind = if syntax.keywords.contains(&word.as_str()) {
        TokenKind::Keyword
    } else if word.chars().next().is_some_and(char::is_uppercase) {
        TokenKind::Type
    } else {
        TokenKind::Plain
    };
    if syntax.macros && chars.get(stop) == Some(&'!') {
        word.push('!');
        kind = TokenKind::Keyword;
        stop += 1;
    }
    (Token { text: word, kind }, stop)
}

/// Pushes the accumulated plain text as a token when non-empty.
fn flush_plain(tokens: &mut Vec<Token>, plain: &mut String) {
    if !plain.is_empty() {
        tokens.push(Token {
            text: std::mem::take(plain),
            kind: TokenKind::Plain,
        });
    }
}

/// Scans a quoted string with escapes, stopping at the closing quote or
/// the end of the line.
fn scan_string(chars: &[char], start: usize, quote: char) -> usize {
    let mut index = start + 1;
    while index < chars.len() {
        if chars[index] == '\\' {
            index += 2;
            continue;
        }
        if chars[index] == quote {
            return index + 1;
        }
        index += 1;
    }
    chars.len()
}

/// Returns whether a single quote at `start` opens a short char literal
/// rather than a lifetime.
fn is_char_literal(chars: &[char], start: usize) -> bool {
    if chars.get(start + 2) == Some(&'\'') {
        return true;
    }
    chars.get(start + 1) == Some(&'\\')
        && (start + 2..chars.len().min(start + 6)).any(|index| chars[index] == '\'')
}

/// Returns whether `marker` starts at `index`.
fn starts_with(chars: &[char], index: usize, marker: &str) -> bool {
    chars[index..]
        .iter()
        .zip(marker.chars())
        .all(|(a, b)| *a == b)
        && chars.len() - index >= marker.chars().count()
}

/// Finds the next occurrence of `marker` at or after `from`.
fn find_marker(chars: &[char], from: usize, marker: &str) -> Option<usize> {
    (from..chars.len()).find(|&index| starts_with(chars, index, marker))
}

/// Hashes the painted identity of a line: content, language, and position.
fn line_key(line: &str, language: CodeLanguage, index: usize) -> u64 {
    let mut hasher = DefaultHasher::new();
    line.hash(&mut hasher);
    language.hash(&mut hasher);
    index.hash(&mut hasher);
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
    Size::new(width.max(0.0), height.max(0.0)).expect("code view sizes are non-negative and finite")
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

    fn painted(view: CodeView, width: f32, height: f32) -> (UiRuntime, DisplayList) {
        let mut runtime = UiRuntime::new(view);
        runtime
            .layout(viewport(width, height))
            .expect("code view layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("code view paint succeeds");
        (runtime, list)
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

    fn bar_pointer(kind: fn(PointerEvent) -> InputEvent, x: f32, y: f32) -> InputEvent {
        kind(PointerEvent {
            pointer_id: drawen_core::PointerId(1),
            position: Point::new(x, y),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn lines_source(count: usize) -> String {
        (0..count)
            .map(|index| format!("line {index}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Thirty lines of 22px in a 100x100 viewport: content 660, max scroll
    /// 560, track y 2..98, thumb clamped to 24px with 72px of travel.
    fn bar_view() -> UiRuntime {
        let mut runtime = UiRuntime::new(CodeView::new(lines_source(30)));
        runtime
            .layout(viewport(100.0, 100.0))
            .expect("layout succeeds");
        runtime
    }

    fn view_offset(runtime: &UiRuntime) -> f32 {
        runtime
            .widget_as::<CodeView>(runtime.root())
            .expect("root is the view")
            .offset()
            .get()
    }

    #[test]
    fn scrollbar_thumb_drag_scrolls_without_selecting() {
        let mut runtime = bar_view();

        // Press the thumb (strip x 92..100, thumb y 2..26 at offset zero).
        assert!(
            runtime
                .dispatch_event(&bar_pointer(InputEvent::PointerDown, 95.0, 10.0))
                .is_handled()
        );
        assert_eq!(
            runtime
                .widget_as::<CodeView>(runtime.root())
                .unwrap()
                .selection()
                .get(),
            None,
            "the bar press must not select a line"
        );
        // Drag so the thumb origin moves from 2 to 74: the full travel.
        assert!(
            runtime
                .dispatch_event(&bar_pointer(InputEvent::PointerMove, 95.0, 82.0))
                .is_handled()
        );
        assert!((view_offset(&runtime) - 560.0).abs() <= f32::EPSILON);
        assert!(
            runtime
                .dispatch_event(&bar_pointer(InputEvent::PointerUp, 95.0, 82.0))
                .is_handled()
        );

        // A press outside the bar still selects the line under the pointer.
        runtime
            .layout(viewport(100.0, 100.0))
            .expect("relayout succeeds");
        assert!(
            runtime
                .dispatch_event(&bar_pointer(InputEvent::PointerDown, 50.0, 10.0))
                .is_handled()
        );
        assert_eq!(
            runtime
                .widget_as::<CodeView>(runtime.root())
                .unwrap()
                .selection()
                .get(),
            Some(25)
        );
    }

    #[test]
    fn track_click_pages_toward_the_click() {
        let mut runtime = bar_view();

        // Click below the thumb: page down by a viewport.
        assert!(
            runtime
                .dispatch_event(&bar_pointer(InputEvent::PointerDown, 95.0, 90.0))
                .is_handled()
        );
        assert!((view_offset(&runtime) - 100.0).abs() <= f32::EPSILON);
        // Click above the moved thumb: page back up.
        runtime
            .layout(viewport(100.0, 100.0))
            .expect("relayout succeeds");
        assert!(
            runtime
                .dispatch_event(&bar_pointer(InputEvent::PointerDown, 95.0, 5.0))
                .is_handled()
        );
        assert!(view_offset(&runtime).abs() <= f32::EPSILON);
    }

    #[test]
    fn scrollbar_paints_only_when_the_lines_overflow() {
        let (_, list) = painted(CodeView::new(lines_source(30)), 100.0, 100.0);
        let bars = list
            .commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::FillRoundedRect { .. }))
            .count();
        assert_eq!(bars, 3, "the background, the track, and the thumb");

        let (_, list) = painted(CodeView::new(lines_source(4)), 100.0, 100.0);
        let bars = list
            .commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::FillRoundedRect { .. }))
            .count();
        assert_eq!(bars, 1, "only the background without overflow");
    }

    fn colored_texts(list: &DisplayList) -> Vec<(String, drawen_core::Color)> {
        list.commands()
            .iter()
            .filter_map(|command| match command {
                DisplayCommand::DrawText { layout, .. } => {
                    Some((layout.text().to_string(), layout.color()))
                }
                _ => None,
            })
            .collect()
    }

    fn kinds(tokens: &[Token]) -> Vec<TokenKind> {
        tokens.iter().map(|token| token.kind).collect()
    }

    fn numbered_lines(count: usize) -> String {
        use std::fmt::Write;
        let mut source = String::new();
        for index in 0..count {
            let _ = writeln!(source, "let value_{index} = {index};");
        }
        source
    }

    #[test]
    fn rust_tokens_cover_keywords_strings_numbers_comments_and_types() {
        let tokens = tokenize(
            "let x: Vec<u8> = Vec::new(); // note\nprintln!(\"hi {}\", 42);",
            CodeLanguage::Rust,
        );
        let first = &tokens[0];
        assert!(
            first
                .iter()
                .any(|t| t.text == "let" && t.kind == TokenKind::Keyword)
        );
        assert!(
            first
                .iter()
                .any(|t| t.text == "Vec" && t.kind == TokenKind::Type)
        );
        assert!(
            first
                .iter()
                .any(|t| t.text == "// note" && t.kind == TokenKind::Comment)
        );
        let second = &tokens[1];
        assert!(
            second
                .iter()
                .any(|t| t.text == "println!" && t.kind == TokenKind::Keyword)
        );
        assert!(
            second
                .iter()
                .any(|t| t.text == "\"hi {}\"" && t.kind == TokenKind::String)
        );
        assert!(
            second
                .iter()
                .any(|t| t.text == "42" && t.kind == TokenKind::Number)
        );
    }

    #[test]
    fn block_comments_carry_across_lines() {
        let tokens = tokenize("/* open\nstill comment\n*/ let x = 1;", CodeLanguage::Rust);
        assert_eq!(kinds(&tokens[0]), vec![TokenKind::Comment]);
        assert_eq!(kinds(&tokens[1]), vec![TokenKind::Comment]);
        assert_eq!(tokens[2][0].kind, TokenKind::Comment);
        assert_eq!(tokens[2][0].text, "*/");
        assert!(
            tokens[2]
                .iter()
                .any(|t| t.text == "let" && t.kind == TokenKind::Keyword)
        );
    }

    #[test]
    fn python_comments_and_keywords_highlight() {
        let tokens = tokenize("def f(x):\n    return True  # yes", CodeLanguage::Python);
        assert!(
            tokens[0]
                .iter()
                .any(|t| t.text == "def" && t.kind == TokenKind::Keyword)
        );
        assert!(
            tokens[1]
                .iter()
                .any(|t| t.text == "True" && t.kind == TokenKind::Keyword)
        );
        assert!(
            tokens[1]
                .iter()
                .any(|t| t.text == "# yes" && t.kind == TokenKind::Comment)
        );
    }

    #[test]
    fn json_literals_and_strings_highlight() {
        let tokens = tokenize("{\"a\": true, \"b\": 1.5}", CodeLanguage::Json);
        let line = &tokens[0];
        assert!(
            line.iter()
                .any(|t| t.text == "\"a\"" && t.kind == TokenKind::String)
        );
        assert!(
            line.iter()
                .any(|t| t.text == "true" && t.kind == TokenKind::Keyword)
        );
        assert!(
            line.iter()
                .any(|t| t.text == "1.5" && t.kind == TokenKind::Number)
        );
    }

    #[test]
    fn rust_char_literals_are_strings_but_lifetimes_are_not() {
        let tokens = tokenize("let c = 'x'; fn f<'a>(x: &'a str) {}", CodeLanguage::Rust);
        let line = &tokens[0];
        assert!(
            line.iter()
                .any(|t| t.text == "'x'" && t.kind == TokenKind::String)
        );
        assert!(
            !line
                .iter()
                .any(|t| t.kind == TokenKind::String && t.text.contains("'a"))
        );
    }

    #[test]
    fn plain_language_keeps_everything_plain() {
        let tokens = tokenize("let x = 1; // note", CodeLanguage::Plain);
        assert!(
            kinds(&tokens[0])
                .iter()
                .all(|&kind| kind == TokenKind::Plain)
        );
    }

    #[test]
    fn paints_line_numbers_and_token_fragments() {
        let view = CodeView::new("fn main() {}\nlet x = 1;").with_language(CodeLanguage::Rust);
        assert_eq!(view.line_count(), 2);
        let (_, list) = painted(view, 560.0, 280.0);
        let texts = painted_texts(&list);
        assert!(texts.contains(&"1".to_string()));
        assert!(texts.contains(&"2".to_string()));
        assert!(texts.contains(&"fn".to_string()));
        assert!(texts.contains(&"main".to_string()));
    }

    #[test]
    fn language_property_retokenizes_and_recolors() {
        let view = CodeView::new("let x = 1;").with_language(CodeLanguage::Rust);
        let language = view.language();
        let state = Property::new(CodeLanguage::Rust);
        let mut runtime = UiRuntime::new(view);
        let _binding = runtime.bind_layout(&language, &state);
        runtime
            .layout(viewport(560.0, 280.0))
            .expect("code view layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("code view paint succeeds");
        let rust_color = colored_texts(&list)
            .into_iter()
            .find(|(text, _)| text == "let")
            .expect("let is painted")
            .1;
        state.set(CodeLanguage::Plain);
        runtime.invalidate_layout();
        runtime
            .layout(viewport(560.0, 280.0))
            .expect("code view relayout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("code view repaint succeeds");
        let plain_color = colored_texts(&list)
            .into_iter()
            .find(|(text, _)| text.contains("let"))
            .expect("the line is painted")
            .1;
        assert_ne!(rust_color, plain_color);
    }

    #[test]
    fn handle_replacement_prunes_the_selection() {
        let mut view = CodeView::new("a\nb\nc");
        view.set_selection(Some(2));
        let handle = view.handle();
        let selection = view.selection();
        let (mut runtime, _) = painted(view, 560.0, 280.0);
        handle.set_source("only one line");
        runtime.invalidate_layout();
        runtime
            .layout(viewport(560.0, 280.0))
            .expect("code view relayout succeeds");
        assert_eq!(selection.get(), None);
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("code view repaint succeeds");
        assert!(painted_texts(&list).contains(&"only one line".to_string()));
    }

    #[test]
    fn clicking_a_line_selects_it_and_emits() {
        let view = CodeView::new("a\nb\nc");
        let selection = view.selection();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = view.selection_changed().subscribe({
            let observed = Rc::clone(&observed);
            move |line| observed.borrow_mut().push(*line)
        });
        let (mut runtime, _) = painted(view, 560.0, 280.0);
        let down = InputEvent::PointerDown(PointerEvent {
            pointer_id: drawen_core::PointerId(1),
            position: Point::new(200.0, DEFAULT_ROW_HEIGHT_COMPACT * 1.5),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        });
        assert_eq!(runtime.dispatch_event(&down), EventStatus::Handled);
        assert_eq!(selection.get(), Some(1));
        assert_eq!(*observed.borrow(), vec![Some(1)]);
    }

    #[test]
    fn keyboard_selects_and_ctrl_c_copies_the_line() {
        let view = CodeView::new("first\nsecond\nthird");
        let selection = view.selection();
        let mut runtime = UiRuntime::new(view);
        let mut clipboard = SharedClipboard::default();
        runtime.set_clipboard(clipboard.clone());
        runtime
            .layout(viewport(560.0, 280.0))
            .expect("code view layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("code view accepts focus");
        runtime.dispatch_event(&key_event(NamedKey::ArrowDown));
        assert_eq!(selection.get(), Some(1));
        let copy = InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Character("c".into()),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::CONTROL,
        });
        assert_eq!(runtime.dispatch_event(&copy), EventStatus::Handled);
        assert_eq!(clipboard.read_text().as_deref(), Some("second"));
    }

    #[test]
    fn page_keys_scroll_by_a_viewport_and_honor_repeat() {
        let view = CodeView::new(numbered_lines(100));
        let offset = view.offset();
        let (mut runtime, _) = painted(view, 560.0, 100.0);
        runtime
            .focus_widget(runtime.root())
            .expect("code view accepts focus");
        assert_eq!(
            runtime.dispatch_event(&key_event(NamedKey::PageDown)),
            EventStatus::Handled
        );
        assert!((offset.get() - 100.0).abs() < f32::EPSILON);
        // An auto-repeated page key keeps scrolling.
        let repeated = InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(NamedKey::PageDown),
            code: KeyCode::Unidentified,
            repeat: true,
            modifiers: Modifiers::NONE,
        });
        assert_eq!(runtime.dispatch_event(&repeated), EventStatus::Handled);
        assert!((offset.get() - 200.0).abs() < f32::EPSILON);
        runtime
            .layout(viewport(560.0, 100.0))
            .expect("code view relayout succeeds");
        assert_eq!(
            runtime.dispatch_event(&key_event(NamedKey::PageUp)),
            EventStatus::Handled
        );
        assert!((offset.get() - 100.0).abs() < f32::EPSILON);
        runtime
            .layout(viewport(560.0, 100.0))
            .expect("code view relayout succeeds");
        let _ = runtime.dispatch_event(&key_event(NamedKey::Home));
        runtime
            .layout(viewport(560.0, 100.0))
            .expect("code view relayout succeeds");
        // At the top there is nowhere left to page up.
        assert_eq!(
            runtime.dispatch_event(&key_event(NamedKey::PageUp)),
            EventStatus::Ignored
        );
    }

    #[test]
    fn wheel_scrolls_and_clamps_at_the_ends() {
        let view = CodeView::new(numbered_lines(100));
        let offset = view.offset();
        let (mut runtime, _) = painted(view, 560.0, 100.0);
        let down = InputEvent::Wheel(WheelEvent {
            position: Point::new(200.0, 50.0),
            delta: WheelDelta::Pixels(Point::new(0.0, -100_000.0)),
            modifiers: Modifiers::NONE,
        });
        assert_eq!(runtime.dispatch_event(&down), EventStatus::Handled);
        let max = 100.0 * DEFAULT_ROW_HEIGHT_COMPACT - 100.0;
        assert!((offset.get() - max).abs() < f32::EPSILON);
        runtime
            .layout(viewport(560.0, 100.0))
            .expect("code view relayout succeeds");
        let up = InputEvent::Wheel(WheelEvent {
            position: Point::new(200.0, 50.0),
            delta: WheelDelta::Pixels(Point::new(0.0, 100_000.0)),
            modifiers: Modifiers::NONE,
        });
        runtime.dispatch_event(&up);
        assert_eq!(offset.get(), 0.0);
    }

    #[test]
    fn virtualization_shapes_only_the_visible_window() {
        let view = CodeView::new(numbered_lines(1000)).with_language(CodeLanguage::Rust);
        let (_, list) = painted(view, 560.0, 100.0);
        let texts = painted_texts(&list);
        assert!(texts.len() <= 60, "only the visible window is shaped");
        assert!(!texts.iter().any(|text| text.contains("value_999")));
    }

    #[test]
    fn long_lines_clip_without_wrapping() {
        let long = "x".repeat(5000);
        let view = CodeView::new(long);
        let (_, list) = painted(view, 200.0, 100.0);
        // One number plus one token fragment; the row stays single-height.
        assert_eq!(painted_texts(&list).len(), 2);
    }

    #[test]
    fn accessibility_reports_the_selected_line() {
        let mut view = CodeView::new("a\nb").with_label("Source");
        view.set_selection(Some(1));
        let accessibility = view.accessibility();
        assert_eq!(accessibility.label.as_deref(), Some("Source"));
        assert_eq!(accessibility.value.as_deref(), Some("b"));
    }

    #[test]
    fn theme_compact_row_height_sets_the_laid_out_row_pitch() {
        let mut runtime = UiRuntime::with_environment(
            CodeView::new("a\nb\nc"),
            UiEnvironment::new(TallRows(LightTheme)),
        );
        runtime
            .layout(viewport(560.0, 280.0))
            .expect("code view layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("code view paint succeeds");
        // Adjacent lines sit one themed compact row height apart.
        let pitch = text_origin(&list, "b").y - text_origin(&list, "a").y;
        assert!((pitch - TallRows(LightTheme).row_height_compact()).abs() < f32::EPSILON);
    }

    fn focused_code(source: &str) -> (UiRuntime, CodeViewHandle) {
        let view = CodeView::new(source).with_language(CodeLanguage::Rust);
        let handle = view.handle();
        let (mut runtime, _) = painted(view, 560.0, 280.0);
        runtime
            .focus_widget(runtime.root())
            .expect("code view accepts focus");
        (runtime, handle)
    }

    #[test]
    fn typing_inserts_text_and_emits_source_changed() {
        let view = CodeView::new("let x = 1;").with_language(CodeLanguage::Rust);
        let handle = view.handle();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = view.source_changed().subscribe({
            let changes = Rc::clone(&changes);
            move |next| changes.borrow_mut().push(next.clone())
        });
        let (mut runtime, _) = painted(view, 560.0, 280.0);
        runtime
            .focus_widget(runtime.root())
            .expect("code view accepts focus");
        let _ = runtime.dispatch_event(&key_event(NamedKey::End));
        assert_eq!(
            runtime.dispatch_event(&InputEvent::TextInput(" // ok".into())),
            EventStatus::Handled
        );
        assert_eq!(handle.source(), "let x = 1; // ok");
        assert_eq!(
            changes.borrow().last().map(String::as_str),
            Some("let x = 1; // ok")
        );
    }

    #[test]
    fn enter_splits_line_with_auto_indent_and_backspace_merges() {
        let (mut runtime, handle) = focused_code("    let a = 1;");
        let _ = runtime.dispatch_event(&key_event(NamedKey::End));
        assert_eq!(
            runtime.dispatch_event(&key_event(NamedKey::Enter)),
            EventStatus::Handled
        );
        assert_eq!(
            runtime.dispatch_event(&InputEvent::TextInput("let b = 2;".into())),
            EventStatus::Handled
        );
        assert_eq!(handle.source(), "    let a = 1;\n    let b = 2;");

        // Move to start of the second line and delete the newline to merge back.
        for _ in 0..14 {
            let _ = runtime.dispatch_event(&key_event(NamedKey::ArrowLeft));
        }
        assert_eq!(
            runtime.dispatch_event(&key_event(NamedKey::Backspace)),
            EventStatus::Handled
        );
        assert_eq!(handle.source(), "    let a = 1;    let b = 2;");
    }

    #[test]
    fn delete_and_tab_edit_in_place() {
        let (mut runtime, handle) = focused_code("ab\ncd");
        let _ = runtime.dispatch_event(&key_event(NamedKey::Home));
        let _ = runtime.dispatch_event(&key_event(NamedKey::Tab));
        assert_eq!(handle.source(), "    ab\ncd");
        let _ = runtime.dispatch_event(&key_event(NamedKey::Delete));
        assert_eq!(handle.source(), "    b\ncd");
        let _ = runtime.dispatch_event(&key_event(NamedKey::ArrowRight));
        let _ = runtime.dispatch_event(&key_event(NamedKey::Delete));
        assert_eq!(handle.source(), "    bcd");
    }

    #[test]
    fn ctrl_v_pastes_multiline_text() {
        let view = CodeView::new("a");
        let handle = view.handle();
        let mut runtime = UiRuntime::new(view);
        let mut clipboard = SharedClipboard::default();
        clipboard.write_text("1\n2");
        runtime.set_clipboard(clipboard);
        runtime
            .layout(viewport(560.0, 280.0))
            .expect("code view layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("code view accepts focus");
        let _ = runtime.dispatch_event(&key_event(NamedKey::End));
        let paste = InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Character("v".into()),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::CONTROL,
        });
        assert_eq!(runtime.dispatch_event(&paste), EventStatus::Handled);
        assert_eq!(handle.source(), "a1\n2");
    }

    #[test]
    fn read_only_code_view_ignores_editing() {
        let view = CodeView::new("let x = 1;").with_editable(false);
        let handle = view.handle();
        let (mut runtime, _) = painted(view, 560.0, 280.0);
        runtime
            .focus_widget(runtime.root())
            .expect("code view accepts focus");
        assert_eq!(
            runtime.dispatch_event(&InputEvent::TextInput("x".into())),
            EventStatus::Ignored
        );
        assert_eq!(
            runtime.dispatch_event(&key_event(NamedKey::Enter)),
            EventStatus::Ignored
        );
        assert_eq!(handle.source(), "let x = 1;");
        runtime.settle_animations();
        assert!(runtime.next_frame_in().is_none());
    }

    #[test]
    fn focused_editable_caret_sleeps_between_blinks() {
        let view = CodeView::new("let x = 1;");
        let (mut runtime, _) = painted(view, 560.0, 280.0);
        assert!(runtime.next_frame_in().is_none());
        runtime
            .focus_widget(runtime.root())
            .expect("code view accepts focus");
        runtime.settle_animations();
        assert_eq!(runtime.next_frame_in(), Some(BLINK_INTERVAL));
    }
}
