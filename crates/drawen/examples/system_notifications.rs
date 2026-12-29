//! OS-level system notifications: the messenger pattern.
//!
//! When a message arrives, the application shows a notification through the
//! operating system — outside its window — via the `Notifier` installed by
//! `WindowApplication::attach_notifier`. Clicking the toast restores and
//! focuses the window (the adapter does that) and delivers
//! `WindowEvent::Notification` with the correlation id, which the application
//! routes to the chat it refers to. Widgets never call platform APIs: the
//! button signal only mutates plain state and asks the notifier to show.
//!
//! Run it with `cargo run -p drawen --example system_notifications`.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use drawen::{
    Color,
    Constraints,
    LayoutContext,
    LayoutResult,
    Point,
    Rect,
    Size,
    Subscription,
    UiEnvironment,
    UiRuntime,
    Widget,
    layout::ChildLayout,
    platform::{MemoryNotifier, NotificationEvent, Notifier, SystemNotification},
    widgets::{Button, Text},
    platform::{WindowAction, WindowApplication, WindowEvent, WindowOptions, WindowPresentation},
    render::{DisplayList, FontdueTextShaper, FrameDamage, PaintContext, TextStyle},
};

fn main() -> Result<(), drawen_platform_winit::RunError> {
    drawen_platform_winit::run(MessengerApp::new())
}

const SENDERS: [&str; 3] = ["Alice", "Bob", "Carol"];

#[derive(Default)]
struct MessengerState {
    unread: u32,
    opened_chat: Option<String>,
}

/// A presentation widget that reads shared application state while painting.
struct MessengerView {
    state: Rc<RefCell<MessengerState>>,
}

impl Widget for MessengerView {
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
        let size = available_size(constraints);
        let (button, _) = context
            .layout_child(0, Constraints::loose(size))
            .expect("messenger view owns one button");
        LayoutResult::with_children(
            size,
            vec![ChildLayout::new(button, Point::new(24.0, 140.0))],
        )
    }

    fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
        context.fill_rect(bounds, Color::WHITE);

        let shaper = FontdueTextShaper::bundled();
        let muted = Color::rgba8(90, 100, 110, 255);
        let title = shaper.layout("Drawen messenger", &TextStyle::new(14.0, muted), None);
        context.draw_text(
            title,
            Point::new(bounds.origin.x + 24.0, bounds.origin.y + 24.0),
        );

        let state = self.state.borrow();
        let unread = shaper.layout(
            &format!("Unread messages: {}", state.unread),
            &TextStyle::new(24.0, Color::BLACK),
            None,
        );
        context.draw_text(
            unread,
            Point::new(bounds.origin.x + 24.0, bounds.origin.y + 48.0),
        );

        let opened = shaper.layout(
            &format!(
                "Opened chat: {}",
                state.opened_chat.as_deref().unwrap_or("none yet")
            ),
            &TextStyle::new(16.0, muted),
            None,
        );
        context.draw_text(
            opened,
            Point::new(bounds.origin.x + 24.0, bounds.origin.y + 84.0),
        );

        let hint = shaper.layout(
            "Press the button, then click the OS toast to open the chat.",
            &TextStyle::new(12.0, muted),
            None,
        );
        context.draw_text(
            hint,
            Point::new(bounds.origin.x + 24.0, bounds.origin.y + 110.0),
        );
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

struct MessengerApp {
    runtime: UiRuntime,
    size: Size,
    state: Rc<RefCell<MessengerState>>,
    dirty: Rc<Cell<bool>>,
    notifier: Rc<RefCell<Box<dyn Notifier>>>,
    _subscriptions: Vec<Subscription>,
}

impl MessengerApp {
    fn new() -> Self {
        let state = Rc::new(RefCell::new(MessengerState::default()));
        let dirty = Rc::new(Cell::new(false));
        // Headless default; the adapter replaces it with the OS-backed
        // notifier through `attach_notifier` before the first event.
        let notifier: Rc<RefCell<Box<dyn Notifier>>> =
            Rc::new(RefCell::new(Box::new(MemoryNotifier::new())));
        let mut runtime = UiRuntime::new(MessengerView {
            state: Rc::clone(&state),
        });

        let button = Button::new();
        let subscription = button.activated().subscribe({
            let state = Rc::clone(&state);
            let dirty = Rc::clone(&dirty);
            let notifier = Rc::clone(&notifier);
            move |()| {
                let mut state = state.borrow_mut();
                state.unread += 1;
                let sender = SENDERS[(state.unread as usize - 1) % SENDERS.len()];
                notifier.borrow_mut().show(
                    SystemNotification::new(sender, "Hey, are you there?")
                        .with_id(format!("chat:{sender}")),
                );
                dirty.set(true);
            }
        });
        let button = runtime
            .append_child(runtime.root(), button)
            .expect("root exists");
        runtime
            .append_child(
                button,
                Text::styled(
                    "Simulate incoming message",
                    TextStyle::new(16.0, Color::BLACK),
                ),
            )
            .expect("button exists");

        let size = Size::new(520.0, 300.0);
        runtime
            .layout(Constraints::tight(size).expect("window constraints are valid"))
            .expect("layout succeeds");

        Self {
            runtime,
            size,
            state,
            dirty,
            notifier,
            _subscriptions: vec![subscription],
        }
    }

    fn layout(&mut self, size: Size) {
        self.size = size;
        if let Ok(constraints) = Constraints::tight(size) {
            let _ = self.runtime.layout(constraints);
        }
    }
}

impl WindowApplication for MessengerApp {
    fn window_options(&self) -> WindowOptions {
        WindowOptions::new("Drawen system notifications", self.size)
    }

    fn window_event(&mut self, event: WindowEvent) -> WindowAction {
        match event {
            WindowEvent::CloseRequested => WindowAction::Exit,
            WindowEvent::Resized(size) => {
                self.layout(size);
                WindowAction::RequestRedraw
            }
            WindowEvent::Input(event) => {
                let _ = self.runtime.dispatch_event(&event);
                let state_changed = self.dirty.replace(false);
                let widget_changed = self.runtime.take_redraw_request();
                if state_changed {
                    self.runtime.invalidate_paint();
                }
                if state_changed || widget_changed {
                    WindowAction::RequestRedraw
                } else {
                    WindowAction::None
                }
            }
            // The adapter already restored and focused the window; route the
            // correlation id to the chat it names.
            WindowEvent::Notification(NotificationEvent::Activated { id }) => {
                self.state.borrow_mut().opened_chat = id;
                self.runtime.invalidate_paint();
                WindowAction::RequestRedraw
            }
            WindowEvent::Notification(NotificationEvent::Closed { .. })
            | WindowEvent::Tray(_)
            | WindowEvent::ScaleFactorChanged(_)
            | WindowEvent::Moved(_)
            | WindowEvent::HoveredFile(_)
            | WindowEvent::DroppedFile(_)
            | WindowEvent::HoveredFileCancelled
            | WindowEvent::RedrawRequested => WindowAction::None,
            WindowEvent::Visible(_) | WindowEvent::Minimized(_) | WindowEvent::Occluded(_) => {
                WindowAction::None
            }
            WindowEvent::Maximized(_) | WindowEvent::Fullscreen(_) => WindowAction::RequestRedraw,
            _ => WindowAction::None,
        }
    }

    fn presentation_changed(&mut self, presentation: WindowPresentation) -> WindowAction {
        self.runtime.set_presented(presentation.is_presented());
        WindowAction::None
    }

    fn frame_damage(&self) -> FrameDamage {
        self.runtime.frame_damage()
    }

    fn redraw(&mut self) -> DisplayList {
        let mut display_list = DisplayList::new();
        let _ = self
            .runtime
            .paint(&mut PaintContext::new(&mut display_list));
        display_list
    }

    fn tick(&mut self, delta: std::time::Duration) -> bool {
        self.runtime.tick(delta)
    }

    fn next_frame_in(&self) -> Option<std::time::Duration> {
        self.runtime.next_frame_in()
    }

    fn attach_notifier(&mut self, notifier: Box<dyn Notifier>) {
        *self.notifier.borrow_mut() = notifier;
    }
}

fn available_size(constraints: Constraints) -> Size {
    let maximum = constraints.max();
    let minimum = constraints.min();
    constraints.constrain(
        Size::new(
            if maximum.width().is_finite() {
                maximum.width()
            } else {
                minimum.width()
            },
            if maximum.height().is_finite() {
                maximum.height()
            } else {
                minimum.height()
            },
        ),
    )
}
