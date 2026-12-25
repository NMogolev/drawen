//! A miniature overview navigation map with a draggable viewport lens for
//! `CodeView`, `DiffView`, `ScrollView`, or `Canvas`.

use drawen_core::{
    Color, Constraints, InputEvent, Point, PointerButton, PointerId, Rect, Size, WheelDelta,
};
use drawen_render::PaintContext;
use drawen_ui::{
    Accessibility, AccessibilityRole, AccessibilityState, DssStyle, EventContext, EventPhase,
    EventStatus, LayoutContext, LayoutResult, Property, PropertyRegistration, Signal, StyleTarget,
    UiEnvironment, Widget,
};

const DEFAULT_WIDTH: f32 = 84.0;
const DEFAULT_HEIGHT: f32 = 280.0;
const MIN_LENS_HEIGHT: f32 = 16.0;

/// One colored marker band drawn across a [`MiniMap`] (for example search hits,
/// diff hunks, or diagnostics).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MiniMapBand {
    /// Normalized start position in `0.0..=1.0`.
    pub start: f32,
    /// Normalized end position in `0.0..=1.0`.
    pub end: f32,
    /// Highlight color of the band.
    pub color: Color,
}

impl MiniMapBand {
    /// Creates a marker band clamped to `0.0..=1.0`.
    #[must_use]
    pub fn new(start: f32, end: f32, color: Color) -> Self {
        let a = normalize_unit(start);
        let b = normalize_unit(end);
        Self {
            start: a.min(b),
            end: a.max(b),
            color,
        }
    }
}

/// A compact vertical overview map with a draggable viewport lens.
///
/// Bind [`Self::viewport_start`] and [`Self::viewport_size`] (both normalized
/// in `0.0..=1.0`) to reflect the host scroll view, and subscribe to
/// [`Self::scrolled`] to apply user clicks, lens drags, and wheel scrolls back
/// to the host.
pub struct MiniMap {
    viewport_start: Property<f32>,
    viewport_size: Property<f32>,
    line_lengths: Vec<f32>,
    bands: Vec<MiniMapBand>,
    scrolled: Signal<f32>,
    dragging: Option<(PointerId, f32)>,
    hovered: bool,
    size: Size,
    label: Option<String>,
}

impl MiniMap {
    /// Creates a minimap showing a full-height viewport at the top.
    #[must_use]
    pub fn new() -> Self {
        Self {
            viewport_start: Property::normalized(0.0, normalize_unit),
            viewport_size: Property::normalized(0.25, normalize_viewport_size),
            line_lengths: Vec::new(),
            bands: Vec::new(),
            scrolled: Signal::new(),
            dragging: None,
            hovered: false,
            size: Size::ZERO,
            label: None,
        }
    }

    /// Sets the initial normalized viewport start (`0.0..=1.0`).
    #[must_use]
    pub fn with_viewport_start(self, start: f32) -> Self {
        self.viewport_start.set(start);
        self
    }

    /// Sets the initial normalized viewport size (`0.0..=1.0`).
    #[must_use]
    pub fn with_viewport_size(self, size: f32) -> Self {
        self.viewport_size.set(size);
        self
    }

    /// Sets normalized horizontal line densities (`0.0..=1.0`) painted as miniature code strips.
    #[must_use]
    pub fn with_line_lengths(mut self, lengths: Vec<f32>) -> Self {
        self.line_lengths = lengths.into_iter().map(normalize_unit).collect();
        self
    }

    /// Computes normalized line densities from plain text `source` (assuming `max_cols` width).
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn with_text_preview(mut self, source: &str, max_cols: usize) -> Self {
        let denom = max_cols.max(1) as f32;
        self.line_lengths = source
            .lines()
            .map(|line| (line.chars().count() as f32 / denom).clamp(0.0, 1.0))
            .collect();
        self
    }

    /// Sets colored overview bands (diff hunks, errors, search matches).
    #[must_use]
    pub fn with_bands(mut self, bands: Vec<MiniMapBand>) -> Self {
        self.bands = bands;
        self
    }

    /// Sets an accessible label.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Replaces the line density preview. Call `UiRuntime::invalidate_paint`.
    pub fn set_line_lengths(&mut self, lengths: Vec<f32>) {
        self.line_lengths = lengths.into_iter().map(normalize_unit).collect();
    }

    /// Replaces the colored overview bands. Call `UiRuntime::invalidate_paint`.
    pub fn set_bands(&mut self, bands: Vec<MiniMapBand>) {
        self.bands = bands;
    }

    /// Returns the shared normalized viewport start property (`0.0..=1.0`).
    pub fn viewport_start(&self) -> Property<f32> {
        self.viewport_start.clone()
    }

    /// Returns the shared normalized viewport size property (`0.0..=1.0`).
    pub fn viewport_size(&self) -> Property<f32> {
        self.viewport_size.clone()
    }

    /// Returns a signal emitted with the new normalized `viewport_start` on user navigation.
    #[must_use]
    pub fn scrolled(&self) -> Signal<f32> {
        self.scrolled.clone()
    }

    fn max_start(&self) -> f32 {
        (1.0 - self.viewport_size.get()).max(0.0)
    }

    fn lens_rect(&self, origin: Point) -> Rect {
        let h = self.size.height();
        let vs = self.viewport_size.get();
        let lens_h = (vs * h).max(MIN_LENS_HEIGHT).min(h);
        let max_s = self.max_start();
        let frac = if max_s > f32::EPSILON {
            (self.viewport_start.get() / max_s).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let y = origin.y + frac * (h - lens_h);
        Rect::new(Point::new(origin.x, y), size(self.size.width(), lens_h))
    }

    fn scroll_user(&mut self, next: f32, context: &mut EventContext<'_>) {
        let clamped = normalize_unit(next).min(self.max_start());
        if self.viewport_start.set(clamped) {
            self.scrolled.emit(&clamped);
        }
        context.request_redraw();
    }
}

impl Default for MiniMap {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for MiniMap {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.paint(&self.viewport_start);
        properties.paint(&self.viewport_size);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("minimap")
    }

    fn layout(
        &mut self,
        _context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width().min(DEFAULT_WIDTH)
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

    #[allow(clippy::cast_precision_loss)]
    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        let theme = environment.theme();
        let accent = style.accent_or(theme.accent());
        let radius = style.corner_radius_or(theme.corner_radius_sm());
        let bg = style.background.unwrap_or_else(|| theme.surface());
        if !crate::glass::try_paint_glass_panel(context, bounds, radius, bg, theme) {
            context.fill_rounded_rect(bounds, radius, bg);
        }
        context.stroke_rounded_rect(
            bounds,
            crate::glass::glass_corners(radius, theme),
            1.0,
            theme.border(),
        );

        let w = bounds.size.width();
        let h = bounds.size.height();

        // Miniature line density bars.
        let count = self.line_lengths.len();
        if count > 0 {
            let pad = 6.0;
            let inner_w = (w - 2.0 * pad).max(1.0);
            let step = (h / count as f32).min(3.0);
            let bar_h = (step * 0.6).clamp(1.0, 2.0);
            let bar_color = theme.muted_foreground().with_alpha(0.35);
            let stride = (count / 240).max(1);
            for index in (0..count).step_by(stride) {
                let len = self.line_lengths[index];
                if len <= 0.01 {
                    continue;
                }
                let y = bounds.origin.y + (index as f32 / count as f32) * h;
                context.fill_rect(
                    Rect::new(
                        Point::new(bounds.origin.x + pad, y),
                        size(len * inner_w, bar_h),
                    ),
                    bar_color,
                );
            }
        }

        // Colored marker bands.
        for band in &self.bands {
            let y = bounds.origin.y + band.start * h;
            let bh = ((band.end - band.start) * h).max(2.0);
            context.fill_rect(
                Rect::new(
                    Point::new(bounds.origin.x + 2.0, y),
                    size((w - 4.0).max(0.0), bh),
                ),
                band.color.with_alpha(0.45),
            );
        }

        // Viewport lens.
        let lens = self.lens_rect(bounds.origin);
        let lens_alpha = if self.dragging.is_some() {
            0.22
        } else if self.hovered {
            0.16
        } else {
            0.11
        };
        context.fill_rounded_rect(lens, 2.0, accent.with_alpha(lens_alpha));
        context.stroke_rounded_rect(lens, 2.0, 1.0, accent.with_alpha(0.55));
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerEnter(_) => {
                self.hovered = true;
                context.request_redraw();
                EventStatus::Ignored
            }
            InputEvent::PointerLeave(_) => {
                self.hovered = false;
                context.request_redraw();
                EventStatus::Ignored
            }
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                let lens = self.lens_rect(Point::ZERO);
                if lens.contains(pointer.position) {
                    let grab = pointer.position.y - lens.origin.y;
                    self.dragging = Some((pointer.pointer_id, grab));
                } else {
                    let grab = lens.size.height() / 2.0;
                    self.dragging = Some((pointer.pointer_id, grab));
                    let travel = (self.size.height() - lens.size.height()).max(1.0);
                    let frac = ((pointer.position.y - grab) / travel).clamp(0.0, 1.0);
                    self.scroll_user(frac * self.max_start(), context);
                }
                context.capture_pointer(pointer.pointer_id);
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerMove(pointer) => {
                let Some((id, grab)) = self.dragging else {
                    return EventStatus::Ignored;
                };
                if id != pointer.pointer_id {
                    return EventStatus::Ignored;
                }
                let lens = self.lens_rect(Point::ZERO);
                let travel = (self.size.height() - lens.size.height()).max(1.0);
                let frac = ((pointer.position.y - grab) / travel).clamp(0.0, 1.0);
                self.scroll_user(frac * self.max_start(), context);
                EventStatus::Handled
            }
            InputEvent::PointerUp(pointer) | InputEvent::PointerCancel(pointer) => {
                if self
                    .dragging
                    .is_some_and(|(id, _)| id == pointer.pointer_id)
                {
                    self.dragging = None;
                    context.release_pointer(pointer.pointer_id);
                    context.request_redraw();
                    return EventStatus::Handled;
                }
                EventStatus::Ignored
            }
            InputEvent::Wheel(wheel) => {
                let delta = match wheel.delta {
                    WheelDelta::Lines(d) => -d.y * 0.08,
                    WheelDelta::Pixels(d) => -d.y / self.size.height().max(1.0),
                };
                self.scroll_user(self.viewport_start.get() + delta, context);
                context.stop_propagation();
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn accessibility(&self) -> Accessibility {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let pct = (self.viewport_start.get() * 100.0).round() as u32;
        let accessibility = Accessibility::new(AccessibilityRole::Slider)
            .with_value(format!("{pct}%"))
            .with_states(AccessibilityState::FOCUSABLE);
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility.with_label("Minimap"),
        }
    }
}

fn normalize_unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn normalize_viewport_size(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.02, 1.0)
    } else {
        0.25
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0)).expect("minimap sizes are non-negative and finite")
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use drawen_core::{Modifiers, PointerButtons, PointerEvent, PointerType};
    use drawen_ui::UiRuntime;

    use super::*;

    #[test]
    fn clicking_minimap_scrolls_and_emits_scrolled() {
        let map = MiniMap::new()
            .with_viewport_size(0.2)
            .with_text_preview("fn main() {}\nlet x = 1;\n", 40);
        let start = map.viewport_start();
        let events = Rc::new(RefCell::new(Vec::new()));
        let _sub = map.scrolled().subscribe({
            let events = Rc::clone(&events);
            move |v| events.borrow_mut().push(*v)
        });
        let mut runtime = UiRuntime::new(map);
        runtime
            .layout(Constraints::tight(size(80.0, 200.0)).unwrap())
            .expect("layout succeeds");

        let click = InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(40.0, 180.0),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            pointer_type: PointerType::Mouse,
            pressure: 0.0,
            click_count: 1,
        });
        assert_eq!(runtime.dispatch_event(&click), EventStatus::Handled);
        assert!(start.get() > 0.5);
        assert!(!events.borrow().is_empty());
    }
}
