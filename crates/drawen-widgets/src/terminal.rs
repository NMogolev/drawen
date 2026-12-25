//! A virtualized terminal cell-grid surface with scrollback, styled cells,
//! blinking cursor, and input/resize intent signals — with no embedded process
//! or PTY inside the widget.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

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

const DEFAULT_WIDTH: f32 = 640.0;
const DEFAULT_HEIGHT: f32 = 320.0;
const DEFAULT_COLS: usize = 80;
const DEFAULT_ROWS: usize = 24;
const DEFAULT_SCROLLBACK: usize = 1000;
const BLINK_INTERVAL: Duration = Duration::from_millis(530);

/// A convenience alias for [`Terminal`].
pub type PtyView = Terminal;

/// One character cell inside a [`Terminal`] buffer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TerminalCell {
    /// Displayed Unicode scalar (space for empty).
    pub ch: char,
    /// Optional foreground color override (defaults to theme foreground).
    pub fg: Option<Color>,
    /// Optional background color override.
    pub bg: Option<Color>,
    /// Draws the cell with swapped foreground/background colors.
    pub inverse: bool,
    /// Draws an underline beneath the glyph.
    pub underline: bool,
}

impl Default for TerminalCell {
    fn default() -> Self {
        Self {
            ch: ' ',
            fg: None,
            bg: None,
            inverse: false,
            underline: false,
        }
    }
}

impl TerminalCell {
    /// Creates a plain cell containing `ch`.
    #[must_use]
    pub const fn new(ch: char) -> Self {
        Self {
            ch,
            fg: None,
            bg: None,
            inverse: false,
            underline: false,
        }
    }

    /// Sets an explicit foreground color.
    #[must_use]
    pub const fn with_fg(mut self, color: Color) -> Self {
        self.fg = Some(color);
        self
    }

    /// Sets an explicit background color.
    #[must_use]
    pub const fn with_bg(mut self, color: Color) -> Self {
        self.bg = Some(color);
        self
    }
}

struct TerminalState {
    cols: usize,
    rows: usize,
    scrollback_limit: usize,
    scrollback: VecDeque<Vec<TerminalCell>>,
    screen: Vec<Vec<TerminalCell>>,
    cursor_col: usize,
    cursor_row: usize,
    cursor_visible: bool,
    current_fg: Option<Color>,
    current_bg: Option<Color>,
}

impl TerminalState {
    fn new(cols: usize, rows: usize, scrollback_limit: usize) -> Self {
        let cols = cols.max(1);
        let rows = rows.max(1);
        Self {
            cols,
            rows,
            scrollback_limit,
            scrollback: VecDeque::new(),
            screen: vec![vec![TerminalCell::default(); cols]; rows],
            cursor_col: 0,
            cursor_row: 0,
            cursor_visible: true,
            current_fg: None,
            current_bg: None,
        }
    }

    fn total_lines(&self) -> usize {
        self.scrollback.len() + self.screen.len()
    }

    fn line_at(&self, index: usize) -> Option<&[TerminalCell]> {
        let sb = self.scrollback.len();
        if index < sb {
            self.scrollback.get(index).map(Vec::as_slice)
        } else {
            self.screen.get(index - sb).map(Vec::as_slice)
        }
    }

    fn scroll_up_one(&mut self) {
        if !self.screen.is_empty() {
            let top = self.screen.remove(0);
            if self.scrollback_limit > 0 {
                if self.scrollback.len() >= self.scrollback_limit {
                    self.scrollback.pop_front();
                }
                self.scrollback.push_back(top);
            }
            self.screen.push(vec![TerminalCell::default(); self.cols]);
        }
    }

    fn newline(&mut self) {
        self.cursor_col = 0;
        if self.cursor_row + 1 < self.rows {
            self.cursor_row += 1;
        } else {
            self.scroll_up_one();
        }
    }

    fn write_str(&mut self, text: &str) {
        for ch in text.chars() {
            match ch {
                '\n' => self.newline(),
                '\r' => self.cursor_col = 0,
                '\u{0008}' => {
                    self.cursor_col = self.cursor_col.saturating_sub(1);
                }
                '\t' => {
                    let next = ((self.cursor_col / 8) + 1) * 8;
                    self.cursor_col = next.min(self.cols - 1);
                }
                c if c.is_control() => {}
                c => {
                    if self.cursor_col >= self.cols {
                        self.newline();
                    }
                    self.screen[self.cursor_row][self.cursor_col] = TerminalCell {
                        ch: c,
                        fg: self.current_fg,
                        bg: self.current_bg,
                        inverse: false,
                        underline: false,
                    };
                    self.cursor_col += 1;
                }
            }
        }
    }

    fn clear(&mut self) {
        for row in &mut self.screen {
            row.fill(TerminalCell::default());
        }
        self.cursor_col = 0;
        self.cursor_row = 0;
    }

    fn resize(&mut self, cols: usize, rows: usize) {
        let cols = cols.max(1);
        let rows = rows.max(1);
        if cols == self.cols && rows == self.rows {
            return;
        }
        for row in &mut self.screen {
            row.resize(cols, TerminalCell::default());
        }
        self.screen
            .resize_with(rows, || vec![TerminalCell::default(); cols]);
        self.cols = cols;
        self.rows = rows;
        self.cursor_col = self.cursor_col.min(cols - 1);
        self.cursor_row = self.cursor_row.min(rows - 1);
    }
}

/// A UI-thread handle for feeding terminal cells and text into a retained [`Terminal`].
///
/// Write through the handle and call `UiRuntime::invalidate_paint`.
#[derive(Clone)]
pub struct TerminalHandle {
    state: Rc<RefCell<TerminalState>>,
}

impl TerminalHandle {
    /// Writes plain UTF-8 output at the current cursor, honoring `\n`, `\r`, `\t`, and `\x08`.
    pub fn write_str(&self, text: &str) {
        self.state.borrow_mut().write_str(text);
    }

    /// Sets the active foreground/background pen colors for subsequent [`Self::write_str`] calls.
    pub fn set_pen(&self, fg: Option<Color>, bg: Option<Color>) {
        let mut state = self.state.borrow_mut();
        state.current_fg = fg;
        state.current_bg = bg;
    }

    /// Writes a single styled cell at `(col, row)` in the active screen buffer.
    pub fn put_cell(&self, col: usize, row: usize, cell: TerminalCell) {
        let mut state = self.state.borrow_mut();
        if row < state.rows && col < state.cols {
            state.screen[row][col] = cell;
        }
    }

    /// Moves the cursor to `(col, row)` clamped to the active screen bounds.
    pub fn set_cursor(&self, col: usize, row: usize) {
        let mut state = self.state.borrow_mut();
        state.cursor_col = col.min(state.cols.saturating_sub(1));
        state.cursor_row = row.min(state.rows.saturating_sub(1));
    }

    /// Shows or hides the block cursor.
    pub fn set_cursor_visible(&self, visible: bool) {
        self.state.borrow_mut().cursor_visible = visible;
    }

    /// Clears the active screen and moves the cursor to `(0, 0)`.
    pub fn clear(&self) {
        self.state.borrow_mut().clear();
    }

    /// Returns the current grid dimensions `(cols, rows)`.
    #[must_use]
    pub fn dimensions(&self) -> (usize, usize) {
        let state = self.state.borrow();
        (state.cols, state.rows)
    }

    /// Returns the current cursor `(col, row)` in screen coordinates.
    #[must_use]
    pub fn cursor(&self) -> (usize, usize) {
        let state = self.state.borrow();
        (state.cursor_col, state.cursor_row)
    }

    /// Returns the total line count (`scrollback + screen`).
    #[must_use]
    pub fn total_lines(&self) -> usize {
        self.state.borrow().total_lines()
    }

    /// Reads the text of a screen row (trimmed of trailing spaces).
    #[must_use]
    pub fn screen_line(&self, row: usize) -> String {
        let state = self.state.borrow();
        state.screen.get(row).map_or_else(String::new, |cells| {
            cells
                .iter()
                .map(|c| c.ch)
                .collect::<String>()
                .trim_end()
                .to_string()
        })
    }
}

/// A virtualized terminal cell-grid surface with no embedded child process.
///
/// The application owns any PTY or worker process: feed output into
/// [`TerminalHandle`] on the UI thread, subscribe to [`Self::input`] for user
/// keystrokes/paste (formatted as standard terminal sequences), and subscribe
/// to [`Self::resized`] for `(cols, rows)` grid dimension changes.
pub struct Terminal {
    state: Rc<RefCell<TerminalState>>,
    offset: Property<f32>,
    input: Signal<String>,
    resized: Signal<(usize, usize)>,
    cell_width: f32,
    cell_height: f32,
    viewport: Size,
    focused: bool,
    blink_elapsed: Duration,
    blink_enabled: bool,
    bar: Scrollbar,
    bar_metrics: Option<ScrollbarMetrics>,
    label: Option<String>,
}

impl Terminal {
    /// Creates an 80×24 terminal surface with a 1,000-line scrollback buffer.
    #[must_use]
    pub fn new() -> Self {
        Self::with_grid(DEFAULT_COLS, DEFAULT_ROWS)
    }

    /// Creates a terminal surface initialized to `cols × rows`.
    #[must_use]
    pub fn with_grid(cols: usize, rows: usize) -> Self {
        Self {
            state: Rc::new(RefCell::new(TerminalState::new(
                cols,
                rows,
                DEFAULT_SCROLLBACK,
            ))),
            offset: Property::normalized(0.0, normalize_offset),
            input: Signal::new(),
            resized: Signal::new(),
            cell_width: 8.0,
            cell_height: 18.0,
            viewport: Size::ZERO,
            focused: false,
            blink_elapsed: Duration::ZERO,
            blink_enabled: true,
            bar: Scrollbar::new(),
            bar_metrics: None,
            label: None,
        }
    }

    /// Sets the maximum number of retained scrollback lines.
    #[must_use]
    pub fn with_scrollback_limit(self, lines: usize) -> Self {
        self.state.borrow_mut().scrollback_limit = lines;
        self
    }

    /// Sets an accessible label.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns a cloneable UI-thread handle for writing cells and text.
    #[must_use]
    pub fn handle(&self) -> TerminalHandle {
        TerminalHandle {
            state: Rc::clone(&self.state),
        }
    }

    /// Returns the shared vertical scroll offset property. Bind with `bind_layout`.
    pub fn offset(&self) -> Property<f32> {
        self.offset.clone()
    }

    /// Returns a signal emitted with terminal byte/text sequences produced by user input.
    #[must_use]
    pub fn input(&self) -> Signal<String> {
        self.input.clone()
    }

    /// Returns a signal emitted with `(cols, rows)` whenever the viewport changes grid size.
    #[must_use]
    pub fn resized(&self) -> Signal<(usize, usize)> {
        self.resized.clone()
    }

    fn cursor_visible_now(&self) -> bool {
        if !self.blink_enabled {
            return true;
        }
        (self.blink_elapsed.as_millis() / BLINK_INTERVAL.as_millis()).is_multiple_of(2)
    }

    #[allow(clippy::cast_precision_loss)]
    fn content_height(&self) -> f32 {
        self.state.borrow().total_lines() as f32 * self.cell_height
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

impl Default for Terminal {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for Terminal {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.paint(&self.offset);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("terminal")
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        let environment = context.environment();
        let theme = environment.theme();
        self.bar_metrics = Some(ScrollbarMetrics::from_theme(theme));
        self.blink_enabled = environment.animations_enabled();

        let mut font = environment.font_for(&style);
        font.set_families([
            FontFamily::new("Consolas"),
            FontFamily::new("Menlo"),
            FontFamily::new("DejaVu Sans Mono"),
            FontFamily::new("monospace"),
        ]);
        let sample = environment.text_shaper().layout(
            "M",
            &TextStyle::new_with_font(font, theme.foreground()),
            None,
        );
        self.cell_width = sample.size().width().max(6.0);
        self.cell_height = (sample.size().height() + 4.0).max(14.0);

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

        let cols = ((self.viewport.width() - 12.0).max(self.cell_width) / self.cell_width) as usize;
        let rows =
            ((self.viewport.height() - 8.0).max(self.cell_height) / self.cell_height) as usize;
        let old = self.handle().dimensions();
        if old != (cols.max(1), rows.max(1)) {
            self.state.borrow_mut().resize(cols.max(1), rows.max(1));
            self.resized.emit(&(cols.max(1), rows.max(1)));
        }
        self.offset.set(self.offset.get().min(self.max_scroll()));
        LayoutResult::new(self.viewport)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.paint_styled(context, environment, bounds, &DssStyle::default());
    }

    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::too_many_lines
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
        let default_fg = style.foreground_or(theme.foreground());
        let surface_bg = style.background_or(theme.background());
        let radius = style.corner_radius_or(theme.corner_radius());
        if !crate::glass::try_paint_glass_panel(context, bounds, radius, surface_bg, theme) {
            context.fill_rounded_rect(bounds, radius, surface_bg);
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
        let state = self.state.borrow();
        let scroll = self.offset.get();
        let total = state.total_lines();
        let first = (scroll / self.cell_height) as usize;
        let visible_rows = (bounds.size.height() / self.cell_height).ceil() as usize + 1;
        let last = (first + visible_rows).min(total);
        let pad_x = 6.0;
        let pad_y = 4.0;
        let cursor_line = state.scrollback.len() + state.cursor_row;

        context.with_clip(bounds, |context| {
            for line_idx in first..last {
                let Some(cells) = state.line_at(line_idx) else {
                    continue;
                };
                let y = bounds.origin.y + pad_y + line_idx as f32 * self.cell_height - scroll;

                // Paint cell backgrounds & underlines.
                for (col, cell) in cells.iter().enumerate() {
                    let x = bounds.origin.x + pad_x + col as f32 * self.cell_width;
                    let cell_bg = if cell.inverse {
                        Some(cell.fg.unwrap_or(default_fg))
                    } else {
                        cell.bg
                    };
                    if let Some(bg) = cell_bg {
                        context.fill_rect(
                            Rect::new(Point::new(x, y), size(self.cell_width, self.cell_height)),
                            bg,
                        );
                    }
                    if cell.underline {
                        context.fill_rect(
                            Rect::new(
                                Point::new(x, y + self.cell_height - 1.5),
                                size(self.cell_width, 1.0),
                            ),
                            cell.fg.unwrap_or(default_fg),
                        );
                    }
                }

                // Batch adjacent characters sharing the same foreground color.
                let mut col = 0;
                while col < cells.len() {
                    if cells[col].ch == ' ' {
                        col += 1;
                        continue;
                    }
                    let start = col;
                    let fg = if cells[col].inverse {
                        cells[col].bg.unwrap_or(surface_bg)
                    } else {
                        cells[col].fg.unwrap_or(default_fg)
                    };
                    let mut run = String::new();
                    while col < cells.len() {
                        let c = cells[col];
                        let next_fg = if c.inverse {
                            c.bg.unwrap_or(surface_bg)
                        } else {
                            c.fg.unwrap_or(default_fg)
                        };
                        if next_fg != fg {
                            break;
                        }
                        run.push(c.ch);
                        col += 1;
                    }
                    let trimmed = run.trim_end();
                    if !trimmed.is_empty() {
                        let layout = shaper.layout(
                            trimmed,
                            &TextStyle::new_with_font(font.clone(), fg),
                            None,
                        );
                        context.draw_text(
                            layout,
                            Point::new(
                                bounds.origin.x + pad_x + start as f32 * self.cell_width,
                                y + 2.0,
                            ),
                        );
                    }
                }

                // Cursor block.
                if line_idx == cursor_line
                    && state.cursor_visible
                    && self.focused
                    && self.cursor_visible_now()
                {
                    let cx = bounds.origin.x + pad_x + state.cursor_col as f32 * self.cell_width;
                    context.fill_rect(
                        Rect::new(Point::new(cx, y), size(self.cell_width, self.cell_height)),
                        accent.with_alpha(0.70),
                    );
                }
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

    #[allow(clippy::too_many_lines)]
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
                self.blink_elapsed = Duration::ZERO;
                context.request_redraw();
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
                    WheelDelta::Lines(d) => -d.y * self.cell_height * 3.0,
                };
                let status = self.scroll_by(delta, context);
                if status == EventStatus::Handled {
                    context.stop_propagation();
                }
                status
            }
            InputEvent::TextInput(text) => {
                if !text.is_empty() {
                    self.blink_elapsed = Duration::ZERO;
                    self.input.emit(text);
                }
                EventStatus::Handled
            }
            InputEvent::KeyDown(key) => {
                let ctrl = key.modifiers.contains(Modifiers::CONTROL);
                if ctrl
                    && let Key::Character(ch) = &key.key
                    && let Some(c) = ch.chars().next()
                {
                    if c.eq_ignore_ascii_case(&'v') && key.modifiers.contains(Modifiers::SHIFT) {
                        if let Some(pasted) = context.read_clipboard() {
                            self.input.emit(&pasted);
                        }
                        return EventStatus::Handled;
                    }
                    let lower = c.to_ascii_lowercase();
                    if lower.is_ascii_lowercase() {
                        let code = (lower as u8 - b'a' + 1) as char;
                        self.input.emit(&code.to_string());
                        return EventStatus::Handled;
                    }
                }
                let seq: Option<&'static str> = match key.key {
                    Key::Named(NamedKey::Enter) => Some("\r"),
                    Key::Named(NamedKey::Backspace) => Some("\x7f"),
                    Key::Named(NamedKey::Tab) => Some("\t"),
                    Key::Named(NamedKey::Escape) => Some("\x1b"),
                    Key::Named(NamedKey::ArrowUp) => Some("\x1b[A"),
                    Key::Named(NamedKey::ArrowDown) => Some("\x1b[B"),
                    Key::Named(NamedKey::ArrowRight) => Some("\x1b[C"),
                    Key::Named(NamedKey::ArrowLeft) => Some("\x1b[D"),
                    Key::Named(NamedKey::Home) => Some("\x1b[H"),
                    Key::Named(NamedKey::End) => Some("\x1b[F"),
                    Key::Named(NamedKey::Delete) => Some("\x1b[3~"),
                    _ => None,
                };
                if let Some(s) = seq {
                    self.blink_elapsed = Duration::ZERO;
                    self.input.emit(&s.to_string());
                    return EventStatus::Handled;
                }
                EventStatus::Ignored
            }
            InputEvent::FocusChanged(focus) => {
                self.focused = focus.focused == Some(context.current_target());
                if self.focused {
                    self.blink_elapsed = Duration::ZERO;
                }
                context.request_redraw();
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn advance_animation(&mut self, delta: Duration, settle: bool) -> bool {
        if !settle && self.focused && self.blink_enabled {
            let before = self.cursor_visible_now();
            self.blink_elapsed = self.blink_elapsed.saturating_add(delta);
            return before != self.cursor_visible_now();
        }
        false
    }

    fn is_animating(&self) -> bool {
        self.focused && self.blink_enabled
    }

    fn next_animation_change_in(&self) -> Option<Duration> {
        if !self.is_animating() {
            return None;
        }
        let interval = BLINK_INTERVAL.as_millis();
        let wait = interval - self.blink_elapsed.as_millis() % interval;
        Some(Duration::from_millis(u64::try_from(wait).unwrap_or(0)))
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn accessibility(&self) -> Accessibility {
        let (cols, rows) = self.handle().dimensions();
        let accessibility = Accessibility::new(AccessibilityRole::TextField)
            .with_value(format!("{cols}x{rows}"))
            .with_states(AccessibilityState::FOCUSABLE);
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility.with_label("Terminal"),
        }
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
    Size::new(width.max(0.0), height.max(0.0)).expect("terminal sizes are non-negative and finite")
}

#[cfg(test)]
mod tests {
    use drawen_core::KeyCode;
    use drawen_ui::UiRuntime;

    use super::*;

    #[test]
    fn handle_writes_lines_into_scrollback_and_emits_input_sequences() {
        let term = Terminal::with_grid(20, 3);
        let handle = term.handle();
        let inputs = Rc::new(RefCell::new(Vec::new()));
        let _sub = term.input().subscribe({
            let inputs = Rc::clone(&inputs);
            move |seq| inputs.borrow_mut().push(seq.clone())
        });

        handle.write_str("one\ntwo\nthree\nfour");
        assert_eq!(handle.total_lines(), 4);
        assert_eq!(handle.screen_line(2), "four");

        let mut runtime = UiRuntime::new(term);
        runtime
            .layout(Constraints::tight(size(400.0, 200.0)).unwrap())
            .expect("layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("terminal accepts focus");

        let _ = runtime.dispatch_event(&InputEvent::TextInput("ls".into()));
        let _ = runtime.dispatch_event(&InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(NamedKey::Enter),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        }));
        let _ = runtime.dispatch_event(&InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Character("c".into()),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::CONTROL,
        }));
        assert_eq!(
            *inputs.borrow(),
            vec!["ls".to_string(), "\r".to_string(), "\x03".to_string()]
        );
    }

    #[test]
    fn focused_terminal_cursor_sleeps_between_blinks() {
        let mut runtime = UiRuntime::new(Terminal::new());
        runtime
            .layout(Constraints::tight(size(400.0, 200.0)).unwrap())
            .expect("layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("terminal accepts focus");
        runtime.settle_animations();
        assert_eq!(runtime.next_frame_in(), Some(BLINK_INTERVAL));
    }
}
