use drawen_core::{Constraints, InputEvent, Key, NamedKey, Point, PointerButton, Rect, Size};
use drawen_render::{PaintContext, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, DssStyle, EventContext, EventPhase, EventStatus, LayoutContext,
    LayoutResult, Signal, StyleTarget, UiEnvironment, Widget,
};

const HORIZONTAL_PADDING: f32 = 10.0;
const VERTICAL_PADDING: f32 = 6.0;

/// A horizontal application menu bar with text menu headings.
///
/// Activating a heading emits its index through [`Self::activated`]. Popup menu
/// content remains application-owned for now, allowing commands and platform
/// menu integration to choose their own presentation.
///
/// The bar is a single focus stop with a heading cursor: Left and Right wrap
/// between headings, Home and End jump to the edges, and Enter, Space, or Down
/// activates the highlighted heading. The cursor follows the pointer on click
/// and resets to the first heading when the bar gains focus.
pub struct MenuBar {
    menus: Vec<String>,
    activated: Signal<usize>,
    item_bounds: Vec<Rect>,
    size: Size,
    active: Option<usize>,
}

impl MenuBar {
    /// Creates a menu bar from its top-level menu labels.
    #[must_use]
    pub fn new<T>(menus: impl IntoIterator<Item = T>) -> Self
    where
        T: Into<String>,
    {
        Self {
            menus: menus.into_iter().map(Into::into).collect(),
            activated: Signal::new(),
            item_bounds: Vec::new(),
            size: Size::ZERO,
            active: None,
        }
    }

    /// Returns the menu labels in display order.
    #[must_use]
    pub fn menus(&self) -> &[String] {
        &self.menus
    }

    /// Returns a signal emitted with the activated menu index.
    #[must_use]
    pub fn activated(&self) -> Signal<usize> {
        self.activated.clone()
    }

    /// Moves the heading cursor by one, wrapping at the ends. Returns whether
    /// the cursor moved, so callers can request a redraw only on a real change.
    fn move_cursor(&mut self, forward: bool) -> bool {
        let len = self.menus.len();
        if len == 0 {
            return false;
        }
        let next = match self.active {
            Some(current) if forward => (current + 1) % len,
            Some(current) => (current + len - 1) % len,
            None if forward => 0,
            None => len - 1,
        };
        if self.active == Some(next) {
            return false;
        }
        self.active = Some(next);
        true
    }

    /// Moves the heading cursor to the first or last heading.
    fn cursor_edge(&mut self, first: bool) -> bool {
        let Some(last) = self.menus.len().checked_sub(1) else {
            return false;
        };
        let next = if first { 0 } else { last };
        if self.active == Some(next) {
            return false;
        }
        self.active = Some(next);
        true
    }

    /// Emits the activated index for a heading, moving the cursor onto it.
    fn activate_inner(&mut self, index: usize) {
        if index < self.menus.len() {
            self.active = Some(index);
            self.activated.emit(&index);
        }
    }
}

impl Widget for MenuBar {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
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
        let height = (font_size + VERTICAL_PADDING * 2.0).max(24.0);
        self.item_bounds.clear();
        let mut cursor = 0.0;
        for menu in &self.menus {
            let layout = environment.text_shaper().layout(menu, &text_style, None);
            let width = layout.size().width() + HORIZONTAL_PADDING * 2.0;
            self.item_bounds
                .push(Rect::new(Point::new(cursor, 0.0), size(width, height)));
            cursor += width;
        }
        self.size = constraints.constrain(size(cursor, height));
        LayoutResult::new(self.size)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("menu-bar")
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
        let radius = style.corner_radius_or(0.0);
        let corners = crate::glass::style_corners(radius, style, theme);
        if let Some(gradient) = style.background_gradient.as_ref() {
            if radius.max() > 0.0 {
                context.fill_rounded_gradient(bounds, corners, std::sync::Arc::clone(gradient));
            } else {
                context.fill_gradient(bounds, std::sync::Arc::clone(gradient));
            }
        } else {
            let background = style.background.unwrap_or_else(|| theme.surface());
            if !crate::glass::try_paint_glass_panel(context, bounds, corners, background, theme) {
                if radius.max() > 0.0 {
                    context.fill_rounded_rect(bounds, corners, background);
                } else {
                    context.fill_rect(bounds, background);
                }
            }
        }
        if !crate::glass::paint_surface_border(context, bounds, corners, None, style) {
            let border = theme.border();
            context.fill_rect(
                Rect::new(
                    Point::new(
                        bounds.origin.x,
                        bounds.origin.y + bounds.size.height() - 1.0,
                    ),
                    size(bounds.size.width(), 1.0),
                ),
                border,
            );
        }
        let font = environment.font_for(style);
        let foreground = style.foreground_or(theme.foreground());
        let text_style = TextStyle::new_with_font(font, foreground);
        context.with_clip(bounds, |context| {
            for (index, (menu, item)) in self.menus.iter().zip(&self.item_bounds).enumerate() {
                let item = offset_rect(*item, bounds.origin);
                if self.active == Some(index) {
                    context.fill_rect(item, theme.control_hover_background());
                }
                let text = environment.text_shaper().layout(
                    menu,
                    &text_style,
                    Some((item.size.width() - HORIZONTAL_PADDING * 2.0).max(0.0)),
                );
                context.draw_text(
                    text,
                    Point::new(
                        item.origin.x + HORIZONTAL_PADDING,
                        item.origin.y + VERTICAL_PADDING,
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
                let Some(index) = self
                    .item_bounds
                    .iter()
                    .position(|bounds| bounds.contains(pointer.position))
                else {
                    return EventStatus::Ignored;
                };
                context.request_focus();
                self.activate_inner(index);
                context.request_redraw();
                EventStatus::Handled
            }
            // Arrow auto-repeat keeps cycling the headings; activation and the
            // absolute jumps ignore repeat.
            InputEvent::KeyDown(key) => match key.key {
                Key::Named(NamedKey::ArrowLeft) => {
                    if self.move_cursor(false) {
                        context.request_redraw();
                    }
                    EventStatus::Handled
                }
                Key::Named(NamedKey::ArrowRight) => {
                    if self.move_cursor(true) {
                        context.request_redraw();
                    }
                    EventStatus::Handled
                }
                Key::Named(NamedKey::Home) if !key.repeat => {
                    if self.cursor_edge(true) {
                        context.request_redraw();
                    }
                    EventStatus::Handled
                }
                Key::Named(NamedKey::End) if !key.repeat => {
                    if self.cursor_edge(false) {
                        context.request_redraw();
                    }
                    EventStatus::Handled
                }
                Key::Named(NamedKey::Enter | NamedKey::Space | NamedKey::ArrowDown)
                    if !key.repeat =>
                {
                    let Some(index) = self.active else {
                        return EventStatus::Ignored;
                    };
                    self.activate_inner(index);
                    context.request_redraw();
                    EventStatus::Handled
                }
                _ => EventStatus::Ignored,
            },
            InputEvent::FocusChanged(change) => {
                if change.focused == Some(context.current_target()) {
                    if self.active.is_none() && !self.menus.is_empty() {
                        self.active = Some(0);
                        context.request_redraw();
                    }
                } else if self.active.is_some() {
                    self.active = None;
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            _ => EventStatus::Ignored,
        }
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn accessibility(&self) -> Accessibility {
        let mut accessibility = Accessibility::new(AccessibilityRole::MenuBar)
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(
                AccessibilityActions::FOCUS
                    | AccessibilityActions::INCREMENT
                    | AccessibilityActions::DECREMENT
                    | AccessibilityActions::CLICK
                    | AccessibilityActions::SET_VALUE,
            );
        if let Some(index) = self.active {
            if let Some(menu) = self.menus.get(index) {
                accessibility = accessibility.with_value(menu);
            }
            accessibility = accessibility.with_pos_in_set(index + 1, self.menus.len());
        }
        accessibility
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        match action {
            AccessibilityAction::Increment => self.move_cursor(true),
            AccessibilityAction::Decrement => self.move_cursor(false),
            AccessibilityAction::Click => {
                let Some(index) = self.active else {
                    return false;
                };
                self.activate_inner(index);
                true
            }
            AccessibilityAction::SetValue(value) => {
                let Some(index) = self.menus.iter().position(|menu| menu == value) else {
                    return false;
                };
                self.active = Some(index);
                true
            }
            _ => false,
        }
    }

    fn accessibility_children(&self) -> Vec<Accessibility> {
        self.menus
            .iter()
            .zip(&self.item_bounds)
            .enumerate()
            .map(|(index, (menu, bounds))| {
                Accessibility::new(AccessibilityRole::MenuItem)
                    .with_label(menu)
                    .with_actions(AccessibilityActions::CLICK)
                    .with_pos_in_set(index + 1, self.menus.len())
                    .with_bounds(*bounds)
            })
            .collect()
    }

    fn accessibility_child_action(&mut self, index: usize, action: &AccessibilityAction) -> bool {
        if !matches!(
            action,
            AccessibilityAction::Click | AccessibilityAction::Select
        ) {
            return false;
        }
        if index >= self.menus.len() {
            return false;
        }
        self.activate_inner(index);
        true
    }
}

fn offset_rect(rect: Rect, offset: Point) -> Rect {
    Rect::new(
        Point::new(rect.origin.x + offset.x, rect.origin.y + offset.y),
        rect.size,
    )
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("menu bar sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_core::{Modifiers, PointerButtons, PointerEvent, PointerId};
    use drawen_ui::UiRuntime;

    use super::*;

    #[test]
    fn emits_the_activated_menu_index() {
        let menu_bar = MenuBar::new(["File", "Edit"]);
        let activated = Rc::new(RefCell::new(Vec::new()));
        let _subscription = menu_bar.activated().subscribe({
            let activated = Rc::clone(&activated);
            move |index| activated.borrow_mut().push(*index)
        });
        let mut runtime = UiRuntime::new(menu_bar);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("menu bar layout succeeds");

        let _ = runtime.dispatch_event(&InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(5.0, 5.0),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        }));

        assert_eq!(*activated.borrow(), vec![0]);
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

    fn focused_menu_bar(menu_bar: MenuBar) -> UiRuntime {
        let mut runtime = UiRuntime::new(menu_bar);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("menu bar layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("menu bar accepts focus");
        runtime
    }

    fn cursor_value(runtime: &UiRuntime) -> Option<String> {
        let tree = runtime.semantic_tree();
        tree.node(runtime.root())
            .expect("menu bar is semantic")
            .value()
            .map(str::to_owned)
    }

    #[test]
    fn arrow_keys_cycle_the_heading_cursor() {
        let mut runtime = focused_menu_bar(MenuBar::new(["File", "Edit", "View"]));
        // Focus resets the cursor to the first heading.
        assert_eq!(cursor_value(&runtime).as_deref(), Some("File"));
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowRight));
        assert_eq!(cursor_value(&runtime).as_deref(), Some("Edit"));
        // Auto-repeat keeps cycling.
        let _ = runtime.dispatch_event(&repeat_key(NamedKey::ArrowRight));
        assert_eq!(cursor_value(&runtime).as_deref(), Some("View"));
        // Wraps around to the first heading.
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowRight));
        assert_eq!(cursor_value(&runtime).as_deref(), Some("File"));
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowLeft));
        assert_eq!(cursor_value(&runtime).as_deref(), Some("View"));
    }

    #[test]
    fn enter_space_and_down_activate_the_highlighted_heading() {
        let menu_bar = MenuBar::new(["File", "Edit", "View"]);
        let activated = Rc::new(RefCell::new(Vec::new()));
        let _subscription = menu_bar.activated().subscribe({
            let activated = Rc::clone(&activated);
            move |index| activated.borrow_mut().push(*index)
        });
        let mut runtime = focused_menu_bar(menu_bar);
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowRight));
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        assert_eq!(*activated.borrow(), vec![1]);
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        assert_eq!(*activated.borrow(), vec![1, 1]);
        let _ = runtime.dispatch_event(&key(NamedKey::Space));
        assert_eq!(*activated.borrow(), vec![1, 1, 1]);
    }

    #[test]
    fn activation_keys_ignore_auto_repeat() {
        let menu_bar = MenuBar::new(["File", "Edit"]);
        let activated = Rc::new(RefCell::new(Vec::new()));
        let _subscription = menu_bar.activated().subscribe({
            let activated = Rc::clone(&activated);
            move |index| activated.borrow_mut().push(*index)
        });
        let mut runtime = focused_menu_bar(menu_bar);
        assert!(runtime.dispatch_event(&key(NamedKey::Enter)).is_handled());
        assert_eq!(*activated.borrow(), vec![0]);
        // A held activation key must not fire the menu again.
        assert!(
            !runtime
                .dispatch_event(&repeat_key(NamedKey::Enter))
                .is_handled()
        );
        assert!(
            !runtime
                .dispatch_event(&repeat_key(NamedKey::Space))
                .is_handled()
        );
        assert!(
            !runtime
                .dispatch_event(&repeat_key(NamedKey::ArrowDown))
                .is_handled()
        );
        assert_eq!(*activated.borrow(), vec![0]);
    }

    #[test]
    fn headings_are_named_menu_items_that_activate_on_click() {
        let menu_bar = MenuBar::new(["File", "Edit"]);
        let activated = Rc::new(RefCell::new(Vec::new()));
        let _subscription = menu_bar.activated().subscribe({
            let activated = Rc::clone(&activated);
            move |index| activated.borrow_mut().push(*index)
        });
        let mut runtime = UiRuntime::new(menu_bar);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("menu bar layout succeeds");
        let root = runtime.root();
        let tree = runtime.semantic_tree();
        let children = tree
            .node(root)
            .expect("menu bar is semantic")
            .children()
            .to_vec();
        assert_eq!(children.len(), 2);
        assert_eq!(tree.node(children[0]).expect("item").label(), Some("File"));
        assert_eq!(tree.node(children[1]).expect("item").label(), Some("Edit"));
        assert_eq!(
            tree.node(children[1]).expect("item").role(),
            AccessibilityRole::MenuItem
        );
        // Clicking the second heading activates it through the owner.
        assert!(runtime.perform_accessibility_action(children[1], &AccessibilityAction::Click));
        assert_eq!(*activated.borrow(), vec![1]);
        // An out-of-range ordinal is declined.
        assert!(
            !runtime.perform_accessibility_action(children[1], &AccessibilityAction::Increment)
        );
    }

    #[test]
    fn home_and_end_jump_to_the_edges() {
        let mut runtime = focused_menu_bar(MenuBar::new(["File", "Edit", "View"]));
        let _ = runtime.dispatch_event(&key(NamedKey::End));
        assert_eq!(cursor_value(&runtime).as_deref(), Some("View"));
        let _ = runtime.dispatch_event(&key(NamedKey::Home));
        assert_eq!(cursor_value(&runtime).as_deref(), Some("File"));
    }

    #[test]
    fn focus_sets_and_clears_the_cursor() {
        let mut runtime = UiRuntime::new(MenuBar::new(["File", "Edit"]));
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("menu bar layout succeeds");
        // Unfocused: no heading is highlighted.
        assert_eq!(cursor_value(&runtime), None);
        runtime
            .focus_widget(runtime.root())
            .expect("menu bar accepts focus");
        assert_eq!(cursor_value(&runtime).as_deref(), Some("File"));
        runtime.clear_focus();
        assert_eq!(cursor_value(&runtime), None);
    }

    #[test]
    fn accessibility_navigates_and_activates() {
        let menu_bar = MenuBar::new(["File", "Edit", "View"]);
        let activated = Rc::new(RefCell::new(Vec::new()));
        let _subscription = menu_bar.activated().subscribe({
            let activated = Rc::clone(&activated);
            move |index| activated.borrow_mut().push(*index)
        });
        let mut runtime = focused_menu_bar(menu_bar);
        let root = runtime.root();
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Increment));
        assert_eq!(cursor_value(&runtime).as_deref(), Some("Edit"));
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Click));
        assert_eq!(*activated.borrow(), vec![1]);
        assert!(
            runtime.perform_accessibility_action(
                root,
                &AccessibilityAction::SetValue("View".to_owned())
            )
        );
        assert_eq!(cursor_value(&runtime).as_deref(), Some("View"));
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Decrement));
        assert_eq!(cursor_value(&runtime).as_deref(), Some("Edit"));
    }
}
