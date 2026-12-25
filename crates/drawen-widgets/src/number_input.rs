use std::{
    ops::Range,
    time::{Duration, Instant},
};

use drawen_core::{
    Color, Constraints, FocusChanged, InputEvent, Insets, Key, Modifiers, NamedKey, Point,
    PointerButton, PointerId, Rect, Size, WheelDelta,
};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, DssStyle, EventContext, EventPhase, EventStatus, FocusStyle, LayoutContext,
    LayoutResult, Property, PropertyRegistration, PseudoClass, Signal, StyleTarget, Theme,
    UiEnvironment, Widget,
};

use crate::text_editor::TextEditor;

const DEFAULT_WIDTH: f32 = 120.0;
const HORIZONTAL_PADDING: f32 = 8.0;
const VERTICAL_PADDING: f32 = 6.0;
const BORDER_WIDTH: f32 = 1.0;
const STEPPER_WIDTH: f32 = 20.0;
const DOUBLE_CLICK_INTERVAL: Duration = Duration::from_millis(400);
/// PageUp/PageDown step this many times the ordinary step.
const PAGE_STEP_FACTOR: f64 = 10.0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Stepper {
    Up,
    Down,
}

/// A single-line numeric entry control with increment and decrement steppers.
///
/// The control edits text through the same grapheme-aware editor as
/// [`crate::TextField`], but keeps the text structurally numeric while typing:
/// at most one leading sign and one decimal point, so entries like `1.2.3` or
/// `--5` never form. The value is a [`Property<f64>`]: bind application state
/// with `runtime.bind(&input.value(), &state.value)` and read the scalar with
/// `input.value().get()`. [`Self::changed`] fires only when a user edit, step,
/// or commit changes the committed number.
///
/// `ArrowUp` and `ArrowDown` step by [`Self::step`], PageUp/PageDown by ten
/// steps, and the wheel steps while the control is focused; the stacked arrows
/// on the right do the same with the pointer. Enter commits the typed text,
/// Escape reverts to the last committed value, and losing focus commits.
/// Out-of-range text is clamped to `[minimum, maximum]` on commit. Text that
/// is a valid prefix but not yet a number (`-`, `1.`, empty) stays visible and
/// marks the control invalid — a danger-colored border, the `:invalid` DSS
/// state, and [`AccessibilityState::INVALID`] — instead of silently reverting;
/// the committed value is unchanged until the text parses or Escape reverts.
pub struct NumberInput {
    editor: TextEditor,
    value: Property<f64>,
    committed: f64,
    changed: Signal<f64>,
    minimum: f64,
    maximum: f64,
    step: f64,
    focused: bool,
    text_layout: TextLayout,
    text_style: TextStyle,
    padding: Insets,
    viewport: Size,
    scroll_x: f32,
    dragging: bool,
    pressed_stepper: Option<Stepper>,
    pressed_pointer: Option<PointerId>,
    last_click: Option<(Instant, Point)>,
    /// The in-progress text does not parse as a finite number.
    invalid: bool,
    enabled: Property<bool>,
}

impl NumberInput {
    /// Creates a number input valued at zero with an unbounded range and a step
    /// of one.
    #[must_use]
    pub fn new() -> Self {
        Self::build(0.0, f64::NEG_INFINITY, f64::INFINITY, 1.0)
    }

    fn build(value: f64, minimum: f64, maximum: f64, step: f64) -> Self {
        let minimum = if minimum.is_nan() {
            f64::NEG_INFINITY
        } else {
            minimum
        };
        let maximum = if maximum.is_nan() {
            f64::INFINITY
        } else {
            maximum
        };
        let (minimum, maximum) = if minimum <= maximum {
            (minimum, maximum)
        } else {
            (maximum, minimum)
        };
        let step = if step.is_finite() && step > 0.0 {
            step
        } else {
            1.0
        };
        let value = normalize_value(value, minimum, maximum);
        let editor = TextEditor::with_text(false, format_number(value));
        let property = Property::normalized(value, move |candidate| {
            normalize_value(candidate, minimum, maximum)
        });
        Self {
            editor,
            value: property,
            committed: value,
            changed: Signal::new(),
            minimum,
            maximum,
            step,
            focused: false,
            text_layout: empty_layout(),
            text_style: TextStyle::new(1.0, Color::BLACK),
            padding: default_padding(),
            viewport: Size::ZERO,
            scroll_x: 0.0,
            dragging: false,
            pressed_stepper: None,
            pressed_pointer: None,
            last_click: None,
            invalid: false,
            enabled: Property::new(true),
        }
    }

    /// Returns this input with the value clamped to `[minimum, maximum]`.
    ///
    /// A reversed range is swapped and NaN bounds become infinite. The current
    /// value is re-clamped into the new range.
    #[must_use]
    pub fn with_range(self, minimum: f64, maximum: f64) -> Self {
        let value = self.value.get();
        let mut input = Self::build(value, minimum, maximum, self.step);
        input.enabled = self.enabled;
        input
    }

    /// Returns this input with an explicit positive step.
    #[must_use]
    pub fn with_step(mut self, step: f64) -> Self {
        self.step = if step.is_finite() && step > 0.0 {
            step
        } else {
            1.0
        };
        self
    }

    /// Returns this input with `value` as its initial number, clamped to the range.
    #[must_use]
    pub fn with_value(self, value: f64) -> Self {
        let mut input = Self::build(value, self.minimum, self.maximum, self.step);
        input.enabled = self.enabled;
        input
    }

    /// Returns the value property shared with this input.
    ///
    /// Every write is clamped to the range, including `UiRuntime::bind` copies.
    /// The property's `changed` signal fires on every write; [`Self::changed`]
    /// fires only on user interaction. Read the scalar with `input.value().get()`.
    pub fn value(&self) -> Property<f64> {
        self.value.clone()
    }

    /// Returns a signal emitted when a user edit, step, or commit changes the
    /// committed number.
    #[must_use]
    pub fn changed(&self) -> Signal<f64> {
        self.changed.clone()
    }

    /// Returns the enabled property shared with this input.
    ///
    /// A disabled input ignores pointer, keyboard, and wheel stepping, skips
    /// sequential focus, reports the disabled accessibility state (styled as
    /// `number-input:disabled` in DSS), and paints muted colors. Bind
    /// application state with `runtime.bind(&input.enabled(), &state.allow_edit)`.
    pub fn enabled(&self) -> Property<bool> {
        self.enabled.clone()
    }

    /// Returns whether the input accepts editing.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled.get()
    }

    /// Sets whether the input accepts editing.
    ///
    /// Disabling stops an in-flight drag selection; the captured pointer is
    /// still released on its up event. When the property is watched or bound
    /// through the runtime, the change invalidates paint.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled.set(enabled);
    }

    /// Returns this input with the supplied enabled state.
    #[must_use]
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.set_enabled(enabled);
        self
    }

    /// Returns the inclusive lower bound.
    #[must_use]
    pub const fn minimum(&self) -> f64 {
        self.minimum
    }

    /// Returns the inclusive upper bound.
    #[must_use]
    pub const fn maximum(&self) -> f64 {
        self.maximum
    }

    /// Returns the step used by the arrows and stepper buttons.
    #[must_use]
    pub const fn step(&self) -> f64 {
        self.step
    }

    /// Replaces the committed number and the displayed text.
    ///
    /// Emits `value().changed()` when the clamped number differs, but not
    /// [`Self::changed`]; use that signal for user-initiated changes.
    pub fn set_value(&mut self, value: f64) {
        let value = normalize_value(value, self.minimum, self.maximum);
        self.committed = value;
        self.editor.set_text(format_number(value));
        self.value.set(value);
        self.scroll_x = 0.0;
        self.invalid = false;
    }

    /// Applies an external property write (a binding copy or direct `set`) to the
    /// editor. User typing leaves the property equal to `committed`, so this is a
    /// no-op mid-edit and preserves the in-progress text and caret.
    fn reconcile_value(&mut self) {
        let stored = self.value.get();
        if (stored - self.committed).abs() > f64::EPSILON {
            self.committed = stored;
            self.editor.set_text(format_number(stored));
            self.scroll_x = 0.0;
            self.invalid = false;
        }
    }

    fn text_width(&self) -> f32 {
        (self.viewport.width() - STEPPER_WIDTH - self.padding.horizontal()).max(1.0)
    }

    fn relayout(&mut self, environment: &UiEnvironment) {
        self.text_layout =
            environment
                .text_shaper()
                .layout(self.editor.text(), &self.text_style, None);
    }

    fn ensure_caret_visible(&mut self) {
        let caret = self
            .text_layout
            .caret_rect(self.editor.focus(), 1.0)
            .origin
            .x;
        let width = self.text_width();
        if caret < self.scroll_x {
            self.scroll_x = caret;
        } else if caret + 1.0 > self.scroll_x + width {
            self.scroll_x = caret + 1.0 - width;
        }
        self.scroll_x = self.scroll_x.max(0.0);
    }

    fn hit_test_caret(&self, position: Point) -> usize {
        self.text_layout.byte_at_point(Point::new(
            position.x - self.padding.left + self.scroll_x,
            position.y - self.padding.top,
        ))
    }

    fn stepper_at(&self, position: Point) -> Option<Stepper> {
        let left = self.viewport.width() - STEPPER_WIDTH;
        if position.x < left
            || position.x > self.viewport.width()
            || position.y < 0.0
            || position.y > self.viewport.height()
        {
            return None;
        }
        Some(if position.y < self.viewport.height() / 2.0 {
            Stepper::Up
        } else {
            Stepper::Down
        })
    }

    /// Applies a text-only edit (typing, deletion, clipboard, undo). The committed
    /// number is unchanged until the next commit or step.
    fn apply_text_edit(
        &mut self,
        context: &mut EventContext<'_>,
        edit: impl FnOnce(&mut TextEditor) -> bool,
    ) -> bool {
        let revision = self.editor.revision();
        if !edit(&mut self.editor) {
            return false;
        }
        self.invalid = self.parsed_text().is_none();
        if self.editor.revision() == revision {
            context.request_redraw();
        } else {
            context.request_layout();
        }
        true
    }

    /// The in-progress text parsed as a finite number, if it is one.
    fn parsed_text(&self) -> Option<f64> {
        self.editor
            .text()
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
    }

    /// Commits `value` as the new number, reformatting the text and notifying
    /// user listeners when it differs from the previous committed number.
    fn apply_value(&mut self, value: f64, context: &mut EventContext<'_>, user: bool) {
        let before = self.committed;
        let value = normalize_value(value, self.minimum, self.maximum);
        self.committed = value;
        self.editor.set_text(format_number(value));
        self.value.set(value);
        self.scroll_x = 0.0;
        self.invalid = false;
        if user && (value - before).abs() > f64::EPSILON {
            self.changed.emit(&value);
        }
        context.request_layout();
    }

    /// Commits the in-progress text. Text that does not parse stays visible and
    /// keeps the invalid mark instead of silently reverting; the committed
    /// number is unchanged until the text parses or Escape reverts.
    fn commit(&mut self, context: &mut EventContext<'_>) {
        if let Some(value) = self.parsed_text() {
            self.apply_value(value, context, true);
        } else {
            self.invalid = true;
            context.request_redraw();
        }
    }

    /// Steps from the parsed in-progress text (or the committed number) by
    /// `direction * step`, clamped to the range.
    fn step_by(&mut self, direction: f64, context: &mut EventContext<'_>) {
        let base = self.parsed_text().unwrap_or(self.committed);
        self.apply_value(base + direction * self.step, context, true);
    }

    fn copy(&self, context: &EventContext<'_>) -> bool {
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
        self.apply_text_edit(context, TextEditor::delete_selection)
    }

    fn paste(&mut self, context: &mut EventContext<'_>) -> bool {
        let Some(text) = context.read_clipboard() else {
            return false;
        };
        let filtered = filter_insertion(self.editor.text(), &self.editor.selection(), &text);
        self.apply_text_edit(context, |editor| editor.insert(&filtered))
    }

    /// Whether the in-progress text parses as a finite number. While false,
    /// the control shows the invalid border and the `:invalid` DSS state.
    #[must_use]
    pub const fn is_valid(&self) -> bool {
        !self.invalid
    }
}

impl Default for NumberInput {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for NumberInput {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.value);
        properties.paint(&self.enabled);
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        self.reconcile_value();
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
        let width = (self.text_layout.size().width() + self.padding.horizontal() + STEPPER_WIDTH)
            .max(DEFAULT_WIDTH);
        let height = (self.text_layout.size().height() + self.padding.vertical())
            .max(font_size + self.padding.vertical());
        let size = constraints.constrain(size(width, height));
        self.viewport = size;
        self.ensure_caret_visible();
        LayoutResult::new(size)
    }

    fn style_target(&self) -> StyleTarget {
        let target = StyleTarget::new("number-input");
        if self.invalid {
            target.with_state(PseudoClass::custom("invalid"))
        } else {
            target
        }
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
                if self.invalid {
                    theme.danger()
                } else if enabled {
                    transition.focus_color(theme.border(), accent)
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

        let text_area = Rect::new(
            Point::new(
                bounds.origin.x + self.padding.left,
                bounds.origin.y + self.padding.top,
            ),
            size(
                self.text_width(),
                (self.viewport.height() - self.padding.vertical()).max(1.0),
            ),
        );
        let origin = Point::new(text_area.origin.x - self.scroll_x, text_area.origin.y);
        context.with_clip(text_area, |context| {
            let layout = if self.text_layout.color() == foreground {
                self.text_layout.clone()
            } else {
                self.text_layout.clone().with_color(foreground)
            };
            if self.editor.has_selection() {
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
                let caret_rect = layout.caret_rect(self.editor.focus(), 1.0);
                context.fill_rect(
                    Rect::new(
                        Point::new(caret_rect.origin.x + origin.x, text_area.origin.y),
                        size(1.0, text_area.size.height().max(caret_rect.size.height())),
                    ),
                    accent,
                );
            }
        });

        // Stepper column: a divider, two stacked buttons, and their arrows.
        self.paint_steppers(context, bounds, theme, border, foreground);
    }

    #[allow(clippy::too_many_lines)]
    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        self.reconcile_value();
        match event {
            InputEvent::PointerDown(pointer)
                if pointer.button == Some(PointerButton::Primary) && self.is_enabled() =>
            {
                context.request_focus();
                context.capture_pointer(pointer.pointer_id);
                if let Some(stepper) = self.stepper_at(pointer.position) {
                    self.pressed_stepper = Some(stepper);
                    self.pressed_pointer = Some(pointer.pointer_id);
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
                if self.dragging
                    && self.is_enabled()
                    && pointer.buttons.contains_button(PointerButton::Primary)
                {
                    self.editor
                        .move_to(self.hit_test_caret(pointer.position), true);
                    context.request_redraw();
                    return EventStatus::Handled;
                }
                EventStatus::Ignored
            }
            InputEvent::PointerUp(pointer) => {
                if self.pressed_pointer == Some(pointer.pointer_id) {
                    let pressed = self.pressed_stepper.take();
                    self.pressed_pointer = None;
                    context.release_pointer(pointer.pointer_id);
                    if let Some(stepper) = pressed
                        && self.is_enabled()
                        && self.stepper_at(pointer.position) == Some(stepper)
                    {
                        self.step_by(if stepper == Stepper::Up { 1.0 } else { -1.0 }, context);
                    }
                    context.request_redraw();
                    return EventStatus::Handled;
                }
                if self.dragging {
                    self.dragging = false;
                    context.release_pointer(pointer.pointer_id);
                    return EventStatus::Handled;
                }
                EventStatus::Ignored
            }
            InputEvent::PointerCancel(pointer) => {
                self.dragging = false;
                self.pressed_stepper = None;
                self.pressed_pointer = None;
                context.release_pointer(pointer.pointer_id);
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::TextInput(text) if self.is_enabled() => {
                let filtered = filter_insertion(self.editor.text(), &self.editor.selection(), text);
                self.apply_text_edit(context, |editor| editor.insert(&filtered));
                EventStatus::Handled
            }
            InputEvent::Wheel(wheel) => {
                let delta = match wheel.delta {
                    WheelDelta::Pixels(delta) => delta,
                    WheelDelta::Lines(delta) => Point::new(delta.x * 24.0, delta.y * 24.0),
                };
                if self.focused && self.is_enabled() && delta.y != 0.0 {
                    // A focused input steps its value; an unfocused one leaves
                    // the wheel to ancestors unless the text needs scrolling.
                    self.step_by(if delta.y > 0.0 { 1.0 } else { -1.0 }, context);
                    context.stop_propagation();
                    return EventStatus::Handled;
                }
                let total_width = self.text_layout.size().width() + self.padding.horizontal();
                if total_width <= self.text_width() {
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
            InputEvent::KeyDown(key) if self.is_enabled() => self.handle_key(context, key),
            InputEvent::FocusChanged(FocusChanged { focused }) => {
                self.focused = *focused == Some(context.current_target());
                if !self.focused {
                    self.dragging = false;
                    self.commit(context);
                }
                context.request_redraw();
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn focus_style(&self) -> Option<FocusStyle> {
        // The border already tints toward the accent on focus.
        Some(FocusStyle::None)
    }

    fn accepts_focus(&self) -> bool {
        self.is_enabled()
    }

    fn accessibility(&self) -> Accessibility {
        let mut accessibility =
            Accessibility::new(AccessibilityRole::TextField).with_value(self.editor.text());
        if self.invalid {
            accessibility = accessibility.with_states(AccessibilityState::INVALID);
        }
        if !self.is_enabled() {
            return accessibility.with_states(AccessibilityState::DISABLED);
        }
        accessibility = accessibility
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
                if let Ok(parsed) = value.trim().parse::<f64>() {
                    self.set_value(parsed);
                }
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

impl NumberInput {
    fn paint_steppers(
        &self,
        context: &mut PaintContext<'_>,
        bounds: Rect,
        theme: &dyn Theme,
        border: Color,
        foreground: Color,
    ) {
        let stepper_x = bounds.origin.x + self.viewport.width() - STEPPER_WIDTH;
        let mid_y = bounds.origin.y + self.viewport.height() / 2.0;
        context.fill_rect(
            Rect::new(
                Point::new(stepper_x, bounds.origin.y),
                size(BORDER_WIDTH, self.viewport.height()),
            ),
            border,
        );
        let up = Rect::new(
            Point::new(stepper_x + BORDER_WIDTH, bounds.origin.y),
            size(STEPPER_WIDTH - BORDER_WIDTH, self.viewport.height() / 2.0),
        );
        let down = Rect::new(
            Point::new(stepper_x + BORDER_WIDTH, mid_y),
            size(STEPPER_WIDTH - BORDER_WIDTH, self.viewport.height() / 2.0),
        );
        if self.pressed_stepper == Some(Stepper::Up) {
            context.fill_rect(up, theme.control_pressed_background());
        }
        if self.pressed_stepper == Some(Stepper::Down) {
            context.fill_rect(down, theme.control_pressed_background());
        }
        context.fill_rect(
            Rect::new(
                Point::new(stepper_x, mid_y),
                size(STEPPER_WIDTH, BORDER_WIDTH),
            ),
            border,
        );
        paint_arrow(
            context,
            Point::new(
                up.origin.x + (up.size.width() - 8.0) / 2.0,
                up.origin.y + (up.size.height() - 4.0) / 2.0,
            ),
            true,
            foreground,
        );
        paint_arrow(
            context,
            Point::new(
                down.origin.x + (down.size.width() - 8.0) / 2.0,
                down.origin.y + (down.size.height() - 4.0) / 2.0,
            ),
            false,
            foreground,
        );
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
            Key::Named(NamedKey::ArrowUp) => {
                self.step_by(1.0, context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowDown) => {
                self.step_by(-1.0, context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::PageUp) => {
                self.step_by(PAGE_STEP_FACTOR, context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::PageDown) => {
                self.step_by(-PAGE_STEP_FACTOR, context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::Enter) => {
                self.commit(context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::Escape) => {
                let committed = self.committed;
                self.apply_value(committed, context, false);
                EventStatus::Handled
            }
            Key::Named(NamedKey::Backspace) => {
                self.apply_text_edit(context, |editor| editor.backspace(command));
                EventStatus::Handled
            }
            Key::Named(NamedKey::Delete) => {
                self.apply_text_edit(context, |editor| editor.delete(command));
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
                if self.handle_command_key(context, &key.key, extend) {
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

    /// Clipboard and history shortcuts; returns whether the key was consumed.
    fn handle_command_key(
        &mut self,
        context: &mut EventContext<'_>,
        key: &Key,
        extend: bool,
    ) -> bool {
        match key {
            Key::Character(character) if character.eq_ignore_ascii_case("a") => {
                self.editor.select_all();
                true
            }
            Key::Character(character) if character.eq_ignore_ascii_case("c") => self.copy(context),
            Key::Character(character) if character.eq_ignore_ascii_case("x") => self.cut(context),
            Key::Character(character) if character.eq_ignore_ascii_case("v") => self.paste(context),
            Key::Character(character) if character.eq_ignore_ascii_case("z") => {
                if extend {
                    self.apply_text_edit(context, TextEditor::redo)
                } else {
                    self.apply_text_edit(context, TextEditor::undo)
                }
            }
            Key::Character(character) if character.eq_ignore_ascii_case("y") => {
                self.apply_text_edit(context, TextEditor::redo)
            }
            _ => false,
        }
    }
}

fn normalize_value(value: f64, minimum: f64, maximum: f64) -> f64 {
    let value = if value.is_nan() { 0.0 } else { value };
    let value = value.clamp(minimum, maximum);
    if value == 0.0 { 0.0 } else { value }
}

fn format_number(value: f64) -> String {
    format!("{value}")
}

/// Filters `input` down to the characters that keep the text structurally
/// numeric when inserted at `selection`: digits, one leading sign, and one
/// decimal point. Characters that would form `1.2.3`, `--5`, or `+.-` are
/// dropped individually, so a paste keeps its valid prefix.
fn filter_insertion(text: &str, selection: &Range<usize>, input: &str) -> String {
    let base = format!("{}{}", &text[..selection.start], &text[selection.end..]);
    let mut at = selection.start;
    let mut has_sign = base.starts_with(['+', '-']);
    let mut has_dot = base.contains('.');
    let mut accepted = String::new();
    for character in input.chars() {
        // Nothing may land before an existing sign: `3-5` is not a number.
        let before_sign = at == 0 && has_sign;
        let ok = match character {
            '0'..='9' => !before_sign,
            '+' | '-' => at == 0 && !has_sign,
            '.' => !has_dot && !before_sign,
            _ => false,
        };
        if ok {
            match character {
                '+' | '-' => has_sign = true,
                '.' => has_dot = true,
                _ => {}
            }
            at += character.len_utf8();
            accepted.push(character);
        }
    }
    accepted
}

pub(crate) fn paint_arrow(context: &mut PaintContext<'_>, origin: Point, up: bool, color: Color) {
    for row in 0u8..4 {
        let width = if up {
            2.0 + 2.0 * f32::from(row)
        } else {
            8.0 - 2.0 * f32::from(row)
        };
        context.fill_rect(
            Rect::new(
                Point::new(origin.x + (8.0 - width) / 2.0, origin.y + f32::from(row)),
                size(width, 1.0),
            ),
            color,
        );
    }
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
    Size::new(width, height).expect("number input sizes are non-negative and not NaN")
}

fn empty_layout() -> TextLayout {
    drawen_render::FontdueTextShaper::ubuntu_light().layout(
        "",
        &TextStyle::new(1.0, Color::BLACK),
        None,
    )
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // tests assert exact expected numbers by design
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_core::{
        Color, Constraints, InputEvent, Key, KeyCode, Modifiers, NamedKey, Point, PointerButton,
        PointerButtons, PointerEvent, PointerId, Size, WheelDelta, WheelEvent,
    };
    use drawen_render::{DisplayCommand, DisplayList, PaintContext};
    use drawen_ui::{AccessibilityState, Property, StyleSheet, UiRuntime, Widget};

    use super::NumberInput;

    fn viewport() -> Constraints {
        Constraints::tight(Size::new(200.0, 40.0).expect("valid size")).expect("valid constraints")
    }

    fn key(key: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(key),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    fn select_all() -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Character("a".into()),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::CONTROL,
        })
    }

    fn wheel(dy: f32) -> InputEvent {
        InputEvent::Wheel(WheelEvent {
            position: Point::new(5.0, 5.0),
            delta: WheelDelta::Pixels(Point::new(0.0, dy)),
            modifiers: Modifiers::NONE,
        })
    }

    fn pointer(position: Point, up: bool) -> InputEvent {
        let event = PointerEvent {
            pointer_id: PointerId(1),
            position,
            button: Some(PointerButton::Primary),
            buttons: if up {
                PointerButtons::NONE
            } else {
                PointerButtons::PRIMARY
            },
            modifiers: Modifiers::NONE,
            ..Default::default()
        };
        if up {
            InputEvent::PointerUp(event)
        } else {
            InputEvent::PointerDown(event)
        }
    }

    fn stepper_point(runtime: &UiRuntime, up: bool) -> Point {
        let bounds = runtime.bounds(runtime.root()).expect("input has bounds");
        Point::new(
            bounds.origin.x + bounds.size.width() - 8.0,
            bounds.origin.y + if up { 6.0 } else { bounds.size.height() - 6.0 },
        )
    }

    #[test]
    fn arrow_keys_step_and_clamp_to_the_range() {
        let input = NumberInput::new().with_range(0.0, 3.0).with_value(2.0);
        let value = input.value();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = input.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |number| changes.borrow_mut().push(*number)
        });
        let mut runtime = UiRuntime::new(input);
        runtime.layout(viewport()).expect("layout succeeds");
        runtime.focus_widget(runtime.root()).expect("input focuses");

        let _ = runtime.dispatch_event(&key(NamedKey::ArrowUp));
        assert_eq!(value.get(), 3.0);
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowUp));
        assert_eq!(value.get(), 3.0);
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        assert_eq!(value.get(), 2.0);
        assert_eq!(*changes.borrow(), vec![3.0, 2.0]);
    }

    #[test]
    fn disabled_input_ignores_stepping_and_reports_disabled() {
        let input = NumberInput::new().with_value(5.0).with_enabled(false);
        let value = input.value();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = input.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |number| changes.borrow_mut().push(*number)
        });
        assert!(!input.accepts_focus());
        assert!(
            input
                .accessibility()
                .states
                .contains(AccessibilityState::DISABLED)
        );
        let mut runtime = UiRuntime::new(input);
        runtime.layout(viewport()).expect("layout succeeds");

        let up = stepper_point(&runtime, true);
        let _ = runtime.dispatch_event(&pointer(up, false));
        let _ = runtime.dispatch_event(&pointer(up, true));
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowUp));
        assert_eq!(value.get(), 5.0);
        assert!(changes.borrow().is_empty());
        assert!(!runtime.perform_accessibility_action(
            runtime.root(),
            &drawen_ui::AccessibilityAction::SetValue("9".to_string())
        ));
    }

    #[test]
    fn stepper_buttons_increment_and_decrement() {
        let input = NumberInput::new().with_step(0.5).with_value(1.0);
        let value = input.value();
        let mut runtime = UiRuntime::new(input);
        runtime.layout(viewport()).expect("layout succeeds");

        let up = stepper_point(&runtime, true);
        let _ = runtime.dispatch_event(&pointer(up, false));
        let _ = runtime.dispatch_event(&pointer(up, true));
        assert_eq!(value.get(), 1.5);
        runtime.layout(viewport()).expect("relayout after step");

        let down = stepper_point(&runtime, false);
        let _ = runtime.dispatch_event(&pointer(down, false));
        let _ = runtime.dispatch_event(&pointer(down, true));
        assert_eq!(value.get(), 1.0);
    }

    #[test]
    fn typing_commits_on_enter_and_filters_non_numeric_input() {
        let input = NumberInput::new().with_range(-10.0, 10.0);
        let value = input.value();
        let mut runtime = UiRuntime::new(input);
        runtime.layout(viewport()).expect("layout succeeds");
        runtime.focus_widget(runtime.root()).expect("input focuses");
        let _ = runtime.dispatch_event(&key(NamedKey::End));

        let _ = runtime.dispatch_event(&InputEvent::TextInput("12abc.5".into()));
        // Non-numeric characters are dropped; the number is not committed yet.
        assert_eq!(value.get(), 0.0);
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        assert_eq!(value.get(), 10.0); // 12.5 clamped to the maximum
    }

    #[test]
    fn invalid_text_stays_visible_and_flags_invalid() {
        let input = NumberInput::new().with_value(7.0);
        let value = input.value();
        let mut runtime = UiRuntime::new(input);
        runtime.layout(viewport()).expect("layout succeeds");
        let root = runtime.root();
        runtime.focus_widget(root).expect("input focuses");

        let _ = runtime.dispatch_event(&select_all());
        let _ = runtime.dispatch_event(&InputEvent::TextInput("-".into()));
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        // The invalid text stays visible instead of silently reverting; the
        // committed value is unchanged and the invalid mark is raised.
        assert_eq!(value.get(), 7.0);
        let input = runtime
            .widget_as::<NumberInput>(root)
            .expect("input exists");
        assert_eq!(input.editor.text(), "-");
        assert!(!input.is_valid());
        assert!(
            input
                .accessibility()
                .states
                .contains(AccessibilityState::INVALID)
        );

        // Escape reverts to the committed number and clears the invalid mark.
        let _ = runtime.dispatch_event(&key(NamedKey::Escape));
        let input = runtime
            .widget_as::<NumberInput>(root)
            .expect("input exists");
        assert_eq!(input.editor.text(), "7");
        assert!(input.is_valid());
    }

    #[test]
    fn structural_filter_rejects_extra_signs_and_dots() {
        let mut runtime = UiRuntime::new(NumberInput::new());
        runtime.layout(viewport()).expect("layout succeeds");
        let root = runtime.root();
        runtime.focus_widget(root).expect("input focuses");
        let text = |runtime: &UiRuntime| {
            runtime
                .widget_as::<NumberInput>(root)
                .expect("input exists")
                .editor
                .text()
                .to_owned()
        };

        let _ = runtime.dispatch_event(&select_all());
        let _ = runtime.dispatch_event(&InputEvent::TextInput("1.2.3".into()));
        assert_eq!(text(&runtime), "1.23");
        let _ = runtime.dispatch_event(&select_all());
        let _ = runtime.dispatch_event(&InputEvent::TextInput("--5".into()));
        assert_eq!(text(&runtime), "-5");
        let _ = runtime.dispatch_event(&select_all());
        let _ = runtime.dispatch_event(&InputEvent::TextInput("+.-".into()));
        assert_eq!(text(&runtime), "+.");
        assert!(!runtime.widget_as::<NumberInput>(root).unwrap().is_valid());
    }

    #[test]
    fn nothing_inserts_before_an_existing_sign() {
        let mut runtime = UiRuntime::new(NumberInput::new().with_value(12.0));
        runtime.layout(viewport()).expect("layout succeeds");
        let root = runtime.root();
        runtime.focus_widget(root).expect("input focuses");

        let _ = runtime.dispatch_event(&key(NamedKey::Home));
        let _ = runtime.dispatch_event(&InputEvent::TextInput("-".into()));
        let _ = runtime.dispatch_event(&key(NamedKey::Home));
        let _ = runtime.dispatch_event(&InputEvent::TextInput("3".into()));
        let _ = runtime.dispatch_event(&InputEvent::TextInput("+".into()));
        let input = runtime
            .widget_as::<NumberInput>(root)
            .expect("input exists");
        assert_eq!(input.editor.text(), "-12");
    }

    #[test]
    fn page_keys_step_ten_times_the_step() {
        let input = NumberInput::new().with_step(0.5).with_value(1.0);
        let value = input.value();
        let mut runtime = UiRuntime::new(input);
        runtime.layout(viewport()).expect("layout succeeds");
        runtime.focus_widget(runtime.root()).expect("input focuses");

        let _ = runtime.dispatch_event(&key(NamedKey::PageUp));
        assert_eq!(value.get(), 6.0);
        let _ = runtime.dispatch_event(&key(NamedKey::PageDown));
        assert_eq!(value.get(), 1.0);
    }

    #[test]
    fn wheel_steps_while_focused_and_passes_through_otherwise() {
        let input = NumberInput::new().with_value(1.0);
        let value = input.value();
        let mut runtime = UiRuntime::new(input);
        runtime.layout(viewport()).expect("layout succeeds");
        let root = runtime.root();

        // Unfocused with fitting text: the wheel belongs to an ancestor.
        assert_eq!(
            runtime.dispatch_event(&wheel(24.0)),
            drawen_ui::EventStatus::Ignored
        );
        assert_eq!(value.get(), 1.0);

        runtime.focus_widget(root).expect("input focuses");
        let _ = runtime.dispatch_event(&wheel(24.0));
        assert_eq!(value.get(), 2.0);
        runtime.layout(viewport()).expect("relayout after step");
        let _ = runtime.dispatch_event(&wheel(-24.0));
        assert_eq!(value.get(), 1.0);
    }

    #[test]
    fn invalid_state_matches_the_dss_pseudo_class() {
        let mut runtime = UiRuntime::new(NumberInput::new().with_value(7.0));
        runtime.environment_mut().set_stylesheet(Some(
            StyleSheet::parse("number-input:invalid { border: 2px solid #ff0000; }")
                .expect("valid DSS"),
        ));
        runtime.layout(viewport()).expect("layout succeeds");
        let root = runtime.root();
        runtime.focus_widget(root).expect("input focuses");
        let _ = runtime.dispatch_event(&select_all());
        let _ = runtime.dispatch_event(&InputEvent::TextInput("-".into()));

        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("input paint succeeds");
        let border = list
            .commands()
            .iter()
            .find_map(|command| match command {
                DisplayCommand::StrokeRoundedRect { color, width, .. } => Some((*color, *width)),
                _ => None,
            })
            .expect("input paints a border");
        assert_eq!(border, (Color::rgb(1.0, 0.0, 0.0), 2.0));
    }

    #[test]
    fn bound_value_follows_application_state() {
        let state = Property::new(5.0_f64);
        let input = NumberInput::new().with_range(0.0, 100.0).with_value(5.0);
        let value = input.value();
        let mut runtime = UiRuntime::new(input);
        let _binding = runtime.bind(&value, &state);
        runtime.layout(viewport()).expect("layout succeeds");
        assert_eq!(value.get(), 5.0);

        state.set(42.0);
        assert_eq!(value.get(), 42.0);
        state.set(500.0);
        assert_eq!(value.get(), 100.0); // clamped by the property normalizer
    }

    #[test]
    fn set_value_emits_property_changed_but_not_user_changed() {
        let mut input = NumberInput::new();
        let value = input.value();
        let property_changes = Rc::new(RefCell::new(0));
        let user_changes = Rc::new(RefCell::new(0));
        let _property = value.subscribe({
            let property_changes = Rc::clone(&property_changes);
            move |_| *property_changes.borrow_mut() += 1
        });
        let _user = input.changed().subscribe({
            let user_changes = Rc::clone(&user_changes);
            move |_| *user_changes.borrow_mut() += 1
        });
        input.set_value(9.0);
        assert_eq!(value.get(), 9.0);
        assert_eq!(*property_changes.borrow(), 1);
        assert_eq!(*user_changes.borrow(), 0);
    }
}
