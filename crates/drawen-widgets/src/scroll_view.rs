use std::time::Duration;

use drawen_core::{
    Constraints, InputEvent, Key, KeyEvent, NamedKey, Point, PointerButton, PointerEvent,
    PointerId, Rect, Size, WheelDelta, WheelEvent,
};
use drawen_render::PaintContext;
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, ChildLayout, EventContext, EventPhase, EventStatus, LayoutContext,
    LayoutResult, Property, PropertyRegistration, StyleTarget, UiEnvironment, Widget,
};

/// Time constant of the exponential approach to the wheel target: the offset
/// covers about 63% of the remaining distance per 120 ms.
const SCROLL_TAU: Duration = Duration::from_millis(120);
/// Remaining distance below which the offset snaps to the target, so the
/// glide settles exactly instead of asymptotically.
const SCROLL_SNAP: f32 = 0.5;
/// Overlay scrollbar thickness and its inset from the viewport edge.
const SCROLLBAR_THICKNESS: f32 = 6.0;
const SCROLLBAR_INSET: f32 = 2.0;
/// Shortest thumb, so a very long content's scrollbar stays grabbable.
const MIN_THUMB_LENGTH: f32 = 24.0;
/// Keyboard arrow step, matching one wheel line notch.
const KEYBOARD_STEP: f32 = 40.0;

/// Scroll direction supported by [`ScrollView`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ScrollAxis {
    /// Scroll horizontally.
    Horizontal,
    /// Scroll vertically.
    #[default]
    Vertical,
}

/// A clipped single-child viewport scrollable with the wheel, keyboard, and
/// an overlay scrollbar.
///
/// The scroll offset is a [`Property`]: bind application state to it with
/// `runtime.bind_layout(&view.offset(), &state.offset)`. The offset changes the
/// child's position, so use `bind_layout`. The stored value is kept non-negative;
/// the upper bound depends on the measured content and viewport and is applied on
/// the next layout. Read the scalar with `view.offset().get()`.
///
/// When the content overflows, the view becomes a focus stop: arrow keys along
/// its axis step by one wheel notch, Page Up/Page Down step by a viewport, and
/// Home/End jump to the edges. A scrollbar appears along the trailing edge;
/// drag its thumb to scroll or click the track to page. The wheel honors the
/// cross-axis delta when the primary axis reports none, so a horizontal view
/// also scrolls with a plain vertical wheel.
///
/// Wheel scrolling is direct by default. [`Self::with_smooth_scrolling`] opts
/// into a glide: the wheel retargets an exponential approach (time constant
/// 120 ms, snapping within half a pixel) that writes the offset property each
/// frame, so bindings and `changed` subscriptions follow the motion. A
/// programmatic [`Self::set_offset`] or a bound write jumps immediately and
/// retargets the glide; reduced motion
/// (`UiEnvironment::set_animations_enabled(false)`) scrolls directly. A settled
/// view schedules no frames.
pub struct ScrollView {
    axis: ScrollAxis,
    offset: Property<f32>,
    size: Size,
    viewport: f32,
    content: f32,
    smooth: bool,
    target: f32,
    last_written: f32,
    reduced_motion: bool,
    bar_hover: bool,
    bar_drag: Option<PointerId>,
    bar_grab: f32,
}

impl ScrollView {
    /// Creates a scroll view along `axis`.
    #[must_use]
    pub fn new(axis: ScrollAxis) -> Self {
        Self {
            axis,
            offset: Property::normalized(0.0, normalize_offset),
            size: Size::ZERO,
            viewport: 0.0,
            content: 0.0,
            smooth: false,
            target: 0.0,
            last_written: 0.0,
            reduced_motion: false,
            bar_hover: false,
            bar_drag: None,
            bar_grab: 0.0,
        }
    }

    /// Creates a vertically scrolling view.
    #[must_use]
    pub fn vertical() -> Self {
        Self::new(ScrollAxis::Vertical)
    }

    /// Creates a horizontally scrolling view.
    #[must_use]
    pub fn horizontal() -> Self {
        Self::new(ScrollAxis::Horizontal)
    }

    /// Returns this view with smooth wheel scrolling enabled or disabled.
    ///
    /// Disabled by default: the wheel writes the offset directly. Enabled, the
    /// wheel retargets an exponential glide that writes the offset property
    /// each frame until it settles.
    #[must_use]
    pub const fn with_smooth_scrolling(mut self, enabled: bool) -> Self {
        self.smooth = enabled;
        self
    }

    /// Enables or disables smooth wheel scrolling.
    ///
    /// Disabling mid-glide snaps the offset to the wheel target; enabling
    /// starts from the current offset.
    pub fn set_smooth_scrolling(&mut self, enabled: bool) {
        if self.smooth == enabled {
            return;
        }
        if !enabled {
            let target = self.target;
            self.set_offset(target);
        }
        self.smooth = enabled;
        self.target = self.offset.get();
        self.last_written = self.target;
    }

    /// Returns the scroll offset property shared with this view.
    ///
    /// The stored value is non-negative; the upper bound depends on the measured
    /// content and viewport and is applied on the next layout. Bind state with
    /// `runtime.bind_layout(&view.offset(), &state.offset)` and read the scalar
    /// with `view.offset().get()`. The property's `changed` signal fires on every
    /// write, including wheel scrolling.
    pub fn offset(&self) -> Property<f32> {
        self.offset.clone()
    }

    /// Sets the scroll offset, clamping it to the known content bounds.
    ///
    /// Emits `offset().changed()` when the clamped offset differs. The upper bound
    /// is re-applied on the next layout once content is measured. A programmatic
    /// set jumps immediately, cancelling any smooth glide in flight.
    pub fn set_offset(&mut self, offset: f32) {
        let clamped = offset.clamp(0.0, self.max_offset());
        self.offset.set(clamped);
        self.target = clamped;
        self.last_written = self.offset.get();
    }

    fn max_offset(&self) -> f32 {
        (self.content - self.viewport).max(0.0)
    }

    /// Applies a user scroll, requesting layout only on a real change.
    /// Returns whether the offset moved, so callers can consume the event
    /// only when they actually scrolled.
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

    /// Consumes a key scroll only when the offset moved, so a view at its
    /// bound lets an ancestor scroll container take over.
    fn finish_key_scroll(moved: bool, context: &mut EventContext<'_>) -> EventStatus {
        if moved {
            context.stop_propagation();
            EventStatus::Handled
        } else {
            EventStatus::Ignored
        }
    }

    /// Grabs the scrollbar in the capture phase, before the content
    /// underneath can consume the press; everything else passes through.
    fn handle_capture(
        &mut self,
        context: &mut EventContext<'_>,
        event: &InputEvent,
    ) -> EventStatus {
        if let InputEvent::PointerDown(pointer) = event
            && pointer.button == Some(PointerButton::Primary)
            && self
                .bar_strip()
                .is_some_and(|strip| strip.contains(pointer.position))
            && let Some(track) = self.bar_track()
        {
            context.request_focus();
            let thumb = self.bar_thumb(track);
            if thumb.contains(pointer.position) {
                self.bar_drag = Some(pointer.pointer_id);
                self.bar_grab =
                    axis_coordinate(pointer.position, self.axis) - axis_origin(thumb, self.axis);
                context.capture_pointer(pointer.pointer_id);
            } else {
                // A track click pages toward the click.
                let coordinate = axis_coordinate(pointer.position, self.axis);
                let center =
                    axis_origin(thumb, self.axis) + axis_length(thumb.size, self.axis) / 2.0;
                let direction = if coordinate < center { -1.0 } else { 1.0 };
                self.scroll_user(self.offset.get() + direction * self.viewport, context);
            }
            context.stop_propagation();
            return EventStatus::Handled;
        }
        EventStatus::Ignored
    }

    /// Moves the offset with a captured thumb drag.
    fn drag_bar(&mut self, pointer: &PointerEvent, context: &mut EventContext<'_>) {
        if !pointer.buttons.contains_button(PointerButton::Primary) {
            self.bar_drag = None;
            context.release_pointer(pointer.pointer_id);
            context.request_redraw();
            return;
        }
        let Some(track) = self.bar_track() else {
            return;
        };
        let travel =
            axis_length(track.size, self.axis) - axis_length(self.bar_thumb(track).size, self.axis);
        if travel > 0.0 {
            let origin = axis_coordinate(pointer.position, self.axis) - self.bar_grab;
            let ratio = (origin - axis_origin(track, self.axis)) / travel;
            self.scroll_user(ratio * self.max_offset(), context);
        }
    }

    fn handle_wheel(&mut self, wheel: &WheelEvent, context: &mut EventContext<'_>) -> EventStatus {
        let delta = match wheel.delta {
            WheelDelta::Pixels(delta) => self.wheel_coordinate(delta),
            WheelDelta::Lines(delta) => self.wheel_coordinate(delta) * 40.0,
        };
        let old = self.offset.get();
        if self.smooth && !self.reduced_motion {
            // Retarget the glide from its own target, so successive wheel
            // ticks accumulate instead of restarting from the current offset.
            let target = (self.target - delta).clamp(0.0, self.max_offset());
            if (target - old).abs() <= f32::EPSILON && (self.target - old).abs() <= f32::EPSILON {
                return EventStatus::Ignored;
            }
            self.target = target;
            context.request_redraw();
            context.stop_propagation();
            return EventStatus::Handled;
        }
        self.set_offset(old - delta);
        if (self.offset.get() - old).abs() <= f32::EPSILON {
            return EventStatus::Ignored;
        }
        context.request_layout();
        // Consumed the scroll: stop the wheel from bubbling to an ancestor
        // scroll container, which would scroll the whole page at the same time.
        context.stop_propagation();
        EventStatus::Handled
    }

    /// Arrow auto-repeat keeps scrolling; Home and End are absolute jumps,
    /// so they ignore repeat. Only the keys along the scroll axis move the
    /// offset.
    fn handle_key(&mut self, key: &KeyEvent, context: &mut EventContext<'_>) -> EventStatus {
        let step = match (self.axis, &key.key) {
            (ScrollAxis::Vertical, Key::Named(NamedKey::ArrowUp))
            | (ScrollAxis::Horizontal, Key::Named(NamedKey::ArrowLeft)) => -KEYBOARD_STEP,
            (ScrollAxis::Vertical, Key::Named(NamedKey::ArrowDown))
            | (ScrollAxis::Horizontal, Key::Named(NamedKey::ArrowRight)) => KEYBOARD_STEP,
            (_, Key::Named(NamedKey::PageUp)) => -self.viewport,
            (_, Key::Named(NamedKey::PageDown)) => self.viewport,
            (_, Key::Named(NamedKey::Home)) if !key.repeat => {
                return Self::finish_key_scroll(self.scroll_user(0.0, context), context);
            }
            (_, Key::Named(NamedKey::End)) if !key.repeat => {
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

    /// The wheel delta along the scroll axis, falling back to the cross axis
    /// when the primary one reports no motion.
    fn wheel_coordinate(&self, delta: Point) -> f32 {
        let primary = axis_coordinate(delta, self.axis);
        if primary == 0.0 {
            cross_axis_coordinate(delta, self.axis)
        } else {
            primary
        }
    }

    /// The scrollbar hit strip along the trailing edge, in local coordinates.
    fn bar_strip(&self) -> Option<Rect> {
        if self.max_offset() <= 0.0 {
            return None;
        }
        let (x, y, width, height) = match self.axis {
            ScrollAxis::Horizontal => (
                0.0,
                self.size.height() - SCROLLBAR_INSET - SCROLLBAR_THICKNESS,
                self.size.width(),
                SCROLLBAR_THICKNESS + SCROLLBAR_INSET,
            ),
            ScrollAxis::Vertical => (
                self.size.width() - SCROLLBAR_INSET - SCROLLBAR_THICKNESS,
                0.0,
                SCROLLBAR_THICKNESS + SCROLLBAR_INSET,
                self.size.height(),
            ),
        };
        Some(rect(x, y, width.max(0.0), height.max(0.0)))
    }

    /// The painted scrollbar track, in local coordinates.
    fn bar_track(&self) -> Option<Rect> {
        self.bar_strip()?;
        let length = axis_length(self.size, self.axis) - SCROLLBAR_INSET * 2.0;
        if length <= 0.0 {
            return None;
        }
        let (x, y, width, height) = match self.axis {
            ScrollAxis::Horizontal => (
                SCROLLBAR_INSET,
                self.size.height() - SCROLLBAR_INSET - SCROLLBAR_THICKNESS,
                length,
                SCROLLBAR_THICKNESS,
            ),
            ScrollAxis::Vertical => (
                self.size.width() - SCROLLBAR_INSET - SCROLLBAR_THICKNESS,
                SCROLLBAR_INSET,
                SCROLLBAR_THICKNESS,
                length,
            ),
        };
        Some(rect(x, y, width, height))
    }

    /// The thumb within `track`, sized by the visible fraction and positioned
    /// by the offset, in local coordinates.
    fn bar_thumb(&self, track: Rect) -> Rect {
        let track_length = axis_length(track.size, self.axis);
        let thumb_length = (track_length * self.viewport / self.content)
            .max(MIN_THUMB_LENGTH)
            .min(track_length);
        let travel = track_length - thumb_length;
        let max_offset = self.max_offset();
        let position = if max_offset > 0.0 {
            axis_origin(track, self.axis) + (self.offset.get() / max_offset) * travel
        } else {
            axis_origin(track, self.axis)
        };
        match self.axis {
            ScrollAxis::Horizontal => {
                rect(position, track.origin.y, thumb_length, track.size.height())
            }
            ScrollAxis::Vertical => {
                rect(track.origin.x, position, track.size.width(), thumb_length)
            }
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

impl Widget for ScrollView {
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
        StyleTarget::new("scroll-view")
    }

    // Exact comparisons are intentional: the mirror only ever holds a value
    // this widget wrote, so inequality marks an external write, and an equal
    // clamp needs no property write.
    #[allow(clippy::float_cmp)]
    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        self.reduced_motion = !context.environment().animations_enabled();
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
        self.viewport = axis_length(viewport, self.axis);
        let child_constraints = match self.axis {
            ScrollAxis::Horizontal => Constraints::loose(size(f32::INFINITY, viewport.height())),
            ScrollAxis::Vertical => Constraints::loose(size(viewport.width(), f32::INFINITY)),
        };
        let mut children = Vec::new();
        if context.child_count() == 1 {
            let (id, layout) = context
                .layout_child(0, child_constraints)
                .expect("runtime child index is valid");
            self.content = axis_length(layout.size(), self.axis);
            // A write the view did not make (a binding copy, an external set)
            // retargets the glide to the written value instead of fighting it.
            let current = self.offset.get();
            if current != self.last_written {
                self.target = current;
            }
            let clamped = current.clamp(0.0, self.max_offset());
            if clamped != current {
                self.offset.set(clamped);
            }
            self.last_written = self.offset.get();
            self.target = self.target.clamp(0.0, self.max_offset());
            let offset = self.offset.get();
            let origin = match self.axis {
                ScrollAxis::Horizontal => Point::new(-offset, 0.0),
                ScrollAxis::Vertical => Point::new(0.0, -offset),
            };
            children.push(ChildLayout::new(id, origin));
        } else {
            self.content = 0.0;
            self.offset.set(0.0);
            self.target = 0.0;
            self.last_written = 0.0;
        }
        LayoutResult::with_children(viewport, children)
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() == EventPhase::Capture {
            return self.handle_capture(context, event);
        }
        match event {
            InputEvent::PointerMove(pointer) => {
                if self.bar_drag == Some(pointer.pointer_id) {
                    self.drag_bar(pointer, context);
                    return EventStatus::Handled;
                }
                let hovered = self
                    .bar_strip()
                    .is_some_and(|strip| strip.contains(pointer.position));
                if hovered != self.bar_hover {
                    self.bar_hover = hovered;
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::PointerLeave(_) => {
                if self.bar_hover {
                    self.bar_hover = false;
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::PointerUp(pointer) | InputEvent::PointerCancel(pointer)
                if self.bar_drag == Some(pointer.pointer_id) =>
            {
                self.bar_drag = None;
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
        let Some(track) = self.bar_track() else {
            return;
        };
        let thumb = self.bar_thumb(track);
        let theme = environment.theme();
        let radius = SCROLLBAR_THICKNESS / 2.0;
        context.fill_rounded_rect(
            offset_rect(track, bounds.origin),
            radius,
            theme.overlay(0.06),
        );
        let alpha = if self.bar_drag.is_some() {
            0.6
        } else if self.bar_hover {
            0.45
        } else {
            0.32
        };
        context.fill_rounded_rect(
            offset_rect(thumb, bounds.origin),
            radius,
            theme.overlay(alpha),
        );
    }

    fn accepts_focus(&self) -> bool {
        // Only an overflowing view is a tab stop; the runtime re-queries this
        // after every layout, so the answer follows the measured content.
        self.max_offset() > 0.0
    }

    fn accessibility(&self) -> Accessibility {
        let mut accessibility = Accessibility::new(AccessibilityRole::ScrollView);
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
        if self.max_offset() <= 0.0 {
            return false;
        }
        match action {
            AccessibilityAction::Increment => {
                self.set_offset(self.offset.get() + KEYBOARD_STEP);
                true
            }
            AccessibilityAction::Decrement => {
                self.set_offset(self.offset.get() - KEYBOARD_STEP);
                true
            }
            AccessibilityAction::SetValue(value) => {
                let Ok(offset) = value.parse::<f32>() else {
                    return false;
                };
                self.set_offset(offset);
                true
            }
            _ => false,
        }
    }

    fn clips_children(&self) -> bool {
        true
    }

    fn local_animation_damage(&self) -> bool {
        // The offset only moves the child inside the clipped viewport.
        true
    }

    // Exact comparisons are intentional: the mirror only ever holds a value
    // this widget wrote, so inequality marks an external write, and equality
    // with the target marks a settled glide.
    #[allow(clippy::float_cmp)]
    fn advance_animation(&mut self, delta: Duration, settle: bool) -> bool {
        if !self.smooth {
            return false;
        }
        let current = self.offset.get();
        if current != self.last_written {
            // An external write jumps: adopt it as the target and stop.
            self.target = current;
            self.last_written = current;
            return false;
        }
        let next = if settle || self.reduced_motion {
            self.target
        } else {
            let fraction = 1.0 - (-delta.as_secs_f32() / SCROLL_TAU.as_secs_f32()).exp();
            let moved = current + (self.target - current) * fraction;
            if (self.target - moved).abs() < SCROLL_SNAP {
                self.target
            } else {
                moved
            }
        };
        let next = next.clamp(0.0, self.max_offset());
        if next == current {
            return false;
        }
        // The offset is a watched layout property: the write invalidates
        // layout, so the child repositions before the next paint.
        self.offset.set(next);
        self.last_written = self.offset.get();
        true
    }

    fn is_animating(&self) -> bool {
        self.smooth && (self.offset.get() - self.target).abs() > f32::EPSILON
    }
}

fn axis_length(size: Size, axis: ScrollAxis) -> f32 {
    match axis {
        ScrollAxis::Horizontal => size.width(),
        ScrollAxis::Vertical => size.height(),
    }
}

fn axis_coordinate(point: Point, axis: ScrollAxis) -> f32 {
    match axis {
        ScrollAxis::Horizontal => point.x,
        ScrollAxis::Vertical => point.y,
    }
}

fn cross_axis_coordinate(point: Point, axis: ScrollAxis) -> f32 {
    match axis {
        ScrollAxis::Horizontal => point.y,
        ScrollAxis::Vertical => point.x,
    }
}

fn axis_origin(rect: Rect, axis: ScrollAxis) -> f32 {
    match axis {
        ScrollAxis::Horizontal => rect.origin.x,
        ScrollAxis::Vertical => rect.origin.y,
    }
}

fn offset_rect(rect: Rect, offset: Point) -> Rect {
    Rect::new(
        Point::new(rect.origin.x + offset.x, rect.origin.y + offset.y),
        rect.size,
    )
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect::new(Point::new(x, y), size(width, height))
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("scroll layout sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
        time::Duration,
    };

    use drawen_core::{
        Color, KeyCode, Modifiers, PointerButtons, PointerEvent, PointerId, Rect, WheelEvent,
    };
    use drawen_render::{DisplayCommand, DisplayList, PaintContext};
    use drawen_ui::UiRuntime;

    use crate::SizedBox;

    use super::*;

    #[test]
    fn wheel_scrolling_relayouts_children_before_the_next_paint() {
        let mut runtime = UiRuntime::new(ScrollView::vertical());
        let child = runtime
            .append_child(runtime.root(), SizedBox::new(Some(100.0), Some(100.0)))
            .expect("scroll view exists");
        let viewport = Constraints::tight(size(100.0, 20.0)).expect("viewport is finite");
        runtime.layout(viewport).expect("initial layout succeeds");
        assert_eq!(
            runtime.bounds(child),
            Some(Rect::new(Point::ZERO, size(100.0, 100.0)))
        );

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
        assert_eq!(
            runtime.bounds(child),
            Some(Rect::new(Point::new(0.0, -20.0), size(100.0, 100.0)))
        );
    }

    #[test]
    fn bound_offset_is_clamped_and_relayouts_child() {
        let state = Property::new(0.0_f32);
        let view = ScrollView::vertical();
        let offset = view.offset();
        let mut runtime = UiRuntime::new(view);
        let child = runtime
            .append_child(runtime.root(), SizedBox::new(Some(100.0), Some(100.0)))
            .expect("child appends");
        let _binding = runtime.bind_layout(&offset, &state);
        let viewport = Constraints::tight(size(100.0, 20.0)).expect("viewport is finite");
        runtime.layout(viewport).expect("initial layout succeeds");

        // A binding copy beyond the content bounds is clamped on the next layout
        // (content 100 - viewport 20 = 80) and repositions the child.
        state.set(500.0);
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint after a bound offset change succeeds");
        assert!((offset.get() - 80.0).abs() <= f32::EPSILON);
        assert_eq!(
            runtime.bounds(child),
            Some(Rect::new(Point::new(0.0, -80.0), size(100.0, 100.0)))
        );

        // Negative writes normalize to zero even before the next layout.
        state.set(-10.0);
        assert!(offset.get().abs() <= f32::EPSILON);
    }

    #[test]
    fn wheel_scrolling_emits_the_offset_property() {
        let view = ScrollView::vertical();
        let offset = view.offset();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = offset.subscribe({
            let changes = Rc::clone(&changes);
            move |value| changes.borrow_mut().push(*value)
        });
        let mut runtime = UiRuntime::new(view);
        runtime
            .append_child(runtime.root(), SizedBox::new(Some(100.0), Some(100.0)))
            .expect("child appends");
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

    #[test]
    fn smooth_wheel_glides_toward_the_target() {
        let view = ScrollView::vertical().with_smooth_scrolling(true);
        let offset = view.offset();
        let mut runtime = UiRuntime::new(view);
        let root = runtime.root();
        let child = runtime
            .append_child(root, SizedBox::new(Some(100.0), Some(100.0)))
            .expect("child appends");
        let viewport = Constraints::tight(size(100.0, 20.0)).expect("viewport is finite");
        runtime.layout(viewport).expect("layout succeeds");

        assert_eq!(runtime.dispatch_event(&wheel(-20.0)), EventStatus::Handled);
        // The wheel retargets the glide; the offset has not moved yet.
        assert!(offset.get().abs() <= f32::EPSILON);
        assert!(runtime.next_frame_in().is_some());

        runtime.advance_animations(Duration::from_millis(16));
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("midway paint succeeds");
        let first = offset.get();
        assert!(first > 0.0 && first < 20.0, "the glide is in flight");

        for _ in 0..60 {
            runtime.advance_animations(Duration::from_millis(16));
        }
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("settled paint succeeds");
        assert!((offset.get() - 20.0).abs() <= f32::EPSILON);
        assert_eq!(
            runtime.bounds(child),
            Some(Rect::new(Point::new(0.0, -20.0), size(100.0, 100.0)))
        );
        assert!(
            runtime.next_frame_in().is_none(),
            "a settled glide schedules no frames"
        );
    }

    #[test]
    fn external_offset_write_snaps_the_glide() {
        let view = ScrollView::vertical().with_smooth_scrolling(true);
        let offset = view.offset();
        let mut runtime = UiRuntime::new(view);
        runtime
            .append_child(runtime.root(), SizedBox::new(Some(100.0), Some(100.0)))
            .expect("child appends");
        runtime
            .layout(Constraints::tight(size(100.0, 20.0)).expect("viewport is finite"))
            .expect("layout succeeds");
        assert_eq!(runtime.dispatch_event(&wheel(-20.0)), EventStatus::Handled);
        runtime.advance_animations(Duration::from_millis(16));
        assert!(offset.get() > 0.0 && offset.get() < 20.0);

        // A bound or external write jumps; the glide adopts it instead of
        // pulling the offset back toward the wheel target.
        offset.set(50.0);
        runtime.advance_animations(Duration::from_millis(16));
        assert!((offset.get() - 50.0).abs() <= f32::EPSILON);
        assert!(runtime.next_frame_in().is_none());
    }

    #[test]
    fn set_offset_jumps_and_retargets_the_glide() {
        let view = ScrollView::vertical().with_smooth_scrolling(true);
        let offset = view.offset();
        let mut runtime = UiRuntime::new(view);
        let root = runtime.root();
        runtime
            .append_child(root, SizedBox::new(Some(100.0), Some(100.0)))
            .expect("child appends");
        runtime
            .layout(Constraints::tight(size(100.0, 20.0)).expect("viewport is finite"))
            .expect("layout succeeds");
        assert_eq!(runtime.dispatch_event(&wheel(-20.0)), EventStatus::Handled);
        runtime.advance_animations(Duration::from_millis(16));

        runtime
            .widget_mut_as::<ScrollView>(root)
            .expect("root is a scroll view")
            .set_offset(40.0);
        assert!((offset.get() - 40.0).abs() <= f32::EPSILON);
        runtime.advance_animations(Duration::from_millis(16));
        assert!((offset.get() - 40.0).abs() <= f32::EPSILON);
        assert!(runtime.next_frame_in().is_none());
    }

    #[test]
    fn reduced_motion_scrolls_directly_even_when_smooth() {
        let view = ScrollView::vertical().with_smooth_scrolling(true);
        let offset = view.offset();
        let mut runtime = UiRuntime::new(view);
        runtime.environment_mut().set_animations_enabled(false);
        runtime
            .append_child(runtime.root(), SizedBox::new(Some(100.0), Some(100.0)))
            .expect("child appends");
        runtime
            .layout(Constraints::tight(size(100.0, 20.0)).expect("viewport is finite"))
            .expect("layout succeeds");

        assert_eq!(runtime.dispatch_event(&wheel(-20.0)), EventStatus::Handled);
        assert!((offset.get() - 20.0).abs() <= f32::EPSILON);
        assert!(runtime.next_frame_in().is_none());
    }

    fn wheel(delta_y: f32) -> InputEvent {
        InputEvent::Wheel(WheelEvent {
            position: Point::new(5.0, 5.0),
            delta: WheelDelta::Pixels(Point::new(0.0, delta_y)),
            modifiers: Modifiers::NONE,
        })
    }

    #[test]
    fn consumed_wheel_does_not_bubble_to_an_ancestor() {
        struct WheelSpy {
            bubbled: Rc<Cell<u32>>,
        }
        impl Widget for WheelSpy {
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
                let (child, layout) = context
                    .layout_child(0, constraints)
                    .expect("spy has one child");
                LayoutResult::with_children(
                    layout.size(),
                    vec![ChildLayout::new(child, Point::ZERO)],
                )
            }
            fn handle_event(
                &mut self,
                context: &mut EventContext<'_>,
                event: &InputEvent,
            ) -> EventStatus {
                if context.phase() == EventPhase::Bubble && matches!(event, InputEvent::Wheel(_)) {
                    self.bubbled.set(self.bubbled.get() + 1);
                }
                EventStatus::Ignored
            }
        }

        let bubbled = Rc::new(Cell::new(0));
        let mut runtime = UiRuntime::new(WheelSpy {
            bubbled: Rc::clone(&bubbled),
        });
        let view = ScrollView::vertical();
        let offset = view.offset();
        let scroll = runtime
            .append_child(runtime.root(), view)
            .expect("spy accepts a scroll view");
        runtime
            .append_child(scroll, SizedBox::new(Some(100.0), Some(100.0)))
            .expect("scroll view accepts content");
        runtime
            .layout(Constraints::tight(size(100.0, 20.0)).expect("viewport is finite"))
            .expect("layout succeeds");

        let wheel = InputEvent::Wheel(WheelEvent {
            position: Point::new(5.0, 5.0),
            delta: WheelDelta::Pixels(Point::new(0.0, -20.0)),
            modifiers: Modifiers::NONE,
        });
        assert_eq!(runtime.dispatch_event(&wheel), EventStatus::Handled);
        assert!((offset.get() - 20.0).abs() <= f32::EPSILON);
        assert_eq!(
            bubbled.get(),
            0,
            "the consumed wheel must not reach the ancestor"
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

    fn pointer_down(x: f32, y: f32) -> InputEvent {
        InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(x, y),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
        })
    }

    fn pointer_move(x: f32, y: f32) -> InputEvent {
        InputEvent::PointerMove(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(x, y),
            button: None,
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
        })
    }

    fn pointer_up(x: f32, y: f32) -> InputEvent {
        InputEvent::PointerUp(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(x, y),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::NONE,
            modifiers: Modifiers::NONE,
        })
    }

    fn wheel_xy(delta_x: f32, delta_y: f32) -> InputEvent {
        InputEvent::Wheel(WheelEvent {
            position: Point::new(5.0, 5.0),
            delta: WheelDelta::Pixels(Point::new(delta_x, delta_y)),
            modifiers: Modifiers::NONE,
        })
    }

    /// A tall child that paints a solid fill and counts pointer presses.
    struct PressSpy {
        hits: Rc<Cell<u32>>,
    }

    impl Widget for PressSpy {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(size(100.0, 300.0)))
        }

        fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
            context.fill_rect(bounds, Color::rgba8(255, 0, 0, 255));
        }

        fn handle_event(
            &mut self,
            context: &mut EventContext<'_>,
            event: &InputEvent,
        ) -> EventStatus {
            if context.phase() == EventPhase::Target && matches!(event, InputEvent::PointerDown(_))
            {
                self.hits.set(self.hits.get() + 1);
                return EventStatus::Handled;
            }
            EventStatus::Ignored
        }
    }

    /// A focused vertical view: viewport 100x100, content 100x300, so the
    /// offset range is 0..=200 and the thumb spans 32 of the 96-pixel track.
    fn focused_scroll_view() -> (UiRuntime, Property<f32>, Rc<Cell<u32>>) {
        let view = ScrollView::vertical();
        let offset = view.offset();
        let hits = Rc::new(Cell::new(0));
        let mut runtime = UiRuntime::new(view);
        runtime
            .append_child(
                runtime.root(),
                PressSpy {
                    hits: Rc::clone(&hits),
                },
            )
            .expect("child appends");
        relayout(&mut runtime);
        runtime
            .focus_widget(runtime.root())
            .expect("focus call succeeds");
        (runtime, offset, hits)
    }

    /// Pointer hit testing needs a fresh layout; scrolling invalidates it.
    fn relayout(runtime: &mut UiRuntime) {
        runtime
            .layout(Constraints::tight(size(100.0, 100.0)).expect("viewport is finite"))
            .expect("layout succeeds");
    }

    #[test]
    fn keyboard_scrolls_along_the_axis_and_honors_repeat() {
        let (mut runtime, offset, _) = focused_scroll_view();

        assert!(
            runtime
                .dispatch_event(&key(NamedKey::ArrowDown))
                .is_handled()
        );
        assert!((offset.get() - 40.0).abs() <= f32::EPSILON);
        // Auto-repeat keeps scrolling.
        assert!(
            runtime
                .dispatch_event(&repeat_key(NamedKey::ArrowDown))
                .is_handled()
        );
        assert!((offset.get() - 80.0).abs() <= f32::EPSILON);
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowUp));
        assert!((offset.get() - 40.0).abs() <= f32::EPSILON);
        // Page keys step by a viewport.
        let _ = runtime.dispatch_event(&key(NamedKey::PageDown));
        assert!((offset.get() - 140.0).abs() <= f32::EPSILON);
        let _ = runtime.dispatch_event(&key(NamedKey::PageUp));
        assert!((offset.get() - 40.0).abs() <= f32::EPSILON);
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
        // Keys across the axis do not scroll a vertical view.
        assert!(
            !runtime
                .dispatch_event(&key(NamedKey::ArrowRight))
                .is_handled()
        );
    }

    #[test]
    fn horizontal_view_scrolls_with_left_and_right() {
        let view = ScrollView::horizontal();
        let offset = view.offset();
        let mut runtime = UiRuntime::new(view);
        runtime
            .append_child(runtime.root(), SizedBox::new(Some(300.0), Some(100.0)))
            .expect("child appends");
        runtime
            .layout(Constraints::tight(size(100.0, 100.0)).expect("viewport is finite"))
            .expect("layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("overflowing view accepts focus");

        let _ = runtime.dispatch_event(&key(NamedKey::ArrowRight));
        assert!((offset.get() - 40.0).abs() <= f32::EPSILON);
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowLeft));
        assert!(offset.get().abs() <= f32::EPSILON);
        assert!(
            !runtime
                .dispatch_event(&key(NamedKey::ArrowDown))
                .is_handled()
        );
    }

    #[test]
    fn only_an_overflowing_view_accepts_focus() {
        let mut runtime = UiRuntime::new(ScrollView::vertical());
        runtime
            .append_child(runtime.root(), SizedBox::new(Some(100.0), Some(50.0)))
            .expect("child appends");
        relayout(&mut runtime);
        let _ = runtime.focus_widget(runtime.root());
        assert_eq!(runtime.focused_widget(), None);

        // Growing the content past the viewport makes the view a tab stop.
        let mut runtime = UiRuntime::new(ScrollView::vertical());
        runtime
            .append_child(runtime.root(), SizedBox::new(Some(100.0), Some(300.0)))
            .expect("child appends");
        relayout(&mut runtime);
        let _ = runtime.focus_widget(runtime.root());
        assert_eq!(runtime.focused_widget(), Some(runtime.root()));
    }

    #[test]
    fn wheel_falls_back_to_the_cross_axis() {
        // A horizontal view scrolls with a plain vertical wheel.
        let view = ScrollView::horizontal();
        let offset = view.offset();
        let mut runtime = UiRuntime::new(view);
        runtime
            .append_child(runtime.root(), SizedBox::new(Some(300.0), Some(100.0)))
            .expect("child appends");
        runtime
            .layout(Constraints::tight(size(100.0, 100.0)).expect("viewport is finite"))
            .expect("layout succeeds");
        assert!(runtime.dispatch_event(&wheel_xy(0.0, -20.0)).is_handled());
        assert!((offset.get() - 20.0).abs() <= f32::EPSILON);

        // A vertical view honors a horizontal delta, but the primary axis wins.
        let (mut runtime, offset, _) = focused_scroll_view();
        assert!(runtime.dispatch_event(&wheel_xy(-20.0, 0.0)).is_handled());
        assert!((offset.get() - 20.0).abs() <= f32::EPSILON);
        relayout(&mut runtime);
        assert!(runtime.dispatch_event(&wheel_xy(-5.0, -20.0)).is_handled());
        assert!((offset.get() - 40.0).abs() <= f32::EPSILON);
    }

    #[test]
    fn scrollbar_thumb_drag_scrolls_and_shields_the_content() {
        let (mut runtime, offset, hits) = focused_scroll_view();

        // Press the thumb (track x 92..98, thumb y 2..34 at offset zero).
        assert!(
            runtime
                .dispatch_event(&pointer_down(95.0, 10.0))
                .is_handled()
        );
        assert_eq!(hits.get(), 0, "the bar press must not reach the content");
        // Drag so the thumb origin moves from 2 to 58: 56/64 of the travel.
        assert!(
            runtime
                .dispatch_event(&pointer_move(95.0, 66.0))
                .is_handled()
        );
        assert!((offset.get() - 175.0).abs() <= f32::EPSILON);
        assert!(runtime.dispatch_event(&pointer_up(95.0, 66.0)).is_handled());

        // A press outside the bar still reaches the content.
        relayout(&mut runtime);
        assert!(
            runtime
                .dispatch_event(&pointer_down(10.0, 10.0))
                .is_handled()
        );
        assert_eq!(hits.get(), 1);
    }

    #[test]
    fn track_click_pages_toward_the_click() {
        let (mut runtime, offset, hits) = focused_scroll_view();

        // Click below the thumb: page down by a viewport.
        assert!(
            runtime
                .dispatch_event(&pointer_down(95.0, 90.0))
                .is_handled()
        );
        assert!((offset.get() - 100.0).abs() <= f32::EPSILON);
        assert_eq!(hits.get(), 0);
        // Click above the moved thumb (now y 34..66): page back up.
        relayout(&mut runtime);
        assert!(
            runtime
                .dispatch_event(&pointer_down(95.0, 5.0))
                .is_handled()
        );
        assert!(offset.get().abs() <= f32::EPSILON);
    }

    #[test]
    fn scrollbar_paints_above_content_only_when_overflowing() {
        let (mut runtime, _, _) = focused_scroll_view();
        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");
        let fills: Vec<&DisplayCommand> = display_list
            .commands()
            .iter()
            .filter(|command| {
                matches!(
                    command,
                    DisplayCommand::FillRect { .. } | DisplayCommand::FillRoundedRect { .. }
                )
            })
            .collect();
        assert_eq!(fills.len(), 3);
        assert!(matches!(fills[0], DisplayCommand::FillRect { .. }));
        assert!(matches!(fills[1], DisplayCommand::FillRoundedRect { .. }));
        assert!(matches!(fills[2], DisplayCommand::FillRoundedRect { .. }));

        // Hovering the bar strengthens the thumb tint.
        let _ = runtime.dispatch_event(&pointer_move(95.0, 10.0));
        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("hover paint succeeds");
        let thumb_color = display_list
            .commands()
            .iter()
            .rev()
            .find_map(|command| {
                if let DisplayCommand::FillRoundedRect { color, .. } = command {
                    Some(*color)
                } else {
                    None
                }
            })
            .expect("thumb is painted");
        assert!((thumb_color.alpha - 0.45).abs() <= f32::EPSILON);

        // Without overflow the bar disappears.
        let mut runtime = UiRuntime::new(ScrollView::vertical());
        runtime
            .append_child(runtime.root(), SizedBox::new(Some(100.0), Some(50.0)))
            .expect("child appends");
        runtime
            .layout(Constraints::tight(size(100.0, 100.0)).expect("viewport is finite"))
            .expect("layout succeeds");
        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");
        assert!(
            !display_list
                .commands()
                .iter()
                .any(|command| { matches!(command, DisplayCommand::FillRoundedRect { .. }) })
        );
    }

    #[test]
    fn accessibility_scrolls_the_view() {
        let (mut runtime, offset, _) = focused_scroll_view();
        let root = runtime.root();

        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Increment));
        assert!((offset.get() - 40.0).abs() <= f32::EPSILON);
        assert!(
            runtime.perform_accessibility_action(
                root,
                &AccessibilityAction::SetValue("120".to_owned())
            )
        );
        assert!((offset.get() - 120.0).abs() <= f32::EPSILON);
        assert!(
            !runtime.perform_accessibility_action(
                root,
                &AccessibilityAction::SetValue("far".to_owned())
            )
        );
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Decrement));
        assert!((offset.get() - 80.0).abs() <= f32::EPSILON);
    }
}
