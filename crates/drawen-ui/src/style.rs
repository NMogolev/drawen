use drawen_core::{Color, CornerRadii, Insets, Point, Rect, ShapeCorners, Size};
use drawen_render::PaintContext;

/// A visible border around a surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Border {
    /// Border width in logical pixels.
    pub width: f32,
    /// Unpremultiplied sRGBA border color.
    pub color: Color,
}

impl Border {
    /// A zero-width transparent border (the result of `border: none`).
    pub const NONE: Self = Self {
        width: 0.0,
        color: Color::TRANSPARENT,
    };

    /// Creates a border with `width` logical pixels and `color`.
    #[must_use]
    pub const fn new(width: f32, color: Color) -> Self {
        Self { width, color }
    }

    /// Returns whether this border draws any visible ink.
    #[must_use]
    pub fn is_visible(&self) -> bool {
        self.width.is_finite() && self.width > 0.0 && self.color.alpha > 0.0
    }
}

/// Per-side borders for a surface (`border-top`, `border-right`,
/// `border-bottom`, `border-left`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BorderSides {
    /// Top edge border.
    pub top: Option<Border>,
    /// Right edge border.
    pub right: Option<Border>,
    /// Bottom edge border.
    pub bottom: Option<Border>,
    /// Left edge border.
    pub left: Option<Border>,
}

impl BorderSides {
    /// Creates a `BorderSides` with the same `border` on all four sides.
    #[must_use]
    pub const fn all(border: Border) -> Self {
        Self {
            top: Some(border),
            right: Some(border),
            bottom: Some(border),
            left: Some(border),
        }
    }

    /// Returns whether no side has been specified.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.top.is_none() && self.right.is_none() && self.bottom.is_none() && self.left.is_none()
    }

    /// Returns `Some(border)` when all four sides are present and equal.
    #[must_use]
    pub fn uniform(&self) -> Option<Border> {
        let top = self.top?;
        if self.right == Some(top) && self.bottom == Some(top) && self.left == Some(top) {
            Some(top)
        } else {
            None
        }
    }

    /// Overlays any specified sides from `other` onto `self`.
    pub fn apply(&mut self, other: &Self) {
        if other.top.is_some() {
            self.top = other.top;
        }
        if other.right.is_some() {
            self.right = other.right;
        }
        if other.bottom.is_some() {
            self.bottom = other.bottom;
        }
        if other.left.is_some() {
            self.left = other.left;
        }
    }
}

/// Paints uniform or per-side borders around `bounds` following `corners`.
///
/// When all four sides are equal, records a single `stroke_rect` or
/// `stroke_rounded_rect` (byte-identical to a uniform `Border`). When sides
/// differ on a rounded or squircle shape, each visible side is clipped at the
/// exact 45-degree superellipse miter point (`1 - 2^(-1/p)`) so adjacent sides
/// meet cleanly around corner arcs with no gap.
pub fn paint_border_sides(
    context: &mut PaintContext<'_>,
    bounds: Rect,
    corners: impl Into<ShapeCorners>,
    sides: BorderSides,
) {
    if bounds.is_empty() || sides.is_empty() {
        return;
    }
    let corners = corners.into();
    if let Some(border) = sides.uniform() {
        if !border.is_visible() {
            return;
        }
        if corners.radii == CornerRadii::ZERO {
            context.stroke_rect(bounds, border.width, border.color);
        } else {
            context.stroke_rounded_rect(bounds, corners, border.width, border.color);
        }
        return;
    }

    let w = bounds.size.width();
    let h = bounds.size.height();
    let x = bounds.origin.x;
    let y = bounds.origin.y;

    if corners.radii == CornerRadii::ZERO {
        if let Some(top) = sides.top.filter(Border::is_visible)
            && let Ok(size) = Size::new(w, top.width.min(h))
        {
            context.fill_rect(Rect::new(Point::new(x, y), size), top.color);
        }
        if let Some(bottom) = sides.bottom.filter(Border::is_visible) {
            let bh = bottom.width.min(h);
            if let Ok(size) = Size::new(w, bh) {
                context.fill_rect(Rect::new(Point::new(x, y + h - bh), size), bottom.color);
            }
        }
        if let Some(left) = sides.left.filter(Border::is_visible)
            && let Ok(size) = Size::new(left.width.min(w), h)
        {
            context.fill_rect(Rect::new(Point::new(x, y), size), left.color);
        }
        if let Some(right) = sides.right.filter(Border::is_visible) {
            let rw = right.width.min(w);
            if let Ok(size) = Size::new(rw, h) {
                context.fill_rect(Rect::new(Point::new(x + w - rw, y), size), right.color);
            }
        }
        return;
    }

    let radii = corners.radii.clamped(w.min(h) * 0.5);
    // Analytic 45-degree corner miter fraction for Lp squircle exponent `p`:
    // x = y = R * (1 - 2^(-1/p)).
    let miter = 1.0 - 0.5_f32.powf(1.0 / corners.squircle.clamp(2.0, 8.0));
    let has_left = sides.left.is_some_and(|b| b.is_visible());
    let has_right = sides.right.is_some_and(|b| b.is_visible());
    let has_top = sides.top.is_some_and(|b| b.is_visible());
    let has_bottom = sides.bottom.is_some_and(|b| b.is_visible());

    let paint_clipped = |ctx: &mut PaintContext<'_>, clip: Rect, border: Border| {
        if clip.is_empty() {
            return;
        }
        ctx.with_clip(clip, |ctx| {
            ctx.stroke_rounded_rect(bounds, corners, border.width, border.color);
        });
    };

    if let Some(left) = sides.left.filter(Border::is_visible) {
        let r = radii.top_left.max(radii.bottom_left);
        let band = if has_top || has_bottom {
            (r * miter + left.width).max(left.width)
        } else {
            r.max(left.width)
        }
        .min(w * 0.5);
        if let Ok(size) = Size::new(band, h) {
            paint_clipped(context, Rect::new(Point::new(x, y), size), left);
        }
    }
    if let Some(right) = sides.right.filter(Border::is_visible) {
        let r = radii.top_right.max(radii.bottom_right);
        let band = if has_top || has_bottom {
            (r * miter + right.width).max(right.width)
        } else {
            r.max(right.width)
        }
        .min(w * 0.5);
        if let Ok(size) = Size::new(band, h) {
            paint_clipped(context, Rect::new(Point::new(x + w - band, y), size), right);
        }
    }
    if let Some(top) = sides.top.filter(Border::is_visible) {
        let r = radii.top_left.max(radii.top_right);
        let band = if has_left || has_right {
            (r * miter + top.width).max(top.width)
        } else {
            r.max(top.width)
        }
        .min(h * 0.5);
        if let Ok(size) = Size::new(w, band) {
            paint_clipped(context, Rect::new(Point::new(x, y), size), top);
        }
    }
    if let Some(bottom) = sides.bottom.filter(Border::is_visible) {
        let r = radii.bottom_left.max(radii.bottom_right);
        let band = if has_left || has_right {
            (r * miter + bottom.width).max(bottom.width)
        } else {
            r.max(bottom.width)
        }
        .min(h * 0.5);
        if let Ok(size) = Size::new(w, band) {
            paint_clipped(context, Rect::new(Point::new(x, y + h - band), size), bottom);
        }
    }
}

/// A single drop shadow or inner shadow from DSS `box-shadow`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoxShadow {
    /// Horizontal offset in logical pixels (positive moves right).
    pub offset_x: f32,
    /// Vertical offset in logical pixels (positive moves down).
    pub offset_y: f32,
    /// Soft falloff width in logical pixels (`>= 0.0`).
    pub blur: f32,
    /// Spread radius in logical pixels (positive expands outer / shrinks inner).
    pub spread: f32,
    /// Explicit shadow color, or `None` to fall back to `Theme::shadow_color()`.
    pub color: Option<Color>,
    /// Whether the shadow is painted inside the element (`inset`).
    pub inset: bool,
}

impl BoxShadow {
    /// Creates an outer drop shadow.
    #[must_use]
    pub const fn outer(
        offset_x: f32,
        offset_y: f32,
        blur: f32,
        spread: f32,
        color: Color,
    ) -> Self {
        Self {
            offset_x,
            offset_y,
            blur,
            spread,
            color: Some(color),
            inset: false,
        }
    }

    /// Creates an inner (`inset`) shadow.
    #[must_use]
    pub const fn inner(
        offset_x: f32,
        offset_y: f32,
        blur: f32,
        spread: f32,
        color: Color,
    ) -> Self {
        Self {
            offset_x,
            offset_y,
            blur,
            spread,
            color: Some(color),
            inset: true,
        }
    }

    /// Returns the maximum distance this shadow reaches outside the element's
    /// bounds (zero for inset shadows).
    #[must_use]
    pub fn outer_reach(&self) -> f32 {
        if self.inset {
            return 0.0;
        }
        let max_offset = self.offset_x.abs().max(self.offset_y.abs());
        (max_offset + self.spread.max(0.0) + self.blur.max(0.0)).max(0.0)
    }
}

/// Locally overridable visual properties shared by surface-like widgets.
///
/// An absent property is deliberately different from a zero or transparent
/// value: widgets may resolve it from their theme or their own default. Margin
/// is not part of this type because it is interpreted by the parent layout.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SurfaceStyle {
    /// Fill color for the surface.
    pub background: Option<Color>,
    /// Optional border painted over the surface fill.
    pub border: Option<Border>,
    /// Radius of all surface corners in logical pixels.
    pub corner_radius: Option<f32>,
    /// Empty space between the surface edge and its direct child.
    pub padding: Option<Insets>,
    /// Kawase blur radius applied behind the surface in logical pixels.
    ///
    /// `None` or `Some(0.0)` records no backdrop blur.
    pub backdrop_blur: Option<f32>,
}
