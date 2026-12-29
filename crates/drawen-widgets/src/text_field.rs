use std::time::{Duration, Instant};

use drawen_core::{
    Color, Constraints, FocusChanged, InputEvent, Insets, Key, Modifiers, NamedKey, Point,
    PointerButton, PointerEvent, Rect, Size, TextPreedit, WheelDelta,
};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, DssStyle, EventContext, EventPhase, EventStatus, FocusStyle, LayoutContext,
    LayoutResult, Property, PropertyRegistration, PseudoClass, Signal, StyleTarget, UiEnvironment,
    Widget,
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
///
/// A [`Self::placeholder`] hint paints in muted colors while the value is
/// empty. [`Self::read_only`] keeps the field focusable, selectable, and
/// copyable while blocking edits — distinct from [`Self::enabled`], which
/// stops all interaction. A secondary press places the caret and reports
/// [`Self::context_menu_requested`]; the press also bubbles, so wrapping the
/// field in [`crate::ContextMenu`] opens a menu without extra wiring.
#[doc(alias = "TextInput")]
pub struct TextField {
    editor: TextEditor,
    text: Property<String>,
    enabled: Property<bool>,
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

    /// Returns the placeholder property shared with this field.
    ///
    /// The hint paints in the theme's muted foreground while the value is
    /// empty and never affects the field's size. Bind application state with
    /// `runtime.bind_layout(&field.placeholder(), &state.hint)`.
    pub fn placeholder(&self) -> Property<String> {
        self.placeholder.clone()
    }

    /// Sets the hint shown while the value is empty.
    pub fn set_placeholder(&mut self, placeholder: impl Into<String>) {
        self.placeholder.set(placeholder.into());
    }

    /// Returns this field with a hint shown while the value is empty.
    #[must_use]
    pub fn with_placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.set_placeholder(placeholder);
        self
    }

    /// Returns the read-only property shared with this field.
    ///
    /// A read-only field stays focusable and selectable: caret movement,
    /// selection, and copy keep working while typing, deletion, paste, cut,
    /// and undo are blocked. Unlike [`Self::enabled`], it does not mute the
    /// colors or skip sequential focus; DSS sees `text-field:read-only` and
    /// accessibility reports the read-only state.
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

    /// Returns this field with the supplied read-only state.
    #[must_use]
    pub fn with_read_only(mut self, read_only: bool) -> Self {
        self.set_read_only(read_only);
        self
    }

    /// Returns a signal emitted when a secondary press requests a context
    /// menu, with the press position in the field's local coordinates.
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

    /// Selects the whole value.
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
        let caret = self
            .text_layout
            .caret_rect(self.display_caret(), 1.0)
            .origin
            .x;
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
        properties.layout(&self.placeholder);
        properties.paint(&self.enabled);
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
        self.relayout(environment, None);
        let font_size = font.pixel_size(environment.logical_dpi());
        let width =
            (self.text_layout.size().width() + self.padding.horizontal()).max(DEFAULT_WIDTH);
        let height = (self.text_layout.size().height() + self.padding.vertical())
            .max(font_size + self.padding.vertical());
        let size = constraints.constrain(size(width, height));
        self.viewport = size;
        // The hint shapes only while the value is empty and never affects the
        // field's size; a non-empty value releases the placeholder glyphs.
        self.placeholder_layout = if self.display_text().is_empty() {
            self.placeholder.with(|text| {
                if text.is_empty() {
                    empty_layout()
                } else {
                    let hint_style = TextStyle::new_with_font(
                        font.clone(),
                        environment.theme().muted_foreground(),
                    );
                    environment.text_shaper().layout(text, &hint_style, None)
                }
            })
        } else {
            empty_layout()
        };
        self.ensure_caret_visible();
        LayoutResult::new(size)
    }

    fn style_target(&self) -> StyleTarget {
        let target = StyleTarget::new("text-field");
        if self.is_read_only() {
            target.with_state(PseudoClass::custom("read-only"))
        } else {
            target
        }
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

    fn next_animation_change_in(&self) -> Option<Duration> {
        if !self.is_animating() {
            return None;
        }
        // The caret flips once per blink interval; sleep until the next flip
        // instead of scheduling a full frame loop for a static half-cycle.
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
        if !crate::glass::try_paint_glass_control(context, bounds, radius, background, theme) {
            context.fill_rounded_rect(bounds, radius, background);
        }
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
        context.stroke_rounded_rect(
            bounds,
            crate::glass::glass_corners(radius, theme),
            border_width,
            border,
        );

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
            if self.preedit.is_none()
                && self.editor.text().is_empty()
                && self.placeholder_layout.size().width() > 0.0
            {
                context.draw_text(self.placeholder_layout.clone(), origin);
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
        if !self.is_enabled() {
            return false;
        }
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

impl TextField {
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
                self.press_text(context, pointer);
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
                if self.is_read_only() {
                    return EventStatus::Ignored;
                }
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

    /// A primary press: focus, capture the pointer for drag-selection, and
    /// place the caret (or select a word/value on repeated presses).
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
            self.editor.select_all();
        } else if pointer.modifiers.contains(Modifiers::SHIFT) {
            self.editor
                .move_to(self.hit_test_caret(pointer.position), true);
        } else {
            self.editor.set_caret(self.hit_test_caret(pointer.position));
        }
        self.dragging = true;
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
    use drawen_ui::{LightTheme, StyleSheet, Theme, UiRuntime};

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
            ..Default::default()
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

    fn key(named: NamedKey, modifiers: Modifiers) -> InputEvent {
        InputEvent::KeyDown(KeyEvent {
            key: Key::Named(named),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers,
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
        let _binding = runtime.bind_two_way_layout(&text, &state);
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
        assert!(
            runtime
                .widget_as::<TextField>(root)
                .unwrap()
                .caret_visible()
        );
        runtime.advance_animations(BLINK_INTERVAL);
        assert!(
            !runtime
                .widget_as::<TextField>(root)
                .unwrap()
                .caret_visible()
        );
        runtime.advance_animations(BLINK_INTERVAL);
        assert!(
            runtime
                .widget_as::<TextField>(root)
                .unwrap()
                .caret_visible()
        );

        // Interaction resets the cycle so the caret is visible right away.
        let _ = runtime.dispatch_event(&InputEvent::TextInput("x".into()));
        assert!(
            runtime
                .widget_as::<TextField>(root)
                .unwrap()
                .caret_visible()
        );

        runtime.clear_focus();
        assert!(!runtime.widget_as::<TextField>(root).unwrap().is_animating());
    }

    #[test]
    fn caret_schedules_one_frame_per_blink_half_cycle() {
        let mut runtime = UiRuntime::new(TextField::with_text("hello"));
        runtime.layout(viewport()).expect("field layout succeeds");
        let root = runtime.root();
        assert_eq!(runtime.next_frame_in(), None);

        runtime.focus_widget(root).expect("field focuses");
        // Snap the focus transition so only the caret blink remains.
        runtime.settle_animations();
        // A fresh caret is visible; the next flip is a full interval away, so
        // the runtime sleeps instead of scheduling a 60 fps loop.
        assert_eq!(runtime.next_frame_in(), Some(BLINK_INTERVAL));

        runtime.advance_animations(BLINK_INTERVAL / 2);
        assert_eq!(runtime.next_frame_in(), Some(BLINK_INTERVAL / 2));

        // Crossing the boundary flips the caret and restarts the wait.
        runtime.advance_animations(BLINK_INTERVAL / 2);
        assert!(
            !runtime
                .widget_as::<TextField>(root)
                .unwrap()
                .caret_visible()
        );
        assert_eq!(runtime.next_frame_in(), Some(BLINK_INTERVAL));

        runtime.clear_focus();
        runtime.settle_animations();
        assert_eq!(runtime.next_frame_in(), None);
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

    #[test]
    fn placeholder_paints_while_empty_and_yields_to_text() {
        let mut runtime = UiRuntime::new(TextField::new().with_placeholder("Type here"));
        runtime.layout(viewport()).expect("field layout succeeds");
        let root = runtime.root();
        let texts = painted_texts(&paint_list(&mut runtime));
        assert!(texts.iter().any(|(text, color)| text == "Type here"
            && *color == LightTheme.muted_foreground()));

        runtime
            .widget_mut_as::<TextField>(root)
            .expect("field exists")
            .set_text("hello");
        runtime.layout(viewport()).expect("field relayout succeeds");
        let texts = painted_texts(&paint_list(&mut runtime));
        assert!(!texts.iter().any(|(text, _)| text == "Type here"));
    }

    #[test]
    fn read_only_blocks_edits_but_keeps_selection_and_copy() {
        let mut runtime = UiRuntime::new(TextField::with_text("hello").with_read_only(true));
        runtime.layout(viewport()).expect("field layout succeeds");
        let root = runtime.root();
        runtime
            .focus_widget(root)
            .expect("read-only field still focuses");

        let _ = runtime.dispatch_event(&command("a"));
        let _ = runtime.dispatch_event(&command("c"));
        assert_eq!(runtime.read_clipboard().as_deref(), Some("hello"));

        let _ = runtime.dispatch_event(&InputEvent::TextInput("x".into()));
        let _ = runtime.dispatch_event(&key(NamedKey::Backspace, Modifiers::NONE));
        let _ = runtime.dispatch_event(&command("v"));
        let _ = runtime.dispatch_event(&command("x"));
        let _ = runtime.dispatch_event(&command("z"));
        let field = runtime.widget_as::<TextField>(root).expect("field exists");
        assert_eq!(field.text().get(), "hello");
        assert_eq!(field.selection(), 0..5);
        assert!(
            field
                .accessibility()
                .states
                .contains(AccessibilityState::READ_ONLY)
        );
        assert_eq!(runtime.read_clipboard().as_deref(), Some("hello"));

        // Caret movement still works and collapses the selection.
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowLeft, Modifiers::NONE));
        assert!(
            runtime
                .widget_as::<TextField>(root)
                .unwrap()
                .selection()
                .is_empty()
        );
    }

    #[test]
    fn read_only_state_matches_the_dss_pseudo_class() {
        let mut runtime = UiRuntime::new(TextField::with_text("hello"));
        runtime.environment_mut().set_stylesheet(Some(
            StyleSheet::parse("text-field:read-only { border: 2px solid #00ff00; }")
                .expect("valid DSS"),
        ));
        runtime.layout(viewport()).expect("field layout succeeds");
        let root = runtime.root();
        runtime
            .widget_mut_as::<TextField>(root)
            .expect("field exists")
            .set_read_only(true);
        let list = paint_list(&mut runtime);
        let border = list
            .commands()
            .iter()
            .find_map(|command| match command {
                DisplayCommand::StrokeRoundedRect { color, width, .. } => Some((*color, *width)),
                _ => None,
            })
            .expect("field paints a border");
        assert_eq!(border, (Color::rgb(0.0, 1.0, 0.0), 2.0));
    }

    #[test]
    fn secondary_press_reports_the_menu_position() {
        let mut runtime = UiRuntime::new(TextField::with_text("alpha beta"));
        runtime.layout(viewport()).expect("field layout succeeds");
        let root = runtime.root();
        let requests = Rc::new(RefCell::new(Vec::new()));
        let _subscription = runtime
            .widget_as::<TextField>(root)
            .expect("field exists")
            .context_menu_requested()
            .subscribe({
                let requests = Rc::clone(&requests);
                move |point| requests.borrow_mut().push(*point)
            });
        runtime
            .widget_mut_as::<TextField>(root)
            .expect("field exists")
            .select(0, 5);
        runtime.layout(viewport()).expect("field relayout succeeds");

        // Inside the selection: keep it.
        let inside = Point::new(12.0, 12.0);
        let _ = runtime.dispatch_event(&secondary_down(inside));
        assert_eq!(
            runtime.widget_as::<TextField>(root).unwrap().selection(),
            0..5
        );
        // Outside: the caret moves to the press.
        let outside = Point::new(100.0, 12.0);
        let _ = runtime.dispatch_event(&secondary_down(outside));
        assert!(
            runtime
                .widget_as::<TextField>(root)
                .unwrap()
                .selection()
                .is_empty()
        );
        assert_eq!(*requests.borrow(), vec![inside, outside]);
    }

    #[test]
    fn public_editing_api_drives_menu_actions() {
        let mut runtime = UiRuntime::new(TextField::with_text("hello world"));
        runtime.layout(viewport()).expect("field layout succeeds");
        let root = runtime.root();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = runtime
            .widget_as::<TextField>(root)
            .expect("field exists")
            .changed()
            .subscribe({
                let changes = Rc::clone(&changes);
                move |text| changes.borrow_mut().push(text.clone())
            });

        let field = runtime
            .widget_mut_as::<TextField>(root)
            .expect("field exists");
        field.select(0, 5);
        assert_eq!(field.selected_text().as_deref(), Some("hello"));
        assert_eq!(field.delete_selection().as_deref(), Some("hello"));
        assert!(field.insert_text("hi"));
        field.select_all();
        assert_eq!(field.selected_text().as_deref(), Some("hi world"));
        assert_eq!(field.text().get(), "hi world");
        assert_eq!(
            *changes.borrow(),
            vec![" world".to_string(), "hi world".to_string()]
        );

        field.set_read_only(true);
        assert!(!field.insert_text("!"));
        assert_eq!(field.delete_selection(), None);
    }
}
