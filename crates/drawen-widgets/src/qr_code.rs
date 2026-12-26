//! A pure-Rust procedural QR code widget with no fonts or external dependencies.
//!
//! Encodes UTF-8 payloads in byte mode at Error Correction Level L across
//! Versions 1–6 (up to 134 bytes). Modules render directly as crisp vector
//! shapes with optional gradients, rounded/circular finder eyes, card framing,
//! and a centered procedural icon badge.

use std::f32::consts::FRAC_PI_4;

use drawen_core::{Affine, Color, Constraints, CornerRadii, Point, Rect, Size};
use drawen_render::PaintContext;
use drawen_ui::{
    Accessibility, AccessibilityRole, DssStyle, LayoutContext, LayoutResult, Property,
    PropertyRegistration, StyleTarget, UiEnvironment, Widget,
};

use crate::icon::{IconName, paint_glyph};

const DEFAULT_MODULE_SIZE: f32 = 6.0;
const DEFAULT_QUIET_ZONE: usize = 4;

/// Geometric shape used for data modules in a [`QrCode`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum QrModuleShape {
    /// Classic crisp squares (adjacent dark modules merge into single fills).
    #[default]
    Square,
    /// Rounded squares with corner radius expressed as a fraction in `0.0..=0.5`.
    Rounded(f32),
    /// Circular dots centered in each dark module cell.
    Dot,
    /// Rotated diamonds centered in each dark module cell.
    Diamond,
    /// Connected organic blobs: corners round smoothly only where neighbors are light.
    Fluid,
}

/// Visual style of the three 7×7 finder eyes in a [`QrCode`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum QrFinderStyle {
    /// Classic square outer ring and inner square.
    #[default]
    Square,
    /// Smooth rounded outer frame and rounded inner core.
    Rounded,
    /// Circular outer ring and circular center dot.
    Circle,
}

/// Optional diagonal linear gradient applied across dark modules.
#[derive(Clone, Copy, Debug, PartialEq)]
struct QrGradient {
    start: Color,
    end: Color,
    angle_rad: f32,
}

impl QrGradient {
    fn sample(self, u: f32, v: f32) -> Color {
        let dx = self.angle_rad.cos();
        let dy = self.angle_rad.sin();
        let t = ((u - 0.5) * dx + (v - 0.5) * dy + 0.5).clamp(0.0, 1.0);
        self.start.mix_linear(self.end, t)
    }
}

/// A square matrix of dark/light QR modules.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QrMatrix {
    size: usize,
    modules: Vec<bool>,
}

impl QrMatrix {
    /// Returns the side length in modules (excluding any quiet zone).
    #[must_use]
    pub const fn size(&self) -> usize {
        self.size
    }

    /// Returns whether the module at `(x, y)` is dark.
    #[must_use]
    pub fn get(&self, x: usize, y: usize) -> bool {
        x < self.size && y < self.size && self.modules[y * self.size + x]
    }
}

/// A procedural QR code widget rendered from vector shapes.
pub struct QrCode {
    data: Property<String>,
    cached_text: String,
    matrix: Option<QrMatrix>,
    module_size: f32,
    quiet_zone: usize,
    module_shape: QrModuleShape,
    finder_style: QrFinderStyle,
    module_gap: f32,
    foreground: Option<Color>,
    gradient: Option<QrGradient>,
    background: Option<Color>,
    corner_radius: Option<f32>,
    border: Option<(f32, Color)>,
    elevation: f32,
    center_icon: Option<(IconName, Color)>,
    label: Option<String>,
}

impl QrCode {
    /// Creates a classic square QR code displaying `data`.
    #[must_use]
    pub fn new(data: impl Into<String>) -> Self {
        let text = data.into();
        let matrix = encode_matrix(&text);
        Self {
            data: Property::new(text.clone()),
            cached_text: text,
            matrix,
            module_size: DEFAULT_MODULE_SIZE,
            quiet_zone: DEFAULT_QUIET_ZONE,
            module_shape: QrModuleShape::Square,
            finder_style: QrFinderStyle::Square,
            module_gap: 0.0,
            foreground: None,
            gradient: None,
            background: None,
            corner_radius: None,
            border: None,
            elevation: 0.0,
            center_icon: None,
            label: None,
        }
    }

    /// Creates a modern styled QR code preset with fluid blobs, rounded finder
    /// eyes, subtle card rounding, and soft elevation.
    #[must_use]
    pub fn styled(data: impl Into<String>) -> Self {
        Self::new(data)
            .with_module_shape(QrModuleShape::Fluid)
            .with_finder_style(QrFinderStyle::Rounded)
            .with_corner_radius(14.0)
            .with_shadow(6.0)
    }

    /// Sets the logical pixel size of each module (at least `1.0`).
    #[must_use]
    pub fn with_module_size(mut self, module_size: f32) -> Self {
        if module_size.is_finite() && module_size > 0.0 {
            self.module_size = module_size.max(1.0);
        }
        self
    }

    /// Sets the quiet-zone border width in modules (`4` by default).
    #[must_use]
    pub const fn with_quiet_zone(mut self, modules: usize) -> Self {
        self.quiet_zone = modules;
        self
    }

    /// Sets the shape used for data modules.
    #[must_use]
    pub const fn with_module_shape(mut self, shape: QrModuleShape) -> Self {
        self.module_shape = shape;
        self
    }

    /// Sets the style used for the three finder eyes.
    #[must_use]
    pub const fn with_finder_style(mut self, style: QrFinderStyle) -> Self {
        self.finder_style = style;
        self
    }

    /// Sets the spacing ratio between individual modules (clamped to `0.0..=0.35`).
    ///
    /// Has no effect for [`QrModuleShape::Fluid`], which stays seamlessly connected.
    #[must_use]
    pub fn with_module_gap(mut self, ratio: f32) -> Self {
        self.module_gap = if ratio.is_finite() {
            ratio.clamp(0.0, 0.35)
        } else {
            0.0
        };
        self
    }

    /// Overrides the dark module color (defaults to black for scannability).
    #[must_use]
    pub const fn with_foreground(mut self, color: Color) -> Self {
        self.foreground = Some(color);
        self.gradient = None;
        self
    }

    /// Paints dark modules with a linear gradient from `start` to `end` at `angle_degrees`.
    ///
    /// Uses linear-light interpolation (`mix_linear`) so the ramp works identically
    /// across all shapes and rendering backends.
    #[must_use]
    pub fn with_gradient(mut self, start: Color, end: Color, angle_degrees: f32) -> Self {
        let angle_rad = if angle_degrees.is_finite() {
            angle_degrees.to_radians()
        } else {
            0.0
        };
        self.gradient = Some(QrGradient {
            start,
            end,
            angle_rad,
        });
        self
    }

    /// Overrides the light background color (defaults to white for scannability).
    #[must_use]
    pub const fn with_background(mut self, color: Color) -> Self {
        self.background = Some(color);
        self
    }

    /// Sets the corner radius of the QR card background.
    #[must_use]
    pub fn with_corner_radius(mut self, radius: f32) -> Self {
        self.corner_radius = (radius.is_finite() && radius >= 0.0).then_some(radius);
        self
    }

    /// Adds a subtle frame border around the QR card.
    #[must_use]
    pub fn with_border(mut self, width: f32, color: Color) -> Self {
        self.border = (width.is_finite() && width > 0.0).then_some((width, color));
        self
    }

    /// Adds soft analytic elevation shadow behind the QR card.
    #[must_use]
    pub fn with_shadow(mut self, elevation: f32) -> Self {
        self.elevation = if elevation.is_finite() {
            elevation.max(0.0)
        } else {
            0.0
        };
        self
    }

    /// Places a crisp procedural icon badge at the center of the QR code.
    ///
    /// Keep payloads modest when enabling a center badge at Error Correction Level L.
    #[must_use]
    pub const fn with_center_icon(mut self, icon: IconName, color: Color) -> Self {
        self.center_icon = Some((icon, color));
        self
    }

    /// Sets an accessible label.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns the shared payload property. Bind with `bind_layout`.
    pub fn data(&self) -> Property<String> {
        self.data.clone()
    }

    /// Replaces the payload text and re-encodes the matrix.
    pub fn set_data(&mut self, data: impl Into<String>) {
        let text = data.into();
        self.data.set(text.clone());
        self.cached_text = text;
        self.matrix = encode_matrix(&self.cached_text);
    }

    /// Returns the currently encoded matrix, or `None` if the payload exceeds
    /// the supported Version 6 byte-mode capacity (134 bytes).
    #[must_use]
    pub const fn matrix(&self) -> Option<&QrMatrix> {
        self.matrix.as_ref()
    }

    fn ensure_encoded(&mut self) {
        let current = self.data.get();
        if current != self.cached_text {
            self.matrix = encode_matrix(&current);
            self.cached_text = current;
        }
    }
}

impl Default for QrCode {
    fn default() -> Self {
        Self::new("")
    }
}

impl Widget for QrCode {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.data);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("qr-code")
    }

    #[allow(clippy::cast_precision_loss)]
    fn layout(
        &mut self,
        _context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        self.ensure_encoded();
        let Some(matrix) = &self.matrix else {
            return LayoutResult::new(constraints.constrain(Size::ZERO));
        };
        let side_modules = matrix.size + 2 * self.quiet_zone;
        let side = side_modules as f32 * self.module_size;
        LayoutResult::new(constraints.constrain(size(side, side)))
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
        let Some(matrix) = &self.matrix else {
            return;
        };
        let fg = self.foreground.unwrap_or(Color::BLACK);
        let bg = self.background.unwrap_or(Color::WHITE);
        let radius = self
            .corner_radius
            .map_or_else(|| style.corner_radius_or(0.0), CornerRadii::all);
        let theme = environment.theme();
        let material = theme.glass_material();
        if material.is_glass() {
            // Keep high tint opacity so QR modules remain reliably scannable
            // while still inheriting glass rim, specular sheen, and squircle.
            let spec = material
                .with_elevation(self.elevation)
                .with_tint_alpha(material.tint_alpha.max(0.88));
            drawen_ui::paint_glass_surface_with_tint(context, bounds, radius, bg, spec, theme);
        } else {
            if self.elevation > 0.0 {
                let shadow = theme.shadow();
                context.draw_elevation(bounds, radius, self.elevation, shadow);
            }
            context.fill_rounded_rect(bounds, radius, bg);
        }
        if let Some((border_w, border_color)) = self.border {
            context.stroke_rounded_rect(
                bounds,
                crate::glass::glass_corners(radius, theme),
                border_w,
                border_color,
            );
        }

        let total_modules = (matrix.size + 2 * self.quiet_zone) as f32;
        let cell = (bounds.size.width().min(bounds.size.height()) / total_modules).max(0.0);
        if cell <= 0.0 {
            return;
        }
        let origin = Point::new(
            bounds.origin.x + self.quiet_zone as f32 * cell,
            bounds.origin.y + self.quiet_zone as f32 * cell,
        );
        let color_at = |x: f32, y: f32| -> Color {
            if let Some(grad) = self.gradient {
                let denom = (matrix.size as f32 - 1.0).max(1.0);
                grad.sample(x / denom, y / denom)
            } else {
                fg
            }
        };

        let custom_finders = self.finder_style != QrFinderStyle::Square;
        let badge_half = self.center_icon.map(|_| (matrix.size / 10).clamp(2, 3));
        let center_idx = matrix.size / 2;
        let in_badge = |x: usize, y: usize| -> bool {
            badge_half.is_some_and(|half| {
                x >= center_idx.saturating_sub(half)
                    && x <= center_idx + half
                    && y >= center_idx.saturating_sub(half)
                    && y <= center_idx + half
            })
        };

        // Fast path: classic solid square runs.
        if self.module_shape == QrModuleShape::Square
            && self.gradient.is_none()
            && self.module_gap <= f32::EPSILON
            && !custom_finders
            && self.center_icon.is_none()
        {
            paint_square_runs(context, matrix, origin, cell, fg);
            return;
        }

        // Data modules (skipping finder regions when styled finders are active).
        let dim = matrix.size;
        let inset = cell * self.module_gap * 0.5;
        let draw_size = (cell - 2.0 * inset).max(0.5);
        for y in 0..dim {
            for x in 0..dim {
                if !matrix.get(x, y) || in_badge(x, y) {
                    continue;
                }
                if custom_finders && is_in_finder(x, y, dim) {
                    continue;
                }
                let color = color_at(x as f32, y as f32);
                let rect = Rect::new(
                    Point::new(
                        origin.x + x as f32 * cell + inset,
                        origin.y + y as f32 * cell + inset,
                    ),
                    size(draw_size, draw_size),
                );
                paint_module(
                    context,
                    matrix,
                    x,
                    y,
                    origin,
                    cell,
                    rect,
                    color,
                    self.module_shape,
                );
            }
        }

        // Styled finder eyes.
        if custom_finders {
            for &(fx, fy) in &[(0, 0), (dim - 7, 0), (0, dim - 7)] {
                let color = color_at(fx as f32 + 3.0, fy as f32 + 3.0);
                let frect = Rect::new(
                    Point::new(origin.x + fx as f32 * cell, origin.y + fy as f32 * cell),
                    size(7.0 * cell, 7.0 * cell),
                );
                paint_finder(context, frect, cell, color, bg, self.finder_style);
            }
        }

        // Optional centered procedural icon badge.
        if let Some((icon, icon_color)) = self.center_icon
            && let Some(half) = badge_half
        {
            let side = (half * 2 + 1) as f32 * cell;
            let badge_rect = Rect::new(
                Point::new(
                    origin.x + (center_idx - half) as f32 * cell,
                    origin.y + (center_idx - half) as f32 * cell,
                ),
                size(side, side),
            );
            let badge_r = side * 0.30;
            context.fill_rounded_rect(badge_rect, badge_r, bg);
            let icon_pad = side * 0.22;
            let icon_side = (side - 2.0 * icon_pad).max(4.0);
            paint_glyph(
                context,
                icon,
                Rect::new(
                    Point::new(
                        badge_rect.origin.x + icon_pad,
                        badge_rect.origin.y + icon_pad,
                    ),
                    size(icon_side, icon_side),
                ),
                (icon_side * 0.12).max(1.4),
                icon_color,
            );
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }

    fn accessibility(&self) -> Accessibility {
        let accessibility =
            Accessibility::new(AccessibilityRole::Label).with_value(self.data.get());
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility.with_label("QR code"),
        }
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0)).expect("qr code sizes are non-negative and finite")
}

#[allow(clippy::cast_precision_loss)]
fn paint_square_runs(
    context: &mut PaintContext<'_>,
    matrix: &QrMatrix,
    origin: Point,
    cell: f32,
    fg: Color,
) {
    for y in 0..matrix.size {
        let mut x = 0;
        while x < matrix.size {
            if !matrix.get(x, y) {
                x += 1;
                continue;
            }
            let start = x;
            while x < matrix.size && matrix.get(x, y) {
                x += 1;
            }
            let run_len = (x - start) as f32;
            let rect = Rect::new(
                Point::new(origin.x + start as f32 * cell, origin.y + y as f32 * cell),
                size(run_len * cell, cell),
            );
            context.fill_rect(rect, fg);
        }
    }
}

const fn is_in_finder(x: usize, y: usize, dim: usize) -> bool {
    let left_or_right = x < 7 || x >= dim - 7;
    (left_or_right && y < 7) || (x < 7 && y >= dim - 7)
}

#[allow(clippy::too_many_arguments, clippy::cast_precision_loss)]
fn paint_module(
    context: &mut PaintContext<'_>,
    matrix: &QrMatrix,
    x: usize,
    y: usize,
    origin: Point,
    cell: f32,
    rect: Rect,
    color: Color,
    shape: QrModuleShape,
) {
    match shape {
        QrModuleShape::Square => {
            context.fill_rect(rect, color);
        }
        QrModuleShape::Rounded(ratio) => {
            let r = rect.size.width() * ratio.clamp(0.0, 0.5);
            context.fill_rounded_rect(rect, r, color);
        }
        QrModuleShape::Dot => {
            let r = rect.size.width() / 2.0;
            context.fill_rounded_rect(rect, r, color);
        }
        QrModuleShape::Diamond => {
            let side = rect.size.width() * 0.72;
            let cx = rect.origin.x + rect.size.width() / 2.0;
            let cy = rect.origin.y + rect.size.height() / 2.0;
            let local = Rect::new(Point::new(-side / 2.0, -side / 2.0), size(side, side));
            let transform = Affine::rotate(FRAC_PI_4).then(Affine::translate(cx, cy));
            context.with_transform(transform, |context| {
                context.fill_rounded_rect(local, side * 0.14, color);
            });
        }
        QrModuleShape::Fluid => {
            let full = Rect::new(
                Point::new(origin.x + x as f32 * cell, origin.y + y as f32 * cell),
                size(cell + 0.35, cell + 0.35),
            );
            let up = y > 0 && matrix.get(x, y - 1);
            let down = matrix.get(x, y + 1);
            let left = x > 0 && matrix.get(x - 1, y);
            let right = matrix.get(x + 1, y);
            let r = cell * 0.45;
            let corners = CornerRadii::new(
                if !up && !left { r } else { 0.0 },
                if !up && !right { r } else { 0.0 },
                if !down && !right { r } else { 0.0 },
                if !down && !left { r } else { 0.0 },
            );
            context.fill_rounded_rect(full, corners, color);
        }
    }
}

fn paint_finder(
    context: &mut PaintContext<'_>,
    rect: Rect,
    cell: f32,
    color: Color,
    bg: Color,
    style: QrFinderStyle,
) {
    let (outer_r, inner_r, core_r) = match style {
        QrFinderStyle::Square => (0.0, 0.0, 0.0),
        QrFinderStyle::Rounded => (cell * 2.0, cell * 1.25, cell * 0.9),
        QrFinderStyle::Circle => (rect.size.width() / 2.0, cell * 2.5, cell * 1.5),
    };
    let inner = Rect::new(
        Point::new(rect.origin.x + cell, rect.origin.y + cell),
        size(5.0 * cell, 5.0 * cell),
    );
    let core = Rect::new(
        Point::new(rect.origin.x + 2.0 * cell, rect.origin.y + 2.0 * cell),
        size(3.0 * cell, 3.0 * cell),
    );
    context.fill_rounded_rect(rect, outer_r, color);
    context.fill_rounded_rect(inner, inner_r, bg);
    context.fill_rounded_rect(core, core_r, color);
}

// ---------------------------------------------------------------------------
// Minimal ISO/IEC 18004 encoder (byte mode, EC Level L, Versions 1..=6)
// ---------------------------------------------------------------------------

struct VersionSpec {
    version: usize,
    data_codewords: usize,
    ec_codewords: usize,
    align: &'static [usize],
}

const VERSIONS: [VersionSpec; 6] = [
    VersionSpec {
        version: 1,
        data_codewords: 19,
        ec_codewords: 7,
        align: &[],
    },
    VersionSpec {
        version: 2,
        data_codewords: 34,
        ec_codewords: 10,
        align: &[6, 18],
    },
    VersionSpec {
        version: 3,
        data_codewords: 55,
        ec_codewords: 15,
        align: &[6, 22],
    },
    VersionSpec {
        version: 4,
        data_codewords: 80,
        ec_codewords: 20,
        align: &[6, 26],
    },
    VersionSpec {
        version: 5,
        data_codewords: 108,
        ec_codewords: 26,
        align: &[6, 30],
    },
    VersionSpec {
        version: 6,
        data_codewords: 136,
        ec_codewords: 18,
        align: &[6, 34],
    },
];

/// Encodes `text` as a UTF-8 byte-mode QR code matrix (Versions 1–6, EC level L).
///
/// Returns `None` if `text` exceeds 134 bytes.
#[must_use]
pub fn encode_matrix(text: &str) -> Option<QrMatrix> {
    let bytes = text.as_bytes();
    // Byte mode: 4-bit mode + 8-bit length + 8*N data bits (versions 1..=9).
    let spec = VERSIONS
        .iter()
        .find(|s| 4 + 8 + bytes.len() * 8 <= s.data_codewords * 8)?;
    let dim = 17 + spec.version * 4;

    let codewords = build_codewords(bytes, spec);
    let mut best_matrix = None;
    let mut best_penalty = u32::MAX;
    for mask in 0_u8..8 {
        let candidate = render_candidate(dim, spec, &codewords, mask);
        let penalty = score_penalty(&candidate);
        if penalty < best_penalty {
            best_penalty = penalty;
            best_matrix = Some(candidate);
        }
    }
    best_matrix
}

fn build_codewords(payload: &[u8], spec: &VersionSpec) -> Vec<u8> {
    let mut bits: Vec<bool> = Vec::with_capacity(spec.data_codewords * 8);
    // Byte mode indicator (0100) + 8-bit payload length (<= 134 bytes).
    push_bits(&mut bits, 0b0100, 4);
    #[allow(clippy::cast_possible_truncation)]
    push_bits(&mut bits, payload.len() as u32, 8);
    for &byte in payload {
        push_bits(&mut bits, u32::from(byte), 8);
    }
    // Terminator (up to 4 zero bits).
    let total_bits = spec.data_codewords * 8;
    let term = (total_bits - bits.len()).min(4);
    push_bits(&mut bits, 0, term);
    // Byte align.
    while !bits.len().is_multiple_of(8) {
        bits.push(false);
    }
    let mut data: Vec<u8> = bits
        .as_chunks::<8>()
        .0
        .iter()
        .map(|chunk| {
            chunk
                .iter()
                .fold(0_u8, |acc, &bit| (acc << 1) | u8::from(bit))
        })
        .collect();
    // Alternating pad bytes per spec.
    let pads = [0xEC_u8, 0x11_u8];
    let mut pad_idx = 0;
    while data.len() < spec.data_codewords {
        data.push(pads[pad_idx]);
        pad_idx ^= 1;
    }

    // Version 6 uses 2 interleaved EC blocks; Versions 1..=5 use 1 block.
    if spec.version == 6 {
        let b1 = &data[..68];
        let b2 = &data[68..];
        let e1 = rs_remainder(b1, spec.ec_codewords);
        let e2 = rs_remainder(b2, spec.ec_codewords);
        let mut out = Vec::with_capacity(spec.data_codewords + spec.ec_codewords * 2);
        for i in 0..68 {
            out.push(b1[i]);
            out.push(b2[i]);
        }
        for i in 0..spec.ec_codewords {
            out.push(e1[i]);
            out.push(e2[i]);
        }
        out
    } else {
        let ec = rs_remainder(&data, spec.ec_codewords);
        data.extend_from_slice(&ec);
        data
    }
}

fn push_bits(bits: &mut Vec<bool>, value: u32, count: usize) {
    for shift in (0..count).rev() {
        bits.push(((value >> shift) & 1) != 0);
    }
}

fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut res = 0_u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            res ^= a;
        }
        let carry = (a & 0x80) != 0;
        a <<= 1;
        if carry {
            a ^= 0x1D; // GF(256) primitive polynomial 0x11D
        }
        b >>= 1;
    }
    res
}

fn rs_generator(degree: usize) -> Vec<u8> {
    let mut poly = vec![1_u8];
    let mut root = 1_u8;
    for _ in 0..degree {
        let mut next = vec![0_u8; poly.len() + 1];
        for (i, &coef) in poly.iter().enumerate() {
            next[i] ^= coef;
            next[i + 1] ^= gf_mul(coef, root);
        }
        poly = next;
        root = gf_mul(root, 2);
    }
    poly
}

fn rs_remainder(data: &[u8], ec_len: usize) -> Vec<u8> {
    let poly = rs_generator(ec_len);
    let mut rem = vec![0_u8; ec_len];
    for &byte in data {
        let factor = byte ^ rem[0];
        rem.rotate_left(1);
        rem[ec_len - 1] = 0;
        for (r, &g) in rem.iter_mut().zip(&poly[1..]) {
            *r ^= gf_mul(g, factor);
        }
    }
    rem
}

#[allow(
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::too_many_lines
)]
fn render_candidate(dim: usize, spec: &VersionSpec, codewords: &[u8], mask: u8) -> QrMatrix {
    let mut modules = vec![false; dim * dim];
    let mut is_fn = vec![false; dim * dim];

    let set_fn = |modules: &mut [bool], is_fn: &mut [bool], x: usize, y: usize, dark: bool| {
        if x < dim && y < dim {
            modules[y * dim + x] = dark;
            is_fn[y * dim + x] = true;
        }
    };

    // Finder patterns + 1-module light separator.
    for &(fx, fy) in &[(0, 0), (dim - 7, 0), (0, dim - 7)] {
        for dy in -1_isize..=7 {
            for dx in -1_isize..=7 {
                let x = fx as isize + dx;
                let y = fy as isize + dy;
                if x < 0 || y < 0 || x >= dim as isize || y >= dim as isize {
                    continue;
                }
                let in_finder = (0..=6).contains(&dx) && (0..=6).contains(&dy);
                let dark = if in_finder {
                    let ring = dx == 0 || dx == 6 || dy == 0 || dy == 6;
                    let core = (2..=4).contains(&dx) && (2..=4).contains(&dy);
                    ring || core
                } else {
                    false
                };
                set_fn(&mut modules, &mut is_fn, x as usize, y as usize, dark);
            }
        }
    }

    // Timing patterns.
    for i in 8..(dim - 8) {
        let dark = (i % 2) == 0;
        set_fn(&mut modules, &mut is_fn, i, 6, dark);
        set_fn(&mut modules, &mut is_fn, 6, i, dark);
    }

    // Alignment patterns (skipping finder corners).
    for &ax in spec.align {
        for &ay in spec.align {
            if is_fn[ay * dim + ax] {
                continue;
            }
            for dy in -2_isize..=2 {
                for dx in -2_isize..=2 {
                    let dist = dx.abs().max(dy.abs());
                    let dark = dist != 1;
                    set_fn(
                        &mut modules,
                        &mut is_fn,
                        (ax as isize + dx) as usize,
                        (ay as isize + dy) as usize,
                        dark,
                    );
                }
            }
        }
    }

    // Reserve format information cells.
    for i in 0..9 {
        if i != 6 {
            set_fn(&mut modules, &mut is_fn, i, 8, false);
            set_fn(&mut modules, &mut is_fn, 8, i, false);
        }
    }
    for i in 0..8 {
        set_fn(&mut modules, &mut is_fn, dim - 1 - i, 8, false);
        set_fn(&mut modules, &mut is_fn, 8, dim - 1 - i, false);
    }
    // Always-dark module.
    set_fn(&mut modules, &mut is_fn, 8, dim - 8, true);

    // Zig-zag data placement with selected mask.
    let mut bit_idx = 0_usize;
    let total_bits = codewords.len() * 8;
    let mut right = (dim - 1) as isize;
    while right > 0 {
        if right == 6 {
            right -= 1;
        }
        let upward = ((dim - 1 - right as usize) / 2).is_multiple_of(2);
        for step in 0..dim {
            let y = if upward { dim - 1 - step } else { step };
            for dx in 0..2_isize {
                let x = (right - dx) as usize;
                let idx = y * dim + x;
                if is_fn[idx] {
                    continue;
                }
                let raw = if bit_idx < total_bits {
                    let byte = codewords[bit_idx / 8];
                    ((byte >> (7 - (bit_idx % 8))) & 1) != 0
                } else {
                    false
                };
                bit_idx += 1;
                modules[idx] = raw ^ mask_bit(mask, x, y);
            }
        }
        right -= 2;
    }

    // Write 15-bit format information (EC level L = 0b01).
    let format = format_bits(0b01, mask);
    for i in 0..6 {
        modules[8 * dim + i] = ((format >> i) & 1) != 0;
    }
    modules[8 * dim + 7] = ((format >> 6) & 1) != 0;
    modules[8 * dim + 8] = ((format >> 7) & 1) != 0;
    modules[7 * dim + 8] = ((format >> 8) & 1) != 0;
    for i in 9..15 {
        modules[(14 - i) * dim + 8] = ((format >> i) & 1) != 0;
    }
    for i in 0..8 {
        modules[(dim - 1 - i) * dim + 8] = ((format >> i) & 1) != 0;
    }
    for i in 8..15 {
        modules[8 * dim + (dim - 15 + i)] = ((format >> i) & 1) != 0;
    }

    QrMatrix { size: dim, modules }
}

const fn mask_bit(mask: u8, x: usize, y: usize) -> bool {
    match mask {
        0 => (x + y).is_multiple_of(2),
        1 => y.is_multiple_of(2),
        2 => x.is_multiple_of(3),
        3 => (x + y).is_multiple_of(3),
        4 => ((y / 2) + (x / 3)).is_multiple_of(2),
        5 => ((x * y) % 2) + ((x * y) % 3) == 0,
        6 => (((x * y) % 2) + ((x * y) % 3)).is_multiple_of(2),
        _ => (((x + y) % 2) + ((x * y) % 3)).is_multiple_of(2),
    }
}

fn format_bits(ec_level: u32, mask: u8) -> u32 {
    let data = (ec_level << 3) | u32::from(mask & 7);
    let mut rem = data << 10;
    for i in (10..15).rev() {
        if ((rem >> i) & 1) != 0 {
            rem ^= 0b101_0011_0111 << (i - 10);
        }
    }
    ((data << 10) | rem) ^ 0b101_0100_0001_0010
}

fn score_penalty(matrix: &QrMatrix) -> u32 {
    let n = matrix.size;
    let mut penalty = 0_u32;
    // Rule 1: horizontal & vertical runs >= 5.
    for y in 0..n {
        let mut run = 1_u32;
        for x in 1..n {
            if matrix.get(x, y) == matrix.get(x - 1, y) {
                run += 1;
            } else {
                if run >= 5 {
                    penalty += 3 + (run - 5);
                }
                run = 1;
            }
        }
        if run >= 5 {
            penalty += 3 + (run - 5);
        }
    }
    for x in 0..n {
        let mut run = 1_u32;
        for y in 1..n {
            if matrix.get(x, y) == matrix.get(x, y - 1) {
                run += 1;
            } else {
                if run >= 5 {
                    penalty += 3 + (run - 5);
                }
                run = 1;
            }
        }
        if run >= 5 {
            penalty += 3 + (run - 5);
        }
    }
    // Rule 2: 2x2 solid blocks.
    for y in 0..(n - 1) {
        for x in 0..(n - 1) {
            let c = matrix.get(x, y);
            if matrix.get(x + 1, y) == c
                && matrix.get(x, y + 1) == c
                && matrix.get(x + 1, y + 1) == c
            {
                penalty += 3;
            }
        }
    }
    penalty
}

#[cfg(test)]
mod tests {
    use drawen_render::DisplayList;
    use drawen_ui::UiRuntime;

    use super::*;

    #[test]
    fn encodes_short_and_medium_payloads_with_valid_structure() {
        let m1 = encode_matrix("HELLO").expect("version 1 encodes");
        assert_eq!(m1.size(), 21);
        // Top-left finder corners and center are dark.
        assert!(m1.get(0, 0) && m1.get(6, 0) && m1.get(0, 6) && m1.get(3, 3));
        // Always-dark module at (8, size - 8).
        assert!(m1.get(8, 21 - 8));

        let m2 = encode_matrix("https://example.com/drawen/docs").expect("version 2+ encodes");
        assert!(m2.size() >= 25);
        assert!(encode_matrix(&"a".repeat(200)).is_none());
    }

    #[test]
    fn qr_code_widget_sizes_with_quiet_zone_and_paints_runs() {
        let qr = QrCode::new("DRAWEN")
            .with_module_size(4.0)
            .with_quiet_zone(4);
        let mut runtime = UiRuntime::new(qr);
        runtime
            .layout(Constraints::loose(size(300.0, 300.0)))
            .expect("layout succeeds");
        // Version 1 = 21 + 2*4 = 29 modules * 4px = 116px.
        assert_eq!(
            runtime.bounds(runtime.root()).unwrap().size,
            size(116.0, 116.0)
        );

        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        assert!(list.commands().len() > 10);
    }

    #[test]
    fn styled_qr_supports_shapes_finders_gradient_and_center_icon() {
        let qr = QrCode::styled("https://example.com")
            .with_module_size(5.0)
            .with_gradient(
                Color::rgba8(59, 130, 246, 255),
                Color::rgba8(168, 85, 247, 255),
                45.0,
            )
            .with_finder_style(QrFinderStyle::Circle)
            .with_center_icon(IconName::Check, Color::rgba8(59, 130, 246, 255));
        let mut runtime = UiRuntime::new(qr);
        runtime
            .layout(Constraints::loose(size(300.0, 300.0)))
            .expect("layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        assert!(list.commands().len() > 30);

        for shape in [
            QrModuleShape::Rounded(0.3),
            QrModuleShape::Dot,
            QrModuleShape::Diamond,
            QrModuleShape::Fluid,
        ] {
            let mut rt = UiRuntime::new(QrCode::new("TEST").with_module_shape(shape));
            rt.layout(Constraints::loose(size(200.0, 200.0)))
                .expect("layout succeeds");
            let mut dl = DisplayList::new();
            rt.paint(&mut PaintContext::new(&mut dl))
                .expect("paint succeeds");
            assert!(dl.commands().len() > 1);
        }
    }
}
