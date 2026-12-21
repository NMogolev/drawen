//! Reusable widget recipes: one icon-button stratagem, many gems.
//!
//! The toolbar buttons are not hand-built three times. One `Stratagem`
//! declares the composition (icon + label inside a styled button) with typed
//! slots; each toolbar entry is a cheap `Gem` value, and `fork` replaces a
//! slot for one instance at placement time. `UiRuntime::place` is the
//! framework calling the gem: the recipe expands into ordinary widgets, and
//! the per-instance `activated` signal comes back through the placed output.
//!
//! Slot keys returned by `Slots::add` make the forks compile-time checked:
//! forking the `String` label with a number would not compile.
//!
//! Run it with `cargo run -p drawen --example stratagem_app`.

use std::sync::Arc;

use drawen::{
    Binding, Button, Color, Column, Constraints, Image, LightTheme, Property, Row, Size, SlotKey,
    Slots, Spacer, Stratagem, Styled, Subscription, Text, UiEnvironment, UiRuntime,
    platform::{WindowAction, WindowApplication, WindowEvent, WindowOptions, WindowPresentation},
    render::{DisplayList, FrameDamage, PaintContext, RasterImage, TextStyle},
};

fn main() -> Result<(), drawen_platform_winit::RunError> {
    drawen_platform_winit::run(StratagemApp::new())
}

/// Per-instance handles the recipe exposes through `set_output`.
struct IconButton {
    activated: drawen::Signal<()>,
}

/// The declaration plus its typed keys, so call sites fork without strings.
struct IconButtonRecipe {
    stratagem: Stratagem,
    label: SlotKey<String>,
    icon: SlotKey<Arc<RasterImage>>,
}

/// One declaration for every icon-plus-label button in the application.
///
/// Slots are typed by their values: `label` is a `String`, `icon` a shared
/// raster. The recipe reads them through the captured keys, builds ordinary
/// widgets, and hands the button's own `activated` signal back as this
/// instance's output.
fn icon_button() -> IconButtonRecipe {
    let mut slots = Slots::new();
    let label = slots.add("label", String::from("Save"));
    let icon = slots.add("icon", solid_icon([40, 120, 200, 255]));
    let stratagem = Stratagem::new("icon-button", slots, {
        let label = label.clone();
        let icon = icon.clone();
        move |context| {
            let label = context.slot(&label)?;
            let icon = context.slot(&icon)?;

            let button = Button::new();
            let activated = button.activated();
            let root = context.append(Styled::new(button).with_class("toolbar-button"))?;
            let row = context.append_to(root, Row::new())?;
            context.append_to(row, Image::new(icon))?;
            context.append_to(row, Spacer::horizontal(6.0))?;
            context.append_to(row, Text::styled(label, TextStyle::new(14.0, Color::BLACK)))?;

            context.set_output(IconButton { activated });
            Ok(root)
        }
    });
    IconButtonRecipe {
        stratagem,
        label,
        icon,
    }
}

/// A small procedural icon so the example needs no asset files.
fn solid_icon(rgba: [u8; 4]) -> Arc<RasterImage> {
    let side = 16_u32;
    let pixels = rgba.repeat((side * side) as usize);
    Arc::new(RasterImage::new(side, side, pixels).expect("icon pixels match the dimensions"))
}

struct StratagemApp {
    runtime: UiRuntime,
    size: Size,
    _bindings: Vec<Binding>,
    _subscriptions: Vec<Subscription>,
}

impl StratagemApp {
    fn new() -> Self {
        // Styling stays in DSS: the recipe only assigns the class.
        let environment = UiEnvironment::from_dss(
            LightTheme,
            ".toolbar-button { padding: 8px; border-radius: 4px; background: #eef2f7; }",
        )
        .expect("example DSS is valid");
        let mut runtime = UiRuntime::with_environment(Column::new(), environment);
        let toolbar = runtime
            .append_child(runtime.root(), Row::new())
            .expect("root exists");

        let recipe = icon_button();
        let status = Property::new(String::from("Press a toolbar button."));
        let mut subscriptions = Vec::new();

        // Each entry is a gem value. Save keeps the defaults; the others fork
        // the label and icon for their instance only, through typed keys.
        let entries: [(&str, drawen::Gem); 3] = [
            ("Save", recipe.stratagem.gem()),
            (
                "Save as…",
                recipe
                    .stratagem
                    .gem()
                    .fork(&recipe.label, String::from("Save as…"))
                    .fork(&recipe.icon, solid_icon([90, 160, 90, 255])),
            ),
            (
                "Open",
                recipe
                    .stratagem
                    .gem()
                    .fork(&recipe.label, String::from("Open"))
                    .fork(&recipe.icon, solid_icon([200, 150, 50, 255])),
            ),
        ];
        for (index, (label, gem)) in entries.into_iter().enumerate() {
            if index > 0 {
                runtime
                    .append_child(toolbar, Spacer::horizontal(8.0))
                    .expect("toolbar exists");
            }
            let placed = runtime.place(toolbar, gem).expect("toolbar exists");
            let handles = placed
                .output::<IconButton>()
                .expect("the recipe exposes per-instance handles");
            subscriptions.push(handles.activated.subscribe({
                let status = status.clone();
                move |()| {
                    status.set(format!("Pressed: {label}"));
                }
            }));
        }

        // A live readout bound to application state, exactly as in bound_app.
        let readout = Text::styled(
            "Press a toolbar button.",
            TextStyle::new(16.0, Color::BLACK),
        );
        let readout_text = readout.text().expect("styled text is property-driven");
        runtime
            .append_child(runtime.root(), readout)
            .expect("root exists");
        let binding = runtime.bind_layout(&readout_text, &status);

        let size = Size::new(480.0, 160.0).expect("window size is valid");
        runtime
            .layout(Constraints::tight(size).expect("window constraints are valid"))
            .expect("layout succeeds");

        Self {
            runtime,
            size,
            _bindings: vec![binding],
            _subscriptions: subscriptions,
        }
    }

    fn layout(&mut self, size: Size) {
        self.size = size;
        if let Ok(constraints) = Constraints::tight(size) {
            let _ = self.runtime.layout(constraints);
        }
    }
}

impl WindowApplication for StratagemApp {
    fn window_options(&self) -> WindowOptions {
        WindowOptions::new("Drawen stratagems", self.size)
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
                // The bound status property wakes redraws itself.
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
            | WindowEvent::RedrawRequested => WindowAction::None,
        }
    }

    fn presentation_changed(&mut self, presentation: WindowPresentation) -> WindowAction {
        self.runtime.set_presented(presentation.is_presented());
        WindowAction::None
    }

    fn motion_preference_changed(&mut self, reduced_motion: bool) -> WindowAction {
        self.runtime
            .environment_mut()
            .set_animations_enabled(!reduced_motion);
        self.runtime.settle_animations();
        WindowAction::RequestRedraw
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
