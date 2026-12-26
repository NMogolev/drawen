use drawen_core::{
    Color, Constraints, CornerRadii, InputEvent, Insets, Key, NamedKey, Point, PointerButton, Rect,
    Size,
};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, EventContext, EventPhase, EventStatus, LayoutContext, LayoutResult, Signal,
    StyleTarget, UiEnvironment, Widget,
};

const MIN_WIDTH: f32 = 160.0;
const DEFAULT_ITEM_HEIGHT: f32 = 28.0;
const SEPARATOR_HEIGHT: f32 = 9.0;
const ITEM_INSET: f32 = 8.0;
const SHORTCUT_GAP: f32 = 24.0;
const DEFAULT_PADDING: Insets = Insets::new(4.0, 4.0, 4.0, 4.0);
const DISABLED_ALPHA: f32 = 0.45;

/// One row in a [`Menu`].
///
/// Items carry plain data instead of child widgets because a menu paints a
/// variable number of rows, highlights the active row, and must survive being
/// opened and closed without rebuilding its subtree.
#[derive(Clone, Debug, PartialEq)]
pub struct MenuEntry {
    label: String,
    shortcut: Option<String>,
    enabled: bool,
    separator: bool,
}

impl MenuEntry {
    /// Creates a selectable item with `label`.
    #[must_use]
    pub fn item(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            shortcut: None,
            enabled: true,
            separator: false,
        }
    }

    /// Creates a horizontal separator.
    #[must_use]
    pub const fn separator() -> Self {
        Self {
            label: String::new(),
            shortcut: None,
            enabled: false,
            separator: true,
        }
    }

    /// Returns this item with a right-aligned shortcut hint.
    #[must_use]
    pub fn with_shortcut(mut self, shortcut: impl Into<String>) -> Self {
        self.shortcut = Some(shortcut.into());
        self
    }

    /// Returns this item disabled, keeping its label visible but muted.
    #[must_use]
    pub const fn disabled(mut self) -> Self {
        self.enabled = false;
        self
    }

    /// Returns this item with an explicit enabled state.
    #[must_use]
    pub const fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Returns the visible label, or an empty string for a separator.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Returns the shortcut hint, if one is configured.
    #[must_use]
    pub fn shortcut(&self) -> Option<&str> {
        self.shortcut.as_deref()
    }

    /// Returns whether this row is a separator.
    #[must_use]
    pub const fn is_separator(&self) -> bool {
        self.separator
    }

    /// Returns whether this row can be activated.
    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        self.enabled && !self.separator
    }
}

/// A vertical list of actions suitable for a popover, context menu, or dialog.
///
/// `Menu` is data-driven: it owns its labels, paints its own surface, and
/// handles pointer and keyboard navigation without child widgets. Place it in a
/// [`crate::Popover`] content slot to get an anchored dropdown or context menu;
/// selecting an item asks the runtime to dismiss that overlay.
///
/// ```text
/// popover
/// ├── button          (anchor)
/// └── menu            (floating content)
/// ```
pub struct Menu {
    entries: Vec<MenuEntry>,
    active: Option<usize>,
    pressed: Option<usize>,
    selected: Signal<usize>,
    size: Size,
    content_height: f32,
    scroll_y: f32,
    padding: Insets,
    text_layouts: Vec<Option<TextLayout>>,
    shortcut_layouts: Vec<Option<TextLayout>>,
    text_color: Color,
    muted_color: Color,
    hover_color: Color,
    surface_color: Color,
    border_color: Color,
    radius: CornerRadii,
    shadow_color: Color,
    item_height: f32,
}

impl Menu {
    /// Creates a menu from `entries`.
    #[must_use]
    pub fn new(entries: impl IntoIterator<Item = MenuEntry>) -> Self {
        Self {
            entries: entries.into_iter().collect(),
            active: None,
            pressed: None,
            selected: Signal::new(),
            size: Size::ZERO,
            content_height: 0.0,
            scroll_y: 0.0,
            padding: DEFAULT_PADDING,
            text_layouts: Vec::new(),
            shortcut_layouts: Vec::new(),
            text_color: Color::BLACK,
            muted_color: Color::BLACK,
            hover_color: Color::TRANSPARENT,
            surface_color: Color::WHITE,
            border_color: Color::TRANSPARENT,
            radius: CornerRadii::ZERO,
            shadow_color: Color::TRANSPARENT,
            item_height: DEFAULT_ITEM_HEIGHT,
        }
    }

    /// Returns the configured entries in display order.
    #[must_use]
    pub fn entries(&self) -> &[MenuEntry] {
        &self.entries
    }

    /// Returns the index of the highlighted row, if any.
    #[must_use]
    pub const fn active(&self) -> Option<usize> {
        self.active
    }

    /// Returns a signal emitted with the selected entry index.
    ///
    /// Separators and disabled entries never emit.
    #[must_use]
    pub fn selected(&self) -> Signal<usize> {
        self.selected.clone()
    }

    fn entry_height(&self, entry: &MenuEntry) -> f32 {
        if entry.is_separator() {
            SEPARATOR_HEIGHT
        } else {
            self.item_height
        }
    }

    fn index_at(&self, point: Point) -> Option<usize> {
        if point.x < 0.0
            || point.x > self.size.width()
            || point.y < 0.0
            || point.y > self.size.height()
        {
            return None;
        }
        let mut y = self.padding.top - self.scroll_y;
        for (index, entry) in self.entries.iter().enumerate() {
            let height = self.entry_height(entry);
            if point.y >= y && point.y < y + height {
                // Separators and disabled rows are not hover or click targets.
                return entry.is_enabled().then_some(index);
            }
            y += height;
        }
        None
    }

    fn max_scroll_y(&self) -> f32 {
        (self.content_height - self.size.height()).max(0.0)
    }

    /// Top and bottom of a row in content coordinates (before scrolling).
    fn row_extent(&self, index: usize) -> (f32, f32) {
        let mut y = self.padding.top;
        for (current, entry) in self.entries.iter().enumerate() {
            let height = self.entry_height(entry);
            if current == index {
                return (y, y + height);
            }
            y += height;
        }
        (y, y)
    }

    fn ensure_active_visible(&mut self) {
        let Some(active) = self.active else {
            return;
        };
        let (top, bottom) = self.row_extent(active);
        let view_top = self.scroll_y + self.padding.top;
        let view_bottom = self.scroll_y + self.size.height() - self.padding.bottom;
        if top < view_top {
            self.scroll_y = (top - self.padding.top).max(0.0);
        } else if bottom > view_bottom {
            self.scroll_y = bottom - self.size.height() + self.padding.bottom;
        }
        self.scroll_y = self.scroll_y.clamp(0.0, self.max_scroll_y());
    }

    /// Moves the highlight without touching the event context; returns whether
    /// it changed. Shared by pointer/keyboard handling and accessibility.
    fn apply_active(&mut self, active: Option<usize>) -> bool {
        if self.active == active {
            return false;
        }
        self.active = active;
        self.ensure_active_visible();
        true
    }

    fn set_active(&mut self, active: Option<usize>, context: &mut EventContext<'_>) {
        if self.apply_active(active) {
            context.request_redraw();
        }
    }

    fn step_active(&mut self, forward: bool) -> bool {
        let len = self.entries.len();
        if len == 0 {
            return false;
        }
        let mut index = self.active;
        for _ in 0..len {
            index = match index {
                Some(current) if forward => Some((current + 1) % len),
                Some(current) => Some((current + len - 1) % len),
                None if forward => Some(0),
                None => Some(len - 1),
            };
            let Some(candidate) = index else {
                return false;
            };
            if self.entries[candidate].is_enabled() {
                return self.apply_active(Some(candidate));
            }
        }
        false
    }

    fn step(&mut self, forward: bool, context: &mut EventContext<'_>) {
        if self.step_active(forward) {
            context.request_redraw();
        }
    }

    fn edge_active(&mut self, forward: bool) -> bool {
        let candidates: Box<dyn Iterator<Item = usize>> = if forward {
            Box::new(0..self.entries.len())
        } else {
            Box::new((0..self.entries.len()).rev())
        };
        if let Some(index) = candidates
            .into_iter()
            .find(|index| self.entries[*index].is_enabled())
        {
            return self.apply_active(Some(index));
        }
        false
    }

    fn edge(&mut self, forward: bool, context: &mut EventContext<'_>) {
        if self.edge_active(forward) {
            context.request_redraw();
        }
    }

    /// Emits selection for an enabled row without touching the event context.
    fn activate_index(&mut self, index: usize) -> bool {
        let Some(entry) = self.entries.get(index) else {
            return false;
        };
        if !entry.is_enabled() {
            return false;
        }
        self.active = Some(index);
        self.selected.emit(&index);
        true
    }

    fn activate(&mut self, index: usize, context: &mut EventContext<'_>) -> bool {
        if self.activate_index(index) {
            context.request_overlay_dismiss();
            context.request_redraw();
            true
        } else {
            false
        }
    }
}

impl Widget for Menu {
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
        let theme = environment.theme();
        let font = environment.font_for(&style);
        self.padding = style.padding.unwrap_or(DEFAULT_PADDING);
        self.text_color = style.foreground_or(theme.foreground());
        self.muted_color = theme.muted_foreground();
        self.hover_color = theme.control_hover_background();
        self.surface_color = style.background.unwrap_or_else(|| theme.raised_surface());
        self.border_color = style
            .border
            .map_or_else(|| theme.border(), |border| border.color);
        self.radius = style.corner_radius_or(theme.corner_radius());
        self.shadow_color = theme.shadow();
        self.item_height = theme.row_height();

        self.text_layouts.clear();
        self.shortcut_layouts.clear();
        let mut label_width: f32 = 0.0;
        let mut shortcut_width: f32 = 0.0;
        let mut height = self.padding.vertical();
        for entry in &self.entries {
            height += self.entry_height(entry);
            if entry.is_separator() {
                self.text_layouts.push(None);
                self.shortcut_layouts.push(None);
                continue;
            }
            let layout = environment.text_shaper().layout(
                entry.label(),
                &TextStyle::new_with_font(font.clone(), self.text_color),
                None,
            );
            label_width = label_width.max(layout.size().width());
            self.text_layouts.push(Some(layout));
            let shortcut = entry.shortcut().map(|shortcut| {
                let layout = environment.text_shaper().layout(
                    shortcut,
                    &TextStyle::new_with_font(font.clone(), self.muted_color),
                    None,
                );
                shortcut_width = shortcut_width.max(layout.size().width());
                layout
            });
            self.shortcut_layouts.push(shortcut);
        }

        let shortcut_space = if shortcut_width > 0.0 {
            SHORTCUT_GAP + shortcut_width
        } else {
            0.0
        };
        let width = (label_width + shortcut_space + self.padding.horizontal() + ITEM_INSET * 2.0)
            .max(MIN_WIDTH);
        self.content_height = height;
        self.size = constraints.constrain(size(width, height));
        self.scroll_y = self.scroll_y.clamp(0.0, self.max_scroll_y());
        LayoutResult::new(self.size)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        if self.size.width() <= 0.0 || self.size.height() <= 0.0 {
            return;
        }
        let surface = Rect::new(bounds.origin, self.size);
        let theme = environment.theme();
        let material = theme.glass_material();
        if material.is_glass() {
            let spec = material.with_elevation(6.0);
            drawen_ui::paint_glass_surface_with_tint(
                context,
                surface,
                self.radius,
                self.surface_color,
                spec,
                theme,
            );
            let corners = drawen_core::ShapeCorners::new(self.radius).with_squircle(spec.squircle);
            context.stroke_rounded_rect(surface, corners, 1.0, self.border_color);
        } else {
            context.draw_elevation(surface, self.radius, 6.0, self.shadow_color);
            context.fill_rounded_rect(surface, self.radius, self.surface_color);
            context.stroke_rounded_rect(surface, self.radius, 1.0, self.border_color);
        }

        context.with_clip(surface, |context| {
            let mut y = surface.origin.y + self.padding.top - self.scroll_y;
            for (index, entry) in self.entries.iter().enumerate() {
                let height = self.entry_height(entry);
                let visible = y + height > surface.origin.y && y < surface.bottom();
                if entry.is_separator() {
                    if visible {
                        let line = Rect::new(
                            Point::new(surface.origin.x + self.padding.left, y + height / 2.0),
                            size(surface.size.width() - self.padding.horizontal(), 1.0),
                        );
                        context.fill_rect(line, self.border_color);
                    }
                    y += height;
                    continue;
                }
                if !visible {
                    y += height;
                    continue;
                }

                let row = Rect::new(
                    Point::new(surface.origin.x + self.padding.left, y),
                    size(
                        surface.size.width() - self.padding.horizontal(),
                        self.item_height,
                    ),
                );
                if self.active == Some(index) && entry.is_enabled() {
                    context.fill_rounded_rect(row, self.radius.scaled(0.6), self.hover_color);
                }
                let text_color = if entry.is_enabled() {
                    self.text_color
                } else {
                    self.text_color.with_alpha(DISABLED_ALPHA)
                };
                if let Some(text) = &self.text_layouts[index] {
                    let text = text.clone().with_color(text_color);
                    let text_height = text.size().height();
                    context.draw_text(
                        text,
                        Point::new(
                            row.origin.x + ITEM_INSET,
                            row.origin.y + (self.item_height - text_height) / 2.0,
                        ),
                    );
                }
                if let Some(shortcut) = &self.shortcut_layouts[index] {
                    let shortcut = shortcut.clone().with_color(self.muted_color.with_alpha(
                        if entry.is_enabled() {
                            1.0
                        } else {
                            DISABLED_ALPHA
                        },
                    ));
                    let shortcut_width = shortcut.size().width();
                    let shortcut_height = shortcut.size().height();
                    context.draw_text(
                        shortcut,
                        Point::new(
                            row.right() - ITEM_INSET - shortcut_width,
                            row.origin.y + (self.item_height - shortcut_height) / 2.0,
                        ),
                    );
                }
                y += height;
            }
        });
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerMove(pointer) => {
                let index = self.index_at(pointer.position);
                if index != self.active {
                    self.set_active(index, context);
                }
                EventStatus::Ignored
            }
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                context.request_focus();
                context.capture_pointer(pointer.pointer_id);
                self.pressed = self.index_at(pointer.position);
                self.set_active(self.pressed, context);
                EventStatus::Handled
            }
            InputEvent::PointerUp(pointer) if pointer.button == Some(PointerButton::Primary) => {
                context.release_pointer(pointer.pointer_id);
                let index = self.index_at(pointer.position);
                let pressed = self.pressed.take();
                let handled = pressed.is_some() && pressed == index && {
                    let index = index.expect("pressed index matches the release index");
                    self.activate(index, context)
                };
                context.request_redraw();
                if handled {
                    EventStatus::Handled
                } else {
                    EventStatus::Ignored
                }
            }
            InputEvent::PointerCancel(_) => {
                self.pressed = None;
                EventStatus::Ignored
            }
            InputEvent::Wheel(wheel) => {
                if self.max_scroll_y() <= 0.0 {
                    return EventStatus::Ignored;
                }
                let delta = match wheel.delta {
                    drawen_core::WheelDelta::Pixels(delta) => delta.y,
                    drawen_core::WheelDelta::Lines(delta) => delta.y * self.item_height,
                };
                let next = (self.scroll_y - delta).clamp(0.0, self.max_scroll_y());
                if (next - self.scroll_y).abs() > f32::EPSILON {
                    self.scroll_y = next;
                    context.request_redraw();
                    // Consumed the scroll; do not also scroll an ancestor.
                    context.stop_propagation();
                }
                EventStatus::Handled
            }
            InputEvent::PointerLeave(_) => {
                if self.pressed.is_none() {
                    self.set_active(None, context);
                }
                EventStatus::Ignored
            }
            // Arrow auto-repeat keeps walking the highlight; activation still
            // requires a fresh Enter or Space press.
            InputEvent::KeyDown(key) => match key.key {
                Key::Named(NamedKey::ArrowDown) => {
                    self.step(true, context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::ArrowUp) => {
                    self.step(false, context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::Home) => {
                    self.edge(true, context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::End) => {
                    self.edge(false, context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::Enter | NamedKey::Space) if !key.repeat => {
                    let Some(index) = self.active else {
                        return EventStatus::Ignored;
                    };
                    if self.activate(index, context) {
                        EventStatus::Handled
                    } else {
                        EventStatus::Ignored
                    }
                }
                _ => EventStatus::Ignored,
            },
            _ => EventStatus::Ignored,
        }
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn tab_index(&self) -> Option<i32> {
        Some(-1)
    }

    fn accessibility(&self) -> Accessibility {
        // The menu's value names the highlighted item so assistive tech reads
        // the current row, and Increment/Decrement/Click move and activate it
        // without a pointer. Each entry is also a synthetic MenuItem child.
        let value = self
            .active
            .and_then(|index| self.entries.get(index))
            .filter(|entry| entry.is_enabled())
            .map(|entry| entry.label().to_owned())
            .unwrap_or_default();
        Accessibility::new(AccessibilityRole::Menu)
            .with_value(value)
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(
                AccessibilityActions::FOCUS
                    | AccessibilityActions::INCREMENT
                    | AccessibilityActions::DECREMENT
                    | AccessibilityActions::CLICK,
            )
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        match action {
            AccessibilityAction::Increment => self.step_active(true),
            AccessibilityAction::Decrement => self.step_active(false),
            AccessibilityAction::Click => {
                let target = self
                    .active
                    .filter(|&index| self.entries.get(index).is_some_and(MenuEntry::is_enabled))
                    .or_else(|| self.entries.iter().position(MenuEntry::is_enabled));
                target.is_some_and(|index| self.activate_index(index))
            }
            _ => false,
        }
    }

    fn accessibility_children(&self) -> Vec<Accessibility> {
        let item_count = self
            .entries
            .iter()
            .filter(|entry| !entry.is_separator())
            .count();
        let mut y = self.padding.top - self.scroll_y;
        let mut position = 0;
        self.entries
            .iter()
            .map(|entry| {
                let height = self.entry_height(entry);
                let bounds = Rect::new(Point::new(0.0, y), size(self.size.width(), height));
                y += height;
                let mut child = Accessibility::new(AccessibilityRole::MenuItem).with_bounds(bounds);
                if entry.is_separator() {
                    // Separators keep their ordinal but stay out of the way.
                    child.hidden = true;
                    return child;
                }
                position += 1;
                child = child
                    .with_label(entry.label())
                    .with_pos_in_set(position, item_count);
                if let Some(shortcut) = entry.shortcut() {
                    child = child.with_description(shortcut);
                }
                if entry.is_enabled() {
                    child.actions |= AccessibilityActions::CLICK;
                } else {
                    child.states |= AccessibilityState::DISABLED;
                }
                child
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
        self.activate_index(index)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("menu")
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("menu sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_core::{
        Constraints, InputEvent, Key, KeyCode, Modifiers, NamedKey, PointerButtons, PointerEvent,
        PointerId, Size,
    };
    use drawen_ui::{AccessibilityAction, UiRuntime};

    use super::{Menu, MenuEntry};

    fn size(width: f32, height: f32) -> Size {
        Size::new(width, height).expect("valid test size")
    }

    fn pointer(position: drawen_core::Point, up: bool) -> InputEvent {
        let event = PointerEvent {
            pointer_id: PointerId(1),
            position,
            button: Some(drawen_core::PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        };
        if up {
            InputEvent::PointerUp(event)
        } else {
            InputEvent::PointerDown(event)
        }
    }

    fn key(key: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(key),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    fn pointer_move(position: drawen_core::Point) -> InputEvent {
        InputEvent::PointerMove(PointerEvent {
            pointer_id: PointerId(1),
            position,
            button: None,
            buttons: PointerButtons::NONE,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn sample_menu() -> Menu {
        Menu::new([
            MenuEntry::item("Cut").with_shortcut("Ctrl+X"),
            MenuEntry::item("Copy").with_shortcut("Ctrl+C"),
            MenuEntry::separator(),
            MenuEntry::item("Paste").with_shortcut("Ctrl+V"),
        ])
    }

    #[test]
    fn measures_rows_separators_and_shortcuts() {
        let mut runtime = UiRuntime::new(sample_menu());
        runtime
            .layout(Constraints::loose(size(400.0, 400.0)))
            .expect("layout succeeds");
        let bounds = runtime.bounds(runtime.root()).expect("root has bounds");
        assert!((bounds.size.width() - 160.0).abs() < f32::EPSILON);
        assert!((bounds.size.height() - (8.0 + 3.0 * 28.0 + 9.0)).abs() < f32::EPSILON);
    }

    #[test]
    fn paints_a_soft_shadow_below_the_surface() {
        let mut runtime = UiRuntime::new(sample_menu());
        runtime
            .layout(Constraints::loose(size(400.0, 400.0)))
            .expect("layout succeeds");
        let mut display_list = drawen_render::DisplayList::new();
        runtime
            .paint(&mut drawen_render::PaintContext::new(&mut display_list))
            .expect("paint succeeds");
        assert!(display_list.commands().iter().any(|command| matches!(
            command,
            drawen_render::DisplayCommand::Shadow { blur, .. } if *blur > 0.0
        )));
    }

    #[test]
    fn pointer_release_selects_the_row_under_the_pointer() {
        let menu = sample_menu();
        let selected = Rc::new(RefCell::new(Vec::new()));
        let _subscription = menu.selected().subscribe({
            let selected = Rc::clone(&selected);
            move |index| selected.borrow_mut().push(*index)
        });
        let mut runtime = UiRuntime::new(menu);
        runtime
            .layout(Constraints::loose(size(400.0, 400.0)))
            .expect("layout succeeds");

        let _ = runtime.dispatch_event(&pointer(drawen_core::Point::new(20.0, 49.0), false));
        let _ = runtime.dispatch_event(&pointer(drawen_core::Point::new(20.0, 49.0), true));
        assert_eq!(*selected.borrow(), vec![1]);
    }

    #[test]
    fn keyboard_skips_separators_and_disabled_rows() {
        let menu = Menu::new([
            MenuEntry::item("Cut"),
            MenuEntry::separator(),
            MenuEntry::item("Copy").disabled(),
            MenuEntry::item("Paste"),
        ]);
        let selected = Rc::new(RefCell::new(Vec::new()));
        let _subscription = menu.selected().subscribe({
            let selected = Rc::clone(&selected);
            move |index| selected.borrow_mut().push(*index)
        });
        let mut runtime = UiRuntime::new(menu);
        runtime
            .layout(Constraints::loose(size(400.0, 400.0)))
            .expect("layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("menu is focusable");

        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        assert_eq!(*selected.borrow(), vec![3]);
    }

    #[test]
    fn disabled_rows_ignore_pointer_activation() {
        let menu = Menu::new([MenuEntry::item("Unavailable").disabled()]);
        let selected = Rc::new(RefCell::new(Vec::new()));
        let _subscription = menu.selected().subscribe({
            let selected = Rc::clone(&selected);
            move |index| selected.borrow_mut().push(*index)
        });
        let mut runtime = UiRuntime::new(menu);
        runtime
            .layout(Constraints::loose(size(400.0, 400.0)))
            .expect("layout succeeds");

        let point = drawen_core::Point::new(20.0, 19.0);
        let _ = runtime.dispatch_event(&pointer(point, false));
        let _ = runtime.dispatch_event(&pointer(point, true));
        assert!(selected.borrow().is_empty());
    }

    #[test]
    fn constrained_height_scrolls_and_clicks_hit_scrolled_rows() {
        let menu = Menu::new((0..10).map(|index| MenuEntry::item(format!("Item {index}"))));
        let selected = Rc::new(RefCell::new(Vec::new()));
        let _subscription = menu.selected().subscribe({
            let selected = Rc::clone(&selected);
            move |index| selected.borrow_mut().push(*index)
        });
        let mut runtime = UiRuntime::new(menu);
        runtime
            .layout(Constraints::loose(size(400.0, 100.0)))
            .expect("layout succeeds");
        let bounds = runtime.bounds(runtime.root()).expect("root has bounds");
        assert!((bounds.size.height() - 100.0).abs() < f32::EPSILON);

        let wheel = InputEvent::Wheel(drawen_core::WheelEvent {
            position: drawen_core::Point::new(20.0, 50.0),
            delta: drawen_core::WheelDelta::Pixels(drawen_core::Point::new(0.0, -60.0)),
            modifiers: Modifiers::NONE,
        });
        assert!(runtime.dispatch_event(&wheel).is_handled());
        // After scrolling 60px, row 2 starts at 4 + 60 - 60 = 4 local pixels.
        let point = drawen_core::Point::new(20.0, 10.0);
        let _ = runtime.dispatch_event(&pointer(point, false));
        let _ = runtime.dispatch_event(&pointer(point, true));
        assert_eq!(*selected.borrow(), vec![2]);
    }

    #[test]
    fn keyboard_end_scrolls_the_last_row_into_view() {
        let menu = Menu::new((0..10).map(|index| MenuEntry::item(format!("Item {index}"))));
        let selected = Rc::new(RefCell::new(Vec::new()));
        let _subscription = menu.selected().subscribe({
            let selected = Rc::clone(&selected);
            move |index| selected.borrow_mut().push(*index)
        });
        let mut runtime = UiRuntime::new(menu);
        runtime
            .layout(Constraints::loose(size(400.0, 100.0)))
            .expect("layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("menu is focusable");
        let _ = runtime.dispatch_event(&key(NamedKey::End));
        // Content is 8 + 300 = 308 tall; the last row sits at 274..304, so the
        // scroll must be 208 and the row visible at 66..96 local pixels.
        let point = drawen_core::Point::new(20.0, 70.0);
        let _ = runtime.dispatch_event(&pointer(point, false));
        let _ = runtime.dispatch_event(&pointer(point, true));
        assert_eq!(*selected.borrow(), vec![9]);
    }

    #[test]
    fn selection_dismisses_the_surrounding_popover() {
        use std::cell::Cell;

        use drawen_core::Insets;

        use crate::{Button, Container, Popover, PopoverTrigger};

        let popover = Popover::new().with_trigger(PopoverTrigger::Primary);
        let closed = Rc::new(Cell::new(0));
        let _closed = popover.closed().subscribe({
            let closed = Rc::clone(&closed);
            move |()| closed.set(closed.get() + 1)
        });
        let menu = sample_menu();
        let selected = Rc::new(RefCell::new(Vec::new()));
        let _subscription = menu.selected().subscribe({
            let selected = Rc::clone(&selected);
            move |index| selected.borrow_mut().push(*index)
        });
        let mut runtime = UiRuntime::new(Container::new().with_padding(Insets::all(10.0)));
        let root = runtime.root();
        let popover = runtime.append_child(root, popover).expect("popover");
        let anchor = runtime
            .append_child(popover, Button::new().with_padding(Insets::all(10.0)))
            .expect("anchor");
        let menu = runtime.append_child(popover, menu).expect("content");
        runtime
            .layout(Constraints::tight(size(400.0, 400.0)).expect("valid constraints"))
            .expect("layout succeeds");

        let _ = runtime.dispatch_event(&pointer(drawen_core::Point::new(15.0, 15.0), false));
        let _ = runtime.dispatch_event(&pointer(drawen_core::Point::new(15.0, 15.0), true));
        runtime
            .layout(Constraints::tight(size(400.0, 400.0)).expect("valid constraints"))
            .expect("open layout succeeds");

        let bounds = runtime.bounds(menu).expect("menu has bounds");
        let point = drawen_core::Point::new(bounds.origin.x + 20.0, bounds.origin.y + 19.0);
        let _ = runtime.dispatch_event(&pointer(point, false));
        let _ = runtime.dispatch_event(&pointer(point, true));
        assert_eq!(*selected.borrow(), vec![0]);
        assert_eq!(closed.get(), 1);
        assert_eq!(
            runtime.focused_widget(),
            Some(anchor),
            "focus returns to the anchor that opened the popover"
        );
    }

    #[test]
    fn hover_skips_disabled_rows() {
        let menu = Menu::new([
            MenuEntry::item("Cut"),
            MenuEntry::item("Copy").disabled(),
            MenuEntry::item("Paste"),
        ]);
        let mut runtime = UiRuntime::new(menu);
        runtime
            .layout(Constraints::loose(size(400.0, 400.0)))
            .expect("layout succeeds");
        let root = runtime.root();
        // Rows sit at 4..32, 32..60 (disabled), and 60..88 local pixels.
        let _ = runtime.dispatch_event(&pointer_move(drawen_core::Point::new(20.0, 40.0)));
        assert_eq!(
            runtime.widget_as::<Menu>(root).expect("menu").active(),
            None,
            "a disabled row takes no hover highlight"
        );
        let _ = runtime.dispatch_event(&pointer_move(drawen_core::Point::new(20.0, 70.0)));
        assert_eq!(
            runtime.widget_as::<Menu>(root).expect("menu").active(),
            Some(2)
        );
    }

    #[test]
    fn accessibility_steps_over_disabled_rows_and_activates() {
        let menu = Menu::new([
            MenuEntry::item("Cut"),
            MenuEntry::item("Copy").disabled(),
            MenuEntry::item("Paste"),
        ]);
        let selected = Rc::new(RefCell::new(Vec::new()));
        let _subscription = menu.selected().subscribe({
            let selected = Rc::clone(&selected);
            move |index| selected.borrow_mut().push(*index)
        });
        let mut runtime = UiRuntime::new(menu);
        runtime
            .layout(Constraints::loose(size(400.0, 400.0)))
            .expect("layout succeeds");
        let root = runtime.root();

        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Increment));
        assert_eq!(
            runtime.widget_as::<Menu>(root).expect("menu").active(),
            Some(0)
        );
        // Increment skips the disabled Copy and lands on Paste.
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Increment));
        assert_eq!(
            runtime.widget_as::<Menu>(root).expect("menu").active(),
            Some(2)
        );
        // The node value names the highlighted item.
        let tree = runtime.semantic_tree();
        assert_eq!(
            tree.node(root).expect("menu is semantic").value(),
            Some("Paste")
        );
        // Click activates the highlighted item.
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Click));
        assert_eq!(*selected.borrow(), vec![2]);
        // Decrement steps back over the disabled row to Cut.
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Decrement));
        assert_eq!(
            runtime.widget_as::<Menu>(root).expect("menu").active(),
            Some(0)
        );
    }

    #[test]
    fn accessibility_click_with_no_highlight_picks_the_first_enabled_row() {
        let menu = Menu::new([
            MenuEntry::item("Unavailable").disabled(),
            MenuEntry::item("Ready"),
        ]);
        let selected = Rc::new(RefCell::new(Vec::new()));
        let _subscription = menu.selected().subscribe({
            let selected = Rc::clone(&selected);
            move |index| selected.borrow_mut().push(*index)
        });
        let mut runtime = UiRuntime::new(menu);
        runtime
            .layout(Constraints::loose(size(400.0, 400.0)))
            .expect("layout succeeds");
        let root = runtime.root();
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Click));
        assert_eq!(*selected.borrow(), vec![1]);
    }

    #[test]
    fn entries_are_named_menu_items_and_separators_stay_hidden() {
        let menu = Menu::new([
            MenuEntry::item("Cut").with_shortcut("Ctrl+X"),
            MenuEntry::separator(),
            MenuEntry::item("Paste").disabled(),
            MenuEntry::item("Done"),
        ]);
        let selected = Rc::new(RefCell::new(Vec::new()));
        let _subscription = menu.selected().subscribe({
            let selected = Rc::clone(&selected);
            move |index| selected.borrow_mut().push(*index)
        });
        let mut runtime = UiRuntime::new(menu);
        runtime
            .layout(Constraints::loose(size(400.0, 400.0)))
            .expect("layout succeeds");
        let root = runtime.root();
        let tree = runtime.semantic_tree();
        let children = tree
            .node(root)
            .expect("menu is semantic")
            .children()
            .to_vec();
        assert_eq!(children.len(), 4);
        let cut = tree.node(children[0]).expect("cut exists");
        assert_eq!(cut.label(), Some("Cut"));
        assert_eq!(cut.description(), Some("Ctrl+X"));
        assert!(
            tree.node(children[1])
                .expect("separator")
                .states()
                .contains(drawen_ui::AccessibilityState::HIDDEN)
        );
        assert!(
            tree.node(children[2])
                .expect("paste")
                .states()
                .contains(drawen_ui::AccessibilityState::DISABLED)
        );
        // Clicking the disabled row is declined; the enabled row activates.
        assert!(!runtime.perform_accessibility_action(children[2], &AccessibilityAction::Click));
        assert!(runtime.perform_accessibility_action(children[3], &AccessibilityAction::Click));
        assert_eq!(*selected.borrow(), vec![3]);
    }

    #[test]
    fn arrow_repeat_keeps_stepping_while_activation_ignores_repeat() {
        let menu = Menu::new([
            MenuEntry::item("Cut"),
            MenuEntry::item("Copy"),
            MenuEntry::item("Paste"),
        ]);
        let selected = Rc::new(RefCell::new(Vec::new()));
        let _subscription = menu.selected().subscribe({
            let selected = Rc::clone(&selected);
            move |index| selected.borrow_mut().push(*index)
        });
        let mut runtime = UiRuntime::new(menu);
        runtime
            .layout(Constraints::loose(size(400.0, 400.0)))
            .expect("layout succeeds");
        runtime.focus_widget(runtime.root()).expect("menu focuses");

        let repeat_key = |key: NamedKey| {
            InputEvent::KeyDown(drawen_core::KeyEvent {
                key: Key::Named(key),
                code: KeyCode::Unidentified,
                repeat: true,
                modifiers: Modifiers::NONE,
            })
        };
        // A held ArrowDown walks the highlight row by row.
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        let _ = runtime.dispatch_event(&repeat_key(NamedKey::ArrowDown));
        assert_eq!(
            runtime
                .widget_as::<Menu>(runtime.root())
                .expect("menu")
                .active(),
            Some(1)
        );
        // Enter activates once; auto-repeat must not re-fire it.
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        let _ = runtime.dispatch_event(&repeat_key(NamedKey::Enter));
        assert_eq!(*selected.borrow(), vec![1]);
    }
}
