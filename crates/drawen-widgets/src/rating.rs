//! A star rating control with optional half steps.

use std::sync::Arc;

use drawen_core::{
    Color, Constraints, InputEvent, Key, KeyEvent, NamedKey, Point, PointerButton, PointerId, Rect,
    Size,
};
use drawen_render::{PaintContext, RasterImage};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, DssStyle, EventContext, EventPhase, EventStatus, LayoutContext,
    LayoutResult, Property, PropertyRegistration, Signal, StyleTarget, UiEnvironment, Widget,
};

const DEFAULT_MAX: u8 = 5;
const STAR_SIDE: f32 = 20.0;
const STAR_GAP: f32 = 4.0;
const PADDING: f32 = 2.0;
/// Star rasters are cached per color pair; the fixed resolution keeps both
/// entries inside this byte budget.
const STAR_BUDGET: usize = 32 * 1024;
const STAR_RESOLUTION: u32 = 48;
const STAR_INNER_RATIO: f32 = 0.382;
const OUTLINE_SCALE: f32 = 0.78;

/// Statistics for the rating widget's star raster cache.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RatingCacheStats {
    /// Layouts that reused the cached star rasters.
    pub hits: u64,
    /// Layouts that regenerated the star rasters.
    pub misses: u64,
    /// Bytes currently held by the cached rasters.
    pub bytes: usize,
}

/// A row of stars for rating a value from zero to a maximum.
///
/// Clicking a star sets the rating to that star's position; with
/// [`Self::with_half_steps`], clicking the left half of a star sets the half
/// value. `ArrowLeft`/`ArrowRight` (and Down/Up) step by one star or half
/// star, Home clears to zero, and End fills to the maximum. The embedded
/// font has no star glyphs, so stars are procedural rasters cached per color
/// pair; [`Self::cache_stats`] reports hits, misses, and byte usage.
///
/// The value is a [`Property<f32>`]: bind application state with
/// `runtime.bind(&rating.value(), &state.score)`. Every write clamps into
/// `0.0..=max` and quantizes to the step, including `UiRuntime::bind` copies.
/// [`Self::changed`] fires only on user interaction. There is no hover
/// preview: the runtime consumes pointer-leave events, so a preview could
/// never clear.
pub struct Rating {
    value: Property<f32>,
    committed: f32,
    changed: Signal<f32>,
    max: u8,
    half_steps: bool,
    focused: bool,
    pressed: Option<(PointerId, usize)>,
    viewport: Size,
    star_side: f32,
    cache_key: Option<(u32, u32)>,
    filled_star: Option<Arc<RasterImage>>,
    empty_star: Option<Arc<RasterImage>>,
    cache_hits: u64,
    cache_misses: u64,
}

impl Rating {
    /// Creates a five-star rating valued at zero.
    #[must_use]
    pub fn new() -> Self {
        Self {
            value: Property::normalized(0.0, |value| quantize(value, DEFAULT_MAX, false)),
            committed: 0.0,
            changed: Signal::new(),
            max: DEFAULT_MAX,
            half_steps: false,
            focused: false,
            pressed: None,
            viewport: Size::ZERO,
            star_side: STAR_SIDE,
            cache_key: None,
            filled_star: None,
            empty_star: None,
            cache_hits: 0,
            cache_misses: 0,
        }
    }

    /// Returns this rating with an explicit maximum, clamped to 1 through 10.
    /// The value is re-clamped to the new maximum.
    #[must_use]
    pub fn with_max(mut self, max: u8) -> Self {
        self.max = max.clamp(1, 10);
        let max = self.max;
        let half_steps = self.half_steps;
        self.value = Property::normalized(self.value.get(), move |value| {
            quantize(value, max, half_steps)
        });
        self.committed = self.value.get();
        self
    }

    /// Returns this rating with an initial value, clamped and quantized.
    #[must_use]
    pub fn with_value(mut self, value: f32) -> Self {
        let value = quantize(value, self.max, self.half_steps);
        self.value.set(value);
        self.committed = value;
        self
    }

    /// Returns this rating with half-star steps enabled: clicks on the left
    /// half of a star set the half value, and keys step by 0.5.
    #[must_use]
    pub fn with_half_steps(mut self, half_steps: bool) -> Self {
        self.half_steps = half_steps;
        let max = self.max;
        self.value = Property::normalized(self.value.get(), move |value| {
            quantize(value, max, half_steps)
        });
        self.committed = self.value.get();
        self
    }

    /// Returns the value property shared with this rating.
    ///
    /// Every write clamps into `0.0..=max` and quantizes to the step (1, or
    /// 0.5 with half steps), including `UiRuntime::bind` copies. The
    /// property's `changed` signal fires on every write; [`Self::changed`]
    /// fires only on user interaction. Read the scalar with
    /// `rating.value().get()`.
    pub fn value(&self) -> Property<f32> {
        self.value.clone()
    }

    /// Returns a signal emitted when a user click or key step changes the
    /// value.
    #[must_use]
    pub fn changed(&self) -> Signal<f32> {
        self.changed.clone()
    }

    /// Returns the maximum rating.
    #[must_use]
    pub const fn max(&self) -> u8 {
        self.max
    }

    /// Returns whether half-star steps are enabled.
    #[must_use]
    pub const fn half_steps(&self) -> bool {
        self.half_steps
    }

    /// Returns the step between adjacent values: 1, or 0.5 with half steps.
    #[must_use]
    pub const fn step(&self) -> f32 {
        if self.half_steps { 0.5 } else { 1.0 }
    }

    /// Replaces the value without emitting [`Self::changed`], clamping and
    /// quantizing it.
    pub fn set_value(&mut self, value: f32) {
        let value = quantize(value, self.max, self.half_steps);
        self.committed = value;
        self.value.set(value);
    }

    /// Returns statistics for the star raster cache.
    #[must_use]
    pub fn cache_stats(&self) -> RatingCacheStats {
        RatingCacheStats {
            hits: self.cache_hits,
            misses: self.cache_misses,
            bytes: self
                .filled_star
                .as_ref()
                .map_or(0, |image| image.pixels().len())
                + self
                    .empty_star
                    .as_ref()
                    .map_or(0, |image| image.pixels().len()),
        }
    }

    /// Applies an external property write (a binding copy or direct `set`) to
    /// the committed value. User edits leave the property equal to
    /// `committed`, so this is a no-op mid-interaction.
    // Values are quantized to exact multiples of 0.5, so strict equality is
    // the intended comparison.
    #[allow(clippy::float_cmp)]
    fn reconcile_value(&mut self) {
        let stored = self.value.get();
        if stored != self.committed {
            self.committed = stored;
        }
    }

    #[allow(clippy::float_cmp)]
    fn apply_value(&mut self, value: f32, context: &mut EventContext<'_>, user: bool) {
        let value = quantize(value, self.max, self.half_steps);
        let changed = value != self.committed;
        self.committed = value;
        self.value.set(value);
        if user && changed {
            self.changed.emit(&value);
        }
        context.request_redraw();
    }

    /// Applies a value change without an event context (accessibility).
    #[allow(clippy::float_cmp)]
    fn apply_value_state(&mut self, value: f32, user: bool) -> bool {
        let value = quantize(value, self.max, self.half_steps);
        let changed = value != self.committed;
        self.committed = value;
        self.value.set(value);
        if user && changed {
            self.changed.emit(&value);
        }
        changed
    }

    #[allow(clippy::cast_precision_loss)]
    fn cell_rect(&self, index: usize, origin: Point) -> Rect {
        let side = self.star_side;
        let gap = if side < STAR_SIDE {
            STAR_GAP.min(side * 0.25)
        } else {
            STAR_GAP
        };
        Rect::new(
            Point::new(
                origin.x + PADDING + index as f32 * (side + gap),
                origin.y + (self.viewport.height() - side) / 2.0,
            ),
            size(side, side),
        )
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    fn star_at(&self, position: Point) -> Option<usize> {
        let side = self.star_side;
        let gap = if side < STAR_SIDE {
            STAR_GAP.min(side * 0.25)
        } else {
            STAR_GAP
        };
        let top = (self.viewport.height() - side) / 2.0;
        if position.y < top || position.y > top + side {
            return None;
        }
        let span = side + gap;
        if span <= 0.0 {
            return None;
        }
        let offset = position.x - PADDING;
        if offset < 0.0 {
            return None;
        }
        let index = (offset / span).floor() as usize;
        if index >= usize::from(self.max) {
            return None;
        }
        // Gaps between stars belong to no star.
        if offset - index as f32 * span > side {
            return None;
        }
        Some(index)
    }

    /// Regenerates the star rasters when the color pair changes; the two
    /// entries are evicted by replacement and always fit `STAR_BUDGET`.
    fn refresh_stars(&mut self, filled: Color, empty: Color) {
        let key = (pack_color(filled), pack_color(empty));
        if self.cache_key == Some(key) && self.filled_star.is_some() {
            self.cache_hits += 1;
            return;
        }
        self.cache_key = Some(key);
        self.filled_star = Some(Arc::new(star_raster(filled, false)));
        self.empty_star = Some(Arc::new(star_raster(empty, true)));
        self.cache_misses += 1;
    }
}

impl Default for Rating {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for Rating {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.value);
    }

    #[allow(clippy::cast_precision_loss)]
    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        self.reconcile_value();
        let style = context.style();
        let theme = context.environment().theme();
        let filled = style.accent_or(theme.accent());
        let empty = style.foreground_or(theme.foreground()).with_alpha(0.3);
        self.refresh_stars(filled, empty);
        let natural_width =
            PADDING * 2.0 + f32::from(self.max) * STAR_SIDE + f32::from(self.max - 1) * STAR_GAP;
        let height = PADDING * 2.0 + STAR_SIDE;
        self.viewport = constraints.constrain(size(natural_width, height));
        let count = f32::from(self.max);
        let inner_w = (self.viewport.width() - PADDING * 2.0).max(0.0);
        let inner_h = (self.viewport.height() - PADDING * 2.0).max(0.0);
        self.star_side = if natural_width > self.viewport.width() || height > self.viewport.height()
        {
            let fit_w = if count > 0.0 {
                // Keep gap proportional when scaled down so stars stay crisp and fit.
                let gap_budget = f32::from(self.max - 1) * STAR_GAP;
                let side_with_full_gap = (inner_w - gap_budget) / count;
                if side_with_full_gap >= STAR_GAP {
                    side_with_full_gap
                } else {
                    inner_w / (count + f32::from(self.max - 1) * 0.25)
                }
            } else {
                STAR_SIDE
            };
            fit_w.min(inner_h).clamp(0.0, STAR_SIDE)
        } else {
            STAR_SIDE
        };
        LayoutResult::new(self.viewport)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("rating")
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
        let radius = style.corner_radius_or(theme.corner_radius());
        if let Some(background) = style.background
            && !crate::glass::try_paint_glass_control(context, bounds, radius, background, theme)
        {
            context.fill_rounded_rect(bounds, radius, background);
        }
        if self.focused {
            context.stroke_rounded_rect(
                bounds,
                crate::glass::glass_corners(radius, theme),
                1.0,
                style.accent_or(theme.accent()).with_alpha(0.6),
            );
        }
        context.with_clip(bounds, |context| {
            for index in 0..usize::from(self.max) {
                let cell = self.cell_rect(index, bounds.origin);
                let fraction = (self.committed - index as f32).clamp(0.0, 1.0);
                if fraction <= 0.0 {
                    if let Some(image) = &self.empty_star {
                        context.draw_image(Arc::clone(image), cell);
                    }
                } else if fraction >= 1.0 {
                    if let Some(image) = &self.filled_star {
                        context.draw_image(Arc::clone(image), cell);
                    }
                } else {
                    if let Some(image) = &self.empty_star {
                        context.draw_image(Arc::clone(image), cell);
                    }
                    if let Some(image) = &self.filled_star {
                        let left = Rect::new(
                            cell.origin,
                            size(cell.size.width() * fraction, cell.size.height()),
                        );
                        context.with_clip(left, |context| {
                            context.draw_image(Arc::clone(image), cell);
                        });
                    }
                }
            }
        });
    }

    #[allow(clippy::cast_precision_loss)]
    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        self.reconcile_value();
        match event {
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                context.request_focus();
                if let Some(index) = self.star_at(pointer.position) {
                    context.capture_pointer(pointer.pointer_id);
                    self.pressed = Some((pointer.pointer_id, index));
                }
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerUp(pointer) => {
                let Some((id, index)) = self.pressed.take() else {
                    return EventStatus::Ignored;
                };
                context.release_pointer(pointer.pointer_id);
                if id == pointer.pointer_id && self.star_at(pointer.position) == Some(index) {
                    let cell = self.cell_rect(index, Point::new(0.0, 0.0));
                    let left_half = pointer.position.x < cell.origin.x + cell.size.width() / 2.0;
                    let value = if self.half_steps && left_half {
                        index as f32 + 0.5
                    } else {
                        index as f32 + 1.0
                    };
                    self.apply_value(value, context, true);
                }
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerCancel(pointer) => {
                self.pressed = None;
                context.release_pointer(pointer.pointer_id);
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::KeyDown(key) if !key.repeat => self.handle_key(context, key),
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
        Accessibility::new(AccessibilityRole::Slider)
            .with_value(format!("{}/{}", self.committed, self.max))
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(
                AccessibilityActions::FOCUS
                    | AccessibilityActions::SET_VALUE
                    | AccessibilityActions::INCREMENT
                    | AccessibilityActions::DECREMENT,
            )
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        match action {
            AccessibilityAction::SetValue(value) => {
                let Ok(value) = value.trim().parse::<f32>() else {
                    return false;
                };
                self.set_value(value);
                true
            }
            AccessibilityAction::Increment => {
                self.apply_value_state(self.committed + self.step(), true)
            }
            AccessibilityAction::Decrement => {
                self.apply_value_state(self.committed - self.step(), true)
            }
            _ => false,
        }
    }
}

impl Rating {
    fn handle_key(&mut self, context: &mut EventContext<'_>, key: &KeyEvent) -> EventStatus {
        match key.key {
            Key::Named(NamedKey::ArrowRight | NamedKey::ArrowUp) => {
                let next = self.committed + self.step();
                self.apply_value(next, context, true);
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowDown) => {
                let next = self.committed - self.step();
                self.apply_value(next, context, true);
                EventStatus::Handled
            }
            Key::Named(NamedKey::Home) => {
                self.apply_value(0.0, context, true);
                EventStatus::Handled
            }
            Key::Named(NamedKey::End) => {
                let max = f32::from(self.max);
                self.apply_value(max, context, true);
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }
}

/// Clamps a value into `0.0..=max` and rounds it to the nearest step.
/// Non-finite values become zero.
fn quantize(value: f32, max: u8, half_steps: bool) -> f32 {
    if !value.is_finite() {
        return 0.0;
    }
    let max = f32::from(max);
    let value = value.clamp(0.0, max);
    if half_steps {
        (value * 2.0).round() / 2.0
    } else {
        value.round()
    }
    .min(max)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn pack_color(color: Color) -> u32 {
    let byte = |component: f32| (component.clamp(0.0, 1.0) * 255.0).round() as u32;
    (byte(color.red) << 24)
        | (byte(color.green) << 16)
        | (byte(color.blue) << 8)
        | byte(color.alpha)
}

/// The ten vertices of a five-pointed star centered in the unit square.
#[allow(clippy::cast_precision_loss)]
fn star_points(scale: f32) -> [Point; 10] {
    let center = 0.5;
    let outer = 0.5 * scale;
    let inner = outer * STAR_INNER_RATIO;
    std::array::from_fn(|index| {
        let angle = -std::f32::consts::FRAC_PI_2 + index as f32 * std::f32::consts::PI / 5.0;
        let radius = if index % 2 == 0 { outer } else { inner };
        Point::new(center + radius * angle.cos(), center + radius * angle.sin())
    })
}

/// Even-odd ray casting point-in-polygon test.
fn inside(points: &[Point], position: Point) -> bool {
    let mut inside = false;
    for index in 0..points.len() {
        let a = points[index];
        let b = points[(index + 1) % points.len()];
        if (a.y > position.y) != (b.y > position.y) {
            let crossing = a.x + (position.y - a.y) / (b.y - a.y) * (b.x - a.x);
            if position.x < crossing {
                inside = !inside;
            }
        }
    }
    inside
}

/// Rasterizes a star: solid, or an outline ring between the star and a
/// scaled-down copy of itself.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn star_raster(color: Color, outline: bool) -> RasterImage {
    debug_assert!(STAR_RESOLUTION as usize * STAR_RESOLUTION as usize * 4 * 2 <= STAR_BUDGET);
    let outer = star_points(1.0);
    let inner = star_points(OUTLINE_SCALE);
    let red = (color.red.clamp(0.0, 1.0) * 255.0).round() as u8;
    let green = (color.green.clamp(0.0, 1.0) * 255.0).round() as u8;
    let blue = (color.blue.clamp(0.0, 1.0) * 255.0).round() as u8;
    let alpha = (color.alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    let mut pixels = Vec::with_capacity(STAR_RESOLUTION as usize * STAR_RESOLUTION as usize * 4);
    for y in 0..STAR_RESOLUTION {
        for x in 0..STAR_RESOLUTION {
            let sample = Point::new(
                (x as f32 + 0.5) / STAR_RESOLUTION as f32,
                (y as f32 + 0.5) / STAR_RESOLUTION as f32,
            );
            let covered = inside(&outer, sample) && (!outline || !inside(&inner, sample));
            pixels.extend_from_slice(&[red, green, blue, if covered { alpha } else { 0 }]);
        }
    }
    RasterImage::new(STAR_RESOLUTION, STAR_RESOLUTION, pixels)
        .expect("square raster with matching pixel count")
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("rating sizes are non-negative and not NaN")
}

#[cfg(test)]
#[allow(clippy::float_cmp, clippy::cast_precision_loss)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_core::{KeyCode, Modifiers, PointerButtons, PointerEvent};
    use drawen_render::{DisplayCommand, DisplayList};
    use drawen_ui::UiRuntime;

    use super::*;

    fn viewport() -> Constraints {
        Constraints::UNBOUNDED
    }

    fn key(key: NamedKey) -> InputEvent {
        InputEvent::KeyDown(KeyEvent {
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

    /// The center of star `index` (zero-based) in the default layout.
    fn star_point(index: usize, left_half: bool) -> Point {
        let x =
            PADDING + index as f32 * (STAR_SIDE + STAR_GAP) + if left_half { 4.0 } else { 16.0 };
        Point::new(x, PADDING + STAR_SIDE / 2.0)
    }

    fn click(runtime: &mut UiRuntime, index: usize, left_half: bool) {
        let point = star_point(index, left_half);
        let _ = runtime.dispatch_event(&pointer(point, false));
        let _ = runtime.dispatch_event(&pointer(point, true));
    }

    fn focused(rating: Rating) -> UiRuntime {
        let mut runtime = UiRuntime::new(rating);
        runtime.layout(viewport()).expect("layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("rating focuses");
        runtime
    }

    #[test]
    fn layout_sizes_the_row_and_paints_one_image_per_star() {
        let rating = Rating::new().with_value(3.0);
        let mut runtime = UiRuntime::new(rating);
        let result = runtime.layout(viewport()).expect("layout succeeds");
        // 2*2 + 5*20 + 4*4 = 120 wide, 24 tall.
        assert_eq!(result.size(), size(120.0, 24.0));

        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        let images = list
            .commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::DrawImage { .. }))
            .count();
        assert_eq!(images, 5);
    }

    #[test]
    fn clicks_set_full_and_half_values() {
        let rating = Rating::new();
        let value = rating.value();
        let mut runtime = focused(rating);
        click(&mut runtime, 2, false);
        assert_eq!(value.get(), 3.0);

        let rating = Rating::new().with_half_steps(true);
        let value = rating.value();
        let mut runtime = focused(rating);
        click(&mut runtime, 2, true);
        assert_eq!(value.get(), 2.5);
        click(&mut runtime, 2, false);
        assert_eq!(value.get(), 3.0);
    }

    #[test]
    fn release_outside_the_pressed_star_cancels() {
        let rating = Rating::new();
        let value = rating.value();
        let mut runtime = focused(rating);
        let down = star_point(1, false);
        let up = star_point(3, false);
        let _ = runtime.dispatch_event(&pointer(down, false));
        let _ = runtime.dispatch_event(&pointer(up, true));
        assert_eq!(value.get(), 0.0);
    }

    #[test]
    fn keys_step_home_and_end() {
        let rating = Rating::new().with_half_steps(true);
        let value = rating.value();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = rating.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |value| changes.borrow_mut().push(*value)
        });
        let mut runtime = focused(rating);

        let _ = runtime.dispatch_event(&key(NamedKey::ArrowRight));
        assert_eq!(value.get(), 0.5);
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowRight));
        assert_eq!(value.get(), 1.0);
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowLeft));
        assert_eq!(value.get(), 0.5);
        let _ = runtime.dispatch_event(&key(NamedKey::End));
        assert_eq!(value.get(), 5.0);
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowRight)); // clamped
        assert_eq!(value.get(), 5.0);
        let _ = runtime.dispatch_event(&key(NamedKey::Home));
        assert_eq!(value.get(), 0.0);
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowLeft)); // clamped
        assert_eq!(value.get(), 0.0);
        assert_eq!(*changes.borrow(), vec![0.5, 1.0, 0.5, 5.0, 0.0]);
    }

    #[test]
    fn writes_clamp_and_quantize() {
        let rating = Rating::new().with_half_steps(true);
        let value = rating.value();
        let property_changes = Rc::new(RefCell::new(Vec::new()));
        let user_changes = Rc::new(RefCell::new(Vec::new()));
        let _property = value.subscribe({
            let property_changes = Rc::clone(&property_changes);
            move |value| property_changes.borrow_mut().push(*value)
        });
        let _user = rating.changed().subscribe({
            let user_changes = Rc::clone(&user_changes);
            move |value| user_changes.borrow_mut().push(*value)
        });
        let mut runtime = focused(rating);

        value.set(3.7);
        assert_eq!(value.get(), 3.5);
        value.set(99.0);
        assert_eq!(value.get(), 5.0);
        value.set(f32::NAN);
        assert_eq!(value.get(), 0.0);
        assert_eq!(property_changes.borrow().len(), 3);
        assert!(user_changes.borrow().is_empty());

        click(&mut runtime, 0, false);
        assert_eq!(value.get(), 1.0);
        assert_eq!(user_changes.borrow().len(), 1);
    }

    #[test]
    fn bound_value_follows_application_state() {
        let state = Property::new(2.0);
        let rating = Rating::new();
        let value = rating.value();
        let mut runtime = UiRuntime::new(rating);
        let _binding = runtime.bind(&value, &state);
        runtime.layout(viewport()).expect("layout succeeds");
        assert_eq!(value.get(), 2.0);

        state.set(4.4);
        assert_eq!(value.get(), 4.0);
    }

    #[test]
    fn half_paint_records_a_clipped_fill() {
        let rating = Rating::new().with_half_steps(true).with_value(2.5);
        let mut runtime = UiRuntime::new(rating);
        runtime.layout(viewport()).expect("layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        // Three full images (two filled, one empty) plus the clipped pair.
        let images = list
            .commands()
            .iter()
            .filter(|command| matches!(command, DisplayCommand::DrawImage { .. }))
            .count();
        assert_eq!(images, 6);
        assert!(
            list.commands()
                .iter()
                .any(|command| matches!(command, DisplayCommand::PushClip { .. }))
        );
    }

    #[test]
    fn narrow_width_scales_stars_to_fit_bounds() {
        let rating = Rating::new().with_max(10);
        let mut runtime = UiRuntime::new(rating);
        let narrow = Constraints::new(Size::ZERO, size(100.0, f32::INFINITY)).expect("constraints");
        runtime.layout(narrow).expect("layout succeeds");
        let root = runtime
            .widget_as::<Rating>(runtime.root())
            .expect("root is Rating");
        let last = root.cell_rect(9, Point::ZERO);
        assert!(last.right() <= 100.0 - PADDING + 0.001);
        assert!(root.star_side < STAR_SIDE);
    }

    #[test]
    fn cache_reuses_stars_across_layouts() {
        let mut rating = Rating::new();
        let environment = UiEnvironment::default();
        let theme = environment.theme();
        let filled = theme.accent();
        let empty = theme.foreground().with_alpha(0.3);
        assert_eq!(rating.cache_stats(), RatingCacheStats::default());

        rating.refresh_stars(filled, empty);
        let first = rating.cache_stats();
        assert_eq!(first.misses, 1);
        assert_eq!(
            first.bytes,
            2 * STAR_RESOLUTION as usize * STAR_RESOLUTION as usize * 4
        );
        assert!(first.bytes <= STAR_BUDGET);

        rating.refresh_stars(filled, empty);
        assert_eq!(rating.cache_stats().hits, 1);
        assert_eq!(rating.cache_stats().misses, 1);

        rating.refresh_stars(Color::WHITE, empty);
        assert_eq!(rating.cache_stats().misses, 2);
    }

    #[test]
    fn accessibility_parses_and_steps() {
        let mut rating = Rating::new().with_half_steps(true);
        assert!(rating.accessibility_action(&AccessibilityAction::SetValue("3.7".into())));
        assert_eq!(rating.value().get(), 3.5);
        assert!(!rating.accessibility_action(&AccessibilityAction::SetValue("nope".into())));
        assert!(rating.accessibility_action(&AccessibilityAction::Increment));
        assert_eq!(rating.value().get(), 4.0);
        assert!(rating.accessibility_action(&AccessibilityAction::Decrement));
        assert_eq!(rating.value().get(), 3.5);
        assert_eq!(rating.accessibility().value.as_deref(), Some("3.5/5"));
    }

    #[test]
    fn star_raster_covers_the_center_and_leaves_corners_clear() {
        let image = star_raster(Color::WHITE, false);
        let side = STAR_RESOLUTION as usize;
        let center = ((side / 2) * side + side / 2) * 4;
        assert_eq!(image.pixels()[center + 3], 255);
        assert_eq!(image.pixels()[3], 0); // top-left corner
        let outline = star_raster(Color::WHITE, true);
        assert_eq!(outline.pixels()[center + 3], 0); // hollow center
    }
}
