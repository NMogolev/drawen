use std::time::{Duration, Instant};

use drawen_core::{
    Color, Constraints, FocusChanged, InputEvent, Insets, Key, Modifiers, NamedKey, Point,
    PointerButton, PointerEvent, Rect, Size, TextPreedit, WheelDelta, WheelEvent,
};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, DssStyle, EventContext, EventPhase, EventStatus, FocusStyle, LayoutContext,
    LayoutResult, Property, PropertyRegistration, PseudoClass, Scrollbar, ScrollbarAxis,
    ScrollbarGeometry, ScrollbarMetrics, ScrollbarPress, Signal, StyleTarget, UiEnvironment,
    Widget,
};

use crate::text_editor::{TextEditor, normalize};

const DEFAULT_WIDTH: f32 = 240.0;
const DEFAULT_HEIGHT: f32 = 120.0;
const HORIZONTAL_PADDING: f32 = 8.0;
const VERTICAL_PADDING: f32 = 6.0;
const BORDER_WIDTH: f32 = 1.0;
const DOUBLE_CLICK_INTERVAL: Duration = Duration::from_millis(400);
const SCROLLBAR_WIDTH: f32 = 10.0;
const SCROLLBAR_MIN_THUMB: f32 = 24.0;
const AUTOSCROLL_MIN_SPEED: f32 = 40.0;
const AUTOSCROLL_MAX_SPEED: f32 = 600.0;
const BLINK_INTERVAL: Duration = Duration::from_millis(530);

/// A multi-line editable text control.
///
/// The editor wraps at the control's width, scrolls vertically to keep the
/// caret visible, and shares the grapheme-aware selection, clipboard, undo, and
/// input-method behavior of [`crate::TextField`]. Overflowing text shows a
/// draggable scrollbar; the wheel, PageUp/PageDown, and dragging a selection
/// past the viewport edge all scroll the content. Double-click selects a word,
/// triple-click selects a line, and the caret blinks while focused.
///
/// Give the editor a bounded parent: it grows with its content up to the
/// offered maximum height and scrolls internally beyond it. An unbounded
/// parent (a `Column` measuring children naturally) receives the default
/// viewport height and the text scrolls inside it instead of stretching the
/// editor to the whole document.
///
/// The text is a [`Property`]: bind application state to it with
/// `runtime.bind_layout(&edit.text(), &state.text)`, or keep state and editor
/// equal in both directions with `runtime.bind_two_way_layout(&edit.text(),
/// &state.text)` so user edits flow back into state. Text changes the control's
/// height, so use the layout forms. A binding copy replaces the text and resets
/// the caret and undo history; user edits keep the caret and update the
/// property, and the two-way cycle deduplicates the equal copy back, so the
/// caret survives. Line breaks are preserved (CRLF is normalized to LF). Read
/// the scalar with `edit.text().get()`.
///
/// A [`Self::placeholder`] hint paints in muted colors while the value is
/// empty. [`Self::read_only`] keeps the editor focusable, selectable, and
/// copyable while blocking edits. A secondary press places the caret and
/// reports [`Self::context_menu_requested`]; the press also bubbles, so
/// wrapping the editor in [`crate::ContextMenu`] opens a menu without extra
/// wiring.
pub struct TextEdit {
    editor: TextEditor,
    text: Property<String>,
    read_only: Property<bool>,
    placeholder: Property<String>,
    changed: Signal<String>,
    context_menu_requested: Signal<Point>,
    focused: bool,
    preedit: Option<TextPreedit>,
    preedit_display: Option<PreeditDisplay>,
    text_layout: TextLayout,
    placeholder_layout: TextLayout,
    text_style: TextStyle,
    padding: Insets,
    viewport: Size,
    scroll_y: f32,
    scrollbar: bool,
    drag: Drag,
    bar: Scrollbar,
    autoscroll: Option<Autoscroll>,
    last_click: Option<(Instant, Point)>,
    click_count: u32,
    blink_elapsed: Duration,
    blink_enabled: bool,
}

/// What a captured primary press is dragging: nothing or a text selection.
/// The scrollbar thumb drag lives in the shared [`Scrollbar`] state.
#[derive(Clone, Copy)]
enum Drag {
    None,
    Text,
}

/// A drag-selection scroll running while the pointer rests outside the
/// viewport. The velocity is pixels per second; the position is the pointer
/// that keeps the selection extending as the content moves under it.
#[derive(Clone, Copy)]
struct Autoscroll {
    velocity: f32,
    position: Point,
}

/// The composited preedit string, cached while an input method is composing.
/// Without preedit the widget reads the editor's buffer directly, so caret
/// moves and paints never clone the document.
struct PreeditDisplay {
    revision: u64,
    anchor: usize,
    focus: usize,
    preedit: TextPreedit,
    text: String,
    caret: usize,
}

impl TextEdit {
    /// Creates an empty multi-line editor.
    #[must_use]
    pub fn new() -> Self {
        Self::with_text("")
    }

    /// Creates a multi-line editor with `text` as its initial value.
    #[must_use]
    pub fn with_text(text: impl Into<String>) -> Self {
        let editor = TextEditor::with_text(true, text);
        let text_property = Property::normalized(editor.text().to_owned(), |text: String| {
            normalize(true, &text)
        });
        Self {
            editor,
            text: text_property,
            read_only: Property::new(false),
            placeholder: Property::new(String::new()),
            changed: Signal::new(),
            context_menu_requested: Signal::new(),
            focused: false,
            preedit: None,
            preedit_display: None,
            text_layout: empty_layout(),
            placeholder_layout: empty_layout(),
            text_style: TextStyle::new(1.0, Color::BLACK),
            padding: default_padding(),
            viewport: Size::ZERO,
            scroll_y: 0.0,
            scrollbar: false,
            drag: Drag::None,
            bar: Scrollbar::new(),
            autoscroll: None,
            last_click: None,
            click_count: 0,
            blink_elapsed: Duration::ZERO,
            blink_enabled: true,
        }
    }

    /// Returns the text property shared with this editor.
    ///
    /// The stored value is the current text with CRLF normalized to LF. Every
    /// write is normalized, including `UiRuntime::bind` copies. Bind state with
    /// `runtime.bind_layout(&edit.text(), &state.text)` and read the scalar with
    /// `edit.text().get()`. The property's `changed` signal fires on every write;
    /// [`Self::changed`] fires only on user edits.
    pub fn text(&self) -> Property<String> {
        self.text.clone()
    }

    /// Replaces the current text and places the caret at its end.
    ///
    /// Emits `text().changed()` when the normalized text differs, but not
    /// [`Self::changed`]; use that signal for edits initiated by the user.
    pub fn set_text(&mut self, text: impl Into<String>) {
        self.editor.set_text(text);
        self.text.set(self.editor.text().to_owned());
        self.preedit = None;
        self.scroll_y = 0.0;
        self.drag = Drag::None;
        self.bar.cancel();
        self.autoscroll = None;
        self.refresh_display();
    }

    /// Returns the current caret position in Unicode scalar values.
    #[must_use]
    pub fn cursor(&self) -> usize {
        self.editor.text()[..self.editor.focus()].chars().count()
    }

    /// Sets the caret position in Unicode scalar values.
    pub fn set_cursor(&mut self, cursor: usize) {
        self.editor
            .set_caret(byte_index(self.editor.text(), cursor));
        self.refresh_display();
    }

    /// Returns the current selection as a range of Unicode scalar values,
    /// matching [`Self::cursor`].
    #[must_use]
    pub fn selection(&self) -> std::ops::Range<usize> {
        let selection = self.editor.selection();
        let text = self.editor.text();
        char_index(text, selection.start)..char_index(text, selection.end)
    }

    /// Selects a range of Unicode scalar values, clamped to the text.
    pub fn select(&mut self, anchor: usize, focus: usize) {
        let text = self.editor.text();
        self.editor
            .select(byte_index(text, anchor), byte_index(text, focus));
        self.refresh_display();
    }

    /// Returns a signal emitted after user input changes the text.
    #[must_use]
    pub fn changed(&self) -> Signal<String> {
        self.changed.clone()
    }

    /// Returns the placeholder property shared with this editor.
    ///
    /// The hint paints in the theme's muted foreground while the value is
    /// empty and never affects the editor's size. Bind application state with
    /// `runtime.bind_layout(&edit.placeholder(), &state.hint)`.
    pub fn placeholder(&self) -> Property<String> {
        self.placeholder.clone()
    }

    /// Sets the hint shown while the value is empty.
    pub fn set_placeholder(&mut self, placeholder: impl Into<String>) {
        self.placeholder.set(placeholder.into());
    }

    /// Returns this editor with a hint shown while the value is empty.
    #[must_use]
    pub fn with_placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.set_placeholder(placeholder);
        self
    }

    /// Returns the read-only property shared with this editor.
    ///
    /// A read-only editor stays focusable and selectable: caret movement,
    /// selection, and copy keep working while typing, deletion, paste, cut,
    /// and undo are blocked. DSS sees `text-edit:read-only` and accessibility
    /// reports the read-only state.
    pub fn read_only(&self) -> Property<bool> {
        self.read_only.clone()
    }

    /// Returns whether user edits are blocked.
    #[must_use]
    pub fn is_read_only(&self) -> bool {
        self.read_only.get()
    }

    /// Sets whether user edits are blocked, ending any input-method
    /// composition when read-only turns on.
    pub fn set_read_only(&mut self, read_only: bool) {
        if self.read_only.set(read_only) && read_only {
            self.preedit = None;
            self.refresh_display();
        }
    }

    /// Returns this editor with the supplied read-only state.
    #[must_use]
    pub fn with_read_only(mut self, read_only: bool) -> Self {
        self.set_read_only(read_only);
        self
    }

    /// Returns a signal emitted when a secondary press requests a context
    /// menu, with the press position in the editor's local coordinates.
    ///
    /// The caret moves to the press unless it lands inside the selection.
    /// The event keeps bubbling, so a [`crate::ContextMenu`] wrapper opens
    /// its own menu; subscribe to this signal only for a custom overlay.
    #[must_use]
    pub fn context_menu_requested(&self) -> Signal<Point> {
        self.context_menu_requested.clone()
    }

    /// Returns the selected text, if any, for application-driven Copy.
    #[must_use]
    pub fn selected_text(&self) -> Option<String> {
        self.editor.selected_text().map(str::to_owned)
    }

    /// Selects the whole document.
    pub fn select_all(&mut self) {
        self.editor.select_all();
        self.refresh_display();
    }

    /// Inserts `text` at the caret, replacing the selection, for
    /// application-driven Paste. Emits [`Self::changed`] like a user edit.
    /// A no-op while read-only; returns whether the text changed.
    ///
    /// Call through `UiRuntime::widget_mut_as` after mounting so the runtime
    /// invalidates layout.
    pub fn insert_text(&mut self, text: &str) -> bool {
        if self.is_read_only() || !self.editor.insert(text) {
            return false;
        }
        self.publish_edit();
        true
    }

    /// Removes the selection and returns its text for application-driven
    /// Cut. Emits [`Self::changed`] like a user edit. A no-op while read-only
    /// or without a selection.
    ///
    /// Call through `UiRuntime::widget_mut_as` after mounting so the runtime
    /// invalidates layout.
    pub fn delete_selection(&mut self) -> Option<String> {
        if self.is_read_only() {
            return None;
        }
        let removed = self.editor.selected_text().map(str::to_owned)?;
        self.editor.delete_selection();
        self.publish_edit();
        Some(removed)
    }

    /// Syncs the text property and the user signal after an editor mutation
    /// applied outside an event (the public editing API).
    fn publish_edit(&mut self) {
        let text = self.editor.text().to_owned();
        self.text.set(text.clone());
        self.changed.emit(&text);
        self.refresh_display();
    }

    /// Applies an external property write (for example a binding copy) to the
    /// editor, resetting the caret and undo history. User edits keep the editor
    /// and the property equal, so this is a no-op for them and preserves the caret.
    fn reconcile_text(&mut self) {
        // Compare without cloning; only an external write (a binding copy or a
        // direct `set`) diverges from the editor, and only then do we clone.
        if self.text.with(|stored| stored != self.editor.text()) {
            let text = self.text.get();
            self.editor.set_text(text);
            self.preedit = None;
            self.scroll_y = 0.0;
        }
    }

    /// The text to shape and paint: the editor's buffer directly, or the
    /// cached preedit composition while an input method is composing.
    fn display_text(&self) -> &str {
        self.preedit_display
            .as_ref()
            .map_or(self.editor.text(), |display| display.text.as_str())
    }

    /// The caret byte inside [`Self::display_text`], read live without preedit.
    fn display_caret(&self) -> usize {
        self.preedit_display
            .as_ref()
            .map_or(self.editor.focus(), |display| display.caret)
    }

    /// Rebuilds the preedit composition only when the text, selection, or
    /// preedit changed; without preedit the accessors read the editor live.
    fn refresh_display(&mut self) {
        if self.preedit.is_none() {
            self.preedit_display = None;
            return;
        }
        let revision = self.editor.revision();
        let anchor = self.editor.anchor();
        let focus = self.editor.focus();
        let preedit = self.preedit.as_ref().expect("preedit is present");
        if let Some(display) = &self.preedit_display
            && display.revision == revision
            && display.anchor == anchor
            && display.focus == focus
            && display.preedit == *preedit
        {
            return;
        }
        let selection = self.editor.selection();
        let text = self.editor.text();
        let mut composed = String::with_capacity(text.len() + preedit.text.len());
        composed.push_str(&text[..selection.start]);
        composed.push_str(&preedit.text);
        composed.push_str(&text[selection.end..]);
        let caret = selection.start
            + preedit
                .cursor
                .map_or(preedit.text.len(), |(_, end)| end)
                .min(preedit.text.len());
        self.preedit_display = Some(PreeditDisplay {
            revision,
            anchor,
            focus,
            preedit: preedit.clone(),
            text: composed,
            caret,
        });
    }

    /// Whether the caret is in its visible half of the blink cycle. Interaction
    /// resets the cycle, so the caret is always shown right after an edit.
    fn caret_visible(&self) -> bool {
        !self.blink_enabled
            || (self.blink_elapsed.as_millis() / BLINK_INTERVAL.as_millis()).is_multiple_of(2)
    }

    fn wrap_width(&self) -> Option<f32> {
        let reservation = if self.scrollbar { SCROLLBAR_WIDTH } else { 0.0 };
        let width = self.viewport.width() - self.padding.horizontal() - reservation;
        (width > 0.0).then_some(width)
    }

    fn relayout(&mut self, environment: &UiEnvironment) {
        let width = self.wrap_width();
        self.text_layout =
            environment
                .text_shaper()
                .layout(self.display_text(), &self.text_style, width);
    }

    fn ensure_caret_visible(&mut self) {
        let caret = self.text_layout.caret_rect(self.display_caret(), 1.0);
        let height = self.content_viewport_height();
        if caret.origin.y < self.scroll_y {
            self.scroll_y = caret.origin.y;
        } else if caret.bottom() > self.scroll_y + height {
            self.scroll_y = caret.bottom() - height;
        }
        self.scroll_y = self.scroll_y.clamp(0.0, self.max_scroll_y());
    }

    fn content_viewport_height(&self) -> f32 {
        (self.viewport.height() - self.padding.vertical()).max(1.0)
    }

    fn max_scroll_y(&self) -> f32 {
        (self.text_layout.size().height() - self.content_viewport_height()).max(0.0)
    }

    /// The shared scrollbar geometry. The bar reserves its width in layout,
    /// so the metrics keep the track flush with the padded viewport edge and
    /// shrink the thumb one pixel inside the track on each side.
    fn bar_geometry(&self) -> Option<ScrollbarGeometry> {
        if !self.scrollbar {
            return None;
        }
        let viewport = Rect::new(
            Point::new(0.0, self.padding.top),
            size(self.viewport.width(), self.content_viewport_height()),
        );
        ScrollbarGeometry::new(
            viewport,
            ScrollbarAxis::Vertical,
            ScrollbarMetrics {
                thickness: SCROLLBAR_WIDTH,
                inset: 0.0,
                min_thumb: SCROLLBAR_MIN_THUMB,
                thumb_inset: 1.0,
            },
            self.scroll_y,
            self.max_scroll_y(),
            self.content_viewport_height(),
            self.text_layout.size().height().max(1.0),
        )
    }

    /// The scrollbar track in widget-local coordinates, present only while the
    /// content overflows the viewport.
    #[cfg(test)]
    fn scrollbar_track(&self) -> Option<Rect> {
        self.bar_geometry().map(|geometry| geometry.track)
    }

    /// The scrollbar thumb in widget-local coordinates, sized by the visible
    /// fraction of the content and positioned by the scroll offset.
    #[cfg(test)]
    fn scrollbar_thumb(&self) -> Option<Rect> {
        self.bar_geometry().map(|geometry| geometry.thumb)
    }

    /// Arms or disarms the drag-selection autoscroll from a pointer position:
    /// resting outside the viewport scrolls toward that edge, with the speed
    /// growing with the distance beyond it.
    fn update_autoscroll(&mut self, position: Point) {
        let top = self.padding.top;
        let bottom = self.viewport.height() - self.padding.bottom;
        let (distance, up) = if position.y < top {
            (top - position.y, true)
        } else if position.y > bottom {
            (position.y - bottom, false)
        } else {
            (0.0, false)
        };
        self.autoscroll = (distance > 0.0 && self.max_scroll_y() > 0.0).then(|| {
            let speed = (distance * 4.0).clamp(AUTOSCROLL_MIN_SPEED, AUTOSCROLL_MAX_SPEED);
            Autoscroll {
                velocity: if up { -speed } else { speed },
                position,
            }
        });
    }

    /// Moves the caret one viewport up or down, keeping its column.
    fn move_page(&mut self, down: bool, extend: bool) {
        let focus = self.editor.focus();
        let caret = self.text_layout.caret_rect(focus, 1.0);
        let y = if down {
            caret.bottom() + self.content_viewport_height()
        } else {
            caret.origin.y - self.content_viewport_height()
        };
        let target = self
            .text_layout
            .byte_at_point(Point::new(self.text_layout.caret_x(focus), y));
        self.editor.move_vertical(target, extend);
    }

    fn hit_test_caret(&self, position: Point) -> usize {
        let origin = Point::new(self.padding.left, self.padding.top);
        self.text_layout.byte_at_point(Point::new(
            position.x - origin.x,
            position.y - origin.y + self.scroll_y,
        ))
    }

    fn select_word_at(&mut self, position: Point) {
        let byte = self.hit_test_caret(position);
        let text = self.editor.text();
        let mut start = byte;
        while start > 0 {
            let previous = self.editor.previous_grapheme(start);
            if text[previous..start]
                .chars()
                .all(|character| !is_word_character(character))
            {
                break;
            }
            start = previous;
        }
        let mut end = byte;
        while end < text.len() {
            let next = self.editor.next_grapheme(end);
            if text[end..next]
                .chars()
                .all(|character| !is_word_character(character))
            {
                break;
            }
            end = next;
        }
        self.editor.select(start, end);
    }

    fn select_line_at(&mut self, position: Point) {
        let byte = self.hit_test_caret(position);
        let start = self.line_start(byte);
        let end = self.line_end(byte);
        self.editor.select(start, end);
    }

    fn apply_edit(
        &mut self,
        context: &mut EventContext<'_>,
        edit: impl FnOnce(&mut TextEditor) -> bool,
    ) -> bool {
        if self.is_read_only() {
            return false;
        }
        // The revision counter detects text changes without cloning the buffer.
        let revision = self.editor.revision();
        if !edit(&mut self.editor) {
            return false;
        }
        if self.editor.revision() == revision {
            context.request_redraw();
            return true;
        }
        // One snapshot feeds both the property write and the user signal.
        let text = self.editor.text().to_owned();
        self.text.set(text.clone());
        self.changed.emit(&text);
        context.request_layout();
        true
    }

    fn copy(&mut self, context: &EventContext<'_>) -> bool {
        let Some(selection) = self.editor.selected_text() else {
            return false;
        };
        context.write_clipboard(selection);
        true
    }

    fn cut(&mut self, context: &mut EventContext<'_>) -> bool {
        if self.is_read_only() || !self.copy(context) {
            return false;
        }
        self.apply_edit(context, TextEditor::delete_selection);
        true
    }

    fn paste(&mut self, context: &mut EventContext<'_>) -> bool {
        if self.is_read_only() {
            return false;
        }
        let Some(text) = context.read_clipboard() else {
            return false;
        };
        self.apply_edit(context, |editor| editor.insert(&text));
        true
    }

    fn line_start(&self, byte: usize) -> usize {
        self.text_layout
            .line_ranges()
            .get(self.text_layout.line_at(byte))
            .map_or(0, |range| range.start)
    }

    fn line_end(&self, byte: usize) -> usize {
        self.text_layout
            .line_ranges()
            .get(self.text_layout.line_at(byte))
            .map_or(self.editor.text().len(), |range| range.end)
    }

    fn move_vertical(&mut self, down: bool, extend: bool) {
        let focus = self.editor.focus();
        let line = self.text_layout.line_at(focus);
        let target = if down {
            if line + 1 >= self.text_layout.lines().len() {
                self.editor.text().len()
            } else {
                let top = self.text_layout.lines()[line + 1].top();
                self.text_layout.byte_at_point(Point::new(
                    self.text_layout.caret_x(focus),
                    top + self.text_layout.lines()[line + 1].height() / 2.0,
                ))
            }
        } else if line == 0 {
            0
        } else {
            let top = self.text_layout.lines()[line - 1].top();
            self.text_layout.byte_at_point(Point::new(
                self.text_layout.caret_x(focus),
                top + self.text_layout.lines()[line - 1].height() / 2.0,
            ))
        };
        self.editor.move_vertical(target, extend);
    }
}

impl Default for TextEdit {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for TextEdit {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.text);
        properties.layout(&self.placeholder);
        properties.paint(&self.read_only);
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        self.reconcile_text();
        self.refresh_display();
        let style = context.style();
        let environment = context.environment();
        self.blink_enabled = environment.animations_enabled();
        let font = environment.font_for(&style);
        self.text_style = TextStyle::new_with_font(
            font.clone(),
            style.foreground_or(environment.theme().foreground()),
        );
        self.padding = style.padding_or(default_padding());
        let proposed = constraints.constrain(size(DEFAULT_WIDTH, DEFAULT_HEIGHT));
        // The proposed width is already clamped into the constraint range, so
        // the final width cannot differ and one shaping pass suffices.
        self.viewport = proposed;
        self.scrollbar = false;
        self.relayout(environment);
        let font_size = font.pixel_size(environment.logical_dpi());
        let content_height = self.text_layout.size().height() + self.padding.vertical();
        let natural = content_height
            .max(font_size + self.padding.vertical())
            .max(proposed.height().min(DEFAULT_HEIGHT));
        // An unbounded parent gets the default viewport and internal scrolling
        // instead of stretching to the whole document; a bounded parent grows
        // with the content up to its maximum height.
        let height = if constraints.max().height().is_finite() {
            natural
        } else {
            natural.min(proposed.height())
        };
        let size = constraints.constrain(size(proposed.width(), height));
        self.viewport = size;
        // Overflow at the final height means the height is already capped, so
        // reserving the scrollbar and rewrapping once cannot change it again:
        // narrower wrapping only grows the content.
        if self.max_scroll_y() > 0.0
            && self.viewport.width() - self.padding.horizontal() > SCROLLBAR_WIDTH
        {
            self.scrollbar = true;
            self.relayout(environment);
        }
        // The hint shapes only while the value is empty and never affects the
        // editor's size; a non-empty value releases the placeholder glyphs.
        self.placeholder_layout = if self.display_text().is_empty() {
            self.placeholder.with(|text| {
                if text.is_empty() {
                    empty_layout()
                } else {
                    let hint_style = TextStyle::new_with_font(
                        font.clone(),
                        environment.theme().muted_foreground(),
                    );
                    environment
                        .text_shaper()
                        .layout(text, &hint_style, self.wrap_width())
                }
            })
        } else {
            empty_layout()
        };
        self.ensure_caret_visible();
        LayoutResult::new(size)
    }

    fn style_target(&self) -> StyleTarget {
        let target = StyleTarget::new("text-edit");
        if self.is_read_only() {
            target.with_state(PseudoClass::custom("read-only"))
        } else {
            target
        }
    }

    fn advance_animation(&mut self, delta: Duration, settle: bool) -> bool {
        let mut changed = false;
        if let Some(autoscroll) = self.autoscroll {
            if settle {
                self.autoscroll = None;
            } else {
                let seconds = delta.as_secs_f32();
                if seconds.is_finite() && seconds > 0.0 {
                    let next = (self.scroll_y + autoscroll.velocity * seconds)
                        .clamp(0.0, self.max_scroll_y());
                    if (next - self.scroll_y).abs() <= f32::EPSILON {
                        // Reached the end: stop scheduling frames until the
                        // pointer moves again and re-arms the scroll.
                        self.autoscroll = None;
                    } else {
                        self.scroll_y = next;
                        self.editor
                            .move_to(self.hit_test_caret(autoscroll.position), true);
                        self.blink_elapsed = Duration::ZERO;
                        changed = true;
                    }
                }
            }
        }
        if !settle && self.focused && self.blink_enabled {
            let before = self.caret_visible();
            self.blink_elapsed = self.blink_elapsed.saturating_add(delta);
            changed |= before != self.caret_visible();
        }
        changed
    }

    fn is_animating(&self) -> bool {
        self.autoscroll.is_some() || (self.focused && self.blink_enabled)
    }

    fn next_animation_change_in(&self) -> Option<Duration> {
        if self.autoscroll.is_some() || !self.focused || !self.blink_enabled {
            // Drag autoscroll moves every frame; only a resting caret waits.
            return None;
        }
        let interval = BLINK_INTERVAL.as_millis();
        let wait = interval - self.blink_elapsed.as_millis() % interval;
        Some(Duration::from_millis(u64::try_from(wait).unwrap_or(0)))
    }

    fn local_animation_damage(&self) -> bool {
        true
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
        let radius = style.corner_radius_or(theme.corner_radius());
        let foreground = style.foreground_or(theme.foreground());
        let accent = style.accent_or(theme.accent());
        let transition = context.transition();
        let bg = style.background_or(theme.surface());
        if !crate::glass::try_paint_glass_panel(context, bounds, radius, bg, theme) {
            context.fill_rounded_rect(bounds, radius, bg);
        }
        let border = style.border.map_or_else(
            || transition.focus_color(theme.border(), accent),
            |border| border.color,
        );
        let border_width = style.border.map_or(BORDER_WIDTH, |border| border.width);
        context.stroke_rounded_rect(
            bounds,
            crate::glass::glass_corners(radius, theme),
            border_width,
            border,
        );

        let text_bounds = bounds.inset(self.padding);
        let origin = Point::new(text_bounds.origin.x, text_bounds.origin.y - self.scroll_y);
        context.with_clip(text_bounds, |context| {
            let layout = if self.text_layout.color() == foreground {
                self.text_layout.clone()
            } else {
                self.text_layout.clone().with_color(foreground)
            };
            if self.preedit.is_none() && self.editor.has_selection() {
                for rect in layout.selection_rects(self.editor.selection()) {
                    context.fill_rect(
                        Rect::new(
                            Point::new(rect.origin.x + origin.x, rect.origin.y + origin.y),
                            rect.size,
                        ),
                        theme.selection(),
                    );
                }
            }
            if self.preedit.is_none()
                && self.editor.text().is_empty()
                && self.placeholder_layout.size().width() > 0.0
            {
                context.draw_text(self.placeholder_layout.clone(), origin);
            }
            context.draw_text(layout.clone(), origin);
            if self.focused && self.caret_visible() {
                let caret_rect = layout.caret_rect(self.display_caret(), 1.0);
                context.fill_rect(
                    Rect::new(
                        Point::new(
                            caret_rect.origin.x + origin.x,
                            caret_rect.origin.y + origin.y,
                        ),
                        size(1.0, caret_rect.size.height()),
                    ),
                    accent,
                );
            }
        });
        if let Some(geometry) = self.bar_geometry() {
            self.bar.paint(context, bounds.origin, &geometry, theme);
        }
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        self.reconcile_text();
        let status = self.handle_event_inner(context, event);
        if status == EventStatus::Handled {
            self.blink_elapsed = Duration::ZERO;
        }
        self.refresh_display();
        status
    }

    fn ime_cursor_area(&self) -> Option<Rect> {
        if !self.focused {
            return None;
        }
        let caret = self.text_layout.caret_rect(self.display_caret(), 1.0);
        Some(Rect::new(
            Point::new(
                self.padding.left + caret.origin.x,
                self.padding.top + caret.origin.y - self.scroll_y,
            ),
            Size::new(1.0, caret.size.height().max(1.0)).ok()?,
        ))
    }

    fn focus_style(&self) -> Option<FocusStyle> {
        // The border already tints toward the accent on focus.
        Some(FocusStyle::None)
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn accessibility(&self) -> Accessibility {
        let mut accessibility = Accessibility::new(AccessibilityRole::MultilineTextField)
            .with_value(self.editor.text())
            .with_states(AccessibilityState::FOCUSABLE | AccessibilityState::MULTILINE)
            .with_actions(
                AccessibilityActions::FOCUS
                    | AccessibilityActions::SET_VALUE
                    | AccessibilityActions::SELECT,
            );
        if self.is_read_only() {
            accessibility = accessibility.with_states(AccessibilityState::READ_ONLY);
        }
        if self.editor.has_selection() {
            accessibility =
                accessibility.with_text_selection(self.editor.anchor(), self.editor.focus());
        }
        accessibility
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        match action {
            AccessibilityAction::SetValue(value) => {
                if self.is_read_only() {
                    return false;
                }
                self.set_text(value.clone());
                true
            }
            AccessibilityAction::Select => {
                self.editor.select_all();
                true
            }
            _ => false,
        }
    }
}

impl TextEdit {
    /// Handles a primary press on the scrollbar: grabbing the thumb or
    /// jumping toward a track press and continuing the drag from there.
    /// Returns whether the press landed on the bar.
    fn press_scrollbar(&mut self, context: &mut EventContext<'_>, pointer: &PointerEvent) -> bool {
        let Some(geometry) = self.bar_geometry() else {
            return false;
        };
        let Some(press) = self.bar.press(
            pointer,
            &geometry,
            ScrollbarAxis::Vertical,
            self.max_scroll_y(),
        ) else {
            return false;
        };
        context.capture_pointer(pointer.pointer_id);
        if let ScrollbarPress::Track { jump, .. } = press {
            // A track press centers the thumb under the pointer; the armed
            // drag keeps scrolling from there while the pointer is captured.
            self.scroll_y = jump;
        }
        self.autoscroll = None;
        context.request_redraw();
        true
    }

    /// Handles a primary press in the text area: focus, click counting for
    /// word/line selection, and the start of a selection drag.
    fn press_text(&mut self, context: &mut EventContext<'_>, pointer: &PointerEvent) {
        context.request_focus();
        context.capture_pointer(pointer.pointer_id);
        let now = Instant::now();
        let repeated = self.last_click.is_some_and(|(time, last)| {
            now.duration_since(time) <= DOUBLE_CLICK_INTERVAL
                && (last.x - pointer.position.x).abs() <= 4.0
                && (last.y - pointer.position.y).abs() <= 4.0
        });
        self.click_count = if repeated {
            self.click_count.saturating_add(1)
        } else {
            1
        };
        self.last_click = Some((now, pointer.position));
        if self.click_count == 2 {
            self.select_word_at(pointer.position);
        } else if self.click_count >= 3 {
            self.select_line_at(pointer.position);
        } else if pointer.modifiers.contains(Modifiers::SHIFT) {
            self.editor
                .move_to(self.hit_test_caret(pointer.position), true);
        } else {
            self.editor.set_caret(self.hit_test_caret(pointer.position));
        }
        self.drag = Drag::Text;
        context.request_redraw();
    }

    /// A secondary press: focus, place the caret unless the press lands inside
    /// the selection, and report the menu request. The event keeps bubbling so
    /// a `ContextMenu` wrapper can open its own menu.
    fn request_context_menu(
        &mut self,
        context: &mut EventContext<'_>,
        pointer: &PointerEvent,
    ) -> EventStatus {
        context.request_focus();
        let byte = self.hit_test_caret(pointer.position);
        if !self.editor.selection().contains(&byte) {
            self.editor.set_caret(byte);
        }
        self.context_menu_requested.emit(&pointer.position);
        context.request_redraw();
        EventStatus::Handled
    }

    fn handle_event_inner(
        &mut self,
        context: &mut EventContext<'_>,
        event: &InputEvent,
    ) -> EventStatus {
        match event {
            InputEvent::PointerDown(pointer) => {
                if pointer.button == Some(PointerButton::Secondary) {
                    return self.request_context_menu(context, pointer);
                }
                if pointer.button != Some(PointerButton::Primary) {
                    return EventStatus::Ignored;
                }
                if self.press_scrollbar(context, pointer) {
                    return EventStatus::Handled;
                }
                self.press_text(context, pointer);
                EventStatus::Handled
            }
            InputEvent::PointerMove(pointer) => {
                if self.bar.is_dragging() {
                    if !pointer.buttons.contains_button(PointerButton::Primary) {
                        return EventStatus::Ignored;
                    }
                    if let Some(geometry) = self.bar_geometry()
                        && let Some(offset) = self.bar.drag_offset(
                            pointer,
                            &geometry,
                            ScrollbarAxis::Vertical,
                            self.max_scroll_y(),
                        )
                    {
                        self.scroll_y = offset;
                    }
                    context.request_redraw();
                    return EventStatus::Handled;
                }
                match self.drag {
                    Drag::Text if pointer.buttons.contains_button(PointerButton::Primary) => {
                        self.editor
                            .move_to(self.hit_test_caret(pointer.position), true);
                        self.update_autoscroll(pointer.position);
                        context.request_redraw();
                        EventStatus::Handled
                    }
                    _ => EventStatus::Ignored,
                }
            }
            InputEvent::PointerUp(pointer) => {
                let was_bar = self.bar.release(pointer.pointer_id);
                if matches!(self.drag, Drag::None) && !was_bar {
                    return EventStatus::Ignored;
                }
                self.drag = Drag::None;
                self.autoscroll = None;
                context.release_pointer(pointer.pointer_id);
                EventStatus::Handled
            }
            InputEvent::PointerCancel(pointer) => {
                self.drag = Drag::None;
                self.bar.cancel();
                self.autoscroll = None;
                context.release_pointer(pointer.pointer_id);
                EventStatus::Handled
            }
            InputEvent::TextInput(text) => {
                let had_preedit = self.preedit.take().is_some();
                self.apply_edit(context, |editor| editor.insert(text));
                if had_preedit {
                    context.request_layout();
                }
                EventStatus::Handled
            }
            InputEvent::TextPreedit(preedit) => {
                if self.is_read_only() {
                    return EventStatus::Ignored;
                }
                self.preedit = (!preedit.text.is_empty()).then(|| preedit.clone());
                context.request_layout();
                EventStatus::Handled
            }
            InputEvent::Wheel(wheel) => self.handle_wheel(context, wheel),
            InputEvent::KeyDown(key) => self.handle_key(context, key),
            InputEvent::FocusChanged(FocusChanged { focused }) => {
                self.focused = *focused == Some(context.current_target());
                if !self.focused {
                    self.drag = Drag::None;
                    self.bar.cancel();
                    self.autoscroll = None;
                    if self.preedit.take().is_some() {
                        context.request_layout();
                    }
                }
                context.request_redraw();
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn handle_wheel(&mut self, context: &mut EventContext<'_>, wheel: &WheelEvent) -> EventStatus {
        let delta = match wheel.delta {
            WheelDelta::Pixels(delta) => delta,
            WheelDelta::Lines(delta) => Point::new(delta.x * 24.0, delta.y * 24.0),
        };
        let max_scroll_y = self.max_scroll_y();
        if max_scroll_y == 0.0 {
            return EventStatus::Ignored;
        }
        let old = self.scroll_y;
        self.scroll_y = (self.scroll_y - delta.y).clamp(0.0, max_scroll_y);
        context.request_redraw();
        if (self.scroll_y - old).abs() > f32::EPSILON {
            // Consumed the scroll; do not also scroll an ancestor.
            context.stop_propagation();
        }
        EventStatus::Handled
    }

    fn handle_key(
        &mut self,
        context: &mut EventContext<'_>,
        key: &drawen_core::KeyEvent,
    ) -> EventStatus {
        let extend = key.modifiers.contains(Modifiers::SHIFT);
        let command =
            key.modifiers.contains(Modifiers::CONTROL) || key.modifiers.contains(Modifiers::META);
        match &key.key {
            Key::Named(NamedKey::Backspace) => {
                self.apply_edit(context, |editor| editor.backspace(command));
                EventStatus::Handled
            }
            Key::Named(NamedKey::Delete) => {
                self.apply_edit(context, |editor| editor.delete(command));
                EventStatus::Handled
            }
            Key::Named(NamedKey::Enter) => {
                self.apply_edit(context, |editor| editor.insert("\n"));
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowLeft) => {
                self.editor.move_horizontal(false, command, extend);
                self.ensure_caret_visible();
                context.request_redraw();
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowRight) => {
                self.editor.move_horizontal(true, command, extend);
                self.ensure_caret_visible();
                context.request_redraw();
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowUp) => {
                self.move_vertical(false, extend);
                self.ensure_caret_visible();
                context.request_redraw();
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowDown) => {
                self.move_vertical(true, extend);
                self.ensure_caret_visible();
                context.request_redraw();
                EventStatus::Handled
            }
            Key::Named(NamedKey::Home) => {
                let target = if command {
                    0
                } else {
                    self.line_start(self.editor.focus())
                };
                self.editor.move_to(target, extend);
                self.ensure_caret_visible();
                context.request_redraw();
                EventStatus::Handled
            }
            Key::Named(NamedKey::End) => {
                let target = if command {
                    self.editor.text().len()
                } else {
                    self.line_end(self.editor.focus())
                };
                self.editor.move_to(target, extend);
                self.ensure_caret_visible();
                context.request_redraw();
                EventStatus::Handled
            }
            Key::Named(NamedKey::PageUp) => {
                if command {
                    self.editor.move_to(0, extend);
                } else {
                    self.move_page(false, extend);
                }
                self.ensure_caret_visible();
                context.request_redraw();
                EventStatus::Handled
            }
            Key::Named(NamedKey::PageDown) => {
                if command {
                    self.editor.move_to(self.editor.text().len(), extend);
                } else {
                    self.move_page(true, extend);
                }
                self.ensure_caret_visible();
                context.request_redraw();
                EventStatus::Handled
            }
            Key::Named(NamedKey::Tab) => EventStatus::Ignored,
            _ if command => self.handle_command(context, &key.key, extend),
            _ => EventStatus::Ignored,
        }
    }

    fn handle_command(
        &mut self,
        context: &mut EventContext<'_>,
        key: &Key,
        extend: bool,
    ) -> EventStatus {
        let handled = match key {
            Key::Character(character) if character.eq_ignore_ascii_case("a") => {
                self.editor.select_all();
                true
            }
            Key::Character(character) if character.eq_ignore_ascii_case("c") => self.copy(context),
            Key::Character(character) if character.eq_ignore_ascii_case("x") => self.cut(context),
            Key::Character(character) if character.eq_ignore_ascii_case("v") => self.paste(context),
            Key::Character(character) if character.eq_ignore_ascii_case("z") => {
                if extend {
                    self.apply_edit(context, TextEditor::redo)
                } else {
                    self.apply_edit(context, TextEditor::undo)
                }
            }
            Key::Character(character) if character.eq_ignore_ascii_case("y") => {
                self.apply_edit(context, TextEditor::redo)
            }
            _ => false,
        };
        if handled {
            self.ensure_caret_visible();
            context.request_redraw();
            EventStatus::Handled
        } else {
            EventStatus::Ignored
        }
    }
}

fn is_word_character(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

fn byte_index(text: &str, character_index: usize) -> usize {
    text.char_indices()
        .nth(character_index)
        .map_or(text.len(), |(byte_index, _)| byte_index)
}

fn char_index(text: &str, byte_index: usize) -> usize {
    text[..byte_index].chars().count()
}

fn default_padding() -> Insets {
    Insets::new(
        VERTICAL_PADDING,
        HORIZONTAL_PADDING,
        VERTICAL_PADDING,
        HORIZONTAL_PADDING,
    )
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("text edit sizes are non-negative and not NaN")
}

fn empty_layout() -> TextLayout {
    drawen_render::FontdueTextShaper::ubuntu_light().layout(
        "",
        &TextStyle::new(1.0, Color::BLACK),
        None,
    )
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_core::{KeyCode, KeyEvent, PointerButtons, PointerEvent, PointerId};
    use drawen_render::{DisplayCommand, DisplayList, PaintContext};
    use drawen_ui::{LightTheme, StyleSheet, Theme, UiRuntime};

    use super::*;

    fn viewport() -> Constraints {
        Constraints::tight(Size::new(200.0, 80.0).expect("valid size")).expect("valid constraints")
    }

    fn layout_edit(text: &str, viewport: Size) -> TextEdit {
        let environment = UiEnvironment::new(drawen_ui::LightTheme);
        let mut edit = TextEdit::with_text(text);
        edit.text_style = TextStyle::new(14.0, Color::BLACK);
        edit.viewport = viewport;
        edit.relayout(&environment);
        edit
    }

    fn long_text() -> String {
        let mut text = String::new();
        for index in 0..60 {
            text.push_str("line ");
            text.push_str(&index.to_string());
            text.push('\n');
        }
        text
    }

    fn scrolling_runtime() -> UiRuntime {
        let mut runtime = UiRuntime::new(TextEdit::with_text(long_text()));
        runtime.layout(viewport()).expect("edit layout succeeds");
        runtime.focus_widget(runtime.root()).expect("edit focuses");
        runtime
    }

    fn key(named: NamedKey, modifiers: Modifiers) -> InputEvent {
        InputEvent::KeyDown(KeyEvent {
            key: Key::Named(named),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers,
        })
    }

    fn pointer_down(position: Point) -> InputEvent {
        InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position,
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn pointer_move(position: Point) -> InputEvent {
        InputEvent::PointerMove(PointerEvent {
            pointer_id: PointerId(1),
            position,
            button: None,
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn pointer_up(position: Point) -> InputEvent {
        InputEvent::PointerUp(PointerEvent {
            pointer_id: PointerId(1),
            position,
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::NONE,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn secondary_down(position: Point) -> InputEvent {
        InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position,
            button: Some(PointerButton::Secondary),
            buttons: PointerButtons::SECONDARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn command(character: &str) -> InputEvent {
        InputEvent::KeyDown(KeyEvent {
            key: Key::Character(character.into()),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::CONTROL,
        })
    }

    fn paint_list(runtime: &mut UiRuntime) -> DisplayList {
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("edit paint succeeds");
        list
    }

    fn painted_texts(list: &DisplayList) -> Vec<(String, Color)> {
        list.commands()
            .iter()
            .filter_map(|command| match command {
                DisplayCommand::DrawText { layout, .. } => {
                    Some((layout.text().to_owned(), layout.color()))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn wraps_text_and_highlights_each_visual_line_of_a_selection() {
        let text = "one two three four five six seven eight";
        let mut edit = layout_edit(text, size(80.0, 120.0));

        edit.editor.select_all();

        assert!(edit.text_layout.lines().len() > 1);
        assert!(
            edit.text_layout
                .selection_rects(edit.editor.selection())
                .len()
                > 1
        );
    }

    #[test]
    fn clamps_scroll_to_the_end_of_the_text() {
        let text = "one two three four five six seven eight nine ten eleven twelve";
        let mut edit = layout_edit(text, size(80.0, 30.0));
        let maximum = edit.max_scroll_y();
        assert!(maximum > 0.0);

        edit.scroll_y = f32::MAX;
        edit.ensure_caret_visible();

        assert!((edit.scroll_y - maximum).abs() <= f32::EPSILON);
    }

    #[test]
    fn bound_text_follows_application_state_and_keeps_line_breaks() {
        let state = Property::new("hello".to_string());
        let edit = TextEdit::with_text("hello");
        let text = edit.text();
        let mut runtime = UiRuntime::new(edit);
        let _binding = runtime.bind_layout(&text, &state);
        runtime.layout(viewport()).expect("edit layout succeeds");
        assert_eq!(text.get(), "hello");

        // A binding copy replaces the text; the next paint reconciles the editor.
        state.set("one\ntwo".to_string());
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint after a bound text change succeeds");
        assert_eq!(text.get(), "one\ntwo");

        // Multi-line text keeps line breaks but normalizes CRLF to LF.
        state.set("a\r\nb\rc".to_string());
        assert_eq!(text.get(), "a\nb\nc");
    }

    #[test]
    fn set_text_emits_property_changed_but_not_user_changed() {
        let edit = TextEdit::new();
        let text = edit.text();
        let property_changes = Rc::new(RefCell::new(Vec::new()));
        let user_changes = Rc::new(RefCell::new(Vec::new()));
        let _property = text.subscribe({
            let property_changes = Rc::clone(&property_changes);
            move |value| property_changes.borrow_mut().push(value.clone())
        });
        let _user = edit.changed().subscribe({
            let user_changes = Rc::clone(&user_changes);
            move |value| user_changes.borrow_mut().push(value.clone())
        });
        let mut runtime = UiRuntime::new(edit);
        runtime.layout(viewport()).expect("edit layout succeeds");
        runtime.focus_widget(runtime.root()).expect("edit focuses");

        // A programmatic write emits the property signal, never the user one.
        text.set("abc".to_string());
        assert_eq!(property_changes.borrow().len(), 1);
        assert!(user_changes.borrow().is_empty());

        // User input emits both.
        let _ = runtime.dispatch_event(&InputEvent::TextInput("d".into()));
        assert_eq!(property_changes.borrow().len(), 2);
        assert_eq!(user_changes.borrow().len(), 1);
        assert_eq!(text.get(), "abcd");
    }

    #[test]
    fn user_edit_preserves_the_caret_while_syncing_the_property() {
        let mut edit = TextEdit::with_text("hello");
        edit.set_cursor(2);
        let text = edit.text();
        let mut runtime = UiRuntime::new(edit);
        runtime.layout(viewport()).expect("edit layout succeeds");
        runtime.focus_widget(runtime.root()).expect("edit focuses");

        let _ = runtime.dispatch_event(&InputEvent::TextInput("X".into()));
        // Inserting at the caret (not appending) proves the user edit preserved
        // the caret instead of reconciling it to the end of the text.
        assert_eq!(text.get(), "heXllo");
    }

    #[test]
    fn unbounded_parent_scrolls_inside_the_default_viewport() {
        let text = "line\n".repeat(200);
        let mut runtime = UiRuntime::new(TextEdit::with_text(text));
        let size = runtime
            .layout(Constraints::UNBOUNDED)
            .expect("edit layout succeeds")
            .size();
        assert_eq!(size.height(), DEFAULT_HEIGHT);
    }

    #[test]
    fn bounded_parent_grows_with_the_content_up_to_its_maximum() {
        let bounded = Constraints::loose(size(240.0, 300.0));
        let text = "line\n".repeat(200);
        let mut runtime = UiRuntime::new(TextEdit::with_text(text));
        let size = runtime
            .layout(bounded)
            .expect("edit layout succeeds")
            .size();
        assert_eq!(size.height(), 300.0);

        // Short content keeps the default viewport below the maximum.
        let mut runtime = UiRuntime::new(TextEdit::with_text("one line"));
        let size = runtime
            .layout(bounded)
            .expect("edit layout succeeds")
            .size();
        assert_eq!(size.height(), DEFAULT_HEIGHT);

        // A tight viewport stays exactly as offered.
        let mut runtime = UiRuntime::new(TextEdit::with_text("one\ntwo\nthree"));
        let size = runtime
            .layout(viewport())
            .expect("edit layout succeeds")
            .size();
        assert_eq!(size.height(), 80.0);
    }

    #[test]
    fn no_scrollbar_when_the_content_fits() {
        let mut runtime = UiRuntime::new(TextEdit::with_text("short"));
        runtime.layout(viewport()).expect("edit layout succeeds");
        let edit = runtime
            .widget_as::<TextEdit>(runtime.root())
            .expect("edit exists");
        assert!(!edit.scrollbar);
        assert!(edit.scrollbar_track().is_none());
        assert!(edit.scrollbar_thumb().is_none());
    }

    #[test]
    fn page_keys_move_the_caret_by_a_viewport() {
        let mut runtime = scrolling_runtime();
        let root = runtime.root();
        let _ = runtime.dispatch_event(&key(NamedKey::Home, Modifiers::CONTROL));
        assert_eq!(runtime.widget_as::<TextEdit>(root).unwrap().scroll_y, 0.0);

        let _ = runtime.dispatch_event(&key(NamedKey::PageDown, Modifiers::NONE));
        let edit = runtime.widget_as::<TextEdit>(root).unwrap();
        let focus = edit.editor.focus();
        assert!(focus > 0 && focus < edit.editor.text().len());
        assert!(edit.scroll_y > 0.0);

        let _ = runtime.dispatch_event(&key(NamedKey::PageUp, Modifiers::NONE));
        let edit = runtime.widget_as::<TextEdit>(root).unwrap();
        assert_eq!(edit.editor.focus(), 0);
        assert_eq!(edit.scroll_y, 0.0);
    }

    #[test]
    fn scrollbar_thumb_tracks_the_scroll_position() {
        let mut runtime = scrolling_runtime();
        let root = runtime.root();
        // The caret starts at the end, so the view is scrolled to the bottom.
        let edit = runtime.widget_as::<TextEdit>(root).unwrap();
        assert!(edit.scrollbar);
        let track = edit.scrollbar_track().expect("overflow shows a track");
        let thumb = edit.scrollbar_thumb().expect("overflow shows a thumb");
        assert!(thumb.size.height() < track.size.height());
        assert!(thumb.size.height() >= SCROLLBAR_MIN_THUMB);
        assert!((thumb.bottom() - track.bottom()).abs() <= 1.0);

        let _ = runtime.dispatch_event(&key(NamedKey::Home, Modifiers::CONTROL));
        let edit = runtime.widget_as::<TextEdit>(root).unwrap();
        let track = edit.scrollbar_track().unwrap();
        let thumb = edit.scrollbar_thumb().unwrap();
        assert!((thumb.origin.y - track.origin.y).abs() <= f32::EPSILON);
    }

    #[test]
    fn thumb_drag_scrolls_proportionally() {
        let mut runtime = scrolling_runtime();
        let root = runtime.root();
        let (track, thumb, maximum) = {
            let edit = runtime.widget_as::<TextEdit>(root).unwrap();
            (
                edit.scrollbar_track().unwrap(),
                edit.scrollbar_thumb().unwrap(),
                edit.max_scroll_y(),
            )
        };
        let x = thumb.origin.x + thumb.size.width() / 2.0;
        let grab = Point::new(x, thumb.origin.y + thumb.size.height() / 2.0);
        assert_eq!(
            runtime.dispatch_event(&pointer_down(grab)),
            EventStatus::Handled
        );

        let top = Point::new(x, track.origin.y + thumb.size.height() / 2.0);
        assert_eq!(
            runtime.dispatch_event(&pointer_move(top)),
            EventStatus::Handled
        );
        assert!(runtime.widget_as::<TextEdit>(root).unwrap().scroll_y <= f32::EPSILON);

        let bottom = Point::new(x, track.bottom() - thumb.size.height() / 2.0);
        assert_eq!(
            runtime.dispatch_event(&pointer_move(bottom)),
            EventStatus::Handled
        );
        let scroll = runtime.widget_as::<TextEdit>(root).unwrap().scroll_y;
        assert!((scroll - maximum).abs() <= 0.5);

        let _ = runtime.dispatch_event(&pointer_up(bottom));
        assert!(matches!(
            runtime.widget_as::<TextEdit>(root).unwrap().drag,
            Drag::None
        ));
    }

    #[test]
    fn track_click_pages_toward_the_pointer() {
        let mut runtime = scrolling_runtime();
        let root = runtime.root();
        let (track, thumb, before) = {
            let edit = runtime.widget_as::<TextEdit>(root).unwrap();
            (
                edit.scrollbar_track().unwrap(),
                edit.scrollbar_thumb().unwrap(),
                edit.scroll_y,
            )
        };
        let click = Point::new(
            track.origin.x + track.size.width() / 2.0,
            track.origin.y + track.size.height() / 4.0,
        );
        assert_eq!(
            runtime.dispatch_event(&pointer_down(click)),
            EventStatus::Handled
        );
        let edit = runtime.widget_as::<TextEdit>(root).unwrap();
        assert!(edit.scroll_y < before);
        let thumb_after = edit.scrollbar_thumb().unwrap();
        // The thumb is grabbed centered under the pointer.
        assert!((thumb_after.origin.y + thumb.size.height() / 2.0 - click.y).abs() <= 1.0);
        assert!(edit.bar.is_dragging());
    }

    #[test]
    fn drag_selection_autoscrolls_past_the_viewport() {
        let mut runtime = scrolling_runtime();
        let root = runtime.root();
        let _ = runtime.dispatch_event(&key(NamedKey::Home, Modifiers::CONTROL));
        let _ = runtime.dispatch_event(&pointer_down(Point::new(20.0, 10.0)));
        // Rest the pointer below the viewport: the selection scroll arms.
        let _ = runtime.dispatch_event(&pointer_move(Point::new(20.0, 100.0)));
        assert!(runtime.widget_as::<TextEdit>(root).unwrap().is_animating());

        runtime.advance_animations(Duration::from_millis(100));
        let edit = runtime.widget_as::<TextEdit>(root).unwrap();
        assert!(edit.scroll_y > 0.0);
        assert!(edit.editor.has_selection());
        assert!(edit.editor.focus() > 0);

        // Releasing the pointer stops the scroll; no frames while idle.
        let _ = runtime.dispatch_event(&pointer_up(Point::new(20.0, 100.0)));
        assert!(
            runtime
                .widget_as::<TextEdit>(root)
                .unwrap()
                .autoscroll
                .is_none()
        );
    }

    #[test]
    fn triple_click_selects_the_line() {
        let mut runtime = UiRuntime::new(TextEdit::with_text("alpha beta\ngamma delta\nepsilon"));
        runtime.layout(viewport()).expect("edit layout succeeds");
        runtime.focus_widget(runtime.root()).expect("edit focuses");
        let position = Point::new(20.0, 30.0);
        for _ in 0..3 {
            let _ = runtime.dispatch_event(&pointer_down(position));
            let _ = runtime.dispatch_event(&pointer_up(position));
        }
        let edit = runtime
            .widget_as::<TextEdit>(runtime.root())
            .expect("edit exists");
        assert_eq!(edit.editor.selected_text(), Some("gamma delta"));
        assert_eq!(edit.selection(), 11..22);
    }

    #[test]
    fn caret_blinks_while_focused_and_freezes_unfocused() {
        let mut runtime = UiRuntime::new(TextEdit::with_text("hello"));
        runtime.layout(viewport()).expect("edit layout succeeds");
        let root = runtime.root();
        assert!(!runtime.widget_as::<TextEdit>(root).unwrap().is_animating());

        runtime.focus_widget(root).expect("edit focuses");
        assert!(runtime.widget_as::<TextEdit>(root).unwrap().is_animating());
        assert!(runtime.widget_as::<TextEdit>(root).unwrap().caret_visible());
        runtime.advance_animations(BLINK_INTERVAL);
        assert!(!runtime.widget_as::<TextEdit>(root).unwrap().caret_visible());
        runtime.advance_animations(BLINK_INTERVAL);
        assert!(runtime.widget_as::<TextEdit>(root).unwrap().caret_visible());

        // Interaction resets the cycle so the caret is visible right away.
        let _ = runtime.dispatch_event(&InputEvent::TextInput("x".into()));
        assert!(runtime.widget_as::<TextEdit>(root).unwrap().caret_visible());

        runtime.clear_focus();
        assert!(!runtime.widget_as::<TextEdit>(root).unwrap().is_animating());
    }

    #[test]
    fn caret_schedules_one_frame_per_blink_half_cycle() {
        let mut runtime = UiRuntime::new(TextEdit::with_text("hello"));
        runtime.layout(viewport()).expect("edit layout succeeds");
        let root = runtime.root();
        assert_eq!(runtime.next_frame_in(), None);

        runtime.focus_widget(root).expect("edit focuses");
        runtime.settle_animations();
        assert_eq!(runtime.next_frame_in(), Some(BLINK_INTERVAL));

        runtime.advance_animations(BLINK_INTERVAL / 2);
        assert_eq!(runtime.next_frame_in(), Some(BLINK_INTERVAL / 2));

        runtime.advance_animations(BLINK_INTERVAL / 2);
        assert!(!runtime.widget_as::<TextEdit>(root).unwrap().caret_visible());
        assert_eq!(runtime.next_frame_in(), Some(BLINK_INTERVAL));

        runtime.clear_focus();
        runtime.settle_animations();
        assert_eq!(runtime.next_frame_in(), None);
    }

    #[test]
    fn disabled_animations_keep_the_caret_solid() {
        let mut runtime = UiRuntime::new(TextEdit::with_text("hello"));
        runtime.layout(viewport()).expect("edit layout succeeds");
        let root = runtime.root();
        runtime.focus_widget(root).expect("edit focuses");
        runtime
            .widget_mut_as::<TextEdit>(root)
            .expect("edit exists")
            .blink_enabled = false;
        assert!(!runtime.widget_as::<TextEdit>(root).unwrap().is_animating());
        runtime.advance_animations(BLINK_INTERVAL * 2);
        assert!(runtime.widget_as::<TextEdit>(root).unwrap().caret_visible());
    }

    #[test]
    fn selection_and_cursor_use_scalar_values() {
        let mut edit = TextEdit::with_text("héllo wörld");
        edit.set_cursor(3);
        assert_eq!(edit.cursor(), 3);
        edit.select(1, 4);
        assert_eq!(edit.selection(), 1..4);
        assert_eq!(edit.editor.selected_text(), Some("éll"));
    }

    #[test]
    fn placeholder_paints_while_empty_and_yields_to_text() {
        let mut runtime = UiRuntime::new(TextEdit::new().with_placeholder("Write something"));
        runtime.layout(viewport()).expect("edit layout succeeds");
        let root = runtime.root();
        let texts = painted_texts(&paint_list(&mut runtime));
        assert!(
            texts.iter().any(|(text, color)| text == "Write something"
                && *color == LightTheme.muted_foreground())
        );

        runtime
            .widget_mut_as::<TextEdit>(root)
            .expect("edit exists")
            .set_text("hello");
        runtime.layout(viewport()).expect("edit relayout succeeds");
        let texts = painted_texts(&paint_list(&mut runtime));
        assert!(!texts.iter().any(|(text, _)| text == "Write something"));
    }

    #[test]
    fn read_only_blocks_edits_but_keeps_selection_and_copy() {
        let mut runtime = UiRuntime::new(TextEdit::with_text("hello world").with_read_only(true));
        runtime.layout(viewport()).expect("edit layout succeeds");
        let root = runtime.root();
        runtime
            .focus_widget(root)
            .expect("read-only edit still focuses");

        let _ = runtime.dispatch_event(&command("a"));
        let _ = runtime.dispatch_event(&command("c"));
        assert_eq!(runtime.read_clipboard().as_deref(), Some("hello world"));

        let _ = runtime.dispatch_event(&InputEvent::TextInput("x".into()));
        let _ = runtime.dispatch_event(&key(NamedKey::Backspace, Modifiers::NONE));
        let _ = runtime.dispatch_event(&key(NamedKey::Enter, Modifiers::NONE));
        let _ = runtime.dispatch_event(&command("v"));
        let _ = runtime.dispatch_event(&command("x"));
        let _ = runtime.dispatch_event(&command("z"));
        let edit = runtime.widget_as::<TextEdit>(root).expect("edit exists");
        assert_eq!(edit.text().get(), "hello world");
        assert_eq!(edit.selection(), 0..11);
        assert!(
            edit.accessibility()
                .states
                .contains(AccessibilityState::READ_ONLY)
        );
        assert_eq!(runtime.read_clipboard().as_deref(), Some("hello world"));

        // Caret movement still works and collapses the selection.
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowLeft, Modifiers::NONE));
        assert!(
            runtime
                .widget_as::<TextEdit>(root)
                .unwrap()
                .selection()
                .is_empty()
        );
    }

    #[test]
    fn read_only_state_matches_the_dss_pseudo_class() {
        let mut runtime = UiRuntime::new(TextEdit::with_text("hello"));
        runtime.environment_mut().set_stylesheet(Some(
            StyleSheet::parse("text-edit:read-only { border: 2px solid #00ff00; }")
                .expect("valid DSS"),
        ));
        runtime.layout(viewport()).expect("edit layout succeeds");
        let root = runtime.root();
        runtime
            .widget_mut_as::<TextEdit>(root)
            .expect("edit exists")
            .set_read_only(true);
        let list = paint_list(&mut runtime);
        let border = list
            .commands()
            .iter()
            .find_map(|command| match command {
                DisplayCommand::StrokeRoundedRect { color, width, .. } => Some((*color, *width)),
                _ => None,
            })
            .expect("edit paints a border");
        assert_eq!(border, (Color::rgb(0.0, 1.0, 0.0), 2.0));
    }

    #[test]
    fn secondary_press_reports_the_menu_position() {
        let mut runtime = UiRuntime::new(TextEdit::with_text("alpha beta\ngamma delta"));
        runtime.layout(viewport()).expect("edit layout succeeds");
        let root = runtime.root();
        let requests = Rc::new(RefCell::new(Vec::new()));
        let _subscription = runtime
            .widget_as::<TextEdit>(root)
            .expect("edit exists")
            .context_menu_requested()
            .subscribe({
                let requests = Rc::clone(&requests);
                move |point| requests.borrow_mut().push(*point)
            });
        runtime
            .widget_mut_as::<TextEdit>(root)
            .expect("edit exists")
            .select(0, 5);
        runtime.layout(viewport()).expect("edit relayout succeeds");

        // Inside the selection: keep it.
        let inside = Point::new(12.0, 10.0);
        let _ = runtime.dispatch_event(&secondary_down(inside));
        assert_eq!(
            runtime.widget_as::<TextEdit>(root).unwrap().selection(),
            0..5
        );
        // Outside: the caret moves to the press.
        let outside = Point::new(12.0, 40.0);
        let _ = runtime.dispatch_event(&secondary_down(outside));
        assert!(
            runtime
                .widget_as::<TextEdit>(root)
                .unwrap()
                .selection()
                .is_empty()
        );
        assert_eq!(*requests.borrow(), vec![inside, outside]);
    }

    #[test]
    fn public_editing_api_drives_menu_actions() {
        let mut runtime = UiRuntime::new(TextEdit::with_text("hello world"));
        runtime.layout(viewport()).expect("edit layout succeeds");
        let root = runtime.root();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = runtime
            .widget_as::<TextEdit>(root)
            .expect("edit exists")
            .changed()
            .subscribe({
                let changes = Rc::clone(&changes);
                move |text| changes.borrow_mut().push(text.clone())
            });

        let edit = runtime
            .widget_mut_as::<TextEdit>(root)
            .expect("edit exists");
        edit.select(0, 5);
        assert_eq!(edit.selected_text().as_deref(), Some("hello"));
        assert_eq!(edit.delete_selection().as_deref(), Some("hello"));
        assert!(edit.insert_text("hi"));
        edit.select_all();
        assert_eq!(edit.selected_text().as_deref(), Some("hi world"));
        assert_eq!(edit.text().get(), "hi world");
        assert_eq!(
            *changes.borrow(),
            vec![" world".to_string(), "hi world".to_string()]
        );

        edit.set_read_only(true);
        assert!(!edit.insert_text("!"));
        assert_eq!(edit.delete_selection(), None);
    }
}
