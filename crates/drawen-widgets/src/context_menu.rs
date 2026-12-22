use drawen_core::{Constraints, InputEvent, Point, Rect};
use drawen_render::PaintContext;
use drawen_ui::{
    Accessibility, AccessibilityAction, DismissPolicy, EventContext, EventStatus, LayoutContext,
    LayoutResult, OverlayPlacement, Signal, StyleTarget, UiEnvironment, Widget,
};

use crate::{Popover, PopoverTrigger};

/// A right-click wrapper that opens its menu content at the pointer.
///
/// The first direct child is the target region and participates in normal
/// layout; the second child is the menu content, measured only while the menu
/// is open and floated above the tree by the runtime's overlay layer. A
/// secondary press anywhere inside the target — including on interactive
/// descendants, whose events bubble here — opens the content anchored at the
/// pointer position. A primary press outside, Escape, or losing window focus
/// closes it again.
///
/// ```text
/// context_menu
/// ├── list_view       (target region, normal layout)
/// └── menu            (floating content, opened on right-click)
/// ```
///
/// Build the content with [`crate::Menu`] and subscribe to its `selected()`
/// signal before inserting it; the wrapper itself only reports [`Self::opened`]
/// and [`Self::closed`]. This is a [`Popover`] specialized to the secondary
/// trigger with light dismissal, so placement flipping, focus routing, and
/// overlay dismissal behave exactly like any other floating surface.
pub struct ContextMenu {
    popover: Popover,
}

impl ContextMenu {
    /// Creates a closed context menu with light dismissal.
    #[must_use]
    pub fn new() -> Self {
        Self {
            popover: Popover::new()
                .with_trigger(PopoverTrigger::Secondary)
                .with_dismiss(DismissPolicy::Light),
        }
    }

    /// Returns this context menu with a preferred overlay placement.
    #[must_use]
    pub fn with_placement(mut self, placement: OverlayPlacement) -> Self {
        self.popover = self.popover.with_placement(placement);
        self
    }

    /// Returns whether the menu content is currently floating.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.popover.is_open()
    }

    /// Returns a signal emitted whenever the menu opens.
    #[must_use]
    pub fn opened(&self) -> Signal<()> {
        self.popover.opened()
    }

    /// Returns a signal emitted whenever the menu closes.
    #[must_use]
    pub fn closed(&self) -> Signal<()> {
        self.popover.closed()
    }

    /// Opens the menu with its content anchored at `point`, in the wrapper's
    /// local coordinates.
    pub fn open_at(&mut self, point: Point) {
        self.popover.open_at(point);
    }

    /// Opens or closes the menu without an event context.
    ///
    /// The runtime invalidates layout when this is called through
    /// [`drawen_ui::UiRuntime::widget_mut`].
    pub fn set_open(&mut self, open: bool) {
        self.popover.set_open(open);
    }

    /// Closes the menu if it is open.
    pub fn close(&mut self) {
        self.popover.close();
    }
}

impl Default for ContextMenu {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for ContextMenu {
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
        self.popover.layout(context, constraints)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("context-menu")
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.popover.paint(context, environment, bounds);
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        self.popover.handle_event(context, event)
    }

    fn dismiss_overlay(&mut self) -> bool {
        self.popover.dismiss_overlay()
    }

    fn accepts_focus(&self) -> bool {
        self.popover.accepts_focus()
    }

    fn tab_index(&self) -> Option<i32> {
        self.popover.tab_index()
    }

    fn accessibility(&self) -> Accessibility {
        self.popover.accessibility()
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        self.popover.accessibility_action(action)
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_core::{Modifiers, PointerButton, PointerButtons, PointerEvent, PointerId, Size};
    use drawen_ui::UiRuntime;

    use super::*;
    use crate::{Menu, MenuEntry, SizedBox};

    fn size(width: f32, height: f32) -> Size {
        Size::new(width, height).expect("valid test size")
    }

    fn pointer(position: Point, button: PointerButton) -> InputEvent {
        InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position,
            button: Some(button),
            buttons: if button == PointerButton::Primary {
                PointerButtons::PRIMARY
            } else {
                PointerButtons::SECONDARY
            },
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn build(menu: ContextMenu) -> (UiRuntime, drawen_core::WidgetId) {
        let mut runtime = UiRuntime::new(menu);
        let root = runtime.root();
        runtime
            .append_child(root, SizedBox::new(Some(200.0), Some(100.0)))
            .expect("target");
        let content = runtime
            .append_child(root, Menu::new([MenuEntry::item("Copy")]))
            .expect("content");
        runtime
            .layout(Constraints::tight(size(320.0, 240.0)).expect("valid constraints"))
            .expect("layout succeeds");
        (runtime, content)
    }

    fn counters(
        menu: &ContextMenu,
    ) -> (
        Rc<RefCell<usize>>,
        Rc<RefCell<usize>>,
        drawen_ui::Subscription,
        drawen_ui::Subscription,
    ) {
        let opened = Rc::new(RefCell::new(0));
        let closed = Rc::new(RefCell::new(0));
        let opened_sub = menu.opened().subscribe({
            let opened = Rc::clone(&opened);
            move |()| *opened.borrow_mut() += 1
        });
        let closed_sub = menu.closed().subscribe({
            let closed = Rc::clone(&closed);
            move |()| *closed.borrow_mut() += 1
        });
        (opened, closed, opened_sub, closed_sub)
    }

    #[test]
    fn secondary_press_opens_the_menu_at_the_pointer() {
        let menu = ContextMenu::new();
        let (opened, closed, _opened_sub, _closed_sub) = counters(&menu);
        let (mut runtime, content) = build(menu);
        let _ = runtime.dispatch_event(&pointer(Point::new(20.0, 30.0), PointerButton::Secondary));
        assert_eq!(*opened.borrow(), 1);
        assert_eq!(*closed.borrow(), 0);
        runtime
            .layout(Constraints::tight(size(320.0, 240.0)).expect("valid constraints"))
            .expect("open layout succeeds");
        let bounds = runtime.bounds(content).expect("menu content is laid out");
        assert!(bounds.size.width() > 0.0);
        assert!(bounds.size.height() > 0.0);
        // The overlay floats near the pointer and stays inside the viewport.
        assert!(bounds.origin.x >= 0.0 && bounds.origin.x < 320.0);
        assert!(bounds.origin.y >= 0.0 && bounds.origin.y < 240.0);
    }

    #[test]
    fn primary_press_does_not_open_and_outside_press_closes() {
        let menu = ContextMenu::new();
        let (opened, closed, _opened_sub, _closed_sub) = counters(&menu);
        let (mut runtime, _) = build(menu);
        let _ = runtime.dispatch_event(&pointer(Point::new(20.0, 30.0), PointerButton::Primary));
        assert_eq!(*opened.borrow(), 0);
        let _ = runtime.dispatch_event(&pointer(Point::new(20.0, 30.0), PointerButton::Secondary));
        assert_eq!(*opened.borrow(), 1);
        runtime
            .layout(Constraints::tight(size(320.0, 240.0)).expect("valid constraints"))
            .expect("open layout succeeds");
        let _ = runtime.dispatch_event(&pointer(Point::new(310.0, 230.0), PointerButton::Primary));
        assert_eq!(*closed.borrow(), 1);
    }

    #[test]
    fn manual_open_and_close_report_signals() {
        let mut menu = ContextMenu::new();
        let opened = Rc::new(RefCell::new(0));
        let closed = Rc::new(RefCell::new(0));
        let _opened = menu.opened().subscribe({
            let opened = Rc::clone(&opened);
            move |()| *opened.borrow_mut() += 1
        });
        let _closed = menu.closed().subscribe({
            let closed = Rc::clone(&closed);
            move |()| *closed.borrow_mut() += 1
        });
        assert!(!menu.is_open());
        menu.open_at(Point::new(10.0, 10.0));
        assert!(menu.is_open());
        assert_eq!(*opened.borrow(), 1);
        menu.close();
        assert!(!menu.is_open());
        assert_eq!(*closed.borrow(), 1);
        menu.set_open(true);
        menu.set_open(true);
        assert_eq!(*opened.borrow(), 2);
    }
}
