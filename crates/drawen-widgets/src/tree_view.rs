use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

use drawen_core::{
    Color, Constraints, InputEvent, Key, NamedKey, Point, PointerButton, PointerEvent, PointerId,
    Rect, Size, WheelDelta,
};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, DssStyle, EventContext, EventPhase, EventStatus, LayoutContext,
    LayoutResult, Property, PropertyRegistration, Scrollbar, ScrollbarAxis, ScrollbarGeometry,
    ScrollbarMetrics, ScrollbarPress, Signal, StyleTarget, UiEnvironment, Widget,
};

const DEFAULT_WIDTH: f32 = 240.0;
const ROW_PADDING: f32 = 4.0;
const INDENT: f32 = 16.0;
const TWISTY_WIDTH: f32 = 16.0;
const LEFT_PADDING: f32 = 8.0;
const DOUBLE_CLICK_INTERVAL: Duration = Duration::from_millis(400);

/// One node of a [`TreeView`]: a stable id, a display label, and child nodes.
///
/// Ids address selection and expansion, so they must be unique across the
/// whole tree; labels are what the user reads.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TreeNode {
    id: String,
    label: String,
    children: Vec<TreeNode>,
}

impl TreeNode {
    /// Creates a leaf node with a stable id and a display label.
    #[must_use]
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            children: Vec::new(),
        }
    }

    /// Returns this node with one appended child.
    #[must_use]
    pub fn child(mut self, child: Self) -> Self {
        self.children.push(child);
        self
    }

    /// Returns this node with `children` appended after any existing ones.
    #[must_use]
    pub fn with_children(mut self, children: Vec<Self>) -> Self {
        self.children.extend(children);
        self
    }

    /// Returns the stable id used by selection and expansion.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Returns the display label.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Returns the child nodes in display order.
    #[must_use]
    pub fn children(&self) -> &[Self] {
        &self.children
    }
}

/// A row of the flattened visible tree, rebuilt whenever structure changes.
#[derive(Clone, Debug)]
struct Row {
    id: String,
    label: String,
    depth: usize,
    has_children: bool,
    expanded: bool,
    parent: Option<usize>,
}

/// A hierarchical list with expandable branches and single selection.
///
/// The tree flattens to the rows whose ancestors are all expanded; selection
/// addresses nodes by id, so it survives expanding and collapsing. The
/// selection is a [`Property<Option<String>>`]: bind application state with
/// `runtime.bind_layout(&tree.selected(), &state.current_node)`, because a
/// bound write moves the keyboard cursor during layout. [`Self::changed`]
/// fires only on user selection, [`Self::activated`] on double-click or Enter,
/// and [`Self::toggled`] on user expand/collapse.
///
/// Clicking a row selects it; clicking its twisty expands or collapses the
/// branch. A secondary press selects the row and reports
/// [`Self::context_menu_requested`]; the press also bubbles, so wrapping the
/// tree in [`crate::ContextMenu`] opens a menu without extra wiring.
/// `ArrowUp`/`ArrowDown` move the selection, `ArrowRight` expands or
/// enters a branch, `ArrowLeft` collapses or leaves it, `Home`/`End` jump to the
/// ends, and `Enter` activates the selected row. `Space` expands or collapses
/// a branch and activates a leaf. Content taller than the control scrolls with
/// the wheel or the overlay scrollbar: drag its thumb to scroll, click the
/// track to page by a viewport.
pub struct TreeView {
    roots: Vec<TreeNode>,
    expanded_ids: BTreeSet<String>,
    rows: Vec<Row>,
    layouts: Vec<TextLayout>,
    selected: Property<Option<String>>,
    changed: Signal<Option<String>>,
    activated: Signal<String>,
    toggled: Signal<(String, bool)>,
    context_menu_requested: Signal<Point>,
    cursor: Option<usize>,
    /// The selection value the cursor was last aligned to. Lets layout tell an
    /// external property write (which must move the cursor) from a twisty
    /// toggle (which moves the cursor without changing the selection).
    last_selected: Option<String>,
    row_height: f32,
    scroll_y: f32,
    size: Size,
    bar: Scrollbar,
    bar_metrics: Option<ScrollbarMetrics>,
    focused: bool,
    pressed_pointer: Option<PointerId>,
    last_click: Option<(Instant, Point)>,
    enabled: Property<bool>,
}

impl TreeView {
    /// Creates an empty tree.
    #[must_use]
    pub fn new() -> Self {
        Self {
            roots: Vec::new(),
            expanded_ids: BTreeSet::new(),
            rows: Vec::new(),
            layouts: Vec::new(),
            selected: Property::new(None),
            changed: Signal::new(),
            activated: Signal::new(),
            toggled: Signal::new(),
            context_menu_requested: Signal::new(),
            cursor: None,
            last_selected: None,
            row_height: 22.0,
            scroll_y: 0.0,
            size: Size::ZERO,
            bar: Scrollbar::new(),
            bar_metrics: None,
            focused: false,
            pressed_pointer: None,
            last_click: None,
            enabled: Property::new(true),
        }
    }

    /// Returns this tree displaying `roots`.
    #[must_use]
    pub fn with_roots(mut self, roots: Vec<TreeNode>) -> Self {
        self.set_roots(roots);
        self
    }

    /// Replaces the displayed nodes, pruning expansion and selection to ids
    /// that still exist.
    pub fn set_roots(&mut self, roots: Vec<TreeNode>) {
        self.roots = roots;
        let ids = self.all_ids();
        self.expanded_ids.retain(|id| ids.contains(id));
        let selected = self.selected.get();
        if selected.is_some_and(|id| !ids.contains(&id)) {
            self.selected.set(None);
        }
        self.rebuild_rows();
    }

    /// Returns the selection property shared with this tree.
    ///
    /// The property's `changed` signal fires on every write; [`Self::changed`]
    /// fires only on user interaction. Read the id with `tree.selected().get()`.
    pub fn selected(&self) -> Property<Option<String>> {
        self.selected.clone()
    }

    /// Returns a signal emitted when the user selects a different node.
    #[must_use]
    pub fn changed(&self) -> Signal<Option<String>> {
        self.changed.clone()
    }

    /// Returns the enabled property shared with this tree.
    ///
    /// A disabled tree ignores selection and activation input, skips
    /// sequential focus, reports the disabled accessibility state (styled as
    /// `tree-view:disabled` in DSS), and paints muted colors. Wheel scrolling
    /// keeps working so the content stays readable. Bind application state
    /// with `runtime.bind(&tree.enabled(), &state.allow_edit)`.
    pub fn enabled(&self) -> Property<bool> {
        self.enabled.clone()
    }

    /// Returns whether the tree accepts selection input.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled.get()
    }

    /// Sets whether the tree accepts selection input.
    ///
    /// Disabling stops an in-flight press from selecting; the captured
    /// pointer is still released on its up event. When the property is
    /// watched or bound through the runtime, the change invalidates paint.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled.set(enabled);
    }

    /// Returns this tree with the supplied enabled state.
    #[must_use]
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.set_enabled(enabled);
        self
    }

    /// Returns a signal emitted when the user activates a row with a
    /// double-click or Enter.
    #[must_use]
    pub fn activated(&self) -> Signal<String> {
        self.activated.clone()
    }

    /// Returns a signal emitted when the user expands or collapses a branch,
    /// carrying the node id and its new expanded state.
    #[must_use]
    pub fn toggled(&self) -> Signal<(String, bool)> {
        self.toggled.clone()
    }

    /// Returns a signal emitted when a secondary press requests a context
    /// menu, with the press position in the tree's local coordinates.
    ///
    /// The row under the press becomes selected. The event keeps bubbling, so
    /// a [`crate::ContextMenu`] wrapper opens its own menu; subscribe to this
    /// signal only for a custom overlay.
    #[must_use]
    pub fn context_menu_requested(&self) -> Signal<Point> {
        self.context_menu_requested.clone()
    }

    /// Selects a node by id without emitting the user-only [`Self::changed`].
    ///
    /// Unknown ids clear the selection. The cursor follows the selection so
    /// keyboard navigation continues from the programmatic choice.
    pub fn set_selected(&mut self, id: Option<&str>) {
        let id = id.filter(|id| self.rows.iter().any(|row| row.id == *id));
        self.selected.set(id.map(str::to_owned));
        self.cursor = id.and_then(|id| self.rows.iter().position(|row| row.id == id));
        self.last_selected = self.selected.get();
        self.ensure_cursor_visible();
    }

    /// Returns whether the branch `id` is expanded.
    #[must_use]
    pub fn is_expanded(&self, id: &str) -> bool {
        self.expanded_ids.contains(id)
    }

    /// Expands a branch without emitting the user-only [`Self::toggled`].
    pub fn expand(&mut self, id: &str) {
        if self.expanded_ids.insert(id.to_owned()) {
            self.rebuild_rows();
        }
    }

    /// Collapses a branch without emitting the user-only [`Self::toggled`].
    pub fn collapse(&mut self, id: &str) {
        if self.expanded_ids.remove(id) {
            self.rebuild_rows();
        }
    }

    /// Returns the number of currently visible rows.
    #[must_use]
    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    fn all_ids(&self) -> BTreeSet<String> {
        let mut ids = BTreeSet::new();
        let mut stack: Vec<&TreeNode> = self.roots.iter().collect();
        while let Some(node) = stack.pop() {
            ids.insert(node.id.clone());
            stack.extend(node.children.iter());
        }
        ids
    }

    fn rebuild_rows(&mut self) {
        // Remember the cursor's node by id so a rebuild (reorder, expand,
        // collapse) can restore it by identity instead of a stale index.
        let previous_id = self
            .cursor
            .and_then(|cursor| self.rows.get(cursor))
            .map(|row| row.id.clone());
        let mut rows = Vec::new();
        let mut stack: Vec<(&TreeNode, usize, Option<usize>)> = self
            .roots
            .iter()
            .rev()
            .map(|node| (node, 0, None))
            .collect();
        while let Some((node, depth, parent)) = stack.pop() {
            let index = rows.len();
            let expanded = self.expanded_ids.contains(&node.id);
            rows.push(Row {
                id: node.id.clone(),
                label: node.label.clone(),
                depth,
                has_children: !node.children.is_empty(),
                expanded,
                parent,
            });
            if expanded {
                stack.extend(
                    node.children
                        .iter()
                        .rev()
                        .map(|child| (child, depth + 1, Some(index))),
                );
            }
        }
        self.rows = rows;
        self.layouts.clear();
        // Restore the cursor by id: the selected node's new row first, then the
        // previous cursor's node, then the nearest visible ancestor of either
        // (a node hidden inside a collapsed branch keeps its id). Only an empty
        // tree leaves the cursor unset.
        let selected = self.selected.get();
        let selected_pos = selected
            .as_deref()
            .and_then(|id| self.rows.iter().position(|row| row.id == id));
        let previous_pos = previous_id
            .as_deref()
            .and_then(|id| self.rows.iter().position(|row| row.id == id));
        self.cursor = selected_pos
            .or(previous_pos)
            .or_else(|| {
                selected
                    .as_deref()
                    .and_then(|id| self.nearest_visible_ancestor(id))
            })
            .or_else(|| {
                previous_id
                    .as_deref()
                    .and_then(|id| self.nearest_visible_ancestor(id))
            })
            .or_else(|| (!self.rows.is_empty()).then_some(0));
        self.last_selected = selected;
        self.scroll_y = self.scroll_y.min(self.max_scroll());
    }

    /// Returns the row of the deepest visible ancestor of `id`, used when the
    /// node itself is hidden inside a collapsed branch.
    fn nearest_visible_ancestor(&self, id: &str) -> Option<usize> {
        fn visit<'a>(
            node: &'a TreeNode,
            id: &str,
            path: &mut Vec<&'a str>,
            rows: &[Row],
        ) -> Option<usize> {
            if node.id == id {
                return path
                    .iter()
                    .rev()
                    .find_map(|ancestor| rows.iter().position(|row| row.id == *ancestor));
            }
            path.push(node.id.as_str());
            for child in &node.children {
                if let Some(found) = visit(child, id, path, rows) {
                    return Some(found);
                }
            }
            path.pop();
            None
        }
        let mut path = Vec::new();
        self.roots
            .iter()
            .find_map(|root| visit(root, id, &mut path, &self.rows))
    }

    /// Moves the cursor to the selected node when the selection property was
    /// written externally (a bind copy or programmatic set), so keyboard
    /// navigation continues from the bound choice. Paths that already place the
    /// cursor refresh `last_selected`, making this a no-op for them and keeping
    /// it from overriding a twisty toggle's cursor.
    fn sync_cursor_to_selection(&mut self) {
        let selected = self.selected.get();
        if selected == self.last_selected {
            return;
        }
        self.cursor = match selected.as_deref() {
            Some(id) => self
                .rows
                .iter()
                .position(|row| row.id == id)
                .or_else(|| self.nearest_visible_ancestor(id)),
            None => None,
        };
        self.last_selected = selected;
        self.ensure_cursor_visible();
    }

    fn max_scroll(&self) -> f32 {
        (self.content_height() - self.size.height()).max(0.0)
    }

    /// Applies a user scroll, waking paint only on a real change. Returns
    /// whether the offset moved.
    fn scroll_user(&mut self, target: f32, context: &mut EventContext<'_>) -> bool {
        let old = self.scroll_y;
        self.scroll_y = target.clamp(0.0, self.max_scroll());
        if (self.scroll_y - old).abs() > f32::EPSILON {
            context.request_redraw();
            true
        } else {
            false
        }
    }

    /// The shared scrollbar geometry along the trailing edge, in local
    /// coordinates, present only while the rows overflow.
    fn bar_geometry(&self) -> Option<ScrollbarGeometry> {
        ScrollbarGeometry::new(
            Rect::new(Point::ZERO, self.size),
            ScrollbarAxis::Vertical,
            self.bar_metrics?,
            self.scroll_y,
            self.max_scroll(),
            self.size.height(),
            self.content_height(),
        )
    }

    /// Handles a primary press on a row: toggles a twisty, selects the row,
    /// and emits activation on a double click.
    fn press_row(&mut self, context: &mut EventContext<'_>, pointer: &PointerEvent) -> EventStatus {
        context.request_focus();
        context.capture_pointer(pointer.pointer_id);
        self.pressed_pointer = Some(pointer.pointer_id);
        let Some(row) = self.row_at(pointer.position) else {
            return EventStatus::Handled;
        };
        if self.twisty_at(row, pointer.position) && self.rows[row].has_children {
            self.toggle_row(row, context, true);
            return EventStatus::Handled;
        }
        let now = Instant::now();
        let double_click = self.last_click.is_some_and(|(time, last)| {
            now.duration_since(time) <= DOUBLE_CLICK_INTERVAL
                && (last.x - pointer.position.x).abs() <= 4.0
                && (last.y - pointer.position.y).abs() <= 4.0
        });
        self.last_click = Some((now, pointer.position));
        self.select_row(row, context, true);
        if double_click {
            let id = self.rows[row].id.clone();
            self.activated.emit(&id);
        }
        EventStatus::Handled
    }

    /// Handles a press on the scrollbar, which sits above the rows: it
    /// scrolls instead of selecting. Like the wheel, it keeps working while
    /// disabled. Returns `Ignored` off the bar.
    fn press_bar(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if let InputEvent::PointerDown(pointer) = event
            && let Some(geometry) = self.bar_geometry()
            && let Some(press) = self.bar.press(
                pointer,
                &geometry,
                ScrollbarAxis::Vertical,
                self.max_scroll(),
            )
        {
            context.request_focus();
            match press {
                ScrollbarPress::Grab => {
                    context.capture_pointer(pointer.pointer_id);
                }
                ScrollbarPress::Track { direction, .. } => {
                    // A track click pages toward the click; the drag armed
                    // by the press is dropped because paging does not grab.
                    self.bar.cancel();
                    self.scroll_user(self.scroll_y + direction * self.size.height(), context);
                }
            }
            context.stop_propagation();
            return EventStatus::Handled;
        }
        EventStatus::Ignored
    }

    /// Moves the scroll offset with a captured thumb drag.
    fn drag_bar(&mut self, pointer: &PointerEvent, context: &mut EventContext<'_>) {
        if !pointer.buttons.contains_button(PointerButton::Primary) {
            self.bar.release(pointer.pointer_id);
            context.release_pointer(pointer.pointer_id);
            context.request_redraw();
            return;
        }
        let Some(geometry) = self.bar_geometry() else {
            return;
        };
        if let Some(offset) = self.bar.drag_offset(
            pointer,
            &geometry,
            ScrollbarAxis::Vertical,
            self.max_scroll(),
        ) {
            self.scroll_user(offset, context);
        }
    }

    #[allow(clippy::cast_precision_loss)]
    fn content_height(&self) -> f32 {
        self.rows.len() as f32 * self.row_height
    }

    /// Widget-local top of a flattened row, after scrolling.
    #[allow(clippy::cast_precision_loss)]
    fn row_top(&self, row: usize) -> f32 {
        row as f32 * self.row_height - self.scroll_y
    }

    #[allow(clippy::cast_precision_loss)]
    fn ensure_cursor_visible(&mut self) {
        let Some(cursor) = self.cursor else {
            return;
        };
        let top = cursor as f32 * self.row_height;
        if top < self.scroll_y {
            self.scroll_y = top;
        } else if top + self.row_height > self.scroll_y + self.size.height() {
            self.scroll_y = top + self.row_height - self.size.height();
        }
        self.scroll_y = self.scroll_y.clamp(0.0, self.max_scroll());
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    fn row_at(&self, position: Point) -> Option<usize> {
        let index = ((position.y + self.scroll_y) / self.row_height).floor();
        if index < 0.0 || index >= self.rows.len() as f32 {
            return None;
        }
        Some(index as usize)
    }

    #[allow(clippy::cast_precision_loss)]
    fn twisty_at(&self, row: usize, position: Point) -> bool {
        let left = LEFT_PADDING + self.rows[row].depth as f32 * INDENT;
        position.x >= left && position.x < left + TWISTY_WIDTH
    }

    fn select_row(&mut self, row: usize, context: &mut EventContext<'_>, user: bool) {
        self.select_row_inner(row, user);
        context.request_redraw();
    }

    /// Selection without an event context, shared with accessibility actions.
    fn select_row_inner(&mut self, row: usize, user: bool) {
        self.cursor = Some(row);
        let id = self.rows[row].id.clone();
        let current = self.selected.get();
        if current.as_deref() != Some(id.as_str()) {
            self.selected.set(Some(id));
            if user {
                self.changed.emit(&self.selected.get());
            }
        }
        self.last_selected = self.selected.get();
        self.ensure_cursor_visible();
    }

    fn toggle_row(&mut self, row: usize, context: &mut EventContext<'_>, user: bool) {
        let node = &self.rows[row];
        if !node.has_children {
            return;
        }
        let id = node.id.clone();
        let expanded = if node.expanded {
            self.expanded_ids.remove(&id);
            false
        } else {
            self.expanded_ids.insert(id.clone());
            true
        };
        self.rebuild_rows();
        self.cursor = self.rows.iter().position(|row| row.id == id);
        if user {
            self.toggled.emit(&(id, expanded));
        }
        context.request_layout();
    }

    fn move_cursor(&mut self, row: usize, context: &mut EventContext<'_>) {
        self.select_row(row, context, true);
    }
}

impl Default for TreeView {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for TreeView {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        // Layout, not paint: a write to the selection must re-run layout so the
        // cursor can follow the bound id (see `sync_cursor_to_selection`).
        properties.layout(&self.selected);
        properties.paint(&self.enabled);
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        let environment = context.environment();
        self.bar_metrics = Some(ScrollbarMetrics::from_theme(environment.theme()));
        let font = environment.font_for(&style);
        let font_size = font.pixel_size(environment.logical_dpi());
        self.row_height = font_size + ROW_PADDING * 2.0;
        let text_style =
            TextStyle::new_with_font(font, style.foreground_or(environment.theme().foreground()));
        self.layouts = self
            .rows
            .iter()
            .map(|row| {
                environment
                    .text_shaper()
                    .layout(&row.label, &text_style, None)
            })
            .collect();
        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width()
        } else {
            DEFAULT_WIDTH
        };
        let natural_height = self.content_height();
        let height = if max.height().is_finite() {
            max.height().min(natural_height)
        } else {
            natural_height
        };
        self.size = constraints.constrain(size(width, height));
        // A bind copy or programmatic write to `selected` moves the cursor so
        // the next arrow key starts from the bound node.
        self.sync_cursor_to_selection();
        self.scroll_y = self.scroll_y.min(self.max_scroll());
        LayoutResult::new(self.size)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("tree-view")
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.paint_styled(context, environment, bounds, &DssStyle::default());
    }

    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        let theme = environment.theme();
        let enabled = self.is_enabled();
        let foreground = if enabled {
            style.foreground_or(theme.foreground())
        } else {
            style.foreground_or(theme.disabled_foreground())
        };
        let accent = style.accent_or(theme.accent());
        let accent = if enabled {
            accent
        } else {
            accent.mix(theme.disabled_foreground(), 0.5)
        };
        let radius = style.corner_radius_or(theme.corner_radius());
        let bg = style.background_or(theme.surface());
        if !crate::glass::try_paint_glass_panel(context, bounds, radius, bg, theme) {
            context.fill_rounded_rect(bounds, radius, bg);
        }
        let selected = self.selected.get();
        context.with_clip(bounds, |context| {
            let first = (self.scroll_y / self.row_height).floor() as usize;
            let visible = (self.size.height() / self.row_height).ceil() as usize + 1;
            for row in first..(first + visible).min(self.rows.len()) {
                let node = &self.rows[row];
                let top = bounds.origin.y + row as f32 * self.row_height - self.scroll_y;
                let row_rect = Rect::new(
                    Point::new(bounds.origin.x, top),
                    size(self.size.width(), self.row_height),
                );
                if selected.as_deref() == Some(node.id.as_str()) {
                    let tint = if enabled {
                        theme.selection()
                    } else {
                        theme.selection().mix(theme.disabled_foreground(), 0.5)
                    };
                    context.fill_rect(row_rect, tint);
                } else if self.focused && self.cursor == Some(row) {
                    context.stroke_rect(row_rect, 1.0, accent.with_alpha(0.5));
                }
                let twisty_x = bounds.origin.x + LEFT_PADDING + node.depth as f32 * INDENT;
                if node.has_children {
                    paint_twisty(
                        context,
                        Point::new(
                            twisty_x + (TWISTY_WIDTH - 8.0) / 2.0,
                            top + (self.row_height - 8.0) / 2.0,
                        ),
                        node.expanded,
                        foreground,
                    );
                }
                if let Some(layout) = self.layouts.get(row) {
                    let layout = if layout.color() == foreground {
                        layout.clone()
                    } else {
                        layout.clone().with_color(foreground)
                    };
                    let text_height = layout.size().height();
                    context.draw_text(
                        layout,
                        Point::new(
                            twisty_x + TWISTY_WIDTH,
                            top + (self.row_height - text_height) / 2.0,
                        ),
                    );
                }
            }
        });
    }

    fn paint_above_children(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
    ) {
        if let Some(geometry) = self.bar_geometry() {
            self.bar
                .paint(context, bounds.origin, &geometry, environment.theme());
        }
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        let status = self.press_bar(context, event);
        if status.is_handled() {
            return status;
        }
        match event {
            InputEvent::PointerDown(pointer)
                if pointer.button == Some(PointerButton::Secondary) && self.is_enabled() =>
            {
                context.request_focus();
                if let Some(row) = self.row_at(pointer.position) {
                    self.select_row(row, context, true);
                }
                self.context_menu_requested.emit(&pointer.position);
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerDown(pointer)
                if pointer.button == Some(PointerButton::Primary) && self.is_enabled() =>
            {
                self.press_row(context, pointer)
            }
            InputEvent::PointerMove(pointer) => {
                if self.bar.dragging_pointer() == Some(pointer.pointer_id) {
                    self.drag_bar(pointer, context);
                    return EventStatus::Handled;
                }
                if self
                    .bar
                    .update_hover(Some(pointer.position), self.bar_geometry().as_ref())
                {
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::PointerLeave(_) => {
                if self.bar.update_hover(None, None) {
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::PointerUp(pointer) | InputEvent::PointerCancel(pointer)
                if self.bar.dragging_pointer() == Some(pointer.pointer_id) =>
            {
                self.bar.release(pointer.pointer_id);
                context.release_pointer(pointer.pointer_id);
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerUp(pointer) if self.pressed_pointer == Some(pointer.pointer_id) => {
                self.pressed_pointer = None;
                context.release_pointer(pointer.pointer_id);
                EventStatus::Handled
            }
            InputEvent::PointerCancel(pointer) => {
                self.pressed_pointer = None;
                self.bar.cancel();
                context.release_pointer(pointer.pointer_id);
                EventStatus::Handled
            }
            InputEvent::Wheel(wheel) => {
                let delta = match wheel.delta {
                    WheelDelta::Pixels(delta) => delta,
                    WheelDelta::Lines(delta) => Point::new(delta.x * 24.0, delta.y * 24.0),
                };
                if self.max_scroll() <= 0.0 {
                    return EventStatus::Ignored;
                }
                let old = self.scroll_y;
                self.scroll_y = (self.scroll_y - delta.y).clamp(0.0, self.max_scroll());
                context.request_redraw();
                if (self.scroll_y - old).abs() > f32::EPSILON {
                    // Consumed the scroll; do not also scroll an ancestor.
                    context.stop_propagation();
                }
                EventStatus::Handled
            }
            InputEvent::KeyDown(key) if self.is_enabled() => self.handle_key(context, key),
            InputEvent::FocusChanged(focus) => {
                self.focused = focus.focused == Some(context.current_target());
                context.request_redraw();
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn accepts_focus(&self) -> bool {
        self.is_enabled()
    }

    fn accessibility(&self) -> Accessibility {
        let label = self
            .selected
            .get()
            .and_then(|id| self.rows.iter().find(|row| row.id == id))
            .map(|row| row.label.clone())
            .unwrap_or_default();
        let accessibility = Accessibility::new(AccessibilityRole::List).with_value(label);
        if !self.is_enabled() {
            return accessibility.with_states(AccessibilityState::DISABLED);
        }
        accessibility
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(
                AccessibilityActions::FOCUS
                    | AccessibilityActions::SELECT
                    | AccessibilityActions::EXPAND
                    | AccessibilityActions::COLLAPSE
                    | AccessibilityActions::INCREMENT
                    | AccessibilityActions::DECREMENT,
            )
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        if !self.is_enabled() || self.rows.is_empty() {
            return false;
        }
        if matches!(
            action,
            AccessibilityAction::Increment | AccessibilityAction::Decrement
        ) {
            // Like the arrow keys: walk the flattened rows from the cursor.
            let cursor = self.cursor.unwrap_or(0);
            let next = if matches!(action, AccessibilityAction::Increment) {
                (cursor + 1).min(self.rows.len() - 1)
            } else {
                cursor.saturating_sub(1)
            };
            self.select_row_inner(next, true);
            return true;
        }
        let Some(cursor) = self.cursor else {
            return false;
        };
        match action {
            AccessibilityAction::Select => {
                let id = self.rows[cursor].id.clone();
                self.selected.set(Some(id));
                self.last_selected = self.selected.get();
                true
            }
            AccessibilityAction::Expand => {
                let id = self.rows[cursor].id.clone();
                self.expand(&id);
                true
            }
            AccessibilityAction::Collapse => {
                let id = self.rows[cursor].id.clone();
                self.collapse(&id);
                true
            }
            _ => false,
        }
    }

    fn accessibility_children(&self) -> Vec<Accessibility> {
        let selected = self.selected.get();
        self.rows
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let mut child = Accessibility::new(AccessibilityRole::ListItem)
                    .with_label(row.label.clone())
                    .with_pos_in_set(index + 1, self.rows.len())
                    .with_actions(AccessibilityActions::SELECT | AccessibilityActions::CLICK)
                    .with_bounds(Rect::new(
                        Point::new(0.0, self.row_top(index)),
                        size(self.size.width(), self.row_height),
                    ));
                if selected.as_deref() == Some(row.id.as_str()) {
                    child.states |= AccessibilityState::SELECTED;
                }
                if row.has_children {
                    if row.expanded {
                        child.states |= AccessibilityState::EXPANDED;
                        child.actions |= AccessibilityActions::COLLAPSE;
                    } else {
                        child.states |= AccessibilityState::COLLAPSED;
                        child.actions |= AccessibilityActions::EXPAND;
                    }
                }
                if !self.is_enabled() {
                    child.states |= AccessibilityState::DISABLED;
                }
                child
            })
            .collect()
    }

    fn accessibility_child_action(&mut self, index: usize, action: &AccessibilityAction) -> bool {
        if !self.is_enabled() || index >= self.rows.len() {
            return false;
        }
        match action {
            AccessibilityAction::Select | AccessibilityAction::Click => {
                self.select_row_inner(index, matches!(action, AccessibilityAction::Click));
                true
            }
            AccessibilityAction::Expand => {
                let row = &self.rows[index];
                if !row.has_children || row.expanded {
                    return false;
                }
                let id = row.id.clone();
                self.expand(&id);
                true
            }
            AccessibilityAction::Collapse => {
                let row = &self.rows[index];
                if !row.has_children || !row.expanded {
                    return false;
                }
                let id = row.id.clone();
                self.collapse(&id);
                true
            }
            _ => false,
        }
    }
}

impl TreeView {
    fn handle_key(
        &mut self,
        context: &mut EventContext<'_>,
        key: &drawen_core::KeyEvent,
    ) -> EventStatus {
        if self.rows.is_empty() {
            return EventStatus::Ignored;
        }
        let cursor = self.cursor.unwrap_or(0);
        match key.key {
            Key::Named(NamedKey::ArrowDown) => {
                self.move_cursor((cursor + 1).min(self.rows.len() - 1), context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowUp) => {
                self.move_cursor(cursor.saturating_sub(1), context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowRight) => {
                let row = &self.rows[cursor];
                if row.has_children && !row.expanded {
                    self.toggle_row(cursor, context, true);
                } else if row.has_children {
                    self.move_cursor(cursor + 1, context);
                }
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowLeft) => {
                let row = &self.rows[cursor];
                if row.expanded {
                    self.toggle_row(cursor, context, true);
                } else if let Some(parent) = row.parent {
                    self.move_cursor(parent, context);
                }
                EventStatus::Handled
            }
            Key::Named(NamedKey::Home) => {
                self.move_cursor(0, context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::End) => {
                self.move_cursor(self.rows.len() - 1, context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::PageUp | NamedKey::PageDown) => {
                let page = (self.size.height() / self.row_height).floor().max(1.0);
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let page = page as usize;
                let row = if matches!(key.key, Key::Named(NamedKey::PageUp)) {
                    cursor.saturating_sub(page)
                } else {
                    (cursor + page).min(self.rows.len() - 1)
                };
                self.move_cursor(row, context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::Enter) if !key.repeat => {
                let id = self.rows[cursor].id.clone();
                self.activated.emit(&id);
                EventStatus::Handled
            }
            Key::Named(NamedKey::Space) if !key.repeat => {
                if self.rows[cursor].has_children {
                    self.toggle_row(cursor, context, true);
                } else {
                    let id = self.rows[cursor].id.clone();
                    self.activated.emit(&id);
                }
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }
}

/// Paints an 8x8 disclosure triangle: down when expanded, right when closed.
pub(crate) fn paint_twisty(
    context: &mut PaintContext<'_>,
    origin: Point,
    expanded: bool,
    color: Color,
) {
    for step in 0u8..4 {
        let (width, height) = if expanded {
            (8.0 - 2.0 * f32::from(step), 1.0)
        } else {
            (1.0, 8.0 - 2.0 * f32::from(step))
        };
        let offset = if expanded {
            Point::new((8.0 - width) / 2.0, f32::from(step))
        } else {
            Point::new(f32::from(step), (8.0 - height) / 2.0)
        };
        context.fill_rect(
            Rect::new(
                Point::new(origin.x + offset.x, origin.y + offset.y),
                size(width, height),
            ),
            color,
        );
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("tree view sizes are non-negative and not NaN")
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // tests assert exact expected geometry by design
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_core::{KeyCode, Modifiers, PointerButtons, PointerEvent, WheelDelta, WheelEvent};
    use drawen_ui::UiRuntime;

    use super::*;

    fn sample_tree() -> TreeView {
        TreeView::new().with_roots(vec![
            TreeNode::new("src", "Source")
                .child(TreeNode::new("main", "main.rs"))
                .child(TreeNode::new("lib", "lib.rs")),
            TreeNode::new("docs", "Docs"),
        ])
    }

    fn viewport(height: f32) -> Constraints {
        Constraints::loose(Size::new(200.0, height).expect("valid size"))
    }

    fn key(key: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(key),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    fn pointer(position: Point, up: bool) -> InputEvent {
        let event = PointerEvent {
            pointer_id: PointerId(1),
            position,
            button: Some(PointerButton::Primary),
            buttons: if up {
                PointerButtons::NONE
            } else {
                PointerButtons::PRIMARY
            },
            modifiers: Modifiers::NONE,
            ..Default::default()
        };
        if up {
            InputEvent::PointerUp(event)
        } else {
            InputEvent::PointerDown(event)
        }
    }

    #[test]
    fn twisty_click_expands_and_collapses_and_emits_toggled() {
        let tree = sample_tree();
        let toggled = Rc::new(RefCell::new(Vec::new()));
        let _subscription = tree.toggled().subscribe({
            let toggled = Rc::clone(&toggled);
            move |event| toggled.borrow_mut().push(event.clone())
        });
        let mut runtime = UiRuntime::new(tree);
        runtime.layout(viewport(400.0)).expect("layout succeeds");
        let collapsed = runtime
            .bounds(runtime.root())
            .expect("bounds")
            .size
            .height();

        // Row 0 twisty sits at x = 8..24, vertically centered in the first row.
        let _ = runtime.dispatch_event(&pointer(Point::new(12.0, 10.0), false));
        let _ = runtime.dispatch_event(&pointer(Point::new(12.0, 10.0), true));
        runtime.layout(viewport(400.0)).expect("relayout succeeds");
        let expanded = runtime
            .bounds(runtime.root())
            .expect("bounds")
            .size
            .height();
        assert!(expanded > collapsed);
        assert_eq!(*toggled.borrow(), vec![("src".to_owned(), true)]);

        let _ = runtime.dispatch_event(&pointer(Point::new(12.0, 10.0), false));
        let _ = runtime.dispatch_event(&pointer(Point::new(12.0, 10.0), true));
        runtime.layout(viewport(400.0)).expect("relayout succeeds");
        assert_eq!(
            runtime
                .bounds(runtime.root())
                .expect("bounds")
                .size
                .height(),
            collapsed
        );
        assert_eq!(
            *toggled.borrow(),
            vec![("src".to_owned(), true), ("src".to_owned(), false)]
        );
    }

    #[test]
    fn page_keys_step_through_the_visible_rows() {
        let roots: Vec<TreeNode> = (0..30)
            .map(|index| TreeNode::new(format!("r{index}"), format!("Row {index}")))
            .collect();
        let tree = TreeView::new().with_roots(roots);
        let selected = tree.selected();
        let mut runtime = UiRuntime::new(tree);
        runtime.layout(viewport(100.0)).expect("layout succeeds");
        runtime.focus_widget(runtime.root()).expect("tree focuses");
        // Measure the themed row height from the painted labels so the page
        // size follows the font instead of a hard-coded metric.
        let mut list = drawen_render::DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        let text_y = |label: &str| {
            list.commands()
                .iter()
                .find_map(|command| match command {
                    drawen_render::DisplayCommand::DrawText { layout, origin }
                        if layout.text() == label =>
                    {
                        Some(origin.y)
                    }
                    _ => None,
                })
                .expect("row label is painted")
        };
        let row_height = text_y("Row 1") - text_y("Row 0");
        let height = runtime
            .bounds(runtime.root())
            .expect("bounds")
            .size
            .height();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let page = (height / row_height).floor() as usize;
        assert!(page >= 1);

        let _ = runtime.dispatch_event(&key(NamedKey::PageDown));
        assert_eq!(selected.get().as_deref(), Some(format!("r{page}").as_str()));
        let _ = runtime.dispatch_event(&key(NamedKey::PageDown));
        assert_eq!(
            selected.get().as_deref(),
            Some(format!("r{}", (2 * page).min(29)).as_str())
        );
        let _ = runtime.dispatch_event(&key(NamedKey::PageUp));
        assert_eq!(
            selected.get().as_deref(),
            Some(format!("r{}", (2 * page).min(29) - page).as_str())
        );
        let _ = runtime.dispatch_event(&key(NamedKey::End));
        assert_eq!(selected.get().as_deref(), Some("r29"));
        let _ = runtime.dispatch_event(&key(NamedKey::PageUp));
        assert_eq!(
            selected.get().as_deref(),
            Some(format!("r{}", 29 - page).as_str())
        );
        let _ = runtime.dispatch_event(&key(NamedKey::Home));
        assert_eq!(selected.get().as_deref(), Some("r0"));
    }

    #[test]
    fn arrow_repeat_keeps_moving_while_activation_ignores_repeat() {
        let roots: Vec<TreeNode> = (0..6)
            .map(|index| TreeNode::new(format!("r{index}"), format!("Row {index}")))
            .collect();
        let tree = TreeView::new().with_roots(roots);
        let selected = tree.selected();
        let activated = Rc::new(RefCell::new(Vec::new()));
        let _subscription = tree.activated().subscribe({
            let activated = Rc::clone(&activated);
            move |id| activated.borrow_mut().push(id.clone())
        });
        let mut runtime = UiRuntime::new(tree);
        runtime.layout(viewport(200.0)).expect("layout succeeds");
        runtime.focus_widget(runtime.root()).expect("tree focuses");

        let repeat_key = |key: NamedKey| {
            InputEvent::KeyDown(drawen_core::KeyEvent {
                key: Key::Named(key),
                code: KeyCode::Unidentified,
                repeat: true,
                modifiers: Modifiers::NONE,
            })
        };
        // A held ArrowDown walks the cursor row by row.
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        let _ = runtime.dispatch_event(&repeat_key(NamedKey::ArrowDown));
        let _ = runtime.dispatch_event(&repeat_key(NamedKey::ArrowDown));
        assert_eq!(selected.get().as_deref(), Some("r3"));
        // Enter activates once; auto-repeat must not re-fire it.
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        let _ = runtime.dispatch_event(&repeat_key(NamedKey::Enter));
        assert_eq!(*activated.borrow(), vec!["r3".to_string()]);
    }

    #[test]
    fn disabled_tree_ignores_selection_and_reports_disabled() {
        let tree = sample_tree().with_enabled(false);
        let selected = tree.selected();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = tree.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |id| changes.borrow_mut().push(id.clone())
        });
        assert!(!tree.accepts_focus());
        assert!(
            tree.accessibility()
                .states
                .contains(AccessibilityState::DISABLED)
        );
        let mut runtime = UiRuntime::new(tree);
        runtime.layout(viewport(400.0)).expect("layout succeeds");

        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        assert_eq!(selected.get(), None);
        assert!(changes.borrow().is_empty());
        assert!(
            !runtime.perform_accessibility_action(runtime.root(), &AccessibilityAction::Select)
        );
    }

    #[test]
    fn rows_are_named_tree_items_with_expand_and_select_actions() {
        let tree = sample_tree();
        let selected = tree.selected();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = tree.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |id| changes.borrow_mut().push(id.clone())
        });
        let mut runtime = UiRuntime::new(tree);
        runtime.layout(viewport(400.0)).expect("layout succeeds");
        let root = runtime.root();
        let snapshot = runtime.semantic_tree();
        let children = snapshot.node(root).expect("tree").children().to_vec();
        assert_eq!(children.len(), 2);
        let src = snapshot.node(children[0]).expect("branch row");
        assert_eq!(src.label(), Some("Source"));
        assert!(src.states().contains(AccessibilityState::COLLAPSED));
        assert!(src.actions().contains(AccessibilityActions::EXPAND));

        // Expanding the branch reveals its child rows.
        assert!(runtime.perform_accessibility_action(children[0], &AccessibilityAction::Expand));
        let snapshot = runtime.semantic_tree();
        let children = snapshot.node(root).expect("tree").children().to_vec();
        assert_eq!(children.len(), 4);
        assert_eq!(
            snapshot.node(children[1]).expect("child row").label(),
            Some("main.rs")
        );
        assert!(
            snapshot
                .node(children[0])
                .expect("branch row")
                .states()
                .contains(AccessibilityState::EXPANDED)
        );

        // Clicking a row selects it and emits the user-only signal.
        assert!(runtime.perform_accessibility_action(children[1], &AccessibilityAction::Click));
        assert_eq!(selected.get().as_deref(), Some("main"));
        assert_eq!(*changes.borrow(), vec![Some("main".to_owned())]);
        let snapshot = runtime.semantic_tree();
        assert!(
            snapshot
                .node(children[1])
                .expect("child row")
                .states()
                .contains(AccessibilityState::SELECTED)
        );

        // Collapsing hides the children again; a leaf declines Expand.
        assert!(runtime.perform_accessibility_action(children[0], &AccessibilityAction::Collapse));
        let snapshot = runtime.semantic_tree();
        let children = snapshot.node(root).expect("tree").children().to_vec();
        assert_eq!(children.len(), 2);
        assert!(!runtime.perform_accessibility_action(children[1], &AccessibilityAction::Expand));
    }

    #[test]
    fn accessibility_increment_walks_the_selection() {
        let tree = sample_tree();
        let selected = tree.selected();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = tree.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |id| changes.borrow_mut().push(id.clone())
        });
        let mut runtime = UiRuntime::new(tree);
        runtime.layout(viewport(400.0)).expect("layout succeeds");
        let root = runtime.root();
        // With no cursor yet, Increment starts walking from the first row.
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Increment));
        assert_eq!(selected.get().as_deref(), Some("docs"));
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Decrement));
        assert_eq!(selected.get().as_deref(), Some("src"));
        // Clamped at the top: Decrement again keeps the first row.
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Decrement));
        assert_eq!(selected.get().as_deref(), Some("src"));
        assert_eq!(
            *changes.borrow(),
            vec![Some("docs".to_owned()), Some("src".to_owned())]
        );
    }

    #[test]
    fn secondary_press_selects_the_row_and_requests_a_context_menu() {
        let tree = sample_tree();
        let requests = Rc::new(RefCell::new(Vec::new()));
        let _subscription = tree.context_menu_requested().subscribe({
            let requests = Rc::clone(&requests);
            move |point| requests.borrow_mut().push(*point)
        });
        let selected = tree.selected();
        let mut runtime = UiRuntime::new(tree);
        runtime.layout(viewport(400.0)).expect("layout succeeds");

        let secondary = InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(100.0, 10.0),
            button: Some(PointerButton::Secondary),
            buttons: PointerButtons::SECONDARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        });
        assert!(runtime.dispatch_event(&secondary).is_handled());
        assert_eq!(selected.get().as_deref(), Some("src"));
        assert_eq!(*requests.borrow(), vec![Point::new(100.0, 10.0)]);

        // A disabled tree neither selects nor reports the request.
        runtime
            .widget_mut_as::<TreeView>(runtime.root())
            .expect("root is the tree")
            .set_enabled(false);
        runtime.layout(viewport(400.0)).expect("relayout succeeds");
        let _ = runtime.dispatch_event(&secondary);
        assert_eq!(requests.borrow().len(), 1);
    }

    #[test]
    fn selection_follows_clicks_and_arrow_keys_in_visible_order() {
        let tree = sample_tree();
        let selected = tree.selected();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = tree.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |id| changes.borrow_mut().push(id.clone())
        });
        let mut runtime = UiRuntime::new(tree);
        runtime.layout(viewport(400.0)).expect("layout succeeds");
        runtime.focus_widget(runtime.root()).expect("tree focuses");

        // Expand Source so the visible order is src, main, lib, docs.
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowRight));
        runtime.layout(viewport(400.0)).expect("relayout succeeds");
        let _ = runtime.dispatch_event(&pointer(Point::new(60.0, 10.0), false));
        let _ = runtime.dispatch_event(&pointer(Point::new(60.0, 10.0), true));
        assert_eq!(selected.get().as_deref(), Some("src"));
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        assert_eq!(selected.get().as_deref(), Some("main"));
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        assert_eq!(selected.get().as_deref(), Some("docs"));
        assert_eq!(
            *changes.borrow(),
            vec![
                Some("src".to_owned()),
                Some("main".to_owned()),
                Some("lib".to_owned()),
                Some("docs".to_owned())
            ]
        );
    }

    #[test]
    fn arrow_left_collapses_then_climbs_to_the_parent() {
        let tree = sample_tree();
        let selected = tree.selected();
        let mut runtime = UiRuntime::new(tree);
        runtime.layout(viewport(400.0)).expect("layout succeeds");
        runtime.focus_widget(runtime.root()).expect("tree focuses");

        let _ = runtime.dispatch_event(&key(NamedKey::ArrowRight)); // expand src
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowRight)); // enter main
        assert_eq!(selected.get().as_deref(), Some("main"));
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowLeft)); // climb to src
        assert_eq!(selected.get().as_deref(), Some("src"));
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowLeft)); // collapse src
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        assert_eq!(selected.get().as_deref(), Some("docs"));
    }

    #[test]
    fn double_click_and_enter_activate_the_selected_row() {
        let tree = sample_tree();
        let activated = Rc::new(RefCell::new(Vec::new()));
        let _subscription = tree.activated().subscribe({
            let activated = Rc::clone(&activated);
            move |id| activated.borrow_mut().push(id.clone())
        });
        let mut runtime = UiRuntime::new(tree);
        runtime.layout(viewport(400.0)).expect("layout succeeds");

        let _ = runtime.dispatch_event(&pointer(Point::new(60.0, 10.0), false));
        let _ = runtime.dispatch_event(&pointer(Point::new(60.0, 10.0), true));
        let _ = runtime.dispatch_event(&pointer(Point::new(60.0, 10.0), false));
        let _ = runtime.dispatch_event(&pointer(Point::new(60.0, 10.0), true));
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        assert_eq!(
            *activated.borrow(),
            vec!["src".to_owned(), "src".to_owned()]
        );
    }

    #[test]
    fn space_toggles_a_branch_and_activates_a_leaf() {
        let tree = sample_tree();
        let activated = Rc::new(RefCell::new(Vec::new()));
        let toggled = Rc::new(RefCell::new(Vec::new()));
        let _activation = tree.activated().subscribe({
            let activated = Rc::clone(&activated);
            move |id| activated.borrow_mut().push(id.clone())
        });
        let _toggle = tree.toggled().subscribe({
            let toggled = Rc::clone(&toggled);
            move |event| toggled.borrow_mut().push(event.clone())
        });
        let selected = tree.selected();
        let mut runtime = UiRuntime::new(tree);
        runtime.layout(viewport(400.0)).expect("layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("tree accepts focus");
        // The cursor starts on the src branch: Space expands it.
        assert!(runtime.dispatch_event(&key(NamedKey::Space)).is_handled());
        assert_eq!(*toggled.borrow(), vec![("src".to_owned(), true)]);
        assert!(activated.borrow().is_empty());
        runtime.layout(viewport(400.0)).expect("relayout succeeds");
        // The first child is a leaf: Space activates it instead of toggling.
        assert!(
            runtime
                .dispatch_event(&key(NamedKey::ArrowDown))
                .is_handled()
        );
        assert_eq!(selected.get().as_deref(), Some("main"));
        assert!(runtime.dispatch_event(&key(NamedKey::Space)).is_handled());
        assert_eq!(*activated.borrow(), vec!["main".to_owned()]);
        assert_eq!(toggled.borrow().len(), 1);
        // Back on the branch, Space collapses it again.
        assert!(runtime.dispatch_event(&key(NamedKey::ArrowUp)).is_handled());
        assert!(runtime.dispatch_event(&key(NamedKey::Space)).is_handled());
        assert_eq!(
            *toggled.borrow(),
            vec![("src".to_owned(), true), ("src".to_owned(), false)]
        );
    }

    #[test]
    fn set_selected_and_binding_write_without_user_changed() {
        let tree = sample_tree();
        let selected = tree.selected();
        let user_changes = Rc::new(RefCell::new(0));
        let _subscription = tree.changed().subscribe({
            let user_changes = Rc::clone(&user_changes);
            move |_| *user_changes.borrow_mut() += 1
        });
        let state = Property::new(Some("docs".to_owned()));
        let mut runtime = UiRuntime::new(tree);
        let _binding = runtime.bind(&selected, &state);
        runtime.layout(viewport(400.0)).expect("layout succeeds");
        assert_eq!(selected.get().as_deref(), Some("docs"));

        state.set(Some("src".to_owned()));
        assert_eq!(selected.get().as_deref(), Some("src"));
        assert_eq!(*user_changes.borrow(), 0);
    }

    #[test]
    fn wheel_scrolls_only_when_content_exceeds_the_viewport() {
        let tree = sample_tree();
        let mut runtime = UiRuntime::new(tree);
        runtime.layout(viewport(30.0)).expect("layout succeeds");
        let wheel = InputEvent::Wheel(WheelEvent {
            position: Point::new(50.0, 10.0),
            delta: WheelDelta::Pixels(Point::new(0.0, -40.0)),
            modifiers: Modifiers::NONE,
        });
        let _ = runtime.dispatch_event(&wheel);
        // Two rows of 22px fit 30px viewport: content 44px, max scroll 14px.
        // Selection keyboard navigation keeps the cursor inside the viewport.
        runtime.focus_widget(runtime.root()).expect("tree focuses");
        let _ = runtime.dispatch_event(&key(NamedKey::End));
        let bounds = runtime.bounds(runtime.root()).expect("bounds");
        assert_eq!(bounds.size.height(), 30.0);
    }

    fn observe_activated(tree: &TreeView) -> (Rc<RefCell<Vec<String>>>, drawen_ui::Subscription) {
        let activated = Rc::new(RefCell::new(Vec::new()));
        let subscription = tree.activated().subscribe({
            let activated = Rc::clone(&activated);
            move |id| activated.borrow_mut().push(id.clone())
        });
        (activated, subscription)
    }

    #[test]
    fn set_roots_keeps_the_cursor_on_the_selected_id() {
        let tree = sample_tree();
        let (activated, _subscription) = observe_activated(&tree);
        let mut runtime = UiRuntime::new(tree);
        runtime.layout(viewport(400.0)).expect("layout succeeds");
        runtime.focus_widget(runtime.root()).expect("tree focuses");
        {
            let tree = runtime
                .widget_mut_as::<TreeView>(runtime.root())
                .expect("root is the tree");
            tree.expand("src");
            tree.set_selected(Some("lib"));
        }
        runtime.layout(viewport(400.0)).expect("relayout succeeds");
        // Reorder the roots so `lib` moves from row 2 to row 3.
        let reordered = vec![
            TreeNode::new("docs", "Docs"),
            TreeNode::new("src", "Source")
                .child(TreeNode::new("main", "main.rs"))
                .child(TreeNode::new("lib", "lib.rs")),
        ];
        runtime
            .widget_mut_as::<TreeView>(runtime.root())
            .expect("root is the tree")
            .set_roots(reordered);
        runtime.layout(viewport(400.0)).expect("relayout succeeds");
        // Enter activates the selected node, not whatever landed at the old index.
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        assert_eq!(*activated.borrow(), vec!["lib".to_owned()]);
    }

    #[test]
    fn binding_selected_moves_the_keyboard_cursor() {
        let tree = sample_tree();
        let selected = tree.selected();
        let state = Property::new(None::<String>);
        let mut runtime = UiRuntime::new(tree);
        let _binding = runtime.bind(&selected, &state);
        runtime.layout(viewport(400.0)).expect("layout succeeds");
        runtime.focus_widget(runtime.root()).expect("tree focuses");
        runtime
            .widget_mut_as::<TreeView>(runtime.root())
            .expect("root is the tree")
            .expand("src");
        runtime.layout(viewport(400.0)).expect("relayout succeeds");
        // A bind copy selects `lib` (row 2); the cursor must follow it. The
        // frame drains the property damage and relays out, running the sync.
        state.set(Some("lib".to_owned()));
        runtime
            .paint(&mut PaintContext::new(
                &mut drawen_render::DisplayList::new(),
            ))
            .expect("bound paint succeeds");
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        assert_eq!(selected.get().as_deref(), Some("docs"));
    }

    #[test]
    fn collapse_moves_the_cursor_to_the_visible_ancestor() {
        let tree = sample_tree();
        let (activated, _subscription) = observe_activated(&tree);
        let mut runtime = UiRuntime::new(tree);
        runtime.layout(viewport(400.0)).expect("layout succeeds");
        runtime.focus_widget(runtime.root()).expect("tree focuses");
        {
            let tree = runtime
                .widget_mut_as::<TreeView>(runtime.root())
                .expect("root is the tree");
            tree.expand("src");
            tree.set_selected(Some("lib"));
        }
        runtime.layout(viewport(400.0)).expect("relayout succeeds");
        // Collapsing `src` hides `lib`; the cursor lands on the visible branch.
        runtime
            .widget_mut_as::<TreeView>(runtime.root())
            .expect("root is the tree")
            .collapse("src");
        runtime.layout(viewport(400.0)).expect("relayout succeeds");
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        assert_eq!(*activated.borrow(), vec!["src".to_owned()]);
    }

    /// Ten leaves of 22px in a 200x110 viewport: content 220, max scroll
    /// 110, track y 2..108, thumb 53px tall at y 2..55 when unscrolled.
    fn scrolling_tree() -> UiRuntime {
        let roots = (0..10)
            .map(|index| TreeNode::new(format!("n{index}"), format!("Node {index}")))
            .collect();
        let mut runtime = UiRuntime::new(TreeView::new().with_roots(roots));
        runtime.layout(viewport(110.0)).expect("layout succeeds");
        runtime
    }

    fn pointer_move(position: Point) -> InputEvent {
        InputEvent::PointerMove(PointerEvent {
            pointer_id: PointerId(1),
            position,
            button: None,
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn scroll_y(runtime: &UiRuntime) -> f32 {
        runtime
            .widget_as::<TreeView>(runtime.root())
            .expect("root is the tree")
            .scroll_y
    }

    #[test]
    fn scrollbar_thumb_drag_scrolls_without_selecting() {
        let mut runtime = scrolling_tree();
        let selected = runtime
            .widget_as::<TreeView>(runtime.root())
            .expect("root is the tree")
            .selected();

        // Press the thumb (strip x 192..200, thumb y 2..55 at offset zero).
        assert!(
            runtime
                .dispatch_event(&pointer(Point::new(195.0, 10.0), false))
                .is_handled()
        );
        assert_eq!(selected.get(), None, "the bar press must not select a row");
        // Drag so the thumb origin moves from 2 to 55: the full travel.
        assert!(
            runtime
                .dispatch_event(&pointer_move(Point::new(195.0, 63.0)))
                .is_handled()
        );
        assert!((scroll_y(&runtime) - 110.0).abs() <= f32::EPSILON);
        assert!(
            runtime
                .dispatch_event(&pointer(Point::new(195.0, 63.0), true))
                .is_handled()
        );

        // A press outside the bar still selects the row under the pointer.
        assert!(
            runtime
                .dispatch_event(&pointer(Point::new(10.0, 10.0), false))
                .is_handled()
        );
        assert_eq!(selected.get().as_deref(), Some("n5"));
    }

    #[test]
    fn track_click_pages_toward_the_click() {
        let mut runtime = scrolling_tree();

        // Click below the thumb: page down by a viewport (the full scroll).
        assert!(
            runtime
                .dispatch_event(&pointer(Point::new(195.0, 100.0), false))
                .is_handled()
        );
        assert!((scroll_y(&runtime) - 110.0).abs() <= f32::EPSILON);
        // Click above the moved thumb (now y 55..108): page back up.
        assert!(
            runtime
                .dispatch_event(&pointer(Point::new(195.0, 5.0), false))
                .is_handled()
        );
        assert!(scroll_y(&runtime).abs() <= f32::EPSILON);
    }

    #[test]
    fn scrollbar_paints_only_when_the_rows_overflow() {
        let mut runtime = scrolling_tree();
        let mut display_list = drawen_render::DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");
        let bars = display_list
            .commands()
            .iter()
            .filter(|command| {
                matches!(
                    command,
                    drawen_render::DisplayCommand::FillRoundedRect { .. }
                )
            })
            .count();
        assert_eq!(bars, 3, "the background, the track, and the thumb");

        let mut runtime = UiRuntime::new(sample_tree());
        runtime.layout(viewport(400.0)).expect("layout succeeds");
        let mut display_list = drawen_render::DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");
        let bars = display_list
            .commands()
            .iter()
            .filter(|command| {
                matches!(
                    command,
                    drawen_render::DisplayCommand::FillRoundedRect { .. }
                )
            })
            .count();
        assert_eq!(bars, 1, "only the background without overflow");
    }
}
