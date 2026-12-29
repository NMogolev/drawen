//! Contextual keyboard focus indicators.
//!
//! The runtime paints one focus marker for the focused control, and
//! `focus-style` picks its shape. This app prefers the leading bar app-wide
//! (`:root { focus-style: bar; }`), keeps the classic ring on buttons through
//! DSS, overrides one button to an underline at runtime, and lets the text
//! field paint its own focus state (a tinted border). The service list opts
//! into the panel border through DSS — a rounded accent outline hugging its
//! bounds, like a focused code view — while still painting its cursor row
//! with a tint and a leading accent bar.
//!
//! Tab and Shift+Tab move the focus; arrow keys move the list cursor.
//!
//! Run it with `cargo run -p drawen --example focus_styles`.

use drawen::{
    Color,
    Constraints,
    LayoutContext,
    LayoutResult,
    Point,
    Rect,
    Size,
    UiEnvironment,
    UiRuntime,
    Widget,
    layout::{ChildLayout, Column, SizedBox},
    platform::Clipboard,
    theme::{FocusStyle, LightTheme},
    widgets::{Button, Checkbox, Text, TextField, VirtualDataSource, VirtualList},
    platform::{WindowAction, WindowApplication, WindowEvent, WindowOptions, WindowPresentation},
    render::{DisplayList, FontdueTextShaper, FrameDamage, PaintContext, TextStyle},
};

fn main() -> Result<(), drawen_platform_winit::RunError> {
    drawen_platform_winit::run(FocusApp::new())
}

const FOCUS_DSS: &str = r"
    :root { focus-style: bar; }
    button { focus-style: ring; }
    virtual-list { focus-style: border; }
";

/// The service list behind the demo: plain rows, no widget state.
struct Services;

impl VirtualDataSource for Services {
    fn row_count(&self) -> usize {
        60
    }

    fn row_key(&self, row: usize) -> u64 {
        u64::try_from(row).expect("demo rows fit u64")
    }

    fn row_text(&self, row: usize, buffer: &mut String) {
        use std::fmt::Write;
        write!(buffer, "Service {row:02} — running").expect("writing to a String cannot fail");
    }
}

/// Paints the surface and the intro text, and places the control column.
struct FocusView;

impl Widget for FocusView {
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
        let (column, _) = context
            .layout_child(0, Constraints::loose(size))
            .expect("focus view owns one column");
        LayoutResult::with_children(
            size,
            vec![ChildLayout::new(column, Point::new(24.0, 104.0))],
        )
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        context.fill_rect(bounds, theme.surface());
        let shaper = FontdueTextShaper::bundled();
        let muted = theme.muted_foreground();

        let title = shaper.layout("Drawen focus styles", &TextStyle::new(14.0, muted), None);
        context.draw_text(
            title,
            Point::new(bounds.origin.x + 24.0, bounds.origin.y + 24.0),
        );
        for (line, y) in [
            "Tab moves focus. Buttons keep the ring; the second button is",
            "overridden to an underline. The field tints its border; the list",
            "hugs an accent border and marks its cursor row with a tint and bar.",
        ]
        .iter()
        .zip([48.0, 64.0, 80.0])
        {
            let layout = shaper.layout(line, &TextStyle::new(12.0, muted), None);
            context.draw_text(
                layout,
                Point::new(bounds.origin.x + 24.0, bounds.origin.y + y),
            );
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

struct FocusApp {
    runtime: UiRuntime,
    size: Size,
}

impl FocusApp {
    fn new() -> Self {
        let environment =
            UiEnvironment::from_dss(LightTheme, FOCUS_DSS).expect("focus demo DSS is valid");
        let mut runtime = UiRuntime::with_environment(FocusView, environment);
        let column = Column::new().with_gap(12.0);
        let column = runtime
            .append_child(runtime.root(), column)
            .expect("root exists");

        let ring = Button::new();
        let ring = runtime.append_child(column, ring).expect("column exists");
        runtime
            .append_child(
                ring,
                Text::styled(
                    "Ring — the DSS button rule",
                    TextStyle::new(14.0, Color::BLACK),
                ),
            )
            .expect("button exists");

        let underline = Button::new();
        let underline = runtime
            .append_child(column, underline)
            .expect("column exists");
        runtime
            .append_child(
                underline,
                Text::styled(
                    "Underline — runtime override",
                    TextStyle::new(14.0, Color::BLACK),
                ),
            )
            .expect("button exists");
        runtime
            .set_focus_style(underline, FocusStyle::Underline)
            .expect("button is live");

        let checkbox = Checkbox::new();
        let checkbox = runtime
            .append_child(column, checkbox)
            .expect("column exists");
        runtime
            .append_child(
                checkbox,
                Text::styled(
                    "Bar — the :root default",
                    TextStyle::new(14.0, Color::BLACK),
                ),
            )
            .expect("checkbox exists");

        let field = TextField::with_text("The border tints on focus");
        runtime.append_child(column, field).expect("column exists");

        let list = VirtualList::new(Services, 28.0);
        let list_box = SizedBox::new(Some(472.0), Some(220.0));
        let list_box = runtime
            .append_child(column, list_box)
            .expect("column exists");
        runtime
            .append_child(list_box, list)
            .expect("sized box exists");

        let size = Size::new(520.0, 560.0);
        runtime
            .layout(Constraints::tight(size).expect("window constraints are valid"))
            .expect("layout succeeds");

        Self { runtime, size }
    }

    fn layout(&mut self, size: Size) {
        self.size = size;
        if let Ok(constraints) = Constraints::tight(size) {
            let _ = self.runtime.layout(constraints);
        }
    }
}

impl WindowApplication for FocusApp {
    fn window_options(&self) -> WindowOptions {
        WindowOptions::new("Drawen focus styles", self.size)
    }

    fn attach_clipboard(&mut self, clipboard: Box<dyn Clipboard>) {
        self.runtime.set_clipboard(clipboard);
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
                if self.runtime.take_redraw_request() {
                    WindowAction::RequestRedraw
                } else {
                    WindowAction::None
                }
            }
            WindowEvent::Visible(_) | WindowEvent::Minimized(_) | WindowEvent::Occluded(_) => {
                WindowAction::None
            }
            WindowEvent::Maximized(_) | WindowEvent::Fullscreen(_) => WindowAction::RequestRedraw,
            WindowEvent::Notification(_)
            | WindowEvent::Tray(_)
            | WindowEvent::ScaleFactorChanged(_)
            | WindowEvent::Moved(_)
            | WindowEvent::HoveredFile(_)
            | WindowEvent::DroppedFile(_)
            | WindowEvent::HoveredFileCancelled
            | WindowEvent::RedrawRequested
            | _ => WindowAction::None,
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
