use drawen_core::{
    Constraints, InputEvent, Key, KeyEvent, NamedKey, Point, PointerButton, PointerEvent, Rect,
    Size, WheelDelta, WheelEvent,
};
use drawen_render::PaintContext;
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, ChildLayout, EventContext, EventPhase, EventStatus, LayoutContext,
    LayoutResult, Property, PropertyRegistration, Scrollbar, ScrollbarAxis, ScrollbarGeometry,
    ScrollbarMetrics, ScrollbarPress, StyleTarget, UiEnvironment, Widget,
};

/// A clipped, vertically scrolling list that lays out only the visible rows.
///
/// Direct runtime-owned children are list rows in display order. Every row has
/// the fixed `item_extent` supplied at construction. One additional row before
/// and after the viewport is retained as overscan, avoiding visual gaps while
/// scrolling. Applications can retain as many rows as they need; off-screen
/// rows are not measured, painted, hit-tested, or included in focus traversal.
///
/// The scroll offset is a [`Property`]: bind application state to it with
/// `runtime.bind_layout(&list.offset(), &state.offset)`. The offset changes which
/// rows are visible and their positions, so use `bind_layout`. The stored value is
/// kept non-negative; the upper bound depends on the row count and viewport and is
/// applied on the next layout. Read the scalar with `list.offset().get()`.
///
/// When the rows overflow, an overlay scrollbar appears along the trailing
/// edge: drag its thumb to scroll or click the track to page by a viewport.
/// An overflowing list is also a focus stop: arrow keys step by one row,
/// Page Up/Page Down step by a viewport, and Home/End jump to the edges.
pub struct ListView {
    item_extent: f32,
    offset: Property<f32>,
    size: Size,
    viewport: f32,
    content: f32,
    bar: Scrollbar,
    bar_metrics: Option<ScrollbarMetrics>,
}

impl ListView {
    /// Creates a vertical list whose rows are `item_extent` logical pixels tall.
    ///
    /// # Panics
    ///
    /// Panics when `item_extent` is not finite and positive.
    #[must_use]
    pub fn new(item_extent: f32) -> Self {
        assert!(
            item_extent.is_finite() && item_extent > 0.0,
            "list row extent must be finite and positive"
        );
        Self {
            item_extent,
            offset: Property::normalized(0.0, normalize_offset),
            size: Size::ZERO,
            viewport: 0.0,
            content: 0.0,
            bar: Scrollbar::new(),
            bar_metrics: None,
        }
    }

    /// Returns the fixed height assigned to each row in logical pixels.
    #[must_use]
    pub const fn item_extent(&self) -> f32 {
        self.item_extent
    }

    /// Returns the scroll offset property shared with this list.
    ///
    /// The stored value is non-negative; the upper bound depends on the row count
    /// and viewport and is applied on the next layout. Bind state with
    /// `runtime.bind_layout(&list.offset(), &state.offset)` and read the scalar
    /// with `list.offset().get()`. The property's `changed` signal fires on every
    /// write, including wheel scrolling.
    pub fn offset(&self) -> Property<f32> {
        self.offset.clone()
    }

    /// Sets the vertical scroll offset, clamping it to the known content bounds.
    ///
    /// Emits `offset().changed()` when the clamped offset differs. The upper bound
    /// is re-applied on the next layout once the row count is measured.
    pub fn set_offset(&mut self, offset: f32) {
        let clamped = offset.clamp(0.0, self.max_offset());
        self.offset.set(clamped);
    }

    fn max_offset(&self) -> f32 {
        (self.content - self.viewport).max(0.0)
    }

    /// Applies a user scroll, requesting layout only on a real change.
    /// Returns whether the offset moved.
    fn scroll_user(&mut self, offset: f32, context: &mut EventContext<'_>) -> bool {
        let old = self.offset.get();
        self.set_offset(offset);
        if (self.offset.get() - old).abs() > f32::EPSILON {
            context.request_layout();
            true
        } else {
            false
        }
    }

    /// Arrow auto-repeat keeps scrolling; Home and End are absolute jumps,
    /// so they ignore repeat. Arrows step by one row, paging by a viewport.
    fn handle_key(&mut self, key: &KeyEvent, context: &mut EventContext<'_>) -> EventStatus {
        let step = match &key.key {
            Key::Named(NamedKey::ArrowUp) => -self.item_extent,
            Key::Named(NamedKey::ArrowDown) => self.item_extent,
            Key::Named(NamedKey::PageUp) => -self.viewport,
            Key::Named(NamedKey::PageDown) => self.viewport,
            Key::Named(NamedKey::Home) if !key.repeat => {
                return Self::finish_key_scroll(self.scroll_user(0.0, context), context);
            }
            Key::Named(NamedKey::End) if !key.repeat => {
                return Self::finish_key_scroll(
                    self.scroll_user(self.max_offset(), context),
                    context,
                );
            }
            _ => return EventStatus::Ignored,
        };
        let moved = self.scroll_user(self.offset.get() + step, context);
        Self::finish_key_scroll(moved, context)
    }

    /// Consumes a key scroll only when the offset moved, so a list at its
    /// bound lets an ancestor scroll container take over.
    fn finish_key_scroll(moved: bool, context: &mut EventContext<'_>) -> EventStatus {
        if moved {
            context.stop_propagation();
            EventStatus::Handled
        } else {
            EventStatus::Ignored
        }
    }

    fn handle_wheel(&mut self, wheel: &WheelEvent, context: &mut EventContext<'_>) -> EventStatus {
        let delta = match wheel.delta {
            WheelDelta::Pixels(delta) => delta.y,
            WheelDelta::Lines(delta) => delta.y * 40.0,
        };
        let old = self.offset.get();
        self.set_offset(old - delta);
        if (self.offset.get() - old).abs() <= f32::EPSILON {
            return EventStatus::Ignored;
        }
        context.request_layout();
        // Consumed the scroll; do not also scroll an ancestor container.
        context.stop_propagation();
        EventStatus::Handled
    }

    /// The shared scrollbar geometry along the trailing edge, in local
    /// coordinates, present only while the rows overflow.
    fn bar_geometry(&self) -> Option<ScrollbarGeometry> {
        ScrollbarGeometry::new(
            Rect::new(Point::ZERO, self.size),
            ScrollbarAxis::Vertical,
            self.bar_metrics?,
            self.offset.get(),
            self.max_offset(),
            self.viewport,
            self.content,
        )
    }

    /// Grabs the scrollbar in the capture phase, before a row underneath can
    /// consume the press; everything else passes through.
    fn handle_capture(
        &mut self,
        context: &mut EventContext<'_>,
        event: &InputEvent,
    ) -> EventStatus {
        if let InputEvent::PointerDown(pointer) = event
            && let Some(geometry) = self.bar_geometry()
            && let Some(press) = self.bar.press(
                pointer,
                &geometry,
                ScrollbarAxis::Vertical,
                self.max_offset(),
            )
        {
            context.request_focus();
            match press {
                ScrollbarPress::Grab => {
                    context.capture_pointer(pointer.pointer_id);
                }
                ScrollbarPress::Track { direction, .. } => {
                    // A track click pages toward the click; the drag armed
                    // by the press is dropped because paging does not grab.
                    self.bar.cancel();
                    self.scroll_user(self.offset.get() + direction * self.viewport, context);
                }
            }
            context.stop_propagation();
            return EventStatus::Handled;
        }
        EventStatus::Ignored
    }

    /// Moves the offset with a captured thumb drag.
    fn drag_bar(&mut self, pointer: &PointerEvent, context: &mut EventContext<'_>) {
        if !pointer.buttons.contains_button(PointerButton::Primary) {
            self.bar.release(pointer.pointer_id);
            context.release_pointer(pointer.pointer_id);
            context.request_redraw();
            return;
        }
        let Some(geometry) = self.bar_geometry() else {
            return;
        };
        if let Some(offset) = self.bar.drag_offset(
            pointer,
            &geometry,
            ScrollbarAxis::Vertical,
            self.max_offset(),
        ) {
            self.scroll_user(offset, context);
        }
    }
}

/// Keeps a scroll offset finite and non-negative; the dynamic upper bound is
/// applied at layout once the content and viewport are measured.
fn normalize_offset(offset: f32) -> f32 {
    if offset.is_finite() {
        offset.max(0.0)
    } else {
        0.0
    }
}

impl Widget for ListView {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.offset);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("list-view")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        self.bar_metrics = Some(ScrollbarMetrics::from_theme(context.environment().theme()));
        let max = constraints.max();
        let viewport = constraints.constrain(size(
            if max.width().is_finite() {
                max.width()
            } else {
                constraints.min().width()
            },
            if max.height().is_finite() {
                max.height()
            } else {
                constraints.min().height()
            },
        ));
        self.size = viewport;
        self.viewport = viewport.height();
        self.content = offset_for(context.child_count(), self.item_extent);
        self.set_offset(self.offset.get());
        let offset = self.offset.get();

        let first_visible = row_index(offset / self.item_extent);
        let last_visible = row_index((offset + self.viewport) / self.item_extent);
        let first = first_visible.saturating_sub(1);
        let last = last_visible.saturating_add(1).min(context.child_count());
        let row_constraints = Constraints::tight(size(viewport.width(), self.item_extent))
            .expect("list row dimensions are finite");
        let mut children = Vec::with_capacity(last.saturating_sub(first));
        for index in first..last {
            let (id, _) = context
                .layout_child(index, row_constraints)
                .expect("runtime child index is valid");
            children.push(ChildLayout::new(
                id,
                Point::new(0.0, offset_for(index, self.item_extent) - offset),
            ));
        }
        LayoutResult::with_children(viewport, children)
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() == EventPhase::Capture {
            return self.handle_capture(context, event);
        }
        match event {
            InputEvent::PointerMove(pointer) => {
                if self.bar.dragging_pointer() == Some(pointer.pointer_id) {
                    self.drag_bar(pointer, context);
                    return EventStatus::Handled;
                }
                if self
                    .bar
                    .update_hover(Some(pointer.position), self.bar_geometry().as_ref())
                {
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::PointerLeave(_) => {
                if self.bar.update_hover(None, None) {
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::PointerUp(pointer) | InputEvent::PointerCancel(pointer)
                if self.bar.dragging_pointer() == Some(pointer.pointer_id) =>
            {
                self.bar.release(pointer.pointer_id);
                context.release_pointer(pointer.pointer_id);
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::Wheel(wheel) => self.handle_wheel(wheel, context),
            InputEvent::KeyDown(key) => self.handle_key(key, context),
            _ => EventStatus::Ignored,
        }
    }

    fn paint_above_children(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
    ) {
        if let Some(geometry) = self.bar_geometry() {
            self.bar
                .paint(context, bounds.origin, &geometry, environment.theme());
        }
    }

    fn clips_children(&self) -> bool {
        true
    }

    fn accepts_focus(&self) -> bool {
        // Only an overflowing list is a tab stop; the runtime re-queries this
        // after every layout, so the answer follows the measured content.
        self.max_offset() > 0.0
    }

    fn accessibility(&self) -> Accessibility {
        let mut accessibility =
            Accessibility::new(AccessibilityRole::List).with_actions(AccessibilityActions::SCROLL);
        if self.max_offset() > 0.0 {
            accessibility = accessibility
                .with_numeric_value(
                    f64::from(self.offset.get()),
                    0.0,
                    f64::from(self.max_offset()),
                )
                .with_states(AccessibilityState::FOCUSABLE)
                .with_actions(
                    AccessibilityActions::FOCUS
                        | AccessibilityActions::INCREMENT
                        | AccessibilityActions::DECREMENT
                        | AccessibilityActions::SET_VALUE,
                );
        }
        accessibility
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        match action {
            AccessibilityAction::ScrollBy(delta) => {
                let old = self.offset.get();
                self.set_offset(old + delta.y);
                (self.offset.get() - old).abs() > f32::EPSILON
            }
            AccessibilityAction::Increment if self.max_offset() > 0.0 => {
                self.set_offset(self.offset.get() + self.item_extent);
                true
            }
            AccessibilityAction::Decrement if self.max_offset() > 0.0 => {
                self.set_offset(self.offset.get() - self.item_extent);
                true
            }
            AccessibilityAction::SetValue(value) if self.max_offset() > 0.0 => {
                let Ok(offset) = value.parse::<f32>() else {
                    return false;
                };
                self.set_offset(offset);
                true
            }
            _ => false,
        }
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("list layout sizes are non-negative and not NaN")
}

#[allow(clippy::cast_precision_loss)]
fn offset_for(index: usize, item_extent: f32) -> f32 {
    // Coordinates use f32 throughout the layout contract. At magnitudes where
    // an index cannot be represented exactly, individual logical pixels are
    // likewise no longer distinguishable, so this is the appropriate boundary.
    index as f32 * item_extent
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn row_index(offset: f32) -> usize {
    // Scroll offsets are always finite and non-negative after `set_offset`.
    offset as usize
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use drawen_core::{
        KeyCode, Modifiers, PointerButton, PointerButtons, PointerEvent, PointerId, WheelEvent,
    };
    use drawen_render::{DisplayCommand, DisplayList, PaintContext};
    use drawen_ui::UiRuntime;

    use super::*;

    struct Row {
        index: usize,
        layouts: Rc<Cell<usize>>,
        targets: Rc<std::cell::RefCell<Vec<usize>>>,
    }

    impl Widget for Row {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            self.layouts.set(self.layouts.get() + 1);
            LayoutResult::new(constraints.constrain(Size::ZERO))
        }

        fn handle_event(
            &mut self,
            context: &mut EventContext<'_>,
            event: &InputEvent,
        ) -> EventStatus {
            if context.phase() == EventPhase::Target && matches!(event, InputEvent::PointerDown(_))
            {
                self.targets.borrow_mut().push(self.index);
                EventStatus::Handled
            } else {
                EventStatus::Ignored
            }
        }
    }

    #[test]
    fn virtualizes_rows_and_relayouts_after_scrolling() {
        let layouts = Rc::new(Cell::new(0));
        let targets = Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::new(ListView::new(10.0));
        let list = runtime.root();
        for index in 0..10 {
            runtime
                .append_child(
                    list,
                    Row {
                        index,
                        layouts: Rc::clone(&layouts),
                        targets: Rc::clone(&targets),
                    },
                )
                .expect("list exists");
        }
        let viewport = Constraints::tight(size(100.0, 20.0)).expect("viewport is finite");
        runtime.layout(viewport).expect("initial layout succeeds");
        assert_eq!(layouts.get(), 3);

        let wheel = InputEvent::Wheel(WheelEvent {
            position: Point::new(5.0, 5.0),
            delta: WheelDelta::Pixels(Point::new(0.0, -20.0)),
            modifiers: Modifiers::NONE,
        });
        assert_eq!(runtime.dispatch_event(&wheel), EventStatus::Handled);
        assert!(runtime.last_layout().is_none());

        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("deferred layout and paint succeed");
        assert_eq!(layouts.get(), 7);

        let down = InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(5.0, 5.0),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        });
        assert_eq!(runtime.dispatch_event(&down), EventStatus::Handled);
        assert_eq!(*targets.borrow(), vec![2]);
    }

    fn append_rows(
        runtime: &mut UiRuntime,
        layouts: &Rc<Cell<usize>>,
        targets: &Rc<std::cell::RefCell<Vec<usize>>>,
    ) {
        let root = runtime.root();
        for index in 0..10 {
            runtime
                .append_child(
                    root,
                    Row {
                        index,
                        layouts: Rc::clone(layouts),
                        targets: Rc::clone(targets),
                    },
                )
                .expect("list exists");
        }
    }

    #[test]
    fn bound_offset_is_clamped_to_the_content_bounds() {
        let state = Property::new(0.0_f32);
        let list = ListView::new(10.0);
        let offset = list.offset();
        let layouts = Rc::new(Cell::new(0));
        let targets = Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::new(list);
        append_rows(&mut runtime, &layouts, &targets);
        let _binding = runtime.bind_layout(&offset, &state);
        let viewport = Constraints::tight(size(100.0, 20.0)).expect("viewport is finite");
        runtime.layout(viewport).expect("initial layout succeeds");

        // content = 10 rows * 10 = 100, viewport 20, so the upper bound is 80.
        state.set(500.0);
        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint after a bound offset change succeeds");
        assert!((offset.get() - 80.0).abs() <= f32::EPSILON);

        // Negative writes normalize to zero even before the next layout.
        state.set(-5.0);
        assert!(offset.get().abs() <= f32::EPSILON);
    }

    #[test]
    fn wheel_scrolling_emits_the_offset_property() {
        let list = ListView::new(10.0);
        let offset = list.offset();
        let changes = Rc::new(std::cell::RefCell::new(Vec::new()));
        let _subscription = offset.subscribe({
            let changes = Rc::clone(&changes);
            move |value| changes.borrow_mut().push(*value)
        });
        let layouts = Rc::new(Cell::new(0));
        let targets = Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::new(list);
        append_rows(&mut runtime, &layouts, &targets);
        let viewport = Constraints::tight(size(100.0, 20.0)).expect("viewport is finite");
        runtime.layout(viewport).expect("layout succeeds");

        let wheel = InputEvent::Wheel(WheelEvent {
            position: Point::new(5.0, 5.0),
            delta: WheelDelta::Pixels(Point::new(0.0, -20.0)),
            modifiers: Modifiers::NONE,
        });
        assert_eq!(runtime.dispatch_event(&wheel), EventStatus::Handled);
        assert!((offset.get() - 20.0).abs() <= f32::EPSILON);
        assert_eq!(changes.borrow().len(), 1);
    }

    fn pointer_event(kind: fn(PointerEvent) -> InputEvent, x: f32, y: f32) -> InputEvent {
        kind(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(x, y),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    /// A list of 30 rows of 10px in a 100x100 viewport: content 300, max
    /// offset 200, track y 2..98, thumb 32px tall at y 2..34 when unscrolled.
    fn bar_runtime() -> (UiRuntime, Property<f32>, Rc<std::cell::RefCell<Vec<usize>>>) {
        let list = ListView::new(10.0);
        let offset = list.offset();
        let layouts = Rc::new(Cell::new(0));
        let targets = Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::new(list);
        for index in 0..30 {
            runtime
                .append_child(
                    runtime.root(),
                    Row {
                        index,
                        layouts: Rc::clone(&layouts),
                        targets: Rc::clone(&targets),
                    },
                )
                .expect("list exists");
        }
        let viewport = Constraints::tight(size(100.0, 100.0)).expect("viewport is finite");
        runtime.layout(viewport).expect("layout succeeds");
        (runtime, offset, targets)
    }

    fn relayout(runtime: &mut UiRuntime) {
        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("deferred layout and paint succeed");
    }

    #[test]
    fn scrollbar_thumb_drag_scrolls_and_shields_the_rows() {
        let (mut runtime, offset, targets) = bar_runtime();

        // Press the thumb (strip x 92..100, thumb y 2..34 at offset zero).
        assert!(
            runtime
                .dispatch_event(&pointer_event(InputEvent::PointerDown, 95.0, 10.0))
                .is_handled()
        );
        assert!(
            targets.borrow().is_empty(),
            "the bar press must not reach a row"
        );
        // Drag so the thumb origin moves from 2 to 58: 56/64 of the travel.
        assert!(
            runtime
                .dispatch_event(&pointer_event(InputEvent::PointerMove, 95.0, 66.0))
                .is_handled()
        );
        assert!((offset.get() - 175.0).abs() <= f32::EPSILON);
        assert!(
            runtime
                .dispatch_event(&pointer_event(InputEvent::PointerUp, 95.0, 66.0))
                .is_handled()
        );

        // A press outside the bar still reaches the rows.
        relayout(&mut runtime);
        assert!(
            runtime
                .dispatch_event(&pointer_event(InputEvent::PointerDown, 10.0, 15.0))
                .is_handled()
        );
        assert_eq!(*targets.borrow(), vec![19]);
    }

    #[test]
    fn track_click_pages_toward_the_click() {
        let (mut runtime, offset, targets) = bar_runtime();

        // Click below the thumb: page down by a viewport.
        assert!(
            runtime
                .dispatch_event(&pointer_event(InputEvent::PointerDown, 95.0, 90.0))
                .is_handled()
        );
        assert!((offset.get() - 100.0).abs() <= f32::EPSILON);
        assert!(targets.borrow().is_empty());
        // Click above the moved thumb (now y 34..66): page back up.
        relayout(&mut runtime);
        assert!(
            runtime
                .dispatch_event(&pointer_event(InputEvent::PointerDown, 95.0, 5.0))
                .is_handled()
        );
        assert!(offset.get().abs() <= f32::EPSILON);
    }

    #[test]
    fn scrollbar_paints_only_when_the_rows_overflow() {
        let (mut runtime, _, _) = bar_runtime();
        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");
        let bars = display_list
            .commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::FillRoundedRect { .. }))
            .count();
        assert_eq!(bars, 2, "the track and the thumb are painted");

        // Ten rows fit the 100px viewport exactly: no overflow, no bar.
        let layouts = Rc::new(Cell::new(0));
        let targets = Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::new(ListView::new(10.0));
        append_rows(&mut runtime, &layouts, &targets);
        let viewport = Constraints::tight(size(100.0, 100.0)).expect("viewport is finite");
        runtime.layout(viewport).expect("layout succeeds");
        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");
        assert!(
            !display_list
                .commands()
                .iter()
                .any(|command| matches!(command, DisplayCommand::FillRoundedRect { .. }))
        );
    }

    fn key(named: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(named),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    fn repeat_key(named: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(named),
            code: KeyCode::Unidentified,
            repeat: true,
            modifiers: Modifiers::NONE,
        })
    }

    #[test]
    fn keyboard_scrolls_by_row_and_page_and_honors_repeat() {
        let (mut runtime, offset, _) = bar_runtime();
        runtime
            .focus_widget(runtime.root())
            .expect("focus call succeeds");

        // Arrows step by one row; auto-repeat keeps scrolling.
        assert!(
            runtime
                .dispatch_event(&key(NamedKey::ArrowDown))
                .is_handled()
        );
        assert!((offset.get() - 10.0).abs() <= f32::EPSILON);
        assert!(
            runtime
                .dispatch_event(&repeat_key(NamedKey::ArrowDown))
                .is_handled()
        );
        assert!((offset.get() - 20.0).abs() <= f32::EPSILON);
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowUp));
        assert!((offset.get() - 10.0).abs() <= f32::EPSILON);
        // Page keys step by a viewport.
        let _ = runtime.dispatch_event(&key(NamedKey::PageDown));
        assert!((offset.get() - 110.0).abs() <= f32::EPSILON);
        let _ = runtime.dispatch_event(&key(NamedKey::PageUp));
        assert!((offset.get() - 10.0).abs() <= f32::EPSILON);
        let _ = runtime.dispatch_event(&key(NamedKey::Home));
        assert!(offset.get().abs() <= f32::EPSILON);
        let _ = runtime.dispatch_event(&key(NamedKey::End));
        assert!((offset.get() - 200.0).abs() <= f32::EPSILON);
        // At the bound the key is left for an ancestor container.
        assert!(
            !runtime
                .dispatch_event(&key(NamedKey::ArrowDown))
                .is_handled()
        );
        // Home and End are absolute jumps, so repeat is ignored.
        assert!(
            !runtime
                .dispatch_event(&repeat_key(NamedKey::End))
                .is_handled()
        );
        // Keys across the axis do not scroll a vertical list.
        assert!(
            !runtime
                .dispatch_event(&key(NamedKey::ArrowRight))
                .is_handled()
        );
    }

    #[test]
    fn only_an_overflowing_list_accepts_focus() {
        let layouts = Rc::new(Cell::new(0));
        let targets = Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut runtime = UiRuntime::new(ListView::new(10.0));
        append_rows(&mut runtime, &layouts, &targets);
        let viewport = Constraints::tight(size(100.0, 100.0)).expect("viewport is finite");
        runtime.layout(viewport).expect("layout succeeds");
        let _ = runtime.focus_widget(runtime.root());
        assert_eq!(runtime.focused_widget(), None);

        // Rows past the viewport make the list a tab stop.
        let (mut runtime, _, _) = bar_runtime();
        let _ = runtime.focus_widget(runtime.root());
        assert_eq!(runtime.focused_widget(), Some(runtime.root()));
    }
}
