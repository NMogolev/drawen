//! A color picker with saturation/value, hue, and alpha surfaces.

use std::sync::Arc;

use drawen_core::{
    Color, Constraints, CornerRadii, FocusChanged, InputEvent, Key, KeyEvent, Modifiers, NamedKey,
    Point, PointerButton, PointerId, Rect, Size,
};
use drawen_render::{PaintContext, RasterImage, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, DssStyle, EventContext, EventPhase, EventStatus, LayoutContext,
    LayoutResult, Property, PropertyRegistration, Signal, StyleTarget, UiEnvironment, Widget,
};

use crate::color_swatch::{format_hex, normalize_color, paint_checkerboard, paint_color_swatch};
use crate::text_editor::TextEditor;

const DEFAULT_WIDTH: f32 = 220.0;
const PADDING: f32 = 8.0;
const GAP: f32 = 6.0;
const STRIP_HEIGHT: f32 = 12.0;
const HEX_HEIGHT: f32 = 24.0;
const PALETTE_HEIGHT: f32 = 16.0;
const PALETTE_GAP: f32 = 4.0;
const PREVIEW_SIDE: f32 = 16.0;
const HEX_DIGITS: usize = 8;
/// The saturation/value raster is a single-entry cache keyed by hue; its
/// resolution is capped so one entry always fits this byte budget.
const SV_BUDGET: usize = 64 * 1024;
const SV_SIDE: u32 = 128;
const HUE_SAMPLES: u32 = 256;
const ALPHA_STRIPS: u32 = 24;

/// Statistics for the color picker's raster caches.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ColorPickerCacheStats {
    /// Layouts that reused the cached saturation/value raster.
    pub hits: u64,
    /// Layouts that regenerated the saturation/value raster.
    pub misses: u64,
    /// Bytes currently held by the cached rasters.
    pub bytes: usize,
}

/// The interactive surfaces of a [`ColorPicker`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Region {
    Sv,
    Hue,
    Alpha,
    Hex,
    Palette(usize),
}

/// A color picker with a saturation/value square, hue and alpha strips, an
/// editable hex field, and a clickable palette.
///
/// Dragging the square edits saturation (horizontal) and value (vertical);
/// the hue and alpha strips are one-dimensional drags. The hex field accepts
/// `RRGGBB` and `RRGGBBAA` digits, committing on Enter or focus loss and
/// reverting on Escape. Clicking a palette swatch selects that color. With
/// the hex field inactive, `ArrowLeft`/`ArrowRight` rotate the hue and
/// `ArrowUp`/`ArrowDown` adjust value; Enter activates the hex field.
///
/// The value is a [`Property<Color>`]: bind application state with
/// `runtime.bind(&picker.color(), &state.tint)`. Every write clamps components
/// into `0.0..=1.0`, including `UiRuntime::bind` copies. [`Self::changed`]
/// fires only on user interaction. The saturation/value square is a cached
/// raster regenerated only when the hue changes; [`Self::cache_stats`]
/// reports its hits, misses, and byte usage.
pub struct ColorPicker {
    color: Property<Color>,
    committed: Color,
    changed: Signal<Color>,
    hue: f32,
    saturation: f32,
    value: f32,
    alpha: f32,
    palette: Vec<Color>,
    palette_columns: Option<usize>,
    editor: TextEditor,
    hex_active: bool,
    focused: bool,
    drag: Option<(PointerId, Region)>,
    pressed_palette: Option<(PointerId, usize)>,
    viewport: Size,
    sv_rect: Rect,
    hue_rect: Rect,
    alpha_rect: Rect,
    hex_rect: Rect,
    palette_cells: Vec<Rect>,
    sv_key: Option<u16>,
    sv_image: Option<Arc<RasterImage>>,
    hue_image: Option<Arc<RasterImage>>,
    cache_hits: u64,
    cache_misses: u64,
    hex_layout: TextLayout,
    text_style: TextStyle,
}

impl ColorPicker {
    /// Creates a picker valued at opaque red with the default palette.
    #[must_use]
    pub fn new() -> Self {
        Self::with_color(Color::rgb(1.0, 0.0, 0.0))
    }

    /// Creates a picker valued at `color`, clamping its components.
    #[must_use]
    pub fn with_color(color: Color) -> Self {
        let color = normalize_color(color);
        let (hue, saturation, value) = rgb_to_hsv(color, 0.0);
        Self {
            color: Property::normalized(color, normalize_color),
            committed: color,
            changed: Signal::new(),
            hue,
            saturation,
            value,
            alpha: color.alpha,
            palette: default_palette(),
            palette_columns: None,
            editor: TextEditor::with_text(false, hex_digits(color)),
            hex_active: false,
            focused: false,
            drag: None,
            pressed_palette: None,
            viewport: Size::ZERO,
            sv_rect: empty_rect(),
            hue_rect: empty_rect(),
            alpha_rect: empty_rect(),
            hex_rect: empty_rect(),
            palette_cells: Vec::new(),
            sv_key: None,
            sv_image: None,
            hue_image: None,
            cache_hits: 0,
            cache_misses: 0,
            hex_layout: empty_layout(),
            text_style: TextStyle::new(1.0, Color::BLACK),
        }
    }

    /// Returns this picker with an explicit palette. An empty palette hides
    /// the palette row.
    #[must_use]
    pub fn with_palette(mut self, palette: Vec<Color>) -> Self {
        self.palette = palette.into_iter().map(normalize_color).collect();
        self
    }

    /// Returns this picker with an explicit maximum number of swatches per
    /// palette row. Values below `1` are clamped to `1`. When the available
    /// width cannot fit `columns` swatches, the palette still wraps to stay
    /// inside the picker's bounds.
    #[must_use]
    pub fn with_palette_columns(mut self, columns: usize) -> Self {
        self.palette_columns = Some(columns.max(1));
        self
    }

    /// Returns the color property shared with this picker.
    ///
    /// Every write clamps components into `0.0..=1.0` (non-finite components
    /// become zero), including `UiRuntime::bind` copies. The property's
    /// `changed` signal fires on every write; [`Self::changed`] fires only on
    /// user interaction. Read the scalar with `picker.color().get()`.
    pub fn color(&self) -> Property<Color> {
        self.color.clone()
    }

    /// Returns a signal emitted when a user drag, palette pick, hex commit,
    /// or key step changes the color.
    #[must_use]
    pub fn changed(&self) -> Signal<Color> {
        self.changed.clone()
    }

    /// Returns the palette swatches.
    #[must_use]
    pub fn palette(&self) -> &[Color] {
        &self.palette
    }

    /// Returns the explicit palette column cap, or `None` when swatches wrap
    /// automatically to fit the available width.
    #[must_use]
    pub fn palette_columns(&self) -> Option<usize> {
        self.palette_columns
    }

    /// Replaces the palette swatches. An empty palette hides the palette area.
    pub fn set_palette(&mut self, palette: Vec<Color>) {
        self.palette = palette.into_iter().map(normalize_color).collect();
        self.pressed_palette = None;
    }

    /// Sets or clears the explicit palette column cap. `Some(0)` is clamped
    /// to `Some(1)`.
    pub fn set_palette_columns(&mut self, columns: Option<usize>) {
        self.palette_columns = columns.map(|value| value.max(1));
    }

    /// Replaces the committed color without emitting [`Self::changed`].
    /// Components are clamped; any partial hex entry is discarded.
    pub fn set_color(&mut self, color: Color) {
        let color = normalize_color(color);
        self.committed = color;
        self.color.set(color);
        self.adopt_hsv(color);
        self.editor.set_text(hex_digits(color));
    }

    /// Returns statistics for the saturation/value raster cache.
    #[must_use]
    pub fn cache_stats(&self) -> ColorPickerCacheStats {
        ColorPickerCacheStats {
            hits: self.cache_hits,
            misses: self.cache_misses,
            bytes: self
                .sv_image
                .as_ref()
                .map_or(0, |image| image.pixels().len())
                + self
                    .hue_image
                    .as_ref()
                    .map_or(0, |image| image.pixels().len()),
        }
    }

    /// Applies an external property write (a binding copy or direct `set`) to
    /// the editing state. User edits leave the property equal to `committed`,
    /// so this is a no-op mid-drag and preserves the hue of grays.
    fn reconcile_color(&mut self) {
        let stored = self.color.get();
        if stored != self.committed {
            self.committed = stored;
            self.adopt_hsv(stored);
            self.editor.set_text(hex_digits(stored));
        }
    }

    fn adopt_hsv(&mut self, color: Color) {
        let (hue, saturation, value) = rgb_to_hsv(color, self.hue);
        self.hue = hue;
        self.saturation = saturation;
        self.value = value;
        self.alpha = color.alpha;
    }

    /// Commits `color` as the new value, notifying user listeners when it
    /// differs. The hex display follows unless the user is editing it.
    fn apply_color(&mut self, color: Color, context: &mut EventContext<'_>, user: bool) {
        let color = normalize_color(color);
        let changed = color != self.committed;
        self.committed = color;
        self.color.set(color);
        if !self.hex_active {
            self.editor.set_text(hex_digits(color));
        }
        if user && changed {
            self.changed.emit(&color);
        }
        context.request_layout();
    }

    fn apply_hsv(&mut self, context: &mut EventContext<'_>, user: bool) {
        let color = hsv_to_rgb(self.hue, self.saturation, self.value).with_alpha(self.alpha);
        self.apply_color(color, context, user);
    }

    /// Commits the hex entry, reverting the field when it does not parse.
    fn commit_hex(&mut self, context: &mut EventContext<'_>) {
        let text = format!("#{}", self.editor.text());
        if let Some(color) = parse_hex(&text) {
            self.adopt_hsv(color);
            self.apply_color(color, context, true);
        } else {
            self.editor.set_text(hex_digits(self.committed));
            context.request_layout();
        }
    }

    fn type_hex(&mut self, text: &str, context: &mut EventContext<'_>) {
        let selected = self.editor.selected_text().map_or(0, str::len);
        let capacity = HEX_DIGITS - (self.editor.text().len() - selected).min(HEX_DIGITS);
        let filtered: String = text
            .chars()
            .filter(char::is_ascii_hexdigit)
            .take(capacity)
            .collect();
        if filtered.is_empty() {
            return;
        }
        if self.editor.insert(&filtered) {
            context.request_layout();
        }
    }

    fn update_drag(&mut self, region: Region, position: Point, context: &mut EventContext<'_>) {
        match region {
            Region::Sv => {
                self.saturation = fraction_x(position.x, self.sv_rect);
                self.value = 1.0 - fraction_y(position.y, self.sv_rect);
            }
            Region::Hue => {
                self.hue = (fraction_x(position.x, self.hue_rect) * 360.0).min(359.999);
            }
            Region::Alpha => {
                self.alpha = fraction_x(position.x, self.alpha_rect);
            }
            _ => return,
        }
        self.apply_hsv(context, true);
    }

    fn region_at(&self, position: Point) -> Option<Region> {
        if contains(self.sv_rect, position) {
            return Some(Region::Sv);
        }
        if contains(self.hue_rect, position) {
            return Some(Region::Hue);
        }
        if contains(self.alpha_rect, position) {
            return Some(Region::Alpha);
        }
        if contains(self.hex_rect, position) {
            return Some(Region::Hex);
        }
        self.palette_cells
            .iter()
            .position(|cell| contains(*cell, position))
            .map(Region::Palette)
    }

    fn hit_test_caret(&self, position: Point) -> usize {
        let origin = Point::new(
            self.hex_rect.origin.x + PREVIEW_SIDE + GAP,
            self.hex_rect.origin.y,
        );
        let byte = self
            .hex_layout
            .byte_at_point(Point::new(position.x - origin.x, position.y - origin.y));
        byte.saturating_sub(1).min(self.editor.text().len())
    }

    /// Regenerates the saturation/value raster when the hue key changes; the
    /// single entry is evicted by replacement and always fits `SV_BUDGET`.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn refresh_sv_raster(&mut self) {
        let key = (self.hue.rem_euclid(360.0) * 2.0).round() as u16;
        if self.sv_key == Some(key) && self.sv_image.is_some() {
            self.cache_hits += 1;
            return;
        }
        self.sv_key = Some(key);
        self.sv_image = Some(Arc::new(sv_raster(self.hue)));
        self.cache_misses += 1;
    }

    fn relayout(&mut self, environment: &UiEnvironment, style: &DssStyle) {
        let font = environment.font_for(style);
        self.text_style =
            TextStyle::new_with_font(font, style.foreground_or(environment.theme().foreground()));
        self.hex_layout = environment.text_shaper().layout(
            &format!("#{}", self.editor.text()),
            &self.text_style,
            None,
        );
        if self.hue_image.is_none() {
            self.hue_image = Some(Arc::new(hue_raster()));
        }
        self.refresh_sv_raster();
    }
}

impl Default for ColorPicker {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for ColorPicker {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.color);
    }

    #[allow(clippy::cast_precision_loss)]
    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        self.reconcile_color();
        let style = context.style();
        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width()
        } else {
            DEFAULT_WIDTH
        };
        let clamped_width = constraints.constrain(size(width, 0.0)).width();
        let inner = (clamped_width - PADDING * 2.0).max(1.0);
        let swatch_side = PALETTE_HEIGHT.min(inner);
        let palette_cols =
            effective_palette_columns(self.palette.len(), inner, swatch_side, self.palette_columns);
        let palette_rows = if palette_cols == 0 {
            0
        } else {
            self.palette.len().div_ceil(palette_cols)
        };
        let palette_height = if palette_rows == 0 {
            0.0
        } else {
            palette_rows as f32 * swatch_side + (palette_rows - 1) as f32 * PALETTE_GAP
        };
        let has_palette = palette_rows > 0;
        let fixed = PADDING * 2.0
            + GAP * (3.0 + f32::from(has_palette))
            + STRIP_HEIGHT * 2.0
            + HEX_HEIGHT
            + palette_height;
        let mut sv_side = inner;
        if max.height().is_finite() {
            sv_side = sv_side.min((max.height() - fixed).max(24.0));
        }
        self.viewport = constraints.constrain(size(clamped_width, fixed + sv_side));
        let inner = (self.viewport.width() - PADDING * 2.0).max(1.0);
        let sv_height = (self.viewport.height() - fixed).max(1.0);
        let mut y = PADDING;
        self.sv_rect = Rect::new(Point::new(PADDING, y), size(inner, sv_height));
        y += sv_height + GAP;
        self.hue_rect = Rect::new(Point::new(PADDING, y), size(inner, STRIP_HEIGHT));
        y += STRIP_HEIGHT + GAP;
        self.alpha_rect = Rect::new(Point::new(PADDING, y), size(inner, STRIP_HEIGHT));
        y += STRIP_HEIGHT + GAP;
        self.hex_rect = Rect::new(Point::new(PADDING, y), size(inner, HEX_HEIGHT));
        y += HEX_HEIGHT + GAP;
        self.palette_cells = self
            .palette
            .iter()
            .enumerate()
            .map(|(index, _)| {
                let col = index % palette_cols;
                let row = index / palette_cols;
                Rect::new(
                    Point::new(
                        PADDING + col as f32 * (swatch_side + PALETTE_GAP),
                        y + row as f32 * (swatch_side + PALETTE_GAP),
                    ),
                    size(swatch_side, swatch_side),
                )
            })
            .collect();
        self.relayout(context.environment(), &style);
        LayoutResult::new(self.viewport)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("color-picker")
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.paint_styled(context, environment, bounds, &DssStyle::default());
    }

    #[allow(clippy::cast_precision_loss, clippy::too_many_lines)]
    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        let theme = environment.theme();
        let accent = style.accent_or(theme.accent());
        let foreground = style.foreground_or(theme.foreground());
        let border = style.border.map_or(theme.border(), |border| border.color);
        let offset = bounds.origin;
        let moved = |rect: Rect| {
            Rect::new(
                Point::new(rect.origin.x + offset.x, rect.origin.y + offset.y),
                rect.size,
            )
        };
        let radius = style.corner_radius_or(theme.corner_radius());
        let bg = style.background_or(theme.surface());
        if !crate::glass::try_paint_glass_panel(context, bounds, radius, bg, theme) {
            context.fill_rounded_rect(bounds, radius, bg);
        }
        context.stroke_rounded_rect(
            bounds,
            crate::glass::glass_corners(radius, theme),
            1.0,
            border,
        );

        // Saturation/value square with a ring marker at (s, 1 - v).
        let sv = moved(self.sv_rect);
        if let Some(image) = &self.sv_image {
            context.draw_image(Arc::clone(image), sv);
        }
        let marker = Point::new(
            sv.origin.x + self.saturation * sv.size.width(),
            sv.origin.y + (1.0 - self.value) * sv.size.height(),
        );
        paint_ring_marker(context, marker);

        // Hue strip with a vertical bar marker.
        let hue = moved(self.hue_rect);
        if let Some(image) = &self.hue_image {
            context.draw_image(Arc::clone(image), hue);
        }
        paint_bar_marker(
            context,
            hue.origin.x + self.hue.rem_euclid(360.0) / 360.0 * hue.size.width(),
            hue,
        );

        // Alpha strip: checkerboard under a transparent-to-opaque fade.
        let alpha = moved(self.alpha_rect);
        paint_checkerboard(context, alpha);
        let rgb = self.committed.with_alpha(1.0);
        let strip_width = alpha.size.width() / ALPHA_STRIPS as f32;
        context.with_clip(alpha, |context| {
            for index in 0..ALPHA_STRIPS {
                let fraction = index as f32 / (ALPHA_STRIPS - 1) as f32;
                let x = alpha.origin.x + index as f32 * strip_width;
                let width = if index + 1 == ALPHA_STRIPS {
                    alpha.right() - x
                } else {
                    strip_width
                };
                context.fill_rect(
                    Rect::new(
                        Point::new(x, alpha.origin.y),
                        size(width, alpha.size.height()),
                    ),
                    rgb.with_alpha(fraction),
                );
            }
        });
        paint_bar_marker(
            context,
            alpha.origin.x + self.alpha * alpha.size.width(),
            alpha,
        );

        // Hex row: preview swatch, then the editable `#RRGGBBAA` text.
        let hex = moved(self.hex_rect);
        let preview = Rect::new(
            Point::new(
                hex.origin.x,
                hex.origin.y + (HEX_HEIGHT - PREVIEW_SIDE) / 2.0,
            ),
            size(PREVIEW_SIDE, PREVIEW_SIDE),
        );
        paint_color_swatch(
            context,
            preview,
            self.committed,
            CornerRadii::all(2.0),
            border,
        );
        let text_origin = Point::new(
            hex.origin.x + PREVIEW_SIDE + GAP,
            hex.origin.y + (HEX_HEIGHT - self.hex_layout.size().height()) / 2.0,
        );
        let layout = if self.hex_layout.color() == foreground {
            self.hex_layout.clone()
        } else {
            self.hex_layout.clone().with_color(foreground)
        };
        if self.hex_active && self.editor.has_selection() {
            let selection = self.editor.selection();
            for rect in layout.selection_rects((selection.start + 1)..(selection.end + 1)) {
                context.fill_rect(
                    Rect::new(
                        Point::new(rect.origin.x + text_origin.x, rect.origin.y + text_origin.y),
                        rect.size,
                    ),
                    theme.selection(),
                );
            }
        }
        context.draw_text(layout.clone(), text_origin);
        if self.focused && self.hex_active {
            let caret = layout.caret_rect(self.editor.focus() + 1, 1.0);
            context.fill_rect(
                Rect::new(
                    Point::new(caret.origin.x + text_origin.x, text_origin.y),
                    size(1.0, HEX_HEIGHT - 4.0),
                ),
                accent,
            );
        }

        // Palette grid: clickable swatches, the selected one ringed. Clipped
        // to the picker bounds so an extreme height constraint never bleeds.
        if !self.palette_cells.is_empty() {
            context.with_clip(bounds, |context| {
                for (index, cell) in self.palette_cells.iter().enumerate() {
                    let cell = moved(*cell);
                    let color = self.palette[index];
                    paint_color_swatch(context, cell, color, CornerRadii::all(2.0), border);
                    if color == self.committed {
                        context.stroke_rounded_rect(cell, 2.0, 2.0, accent);
                    }
                }
            });
        }
    }

    #[allow(clippy::too_many_lines)]
    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        self.reconcile_color();
        match event {
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                context.request_focus();
                let Some(region) = self.region_at(pointer.position) else {
                    return EventStatus::Ignored;
                };
                context.capture_pointer(pointer.pointer_id);
                match region {
                    Region::Palette(index) => {
                        self.hex_active = false;
                        self.pressed_palette = Some((pointer.pointer_id, index));
                    }
                    Region::Hex => {
                        self.hex_active = true;
                        let caret = self.hit_test_caret(pointer.position);
                        if pointer.modifiers.contains(Modifiers::SHIFT) {
                            self.editor.move_to(caret, true);
                        } else {
                            self.editor.set_caret(caret);
                        }
                        self.drag = Some((pointer.pointer_id, Region::Hex));
                    }
                    Region::Sv | Region::Hue | Region::Alpha => {
                        self.hex_active = false;
                        self.drag = Some((pointer.pointer_id, region));
                        self.update_drag(region, pointer.position, context);
                    }
                }
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerMove(pointer) => {
                let Some((id, region)) = self.drag else {
                    return EventStatus::Ignored;
                };
                if id != pointer.pointer_id
                    || !pointer.buttons.contains_button(PointerButton::Primary)
                {
                    return EventStatus::Ignored;
                }
                if region == Region::Hex {
                    let caret = self.hit_test_caret(pointer.position);
                    self.editor.move_to(caret, true);
                    context.request_redraw();
                } else {
                    self.update_drag(region, pointer.position, context);
                }
                EventStatus::Handled
            }
            InputEvent::PointerUp(pointer) => {
                if let Some((id, index)) = self.pressed_palette.take() {
                    context.release_pointer(pointer.pointer_id);
                    if id == pointer.pointer_id
                        && self.region_at(pointer.position) == Some(Region::Palette(index))
                    {
                        let color = self.palette[index];
                        self.adopt_hsv(color);
                        self.apply_color(color, context, true);
                    }
                    context.request_redraw();
                    return EventStatus::Handled;
                }
                if let Some((id, _)) = self.drag
                    && id == pointer.pointer_id
                {
                    self.drag = None;
                    context.release_pointer(pointer.pointer_id);
                    context.request_redraw();
                    return EventStatus::Handled;
                }
                EventStatus::Ignored
            }
            InputEvent::PointerCancel(pointer) => {
                self.drag = None;
                self.pressed_palette = None;
                context.release_pointer(pointer.pointer_id);
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::TextInput(text) => {
                if self.hex_active {
                    self.type_hex(text, context);
                    EventStatus::Handled
                } else {
                    EventStatus::Ignored
                }
            }
            InputEvent::KeyDown(key) => self.handle_key(context, key),
            InputEvent::FocusChanged(FocusChanged { focused }) => {
                self.focused = *focused == Some(context.current_target());
                if !self.focused && self.hex_active {
                    self.commit_hex(context);
                }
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
            .with_value(format_hex(self.committed))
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
                let Some(color) = parse_hex(value) else {
                    return false;
                };
                self.set_color(color);
                true
            }
            AccessibilityAction::Increment => {
                self.hue = (self.hue + 1.0).rem_euclid(360.0);
                self.apply_hsv_state(true)
            }
            AccessibilityAction::Decrement => {
                self.hue = (self.hue - 1.0).rem_euclid(360.0);
                self.apply_hsv_state(true)
            }
            _ => false,
        }
    }
}

impl ColorPicker {
    /// Applies the editing HSV state without an event context (accessibility).
    fn apply_hsv_state(&mut self, user: bool) -> bool {
        let color = hsv_to_rgb(self.hue, self.saturation, self.value).with_alpha(self.alpha);
        let color = normalize_color(color);
        let changed = color != self.committed;
        self.committed = color;
        self.color.set(color);
        if !self.hex_active {
            self.editor.set_text(hex_digits(color));
        }
        if user && changed {
            self.changed.emit(&color);
        }
        changed
    }

    fn handle_key(&mut self, context: &mut EventContext<'_>, key: &KeyEvent) -> EventStatus {
        if self.hex_active {
            return self.handle_hex_key(context, key);
        }
        match key.key {
            Key::Named(NamedKey::ArrowLeft) => {
                self.hue = (self.hue - 2.0).rem_euclid(360.0);
                self.apply_hsv(context, true);
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowRight) => {
                self.hue = (self.hue + 2.0).rem_euclid(360.0);
                self.apply_hsv(context, true);
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowUp) => {
                self.value = (self.value + 0.02).min(1.0);
                self.apply_hsv(context, true);
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowDown) => {
                self.value = (self.value - 0.02).max(0.0);
                self.apply_hsv(context, true);
                EventStatus::Handled
            }
            Key::Named(NamedKey::Enter) => {
                self.hex_active = true;
                self.editor.set_caret(self.editor.text().len());
                context.request_redraw();
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn handle_hex_key(&mut self, context: &mut EventContext<'_>, key: &KeyEvent) -> EventStatus {
        let shift = key.modifiers.contains(Modifiers::SHIFT);
        let control = key.modifiers.contains(Modifiers::CONTROL);
        match key.key {
            Key::Named(NamedKey::Enter) => {
                self.commit_hex(context);
                EventStatus::Handled
            }
            Key::Named(NamedKey::Escape) => {
                self.editor.set_text(hex_digits(self.committed));
                context.request_layout();
                EventStatus::Handled
            }
            Key::Named(NamedKey::Backspace) => {
                if self.editor.backspace(control) {
                    context.request_layout();
                }
                EventStatus::Handled
            }
            Key::Named(NamedKey::Delete) => {
                if self.editor.delete(control) {
                    context.request_layout();
                }
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowLeft) => {
                self.editor.move_horizontal(false, control, shift);
                context.request_redraw();
                EventStatus::Handled
            }
            Key::Named(NamedKey::ArrowRight) => {
                self.editor.move_horizontal(true, control, shift);
                context.request_redraw();
                EventStatus::Handled
            }
            Key::Named(NamedKey::Home) => {
                self.editor.move_to(0, shift);
                context.request_redraw();
                EventStatus::Handled
            }
            Key::Named(NamedKey::End) => {
                self.editor.move_to(self.editor.text().len(), shift);
                context.request_redraw();
                EventStatus::Handled
            }
            Key::Character(ref character) if control && character.eq_ignore_ascii_case("a") => {
                self.editor.select_all();
                context.request_redraw();
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }
}

/// Converts HSV (hue in degrees, saturation and value in `0.0..=1.0`) to an
/// opaque sRGB color.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn hsv_to_rgb(hue: f32, saturation: f32, value: f32) -> Color {
    let hue = hue.rem_euclid(360.0) / 60.0;
    let chroma = value * saturation;
    let secondary = chroma * (1.0 - (hue % 2.0 - 1.0).abs());
    let (red, green, blue) = match hue as u32 {
        0 => (chroma, secondary, 0.0),
        1 => (secondary, chroma, 0.0),
        2 => (0.0, chroma, secondary),
        3 => (0.0, secondary, chroma),
        4 => (secondary, 0.0, chroma),
        _ => (chroma, 0.0, secondary),
    };
    let match_value = value - chroma;
    Color::rgb(red + match_value, green + match_value, blue + match_value)
}

/// Converts an sRGB color to HSV, preserving `previous_hue` for grays so a
/// value drag does not snap the hue to zero.
// The max comparisons are exact by construction: `max` is one of the three
// components, so equality identifies which channel dominates without drift.
#[allow(clippy::float_cmp)]
fn rgb_to_hsv(color: Color, previous_hue: f32) -> (f32, f32, f32) {
    let max = color.red.max(color.green).max(color.blue);
    let min = color.red.min(color.green).min(color.blue);
    let delta = max - min;
    let saturation = if max <= f32::EPSILON {
        0.0
    } else {
        delta / max
    };
    let hue = if delta <= f32::EPSILON {
        previous_hue.rem_euclid(360.0)
    } else if max == color.red {
        60.0 * ((color.green - color.blue) / delta).rem_euclid(6.0)
    } else if max == color.green {
        60.0 * ((color.blue - color.red) / delta + 2.0)
    } else {
        60.0 * ((color.red - color.green) / delta + 4.0)
    };
    (hue.rem_euclid(360.0), saturation, max)
}

/// Parses `#RRGGBB` or `#RRGGBBAA` (the `#` is optional).
fn parse_hex(value: &str) -> Option<Color> {
    let text = value.trim().trim_start_matches('#');
    if text.len() != 6 && text.len() != 8 {
        return None;
    }
    let byte = |range: std::ops::Range<usize>| u8::from_str_radix(&text[range], 16).ok();
    let red = byte(0..2)?;
    let green = byte(2..4)?;
    let blue = byte(4..6)?;
    let alpha = if text.len() == 8 { byte(6..8)? } else { 255 };
    Some(Color::rgba8(red, green, blue, alpha))
}

/// The editor holds the eight hex digits without the `#` prefix.
fn hex_digits(color: Color) -> String {
    format_hex(color).trim_start_matches('#').to_string()
}

fn default_palette() -> Vec<Color> {
    [
        (0x00, 0x00, 0x00),
        (0xFF, 0xFF, 0xFF),
        (0x9E, 0x9E, 0x9E),
        (0xF4, 0x43, 0x36),
        (0xFF, 0x98, 0x00),
        (0xFF, 0xEB, 0x3B),
        (0x4C, 0xAF, 0x50),
        (0x00, 0xBC, 0xD4),
        (0x21, 0x96, 0xF3),
        (0x3F, 0x51, 0xB5),
        (0x9C, 0x27, 0xB0),
        (0xE9, 0x1E, 0x63),
    ]
    .into_iter()
    .map(|(red, green, blue)| Color::rgba8(red, green, blue, 255))
    .collect()
}

/// Builds the saturation/value raster for one hue: saturation grows to the
/// right, value grows upward.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn sv_raster(hue: f32) -> RasterImage {
    debug_assert_eq!(SV_SIDE as usize * SV_SIDE as usize * 4, SV_BUDGET);
    let mut pixels = Vec::with_capacity(SV_BUDGET);
    for y in 0..SV_SIDE {
        let value = 1.0 - y as f32 / (SV_SIDE - 1) as f32;
        for x in 0..SV_SIDE {
            let saturation = x as f32 / (SV_SIDE - 1) as f32;
            let color = hsv_to_rgb(hue, saturation, value);
            pixels.extend_from_slice(&[
                (color.red * 255.0).round() as u8,
                (color.green * 255.0).round() as u8,
                (color.blue * 255.0).round() as u8,
                255,
            ]);
        }
    }
    RasterImage::new(SV_SIDE, SV_SIDE, pixels).expect("square raster with matching pixel count")
}

/// Builds the one-row hue rainbow raster.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn hue_raster() -> RasterImage {
    let mut pixels = Vec::with_capacity(HUE_SAMPLES as usize * 4);
    for x in 0..HUE_SAMPLES {
        let color = hsv_to_rgb(x as f32 / HUE_SAMPLES as f32 * 360.0, 1.0, 1.0);
        pixels.extend_from_slice(&[
            (color.red * 255.0).round() as u8,
            (color.green * 255.0).round() as u8,
            (color.blue * 255.0).round() as u8,
            255,
        ]);
    }
    RasterImage::new(HUE_SAMPLES, 1, pixels).expect("one-row raster with matching pixel count")
}

/// Returns how many swatches fit on one row within `inner_width`, honoring
/// an explicit column cap while never overflowing the available width.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn effective_palette_columns(
    count: usize,
    inner_width: f32,
    swatch_side: f32,
    explicit: Option<usize>,
) -> usize {
    if count == 0 {
        return 0;
    }
    let pitch = (swatch_side + PALETTE_GAP).max(1.0);
    let fit = ((inner_width + PALETTE_GAP) / pitch).floor().max(1.0) as usize;
    let columns = explicit.map_or(fit, |requested| requested.clamp(1, fit));
    columns.min(count)
}

fn fraction_x(x: f32, rect: Rect) -> f32 {
    ((x - rect.origin.x) / rect.size.width().max(1.0)).clamp(0.0, 1.0)
}

fn fraction_y(y: f32, rect: Rect) -> f32 {
    ((y - rect.origin.y) / rect.size.height().max(1.0)).clamp(0.0, 1.0)
}

fn contains(rect: Rect, position: Point) -> bool {
    position.x >= rect.origin.x
        && position.x < rect.right()
        && position.y >= rect.origin.y
        && position.y < rect.bottom()
}

fn paint_ring_marker(context: &mut PaintContext<'_>, center: Point) {
    let outer = Rect::new(Point::new(center.x - 6.0, center.y - 6.0), size(12.0, 12.0));
    let inner = Rect::new(Point::new(center.x - 5.0, center.y - 5.0), size(10.0, 10.0));
    context.stroke_rounded_rect(outer, 6.0, 1.0, Color::BLACK.with_alpha(0.35));
    context.stroke_rounded_rect(inner, 5.0, 2.0, Color::WHITE);
}

fn paint_bar_marker(context: &mut PaintContext<'_>, center_x: f32, strip: Rect) {
    let bar = Rect::new(
        Point::new(center_x - 3.0, strip.origin.y - 2.0),
        size(6.0, strip.size.height() + 4.0),
    );
    context.stroke_rounded_rect(bar, 3.0, 2.0, Color::WHITE);
    context.stroke_rounded_rect(bar, 3.0, 1.0, Color::BLACK.with_alpha(0.35));
}

fn empty_rect() -> Rect {
    Rect::new(Point::new(0.0, 0.0), Size::ZERO)
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("color picker sizes are non-negative and not NaN")
}

fn empty_layout() -> TextLayout {
    drawen_render::FontdueTextShaper::ubuntu_light().layout(
        "",
        &TextStyle::new(1.0, Color::BLACK),
        None,
    )
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_core::{KeyCode, PointerButtons, PointerEvent};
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

    fn drag(runtime: &mut UiRuntime, from: Point, to: Point) {
        let _ = runtime.dispatch_event(&pointer(from, false));
        let _ = runtime.dispatch_event(&InputEvent::PointerMove(PointerEvent {
            pointer_id: PointerId(1),
            position: to,
            button: None,
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        }));
        let _ = runtime.dispatch_event(&pointer(to, true));
        runtime.layout(viewport()).expect("relayout after drag");
    }

    fn laid_out(picker: ColorPicker) -> UiRuntime {
        let mut runtime = UiRuntime::new(picker);
        runtime.layout(viewport()).expect("layout succeeds");
        runtime
    }

    #[test]
    fn layout_stacks_the_surfaces_and_caches_rasters() {
        let picker = ColorPicker::new();
        let mut runtime = laid_out(picker);
        let bounds = runtime.bounds(runtime.root()).expect("picker has bounds");
        // Default width is 220 (inner 204): 10 swatches fit per row, so the
        // 12-swatch default palette wraps to 2 rows (16 + 4 + 16 = 36).
        // 8 + 204 + 6 + 12 + 6 + 12 + 6 + 24 + 6 + 36 + 8 = 328.
        assert_eq!(bounds.size, size(220.0, 328.0));

        let mut list = drawen_render::DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        let images = list
            .commands()
            .iter()
            .filter(|command| matches!(command, drawen_render::DisplayCommand::DrawImage { .. }))
            .count();
        assert_eq!(images, 2); // saturation/value square and hue strip
    }

    #[test]
    fn palette_wraps_to_fit_available_width() {
        // Default width 220 (inner 204): 10 + 2 rows, every swatch inside bounds.
        let mut runtime = laid_out(ColorPicker::new());
        let color = runtime
            .widget_as::<ColorPicker>(runtime.root())
            .expect("root is ColorPicker")
            .color();
        {
            let root = runtime
                .widget_as::<ColorPicker>(runtime.root())
                .expect("root is ColorPicker");
            assert_eq!(root.palette_cells.len(), 12);
            for cell in &root.palette_cells {
                assert!(cell.origin.x >= PADDING);
                assert!(cell.right() <= root.viewport.width() - PADDING + 0.001);
                assert!(cell.bottom() <= root.viewport.height() - PADDING + 0.001);
            }
            assert!(
                (root.palette_cells[10].origin.y - root.palette_cells[0].origin.y - 20.0).abs()
                    < 0.001
            );
            assert!((root.palette_cells[10].origin.x - PADDING).abs() < 0.001);
        }
        // Clicking the 11th swatch (index 10, purple) on row 2 selects it.
        let purple_pos = Point::new(8.0 + 8.0, 284.0 + 20.0 + 8.0);
        let _ = runtime.dispatch_event(&pointer(purple_pos, false));
        let _ = runtime.dispatch_event(&pointer(purple_pos, true));
        assert_eq!(color.get(), Color::rgba8(0x9C, 0x27, 0xB0, 255));

        // Narrow card 240 (inner 224): 11 + 1 rows, nothing overflows.
        let mut runtime = UiRuntime::new(ColorPicker::new());
        runtime
            .layout(Constraints::new(Size::ZERO, size(240.0, f32::INFINITY)).expect("constraints"))
            .expect("layout");
        let root = runtime
            .widget_as::<ColorPicker>(runtime.root())
            .expect("root is ColorPicker");
        assert_eq!(
            root.palette_cells[10].origin.y,
            root.palette_cells[0].origin.y
        );
        assert!(root.palette_cells[11].origin.y > root.palette_cells[0].origin.y);
        for cell in &root.palette_cells {
            assert!(cell.right() <= 240.0 - PADDING + 0.001);
        }

        // Wide enough (260, inner 244): all 12 fit on one single row.
        let mut runtime = UiRuntime::new(ColorPicker::new());
        runtime
            .layout(Constraints::new(Size::ZERO, size(260.0, f32::INFINITY)).expect("constraints"))
            .expect("layout");
        let root = runtime
            .widget_as::<ColorPicker>(runtime.root())
            .expect("root is ColorPicker");
        assert!(
            root.palette_cells
                .iter()
                .all(|cell| (cell.origin.y - root.palette_cells[0].origin.y).abs() < 0.001)
        );
        assert!(root.palette_cells[11].right() <= 260.0 - PADDING + 0.001);

        // Very narrow (120, inner 104): 5 columns -> 3 rows, nothing overflows.
        let mut runtime = UiRuntime::new(ColorPicker::new());
        runtime
            .layout(Constraints::new(Size::ZERO, size(120.0, f32::INFINITY)).expect("constraints"))
            .expect("layout");
        let root = runtime
            .widget_as::<ColorPicker>(runtime.root())
            .expect("root is ColorPicker");
        assert!((root.palette_cells[5].origin.x - PADDING).abs() < 0.001);
        assert!(root.palette_cells[10].origin.y > root.palette_cells[5].origin.y);
        for cell in &root.palette_cells {
            assert!(cell.right() <= 120.0 - PADDING + 0.001);
        }

        // Empty palette hides the palette area completely.
        let mut picker = ColorPicker::new();
        picker.set_palette(Vec::new());
        assert_eq!(picker.palette(), []);
        let runtime = laid_out(picker);
        let bounds = runtime.bounds(runtime.root()).expect("bounds");
        // 8 + 204 + 6 + 12 + 6 + 12 + 6 + 24 + 8 = 286.
        assert_eq!(bounds.size, size(220.0, 286.0));
        let root = runtime
            .widget_as::<ColorPicker>(runtime.root())
            .expect("root is ColorPicker");
        assert_eq!(root.palette_cells, [] as [Rect; 0]);
    }

    #[test]
    fn explicit_palette_columns_cap_row_width_and_still_wrap() {
        let mut picker = ColorPicker::new().with_palette_columns(6);
        assert_eq!(picker.palette_columns(), Some(6));
        let mut runtime = laid_out(picker);
        let root = runtime
            .widget_as::<ColorPicker>(runtime.root())
            .expect("root is ColorPicker");
        // 6 per row -> index 6 starts the second row.
        assert_eq!(
            root.palette_cells[5].origin.y,
            root.palette_cells[0].origin.y
        );
        assert!(root.palette_cells[6].origin.y > root.palette_cells[0].origin.y);
        assert!((root.palette_cells[6].origin.x - PADDING).abs() < 0.001);

        // When width shrinks below 6 columns (120px fits 5), it wraps to 5.
        runtime
            .layout(Constraints::new(Size::ZERO, size(120.0, f32::INFINITY)).expect("constraints"))
            .expect("layout");
        let root = runtime
            .widget_as::<ColorPicker>(runtime.root())
            .expect("root is ColorPicker");
        assert!(root.palette_cells[5].origin.y > root.palette_cells[0].origin.y);
        for cell in &root.palette_cells {
            assert!(cell.right() <= 120.0 - PADDING + 0.001);
        }

        // Setting 0 clamps to 1; clearing restores auto-wrap.
        picker = ColorPicker::new();
        picker.set_palette_columns(Some(0));
        assert_eq!(picker.palette_columns(), Some(1));
        picker.set_palette_columns(None);
        assert_eq!(picker.palette_columns(), None);
    }

    #[test]
    fn sv_drag_edits_saturation_and_value() {
        let picker = ColorPicker::new(); // pure red: hue 0, s 1, v 1
        let color = picker.color();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = picker.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |color| changes.borrow_mut().push(*color)
        });
        let mut runtime = laid_out(picker);

        // The square spans x 8..212, y 8..212; its center is s 0.5, v 0.5.
        drag(
            &mut runtime,
            Point::new(200.0, 10.0),
            Point::new(110.0, 110.0),
        );
        let stored = color.get();
        assert!(
            (stored.red - 0.5).abs() < 0.02,
            "red follows value: {stored:?}"
        );
        assert!(
            (stored.green - 0.25).abs() < 0.02,
            "green follows s*v: {stored:?}"
        );
        assert!((stored.alpha - 1.0).abs() < f32::EPSILON);
        assert!(!changes.borrow().is_empty());
    }

    #[test]
    fn hue_drag_rotates_hue_and_alpha_drag_sets_alpha() {
        let picker = ColorPicker::new();
        let color = picker.color();
        let mut runtime = laid_out(picker);

        // Hue strip: y 218..230; halfway is hue 180 (cyan at s 1, v 1).
        drag(
            &mut runtime,
            Point::new(10.0, 224.0),
            Point::new(110.0, 224.0),
        );
        let stored = color.get();
        assert!(
            stored.red < 0.02 && stored.green > 0.98 && stored.blue > 0.98,
            "{stored:?}"
        );

        // Alpha strip: y 236..248; a quarter across is alpha 0.25.
        drag(
            &mut runtime,
            Point::new(10.0, 242.0),
            Point::new(59.0, 242.0),
        );
        assert!((color.get().alpha - 0.25).abs() < 0.02);
    }

    #[test]
    fn palette_click_selects_and_release_outside_cancels() {
        let picker = ColorPicker::new();
        let color = picker.color();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let _subscription = picker.changed().subscribe({
            let changes = Rc::clone(&changes);
            move |color| changes.borrow_mut().push(*color)
        });
        let mut runtime = laid_out(picker);

        // Palette row starts at y 284; the fourth swatch (red) is index 3.
        let swatch = Point::new(8.0 + 3.0 * 20.0 + 8.0, 292.0);
        let _ = runtime.dispatch_event(&pointer(swatch, false));
        let _ = runtime.dispatch_event(&pointer(swatch, true));
        assert_eq!(color.get(), Color::rgba8(0xF4, 0x43, 0x36, 255));
        assert_eq!(changes.borrow().len(), 1);

        // Press the green swatch but release over the blue one: no change.
        let green = Point::new(8.0 + 6.0 * 20.0 + 8.0, 292.0);
        let blue = Point::new(8.0 + 8.0 * 20.0 + 8.0, 292.0);
        let _ = runtime.dispatch_event(&pointer(green, false));
        let _ = runtime.dispatch_event(&pointer(blue, true));
        assert_eq!(changes.borrow().len(), 1);
    }

    #[test]
    fn hex_entry_commits_on_enter_and_reverts_on_escape() {
        let picker = ColorPicker::new();
        let color = picker.color();
        let mut runtime = laid_out(picker);
        runtime
            .focus_widget(runtime.root())
            .expect("picker focuses");

        // Enter activates the hex field; typing replaces the entry.
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        let _ = runtime.dispatch_event(&key(NamedKey::Home));
        let _ = runtime.dispatch_event(&InputEvent::KeyDown(KeyEvent {
            key: Key::Character("a".into()),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::CONTROL,
        }));
        let _ = runtime.dispatch_event(&InputEvent::TextInput("00FF00FF".into()));
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        assert_eq!(color.get(), Color::rgba8(0, 255, 0, 255));

        // An invalid entry reverts on Escape.
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        let _ = runtime.dispatch_event(&InputEvent::KeyDown(KeyEvent {
            key: Key::Character("a".into()),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::CONTROL,
        }));
        let _ = runtime.dispatch_event(&InputEvent::TextInput("12".into()));
        let _ = runtime.dispatch_event(&key(NamedKey::Escape));
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        assert_eq!(color.get(), Color::rgba8(0, 255, 0, 255));
    }

    #[test]
    fn arrows_rotate_hue_when_the_hex_field_is_inactive() {
        let picker = ColorPicker::new();
        let color = picker.color();
        let mut runtime = laid_out(picker);
        runtime
            .focus_widget(runtime.root())
            .expect("picker focuses");

        let _ = runtime.dispatch_event(&key(NamedKey::ArrowRight));
        let stored = color.get();
        // Hue 2 degrees at s 1, v 1 stays red-dominant with a little green.
        assert!(stored.red > 0.98 && stored.green > 0.0 && stored.green < 0.1);
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        assert!(color.get().red < stored.red);
    }

    #[test]
    fn external_writes_reset_the_editing_state() {
        let picker = ColorPicker::new();
        let color = picker.color();
        let mut runtime = laid_out(picker);

        color.set(Color::rgba(2.0, -1.0, 0.0, 0.5));
        runtime.layout(viewport()).expect("relayout reconciles");
        assert_eq!(color.get(), Color::rgba(1.0, 0.0, 0.0, 0.5));

        // The adopted state survives a hue-neutral value drag: dragging the
        // square's left edge keeps alpha and moves toward white.
        drag(&mut runtime, Point::new(200.0, 10.0), Point::new(8.0, 10.0));
        let stored = color.get();
        assert!((stored.alpha - 0.5).abs() < f32::EPSILON);
        assert!(stored.red > 0.98 && stored.green > 0.98 && stored.blue > 0.98);
    }

    #[test]
    fn bound_color_follows_application_state() {
        let state = Property::new(Color::rgb(0.0, 0.0, 1.0));
        let picker = ColorPicker::new();
        let color = picker.color();
        let mut runtime = UiRuntime::new(picker);
        let _binding = runtime.bind(&color, &state);
        runtime.layout(viewport()).expect("layout succeeds");
        assert_eq!(color.get(), Color::rgb(0.0, 0.0, 1.0));

        state.set(Color::rgba(0.0, 1.0, 0.0, 0.25));
        assert_eq!(color.get(), Color::rgba(0.0, 1.0, 0.0, 0.25));
    }

    #[test]
    fn cache_reuses_the_square_until_the_hue_changes() {
        let mut picker = ColorPicker::new();
        let environment = UiEnvironment::default();
        let style = DssStyle::default();
        assert_eq!(picker.cache_stats(), ColorPickerCacheStats::default());

        picker.relayout(&environment, &style);
        let first = picker.cache_stats();
        assert_eq!(first.misses, 1);
        assert_eq!(first.hits, 0);
        assert_eq!(first.bytes, SV_BUDGET + HUE_SAMPLES as usize * 4);

        picker.relayout(&environment, &style);
        let second = picker.cache_stats();
        assert_eq!(second.hits, 1);
        assert_eq!(second.misses, 1);

        picker.hue = 120.0;
        picker.relayout(&environment, &style);
        let third = picker.cache_stats();
        assert_eq!(third.misses, 2);
        assert_eq!(third.bytes, second.bytes);
    }

    #[test]
    fn accessibility_parses_hex_and_steps_hue() {
        let mut picker = ColorPicker::new();
        assert!(picker.accessibility_action(&AccessibilityAction::SetValue("#00FF0080".into())));
        assert_eq!(picker.color().get(), Color::rgba8(0, 255, 0, 128));
        assert!(!picker.accessibility_action(&AccessibilityAction::SetValue("nope".into())));
        assert!(picker.accessibility_action(&AccessibilityAction::Increment));
        assert!(picker.accessibility_action(&AccessibilityAction::Decrement));
        assert_eq!(picker.color().get(), Color::rgba8(0, 255, 0, 128));
        assert_eq!(picker.accessibility().value.as_deref(), Some("#00FF0080"));
    }

    #[test]
    fn hsv_round_trips_through_the_editing_state() {
        for (hue, saturation, value) in [
            (0.0, 1.0, 1.0),
            (120.0, 1.0, 1.0),
            (240.0, 0.5, 0.5),
            (359.0, 0.25, 0.75),
        ] {
            let color = hsv_to_rgb(hue, saturation, value);
            let (h, s, v) = rgb_to_hsv(color, 0.0);
            assert!((h - hue).abs() < 0.01 || (360.0 - h - hue).abs() < 0.01);
            assert!((s - saturation).abs() < 0.01);
            assert!((v - value).abs() < 0.01);
        }
        // Grays keep the previous hue instead of snapping to zero.
        let (hue, saturation, _) = rgb_to_hsv(Color::rgb(0.5, 0.5, 0.5), 210.0);
        assert!((hue - 210.0).abs() < f32::EPSILON);
        assert!(saturation.abs() < f32::EPSILON);
    }
}
