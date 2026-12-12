use std::time::Duration;

use drawen_core::{Constraints, InputEvent, Point, Size, WheelDelta};
use drawen_ui::{
    ChildLayout, EventContext, EventPhase, EventStatus, LayoutContext, LayoutResult, Property,
    PropertyRegistration, StyleTarget, Widget,
};

/// Time constant of the exponential approach to the wheel target: the offset
/// covers about 63% of the remaining distance per 120 ms.
const SCROLL_TAU: Duration = Duration::from_millis(120);
/// Remaining distance below which the offset snaps to the target, so the
/// glide settles exactly instead of asymptotically.
const SCROLL_SNAP: f32 = 0.5;

/// Scroll direction supported by [`ScrollView`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ScrollAxis {
    /// Scroll horizontally.
    Horizontal,
    /// Scroll vertically.
    #[default]
    Vertical,
}

/// A clipped single-child viewport scrollable with the pointer wheel.
///
/// The scroll offset is a [`Property`]: bind application state to it with
/// `runtime.bind_layout(&view.offset(), &state.offset)`. The offset changes the
/// child's position, so use `bind_layout`. The stored value is kept non-negative;
/// the upper bound depends on the measured content and viewport and is applied on
/// the next layout. Read the scalar with `view.offset().get()`.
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
    viewport: f32,
    content: f32,
    smooth: bool,
    target: f32,
    last_written: f32,
    reduced_motion: bool,
}

impl ScrollView {
    /// Creates a scroll view along `axis`.
    #[must_use]
    pub fn new(axis: ScrollAxis) -> Self {
        Self {
            axis,
            offset: Property::normalized(0.0, normalize_offset),
            viewport: 0.0,
            content: 0.0,
            smooth: false,
            target: 0.0,
            last_written: 0.0,
            reduced_motion: false,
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
            return EventStatus::Ignored;
        }
        let InputEvent::Wheel(wheel) = event else {
            return EventStatus::Ignored;
        };
        let delta = match wheel.delta {
            WheelDelta::Pixels(delta) => axis_coordinate(delta, self.axis),
            WheelDelta::Lines(delta) => axis_coordinate(delta, self.axis) * 40.0,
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

    use drawen_core::{Modifiers, Rect, WheelEvent};
    use drawen_render::{DisplayList, PaintContext};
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
}
