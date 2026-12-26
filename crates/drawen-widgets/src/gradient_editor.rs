//! An interactive editor for linear gradient color stops.

use drawen_core::{
    Color, Constraints, InputEvent, Key, Modifiers, NamedKey, Point, PointerButton, PointerId,
    Rect, Size,
};
use drawen_render::{Gradient, GradientStop, PaintContext};
use drawen_ui::{
    Accessibility, AccessibilityRole, AccessibilityState, DssStyle, EventContext, EventPhase,
    EventStatus, LayoutContext, LayoutResult, Property, PropertyRegistration, Signal, StyleTarget,
    UiEnvironment, Widget,
};

const DEFAULT_WIDTH: f32 = 320.0;
const BAR_HEIGHT: f32 = 36.0;
const HANDLE_RADIUS: f32 = 7.0;
const HANDLE_ROW_HEIGHT: f32 = 20.0;
const HANDLE_GAP: f32 = 6.0;
const MIN_STOPS: usize = 2;

/// An interactive stop editor for gradients, pairing naturally with
/// `ColorPicker` and `Background`.
///
/// Click the gradient bar to insert a new stop interpolated between its
/// neighbors, drag any stop handle to reposition it, use `ArrowLeft`/`ArrowRight`
/// (`Shift` for larger steps) to nudge the selected stop, and press
/// `Delete`/`Backspace` to remove it when more than two stops remain.
pub struct GradientEditor {
    stops: Property<Vec<GradientStop>>,
    selected: Property<usize>,
    changed: Signal<Vec<GradientStop>>,
    stop_selected: Signal<usize>,
    dragging: Option<(PointerId, usize)>,
    focused: bool,
    size: Size,
    label: Option<String>,
}

impl GradientEditor {
    /// Creates an editor initialized with `stops` (normalized, sorted, and padded
    /// to at least two stops).
    #[must_use]
    pub fn new(stops: Vec<GradientStop>) -> Self {
        let initial = normalize_stops(stops);
        Self {
            stops: Property::normalized(initial, normalize_stops),
            selected: Property::new(0),
            changed: Signal::new(),
            stop_selected: Signal::new(),
            dragging: None,
            focused: false,
            size: Size::ZERO,
            label: None,
        }
    }

    /// Creates an editor with a smooth two-stop ramp between `start` and `end`.
    #[must_use]
    pub fn between(start: Color, end: Color) -> Self {
        Self::new(vec![
            GradientStop::new(0.0, start),
            GradientStop::new(1.0, end),
        ])
    }

    /// Replaces the stops without emitting [`Self::changed`].
    pub fn set_stops(&mut self, stops: Vec<GradientStop>) {
        self.stops.set(stops);
        let len = self.stops.get().len();
        if self.selected.get() >= len {
            self.selected.set(len.saturating_sub(1));
        }
    }

    /// Returns the shared stops property.
    pub fn stops(&self) -> Property<Vec<GradientStop>> {
        self.stops.clone()
    }

    /// Selects a stop index without emitting [`Self::stop_selected`].
    pub fn set_selected(&mut self, index: usize) {
        let max = self.stops.get().len().saturating_sub(1);
        self.selected.set(index.min(max));
    }

    /// Returns the shared selected-stop index property.
    pub fn selected(&self) -> Property<usize> {
        self.selected.clone()
    }

    /// Sets the color of the currently selected stop (useful with `ColorPicker`).
    pub fn set_selected_color(&mut self, color: Color) {
        let mut stops = self.stops.get();
        let idx = self.selected.get().min(stops.len().saturating_sub(1));
        if let Some(stop) = stops.get_mut(idx) {
            stop.color = color;
            self.stops.set(stops);
        }
    }

    /// Returns the color of the currently selected stop.
    #[must_use]
    pub fn selected_color(&self) -> Option<Color> {
        let stops = self.stops.get();
        stops.get(self.selected.get()).map(|stop| stop.color)
    }

    /// Sets an accessible label.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns a signal emitted when the user adds, removes, or moves a stop.
    #[must_use]
    pub fn changed(&self) -> Signal<Vec<GradientStop>> {
        self.changed.clone()
    }

    /// Returns a signal emitted when the user selects a stop.
    #[must_use]
    pub fn stop_selected(&self) -> Signal<usize> {
        self.stop_selected.clone()
    }

    fn bar_rect(&self, origin: Point) -> Rect {
        Rect::new(
            Point::new(origin.x + HANDLE_RADIUS, origin.y),
            size(
                (self.size.width() - 2.0 * HANDLE_RADIUS).max(1.0),
                BAR_HEIGHT,
            ),
        )
    }

    fn handle_center(&self, origin: Point, offset: f32) -> Point {
        let bar = self.bar_rect(origin);
        let x = bar.origin.x + offset.clamp(0.0, 1.0) * bar.size.width();
        let y = bar.bottom() + HANDLE_GAP + HANDLE_RADIUS;
        Point::new(x, y)
    }

    fn offset_at_x(&self, x: f32) -> f32 {
        let bar = self.bar_rect(Point::ZERO);
        ((x - bar.origin.x) / bar.size.width().max(1.0)).clamp(0.0, 1.0)
    }

    fn hit_handle(&self, pos: Point) -> Option<usize> {
        let stops = self.stops.get();
        let hit_radius = HANDLE_RADIUS + 4.0;
        let mut best: Option<(usize, f32)> = None;
        for (index, stop) in stops.iter().enumerate() {
            let center = self.handle_center(Point::ZERO, stop.offset);
            let dx = pos.x - center.x;
            let dy = pos.y - center.y;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist <= hit_radius && best.is_none_or(|(_, d)| dist < d) {
                best = Some((index, dist));
            }
        }
        best.map(|(index, _)| index)
    }

    fn commit_stops(&mut self, next: Vec<GradientStop>, context: &mut EventContext<'_>) {
        let normalized = normalize_stops(next);
        if self.stops.set(normalized.clone()) {
            self.changed.emit(&normalized);
        }
        context.request_redraw();
    }

    fn select_user(&mut self, index: usize, context: &mut EventContext<'_>) {
        if self.selected.set(index) {
            self.stop_selected.emit(&index);
        }
        context.request_redraw();
    }

    fn move_stop(
        &mut self,
        index: usize,
        new_offset: f32,
        context: &mut EventContext<'_>,
    ) -> usize {
        let mut stops = self.stops.get();
        let Some(stop) = stops.get_mut(index) else {
            return index;
        };
        let color = stop.color;
        stop.offset = new_offset.clamp(0.0, 1.0);
        let target_offset = stop.offset;
        let normalized = normalize_stops(stops);
        // Track the moved stop after sorting.
        let new_index = normalized
            .iter()
            .position(|s| (s.offset - target_offset).abs() < 1e-5 && s.color == color)
            .unwrap_or(index.min(normalized.len().saturating_sub(1)));
        self.commit_stops(normalized, context);
        self.select_user(new_index, context);
        new_index
    }

    fn add_stop_at(&mut self, offset: f32, context: &mut EventContext<'_>) {
        let mut stops = self.stops.get();
        let color = sample_stops(&stops, offset);
        stops.push(GradientStop::new(offset, color));
        let normalized = normalize_stops(stops);
        let new_index = normalized
            .iter()
            .position(|s| (s.offset - offset.clamp(0.0, 1.0)).abs() < 1e-5)
            .unwrap_or(0);
        self.commit_stops(normalized, context);
        self.select_user(new_index, context);
    }

    fn remove_selected(&mut self, context: &mut EventContext<'_>) {
        let mut stops = self.stops.get();
        if stops.len() <= MIN_STOPS {
            return;
        }
        let idx = self.selected.get().min(stops.len() - 1);
        stops.remove(idx);
        let next_idx = idx.min(stops.len().saturating_sub(1));
        self.commit_stops(stops, context);
        self.select_user(next_idx, context);
    }
}

impl Default for GradientEditor {
    fn default() -> Self {
        Self::between(
            Color::rgba8(59, 130, 246, 255),
            Color::rgba8(168, 85, 247, 255),
        )
    }
}

impl Widget for GradientEditor {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.paint(&self.stops);
        properties.paint(&self.selected);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("gradient-editor")
    }

    fn layout(
        &mut self,
        _context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width().min(DEFAULT_WIDTH)
        } else {
            DEFAULT_WIDTH
        };
        let height = BAR_HEIGHT + HANDLE_GAP + HANDLE_ROW_HEIGHT;
        self.size = constraints.constrain(size(width, height));
        LayoutResult::new(self.size)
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
        let accent = style.accent_or(theme.accent());
        let radius = style.corner_radius_or(theme.corner_radius());
        let stops = self.stops.get();
        let bar = self.bar_rect(bounds.origin);

        let bar_corners = crate::glass::glass_corners(radius, theme);
        // Native gradient preview ramp.
        context.fill_rounded_gradient(bar, bar_corners, Gradient::linear(90.0, stops.clone()));
        let material = theme.glass_material();
        if material.is_glass() {
            let rim_spec = crate::glass::control_spec(material)
                .with_blur_radius(0.0)
                .with_tint_alpha(0.0);
            drawen_ui::paint_glass_surface_with_tint(
                context,
                bar,
                bar_corners,
                Color::TRANSPARENT,
                rim_spec,
                theme,
            );
        }
        context.stroke_rounded_rect(
            bar,
            bar_corners,
            if self.focused { 1.5 } else { 1.0 },
            if self.focused { accent } else { theme.border() },
        );

        // Stop handles along the lower track.
        let selected = self.selected.get();
        for (index, stop) in stops.iter().enumerate() {
            let center = self.handle_center(bounds.origin, stop.offset);
            let is_selected = index == selected;
            let handle_rect = Rect::new(
                Point::new(center.x - HANDLE_RADIUS, center.y - HANDLE_RADIUS),
                size(HANDLE_RADIUS * 2.0, HANDLE_RADIUS * 2.0),
            );
            // Tiny connector tick up to the bar.
            context.fill_rect(
                Rect::new(
                    Point::new(center.x - 0.75, bar.bottom()),
                    size(1.5, HANDLE_GAP),
                ),
                if is_selected { accent } else { theme.border() },
            );
            context.fill_rounded_rect(handle_rect, HANDLE_RADIUS, stop.color);
            context.stroke_rounded_rect(
                handle_rect,
                HANDLE_RADIUS,
                if is_selected { 2.0 } else { 1.2 },
                if is_selected {
                    accent
                } else {
                    theme.foreground().with_alpha(0.75)
                },
            );
        }
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                context.request_focus();
                if let Some(index) = self.hit_handle(pointer.position) {
                    self.select_user(index, context);
                    self.dragging = Some((pointer.pointer_id, index));
                    context.capture_pointer(pointer.pointer_id);
                    return EventStatus::Handled;
                }
                if self.bar_rect(Point::ZERO).contains(pointer.position) {
                    let offset = self.offset_at_x(pointer.position.x);
                    self.add_stop_at(offset, context);
                    return EventStatus::Handled;
                }
                EventStatus::Ignored
            }
            InputEvent::PointerMove(pointer) => {
                let Some((id, index)) = self.dragging else {
                    return EventStatus::Ignored;
                };
                if id != pointer.pointer_id {
                    return EventStatus::Ignored;
                }
                let offset = self.offset_at_x(pointer.position.x);
                let new_index = self.move_stop(index, offset, context);
                self.dragging = Some((id, new_index));
                EventStatus::Handled
            }
            InputEvent::PointerUp(pointer) | InputEvent::PointerCancel(pointer) => {
                if self
                    .dragging
                    .is_some_and(|(id, _)| id == pointer.pointer_id)
                {
                    self.dragging = None;
                    context.release_pointer(pointer.pointer_id);
                    return EventStatus::Handled;
                }
                EventStatus::Ignored
            }
            InputEvent::KeyDown(key) => {
                let step = if key.modifiers.contains(Modifiers::SHIFT) {
                    0.10
                } else {
                    0.02
                };
                let idx = self.selected.get();
                match key.key {
                    Key::Named(NamedKey::ArrowLeft) => {
                        if let Some(stop) = self.stops.get().get(idx) {
                            self.move_stop(idx, stop.offset - step, context);
                        }
                        EventStatus::Handled
                    }
                    Key::Named(NamedKey::ArrowRight) => {
                        if let Some(stop) = self.stops.get().get(idx) {
                            self.move_stop(idx, stop.offset + step, context);
                        }
                        EventStatus::Handled
                    }
                    Key::Named(NamedKey::Delete | NamedKey::Backspace) => {
                        self.remove_selected(context);
                        EventStatus::Handled
                    }
                    _ => EventStatus::Ignored,
                }
            }
            InputEvent::FocusChanged(focus) => {
                self.focused = focus.focused == Some(context.current_target());
                context.request_redraw();
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn accessibility(&self) -> Accessibility {
        let value = format!("{} stops", self.stops.get().len());
        let accessibility = Accessibility::new(AccessibilityRole::Slider)
            .with_value(value)
            .with_states(AccessibilityState::FOCUSABLE);
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility.with_label("Gradient editor"),
        }
    }
}

fn normalize_stops(mut stops: Vec<GradientStop>) -> Vec<GradientStop> {
    for stop in &mut stops {
        *stop = GradientStop::new(stop.offset, stop.color);
    }
    stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
    if stops.is_empty() {
        vec![
            GradientStop::new(0.0, Color::BLACK),
            GradientStop::new(1.0, Color::WHITE),
        ]
    } else if stops.len() == 1 {
        let only = stops[0].color;
        vec![GradientStop::new(0.0, only), GradientStop::new(1.0, only)]
    } else {
        stops
    }
}

fn sample_stops(stops: &[GradientStop], offset: f32) -> Color {
    let offset = offset.clamp(0.0, 1.0);
    let Some(first) = stops.first() else {
        return Color::WHITE;
    };
    if offset <= first.offset {
        return first.color;
    }
    for pair in stops.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if offset <= b.offset {
            let span = b.offset - a.offset;
            if span <= f32::EPSILON {
                return b.color;
            }
            let t = (offset - a.offset) / span;
            return a.color.mix_linear(b.color, t);
        }
    }
    stops.last().map_or(Color::WHITE, |last| last.color)
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0))
        .expect("gradient editor sizes are non-negative and finite")
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use drawen_core::{KeyCode, PointerButtons, PointerEvent};
    use drawen_ui::UiRuntime;

    use super::*;

    fn click(runtime: &mut UiRuntime, x: f32, y: f32) {
        let down = InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(x, y),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        });
        assert_eq!(runtime.dispatch_event(&down), EventStatus::Handled);
    }

    #[test]
    fn clicking_bar_adds_stop_and_delete_removes_it() {
        let editor = GradientEditor::between(Color::BLACK, Color::WHITE);
        let stops = editor.stops();
        let changes = Rc::new(RefCell::new(0_usize));
        let _sub = editor.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |_| *changes.borrow_mut() += 1
        });
        let mut runtime = UiRuntime::new(editor);
        runtime
            .layout(Constraints::loose(size(400.0, 120.0)))
            .expect("layout succeeds");

        // Click midpoint of the gradient bar to insert a third stop.
        click(&mut runtime, DEFAULT_WIDTH / 2.0, BAR_HEIGHT / 2.0);
        assert_eq!(stops.get().len(), 3);
        assert!(*changes.borrow() >= 1);

        // Deleting removes the selected stop down to the minimum of two.
        let del = InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(NamedKey::Delete),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        assert_eq!(runtime.dispatch_event(&del), EventStatus::Handled);
        assert_eq!(stops.get().len(), 2);
        // Deleting again keeps at least two stops.
        assert_eq!(runtime.dispatch_event(&del), EventStatus::Handled);
        assert_eq!(stops.get().len(), 2);
    }

    #[test]
    fn set_selected_color_updates_active_stop() {
        let mut editor = GradientEditor::between(Color::BLACK, Color::WHITE);
        editor.set_selected(1);
        let red = Color::rgba8(255, 0, 0, 255);
        editor.set_selected_color(red);
        assert_eq!(editor.selected_color(), Some(red));
        assert_eq!(editor.stops().get()[1].color, red);
    }
}
