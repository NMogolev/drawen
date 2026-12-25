//! A collapsible structured-data viewer (JSON / TOML / YAML trees) with search
//! filtering and one-shortcut path copying.

use std::collections::HashSet;

use drawen_core::{
    Color, Constraints, InputEvent, Key, Modifiers, NamedKey, Point, PointerButton, Rect, Size,
    WheelDelta,
};
use drawen_render::{FontFamily, PaintContext, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityRole, AccessibilityState, DssStyle, EventContext, EventPhase,
    EventStatus, LayoutContext, LayoutResult, Property, PropertyRegistration, Scrollbar,
    ScrollbarAxis, ScrollbarGeometry, ScrollbarMetrics, ScrollbarPress, Signal, StyleTarget,
    UiEnvironment, Widget,
};

use crate::icon::{IconName, paint_glyph};

const DEFAULT_WIDTH: f32 = 460.0;
const DEFAULT_HEIGHT: f32 = 300.0;
const INDENT_STEP: f32 = 16.0;
const CHEVRON_SIZE: f32 = 12.0;

/// A convenience alias for [`JsonView`] when displaying TOML, YAML, or custom
/// structured trees.
pub type StructuredTree = JsonView;

/// A format-agnostic structured data node rendered by [`JsonView`].
#[derive(Clone, Debug, PartialEq)]
pub enum StructuredValue {
    /// Null / empty value.
    Null,
    /// Boolean literal.
    Bool(bool),
    /// Numeric literal stored as its formatted text.
    Number(String),
    /// String value.
    String(String),
    /// Ordered sequence of child values.
    Array(Vec<StructuredValue>),
    /// Ordered key-value map.
    Object(Vec<(String, StructuredValue)>),
}

impl StructuredValue {
    /// Parses a JSON document into a [`StructuredValue`] without external crates.
    ///
    /// # Errors
    ///
    /// Returns a human-readable syntax error message if `input` is not valid JSON.
    pub fn parse_json(input: &str) -> Result<Self, String> {
        let mut parser = JsonParser::new(input);
        let value = parser.parse_value()?;
        parser.skip_ws();
        if parser.pos < parser.bytes.len() {
            return Err(format!(
                "unexpected trailing character at byte {}",
                parser.pos
            ));
        }
        Ok(value)
    }

    const fn is_container(&self) -> bool {
        matches!(self, Self::Array(_) | Self::Object(_))
    }
}

#[derive(Clone)]
struct FlatRow {
    path: String,
    depth: usize,
    key_label: Option<String>,
    value_label: String,
    kind: RowKind,
    expandable: bool,
    expanded: bool,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum RowKind {
    Container,
    String,
    Number,
    Bool,
    Null,
}

/// A collapsible viewer for structured data (JSON, TOML, YAML) with search
/// filtering and JSONPath-style path copying (`Ctrl/Cmd+C`).
///
/// Bind [`Self::query`] and [`Self::offset`] with `bind_layout`. Clicking a
/// chevron (or pressing `ArrowLeft`/`ArrowRight`/`Enter`) toggles a container,
/// and `Ctrl/Cmd+C` copies the selected node's path to the clipboard and emits
/// [`Self::path_copied`].
pub struct JsonView {
    root: StructuredValue,
    expanded: HashSet<String>,
    query: Property<String>,
    selected_path: Property<Option<String>>,
    offset: Property<f32>,
    rows: Vec<FlatRow>,
    selection_changed: Signal<Option<String>>,
    path_copied: Signal<String>,
    row_height: f32,
    viewport: Size,
    focused: bool,
    bar: Scrollbar,
    bar_metrics: Option<ScrollbarMetrics>,
    label: Option<String>,
}

impl JsonView {
    /// Creates a viewer over a [`StructuredValue`] with the root expanded.
    #[must_use]
    pub fn new(root: StructuredValue) -> Self {
        let mut expanded = HashSet::new();
        expanded.insert("$".to_string());
        let mut view = Self {
            root,
            expanded,
            query: Property::new(String::new()),
            selected_path: Property::new(None),
            offset: Property::normalized(0.0, normalize_offset),
            rows: Vec::new(),
            selection_changed: Signal::new(),
            path_copied: Signal::new(),
            row_height: 22.0,
            viewport: Size::ZERO,
            focused: false,
            bar: Scrollbar::new(),
            bar_metrics: None,
            label: None,
        };
        view.rebuild_rows();
        view
    }

    /// Parses `json` and creates a [`JsonView`].
    ///
    /// # Errors
    ///
    /// Returns a syntax error message if `json` is invalid.
    pub fn from_json(json: &str) -> Result<Self, String> {
        Ok(Self::new(StructuredValue::parse_json(json)?))
    }

    /// Sets an initial search query.
    #[must_use]
    pub fn with_query(mut self, query: impl Into<String>) -> Self {
        self.query.set(query.into());
        self.rebuild_rows();
        self
    }

    /// Sets an accessible label.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Replaces the root value. Call `UiRuntime::invalidate_layout` afterwards.
    pub fn set_value(&mut self, root: StructuredValue) {
        self.root = root;
        self.expanded.clear();
        self.expanded.insert("$".to_string());
        self.rebuild_rows();
    }

    /// Expands all container nodes in the tree.
    pub fn expand_all(&mut self) {
        collect_paths(&self.root, "$", &mut self.expanded);
        self.rebuild_rows();
    }

    /// Collapses every container except the root `$`.
    pub fn collapse_all(&mut self) {
        self.expanded.clear();
        self.expanded.insert("$".to_string());
        self.rebuild_rows();
    }

    /// Returns the shared search query property. Bind with `bind_layout`.
    pub fn query(&self) -> Property<String> {
        self.query.clone()
    }

    /// Returns the shared selected-path property.
    pub fn selected_path(&self) -> Property<Option<String>> {
        self.selected_path.clone()
    }

    /// Returns the shared scroll offset property. Bind with `bind_layout`.
    pub fn offset(&self) -> Property<f32> {
        self.offset.clone()
    }

    /// Returns the number of currently visible flattened rows.
    #[must_use]
    pub fn visible_row_count(&self) -> usize {
        self.rows.len()
    }

    /// Returns a signal emitted when the user selects a row.
    #[must_use]
    pub fn selection_changed(&self) -> Signal<Option<String>> {
        self.selection_changed.clone()
    }

    /// Returns a signal emitted when the user copies a node's path (`Ctrl/Cmd+C`).
    #[must_use]
    pub fn path_copied(&self) -> Signal<String> {
        self.path_copied.clone()
    }

    fn rebuild_rows(&mut self) {
        self.rows.clear();
        let query = self.query.get().trim().to_ascii_lowercase();
        flatten_node(
            &self.root,
            "$",
            None,
            0,
            &self.expanded,
            &query,
            &mut self.rows,
        );
    }

    #[allow(clippy::cast_precision_loss)]
    fn content_height(&self) -> f32 {
        self.rows.len() as f32 * self.row_height
    }

    fn max_scroll(&self) -> f32 {
        (self.content_height() - self.viewport.height()).max(0.0)
    }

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

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn row_at(&self, y: f32) -> Option<usize> {
        if y < 0.0 {
            return None;
        }
        let index = ((y + self.offset.get()) / self.row_height) as usize;
        (index < self.rows.len()).then_some(index)
    }

    fn select_index(&mut self, index: usize, context: &mut EventContext<'_>) {
        if let Some(row) = self.rows.get(index) {
            let path = Some(row.path.clone());
            if self.selected_path.set(path.clone()) {
                self.selection_changed.emit(&path);
            }
            context.request_redraw();
        }
    }

    fn toggle_path(&mut self, path: &str, context: &mut EventContext<'_>) {
        if self.expanded.contains(path) {
            self.expanded.remove(path);
        } else {
            self.expanded.insert(path.to_string());
        }
        self.rebuild_rows();
        context.request_layout();
    }

    fn selected_index(&self) -> Option<usize> {
        let sel = self.selected_path.get()?;
        self.rows.iter().position(|row| row.path == sel)
    }

    fn scroll_by(&mut self, delta: f32, context: &mut EventContext<'_>) -> EventStatus {
        let old = self.offset.get();
        let next = (old + delta).clamp(0.0, self.max_scroll());
        self.offset.set(next);
        if (next - old).abs() <= f32::EPSILON {
            return EventStatus::Ignored;
        }
        context.request_redraw();
        EventStatus::Handled
    }
}

impl Widget for JsonView {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.query);
        properties.paint(&self.selected_path);
        properties.paint(&self.offset);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("json-view")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let theme = context.environment().theme();
        self.bar_metrics = Some(ScrollbarMetrics::from_theme(theme));
        self.row_height = theme.row_height_compact();
        self.rebuild_rows();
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
        LayoutResult::new(self.viewport)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.paint_styled(context, environment, bounds, &DssStyle::default());
    }

    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        let theme = environment.theme();
        let accent = style.accent_or(theme.accent());
        let fg = style.foreground_or(theme.foreground());
        let radius = style.corner_radius_or(theme.corner_radius());
        let bg = style.background_or(theme.surface());
        if !crate::glass::try_paint_glass_panel(context, bounds, radius, bg, theme) {
            context.fill_rounded_rect(bounds, radius, bg);
        }
        context.stroke_rounded_rect(
            bounds,
            crate::glass::glass_corners(radius, theme),
            if self.focused { 1.5 } else { 1.0 },
            if self.focused { accent } else { theme.border() },
        );

        let mut font = environment.font_for(style);
        font.set_families([
            FontFamily::new("Consolas"),
            FontFamily::new("Menlo"),
            FontFamily::new("DejaVu Sans Mono"),
            FontFamily::new("monospace"),
        ]);
        let shaper = environment.text_shaper();
        let scroll = self.offset.get();
        let first = (scroll / self.row_height) as usize;
        let visible_count = (bounds.size.height() / self.row_height).ceil() as usize + 1;
        let last = (first + visible_count).min(self.rows.len());
        let selected = self.selected_path.get();

        context.with_clip(bounds, |context| {
            for (idx, row) in self
                .rows
                .iter()
                .enumerate()
                .skip(first)
                .take(last.saturating_sub(first))
            {
                let y = bounds.origin.y + idx as f32 * self.row_height - scroll;
                let row_rect = Rect::new(
                    Point::new(bounds.origin.x, y),
                    size(bounds.size.width(), self.row_height),
                );
                if selected.as_deref() == Some(row.path.as_str()) {
                    context.fill_rect(row_rect, theme.selection());
                }
                let mut x = bounds.origin.x + 8.0 + row.depth as f32 * INDENT_STEP;
                if row.expandable {
                    let chev = Rect::new(
                        Point::new(x, y + (self.row_height - CHEVRON_SIZE) / 2.0),
                        size(CHEVRON_SIZE, CHEVRON_SIZE),
                    );
                    let icon = if row.expanded {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    };
                    paint_glyph(context, icon, chev, 1.4, theme.muted_foreground());
                }
                x += CHEVRON_SIZE + 4.0;

                if let Some(key) = &row.key_label {
                    let key_text = format!("{key}: ");
                    let kl = shaper.layout(
                        &key_text,
                        &TextStyle::new_with_font(font.clone(), accent),
                        None,
                    );
                    let ty = y + (self.row_height - kl.size().height()) / 2.0;
                    context.draw_text(kl.clone(), Point::new(x, ty));
                    x += kl.size().width();
                }

                let val_color: Color = match row.kind {
                    RowKind::Container => theme.muted_foreground(),
                    RowKind::String => theme.success(),
                    RowKind::Number => theme.warning(),
                    RowKind::Bool => accent,
                    RowKind::Null => theme.danger(),
                };
                let vl = shaper.layout(
                    &row.value_label,
                    &TextStyle::new_with_font(font.clone(), val_color),
                    None,
                );
                let ty = y + (self.row_height - vl.size().height()) / 2.0;
                context.draw_text(vl, Point::new(x, ty));
                let _ = fg;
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

    #[allow(clippy::cast_precision_loss, clippy::too_many_lines)]
    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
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
                ScrollbarPress::Grab => context.capture_pointer(pointer.pointer_id),
                ScrollbarPress::Track { direction, .. } => {
                    self.bar.cancel();
                    self.scroll_by(direction * self.viewport.height(), context);
                }
            }
            context.stop_propagation();
            return EventStatus::Handled;
        }
        match event {
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                context.request_focus();
                let Some(index) = self.row_at(pointer.position.y) else {
                    return EventStatus::Ignored;
                };
                self.select_index(index, context);
                if let Some(row) = self.rows.get(index)
                    && row.expandable
                {
                    let chev_right = 8.0 + row.depth as f32 * INDENT_STEP + CHEVRON_SIZE + 8.0;
                    if pointer.position.x <= chev_right {
                        let path = row.path.clone();
                        self.toggle_path(&path, context);
                    }
                }
                EventStatus::Handled
            }
            InputEvent::PointerMove(pointer) => {
                if self.bar.dragging_pointer() == Some(pointer.pointer_id)
                    && let Some(geometry) = self.bar_geometry()
                    && let Some(offset) = self.bar.drag_offset(
                        pointer,
                        &geometry,
                        ScrollbarAxis::Vertical,
                        self.max_scroll(),
                    )
                {
                    return self.scroll_by(offset - self.offset.get(), context);
                }
                EventStatus::Ignored
            }
            InputEvent::PointerUp(pointer) | InputEvent::PointerCancel(pointer)
                if self.bar.dragging_pointer() == Some(pointer.pointer_id) =>
            {
                self.bar.release(pointer.pointer_id);
                context.release_pointer(pointer.pointer_id);
                EventStatus::Handled
            }
            InputEvent::Wheel(wheel) => {
                let delta = match wheel.delta {
                    WheelDelta::Pixels(d) => -d.y,
                    WheelDelta::Lines(d) => -d.y * self.row_height * 3.0,
                };
                let status = self.scroll_by(delta, context);
                if status == EventStatus::Handled {
                    context.stop_propagation();
                }
                status
            }
            InputEvent::KeyDown(key) => {
                let command = key.modifiers.contains(Modifiers::CONTROL)
                    || key.modifiers.contains(Modifiers::META);
                if let Key::Character(ch) = &key.key
                    && command
                    && ch.eq_ignore_ascii_case("c")
                {
                    if let Some(path) = self.selected_path.get() {
                        context.write_clipboard(&path);
                        self.path_copied.emit(&path);
                    }
                    return EventStatus::Handled;
                }
                if self.rows.is_empty() {
                    return EventStatus::Ignored;
                }
                let cur = self.selected_index().unwrap_or(0);
                match key.key {
                    Key::Named(NamedKey::ArrowDown) => {
                        self.select_index((cur + 1).min(self.rows.len() - 1), context);
                        EventStatus::Handled
                    }
                    Key::Named(NamedKey::ArrowUp) => {
                        self.select_index(cur.saturating_sub(1), context);
                        EventStatus::Handled
                    }
                    Key::Named(NamedKey::Enter | NamedKey::ArrowRight | NamedKey::ArrowLeft) => {
                        if let Some(row) = self.rows.get(cur)
                            && row.expandable
                        {
                            let path = row.path.clone();
                            self.toggle_path(&path, context);
                        }
                        EventStatus::Handled
                    }
                    _ => EventStatus::Ignored,
                }
            }
            InputEvent::FocusChanged(focus) => {
                self.focused = focus.focused == Some(context.current_target());
                context.request_redraw();
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn accessibility(&self) -> Accessibility {
        let value = self
            .selected_path
            .get()
            .unwrap_or_else(|| format!("{} nodes", self.rows.len()));
        let accessibility = Accessibility::new(AccessibilityRole::List)
            .with_value(value)
            .with_states(AccessibilityState::FOCUSABLE);
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility.with_label("Structured tree"),
        }
    }
}

fn collect_paths(node: &StructuredValue, path: &str, out: &mut HashSet<String>) {
    if node.is_container() {
        out.insert(path.to_string());
    }
    match node {
        StructuredValue::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                collect_paths(item, &format!("{path}[{i}]"), out);
            }
        }
        StructuredValue::Object(entries) => {
            for (key, value) in entries {
                collect_paths(value, &format!("{path}.{key}"), out);
            }
        }
        _ => {}
    }
}

fn subtree_matches(node: &StructuredValue, path: &str, key: Option<&str>, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    if path.to_ascii_lowercase().contains(query) {
        return true;
    }
    if key.is_some_and(|k| k.to_ascii_lowercase().contains(query)) {
        return true;
    }
    match node {
        StructuredValue::Null => "null".contains(query),
        StructuredValue::Bool(b) => (if *b { "true" } else { "false" }).contains(query),
        StructuredValue::Number(n) => n.to_ascii_lowercase().contains(query),
        StructuredValue::String(s) => s.to_ascii_lowercase().contains(query),
        StructuredValue::Array(items) => items
            .iter()
            .enumerate()
            .any(|(i, item)| subtree_matches(item, &format!("{path}[{i}]"), None, query)),
        StructuredValue::Object(entries) => entries
            .iter()
            .any(|(k, v)| subtree_matches(v, &format!("{path}.{k}"), Some(k), query)),
    }
}

fn flatten_node(
    node: &StructuredValue,
    path: &str,
    key_label: Option<String>,
    depth: usize,
    expanded: &HashSet<String>,
    query: &str,
    out: &mut Vec<FlatRow>,
) {
    if !subtree_matches(node, path, key_label.as_deref(), query) {
        return;
    }
    let is_expanded = !query.is_empty() || expanded.contains(path);
    let (value_label, kind, expandable) = match node {
        StructuredValue::Null => ("null".to_string(), RowKind::Null, false),
        StructuredValue::Bool(b) => (b.to_string(), RowKind::Bool, false),
        StructuredValue::Number(n) => (n.clone(), RowKind::Number, false),
        StructuredValue::String(s) => (format!("\"{s}\""), RowKind::String, false),
        StructuredValue::Array(items) => (
            format!("[{}]", items.len()),
            RowKind::Container,
            !items.is_empty(),
        ),
        StructuredValue::Object(entries) => (
            format!("{{{}}}", entries.len()),
            RowKind::Container,
            !entries.is_empty(),
        ),
    };
    out.push(FlatRow {
        path: path.to_string(),
        depth,
        key_label,
        value_label,
        kind,
        expandable,
        expanded: is_expanded,
    });
    if !is_expanded {
        return;
    }
    match node {
        StructuredValue::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                flatten_node(
                    item,
                    &format!("{path}[{i}]"),
                    Some(format!("[{i}]")),
                    depth + 1,
                    expanded,
                    query,
                    out,
                );
            }
        }
        StructuredValue::Object(entries) => {
            for (k, v) in entries {
                flatten_node(
                    v,
                    &format!("{path}.{k}"),
                    Some(k.clone()),
                    depth + 1,
                    expanded,
                    query,
                    out,
                );
            }
        }
        _ => {}
    }
}

fn normalize_offset(offset: f32) -> f32 {
    if offset.is_finite() {
        offset.max(0.0)
    } else {
        0.0
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0)).expect("json view sizes are non-negative and finite")
}

// ---------------------------------------------------------------------------
// Minimal zero-dependency RFC 8259 JSON parser
// ---------------------------------------------------------------------------

struct JsonParser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Result<StructuredValue, String> {
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(),
            Some(b'[') => self.parse_array(),
            Some(b'"') => self.parse_string().map(StructuredValue::String),
            Some(b't') => self
                .expect_lit("true")
                .map(|()| StructuredValue::Bool(true)),
            Some(b'f') => self
                .expect_lit("false")
                .map(|()| StructuredValue::Bool(false)),
            Some(b'n') => self.expect_lit("null").map(|()| StructuredValue::Null),
            Some(b'-' | b'0'..=b'9') => Ok(self.parse_number()),
            Some(other) => Err(format!(
                "unexpected byte '{}' at {}",
                other as char, self.pos
            )),
            None => Err("unexpected end of JSON input".to_string()),
        }
    }

    fn expect_lit(&mut self, lit: &str) -> Result<(), String> {
        if self.src[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(())
        } else {
            Err(format!("expected '{lit}' at byte {}", self.pos))
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err(format!("expected '\"' at byte {}", self.pos));
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self.bytes.get(self.pos).ok_or("unterminated escape")?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'u' => {
                        let hex = self
                            .src
                            .get(self.pos..self.pos + 4)
                            .ok_or("truncated \\u escape")?;
                        let code =
                            u32::from_str_radix(hex, 16).map_err(|_| "invalid \\u hex escape")?;
                        if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                        }
                        self.pos += 4;
                    }
                    other => return Err(format!("invalid escape '\\{}'", other as char)),
                }
                continue;
            }
            let ch = self.src[self.pos..].chars().next().ok_or("invalid UTF-8")?;
            out.push(ch);
            self.pos += ch.len_utf8();
        }
        Err("unterminated string".to_string())
    }

    fn parse_number(&mut self) -> StructuredValue {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.pos += 1;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        if self.peek().is_some_and(|b| b == b'e' || b == b'E') {
            self.pos += 1;
            if self.peek().is_some_and(|b| b == b'+' || b == b'-') {
                self.pos += 1;
            }
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        StructuredValue::Number(self.src[start..self.pos].to_string())
    }

    fn parse_array(&mut self) -> Result<StructuredValue, String> {
        self.pos += 1; // '['
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(StructuredValue::Array(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(StructuredValue::Array(items));
                }
                _ => return Err(format!("expected ',' or ']' at byte {}", self.pos)),
            }
        }
    }

    fn parse_object(&mut self) -> Result<StructuredValue, String> {
        self.pos += 1; // '{'
        self.skip_ws();
        let mut entries = Vec::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(StructuredValue::Object(entries));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(format!("expected ':' at byte {}", self.pos));
            }
            self.pos += 1;
            let value = self.parse_value()?;
            entries.push((key, value));
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(StructuredValue::Object(entries));
                }
                _ => return Err(format!("expected ',' or '}}' at byte {}", self.pos)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use drawen_core::{Clipboard, KeyCode};
    use drawen_ui::UiRuntime;

    use super::*;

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

    #[test]
    fn parses_json_filters_by_query_and_copies_selected_path() {
        let json = r#"{"user":{"name":"Alice","roles":["admin","editor"]},"active":true}"#;
        let view = JsonView::from_json(json).expect("valid json");
        let query = view.query();
        let copied = Rc::new(RefCell::new(Vec::new()));
        let _sub = view.path_copied().subscribe({
            let copied = Rc::clone(&copied);
            move |p| copied.borrow_mut().push(p.clone())
        });

        let mut runtime = UiRuntime::new(view);
        let mut clipboard = SharedClipboard::default();
        runtime.set_clipboard(clipboard.clone());
        runtime
            .layout(Constraints::tight(size(400.0, 200.0)).unwrap())
            .expect("layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("json view accepts focus");

        // Filtering by "editor" automatically expands ancestors to show $.user.roles[1].
        query.set("editor".to_string());
        runtime.invalidate_layout();
        runtime
            .layout(Constraints::tight(size(400.0, 200.0)).unwrap())
            .expect("relayout succeeds");
        assert_eq!(
            runtime
                .widget_as::<JsonView>(runtime.root())
                .unwrap()
                .visible_row_count(),
            4
        );

        // Move selection down to the leaf row and copy its path with Ctrl+C.
        for _ in 0..3 {
            let _ = runtime.dispatch_event(&InputEvent::KeyDown(drawen_core::KeyEvent {
                key: Key::Named(NamedKey::ArrowDown),
                code: KeyCode::Unidentified,
                repeat: false,
                modifiers: Modifiers::NONE,
            }));
        }
        let copy = InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Character("c".into()),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::CONTROL,
        });
        assert_eq!(runtime.dispatch_event(&copy), EventStatus::Handled);
        assert_eq!(clipboard.read_text().as_deref(), Some("$.user.roles[1]"));
        assert_eq!(*copied.borrow(), vec!["$.user.roles[1]".to_string()]);
    }
}
