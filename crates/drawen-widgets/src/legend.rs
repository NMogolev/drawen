//! A reusable chart legend: color swatches with labels and optional selection.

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

use crate::plot::default_series_color;

/// Side of the square color swatch.
const SWATCH: f32 = 12.0;
/// Gap between a swatch and its label.
const SWATCH_GAP: f32 = 6.0;
/// Horizontal gap between items on one row.
const ITEM_GAP: f32 = 16.0;
/// Vertical gap between rows (horizontal legend) or items (vertical legend).
const ROW_GAP: f32 = 6.0;

/// One legend entry: a label and an optional explicit color.
///
/// Without an explicit color the entry takes the default series palette color
/// for its index, so a legend placed next to a [`crate::Plot`],
/// [`crate::BarChart`], or [`crate::PieChart`] matches the chart's own colors.
pub struct LegendItem {
    label: String,
    color: Option<Color>,
}

impl LegendItem {
    /// Creates an entry named `label` using the default palette color.
    #[must_use]
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            color: None,
        }
    }

    /// Returns this entry with an explicit swatch color.
    #[must_use]
    pub const fn with_color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }

    /// Returns the entry label.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Returns the explicit swatch color, when set.
    #[must_use]
    pub const fn color(&self) -> Option<Color> {
        self.color
    }
}

/// Items shared between a [`Legend`] and its [`LegendHandle`].
struct LegendData {
    items: Vec<LegendItem>,
    revision: u64,
}

/// A UI-thread handle for replacing the items of a retained [`Legend`].
///
/// Write through the handle and call `UiRuntime::invalidate_layout` once per
/// batch, exactly like [`crate::BarChartHandle`]. A selection beyond the new
/// item count resolves to `None` on the next layout.
#[derive(Clone)]
pub struct LegendHandle {
    data: Rc<RefCell<LegendData>>,
}

impl LegendHandle {
    /// Replaces every legend entry.
    pub fn set_items(&self, items: Vec<LegendItem>) {
        let mut data = self.data.borrow_mut();
        data.items = items;
        data.revision += 1;
    }
}

/// A reusable legend for any chart: a swatch and label per series or slice.
///
/// Entries flow left-to-right and wrap within the offered width, or stack in
/// one column with [`Self::with_vertical`]. Clicking an entry selects it,
/// arrow keys move the selection, and `Home`/`End` jump to the ends. The
/// selection is a [`Property<Option<usize>>`]: bind application state with
/// `runtime.bind(&legend.selected(), &state.series)` and mirror it onto a
/// chart's own selection property. [`Self::changed`] fires only on user
/// interaction. The legend is a companion widget, not a chart child: place it
/// next to the chart in a `Row`, `Column`, or `Grid`.
pub struct Legend {
    data: Rc<RefCell<LegendData>>,
    selected: Property<Option<usize>>,
    changed: Signal<Option<usize>>,
    vertical: bool,
    label: Option<String>,
    cursor: Option<usize>,
    hovered: Option<usize>,
    pressed: Option<(PointerId, usize)>,
    focused: bool,
    size: Size,
    /// Item boxes (swatch plus label) in local coordinates.
    items: Vec<Rect>,
    labels: Vec<TextLayout>,
    colors: Vec<Color>,
}

impl Legend {
    /// Creates a horizontal legend over `items`.
    #[must_use]
    pub fn new(items: Vec<LegendItem>) -> Self {
        Self {
            data: Rc::new(RefCell::new(LegendData { items, revision: 0 })),
            selected: Property::new(None),
            changed: Signal::new(),
            vertical: false,
            label: None,
            cursor: None,
            hovered: None,
            pressed: None,
            focused: false,
            size: Size::ZERO,
            items: Vec::new(),
            labels: Vec::new(),
            colors: Vec::new(),
        }
    }

    /// Returns this legend stacking entries in one column.
    #[must_use]
    pub const fn with_vertical(mut self, vertical: bool) -> Self {
        self.vertical = vertical;
        self
    }

    /// Returns this legend with an accessible name.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns the selection property shared with this legend.
    ///
    /// Every write fires the property's `changed` signal; [`Self::changed`]
    /// fires only on user interaction. A selection beyond the item count
    /// resolves to `None` on the next layout.
    pub fn selected(&self) -> Property<Option<usize>> {
        self.selected.clone()
    }

    /// Returns a signal emitted when the user selects an entry.
    #[must_use]
    pub fn changed(&self) -> Signal<Option<usize>> {
        self.changed.clone()
    }

    /// Returns a handle for replacing items on the retained widget.
    #[must_use]
    pub fn handle(&self) -> LegendHandle {
        LegendHandle {
            data: Rc::clone(&self.data),
        }
    }

    /// Replaces every entry. Invalidate layout afterwards when the widget is
    /// retained by a runtime.
    pub fn set_items(&mut self, items: Vec<LegendItem>) {
        self.handle().set_items(items);
    }

    /// Selects an entry without emitting the user-only [`Self::changed`].
    /// `None` clears the selection; an out-of-range index resolves to `None`
    /// on the next layout.
    pub fn set_selected(&mut self, index: Option<usize>) {
        self.selected.set(index);
        self.cursor = index;
    }

    fn item_count(&self) -> usize {
        self.data.borrow().items.len()
    }

    fn item_at(&self, position: Point) -> Option<usize> {
        self.items
            .iter()
            .position(|rect| !rect.is_empty() && rect.contains(position))
    }

    fn select(&mut self, index: usize, context: &mut EventContext<'_>) {
        self.cursor = Some(index);
        if self.selected.set(Some(index)) {
            self.changed.emit(&Some(index));
        }
        context.request_redraw();
    }

    fn relayout(&mut self, environment: &UiEnvironment, style: &DssStyle) {
        let theme = environment.theme();
        let font = environment.font_for(style);
        let foreground = style.foreground_or(theme.foreground());
        let text_style = TextStyle::new_with_font(font, foreground);

        // Prune stale selections before borrowing the data: the property's
        // changed signal may read the items through a handle.
        let count = self.data.borrow().items.len();
        if self.selected.get().is_some_and(|index| index >= count) {
            self.selected.set(None);
        }
        if self.cursor.is_some_and(|index| index >= count) {
            self.cursor = None;
        }
        if self.hovered.is_some_and(|index| index >= count) {
            self.hovered = None;
        }

        let data = self.data.borrow();
        self.labels = data
            .items
            .iter()
            .map(|item| {
                environment
                    .text_shaper()
                    .layout(item.label(), &text_style, None)
            })
            .collect();
        self.colors = data
            .items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                item.color
                    .unwrap_or_else(|| default_series_color(theme.accent(), index))
            })
            .collect();
    }
}

impl Default for Legend {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl Widget for Legend {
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
        StyleTarget::new("legend")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        self.relayout(context.environment(), &style);
        let max = constraints.max();
        let wrap_width = if max.width().is_finite() {
            max.width()
        } else {
            f32::INFINITY
        };

        self.items.clear();
        let mut x = 0.0_f32;
        let mut y = 0.0_f32;
        let mut row_height = 0.0_f32;
        let mut widest = 0.0_f32;
        for label in &self.labels {
            let width = SWATCH + SWATCH_GAP + label.size().width();
            let height = SWATCH.max(label.size().height());
            if self.vertical {
                self.items
                    .push(Rect::new(Point::new(0.0, y), size(width, height)));
                y += height + ROW_GAP;
                widest = widest.max(width);
            } else {
                if x > 0.0 && x + width > wrap_width {
                    x = 0.0;
                    y += row_height + ROW_GAP;
                    row_height = 0.0;
                }
                self.items
                    .push(Rect::new(Point::new(x, y), size(width, height)));
                x += width + ITEM_GAP;
                widest = widest.max(x - ITEM_GAP);
                row_height = row_height.max(height);
            }
        }
        let content_width = widest;
        let content_height = if self.vertical {
            (y - ROW_GAP).max(0.0)
        } else if self.items.is_empty() {
            0.0
        } else {
            y + row_height
        };
        self.size = constraints.constrain(size(content_width, content_height));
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
        let accent = style.accent_or(theme.accent());
        let radius = style.corner_radius_or(theme.corner_radius());
        if let Some(background) = style.background
            && !crate::glass::try_paint_glass_panel(context, bounds, radius, background, theme)
        {
            context.fill_rounded_rect(bounds, radius, background);
        }
        let selected = self.selected.get();
        for (index, rect) in self.items.iter().enumerate() {
            let rect = Rect::new(
                Point::new(
                    bounds.origin.x + rect.origin.x,
                    bounds.origin.y + rect.origin.y,
                ),
                rect.size,
            );
            let mut color = self.colors[index];
            if self.hovered == Some(index) {
                color = color.lighten(0.12);
            }
            let swatch = Rect::new(
                Point::new(
                    rect.origin.x,
                    rect.origin.y + (rect.size.height() - SWATCH) / 2.0,
                ),
                size(SWATCH, SWATCH),
            );
            context.fill_rounded_rect(swatch, 2.0, color);
            if let Some(label) = self.labels.get(index) {
                context.draw_text(
                    label.clone(),
                    Point::new(
                        rect.origin.x + SWATCH + SWATCH_GAP,
                        rect.origin.y + (rect.size.height() - label.size().height()) / 2.0,
                    ),
                );
            }
            if selected == Some(index) {
                let outline = inflate(rect, 3.0);
                context.stroke_rounded_rect(outline, 4.0, 1.5, accent);
            } else if self.focused && self.cursor == Some(index) {
                let outline = inflate(rect, 3.0);
                context.stroke_rounded_rect(outline, 4.0, 1.0, accent.with_alpha(0.6));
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
                    .item_at(pointer.position)
                    .map(|index| (pointer.pointer_id, index));
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerMove(pointer) => {
                let hovered = self.item_at(pointer.position);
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
                let Some((id, index)) = self.pressed.take() else {
                    return EventStatus::Ignored;
                };
                context.release_pointer(pointer.pointer_id);
                if id == pointer.pointer_id && self.item_at(pointer.position) == Some(index) {
                    self.select(index, context);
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
            .and_then(|index| {
                self.data
                    .borrow()
                    .items
                    .get(index)
                    .map(|item| item.label().to_string())
            })
            .unwrap_or_default();
        let accessibility = Accessibility::new(AccessibilityRole::ListBox)
            .with_value(value)
            .with_states(AccessibilityState::FOCUSABLE);
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility,
        }
    }
}

impl Legend {
    fn handle_key(
        &mut self,
        key: &drawen_core::KeyEvent,
        context: &mut EventContext<'_>,
    ) -> EventStatus {
        let count = self.item_count();
        if count == 0 {
            return EventStatus::Ignored;
        }
        let current = self.cursor.or(self.selected.get()).unwrap_or(0);
        match key.key {
            Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowUp) => {
                self.select(current.saturating_sub(1), context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowRight | NamedKey::ArrowDown) => {
                self.select((current + 1).min(count - 1), context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::Home) => {
                self.select(0, context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::End) => {
                self.select(count - 1, context);
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }
}

fn inflate(rect: Rect, amount: f32) -> Rect {
    Rect::new(
        Point::new(rect.origin.x - amount, rect.origin.y - amount),
        size(
            rect.size.width() + amount * 2.0,
            rect.size.height() + amount * 2.0,
        ),
    )
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0)).expect("legend sizes are non-negative and finite")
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

    fn sample_legend() -> Legend {
        Legend::new(vec![
            LegendItem::new("Alpha"),
            LegendItem::new("Beta"),
            LegendItem::new("Gamma"),
        ])
    }

    fn key_event(key: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(key),
            code: drawen_core::KeyCode::Platform(0),
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    #[test]
    fn paints_a_swatch_and_label_per_item() {
        let mut runtime = UiRuntime::new(sample_legend());
        runtime
            .layout(viewport(400.0, 40.0))
            .expect("legend layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("legend paint succeeds");
        let swatches = list
            .commands()
            .iter()
            .filter(|command| {
                matches!(command, DisplayCommand::FillRoundedRect { rect, .. } if (rect.size.width() - SWATCH).abs() < f32::EPSILON)
            })
            .count();
        let labels = list
            .commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::DrawText { .. }))
            .count();
        assert_eq!(swatches, 3);
        assert_eq!(labels, 3);
    }

    #[test]
    fn clicking_an_item_selects_it_and_emits_changed() {
        let legend = sample_legend();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = legend.changed().subscribe({
            let observed = Rc::clone(&observed);
            move |selection| observed.borrow_mut().push(*selection)
        });
        let selected = legend.selected();
        let mut runtime = UiRuntime::new(legend);
        runtime
            .layout(viewport(400.0, 40.0))
            .expect("legend layout succeeds");
        // Click the second swatch wherever the shaped labels placed it.
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("legend paint succeeds");
        let swatches: Vec<Rect> = list
            .commands()
            .iter()
            .filter_map(|command| match command {
                DisplayCommand::FillRoundedRect { rect, .. }
                    if (rect.size.width() - SWATCH).abs() < f32::EPSILON =>
                {
                    Some(*rect)
                }
                _ => None,
            })
            .collect();
        let target = swatches[1];
        let position = Point::new(target.origin.x + 2.0, target.origin.y + 2.0);
        let down = InputEvent::PointerDown(pointer(position, Some(PointerButton::Primary)));
        let up = InputEvent::PointerUp(pointer(position, Some(PointerButton::Primary)));
        assert_eq!(runtime.dispatch_event(&down), EventStatus::Handled);
        assert_eq!(runtime.dispatch_event(&up), EventStatus::Handled);
        assert_eq!(selected.get(), Some(1));
        assert_eq!(*observed.borrow(), vec![Some(1)]);
    }

    #[test]
    fn arrow_keys_move_the_selection() {
        let legend = sample_legend();
        let selected = legend.selected();
        let mut runtime = UiRuntime::new(legend);
        runtime
            .layout(viewport(400.0, 40.0))
            .expect("legend layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("legend accepts focus");
        assert_eq!(
            runtime.dispatch_event(&key_event(NamedKey::ArrowRight)),
            EventStatus::Handled
        );
        assert_eq!(selected.get(), Some(1));
        assert_eq!(
            runtime.dispatch_event(&key_event(NamedKey::End)),
            EventStatus::Handled
        );
        assert_eq!(selected.get(), Some(2));
        assert_eq!(
            runtime.dispatch_event(&key_event(NamedKey::Home)),
            EventStatus::Handled
        );
        assert_eq!(selected.get(), Some(0));
    }

    #[test]
    fn handle_replaces_items_and_prunes_the_selection() {
        let legend = sample_legend();
        let handle = legend.handle();
        let selected = legend.selected();
        let mut runtime = UiRuntime::new(legend);
        runtime
            .layout(viewport(400.0, 40.0))
            .expect("legend layout succeeds");
        selected.set(Some(2));
        handle.set_items(vec![LegendItem::new("Only")]);
        runtime.invalidate_layout();
        runtime
            .layout(viewport(400.0, 40.0))
            .expect("legend relayout succeeds");
        assert_eq!(selected.get(), None);
    }

    #[test]
    fn vertical_stacks_items_in_one_column() {
        let mut runtime = UiRuntime::new(sample_legend().with_vertical(true));
        runtime
            .layout(viewport(400.0, 200.0))
            .expect("legend layout succeeds");
        // Item boxes share x=0 and grow downward.
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("legend paint succeeds");
        let swatch_rows: Vec<f32> = list
            .commands()
            .iter()
            .filter_map(|command| match command {
                DisplayCommand::FillRoundedRect { rect, .. }
                    if (rect.size.width() - SWATCH).abs() < f32::EPSILON =>
                {
                    Some(rect.origin.y)
                }
                _ => None,
            })
            .collect();
        assert_eq!(swatch_rows.len(), 3);
        assert!(swatch_rows[0] < swatch_rows[1] && swatch_rows[1] < swatch_rows[2]);
    }

    #[test]
    fn horizontal_wraps_within_the_offered_width() {
        let mut runtime = UiRuntime::new(sample_legend());
        let result = runtime
            .layout(Constraints::loose(size(90.0, 200.0)))
            .expect("legend layout succeeds");
        // Three items cannot share one 90px row, so the legend grows taller.
        assert!(result.size().height() > SWATCH * 2.0);
        assert!(result.size().width() <= 90.0);
    }

    #[test]
    fn bound_selection_follows_state() {
        let state = Property::new(Some(1_usize));
        let legend = sample_legend();
        let selected = legend.selected();
        let mut runtime = UiRuntime::new(legend);
        let _binding = runtime.bind(&selected, &state);
        runtime
            .layout(viewport(400.0, 40.0))
            .expect("legend layout succeeds");
        assert_eq!(selected.get(), Some(1));
        state.set(Some(0));
        assert_eq!(selected.get(), Some(0));
    }

    #[test]
    fn default_colors_follow_the_series_palette() {
        let mut legend = sample_legend();
        let environment = UiEnvironment::default();
        legend.relayout(&environment, &DssStyle::default());
        assert_eq!(legend.colors[0], environment.theme().accent());
        assert_eq!(
            legend.colors[1],
            default_series_color(environment.theme().accent(), 1)
        );
        let explicit = LegendItem::new("X").with_color(Color::rgb(1.0, 0.0, 0.0));
        assert_eq!(explicit.color(), Some(Color::rgb(1.0, 0.0, 0.0)));
    }
}
