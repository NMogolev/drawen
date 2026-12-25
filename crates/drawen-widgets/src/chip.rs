//! A pill-shaped token for filters, tags, and compact selections.

use drawen_core::{Constraints, InputEvent, Key, NamedKey, Point, PointerButton, Rect, Size};
use drawen_render::{PaintContext, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, DssStyle, EventContext, EventPhase, EventStatus, FocusStyle, LayoutContext,
    LayoutResult, Property, PropertyRegistration, Signal, StyleTarget, UiEnvironment, Widget,
};

const HORIZONTAL_PADDING: f32 = 8.0;
const VERTICAL_PADDING: f32 = 2.0;
const MIN_HEIGHT: f32 = 20.0;
const REMOVE_WIDTH: f32 = 14.0;

/// A small pill-shaped token with a text label.
///
/// A plain chip is a static label. [`Self::with_selectable`] turns it into a
/// filter toggle whose state is a bindable [`Property`]; [`Self::with_removable`]
/// adds a trailing × that emits [`Self::removed`] so the application can drop
/// the chip from the tree. The two combine: a selected filter chip the user
/// can also dismiss.
///
/// ```text
/// ┌──────────────┐
/// │  label     × │   (× only when removable)
/// └──────────────┘
/// ```
pub struct Chip {
    label: String,
    selectable: bool,
    removable: bool,
    selected: Property<bool>,
    toggled: Signal<bool>,
    removed: Signal<()>,
    size: Size,
    remove_origin_x: f32,
}

impl Chip {
    /// Creates a static chip with `label`.
    #[must_use]
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            selectable: false,
            removable: false,
            selected: Property::new(false),
            toggled: Signal::new(),
            removed: Signal::new(),
            size: Size::ZERO,
            remove_origin_x: 0.0,
        }
    }

    /// Returns this chip as a filter toggle: clicking or pressing Space/Enter
    /// flips [`Self::selected`] and emits [`Self::toggled`].
    #[must_use]
    pub const fn with_selectable(mut self, selectable: bool) -> Self {
        self.selectable = selectable;
        self
    }

    /// Returns this chip with a trailing × that emits [`Self::removed`] when
    /// clicked or when Delete/Backspace is pressed while focused.
    #[must_use]
    pub const fn with_removable(mut self, removable: bool) -> Self {
        self.removable = removable;
        self
    }

    /// Returns this chip with an initial selection state.
    ///
    /// This does not emit `toggled`; it configures the first paint.
    #[must_use]
    pub fn with_selected(self, selected: bool) -> Self {
        self.selected.set(selected);
        self
    }

    /// Returns the chip label.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Returns the selection property shared with this chip.
    ///
    /// Bind application state with `runtime.bind(&chip.selected(),
    /// &state.filter)`. The property's `changed` signal fires on every write;
    /// [`Self::toggled`] fires only on user interaction. The property is
    /// meaningful only for a selectable chip.
    pub fn selected(&self) -> Property<bool> {
        self.selected.clone()
    }

    /// Returns whether this chip is selected.
    #[must_use]
    pub fn is_selected(&self) -> bool {
        self.selected.get()
    }

    /// Sets the selection state without emitting [`Self::toggled`].
    pub fn set_selected(&mut self, selected: bool) {
        self.selected.set(selected);
    }

    /// Returns a signal emitted when a user toggles a selectable chip.
    #[must_use]
    pub fn toggled(&self) -> Signal<bool> {
        self.toggled.clone()
    }

    /// Returns a signal emitted when a user dismisses a removable chip.
    ///
    /// The chip does not remove itself from the tree; the application owns
    /// the token list and rebuilds or removes the widget.
    #[must_use]
    pub fn removed(&self) -> Signal<()> {
        self.removed.clone()
    }

    fn toggle_user(&mut self, context: &mut EventContext<'_>) {
        if !self.selectable {
            return;
        }
        self.toggle_state();
        context.request_redraw();
    }

    fn toggle_state(&mut self) {
        let selected = !self.selected.get();
        self.selected.set(selected);
        self.toggled.emit(&selected);
    }

    fn remove_user(&mut self, context: &mut EventContext<'_>) {
        if !self.removable {
            return;
        }
        self.removed.emit(&());
        context.request_redraw();
    }

    fn remove_hit(&self, position: Point) -> bool {
        self.removable
            && position.x >= self.remove_origin_x
            && position.x < self.remove_origin_x + REMOVE_WIDTH
            && position.y >= 0.0
            && position.y < self.size.height()
    }
}

impl Widget for Chip {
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
        let text_style =
            TextStyle::new_with_font(font, style.foreground_or(environment.theme().foreground()));
        let label = environment
            .text_shaper()
            .layout(&self.label, &text_style, None);
        let height = (font_size + 2.0 * VERTICAL_PADDING).max(MIN_HEIGHT);
        let width = label.size().width()
            + 2.0 * HORIZONTAL_PADDING
            + if self.removable { REMOVE_WIDTH } else { 0.0 };
        self.size = constraints.constrain(size(width, height));
        self.remove_origin_x = self.size.width() - REMOVE_WIDTH;
        LayoutResult::new(self.size)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("chip")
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
        let transition = context.transition();
        let accent = style.accent_or(theme.accent());
        let selected = self.selectable && self.selected.get();
        let background = style.background.unwrap_or_else(|| {
            if selected {
                transition.control_color(accent, accent.lighten(0.08), accent.darken(0.08))
            } else {
                transition.control_color(
                    theme.control_background(),
                    theme.control_hover_background(),
                    theme.control_pressed_background(),
                )
            }
        });
        let radius = style
            .corner_radius_or(bounds.size.height() / 2.0)
            .clamped(bounds.size.height() / 2.0);
        if !crate::glass::try_paint_glass_control(context, bounds, radius, background, theme) {
            context.fill_rounded_rect(bounds, radius, background);
        }
        let border_color = style.border.map_or_else(
            || {
                if selected {
                    accent
                } else {
                    transition.focus_color(theme.border(), accent)
                }
            },
            |border| border.color,
        );
        let border_width = style.border.map_or(1.0, |border| border.width);
        context.stroke_rounded_rect(
            bounds,
            crate::glass::glass_corners(radius, theme),
            border_width,
            border_color,
        );

        let foreground = if selected {
            style
                .foreground
                .unwrap_or_else(|| theme.accent_foreground())
        } else {
            style.foreground_or(theme.foreground())
        };
        let font = environment.font_for(style);
        let text_style = TextStyle::new_with_font(font, foreground);
        let max_width = (bounds.size.width()
            - 2.0 * HORIZONTAL_PADDING
            - if self.removable { REMOVE_WIDTH } else { 0.0 })
        .max(0.0);
        let label = environment
            .text_shaper()
            .layout(&self.label, &text_style, Some(max_width));
        let label_origin = Point::new(
            bounds.origin.x + HORIZONTAL_PADDING,
            bounds.origin.y + (bounds.size.height() - label.size().height()) / 2.0,
        );
        context.draw_text(label, label_origin);
        if self.removable {
            let cross_style =
                TextStyle::new_with_font(environment.font_for(style), theme.muted_foreground());
            let cross = environment.text_shaper().layout("×", &cross_style, None);
            let cross_origin = Point::new(
                bounds.origin.x
                    + self.remove_origin_x
                    + (REMOVE_WIDTH - cross.size().width()) / 2.0,
                bounds.origin.y + (bounds.size.height() - cross.size().height()) / 2.0,
            );
            context.draw_text(cross, cross_origin);
        }
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                if !self.selectable && !self.removable {
                    return EventStatus::Ignored;
                }
                context.request_focus();
                if self.remove_hit(pointer.position) {
                    self.remove_user(context);
                } else {
                    self.toggle_user(context);
                }
                EventStatus::Handled
            }
            InputEvent::KeyDown(key) if !key.repeat => match key.key {
                Key::Named(NamedKey::Space | NamedKey::Enter) if self.selectable => {
                    self.toggle_user(context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::Delete | NamedKey::Backspace) if self.removable => {
                    self.remove_user(context);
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
        self.selectable || self.removable
    }

    fn accessibility(&self) -> Accessibility {
        let mut accessibility = Accessibility::new(AccessibilityRole::Button)
            .with_label(self.label.clone())
            .with_actions(AccessibilityActions::FOCUS | AccessibilityActions::CLICK);
        if self.selectable || self.removable {
            accessibility = accessibility.with_states(AccessibilityState::FOCUSABLE);
        }
        if self.selectable {
            accessibility = accessibility.with_actions(AccessibilityActions::TOGGLE);
            if self.selected.get() {
                accessibility = accessibility.with_states(AccessibilityState::SELECTED);
            }
        }
        accessibility
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        match action {
            AccessibilityAction::Click | AccessibilityAction::Toggle if self.selectable => {
                self.toggle_state();
                true
            }
            AccessibilityAction::Click if self.removable => {
                self.removed.emit(&());
                true
            }
            _ => false,
        }
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("chip sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };

    use drawen_core::{KeyCode, Modifiers, PointerButtons, PointerEvent, PointerId};
    use drawen_ui::UiRuntime;

    use super::*;

    fn pointer(x: f32) -> InputEvent {
        InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(x, 10.0),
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

    fn chip_width(label: &str, removable: bool) -> f32 {
        let environment = UiEnvironment::default();
        let font = environment.font_for(&DssStyle::default());
        let style = TextStyle::new_with_font(font, environment.theme().foreground());
        let layout = environment.text_shaper().layout(label, &style, None);
        layout.size().width()
            + 2.0 * HORIZONTAL_PADDING
            + if removable { REMOVE_WIDTH } else { 0.0 }
    }

    #[test]
    fn selectable_chip_toggles_with_pointer_and_keyboard() {
        let chip = Chip::new("Rust").with_selectable(true);
        let selected = chip.selected();
        let toggles = Rc::new(RefCell::new(Vec::new()));
        let _subscription = chip.toggled().subscribe({
            let toggles = Rc::clone(&toggles);
            move |value| toggles.borrow_mut().push(*value)
        });
        let mut runtime = UiRuntime::new(chip);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("chip layout succeeds");

        let _ = runtime.dispatch_event(&pointer(4.0));
        assert!(selected.get());
        let _ = runtime.dispatch_event(&key(NamedKey::Space));
        assert!(!selected.get());
        assert_eq!(*toggles.borrow(), vec![true, false]);
    }

    #[test]
    fn removable_chip_emits_removed_only_on_the_cross() {
        let chip = Chip::new("Rust").with_removable(true);
        let removals = Rc::new(Cell::new(0));
        let _subscription = chip.removed().subscribe({
            let removals = Rc::clone(&removals);
            move |()| removals.set(removals.get() + 1)
        });
        let mut runtime = UiRuntime::new(chip);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("chip layout succeeds");

        let width = chip_width("Rust", true);
        let _ = runtime.dispatch_event(&pointer(4.0)); // label body: no removal
        assert_eq!(removals.get(), 0);
        let _ = runtime.dispatch_event(&pointer(width - REMOVE_WIDTH / 2.0));
        assert_eq!(removals.get(), 1);
        let _ = runtime.dispatch_event(&key(NamedKey::Delete));
        assert_eq!(removals.get(), 2);
    }

    #[test]
    fn static_chip_ignores_interaction() {
        let chip = Chip::new("Label");
        let mut runtime = UiRuntime::new(chip);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("chip layout succeeds");
        let status = runtime.dispatch_event(&pointer(4.0));
        assert!(!status.is_handled());
        assert_eq!(runtime.tab_order(), [] as [drawen_core::WidgetId; 0]);
    }

    #[test]
    fn bound_selected_follows_application_state() {
        let state = Property::new(false);
        let chip = Chip::new("Filter").with_selectable(true);
        let selected = chip.selected();
        let mut runtime = UiRuntime::new(chip);
        let _binding = runtime.bind(&selected, &state);
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("chip layout succeeds");
        assert!(!selected.get());
        state.set(true);
        assert!(selected.get());
    }

    #[test]
    fn set_selected_emits_property_changed_but_not_toggled() {
        let chip = Chip::new("Filter").with_selectable(true);
        let selected = chip.selected();
        let property_changes = Rc::new(Cell::new(0));
        let toggles = Rc::new(RefCell::new(Vec::new()));
        let _property = selected.subscribe({
            let property_changes = Rc::clone(&property_changes);
            move |_| property_changes.set(property_changes.get() + 1)
        });
        let _subscription = chip.toggled().subscribe({
            let toggles = Rc::clone(&toggles);
            move |value| toggles.borrow_mut().push(*value)
        });
        selected.set(true);
        assert!(selected.get());
        assert_eq!(property_changes.get(), 1);
        assert!(toggles.borrow().is_empty());
    }
}
