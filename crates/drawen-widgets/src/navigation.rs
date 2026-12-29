//! Master-detail navigation: sidebar, rail, and a resizable split view.
//!
//! `Sidebar` and `NavigationRail` are data-driven navigation lists addressed by
//! stable item ids, like [`crate::TreeView`]. `NavigationSplitView` places a
//! master pane beside a detail pane with a resizable divider.

use drawen_core::{
    Constraints, CornerRadii, FocusChanged, InputEvent, Key, NamedKey, Point, PointerButton,
    PointerId, Rect, Size, WheelDelta,
};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, ChildLayout, DssStyle, EventContext, EventPhase, EventStatus,
    LayoutContext, LayoutResult, Property, PropertyRegistration, Signal, StyleTarget,
    UiEnvironment, Widget,
};

const DEFAULT_SIDEBAR_WIDTH: f32 = 220.0;
const SIDEBAR_ITEM_HEIGHT: f32 = 32.0;
const SECTION_HEIGHT: f32 = 28.0;
const SIDEBAR_PADDING: f32 = 8.0;
const GLYPH_GAP: f32 = 8.0;
const RAIL_WIDTH: f32 = 72.0;
const RAIL_COMPACT_WIDTH: f32 = 48.0;
const RAIL_ITEM_HEIGHT: f32 = 56.0;
const RAIL_COMPACT_ITEM_HEIGHT: f32 = 40.0;
const DIVIDER_THICKNESS: f32 = 4.0;
const DEFAULT_SPLIT_WIDTH: f32 = 640.0;
const DEFAULT_SPLIT_HEIGHT: f32 = 360.0;
const DEFAULT_MASTER_WIDTH: f32 = 240.0;

/// One row in a [`Sidebar`] or [`NavigationRail`].
///
/// Items carry plain data instead of child widgets because navigation lists
/// paint a variable number of rows and highlight the selected one without
/// rebuilding a subtree. Ids address selection; labels are what the user reads.
#[derive(Clone, Debug, PartialEq)]
pub struct NavigationItem {
    id: String,
    label: String,
    glyph: Option<String>,
    enabled: bool,
    section: bool,
}

impl NavigationItem {
    /// Creates an enabled navigation item with a stable id and a label.
    #[must_use]
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            glyph: None,
            enabled: true,
            section: false,
        }
    }

    /// Creates a non-selectable section header for a [`Sidebar`].
    ///
    /// Rails skip section headers; they have no room for grouping text.
    #[must_use]
    pub fn section(title: impl Into<String>) -> Self {
        Self {
            id: String::new(),
            label: title.into(),
            glyph: None,
            enabled: false,
            section: true,
        }
    }

    /// Returns this item with a short glyph painted before the label.
    ///
    /// The glyph is text shaped with the theme font, so keep it to characters
    /// the font covers (for example a single symbol or letter).
    #[must_use]
    pub fn with_glyph(mut self, glyph: impl Into<String>) -> Self {
        self.glyph = Some(glyph.into());
        self
    }

    /// Returns this item disabled, keeping its label visible but muted.
    #[must_use]
    pub const fn disabled(mut self) -> Self {
        self.enabled = false;
        self
    }

    /// Returns this item with an explicit enabled state.
    #[must_use]
    pub const fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Returns the stable selection id, empty for a section header.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Returns the visible label.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Returns the glyph text, if one is configured.
    #[must_use]
    pub fn glyph(&self) -> Option<&str> {
        self.glyph.as_deref()
    }

    /// Returns whether this row is a section header.
    #[must_use]
    pub const fn is_section(&self) -> bool {
        self.section
    }

    /// Returns whether this row can be selected.
    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        self.enabled && !self.section
    }
}

/// Selection state shared by the sidebar and the rail.
struct NavSelection {
    selected: Property<Option<String>>,
    changed: Signal<Option<String>>,
    cursor: Option<usize>,
}

impl NavSelection {
    fn new() -> Self {
        Self {
            selected: Property::new(None),
            changed: Signal::new(),
            cursor: None,
        }
    }

    /// Selects a selectable row, emitting the user signal on a real change.
    fn select(&mut self, entries: &[NavigationItem], index: usize) -> bool {
        let Some(entry) = entries.get(index) else {
            return false;
        };
        if !entry.is_enabled() {
            return false;
        }
        self.cursor = Some(index);
        let id = Some(entry.id().to_owned());
        if self.selected.get() == id {
            return false;
        }
        self.selected.set(id.clone());
        self.changed.emit(&id);
        true
    }

    /// Moves the cursor to the next or previous selectable row and selects it.
    fn step(&mut self, entries: &[NavigationItem], forward: bool) -> bool {
        let selectable: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.is_enabled())
            .map(|(index, _)| index)
            .collect();
        if selectable.is_empty() {
            return false;
        }
        let position = self
            .cursor
            .and_then(|cursor| selectable.iter().position(|index| *index == cursor));
        let next = match position {
            Some(position) => {
                if forward {
                    (position + 1).min(selectable.len() - 1)
                } else {
                    position.saturating_sub(1)
                }
            }
            None => 0,
        };
        self.select(entries, selectable[next])
    }

    fn edge(&mut self, entries: &[NavigationItem], last: bool) -> bool {
        let selectable: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.is_enabled())
            .map(|(index, _)| index)
            .collect();
        let Some(&index) = selectable.last() else {
            return false;
        };
        let index = if last { index } else { selectable[0] };
        self.select(entries, index)
    }

    /// Selects by id without emitting the user signal; unknown ids clear it.
    fn set_selected(&mut self, entries: &[NavigationItem], id: Option<&str>) {
        let index = id.and_then(|id| {
            entries
                .iter()
                .position(|entry| entry.is_enabled() && entry.id() == id)
        });
        self.cursor = index;
        self.selected
            .set(index.map(|index| entries[index].id().to_owned()));
    }

    /// The row an accessibility Select targets: the cursor row, or the first
    /// selectable row when no cursor exists yet.
    fn accessibility_target(&self, entries: &[NavigationItem]) -> Option<usize> {
        self.cursor
            .filter(|&cursor| entries.get(cursor).is_some_and(NavigationItem::is_enabled))
            .or_else(|| entries.iter().position(NavigationItem::is_enabled))
    }

    /// Drops selection and cursor when their rows no longer exist.
    fn prune(&mut self, entries: &[NavigationItem]) {
        let selected = self.selected.get();
        if selected.is_some_and(|id| {
            !entries
                .iter()
                .any(|entry| entry.is_enabled() && entry.id() == id)
        }) {
            self.selected.set(None);
        }
        if self
            .cursor
            .is_some_and(|cursor| !entries.get(cursor).is_some_and(NavigationItem::is_enabled))
        {
            self.cursor = None;
        }
    }

    /// Reconciles a property write (setter or bind copy) with the rows:
    /// prunes vanished ids and moves the cursor to the selected row. Returns
    /// whether the cursor moved, so the caller scrolls only on a real change
    /// and never snaps a user-scrolled viewport back on an unrelated layout.
    fn reconcile(&mut self, entries: &[NavigationItem]) -> bool {
        self.prune(entries);
        let selected = self.selected.get();
        let cursor_id = self
            .cursor
            .and_then(|cursor| entries.get(cursor))
            .filter(|entry| entry.is_enabled())
            .map(|entry| entry.id().to_owned());
        if cursor_id == selected {
            return false;
        }
        self.cursor = selected.and_then(|id| {
            entries
                .iter()
                .position(|entry| entry.is_enabled() && entry.id() == id)
        });
        true
    }
}

/// Shaped row texts, rebuilt only when the entries or the text style change.
#[derive(Default)]
struct RowTexts {
    style: Option<TextStyle>,
    labels: Vec<TextLayout>,
    glyphs: Vec<Option<TextLayout>>,
}

impl RowTexts {
    fn refresh(
        &mut self,
        entries: &[NavigationItem],
        style: &TextStyle,
        shaper: &dyn drawen_render::TextShaper,
    ) {
        if self.style.as_ref() == Some(style) && self.labels.len() == entries.len() {
            return;
        }
        self.labels = entries
            .iter()
            .map(|entry| shaper.layout(entry.label(), style, None))
            .collect();
        self.glyphs = entries
            .iter()
            .map(|entry| entry.glyph().map(|glyph| shaper.layout(glyph, style, None)))
            .collect();
        self.style = Some(style.clone());
    }

    fn invalidate(&mut self) {
        self.style = None;
    }
}

/// A vertical navigation list with stable-id selection.
///
/// The sidebar is data-driven: it owns its [`NavigationItem`] rows, paints its
/// own surface, and handles pointer and keyboard navigation without child
/// widgets. Section headers group rows; disabled rows stay visible but muted.
///
/// The selection is a [`Property`]: bind application state to it with
/// `runtime.bind_layout(&sidebar.selected(), &state.page)`, because a bound
/// write reconciles the cursor and prunes vanished ids during layout.
/// [`Self::changed`] fires only on user interaction; programmatic
/// [`Self::set_selected`] and binding copies emit the property signal alone.
/// Content taller than the sidebar scrolls with the wheel.
pub struct Sidebar {
    entries: Vec<NavigationItem>,
    selection: NavSelection,
    texts: RowTexts,
    size: Size,
    scroll_y: f32,
    focused: bool,
}

impl Sidebar {
    /// Creates an empty sidebar.
    #[must_use]
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            selection: NavSelection::new(),
            texts: RowTexts::default(),
            size: Size::ZERO,
            scroll_y: 0.0,
            focused: false,
        }
    }

    /// Returns this sidebar displaying `entries`.
    #[must_use]
    pub fn with_items(mut self, entries: Vec<NavigationItem>) -> Self {
        self.set_items(entries);
        self
    }

    /// Returns this sidebar with `id` selected, without emitting the user-only
    /// [`Self::changed`].
    ///
    /// Call after [`Self::with_items`] so `id` can be matched against the
    /// configured rows; unknown ids clear the selection.
    #[must_use]
    pub fn with_selected(mut self, id: impl Into<Option<String>>) -> Self {
        let id = id.into();
        self.set_selected(id.as_deref());
        self
    }

    /// Replaces the rows, pruning selection to ids that still exist.
    pub fn set_items(&mut self, entries: Vec<NavigationItem>) {
        self.entries = entries;
        self.selection.prune(&self.entries);
        self.texts.invalidate();
    }

    /// Returns the configured rows in display order.
    #[must_use]
    pub fn items(&self) -> &[NavigationItem] {
        &self.entries
    }

    /// Returns the selection property shared with this sidebar.
    pub fn selected(&self) -> Property<Option<String>> {
        self.selection.selected.clone()
    }

    /// Returns a signal emitted when the user selects a different row.
    #[must_use]
    pub fn changed(&self) -> Signal<Option<String>> {
        self.selection.changed.clone()
    }

    /// Selects a row by id without emitting the user-only [`Self::changed`].
    ///
    /// Unknown ids clear the selection. The keyboard cursor follows the
    /// selection so navigation continues from the programmatic choice.
    pub fn set_selected(&mut self, id: Option<&str>) {
        self.selection.set_selected(&self.entries, id);
        self.ensure_cursor_visible();
    }

    fn row_height(entry: &NavigationItem) -> f32 {
        if entry.is_section() {
            SECTION_HEIGHT
        } else {
            SIDEBAR_ITEM_HEIGHT
        }
    }

    fn content_height(&self) -> f32 {
        self.entries.iter().map(Self::row_height).sum::<f32>() + 2.0 * SIDEBAR_PADDING
    }

    fn max_scroll_y(&self) -> f32 {
        (self.content_height() - self.size.height()).max(0.0)
    }

    fn index_at(&self, point: Point) -> Option<usize> {
        if point.x < 0.0 || point.x > self.size.width() {
            return None;
        }
        let mut y = SIDEBAR_PADDING - self.scroll_y;
        for (index, entry) in self.entries.iter().enumerate() {
            let height = Self::row_height(entry);
            if point.y >= y && point.y < y + height {
                return Some(index);
            }
            y += height;
        }
        None
    }

    fn row_top(&self, index: usize) -> f32 {
        let mut y = SIDEBAR_PADDING;
        for entry in self.entries.iter().take(index) {
            y += Self::row_height(entry);
        }
        y
    }

    fn ensure_cursor_visible(&mut self) {
        let Some(cursor) = self.selection.cursor else {
            return;
        };
        let top = self.row_top(cursor);
        let bottom = top + Self::row_height(&self.entries[cursor]);
        if top < self.scroll_y {
            self.scroll_y = top.max(0.0);
        } else if bottom > self.scroll_y + self.size.height() {
            self.scroll_y = (bottom - self.size.height()).min(self.max_scroll_y());
        }
    }
}

impl Default for Sidebar {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for Sidebar {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        // Layout, not paint: a bound write reconciles the cursor and prunes
        // vanished ids during the layout pass (see `NavSelection::reconcile`).
        properties.layout(&self.selection.selected);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("sidebar")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        let environment = context.environment();
        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width()
        } else {
            DEFAULT_SIDEBAR_WIDTH
        };
        let height = if max.height().is_finite() {
            max.height()
        } else {
            self.content_height()
        };
        self.size = constraints.constrain(size(width, height));
        self.scroll_y = self.scroll_y.clamp(0.0, self.max_scroll_y());
        if self.selection.reconcile(&self.entries) {
            self.ensure_cursor_visible();
        }
        let text_style = TextStyle::new_with_font(
            environment.font_for(&style),
            style.foreground_or(environment.theme().foreground()),
        );
        self.texts
            .refresh(&self.entries, &text_style, environment.text_shaper());
        LayoutResult::new(self.size)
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
        let foreground = style.foreground_or(theme.foreground());
        let muted = theme.muted_foreground();
        let accent = style.accent_or(theme.accent());
        let radius = style.corner_radius_or(theme.corner_radius());
        paint_nav_panel_surface(context, bounds, style, theme);
        let selected = self.selection.selected.get();
        context.with_clip(bounds, |context| {
            let mut y = bounds.origin.y + SIDEBAR_PADDING - self.scroll_y;
            for (index, entry) in self.entries.iter().enumerate() {
                let height = Self::row_height(entry);
                let row = Rect::new(
                    Point::new(bounds.origin.x + SIDEBAR_PADDING, y),
                    size((self.size.width() - 2.0 * SIDEBAR_PADDING).max(0.0), height),
                );
                let label = &self.texts.labels[index];
                if entry.is_section() {
                    let layout = recolor(label, muted);
                    context.draw_text(
                        layout,
                        Point::new(
                            row.origin.x + GLYPH_GAP,
                            y + (height - label.size().height()) / 2.0,
                        ),
                    );
                    y += height;
                    continue;
                }
                let is_selected = selected.as_deref() == Some(entry.id());
                if is_selected {
                    context.fill_rounded_rect(row, radius, accent.with_alpha(0.18));
                }
                if self.focused && self.selection.cursor == Some(index) {
                    context.stroke_rounded_rect(row, radius, 1.0, accent);
                }
                let color = if !entry.is_enabled() {
                    muted
                } else if is_selected {
                    accent
                } else {
                    foreground
                };
                let mut x = row.origin.x + GLYPH_GAP;
                if let Some(glyph) = &self.texts.glyphs[index] {
                    let glyph_height = glyph.size().height();
                    context.draw_text(
                        recolor(glyph, color),
                        Point::new(x, y + (height - glyph_height) / 2.0),
                    );
                    x += glyph.size().width() + GLYPH_GAP;
                }
                let text_height = label.size().height();
                context.with_clip(
                    Rect::new(Point::new(x, y), size((row.right() - x).max(0.0), height)),
                    |context| {
                        context.draw_text(
                            recolor(label, color),
                            Point::new(x, y + (height - text_height) / 2.0),
                        );
                    },
                );
                y += height;
            }
        });
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer) => {
                if pointer.button != Some(PointerButton::Primary) {
                    return EventStatus::Ignored;
                }
                context.request_focus();
                let Some(index) = self.index_at(pointer.position) else {
                    return EventStatus::Handled;
                };
                if self.selection.select(&self.entries, index) {
                    context.request_redraw();
                }
                EventStatus::Handled
            }
            InputEvent::Wheel(wheel) => {
                let delta = match wheel.delta {
                    WheelDelta::Pixels(delta) => delta.y,
                    WheelDelta::Lines(delta) => delta.y * SIDEBAR_ITEM_HEIGHT * 3.0,
                    _ => 0.0,
                };
                let old = self.scroll_y;
                self.scroll_y = (old - delta).clamp(0.0, self.max_scroll_y());
                if (self.scroll_y - old).abs() <= f32::EPSILON {
                    return EventStatus::Ignored;
                }
                context.request_layout();
                context.stop_propagation();
                EventStatus::Handled
            }
            InputEvent::KeyDown(key) => {
                let changed = match &key.key {
                    Key::Named(NamedKey::ArrowDown) => self.selection.step(&self.entries, true),
                    Key::Named(NamedKey::ArrowUp) => self.selection.step(&self.entries, false),
                    Key::Named(NamedKey::Home) => self.selection.edge(&self.entries, false),
                    Key::Named(NamedKey::End) => self.selection.edge(&self.entries, true),
                    _ => return EventStatus::Ignored,
                };
                if changed {
                    self.ensure_cursor_visible();
                    context.request_layout();
                    context.request_redraw();
                }
                EventStatus::Handled
            }
            InputEvent::FocusChanged(FocusChanged { focused }) => {
                self.focused = *focused == Some(context.current_target());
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
        let label = self
            .selection
            .selected
            .get()
            .and_then(|id| self.entries.iter().find(|entry| entry.id() == id))
            .map(|entry| entry.label().to_owned())
            .unwrap_or_default();
        Accessibility::new(AccessibilityRole::ListBox)
            .with_value(label)
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(AccessibilityActions::FOCUS | AccessibilityActions::SELECT)
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        match action {
            AccessibilityAction::Select => {
                let Some(index) = self.selection.accessibility_target(&self.entries) else {
                    return false;
                };
                let changed = self.selection.select(&self.entries, index);
                self.ensure_cursor_visible();
                changed
            }
            _ => false,
        }
    }

    fn accessibility_children(&self) -> Vec<Accessibility> {
        let selected = self.selection.selected.get();
        let item_count = self
            .entries
            .iter()
            .filter(|entry| entry.is_enabled())
            .count();
        let mut position = 0;
        self.entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let bounds = Rect::new(
                    Point::new(0.0, self.row_top(index) - self.scroll_y),
                    size(self.size.width(), Self::row_height(entry)),
                );
                if entry.is_section() {
                    return Accessibility::new(AccessibilityRole::Label)
                        .with_label(entry.label())
                        .with_bounds(bounds);
                }
                let mut child =
                    Accessibility::new(AccessibilityRole::ListItem).with_label(entry.label());
                if entry.is_enabled() {
                    position += 1;
                    child = child
                        .with_pos_in_set(position, item_count)
                        .with_actions(AccessibilityActions::SELECT | AccessibilityActions::CLICK);
                } else {
                    child.states |= AccessibilityState::DISABLED;
                }
                if selected.as_deref() == Some(entry.id()) {
                    child.states |= AccessibilityState::SELECTED;
                }
                child.with_bounds(bounds)
            })
            .collect()
    }

    fn accessibility_child_action(&mut self, index: usize, action: &AccessibilityAction) -> bool {
        if !matches!(
            action,
            AccessibilityAction::Click | AccessibilityAction::Select
        ) {
            return false;
        }
        let changed = self.selection.select(&self.entries, index);
        self.ensure_cursor_visible();
        changed
    }
}

/// A compact vertical navigation rail of glyphs with optional labels.
///
/// The rail shares the sidebar's stable-id selection but trades row text for a
/// narrow column: each item paints its glyph centered, with the label beneath
/// when labels are enabled. Section headers are skipped. Content taller than
/// the rail scrolls with the wheel, and keyboard navigation keeps the cursor
/// inside the viewport. Place it beside the content, or inside a
/// [`NavigationSplitView`] master pane.
pub struct NavigationRail {
    entries: Vec<NavigationItem>,
    selection: NavSelection,
    texts: RowTexts,
    labels: bool,
    width: Option<f32>,
    size: Size,
    scroll_y: f32,
    focused: bool,
}

impl NavigationRail {
    /// Creates an empty rail with labels shown.
    #[must_use]
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            selection: NavSelection::new(),
            texts: RowTexts::default(),
            labels: true,
            width: None,
            size: Size::ZERO,
            scroll_y: 0.0,
            focused: false,
        }
    }

    /// Returns this rail displaying `entries`.
    #[must_use]
    pub fn with_items(mut self, entries: Vec<NavigationItem>) -> Self {
        self.set_items(entries);
        self
    }

    /// Returns this rail with `id` selected, without emitting the user-only
    /// [`Self::changed`].
    ///
    /// Call after [`Self::with_items`] so `id` can be matched against the
    /// configured rows; unknown ids clear the selection.
    #[must_use]
    pub fn with_selected(mut self, id: impl Into<Option<String>>) -> Self {
        let id = id.into();
        self.set_selected(id.as_deref());
        self
    }

    /// Returns this rail with labels shown or hidden.
    ///
    /// Hiding labels narrows the rail to a glyph-only column.
    #[must_use]
    pub const fn with_labels(mut self, labels: bool) -> Self {
        self.labels = labels;
        self
    }

    /// Returns this rail with an explicit width.
    #[must_use]
    pub const fn with_width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    /// Replaces the rows, pruning selection to ids that still exist.
    pub fn set_items(&mut self, entries: Vec<NavigationItem>) {
        self.entries = entries;
        self.selection.prune(&self.entries);
        self.texts.invalidate();
    }

    /// Returns the selection property shared with this rail.
    pub fn selected(&self) -> Property<Option<String>> {
        self.selection.selected.clone()
    }

    /// Returns a signal emitted when the user selects a different item.
    #[must_use]
    pub fn changed(&self) -> Signal<Option<String>> {
        self.selection.changed.clone()
    }

    /// Selects an item by id without emitting the user-only [`Self::changed`].
    ///
    /// The keyboard cursor follows the selection and scrolls into view.
    pub fn set_selected(&mut self, id: Option<&str>) {
        self.selection.set_selected(&self.entries, id);
        self.ensure_cursor_visible();
    }

    fn item_height(&self) -> f32 {
        if self.labels {
            RAIL_ITEM_HEIGHT
        } else {
            RAIL_COMPACT_ITEM_HEIGHT
        }
    }

    fn rail_width(&self) -> f32 {
        self.width.unwrap_or(if self.labels {
            RAIL_WIDTH
        } else {
            RAIL_COMPACT_WIDTH
        })
    }

    /// Rows the rail paints: section headers are skipped.
    fn visible(&self) -> Vec<usize> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| !entry.is_section())
            .map(|(index, _)| index)
            .collect()
    }

    fn index_at(&self, point: Point) -> Option<usize> {
        if point.x < 0.0
            || point.x > self.size.width()
            || point.y < 0.0
            || point.y > self.size.height()
        {
            return None;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let slot = ((point.y + self.scroll_y) / self.item_height()) as usize;
        self.visible().get(slot).copied()
    }

    #[allow(clippy::cast_precision_loss)]
    fn content_height(&self) -> f32 {
        self.visible().len() as f32 * self.item_height()
    }

    fn max_scroll_y(&self) -> f32 {
        (self.content_height() - self.size.height()).max(0.0)
    }

    #[allow(clippy::cast_precision_loss)]
    fn ensure_cursor_visible(&mut self) {
        let Some(cursor) = self.selection.cursor else {
            return;
        };
        let Some(slot) = self.visible().iter().position(|&index| index == cursor) else {
            return;
        };
        let item_height = self.item_height();
        let top = slot as f32 * item_height;
        let bottom = top + item_height;
        if top < self.scroll_y {
            self.scroll_y = top.max(0.0);
        } else if bottom > self.scroll_y + self.size.height() {
            self.scroll_y = (bottom - self.size.height()).min(self.max_scroll_y());
        }
    }
}

impl Default for NavigationRail {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for NavigationRail {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        // Layout, not paint: a bound write reconciles the cursor and prunes
        // vanished ids during the layout pass (see `NavSelection::reconcile`).
        properties.layout(&self.selection.selected);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("navigation-rail")
    }

    #[allow(clippy::cast_precision_loss)]
    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        let environment = context.environment();
        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width().min(self.rail_width())
        } else {
            self.rail_width()
        };
        let content_height = self.visible().len() as f32 * self.item_height();
        let height = if max.height().is_finite() {
            max.height()
        } else {
            content_height
        };
        self.size = constraints.constrain(size(width, height));
        self.scroll_y = self.scroll_y.clamp(0.0, self.max_scroll_y());
        if self.selection.reconcile(&self.entries) {
            self.ensure_cursor_visible();
        }
        let text_style = TextStyle::new_with_font(
            environment.font_for(&style),
            style.foreground_or(environment.theme().foreground()),
        );
        self.texts
            .refresh(&self.entries, &text_style, environment.text_shaper());
        LayoutResult::new(self.size)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.paint_styled(context, environment, bounds, &DssStyle::default());
    }

    #[allow(clippy::cast_precision_loss)]
    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        let theme = environment.theme();
        let foreground = style.foreground_or(theme.foreground());
        let muted = theme.muted_foreground();
        let accent = style.accent_or(theme.accent());
        let radius = style.corner_radius_or(theme.corner_radius());
        paint_nav_panel_surface(context, bounds, style, theme);
        let selected = self.selection.selected.get();
        let item_height = self.item_height();
        context.with_clip(bounds, |context| {
            for (slot, index) in self.visible().into_iter().enumerate() {
                let entry = &self.entries[index];
                let y = bounds.origin.y + slot as f32 * item_height - self.scroll_y;
                let cell = Rect::new(
                    Point::new(bounds.origin.x + 4.0, y + 2.0),
                    size((self.size.width() - 8.0).max(0.0), item_height - 4.0),
                );
                let is_selected = selected.as_deref() == Some(entry.id());
                if is_selected {
                    context.fill_rounded_rect(cell, radius, accent.with_alpha(0.18));
                }
                if self.focused && self.selection.cursor == Some(index) {
                    context.stroke_rounded_rect(cell, radius, 1.0, accent);
                }
                let color = if !entry.is_enabled() {
                    muted
                } else if is_selected {
                    accent
                } else {
                    foreground
                };
                let center_x = bounds.origin.x + self.size.width() / 2.0;
                let glyph = self.texts.glyphs[index].as_ref();
                let fallback = &self.texts.labels[index];
                let icon = glyph.unwrap_or(fallback);
                let icon_width = icon.size().width();
                let icon_height = icon.size().height();
                let label = &self.texts.labels[index];
                let label_height = if self.labels {
                    label.size().height()
                } else {
                    0.0
                };
                let block_height = icon_height + if self.labels { 2.0 + label_height } else { 0.0 };
                let icon_y = y + (item_height - block_height) / 2.0;
                context.draw_text(
                    recolor(icon, color),
                    Point::new(center_x - icon_width / 2.0, icon_y),
                );
                if self.labels {
                    let label_width = label.size().width();
                    context.with_clip(
                        Rect::new(
                            Point::new(bounds.origin.x, icon_y + icon_height + 2.0),
                            size(self.size.width(), label_height),
                        ),
                        |context| {
                            context.draw_text(
                                recolor(label, color),
                                Point::new(
                                    center_x - label_width / 2.0,
                                    icon_y + icon_height + 2.0,
                                ),
                            );
                        },
                    );
                }
            }
        });
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer) => {
                if pointer.button != Some(PointerButton::Primary) {
                    return EventStatus::Ignored;
                }
                context.request_focus();
                let Some(index) = self.index_at(pointer.position) else {
                    return EventStatus::Handled;
                };
                if self.selection.select(&self.entries, index) {
                    context.request_redraw();
                }
                EventStatus::Handled
            }
            InputEvent::Wheel(wheel) => {
                let delta = match wheel.delta {
                    WheelDelta::Pixels(delta) => delta.y,
                    WheelDelta::Lines(delta) => delta.y * self.item_height() * 3.0,
                    _ => 0.0,
                };
                let old = self.scroll_y;
                self.scroll_y = (old - delta).clamp(0.0, self.max_scroll_y());
                if (self.scroll_y - old).abs() <= f32::EPSILON {
                    return EventStatus::Ignored;
                }
                context.request_layout();
                context.stop_propagation();
                EventStatus::Handled
            }
            InputEvent::KeyDown(key) => {
                let changed = match &key.key {
                    Key::Named(NamedKey::ArrowDown) => self.selection.step(&self.entries, true),
                    Key::Named(NamedKey::ArrowUp) => self.selection.step(&self.entries, false),
                    Key::Named(NamedKey::Home) => self.selection.edge(&self.entries, false),
                    Key::Named(NamedKey::End) => self.selection.edge(&self.entries, true),
                    _ => return EventStatus::Ignored,
                };
                if changed {
                    self.ensure_cursor_visible();
                    context.request_layout();
                    context.request_redraw();
                }
                EventStatus::Handled
            }
            InputEvent::FocusChanged(FocusChanged { focused }) => {
                self.focused = *focused == Some(context.current_target());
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
        let label = self
            .selection
            .selected
            .get()
            .and_then(|id| self.entries.iter().find(|entry| entry.id() == id))
            .map(|entry| entry.label().to_owned())
            .unwrap_or_default();
        Accessibility::new(AccessibilityRole::ListBox)
            .with_value(label)
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(AccessibilityActions::FOCUS | AccessibilityActions::SELECT)
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        match action {
            AccessibilityAction::Select => {
                let Some(index) = self.selection.accessibility_target(&self.entries) else {
                    return false;
                };
                let changed = self.selection.select(&self.entries, index);
                self.ensure_cursor_visible();
                changed
            }
            _ => false,
        }
    }

    fn accessibility_children(&self) -> Vec<Accessibility> {
        let selected = self.selection.selected.get();
        let visible = self.visible();
        let item_height = self.item_height();
        visible
            .iter()
            .enumerate()
            .map(|(slot, &index)| {
                let entry = &self.entries[index];
                #[allow(clippy::cast_precision_loss)]
                let top = slot as f32 * item_height - self.scroll_y;
                let mut child = Accessibility::new(AccessibilityRole::ListItem)
                    .with_label(entry.label())
                    .with_pos_in_set(slot + 1, visible.len())
                    .with_bounds(Rect::new(
                        Point::new(0.0, top),
                        size(self.size.width(), item_height),
                    ));
                if entry.is_enabled() {
                    child.actions |= AccessibilityActions::SELECT | AccessibilityActions::CLICK;
                } else {
                    child.states |= AccessibilityState::DISABLED;
                }
                if selected.as_deref() == Some(entry.id()) {
                    child.states |= AccessibilityState::SELECTED;
                }
                child
            })
            .collect()
    }

    fn accessibility_child_action(&mut self, index: usize, action: &AccessibilityAction) -> bool {
        if !matches!(
            action,
            AccessibilityAction::Click | AccessibilityAction::Select
        ) {
            return false;
        }
        // Children cover the painted slots; sections never become slots.
        let Some(&entry_index) = self.visible().get(index) else {
            return false;
        };
        let changed = self.selection.select(&self.entries, entry_index);
        self.ensure_cursor_visible();
        changed
    }
}

/// A master-detail container with a resizable divider.
///
/// The first child is the master pane (a [`Sidebar`], [`NavigationRail`], or
/// any navigation surface); the second is the detail pane. The divider is a
/// focus stop: drag it with the pointer, or focus the split view and step the
/// master width with Left/Right. Page Up/Page Down step by a tenth of the
/// available width, Home collapses the master pane, and End expands it to the
/// viewport limit.
///
/// The master width is a clamped [`Property`]: bind a persisted layout to it
/// with `runtime.bind_layout(&split.sidebar_width(), &state.width)`. User
/// resizes (pointer drag, keyboard, or accessibility) write the property and
/// emit [`Self::resized`]; setting the width to zero collapses the master pane.
///
/// ```text
/// navigation_split_view
/// ├── sidebar         (master pane, draggable width)
/// └── detail_content  (fills the rest)
/// ```
pub struct NavigationSplitView {
    sidebar_width: Property<f32>,
    dragging: Option<PointerId>,
    focused: bool,
    length: f32,
    resized: Signal<f32>,
}

impl NavigationSplitView {
    /// Creates a split view with a 240-pixel master pane.
    #[must_use]
    pub fn new() -> Self {
        Self {
            sidebar_width: Property::normalized(DEFAULT_MASTER_WIDTH, normalize_width),
            dragging: None,
            focused: false,
            length: 0.0,
            resized: Signal::new(),
        }
    }

    /// Returns this split view with an explicit initial master width.
    #[must_use]
    pub fn with_sidebar_width(self, width: f32) -> Self {
        self.sidebar_width.set(width);
        self
    }

    /// Returns the master width property shared with this split view.
    ///
    /// The stored value is finite and non-negative; the upper bound depends on
    /// the viewport and is applied on the next layout. Width changes resize
    /// both panes, so bind with `bind_layout`.
    pub fn sidebar_width(&self) -> Property<f32> {
        self.sidebar_width.clone()
    }

    /// Returns a signal notified when a user resize changes the width.
    #[must_use]
    pub fn resized(&self) -> Signal<f32> {
        self.resized.clone()
    }

    fn divider_contains(&self, point: Point) -> bool {
        let width = self.sidebar_width.get();
        point.x >= width && point.x < width + DIVIDER_THICKNESS
    }

    /// The widest the master pane can grow inside the current viewport.
    fn max_width(&self) -> f32 {
        (self.length - DIVIDER_THICKNESS).max(0.0)
    }

    /// One percent of the available width, matching the slider's keyboard step.
    fn keyboard_step(&self) -> f32 {
        self.max_width() / 100.0
    }

    /// One tenth of the available width, matching the slider's page step.
    fn keyboard_page_step(&self) -> f32 {
        self.max_width() / 10.0
    }

    /// Applies a user resize, emitting `resized` only on a real change.
    fn resize_user(&mut self, width: f32, context: &mut EventContext<'_>) {
        let width = width.clamp(0.0, self.max_width());
        if self.sidebar_width.set(width) {
            self.resized.emit(&self.sidebar_width.get());
            context.request_layout();
        }
    }

    /// Applies an accessibility resize; the runtime invalidates layout when
    /// the action is handled.
    fn resize_accessibility(&mut self, width: f32) {
        if !width.is_finite() {
            return;
        }
        let width = width.clamp(0.0, self.max_width());
        if self.sidebar_width.set(width) {
            self.resized.emit(&self.sidebar_width.get());
        }
    }
}

impl Default for NavigationSplitView {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for NavigationSplitView {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.sidebar_width);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("navigation-split-view")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let max = constraints.max();
        let total = constraints.constrain(size(
            if max.width().is_finite() {
                max.width()
            } else {
                DEFAULT_SPLIT_WIDTH
            },
            if max.height().is_finite() {
                max.height()
            } else {
                DEFAULT_SPLIT_HEIGHT
            },
        ));
        self.length = total.width();
        let max_width = (self.length - DIVIDER_THICKNESS).max(0.0);
        self.sidebar_width
            .set(self.sidebar_width.get().min(max_width));
        let master_width = self.sidebar_width.get();
        let detail_width = (self.length - master_width - DIVIDER_THICKNESS).max(0.0);
        let mut children = Vec::new();
        for index in 0..context.child_count() {
            if index >= 2 {
                let (id, _) = context
                    .layout_child(
                        index,
                        Constraints::tight(Size::ZERO).expect("zero size is finite"),
                    )
                    .expect("runtime child index is valid");
                children.push(ChildLayout::with_visibility(id, Point::ZERO, false));
                continue;
            }
            let (child_size, origin) = if index == 0 {
                (size(master_width, total.height()), Point::ZERO)
            } else {
                (
                    size(detail_width, total.height()),
                    Point::new(master_width + DIVIDER_THICKNESS, 0.0),
                )
            };
            let (id, _) = context
                .layout_child(
                    index,
                    Constraints::tight(child_size).expect("split child size is finite"),
                )
                .expect("runtime child index is valid");
            children.push(ChildLayout::new(id, origin));
        }
        LayoutResult::with_children(total, children)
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
        let divider = Rect::new(
            Point::new(bounds.origin.x + self.sidebar_width.get(), bounds.origin.y),
            size(DIVIDER_THICKNESS, bounds.size.height()),
        );
        let color = if self.dragging.is_some() || self.focused {
            style.accent_or(environment.theme().accent())
        } else {
            style
                .foreground
                .unwrap_or_else(|| environment.theme().border())
        };
        context.fill_rect(divider, color);
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer)
                if pointer.button == Some(PointerButton::Primary)
                    && self.divider_contains(pointer.position) =>
            {
                self.dragging = Some(pointer.pointer_id);
                context.capture_pointer(pointer.pointer_id);
                context.request_focus();
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerMove(pointer) if self.dragging == Some(pointer.pointer_id) => {
                let max_width = (self.length - DIVIDER_THICKNESS).max(0.0);
                self.sidebar_width
                    .set(pointer.position.x.clamp(0.0, max_width));
                self.resized.emit(&self.sidebar_width.get());
                context.request_layout();
                EventStatus::Handled
            }
            InputEvent::PointerUp(pointer) | InputEvent::PointerCancel(pointer)
                if self.dragging == Some(pointer.pointer_id) =>
            {
                self.dragging = None;
                context.release_pointer(pointer.pointer_id);
                context.request_redraw();
                EventStatus::Handled
            }
            // Arrow auto-repeat keeps stepping the width; Home and End are
            // absolute jumps, so they ignore repeat.
            InputEvent::KeyDown(key) => match key.key {
                Key::Named(NamedKey::ArrowLeft) => {
                    self.resize_user(self.sidebar_width.get() - self.keyboard_step(), context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::ArrowRight) => {
                    self.resize_user(self.sidebar_width.get() + self.keyboard_step(), context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::PageDown) => {
                    self.resize_user(
                        self.sidebar_width.get() - self.keyboard_page_step(),
                        context,
                    );
                    EventStatus::Handled
                }
                Key::Named(NamedKey::PageUp) => {
                    self.resize_user(
                        self.sidebar_width.get() + self.keyboard_page_step(),
                        context,
                    );
                    EventStatus::Handled
                }
                Key::Named(NamedKey::Home) if !key.repeat => {
                    self.resize_user(0.0, context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::End) if !key.repeat => {
                    self.resize_user(self.max_width(), context);
                    EventStatus::Handled
                }
                _ => EventStatus::Ignored,
            },
            InputEvent::FocusChanged(FocusChanged { focused }) => {
                self.focused = *focused == Some(context.current_target());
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
        Accessibility::new(AccessibilityRole::Splitter)
            .with_numeric_value(
                f64::from(self.sidebar_width.get()),
                0.0,
                f64::from(self.max_width()),
            )
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(
                AccessibilityActions::FOCUS
                    | AccessibilityActions::INCREMENT
                    | AccessibilityActions::DECREMENT
                    | AccessibilityActions::SET_VALUE,
            )
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        match action {
            AccessibilityAction::Increment => {
                self.resize_accessibility(self.sidebar_width.get() + self.keyboard_step());
                true
            }
            AccessibilityAction::Decrement => {
                self.resize_accessibility(self.sidebar_width.get() - self.keyboard_step());
                true
            }
            AccessibilityAction::SetValue(value) => {
                let Ok(width) = value.parse::<f32>() else {
                    return false;
                };
                self.resize_accessibility(width);
                true
            }
            _ => false,
        }
    }
}

fn normalize_width(width: f32) -> f32 {
    if width.is_finite() {
        width.max(0.0)
    } else {
        0.0
    }
}

/// Reuses a shaped layout when the color matches, cloning only on a mismatch.
fn recolor(layout: &TextLayout, color: drawen_core::Color) -> TextLayout {
    if layout.color() == color {
        layout.clone()
    } else {
        layout.clone().with_color(color)
    }
}

fn paint_nav_panel_surface(
    context: &mut PaintContext<'_>,
    bounds: Rect,
    style: &DssStyle,
    theme: &dyn drawen_ui::Theme,
) {
    let panel_bg = style.background_or(theme.surface());
    let panel_corners = crate::glass::style_corners(
        style.corner_radius.unwrap_or(CornerRadii::ZERO),
        style,
        theme,
    );
    if let Some(gradient) = style.background_gradient.as_ref() {
        if panel_corners.radii == CornerRadii::ZERO {
            context.fill_gradient(bounds, std::sync::Arc::clone(gradient));
        } else {
            context.fill_rounded_gradient(bounds, panel_corners, std::sync::Arc::clone(gradient));
        }
    } else {
        let material = theme.glass_material();
        if material.is_glass() {
            let spec = material
                .with_elevation(0.0)
                .with_tint_alpha(theme.surface_alpha());
            drawen_ui::paint_glass_surface_with_tint(
                context,
                bounds,
                panel_corners,
                panel_bg,
                spec,
                theme,
            );
        } else if panel_corners.radii == CornerRadii::ZERO {
            context.fill_rect(bounds, panel_bg);
        } else {
            context.fill_rounded_rect(bounds, panel_corners, panel_bg);
        }
    }
    crate::glass::paint_surface_border(context, bounds, panel_corners, None, style);
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height)
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_core::{
        KeyCode, Modifiers, PointerButtons, PointerEvent, PointerId, WheelDelta, WheelEvent,
    };
    use drawen_render::{DisplayList, PaintContext};
    use drawen_ui::UiRuntime;

    use crate::SizedBox;

    use super::*;

    fn items() -> Vec<NavigationItem> {
        vec![
            NavigationItem::new("home", "Home"),
            NavigationItem::section("Library"),
            NavigationItem::new("books", "Books"),
            NavigationItem::new("music", "Music").disabled(),
            NavigationItem::new("films", "Films"),
        ]
    }

    fn viewport(width: f32, height: f32) -> Constraints {
        Constraints::loose(size(width, height))
    }

    fn pointer_down(x: f32, y: f32) -> InputEvent {
        InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(x, y),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn pointer_move(x: f32, y: f32) -> InputEvent {
        InputEvent::PointerMove(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(x, y),
            button: None,
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn key(named: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(named),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    #[test]
    fn sidebar_click_selects_and_emits_once() {
        let sidebar = Sidebar::new().with_items(items());
        let selected = sidebar.selected();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = sidebar.changed().subscribe({
            let observed = Rc::clone(&observed);
            move |id| observed.borrow_mut().push(id.clone())
        });
        let mut runtime = UiRuntime::new(sidebar);
        runtime
            .layout(viewport(200.0, 300.0))
            .expect("layout succeeds");
        // Rows: home 8..40, section 40..68, books 68..100, music 100..132,
        // films 132..164.
        assert!(
            runtime
                .dispatch_event(&pointer_down(50.0, 80.0))
                .is_handled()
        );
        assert_eq!(selected.get().as_deref(), Some("books"));
        assert_eq!(*observed.borrow(), vec![Some("books".to_owned())]);
        // Clicking the same row again does not re-emit.
        let _ = runtime.dispatch_event(&pointer_down(50.0, 80.0));
        assert_eq!(observed.borrow().len(), 1);
        // Section headers and disabled rows ignore clicks.
        let _ = runtime.dispatch_event(&pointer_down(50.0, 50.0));
        let _ = runtime.dispatch_event(&pointer_down(50.0, 110.0));
        assert_eq!(selected.get().as_deref(), Some("books"));
    }

    #[test]
    fn sidebar_keyboard_skips_sections_and_disabled_rows() {
        let sidebar = Sidebar::new().with_items(items());
        let selected = sidebar.selected();
        let mut runtime = UiRuntime::new(sidebar);
        runtime
            .layout(viewport(200.0, 300.0))
            .expect("layout succeeds");
        let _ = runtime.dispatch_event(&pointer_down(50.0, 20.0));
        assert_eq!(selected.get().as_deref(), Some("home"));
        assert!(
            runtime
                .dispatch_event(&key(NamedKey::ArrowDown))
                .is_handled()
        );
        assert_eq!(selected.get().as_deref(), Some("books"));
        assert!(
            runtime
                .dispatch_event(&key(NamedKey::ArrowDown))
                .is_handled()
        );
        assert_eq!(selected.get().as_deref(), Some("films"));
        assert!(runtime.dispatch_event(&key(NamedKey::ArrowUp)).is_handled());
        assert_eq!(selected.get().as_deref(), Some("books"));
        assert!(runtime.dispatch_event(&key(NamedKey::Home)).is_handled());
        assert_eq!(selected.get().as_deref(), Some("home"));
        assert!(runtime.dispatch_event(&key(NamedKey::End)).is_handled());
        assert_eq!(selected.get().as_deref(), Some("films"));
    }

    #[test]
    fn sidebar_set_items_prunes_unknown_selection() {
        let mut sidebar = Sidebar::new().with_items(items());
        sidebar.set_selected(Some("books"));
        assert_eq!(sidebar.selected().get().as_deref(), Some("books"));
        sidebar.set_items(vec![NavigationItem::new("home", "Home")]);
        assert_eq!(sidebar.selected().get(), None);
        sidebar.set_selected(Some("home"));
        assert_eq!(sidebar.selected().get().as_deref(), Some("home"));
    }

    #[test]
    fn sidebar_bound_write_prunes_stale_ids_and_moves_the_cursor() {
        let sidebar = Sidebar::new().with_items(items());
        let selected = sidebar.selected();
        let user_changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = sidebar.changed().subscribe({
            let user_changes = Rc::clone(&user_changes);
            move |id| user_changes.borrow_mut().push(id.clone())
        });
        let state = Property::new(Some("ghost".to_owned()));
        let mut runtime = UiRuntime::new(sidebar);
        let _binding = runtime.bind_layout(&selected, &state);
        // Content is 172 tall in an 80 viewport: films must scroll into view.
        runtime
            .layout(viewport(200.0, 80.0))
            .expect("layout succeeds");
        // A bound id that no longer exists prunes to no selection on layout.
        assert_eq!(selected.get(), None);
        state.set(Some("films".to_owned()));
        // The frame drains the property damage and relays out, reconciling
        // the cursor and scrolling films into view.
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("bound paint succeeds");
        assert_eq!(selected.get().as_deref(), Some("films"));
        assert!(user_changes.borrow().is_empty());
        runtime
            .focus_widget(runtime.root())
            .expect("sidebar accepts focus");
        // The cursor followed the bound id: films is scrolled into view, so a
        // press near the top lands on it, and ArrowUp continues from it.
        assert!(
            runtime
                .dispatch_event(&pointer_down(50.0, 50.0))
                .is_handled()
        );
        assert_eq!(selected.get().as_deref(), Some("films"));
        assert!(runtime.dispatch_event(&key(NamedKey::ArrowUp)).is_handled());
        assert_eq!(selected.get().as_deref(), Some("books"));
        assert_eq!(*user_changes.borrow(), vec![Some("books".to_owned())]);
        runtime
            .layout(viewport(200.0, 80.0))
            .expect("relayout succeeds");

        // An unrelated relayout never snaps a user-scrolled viewport back to
        // the selected row: the cursor already matches the selection.
        let wheel = InputEvent::Wheel(WheelEvent {
            position: Point::new(50.0, 40.0),
            delta: WheelDelta::Pixels(Point::new(0.0, -60.0)),
            modifiers: Modifiers::NONE,
        });
        assert!(runtime.dispatch_event(&wheel).is_handled());
        let home_y = |runtime: &mut UiRuntime| -> f32 {
            let mut list = DisplayList::new();
            runtime
                .paint(&mut PaintContext::new(&mut list))
                .expect("paint succeeds");
            list.commands()
                .iter()
                .find_map(|command| match command {
                    drawen_render::DisplayCommand::DrawText { layout, origin }
                        if layout.text() == "Home" =>
                    {
                        Some(origin.y)
                    }
                    _ => None,
                })
                .expect("home label is painted")
        };
        let before = home_y(&mut runtime);
        runtime.invalidate_layout();
        runtime
            .layout(viewport(200.0, 80.0))
            .expect("relayout succeeds");
        assert_eq!(home_y(&mut runtime), before);
    }

    #[test]
    fn rail_bound_write_prunes_stale_ids_and_moves_the_cursor() {
        let rail = NavigationRail::new().with_items(items()).with_labels(false);
        let selected = rail.selected();
        let state = Property::new(Some("ghost".to_owned()));
        let mut runtime = UiRuntime::new(rail);
        let _binding = runtime.bind_layout(&selected, &state);
        runtime
            .layout(viewport(200.0, 300.0))
            .expect("layout succeeds");
        assert_eq!(selected.get(), None);
        state.set(Some("films".to_owned()));
        // The frame drains the property damage and relays out, running the
        // cursor sync.
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("bound paint succeeds");
        assert_eq!(selected.get().as_deref(), Some("films"));
        runtime
            .focus_widget(runtime.root())
            .expect("rail accepts focus");
        // The cursor followed the bound id: ArrowUp continues from films.
        assert!(runtime.dispatch_event(&key(NamedKey::ArrowUp)).is_handled());
        assert_eq!(selected.get().as_deref(), Some("books"));
    }

    #[test]
    fn sidebar_scrolls_only_when_content_overflows() {
        let mut runtime = UiRuntime::new(Sidebar::new().with_items(items()));
        runtime
            .layout(viewport(200.0, 80.0))
            .expect("layout succeeds");
        let wheel = InputEvent::Wheel(WheelEvent {
            position: Point::new(50.0, 40.0),
            delta: WheelDelta::Pixels(Point::new(0.0, -60.0)),
            modifiers: Modifiers::NONE,
        });
        assert!(runtime.dispatch_event(&wheel).is_handled());
        runtime
            .layout(viewport(200.0, 80.0))
            .expect("layout succeeds");
        // Content is 172 tall in an 80 viewport: scrolling 60 leaves 32.
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        assert!(runtime.dispatch_event(&wheel).is_handled());
    }

    #[test]
    fn rail_selects_by_id_and_narrows_without_labels() {
        let rail = NavigationRail::new().with_items(items()).with_labels(false);
        let selected = rail.selected();
        let mut runtime = UiRuntime::new(rail);
        runtime
            .layout(viewport(200.0, 300.0))
            .expect("layout succeeds");
        // Visible slots skip the section: home 0..40, books 40..80,
        // music 80..120, films 120..160.
        assert!(
            runtime
                .dispatch_event(&pointer_down(20.0, 60.0))
                .is_handled()
        );
        assert_eq!(selected.get().as_deref(), Some("books"));
        let bounds = runtime.bounds(runtime.root()).expect("root has bounds");
        assert_eq!(bounds.size.width(), RAIL_COMPACT_WIDTH);
    }

    fn wheel(delta_y: f32) -> InputEvent {
        InputEvent::Wheel(WheelEvent {
            position: Point::new(20.0, 40.0),
            delta: WheelDelta::Pixels(Point::new(0.0, delta_y)),
            modifiers: Modifiers::NONE,
        })
    }

    #[test]
    fn rail_scrolls_with_the_wheel_and_maps_clicks_through_the_offset() {
        let rail = NavigationRail::new().with_items(items());
        let selected = rail.selected();
        let mut runtime = UiRuntime::new(rail);
        // Four visible slots of 56 pixels: 224 of content in a 120 viewport.
        runtime
            .layout(viewport(200.0, 120.0))
            .expect("layout succeeds");
        assert!(runtime.dispatch_event(&wheel(-60.0)).is_handled());
        runtime
            .layout(viewport(200.0, 120.0))
            .expect("relayout succeeds");
        // Local y 10 is content y 70: the second slot, books.
        assert!(
            runtime
                .dispatch_event(&pointer_down(20.0, 10.0))
                .is_handled()
        );
        assert_eq!(selected.get().as_deref(), Some("books"));
        // The offset clamps at the content bound, then the wheel is ignored.
        assert!(runtime.dispatch_event(&wheel(-60.0)).is_handled());
        runtime
            .layout(viewport(200.0, 120.0))
            .expect("relayout succeeds");
        assert!(!runtime.dispatch_event(&wheel(-60.0)).is_handled());
        assert!(runtime.dispatch_event(&wheel(200.0)).is_handled());
        runtime
            .layout(viewport(200.0, 120.0))
            .expect("relayout succeeds");
        assert!(
            runtime
                .dispatch_event(&pointer_down(20.0, 10.0))
                .is_handled()
        );
        assert_eq!(selected.get().as_deref(), Some("home"));

        // Content that fits never scrolls.
        let mut runtime = UiRuntime::new(NavigationRail::new().with_items(items()));
        runtime
            .layout(viewport(200.0, 300.0))
            .expect("layout succeeds");
        assert!(!runtime.dispatch_event(&wheel(-60.0)).is_handled());
    }

    #[test]
    fn rail_keyboard_scrolls_the_cursor_into_view() {
        let rail = NavigationRail::new().with_items(items()).with_labels(false);
        let selected = rail.selected();
        let mut runtime = UiRuntime::new(rail);
        // Four compact slots of 40 pixels: 160 of content in an 80 viewport.
        runtime
            .layout(viewport(200.0, 80.0))
            .expect("layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("rail accepts focus");
        let icon_y = |runtime: &mut UiRuntime, text: &str| -> f32 {
            let mut list = DisplayList::new();
            runtime
                .paint(&mut PaintContext::new(&mut list))
                .expect("paint succeeds");
            list.commands()
                .iter()
                .find_map(|command| match command {
                    drawen_render::DisplayCommand::DrawText { layout, origin }
                        if layout.text() == text =>
                    {
                        Some(origin.y)
                    }
                    _ => None,
                })
                .expect("icon is painted")
        };
        let before = icon_y(&mut runtime, "Films");
        assert!(runtime.dispatch_event(&key(NamedKey::End)).is_handled());
        assert_eq!(selected.get().as_deref(), Some("films"));
        runtime
            .layout(viewport(200.0, 80.0))
            .expect("relayout succeeds");
        let after = icon_y(&mut runtime, "Films");
        assert_eq!(before - after, 80.0);
        // Home scrolls back to the top.
        assert!(runtime.dispatch_event(&key(NamedKey::Home)).is_handled());
        runtime
            .layout(viewport(200.0, 80.0))
            .expect("relayout succeeds");
        assert!((icon_y(&mut runtime, "Films") - before).abs() <= f32::EPSILON);
        assert_eq!(selected.get().as_deref(), Some("home"));
        // A programmatic selection also scrolls the cursor into view.
        runtime
            .widget_mut_as::<NavigationRail>(runtime.root())
            .expect("root is the rail")
            .set_selected(Some("films"));
        runtime
            .layout(viewport(200.0, 80.0))
            .expect("relayout succeeds");
        assert!((icon_y(&mut runtime, "Films") - after).abs() <= f32::EPSILON);
    }

    #[test]
    fn accessibility_select_picks_the_cursor_row_and_announces_it() {
        let sidebar = Sidebar::new().with_items(items());
        let selected = sidebar.selected();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = sidebar.changed().subscribe({
            let observed = Rc::clone(&observed);
            move |id| observed.borrow_mut().push(id.clone())
        });
        let mut runtime = UiRuntime::new(sidebar);
        runtime
            .layout(viewport(200.0, 300.0))
            .expect("layout succeeds");
        let root = runtime.root();
        // With no cursor yet, Select picks the first selectable row.
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Select));
        assert_eq!(selected.get().as_deref(), Some("home"));
        assert_eq!(*observed.borrow(), vec![Some("home".to_owned())]);
        // Selecting the same row again is a silent no-op.
        assert!(!runtime.perform_accessibility_action(root, &AccessibilityAction::Select));
        assert_eq!(observed.borrow().len(), 1);
        // Keyboard navigation moves the cursor; Select follows it.
        runtime.focus_widget(root).expect("sidebar accepts focus");
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        assert_eq!(selected.get().as_deref(), Some("books"));
        assert!(!runtime.perform_accessibility_action(root, &AccessibilityAction::Select));
        assert_eq!(observed.borrow().len(), 2);
    }

    #[test]
    fn sidebar_rows_are_named_items_and_sections_are_labels() {
        let sidebar = Sidebar::new().with_items(items());
        let selected = sidebar.selected();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = sidebar.changed().subscribe({
            let observed = Rc::clone(&observed);
            move |id| observed.borrow_mut().push(id.clone())
        });
        let mut runtime = UiRuntime::new(sidebar);
        runtime
            .layout(viewport(200.0, 300.0))
            .expect("layout succeeds");
        let root = runtime.root();
        let tree = runtime.semantic_tree();
        let children = tree.node(root).expect("sidebar").children().to_vec();
        assert_eq!(children.len(), 5);
        assert_eq!(tree.node(children[0]).expect("row").label(), Some("Home"));
        let section = tree.node(children[1]).expect("section");
        assert_eq!(section.label(), Some("Library"));
        assert_eq!(section.role(), AccessibilityRole::Label);
        assert!(
            tree.node(children[3])
                .expect("disabled row")
                .states()
                .contains(AccessibilityState::DISABLED)
        );
        // Clicking a disabled row is declined; an enabled row selects it.
        assert!(!runtime.perform_accessibility_action(children[3], &AccessibilityAction::Click));
        assert!(runtime.perform_accessibility_action(children[4], &AccessibilityAction::Click));
        assert_eq!(selected.get().as_deref(), Some("films"));
        assert_eq!(*observed.borrow(), vec![Some("films".to_owned())]);
        let tree = runtime.semantic_tree();
        assert!(
            tree.node(children[4])
                .expect("row")
                .states()
                .contains(AccessibilityState::SELECTED)
        );
    }

    #[test]
    fn rail_items_skip_sections_and_select_on_click() {
        let rail = NavigationRail::new().with_items(items());
        let selected = rail.selected();
        let mut runtime = UiRuntime::new(rail);
        runtime
            .layout(viewport(200.0, 300.0))
            .expect("layout succeeds");
        let root = runtime.root();
        let tree = runtime.semantic_tree();
        let children = tree.node(root).expect("rail").children().to_vec();
        // The section header never becomes a rail slot.
        assert_eq!(children.len(), 4);
        assert_eq!(tree.node(children[0]).expect("item").label(), Some("Home"));
        assert_eq!(tree.node(children[3]).expect("item").label(), Some("Films"));
        assert!(!runtime.perform_accessibility_action(children[2], &AccessibilityAction::Click));
        assert!(runtime.perform_accessibility_action(children[3], &AccessibilityAction::Click));
        assert_eq!(selected.get().as_deref(), Some("films"));
    }

    #[test]
    fn rail_accessibility_select_scrolls_the_selected_item_into_view() {
        let rail = NavigationRail::new().with_items(items()).with_labels(false);
        let selected = rail.selected();
        let mut runtime = UiRuntime::new(rail);
        runtime
            .layout(viewport(200.0, 300.0))
            .expect("layout succeeds");
        let root = runtime.root();
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Select));
        assert_eq!(selected.get().as_deref(), Some("home"));
        runtime.focus_widget(root).expect("rail accepts focus");
        let _ = runtime.dispatch_event(&key(NamedKey::End));
        assert_eq!(selected.get().as_deref(), Some("films"));
        let icon_y = |runtime: &mut UiRuntime, text: &str| -> f32 {
            let mut list = DisplayList::new();
            runtime
                .paint(&mut PaintContext::new(&mut list))
                .expect("paint succeeds");
            list.commands()
                .iter()
                .find_map(|command| match command {
                    drawen_render::DisplayCommand::DrawText { layout, origin }
                        if layout.text() == text =>
                    {
                        Some(origin.y)
                    }
                    _ => None,
                })
                .expect("icon is painted")
        };
        // Shrink the viewport: films now sits below the fold.
        runtime
            .layout(viewport(200.0, 80.0))
            .expect("relayout succeeds");
        assert!(icon_y(&mut runtime, "Films") > 80.0);
        // Select reports no change but still scrolls the cursor into view.
        assert!(!runtime.perform_accessibility_action(root, &AccessibilityAction::Select));
        runtime
            .layout(viewport(200.0, 80.0))
            .expect("relayout succeeds");
        assert!(icon_y(&mut runtime, "Films") < 80.0);
    }

    #[test]
    fn split_view_drag_resizes_the_master_pane() {
        let split = NavigationSplitView::new();
        let width = split.sidebar_width();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = split.resized().subscribe({
            let observed = Rc::clone(&observed);
            move |value| observed.borrow_mut().push(*value)
        });
        let mut runtime = UiRuntime::new(split);
        let master = runtime
            .append_child(runtime.root(), SizedBox::new(None, None))
            .expect("split exists");
        let detail = runtime
            .append_child(runtime.root(), SizedBox::new(None, None))
            .expect("split exists");
        runtime
            .layout(viewport(400.0, 200.0))
            .expect("layout succeeds");
        assert_eq!(
            runtime.bounds(master).map(|bounds| bounds.size.width()),
            Some(240.0)
        );
        // Grab the divider at 240..244 and drag to 150.
        assert!(
            runtime
                .dispatch_event(&pointer_down(242.0, 100.0))
                .is_handled()
        );
        assert!(
            runtime
                .dispatch_event(&pointer_move(150.0, 100.0))
                .is_handled()
        );
        assert_eq!(width.get(), 150.0);
        assert_eq!(*observed.borrow(), vec![150.0]);
        runtime
            .layout(viewport(400.0, 200.0))
            .expect("layout succeeds");
        assert_eq!(
            runtime.bounds(detail).map(|bounds| bounds.origin.x),
            Some(154.0)
        );
        // Programmatic writes emit the property signal, never resized.
        width.set(100.0);
        assert_eq!(observed.borrow().len(), 1);
    }

    #[test]
    fn split_view_clamps_the_width_to_the_viewport() {
        let split = NavigationSplitView::new().with_sidebar_width(900.0);
        let width = split.sidebar_width();
        let mut runtime = UiRuntime::new(split);
        runtime
            .append_child(runtime.root(), SizedBox::new(None, None))
            .expect("split exists");
        runtime
            .append_child(runtime.root(), SizedBox::new(None, None))
            .expect("split exists");
        runtime
            .layout(viewport(400.0, 200.0))
            .expect("layout succeeds");
        assert_eq!(width.get(), 396.0);
    }

    fn repeat_key(named: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(named),
            code: KeyCode::Unidentified,
            repeat: true,
            modifiers: Modifiers::NONE,
        })
    }

    fn split_view_runtime(split: NavigationSplitView) -> UiRuntime {
        let mut runtime = UiRuntime::new(split);
        runtime
            .append_child(runtime.root(), SizedBox::new(None, None))
            .expect("split exists");
        runtime
            .append_child(runtime.root(), SizedBox::new(None, None))
            .expect("split exists");
        runtime
            .layout(viewport(400.0, 200.0))
            .expect("layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("split view accepts focus");
        runtime
    }

    #[test]
    fn split_view_arrow_keys_step_the_width() {
        let split = NavigationSplitView::new();
        let width = split.sidebar_width();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = split.resized().subscribe({
            let observed = Rc::clone(&observed);
            move |value| observed.borrow_mut().push(*value)
        });
        let mut runtime = split_view_runtime(split);

        // The viewport allows 396 pixels, so one step is 3.96.
        assert!(
            runtime
                .dispatch_event(&key(NamedKey::ArrowRight))
                .is_handled()
        );
        assert!((width.get() - 243.96).abs() < 1e-3);
        // Auto-repeat keeps stepping the width.
        assert!(
            runtime
                .dispatch_event(&repeat_key(NamedKey::ArrowRight))
                .is_handled()
        );
        assert!((width.get() - 247.92).abs() < 1e-3);
        assert!(
            runtime
                .dispatch_event(&key(NamedKey::ArrowLeft))
                .is_handled()
        );
        assert!((width.get() - 243.96).abs() < 1e-3);
        // Vertical keys do not move a horizontal divider.
        assert!(!runtime.dispatch_event(&key(NamedKey::ArrowUp)).is_handled());
        assert_eq!(observed.borrow().len(), 3);
    }

    #[test]
    fn split_view_home_collapses_and_end_expands_the_master_pane() {
        let split = NavigationSplitView::new();
        let width = split.sidebar_width();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = split.resized().subscribe({
            let observed = Rc::clone(&observed);
            move |value| observed.borrow_mut().push(*value)
        });
        let mut runtime = split_view_runtime(split);

        let _ = runtime.dispatch_event(&key(NamedKey::Home));
        assert_eq!(width.get(), 0.0);
        // At the bound, further steps are silent no-ops.
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowLeft));
        assert_eq!(width.get(), 0.0);
        let _ = runtime.dispatch_event(&key(NamedKey::End));
        assert_eq!(width.get(), 396.0);
        let _ = runtime.dispatch_event(&key(NamedKey::PageDown));
        assert!((width.get() - 356.4).abs() < 1e-3);
        let _ = runtime.dispatch_event(&key(NamedKey::PageUp));
        assert!((width.get() - 396.0).abs() < 1e-3);
        assert_eq!(observed.borrow().len(), 4);
    }

    #[test]
    fn split_view_keyboard_resize_relayouts_the_panes() {
        let mut runtime = UiRuntime::new(NavigationSplitView::new());
        let master = runtime
            .append_child(runtime.root(), SizedBox::new(None, None))
            .expect("split exists");
        let detail = runtime
            .append_child(runtime.root(), SizedBox::new(None, None))
            .expect("split exists");
        runtime
            .layout(viewport(400.0, 200.0))
            .expect("layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("split view accepts focus");

        let _ = runtime.dispatch_event(&key(NamedKey::End));
        runtime
            .layout(viewport(400.0, 200.0))
            .expect("layout after keyboard resize succeeds");
        assert_eq!(
            runtime.bounds(master).map(|bounds| bounds.size.width()),
            Some(396.0)
        );
        assert_eq!(
            runtime.bounds(detail).map(|bounds| bounds.origin.x),
            Some(400.0)
        );
    }

    #[test]
    fn split_view_accessibility_resizes_the_master_pane() {
        let split = NavigationSplitView::new();
        let width = split.sidebar_width();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = split.resized().subscribe({
            let observed = Rc::clone(&observed);
            move |value| observed.borrow_mut().push(*value)
        });
        let mut runtime = split_view_runtime(split);
        let root = runtime.root();

        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Increment));
        assert!((width.get() - 243.96).abs() < 1e-3);
        assert!(
            runtime.perform_accessibility_action(
                root,
                &AccessibilityAction::SetValue("100".to_owned())
            )
        );
        assert_eq!(width.get(), 100.0);
        assert!(
            !runtime.perform_accessibility_action(
                root,
                &AccessibilityAction::SetValue("wide".to_owned())
            )
        );
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Decrement));
        assert!((width.get() - 96.04).abs() < 1e-3);
        assert_eq!(observed.borrow().len(), 3);
    }

    #[test]
    fn sidebar_and_rail_with_selected_builder_sets_initial_selection() {
        let items = vec![
            NavigationItem::new("home", "Home"),
            NavigationItem::new("settings", "Settings"),
        ];
        let sidebar = Sidebar::new()
            .with_items(items.clone())
            .with_selected("settings".to_owned());
        assert_eq!(sidebar.selected().get(), Some("settings".to_owned()));

        let rail = NavigationRail::new()
            .with_items(items)
            .with_selected("home".to_owned());
        assert_eq!(rail.selected().get(), Some("home".to_owned()));

        let cleared = Sidebar::new()
            .with_items(vec![NavigationItem::new("home", "Home")])
            .with_selected("missing".to_owned());
        assert_eq!(cleared.selected().get(), None);
    }
}
