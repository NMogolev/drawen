//! A compact selection control with a floating option list.

use std::{cell::RefCell, rc::Rc, time::Duration};

use drawen_core::{
    Constraints, CornerRadii, InputEvent, Insets, Key, Modifiers, NamedKey, Point, PointerButton,
    Rect, Size, WheelDelta,
};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, ChildLayout, DismissPolicy, DssStyle, EventContext, EventPhase,
    EventStatus, FocusStyle, LayoutContext, LayoutResult, OverlayAlign, OverlayOptions,
    OverlayPlacement, OverlaySide, Property, PropertyRegistration, Signal, StyleTarget,
    UiEnvironment, Widget,
};

const DEFAULT_WIDTH: f32 = 120.0;
const HORIZONTAL_PADDING: f32 = 8.0;
const VERTICAL_PADDING: f32 = 6.0;
const ARROW_WIDTH: f32 = 16.0;
const MAX_VISIBLE_ROWS: usize = 8;
/// Keyboard page step; keep in sync with [`MAX_VISIBLE_ROWS`].
const PAGE_STEP: isize = 8;
const TYPE_AHEAD_TIMEOUT: Duration = Duration::from_secs(1);

/// Render state shared between a [`Dropdown`] and its popup child.
///
/// Both widgets live on the UI thread. The field publishes the options, the
/// committed selection, and its width during layout; the popup reports hover
/// and clicks back through the same cell. The highlight (`active`) lives here
/// alone so pointer hover and keyboard navigation never diverge.
#[derive(Default)]
struct PopupState {
    options: Vec<String>,
    selected: Option<usize>,
    active: Option<usize>,
    click: Option<usize>,
    scroll: usize,
    width: f32,
}

impl PopupState {
    fn visible_rows(&self) -> usize {
        self.options.len().min(MAX_VISIBLE_ROWS)
    }

    fn max_scroll(&self) -> usize {
        self.options.len().saturating_sub(self.visible_rows())
    }

    /// Scrolls just enough to keep the highlighted row on screen. Called when
    /// the keyboard moves the highlight, not on every layout, so a wheel scroll
    /// is not pulled back toward a stale highlight.
    fn ensure_active_visible(&mut self) {
        let visible = self.visible_rows();
        if let Some(active) = self.active {
            if active < self.scroll {
                self.scroll = active;
            } else if active >= self.scroll + visible {
                self.scroll = active + 1 - visible;
            }
        }
        self.scroll = self.scroll.min(self.max_scroll());
    }
}

/// A compact selection control with a floating list of text options.
///
/// The field paints the closed header; the list floats through the runtime
/// overlay layer below it, flips above when the viewport is too small, scrolls
/// when longer than eight rows, and closes on an outside click. Append the
/// popup returned by [`Self::popup`] as the widget's single child:
///
/// ```text
/// dropdown
/// └── dropdown-popup   (floating options, measured only while open)
/// ```
///
/// ```rust,ignore
/// let dropdown = Dropdown::new(["Auto", "Compact", "Roomy"]);
/// let selected = dropdown.selected();
/// let popup = dropdown.popup();
/// let dropdown = runtime.append_child(parent, dropdown)?;
/// runtime.append_child(dropdown, popup)?;
/// ```
///
/// While the list is open, Arrow keys move the highlight without committing;
/// `Enter`, `Space`, or a pointer click commits it and closes the list.
/// `Escape`, an outside click, or losing focus closes it without changing the
/// selection. Typing characters jumps to the matching option (type-ahead).
///
/// The selection is a [`Property`]: bind application state to it with
/// `runtime.bind(&dropdown.selected(), &state.option)`. A binding copy of an
/// out-of-range index resolves to no selection. The open/closed popup state is
/// transient interaction state, not a bindable property.
#[doc(alias = "ComboBox")]
pub struct Dropdown {
    options: Vec<String>,
    selected: Property<Option<usize>>,
    changed: Signal<usize>,
    selected_changed: Signal<Option<usize>>,
    enabled: Property<bool>,
    open: bool,
    size: Size,
    header_height: f32,
    shared: Rc<RefCell<PopupState>>,
    type_ahead: String,
    type_ahead_age: Duration,
}

impl Dropdown {
    /// Creates a dropdown from text options without an initial selection.
    #[must_use]
    pub fn new<T>(options: impl IntoIterator<Item = T>) -> Self
    where
        T: Into<String>,
    {
        let options = options.into_iter().map(Into::into).collect::<Vec<_>>();
        let count = options.len();
        Self {
            selected: Property::normalized(None, move |selected| {
                selected.filter(|&index| index < count)
            }),
            options,
            changed: Signal::new(),
            selected_changed: Signal::new(),
            enabled: Property::new(true),
            open: false,
            size: Size::ZERO,
            header_height: 0.0,
            shared: Rc::new(RefCell::new(PopupState::default())),
            type_ahead: String::new(),
            type_ahead_age: Duration::ZERO,
        }
    }

    /// Returns the popup child to append as this widget's single child.
    ///
    /// Call this before moving the field into the runtime; the popup shares
    /// state with the field and has no standalone behavior.
    #[must_use]
    pub fn popup(&self) -> DropdownPopup {
        DropdownPopup {
            shared: Rc::clone(&self.shared),
            size: Size::ZERO,
            row_height: 0.0,
            text_layouts: Vec::new(),
        }
    }

    /// Returns the available options in display order.
    #[must_use]
    pub fn options(&self) -> &[String] {
        &self.options
    }

    /// Returns the selection property shared with this dropdown.
    ///
    /// The stored value is the selected option index, or `None` when no option
    /// is selected. Every write is normalized: an out-of-range index resolves to
    /// `None`, including `UiRuntime::bind` copies. Bind state with
    /// `runtime.bind(&dropdown.selected(), &state.option)` and read the scalar
    /// with `dropdown.selected().get()`. The property's `changed` signal fires
    /// on every write; [`Self::changed`] fires only on user interaction.
    pub fn selected(&self) -> Property<Option<usize>> {
        self.selected.clone()
    }

    /// Returns the selected option text, if one is selected.
    #[must_use]
    pub fn selected_option(&self) -> Option<&str> {
        self.selected
            .get()
            .and_then(|index| self.options.get(index).map(String::as_str))
    }

    /// Sets the selected option.
    ///
    /// Emits `selected().changed()` when the value differs, but not the
    /// user-only [`Self::changed`] signal. When the property is watched or bound
    /// through the runtime, the change invalidates paint.
    ///
    /// # Panics
    ///
    /// Panics if `selected` does not refer to an available option.
    pub fn set_selected(&mut self, selected: Option<usize>) {
        self.assert_valid_selection(selected);
        self.selected.set(selected);
    }

    /// Returns whether the options list is currently expanded.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.open
    }

    /// Returns a signal emitted when a user selects a different option.
    #[must_use]
    pub fn changed(&self) -> Signal<usize> {
        self.changed.clone()
    }

    /// Returns a signal emitted whenever the user selects a new option,
    /// carrying `Some(index)` to match [`Self::selected`]'s `Property<Option<usize>>`.
    #[must_use]
    pub fn selected_changed(&self) -> Signal<Option<usize>> {
        self.selected_changed.clone()
    }

    /// Returns the enabled property shared with this dropdown.
    ///
    /// A disabled dropdown ignores pointer and keyboard input, closes its
    /// list, skips sequential focus, reports the disabled accessibility state
    /// (styled as `dropdown:disabled` in DSS), and paints muted. Bind
    /// application state to it with
    /// `runtime.bind(&dropdown.enabled(), &state.is_valid)`.
    pub fn enabled(&self) -> Property<bool> {
        self.enabled.clone()
    }

    /// Returns whether the dropdown accepts input.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled.get()
    }

    /// Sets whether the dropdown accepts input. Disabling closes the list.
    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled.set(enabled) && !enabled {
            self.open = false;
            self.type_ahead.clear();
            let mut shared = self.shared.borrow_mut();
            shared.active = None;
            shared.scroll = 0;
        }
    }

    /// Returns this dropdown with the supplied enabled state.
    #[must_use]
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.set_enabled(enabled);
        self
    }

    /// Moves the highlight to `index`, scrolling it into view, and relayouts so
    /// the popup republishes. Used by every keyboard navigation path.
    fn set_highlight(&mut self, index: Option<usize>, context: &mut EventContext<'_>) {
        let mut shared = self.shared.borrow_mut();
        shared.active = index;
        shared.ensure_active_visible();
        drop(shared);
        context.request_layout();
    }

    /// Opens the list, highlighting the committed selection or the first
    /// option (the last when `from_end`).
    fn open_list(&mut self, context: &mut EventContext<'_>, from_end: bool) {
        if self.options.is_empty() || self.open {
            return;
        }
        self.open = true;
        let fallback = if from_end { self.options.len() - 1 } else { 0 };
        let index = self.selected.get().or(Some(fallback));
        self.set_highlight(index, context);
    }

    /// Closes the list without committing; the selection stays untouched.
    fn close_list(&mut self, context: &mut EventContext<'_>) {
        if !self.open {
            return;
        }
        self.open = false;
        self.type_ahead.clear();
        let mut shared = self.shared.borrow_mut();
        shared.active = None;
        shared.scroll = 0;
        drop(shared);
        context.request_layout();
    }

    /// Commits `index` as the user selection and closes the list.
    fn commit(&mut self, index: usize, context: &mut EventContext<'_>) {
        self.assert_valid_selection(Some(index));
        if self.selected.get() != Some(index) {
            self.selected.set(Some(index));
            self.changed.emit(&index);
            self.selected_changed.emit(&Some(index));
        }
        self.close_list(context);
        context.request_redraw();
    }

    /// Commits without an event context (popup clicks consumed during layout,
    /// accessibility actions). The runtime invalidates layout around both.
    fn commit_inner(&mut self, index: usize) {
        if index >= self.options.len() {
            return;
        }
        if self.selected.get() != Some(index) {
            self.selected.set(Some(index));
            self.changed.emit(&index);
            self.selected_changed.emit(&Some(index));
        }
        self.open = false;
        self.type_ahead.clear();
        let mut shared = self.shared.borrow_mut();
        shared.active = None;
        shared.scroll = 0;
    }

    /// Moves the highlight by `offset` rows, clamped at the ends. A closed
    /// list opens first instead of moving, so arrows never commit silently.
    fn step_highlight(&mut self, offset: isize, context: &mut EventContext<'_>) {
        if !self.open {
            self.open_list(context, offset.is_negative());
            return;
        }
        let Some(last) = self.options.len().checked_sub(1) else {
            return;
        };
        let current = self.shared.borrow().active.unwrap_or(0);
        let next = current.saturating_add_signed(offset).min(last);
        if next != current {
            self.set_highlight(Some(next), context);
        }
    }

    /// Highlights the first or last option, opening the list when closed.
    fn highlight_edge(&mut self, last: bool, context: &mut EventContext<'_>) {
        if self.options.is_empty() {
            return;
        }
        self.open = true;
        let index = if last { self.options.len() - 1 } else { 0 };
        self.set_highlight(Some(index), context);
    }

    /// Extends the type-ahead buffer and jumps to the matching option. While
    /// open the match is only highlighted; while closed it commits directly,
    /// like a native select.
    fn type_ahead(&mut self, text: &str, context: &mut EventContext<'_>) -> EventStatus {
        if text.chars().any(char::is_control) {
            return EventStatus::Ignored;
        }
        if self.type_ahead_age >= TYPE_AHEAD_TIMEOUT {
            self.type_ahead.clear();
        }
        self.type_ahead
            .extend(text.chars().flat_map(char::to_lowercase));
        self.type_ahead_age = Duration::ZERO;
        if let Some(index) = self.type_ahead_match() {
            if self.open {
                self.set_highlight(Some(index), context);
            } else {
                self.commit(index, context);
            }
        }
        EventStatus::Handled
    }

    /// Finds the next option matching the type-ahead buffer, cycling from the
    /// current position. A buffer of one repeated character cycles through the
    /// options starting with that character.
    fn type_ahead_match(&self) -> Option<usize> {
        let first = self.type_ahead.chars().next()?;
        let cycling = self.type_ahead.chars().all(|character| character == first);
        let shared = self.shared.borrow();
        let len = shared.options.len();
        if len == 0 {
            return None;
        }
        let current = if self.open {
            shared.active
        } else {
            self.selected.get()
        };
        let start = current.map_or(0, |index| index + 1);
        (0..len)
            .map(|offset| (start + offset) % len)
            .find(|&index| {
                let option = shared.options[index].to_lowercase();
                if cycling {
                    option.starts_with(first)
                } else {
                    option.starts_with(self.type_ahead.as_str())
                }
            })
    }

    fn assert_valid_selection(&self, selected: Option<usize>) {
        assert!(
            selected.is_none_or(|index| index < self.options.len()),
            "dropdown selection must refer to an available option"
        );
    }

    fn accept_accessibility_value(&mut self, value: &str) -> bool {
        let Some(index) = self.options.iter().position(|option| option == value) else {
            return false;
        };
        self.commit_inner(index);
        true
    }

    fn accept_accessibility_step(&mut self, offset: isize) -> bool {
        let Some(last) = self.options.len().checked_sub(1) else {
            return false;
        };
        let selected = self
            .selected
            .get()
            .unwrap_or(if offset.is_negative() { last } else { 0 });
        let next = selected.saturating_add_signed(offset).min(last);
        self.commit_inner(next);
        true
    }
}

impl Widget for Dropdown {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.paint(&self.selected);
        // Disabling drops the floating list, which is geometry.
        properties.layout(&self.enabled);
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        // Consume a popup click recorded during the previous event pass.
        let click = self.shared.borrow_mut().click.take();
        if let Some(index) = click {
            self.commit_inner(index);
        }
        if !self.is_enabled() {
            self.open = false;
            self.type_ahead.clear();
        }

        let style = context.style();
        let environment = context.environment();
        let font = environment.font_for(&style);
        let font_size = font.pixel_size(environment.logical_dpi());
        let foreground = style.foreground_or(environment.theme().foreground());
        let text_style = TextStyle::new_with_font(font, foreground);
        let padding = style.padding_or(default_padding());
        self.header_height = (font_size + padding.vertical()).max(24.0);
        let intrinsic_width = self.options.iter().fold(DEFAULT_WIDTH, |width, option| {
            let layout = environment.text_shaper().layout(option, &text_style, None);
            width.max(layout.size().width() + padding.horizontal() + ARROW_WIDTH)
        });
        let width = if constraints.max().width().is_finite() {
            constraints.max().width()
        } else {
            intrinsic_width
        };
        self.size = constraints.constrain(size(width, self.header_height));

        {
            let mut shared = self.shared.borrow_mut();
            shared.options.clone_from(&self.options);
            shared.selected = self.selected.get();
            shared.width = self.size.width();
            if !self.open {
                shared.active = None;
                shared.scroll = 0;
            }
        }

        let mut children = Vec::new();
        if self.open && !self.options.is_empty() && context.child_count() > 0 {
            let max = context
                .viewport()
                .map_or_else(|| constraints.max(), |viewport| viewport.size);
            let (panel, _, origin, _side) = context
                .layout_child_overlay(
                    0,
                    Constraints::loose(max),
                    Rect::new(Point::ZERO, self.size),
                    OverlayOptions::new(OverlayPlacement::new(
                        OverlaySide::Bottom,
                        OverlayAlign::Start,
                    ))
                    .with_dismiss(DismissPolicy::Light),
                )
                .expect("runtime child index is valid");
            children.push(ChildLayout::new(panel, origin));
        }
        LayoutResult::with_children(self.size, children)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("dropdown")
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
            theme.disabled_foreground()
        };
        let font = environment.font_for(style);
        let text_style = TextStyle::new_with_font(font, foreground);
        let padding = style.padding_or(default_padding());
        let header = Rect::new(bounds.origin, size(bounds.size.width(), self.header_height));
        let transition = context.transition();
        let accent = style.accent_or(theme.accent());
        let idle = style
            .background
            .unwrap_or_else(|| theme.control_background());
        let background = if enabled {
            transition.control_color(
                idle,
                theme.control_hover_background(),
                theme.control_pressed_background(),
            )
        } else {
            idle.mix(theme.disabled_foreground(), 0.5)
        };
        if !crate::glass::try_paint_glass_control(context, header, radius, background, theme) {
            context.fill_rounded_rect(header, radius, background);
        }
        let border = style.border.unwrap_or_else(|| {
            drawen_ui::Border::new(1.0, transition.focus_color(theme.border(), accent))
        });
        context.stroke_rounded_rect(
            header,
            crate::glass::glass_corners(radius, theme),
            border.width,
            border.color,
        );
        if let Some(option) = self.selected_option() {
            let text = environment.text_shaper().layout(
                option,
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
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target || !self.is_enabled() {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                context.request_focus();
                if self.open {
                    self.close_list(context);
                } else {
                    self.open_list(context, false);
                }
                EventStatus::Handled
            }
            InputEvent::KeyDown(key) => match &key.key {
                Key::Named(NamedKey::Escape) if self.open => {
                    self.close_list(context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::Enter | NamedKey::Space) if !key.repeat => {
                    if self.open {
                        let active = self.shared.borrow().active;
                        match active {
                            Some(index) => self.commit(index, context),
                            None => self.close_list(context),
                        }
                    } else {
                        self.open_list(context, false);
                    }
                    EventStatus::Handled
                }
                // Arrow auto-repeat keeps walking the highlight; committing
                // still requires Enter, Space, or a click.
                Key::Named(NamedKey::ArrowDown) => {
                    self.step_highlight(1, context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::ArrowUp) => {
                    self.step_highlight(-1, context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::PageDown) => {
                    self.step_highlight(PAGE_STEP, context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::PageUp) => {
                    self.step_highlight(-PAGE_STEP, context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::Home) => {
                    self.highlight_edge(false, context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::End) => {
                    self.highlight_edge(true, context);
                    EventStatus::Handled
                }
                Key::Character(text)
                    if !key
                        .modifiers
                        .contains(Modifiers::CONTROL | Modifiers::META | Modifiers::ALT) =>
                {
                    self.type_ahead(text.as_str(), context)
                }
                _ => EventStatus::Ignored,
            },
            InputEvent::FocusChanged(change) => {
                if change.focused != Some(context.current_target()) {
                    self.close_list(context);
                }
                EventStatus::Ignored
            }
            _ => EventStatus::Ignored,
        }
    }

    fn dismiss_overlay(&mut self) -> bool {
        if self.open {
            self.open = false;
            self.type_ahead.clear();
            let mut shared = self.shared.borrow_mut();
            shared.active = None;
            shared.scroll = 0;
            true
        } else {
            false
        }
    }

    fn focus_style(&self) -> Option<FocusStyle> {
        // The border already tints toward the accent on focus.
        Some(FocusStyle::None)
    }

    fn accepts_focus(&self) -> bool {
        self.is_enabled()
    }

    // The type-ahead buffer expires on the animation clock so the widget never
    // reads the platform clock; clearing it changes no pixels.
    fn advance_animation(&mut self, delta: Duration, settle: bool) -> bool {
        if self.type_ahead.is_empty() {
            return false;
        }
        self.type_ahead_age = self.type_ahead_age.saturating_add(delta);
        if settle || self.type_ahead_age >= TYPE_AHEAD_TIMEOUT {
            self.type_ahead.clear();
            self.type_ahead_age = Duration::ZERO;
        }
        false
    }

    fn is_animating(&self) -> bool {
        !self.type_ahead.is_empty()
    }

    fn advances_while_hidden(&self) -> bool {
        // The type-ahead quiet period must keep elapsing while hidden.
        true
    }

    fn accessibility(&self) -> Accessibility {
        if !self.is_enabled() {
            return Accessibility::new(AccessibilityRole::ComboBox)
                .with_states(AccessibilityState::DISABLED);
        }
        let mut accessibility = Accessibility::new(AccessibilityRole::ComboBox)
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(
                AccessibilityActions::FOCUS
                    | AccessibilityActions::CLICK
                    | AccessibilityActions::SET_VALUE
                    | AccessibilityActions::EXPAND
                    | AccessibilityActions::COLLAPSE
                    | AccessibilityActions::INCREMENT
                    | AccessibilityActions::DECREMENT,
            );
        if let Some(option) = self.selected_option() {
            accessibility = accessibility.with_value(option);
        }
        if self.open {
            accessibility = accessibility.with_states(AccessibilityState::EXPANDED);
        }
        accessibility
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        if !self.is_enabled() {
            return false;
        }
        match action {
            AccessibilityAction::Click => {
                self.open = !self.open;
                if self.open && !self.options.is_empty() {
                    self.shared.borrow_mut().active = self.selected.get().or(Some(0));
                }
                true
            }
            AccessibilityAction::Expand => {
                if self.options.is_empty() {
                    return false;
                }
                self.open = true;
                self.shared.borrow_mut().active = self.selected.get().or(Some(0));
                true
            }
            AccessibilityAction::Collapse => {
                self.open = false;
                true
            }
            AccessibilityAction::SetValue(value) => self.accept_accessibility_value(value),
            AccessibilityAction::Increment => self.accept_accessibility_step(1),
            AccessibilityAction::Decrement => self.accept_accessibility_step(-1),
            _ => false,
        }
    }
}

/// The floating option list owned by a [`Dropdown`].
///
/// Append it as the field's single child through [`Dropdown::popup`]; it has no
/// behavior of its own and renders the rows the field publishes.
pub struct DropdownPopup {
    shared: Rc<RefCell<PopupState>>,
    size: Size,
    row_height: f32,
    text_layouts: Vec<TextLayout>,
}

impl DropdownPopup {
    fn row_at(&self, position: Point) -> Option<usize> {
        if !self.size.contains(position) || self.row_height <= 0.0 {
            return None;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let row = (position.y / self.row_height) as usize + self.shared.borrow().scroll;
        (row < self.shared.borrow().options.len()).then_some(row)
    }

    fn max_scroll(&self) -> usize {
        self.shared.borrow().max_scroll()
    }
}

impl Widget for DropdownPopup {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("dropdown-popup")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let environment = context.environment();
        let theme = environment.theme();
        self.row_height = theme.row_height();
        let mut shared = self.shared.borrow_mut();
        let visible = shared.visible_rows();
        // Keyboard navigation already scrolled the highlight into view; here we
        // only clamp so a wheel scroll is not pulled back toward the highlight.
        shared.scroll = shared.scroll.min(shared.max_scroll());

        let font = environment.font_for(&DssStyle::default());
        let text_style = TextStyle::new_with_font(font, theme.foreground());
        self.text_layouts = shared
            .options
            .iter()
            .map(|option| environment.text_shaper().layout(option, &text_style, None))
            .collect();
        let content_width = self
            .text_layouts
            .iter()
            .map(|layout| layout.size().width())
            .fold(0.0, f32::max)
            + HORIZONTAL_PADDING * 2.0;
        #[allow(clippy::cast_precision_loss)]
        let height = visible as f32 * self.row_height;
        self.size = constraints.constrain(size(
            shared.width.max(content_width).max(1.0),
            height.max(1.0),
        ));
        LayoutResult::new(self.size)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        if self.size.width() <= 0.0 || self.size.height() <= 0.0 {
            return;
        }
        let theme = environment.theme();
        let surface = Rect::new(bounds.origin, self.size);
        let radius = CornerRadii::all(theme.corner_radius());
        let material = theme.glass_material();
        if material.is_glass() {
            let spec = material.with_elevation(6.0);
            drawen_ui::paint_glass_surface_with_tint(
                context,
                surface,
                radius,
                theme.raised_surface(),
                spec,
                theme,
            );
            let corners = drawen_core::ShapeCorners::new(radius).with_squircle(spec.squircle);
            context.stroke_rounded_rect(surface, corners, 1.0, theme.border());
        } else {
            context.draw_elevation(surface, radius, 6.0, theme.shadow());
            context.fill_rounded_rect(surface, radius, theme.raised_surface());
            context.stroke_rounded_rect(surface, radius, 1.0, theme.border());
        }
        let shared = self.shared.borrow();
        context.with_clip(surface, |context| {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let visible = (self.size.height() / self.row_height) as usize;
            for (slot, _) in shared
                .options
                .iter()
                .enumerate()
                .skip(shared.scroll)
                .take(visible)
            {
                #[allow(clippy::cast_precision_loss)]
                let row_y = (slot - shared.scroll) as f32 * self.row_height;
                let row = Rect::new(
                    Point::new(surface.origin.x, surface.origin.y + row_y),
                    size(self.size.width(), self.row_height),
                );
                if shared.active == Some(slot) {
                    context.fill_rect(row, theme.selection());
                }
                if shared.selected == Some(slot) {
                    context.fill_rect(
                        Rect::new(row.origin, size(3.0, row.size.height())),
                        theme.accent(),
                    );
                }
                if let Some(text) = self.text_layouts.get(slot) {
                    let text_height = text.size().height();
                    context.draw_text(
                        text.clone(),
                        Point::new(
                            row.origin.x + HORIZONTAL_PADDING,
                            row.origin.y + (self.row_height - text_height) / 2.0,
                        ),
                    );
                }
            }
        });
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerMove(pointer) => {
                let hovered = self.row_at(pointer.position);
                let mut shared = self.shared.borrow_mut();
                if shared.active != hovered {
                    shared.active = hovered;
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                if let Some(row) = self.row_at(pointer.position) {
                    self.shared.borrow_mut().click = Some(row);
                    context.request_layout();
                }
                EventStatus::Handled
            }
            InputEvent::Wheel(wheel) => {
                let max_scroll = self.max_scroll();
                if max_scroll == 0 {
                    return EventStatus::Ignored;
                }
                let delta = match wheel.delta {
                    WheelDelta::Pixels(delta) => delta.y,
                    WheelDelta::Lines(delta) => delta.y * self.row_height * 3.0,
                };
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let steps = (-delta / self.row_height).round() as i32;
                let mut shared = self.shared.borrow_mut();
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_possible_wrap,
                    clippy::cast_sign_loss
                )]
                let next = (shared.scroll as i32 + steps).clamp(0, max_scroll as i32) as usize;
                if next != shared.scroll {
                    shared.scroll = next;
                    context.request_layout();
                    // Consumed the scroll; do not also scroll an ancestor.
                    context.stop_propagation();
                }
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn accessibility(&self) -> Accessibility {
        let shared = self.shared.borrow();
        let mut accessibility = Accessibility::new(AccessibilityRole::ListBox)
            .with_actions(AccessibilityActions::SELECT);
        if let Some(active) = shared.active {
            if let Some(option) = shared.options.get(active) {
                accessibility = accessibility.with_value(option.clone());
            }
            accessibility = accessibility.with_pos_in_set(active + 1, shared.options.len());
        }
        accessibility
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        if matches!(action, AccessibilityAction::Select) {
            let active = self.shared.borrow().active;
            if let Some(index) = active {
                self.shared.borrow_mut().click = Some(index);
                return true;
            }
        }
        false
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
    Size::new(width, height).expect("dropdown sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_core::{KeyCode, KeyEvent, Modifiers, PointerButtons, PointerEvent, PointerId};
    use drawen_ui::{Theme, UiRuntime};

    use super::*;

    fn viewport() -> Constraints {
        Constraints::loose(size(300.0, 200.0))
    }

    /// Mounts a dropdown with its popup child and lays it out once. Returns the
    /// runtime, the field handle, and the popup handle.
    fn setup(dropdown: Dropdown) -> (UiRuntime, drawen_core::WidgetId, drawen_core::WidgetId) {
        let popup = dropdown.popup();
        let mut runtime = UiRuntime::new(dropdown);
        let root = runtime.root();
        let popup = runtime.append_child(root, popup).expect("popup appends");
        runtime.layout(viewport()).expect("layout succeeds");
        (runtime, root, popup)
    }

    fn pointer_down(x: f32, y: f32) -> InputEvent {
        InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(x, y),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn pointer_move(x: f32, y: f32) -> InputEvent {
        InputEvent::PointerMove(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(x, y),
            button: None,
            buttons: PointerButtons::NONE,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn key(named: NamedKey) -> InputEvent {
        InputEvent::KeyDown(KeyEvent {
            key: Key::Named(named),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    fn repeat_key(named: NamedKey) -> InputEvent {
        InputEvent::KeyDown(KeyEvent {
            key: Key::Named(named),
            code: KeyCode::Unidentified,
            repeat: true,
            modifiers: Modifiers::NONE,
        })
    }

    fn character(text: &str) -> InputEvent {
        InputEvent::KeyDown(KeyEvent {
            key: Key::Character(text.into()),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    fn expanded(runtime: &UiRuntime) -> bool {
        runtime
            .semantic_tree()
            .nodes()
            .iter()
            .find(|node| node.role() == AccessibilityRole::ComboBox)
            .is_some_and(|node| node.states().contains(AccessibilityState::EXPANDED))
    }

    /// Returns an owned clone of the popup's semantic node, so the snapshot's
    /// borrow does not outlive the temporary tree.
    fn popup_node(runtime: &UiRuntime) -> drawen_ui::SemanticNode {
        runtime
            .semantic_tree()
            .nodes()
            .iter()
            .find(|node| node.role() == AccessibilityRole::ListBox)
            .expect("popup is semantic")
            .clone()
    }

    #[test]
    fn opens_and_selects_an_option_with_the_pointer() {
        let dropdown = Dropdown::new(["One", "Two"]);
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = dropdown.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |index| changes.borrow_mut().push(*index)
        });
        let (mut runtime, _root, popup) = setup(dropdown);

        assert!(runtime.dispatch_event(&pointer_down(1.0, 1.0)).is_handled());
        runtime.layout(viewport()).expect("open layout succeeds");
        assert!(expanded(&runtime));

        // Click the second row using the popup's measured bounds.
        let row_height = drawen_ui::LightTheme.row_height();
        let origin = runtime.bounds(popup).expect("popup laid out").origin;
        let y = origin.y + row_height + 5.0;
        assert!(
            runtime
                .dispatch_event(&pointer_down(origin.x + 1.0, y))
                .is_handled()
        );
        runtime.layout(viewport()).expect("commit layout succeeds");

        assert_eq!(*changes.borrow(), vec![1]);
        assert!(!expanded(&runtime));
    }

    #[test]
    fn the_open_list_does_not_grow_the_field() {
        let (mut runtime, root, _popup) = setup(Dropdown::new(["One", "Two", "Three"]));
        let closed = runtime.bounds(root).expect("field laid out").size;
        let _ = runtime.dispatch_event(&pointer_down(1.0, 1.0));
        runtime.layout(viewport()).expect("open layout succeeds");
        let open = runtime.bounds(root).expect("field laid out").size;
        assert_eq!(closed, open, "the list floats instead of expanding layout");
    }

    #[test]
    fn arrows_highlight_without_committing_and_enter_commits() {
        let dropdown = Dropdown::new(["One", "Two", "Three"]);
        let selected = dropdown.selected();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = dropdown.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |index| changes.borrow_mut().push(*index)
        });
        let (mut runtime, root, _popup) = setup(dropdown);
        runtime.focus_widget(root).expect("field focuses");

        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        runtime.layout(viewport()).expect("open layout succeeds");
        assert!(expanded(&runtime));
        assert_eq!(selected.get(), None, "opening highlights, never commits");

        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        let _ = runtime.dispatch_event(&repeat_key(NamedKey::ArrowDown));
        runtime
            .layout(viewport())
            .expect("highlight layout succeeds");
        assert_eq!(selected.get(), None, "arrows only move the highlight");
        assert!(changes.borrow().is_empty());

        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        runtime.layout(viewport()).expect("commit layout succeeds");
        assert_eq!(selected.get(), Some(2));
        assert_eq!(*changes.borrow(), vec![2]);
        assert!(!expanded(&runtime));
    }

    #[test]
    fn escape_closes_without_committing() {
        let dropdown = Dropdown::new(["One", "Two"]);
        let selected = dropdown.selected();
        let (mut runtime, root, _popup) = setup(dropdown);
        runtime.focus_widget(root).expect("field focuses");
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        runtime.layout(viewport()).expect("open layout succeeds");
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        runtime
            .layout(viewport())
            .expect("highlight layout succeeds");

        assert!(runtime.dispatch_event(&key(NamedKey::Escape)).is_handled());
        runtime.layout(viewport()).expect("closed layout succeeds");
        assert!(!expanded(&runtime));
        assert_eq!(selected.get(), None, "Escape reverts the highlight");
    }

    #[test]
    fn an_outside_click_closes_without_committing() {
        let dropdown = Dropdown::new(["One", "Two"]);
        let selected = dropdown.selected();
        let (mut runtime, _root, _popup) = setup(dropdown);
        let _ = runtime.dispatch_event(&pointer_down(1.0, 1.0));
        runtime.layout(viewport()).expect("open layout succeeds");
        assert!(expanded(&runtime));

        // Far below the field and its popup: light dismissal closes the list.
        let _ = runtime.dispatch_event(&pointer_down(290.0, 195.0));
        runtime.layout(viewport()).expect("closed layout succeeds");
        assert!(!expanded(&runtime));
        assert_eq!(selected.get(), None);
    }

    #[test]
    fn losing_focus_closes_without_committing() {
        let dropdown = Dropdown::new(["One", "Two"]);
        let selected = dropdown.selected();
        let (mut runtime, root, _popup) = setup(dropdown);
        runtime.focus_widget(root).expect("field focuses");
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        runtime.layout(viewport()).expect("open layout succeeds");

        runtime.clear_focus();
        runtime.layout(viewport()).expect("closed layout succeeds");
        assert!(!expanded(&runtime));
        assert_eq!(selected.get(), None);
    }

    #[test]
    fn focus_loss_drops_the_popup_in_the_paint_path() {
        let dropdown = Dropdown::new(["One", "Two"]);
        let (mut runtime, root, _popup) = setup(dropdown);
        runtime.focus_widget(root).expect("field focuses");
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        runtime.layout(viewport()).expect("open layout succeeds");
        assert!(expanded(&runtime));

        // Real focus loss, then a frame-boundary paint with no explicit layout.
        runtime.clear_focus();
        let mut list = drawen_render::DisplayList::new();
        runtime
            .paint(&mut drawen_render::PaintContext::new(&mut list))
            .expect("paint succeeds");
        assert!(!expanded(&runtime));
        let tree = runtime.semantic_tree();
        assert!(
            !tree
                .nodes()
                .iter()
                .any(|node| node.role() == AccessibilityRole::ListBox),
            "focus loss must drop the floating list without an explicit relayout"
        );
    }

    #[test]
    fn home_end_and_page_keys_walk_the_highlight() {
        let dropdown = Dropdown::new((0..12).map(|index| format!("Item {index}")));
        let (mut runtime, root, _popup) = setup(dropdown);
        runtime.focus_widget(root).expect("field focuses");
        let _ = runtime.dispatch_event(&key(NamedKey::End));
        runtime.layout(viewport()).expect("open layout succeeds");
        let popup = popup_node(&runtime);
        assert_eq!(popup.pos_in_set(), Some(12));

        let _ = runtime.dispatch_event(&key(NamedKey::PageUp));
        runtime.layout(viewport()).expect("page layout succeeds");
        let popup = popup_node(&runtime);
        assert_eq!(popup.pos_in_set(), Some(4), "a page steps eight rows");

        let _ = runtime.dispatch_event(&key(NamedKey::Home));
        runtime.layout(viewport()).expect("home layout succeeds");
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        runtime.layout(viewport()).expect("commit layout succeeds");
        assert_eq!(
            runtime
                .widget_as::<Dropdown>(root)
                .expect("dropdown exists")
                .selected()
                .get(),
            Some(0)
        );
    }

    #[test]
    fn type_ahead_commits_when_closed_and_highlights_when_open() {
        let dropdown = Dropdown::new(["Apple", "Banana", "Blueberry", "Cherry"]);
        let selected = dropdown.selected();
        let (mut runtime, root, _popup) = setup(dropdown);
        runtime.focus_widget(root).expect("field focuses");

        // Closed: typing commits the matching option directly.
        let _ = runtime.dispatch_event(&character("b"));
        runtime.layout(viewport()).expect("commit layout succeeds");
        assert_eq!(selected.get(), Some(1));

        // Open: "bl" narrows to Blueberry but only highlights it.
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        runtime.layout(viewport()).expect("open layout succeeds");
        let _ = runtime.dispatch_event(&character("b"));
        let _ = runtime.dispatch_event(&character("l"));
        runtime
            .layout(viewport())
            .expect("highlight layout succeeds");
        assert_eq!(
            selected.get(),
            Some(1),
            "type-ahead does not commit while open"
        );
        let popup = popup_node(&runtime);
        assert_eq!(popup.value(), Some("Blueberry"));

        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        runtime.layout(viewport()).expect("commit layout succeeds");
        assert_eq!(selected.get(), Some(2));
    }

    #[test]
    fn repeated_type_ahead_character_cycles_matches() {
        let dropdown = Dropdown::new(["Banana", "Blueberry", "Cherry"]);
        let selected = dropdown.selected();
        let (mut runtime, root, _popup) = setup(dropdown);
        runtime.focus_widget(root).expect("field focuses");
        let _ = runtime.dispatch_event(&character("b"));
        runtime.layout(viewport()).expect("layout succeeds");
        assert_eq!(selected.get(), Some(0));
        let _ = runtime.dispatch_event(&character("b"));
        runtime.layout(viewport()).expect("layout succeeds");
        assert_eq!(
            selected.get(),
            Some(1),
            "a second 'b' cycles to the next match"
        );
    }

    #[test]
    fn the_type_ahead_buffer_expires_on_the_animation_clock() {
        let dropdown = Dropdown::new(["Apple", "Banana"]);
        let selected = dropdown.selected();
        let (mut runtime, root, _popup) = setup(dropdown);
        runtime.focus_widget(root).expect("field focuses");
        let _ = runtime.dispatch_event(&character("a"));
        runtime.layout(viewport()).expect("layout succeeds");
        assert_eq!(selected.get(), Some(0));
        assert!(
            runtime
                .widget_as::<Dropdown>(root)
                .expect("exists")
                .is_animating()
        );

        runtime.advance_animations(TYPE_AHEAD_TIMEOUT);
        assert!(
            !runtime
                .widget_as::<Dropdown>(root)
                .expect("exists")
                .is_animating()
        );
        // After the quiet period "b" starts a fresh buffer instead of "ab".
        let _ = runtime.dispatch_event(&character("b"));
        runtime.layout(viewport()).expect("layout succeeds");
        assert_eq!(selected.get(), Some(1));
    }

    #[test]
    fn long_lists_scroll_with_the_wheel_and_keyboard() {
        let dropdown = Dropdown::new((0..20).map(|index| format!("Item {index}")));
        let (mut runtime, root, popup) = setup(dropdown);
        let _ = runtime.dispatch_event(&pointer_down(1.0, 1.0));
        runtime.layout(viewport()).expect("open layout succeeds");
        let row_height = drawen_ui::LightTheme.row_height();
        let origin = runtime.bounds(popup).expect("popup laid out").origin;
        // Eight rows are visible; scroll down three rows with the wheel.
        let wheel = InputEvent::Wheel(drawen_core::WheelEvent {
            position: Point::new(origin.x + 10.0, origin.y + 10.0),
            delta: WheelDelta::Pixels(Point::new(0.0, -row_height * 3.0)),
            modifiers: Modifiers::NONE,
        });
        assert!(runtime.dispatch_event(&wheel).is_handled());
        runtime
            .layout(viewport())
            .expect("scrolled layout succeeds");

        // After scrolling three rows, the first visible row is Item 3.
        let origin = runtime.bounds(popup).expect("popup laid out").origin;
        assert!(
            runtime
                .dispatch_event(&pointer_down(origin.x + 10.0, origin.y + 5.0))
                .is_handled()
        );
        runtime.layout(viewport()).expect("commit layout succeeds");
        assert_eq!(
            runtime
                .widget_as::<Dropdown>(root)
                .expect("dropdown exists")
                .selected()
                .get(),
            Some(3)
        );
    }

    #[test]
    fn hover_moves_the_highlight() {
        let dropdown = Dropdown::new(["One", "Two", "Three"]);
        let (mut runtime, _root, popup) = setup(dropdown);
        let _ = runtime.dispatch_event(&pointer_down(1.0, 1.0));
        runtime.layout(viewport()).expect("open layout succeeds");
        let row_height = drawen_ui::LightTheme.row_height();
        let origin = runtime.bounds(popup).expect("popup laid out").origin;
        let y = origin.y + row_height * 2.0 + 5.0;
        let _ = runtime.dispatch_event(&pointer_move(origin.x + 10.0, y));
        let node = popup_node(&runtime);
        assert_eq!(node.value(), Some("Three"));
    }

    #[test]
    fn bound_selected_follows_application_state() {
        let option = Property::new(Some(0_usize));
        let dropdown = Dropdown::new(["One", "Two", "Three"]);
        let selected = dropdown.selected();
        let popup = dropdown.popup();
        let mut runtime = UiRuntime::new(dropdown);
        let root = runtime.root();
        runtime.append_child(root, popup).expect("popup appends");
        let _binding = runtime.bind(&selected, &option);
        runtime.layout(viewport()).expect("layout succeeds");
        assert_eq!(selected.get(), Some(0));

        option.set(Some(2));
        assert_eq!(selected.get(), Some(2));

        // A binding copies the source verbatim; an out-of-range index resolves
        // to no selection rather than panicking.
        option.set(Some(99));
        assert_eq!(selected.get(), None);
    }

    #[test]
    fn set_selected_emits_property_changed_but_not_user_changed() {
        let dropdown = Dropdown::new(["One", "Two"]);
        let selected = dropdown.selected();
        let changed = dropdown.changed();
        let property_changes = Rc::new(RefCell::new(Vec::new()));
        let user_changes = Rc::new(RefCell::new(Vec::new()));
        let _property = selected.subscribe({
            let property_changes = Rc::clone(&property_changes);
            move |value| property_changes.borrow_mut().push(*value)
        });
        let _user = changed.subscribe({
            let user_changes = Rc::clone(&user_changes);
            move |index| user_changes.borrow_mut().push(*index)
        });
        let (mut runtime, _root, _popup) = setup(dropdown);
        let _ = runtime.take_redraw_request();

        // A programmatic write emits the property signal, never the user one.
        selected.set(Some(1));
        assert_eq!(*property_changes.borrow(), vec![Some(1)]);
        assert!(user_changes.borrow().is_empty());
    }

    #[test]
    fn disabled_dropdown_ignores_input_and_closes_the_list() {
        let dropdown = Dropdown::new(["One", "Two"]);
        let enabled = dropdown.enabled();
        let (mut runtime, root, _popup) = setup(dropdown);
        let _ = runtime.dispatch_event(&pointer_down(1.0, 1.0));
        runtime.layout(viewport()).expect("open layout succeeds");
        assert!(expanded(&runtime));

        enabled.set(false);
        let _ = runtime.take_redraw_request();
        runtime
            .layout(viewport())
            .expect("disabled layout succeeds");
        assert!(!expanded(&runtime), "disabling closes the list");
        assert!(
            !runtime
                .widget_as::<Dropdown>(root)
                .expect("dropdown exists")
                .accepts_focus()
        );
        let tree = runtime.semantic_tree();
        let node = tree.node(root).expect("dropdown is semantic");
        assert!(node.states().contains(AccessibilityState::DISABLED));

        let _ = runtime.dispatch_event(&pointer_down(1.0, 1.0));
        runtime.layout(viewport()).expect("layout succeeds");
        assert!(!expanded(&runtime), "a disabled dropdown ignores clicks");
    }

    #[test]
    fn accessibility_select_commits_the_highlighted_option() {
        let dropdown = Dropdown::new(["One", "Two", "Three"]);
        let selected = dropdown.selected();
        let (mut runtime, root, _popup) = setup(dropdown);
        runtime.focus_widget(root).expect("field focuses");
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        runtime.layout(viewport()).expect("open layout succeeds");
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        runtime
            .layout(viewport())
            .expect("highlight layout succeeds");
        let popup = popup_node(&runtime).id();
        assert!(runtime.perform_accessibility_action(popup, &AccessibilityAction::Select));
        runtime.layout(viewport()).expect("commit layout succeeds");
        assert_eq!(selected.get(), Some(1));
        assert!(!expanded(&runtime));
    }
}
