//! A pure-Rust procedural QR code widget with no fonts or external dependencies.
//!
//! Encodes UTF-8 payloads in byte mode at Error Correction Level L across
//! Versions 1–6 (up to 134 bytes). Modules render directly as crisp rectangles.

use drawen_core::{Color, Constraints, Point, Rect, Size};
use drawen_render::PaintContext;
use drawen_ui::{
    Accessibility, AccessibilityRole, DssStyle, LayoutContext, LayoutResult, Property,
    PropertyRegistration, StyleTarget, UiEnvironment, Widget,
};

const DEFAULT_MODULE_SIZE: f32 = 6.0;
const DEFAULT_QUIET_ZONE: usize = 4;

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
        if x < self.size && y < self.size {
            self.modules[y * self.size + x]
        } else {
            false
        }
    }
}

/// A procedural QR code widget rendered from vector rectangles.
pub struct QrCode {
    data: Property<String>,
    cached_text: String,
    matrix: Option<QrMatrix>,
    module_size: f32,
    quiet_zone: usize,
    foreground: Option<Color>,
    background: Option<Color>,
    label: Option<String>,
}

impl QrCode {
    /// Creates a QR code displaying `data`.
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
            foreground: None,
            background: None,
            label: None,
        }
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

    /// Overrides the dark module color (defaults to black for scannability).
    #[must_use]
    pub const fn with_foreground(mut self, color: Color) -> Self {
        self.foreground = Some(color);
        self
    }

    /// Overrides the light background color (defaults to white for scannability).
    #[must_use]
    pub const fn with_background(mut self, color: Color) -> Self {
        self.background = Some(color);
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

    #[allow(clippy::cast_precision_loss)]
    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        _environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        let Some(matrix) = &self.matrix else {
            return;
        };
        let fg = self.foreground.unwrap_or(Color::BLACK);
        let bg = self.background.unwrap_or(Color::WHITE);
        let radius = style.corner_radius_or(0.0);
        context.fill_rounded_rect(bounds, radius, bg);

        let total_modules = (matrix.size + 2 * self.quiet_zone) as f32;
        let cell = (bounds.size.width().min(bounds.size.height()) / total_modules).max(0.0);
        if cell <= 0.0 {
            return;
        }
        let origin_x = bounds.origin.x + self.quiet_zone as f32 * cell;
        let origin_y = bounds.origin.y + self.quiet_zone as f32 * cell;

        // Merge horizontally adjacent dark modules into single fill_rect calls.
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
                    Point::new(origin_x + start as f32 * cell, origin_y + y as f32 * cell),
                    size(run_len * cell, cell),
                );
                context.fill_rect(rect, fg);
            }
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }

    fn accessibility(&self) -> Accessibility {
        let accessibility = Accessibility::new(AccessibilityRole::Label).with_value(self.data.get());
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility.with_label("QR code"),
        }
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0))
        .expect("qr code sizes are non-negative and finite")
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
    VersionSpec { version: 1, data_codewords: 19, ec_codewords: 7, align: &[] },
    VersionSpec { version: 2, data_codewords: 34, ec_codewords: 10, align: &[6, 18] },
    VersionSpec { version: 3, data_codewords: 55, ec_codewords: 15, align: &[6, 22] },
    VersionSpec { version: 4, data_codewords: 80, ec_codewords: 20, align: &[6, 26] },
    VersionSpec { version: 5, data_codewords: 108, ec_codewords: 26, align: &[6, 30] },
    VersionSpec { version: 6, data_codewords: 136, ec_codewords: 18, align: &[6, 34] },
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
        .map(|chunk| chunk.iter().fold(0_u8, |acc, &bit| (acc << 1) | u8::from(bit)))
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
        assert_eq!(runtime.bounds(runtime.root()).unwrap().size, size(116.0, 116.0));

        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        assert!(list.commands().len() > 10);
    }
}
