//! A tabular heatmap: a labeled cell grid colored by value.

use std::cell::RefCell;
use std::rc::Rc;

use drawen_core::{
    Color, Constraints, InputEvent, Key, NamedKey, Point, PointerButton, PointerId, Rect, Size,
};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityRole, AccessibilityState, DssStyle, EventContext, EventPhase,
    EventStatus, LayoutContext, LayoutResult, Property, PropertyRegistration, Signal, StyleTarget,
    UiEnvironment, Widget,
};

use crate::plot::format_tick;

/// Default cell side when the offered space is unbounded.
const DEFAULT_CELL: f32 = 24.0;
/// Gap shaved off each side of a cell rect.
const CELL_GAP: f32 = 1.0;
/// Corner radius of a cell rect.
const CELL_RADIUS: f32 = 2.0;

/// Maps a normalized position to a color between `low` and `high`.
pub(crate) fn heat_color(low: Color, high: Color, fraction: f32) -> Color {
    low.mix(high, fraction.clamp(0.0, 1.0))
}

/// The normalized position of `value` within `lo..=hi`; a flat range maps
/// every finite value to the high end.
#[allow(clippy::cast_possible_truncation)]
pub(crate) fn heat_fraction(value: f64, lo: f64, hi: f64) -> f32 {
    if hi - lo <= f64::EPSILON {
        1.0
    } else {
        ((value - lo) / (hi - lo)) as f32
    }
}

/// The auto range over finite values, or `0.0..1.0` when none exist.
pub(crate) fn heat_range<'a>(values: impl Iterator<Item = &'a f64>) -> (f64, f64) {
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for &value in values {
        if value.is_finite() {
            lo = lo.min(value);
            hi = hi.max(value);
        }
    }
    if lo <= hi { (lo, hi) } else { (0.0, 1.0) }
}

/// Grid data shared between a [`Heatmap`] and its [`HeatmapHandle`].
struct HeatmapData {
    rows: Vec<String>,
    columns: Vec<String>,
    values: Vec<Vec<f64>>,
    revision: u64,
}

/// A UI-thread handle for replacing the data of a retained [`Heatmap`].
///
/// Write through the handle and call `UiRuntime::invalidate_layout` once per
/// batch, exactly like [`crate::BarChartHandle`]. A selection beyond the new
/// grid resolves to `None` on the next layout.
#[derive(Clone)]
pub struct HeatmapHandle {
    data: Rc<RefCell<HeatmapData>>,
}

impl HeatmapHandle {
    /// Replaces the value matrix, keeping the row and column labels.
    /// Missing cells and `NaN` values paint as empty.
    pub fn set_values(&self, values: Vec<Vec<f64>>) {
        let mut data = self.data.borrow_mut();
        data.values = values;
        data.revision += 1;
    }

    /// Replaces the labels and the value matrix together.
    pub fn set_data(&self, rows: Vec<String>, columns: Vec<String>, values: Vec<Vec<f64>>) {
        let mut data = self.data.borrow_mut();
        data.rows = rows;
        data.columns = columns;
        data.values = values;
        data.revision += 1;
    }
}

/// A tabular heatmap with row and column labels and single-cell selection.
///
/// Each cell colors between a low and a high color by its value's position in
/// the range — auto-derived from the finite values, or fixed with
/// [`Self::with_range`]. `NaN` and missing cells paint as empty. Clicking a
/// cell selects it, arrow keys move the selection, and `Home`/`End` jump to
/// the grid corners. The selection is a [`Property<Option<(usize, usize)>>`]
/// (row, column): bind application state with
/// `runtime.bind(&map.selected(), &state.cell)`. [`Self::changed`] fires only
/// on user interaction. [`Self::with_values`] prints each value as native
/// text when it fits its cell.
///
/// Cells paint as native rounded rects — one command per cell, no raster —
/// so the grid is not virtualized: keep it to a few hundred cells. Value
/// labels are shaped in layout, so data updates go through the cloneable
/// [`HeatmapHandle`] followed by `runtime.invalidate_layout()`.
pub struct Heatmap {
    data: Rc<RefCell<HeatmapData>>,
    selected: Property<Option<(usize, usize)>>,
    changed: Signal<Option<(usize, usize)>>,
    low: Option<Color>,
    high: Option<Color>,
    range: Option<(f64, f64)>,
    show_values: bool,
    label: Option<String>,
    cursor: Option<(usize, usize)>,
    hovered: Option<(usize, usize)>,
    pressed: Option<(PointerId, (usize, usize))>,
    focused: bool,
    size: Size,
    /// The cell grid's origin in local coordinates.
    grid: Point,
    cell: Size,
    resolved_range: (f64, f64),
    row_labels: Vec<TextLayout>,
    col_labels: Vec<TextLayout>,
    value_labels: Vec<Vec<Option<TextLayout>>>,
}

impl Heatmap {
    /// Creates a heatmap over a row×column grid of values.
    #[must_use]
    pub fn new(rows: Vec<String>, columns: Vec<String>, values: Vec<Vec<f64>>) -> Self {
        Self {
            data: Rc::new(RefCell::new(HeatmapData {
                rows,
                columns,
                values,
                revision: 0,
            })),
            selected: Property::new(None),
            changed: Signal::new(),
            low: None,
            high: None,
            range: None,
            show_values: false,
            label: None,
            cursor: None,
            hovered: None,
            pressed: None,
            focused: false,
            size: Size::ZERO,
            grid: Point::ZERO,
            cell: Size::ZERO,
            resolved_range: (0.0, 1.0),
            row_labels: Vec::new(),
            col_labels: Vec::new(),
            value_labels: Vec::new(),
        }
    }

    /// Returns this heatmap with explicit low and high colors.
    #[must_use]
    pub const fn with_colors(mut self, low: Color, high: Color) -> Self {
        self.low = Some(low);
        self.high = Some(high);
        self
    }

    /// Returns this heatmap with a fixed value range. A non-finite or
    /// non-increasing range falls back to the auto range.
    #[must_use]
    pub fn with_range(mut self, lo: f64, hi: f64) -> Self {
        self.range = if lo.is_finite() && hi.is_finite() && lo < hi {
            Some((lo, hi))
        } else {
            None
        };
        self
    }

    /// Returns this heatmap printing each value inside its cell when it fits.
    #[must_use]
    pub const fn with_values(mut self, enabled: bool) -> Self {
        self.show_values = enabled;
        self
    }

    /// Returns this heatmap with an accessible name.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns the selection property shared with this heatmap.
    ///
    /// Every write fires the property's `changed` signal; [`Self::changed`]
    /// fires only on user interaction. A selection beyond the grid resolves
    /// to `None` on the next layout.
    pub fn selected(&self) -> Property<Option<(usize, usize)>> {
        self.selected.clone()
    }

    /// Returns a signal emitted when the user selects a cell.
    #[must_use]
    pub fn changed(&self) -> Signal<Option<(usize, usize)>> {
        self.changed.clone()
    }

    /// Returns a handle for replacing data on the retained widget.
    #[must_use]
    pub fn handle(&self) -> HeatmapHandle {
        HeatmapHandle {
            data: Rc::clone(&self.data),
        }
    }

    /// Replaces the value matrix. Invalidate layout afterwards when the
    /// widget is retained by a runtime.
    pub fn set_values(&mut self, values: Vec<Vec<f64>>) {
        self.handle().set_values(values);
    }

    /// Selects a cell without emitting the user-only [`Self::changed`].
    /// `None` clears the selection; an out-of-range cell resolves to `None`
    /// on the next layout.
    pub fn set_selected(&mut self, cell: Option<(usize, usize)>) {
        self.selected.set(cell);
        self.cursor = cell;
    }

    fn grid_dims(&self) -> (usize, usize) {
        let data = self.data.borrow();
        (data.rows.len(), data.columns.len())
    }

    fn cell_at(&self, position: Point) -> Option<(usize, usize)> {
        let (rows, cols) = self.grid_dims();
        if rows == 0 || cols == 0 || self.cell.width() <= 0.0 || self.cell.height() <= 0.0 {
            return None;
        }
        let dx = position.x - self.grid.x;
        let dy = position.y - self.grid.y;
        if dx < 0.0 || dy < 0.0 {
            return None;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let col = (dx / self.cell.width()) as usize;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let row = (dy / self.cell.height()) as usize;
        if row < rows && col < cols {
            Some((row, col))
        } else {
            None
        }
    }

    fn select(&mut self, cell: (usize, usize), context: &mut EventContext<'_>) {
        self.cursor = Some(cell);
        if self.selected.set(Some(cell)) {
            self.changed.emit(&Some(cell));
        }
        context.request_redraw();
    }

    fn value_at(&self, row: usize, col: usize) -> f64 {
        self.data
            .borrow()
            .values
            .get(row)
            .and_then(|values| values.get(col))
            .copied()
            .unwrap_or(f64::NAN)
    }

    fn relayout(&mut self, environment: &UiEnvironment, style: &DssStyle) {
        // Prune stale selections before borrowing the data: the property's
        // changed signal may read the grid through a handle.
        let (rows, cols) = self.grid_dims();
        if self
            .selected
            .get()
            .is_some_and(|(row, col)| row >= rows || col >= cols)
        {
            self.selected.set(None);
        }
        if self
            .cursor
            .is_some_and(|(row, col)| row >= rows || col >= cols)
        {
            self.cursor = None;
        }
        if self
            .hovered
            .is_some_and(|(row, col)| row >= rows || col >= cols)
        {
            self.hovered = None;
        }

        let theme = environment.theme();
        let font = environment.font_for(style);
        let foreground = style.foreground_or(theme.foreground());
        let muted = TextStyle::new_with_font(font.clone(), foreground.with_alpha(0.6));
        let text_style = TextStyle::new_with_font(font, foreground);

        let data = self.data.borrow();
        self.resolved_range = self
            .range
            .unwrap_or_else(|| heat_range(data.values.iter().flat_map(|values| values.iter())));
        self.row_labels = data
            .rows
            .iter()
            .map(|row| environment.text_shaper().layout(row, &muted, None))
            .collect();
        self.col_labels = data
            .columns
            .iter()
            .map(|column| environment.text_shaper().layout(column, &muted, None))
            .collect();
        let step = (self.resolved_range.1 - self.resolved_range.0) / 100.0;
        self.value_labels = data
            .values
            .iter()
            .map(|values| {
                values
                    .iter()
                    .map(|&value| {
                        if self.show_values && value.is_finite() {
                            Some(environment.text_shaper().layout(
                                &format_tick(value, step),
                                &text_style,
                                None,
                            ))
                        } else {
                            None
                        }
                    })
                    .collect()
            })
            .collect();
    }
}

impl Widget for Heatmap {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.selected);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("heatmap")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        self.relayout(context.environment(), &style);
        let (rows, cols) = self.grid_dims();
        let left = self
            .row_labels
            .iter()
            .map(|layout| layout.size().width())
            .fold(0.0_f32, f32::max)
            + 8.0;
        let top = self
            .col_labels
            .iter()
            .map(|layout| layout.size().height())
            .fold(0.0_f32, f32::max)
            + 6.0;

        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width()
        } else {
            left + usize_to_f32(cols) * DEFAULT_CELL + 8.0
        };
        let height = if max.height().is_finite() {
            max.height()
        } else {
            top + usize_to_f32(rows) * DEFAULT_CELL + 8.0
        };
        self.size = constraints.constrain(size(width, height));
        let grid_width = (self.size.width() - left - 8.0).max(0.0);
        let grid_height = (self.size.height() - top - 8.0).max(0.0);
        self.grid = Point::new(left, top);
        self.cell = if rows == 0 || cols == 0 {
            Size::ZERO
        } else {
            size(
                grid_width / usize_to_f32(cols),
                grid_height / usize_to_f32(rows),
            )
        };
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
        let radius = style.corner_radius_or(theme.corner_radius());
        let bg = style.background_or(theme.surface());
        if !crate::glass::try_paint_glass_panel(context, bounds, radius, bg, theme) {
            context.fill_rounded_rect(bounds, radius, bg);
        }
        context.stroke_rounded_rect(
            bounds,
            crate::glass::glass_corners(radius, theme),
            1.0,
            style.border.map_or(theme.border(), |border| border.color),
        );
        let (rows, cols) = self.grid_dims();
        if rows == 0 || cols == 0 || self.cell.width() <= 0.0 || self.cell.height() <= 0.0 {
            return;
        }
        let accent = style.accent_or(theme.accent());
        let foreground = style.foreground_or(theme.foreground());
        let low = self.low.unwrap_or_else(|| foreground.with_alpha(0.08));
        let high = self.high.unwrap_or(accent);
        let empty = foreground.with_alpha(0.06);
        let (lo, hi) = self.resolved_range;
        let grid_x = bounds.origin.x + self.grid.x;
        let grid_y = bounds.origin.y + self.grid.y;

        for (col, layout) in self.col_labels.iter().enumerate() {
            let x = grid_x
                + usize_to_f32(col) * self.cell.width()
                + (self.cell.width() - layout.size().width()) / 2.0;
            let y = bounds.origin.y + (self.grid.y - layout.size().height()) / 2.0;
            context.draw_text(layout.clone(), Point::new(x, y.max(bounds.origin.y)));
        }
        for (row, layout) in self.row_labels.iter().enumerate() {
            let x = bounds.origin.x + (self.grid.x - 4.0 - layout.size().width()).max(0.0);
            let y = grid_y
                + usize_to_f32(row) * self.cell.height()
                + (self.cell.height() - layout.size().height()) / 2.0;
            context.draw_text(layout.clone(), Point::new(x, y));
        }

        let selected = self.selected.get();
        for row in 0..rows {
            for col in 0..cols {
                let value = self.value_at(row, col);
                let rect = Rect::new(
                    Point::new(
                        grid_x + usize_to_f32(col) * self.cell.width() + CELL_GAP,
                        grid_y + usize_to_f32(row) * self.cell.height() + CELL_GAP,
                    ),
                    size(
                        self.cell.width() - CELL_GAP * 2.0,
                        self.cell.height() - CELL_GAP * 2.0,
                    ),
                );
                if rect.is_empty() {
                    continue;
                }
                let mut color = if value.is_finite() {
                    heat_color(low, high, heat_fraction(value, lo, hi))
                } else {
                    empty
                };
                if self.hovered == Some((row, col)) {
                    color = color.lighten(0.12);
                }
                context.fill_rounded_rect(rect, CELL_RADIUS, color);
                if selected == Some((row, col)) {
                    context.stroke_rounded_rect(rect, CELL_RADIUS, 1.5, accent);
                } else if self.focused && self.cursor == Some((row, col)) {
                    context.stroke_rounded_rect(rect, CELL_RADIUS, 1.0, accent.with_alpha(0.6));
                }
                if let Some(Some(layout)) = self.value_labels.get(row).and_then(|v| v.get(col))
                    && layout.size().width() + 4.0 <= rect.size.width()
                    && layout.size().height() + 2.0 <= rect.size.height()
                {
                    context.draw_text(
                        layout.clone(),
                        Point::new(
                            rect.origin.x + (rect.size.width() - layout.size().width()) / 2.0,
                            rect.origin.y + (rect.size.height() - layout.size().height()) / 2.0,
                        ),
                    );
                }
            }
        }
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                context.request_focus();
                context.capture_pointer(pointer.pointer_id);
                self.pressed = self
                    .cell_at(pointer.position)
                    .map(|cell| (pointer.pointer_id, cell));
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerMove(pointer) => {
                let hovered = self.cell_at(pointer.position);
                if hovered != self.hovered {
                    self.hovered = hovered;
                    context.request_redraw();
                }
                EventStatus::Handled
            }
            InputEvent::PointerLeave(_) => {
                if self.hovered.is_some() {
                    self.hovered = None;
                    context.request_redraw();
                }
                EventStatus::Handled
            }
            InputEvent::PointerUp(pointer) => {
                let Some((id, cell)) = self.pressed.take() else {
                    return EventStatus::Ignored;
                };
                context.release_pointer(pointer.pointer_id);
                if id == pointer.pointer_id && self.cell_at(pointer.position) == Some(cell) {
                    self.select(cell, context);
                }
                EventStatus::Handled
            }
            InputEvent::PointerCancel(pointer) => {
                self.pressed = None;
                context.release_pointer(pointer.pointer_id);
                EventStatus::Handled
            }
            InputEvent::KeyDown(key) if !key.repeat => self.handle_key(key, context),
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
        let value = self
            .selected
            .get()
            .map(|(row, col)| {
                let data = self.data.borrow();
                let row_label = data.rows.get(row).map_or("", String::as_str);
                let col_label = data.columns.get(col).map_or("", String::as_str);
                let value = self.value_at(row, col);
                let step = (self.resolved_range.1 - self.resolved_range.0) / 100.0;
                let formatted = if value.is_finite() {
                    format_tick(value, step)
                } else {
                    "empty".to_string()
                };
                format!("{row_label}, {col_label}: {formatted}")
            })
            .unwrap_or_default();
        let accessibility = Accessibility::new(AccessibilityRole::Table)
            .with_value(value)
            .with_states(AccessibilityState::FOCUSABLE);
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility,
        }
    }
}

impl Heatmap {
    fn handle_key(
        &mut self,
        key: &drawen_core::KeyEvent,
        context: &mut EventContext<'_>,
    ) -> EventStatus {
        let (rows, cols) = self.grid_dims();
        if rows == 0 || cols == 0 {
            return EventStatus::Ignored;
        }
        let (row, col) = self.cursor.or(self.selected.get()).unwrap_or((0, 0));
        match key.key {
            Key::Named(NamedKey::ArrowLeft) => {
                self.select((row, col.saturating_sub(1)), context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowRight) => {
                self.select((row, (col + 1).min(cols - 1)), context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowUp) => {
                self.select((row.saturating_sub(1), col), context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowDown) => {
                self.select(((row + 1).min(rows - 1), col), context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::Home) => {
                self.select((0, 0), context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::End) => {
                self.select((rows - 1, cols - 1), context);
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }
}

#[allow(clippy::cast_precision_loss)]
fn usize_to_f32(value: usize) -> f32 {
    value as f32
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0)).expect("heatmap sizes are non-negative and finite")
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use drawen_core::{Modifiers, PointerButtons, PointerEvent};
    use drawen_render::{DisplayCommand, DisplayList};
    use drawen_ui::UiRuntime;

    use super::*;

    fn pointer(position: Point, button: Option<PointerButton>) -> PointerEvent {
        PointerEvent {
            pointer_id: PointerId(1),
            position,
            button,
            buttons: if button.is_some() {
                PointerButtons::PRIMARY
            } else {
                PointerButtons::NONE
            },
            modifiers: Modifiers::NONE,
            ..Default::default()
        }
    }

    fn viewport(width: f32, height: f32) -> Constraints {
        Constraints::tight(size(width, height)).expect("valid viewport constraints")
    }

    fn sample_map() -> Heatmap {
        Heatmap::new(
            vec!["r0".to_string(), "r1".to_string()],
            vec!["c0".to_string(), "c1".to_string(), "c2".to_string()],
            vec![vec![0.0, 5.0, 10.0], vec![10.0, 5.0, 0.0]],
        )
    }

    fn key_event(key: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(key),
            code: drawen_core::KeyCode::Platform(0),
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    fn painted(map: Heatmap, width: f32, height: f32) -> (UiRuntime, DisplayList) {
        let mut runtime = UiRuntime::new(map);
        runtime
            .layout(viewport(width, height))
            .expect("heatmap layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("heatmap paint succeeds");
        (runtime, list)
    }

    /// Cell rects only: the card background is the one fill spanning the
    /// whole viewport.
    fn cell_rects(list: &DisplayList, width: f32) -> Vec<Rect> {
        list.commands()
            .iter()
            .filter_map(|command| match command {
                DisplayCommand::FillRoundedRect { rect, .. }
                    if rect.size.width() > 10.0
                        && rect.size.height() > 10.0
                        && (rect.size.width() - width).abs() > f32::EPSILON =>
                {
                    Some(*rect)
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn paints_one_rect_per_cell_plus_labels() {
        let (_, list) = painted(sample_map(), 300.0, 160.0);
        assert_eq!(cell_rects(&list, 300.0).len(), 6);
        let labels = list
            .commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::DrawText { .. }))
            .count();
        assert_eq!(labels, 5, "two rows plus three columns");
    }

    #[test]
    fn clicking_a_cell_selects_it_and_emits_changed() {
        let map = sample_map();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = map.changed().subscribe({
            let observed = Rc::clone(&observed);
            move |selection| observed.borrow_mut().push(*selection)
        });
        let selected = map.selected();
        let (mut runtime, list) = painted(map, 300.0, 160.0);
        // Click the center of the last cell, wherever the labels placed it.
        let cells = cell_rects(&list, 300.0);
        let target = cells[5];
        let position = Point::new(
            target.origin.x + target.size.width() / 2.0,
            target.origin.y + target.size.height() / 2.0,
        );
        let down = InputEvent::PointerDown(pointer(position, Some(PointerButton::Primary)));
        let up = InputEvent::PointerUp(pointer(position, Some(PointerButton::Primary)));
        assert_eq!(runtime.dispatch_event(&down), EventStatus::Handled);
        assert_eq!(runtime.dispatch_event(&up), EventStatus::Handled);
        assert_eq!(selected.get(), Some((1, 2)));
        assert_eq!(*observed.borrow(), vec![Some((1, 2))]);
    }

    #[test]
    fn arrow_keys_move_and_home_end_jump() {
        let map = sample_map();
        let selected = map.selected();
        let (mut runtime, _) = painted(map, 300.0, 160.0);
        runtime
            .focus_widget(runtime.root())
            .expect("heatmap accepts focus");
        assert_eq!(
            runtime.dispatch_event(&key_event(NamedKey::ArrowRight)),
            EventStatus::Handled
        );
        assert_eq!(selected.get(), Some((0, 1)));
        assert_eq!(
            runtime.dispatch_event(&key_event(NamedKey::ArrowDown)),
            EventStatus::Handled
        );
        assert_eq!(selected.get(), Some((1, 1)));
        assert_eq!(
            runtime.dispatch_event(&key_event(NamedKey::End)),
            EventStatus::Handled
        );
        assert_eq!(selected.get(), Some((1, 2)));
        assert_eq!(
            runtime.dispatch_event(&key_event(NamedKey::Home)),
            EventStatus::Handled
        );
        assert_eq!(selected.get(), Some((0, 0)));
        // Clamped at the edges.
        runtime.dispatch_event(&key_event(NamedKey::ArrowLeft));
        assert_eq!(selected.get(), Some((0, 0)));
    }

    #[test]
    fn handle_replaces_values_and_prunes_the_selection() {
        let map = sample_map();
        let handle = map.handle();
        let selected = map.selected();
        let (mut runtime, _) = painted(map, 300.0, 160.0);
        selected.set(Some((1, 2)));
        handle.set_data(
            vec!["only".to_string()],
            vec!["only".to_string()],
            vec![vec![1.0]],
        );
        runtime.invalidate_layout();
        runtime
            .layout(viewport(300.0, 160.0))
            .expect("heatmap relayout succeeds");
        assert_eq!(selected.get(), None);
    }

    #[test]
    fn nan_cells_paint_the_empty_color() {
        let map = Heatmap::new(
            vec!["r".to_string()],
            vec!["a".to_string(), "b".to_string()],
            vec![vec![f64::NAN, 1.0]],
        );
        let (_, list) = painted(map, 200.0, 100.0);
        let fills: Vec<Color> = list
            .commands()
            .iter()
            .filter_map(|command| match command {
                DisplayCommand::FillRoundedRect { color, rect, .. }
                    if rect.size.width() > 10.0
                        && (rect.size.width() - 200.0).abs() > f32::EPSILON =>
                {
                    Some(*color)
                }
                _ => None,
            })
            .collect();
        assert_eq!(fills.len(), 2);
        assert_ne!(fills[0], fills[1]);
        assert!(fills[0].alpha < fills[1].alpha, "the NaN cell stays faint");
    }

    #[test]
    fn explicit_range_overrides_the_auto_range() {
        let mut map = sample_map().with_range(0.0, 20.0);
        let environment = UiEnvironment::default();
        map.relayout(&environment, &DssStyle::default());
        assert_eq!(map.resolved_range, (0.0, 20.0));
        // The top value 10 now sits mid-scale, not at the high end.
        let fraction = heat_fraction(10.0, map.resolved_range.0, map.resolved_range.1);
        assert!((fraction - 0.5).abs() < 1e-6);
        let invalid = sample_map().with_range(5.0, 5.0);
        assert_eq!(invalid.range, None);
    }

    #[test]
    fn value_labels_paint_only_when_enabled_and_fitting() {
        let (_, with) = painted(sample_map().with_values(true), 300.0, 160.0);
        let labels = with
            .commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::DrawText { .. }))
            .count();
        assert_eq!(labels, 5 + 6, "axis labels plus one value per cell");
        // Tiny cells drop the value text but keep the axis labels.
        let (_, tiny) = painted(sample_map().with_values(true), 60.0, 40.0);
        let labels = tiny
            .commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::DrawText { .. }))
            .count();
        assert!(labels < 11);
    }

    #[test]
    fn bound_selection_follows_state() {
        let state = Property::new(Some((1_usize, 1_usize)));
        let map = sample_map();
        let selected = map.selected();
        let mut runtime = UiRuntime::new(map);
        let _binding = runtime.bind(&selected, &state);
        runtime
            .layout(viewport(300.0, 160.0))
            .expect("heatmap layout succeeds");
        assert_eq!(selected.get(), Some((1, 1)));
        state.set(Some((0, 2)));
        assert_eq!(selected.get(), Some((0, 2)));
    }

    #[test]
    fn flat_and_empty_ranges_stay_sane() {
        assert_eq!(heat_range([].iter()), (0.0, 1.0));
        assert_eq!(heat_range([f64::NAN].iter()), (0.0, 1.0));
        assert_eq!(heat_range([3.0, 3.0].iter()), (3.0, 3.0));
        assert_eq!(heat_fraction(3.0, 3.0, 3.0), 1.0);
        assert_eq!(heat_fraction(5.0, 0.0, 10.0), 0.5);
    }
}
