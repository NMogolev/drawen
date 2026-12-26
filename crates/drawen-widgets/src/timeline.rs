//! A vertical or horizontal timeline of events and stages with status markers.

use drawen_core::{
    Color, Constraints, InputEvent, Key, NamedKey, Point, PointerButton, Rect, Size,
};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityRole, AccessibilityState, DssStyle, EventContext, EventPhase,
    EventStatus, LayoutContext, LayoutResult, Signal, StyleTarget, UiEnvironment, Widget,
};

const MARKER_DIAMETER: f32 = 12.0;
const RAIL_THICKNESS: f32 = 2.0;
const ITEM_GAP_V: f32 = 14.0;
const ITEM_GAP_H: f32 = 20.0;
const CONTENT_GAP: f32 = 12.0;
const DEFAULT_HORIZONTAL_ITEM_WIDTH: f32 = 156.0;

/// Layout axis of a [`Timeline`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TimelineOrientation {
    /// Stacked top to bottom with a leading marker rail.
    #[default]
    Vertical,
    /// Flowing left to right with a top marker rail.
    Horizontal,
}

/// Semantic status of a [`TimelineItem`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TimelineStatus {
    /// Upcoming or not yet started.
    #[default]
    Pending,
    /// Currently in progress.
    Active,
    /// Successfully completed.
    Done,
    /// Completed or active with a warning.
    Warning,
    /// Failed or blocked.
    Danger,
}

impl TimelineStatus {
    fn color(self, theme: &dyn drawen_ui::Theme) -> Color {
        match self {
            Self::Pending => theme.muted_foreground(),
            Self::Active => theme.accent(),
            Self::Done => theme.success(),
            Self::Warning => theme.warning(),
            Self::Danger => theme.danger(),
        }
    }
}

/// One event or milestone shown inside a [`Timeline`].
///
/// Timestamps are application-formatted strings; the widget never reads the
/// platform clock.
#[derive(Clone, Debug, PartialEq)]
pub struct TimelineItem {
    /// Short heading for the event.
    pub title: String,
    /// Optional supporting detail text.
    pub description: Option<String>,
    /// Optional pre-formatted timestamp or date label.
    pub timestamp: Option<String>,
    /// Semantic status controlling the marker color.
    pub status: TimelineStatus,
}

impl TimelineItem {
    /// Creates a pending event with `title`.
    #[must_use]
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            description: None,
            timestamp: None,
            status: TimelineStatus::Pending,
        }
    }

    /// Adds a supporting description.
    #[must_use]
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Adds an application-formatted timestamp.
    #[must_use]
    pub fn with_timestamp(mut self, timestamp: impl Into<String>) -> Self {
        self.timestamp = Some(timestamp.into());
        self
    }

    /// Sets the semantic status.
    #[must_use]
    pub const fn with_status(mut self, status: TimelineStatus) -> Self {
        self.status = status;
        self
    }
}

struct ShapedItem {
    bounds: Rect,
    marker_center: Point,
    title: TextLayout,
    description: Option<TextLayout>,
    timestamp: Option<TextLayout>,
    status: TimelineStatus,
}

/// A vertical or horizontal feed of events with status markers and rails.
///
/// Unlike `Stepper` (which tracks a single wizard cursor), a timeline displays
/// an arbitrary history or roadmap where each entry carries its own status,
/// optional description, and pre-formatted timestamp. Clicking an item or
/// pressing `Enter`/`Space` emits [`Self::item_clicked`].
pub struct Timeline {
    items: Vec<TimelineItem>,
    orientation: TimelineOrientation,
    shaped: Vec<ShapedItem>,
    hovered: Option<usize>,
    cursor: usize,
    focused: bool,
    item_clicked: Signal<usize>,
    size: Size,
    label: Option<String>,
}

impl Timeline {
    /// Creates a vertical timeline over `items`.
    #[must_use]
    pub fn new(items: Vec<TimelineItem>) -> Self {
        Self {
            items,
            orientation: TimelineOrientation::Vertical,
            shaped: Vec::new(),
            hovered: None,
            cursor: 0,
            focused: false,
            item_clicked: Signal::new(),
            size: Size::ZERO,
            label: None,
        }
    }

    /// Selects vertical or horizontal orientation.
    #[must_use]
    pub const fn with_orientation(mut self, orientation: TimelineOrientation) -> Self {
        self.orientation = orientation;
        self
    }

    /// Sets an accessible label.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Replaces the displayed items. Call `UiRuntime::invalidate_layout` after
    /// mutating a mounted widget.
    pub fn set_items(&mut self, items: Vec<TimelineItem>) {
        self.items = items;
        if self.cursor >= self.items.len() {
            self.cursor = self.items.len().saturating_sub(1);
        }
    }

    /// Returns the items slice.
    #[must_use]
    pub fn items(&self) -> &[TimelineItem] {
        &self.items
    }

    /// Returns the orientation.
    #[must_use]
    pub const fn orientation(&self) -> TimelineOrientation {
        self.orientation
    }

    /// Returns a signal emitted with the index of an item the user activated.
    #[must_use]
    pub fn item_clicked(&self) -> Signal<usize> {
        self.item_clicked.clone()
    }

    fn item_at(&self, position: Point) -> Option<usize> {
        self.shaped
            .iter()
            .position(|item| item.bounds.contains(position))
    }

    fn layout_vertical(&mut self, context: &LayoutContext<'_>, constraints: Constraints) -> Size {
        let style = context.style();
        let environment = context.environment();
        let theme = environment.theme();
        let shaper = environment.text_shaper();
        let base_font = environment.font_for(&style);
        let mut small_font = base_font.clone();
        small_font.set_size(drawen_render::FontSize::Pixels(theme.font_size_sm()));

        let title_style =
            TextStyle::new_with_font(base_font, style.foreground_or(theme.foreground()));
        let desc_style = TextStyle::new_with_font(small_font.clone(), theme.muted_foreground());
        let time_style = TextStyle::new_with_font(small_font, theme.muted_foreground());

        let width = if constraints.max().width().is_finite() {
            constraints.max().width()
        } else {
            360.0
        };
        let text_x = MARKER_DIAMETER + CONTENT_GAP;
        let max_text_w = (width - text_x).max(1.0);

        self.shaped.clear();
        let mut y = 0.0_f32;
        for item in &self.items {
            let title = shaper.layout(&item.title, &title_style, Some(max_text_w));
            let timestamp = item
                .timestamp
                .as_deref()
                .map(|ts| shaper.layout(ts, &time_style, Some(max_text_w)));
            let description = item
                .description
                .as_deref()
                .map(|desc| shaper.layout(desc, &desc_style, Some(max_text_w)));

            let mut item_h = title.size().height();
            if let Some(desc) = &description {
                item_h += 2.0 + desc.size().height();
            }
            if let Some(ts) = &timestamp {
                item_h += 2.0 + ts.size().height();
            }
            item_h = item_h.max(MARKER_DIAMETER);
            let marker_center = Point::new(MARKER_DIAMETER / 2.0, y + title.size().height() / 2.0);
            self.shaped.push(ShapedItem {
                bounds: Rect::new(Point::new(0.0, y), size(width, item_h)),
                marker_center,
                title,
                description,
                timestamp,
                status: item.status,
            });
            y += item_h + ITEM_GAP_V;
        }
        let total_h = (y - ITEM_GAP_V).max(0.0);
        constraints.constrain(size(width, total_h))
    }

    #[allow(clippy::cast_precision_loss)]
    fn layout_horizontal(&mut self, context: &LayoutContext<'_>, constraints: Constraints) -> Size {
        let style = context.style();
        let environment = context.environment();
        let theme = environment.theme();
        let shaper = environment.text_shaper();
        let base_font = environment.font_for(&style);
        let mut small_font = base_font.clone();
        small_font.set_size(drawen_render::FontSize::Pixels(theme.font_size_sm()));

        let title_style =
            TextStyle::new_with_font(base_font, style.foreground_or(theme.foreground()));
        let desc_style = TextStyle::new_with_font(small_font.clone(), theme.muted_foreground());
        let time_style = TextStyle::new_with_font(small_font, theme.muted_foreground());

        let count = self.items.len();
        let item_w = if constraints.max().width().is_finite() {
            ((constraints.max().width() - ITEM_GAP_H * (count.saturating_sub(1) as f32))
                / count as f32)
                .max(80.0)
        } else {
            DEFAULT_HORIZONTAL_ITEM_WIDTH
        };

        self.shaped.clear();
        let mut x = 0.0_f32;
        let mut max_h = 0.0_f32;
        for item in &self.items {
            let title = shaper.layout(&item.title, &title_style, Some(item_w));
            let timestamp = item
                .timestamp
                .as_deref()
                .map(|ts| shaper.layout(ts, &time_style, Some(item_w)));
            let description = item
                .description
                .as_deref()
                .map(|desc| shaper.layout(desc, &desc_style, Some(item_w)));

            let mut text_h = title.size().height();
            if let Some(desc) = &description {
                text_h += 2.0 + desc.size().height();
            }
            if let Some(ts) = &timestamp {
                text_h += 2.0 + ts.size().height();
            }
            let total_item_h = MARKER_DIAMETER + CONTENT_GAP + text_h;
            max_h = max_h.max(total_item_h);
            self.shaped.push(ShapedItem {
                bounds: Rect::new(Point::new(x, 0.0), size(item_w, total_item_h)),
                marker_center: Point::new(x + MARKER_DIAMETER / 2.0, MARKER_DIAMETER / 2.0),
                title,
                description,
                timestamp,
                status: item.status,
            });
            x += item_w + ITEM_GAP_H;
        }
        let total_w = (x - ITEM_GAP_H).max(0.0);
        constraints.constrain(size(total_w, max_h))
    }
}

impl Default for Timeline {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl Widget for Timeline {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("timeline")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        if self.items.is_empty() {
            self.shaped.clear();
            self.size = constraints.constrain(Size::ZERO);
            return LayoutResult::new(self.size);
        }
        self.size = match self.orientation {
            TimelineOrientation::Vertical => self.layout_vertical(context, constraints),
            TimelineOrientation::Horizontal => self.layout_horizontal(context, constraints),
        };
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
        if self.shaped.is_empty() {
            return;
        }
        let theme = environment.theme();
        let accent = style.accent_or(theme.accent());
        let rail_color = theme.border();
        let radius = style.corner_radius_or(theme.corner_radius());
        if let Some(background) = style.background
            && !crate::glass::try_paint_glass_panel(context, bounds, radius, background, theme)
        {
            context.fill_rounded_rect(bounds, radius, background);
        }
        let ox = bounds.origin.x;
        let oy = bounds.origin.y;

        // Connecting rails between adjacent markers.
        for pair in self.shaped.windows(2) {
            let a = pair[0].marker_center;
            let b = pair[1].marker_center;
            let rail = match self.orientation {
                TimelineOrientation::Vertical => Rect::new(
                    Point::new(
                        ox + a.x - RAIL_THICKNESS / 2.0,
                        oy + a.y + MARKER_DIAMETER / 2.0,
                    ),
                    size(RAIL_THICKNESS, (b.y - a.y - MARKER_DIAMETER).max(0.0)),
                ),
                TimelineOrientation::Horizontal => Rect::new(
                    Point::new(
                        ox + a.x + MARKER_DIAMETER / 2.0,
                        oy + a.y - RAIL_THICKNESS / 2.0,
                    ),
                    size((b.x - a.x - MARKER_DIAMETER).max(0.0), RAIL_THICKNESS),
                ),
            };
            context.fill_rect(rail, rail_color);
        }

        let r = MARKER_DIAMETER / 2.0;
        for (index, item) in self.shaped.iter().enumerate() {
            let is_hovered = self.hovered == Some(index);
            let is_cursor = self.focused && index == self.cursor;
            if is_hovered || is_cursor {
                let highlight = Rect::new(
                    Point::new(ox + item.bounds.origin.x, oy + item.bounds.origin.y),
                    item.bounds.size,
                );
                let highlight_bg = if is_cursor {
                    accent.with_alpha(0.10)
                } else {
                    theme.overlay(0.04)
                };
                if !crate::glass::try_paint_glass_control(
                    context,
                    highlight,
                    theme.corner_radius_sm(),
                    highlight_bg,
                    theme,
                ) {
                    context.fill_rounded_rect(highlight, theme.corner_radius_sm(), highlight_bg);
                }
            }

            let color = item.status.color(theme);
            let marker = Rect::new(
                Point::new(ox + item.marker_center.x - r, oy + item.marker_center.y - r),
                size(MARKER_DIAMETER, MARKER_DIAMETER),
            );
            if item.status == TimelineStatus::Pending {
                context.fill_rounded_rect(marker, r, theme.surface());
                context.stroke_rounded_rect(marker, r, 1.5, color);
            } else {
                if item.status == TimelineStatus::Active {
                    let halo = Rect::new(
                        Point::new(marker.origin.x - 3.0, marker.origin.y - 3.0),
                        size(MARKER_DIAMETER + 6.0, MARKER_DIAMETER + 6.0),
                    );
                    context.fill_rounded_rect(halo, r + 3.0, color.with_alpha(0.20));
                }
                context.fill_rounded_rect(marker, r, color);
            }

            let (tx, mut ty) = match self.orientation {
                TimelineOrientation::Vertical => (
                    ox + MARKER_DIAMETER + CONTENT_GAP,
                    oy + item.bounds.origin.y,
                ),
                TimelineOrientation::Horizontal => (
                    ox + item.bounds.origin.x,
                    oy + MARKER_DIAMETER + CONTENT_GAP,
                ),
            };
            context.draw_text(item.title.clone(), Point::new(tx, ty));
            ty += item.title.size().height() + 2.0;
            if let Some(desc) = &item.description {
                context.draw_text(desc.clone(), Point::new(tx, ty));
                ty += desc.size().height() + 2.0;
            }
            if let Some(ts) = &item.timestamp {
                context.draw_text(ts.clone(), Point::new(tx, ty));
            }
        }
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerMove(pointer) => {
                let next = self.item_at(pointer.position);
                if self.hovered != next {
                    self.hovered = next;
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::PointerLeave(_) => {
                if self.hovered.take().is_some() {
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                if let Some(index) = self.item_at(pointer.position) {
                    context.request_focus();
                    self.cursor = index;
                    self.item_clicked.emit(&index);
                    context.request_redraw();
                    return EventStatus::Handled;
                }
                EventStatus::Ignored
            }
            InputEvent::KeyDown(key) => {
                let count = self.shaped.len();
                if count == 0 {
                    return EventStatus::Ignored;
                }
                match key.key {
                    Key::Named(NamedKey::ArrowDown | NamedKey::ArrowRight) => {
                        self.cursor = (self.cursor + 1) % count;
                        context.request_redraw();
                        EventStatus::Handled
                    }
                    Key::Named(NamedKey::ArrowUp | NamedKey::ArrowLeft) => {
                        self.cursor = (self.cursor + count - 1) % count;
                        context.request_redraw();
                        EventStatus::Handled
                    }
                    Key::Named(NamedKey::Enter | NamedKey::Space) => {
                        self.item_clicked.emit(&self.cursor);
                        EventStatus::Handled
                    }
                    _ => EventStatus::Ignored,
                }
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
        !self.items.is_empty()
    }

    fn accessibility(&self) -> Accessibility {
        let accessibility = Accessibility::new(AccessibilityRole::List)
            .with_value(format!("{} events", self.items.len()))
            .with_states(AccessibilityState::FOCUSABLE);
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility.with_label("Timeline"),
        }
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0)).expect("timeline sizes are non-negative and finite")
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use drawen_core::{Modifiers, PointerButtons, PointerEvent, PointerId};
    use drawen_ui::UiRuntime;

    use super::*;

    #[test]
    fn vertical_timeline_lays_out_and_emits_item_clicked() {
        let timeline = Timeline::new(vec![
            TimelineItem::new("Build")
                .with_description("Compiled cleanly")
                .with_timestamp("12:00")
                .with_status(TimelineStatus::Done),
            TimelineItem::new("Deploy").with_status(TimelineStatus::Active),
            TimelineItem::new("Verify").with_status(TimelineStatus::Pending),
        ]);
        let clicked = Rc::new(RefCell::new(Vec::new()));
        let _sub = timeline.item_clicked().subscribe({
            let clicked = Rc::clone(&clicked);
            move |idx| clicked.borrow_mut().push(*idx)
        });
        let mut runtime = UiRuntime::new(timeline);
        runtime
            .layout(Constraints::loose(size(320.0, 400.0)))
            .expect("layout succeeds");
        let down = InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(40.0, 6.0),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            pointer_type: drawen_core::PointerType::Mouse,
            pressure: 0.0,
            click_count: 1,
        });
        assert_eq!(runtime.dispatch_event(&down), EventStatus::Handled);
        assert_eq!(*clicked.borrow(), vec![0]);
    }

    #[test]
    fn horizontal_timeline_positions_markers_side_by_side() {
        let timeline = Timeline::new(vec![
            TimelineItem::new("Plan").with_status(TimelineStatus::Done),
            TimelineItem::new("Ship").with_status(TimelineStatus::Active),
        ])
        .with_orientation(TimelineOrientation::Horizontal);
        let mut runtime = UiRuntime::new(timeline);
        runtime
            .layout(Constraints::loose(size(400.0, 120.0)))
            .expect("layout succeeds");
        let widget = runtime.widget_as::<Timeline>(runtime.root()).unwrap();
        assert!(widget.shaped[1].bounds.origin.x > widget.shaped[0].bounds.origin.x);
    }
}
