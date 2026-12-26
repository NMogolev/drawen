//! A vertical list whose items can be reordered by drag-and-drop or keyboard.

use std::time::Duration;

use drawen_core::{
    Constraints, InputEvent, Key, Modifiers, NamedKey, Point, PointerButton, PointerId, Rect, Size,
};
use drawen_render::PaintContext;
use drawen_ui::{
    Accessibility, AccessibilityRole, AccessibilityState, ChildLayout, DssStyle, EventContext,
    EventPhase, EventStatus, LayoutContext, LayoutResult, Signal, StyleTarget, UiEnvironment,
    Widget,
};

const DRAG_THRESHOLD: f32 = 4.0;
const SHIFT_SPEED: f32 = 16.0;
const SETTLE_EPSILON: f32 = 0.25;

#[derive(Clone, Copy)]
struct DragState {
    pointer: PointerId,
    from: usize,
    target: usize,
    start_y: f32,
    current_y: f32,
    grab_offset_y: f32,
    active: bool,
}

/// A vertical list that lets users reorder its items by dragging them or using
/// `Alt+ArrowUp` / `Alt+ArrowDown`.
///
/// Direct runtime-owned children are the list items in display order. The
/// application owns the underlying data model: when the user finishes a drag
/// (or swaps with the keyboard), [`Self::reordered`] emits `(from, to)` so the
/// application can reorder its backing list and rebuild or reorder the children.
/// While dragging, neighboring items shift smoothly out of the way.
pub struct ReorderableList {
    gap: f32,
    item_heights: Vec<f32>,
    item_ys: Vec<f32>,
    display_offsets: Vec<f32>,
    target_offsets: Vec<f32>,
    drag: Option<DragState>,
    cursor: usize,
    focused: bool,
    animations_enabled: bool,
    reordered: Signal<(usize, usize)>,
    size: Size,
    label: Option<String>,
}

impl ReorderableList {
    /// Creates a reorderable list with no gap between items.
    #[must_use]
    pub fn new() -> Self {
        Self {
            gap: 0.0,
            item_heights: Vec::new(),
            item_ys: Vec::new(),
            display_offsets: Vec::new(),
            target_offsets: Vec::new(),
            drag: None,
            cursor: 0,
            focused: false,
            animations_enabled: true,
            reordered: Signal::new(),
            size: Size::ZERO,
            label: None,
        }
    }

    /// Sets the vertical gap between items.
    #[must_use]
    pub fn with_gap(mut self, gap: f32) -> Self {
        self.gap = gap.max(0.0);
        self
    }

    /// Sets an accessible label.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns the vertical gap between items.
    #[must_use]
    pub const fn gap(&self) -> f32 {
        self.gap
    }

    /// Returns a signal emitted with `(from, to)` when the user reorders an item.
    #[must_use]
    pub fn reordered(&self) -> Signal<(usize, usize)> {
        self.reordered.clone()
    }

    fn item_at(&self, y: f32) -> Option<usize> {
        for (index, (&top, &height)) in self.item_ys.iter().zip(&self.item_heights).enumerate() {
            if y >= top && y <= top + height {
                return Some(index);
            }
        }
        None
    }

    fn ensure_offset_buffers(&mut self, count: usize) {
        if self.display_offsets.len() != count {
            self.display_offsets.resize(count, 0.0);
            self.target_offsets.resize(count, 0.0);
        }
    }

    fn compute_target_slot(&self, from: usize, dragged_top: f32) -> usize {
        let count = self.item_heights.len();
        if count <= 1 {
            return 0;
        }
        let dragged_center = dragged_top + self.item_heights[from] / 2.0;
        let mut target = from;
        if dragged_center < self.item_ys[from] + self.item_heights[from] / 2.0 {
            for index in (0..from).rev() {
                let mid = self.item_ys[index] + self.item_heights[index] / 2.0;
                if dragged_center < mid {
                    target = index;
                } else {
                    break;
                }
            }
        } else {
            for index in (from + 1)..count {
                let mid = self.item_ys[index] + self.item_heights[index] / 2.0;
                if dragged_center > mid {
                    target = index;
                } else {
                    break;
                }
            }
        }
        target
    }

    fn update_target_offsets(&mut self) {
        let count = self.item_heights.len();
        self.ensure_offset_buffers(count);
        self.target_offsets.fill(0.0);
        let Some(drag) = self.drag else {
            return;
        };
        if !drag.active {
            return;
        }
        let shift = self.item_heights.get(drag.from).copied().unwrap_or(0.0) + self.gap;
        if drag.target > drag.from {
            let end = (drag.target.min(count.saturating_sub(1)) + 1).min(count);
            for offset in &mut self.target_offsets[(drag.from + 1)..end] {
                *offset = -shift;
            }
        } else if drag.target < drag.from {
            for offset in &mut self.target_offsets[drag.target..drag.from] {
                *offset = shift;
            }
        }
        if !self.animations_enabled {
            self.display_offsets.copy_from_slice(&self.target_offsets);
        }
    }

    fn clear_drag(&mut self) {
        self.drag = None;
        self.target_offsets.fill(0.0);
        self.display_offsets.fill(0.0);
    }

    fn handle_key(
        &mut self,
        context: &mut EventContext<'_>,
        key: &drawen_core::KeyEvent,
    ) -> EventStatus {
        let count = self.item_heights.len();
        if count == 0 {
            return EventStatus::Ignored;
        }
        let alt = key.modifiers.contains(Modifiers::ALT);
        match key.key {
            Key::Named(NamedKey::ArrowUp) => {
                if alt && self.cursor > 0 {
                    let from = self.cursor;
                    let to = from - 1;
                    self.cursor = to;
                    self.reordered.emit(&(from, to));
                    context.request_layout();
                } else {
                    self.cursor = self.cursor.saturating_sub(1);
                    context.request_redraw();
                }
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowDown) => {
                if alt && self.cursor + 1 < count {
                    let from = self.cursor;
                    let to = from + 1;
                    self.cursor = to;
                    self.reordered.emit(&(from, to));
                    context.request_layout();
                } else {
                    self.cursor = (self.cursor + 1).min(count - 1);
                    context.request_redraw();
                }
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }
}

impl Default for ReorderableList {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for ReorderableList {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("reorderable-list")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let count = context.child_count();
        self.animations_enabled = context.environment().animations_enabled();
        if count == 0 {
            self.item_heights.clear();
            self.item_ys.clear();
            self.display_offsets.clear();
            self.target_offsets.clear();
            self.size = constraints.constrain(Size::ZERO);
            return LayoutResult::with_children(self.size, Vec::new());
        }
        let gap = context.style().spacing_or(self.gap).max(0.0);
        let width = constraints.max().width();
        let child_constraints = Constraints::loose(size(width, f32::INFINITY));

        self.item_heights.clear();
        self.item_ys.clear();
        let mut measured = Vec::with_capacity(count);
        let mut y = 0.0_f32;
        let mut widest = 0.0_f32;
        for index in 0..count {
            let (id, layout) = context
                .layout_child(index, child_constraints)
                .expect("runtime child index is valid");
            let child_size = layout.size();
            self.item_ys.push(y);
            self.item_heights.push(child_size.height());
            widest = widest.max(child_size.width());
            measured.push(id);
            y += child_size.height() + gap;
        }
        let content_height = (y - gap).max(0.0);
        self.ensure_offset_buffers(count);
        self.update_target_offsets();

        let children = measured
            .into_iter()
            .enumerate()
            .map(|(index, id)| {
                let item_y = match self.drag {
                    Some(drag) if drag.active && drag.from == index => (drag.current_y
                        - drag.grab_offset_y)
                        .clamp(0.0, (content_height - self.item_heights[index]).max(0.0)),
                    _ => self.item_ys[index] + self.display_offsets[index],
                };
                ChildLayout::new(id, Point::new(0.0, item_y))
            })
            .collect();

        let content_width = if width.is_finite() { width } else { widest };
        self.size = constraints.constrain(size(content_width, content_height));
        LayoutResult::with_children(self.size, children)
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
        let Some(drag) = self.drag else {
            return;
        };
        if !drag.active || drag.target >= self.item_ys.len() {
            return;
        }
        let theme = environment.theme();
        let accent = style.accent_or(theme.accent());
        let slot_y = if drag.target > drag.from {
            self.item_ys[drag.target] + self.item_heights[drag.target]
                - self.item_heights[drag.from]
        } else {
            self.item_ys[drag.target]
        };
        let slot = Rect::new(
            Point::new(bounds.origin.x, bounds.origin.y + slot_y),
            size(bounds.size.width(), self.item_heights[drag.from]),
        );
        let radius = theme.corner_radius_sm();
        if !crate::glass::try_paint_glass_control(
            context,
            slot,
            radius,
            accent.with_alpha(0.08),
            theme,
        ) {
            context.fill_rounded_rect(slot, radius, accent.with_alpha(0.08));
        }
        context.stroke_rounded_rect(
            slot,
            crate::glass::glass_corners(radius, theme),
            1.5,
            accent.with_alpha(0.55),
        );
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                let Some(index) = self.item_at(pointer.position.y) else {
                    return EventStatus::Ignored;
                };
                context.request_focus();
                self.cursor = index;
                self.drag = Some(DragState {
                    pointer: pointer.pointer_id,
                    from: index,
                    target: index,
                    start_y: pointer.position.y,
                    current_y: pointer.position.y,
                    grab_offset_y: pointer.position.y - self.item_ys[index],
                    active: false,
                });
                context.capture_pointer(pointer.pointer_id);
                EventStatus::Handled
            }
            InputEvent::PointerMove(pointer) => {
                let Some(mut drag) = self.drag else {
                    return EventStatus::Ignored;
                };
                if drag.pointer != pointer.pointer_id {
                    return EventStatus::Ignored;
                }
                drag.current_y = pointer.position.y;
                if !drag.active && (drag.current_y - drag.start_y).abs() >= DRAG_THRESHOLD {
                    drag.active = true;
                }
                if drag.active {
                    let dragged_top = drag.current_y - drag.grab_offset_y;
                    drag.target = self.compute_target_slot(drag.from, dragged_top);
                    self.drag = Some(drag);
                    self.update_target_offsets();
                    context.request_layout();
                } else {
                    self.drag = Some(drag);
                }
                EventStatus::Handled
            }
            InputEvent::PointerUp(pointer) if pointer.button == Some(PointerButton::Primary) => {
                let Some(drag) = self.drag else {
                    return EventStatus::Ignored;
                };
                if drag.pointer != pointer.pointer_id {
                    return EventStatus::Ignored;
                }
                context.release_pointer(pointer.pointer_id);
                self.clear_drag();
                if drag.active && drag.from != drag.target {
                    self.cursor = drag.target;
                    self.reordered.emit(&(drag.from, drag.target));
                }
                context.request_layout();
                EventStatus::Handled
            }
            InputEvent::PointerCancel(pointer) => {
                if self
                    .drag
                    .is_some_and(|drag| drag.pointer == pointer.pointer_id)
                {
                    context.release_pointer(pointer.pointer_id);
                    self.clear_drag();
                    context.request_layout();
                    return EventStatus::Handled;
                }
                EventStatus::Ignored
            }
            InputEvent::KeyDown(key) => self.handle_key(context, key),
            InputEvent::FocusChanged(focus) => {
                self.focused = focus.focused == Some(context.current_target());
                context.request_redraw();
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn advance_animation(&mut self, delta: Duration, settle: bool) -> bool {
        let mut changed = false;
        let factor = if settle || !self.animations_enabled {
            1.0
        } else {
            (delta.as_secs_f32() * SHIFT_SPEED).min(1.0)
        };
        for (display, &target) in self
            .display_offsets
            .iter_mut()
            .zip(self.target_offsets.iter())
        {
            let diff = target - *display;
            if diff.abs() <= SETTLE_EPSILON {
                if (*display - target).abs() > f32::EPSILON {
                    *display = target;
                    changed = true;
                }
            } else {
                *display += diff * factor;
                changed = true;
            }
        }
        changed
    }

    fn is_animating(&self) -> bool {
        self.display_offsets
            .iter()
            .zip(self.target_offsets.iter())
            .any(|(display, target)| (target - display).abs() > SETTLE_EPSILON)
    }

    fn accepts_focus(&self) -> bool {
        !self.item_heights.is_empty()
    }

    fn accessibility(&self) -> Accessibility {
        let accessibility = Accessibility::new(AccessibilityRole::List)
            .with_value(format!("{} items", self.item_heights.len()))
            .with_states(AccessibilityState::FOCUSABLE);
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility.with_label("Reorderable list"),
        }
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0))
        .expect("reorderable list sizes are non-negative and finite")
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use drawen_core::{KeyCode, PointerButtons, PointerEvent, WidgetId};
    use drawen_ui::UiRuntime;

    use super::*;
    use crate::SizedBox;

    fn pointer(
        kind: fn(PointerEvent) -> InputEvent,
        y: f32,
        buttons: PointerButtons,
    ) -> InputEvent {
        kind(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(50.0, y),
            button: Some(PointerButton::Primary),
            buttons,
            modifiers: Modifiers::NONE,
            pointer_type: drawen_core::PointerType::Mouse,
            pressure: 0.0,
            click_count: 1,
        })
    }

    type EventLog = Rc<RefCell<Vec<(usize, usize)>>>;

    fn mounted(
        count: usize,
        gap: f32,
    ) -> (UiRuntime, Vec<WidgetId>, EventLog, drawen_ui::Subscription) {
        let list = ReorderableList::new().with_gap(gap);
        let events = Rc::new(RefCell::new(Vec::new()));
        let sub = list.reordered().subscribe({
            let events = Rc::clone(&events);
            move |pair| events.borrow_mut().push(*pair)
        });
        let mut runtime = UiRuntime::new(list);
        runtime.environment_mut().set_animations_enabled(false);
        let root = runtime.root();
        let mut ids = Vec::new();
        for _ in 0..count {
            ids.push(
                runtime
                    .append_child(root, SizedBox::new(Some(200.0), Some(40.0)))
                    .expect("list exists"),
            );
        }
        runtime
            .layout(Constraints::loose(size(200.0, 400.0)))
            .expect("layout succeeds");
        (runtime, ids, events, sub)
    }

    #[test]
    fn dragging_an_item_shifts_neighbors_and_emits_reordered() {
        let (mut runtime, ids, events, _sub) = mounted(3, 8.0);
        // Row 0: y=0..40, Row 1: y=48..88, Row 2: y=96..136.
        assert_eq!(runtime.bounds(ids[1]).unwrap().origin.y, 48.0);

        // Grab item 0 at y=20 and drag it down past item 2's midpoint (y=124).
        assert_eq!(
            runtime.dispatch_event(&pointer(
                InputEvent::PointerDown,
                20.0,
                PointerButtons::PRIMARY
            )),
            EventStatus::Handled
        );
        assert_eq!(
            runtime.dispatch_event(&pointer(
                InputEvent::PointerMove,
                124.0,
                PointerButtons::PRIMARY
            )),
            EventStatus::Handled
        );
        runtime
            .layout(Constraints::loose(size(200.0, 400.0)))
            .expect("layout succeeds");
        // Neighbors shift up by 48px (height 40 + gap 8).
        assert_eq!(runtime.bounds(ids[1]).unwrap().origin.y, 0.0);
        assert_eq!(runtime.bounds(ids[2]).unwrap().origin.y, 48.0);

        assert_eq!(
            runtime.dispatch_event(&pointer(InputEvent::PointerUp, 124.0, PointerButtons::NONE)),
            EventStatus::Handled
        );
        assert_eq!(*events.borrow(), vec![(0, 2)]);
    }

    #[test]
    fn alt_arrow_keys_reorder_items() {
        let (mut runtime, _ids, events, _sub) = mounted(3, 0.0);
        runtime
            .focus_widget(runtime.root())
            .expect("list accepts focus");
        let alt_down = InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(NamedKey::ArrowDown),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::ALT,
        });
        assert_eq!(runtime.dispatch_event(&alt_down), EventStatus::Handled);
        assert_eq!(*events.borrow(), vec![(0, 1)]);
    }
}
