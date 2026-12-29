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
    if sides.is_empty() {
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
    if bounds.is_empty() {
        return;
    }
    if corners.radii == CornerRadii::ZERO {
        paint_square_border_sides(context, bounds, sides);
    } else {
        paint_rounded_border_sides(context, bounds, corners, sides);
    }
}

fn paint_square_border_sides(context: &mut PaintContext<'_>, bounds: Rect, sides: BorderSides) {
    let width = bounds.size.width();
    let height = bounds.size.height();
    let origin_x = bounds.origin.x;
    let origin_y = bounds.origin.y;

    if let Some(top) = sides.top.filter(Border::is_visible)
        && let Ok(size) = Size::try_new(width, top.width.min(height))
    {
        context.fill_rect(Rect::new(Point::new(origin_x, origin_y), size), top.color);
    }
    if let Some(bottom) = sides.bottom.filter(Border::is_visible) {
        let band = bottom.width.min(height);
        if let Ok(size) = Size::try_new(width, band) {
            context.fill_rect(
                Rect::new(Point::new(origin_x, origin_y + height - band), size),
                bottom.color,
            );
        }
    }
    if let Some(left) = sides.left.filter(Border::is_visible)
        && let Ok(size) = Size::try_new(left.width.min(width), height)
    {
        context.fill_rect(Rect::new(Point::new(origin_x, origin_y), size), left.color);
    }
    if let Some(right) = sides.right.filter(Border::is_visible) {
        let band = right.width.min(width);
        if let Ok(size) = Size::try_new(band, height) {
            context.fill_rect(
                Rect::new(Point::new(origin_x + width - band, origin_y), size),
                right.color,
            );
        }
    }
}

fn paint_rounded_border_sides(
    context: &mut PaintContext<'_>,
    bounds: Rect,
    corners: ShapeCorners,
    sides: BorderSides,
) {
    let width = bounds.size.width();
    let height = bounds.size.height();
    let origin_x = bounds.origin.x;
    let origin_y = bounds.origin.y;
    let radii = corners.radii.clamped(width.min(height) * 0.5);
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

    let side_band = |radius: f32, border_width: f32, adjacent: bool, limit: f32| {
        let extent = if adjacent {
            (radius * miter + border_width).max(border_width)
        } else {
            radius.max(border_width)
        };
        extent.min(limit)
    };

    if let Some(left) = sides.left.filter(Border::is_visible) {
        let band = side_band(
            radii.top_left.max(radii.bottom_left),
            left.width,
            has_top || has_bottom,
            width * 0.5,
        );
        if let Ok(size) = Size::try_new(band, height) {
            paint_clipped(
                context,
                Rect::new(Point::new(origin_x, origin_y), size),
                left,
            );
        }
    }
    if let Some(right) = sides.right.filter(Border::is_visible) {
        let band = side_band(
            radii.top_right.max(radii.bottom_right),
            right.width,
            has_top || has_bottom,
            width * 0.5,
        );
        if let Ok(size) = Size::try_new(band, height) {
            paint_clipped(
                context,
                Rect::new(Point::new(origin_x + width - band, origin_y), size),
                right,
            );
        }
    }
    if let Some(top) = sides.top.filter(Border::is_visible) {
        let band = side_band(
            radii.top_left.max(radii.top_right),
            top.width,
            has_left || has_right,
            height * 0.5,
        );
        if let Ok(size) = Size::try_new(width, band) {
            paint_clipped(
                context,
                Rect::new(Point::new(origin_x, origin_y), size),
                top,
            );
        }
    }
    if let Some(bottom) = sides.bottom.filter(Border::is_visible) {
        let band = side_band(
            radii.bottom_left.max(radii.bottom_right),
            bottom.width,
            has_left || has_right,
            height * 0.5,
        );
        if let Ok(size) = Size::try_new(width, band) {
            paint_clipped(
                context,
                Rect::new(Point::new(origin_x, origin_y + height - band), size),
                bottom,
            );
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
    pub const fn outer(offset_x: f32, offset_y: f32, blur: f32, spread: f32, color: Color) -> Self {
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
    pub const fn inner(offset_x: f32, offset_y: f32, blur: f32, spread: f32, color: Color) -> Self {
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
