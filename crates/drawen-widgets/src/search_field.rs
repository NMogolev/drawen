//! A single-line search input with an icon, clear button, and debounced signal.

use std::time::{Duration, Instant};

use drawen_core::{
    Affine, Color, Constraints, FocusChanged, InputEvent, Insets, Key, KeyEvent, Modifiers,
    NamedKey, Point, PointerButton, PointerId, Rect, Size, TextPreedit, WheelDelta,
};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, DssStyle, EventContext, EventPhase, EventStatus, FocusStyle, LayoutContext,
    LayoutResult, Property, PropertyRegistration, Signal, StyleTarget, UiEnvironment, Widget,
};

use crate::text_editor::{TextEditor, normalize};
use crate::text_field::{byte_index, is_word_character};

const DEFAULT_WIDTH: f32 = 200.0;
const HORIZONTAL_PADDING: f32 = 8.0;
const VERTICAL_PADDING: f32 = 6.0;
const BORDER_WIDTH: f32 = 1.0;
const ICON_SIDE: f32 = 16.0;
const ICON_GAP: f32 = 6.0;
const CLEAR_GAP: f32 = 4.0;
const DOUBLE_CLICK_INTERVAL: Duration = Duration::from_millis(400);
const DEFAULT_DEBOUNCE: Duration = Duration::from_millis(300);

/// A single-line search input with a magnifier icon, a clear button, and a
/// debounced query signal.
///
/// This is a dedicated widget, not a [`crate::TextField`] variant: it owns the
/// search chrome and the debounce timer. Typing updates [`Self::query`] and
/// emits [`Self::changed`] on every keystroke; after the query stays quiet for
/// the debounce interval, [`Self::debounced`] emits the latest text. Enter
/// emits [`Self::submitted`] immediately, and the clear button (or Escape)
/// empties the query and emits [`Self::cleared`] with the previous text.
/// Submitting or clearing cancels any pending debounce.
///
/// The debounce countdown advances through `Widget::advance_animation`, which
/// must not emit application signals; the widget queues the delivery there and
/// flushes it from `Widget::deliver_deferred` at a frame boundary. The timer
/// keeps elapsing while the window is hidden, so a query typed before
/// minimizing still reaches the application. With a zero debounce the signal
/// is delivered at the next frame boundary after each edit.
///
/// The query is a [`Property<String>`]: bind application state with
/// `runtime.bind(&field.query(), &state.query)`. Every write strips line
/// breaks, including `UiRuntime::bind` copies. A binding copy replaces the
/// text, resets the caret, and cancels any pending debounce; user edits keep
/// the caret. Read the scalar with `field.query().get()`.
pub struct SearchField {
    editor: TextEditor,
    query: Property<String>,
    changed: Signal<String>,
    debounced: Signal<String>,
    submitted: Signal<String>,
    cleared: Signal<String>,
    placeholder: String,
    debounce: Duration,
    remaining: Option<Duration>,
    pending: Option<String>,
    delivery: Option<String>,
    focused: bool,
    preedit: Option<TextPreedit>,
    text_layout: TextLayout,
    placeholder_layout: TextLayout,
    text_style: TextStyle,
    padding: Insets,
    viewport: Size,
    text_rect: Rect,
    clear_rect: Rect,
    scroll_x: f32,
    dragging: bool,
    pressed_clear: Option<PointerId>,
    last_click: Option<(Instant, Point)>,
}

impl SearchField {
    /// Creates an empty search field with the default 300 ms debounce.
    #[must_use]
    pub fn new() -> Self {
        Self::with_query("")
    }

    /// Creates a search field with `query` as its initial text.
    #[must_use]
    pub fn with_query(query: impl Into<String>) -> Self {
        let editor = TextEditor::with_text(false, query);
        let query_property = Property::normalized(editor.text().to_owned(), |text: String| {
            normalize(false, &text)
        });
        Self {
            editor,
            query: query_property,
            changed: Signal::new(),
            debounced: Signal::new(),
            submitted: Signal::new(),
            cleared: Signal::new(),
            placeholder: "Search".to_string(),
            debounce: DEFAULT_DEBOUNCE,
            remaining: None,
            pending: None,
            delivery: None,
            focused: false,
            preedit: None,
            text_layout: empty_layout(),
            placeholder_layout: empty_layout(),
            text_style: TextStyle::new(1.0, Color::BLACK),
            padding: default_padding(),
            viewport: Size::ZERO,
            text_rect: empty_rect(),
            clear_rect: empty_rect(),
            scroll_x: 0.0,
            dragging: false,
            pressed_clear: None,
            last_click: None,
        }
    }

    /// Returns this field with an explicit placeholder shown while empty.
    #[must_use]
    pub fn with_placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    /// Returns this field with an explicit debounce interval. A zero interval
    /// delivers [`Self::debounced`] at the next frame boundary after each edit.
    #[must_use]
    pub fn with_debounce(mut self, debounce: Duration) -> Self {
        self.debounce = debounce;
        self
    }

    /// Returns the query property shared with this field.
    ///
    /// Every write strips line breaks, including `UiRuntime::bind` copies. The
    /// property's `changed` signal fires on every write; [`Self::changed`]
    /// fires only on user keystrokes. Read the scalar with
    /// `field.query().get()`.
    pub fn query(&self) -> Property<String> {
        self.query.clone()
    }

    /// Returns a signal emitted after each user keystroke changes the query.
    #[must_use]
    pub fn changed(&self) -> Signal<String> {
        self.changed.clone()
    }

    /// Returns a signal emitted with the latest query after it stays quiet for
    /// the debounce interval. Delivered at a frame boundary, never during
    /// animation advance or display-list recording.
    #[must_use]
    pub fn debounced(&self) -> Signal<String> {
        self.debounced.clone()
    }

    /// Returns a signal emitted when Enter submits the current query.
    #[must_use]
    pub fn submitted(&self) -> Signal<String> {
        self.submitted.clone()
    }

    /// Returns a signal emitted with the previous query when the clear button
    /// or Escape empties the field.
    #[must_use]
    pub fn cleared(&self) -> Signal<String> {
        self.cleared.clone()
    }

    /// Replaces the query without emitting user signals, resetting the caret
    /// and cancelling any pending debounce.
    pub fn set_query(&mut self, query: impl Into<String>) {
        self.editor.set_text(query);
        self.query.set(self.editor.text().to_owned());
        self.preedit = None;
        self.scroll_x = 0.0;
        self.cancel_debounce();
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
    }

    /// Applies an external property write (for example a binding copy) to the
    /// editor, resetting the caret and cancelling any pending debounce. User
    /// edits keep the editor and the property equal, so this is a no-op for
    /// them and preserves the caret.
    fn reconcile_query(&mut self) {
        if self.query.with(|stored| stored != self.editor.text()) {
            let text = self.query.get();
            self.editor.set_text(text);
            self.preedit = None;
            self.scroll_x = 0.0;
            self.cancel_debounce();
        }
    }

    fn cancel_debounce(&mut self) {
        self.remaining = None;
        self.pending = None;
        self.delivery = None;
    }

    /// Arms the debounce timer for the current text, replacing any pending or
    /// queued delivery so the latest query wins.
    fn schedule_debounce(&mut self) {
        if self.debounce.is_zero() {
            self.remaining = None;
            self.pending = None;
            self.delivery = Some(self.editor.text().to_owned());
        } else {
            self.pending = Some(self.editor.text().to_owned());
            self.remaining = Some(self.debounce);
            self.delivery = None;
        }
    }

    fn display(&self) -> (String, usize) {
        let selection = self.editor.selection();
        let preedit = self
            .preedit
            .as_ref()
            .map_or("", |preedit| preedit.text.as_str());
        if preedit.is_empty() {
            return (self.editor.text().to_owned(), self.editor.focus());
        }
        let mut text = String::with_capacity(self.editor.text().len() + preedit.len());
        text.push_str(&self.editor.text()[..selection.start]);
        text.push_str(preedit);
        text.push_str(&self.editor.text()[selection.end..]);
        let preedit_caret = self.preedit.as_ref().map_or(preedit.len(), |preedit| {
            preedit
                .cursor
                .map_or(preedit.text.len(), |(_, end)| end)
                .min(preedit.text.len())
        });
        let caret = selection.start + preedit_caret;
        (text, caret)
    }

    fn relayout(&mut self, environment: &UiEnvironment) {
        let (text, _) = self.display();
        self.text_layout = environment
            .text_shaper()
            .layout(&text, &self.text_style, None);
        self.placeholder_layout =
            environment
                .text_shaper()
                .layout(&self.placeholder, &self.text_style, None);
    }

    fn ensure_caret_visible(&mut self) {
        let caret = self.text_layout.caret_rect(self.display().1, 1.0).origin.x;
        let width = self.text_rect.size.width().max(1.0);
        if caret < self.scroll_x {
            self.scroll_x = caret;
        } else if caret + 1.0 > self.scroll_x + width {
            self.scroll_x = caret + 1.0 - width;
        }
        self.scroll_x = self.scroll_x.max(0.0);
    }

    fn hit_test_caret(&self, position: Point) -> usize {
        let origin = self.text_rect.origin;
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

    /// Applies `edit`, notifying listeners and arming the debounce when the
    /// text changed.
    fn apply_edit(
        &mut self,
        context: &mut EventContext<'_>,
        edit: impl FnOnce(&mut TextEditor) -> bool,
    ) -> bool {
        let before = self.editor.text().to_owned();
        if !edit(&mut self.editor) {
            return false;
        }
        if before == self.editor.text() {
            context.request_redraw();
            return true;
        }
        self.query.set(self.editor.text().to_owned());
        self.changed.emit(&self.editor.text().to_owned());
        self.schedule_debounce();
        context.request_layout();
        true
    }

    /// Empties the query, emitting [`Self::cleared`] with the previous text and
    /// cancelling any pending debounce.
    fn clear(&mut self, context: &mut EventContext<'_>) {
        let previous = self.editor.text().to_owned();
        if previous.is_empty() {
            return;
        }
        self.editor.set_text("");
        self.query.set(String::new());
        self.preedit = None;
        self.scroll_x = 0.0;
        self.cancel_debounce();
        self.cleared.emit(&previous);
        context.request_layout();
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

impl Default for SearchField {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for SearchField {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.query);
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        self.reconcile_query();
        let style = context.style();
        let environment = context.environment();
        let font = environment.font_for(&style);
        self.text_style = TextStyle::new_with_font(
            font.clone(),
            style.foreground_or(environment.theme().foreground()),
        );
        self.padding = style.padding_or(default_padding());
        self.relayout(environment);
        let font_size = font.pixel_size(environment.logical_dpi());
        let height = (self.text_layout.size().height() + self.padding.vertical())
            .max(font_size + self.padding.vertical());
        let width = if constraints.max().width().is_finite() {
            constraints.max().width()
        } else {
            DEFAULT_WIDTH
        };
        let viewport_size = constraints.constrain(size(width, height));
        self.viewport = viewport_size;

        let clear_visible = !self.editor.text().is_empty();
        let icon_y = (viewport_size.height() - ICON_SIDE) / 2.0;
        let text_x = self.padding.left + ICON_SIDE + ICON_GAP;
        let right = viewport_size.width() - self.padding.right;
        let text_right = if clear_visible {
            right - ICON_SIDE - CLEAR_GAP
        } else {
            right
        };
        self.text_rect = Rect::new(
            Point::new(text_x, self.padding.top),
            size(
                (text_right - text_x).max(1.0),
                (viewport_size.height() - self.padding.vertical()).max(1.0),
            ),
        );
        self.clear_rect = if clear_visible {
            Rect::new(
                Point::new(right - ICON_SIDE, icon_y),
                size(ICON_SIDE, ICON_SIDE),
            )
        } else {
            empty_rect()
        };
        self.ensure_caret_visible();
        LayoutResult::new(viewport_size)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("search-field")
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
        let muted = theme.muted_foreground();
        let transition = context.transition();
        let bg = style.background_or(theme.surface());
        if !crate::glass::try_paint_glass_control(context, bounds, radius, bg, theme) {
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

        let offset = bounds.origin;
        // Magnifier icon: a ring plus a diagonal handle.
        let icon = Rect::new(
            Point::new(
                offset.x + self.padding.left,
                offset.y + (bounds.size.height() - ICON_SIDE) / 2.0,
            ),
            size(ICON_SIDE, ICON_SIDE),
        );
        paint_search_icon(context, icon, muted);

        // Text area, clipped between the icon and the clear button.
        let text_rect = Rect::new(
            Point::new(
                self.text_rect.origin.x + offset.x,
                self.text_rect.origin.y + offset.y,
            ),
            self.text_rect.size,
        );
        let origin = Point::new(text_rect.origin.x - self.scroll_x, text_rect.origin.y);
        context.with_clip(text_rect, |context| {
            if self.preedit.is_none() && self.editor.text().is_empty() {
                let placeholder = self.placeholder_layout.clone().with_color(muted);
                context.draw_text(placeholder, text_rect.origin);
                return;
            }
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
            if self.focused {
                let (_, caret) = self.display();
                let caret_rect = layout.caret_rect(caret, 1.0);
                context.fill_rect(
                    Rect::new(
                        Point::new(caret_rect.origin.x + origin.x, text_rect.origin.y),
                        size(1.0, text_rect.size.height().max(caret_rect.size.height())),
                    ),
                    accent,
                );
            }
        });

        // Clear button: an X, brighter while pressed.
        if !self.clear_rect.is_empty() {
            let clear = Rect::new(
                Point::new(
                    self.clear_rect.origin.x + offset.x,
                    self.clear_rect.origin.y + offset.y,
                ),
                self.clear_rect.size,
            );
            let color = if self.pressed_clear.is_some() {
                foreground
            } else {
                muted
            };
            paint_clear_icon(context, clear, color);
        }
    }

    #[allow(clippy::too_many_lines)]
    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        self.reconcile_query();
        match event {
            InputEvent::PointerDown(pointer) => {
                if pointer.button != Some(PointerButton::Primary) {
                    return EventStatus::Ignored;
                }
                context.request_focus();
                context.capture_pointer(pointer.pointer_id);
                if !self.clear_rect.is_empty() && contains(self.clear_rect, pointer.position) {
                    self.pressed_clear = Some(pointer.pointer_id);
                    context.request_redraw();
                    return EventStatus::Handled;
                }
                let now = Instant::now();
                let double_click = self.last_click.is_some_and(|(time, last)| {
                    now.duration_since(time) <= DOUBLE_CLICK_INTERVAL
                        && (last.x - pointer.position.x).abs() <= 4.0
                        && (last.y - pointer.position.y).abs() <= 4.0
                });
                self.last_click = Some((now, pointer.position));
                if double_click {
                    self.select_word_at(pointer.position);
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
                if let Some(id) = self.pressed_clear.take() {
                    context.release_pointer(pointer.pointer_id);
                    if id == pointer.pointer_id && contains(self.clear_rect, pointer.position) {
                        self.clear(context);
                    }
                    context.request_redraw();
                    return EventStatus::Handled;
                }
                if !self.dragging {
                    return EventStatus::Ignored;
                }
                self.dragging = false;
                context.release_pointer(pointer.pointer_id);
                EventStatus::Handled
            }
            InputEvent::PointerCancel(pointer) => {
                self.dragging = false;
                self.pressed_clear = None;
                context.release_pointer(pointer.pointer_id);
                context.request_redraw();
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
                if self.text_layout.size().width() <= self.text_rect.size.width() {
                    return EventStatus::Ignored;
                }
                let old = self.scroll_x;
                self.scroll_x = (self.scroll_x - delta.y - delta.x).max(0.0);
                context.request_redraw();
                if (self.scroll_x - old).abs() > f32::EPSILON {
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

    fn advance_animation(&mut self, delta: Duration, settle: bool) -> bool {
        if let Some(remaining) = self.remaining.as_mut() {
            if settle {
                *remaining = Duration::ZERO;
            } else {
                *remaining = remaining.saturating_sub(delta);
            }
            if remaining.is_zero() {
                self.remaining = None;
                self.delivery = self.pending.take();
            }
        }
        // The debounce timer changes no pixels; delivery happens at the frame
        // boundary through `deliver_deferred`.
        false
    }

    fn is_animating(&self) -> bool {
        self.remaining.is_some() || self.delivery.is_some()
    }

    fn next_animation_change_in(&self) -> Option<Duration> {
        // The debounce changes no pixels while it elapses: wake once when it
        // fires, then once more to flush the deferred delivery.
        match self.remaining {
            Some(remaining) => Some(remaining),
            None => self.delivery.is_some().then_some(Duration::ZERO),
        }
    }

    fn advances_while_hidden(&self) -> bool {
        // The debounce is query state, not pixels: the quiet period must keep
        // elapsing while the window is hidden so the application still receives
        // the query.
        self.is_animating()
    }

    fn deliver_deferred(&mut self) {
        if let Some(text) = self.delivery.take() {
            self.debounced.emit(&text);
        }
    }

    fn ime_cursor_area(&self) -> Option<Rect> {
        if !self.focused {
            return None;
        }
        let caret = self.text_layout.caret_rect(self.display().1, 1.0);
        Some(Rect::new(
            Point::new(
                self.text_rect.origin.x + caret.origin.x - self.scroll_x,
                self.text_rect.origin.y + caret.origin.y,
            ),
            size(1.0, caret.size.height().max(1.0)),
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
        match action {
            AccessibilityAction::SetValue(value) => {
                self.set_query(value.clone());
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

impl SearchField {
    fn handle_key(&mut self, context: &mut EventContext<'_>, key: &KeyEvent) -> EventStatus {
        let extend = key.modifiers.contains(Modifiers::SHIFT);
        let command =
            key.modifiers.contains(Modifiers::CONTROL) || key.modifiers.contains(Modifiers::META);
        match &key.key {
            Key::Named(NamedKey::Enter) => {
                let text = self.editor.text().to_owned();
                self.cancel_debounce();
                self.submitted.emit(&text);
                EventStatus::Handled
            }
            Key::Named(NamedKey::Escape) => {
                if self.editor.text().is_empty() {
                    EventStatus::Ignored
                } else {
                    self.clear(context);
                    EventStatus::Handled
                }
            }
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
            Key::Named(NamedKey::Tab) => EventStatus::Ignored,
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

/// Paints a magnifier: a ring with a diagonal handle, procedurally so no icon
/// raster or font glyph is needed.
fn paint_search_icon(context: &mut PaintContext<'_>, icon: Rect, color: Color) {
    let side = icon.size.width();
    let ring_side = side * 0.62;
    let ring = Rect::new(
        Point::new(icon.origin.x + side * 0.06, icon.origin.y + side * 0.06),
        size(ring_side, ring_side),
    );
    context.stroke_rounded_rect(ring, ring_side / 2.0, (side * 0.12).max(1.0), color);
    let handle_start = Point::new(
        ring.origin.x + ring_side * 0.85,
        ring.origin.y + ring_side * 0.85,
    );
    let handle_len = side * 0.34;
    let handle_width = (side * 0.12).max(1.0);
    context.with_transform(
        Affine::rotate(std::f32::consts::FRAC_PI_4)
            .then(Affine::translate(handle_start.x, handle_start.y)),
        |context| {
            context.fill_rect(
                Rect::new(
                    Point::new(0.0, -handle_width / 2.0),
                    size(handle_len, handle_width),
                ),
                color,
            );
        },
    );
}

/// Paints an X from two diagonal bars, procedurally.
fn paint_clear_icon(context: &mut PaintContext<'_>, icon: Rect, color: Color) {
    let center = Point::new(
        icon.origin.x + icon.size.width() / 2.0,
        icon.origin.y + icon.size.height() / 2.0,
    );
    let bar_len = icon.size.width() * 0.62;
    let bar_width = (icon.size.width() * 0.12).max(1.0);
    for angle in [std::f32::consts::FRAC_PI_4, -std::f32::consts::FRAC_PI_4] {
        context.with_transform(
            Affine::rotate(angle).then(Affine::translate(center.x, center.y)),
            |context| {
                context.fill_rect(
                    Rect::new(
                        Point::new(-bar_len / 2.0, -bar_width / 2.0),
                        size(bar_len, bar_width),
                    ),
                    color,
                );
            },
        );
    }
}

fn contains(rect: Rect, position: Point) -> bool {
    position.x >= rect.origin.x
        && position.x < rect.right()
        && position.y >= rect.origin.y
        && position.y < rect.bottom()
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
    Size::new(width, height).expect("search field sizes are non-negative and not NaN")
}

fn empty_rect() -> Rect {
    Rect::new(Point::new(0.0, 0.0), Size::ZERO)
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

    use drawen_core::{KeyCode, PointerButtons, PointerEvent};
    use drawen_render::{DisplayList, PaintContext};
    use drawen_ui::UiRuntime;

    use super::*;

    fn viewport() -> Constraints {
        Constraints::UNBOUNDED
    }

    fn key(key: NamedKey) -> InputEvent {
        InputEvent::KeyDown(KeyEvent {
            key: Key::Named(key),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    fn type_text(runtime: &mut UiRuntime, text: &str) {
        let _ = runtime.dispatch_event(&InputEvent::TextInput(text.to_string()));
    }

    fn focused(field: SearchField) -> UiRuntime {
        let mut runtime = UiRuntime::new(field);
        runtime.layout(viewport()).expect("layout succeeds");
        runtime.focus_widget(runtime.root()).expect("field focuses");
        runtime
    }

    #[test]
    fn layout_sizes_the_field_and_paints() {
        let field = SearchField::new();
        let mut runtime = UiRuntime::new(field);
        let result = runtime.layout(viewport()).expect("layout succeeds");
        assert_eq!(result.size().width(), DEFAULT_WIDTH);
        assert!(result.size().height() > 0.0);
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
    }

    #[test]
    fn typing_updates_query_and_changed_but_not_debounced() {
        let field = SearchField::new().with_debounce(Duration::from_millis(300));
        let query = field.query();
        let changed = Rc::new(RefCell::new(Vec::new()));
        let debounced = Rc::new(RefCell::new(Vec::new()));
        let _c = field.changed().subscribe({
            let changed = Rc::clone(&changed);
            move |value| changed.borrow_mut().push(value.clone())
        });
        let _d = field.debounced().subscribe({
            let debounced = Rc::clone(&debounced);
            move |value| debounced.borrow_mut().push(value.clone())
        });
        let mut runtime = focused(field);

        type_text(&mut runtime, "a");
        assert_eq!(query.get(), "a");
        assert_eq!(*changed.borrow(), vec!["a".to_string()]);
        assert!(debounced.borrow().is_empty());

        // Not enough quiet time yet.
        runtime.tick(Duration::from_millis(200));
        assert!(debounced.borrow().is_empty());

        // A new keystroke resets the countdown and replaces the pending text.
        type_text(&mut runtime, "b");
        assert_eq!(query.get(), "ab");
        runtime.tick(Duration::from_millis(200));
        assert!(debounced.borrow().is_empty());
        runtime.tick(Duration::from_millis(100));
        assert_eq!(*debounced.borrow(), vec!["ab".to_string()]);

        // The delivery does not repeat.
        runtime.tick(Duration::from_millis(500));
        assert_eq!(*debounced.borrow(), vec!["ab".to_string()]);
    }

    #[test]
    fn settle_flushes_the_debounce_immediately() {
        let field = SearchField::new().with_debounce(Duration::from_millis(300));
        let debounced = Rc::new(RefCell::new(Vec::new()));
        let _d = field.debounced().subscribe({
            let debounced = Rc::clone(&debounced);
            move |value| debounced.borrow_mut().push(value.clone())
        });
        let mut runtime = focused(field);
        type_text(&mut runtime, "query");
        assert!(debounced.borrow().is_empty());
        runtime.settle_animations();
        assert_eq!(*debounced.borrow(), vec!["query".to_string()]);
    }

    #[test]
    fn debounce_sleeps_until_it_fires_then_flushes() {
        let field = SearchField::new().with_debounce(Duration::from_millis(300));
        let debounced = Rc::new(RefCell::new(Vec::new()));
        let _d = field.debounced().subscribe({
            let debounced = Rc::clone(&debounced);
            move |value| debounced.borrow_mut().push(value.clone())
        });
        let mut runtime = focused(field);
        runtime.settle_animations();
        assert_eq!(runtime.next_frame_in(), None);

        type_text(&mut runtime, "query");
        // The quiet period changes no pixels: one frame when it fires, not a
        // full frame loop for the whole debounce window.
        assert_eq!(runtime.next_frame_in(), Some(Duration::from_millis(300)));

        runtime.advance_animations(Duration::from_millis(200));
        assert_eq!(runtime.next_frame_in(), Some(Duration::from_millis(100)));
        assert!(debounced.borrow().is_empty());

        // Firing queues the delivery; the next frame flushes it right away.
        runtime.advance_animations(Duration::from_millis(100));
        assert_eq!(runtime.next_frame_in(), Some(Duration::ZERO));
        assert!(debounced.borrow().is_empty());

        runtime.tick(Duration::ZERO);
        assert_eq!(*debounced.borrow(), vec!["query".to_string()]);
        assert_eq!(runtime.next_frame_in(), None);
    }

    #[test]
    fn enter_submits_and_cancels_the_pending_debounce() {
        let field = SearchField::new().with_debounce(Duration::from_millis(300));
        let submitted = Rc::new(RefCell::new(Vec::new()));
        let debounced = Rc::new(RefCell::new(Vec::new()));
        let _s = field.submitted().subscribe({
            let submitted = Rc::clone(&submitted);
            move |value| submitted.borrow_mut().push(value.clone())
        });
        let _d = field.debounced().subscribe({
            let debounced = Rc::clone(&debounced);
            move |value| debounced.borrow_mut().push(value.clone())
        });
        let mut runtime = focused(field);
        type_text(&mut runtime, "find");
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        assert_eq!(*submitted.borrow(), vec!["find".to_string()]);
        runtime.tick(Duration::from_millis(500));
        assert!(debounced.borrow().is_empty());
    }

    #[test]
    fn clear_button_empties_the_query_and_emits_cleared() {
        let field = SearchField::new().with_debounce(Duration::from_millis(300));
        let query = field.query();
        let cleared = Rc::new(RefCell::new(Vec::new()));
        let debounced = Rc::new(RefCell::new(Vec::new()));
        let _c = field.cleared().subscribe({
            let cleared = Rc::clone(&cleared);
            move |value| cleared.borrow_mut().push(value.clone())
        });
        let _d = field.debounced().subscribe({
            let debounced = Rc::clone(&debounced);
            move |value| debounced.borrow_mut().push(value.clone())
        });
        let mut runtime = focused(field);
        type_text(&mut runtime, "old");
        runtime
            .layout(viewport())
            .expect("relayout shows the clear button");

        let bounds = runtime.bounds(runtime.root()).expect("field has bounds");
        let clear_center = Point::new(
            bounds.size.width() - HORIZONTAL_PADDING - ICON_SIDE / 2.0,
            bounds.size.height() / 2.0,
        );
        let down = InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: clear_center,
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        });
        let up = InputEvent::PointerUp(PointerEvent {
            pointer_id: PointerId(1),
            position: clear_center,
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::NONE,
            modifiers: Modifiers::NONE,
            ..Default::default()
        });
        let _ = runtime.dispatch_event(&down);
        let _ = runtime.dispatch_event(&up);
        assert_eq!(query.get(), "");
        assert_eq!(*cleared.borrow(), vec!["old".to_string()]);
        runtime.tick(Duration::from_millis(500));
        assert!(debounced.borrow().is_empty());
    }

    #[test]
    fn escape_clears_a_non_empty_query() {
        let field = SearchField::new();
        let query = field.query();
        let cleared = Rc::new(RefCell::new(Vec::new()));
        let _c = field.cleared().subscribe({
            let cleared = Rc::clone(&cleared);
            move |value| cleared.borrow_mut().push(value.clone())
        });
        let mut runtime = focused(field);
        type_text(&mut runtime, "term");
        let _ = runtime.dispatch_event(&key(NamedKey::Escape));
        assert_eq!(query.get(), "");
        assert_eq!(*cleared.borrow(), vec!["term".to_string()]);
        // Escape on an empty field is ignored.
        let status = runtime.dispatch_event(&key(NamedKey::Escape));
        assert!(!status.is_handled());
    }

    #[test]
    fn external_writes_cancel_the_pending_debounce() {
        let field = SearchField::new().with_debounce(Duration::from_millis(300));
        let query = field.query();
        let debounced = Rc::new(RefCell::new(Vec::new()));
        let _d = field.debounced().subscribe({
            let debounced = Rc::clone(&debounced);
            move |value| debounced.borrow_mut().push(value.clone())
        });
        let mut runtime = focused(field);
        type_text(&mut runtime, "user");
        query.set("external".to_string());
        runtime.layout(viewport()).expect("relayout reconciles");
        assert_eq!(query.get(), "external");
        runtime.tick(Duration::from_millis(500));
        assert!(debounced.borrow().is_empty());
        // The editor adopted the external text.
        type_text(&mut runtime, "!");
        assert_eq!(query.get(), "external!");
    }

    #[test]
    fn bound_query_follows_application_state() {
        let state = Property::new("start".to_string());
        let field = SearchField::new();
        let query = field.query();
        let mut runtime = UiRuntime::new(field);
        let _binding = runtime.bind(&query, &state);
        runtime.layout(viewport()).expect("layout succeeds");
        assert_eq!(query.get(), "start");
        state.set("next".to_string());
        assert_eq!(query.get(), "next");
    }

    #[test]
    fn zero_debounce_delivers_at_the_next_boundary() {
        let field = SearchField::new().with_debounce(Duration::ZERO);
        let debounced = Rc::new(RefCell::new(Vec::new()));
        let _d = field.debounced().subscribe({
            let debounced = Rc::clone(&debounced);
            move |value| debounced.borrow_mut().push(value.clone())
        });
        let mut runtime = focused(field);
        type_text(&mut runtime, "x");
        assert!(debounced.borrow().is_empty());
        runtime.tick(Duration::ZERO);
        assert_eq!(*debounced.borrow(), vec!["x".to_string()]);
    }

    #[test]
    fn idle_field_schedules_no_frames() {
        let field = SearchField::new().with_debounce(Duration::from_millis(300));
        let mut runtime = focused(field);
        runtime.settle_animations();
        assert_eq!(runtime.next_frame_in(), None);
        type_text(&mut runtime, "q");
        assert!(runtime.next_frame_in().is_some());
        runtime.settle_animations();
        assert_eq!(runtime.next_frame_in(), None);
    }

    #[test]
    fn accessibility_sets_and_reports_the_query() {
        let mut field = SearchField::new();
        assert!(field.accessibility_action(&AccessibilityAction::SetValue("hello".into())));
        assert_eq!(field.query().get(), "hello");
        assert_eq!(field.accessibility().value.as_deref(), Some("hello"));
        assert!(field.accessibility_action(&AccessibilityAction::Select));
    }
}
