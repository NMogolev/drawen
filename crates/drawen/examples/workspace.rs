//! An interactive desktop-workspace vertical slice.
//!
//! Run with `cargo run -p drawen --example workspace`. Every user edit (tab
//! activation, splitter resize, drag-to-dock, floating windows) auto-persists
//! `workspace-layout.json` beside the workspace `Cargo.toml` through the
//! user-only `changed()` signals; Undo/Redo swap cheap layout snapshots, and
//! Restore validates and applies the file without serializing live widgets.

use std::{
    cell::{Cell, RefCell},
    fs,
    path::PathBuf,
    rc::Rc,
};

use drawen::{
    Button, ChildLayout, Color, Constraints, Date, DatePicker, DockArea, DocumentId, FloatingHost,
    LayoutContext, LayoutNode, LayoutResult, PanelId, PanelMeta, Point, Rect, Size, Subscription,
    TreeNode, TreeView, UiEnvironment, UiRuntime, Widget, WorkspaceHistory, WorkspaceLayout,
    platform::{
        WindowAction, WindowApplication, WindowEvent, WindowOptions, WindowPresentation, action_for,
    },
    render::{DisplayList, FontdueTextShaper, FrameDamage, PaintContext, TextStyle},
};

const TOOLBAR_HEIGHT: f32 = 44.0;
const TOOLBAR_BUTTON_WIDTH: f32 = 130.0;

fn main() -> Result<(), drawen_platform_winit::RunError> {
    drawen_platform_winit::run(WorkspaceDemo::new())
}

struct WorkspaceDemo {
    runtime: UiRuntime,
    size: Size,
    layout: Rc<RefCell<WorkspaceLayout>>,
    layout_path: PathBuf,
    relayout: Rc<Cell<bool>>,
    _subscriptions: Vec<Subscription>,
}

impl WorkspaceDemo {
    #[allow(clippy::too_many_lines)]
    fn new() -> Self {
        let size = Size::new(1_120.0, 720.0).expect("initial window size is valid");
        let layout_path = PathBuf::from("workspace-layout.json");
        let layout = Rc::new(RefCell::new(
            load_layout(&layout_path).unwrap_or_else(default_layout),
        ));
        let mut runtime = UiRuntime::new(WorkspaceShell);
        let root = runtime.root();
        let mut subscriptions = Vec::new();
        let relayout = Rc::new(Cell::new(false));

        let save = Button::new();
        subscriptions.push({
            let layout = Rc::clone(&layout);
            let layout_path = layout_path.clone();
            save.activated()
                .subscribe(move |()| save_layout(&layout.borrow(), &layout_path))
        });
        let save = runtime.append_child(root, save).expect("root exists");
        runtime
            .append_child(save, label("Save", 13.0, Color::WHITE))
            .expect("save button exists");

        let restore = Button::new();
        subscriptions.push({
            let layout = Rc::clone(&layout);
            let layout_path = layout_path.clone();
            let relayout = Rc::clone(&relayout);
            restore.activated().subscribe(move |()| {
                if let Some(restored) = load_layout(&layout_path) {
                    *layout.borrow_mut() = restored;
                    relayout.set(true);
                    println!("Workspace restored from {}", layout_path.display());
                }
            })
        });
        let restore = runtime.append_child(root, restore).expect("root exists");
        runtime
            .append_child(restore, label("Restore", 13.0, Color::WHITE))
            .expect("restore button exists");

        // Undo/redo swap cheap Arc-shared snapshots; the button closures flag a
        // relayout that `window_event` applies after dispatching the click.
        let history = Rc::new(RefCell::new(WorkspaceHistory::new(64)));
        let last = Rc::new(RefCell::new(layout.borrow().clone()));
        let undo = Button::new();
        subscriptions.push({
            let layout = Rc::clone(&layout);
            let history = Rc::clone(&history);
            let last = Rc::clone(&last);
            let relayout = Rc::clone(&relayout);
            undo.activated().subscribe(move |()| {
                let current = layout.borrow().clone();
                if let Some(previous) = history.borrow_mut().undo(current) {
                    *layout.borrow_mut() = previous;
                    *last.borrow_mut() = layout.borrow().clone();
                    relayout.set(true);
                }
            })
        });
        let undo = runtime.append_child(root, undo).expect("root exists");
        runtime
            .append_child(undo, label("Undo", 13.0, Color::WHITE))
            .expect("undo button exists");
        let redo = Button::new();
        subscriptions.push({
            let layout = Rc::clone(&layout);
            let history = Rc::clone(&history);
            let last = Rc::clone(&last);
            let relayout = Rc::clone(&relayout);
            redo.activated().subscribe(move |()| {
                let current = layout.borrow().clone();
                if let Some(next) = history.borrow_mut().redo(current) {
                    *layout.borrow_mut() = next;
                    *last.borrow_mut() = layout.borrow().clone();
                    relayout.set(true);
                }
            })
        });
        let redo = runtime.append_child(root, redo).expect("root exists");
        runtime
            .append_child(redo, label("Redo", 13.0, Color::WHITE))
            .expect("redo button exists");

        // Every user-driven change records the pre-change snapshot, refreshes
        // the cached clone, and auto-persists. Programmatic edits stay silent.
        let persist = {
            let layout = Rc::clone(&layout);
            let layout_path = layout_path.clone();
            let history = Rc::clone(&history);
            let last = Rc::clone(&last);
            move || {
                history.borrow_mut().record(last.borrow().clone());
                *last.borrow_mut() = layout.borrow().clone();
                save_layout(&layout.borrow(), &layout_path);
            }
        };

        let mut dock_area = DockArea::new(Rc::clone(&layout));
        dock_area
            .register_panel_with(
                PanelId::from("project"),
                PanelMeta::default().with_title("Project"),
            )
            .expect("every dock item is registered once");
        dock_area
            .register_panel_with(
                PanelId::from("inspector"),
                PanelMeta::default().with_title("Inspector"),
            )
            .expect("every dock item is registered once");
        for document in ["welcome", "scene", "notes"] {
            dock_area
                .register_document(DocumentId::from(document))
                .expect("every dock item is registered once");
        }
        subscriptions.push({
            let persist = persist.clone();
            dock_area.changed().subscribe(move |_change| persist())
        });
        subscriptions.push(
            dock_area
                .failed()
                .subscribe(move |error| eprintln!("Workspace transaction failed: {error}")),
        );
        let dock = runtime.append_child(root, dock_area).expect("root exists");
        append_project_panel(&mut runtime, dock, &mut subscriptions);
        let inspector = append_panel(
            &mut runtime,
            dock,
            "Inspector",
            "",
            Color::rgba8(73, 55, 88, 255),
        );
        // A calendar in the Inspector panel: the widget never reads the
        // platform clock, so the demo supplies the initial date.
        let picker = DatePicker::with_month(2026, 11)
            .with_value(Date::new(2026, 11, 27).expect("demo date is valid"));
        subscriptions.push(picker.changed().subscribe(move |date| {
            println!(
                "Deadline: {}",
                date.map_or_else(|| "<none>".to_owned(), |d| d.to_string())
            );
        }));
        runtime
            .append_child(inspector, picker)
            .expect("inspector panel exists");
        append_panel(
            &mut runtime,
            dock,
            "Welcome",
            "Drawen workspace\n\nSwitch tabs and drag the splitters.",
            Color::rgba8(45, 81, 70, 255),
        );
        append_panel(
            &mut runtime,
            dock,
            "Scene",
            "Scene.graph\n\nCamera\nLight\nMesh",
            Color::rgba8(70, 75, 50, 255),
        );
        append_panel(
            &mut runtime,
            dock,
            "Notes",
            "Stage 4: vertical slice\n\nWorkspace state is saved as JSON.",
            Color::rgba8(75, 55, 45, 255),
        );

        // A transparent overlay above the dock presents floated panels and
        // documents as real retained windows sharing the same layout.
        let mut host = FloatingHost::new(Rc::clone(&layout));
        host.register_panel_with_title(PanelId::from("project"), "Project")
            .expect("every host item is registered once");
        host.register_panel_with_title(PanelId::from("inspector"), "Inspector")
            .expect("every host item is registered once");
        for document in ["welcome", "scene", "notes"] {
            host.register_document(DocumentId::from(document))
                .expect("every host item is registered once");
        }
        subscriptions.push({
            let persist = persist.clone();
            host.changed().subscribe(move |_change| persist())
        });
        subscriptions.push(
            host.failed()
                .subscribe(move |error| eprintln!("Floating transaction failed: {error}")),
        );
        let host = runtime.append_child(root, host).expect("root exists");
        append_panel(
            &mut runtime,
            host,
            "Project",
            "Drag me by the header.\nDouble-click to redock.",
            Color::rgba8(44, 66, 89, 255),
        );
        append_panel(
            &mut runtime,
            host,
            "Inspector",
            "Floating inspector.",
            Color::rgba8(73, 55, 88, 255),
        );
        append_panel(
            &mut runtime,
            host,
            "Welcome",
            "Floating document.",
            Color::rgba8(45, 81, 70, 255),
        );
        append_panel(
            &mut runtime,
            host,
            "Scene",
            "Floating document.",
            Color::rgba8(70, 75, 50, 255),
        );
        append_panel(
            &mut runtime,
            host,
            "Notes",
            "Floating document.",
            Color::rgba8(75, 55, 45, 255),
        );

        let mut app = Self {
            runtime,
            size,
            layout,
            layout_path,
            relayout,
            _subscriptions: subscriptions,
        };
        app.layout(size);
        app
    }

    fn layout(&mut self, size: Size) {
        self.size = size;
        if let Ok(constraints) = Constraints::tight(size) {
            let _ = self.runtime.layout(constraints);
        }
    }
}

impl Drop for WorkspaceDemo {
    fn drop(&mut self) {
        save_layout(&self.layout.borrow(), &self.layout_path);
    }
}

impl WindowApplication for WorkspaceDemo {
    fn window_options(&self) -> WindowOptions {
        WindowOptions::new("Drawen — Workspace", self.size)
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
                if self.relayout.replace(false) {
                    self.layout(self.size);
                }
                let mut action = WindowAction::None;
                for command in self.runtime.take_window_commands() {
                    action = action_for(command);
                }
                if action == WindowAction::None && self.runtime.take_redraw_request() {
                    action = WindowAction::RequestRedraw;
                }
                action
            }
            // Lifecycle changes only affect whether a frame is worth drawing;
            // the platform asks for a redraw when content becomes visible.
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

struct WorkspaceShell;

impl Widget for WorkspaceShell {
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
        let toolbar_height = size.height().min(TOOLBAR_HEIGHT);
        let button_width = size.width().min(TOOLBAR_BUTTON_WIDTH);
        let (save, _) = context
            .layout_child(0, tight(button_width, toolbar_height))
            .expect("save button is the first shell child");
        let (restore, _) = context
            .layout_child(1, tight(button_width, toolbar_height))
            .expect("restore button is the second shell child");
        let (undo, _) = context
            .layout_child(2, tight(button_width, toolbar_height))
            .expect("undo button is the third shell child");
        let (redo, _) = context
            .layout_child(3, tight(button_width, toolbar_height))
            .expect("redo button is the fourth shell child");
        let workspace_size = tight(size.width(), (size.height() - toolbar_height).max(0.0));
        let (workspace, _) = context
            .layout_child(4, workspace_size)
            .expect("dock area is the fifth shell child");
        let (floating, _) = context
            .layout_child(5, workspace_size)
            .expect("floating host is the sixth shell child");

        LayoutResult::with_children(
            size,
            vec![
                ChildLayout::new(save, Point::ZERO),
                ChildLayout::new(restore, Point::new(button_width, 0.0)),
                ChildLayout::new(undo, Point::new(button_width * 2.0, 0.0)),
                ChildLayout::new(redo, Point::new(button_width * 3.0, 0.0)),
                ChildLayout::new(workspace, Point::new(0.0, toolbar_height)),
                // The transparent floating overlay shares the dock's bounds.
                ChildLayout::new(floating, Point::new(0.0, toolbar_height)),
            ],
        )
    }

    fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
        context.fill_rect(bounds, Color::rgba8(25, 28, 34, 255));
        context.fill_rect(
            Rect::new(
                bounds.origin,
                Size::new(
                    bounds.size.width(),
                    TOOLBAR_HEIGHT.min(bounds.size.height()),
                )
                .expect("valid toolbar size"),
            ),
            Color::rgba8(37, 42, 50, 255),
        );
    }
}

struct Panel {
    title: &'static str,
    body: &'static str,
    color: Color,
}

impl Widget for Panel {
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
        let mut children = Vec::new();
        for index in 0..context.child_count() {
            let child_size = Size::new(
                (size.width() - 36.0).max(0.0),
                (size.height() - 76.0).max(0.0),
            )
            .expect("panel child size is valid");
            let (id, _) = context
                .layout_child(index, Constraints::loose(child_size))
                .expect("panel owns its children");
            children.push(ChildLayout::new(id, Point::new(18.0, 58.0)));
        }
        LayoutResult::with_children(size, children)
    }

    fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
        context.fill_rect(bounds, self.color);
        let shaper = FontdueTextShaper::bundled();
        context.draw_text(
            shaper.layout(self.title, &TextStyle::new(19.0, Color::WHITE), None),
            Point::new(bounds.origin.x + 18.0, bounds.origin.y + 18.0),
        );
        context.draw_text(
            shaper.layout(
                self.body,
                &TextStyle::new(14.0, Color::rgba8(230, 235, 240, 255)),
                None,
            ),
            Point::new(bounds.origin.x + 18.0, bounds.origin.y + 58.0),
        );
    }
}

fn default_layout() -> WorkspaceLayout {
    WorkspaceLayout::new(LayoutNode::split(
        drawen::DockAxis::Horizontal,
        0.22,
        LayoutNode::Panel {
            id: PanelId::from("project"),
        },
        LayoutNode::split(
            drawen::DockAxis::Horizontal,
            0.72,
            LayoutNode::documents(vec![
                DocumentId::from("welcome"),
                DocumentId::from("scene"),
                DocumentId::from("notes"),
            ]),
            LayoutNode::Panel {
                id: PanelId::from("inspector"),
            },
        ),
    ))
    .expect("built-in layout is valid")
}

fn load_layout(path: &PathBuf) -> Option<WorkspaceLayout> {
    let json = match fs::read_to_string(path) {
        Ok(json) => json,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            eprintln!("Could not read {}: {error}", path.display());
            return None;
        }
    };
    match WorkspaceLayout::from_json(&json) {
        Ok(layout) => Some(layout),
        Err(error) => {
            eprintln!("Could not restore {}: {error}", path.display());
            None
        }
    }
}

fn save_layout(layout: &WorkspaceLayout, path: &PathBuf) {
    match layout.to_json() {
        Ok(json) => match fs::write(path, json) {
            Ok(()) => println!("Workspace saved to {}", path.display()),
            Err(error) => eprintln!("Could not save {}: {error}", path.display()),
        },
        Err(error) => eprintln!("Could not serialize the workspace JSON: {error}"),
    }
}

fn append_panel(
    runtime: &mut UiRuntime,
    parent: drawen::WidgetId,
    title: &'static str,
    body: &'static str,
    color: Color,
) -> drawen::WidgetId {
    runtime
        .append_child(parent, Panel { title, body, color })
        .expect("dock area exists")
}

/// Fills the Project panel with a live tree: selection and activation are
/// ordinary signals, so the demo just reports them.
fn append_project_panel(
    runtime: &mut UiRuntime,
    dock: drawen::WidgetId,
    subscriptions: &mut Vec<Subscription>,
) {
    let project = append_panel(runtime, dock, "Project", "", Color::rgba8(44, 66, 89, 255));
    let tree = TreeView::new().with_roots(vec![
        TreeNode::new("assets", "assets")
            .child(TreeNode::new("textures", "textures"))
            .child(TreeNode::new("audio", "audio")),
        TreeNode::new("scenes", "scenes").child(TreeNode::new("main", "main.graph")),
        TreeNode::new("materials", "materials"),
    ]);
    subscriptions.push(tree.changed().subscribe(move |id| {
        println!("Project selection: {}", id.as_deref().unwrap_or("<none>"));
    }));
    subscriptions.push(
        tree.activated()
            .subscribe(move |id| println!("Project open: {id}")),
    );
    runtime
        .append_child(project, tree)
        .expect("project panel exists");
}

fn label(text: &str, size: f32, color: Color) -> drawen::Text {
    drawen::Text::new(FontdueTextShaper::bundled().layout(text, &TextStyle::new(size, color), None))
}

fn available_size(constraints: Constraints) -> Size {
    let max = constraints.max();
    let min = constraints.min();
    let width = if max.width().is_finite() {
        max.width()
    } else {
        min.width()
    };
    let height = if max.height().is_finite() {
        max.height()
    } else {
        min.height()
    };
    constraints.constrain(Size::new(width, height).expect("constraint extents are valid"))
}

fn tight(width: f32, height: f32) -> Constraints {
    Constraints::tight(Size::new(width, height).expect("shell child bounds are valid"))
        .expect("shell constraints are valid")
}
