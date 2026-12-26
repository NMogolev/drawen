//! Off-thread work with a `TaskPool` and a UI dispatcher.
//!
//! The button starts a job on a worker thread. The job reports progress and a
//! final value through a `UiDispatcher`; `RuntimeApp::with_dispatcher` attaches
//! the platform `WindowWaker`, drains queued messages on the UI thread, and
//! requests a redraw automatically. Widgets, the runtime, and signals never
//! leave the UI thread.
//!
//! Run it with `cargo run -p drawen --example background_tasks`.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use drawen::{
    prelude::*,
    render::FontdueTextShaper,
    tasks::{TaskPool, UiDispatcher, UiSender},
};

const STEPS: u64 = 100;

fn main() -> Result<(), drawen_platform_winit::RunError> {
    drawen_platform_winit::run(build_app())
}

enum Message {
    Progress(f32),
    Finished(u64),
}

struct TaskState {
    pool: TaskPool,
    sender: UiSender<Message>,
    progress: Cell<f32>,
    status: RefCell<String>,
    busy: Cell<bool>,
}

impl TaskState {
    fn new(sender: UiSender<Message>) -> Self {
        Self {
            pool: TaskPool::new(2).expect("worker threads start"),
            sender,
            progress: Cell::new(0.0),
            status: RefCell::new(String::from("Idle")),
            busy: Cell::new(false),
        }
    }

    fn start(&self) {
        if self.busy.replace(true) {
            return;
        }
        self.progress.set(0.0);
        *self.status.borrow_mut() = String::from("Running");

        let progress_sender = self.sender.clone();
        let finish_sender = self.sender.clone();
        let handle = self.pool.spawn_with_progress(
            move |context| {
                let mut checksum = 0u64;
                for step in 0..STEPS {
                    if context.is_cancelled() {
                        return;
                    }
                    // Stand-in for decoding, parsing, or network work.
                    std::thread::sleep(Duration::from_millis(8));
                    checksum = checksum.wrapping_add(step * step);
                    context.report_units(step + 1, STEPS);
                }
                let _ = finish_sender.send(Message::Finished(checksum));
            },
            move |progress| {
                let _ = progress_sender.send(Message::Progress(progress.fraction().unwrap_or(0.0)));
            },
        );
        // The UI does not join; the dispatcher delivers the result.
        drop(handle);
    }
}

struct TaskView {
    state: Rc<TaskState>,
}

impl Widget for TaskView {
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
        let size = constraints.available_size();
        let (button, _) = context
            .layout_child(0, Constraints::loose(size))
            .expect("task view owns one button");
        LayoutResult::with_children(
            size,
            vec![ChildLayout::new(button, Point::new(24.0, 150.0))],
        )
    }

    fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
        context.fill_rect(bounds, Color::WHITE);
        let shaper = FontdueTextShaper::bundled();

        let title = shaper.layout(
            "Background work",
            &TextStyle::new(14.0, Color::rgba8(90, 100, 110, 255)),
            None,
        );
        context.draw_text(
            title,
            Point::new(bounds.origin.x + 24.0, bounds.origin.y + 24.0),
        );

        let status = self.state.status.borrow().clone();
        let status = shaper.layout(&status, &TextStyle::new(28.0, Color::BLACK), None);
        context.draw_text(
            status,
            Point::new(bounds.origin.x + 24.0, bounds.origin.y + 52.0),
        );

        let track = Rect::new(
            Point::new(bounds.origin.x + 24.0, bounds.origin.y + 100.0),
            Size::new(bounds.size.width() - 48.0, 10.0)
                .expect("the view is wider than its margins"),
        );
        context.fill_rect(track, Color::rgba8(228, 232, 238, 255));
        let progress = self.state.progress.get().clamp(0.0, 1.0);
        if progress > 0.0 {
            let filled = Rect::new(
                track.origin,
                Size::new(track.size.width() * progress, track.size.height())
                    .expect("progress is finite and non-negative"),
            );
            context.fill_rect(filled, Color::rgba8(52, 120, 210, 255));
        }

        let hint = shaper.layout(
            "The UI thread never joins a worker.",
            &TextStyle::new(13.0, Color::rgba8(120, 128, 138, 255)),
            None,
        );
        context.draw_text(
            hint,
            Point::new(bounds.origin.x + 24.0, bounds.origin.y + 124.0),
        );
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

fn build_app() -> RuntimeApp {
    let (dispatcher, sender) = UiDispatcher::unbound();
    let state = Rc::new(TaskState::new(sender));

    let runtime = UiRuntime::build(
        TaskView {
            state: Rc::clone(&state),
        },
        |root| {
            root.add_with(Button::new(), |button| {
                button.on(Button::activated, {
                    let state = Rc::clone(&state);
                    move |()| state.start()
                });
                button.add(Text::label("Run 100 steps"));
            });
        },
    );

    RuntimeApp::new(
        "Drawen background tasks",
        Size::new_clamped(480.0, 240.0),
        runtime,
    )
    .with_dispatcher(dispatcher, move |runtime, message| {
        match message {
            Message::Progress(fraction) => state.progress.set(fraction),
            Message::Finished(checksum) => {
                state.busy.set(false);
                *state.status.borrow_mut() = format!("Checksum {checksum}");
            }
        }
        runtime.invalidate_paint();
    })
}
