//! A node-and-edge flow editor canvas with pan/zoom, ports, cubic Bézier
//! connections, and selection/connection intent signals.

use std::sync::Arc;

use drawen_core::{
    Color, Constraints, InputEvent, Key, NamedKey, Point, PointerButton, PointerId, Rect, Size,
    WheelDelta,
};
use drawen_render::{PaintContext, Path, StrokeStyle, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityRole, AccessibilityState, DssStyle, EventContext, EventPhase,
    EventStatus, LayoutContext, LayoutResult, Property, PropertyRegistration, Signal, StyleTarget,
    UiEnvironment, Widget,
};

const DEFAULT_WIDTH: f32 = 640.0;
const DEFAULT_HEIGHT: f32 = 380.0;
const MIN_ZOOM: f32 = 0.35;
const MAX_ZOOM: f32 = 2.5;
const NODE_HEADER_HEIGHT: f32 = 26.0;
const PORT_ROW_HEIGHT: f32 = 22.0;
const PORT_RADIUS: f32 = 5.0;
const GRID_STEP: f32 = 24.0;

/// A convenience alias for [`NodeGraph`].
pub type FlowView = NodeGraph;

/// Direction of a [`GraphPort`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PortKind {
    /// Incoming socket on the left edge of a node.
    Input,
    /// Outgoing socket on the right edge of a node.
    Output,
}

/// One typed socket attached to a [`GraphNode`].
#[derive(Clone, Debug, PartialEq)]
pub struct GraphPort {
    /// Stable identifier within its parent node.
    pub id: u64,
    /// Human-readable socket label.
    pub label: String,
    /// Whether this port receives or emits connections.
    pub kind: PortKind,
    /// Optional socket color override.
    pub color: Option<Color>,
}

impl GraphPort {
    /// Creates an input port.
    #[must_use]
    pub fn input(id: u64, label: impl Into<String>) -> Self {
        Self {
            id,
            label: label.into(),
            kind: PortKind::Input,
            color: None,
        }
    }

    /// Creates an output port.
    #[must_use]
    pub fn output(id: u64, label: impl Into<String>) -> Self {
        Self {
            id,
            label: label.into(),
            kind: PortKind::Output,
            color: None,
        }
    }

    /// Overrides the port socket tint.
    #[must_use]
    pub const fn with_color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }
}

/// One draggable node placed on a [`NodeGraph`] canvas.
#[derive(Clone, Debug, PartialEq)]
pub struct GraphNode {
    /// Stable node identifier.
    pub id: u64,
    /// Header title.
    pub title: String,
    /// Position in graph-world coordinates.
    pub position: Point,
    /// Logical width in graph-world units.
    pub width: f32,
    /// Ports belonging to this node.
    pub ports: Vec<GraphPort>,
    /// Optional accent stripe tint on the node header.
    pub color: Option<Color>,
}

impl GraphNode {
    /// Creates a node at `position` with default width `168.0`.
    #[must_use]
    pub fn new(id: u64, title: impl Into<String>, position: Point) -> Self {
        Self {
            id,
            title: title.into(),
            position,
            width: 168.0,
            ports: Vec::new(),
            color: None,
        }
    }

    /// Sets the node width in graph-world units.
    #[must_use]
    pub fn with_width(mut self, width: f32) -> Self {
        if width.is_finite() && width > 60.0 {
            self.width = width;
        }
        self
    }

    /// Appends a port to this node.
    #[must_use]
    pub fn with_port(mut self, port: GraphPort) -> Self {
        self.ports.push(port);
        self
    }

    /// Overrides the header accent color.
    #[must_use]
    pub const fn with_color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }

    #[allow(clippy::cast_precision_loss)]
    fn height(&self) -> f32 {
        let inputs = self
            .ports
            .iter()
            .filter(|p| p.kind == PortKind::Input)
            .count();
        let outputs = self
            .ports
            .iter()
            .filter(|p| p.kind == PortKind::Output)
            .count();
        let rows = inputs.max(outputs).max(1);
        NODE_HEADER_HEIGHT + 8.0 + rows as f32 * PORT_ROW_HEIGHT + 6.0
    }

    #[allow(clippy::cast_precision_loss)]
    fn port_world_pos(&self, port_id: u64) -> Option<Point> {
        let mut in_row = 0_usize;
        let mut out_row = 0_usize;
        for port in &self.ports {
            let (x, row) = match port.kind {
                PortKind::Input => {
                    let r = in_row;
                    in_row += 1;
                    (self.position.x, r)
                }
                PortKind::Output => {
                    let r = out_row;
                    out_row += 1;
                    (self.position.x + self.width, r)
                }
            };
            if port.id == port_id {
                let y = self.position.y
                    + NODE_HEADER_HEIGHT
                    + 8.0
                    + (row as f32 + 0.5) * PORT_ROW_HEIGHT;
                return Some(Point::new(x, y));
            }
        }
        None
    }
}

/// A directed edge connecting an output port to an input port.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GraphEdge {
    /// Source node id.
    pub from_node: u64,
    /// Source output port id.
    pub from_port: u64,
    /// Destination node id.
    pub to_node: u64,
    /// Destination input port id.
    pub to_port: u64,
}

#[derive(Clone, Copy)]
enum DragAction {
    Pan {
        pointer: PointerId,
        last_screen: Point,
    },
    MoveNode {
        pointer: PointerId,
        node_id: u64,
        offset_world: Point,
    },
    Connect {
        pointer: PointerId,
        from_node: u64,
        from_port: u64,
        from_kind: PortKind,
        cursor_world: Point,
    },
}

/// An interactive node-and-edge canvas with pan, zoom, draggable nodes, and
/// cubic Bézier port connections.
///
/// The application owns the graph model: dragging nodes updates their preview
/// positions and emits [`Self::node_moved`], dragging from an output port to an
/// input port emits [`Self::connected`], and clicking a node updates
/// [`Self::selected_node`] and emits [`Self::selection_changed`].
pub struct NodeGraph {
    nodes: Vec<GraphNode>,
    edges: Vec<GraphEdge>,
    pan: Property<Point>,
    zoom: Property<f32>,
    selected_node: Property<Option<u64>>,
    selection_changed: Signal<Option<u64>>,
    node_moved: Signal<(u64, Point)>,
    connected: Signal<GraphEdge>,
    drag: Option<DragAction>,
    focused: bool,
    size: Size,
    label: Option<String>,
}

impl NodeGraph {
    /// Creates a node graph initialized with `nodes` and `edges`.
    #[must_use]
    pub fn new(nodes: Vec<GraphNode>, edges: Vec<GraphEdge>) -> Self {
        Self {
            nodes,
            edges,
            pan: Property::new(Point::ZERO),
            zoom: Property::normalized(1.0, normalize_zoom),
            selected_node: Property::new(None),
            selection_changed: Signal::new(),
            node_moved: Signal::new(),
            connected: Signal::new(),
            drag: None,
            focused: false,
            size: Size::ZERO,
            label: None,
        }
    }

    /// Sets an accessible label.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Replaces the nodes. Call `UiRuntime::invalidate_paint` afterwards.
    pub fn set_nodes(&mut self, nodes: Vec<GraphNode>) {
        self.nodes = nodes;
    }

    /// Replaces the edges. Call `UiRuntime::invalidate_paint` afterwards.
    pub fn set_edges(&mut self, edges: Vec<GraphEdge>) {
        self.edges = edges;
    }

    /// Returns the current nodes slice.
    #[must_use]
    pub fn nodes(&self) -> &[GraphNode] {
        &self.nodes
    }

    /// Returns the current edges slice.
    #[must_use]
    pub fn edges(&self) -> &[GraphEdge] {
        &self.edges
    }

    /// Returns the shared pan offset property in screen pixels.
    pub fn pan(&self) -> Property<Point> {
        self.pan.clone()
    }

    /// Returns the shared zoom scale property (`0.35..=2.5`).
    pub fn zoom(&self) -> Property<f32> {
        self.zoom.clone()
    }

    /// Returns the shared selected node id property.
    pub fn selected_node(&self) -> Property<Option<u64>> {
        self.selected_node.clone()
    }

    /// Returns a signal emitted when the user changes node selection.
    #[must_use]
    pub fn selection_changed(&self) -> Signal<Option<u64>> {
        self.selection_changed.clone()
    }

    /// Returns a signal emitted with `(node_id, new_world_position)` as a node is dragged.
    #[must_use]
    pub fn node_moved(&self) -> Signal<(u64, Point)> {
        self.node_moved.clone()
    }

    /// Returns a signal emitted when the user completes a valid port-to-port connection.
    #[must_use]
    pub fn connected(&self) -> Signal<GraphEdge> {
        self.connected.clone()
    }

    fn world_to_local(&self, world: Point) -> Point {
        let pan = self.pan.get();
        let zoom = self.zoom.get();
        Point::new(world.x * zoom + pan.x, world.y * zoom + pan.y)
    }

    fn local_to_world(&self, local: Point) -> Point {
        let pan = self.pan.get();
        let zoom = self.zoom.get().max(MIN_ZOOM);
        Point::new((local.x - pan.x) / zoom, (local.y - pan.y) / zoom)
    }

    fn hit_port(&self, local: Point) -> Option<(u64, u64, PortKind)> {
        let hit_r = (PORT_RADIUS * self.zoom.get()).max(6.0) + 4.0;
        for node in self.nodes.iter().rev() {
            for port in &node.ports {
                if let Some(world) = node.port_world_pos(port.id) {
                    let screen = self.world_to_local(world);
                    let dx = local.x - screen.x;
                    let dy = local.y - screen.y;
                    if dx * dx + dy * dy <= hit_r * hit_r {
                        return Some((node.id, port.id, port.kind));
                    }
                }
            }
        }
        None
    }

    fn hit_node(&self, world: Point) -> Option<u64> {
        for node in self.nodes.iter().rev() {
            let rect = Rect::new(node.position, size(node.width, node.height()));
            if rect.contains(world) {
                return Some(node.id);
            }
        }
        None
    }

    fn select_user(&mut self, id: Option<u64>, context: &mut EventContext<'_>) {
        if self.selected_node.set(id) {
            self.selection_changed.emit(&id);
        }
        context.request_redraw();
    }

    fn port_screen_pos(&self, origin: Point, node_id: u64, port_id: u64) -> Option<Point> {
        let node = self.nodes.iter().find(|n| n.id == node_id)?;
        let world = node.port_world_pos(port_id)?;
        let local = self.world_to_local(world);
        Some(Point::new(origin.x + local.x, origin.y + local.y))
    }
}

impl Default for NodeGraph {
    fn default() -> Self {
        Self::new(Vec::new(), Vec::new())
    }
}

impl Widget for NodeGraph {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.paint(&self.pan);
        properties.paint(&self.zoom);
        properties.paint(&self.selected_node);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("node-graph")
    }

    fn layout(
        &mut self,
        _context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width()
        } else {
            DEFAULT_WIDTH
        };
        let height = if max.height().is_finite() {
            max.height()
        } else {
            DEFAULT_HEIGHT
        };
        self.size = constraints.constrain(size(width, height));
        LayoutResult::new(self.size)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.paint_styled(context, environment, bounds, &DssStyle::default());
    }

    #[allow(clippy::too_many_lines)]
    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        let theme = environment.theme();
        let accent = style.accent_or(theme.accent());
        let fg = style.foreground_or(theme.foreground());
        let radius = style.corner_radius_or(theme.corner_radius());
        let bg = style.background_or(theme.background());
        if !crate::glass::try_paint_glass_panel(context, bounds, radius, bg, theme) {
            context.fill_rounded_rect(bounds, radius, bg);
        }
        context.stroke_rounded_rect(
            bounds,
            crate::glass::glass_corners(radius, theme),
            if self.focused { 1.5 } else { 1.0 },
            if self.focused { accent } else { theme.border() },
        );

        let zoom = self.zoom.get();
        let pan = self.pan.get();
        let shaper = environment.text_shaper();
        let mut title_font = environment.font_for(style);
        title_font.set_size(drawen_render::FontSize::Pixels(
            (theme.font_size_sm() * zoom).clamp(8.0, 24.0),
        ));

        context.with_clip(bounds, |context| {
            // Subtle background dot grid.
            let step = (GRID_STEP * zoom).max(10.0);
            let ox = pan.x.rem_euclid(step);
            let oy = pan.y.rem_euclid(step);
            let dot_color = theme.border().with_alpha(0.55);
            let mut gx = bounds.origin.x + ox;
            while gx < bounds.right() {
                let mut gy = bounds.origin.y + oy;
                while gy < bounds.bottom() {
                    context.fill_rect(Rect::new(Point::new(gx, gy), size(1.5, 1.5)), dot_color);
                    gy += step;
                }
                gx += step;
            }

            // Existing cubic Bézier edges.
            let edge_stroke = StrokeStyle::new((2.0 * zoom).clamp(1.0, 4.0));
            for edge in &self.edges {
                if let (Some(a), Some(b)) = (
                    self.port_screen_pos(bounds.origin, edge.from_node, edge.from_port),
                    self.port_screen_pos(bounds.origin, edge.to_node, edge.to_port),
                ) {
                    context.stroke_path(
                        bezier_edge(a, b),
                        edge_stroke.clone(),
                        accent.with_alpha(0.85),
                    );
                }
            }

            // Live connection preview wire.
            if let Some(DragAction::Connect {
                from_node,
                from_port,
                from_kind,
                cursor_world,
                ..
            }) = self.drag
                && let Some(anchor) = self.port_screen_pos(bounds.origin, from_node, from_port)
            {
                let cl = self.world_to_local(cursor_world);
                let cursor_screen = Point::new(bounds.origin.x + cl.x, bounds.origin.y + cl.y);
                let (a, b) = match from_kind {
                    PortKind::Output => (anchor, cursor_screen),
                    PortKind::Input => (cursor_screen, anchor),
                };
                context.stroke_path(bezier_edge(a, b), edge_stroke, accent);
            }

            // Nodes.
            let selected = self.selected_node.get();
            let node_r = (theme.corner_radius() * zoom).clamp(2.0, 14.0);
            for node in &self.nodes {
                let pos = self.world_to_local(node.position);
                let rect = Rect::new(
                    Point::new(bounds.origin.x + pos.x, bounds.origin.y + pos.y),
                    size(node.width * zoom, node.height() * zoom),
                );
                let is_sel = selected == Some(node.id);
                let node_accent = node.color.unwrap_or(accent);

                if !crate::glass::try_paint_glass_floating(
                    context,
                    rect,
                    node_r,
                    theme.raised_surface(),
                    4.0,
                    theme,
                ) {
                    context.draw_elevation(rect, node_r, 4.0, theme.shadow());
                    context.fill_rounded_rect(rect, node_r, theme.raised_surface());
                }
                // Header tint band.
                let header_h = NODE_HEADER_HEIGHT * zoom;
                let header = Rect::new(rect.origin, size(rect.size.width(), header_h));
                context.fill_rounded_rect(
                    header,
                    crate::glass::glass_corners(node_r, theme),
                    node_accent.with_alpha(0.16),
                );
                context.stroke_rounded_rect(
                    rect,
                    crate::glass::glass_corners(node_r, theme),
                    if is_sel { 2.0 } else { 1.0 },
                    if is_sel { node_accent } else { theme.border() },
                );

                let tl = shaper.layout(
                    &node.title,
                    &TextStyle::new_with_font(title_font.clone(), fg),
                    Some((rect.size.width() - 12.0 * zoom).max(1.0)),
                );
                context.draw_text(
                    tl.clone(),
                    Point::new(
                        rect.origin.x + 8.0 * zoom,
                        rect.origin.y + (header_h - tl.size().height()) / 2.0,
                    ),
                );

                // Ports.
                let pr = (PORT_RADIUS * zoom).clamp(3.0, 10.0);
                for port in &node.ports {
                    let Some(world) = node.port_world_pos(port.id) else {
                        continue;
                    };
                    let pl = self.world_to_local(world);
                    let pc = Point::new(bounds.origin.x + pl.x, bounds.origin.y + pl.y);
                    let pcolor = port.color.unwrap_or(node_accent);
                    let prect =
                        Rect::new(Point::new(pc.x - pr, pc.y - pr), size(pr * 2.0, pr * 2.0));
                    context.fill_rounded_rect(prect, pr, pcolor);
                    context.stroke_rounded_rect(prect, pr, 1.0, theme.surface());

                    let lbl = shaper.layout(
                        &port.label,
                        &TextStyle::new_with_font(title_font.clone(), theme.muted_foreground()),
                        None,
                    );
                    let lx = match port.kind {
                        PortKind::Input => pc.x + pr + 5.0 * zoom,
                        PortKind::Output => pc.x - pr - 5.0 * zoom - lbl.size().width(),
                    };
                    context.draw_text(
                        lbl.clone(),
                        Point::new(lx, pc.y - lbl.size().height() / 2.0),
                    );
                }
            }
        });
    }

    #[allow(clippy::too_many_lines)]
    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer) => {
                context.request_focus();
                if pointer.button == Some(PointerButton::Auxiliary) {
                    self.drag = Some(DragAction::Pan {
                        pointer: pointer.pointer_id,
                        last_screen: pointer.position,
                    });
                    context.capture_pointer(pointer.pointer_id);
                    return EventStatus::Handled;
                }
                if pointer.button != Some(PointerButton::Primary) {
                    return EventStatus::Ignored;
                }
                if let Some((node_id, port_id, kind)) = self.hit_port(pointer.position) {
                    self.drag = Some(DragAction::Connect {
                        pointer: pointer.pointer_id,
                        from_node: node_id,
                        from_port: port_id,
                        from_kind: kind,
                        cursor_world: self.local_to_world(pointer.position),
                    });
                    context.capture_pointer(pointer.pointer_id);
                    context.request_redraw();
                    return EventStatus::Handled;
                }
                let world = self.local_to_world(pointer.position);
                if let Some(node_id) = self.hit_node(world) {
                    self.select_user(Some(node_id), context);
                    let node_pos = self
                        .nodes
                        .iter()
                        .find(|n| n.id == node_id)
                        .map_or(Point::ZERO, |n| n.position);
                    self.drag = Some(DragAction::MoveNode {
                        pointer: pointer.pointer_id,
                        node_id,
                        offset_world: Point::new(world.x - node_pos.x, world.y - node_pos.y),
                    });
                    context.capture_pointer(pointer.pointer_id);
                    return EventStatus::Handled;
                }
                self.select_user(None, context);
                self.drag = Some(DragAction::Pan {
                    pointer: pointer.pointer_id,
                    last_screen: pointer.position,
                });
                context.capture_pointer(pointer.pointer_id);
                EventStatus::Handled
            }
            InputEvent::PointerMove(pointer) => {
                let Some(drag) = self.drag else {
                    return EventStatus::Ignored;
                };
                match drag {
                    DragAction::Pan {
                        pointer: id,
                        last_screen,
                    } if id == pointer.pointer_id => {
                        let pan = self.pan.get();
                        let dx = pointer.position.x - last_screen.x;
                        let dy = pointer.position.y - last_screen.y;
                        self.pan.set(Point::new(pan.x + dx, pan.y + dy));
                        self.drag = Some(DragAction::Pan {
                            pointer: id,
                            last_screen: pointer.position,
                        });
                        context.request_redraw();
                        EventStatus::Handled
                    }
                    DragAction::MoveNode {
                        pointer: id,
                        node_id,
                        offset_world,
                    } if id == pointer.pointer_id => {
                        let world = self.local_to_world(pointer.position);
                        let next = Point::new(world.x - offset_world.x, world.y - offset_world.y);
                        if let Some(node) = self.nodes.iter_mut().find(|n| n.id == node_id) {
                            node.position = next;
                            self.node_moved.emit(&(node_id, next));
                            context.request_redraw();
                        }
                        EventStatus::Handled
                    }
                    DragAction::Connect {
                        pointer: id,
                        from_node,
                        from_port,
                        from_kind,
                        ..
                    } if id == pointer.pointer_id => {
                        self.drag = Some(DragAction::Connect {
                            pointer: id,
                            from_node,
                            from_port,
                            from_kind,
                            cursor_world: self.local_to_world(pointer.position),
                        });
                        context.request_redraw();
                        EventStatus::Handled
                    }
                    _ => EventStatus::Ignored,
                }
            }
            InputEvent::PointerUp(pointer) | InputEvent::PointerCancel(pointer) => {
                let Some(drag) = self.drag else {
                    return EventStatus::Ignored;
                };
                let drag_id = match drag {
                    DragAction::Pan { pointer, .. }
                    | DragAction::MoveNode { pointer, .. }
                    | DragAction::Connect { pointer, .. } => pointer,
                };
                if drag_id != pointer.pointer_id {
                    return EventStatus::Ignored;
                }
                self.drag = None;
                context.release_pointer(pointer.pointer_id);
                if let DragAction::Connect {
                    from_node,
                    from_port,
                    from_kind,
                    ..
                } = drag
                    && let Some((to_node, to_port, to_kind)) = self.hit_port(pointer.position)
                    && from_node != to_node
                    && from_kind != to_kind
                {
                    let edge = match from_kind {
                        PortKind::Output => GraphEdge {
                            from_node,
                            from_port,
                            to_node,
                            to_port,
                        },
                        PortKind::Input => GraphEdge {
                            from_node: to_node,
                            from_port: to_port,
                            to_node: from_node,
                            to_port: from_port,
                        },
                    };
                    if !self.edges.contains(&edge) {
                        self.edges.push(edge);
                        self.connected.emit(&edge);
                    }
                }
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::Wheel(wheel) => {
                let delta = match wheel.delta {
                    WheelDelta::Lines(d) => d.y * 0.12,
                    WheelDelta::Pixels(d) => d.y * 0.002,
                };
                let old_zoom = self.zoom.get();
                let new_zoom = normalize_zoom(old_zoom * (1.0 + delta));
                if (new_zoom - old_zoom).abs() > f32::EPSILON {
                    // Zoom around pointer position.
                    let before = self.local_to_world(wheel.position);
                    self.zoom.set(new_zoom);
                    let pan = self.pan.get();
                    let after_x = before.x * new_zoom + pan.x;
                    let after_y = before.y * new_zoom + pan.y;
                    self.pan.set(Point::new(
                        pan.x + (wheel.position.x - after_x),
                        pan.y + (wheel.position.y - after_y),
                    ));
                    context.request_redraw();
                    context.stop_propagation();
                    return EventStatus::Handled;
                }
                EventStatus::Ignored
            }
            InputEvent::KeyDown(key) if key.key == Key::Named(NamedKey::Escape) => {
                self.select_user(None, context);
                EventStatus::Handled
            }
            InputEvent::FocusChanged(focus) => {
                self.focused = focus.focused == Some(context.current_target());
                context.request_redraw();
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn accessibility(&self) -> Accessibility {
        let accessibility = Accessibility::new(AccessibilityRole::List)
            .with_value(format!(
                "{} nodes, {} edges",
                self.nodes.len(),
                self.edges.len()
            ))
            .with_states(AccessibilityState::FOCUSABLE);
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility.with_label("Node graph"),
        }
    }
}

fn bezier_edge(from: Point, to: Point) -> Arc<Path> {
    let dx = ((to.x - from.x).abs() * 0.5).max(40.0);
    let c1 = Point::new(from.x + dx, from.y);
    let c2 = Point::new(to.x - dx, to.y);
    let mut path = Path::new();
    path.move_to(from).cubic_to(c1, c2, to);
    Arc::new(path)
}

fn normalize_zoom(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_ZOOM, MAX_ZOOM)
    } else {
        1.0
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0))
        .expect("node graph sizes are non-negative and finite")
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use drawen_core::{Modifiers, PointerButtons, PointerEvent, PointerType};
    use drawen_ui::UiRuntime;

    use super::*;

    fn ptr(kind: fn(PointerEvent) -> InputEvent, p: Point, buttons: PointerButtons) -> InputEvent {
        kind(PointerEvent {
            pointer_id: PointerId(1),
            position: p,
            button: Some(PointerButton::Primary),
            buttons,
            modifiers: Modifiers::NONE,
            pointer_type: PointerType::Mouse,
            pressure: 0.0,
            click_count: 1,
        })
    }

    #[test]
    fn dragging_node_moves_it_and_dragging_ports_connects_edge() {
        let n1 = GraphNode::new(1, "Source", Point::new(40.0, 40.0))
            .with_port(GraphPort::output(10, "out"));
        let n2 = GraphNode::new(2, "Sink", Point::new(300.0, 40.0))
            .with_port(GraphPort::input(20, "in"));
        let out_pos = n1.port_world_pos(10).unwrap();
        let in_pos = n2.port_world_pos(20).unwrap();

        let graph = NodeGraph::new(vec![n1, n2], Vec::new());
        let moved = Rc::new(RefCell::new(Vec::new()));
        let _s1 = graph.node_moved().subscribe({
            let moved = Rc::clone(&moved);
            move |entry| moved.borrow_mut().push(*entry)
        });
        let connected = Rc::new(RefCell::new(Vec::new()));
        let _s2 = graph.connected().subscribe({
            let connected = Rc::clone(&connected);
            move |edge| connected.borrow_mut().push(*edge)
        });

        let mut runtime = UiRuntime::new(graph);
        runtime
            .layout(Constraints::tight(size(640.0, 380.0)).unwrap())
            .expect("layout succeeds");

        // Drag from n1 output port to n2 input port.
        let _ = runtime.dispatch_event(&ptr(
            InputEvent::PointerDown,
            out_pos,
            PointerButtons::PRIMARY,
        ));
        let _ = runtime.dispatch_event(&ptr(
            InputEvent::PointerMove,
            in_pos,
            PointerButtons::PRIMARY,
        ));
        let _ = runtime.dispatch_event(&ptr(InputEvent::PointerUp, in_pos, PointerButtons::NONE));
        assert_eq!(
            *connected.borrow(),
            vec![GraphEdge {
                from_node: 1,
                from_port: 10,
                to_node: 2,
                to_port: 20,
            }]
        );

        // Drag n1 body by (+20, +10).
        let _ = runtime.dispatch_event(&ptr(
            InputEvent::PointerDown,
            Point::new(80.0, 55.0),
            PointerButtons::PRIMARY,
        ));
        let _ = runtime.dispatch_event(&ptr(
            InputEvent::PointerMove,
            Point::new(100.0, 65.0),
            PointerButtons::PRIMARY,
        ));
        let _ = runtime.dispatch_event(&ptr(
            InputEvent::PointerUp,
            Point::new(100.0, 65.0),
            PointerButtons::NONE,
        ));
        assert!(!moved.borrow().is_empty());
        assert_eq!(moved.borrow().last().unwrap().0, 1);
    }
}
