use std::time::{Duration, Instant};

use drawen_core::{
    Color, Constraints, FocusChanged, InputEvent, Insets, Key, Modifiers, NamedKey, Point,
    PointerButton, Rect, Size, TextPreedit, WheelDelta,
};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, DssStyle, EventContext, EventPhase, EventStatus, FocusStyle, LayoutContext,
    LayoutResult, Property, PropertyRegistration, Signal, StyleTarget, UiEnvironment, Widget,
};

use crate::text_editor::{TextEditor, normalize};

const DEFAULT_WIDTH: f32 = 120.0;
const HORIZONTAL_PADDING: f32 = 8.0;
const VERTICAL_PADDING: f32 = 6.0;
const BORDER_WIDTH: f32 = 1.0;
const DOUBLE_CLICK_INTERVAL: Duration = Duration::from_millis(400);
const BLINK_INTERVAL: Duration = Duration::from_millis(530);

/// A single-line editable text control.
///
/// The control supports grapheme-cluster caret movement, shift and pointer
/// selection, clipboard operations, undo and redo, input-method preedit, and
/// horizontal scrolling when the value is wider than the control. Double-click
/// selects a word, triple-click selects the whole value, and the caret blinks
/// while focused. Text is committed through [`InputEvent::TextInput`], which
/// keeps keyboard layout and input-method handling in the platform adapter.
///
/// The text is a [`Property`]: bind application state to it with
/// `runtime.bind_layout(&field.text(), &state.text)`, or keep state and field
/// equal in both directions with `runtime.bind_two_way_layout(&field.text(),
/// &state.text)` so user edits flow back into state. Text changes the control's
/// size, so use the layout forms. A binding copy replaces the text and resets
/// the caret and undo history; user edits keep the caret and update the
/// property, and the two-way cycle deduplicates the equal copy back, so the
/// caret survives. Read the scalar with `field.text().get()`.
pub struct TextField {
    editor: TextEditor,
    text: Property<String>,
    enabled: Property<bool>,
    changed: Signal<String>,
    focused: bool,
    preedit: Option<TextPreedit>,
    preedit_display: Option<PreeditDisplay>,
    text_layout: TextLayout,
    text_style: TextStyle,
    padding: Insets,
    viewport: Size,
    scroll_x: f32,
    dragging: bool,
    last_click: Option<(Instant, Point)>,
    click_count: u32,
    blink_elapsed: Duration,
    blink_enabled: bool,
}

/// The composited preedit string, cached while an input method is composing.
/// Without preedit the widget reads the editor's buffer directly, so caret
/// moves and paints never clone the value.
struct PreeditDisplay {
    revision: u64,
    anchor: usize,
    focus: usize,
    preedit: TextPreedit,
    text: String,
    caret: usize,
}

impl TextField {
    /// Creates an empty text field.
    #[must_use]
    pub fn new() -> Self {
        Self::with_text("")
    }

    /// Creates a text field with `text` as its initial value.
    #[must_use]
    pub fn with_text(text: impl Into<String>) -> Self {
        let editor = TextEditor::with_text(false, text);
        let text_property = Property::normalized(editor.text().to_owned(), |text: String| {
            normalize(false, &text)
        });
        Self {
            editor,
            text: text_property,
            enabled: Property::new(true),
            changed: Signal::new(),
            focused: false,
            preedit: None,
            preedit_display: None,
            text_layout: empty_layout(),
            text_style: TextStyle::new(1.0, Color::BLACK),
            padding: default_padding(),
            viewport: Size::ZERO,
            scroll_x: 0.0,
            dragging: false,
            last_click: None,
            click_count: 0,
            blink_elapsed: Duration::ZERO,
            blink_enabled: true,
        }
    }

    /// Returns the text property shared with this field.
    ///
    /// The stored value is the current text with line breaks stripped. Every
    /// write is normalized, including `UiRuntime::bind` copies. Bind state with
    /// `runtime.bind_layout(&field.text(), &state.text)` and read the scalar with
    /// `field.text().get()`. The property's `changed` signal fires on every write;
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
        self.scroll_x = 0.0;
        self.refresh_display();
    }

    /// Returns the current caret position in Unicode scalar values.
    #[must_use]
    pub fn cursor(&self) -> usize {
        self.editor.text()[..self.editor.focus()].chars().count()
    }

    /// Sets the caret position in Unicode scalar values, clamping it to the text.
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

    /// Returns the enabled property shared with this field.
    ///
    /// A disabled field ignores pointer, keyboard, and text input, skips
    /// sequential focus, reports the disabled accessibility state (styled as
    /// `text-field:disabled` in DSS), and paints muted colors. Bind
    /// application state to it with
    /// `runtime.bind(&field.enabled(), &state.editable)`.
    pub fn enabled(&self) -> Property<bool> {
        self.enabled.clone()
    }

    /// Returns whether the field accepts editing.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled.get()
    }

    /// Sets whether the field accepts editing.
    ///
    /// Disabling ends an in-flight drag selection. The text stays readable
    /// and copyable through application code; only user interaction stops.
    /// When the property is watched or bound through the runtime, the change
    /// invalidates paint.
    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled.set(enabled) && !enabled {
            self.dragging = false;
        }
    }

    /// Returns this field with the supplied enabled state.
    #[must_use]
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.set_enabled(enabled);
        self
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
            self.scroll_x = 0.0;
        }
    }

    fn text_origin(&self) -> Point {
        Point::new(self.padding.left, self.padding.top)
    }

    /// Whether the caret is in its visible half of the blink cycle. Interaction
    /// resets the cycle, so the caret is always shown right after an edit.
    fn caret_visible(&self) -> bool {
        !self.blink_enabled
            || (self.blink_elapsed.as_millis() / BLINK_INTERVAL.as_millis()).is_multiple_of(2)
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

    fn relayout(&mut self, environment: &UiEnvironment, width: Option<f32>) {
        self.text_layout =
            environment
                .text_shaper()
                .layout(self.display_text(), &self.text_style, width);
    }

    fn ensure_caret_visible(&mut self) {
        let caret = self.text_layout.caret_rect(self.display_caret(), 1.0).origin.x;
        let width = (self.viewport.width() - self.padding.horizontal()).max(1.0);
        if caret < self.scroll_x {
            self.scroll_x = caret;
        } else if caret + 1.0 > self.scroll_x + width {
            self.scroll_x = caret + 1.0 - width;
        }
        self.scroll_x = self.scroll_x.max(0.0);
    }

    fn hit_test_caret(&self, position: Point) -> usize {
        let origin = self.text_origin();
        self.text_layout.byte_at_point(Point::new(
            position.x - origin.x + self.scroll_x,
            position.y - origin.y,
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

    /// Applies `edit`, notifying listeners when the text changed.
    fn apply_edit(
        &mut self,
        context: &mut EventContext<'_>,
        edit: impl FnOnce(&mut TextEditor) -> bool,
    ) -> bool {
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
        if !self.copy(context) {
            return false;
        }
        self.apply_edit(context, TextEditor::delete_selection);
        true
    }

    fn paste(&mut self, context: &mut EventContext<'_>) -> bool {
        let Some(text) = context.read_clipboard() else {
            return false;
        };
        self.apply_edit(context, |editor| editor.insert(&text));
        true
    }
}

impl Default for TextField {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for TextField {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.text);
        properties.paint(&self.enabled);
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
        self.relayout(environment, None);
        let font_size = font.pixel_size(environment.logical_dpi());
        let width =
            (self.text_layout.size().width() + self.padding.horizontal()).max(DEFAULT_WIDTH);
        let height = (self.text_layout.size().height() + self.padding.vertical())
            .max(font_size + self.padding.vertical());
        let size = constraints.constrain(size(width, height));
        self.viewport = size;
        self.ensure_caret_visible();
        LayoutResult::new(size)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("text-field")
    }

    fn advance_animation(&mut self, delta: Duration, settle: bool) -> bool {
        if settle || !self.focused || !self.blink_enabled || !self.is_enabled() {
            return false;
        }
        let before = self.caret_visible();
        self.blink_elapsed = self.blink_elapsed.saturating_add(delta);
        before != self.caret_visible()
    }

    fn is_animating(&self) -> bool {
        self.focused && self.blink_enabled && self.is_enabled()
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
        let enabled = self.is_enabled();
        let foreground = if enabled {
            style.foreground_or(theme.foreground())
        } else {
            style.foreground_or(theme.disabled_foreground())
        };
        let accent = style.accent_or(theme.accent());
        let transition = context.transition();
        let background = style.background_or(theme.surface());
        let background = if enabled {
            background
        } else {
            background.mix(theme.disabled_foreground(), 0.25)
        };
        context.fill_rounded_rect(bounds, radius, background);
        let border = style.border.map_or_else(
            || {
                if enabled {
                    // Hover strengthens the outline toward the foreground;
                    // focus still wins and tints it with the accent.
                    let idle = theme
                        .border()
                        .mix(theme.foreground(), 0.25 * transition.hover());
                    transition.focus_color(idle, accent)
                } else {
                    theme.border()
                }
            },
            |border| border.color,
        );
        let border_width = style.border.map_or(BORDER_WIDTH, |border| border.width);
        context.stroke_rounded_rect(bounds, radius, border_width, border);

        let text_bounds = bounds.inset(self.padding);
        let origin = Point::new(text_bounds.origin.x - self.scroll_x, text_bounds.origin.y);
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
            context.draw_text(layout.clone(), origin);
            if self.focused && enabled && self.caret_visible() {
                let caret_rect = layout.caret_rect(self.display_caret(), 1.0);
                context.fill_rect(
                    Rect::new(
                        Point::new(caret_rect.origin.x + origin.x, text_bounds.origin.y),
                        size(1.0, text_bounds.size.height().max(caret_rect.size.height())),
                    ),
                    accent,
                );
            }
        });
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        self.reconcile_text();
        if !self.is_enabled() && !matches!(event, InputEvent::FocusChanged(_)) {
            return EventStatus::Ignored;
        }
        let status = self.handle_event_inner(context, event);
        if status == EventStatus::Handled {
            self.blink_elapsed = Duration::ZERO;
        }
        self.refresh_display();
        status
    }

    fn ime_cursor_area(&self) -> Option<Rect> {
        if !self.focused || !self.is_enabled() {
            return None;
        }
        let caret = self.text_layout.caret_rect(self.display_caret(), 1.0);
        Some(Rect::new(
            Point::new(
                self.padding.left + caret.origin.x - self.scroll_x,
                self.padding.top + caret.origin.y,
            ),
            size(1.0, caret.size.height().max(1.0)),
        ))
    }

    fn focus_style(&self) -> Option<FocusStyle> {
        // The border already tints toward the accent on focus.
        Some(FocusStyle::None)
    }

    fn accepts_focus(&self) -> bool {
        self.is_enabled()
    }

    fn accessibility(&self) -> Accessibility {
        if !self.is_enabled() {
            return Accessibility::new(AccessibilityRole::TextField)
                .with_value(self.editor.text())
                .with_states(AccessibilityState::DISABLED);
        }
        let mut accessibility = Accessibility::new(AccessibilityRole::TextField)
            .with_value(self.editor.text())
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(
                AccessibilityActions::FOCUS
                    | AccessibilityActions::SET_VALUE
                    | AccessibilityActions::SELECT,
            );
        if self.editor.has_selection() {
            accessibility =
                accessibility.with_text_selection(self.editor.anchor(), self.editor.focus());
        }
        accessibility
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        if !self.is_enabled() {
            return false;
        }
        match action {
            AccessibilityAction::SetValue(value) => {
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

impl TextField {
    fn handle_event_inner(
        &mut self,
        context: &mut EventContext<'_>,
        event: &InputEvent,
    ) -> EventStatus {
        match event {
            InputEvent::PointerDown(pointer) => {
                if pointer.button != Some(PointerButton::Primary) {
                    return EventStatus::Ignored;
                }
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
                    self.editor.select_all();
                } else if pointer.modifiers.contains(Modifiers::SHIFT) {
                    self.editor
                        .move_to(self.hit_test_caret(pointer.position), true);
                } else {
                    self.editor.set_caret(self.hit_test_caret(pointer.position));
                }
                self.dragging = true;
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerMove(pointer) => {
                if !self.dragging || !pointer.buttons.contains_button(PointerButton::Primary) {
                    return EventStatus::Ignored;
                }
                self.editor
                    .move_to(self.hit_test_caret(pointer.position), true);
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
                self.preedit = (!preedit.text.is_empty()).then(|| preedit.clone());
                context.request_layout();
                EventStatus::Handled
            }
            InputEvent::Wheel(wheel) => {
                let delta = match wheel.delta {
                    WheelDelta::Pixels(delta) => delta,
                    WheelDelta::Lines(delta) => Point::new(delta.x * 24.0, delta.y * 24.0),
                };
                let total_width = self.text_layout.size().width() + self.padding.horizontal();
                if total_width <= self.viewport.width() {
                    return EventStatus::Ignored;
                }
                let old = self.scroll_x;
                self.scroll_x = (self.scroll_x - delta.y - delta.x).max(0.0);
                context.request_redraw();
                if (self.scroll_x - old).abs() > f32::EPSILON {
                    // Consumed the scroll; do not also scroll an ancestor.
                    context.stop_propagation();
                }
                EventStatus::Handled
            }
            InputEvent::KeyDown(key) => self.handle_key(context, key),
            InputEvent::FocusChanged(FocusChanged { focused }) => {
                self.focused = *focused == Some(context.current_target());
                if !self.focused {
                    self.dragging = false;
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
            Key::Named(NamedKey::Home) => {
                self.editor.move_to(0, extend);
                self.ensure_caret_visible();
                context.request_redraw();
                EventStatus::Handled
            }
            Key::Named(NamedKey::End) => {
                self.editor.move_to(self.editor.text().len(), extend);
                self.ensure_caret_visible();
                context.request_redraw();
                EventStatus::Handled
            }
            Key::Named(NamedKey::Enter | NamedKey::Tab) => EventStatus::Ignored,
            _ if command => {
                let handled = match &key.key {
                    Key::Character(character) if character.eq_ignore_ascii_case("a") => {
                        self.editor.select_all();
                        true
                    }
                    Key::Character(character) if character.eq_ignore_ascii_case("c") => {
                        self.copy(context)
                    }
                    Key::Character(character) if character.eq_ignore_ascii_case("x") => {
                        self.cut(context)
                    }
                    Key::Character(character) if character.eq_ignore_ascii_case("v") => {
                        self.paste(context)
                    }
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
            _ => EventStatus::Ignored,
        }
    }
}

pub(crate) fn is_word_character(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

pub(crate) fn byte_index(text: &str, character_index: usize) -> usize {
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
    Size::new(width, height).expect("text field sizes are non-negative and not NaN")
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
    use drawen_ui::{LightTheme, Theme, UiRuntime};

    use super::*;

    fn viewport() -> Constraints {
        Constraints::tight(Size::new(200.0, 40.0).expect("valid size")).expect("valid constraints")
    }

    fn paint_list(runtime: &mut UiRuntime) -> DisplayList {
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("field paint succeeds");
        list
    }

    fn border_color(list: &DisplayList) -> Color {
        list.commands()
            .iter()
            .find_map(|command| match command {
                DisplayCommand::StrokeRoundedRect { color, .. } => Some(*color),
                _ => None,
            })
            .expect("field should record a rounded stroke command")
    }

    fn pointer_move(position: Point) -> InputEvent {
        InputEvent::PointerMove(PointerEvent {
            pointer_id: PointerId(1),
            position,
            button: None,
            buttons: PointerButtons::NONE,
            modifiers: Modifiers::NONE,
        })
    }

    fn pointer_down(position: Point) -> InputEvent {
        InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position,
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
        })
    }

    fn pointer_up(position: Point) -> InputEvent {
        InputEvent::PointerUp(PointerEvent {
            pointer_id: PointerId(1),
            position,
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::NONE,
            modifiers: Modifiers::NONE,
        })
    }

    fn key(named: NamedKey, modifiers: Modifiers) -> InputEvent {
        InputEvent::KeyDown(KeyEvent {
            key: Key::Named(named),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers,
        })
    }

    #[test]
    fn disabled_field_ignores_user_input() {
        let field = TextField::with_text("hello").with_enabled(false);
        let text = field.text();
        let enabled = field.enabled();
        let mut runtime = UiRuntime::new(field);
        runtime.layout(viewport()).expect("field layout succeeds");

        let _ = runtime.dispatch_event(&InputEvent::TextInput("X".into()));
        assert_eq!(text.get(), "hello");
        assert!(
            runtime
                .widget_as::<TextField>(runtime.root())
                .expect("root is the field")
                .accessibility()
                .states
                .contains(AccessibilityState::DISABLED)
        );

        // Re-enabling through the property restores editing.
        enabled.set(true);
        runtime.invalidate_layout();
        runtime.layout(viewport()).expect("field layout succeeds");
        runtime.focus_widget(runtime.root()).expect("field focuses");
        let _ = runtime.dispatch_event(&InputEvent::TextInput("X".into()));
        assert!(text.get().contains('X'));
    }

    #[test]
    fn hover_strengthens_the_border_and_focus_tints_it() {
        let mut runtime = UiRuntime::with_environment(
            TextField::new(),
            drawen_ui::UiEnvironment::new(LightTheme),
        );
        runtime.layout(viewport()).expect("field layout succeeds");
        assert_eq!(border_color(&paint_list(&mut runtime)), LightTheme.border());

        let _ = runtime.dispatch_event(&pointer_move(Point::new(10.0, 10.0)));
        runtime.advance_animations(LightTheme.animation_duration());
        let hovered = border_color(&paint_list(&mut runtime));
        let expected = LightTheme.border().mix(LightTheme.foreground(), 0.25);
        assert!((hovered.red - expected.red).abs() < 0.01);
        assert!((hovered.green - expected.green).abs() < 0.01);
        assert!((hovered.blue - expected.blue).abs() < 0.01);

        runtime.focus_widget(runtime.root()).expect("field focuses");
        runtime.advance_animations(LightTheme.animation_duration());
        let focused = border_color(&paint_list(&mut runtime));
        assert!((focused.red - LightTheme.accent().red).abs() < 0.01);
        assert!((focused.green - LightTheme.accent().green).abs() < 0.01);
        assert!((focused.blue - LightTheme.accent().blue).abs() < 0.01);
    }

    #[test]
    fn focused_field_paints_no_runtime_ring() {
        let mut runtime = UiRuntime::new(TextField::new());
        runtime.layout(viewport()).expect("field layout succeeds");
        runtime.focus_widget(runtime.root()).expect("field focuses");
        runtime.settle_animations();
        let list = paint_list(&mut runtime);
        // The border tint is the field's own focus indicator; the runtime
        // adds no outline on top of it.
        let strokes: Vec<Color> = list
            .commands()
            .iter()
            .filter_map(|command| match command {
                DisplayCommand::StrokeRoundedRect { color, .. } => Some(*color),
                _ => None,
            })
            .collect();
        assert_eq!(strokes.len(), 1);
        let accent = LightTheme.accent();
        let border = strokes[0];
        assert!((border.red - accent.red).abs() < 0.01);
        assert!((border.green - accent.green).abs() < 0.01);
        assert!((border.blue - accent.blue).abs() < 0.01);
    }

    #[test]
    fn bound_text_follows_application_state() {
        let state = Property::new("hello".to_string());
        let field = TextField::with_text("hello");
        let text = field.text();
        let mut runtime = UiRuntime::new(field);
        let _binding = runtime.bind_layout(&text, &state);
        runtime.layout(viewport()).expect("field layout succeeds");
        assert_eq!(text.get(), "hello");

        // A binding copy replaces the text; the next paint reconciles the editor.
        state.set("world!".to_string());
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint after a bound text change succeeds");
        assert_eq!(text.get(), "world!");

        // Line breaks are stripped for a single-line field, even on a bind copy.
        state.set("a\nb".to_string());
        assert_eq!(text.get(), "ab");
    }

    #[test]
    fn set_text_emits_property_changed_but_not_user_changed() {
        let field = TextField::new();
        let text = field.text();
        let property_changes = Rc::new(RefCell::new(Vec::new()));
        let user_changes = Rc::new(RefCell::new(Vec::new()));
        let _property = text.subscribe({
            let property_changes = Rc::clone(&property_changes);
            move |value| property_changes.borrow_mut().push(value.clone())
        });
        let _user = field.changed().subscribe({
            let user_changes = Rc::clone(&user_changes);
            move |value| user_changes.borrow_mut().push(value.clone())
        });
        let mut runtime = UiRuntime::new(field);
        runtime.layout(viewport()).expect("field layout succeeds");
        runtime.focus_widget(runtime.root()).expect("field focuses");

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
        let mut field = TextField::with_text("hello");
        field.set_cursor(2);
        let text = field.text();
        let mut runtime = UiRuntime::new(field);
        runtime.layout(viewport()).expect("field layout succeeds");
        runtime.focus_widget(runtime.root()).expect("field focuses");

        let _ = runtime.dispatch_event(&InputEvent::TextInput("X".into()));
        // Inserting at the caret (not appending) proves the user edit preserved
        // the caret instead of reconciling it to the end of the text.
        assert_eq!(text.get(), "heXllo");
    }

    #[test]
    fn two_way_bindings_converge_and_preserve_the_caret() {
        let state = Property::new("hello".to_string());
        let mut field = TextField::with_text("hello");
        field.set_cursor(2);
        let text = field.text();
        let mut runtime = UiRuntime::new(field);
        // The two-way sugar is two opposite bindings: state -> field and
        // field -> state, converging through equal-write deduplication.
        let (_to_field, _to_state) = runtime.bind_two_way_layout(&text, &state);
        runtime.layout(viewport()).expect("field layout succeeds");
        runtime.focus_widget(runtime.root()).expect("field focuses");

        // A user edit flows field -> state through the reverse binding.
        let _ = runtime.dispatch_event(&InputEvent::TextInput("X".into()));
        assert_eq!(text.get(), "heXllo");
        assert_eq!(state.get(), "heXllo");

        // The forward copy of the same value is deduplicated, so reconciliation
        // is a no-op and the caret survives the next layout. A second edit then
        // inserts at the caret rather than appending at the end.
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        let _ = runtime.dispatch_event(&InputEvent::TextInput("Y".into()));
        assert_eq!(text.get(), "heXYllo");
        assert_eq!(state.get(), "heXYllo");
    }

    #[test]
    fn triple_click_selects_the_whole_value() {
        let mut runtime = UiRuntime::new(TextField::with_text("alpha beta"));
        runtime.layout(viewport()).expect("field layout succeeds");
        runtime.focus_widget(runtime.root()).expect("field focuses");
        let position = Point::new(20.0, 12.0);
        for _ in 0..3 {
            let _ = runtime.dispatch_event(&pointer_down(position));
            let _ = runtime.dispatch_event(&pointer_up(position));
        }
        let field = runtime
            .widget_as::<TextField>(runtime.root())
            .expect("field exists");
        assert_eq!(field.selection(), 0..10);
    }

    #[test]
    fn caret_blinks_while_focused_and_freezes_unfocused() {
        let mut runtime = UiRuntime::new(TextField::with_text("hello"));
        runtime.layout(viewport()).expect("field layout succeeds");
        let root = runtime.root();
        assert!(!runtime.widget_as::<TextField>(root).unwrap().is_animating());

        runtime.focus_widget(root).expect("field focuses");
        assert!(runtime.widget_as::<TextField>(root).unwrap().is_animating());
        assert!(runtime.widget_as::<TextField>(root).unwrap().caret_visible());
        runtime.advance_animations(BLINK_INTERVAL);
        assert!(!runtime.widget_as::<TextField>(root).unwrap().caret_visible());
        runtime.advance_animations(BLINK_INTERVAL);
        assert!(runtime.widget_as::<TextField>(root).unwrap().caret_visible());

        // Interaction resets the cycle so the caret is visible right away.
        let _ = runtime.dispatch_event(&InputEvent::TextInput("x".into()));
        assert!(runtime.widget_as::<TextField>(root).unwrap().caret_visible());

        runtime.clear_focus();
        assert!(!runtime.widget_as::<TextField>(root).unwrap().is_animating());
    }

    #[test]
    fn selection_and_cursor_use_scalar_values() {
        let mut field = TextField::with_text("héllo");
        field.set_cursor(3);
        assert_eq!(field.cursor(), 3);
        field.select(1, 4);
        assert_eq!(field.selection(), 1..4);
        assert_eq!(field.editor.selected_text(), Some("éll"));
    }

    #[test]
    fn ctrl_arrows_move_by_word_and_home_end_jump_the_value() {
        let mut runtime = UiRuntime::new(TextField::with_text("alpha beta gamma"));
        runtime.layout(viewport()).expect("field layout succeeds");
        let root = runtime.root();
        runtime.focus_widget(root).expect("field focuses");
        let cursor = |runtime: &UiRuntime| {
            runtime
                .widget_as::<TextField>(root)
                .expect("field exists")
                .cursor()
        };

        // The caret starts at the end; Ctrl+Arrow walks word boundaries.
        assert_eq!(cursor(&runtime), 16);
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowLeft, Modifiers::CONTROL));
        assert_eq!(cursor(&runtime), 11);
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowLeft, Modifiers::CONTROL));
        assert_eq!(cursor(&runtime), 6);
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowRight, Modifiers::CONTROL));
        assert_eq!(cursor(&runtime), 11);

        // Home/End jump the whole single-line value.
        let _ = runtime.dispatch_event(&key(NamedKey::Home, Modifiers::NONE));
        assert_eq!(cursor(&runtime), 0);
        let _ = runtime.dispatch_event(&key(NamedKey::End, Modifiers::NONE));
        assert_eq!(cursor(&runtime), 16);

        // Shift extends the selection by the same word step.
        let _ = runtime.dispatch_event(&key(
            NamedKey::ArrowLeft,
            Modifiers::CONTROL | Modifiers::SHIFT,
        ));
        let field = runtime.widget_as::<TextField>(root).expect("field exists");
        assert_eq!(field.selection(), 11..16);
    }
}
