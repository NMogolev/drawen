//! A pie and donut chart with single selection and a budgeted raster cache.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use drawen_core::{
    Color, Constraints, InputEvent, Key, NamedKey, Point, PointerButton, PointerId, Rect, Size,
};
use drawen_render::{PaintContext, RasterImage, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityRole, AccessibilityState, DssStyle, EventContext, EventPhase,
    EventStatus, LayoutContext, LayoutResult, Property, PropertyRegistration, Signal, StyleTarget,
    UiEnvironment, Widget,
};

use crate::color_swatch::normalize_color;
use crate::plot::default_series_color;

/// Default side when the offered space is unbounded.
const DEFAULT_SIDE: f32 = 240.0;
/// Padding between the card edge and the circle.
const PADDING: f32 = 8.0;
/// The longest side of the cached pie raster. Capping the resolution keeps one
/// entry inside the byte budget; the circle stays smooth when scaled.
const MAX_SIDE: u32 = 256;
/// Byte budget for the single cached raster: `MAX_SIDE * MAX_SIDE * 4`.
const BUDGET: usize = MAX_SIDE as usize * MAX_SIDE as usize * 4;
/// Slices smaller than this fraction print no percentage label.
const MIN_LABEL_FRACTION: f64 = 0.04;
/// Default hole fraction of [`PieChart::donut`].
const DONUT_INNER: f32 = 0.6;

/// One pie slice: a label and a finite value.
///
/// Negative values clamp to zero: a pie shares a whole, so only non-negative
/// magnitudes contribute.
pub struct Slice {
    label: String,
    value: f64,
    color: Option<Color>,
}

impl Slice {
    /// Creates a slice named `label` with `value`.
    ///
    /// # Panics
    ///
    /// Panics when `value` is not finite.
    #[must_use]
    pub fn new(label: impl Into<String>, value: f64) -> Self {
        assert!(value.is_finite(), "slice value must be finite");
        Self {
            label: label.into(),
            value,
            color: None,
        }
    }

    /// Returns this slice with an explicit fill color.
    #[must_use]
    pub const fn with_color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }

    /// Returns the slice label.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Returns the raw value.
    #[must_use]
    pub const fn value(&self) -> f64 {
        self.value
    }

    /// Returns the explicit fill color, when set.
    #[must_use]
    pub const fn color(&self) -> Option<Color> {
        self.color
    }
}

/// Slices shared between a [`PieChart`] and its [`PieChartHandle`].
struct SliceData {
    slices: Vec<Slice>,
    revision: u64,
}

/// A UI-thread handle for replacing the slices of a retained [`PieChart`].
///
/// Write through the handle and call `UiRuntime::invalidate_layout` once per
/// batch, exactly like [`crate::BarChartHandle`]. A selection beyond the new
/// slice count resolves to `None` on the next layout.
#[derive(Clone)]
pub struct PieChartHandle {
    data: Rc<RefCell<SliceData>>,
}

impl PieChartHandle {
    /// Replaces every slice on the chart.
    pub fn set_slices(&self, slices: Vec<Slice>) {
        let mut data = self.data.borrow_mut();
        data.slices = slices;
        data.revision += 1;
    }
}

/// Statistics for the pie raster cache.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PieChartCacheStats {
    /// Paints that reused the cached raster.
    pub hits: u64,
    /// Paints that regenerated the raster.
    pub misses: u64,
    /// Bytes currently held by the cached raster.
    pub bytes: usize,
}

/// The single-entry pie raster, refreshed at paint time so selection and
/// hover highlights appear without a layout pass.
#[derive(Default)]
struct PieCache {
    key: Option<u64>,
    image: Option<Arc<RasterImage>>,
    hits: u64,
    misses: u64,
}

/// A pie chart with single selection; a donut is a pie with a hole.
///
/// Slices start at twelve o'clock and run clockwise, sized by their share of
/// the total. [`PieChart::donut`] presets a 0.6 hole; [`Self::with_inner_radius`]
/// tunes it. Clicking a slice selects it, arrow keys cycle the selection
/// (wrapping around the circle), and `Home`/`End` jump to the ends. The
/// selection is a [`Property<Option<usize>>`]: bind application state with
/// `runtime.bind(&chart.selected(), &state.category)`. [`Self::changed`] fires
/// only on user interaction. Enable [`Self::with_percentages`] to print each
/// share inside its slice; pair the chart with a [`crate::Legend`] for names.
///
/// The display list has no path command, so the circle renders into a single
/// procedural [`RasterImage`] capped at 256 pixels per side (a 256 KiB byte
/// budget), evicted by replacement when the quantized slices, colors, hole,
/// size, selection, or hover change. Percentage labels stay native text and
/// sharp at any size. [`Self::cache_stats`] reports hits, misses, and bytes.
pub struct PieChart {
    data: Rc<RefCell<SliceData>>,
    selected: Property<Option<usize>>,
    changed: Signal<Option<usize>>,
    inner_radius: f32,
    percentages: bool,
    label: Option<String>,
    cursor: Option<usize>,
    hovered: Option<usize>,
    pressed: Option<(PointerId, usize)>,
    focused: bool,
    size: Size,
    /// The outer circle's bounding box in local coordinates.
    circle: Rect,
    /// Per-slice share of the total, in slice order.
    fractions: Vec<f64>,
    total: f64,
    percent_labels: Vec<Option<TextLayout>>,
    cache: RefCell<PieCache>,
}

impl PieChart {
    /// Creates a pie over `slices`.
    #[must_use]
    pub fn new(slices: Vec<Slice>) -> Self {
        Self {
            data: Rc::new(RefCell::new(SliceData {
                slices,
                revision: 0,
            })),
            selected: Property::new(None),
            changed: Signal::new(),
            inner_radius: 0.0,
            percentages: false,
            label: None,
            cursor: None,
            hovered: None,
            pressed: None,
            focused: false,
            size: Size::ZERO,
            circle: Rect::new(Point::ZERO, Size::ZERO),
            fractions: Vec::new(),
            total: 0.0,
            percent_labels: Vec::new(),
            cache: RefCell::new(PieCache::default()),
        }
    }

    /// Creates a donut: a pie with a 0.6 hole fraction.
    #[must_use]
    pub fn donut(slices: Vec<Slice>) -> Self {
        Self::new(slices).with_inner_radius(DONUT_INNER)
    }

    /// Returns this chart with a hole fraction clamped to `0.0..=0.9`.
    #[must_use]
    pub fn with_inner_radius(mut self, fraction: f32) -> Self {
        self.inner_radius = clamp_inner(fraction);
        self
    }

    /// Returns this chart printing each share inside its slice.
    #[must_use]
    pub const fn with_percentages(mut self, enabled: bool) -> Self {
        self.percentages = enabled;
        self
    }

    /// Returns this chart with an accessible name.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns the selection property shared with this chart.
    ///
    /// Every write fires the property's `changed` signal; [`Self::changed`]
    /// fires only on user interaction. A selection beyond the slice count
    /// resolves to `None` on the next layout.
    pub fn selected(&self) -> Property<Option<usize>> {
        self.selected.clone()
    }

    /// Returns a signal emitted when the user selects a slice.
    #[must_use]
    pub fn changed(&self) -> Signal<Option<usize>> {
        self.changed.clone()
    }

    /// Returns a handle for replacing slices on the retained widget.
    #[must_use]
    pub fn handle(&self) -> PieChartHandle {
        PieChartHandle {
            data: Rc::clone(&self.data),
        }
    }

    /// Replaces every slice. Invalidate layout afterwards when the widget is
    /// retained by a runtime.
    pub fn set_slices(&mut self, slices: Vec<Slice>) {
        self.handle().set_slices(slices);
    }

    /// Selects a slice without emitting the user-only [`Self::changed`].
    /// `None` clears the selection; an out-of-range index resolves to `None`
    /// on the next layout.
    pub fn set_selected(&mut self, index: Option<usize>) {
        self.selected.set(index);
        self.cursor = index;
    }

    /// Returns statistics for the pie raster cache.
    #[must_use]
    pub fn cache_stats(&self) -> PieChartCacheStats {
        let cache = self.cache.borrow();
        PieChartCacheStats {
            hits: cache.hits,
            misses: cache.misses,
            bytes: cache.image.as_ref().map_or(0, |image| image.pixels().len()),
        }
    }

    fn slice_count(&self) -> usize {
        self.data.borrow().slices.len()
    }

    fn slice_at(&self, position: Point) -> Option<usize> {
        if self.circle.is_empty() || self.total <= 0.0 {
            return None;
        }
        let center = circle_center(self.circle);
        let dx = position.x - center.x;
        let dy = position.y - center.y;
        let radius = self.circle.size.width() / 2.0;
        let distance = (dx * dx + dy * dy).sqrt();
        if distance > radius || distance < radius * self.inner_radius {
            return None;
        }
        let fraction = f64::from(angle_fraction(dx, dy));
        let mut cumulative = 0.0;
        for (index, &share) in self.fractions.iter().enumerate() {
            cumulative += share;
            if fraction < cumulative {
                return Some(index);
            }
        }
        // Rounding at the seam belongs to the last non-empty slice.
        self.fractions.iter().rposition(|&share| share > 0.0)
    }

    fn select(&mut self, index: usize, context: &mut EventContext<'_>) {
        self.cursor = Some(index);
        if self.selected.set(Some(index)) {
            self.changed.emit(&Some(index));
        }
        context.request_redraw();
    }

    fn relayout(&mut self, environment: &UiEnvironment, style: &DssStyle) {
        // Prune stale selections before borrowing the data: the property's
        // changed signal may read the slices through a handle.
        let count = self.data.borrow().slices.len();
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
        let values: Vec<f64> = data
            .slices
            .iter()
            .map(|slice| slice.value.max(0.0))
            .collect();
        self.total = values.iter().sum();
        self.fractions = values
            .iter()
            .map(|&value| {
                if self.total > 0.0 {
                    value / self.total
                } else {
                    0.0
                }
            })
            .collect();

        let theme = environment.theme();
        let font = environment.font_for(style);
        let foreground = style.foreground_or(theme.foreground());
        let text_style = TextStyle::new_with_font(font, foreground);
        self.percent_labels = self
            .fractions
            .iter()
            .map(|&share| {
                if self.percentages && share >= MIN_LABEL_FRACTION {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let percent = (share * 100.0).round() as u32;
                    Some(environment.text_shaper().layout(
                        &format!("{percent}%"),
                        &text_style,
                        None,
                    ))
                } else {
                    None
                }
            })
            .collect();
    }

    /// Regenerates the cached pie raster when the quantized key changes.
    /// Called at paint time so selection and hover highlights stay current
    /// without a layout pass.
    #[allow(clippy::cast_precision_loss)]
    fn refresh_raster(
        &self,
        colors: &[Color],
        accent: Color,
        placeholder: Color,
    ) -> Arc<RasterImage> {
        let side = self.circle.size.width();
        let scale = (MAX_SIDE as f32 / side).min(1.0);
        let rw = raster_side(side * scale);
        debug_assert!(rw as usize * rw as usize * 4 <= BUDGET);
        let key = self.raster_key(rw, colors, placeholder);
        let mut cache = self.cache.borrow_mut();
        if cache.key == Some(key)
            && let Some(image) = &cache.image
        {
            let image = Arc::clone(image);
            cache.hits += 1;
            return image;
        }
        let image = Arc::new(render_pie(
            rw,
            self.inner_radius,
            &self.fractions,
            colors,
            accent,
            placeholder,
            self.selected.get(),
            self.hovered,
        ));
        cache.key = Some(key);
        cache.image = Some(Arc::clone(&image));
        cache.misses += 1;
        image
    }

    /// A deterministic key over the quantized slices, colors, hole, size, and
    /// highlights, so float noise does not force regeneration.
    fn raster_key(&self, rw: u32, colors: &[Color], placeholder: Color) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        hash_u32(&mut hash, rw);
        hash_u32(&mut hash, quantize(f64::from(self.inner_radius), 65535.0));
        hash_index(&mut hash, self.selected.get());
        hash_index(&mut hash, self.hovered);
        hash_u8(&mut hash, u8::from(self.total <= 0.0));
        hash_color(&mut hash, placeholder);
        for (share, color) in self.fractions.iter().zip(colors) {
            hash_u32(&mut hash, quantize(*share, 65535.0));
            hash_color(&mut hash, *color);
        }
        hash
    }
}

impl Widget for PieChart {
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
        StyleTarget::new("pie-chart")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        self.relayout(context.environment(), &style);
        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width()
        } else {
            DEFAULT_SIDE
        };
        let height = if max.height().is_finite() {
            max.height()
        } else {
            DEFAULT_SIDE
        };
        self.size = constraints.constrain(size(width, height));
        let side = (self.size.width().min(self.size.height()) - PADDING * 2.0).max(0.0);
        self.circle = Rect::new(
            Point::new(
                (self.size.width() - side) / 2.0,
                (self.size.height() - side) / 2.0,
            ),
            size(side, side),
        );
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
        if self.circle.is_empty() {
            return;
        }
        let accent = style.accent_or(theme.accent());
        let foreground = style.foreground_or(theme.foreground());
        let data = self.data.borrow();
        let colors: Vec<Color> = data
            .slices
            .iter()
            .enumerate()
            .map(|(index, slice)| {
                slice
                    .color
                    .unwrap_or_else(|| default_series_color(accent, index))
            })
            .collect();
        let image = self.refresh_raster(&colors, accent, foreground.with_alpha(0.15));
        let circle = Rect::new(
            Point::new(
                bounds.origin.x + self.circle.origin.x,
                bounds.origin.y + self.circle.origin.y,
            ),
            self.circle.size,
        );
        context.draw_image(image, circle);

        if self.percentages {
            let center = circle_center(circle);
            let outer = circle.size.width() / 2.0;
            let mid_radius = outer * (1.0 + self.inner_radius) / 2.0;
            let mut cumulative = 0.0;
            for (index, &share) in self.fractions.iter().enumerate() {
                let mid = cumulative + share / 2.0;
                cumulative += share;
                let Some(Some(layout)) = self.percent_labels.get(index) else {
                    continue;
                };
                // Skip labels whose slice arc is too short to hold them.
                #[allow(clippy::cast_possible_truncation)]
                let arc = (share * f64::from(std::f32::consts::TAU) * f64::from(mid_radius)) as f32;
                if arc < layout.size().width() + 4.0 {
                    continue;
                }
                let theta =
                    -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * fraction_as_f32(mid);
                let position = Point::new(
                    center.x + mid_radius * theta.cos() - layout.size().width() / 2.0,
                    center.y + mid_radius * theta.sin() - layout.size().height() / 2.0,
                );
                context.draw_text(layout.clone(), position);
            }
        }
        if self.focused {
            context.stroke_rounded_rect(bounds, radius, 1.5, accent.with_alpha(0.7));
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
                    .slice_at(pointer.position)
                    .map(|index| (pointer.pointer_id, index));
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerMove(pointer) => {
                let hovered = self.slice_at(pointer.position);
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
                if id == pointer.pointer_id && self.slice_at(pointer.position) == Some(index) {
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
                self.data.borrow().slices.get(index).map(|slice| {
                    let share = self.fractions.get(index).copied().unwrap_or(0.0);
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let percent = (share * 100.0).round() as u32;
                    format!("{}: {percent}%", slice.label())
                })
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

impl PieChart {
    fn handle_key(
        &mut self,
        key: &drawen_core::KeyEvent,
        context: &mut EventContext<'_>,
    ) -> EventStatus {
        let count = self.slice_count();
        if count == 0 {
            return EventStatus::Ignored;
        }
        let current = self.cursor.or(self.selected.get()).unwrap_or(0);
        match key.key {
            Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowUp) => {
                self.select((current + count - 1) % count, context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowRight | NamedKey::ArrowDown) => {
                self.select((current + 1) % count, context);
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

/// Renders the pie into an `rw`×`rw` raster: an annulus sector per slice with
/// analytic edge coverage, a lightened hover, and an accent rim on the
/// selection. An empty total paints a muted placeholder ring.
#[allow(
    clippy::cast_precision_loss,
    clippy::too_many_arguments,
    clippy::too_many_lines
)]
fn render_pie(
    rw: u32,
    inner_radius: f32,
    fractions: &[f64],
    colors: &[Color],
    accent: Color,
    placeholder: Color,
    selected: Option<usize>,
    hovered: Option<usize>,
) -> RasterImage {
    let side = rw as f32;
    let center = side / 2.0;
    let outer = center;
    let empty = fractions.iter().all(|&share| share <= 0.0);
    // The placeholder reads as a ring even on a pie with no hole.
    let inner = if empty {
        outer * inner_radius.max(0.7)
    } else {
        outer * inner_radius
    };
    let rim = (side * 0.01).max(1.5);
    let mut pixels = Vec::with_capacity(rw as usize * rw as usize * 4);
    for y in 0..rw {
        for x in 0..rw {
            let dx = x as f32 + 0.5 - center;
            let dy = y as f32 + 0.5 - center;
            let distance = (dx * dx + dy * dy).sqrt();
            let coverage =
                (outer - distance + 0.5).clamp(0.0, 1.0) * (distance - inner + 0.5).clamp(0.0, 1.0);
            if coverage <= 0.0 {
                pixels.extend_from_slice(&[0, 0, 0, 0]);
                continue;
            }
            let color = if empty {
                placeholder
            } else {
                let fraction = f64::from(angle_fraction(dx, dy));
                let mut cumulative = 0.0;
                let mut index = fractions.len().saturating_sub(1);
                for (candidate, &share) in fractions.iter().enumerate() {
                    cumulative += share;
                    if fraction < cumulative {
                        index = candidate;
                        break;
                    }
                }
                let mut color = colors.get(index).copied().unwrap_or(placeholder);
                if selected == Some(index) {
                    color = color.lighten(0.1);
                    if distance >= outer - rim {
                        color = accent;
                    }
                }
                if hovered == Some(index) {
                    color = color.lighten(0.12);
                }
                color
            };
            push_color(&mut pixels, color, coverage);
        }
    }
    RasterImage::new(rw, rw, pixels).expect("pie raster has a matching pixel count")
}

/// The clockwise fraction of a full turn from twelve o'clock for a vector.
fn angle_fraction(dx: f32, dy: f32) -> f32 {
    (dy.atan2(dx) + std::f32::consts::FRAC_PI_2).rem_euclid(std::f32::consts::TAU)
        / std::f32::consts::TAU
}

fn circle_center(circle: Rect) -> Point {
    Point::new(
        circle.origin.x + circle.size.width() / 2.0,
        circle.origin.y + circle.size.height() / 2.0,
    )
}

fn clamp_inner(fraction: f32) -> f32 {
    if fraction.is_finite() {
        fraction.clamp(0.0, 0.9)
    } else {
        0.0
    }
}

#[allow(clippy::cast_possible_truncation)]
fn fraction_as_f32(fraction: f64) -> f32 {
    fraction as f32
}

fn raster_side(extent: f32) -> u32 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let side = extent.round() as u32;
    side.clamp(1, MAX_SIDE)
}

fn clamp01(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn quantize(value: f64, scale: f32) -> u32 {
    (clamp01(fraction_as_f32(value)) * scale).round() as u32
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn push_color(pixels: &mut Vec<u8>, color: Color, coverage: f32) {
    let color = normalize_color(color);
    pixels.extend_from_slice(&[
        (color.red * 255.0).round() as u8,
        (color.green * 255.0).round() as u8,
        (color.blue * 255.0).round() as u8,
        (color.alpha * coverage * 255.0).round() as u8,
    ]);
}

fn hash_u8(hash: &mut u64, value: u8) {
    *hash ^= u64::from(value);
    *hash = hash.wrapping_mul(0x0100_0000_01b3);
}

fn hash_u32(hash: &mut u64, value: u32) {
    for byte in value.to_le_bytes() {
        hash_u8(hash, byte);
    }
}

fn hash_index(hash: &mut u64, index: Option<usize>) {
    let value = index.map_or(0_u64, |index| index as u64 + 1);
    for byte in value.to_le_bytes() {
        hash_u8(hash, byte);
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn hash_color(hash: &mut u64, color: Color) {
    let color = normalize_color(color);
    for component in [color.red, color.green, color.blue, color.alpha] {
        hash_u8(hash, (component * 255.0).round() as u8);
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0)).expect("pie sizes are non-negative and finite")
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

    fn sample_chart() -> PieChart {
        // Shares: 0.25, 0.25, 0.5. The +x axis sits at fraction 0.25, the
        // boundary between slice 0 and slice 1.
        PieChart::new(vec![
            Slice::new("Alpha", 1.0),
            Slice::new("Beta", 1.0),
            Slice::new("Gamma", 2.0),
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

    fn painted(chart: PieChart, width: f32, height: f32) -> (UiRuntime, DisplayList) {
        let mut runtime = UiRuntime::new(chart);
        runtime
            .layout(viewport(width, height))
            .expect("pie layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("pie paint succeeds");
        (runtime, list)
    }

    fn painted_images(list: &DisplayList) -> Vec<std::sync::Arc<RasterImage>> {
        list.commands()
            .iter()
            .filter_map(|command| match command {
                DisplayCommand::DrawImage { image, .. } => Some(std::sync::Arc::clone(image)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn paints_one_cached_raster_and_reuses_it() {
        let (mut runtime, list) = painted(sample_chart(), 240.0, 240.0);
        let images = painted_images(&list);
        assert_eq!(images.len(), 1);
        let mut second = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut second))
            .expect("pie repaint succeeds");
        let again = painted_images(&second);
        assert_eq!(again.len(), 1);
        assert!(
            std::sync::Arc::ptr_eq(&images[0], &again[0]),
            "the repaint reuses the cached raster"
        );
    }

    #[test]
    fn cache_stats_track_hits_misses_and_bytes() {
        let mut chart = sample_chart();
        let environment = UiEnvironment::default();
        chart.relayout(&environment, &DssStyle::default());
        chart.circle = Rect::new(Point::ZERO, size(120.0, 120.0));
        let colors = vec![Color::WHITE; 3];
        let accent = environment.theme().accent();
        let placeholder = environment.theme().foreground().with_alpha(0.15);
        assert_eq!(chart.cache_stats(), PieChartCacheStats::default());

        let _ = chart.refresh_raster(&colors, accent, placeholder);
        let first = chart.cache_stats();
        assert_eq!(first.misses, 1);
        assert_eq!(first.hits, 0);
        assert!(first.bytes > 0 && first.bytes <= BUDGET);

        let _ = chart.refresh_raster(&colors, accent, placeholder);
        assert_eq!(chart.cache_stats().hits, 1);
        assert_eq!(chart.cache_stats().misses, 1);

        chart.hovered = Some(2);
        let _ = chart.refresh_raster(&colors, accent, placeholder);
        assert_eq!(
            chart.cache_stats().misses,
            2,
            "the hover highlight is baked into the raster"
        );
    }

    #[test]
    fn clicking_a_slice_selects_it_and_emits_changed() {
        let chart = sample_chart();
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = chart.changed().subscribe({
            let observed = Rc::clone(&observed);
            move |selection| observed.borrow_mut().push(*selection)
        });
        let selected = chart.selected();
        let (mut runtime, _) = painted(chart, 240.0, 240.0);
        // Straight down from the center is fraction 0.5: inside slice 2.
        let position = Point::new(120.0, 180.0);
        let down = InputEvent::PointerDown(pointer(position, Some(PointerButton::Primary)));
        let up = InputEvent::PointerUp(pointer(position, Some(PointerButton::Primary)));
        assert_eq!(runtime.dispatch_event(&down), EventStatus::Handled);
        assert_eq!(runtime.dispatch_event(&up), EventStatus::Handled);
        assert_eq!(selected.get(), Some(2));
        assert_eq!(*observed.borrow(), vec![Some(2)]);
    }

    #[test]
    fn the_donut_hole_is_transparent_and_not_hit_testable() {
        let image = render_pie(
            64,
            DONUT_INNER,
            &[1.0],
            &[Color::WHITE],
            Color::WHITE,
            Color::rgba(0.0, 0.0, 0.0, 0.15),
            None,
            None,
        );
        let middle = (32 * 64 + 32) * 4;
        assert_eq!(
            image.pixels()[middle + 3],
            0,
            "the center pixel stays empty"
        );

        let chart = PieChart::donut(vec![Slice::new("Only", 1.0)]);
        let selected = chart.selected();
        let (mut runtime, _) = painted(chart, 240.0, 240.0);
        // Clicking the hole selects nothing.
        let position = Point::new(120.0, 120.0);
        let down = InputEvent::PointerDown(pointer(position, Some(PointerButton::Primary)));
        let up = InputEvent::PointerUp(pointer(position, Some(PointerButton::Primary)));
        runtime.dispatch_event(&down);
        runtime.dispatch_event(&up);
        assert_eq!(selected.get(), None);
    }

    #[test]
    fn arrow_keys_wrap_around_the_circle() {
        let chart = sample_chart();
        let selected = chart.selected();
        let (mut runtime, _) = painted(chart, 240.0, 240.0);
        runtime
            .focus_widget(runtime.root())
            .expect("pie accepts focus");
        assert_eq!(
            runtime.dispatch_event(&key_event(NamedKey::ArrowLeft)),
            EventStatus::Handled
        );
        assert_eq!(
            selected.get(),
            Some(2),
            "left from the first wraps to the last"
        );
        assert_eq!(
            runtime.dispatch_event(&key_event(NamedKey::ArrowRight)),
            EventStatus::Handled
        );
        assert_eq!(
            selected.get(),
            Some(0),
            "right from the last wraps to the first"
        );
    }

    #[test]
    fn handle_replaces_slices_and_prunes_the_selection() {
        let chart = sample_chart();
        let handle = chart.handle();
        let selected = chart.selected();
        let (mut runtime, _) = painted(chart, 240.0, 240.0);
        selected.set(Some(2));
        handle.set_slices(vec![Slice::new("Only", 1.0)]);
        runtime.invalidate_layout();
        runtime
            .layout(viewport(240.0, 240.0))
            .expect("pie relayout succeeds");
        assert_eq!(selected.get(), None);
    }

    #[test]
    fn percentages_paint_native_text_when_enabled() {
        let chart = sample_chart().with_percentages(true);
        let (_, list) = painted(chart, 240.0, 240.0);
        let labels = list
            .commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::DrawText { .. }))
            .count();
        assert_eq!(labels, 3, "every slice is wide enough for its share");
    }

    #[test]
    fn tiny_slices_skip_their_percentage_label() {
        let chart = PieChart::new(vec![
            Slice::new("Big", 97.0),
            Slice::new("Tiny", 1.0),
            Slice::new("Small", 2.0),
        ])
        .with_percentages(true);
        let (_, list) = painted(chart, 240.0, 240.0);
        let labels = list
            .commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::DrawText { .. }))
            .count();
        assert_eq!(labels, 1, "only the big slice prints a share");
    }

    #[test]
    fn hover_changes_regenerate_the_raster() {
        let chart = sample_chart();
        let (mut runtime, first) = painted(chart, 240.0, 240.0);
        let before = painted_images(&first);
        let move_event = InputEvent::PointerMove(pointer(Point::new(120.0, 180.0), None));
        assert_eq!(runtime.dispatch_event(&move_event), EventStatus::Handled);
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("pie repaint succeeds");
        let after = painted_images(&list);
        assert_eq!(after.len(), 1);
        assert!(
            !std::sync::Arc::ptr_eq(&before[0], &after[0]),
            "the hover highlight forces a fresh raster"
        );
    }

    #[test]
    fn an_empty_total_paints_a_placeholder_ring() {
        let chart = PieChart::new(vec![Slice::new("Zero", 0.0)]);
        let (_, list) = painted(chart, 240.0, 240.0);
        let images = painted_images(&list);
        assert_eq!(images.len(), 1);
        let image = render_pie(
            64,
            0.0,
            &[0.0],
            &[Color::WHITE],
            Color::WHITE,
            Color::rgba(0.0, 0.0, 0.0, 0.15),
            None,
            None,
        );
        let middle = (32 * 64 + 32) * 4;
        assert_eq!(image.pixels()[middle + 3], 0, "the placeholder is a ring");
        let edge = 32 * 4;
        assert!(image.pixels()[edge + 3] > 0, "the ring itself is painted");
    }

    #[test]
    fn negative_values_clamp_to_zero() {
        let mut chart = PieChart::new(vec![Slice::new("Down", -4.0), Slice::new("Up", 2.0)]);
        let environment = UiEnvironment::default();
        chart.relayout(&environment, &DssStyle::default());
        assert!((chart.fractions[0]).abs() < f64::EPSILON);
        assert!((chart.fractions[1] - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn large_charts_stay_inside_the_byte_budget() {
        let (_, list) = painted(sample_chart(), 2000.0, 2000.0);
        let images = painted_images(&list);
        assert_eq!(images.len(), 1);
        let image = &images[0];
        assert!(image.width() <= MAX_SIDE && image.height() <= MAX_SIDE);
        assert!(image.pixels().len() <= BUDGET);
    }

    #[test]
    fn bound_selection_follows_state() {
        let state = Property::new(Some(1_usize));
        let chart = sample_chart();
        let selected = chart.selected();
        let mut runtime = UiRuntime::new(chart);
        let _binding = runtime.bind(&selected, &state);
        runtime
            .layout(viewport(240.0, 240.0))
            .expect("pie layout succeeds");
        assert_eq!(selected.get(), Some(1));
        state.set(Some(0));
        assert_eq!(selected.get(), Some(0));
    }
}
