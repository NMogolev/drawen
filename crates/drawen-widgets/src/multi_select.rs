//! A dropdown whose options carry checkboxes and several may be selected.

use drawen_core::{
    Constraints, InputEvent, Insets, Key, NamedKey, Point, PointerButton, Rect, Size,
};
use drawen_render::{PaintContext, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, Border, DssStyle, EventContext, EventPhase, EventStatus, FocusStyle,
    LayoutContext, LayoutResult, Property, PropertyRegistration, Signal, StyleTarget,
    UiEnvironment, Widget,
};

const DEFAULT_WIDTH: f32 = 160.0;
const HORIZONTAL_PADDING: f32 = 8.0;
const VERTICAL_PADDING: f32 = 6.0;
const ARROW_WIDTH: f32 = 16.0;
const CHECKBOX_SIZE: f32 = 18.0;
const CHECKBOX_GAP: f32 = 6.0;
const MARK_INSET: f32 = 5.0;
const MIN_CONTROL_HEIGHT: f32 = 24.0;

/// A compact multi-selection control with an inline, expandable list of
/// checkbox options.
///
/// The list is part of the widget's normal layout when open, so options stay
/// compatible with the retained tree's clipping, hit testing, and focus model.
/// Picking an option toggles its checkbox and keeps the list open for further
/// picks.
///
/// The selection is a [`Property`]: bind application state to it with
/// `runtime.bind(&multi_select.selected(), &state.options)`. Every write is
/// normalized: indices are sorted, deduplicated, and out-of-range indices are
/// pruned, including `UiRuntime::bind` copies. The open/closed popup state is
/// transient interaction state, not a bindable property.
pub struct MultiSelect {
    options: Vec<String>,
    selected: Property<Vec<usize>>,
    changed: Signal<Vec<usize>>,
    open: bool,
    active: Option<usize>,
    placeholder: Option<String>,
    size: Size,
    header_height: f32,
    row_height: f32,
}

impl MultiSelect {
    /// Creates a multi-select from text options without an initial selection.
    #[must_use]
    pub fn new<T>(options: impl IntoIterator<Item = T>) -> Self
    where
        T: Into<String>,
    {
        let options = options.into_iter().map(Into::into).collect::<Vec<_>>();
        let count = options.len();
        Self {
            selected: Property::normalized(Vec::new(), move |mut indices: Vec<usize>| {
                indices.retain(|&index| index < count);
                indices.sort_unstable();
                indices.dedup();
                indices
            }),
            options,
            changed: Signal::new(),
            open: false,
            active: None,
            placeholder: None,
            size: Size::ZERO,
            header_height: 0.0,
            row_height: 0.0,
        }
    }

    /// Returns this multi-select with header text shown while nothing is
    /// selected. The default header is empty.
    #[must_use]
    pub fn with_placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.placeholder = Some(placeholder.into());
        self
    }

    /// Returns the available options in display order.
    #[must_use]
    pub fn options(&self) -> &[String] {
        &self.options
    }

    /// Returns the selection property shared with this multi-select.
    ///
    /// The stored value is the sorted, deduplicated list of selected option
    /// indices. Every write is normalized: an out-of-range index is pruned
    /// rather than panicking, including `UiRuntime::bind` copies. Bind state
    /// with `runtime.bind(&multi_select.selected(), &state.options)` and read
    /// the scalar with `multi_select.selected().get()`. The property's
    /// `changed` signal fires on every write; [`Self::changed`] fires only on
    /// user interaction.
    pub fn selected(&self) -> Property<Vec<usize>> {
        self.selected.clone()
    }

    /// Returns the selected option texts in index order.
    #[must_use]
    pub fn selected_options(&self) -> Vec<&str> {
        self.selected
            .get()
            .iter()
            .filter_map(|&index| self.options.get(index).map(String::as_str))
            .collect()
    }

    /// Returns whether the option at `index` is selected.
    #[must_use]
    pub fn is_selected(&self, index: usize) -> bool {
        self.selected.with(|indices| indices.contains(&index))
    }

    /// Sets the selected options.
    ///
    /// Emits `selected().changed()` when the normalized value differs, but not
    /// the user-only [`Self::changed`] signal. Indices are sorted,
    /// deduplicated, and pruned to the available options. When the property is
    /// watched or bound through the runtime, the change invalidates paint.
    pub fn set_selected(&mut self, selected: Vec<usize>) {
        self.selected.set(selected);
    }

    /// Returns whether the options list is currently expanded.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.open
    }

    /// Returns a signal emitted when a user toggles an option, carrying the
    /// full normalized selection after the toggle.
    #[must_use]
    pub fn changed(&self) -> Signal<Vec<usize>> {
        self.changed.clone()
    }

    fn header_text(&self) -> String {
        let labels = self.selected_options().join(", ");
        if labels.is_empty() {
            self.placeholder.clone().unwrap_or_default()
        } else {
            labels
        }
    }

    fn set_open(&mut self, open: bool, context: &mut EventContext<'_>) {
        if self.open == open {
            return;
        }
        self.open = open;
        if open && self.active.is_none() && !self.options.is_empty() {
            self.active = Some(
                self.selected
                    .with(|indices| indices.first().copied().unwrap_or(0)),
            );
        }
        context.request_layout();
    }

    fn toggle_user(&mut self, index: usize, context: &mut EventContext<'_>) {
        self.toggle_state(index);
        self.active = Some(index);
        context.request_redraw();
    }

    fn toggle_state(&mut self, index: usize) {
        if index >= self.options.len() {
            return;
        }
        let mut selected = self.selected.get();
        if let Some(position) = selected.iter().position(|&value| value == index) {
            selected.remove(position);
        } else {
            selected.push(index);
        }
        self.selected.set(selected);
        self.changed.emit(&self.selected.get());
    }

    fn move_active(&mut self, offset: isize, context: &mut EventContext<'_>) {
        if self.move_active_state(offset) {
            context.request_redraw();
        }
    }

    fn move_active_state(&mut self, offset: isize) -> bool {
        let Some(last) = self.options.len().checked_sub(1) else {
            return false;
        };
        let current = self
            .active
            .unwrap_or(if offset.is_negative() { last } else { 0 });
        let next = current.saturating_add_signed(offset).min(last);
        if self.active == Some(next) {
            return false;
        }
        self.active = Some(next);
        true
    }

    fn option_at(&self, point: Point) -> Option<usize> {
        if !self.open || self.row_height <= 0.0 || point.y < self.header_height {
            return None;
        }
        self.options.iter().enumerate().find_map(|(index, _)| {
            let top = self.header_height + option_offset(index, self.row_height);
            (point.y >= top && point.y < top + self.row_height).then_some(index)
        })
    }
}

impl Widget for MultiSelect {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.paint(&self.selected);
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        let environment = context.environment();
        let font = environment.font_for(&style);
        let font_size = font.pixel_size(environment.logical_dpi());
        let foreground = style.foreground_or(environment.theme().foreground());
        let text_style = TextStyle::new_with_font(font, foreground);
        let padding = style.padding_or(default_padding());
        self.header_height = (font_size + padding.vertical()).max(MIN_CONTROL_HEIGHT);
        self.row_height = self.header_height;
        let intrinsic_width = self.options.iter().fold(DEFAULT_WIDTH, |width, option| {
            let layout = environment.text_shaper().layout(option, &text_style, None);
            width.max(
                layout.size().width()
                    + padding.horizontal()
                    + CHECKBOX_SIZE
                    + CHECKBOX_GAP
                    + ARROW_WIDTH,
            )
        });
        let width = if constraints.max().width().is_finite() {
            constraints.max().width()
        } else {
            intrinsic_width
        };
        let height = self.header_height
            + if self.open {
                option_offset(self.options.len(), self.row_height)
            } else {
                0.0
            };
        self.size = constraints.constrain(size(width, height));
        LayoutResult::new(self.size)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("multi-select")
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
        let font = environment.font_for(style);
        let text_style = TextStyle::new_with_font(font, foreground);
        let padding = style.padding_or(default_padding());
        let header = Rect::new(bounds.origin, size(bounds.size.width(), self.header_height));
        let transition = context.transition();
        let accent = style.accent_or(theme.accent());
        let header_bg = style.background.unwrap_or_else(|| {
            transition.control_color(
                theme.control_background(),
                theme.control_hover_background(),
                theme.control_pressed_background(),
            )
        });
        if !crate::glass::try_paint_glass_control(context, header, radius, header_bg, theme) {
            context.fill_rounded_rect(header, radius, header_bg);
        }
        let border = style
            .border
            .unwrap_or_else(|| Border::new(1.0, transition.focus_color(theme.border(), accent)));
        context.stroke_rounded_rect(
            header,
            crate::glass::glass_corners(radius, theme),
            border.width,
            border.color,
        );
        let header_text = self.header_text();
        if !header_text.is_empty() {
            let text = environment.text_shaper().layout(
                &header_text,
                &text_style,
                Some((header.size.width() - padding.horizontal() - ARROW_WIDTH).max(0.0)),
            );
            context.draw_text(
                text,
                Point::new(
                    header.origin.x + padding.left,
                    header.origin.y + padding.top,
                ),
            );
        }
        crate::glyphs::paint_chevron(
            context,
            Point::new(
                header.right() - padding.right - 4.0,
                header.origin.y + header.size.height() / 2.0,
            ),
            8.0,
            1.6,
            self.open,
            foreground,
        );

        if !self.open {
            return;
        }
        context.with_clip(bounds, |context| {
            let popup = Rect::new(
                Point::new(bounds.origin.x, bounds.origin.y + self.header_height),
                size(
                    bounds.size.width(),
                    (bounds.size.height() - self.header_height).max(0.0),
                ),
            );
            if !crate::glass::try_paint_glass_panel(
                context,
                popup,
                0.0,
                theme.raised_surface(),
                theme,
            ) {
                context.fill_rect(popup, theme.raised_surface());
            }
            for (index, option) in self.options.iter().enumerate() {
                let row = Rect::new(
                    Point::new(
                        bounds.origin.x,
                        bounds.origin.y
                            + self.header_height
                            + option_offset(index, self.row_height),
                    ),
                    size(bounds.size.width(), self.row_height),
                );
                if self.active == Some(index) {
                    context.fill_rect(row, theme.selection());
                    context.fill_rect(Rect::new(row.origin, size(3.0, row.size.height())), accent);
                }
                let checked = self.is_selected(index);
                let indicator = Rect::new(
                    Point::new(
                        row.origin.x + padding.left,
                        row.origin.y + (row.size.height() - CHECKBOX_SIZE) / 2.0,
                    ),
                    size(CHECKBOX_SIZE, CHECKBOX_SIZE),
                );
                let indicator_radius = theme.corner_radius().min(CHECKBOX_SIZE / 2.0);
                let (background, border_color) = if checked {
                    (accent, accent)
                } else {
                    (theme.surface(), theme.border())
                };
                context.fill_rounded_rect(indicator, indicator_radius, background);
                context.stroke_rounded_rect(indicator, indicator_radius, 1.0, border_color);
                if checked {
                    context.fill_rect(
                        indicator.inset(Insets::all(MARK_INSET)),
                        style
                            .foreground
                            .unwrap_or_else(|| theme.accent_foreground()),
                    );
                }
                let text = environment.text_shaper().layout(
                    option,
                    &text_style,
                    Some(
                        (row.size.width() - padding.horizontal() - CHECKBOX_SIZE - CHECKBOX_GAP)
                            .max(0.0),
                    ),
                );
                context.draw_text(
                    text,
                    Point::new(
                        row.origin.x + padding.left + CHECKBOX_SIZE + CHECKBOX_GAP,
                        row.origin.y + padding.top,
                    ),
                );
            }
        });
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                context.request_focus();
                if let Some(index) = self.option_at(pointer.position) {
                    self.toggle_user(index, context);
                } else if pointer.position.y < self.header_height {
                    self.set_open(!self.open, context);
                }
                EventStatus::Handled
            }
            InputEvent::KeyDown(key) if !key.repeat => match key.key {
                Key::Named(NamedKey::Enter | NamedKey::Space) => {
                    if self.open {
                        if let Some(index) = self.active {
                            self.toggle_user(index, context);
                        }
                        if matches!(key.key, Key::Named(NamedKey::Enter)) {
                            self.set_open(false, context);
                        }
                    } else {
                        self.set_open(true, context);
                    }
                    EventStatus::Handled
                }
                Key::Named(NamedKey::Escape) if self.open => {
                    self.set_open(false, context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::ArrowDown | NamedKey::ArrowUp) => {
                    let offset = if matches!(key.key, Key::Named(NamedKey::ArrowDown)) {
                        1
                    } else {
                        -1
                    };
                    if !self.open {
                        self.set_open(true, context);
                    }
                    self.move_active(offset, context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::Home) if !self.options.is_empty() => {
                    if !self.open {
                        self.set_open(true, context);
                    }
                    self.active = Some(0);
                    context.request_redraw();
                    EventStatus::Handled
                }
                Key::Named(NamedKey::End) if !self.options.is_empty() => {
                    if !self.open {
                        self.set_open(true, context);
                    }
                    self.active = Some(self.options.len() - 1);
                    context.request_redraw();
                    EventStatus::Handled
                }
                _ => EventStatus::Ignored,
            },
            _ => EventStatus::Ignored,
        }
    }

    fn focus_style(&self) -> Option<FocusStyle> {
        // The border already tints toward the accent on focus.
        Some(FocusStyle::None)
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn accessibility(&self) -> Accessibility {
        let mut accessibility = Accessibility::new(AccessibilityRole::ComboBox)
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(
                AccessibilityActions::FOCUS
                    | AccessibilityActions::CLICK
                    | AccessibilityActions::TOGGLE
                    | AccessibilityActions::EXPAND
                    | AccessibilityActions::COLLAPSE
                    | AccessibilityActions::INCREMENT
                    | AccessibilityActions::DECREMENT,
            );
        let header_text = self.header_text();
        if !header_text.is_empty() {
            accessibility = accessibility.with_value(header_text);
        }
        if self.open {
            accessibility = accessibility.with_states(AccessibilityState::EXPANDED);
        }
        accessibility
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        match action {
            AccessibilityAction::Click => {
                self.open = !self.open;
                true
            }
            AccessibilityAction::Expand => {
                self.open = true;
                true
            }
            AccessibilityAction::Collapse => {
                self.open = false;
                true
            }
            AccessibilityAction::Toggle => {
                let index = self.active.unwrap_or(0);
                self.toggle_state(index);
                true
            }
            AccessibilityAction::Increment => self.move_active_state(1),
            AccessibilityAction::Decrement => self.move_active_state(-1),
            _ => false,
        }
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
    Size::new(width, height).expect("multi-select sizes are non-negative and not NaN")
}

#[allow(clippy::cast_precision_loss)]
fn option_offset(index: usize, row_height: f32) -> f32 {
    // UI coordinates are f32 throughout. At magnitudes where an index loses
    // precision, individual logical pixels cannot be distinguished either.
    index as f32 * row_height
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_core::{KeyCode, Modifiers, PointerButtons, PointerEvent, PointerId};
    use drawen_ui::UiRuntime;

    use super::*;

    fn header_height() -> f32 {
        let environment = UiEnvironment::default();
        let font = environment.font_for(&DssStyle::default());
        (font.pixel_size(environment.logical_dpi()) + 2.0 * VERTICAL_PADDING)
            .max(MIN_CONTROL_HEIGHT)
    }

    fn row_y(index: usize) -> f32 {
        let header = header_height();
        header + option_offset(index, header) + header / 2.0
    }

    fn constraints() -> Constraints {
        Constraints::tight(size(200.0, 200.0)).expect("valid constraints")
    }

    #[test]
    fn pointer_toggles_options_and_keeps_the_list_open() {
        let multi = MultiSelect::new(["One", "Two", "Three"]);
        let selected = multi.selected();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = multi.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |value| changes.borrow_mut().push(value.clone())
        });
        let mut runtime = UiRuntime::new(multi);
        runtime.layout(constraints()).expect("layout succeeds");

        let _ = runtime.dispatch_event(&pointer(1.0)); // open
        runtime
            .layout(constraints())
            .expect("expanded layout succeeds");
        let _ = runtime.dispatch_event(&pointer(row_y(0)));
        let _ = runtime.dispatch_event(&pointer(row_y(2)));
        assert_eq!(selected.get(), vec![0, 2]);
        assert_eq!(*changes.borrow(), vec![vec![0], vec![0, 2]]);

        // No relayout between picks: the list must still be open and hit-test
        // rows at the same geometry.
        let _ = runtime.dispatch_event(&pointer(row_y(0)));
        assert_eq!(selected.get(), vec![2]);
        assert_eq!(changes.borrow().last(), Some(&vec![2]));
    }

    #[test]
    fn keyboard_opens_toggles_and_closes() {
        let multi = MultiSelect::new(["One", "Two", "Three"]);
        let selected = multi.selected();
        let mut runtime = UiRuntime::new(multi);
        runtime.layout(constraints()).expect("layout succeeds");

        let _ = runtime.dispatch_event(&pointer(1.0)); // focus + open
        runtime
            .layout(constraints())
            .expect("expanded layout succeeds");
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown)); // active 1
        let _ = runtime.dispatch_event(&key(NamedKey::Space)); // toggle 1
        assert_eq!(selected.get(), vec![1]);
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown)); // active 2
        let _ = runtime.dispatch_event(&key(NamedKey::Enter)); // toggle 2 + close
        assert_eq!(selected.get(), vec![1, 2]);

        // Closed and relaid out: a click below the header hits nothing, and a
        // header click reopens the list.
        runtime
            .layout(constraints())
            .expect("closed layout succeeds");
        let _ = runtime.dispatch_event(&pointer(row_y(0)));
        assert_eq!(selected.get(), vec![1, 2]);
        let _ = runtime.dispatch_event(&pointer(1.0));
        runtime
            .layout(constraints())
            .expect("reopened layout succeeds");
        let _ = runtime.dispatch_event(&pointer(row_y(0)));
        assert_eq!(selected.get(), vec![0, 1, 2]);
    }

    #[test]
    fn bound_selected_follows_application_state() {
        let state = Property::new(vec![0_usize]);
        let multi = MultiSelect::new(["One", "Two", "Three"]);
        let selected = multi.selected();
        let mut runtime = UiRuntime::new(multi);
        let _binding = runtime.bind(&selected, &state);
        runtime.layout(constraints()).expect("layout succeeds");
        assert_eq!(selected.get(), vec![0]);

        state.set(vec![2, 0]);
        assert_eq!(selected.get(), vec![0, 2]);

        // A binding copies the source verbatim; out-of-range indices prune.
        state.set(vec![99]);
        assert_eq!(selected.get(), Vec::<usize>::new());
    }

    #[test]
    fn set_selected_emits_property_changed_but_not_user_changed() {
        let multi = MultiSelect::new(["One", "Two"]);
        let selected = multi.selected();
        let property_changes = Rc::new(RefCell::new(Vec::new()));
        let user_changes = Rc::new(RefCell::new(Vec::new()));
        let _property = selected.subscribe({
            let property_changes = Rc::clone(&property_changes);
            move |value| property_changes.borrow_mut().push(value.clone())
        });
        let _user = multi.changed().subscribe({
            let user_changes = Rc::clone(&user_changes);
            move |value| user_changes.borrow_mut().push(value.clone())
        });
        let mut runtime = UiRuntime::new(multi);
        runtime.layout(constraints()).expect("layout succeeds");

        selected.set(vec![1]);
        assert_eq!(*property_changes.borrow(), vec![vec![1]]);
        assert!(user_changes.borrow().is_empty());
    }

    #[test]
    fn writes_normalize_sort_dedup_and_prune() {
        let multi = MultiSelect::new(["One", "Two", "Three"]);
        let selected = multi.selected();
        selected.set(vec![2, 0, 2, 99]);
        assert_eq!(selected.get(), vec![0, 2]);
        assert_eq!(multi.selected_options(), vec!["One", "Three"]);
        assert!(multi.is_selected(2));
        assert!(!multi.is_selected(1));
    }

    #[test]
    fn header_joins_labels_and_falls_back_to_placeholder() {
        let mut multi = MultiSelect::new(["One", "Two", "Three"]).with_placeholder("Pick topics");
        assert_eq!(multi.accessibility().value.as_deref(), Some("Pick topics"));
        multi.set_selected(vec![2, 0]);
        assert_eq!(multi.accessibility().value.as_deref(), Some("One, Three"));
    }

    #[test]
    fn accessibility_expands_and_toggles() {
        let mut multi = MultiSelect::new(["One", "Two"]);
        assert!(multi.accessibility_action(&AccessibilityAction::Expand));
        assert!(multi.is_open());
        assert!(multi.accessibility_action(&AccessibilityAction::Toggle));
        assert_eq!(multi.selected().get(), vec![0]);
        assert!(multi.accessibility_action(&AccessibilityAction::Increment));
        assert!(multi.accessibility_action(&AccessibilityAction::Toggle));
        assert_eq!(multi.selected().get(), vec![0, 1]);
        assert!(multi.accessibility_action(&AccessibilityAction::Collapse));
        assert!(!multi.is_open());
    }

    fn pointer(y: f32) -> InputEvent {
        InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(1.0, y),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn key(key: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(key),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }
}
