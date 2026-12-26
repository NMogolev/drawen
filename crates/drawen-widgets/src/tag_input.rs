//! A single-line tag editor: inline removable chips plus a text field that
//! commits tokens on Enter or comma.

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

const DEFAULT_WIDTH: f32 = 200.0;
const HORIZONTAL_PADDING: f32 = 8.0;
const VERTICAL_PADDING: f32 = 6.0;
const BORDER_WIDTH: f32 = 1.0;
const CHIP_GAP: f32 = 4.0;
const CHIP_HPAD: f32 = 8.0;
const CHIP_VPAD: f32 = 2.0;
const MIN_CHIP_HEIGHT: f32 = 18.0;
const REMOVE_WIDTH: f32 = 14.0;
const DOUBLE_CLICK_INTERVAL: Duration = Duration::from_millis(400);

/// A single-line input that turns typed text into removable tag chips.
///
/// The field owns its pending text (with input-method preedit, selection, and
/// clipboard support) and the committed tag list. Enter or a comma keystroke
/// commits the pending text as a tag; Backspace on an empty editor removes the
/// last tag; clicking a chip's × removes that tag. Chips and text flow on one
/// line and scroll horizontally when they overflow, like [`crate::TextField`].
///
/// The tags are a [`Property`]: bind application state with
/// `runtime.bind_layout(&input.tags(), &state.tags)`. Every write is
/// normalized: tags are trimmed, emptied tags are dropped, and duplicates are
/// removed, including `UiRuntime::bind` copies. Tag changes alter the control's
/// size, so use `bind_layout`. The pending text is transient interaction state,
/// not a bindable property; undo and redo cover the pending text only.
pub struct TagInput {
    editor: TextEditor,
    tags: Property<Vec<String>>,
    changed: Signal<Vec<String>>,
    focused: bool,
    preedit: Option<TextPreedit>,
    placeholder: Option<String>,
    text_layout: TextLayout,
    text_style: TextStyle,
    padding: Insets,
    viewport: Size,
    scroll_x: f32,
    dragging: bool,
    last_click: Option<(Instant, Point)>,
    chip_widths: Vec<f32>,
    chips_width: f32,
    chip_height: f32,
}

impl TagInput {
    /// Creates an empty tag input.
    #[must_use]
    pub fn new() -> Self {
        let editor = TextEditor::with_text(false, "");
        Self {
            editor,
            tags: Property::normalized(Vec::new(), normalize_tags),
            changed: Signal::new(),
            focused: false,
            preedit: None,
            placeholder: None,
            text_layout: empty_layout(),
            text_style: TextStyle::new(1.0, Color::BLACK),
            padding: default_padding(),
            viewport: Size::ZERO,
            scroll_x: 0.0,
            dragging: false,
            last_click: None,
            chip_widths: Vec::new(),
            chips_width: 0.0,
            chip_height: 0.0,
        }
    }

    /// Returns this input with initial tags.
    #[must_use]
    pub fn with_tags(self, tags: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.tags.set(tags.into_iter().map(Into::into).collect());
        self
    }

    /// Returns this input with placeholder text shown while there are no tags
    /// and no pending text.
    #[must_use]
    pub fn with_placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.placeholder = Some(placeholder.into());
        self
    }

    /// Returns the tag property shared with this input.
    ///
    /// Every write is normalized: tags are trimmed, empty tags are dropped,
    /// and duplicates are removed, including `UiRuntime::bind` copies. Bind
    /// state with `runtime.bind_layout(&input.tags(), &state.tags)` and read
    /// the scalar with `input.tags().get()`. The property's `changed` signal
    /// fires on every write; [`Self::changed`] fires only on user interaction.
    pub fn tags(&self) -> Property<Vec<String>> {
        self.tags.clone()
    }

    /// Replaces the committed tags without emitting [`Self::changed`].
    ///
    /// The pending text is preserved. Tags are trimmed, deduplicated, and
    /// pruned of empties by the property normalizer.
    pub fn set_tags(&mut self, tags: Vec<String>) {
        self.tags.set(tags);
    }

    /// Returns a signal emitted when a user commits or removes a tag, carrying
    /// the full normalized tag list after the change.
    #[must_use]
    pub fn changed(&self) -> Signal<Vec<String>> {
        self.changed.clone()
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

    fn relayout_text(&mut self, environment: &UiEnvironment, width: Option<f32>) {
        let (text, _) = self.display();
        self.text_layout = environment
            .text_shaper()
            .layout(&text, &self.text_style, width);
    }

    fn ensure_caret_visible(&mut self) {
        let caret = self.chips_width + self.text_layout.caret_rect(self.display().1, 1.0).origin.x;
        let width = (self.viewport.width() - self.padding.horizontal()).max(1.0);
        if caret < self.scroll_x {
            self.scroll_x = caret;
        } else if caret + 1.0 > self.scroll_x + width {
            self.scroll_x = caret + 1.0 - width;
        }
        self.scroll_x = self.scroll_x.max(0.0);
    }

    fn hit_test_caret(&self, position: Point) -> usize {
        self.text_layout.byte_at_point(Point::new(
            position.x - self.padding.left - self.chips_width + self.scroll_x,
            position.y - self.padding.top,
        ))
    }

    /// Returns the chip under `position` and whether the hit is on its ×.
    fn chip_hit(&self, position: Point) -> Option<(usize, bool)> {
        let content_x = position.x - self.padding.left + self.scroll_x;
        if content_x < 0.0 || content_x >= self.chips_width {
            return None;
        }
        let mut offset = 0.0;
        for (index, &width) in self.chip_widths.iter().enumerate() {
            if content_x < offset + width {
                return Some((index, content_x >= offset + width - REMOVE_WIDTH));
            }
            offset += width + CHIP_GAP;
        }
        None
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

    /// Applies `edit` to the pending text. Tag state is untouched.
    fn apply_edit(
        &mut self,
        context: &mut EventContext<'_>,
        edit: impl FnOnce(&mut TextEditor) -> bool,
    ) -> bool {
        if !edit(&mut self.editor) {
            return false;
        }
        context.request_layout();
        true
    }

    /// Commits the pending text as a tag. Returns whether a tag was added.
    fn commit_tag(&mut self, context: &mut EventContext<'_>) -> bool {
        let tag = normalize(false, self.editor.text()).trim().to_owned();
        if tag.is_empty() {
            if !self.editor.text().is_empty() {
                self.editor.set_text("");
                context.request_layout();
            }
            return false;
        }
        self.editor.set_text("");
        self.preedit = None;
        self.scroll_x = 0.0;
        let mut tags = self.tags.get();
        tags.push(tag);
        if self.tags.set(tags) {
            self.changed.emit(&self.tags.get());
        }
        context.request_layout();
        true
    }

    fn remove_tag(&mut self, index: usize, context: &mut EventContext<'_>) {
        let mut tags = self.tags.get();
        if index >= tags.len() {
            return;
        }
        tags.remove(index);
        self.tags.set(tags);
        self.changed.emit(&self.tags.get());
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

impl Default for TagInput {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for TagInput {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.tags);
    }

    #[allow(clippy::cast_precision_loss)]
    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        let environment = context.environment();
        let font = environment.font_for(&style);
        let font_size = font.pixel_size(environment.logical_dpi());
        self.text_style =
            TextStyle::new_with_font(font, style.foreground_or(environment.theme().foreground()));
        self.padding = style.padding_or(default_padding());
        let tags = self.tags.get();
        self.chip_height = (font_size + 2.0 * CHIP_VPAD).max(MIN_CHIP_HEIGHT);
        self.chip_widths = tags
            .iter()
            .map(|tag| {
                let label = environment
                    .text_shaper()
                    .layout(tag, &self.text_style, None);
                label.size().width() + 2.0 * CHIP_HPAD + REMOVE_WIDTH
            })
            .collect();
        // A trailing gap separates the last chip from the pending text.
        self.chips_width = if tags.is_empty() {
            0.0
        } else {
            self.chip_widths.iter().sum::<f32>() + CHIP_GAP * tags.len() as f32
        };
        self.relayout_text(environment, None);
        let placeholder_width = if tags.is_empty() && self.editor.text().is_empty() {
            self.placeholder.as_ref().map_or(0.0, |placeholder| {
                environment
                    .text_shaper()
                    .layout(placeholder, &self.text_style, None)
                    .size()
                    .width()
            })
        } else {
            0.0
        };
        let intrinsic_width = self.padding.horizontal()
            + self.chips_width
            + self.text_layout.size().width().max(placeholder_width);
        let width = if constraints.max().width().is_finite() {
            constraints.max().width()
        } else {
            intrinsic_width.max(DEFAULT_WIDTH)
        };
        let height = self
            .chip_height
            .max(self.text_layout.size().height())
            .max(font_size)
            + self.padding.vertical();
        let size = constraints.constrain(size(width, height));
        self.viewport = size;
        self.ensure_caret_visible();
        LayoutResult::new(size)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("tag-input")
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
        let radius = style.corner_radius_or(theme.corner_radius());
        let foreground = style.foreground_or(theme.foreground());
        let accent = style.accent_or(theme.accent());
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

        let inner = bounds.inset(self.padding);
        let font = environment.font_for(style);
        let text_style = TextStyle::new_with_font(font, foreground);
        context.with_clip(inner, |context| {
            let mut offset = 0.0;
            for (index, tag) in self.tags.get().iter().enumerate() {
                let width = self.chip_widths.get(index).copied().unwrap_or(0.0);
                let chip = Rect::new(
                    Point::new(
                        inner.origin.x + offset - self.scroll_x,
                        inner.origin.y + (inner.size.height() - self.chip_height) / 2.0,
                    ),
                    size(width, self.chip_height),
                );
                let chip_radius = self.chip_height / 2.0;
                if !crate::glass::try_paint_glass_control(
                    context,
                    chip,
                    chip_radius,
                    theme.control_background(),
                    theme,
                ) {
                    context.fill_rounded_rect(chip, chip_radius, theme.control_background());
                }
                context.stroke_rounded_rect(
                    chip,
                    crate::glass::glass_corners(chip_radius, theme),
                    1.0,
                    theme.border(),
                );
                let label = environment.text_shaper().layout(
                    tag,
                    &text_style,
                    Some((width - 2.0 * CHIP_HPAD - REMOVE_WIDTH).max(0.0)),
                );
                let label_height = label.size().height();
                context.draw_text(
                    label,
                    Point::new(
                        chip.origin.x + CHIP_HPAD,
                        chip.origin.y + (self.chip_height - label_height) / 2.0,
                    ),
                );
                let cross_style =
                    TextStyle::new_with_font(environment.font_for(style), theme.muted_foreground());
                let cross = environment.text_shaper().layout("×", &cross_style, None);
                let cross_origin = Point::new(
                    chip.origin.x + width - REMOVE_WIDTH
                        + (REMOVE_WIDTH - cross.size().width()) / 2.0,
                    chip.origin.y + (self.chip_height - cross.size().height()) / 2.0,
                );
                context.draw_text(cross, cross_origin);
                offset += width + CHIP_GAP;
            }

            let origin = Point::new(
                inner.origin.x + self.chips_width - self.scroll_x,
                inner.origin.y,
            );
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
                        Point::new(caret_rect.origin.x + origin.x, inner.origin.y),
                        size(1.0, inner.size.height().max(caret_rect.size.height())),
                    ),
                    accent,
                );
            } else if self.tags.get().is_empty()
                && self.editor.text().is_empty()
                && self.preedit.is_none()
                && let Some(placeholder) = &self.placeholder
            {
                let muted =
                    TextStyle::new_with_font(environment.font_for(style), theme.muted_foreground());
                let text = environment.text_shaper().layout(placeholder, &muted, None);
                context.draw_text(text, origin);
            }
        });
    }

    #[allow(clippy::too_many_lines)]
    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer) => {
                if pointer.button != Some(PointerButton::Primary) {
                    return EventStatus::Ignored;
                }
                context.request_focus();
                if let Some((index, remove)) = self.chip_hit(pointer.position) {
                    self.dragging = false;
                    if remove {
                        self.remove_tag(index, context);
                    }
                    return EventStatus::Handled;
                }
                context.capture_pointer(pointer.pointer_id);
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
                if text == "," {
                    self.commit_tag(context);
                    return EventStatus::Handled;
                }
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
                let total_width =
                    self.chips_width + self.text_layout.size().width() + self.padding.horizontal();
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

    fn ime_cursor_area(&self) -> Option<Rect> {
        if !self.focused {
            return None;
        }
        let caret = self.text_layout.caret_rect(self.display().1, 1.0);
        Some(Rect::new(
            Point::new(
                self.padding.left + self.chips_width + caret.origin.x - self.scroll_x,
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
        true
    }

    fn accessibility(&self) -> Accessibility {
        let mut accessibility = Accessibility::new(AccessibilityRole::TextField)
            .with_value(self.tags.get().join(", "))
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
                self.set_tags(value.split(',').map(str::to_owned).collect());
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

impl TagInput {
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
                if self.editor.text().is_empty() && !self.tags.get().is_empty() {
                    let last = self.tags.get().len() - 1;
                    self.remove_tag(last, context);
                } else {
                    self.apply_edit(context, |editor| editor.backspace(command));
                }
                EventStatus::Handled
            }
            Key::Named(NamedKey::Enter) => {
                if self.editor.text().is_empty() {
                    EventStatus::Ignored
                } else {
                    self.commit_tag(context);
                    EventStatus::Handled
                }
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

/// Trims, drops empties, and deduplicates tags, preserving first-occurrence
/// order. Line breaks are stripped like a single-line text field.
fn normalize_tags(tags: Vec<String>) -> Vec<String> {
    let mut unique: Vec<String> = Vec::with_capacity(tags.len());
    for tag in tags {
        let tag = normalize(false, &tag).trim().to_owned();
        if !tag.is_empty() && !unique.contains(&tag) {
            unique.push(tag);
        }
    }
    unique
}

fn is_word_character(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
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
    Size::new(width, height).expect("tag input sizes are non-negative and not NaN")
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

    use drawen_core::{KeyCode, PointerButtons, PointerEvent, PointerId};
    use drawen_ui::UiRuntime;

    use super::*;

    fn viewport() -> Constraints {
        Constraints::tight(size(300.0, 40.0)).expect("valid constraints")
    }

    fn focused_runtime(input: TagInput) -> UiRuntime {
        let mut runtime = UiRuntime::new(input);
        runtime
            .layout(viewport())
            .expect("tag input layout succeeds");
        runtime.focus_widget(runtime.root()).expect("input focuses");
        runtime
    }

    fn type_text(runtime: &mut UiRuntime, text: &str) {
        let _ = runtime.dispatch_event(&InputEvent::TextInput(text.into()));
    }

    fn key(key: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(key),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    fn pointer(x: f32) -> InputEvent {
        InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(x, 20.0),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn chip_width(tag: &str) -> f32 {
        let environment = UiEnvironment::default();
        let font = environment.font_for(&DssStyle::default());
        let style = TextStyle::new_with_font(font, environment.theme().foreground());
        let label = environment.text_shaper().layout(tag, &style, None);
        label.size().width() + 2.0 * CHIP_HPAD + REMOVE_WIDTH
    }

    #[test]
    fn enter_commits_a_tag_and_clears_the_editor() {
        let input = TagInput::new();
        let tags = input.tags();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = input.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |value| changes.borrow_mut().push(value.clone())
        });
        let mut runtime = focused_runtime(input);

        type_text(&mut runtime, "rust");
        assert_eq!(tags.get(), [] as [String; 0]); // pending text is not a tag yet
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        assert_eq!(tags.get(), vec!["rust".to_string()]);
        assert_eq!(*changes.borrow(), vec![vec!["rust".to_string()]]);

        // The editor is empty: Enter is ignored and Backspace removes the tag.
        let status = runtime.dispatch_event(&key(NamedKey::Enter));
        assert!(!status.is_handled());
        let _ = runtime.dispatch_event(&key(NamedKey::Backspace));
        assert_eq!(tags.get(), [] as [String; 0]);
        assert_eq!(changes.borrow().len(), 2);
    }

    #[test]
    fn comma_commits_and_duplicate_commits_are_silent() {
        let input = TagInput::new().with_tags(["rust"]);
        let tags = input.tags();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = input.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |value| changes.borrow_mut().push(value.clone())
        });
        let mut runtime = focused_runtime(input);

        type_text(&mut runtime, "wasm");
        type_text(&mut runtime, ",");
        assert_eq!(tags.get(), vec!["rust".to_string(), "wasm".to_string()]);

        // A duplicate commit normalizes to the same list: no user signal.
        type_text(&mut runtime, "rust");
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        assert_eq!(tags.get(), vec!["rust".to_string(), "wasm".to_string()]);
        assert_eq!(changes.borrow().len(), 1);

        // A comma with an empty editor commits nothing.
        type_text(&mut runtime, ",");
        assert_eq!(tags.get().len(), 2);
    }

    #[test]
    fn clicking_the_cross_removes_that_chip() {
        let input = TagInput::new().with_tags(["alpha", "beta"]);
        let tags = input.tags();
        let mut runtime = UiRuntime::new(input);
        runtime.layout(viewport()).expect("layout succeeds");

        let cross_x = HORIZONTAL_PADDING + chip_width("alpha") - REMOVE_WIDTH / 2.0;
        let _ = runtime.dispatch_event(&pointer(cross_x));
        assert_eq!(tags.get(), vec!["beta".to_string()]);

        // Clicking a chip body keeps the tag.
        runtime.layout(viewport()).expect("relayout succeeds");
        let _ = runtime.dispatch_event(&pointer(HORIZONTAL_PADDING + 2.0));
        assert_eq!(tags.get(), vec!["beta".to_string()]);
    }

    #[test]
    fn writes_normalize_trim_dedup_and_drop_empty() {
        let input = TagInput::new();
        let tags = input.tags();
        tags.set(vec![
            "  rust ".to_string(),
            "rust".to_string(),
            String::new(),
            "wasm".to_string(),
            "a\nb".to_string(),
        ]);
        assert_eq!(
            tags.get(),
            vec!["rust".to_string(), "wasm".to_string(), "ab".to_string()]
        );
    }

    #[test]
    fn bound_tags_follow_application_state() {
        let state = Property::new(vec!["rust".to_string()]);
        let input = TagInput::new();
        let tags = input.tags();
        let mut runtime = UiRuntime::new(input);
        let _binding = runtime.bind_layout(&tags, &state);
        runtime.layout(viewport()).expect("layout succeeds");
        assert_eq!(tags.get(), vec!["rust".to_string()]);

        state.set(vec!["wasm".to_string(), "rust".to_string()]);
        runtime.layout(viewport()).expect("bound layout succeeds");
        assert_eq!(tags.get(), vec!["wasm".to_string(), "rust".to_string()]);
    }

    #[test]
    fn set_tags_emits_property_changed_but_not_user_changed() {
        let input = TagInput::new();
        let tags = input.tags();
        let property_changes = Rc::new(RefCell::new(Vec::new()));
        let user_changes = Rc::new(RefCell::new(Vec::new()));
        let _property = tags.subscribe({
            let property_changes = Rc::clone(&property_changes);
            move |value| property_changes.borrow_mut().push(value.clone())
        });
        let _user = input.changed().subscribe({
            let user_changes = Rc::clone(&user_changes);
            move |value| user_changes.borrow_mut().push(value.clone())
        });
        let mut runtime = focused_runtime(input);

        tags.set(vec!["x".to_string()]);
        assert_eq!(property_changes.borrow().len(), 1);
        assert!(user_changes.borrow().is_empty());

        type_text(&mut runtime, "y");
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        assert_eq!(property_changes.borrow().len(), 2);
        assert_eq!(user_changes.borrow().len(), 1);
    }

    #[test]
    fn typing_edits_pending_text_without_touching_tags() {
        let input = TagInput::new().with_tags(["rust"]);
        let tags = input.tags();
        let mut runtime = focused_runtime(input);

        type_text(&mut runtime, "wa");
        type_text(&mut runtime, "sm");
        assert_eq!(tags.get(), vec!["rust".to_string()]);
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        assert_eq!(tags.get(), vec!["rust".to_string(), "wasm".to_string()]);
    }
}
