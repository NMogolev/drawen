use std::{cell::RefCell, collections::HashMap, rc::Rc, time::Instant};

use drawen_core::{
    Constraints, CursorIcon, InputEvent, Point, PointerButton, PointerId, Rect, Size,
};
use drawen_render::PaintContext;
use drawen_ui::{
    Accessibility, AccessibilityRole, ChildLayout, DssStyle, EventContext, EventPhase, EventStatus,
    LayoutContext, LayoutResult, Property, PropertyRegistration, Signal, StyleTarget,
    UiEnvironment, Widget,
};
use drawen_workspace::{
    DocumentId, DocumentPresentation, LayoutNode, PanelId, WorkspaceBounds, WorkspaceError,
    WorkspaceLayout,
};

use crate::dock_area::{DockAreaError, DockItem};
use crate::tab_strip;

const HEADER_MIN_HEIGHT: f32 = 28.0;
const CLOSE_SIZE: f32 = 16.0;
const RESIZE_EXTENT: f32 = 6.0;
const MIN_WINDOW_WIDTH: f32 = 120.0;
const MIN_WINDOW_HEIGHT: f32 = 80.0;
const DRAG_THRESHOLD: f32 = 4.0;
const DOUBLE_CLICK_MS: u128 = 400;
const CASCADE_ORIGIN: f32 = 40.0;
const CASCADE_STEP: f32 = 24.0;
const CASCADE_WIDTH: f32 = 320.0;
const CASCADE_HEIGHT: f32 = 220.0;

/// A user-driven change to a floating window, reported by
/// [`FloatingHost::changed`]. Programmatic layout transactions never emit it.
#[derive(Clone, Debug, PartialEq)]
pub enum FloatingChange {
    /// The user finished moving a window.
    Moved {
        /// The moved item.
        item: DockItem,
        /// Committed logical origin.
        x: f32,
        /// Committed logical origin.
        y: f32,
    },
    /// The user finished resizing a window.
    Resized {
        /// The resized item.
        item: DockItem,
        /// Committed width.
        width: f32,
        /// Committed height.
        height: f32,
    },
    /// The user raised a window above its siblings.
    Raised(DockItem),
    /// The user closed a window (hid the panel or closed the document).
    Closed(DockItem),
    /// The user double-clicked a header, returning the item to the dock.
    Redocked(DockItem),
}

/// Which edge or corner a resize drag grabbed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ResizeEdge {
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl ResizeEdge {
    fn cursor(self) -> CursorIcon {
        match self {
            Self::Left | Self::Right => CursorIcon::EwResize,
            Self::Top | Self::Bottom => CursorIcon::NsResize,
            Self::TopLeft | Self::BottomRight => CursorIcon::NwseResize,
            Self::TopRight | Self::BottomLeft => CursorIcon::NeswResize,
        }
    }
}

#[derive(Clone, Debug)]
struct Window {
    item: DockItem,
    bounds: Rect,
    header: Rect,
    close: Rect,
    content: Rect,
    z: i32,
    /// False for docked documents shown as cascade windows under
    /// [`DocumentPresentation::Freeform`]; the first drag persists them.
    persisted: bool,
}

#[derive(Clone, Debug)]
enum Drag {
    Idle,
    Move {
        pointer: PointerId,
        item: DockItem,
        grab: Point,
        start: WorkspaceBounds,
        moved: bool,
    },
    Resize {
        pointer: PointerId,
        item: DockItem,
        edge: ResizeEdge,
        start: WorkspaceBounds,
        origin: Point,
        changed: bool,
    },
}

/// Presents the floating side of a shared [`WorkspaceLayout`] as retained
/// child windows with real z-order.
///
/// The host is a transparent overlay: append it after a [`crate::DockArea`]
/// sharing the same layout and give it the same bounds, so panels dragged out
/// of the dock appear here while the dock stays interactive underneath.
/// Register items exactly like the dock area: each registered item binds the
/// direct child at the same index. Floating panels and free-form documents
/// come from [`WorkspaceLayout::floating`] and
/// [`WorkspaceLayout::freeform_documents`]; when a document region uses
/// [`DocumentPresentation::Freeform`], its docked documents are additionally
/// shown as cascade windows, and dragging one persists it as free-form.
///
/// Headers drag to move (double click redocks), edges and corners resize,
/// pressing a window raises it, and the header close button hides the panel
/// or closes the document. Every user edit applies one workspace transaction
/// and emits [`Self::changed`]; failures surface through [`Self::failed`].
pub struct FloatingHost {
    layout: Rc<RefCell<WorkspaceLayout>>,
    items: Vec<DockItem>,
    titles: HashMap<PanelId, String>,
    changed: Signal<FloatingChange>,
    failed: Signal<WorkspaceError>,
    /// Bumped by programmatic helpers so the runtime reprojects windows.
    revision: Property<u64>,
    size: Size,
    windows: Vec<Window>,
    drag: Drag,
    hovered_close: Option<usize>,
    last_cursor: Option<CursorIcon>,
    last_click: Option<(Instant, Point)>,
}

impl FloatingHost {
    /// Creates a host projecting the floating side of `layout`.
    #[must_use]
    pub fn new(layout: Rc<RefCell<WorkspaceLayout>>) -> Self {
        Self {
            layout,
            items: Vec::new(),
            titles: HashMap::new(),
            changed: Signal::new(),
            failed: Signal::new(),
            revision: Property::new(0),
            size: Size::ZERO,
            windows: Vec::new(),
            drag: Drag::Idle,
            hovered_close: None,
            last_cursor: None,
            last_click: None,
        }
    }

    /// Returns the layout projected by this host.
    #[must_use]
    pub fn workspace_layout(&self) -> &Rc<RefCell<WorkspaceLayout>> {
        &self.layout
    }

    /// Binds the next direct child to `panel`.
    ///
    /// # Errors
    ///
    /// Returns [`DockAreaError::DuplicateItem`] when `panel` is already bound.
    pub fn register_panel(&mut self, panel: PanelId) -> Result<(), DockAreaError> {
        self.register_item(DockItem::Panel(panel))
    }

    /// Binds the next direct child to `panel` with a window title.
    ///
    /// # Errors
    ///
    /// Returns [`DockAreaError::DuplicateItem`] when `panel` is already bound.
    pub fn register_panel_with_title(
        &mut self,
        panel: PanelId,
        title: impl Into<String>,
    ) -> Result<(), DockAreaError> {
        self.register_item(DockItem::Panel(panel.clone()))?;
        self.titles.insert(panel, title.into());
        Ok(())
    }

    /// Binds the next direct child to `document`.
    ///
    /// # Errors
    ///
    /// Returns [`DockAreaError::DuplicateItem`] when `document` is already bound.
    pub fn register_document(&mut self, document: DocumentId) -> Result<(), DockAreaError> {
        self.register_item(DockItem::Document(document))
    }

    fn register_item(&mut self, item: DockItem) -> Result<(), DockAreaError> {
        if self.items.contains(&item) {
            return Err(DockAreaError::DuplicateItem(item));
        }
        self.items.push(item);
        Ok(())
    }

    /// Returns a signal emitted after every user-driven window change.
    #[must_use]
    pub fn changed(&self) -> Signal<FloatingChange> {
        self.changed.clone()
    }

    /// Returns a signal emitted when a user transaction fails.
    #[must_use]
    pub fn failed(&self) -> Signal<WorkspaceError> {
        self.failed.clone()
    }

    fn label(&self, item: &DockItem) -> String {
        match item {
            DockItem::Panel(id) => self
                .titles
                .get(id)
                .cloned()
                .unwrap_or_else(|| id.as_str().to_owned()),
            DockItem::Document(id) => id.as_str().to_owned(),
        }
    }

    fn set_cursor(&mut self, context: &mut EventContext<'_>, cursor: CursorIcon) {
        if self.last_cursor != Some(cursor) {
            self.last_cursor = Some(cursor);
            context.request_cursor(cursor);
        }
    }

    /// Topmost window whose full bounds contain `position`.
    fn window_at(&self, position: Point) -> Option<usize> {
        self.windows
            .iter()
            .enumerate()
            .filter(|(_, window)| window.bounds.contains(position))
            .max_by_key(|(_, window)| window.z)
            .map(|(index, _)| index)
    }

    fn resize_edge(bounds: Rect, position: Point) -> Option<ResizeEdge> {
        if !bounds.contains(position) {
            return None;
        }
        let left = position.x - bounds.origin.x < RESIZE_EXTENT;
        let right = bounds.right() - position.x < RESIZE_EXTENT;
        let top = position.y - bounds.origin.y < RESIZE_EXTENT;
        let bottom = bounds.bottom() - position.y < RESIZE_EXTENT;
        match (left, right, top, bottom) {
            (true, _, true, _) => Some(ResizeEdge::TopLeft),
            (_, true, true, _) => Some(ResizeEdge::TopRight),
            (true, _, _, true) => Some(ResizeEdge::BottomLeft),
            (_, true, _, true) => Some(ResizeEdge::BottomRight),
            (true, _, _, _) => Some(ResizeEdge::Left),
            (_, true, _, _) => Some(ResizeEdge::Right),
            (_, _, true, _) => Some(ResizeEdge::Top),
            (_, _, _, true) => Some(ResizeEdge::Bottom),
            _ => None,
        }
    }

    fn bounds_of(&self, item: &DockItem) -> Option<WorkspaceBounds> {
        let layout = self.layout.borrow();
        match item {
            DockItem::Panel(panel) => layout
                .floating()
                .iter()
                .find(|floating| &floating.id == panel)
                .map(|floating| floating.bounds),
            DockItem::Document(document) => layout
                .freeform_documents()
                .iter()
                .find(|floating| &floating.id == document)
                .map(|floating| floating.bounds),
        }
    }

    fn move_item(&mut self, item: &DockItem, x: f32, y: f32) -> Result<(), WorkspaceError> {
        let mut layout = self.layout.borrow_mut();
        match item {
            DockItem::Panel(panel) => layout.move_floating_panel(panel, x, y),
            DockItem::Document(document) => layout.move_floating_document(document, x, y),
        }
    }

    fn resize_item(
        &mut self,
        item: &DockItem,
        width: f32,
        height: f32,
    ) -> Result<(), WorkspaceError> {
        let mut layout = self.layout.borrow_mut();
        match item {
            DockItem::Panel(panel) => layout.resize_floating_panel(panel, width, height),
            DockItem::Document(document) => {
                layout.resize_floating_document(document, width, height)
            }
        }
    }

    fn raise_item(&mut self, item: &DockItem) -> Result<(), WorkspaceError> {
        let mut layout = self.layout.borrow_mut();
        match item {
            DockItem::Panel(panel) => layout.bring_panel_to_front(panel),
            DockItem::Document(document) => layout.bring_document_to_front(document),
        }
    }

    /// Persists a cascade document as a free-form window at its current bounds.
    fn persist_cascade(
        &mut self,
        document: &DocumentId,
        bounds: Rect,
    ) -> Result<(), WorkspaceError> {
        let workspace = WorkspaceBounds::new(
            bounds.origin.x,
            bounds.origin.y,
            bounds.size.width(),
            bounds.size.height(),
        )?;
        self.layout.borrow_mut().float_document(document, workspace)
    }

    #[allow(clippy::too_many_lines)]
    fn press_window(
        &mut self,
        index: usize,
        pointer: &drawen_core::PointerEvent,
        context: &mut EventContext<'_>,
    ) -> EventStatus {
        let window = self.windows[index].clone();
        context.request_focus();
        // Close button.
        if window.close.contains(pointer.position) {
            let result = match &window.item {
                DockItem::Panel(panel) => self.layout.borrow_mut().hide_panel(panel),
                DockItem::Document(document) => self.layout.borrow_mut().close_document(document),
            };
            match result {
                Ok(()) => {
                    self.changed.emit(&FloatingChange::Closed(window.item));
                    context.request_layout();
                }
                Err(error) => self.failed.emit(&error),
            }
            return EventStatus::Handled;
        }
        // Resize edges win over the header drag.
        if let Some(edge) = Self::resize_edge(window.bounds, pointer.position) {
            let start = self.bounds_of(&window.item).unwrap_or_else(|| {
                WorkspaceBounds::new(
                    window.bounds.origin.x,
                    window.bounds.origin.y,
                    window.bounds.size.width(),
                    window.bounds.size.height(),
                )
                .expect("projected window bounds are valid")
            });
            self.drag = Drag::Resize {
                pointer: pointer.pointer_id,
                item: window.item,
                edge,
                start,
                origin: pointer.position,
                changed: false,
            };
            context.capture_pointer(pointer.pointer_id);
            self.set_cursor(context, edge.cursor());
            return EventStatus::Handled;
        }
        if !window.header.contains(pointer.position) {
            return EventStatus::Ignored;
        }
        // Double click redocks.
        let now = Instant::now();
        if let Some((time, position)) = self.last_click
            && now.duration_since(time).as_millis() < DOUBLE_CLICK_MS
            && (position.x - pointer.position.x).abs() < DRAG_THRESHOLD
            && (position.y - pointer.position.y).abs() < DRAG_THRESHOLD
        {
            self.last_click = None;
            let result = match &window.item {
                DockItem::Panel(panel) => self.layout.borrow_mut().redock_panel(panel),
                DockItem::Document(document) => self.layout.borrow_mut().dock_document(document),
            };
            match result {
                Ok(()) => {
                    self.changed.emit(&FloatingChange::Redocked(window.item));
                    context.request_layout();
                }
                Err(error) => self.failed.emit(&error),
            }
            return EventStatus::Handled;
        }
        self.last_click = Some((now, pointer.position));
        // Raise on press; cascade documents persist first so z-order applies.
        let item = window.item.clone();
        if !window.persisted
            && let DockItem::Document(document) = &item
        {
            match self.persist_cascade(document, window.bounds) {
                Ok(()) => {
                    self.changed.emit(&FloatingChange::Raised(item.clone()));
                    context.request_layout();
                }
                Err(error) => {
                    self.failed.emit(&error);
                    return EventStatus::Handled;
                }
            }
        } else {
            match self.raise_item(&item) {
                Ok(()) => {
                    self.changed.emit(&FloatingChange::Raised(item.clone()));
                    context.request_layout();
                }
                Err(error) => self.failed.emit(&error),
            }
        }
        let start = self.bounds_of(&item).unwrap_or_else(|| {
            WorkspaceBounds::new(
                window.bounds.origin.x,
                window.bounds.origin.y,
                window.bounds.size.width(),
                window.bounds.size.height(),
            )
            .expect("projected window bounds are valid")
        });
        self.drag = Drag::Move {
            pointer: pointer.pointer_id,
            item,
            grab: Point::new(
                pointer.position.x - window.bounds.origin.x,
                pointer.position.y - window.bounds.origin.y,
            ),
            start,
            moved: false,
        };
        context.capture_pointer(pointer.pointer_id);
        self.set_cursor(context, CursorIcon::AllScroll);
        EventStatus::Handled
    }

    #[allow(clippy::too_many_lines)]
    fn handle_drag_event(
        &mut self,
        context: &mut EventContext<'_>,
        event: &InputEvent,
    ) -> EventStatus {
        match event {
            InputEvent::PointerMove(pointer) => match self.drag.clone() {
                Drag::Move {
                    pointer: id,
                    item,
                    grab,
                    start,
                    ..
                } if id == pointer.pointer_id => {
                    let x = (pointer.position.x - grab.x)
                        .clamp(0.0, (self.size.width() - start.width()).max(0.0));
                    let y = (pointer.position.y - grab.y)
                        .clamp(0.0, (self.size.height() - start.height()).max(0.0));
                    match self.move_item(&item, x, y) {
                        Ok(()) => {
                            if let Drag::Move { moved, .. } = &mut self.drag {
                                *moved = true;
                            }
                            context.request_layout();
                        }
                        Err(error) => self.failed.emit(&error),
                    }
                    EventStatus::Handled
                }
                Drag::Resize {
                    pointer: id,
                    item,
                    edge,
                    start,
                    origin,
                    ..
                } if id == pointer.pointer_id => {
                    let dx = pointer.position.x - origin.x;
                    let dy = pointer.position.y - origin.y;
                    let (mut x, mut y, mut width, mut height) =
                        (start.x(), start.y(), start.width(), start.height());
                    match edge {
                        ResizeEdge::Left | ResizeEdge::TopLeft | ResizeEdge::BottomLeft => {
                            let delta = dx.min(width - MIN_WINDOW_WIDTH);
                            x += delta;
                            width -= delta;
                        }
                        _ => {}
                    }
                    match edge {
                        ResizeEdge::Right | ResizeEdge::TopRight | ResizeEdge::BottomRight => {
                            width = (width + dx).max(MIN_WINDOW_WIDTH);
                        }
                        _ => {}
                    }
                    match edge {
                        ResizeEdge::Top | ResizeEdge::TopLeft | ResizeEdge::TopRight => {
                            let delta = dy.min(height - MIN_WINDOW_HEIGHT);
                            y += delta;
                            height -= delta;
                        }
                        _ => {}
                    }
                    match edge {
                        ResizeEdge::Bottom | ResizeEdge::BottomLeft | ResizeEdge::BottomRight => {
                            height = (height + dy).max(MIN_WINDOW_HEIGHT);
                        }
                        _ => {}
                    }
                    let moved = self.move_item(&item, x, y);
                    let resized = self.resize_item(&item, width, height);
                    match moved.and(resized) {
                        Ok(()) => {
                            if let Drag::Resize { changed, .. } = &mut self.drag {
                                *changed = true;
                            }
                            context.request_layout();
                        }
                        Err(error) => self.failed.emit(&error),
                    }
                    EventStatus::Handled
                }
                _ => EventStatus::Ignored,
            },
            InputEvent::PointerUp(pointer) if pointer.button == Some(PointerButton::Primary) => {
                let drag = std::mem::replace(&mut self.drag, Drag::Idle);
                context.release_pointer(pointer.pointer_id);
                self.set_cursor(context, CursorIcon::Default);
                match drag {
                    Drag::Move {
                        pointer: id,
                        item,
                        moved: true,
                        ..
                    } if id == pointer.pointer_id => {
                        if let Some(bounds) = self.bounds_of(&item) {
                            self.changed.emit(&FloatingChange::Moved {
                                item,
                                x: bounds.x(),
                                y: bounds.y(),
                            });
                        }
                        EventStatus::Handled
                    }
                    Drag::Resize {
                        pointer: id,
                        item,
                        changed: true,
                        ..
                    } if id == pointer.pointer_id => {
                        if let Some(bounds) = self.bounds_of(&item) {
                            self.changed.emit(&FloatingChange::Resized {
                                item,
                                width: bounds.width(),
                                height: bounds.height(),
                            });
                        }
                        EventStatus::Handled
                    }
                    Drag::Move { pointer: id, .. } | Drag::Resize { pointer: id, .. }
                        if id == pointer.pointer_id =>
                    {
                        EventStatus::Handled
                    }
                    _ => EventStatus::Ignored,
                }
            }
            InputEvent::PointerCancel(pointer) => {
                self.cancel_drag(pointer.pointer_id, context);
                EventStatus::Handled
            }
            InputEvent::KeyDown(key)
                if key.key == drawen_core::Key::Named(drawen_core::NamedKey::Escape) =>
            {
                let pointer = match &self.drag {
                    Drag::Move { pointer, .. } | Drag::Resize { pointer, .. } => Some(*pointer),
                    Drag::Idle => None,
                };
                if let Some(pointer) = pointer {
                    self.cancel_drag(pointer, context);
                    EventStatus::Handled
                } else {
                    EventStatus::Ignored
                }
            }
            _ => EventStatus::Ignored,
        }
    }

    /// Restores the pre-drag bounds and drops the drag without a signal.
    fn cancel_drag(&mut self, pointer: PointerId, context: &mut EventContext<'_>) {
        let drag = std::mem::replace(&mut self.drag, Drag::Idle);
        let restore = match &drag {
            Drag::Move {
                pointer: id,
                item,
                start,
                moved: true,
                ..
            } if *id == pointer => Some((item.clone(), *start)),
            Drag::Resize {
                pointer: id,
                item,
                start,
                changed: true,
                ..
            } if *id == pointer => Some((item.clone(), *start)),
            _ => None,
        };
        if let Some((item, start)) = restore {
            let _ = self.move_item(&item, start.x(), start.y());
            let _ = self.resize_item(&item, start.width(), start.height());
            context.request_layout();
        }
        context.release_pointer(pointer);
        context.request_redraw();
    }

    fn update_hover(&mut self, context: &mut EventContext<'_>, position: Point) -> EventStatus {
        let mut status = EventStatus::Ignored;
        let close = self
            .window_at(position)
            .filter(|index| self.windows[*index].close.contains(position));
        if self.hovered_close != close {
            if let Some(old) = self.hovered_close {
                context.request_redraw_in(self.windows[old].close);
            }
            if let Some(new) = close {
                context.request_redraw_in(self.windows[new].close);
            }
            self.hovered_close = close;
            status = EventStatus::Handled;
        }
        let cursor = if close.is_some() {
            CursorIcon::Pointer
        } else if let Some(index) = self.window_at(position) {
            let window = &self.windows[index];
            if let Some(edge) = Self::resize_edge(window.bounds, position) {
                edge.cursor()
            } else if window.header.contains(position) {
                CursorIcon::AllScroll
            } else {
                CursorIcon::Default
            }
        } else {
            CursorIcon::Default
        };
        self.set_cursor(context, cursor);
        status
    }
}

impl Widget for FloatingHost {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.revision);
    }

    #[allow(clippy::cast_precision_loss)]
    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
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
        let size = constraints.constrain(Size::new(width, height).expect("finite host extents"));
        self.size = size;
        let style = context.style();
        let environment = context.environment();
        let font = environment.font_for(&style);
        let header_height = tab_strip::tab_height(font.pixel_size(environment.logical_dpi()))
            .max(HEADER_MIN_HEIGHT);

        self.windows.clear();
        let shared = Rc::clone(&self.layout);
        let layout = shared.borrow();
        for floating in layout.floating() {
            if floating.visible {
                self.push_window(
                    DockItem::Panel(floating.id.clone()),
                    floating.bounds,
                    floating.z_order.cast_signed(),
                    true,
                    header_height,
                );
            }
        }
        for floating in layout.freeform_documents() {
            if floating.visible {
                self.push_window(
                    DockItem::Document(floating.id.clone()),
                    floating.bounds,
                    floating.z_order.cast_signed(),
                    true,
                    header_height,
                );
            }
        }
        // Freeform presentation: docked documents appear as cascade windows.
        let mut cascade_index = 0_u32;
        collect_freeform_docked(layout.root(), &mut |document| {
            let bounds = WorkspaceBounds::new(
                CASCADE_ORIGIN + CASCADE_STEP * cascade_index as f32,
                CASCADE_ORIGIN + CASCADE_STEP * cascade_index as f32,
                CASCADE_WIDTH,
                CASCADE_HEIGHT,
            )
            .expect("cascade bounds are valid");
            cascade_index += 1;
            self.push_window(
                DockItem::Document(document.clone()),
                bounds,
                cascade_index.cast_signed(),
                false,
                header_height,
            );
        });
        drop(layout);

        let mut children = Vec::with_capacity(context.child_count());
        for index in 0..context.child_count() {
            let window = self
                .items
                .get(index)
                .and_then(|item| self.windows.iter().find(|window| &window.item == item));
            // Content fills the whole window; the header chrome repaints above
            // it in `paint_floating`, and header presses hit the content child
            // so the host can intercept them in the capture phase.
            let child_constraints = window.map_or(Constraints::ZERO, |window| {
                Constraints::tight(window.bounds.size).expect("finite content extents")
            });
            let (id, _) = context
                .layout_child(index, child_constraints)
                .expect("runtime child index is valid");
            let child = window.map_or(
                ChildLayout::with_visibility(id, Point::ZERO, false),
                |window| {
                    ChildLayout::with_visibility(id, window.bounds.origin, true)
                        .with_paint_order(window.z)
                },
            );
            children.push(child);
        }
        LayoutResult::with_children(size, children)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("floating-host")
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
        let theme = environment.theme();
        // The host is a transparent overlay: it paints only window surfaces and
        // shadows, typically as a later sibling above a `DockArea` sharing the
        // same layout. Headers and borders repaint in `paint_floating` so
        // higher windows cover lower content.
        let mut ordered: Vec<&Window> = self.windows.iter().collect();
        ordered.sort_by_key(|window| window.z);
        for window in ordered {
            let area = offset_rect(window.bounds, bounds.origin);
            if !crate::glass::try_paint_glass_floating(
                context,
                area,
                8.0,
                theme.raised_surface(),
                10.0,
                theme,
            ) {
                context.draw_elevation(area, 8.0, 10.0, theme.shadow());
                context.fill_rounded_rect(area, 8.0, theme.raised_surface());
            }
            if !self.items.contains(&window.item) {
                let tint = theme.dock_missing();
                let content_area = offset_rect(window.content, bounds.origin);
                context.fill_rect(content_area, tint.with_alpha(0.12));
                let font = environment.font_for(style);
                let message = format!("Panel {} missing", self.label(&window.item));
                let text = environment.text_shaper().layout(
                    &message,
                    &tab_strip::label_style(font, tint, false),
                    Some((content_area.size.width() - 16.0).max(0.0)),
                );
                context.draw_text(
                    text,
                    Point::new(content_area.origin.x + 8.0, content_area.origin.y + 8.0),
                );
            }
        }
    }

    fn paints_floating(&self) -> bool {
        true
    }

    fn paint_floating(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
    ) {
        let theme = environment.theme();
        let font = environment.font_for(&DssStyle::default());
        let mut ordered: Vec<(usize, &Window)> = self.windows.iter().enumerate().collect();
        ordered.sort_by_key(|(_, window)| window.z);
        for (index, window) in ordered {
            let area = offset_rect(window.bounds, bounds.origin);
            let header = offset_rect(window.header, bounds.origin);
            let header_corners = crate::glass::glass_corners(8.0, theme);
            let header_bg = if theme.glass_material().is_glass() {
                let alpha = theme.surface_alpha().min(theme.glass_material().tint_alpha);
                theme.title_bar_background().with_alpha(alpha)
            } else {
                theme.title_bar_background()
            };
            context.fill_rounded_rect(header, header_corners, header_bg);
            context.fill_rect(
                Rect::new(
                    Point::new(header.origin.x, header.bottom() - 8.0),
                    Size::new(header.size.width(), 8.0).expect("header skirt extents"),
                ),
                header_bg,
            );
            let title = environment.text_shaper().layout(
                &self.label(&window.item),
                &tab_strip::label_style(font.clone(), theme.foreground(), true),
                Some((header.size.width() - CLOSE_SIZE - 28.0).max(0.0)),
            );
            context.draw_text(
                title,
                Point::new(header.origin.x + 10.0, header.origin.y + 6.0),
            );
            let close = offset_rect(window.close, bounds.origin);
            if self.hovered_close == Some(index) {
                context.fill_rounded_rect(close, 4.0, theme.control_hover_background());
            }
            let cross = environment.text_shaper().layout(
                "×",
                &tab_strip::label_style(font.clone(), theme.muted_foreground(), false),
                None,
            );
            let cross_size = cross.size();
            context.draw_text(
                cross,
                Point::new(
                    close.origin.x + (CLOSE_SIZE - cross_size.width()) / 2.0,
                    close.origin.y + (CLOSE_SIZE - cross_size.height()) / 2.0,
                ),
            );
            context.stroke_rounded_rect(
                area,
                crate::glass::glass_corners(8.0, theme),
                1.0,
                theme.border(),
            );
        }
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        let phase = context.phase();
        if !matches!(self.drag, Drag::Idle) && phase == EventPhase::Target {
            return self.handle_drag_event(context, event);
        }
        // Header and edge presses must win over the content child below them.
        if phase == EventPhase::Capture {
            if let InputEvent::PointerMove(pointer) = event
                && let Some(index) = self.window_at(pointer.position)
            {
                let window = &self.windows[index];
                let chrome = window.header.contains(pointer.position)
                    || Self::resize_edge(window.bounds, pointer.position).is_some();
                let status = self.update_hover(context, pointer.position);
                if chrome {
                    context.stop_propagation();
                    return EventStatus::Handled;
                }
                return status;
            }
            if let InputEvent::PointerDown(pointer) = event
                && pointer.button == Some(PointerButton::Primary)
                && matches!(self.drag, Drag::Idle)
                && let Some(index) = self.window_at(pointer.position)
            {
                let window = &self.windows[index];
                let chrome = window.header.contains(pointer.position)
                    || Self::resize_edge(window.bounds, pointer.position).is_some();
                if chrome {
                    let status = self.press_window(index, pointer, context);
                    if status.is_handled() {
                        context.stop_propagation();
                    }
                    return status;
                }
            }
            return EventStatus::Ignored;
        }
        if phase != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                if let Some(index) = self.window_at(pointer.position) {
                    return self.press_window(index, pointer, context);
                }
                EventStatus::Ignored
            }
            InputEvent::PointerMove(pointer) => self.update_hover(context, pointer.position),
            InputEvent::PointerLeave(_) => {
                let status = self.update_hover(context, Point::new(f32::INFINITY, f32::INFINITY));
                self.set_cursor(context, CursorIcon::Default);
                status
            }
            _ => EventStatus::Ignored,
        }
    }

    fn accessibility(&self) -> Accessibility {
        Accessibility::new(AccessibilityRole::Group)
            .with_states(drawen_ui::AccessibilityState::FOCUSABLE)
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn participates_in_hit_test(&self) -> bool {
        // Outside its windows the host is transparent to pointers so the dock
        // area below stays interactive; window chrome is intercepted in the
        // capture phase through the content children.
        false
    }
}

impl FloatingHost {
    fn push_window(
        &mut self,
        item: DockItem,
        bounds: WorkspaceBounds,
        z: i32,
        persisted: bool,
        header_height: f32,
    ) {
        let width = bounds
            .width()
            .max(MIN_WINDOW_WIDTH)
            .min(self.size.width().max(MIN_WINDOW_WIDTH));
        let height = bounds
            .height()
            .max(MIN_WINDOW_HEIGHT)
            .min(self.size.height().max(MIN_WINDOW_HEIGHT));
        let x = bounds.x().clamp(0.0, (self.size.width() - width).max(0.0));
        let y = bounds
            .y()
            .clamp(0.0, (self.size.height() - height).max(0.0));
        let area = rect(x, y, width, height);
        let header = rect(x, y, width, header_height.min(height));
        let close = rect(
            area.right() - CLOSE_SIZE - 6.0,
            y + (header.size.height() - CLOSE_SIZE) / 2.0,
            CLOSE_SIZE,
            CLOSE_SIZE,
        );
        let content = rect(
            x,
            y + header.size.height(),
            width,
            (height - header.size.height()).max(0.0),
        );
        self.windows.push(Window {
            item,
            bounds: area,
            header,
            close,
            content,
            z,
            persisted,
        });
    }
}

fn collect_freeform_docked(node: &LayoutNode, visit: &mut impl FnMut(&DocumentId)) {
    match node {
        LayoutNode::Split { first, second, .. } => {
            collect_freeform_docked(first, visit);
            collect_freeform_docked(second, visit);
        }
        LayoutNode::Documents {
            items,
            presentation,
            ..
        } if *presentation == DocumentPresentation::Freeform => {
            for document in items {
                visit(document);
            }
        }
        _ => {}
    }
}

fn offset_rect(rect: Rect, offset: Point) -> Rect {
    Rect::new(
        Point::new(rect.origin.x + offset.x, rect.origin.y + offset.y),
        rect.size,
    )
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect::new(
        Point::new(x, y),
        Size::new(width, height).expect("floating window extents are non-negative"),
    )
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // tests assert exact expected geometry by design
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_core::{
        Color, Constraints, InputEvent, Key, KeyCode, KeyEvent, Modifiers, NamedKey, Point,
        PointerButton, PointerButtons, PointerEvent, PointerId, Rect, Size,
    };
    use drawen_render::PaintContext;
    use drawen_ui::{LayoutContext, LayoutResult, UiRuntime, Widget};
    use drawen_workspace::{
        DocumentId, DocumentPresentation, LayoutNode, PanelId, WorkspaceBounds, WorkspaceLayout,
    };

    use super::{DockItem, FloatingChange, FloatingHost};

    struct Fill;

    impl Widget for Fill {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }

        fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
            LayoutResult::new(constraints.constrain(Size::ZERO))
        }

        fn paint(
            &self,
            context: &mut PaintContext<'_>,
            _: &drawen_ui::UiEnvironment,
            bounds: Rect,
        ) {
            context.fill_rect(bounds, Color::BLACK);
        }
    }

    fn panel(id: &str) -> PanelId {
        PanelId::from(id)
    }

    fn document(id: &str) -> DocumentId {
        DocumentId::from(id)
    }

    fn size(width: f32, height: f32) -> Size {
        Size::new(width, height).expect("valid test size")
    }

    fn pointer(kind: fn(PointerEvent) -> InputEvent, x: f32, y: f32) -> InputEvent {
        kind(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(x, y),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn down(x: f32, y: f32) -> InputEvent {
        pointer(InputEvent::PointerDown, x, y)
    }

    fn moved(x: f32, y: f32) -> InputEvent {
        let mut event = pointer(InputEvent::PointerMove, x, y);
        if let InputEvent::PointerMove(pointer) = &mut event {
            pointer.button = None;
        }
        event
    }

    fn up(x: f32, y: f32) -> InputEvent {
        pointer(InputEvent::PointerUp, x, y)
    }

    fn floating_workspace() -> Rc<RefCell<WorkspaceLayout>> {
        let mut layout =
            WorkspaceLayout::new(LayoutNode::Panel { id: panel("tool") }).expect("valid workspace");
        layout
            .float_panel(
                &panel("tool"),
                WorkspaceBounds::new(20.0, 20.0, 200.0, 150.0).expect("valid bounds"),
            )
            .expect("docked panel floats");
        Rc::new(RefCell::new(layout))
    }

    fn host_runtime(
        layout: &Rc<RefCell<WorkspaceLayout>>,
    ) -> (UiRuntime, Rc<RefCell<Vec<FloatingChange>>>) {
        let mut host = FloatingHost::new(Rc::clone(layout));
        host.register_panel(panel("tool")).expect("unique binding");
        let recorded = Rc::new(RefCell::new(Vec::new()));
        let subscription = host.changed().subscribe({
            let recorded = Rc::clone(&recorded);
            move |change| recorded.borrow_mut().push(change.clone())
        });
        std::mem::forget(subscription);
        let mut runtime = UiRuntime::new(host);
        let root = runtime.root();
        runtime.append_child(root, Fill).expect("root exists");
        runtime
            .layout(Constraints::tight(size(400.0, 300.0)).expect("tight canvas"))
            .expect("layout succeeds");
        (runtime, recorded)
    }

    #[test]
    fn header_drag_moves_the_window_and_reports_once() {
        let layout = floating_workspace();
        let (mut runtime, recorded) = host_runtime(&layout);
        // Header spans y 20..50; press away from edges and the close button.
        assert!(runtime.dispatch_event(&down(60.0, 30.0)).is_handled());
        assert!(runtime.dispatch_event(&moved(110.0, 80.0)).is_handled());
        assert!(runtime.dispatch_event(&up(110.0, 80.0)).is_handled());
        let floating = layout.borrow();
        let bounds = floating.floating()[0].bounds;
        assert_eq!((bounds.x(), bounds.y()), (70.0, 70.0));
        assert!(matches!(
            recorded.borrow().as_slice(),
            [
                FloatingChange::Raised(DockItem::Panel(raised)),
                FloatingChange::Moved { item: DockItem::Panel(id), x, y },
            ] if raised == &panel("tool") && id == &panel("tool") && *x == 70.0 && *y == 70.0
        ));
    }

    #[test]
    fn edge_drag_resizes_the_window() {
        let layout = floating_workspace();
        let (mut runtime, recorded) = host_runtime(&layout);
        // Right edge: x within 6px of 220.
        assert!(runtime.dispatch_event(&down(218.0, 100.0)).is_handled());
        assert!(runtime.dispatch_event(&moved(268.0, 100.0)).is_handled());
        assert!(runtime.dispatch_event(&up(268.0, 100.0)).is_handled());
        let floating = layout.borrow();
        let bounds = floating.floating()[0].bounds;
        assert_eq!((bounds.width(), bounds.height()), (250.0, 150.0));
        assert!(matches!(
            recorded.borrow().as_slice(),
            [FloatingChange::Resized { item: DockItem::Panel(id), width, height }]
                if id == &panel("tool") && *width == 250.0 && *height == 150.0
        ));
    }

    #[test]
    fn close_button_hides_the_panel() {
        let layout = floating_workspace();
        let (mut runtime, recorded) = host_runtime(&layout);
        // Close button sits at x 198..214, y 27..43.
        assert!(runtime.dispatch_event(&down(205.0, 35.0)).is_handled());
        assert!(layout.borrow().hidden().contains(&panel("tool")));
        assert_eq!(layout.borrow().floating().len(), 0);
        assert!(matches!(
            recorded.borrow().as_slice(),
            [FloatingChange::Closed(DockItem::Panel(id))] if id == &panel("tool")
        ));
    }

    #[test]
    fn double_clicking_the_header_redocks_the_panel() {
        let layout = floating_workspace();
        let (mut runtime, recorded) = host_runtime(&layout);
        assert!(runtime.dispatch_event(&down(60.0, 30.0)).is_handled());
        assert!(runtime.dispatch_event(&up(60.0, 30.0)).is_handled());
        // The raise invalidated the layout; a real frame reprojects before the
        // next click lands.
        runtime
            .layout(Constraints::tight(size(400.0, 300.0)).expect("tight canvas"))
            .expect("layout succeeds");
        assert!(runtime.dispatch_event(&down(61.0, 31.0)).is_handled());
        assert!(matches!(
            layout.borrow().root(),
            LayoutNode::Panel { id } if id == &panel("tool")
        ));
        assert!(recorded
            .borrow()
            .iter()
            .any(|change| matches!(change, FloatingChange::Redocked(DockItem::Panel(id)) if id == &panel("tool"))));
    }

    #[test]
    fn escape_restores_the_pre_drag_bounds() {
        let layout = floating_workspace();
        let (mut runtime, recorded) = host_runtime(&layout);
        assert!(runtime.dispatch_event(&down(60.0, 30.0)).is_handled());
        assert!(runtime.dispatch_event(&moved(110.0, 80.0)).is_handled());
        let escape = InputEvent::KeyDown(KeyEvent {
            key: Key::Named(NamedKey::Escape),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        assert!(runtime.dispatch_event(&escape).is_handled());
        let _ = runtime.dispatch_event(&up(110.0, 80.0));
        let floating = layout.borrow();
        let bounds = floating.floating()[0].bounds;
        assert_eq!((bounds.x(), bounds.y()), (20.0, 20.0));
        assert!(matches!(
            recorded.borrow().as_slice(),
            [FloatingChange::Raised(_)]
        ));
    }

    #[test]
    fn freeform_docked_documents_cascade_and_persist_on_drag() {
        let layout = Rc::new(RefCell::new(
            WorkspaceLayout::new(LayoutNode::Documents {
                presentation: DocumentPresentation::Freeform,
                items: vec![document("doc")],
                active: Some(document("doc")),
            })
            .expect("valid workspace"),
        ));
        let mut host = FloatingHost::new(Rc::clone(&layout));
        host.register_document(document("doc"))
            .expect("unique binding");
        let mut runtime = UiRuntime::new(host);
        let root = runtime.root();
        let child = runtime.append_child(root, Fill).expect("root exists");
        runtime
            .layout(Constraints::tight(size(400.0, 300.0)).expect("tight canvas"))
            .expect("layout succeeds");
        // Cascade window at (40, 40, 320, 220); content fills the whole window
        // and the header chrome repaints above it.
        let content = runtime.bounds(child).expect("child is placed");
        assert_eq!(content.origin, Point::new(40.0, 40.0));
        assert_eq!(content.size, size(320.0, 220.0));
        assert_eq!(layout.borrow().freeform_documents().len(), 0);

        assert!(runtime.dispatch_event(&down(100.0, 50.0)).is_handled());
        assert!(
            layout
                .borrow()
                .freeform_documents()
                .iter()
                .any(|f| f.id == document("doc"))
        );
        assert!(runtime.dispatch_event(&moved(150.0, 90.0)).is_handled());
        assert!(runtime.dispatch_event(&up(150.0, 90.0)).is_handled());
        let floating = layout.borrow();
        let bounds = floating.freeform_documents()[0].bounds;
        // The 320px window clamps to x <= 80 inside the 400px host.
        assert_eq!((bounds.x(), bounds.y()), (80.0, 80.0));
    }

    #[test]
    fn pressing_a_lower_window_raises_it_above_the_other() {
        let mut layout =
            WorkspaceLayout::new(LayoutNode::tabs(vec![panel("tool"), panel("other")]))
                .expect("valid workspace");
        layout
            .float_panel(
                &panel("tool"),
                WorkspaceBounds::new(20.0, 20.0, 200.0, 150.0).expect("valid bounds"),
            )
            .expect("floats");
        layout
            .float_panel(
                &panel("other"),
                WorkspaceBounds::new(60.0, 60.0, 200.0, 150.0).expect("valid bounds"),
            )
            .expect("floats");
        let layout = Rc::new(RefCell::new(layout));
        let mut host = FloatingHost::new(Rc::clone(&layout));
        host.register_panel(panel("tool")).expect("unique binding");
        host.register_panel(panel("other")).expect("unique binding");
        let mut runtime = UiRuntime::new(host);
        let root = runtime.root();
        runtime.append_child(root, Fill).expect("root exists");
        runtime.append_child(root, Fill).expect("root exists");
        runtime
            .layout(Constraints::tight(size(400.0, 300.0)).expect("tight canvas"))
            .expect("layout succeeds");
        // The overlapping header point (100, 70) belongs to the topmost window
        // "other"; press the lower window's exposed header at (30, 30) instead.
        assert!(runtime.dispatch_event(&down(30.0, 30.0)).is_handled());
        let floating = layout.borrow();
        let tool = floating
            .floating()
            .iter()
            .find(|f| f.id == panel("tool"))
            .expect("floating");
        let other = floating
            .floating()
            .iter()
            .find(|f| f.id == panel("other"))
            .expect("floating");
        assert!(tool.z_order > other.z_order);
    }
}
