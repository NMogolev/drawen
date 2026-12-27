use drawen_core::{Constraints, InputEvent, Key, NamedKey, Point, PointerButton, Rect, Size};
use drawen_render::{PaintContext, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, ChildLayout, DssStyle, EventContext, EventPhase, EventStatus,
    LayoutContext, LayoutResult, Property, PropertyRegistration, Signal, StyleTarget,
    UiEnvironment, Widget,
};

use crate::tab_strip::{self, HORIZONTAL_PADDING};

/// A standard tab strip that shows exactly one runtime-owned page at a time.
///
/// Supply labels during construction and append a matching page child for each
/// label. Extra children remain retained but hidden. Pointer clicks, arrow
/// keys, Home, and End all participate in selection; user selection emits the
/// active tab index through [`Self::changed`].
///
/// The selection is a [`Property`]: bind application state to it with
/// `runtime.bind_layout(&tabs.selected(), &state.tab)`, because switching tabs
/// changes which page is laid out. A binding copy of an out-of-range index
/// resolves to no selection.
pub struct TabBar {
    tabs: Vec<String>,
    selected: Property<Option<usize>>,
    changed: Signal<usize>,
    selected_changed: Signal<Option<usize>>,
    tab_bounds: Vec<Rect>,
    size: Size,
    tab_height: f32,
    enabled: Property<bool>,
}

impl TabBar {
    /// Creates a tab bar with its first tab active, when present.
    #[must_use]
    pub fn new<T>(tabs: impl IntoIterator<Item = T>) -> Self
    where
        T: Into<String>,
    {
        let tabs = tabs.into_iter().map(Into::into).collect::<Vec<_>>();
        let count = tabs.len();
        Self {
            selected: Property::normalized((!tabs.is_empty()).then_some(0), move |selected| {
                selected.filter(|&index| index < count)
            }),
            tabs,
            changed: Signal::new(),
            selected_changed: Signal::new(),
            tab_bounds: Vec::new(),
            size: Size::ZERO,
            tab_height: tab_strip::MIN_TAB_HEIGHT,
            enabled: Property::new(true),
        }
    }

    /// Returns the tab labels in display order.
    #[must_use]
    pub fn tabs(&self) -> &[String] {
        &self.tabs
    }

    /// Returns the selection property shared with this tab bar.
    ///
    /// The stored value is the active tab index, or `None` when no tab is
    /// selected. Every write is normalized: an out-of-range index resolves to
    /// `None`, including `UiRuntime::bind` copies. Switching tabs changes which
    /// page is laid out, so bind with
    /// `runtime.bind_layout(&tabs.selected(), &state.tab)` and read the scalar
    /// with `tabs.selected().get()`. The property's `changed` signal fires on
    /// every write; [`Self::changed`] fires only on user interaction.
    pub fn selected(&self) -> Property<Option<usize>> {
        self.selected.clone()
    }

    /// Selects a tab.
    ///
    /// Emits `selected().changed()` when the normalized value differs, but not
    /// the user-only [`Self::changed`] signal. An out-of-range index resolves
    /// to no selection, exactly like a `UiRuntime::bind` copy. The caller is
    /// responsible for requesting a layout pass, or bind the property with
    /// `bind_layout`.
    pub fn set_selected(&mut self, selected: Option<usize>) {
        self.selected.set(selected);
    }

    /// Returns a signal emitted when a user activates a different tab.
    #[must_use]
    pub fn changed(&self) -> Signal<usize> {
        self.changed.clone()
    }

    /// Returns a signal emitted whenever the user selects a new tab, carrying
    /// `Some(index)` to match [`Self::selected`]'s `Property<Option<usize>>`.
    #[must_use]
    pub fn selected_changed(&self) -> Signal<Option<usize>> {
        self.selected_changed.clone()
    }

    /// Returns the enabled property shared with this tab bar.
    ///
    /// A disabled tab bar ignores pointer and keyboard selection, skips
    /// sequential focus, reports the disabled accessibility state (styled as
    /// `tab-bar:disabled` in DSS), and paints muted colors. The active page
    /// stays visible. Bind application state with
    /// `runtime.bind(&tabs.enabled(), &state.allow_switch)`.
    pub fn enabled(&self) -> Property<bool> {
        self.enabled.clone()
    }

    /// Returns whether the tab bar accepts selection input.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled.get()
    }

    /// Sets whether the tab bar accepts selection input.
    ///
    /// When the property is watched or bound through the runtime, the change
    /// invalidates paint.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled.set(enabled);
    }

    /// Returns this tab bar with the supplied enabled state.
    #[must_use]
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.set_enabled(enabled);
        self
    }

    fn select_user(&mut self, index: usize, context: &mut EventContext<'_>) {
        if self.selected.get() != Some(index) {
            self.selected.set(Some(index));
            self.changed.emit(&index);
            context.request_layout();
        }
    }

    fn select_relative(&mut self, offset: isize, context: &mut EventContext<'_>) {
        let Some(last) = self.tabs.len().checked_sub(1) else {
            return;
        };
        let selected = self
            .selected
            .get()
            .unwrap_or(if offset.is_negative() { last } else { 0 });
        let next = selected.saturating_add_signed(offset).min(last);
        self.select_user(next, context);
    }

    fn select_without_context(&mut self, index: usize) -> bool {
        if self.selected.get() == Some(index) {
            return true;
        }
        self.selected.set(Some(index));
        self.changed.emit(&index);
        self.selected_changed.emit(&Some(index));
        true
    }

    fn accept_accessibility_value(&mut self, value: &str) -> bool {
        let Some(index) = self.tabs.iter().position(|tab| tab == value) else {
            return false;
        };
        self.select_without_context(index)
    }

    fn accept_accessibility_step(&mut self, offset: isize) -> bool {
        let Some(last) = self.tabs.len().checked_sub(1) else {
            return false;
        };
        let selected = self
            .selected
            .get()
            .unwrap_or(if offset.is_negative() { last } else { 0 });
        let next = selected.saturating_add_signed(offset).min(last);
        self.select_without_context(next)
    }
}

impl Widget for TabBar {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.selected);
        properties.paint(&self.enabled);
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
        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width()
        } else {
            self.tabs.iter().fold(0.0, |total, tab| {
                let layout = environment.text_shaper().layout(tab, &text_style, None);
                total + layout.size().width() + HORIZONTAL_PADDING * 2.0
            })
        };
        self.tab_height = tab_strip::tab_height(font_size);
        let max_height = if max.height().is_finite() {
            max.height()
        } else {
            self.tab_height
        };
        self.size = constraints.constrain(size(width, max_height));
        self.tab_bounds.clear();
        let tab_count = self.tabs.len();
        if tab_count > 0 {
            let tab_width = self.size.width() / usize_to_f32(tab_count);
            for index in 0..tab_count {
                self.tab_bounds.push(Rect::new(
                    Point::new(tab_width * usize_to_f32(index), 0.0),
                    size(tab_width, self.tab_height.min(self.size.height())),
                ));
            }
        }

        let page_size = size(
            self.size.width(),
            (self.size.height() - self.tab_height).max(0.0),
        );
        let mut children = Vec::with_capacity(context.child_count());
        for index in 0..context.child_count() {
            let visible = self.selected.get() == Some(index) && index < self.tabs.len();
            let (id, _) = context
                .layout_child(
                    index,
                    Constraints::tight(if visible { page_size } else { Size::ZERO })
                        .expect("tab page size is finite"),
                )
                .expect("runtime child index is valid");
            children.push(ChildLayout::with_visibility(
                id,
                Point::new(0.0, self.tab_height),
                visible,
            ));
        }
        LayoutResult::with_children(self.size, children)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("tab-bar")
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
        let background = style.background.unwrap_or_else(|| theme.surface());
        let accent = style.accent.unwrap_or_else(|| theme.accent());
        let foreground = style.foreground_or(theme.foreground());
        let muted = theme.muted_foreground();
        let (accent, foreground, muted) = if self.is_enabled() {
            (accent, foreground, muted)
        } else {
            let disabled = theme.disabled_foreground();
            (
                accent.mix(disabled, 0.5),
                foreground.mix(disabled, 0.5),
                muted.mix(disabled, 0.5),
            )
        };
        let font = environment.font_for(style);
        if !crate::glass::try_paint_glass_panel(context, bounds, 0.0, background, theme) {
            context.fill_rect(bounds, background);
        }
        let divider = style
            .border
            .unwrap_or_else(|| drawen_ui::Border::new(1.0, theme.border()));
        context.with_clip(bounds, |context| {
            for (index, (tab, tab_bounds)) in self.tabs.iter().zip(&self.tab_bounds).enumerate() {
                let tab_bounds = offset_rect(*tab_bounds, bounds.origin);
                let selected = self.selected.get() == Some(index);
                if selected
                    && !crate::glass::try_paint_glass_control(
                        context,
                        tab_bounds,
                        theme.corner_radius_sm(),
                        theme.raised_surface(),
                        theme,
                    )
                {
                    context.fill_rect(tab_bounds, theme.raised_surface());
                }
                let text_style = tab_strip::label_style(
                    font.clone(),
                    if selected { foreground } else { muted },
                    false,
                );
                let text = environment.text_shaper().layout(
                    tab,
                    &text_style,
                    Some((tab_bounds.size.width() - HORIZONTAL_PADDING * 2.0).max(0.0)),
                );
                context.draw_text(text, tab_strip::text_origin(tab_bounds));
                if selected {
                    tab_strip::paint_underline(context, tab_bounds, accent);
                }
            }
        });
        context.fill_rect(
            Rect::new(
                Point::new(
                    bounds.origin.x,
                    bounds.origin.y + bounds.size.height() - divider.width,
                ),
                size(bounds.size.width(), divider.width),
            ),
            divider.color,
        );
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target || !self.is_enabled() {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                let Some(index) = self
                    .tab_bounds
                    .iter()
                    .position(|bounds| bounds.contains(pointer.position))
                else {
                    return EventStatus::Ignored;
                };
                context.request_focus();
                self.select_user(index, context);
                EventStatus::Handled
            }
            // Arrow auto-repeat keeps walking the tabs; Home and End are
            // absolute jumps, so they ignore repeat.
            InputEvent::KeyDown(key) => match key.key {
                Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowUp) => {
                    self.select_relative(-1, context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::ArrowRight | NamedKey::ArrowDown) => {
                    self.select_relative(1, context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::Home) if !key.repeat && !self.tabs.is_empty() => {
                    self.select_user(0, context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::End) if !key.repeat && !self.tabs.is_empty() => {
                    self.select_user(self.tabs.len() - 1, context);
                    EventStatus::Handled
                }
                _ => EventStatus::Ignored,
            },
            _ => EventStatus::Ignored,
        }
    }

    fn accepts_focus(&self) -> bool {
        self.is_enabled()
    }

    fn accessibility(&self) -> Accessibility {
        let mut accessibility = Accessibility::new(AccessibilityRole::TabList);
        if let Some(index) = self.selected.get()
            && let Some(tab) = self.tabs.get(index)
        {
            accessibility = accessibility.with_value(tab);
        }
        if !self.is_enabled() {
            return accessibility.with_states(AccessibilityState::DISABLED);
        }
        accessibility
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(
                AccessibilityActions::FOCUS
                    | AccessibilityActions::SET_VALUE
                    | AccessibilityActions::INCREMENT
                    | AccessibilityActions::DECREMENT,
            )
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        if !self.is_enabled() {
            return false;
        }
        match action {
            AccessibilityAction::SetValue(value) => self.accept_accessibility_value(value),
            AccessibilityAction::Increment => self.accept_accessibility_step(1),
            AccessibilityAction::Decrement => self.accept_accessibility_step(-1),
            _ => false,
        }
    }

    fn accessibility_children(&self) -> Vec<Accessibility> {
        self.tabs
            .iter()
            .zip(&self.tab_bounds)
            .enumerate()
            .map(|(index, (tab, bounds))| {
                let mut child = Accessibility::new(AccessibilityRole::Tab)
                    .with_label(tab)
                    .with_pos_in_set(index + 1, self.tabs.len())
                    .with_bounds(*bounds);
                if self.selected.get() == Some(index) {
                    child.states |= AccessibilityState::SELECTED;
                }
                if self.is_enabled() {
                    child.actions |= AccessibilityActions::CLICK;
                } else {
                    child.states |= AccessibilityState::DISABLED;
                }
                child
            })
            .collect()
    }

    fn accessibility_child_action(&mut self, index: usize, action: &AccessibilityAction) -> bool {
        if !self.is_enabled()
            || !matches!(
                action,
                AccessibilityAction::Click | AccessibilityAction::Select
            )
            || index >= self.tabs.len()
        {
            return false;
        }
        self.select_without_context(index)
    }
}

fn offset_rect(rect: Rect, offset: Point) -> Rect {
    Rect::new(
        Point::new(rect.origin.x + offset.x, rect.origin.y + offset.y),
        rect.size,
    )
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("tab bar sizes are non-negative and not NaN")
}

fn usize_to_f32(value: usize) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    {
        value as f32
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_core::{Modifiers, PointerButtons, PointerEvent, PointerId};
    use drawen_ui::UiRuntime;

    use super::*;

    #[test]
    fn selects_a_tab_and_emits_its_index() {
        let tab_bar = TabBar::new(["First", "Second"]);
        assert_eq!(tab_bar.selected().get(), Some(0));
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = tab_bar.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |index| changes.borrow_mut().push(*index)
        });
        let mut runtime = UiRuntime::new(tab_bar);
        runtime
            .layout(Constraints::tight(size(100.0, 50.0)).expect("valid constraints"))
            .expect("tab bar layout succeeds");

        let _ = runtime.dispatch_event(&InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(75.0, 5.0),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        }));

        assert_eq!(*changes.borrow(), vec![1]);
    }

    #[test]
    fn disabled_tab_bar_ignores_selection_and_reports_disabled() {
        let tab_bar = TabBar::new(["First", "Second"]).with_enabled(false);
        let selected = tab_bar.selected();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = tab_bar.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |index| changes.borrow_mut().push(*index)
        });
        assert!(!tab_bar.accepts_focus());
        assert!(
            tab_bar
                .accessibility()
                .states
                .contains(AccessibilityState::DISABLED)
        );
        let mut runtime = UiRuntime::new(tab_bar);
        runtime
            .layout(Constraints::tight(size(100.0, 50.0)).expect("valid constraints"))
            .expect("tab bar layout succeeds");

        let _ = runtime.dispatch_event(&InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(75.0, 5.0),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        }));
        assert_eq!(selected.get(), Some(0));
        assert!(changes.borrow().is_empty());
        assert!(!runtime.perform_accessibility_action(
            runtime.root(),
            &AccessibilityAction::SetValue("Second".to_string())
        ));
    }

    #[test]
    fn tabs_are_named_tab_children_that_select_on_click() {
        let tab_bar = TabBar::new(["First", "Second"]);
        let selected = tab_bar.selected();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = tab_bar.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |index| changes.borrow_mut().push(*index)
        });
        let mut runtime = UiRuntime::new(tab_bar);
        runtime
            .layout(Constraints::tight(size(100.0, 50.0)).expect("valid constraints"))
            .expect("tab bar layout succeeds");
        let root = runtime.root();
        let tree = runtime.semantic_tree();
        // Synthetic tab children follow the runtime-owned page children.
        let tabs: Vec<_> = tree
            .node(root)
            .expect("tab list is semantic")
            .children()
            .iter()
            .copied()
            .filter(|&id| {
                tree.node(id)
                    .is_some_and(|node| node.role() == AccessibilityRole::Tab)
            })
            .collect();
        assert_eq!(tabs.len(), 2);
        assert_eq!(tree.node(tabs[0]).expect("tab").label(), Some("First"));
        assert!(
            tree.node(tabs[0])
                .expect("tab")
                .states()
                .contains(AccessibilityState::SELECTED)
        );
        assert!(
            !tree
                .node(tabs[1])
                .expect("tab")
                .states()
                .contains(AccessibilityState::SELECTED)
        );
        // Clicking the second tab selects it and emits the user signal.
        assert!(runtime.perform_accessibility_action(tabs[1], &AccessibilityAction::Click));
        assert_eq!(selected.get(), Some(1));
        assert_eq!(*changes.borrow(), vec![1]);
        let tree = runtime.semantic_tree();
        assert!(
            tree.node(tabs[1])
                .expect("tab")
                .states()
                .contains(AccessibilityState::SELECTED)
        );
    }

    #[test]
    fn bound_selected_follows_application_state() {
        let tab = Property::new(Some(0_usize));
        let tab_bar = TabBar::new(["First", "Second", "Third"]);
        let selected = tab_bar.selected();
        let mut runtime = UiRuntime::new(tab_bar);
        let _binding = runtime.bind_layout(&selected, &tab);
        runtime
            .layout(Constraints::tight(size(100.0, 50.0)).expect("valid constraints"))
            .expect("tab bar layout succeeds");
        assert_eq!(selected.get(), Some(0));

        tab.set(Some(2));
        assert_eq!(selected.get(), Some(2));

        // A binding copies the source verbatim; an out-of-range index resolves
        // to no selection rather than panicking.
        tab.set(Some(99));
        assert_eq!(selected.get(), None);
    }

    #[test]
    fn set_selected_emits_property_changed_but_not_user_changed() {
        let tab_bar = TabBar::new(["First", "Second"]);
        let selected = tab_bar.selected();
        let changed = tab_bar.changed();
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
        let mut runtime = UiRuntime::new(tab_bar);
        runtime
            .layout(Constraints::tight(size(100.0, 50.0)).expect("valid constraints"))
            .expect("tab bar layout succeeds");

        // A programmatic write emits the property signal, never the user one.
        selected.set(Some(1));
        assert_eq!(*property_changes.borrow(), vec![Some(1)]);
        assert!(user_changes.borrow().is_empty());
    }

    #[test]
    fn set_selected_normalizes_like_a_binding_copy() {
        let mut tab_bar = TabBar::new(["First", "Second"]);
        // The setter writes the same normalized property as a bind copy: an
        // out-of-range index resolves to no selection instead of panicking.
        tab_bar.set_selected(Some(99));
        assert_eq!(tab_bar.selected().get(), None);
        tab_bar.set_selected(Some(1));
        assert_eq!(tab_bar.selected().get(), Some(1));
        tab_bar.set_selected(None);
        assert_eq!(tab_bar.selected().get(), None);
    }

    fn key(named: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(named),
            code: drawen_core::KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    fn repeat_key(named: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(named),
            code: drawen_core::KeyCode::Unidentified,
            repeat: true,
            modifiers: Modifiers::NONE,
        })
    }

    fn focused_tab_bar(tabs: TabBar) -> UiRuntime {
        let mut runtime = UiRuntime::new(tabs);
        runtime
            .layout(Constraints::tight(size(120.0, 50.0)).expect("valid constraints"))
            .expect("tab bar layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("tab bar accepts focus");
        runtime
    }

    #[test]
    fn arrow_keys_move_the_selection_and_honor_repeat() {
        let tab_bar = TabBar::new(["First", "Second", "Third"]);
        let selected = tab_bar.selected();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = tab_bar.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |index| changes.borrow_mut().push(*index)
        });
        let mut runtime = focused_tab_bar(tab_bar);

        let _ = runtime.dispatch_event(&key(NamedKey::ArrowRight));
        assert_eq!(selected.get(), Some(1));
        // Auto-repeat keeps walking the tabs.
        let _ = runtime.dispatch_event(&repeat_key(NamedKey::ArrowRight));
        assert_eq!(selected.get(), Some(2));
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowLeft));
        assert_eq!(selected.get(), Some(1));
        assert_eq!(*changes.borrow(), vec![1, 2, 1]);
    }

    #[test]
    fn home_and_end_jump_to_the_edges() {
        let tab_bar = TabBar::new(["First", "Second", "Third"]);
        let selected = tab_bar.selected();
        let mut runtime = focused_tab_bar(tab_bar);

        let _ = runtime.dispatch_event(&key(NamedKey::End));
        assert_eq!(selected.get(), Some(2));
        let _ = runtime.dispatch_event(&key(NamedKey::Home));
        assert_eq!(selected.get(), Some(0));
    }

    #[test]
    fn arrow_keys_clamp_at_the_edges() {
        let tab_bar = TabBar::new(["First", "Second"]);
        let selected = tab_bar.selected();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = tab_bar.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |index| changes.borrow_mut().push(*index)
        });
        let mut runtime = focused_tab_bar(tab_bar);

        // Already at the first tab: stepping back changes nothing.
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowLeft));
        assert_eq!(selected.get(), Some(0));
        let _ = runtime.dispatch_event(&key(NamedKey::End));
        assert_eq!(selected.get(), Some(1));
        // At the last tab: stepping forward changes nothing.
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowRight));
        assert_eq!(selected.get(), Some(1));
        assert_eq!(*changes.borrow(), vec![1]);
    }

    /// A page that fills the constraints the tab bar hands it.
    struct Page;

    impl Widget for Page {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(constraints.max()))
        }

        fn paint(&self, _: &mut PaintContext<'_>, _: &UiEnvironment, _: Rect) {}
    }

    #[test]
    fn keyboard_selection_switches_the_visible_page() {
        let tab_bar = TabBar::new(["One", "Two"]);
        let mut runtime = UiRuntime::new(tab_bar);
        let root = runtime.root();
        let page_one = runtime.append_child(root, Page).expect("page appends");
        let page_two = runtime.append_child(root, Page).expect("page appends");
        runtime
            .layout(Constraints::tight(size(120.0, 80.0)).expect("valid constraints"))
            .expect("tab bar layout succeeds");
        runtime.focus_widget(root).expect("tab bar accepts focus");
        assert!(
            runtime
                .bounds(page_one)
                .expect("page laid out")
                .size
                .height()
                > 0.0
        );
        assert_eq!(
            runtime
                .bounds(page_two)
                .expect("page laid out")
                .size
                .height(),
            0.0
        );

        let _ = runtime.dispatch_event(&key(NamedKey::ArrowRight));
        runtime
            .layout(Constraints::tight(size(120.0, 80.0)).expect("valid constraints"))
            .expect("tab bar layout succeeds");
        assert_eq!(
            runtime
                .bounds(page_one)
                .expect("page laid out")
                .size
                .height(),
            0.0
        );
        assert!(
            runtime
                .bounds(page_two)
                .expect("page laid out")
                .size
                .height()
                > 0.0
        );
    }
}
