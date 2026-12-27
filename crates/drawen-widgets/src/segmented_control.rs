use drawen_core::{
    Color, Constraints, InputEvent, Insets, Key, NamedKey, Point, PointerButton, Rect, Size,
};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, DssStyle, EventContext, EventPhase, EventStatus, LayoutContext,
    LayoutResult, Property, PropertyRegistration, Signal, StyleTarget, UiEnvironment, Widget,
};

const HORIZONTAL_PADDING: f32 = 12.0;
const MIN_HEIGHT: f32 = 32.0;
const MIN_WIDTH: f32 = 120.0;

/// A horizontal set of mutually exclusive labeled options.
///
/// The control paints equal-width segments and reports the newly selected index
/// through [`Self::changed`]. Pointer clicks, arrow keys, Home, and End all
/// participate in selection.
///
/// The selection is a [`Property`]: bind application state to it with
/// `runtime.bind(&control.selected(), &state.segment)`. A binding copy of an
/// out-of-range index resolves to no selection.
pub struct SegmentedControl {
    labels: Vec<String>,
    layouts: Vec<TextLayout>,
    selected: Property<Option<usize>>,
    changed: Signal<usize>,
    selected_changed: Signal<Option<usize>>,
    segment_bounds: Vec<Rect>,
    size: Size,
    height: f32,
    enabled: Property<bool>,
}

impl SegmentedControl {
    /// Creates a segmented control from labels, selecting the first one.
    #[must_use]
    pub fn new<T>(labels: impl IntoIterator<Item = T>) -> Self
    where
        T: Into<String>,
    {
        let labels = labels.into_iter().map(Into::into).collect::<Vec<_>>();
        let count = labels.len();
        Self {
            selected: Property::normalized((!labels.is_empty()).then_some(0), move |selected| {
                selected.filter(|&index| index < count)
            }),
            labels,
            layouts: Vec::new(),
            changed: Signal::new(),
            selected_changed: Signal::new(),
            segment_bounds: Vec::new(),
            size: Size::ZERO,
            height: MIN_HEIGHT,
            enabled: Property::new(true),
        }
    }

    /// Returns the labels in display order.
    #[must_use]
    pub fn labels(&self) -> &[String] {
        &self.labels
    }

    /// Returns the selection property shared with this control.
    ///
    /// The stored value is the selected index, or `None` when no segment is
    /// selected. Every write is normalized: an out-of-range index resolves to
    /// `None`, including `UiRuntime::bind` copies. Bind state with
    /// `runtime.bind(&control.selected(), &state.segment)` and read the scalar
    /// with `control.selected().get()`. The property's `changed` signal fires on
    /// every write; [`Self::changed`] fires only on user interaction.
    pub fn selected(&self) -> Property<Option<usize>> {
        self.selected.clone()
    }

    /// Returns this control with an initial selection.
    ///
    /// # Panics
    ///
    /// Panics when `selected` does not refer to an existing label.
    #[must_use]
    pub fn with_selected(mut self, selected: usize) -> Self {
        self.set_selected(Some(selected));
        self
    }

    /// Returns this control with an explicit segment height.
    #[must_use]
    pub const fn with_height(mut self, height: f32) -> Self {
        self.height = height.max(MIN_HEIGHT);
        self
    }

    /// Returns a signal emitted when the user selects a different segment.
    #[must_use]
    pub fn changed(&self) -> Signal<usize> {
        self.changed.clone()
    }

    /// Returns a signal emitted whenever the user selects a new segment,
    /// carrying `Some(index)` to match [`Self::selected`]'s `Property<Option<usize>>`.
    #[must_use]
    pub fn selected_changed(&self) -> Signal<Option<usize>> {
        self.selected_changed.clone()
    }

    /// Returns the enabled property shared with this control.
    ///
    /// A disabled control ignores pointer and keyboard selection, skips
    /// sequential focus, reports the disabled accessibility state (styled as
    /// `segmented-control:disabled` in DSS), and paints muted colors. Bind
    /// application state with `runtime.bind(&control.enabled(), &state.allow_edit)`.
    pub fn enabled(&self) -> Property<bool> {
        self.enabled.clone()
    }

    /// Returns whether the control accepts selection input.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled.get()
    }

    /// Sets whether the control accepts selection input.
    ///
    /// When the property is watched or bound through the runtime, the change
    /// invalidates paint.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled.set(enabled);
    }

    /// Returns this control with the supplied enabled state.
    #[must_use]
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.set_enabled(enabled);
        self
    }

    /// Selects a segment.
    ///
    /// Emits `selected().changed()` when the value differs, but not the
    /// user-only [`Self::changed`] signal. When the property is watched or bound
    /// through the runtime, the change invalidates paint.
    ///
    /// # Panics
    ///
    /// Panics when `selected` does not refer to an existing label.
    pub fn set_selected(&mut self, selected: Option<usize>) {
        assert!(
            selected.is_none_or(|index| index < self.labels.len()),
            "selected segment index must refer to an existing label"
        );
        self.selected.set(selected);
    }

    fn select_user(&mut self, index: usize, context: &mut EventContext<'_>) {
        if self.selected.get() == Some(index) {
            return;
        }
        self.selected.set(Some(index));
        self.changed.emit(&index);
        self.selected_changed.emit(&Some(index));
        context.request_redraw();
    }

    fn select_relative(&mut self, offset: isize, context: &mut EventContext<'_>) {
        let Some(last) = self.labels.len().checked_sub(1) else {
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
            return false;
        }
        self.selected.set(Some(index));
        self.changed.emit(&index);
        self.selected_changed.emit(&Some(index));
        true
    }

    fn accept_accessibility_value(&mut self, value: &str) -> bool {
        let Some(index) = self.labels.iter().position(|label| label == value) else {
            return false;
        };
        self.select_without_context(index)
    }

    fn accept_accessibility_step(&mut self, offset: isize) -> bool {
        let Some(last) = self.labels.len().checked_sub(1) else {
            return false;
        };
        let selected = self
            .selected
            .get()
            .unwrap_or(if offset.is_negative() { last } else { 0 });
        let next = selected.saturating_add_signed(offset).min(last);
        self.select_without_context(next)
    }

    fn index_at(&self, position: Point) -> Option<usize> {
        self.segment_bounds
            .iter()
            .position(|bounds| bounds.contains(position))
    }
}

impl Default for SegmentedControl {
    fn default() -> Self {
        Self::new(std::iter::empty::<String>())
    }
}

impl Widget for SegmentedControl {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.paint(&self.selected);
        properties.paint(&self.enabled);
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
        let font_size = font.pixel_size(environment.logical_dpi());
        let foreground = style.foreground_or(theme.foreground());
        let text_style = TextStyle::new_with_font(font, foreground);
        // Every segment gets an equal share of the width, so the intrinsic
        // width must fit the widest label in *each* segment, not just one.
        let widest_segment = self.labels.iter().fold(0.0_f32, |width, label| {
            let layout = environment.text_shaper().layout(label, &text_style, None);
            width.max(layout.size().width() + HORIZONTAL_PADDING * 2.0)
        });
        let intrinsic_width = (widest_segment * usize_to_f32(self.labels.len())).max(MIN_WIDTH);
        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width()
        } else {
            intrinsic_width
        };
        let height = (font_size + 20.0).max(self.height);
        self.size = constraints.constrain(size(width, height));

        let count = self.labels.len();
        let segment_width = if count == 0 {
            0.0
        } else {
            self.size.width() / usize_to_f32(count)
        };
        self.segment_bounds = (0..count)
            .map(|index| {
                Rect::new(
                    Point::new(segment_width * usize_to_f32(index), 0.0),
                    size(segment_width, self.size.height()),
                )
            })
            .collect();
        self.layouts = self
            .labels
            .iter()
            .map(|label| {
                environment.text_shaper().layout(
                    label,
                    &text_style,
                    Some((segment_width - HORIZONTAL_PADDING * 2.0).max(0.0)),
                )
            })
            .collect();
        LayoutResult::new(self.size)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("segmented-control")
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
        let bg = style.background_or(theme.control_background());
        if !crate::glass::try_paint_glass_control(context, bounds, radius, bg, theme) {
            context.fill_rounded_rect(bounds, radius, bg);
        }
        if let Some(border) = style.border {
            context.stroke_rounded_rect(
                bounds,
                crate::glass::glass_corners(radius, theme),
                border.width,
                border.color,
            );
        }

        let accent = style.accent_or(theme.accent());
        let foreground = style.foreground_or(theme.foreground());
        let (accent, foreground) = if self.is_enabled() {
            (accent, foreground)
        } else {
            let muted = theme.disabled_foreground();
            (accent.mix(muted, 0.5), foreground.mix(muted, 0.5))
        };
        let selected_text = contrast_color(accent);
        context.with_clip(bounds, |context| {
            for (index, segment) in self.segment_bounds.iter().enumerate() {
                let segment = offset_rect(*segment, bounds.origin);
                if self.selected.get() == Some(index) {
                    let pill = segment.inset(Insets::all(2.0));
                    let pill_radius = (pill.size.height() / 2.0).max(0.0);
                    if !crate::glass::try_paint_glass_control(
                        context,
                        pill,
                        pill_radius,
                        accent,
                        theme,
                    ) {
                        context.fill_rounded_rect(pill, pill_radius, accent);
                    }
                }
                let Some(layout) = self.layouts.get(index) else {
                    continue;
                };
                let color = if self.selected.get() == Some(index) {
                    selected_text
                } else {
                    foreground
                };
                let layout = layout.clone().with_color(color);
                let text_size = layout.size();
                context.draw_text(
                    layout,
                    Point::new(
                        segment.origin.x + (segment.size.width() - text_size.width()) / 2.0,
                        segment.origin.y + (segment.size.height() - text_size.height()) / 2.0,
                    ),
                );
            }
        });
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target || !self.is_enabled() {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                context.request_focus();
                if let Some(index) = self.index_at(pointer.position) {
                    self.select_user(index, context);
                }
                EventStatus::Handled
            }
            // Arrow auto-repeat keeps moving the selection; a held key walks
            // segment by segment.
            InputEvent::KeyDown(key) => match key.key {
                Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowUp) => {
                    self.select_relative(-1, context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::ArrowRight | NamedKey::ArrowDown) => {
                    self.select_relative(1, context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::Home) if !self.labels.is_empty() => {
                    self.select_user(0, context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::End) if !self.labels.is_empty() => {
                    self.select_user(self.labels.len() - 1, context);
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
            && let Some(label) = self.labels.get(index)
        {
            accessibility = accessibility.with_value(label);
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
}

fn contrast_color(background: Color) -> Color {
    let luminance = background.red * 0.2126 + background.green * 0.7152 + background.blue * 0.0722;
    if luminance > 0.6 {
        Color::BLACK
    } else {
        Color::WHITE
    }
}

fn offset_rect(rect: Rect, offset: Point) -> Rect {
    Rect::new(
        Point::new(rect.origin.x + offset.x, rect.origin.y + offset.y),
        rect.size,
    )
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("segmented control sizes are non-negative and not NaN")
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
    fn selects_a_segment_on_click_and_emits_its_index() {
        let control = SegmentedControl::new(["Day", "Week", "Month"]);
        assert_eq!(control.selected().get(), Some(0));
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = control.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |index| changes.borrow_mut().push(*index)
        });
        let mut runtime = UiRuntime::new(control);
        runtime
            .layout(Constraints::tight(size(120.0, 32.0)).expect("valid constraints"))
            .expect("segmented control layout succeeds");

        let _ = runtime.dispatch_event(&InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(100.0, 5.0),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        }));

        assert_eq!(*changes.borrow(), vec![2]);
    }

    #[test]
    fn arrow_keys_move_the_selection() {
        let control = SegmentedControl::new(["One", "Two", "Three"]).with_selected(2);
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = control.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |index| changes.borrow_mut().push(*index)
        });
        let mut runtime = UiRuntime::new(control);
        runtime
            .layout(Constraints::tight(size(120.0, 32.0)).expect("valid constraints"))
            .expect("segmented control layout succeeds");
        let root = runtime.root();
        runtime.focus_widget(root).expect("root is focusable");

        let _ = runtime.dispatch_event(&InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(NamedKey::ArrowLeft),
            code: drawen_core::KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        }));

        assert_eq!(*changes.borrow(), vec![1]);
    }

    #[test]
    fn arrow_auto_repeat_keeps_moving_the_selection() {
        let control = SegmentedControl::new(["One", "Two", "Three", "Four"]).with_selected(0);
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = control.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |index| changes.borrow_mut().push(*index)
        });
        let mut runtime = UiRuntime::new(control);
        runtime
            .layout(Constraints::tight(size(160.0, 32.0)).expect("valid constraints"))
            .expect("segmented control layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("root is focusable");

        let arrow = |repeat: bool| {
            InputEvent::KeyDown(drawen_core::KeyEvent {
                key: Key::Named(NamedKey::ArrowRight),
                code: drawen_core::KeyCode::Unidentified,
                repeat,
                modifiers: Modifiers::NONE,
            })
        };
        let _ = runtime.dispatch_event(&arrow(false));
        let _ = runtime.dispatch_event(&arrow(true));
        let _ = runtime.dispatch_event(&arrow(true));
        assert_eq!(*changes.borrow(), vec![1, 2, 3]);
    }

    #[test]
    fn disabled_control_ignores_selection_and_reports_disabled() {
        let control = SegmentedControl::new(["One", "Two", "Three"]).with_enabled(false);
        let selected = control.selected();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = control.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |index| changes.borrow_mut().push(*index)
        });
        assert!(!control.accepts_focus());
        assert!(
            control
                .accessibility()
                .states
                .contains(AccessibilityState::DISABLED)
        );
        let mut runtime = UiRuntime::new(control);
        runtime
            .layout(Constraints::tight(size(160.0, 32.0)).expect("valid constraints"))
            .expect("segmented control layout succeeds");

        let _ = runtime.dispatch_event(&InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(100.0, 5.0),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        }));
        assert_eq!(selected.get(), Some(0));
        assert!(changes.borrow().is_empty());
        assert!(!runtime.perform_accessibility_action(
            runtime.root(),
            &AccessibilityAction::SetValue("Two".to_string())
        ));
    }

    #[test]
    fn bound_selected_follows_application_state() {
        let segment = Property::new(Some(0_usize));
        let control = SegmentedControl::new(["Day", "Week", "Month"]);
        let selected = control.selected();
        let mut runtime = UiRuntime::new(control);
        let _binding = runtime.bind(&selected, &segment);
        runtime
            .layout(Constraints::tight(size(120.0, 32.0)).expect("valid constraints"))
            .expect("segmented control layout succeeds");
        assert_eq!(selected.get(), Some(0));

        segment.set(Some(2));
        assert_eq!(selected.get(), Some(2));

        // A binding copies the source verbatim; an out-of-range index resolves
        // to no selection rather than panicking.
        segment.set(Some(99));
        assert_eq!(selected.get(), None);
    }

    #[test]
    fn set_selected_emits_property_changed_but_not_user_changed() {
        let control = SegmentedControl::new(["Day", "Week"]);
        let selected = control.selected();
        let changed = control.changed();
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
        let mut runtime = UiRuntime::new(control);
        runtime
            .layout(Constraints::tight(size(120.0, 32.0)).expect("valid constraints"))
            .expect("segmented control layout succeeds");

        // A programmatic write emits the property signal, never the user one.
        selected.set(Some(1));
        assert_eq!(*property_changes.borrow(), vec![Some(1)]);
        assert!(user_changes.borrow().is_empty());
    }
}
