//! A named vector icon painted from procedural geometry.
//!
//! Every glyph is a handful of rotated capsules, rings, and dots — the same
//! display-list primitives the control glyphs use — so icons stay crisp at any
//! size and DPI without font glyphs, raster assets, or a cache.

use drawen_core::{Color, Constraints, Point, Rect, Size};
use drawen_render::PaintContext;
use drawen_ui::{DssStyle, LayoutContext, LayoutResult, StyleTarget, UiEnvironment, Widget};

use crate::glyphs::{paint_chevron, paint_tick, segment};

const DEFAULT_SIZE: f32 = 16.0;

/// The named glyphs an [`Icon`] can paint.
///
/// All glyphs are procedural vector geometry sized to the icon box, so they
/// render identically on every backend at any scale.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum IconName {
    /// A checkmark, identical to the checkbox tick.
    Check,
    /// A diagonal cross for close and dismiss actions.
    Close,
    /// A plus sign for add actions.
    Plus,
    /// A horizontal bar for remove actions.
    Minus,
    /// A chevron opening upward.
    ChevronUp,
    /// A chevron opening downward, identical to the dropdown arrow.
    ChevronDown,
    /// A chevron opening to the left.
    ChevronLeft,
    /// A chevron opening to the right.
    ChevronRight,
    /// An arrow pointing up.
    ArrowUp,
    /// An arrow pointing down.
    ArrowDown,
    /// An arrow pointing left.
    ArrowLeft,
    /// An arrow pointing right.
    ArrowRight,
    /// A magnifier for search affordances.
    Search,
    /// Three horizontal bars for menu affordances.
    Menu,
    /// A circled lowercase i for informational notices.
    Info,
    /// A triangle with an exclamation for warnings.
    Warning,
    /// A circled cross for errors.
    Error,
    /// A filled dot for status indicators.
    Dot,
}

impl IconName {
    /// Every glyph in declaration order, for galleries and exhaustive tests.
    pub const ALL: [Self; 18] = [
        Self::Check,
        Self::Close,
        Self::Plus,
        Self::Minus,
        Self::ChevronUp,
        Self::ChevronDown,
        Self::ChevronLeft,
        Self::ChevronRight,
        Self::ArrowUp,
        Self::ArrowDown,
        Self::ArrowLeft,
        Self::ArrowRight,
        Self::Search,
        Self::Menu,
        Self::Info,
        Self::Warning,
        Self::Error,
        Self::Dot,
    ];
}

/// A decorative vector icon.
///
/// The icon paints one named glyph ([`IconName`]) into a square box of
/// [`Self::size`] logical pixels, constrained like any fixed-size widget. The
/// color resolves from the explicit [`Self::with_color`], then the DSS
/// `color` declaration, then the theme foreground; the stroke width defaults
/// to 12% of the box (at least one pixel) and can be overridden with
/// [`Self::with_stroke`].
///
/// Icons are hit-test transparent: wrap one in a `Button` or handle events on
/// a parent to make it interactive. After mounting, change the glyph, size,
/// color, or stroke through `UiRuntime::widget_mut_as::<Icon>(id)`, which
/// invalidates layout and paint.
pub struct Icon {
    name: IconName,
    size: f32,
    color: Option<Color>,
    stroke: Option<f32>,
}

impl Icon {
    /// Creates an icon of `name` at the default 16-pixel size.
    #[must_use]
    pub const fn new(name: IconName) -> Self {
        Self {
            name,
            size: DEFAULT_SIZE,
            color: None,
            stroke: None,
        }
    }

    /// Returns the painted glyph.
    #[must_use]
    pub const fn name(&self) -> IconName {
        self.name
    }

    /// Returns the square box side in logical pixels.
    #[must_use]
    pub const fn size(&self) -> f32 {
        self.size
    }

    /// Returns the explicit color, or `None` when the DSS and theme resolve it.
    #[must_use]
    pub const fn color(&self) -> Option<Color> {
        self.color
    }

    /// Returns the explicit stroke width, or `None` for the size-derived default.
    #[must_use]
    pub const fn stroke(&self) -> Option<f32> {
        self.stroke
    }

    /// Returns this icon painting `name`.
    #[must_use]
    pub const fn with_name(mut self, name: IconName) -> Self {
        self.name = name;
        self
    }

    /// Returns this icon with a square box of `size` logical pixels.
    ///
    /// Negative and non-finite sizes normalize to zero.
    #[must_use]
    pub fn with_size(mut self, size: f32) -> Self {
        self.set_size(size);
        self
    }

    /// Returns this icon with an explicit color.
    #[must_use]
    pub const fn with_color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }

    /// Returns this icon with an explicit stroke width in logical pixels.
    ///
    /// Non-positive and non-finite widths fall back to the size-derived
    /// default; the painted stroke never exceeds half the box.
    #[must_use]
    pub fn with_stroke(mut self, stroke: f32) -> Self {
        self.set_stroke(stroke);
        self
    }

    /// Sets the painted glyph; see [`Self::with_name`].
    pub const fn set_name(&mut self, name: IconName) {
        self.name = name;
    }

    /// Sets the box side; see [`Self::with_size`].
    pub fn set_size(&mut self, size: f32) {
        self.size = size.max(0.0);
    }

    /// Sets the explicit color; see [`Self::with_color`].
    pub const fn set_color(&mut self, color: Color) {
        self.color = Some(color);
    }

    /// Sets the stroke width; see [`Self::with_stroke`].
    pub fn set_stroke(&mut self, stroke: f32) {
        self.stroke = if stroke.is_finite() && stroke > 0.0 {
            Some(stroke)
        } else {
            None
        };
    }
}

impl Widget for Icon {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn layout(
        &mut self,
        _context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        LayoutResult::new(constraints.constrain(size(self.size, self.size)))
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("icon")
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
        let side = bounds.size.width().min(bounds.size.height());
        let color = self
            .color
            .or(style.foreground)
            .unwrap_or_else(|| environment.theme().foreground());
        let thickness = self.stroke.unwrap_or((side * 0.12).max(1.0));
        paint_glyph(context, self.name, bounds, thickness, color);
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// Paints `name` into `bounds` with `thickness`-wide strokes of `color`.
///
/// Every capsule records one composed transform, matching the control-glyph
/// idiom; nothing nests, so the geometry is identical on every backend.
pub(crate) fn paint_glyph(
    context: &mut PaintContext<'_>,
    name: IconName,
    bounds: Rect,
    thickness: f32,
    color: Color,
) {
    let side = bounds.size.width().min(bounds.size.height());
    let thickness = thickness.min(side / 2.0);
    if side <= 0.0 || thickness <= 0.0 {
        return;
    }
    let origin = bounds.origin;
    let point = |x: f32, y: f32| Point::new(origin.x + x * side, origin.y + y * side);
    let center = point(0.5, 0.5);
    let quarter = std::f32::consts::FRAC_PI_4;
    let half_pi = std::f32::consts::FRAC_PI_2;
    match name {
        IconName::Check => paint_tick(context, bounds, thickness, color),
        IconName::Close => {
            segment(context, center, side * 0.62, quarter, thickness, color);
            segment(context, center, side * 0.62, -quarter, thickness, color);
        }
        IconName::Plus => {
            segment(context, center, side * 0.62, 0.0, thickness, color);
            segment(context, center, side * 0.62, half_pi, thickness, color);
        }
        IconName::Minus => segment(context, center, side * 0.62, 0.0, thickness, color),
        IconName::ChevronUp => {
            paint_chevron(context, center, side * 0.62, thickness, true, color);
        }
        IconName::ChevronDown => {
            paint_chevron(context, center, side * 0.62, thickness, false, color);
        }
        IconName::ChevronLeft => {
            rotated_chevron(context, center, side * 0.62, thickness, half_pi, color);
        }
        IconName::ChevronRight => {
            rotated_chevron(context, center, side * 0.62, thickness, -half_pi, color);
        }
        IconName::ArrowUp => paint_arrow(context, center, side, thickness, color, half_pi * 2.0),
        IconName::ArrowDown => paint_arrow(context, center, side, thickness, color, 0.0),
        IconName::ArrowLeft => paint_arrow(context, center, side, thickness, color, half_pi),
        IconName::ArrowRight => paint_arrow(context, center, side, thickness, color, -half_pi),
        IconName::Search => paint_search(context, bounds, side, thickness, color),
        IconName::Menu => {
            for offset in [-0.22, 0.0, 0.22] {
                segment(
                    context,
                    point(0.5, 0.5 + offset),
                    side * 0.72,
                    0.0,
                    thickness,
                    color,
                );
            }
        }
        IconName::Info => paint_info(context, bounds, side, thickness, color),
        IconName::Warning => paint_warning(context, bounds, side, thickness, color),
        IconName::Error => paint_error(context, bounds, side, thickness, color),
        IconName::Dot => paint_dot(context, center, side * 0.5, color),
    }
}

/// Paints a magnifier: a ring with a diagonal handle.
fn paint_search(
    context: &mut PaintContext<'_>,
    bounds: Rect,
    side: f32,
    thickness: f32,
    color: Color,
) {
    let origin = bounds.origin;
    let point = |x: f32, y: f32| Point::new(origin.x + x * side, origin.y + y * side);
    let ring_side = side * 0.62;
    let ring = Rect::new(point(0.06, 0.06), size(ring_side, ring_side));
    context.stroke_rounded_rect(ring, ring_side / 2.0, thickness, color);
    let diagonal = std::f32::consts::FRAC_1_SQRT_2;
    let handle_len = side * 0.34;
    let start = point(0.06 + 0.62 * 0.85, 0.06 + 0.62 * 0.85);
    let handle_center = Point::new(
        start.x + diagonal * handle_len / 2.0,
        start.y + diagonal * handle_len / 2.0,
    );
    segment(
        context,
        handle_center,
        handle_len,
        std::f32::consts::FRAC_PI_4,
        thickness,
        color,
    );
}

/// Paints a circled lowercase i: a ring, a dot, and a stem.
fn paint_info(
    context: &mut PaintContext<'_>,
    bounds: Rect,
    side: f32,
    thickness: f32,
    color: Color,
) {
    let origin = bounds.origin;
    let point = |x: f32, y: f32| Point::new(origin.x + x * side, origin.y + y * side);
    paint_ring(context, bounds, side, thickness, color);
    paint_dot(context, point(0.5, 0.30), thickness * 1.2, color);
    segment(
        context,
        point(0.5, 0.575),
        side * 0.27,
        std::f32::consts::FRAC_PI_2,
        thickness,
        color,
    );
}

/// Paints a warning triangle with an exclamation inside.
fn paint_warning(
    context: &mut PaintContext<'_>,
    bounds: Rect,
    side: f32,
    thickness: f32,
    color: Color,
) {
    let origin = bounds.origin;
    let point = |x: f32, y: f32| Point::new(origin.x + x * side, origin.y + y * side);
    let apex = point(0.5, 0.12);
    let right = point(0.90, 0.86);
    let left = point(0.10, 0.86);
    for (start, end) in [(apex, right), (right, left), (left, apex)] {
        let mid = Point::new(start.x.midpoint(end.x), start.y.midpoint(end.y));
        let dx = end.x - start.x;
        let dy = end.y - start.y;
        segment(context, mid, dx.hypot(dy), dy.atan2(dx), thickness, color);
    }
    segment(
        context,
        point(0.5, 0.52),
        side * 0.20,
        std::f32::consts::FRAC_PI_2,
        thickness,
        color,
    );
    paint_dot(context, point(0.5, 0.72), thickness * 1.2, color);
}

/// Paints a circled cross: a ring with two crossed capsules inside.
fn paint_error(
    context: &mut PaintContext<'_>,
    bounds: Rect,
    side: f32,
    thickness: f32,
    color: Color,
) {
    let center = Point::new(bounds.origin.x + side / 2.0, bounds.origin.y + side / 2.0);
    let quarter = std::f32::consts::FRAC_PI_4;
    paint_ring(context, bounds, side, thickness, color);
    segment(context, center, side * 0.38, quarter, thickness, color);
    segment(context, center, side * 0.38, -quarter, thickness, color);
}

/// Paints a chevron whose elbow points along `angle` (0 opens downward).
///
/// The arm centers and angles are rotated in world space so each capsule
/// records a single transform, exactly like the unrotated control chevron.
fn rotated_chevron(
    context: &mut PaintContext<'_>,
    center: Point,
    width: f32,
    thickness: f32,
    angle: f32,
    color: Color,
) {
    let arm = width * std::f32::consts::FRAC_1_SQRT_2;
    let quarter = std::f32::consts::FRAC_PI_4;
    let cos = angle.cos();
    let sin = angle.sin();
    for (side, arm_angle) in [(-1.0, quarter), (1.0, -quarter)] {
        let local_x = side * width / 4.0;
        let arm_center = Point::new(center.x + local_x * cos, center.y + local_x * sin);
        segment(
            context,
            arm_center,
            arm,
            arm_angle + angle,
            thickness,
            color,
        );
    }
}

/// Paints an arrow pointing along `angle` (0 points down): a shaft capsule
/// and a two-arm chevron head, all rotated in world space.
fn paint_arrow(
    context: &mut PaintContext<'_>,
    center: Point,
    side: f32,
    thickness: f32,
    color: Color,
    angle: f32,
) {
    let cos = angle.cos();
    let sin = angle.sin();
    let place = |x: f32, y: f32| -> Point {
        Point::new(
            center.x + (x * cos - y * sin) * side,
            center.y + (x * sin + y * cos) * side,
        )
    };
    let half_pi = std::f32::consts::FRAC_PI_2;
    let quarter = std::f32::consts::FRAC_PI_4;
    segment(
        context,
        place(0.0, -0.02),
        side * 0.64,
        half_pi + angle,
        thickness,
        color,
    );
    let head_width = side * 0.40;
    let arm = head_width * std::f32::consts::FRAC_1_SQRT_2;
    for (sign, arm_angle) in [(-1.0, quarter), (1.0, -quarter)] {
        segment(
            context,
            place(sign * 0.10, 0.20),
            arm,
            arm_angle + angle,
            thickness,
            color,
        );
    }
}

/// Strokes a circular ring inset so the stroke stays inside the square box.
fn paint_ring(
    context: &mut PaintContext<'_>,
    bounds: Rect,
    side: f32,
    thickness: f32,
    color: Color,
) {
    let ring_side = (side - thickness).max(0.0);
    let inset = thickness / 2.0;
    let ring = Rect::new(
        Point::new(bounds.origin.x + inset, bounds.origin.y + inset),
        size(ring_side, ring_side),
    );
    context.stroke_rounded_rect(ring, ring_side / 2.0, thickness, color);
}

/// Fills a circular dot of `diameter` centered on `center`.
fn paint_dot(context: &mut PaintContext<'_>, center: Point, diameter: f32, color: Color) {
    let rect = Rect::new(
        Point::new(center.x - diameter / 2.0, center.y - diameter / 2.0),
        size(diameter, diameter),
    );
    context.fill_rounded_rect(rect, diameter / 2.0, color);
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("icon geometry stays finite")
}

#[cfg(test)]
mod tests {
    use drawen_core::{Affine, Color, Constraints, Point, Rect, Size};
    use drawen_render::{DisplayCommand, DisplayList, PaintContext};
    use drawen_ui::{DssStyle, StyleSheet, UiEnvironment, UiRuntime, Widget};

    use super::{Icon, IconName, paint_glyph};
    use crate::glyphs;

    fn bounds() -> Rect {
        Rect::new(
            Point::new(10.0, 20.0),
            Size::new(18.0, 18.0).expect("valid icon bounds"),
        )
    }

    fn painted(icon: &Icon) -> DisplayList {
        let mut list = DisplayList::new();
        icon.paint(
            &mut PaintContext::new(&mut list),
            &UiEnvironment::default(),
            bounds(),
        );
        list
    }

    fn capsules(list: &DisplayList) -> Vec<(Rect, f32, Affine)> {
        let mut transform = Affine::IDENTITY;
        let mut stack = Vec::new();
        let mut out = Vec::new();
        for command in list.commands() {
            match command {
                DisplayCommand::Save => stack.push(transform),
                DisplayCommand::Restore => transform = stack.pop().expect("balanced scopes"),
                DisplayCommand::Transform { transform: next } => {
                    transform = transform.then(*next);
                }
                DisplayCommand::FillRoundedRect { rect, corners, .. } => {
                    out.push((*rect, corners.radii.top_left, transform));
                }
                _ => {}
            }
        }
        out
    }

    fn first_color(list: &DisplayList) -> Color {
        list.commands()
            .iter()
            .find_map(|command| match command {
                DisplayCommand::FillRoundedRect { color, .. }
                | DisplayCommand::StrokeRoundedRect { color, .. } => Some(*color),
                _ => None,
            })
            .expect("the icon paints something")
    }

    #[test]
    fn defaults_to_a_sixteen_pixel_square() {
        let mut runtime = UiRuntime::new(Icon::new(IconName::Check));
        let result = runtime
            .layout(Constraints::loose(
                Size::new(100.0, 100.0).expect("valid constraints"),
            ))
            .expect("icon layout succeeds");
        assert!((result.size().width() - 16.0).abs() < f32::EPSILON);
        assert!((result.size().height() - 16.0).abs() < f32::EPSILON);

        let mut small = UiRuntime::new(Icon::new(IconName::Check));
        let constrained = small
            .layout(
                Constraints::tight(Size::new(10.0, 10.0).expect("valid constraints"))
                    .expect("valid tight constraints"),
            )
            .expect("constrained layout succeeds");
        assert!((constrained.size().width() - 10.0).abs() < f32::EPSILON);
    }

    #[test]
    fn setters_normalize_like_the_builders() {
        let built = Icon::new(IconName::Dot)
            .with_size(-5.0)
            .with_stroke(0.0)
            .with_color(Color::WHITE);
        assert!((built.size() - 0.0).abs() < f32::EPSILON);
        assert_eq!(built.stroke(), None);
        let mut set = Icon::new(IconName::Dot);
        set.set_size(f32::NAN);
        set.set_stroke(f32::NAN);
        set.set_color(Color::WHITE);
        assert!((set.size() - 0.0).abs() < f32::EPSILON);
        assert_eq!(set.stroke(), None);
        assert_eq!(set.color(), Some(Color::WHITE));

        let mut stroked = Icon::new(IconName::Dot);
        stroked.set_stroke(2.5);
        assert_eq!(stroked.stroke(), Some(2.5));
        stroked.set_stroke(-1.0);
        assert_eq!(stroked.stroke(), None, "non-positive falls back to default");
        assert_eq!(
            Icon::new(IconName::Dot).with_stroke(2.5).stroke(),
            Some(2.5)
        );
    }

    #[test]
    fn check_reuses_the_control_tick() {
        let icon = Icon::new(IconName::Check)
            .with_color(Color::WHITE)
            .with_stroke(2.0);
        let mut expected = DisplayList::new();
        glyphs::paint_tick(
            &mut PaintContext::new(&mut expected),
            bounds(),
            2.0,
            Color::WHITE,
        );
        assert_eq!(painted(&icon).commands(), expected.commands());
    }

    #[test]
    fn every_name_paints_inside_its_bounds() {
        let area = bounds();
        for name in IconName::ALL {
            let list = painted(&Icon::new(name).with_color(Color::WHITE));
            assert!(
                !list.commands().is_empty(),
                "{name:?} paints something at the default size"
            );
            let mut transform = Affine::IDENTITY;
            let mut stack = Vec::new();
            for command in list.commands() {
                match command {
                    DisplayCommand::Save => stack.push(transform),
                    DisplayCommand::Restore => {
                        transform = stack.pop().expect("balanced scopes");
                    }
                    DisplayCommand::Transform { transform: next } => {
                        transform = transform.then(*next);
                    }
                    DisplayCommand::FillRoundedRect { rect, .. } => {
                        check_rect(*rect, transform, area, 0.0, name);
                    }
                    DisplayCommand::StrokeRoundedRect { rect, width, .. } => {
                        check_rect(*rect, transform, area, width / 2.0, name);
                    }
                    _ => {}
                }
            }
            assert_eq!(stack.len(), 0, "{name:?} balances its scopes");
        }
    }

    fn check_rect(rect: Rect, transform: Affine, area: Rect, slack: f32, name: IconName) {
        for corner in [
            rect.origin,
            Point::new(rect.right(), rect.origin.y),
            Point::new(rect.origin.x, rect.bottom()),
            Point::new(rect.right(), rect.bottom()),
        ] {
            let mapped = transform.transform_point(corner);
            assert!(
                mapped.x >= area.origin.x - slack - 0.01
                    && mapped.x <= area.right() + slack + 0.01
                    && mapped.y >= area.origin.y - slack - 0.01
                    && mapped.y <= area.bottom() + slack + 0.01,
                "{name:?} stays inside its box: {mapped:?}"
            );
        }
    }

    #[test]
    fn chevrons_rotate_the_same_two_arms() {
        let angles = |name: IconName| -> Vec<f32> {
            capsules(&painted(&Icon::new(name).with_color(Color::WHITE)))
                .iter()
                .map(|(_, _, transform)| transform.xy.atan2(transform.xx))
                .collect()
        };
        let down = angles(IconName::ChevronDown);
        let up = angles(IconName::ChevronUp);
        let left = angles(IconName::ChevronLeft);
        let right = angles(IconName::ChevronRight);
        assert_eq!(down.len(), 2);
        let half_pi = std::f32::consts::FRAC_PI_2;
        for (down, left) in down.iter().zip(&left) {
            assert!((left - down - half_pi).abs() < 1e-4, "left rotates +90°");
        }
        for (down, right) in down.iter().zip(&right) {
            assert!((right - down + half_pi).abs() < 1e-4, "right rotates -90°");
        }
        for (down, up) in down.iter().zip(&up) {
            assert!((down + up).abs() < 1e-4, "up mirrors down");
        }
    }

    #[test]
    fn arrows_point_along_their_name() {
        // The shaft is the longest capsule; its angle encodes the direction.
        for (name, expected) in [
            (IconName::ArrowDown, std::f32::consts::FRAC_PI_2),
            (IconName::ArrowUp, -std::f32::consts::FRAC_PI_2),
            (IconName::ArrowLeft, std::f32::consts::PI),
            (IconName::ArrowRight, 0.0),
        ] {
            let caps = capsules(&painted(&Icon::new(name).with_color(Color::WHITE)));
            assert_eq!(caps.len(), 3, "{name:?} is a shaft and two head arms");
            let shaft = caps
                .iter()
                .max_by(|a, b| a.0.size.width().total_cmp(&b.0.size.width()))
                .expect("a shaft exists");
            let angle = shaft
                .2
                .xy
                .atan2(shaft.2.xx)
                .rem_euclid(std::f32::consts::PI);
            let expected = expected.rem_euclid(std::f32::consts::PI);
            assert!(
                (angle - expected).abs() < 1e-4
                    || (angle - expected - std::f32::consts::PI).abs() < 1e-4,
                "{name:?} shaft points along the name: {angle} vs {expected}"
            );
        }
    }

    #[test]
    fn menu_paints_three_bars_and_dot_one_circle() {
        let menu = capsules(&painted(
            &Icon::new(IconName::Menu).with_color(Color::WHITE),
        ));
        assert_eq!(menu.len(), 3);
        for (rect, radius, transform) in &menu {
            assert!((radius - rect.size.height() / 2.0).abs() < f32::EPSILON);
            assert!(transform.xy.abs() < 1e-5, "bars stay horizontal");
        }
        let dot = capsules(&painted(&Icon::new(IconName::Dot).with_color(Color::WHITE)));
        assert_eq!(dot.len(), 1);
        let (rect, radius, _) = dot[0];
        assert!(
            (rect.size.width() - 9.0).abs() < f32::EPSILON,
            "half the box"
        );
        assert!((radius - 4.5).abs() < f32::EPSILON, "fully rounded");
    }

    #[test]
    fn color_resolves_explicit_then_dss_then_theme() {
        let theme_foreground = UiEnvironment::default().theme().foreground();
        let plain = Icon::new(IconName::Dot);
        assert_eq!(first_color(&painted(&plain)), theme_foreground);

        let mut list = DisplayList::new();
        let style = DssStyle {
            foreground: Some(Color::rgb(0.0, 0.0, 1.0)),
            ..DssStyle::default()
        };
        plain.paint_styled(
            &mut PaintContext::new(&mut list),
            &UiEnvironment::default(),
            bounds(),
            &style,
        );
        assert_eq!(first_color(&list), Color::rgb(0.0, 0.0, 1.0));

        let explicit = plain.with_color(Color::rgb(1.0, 0.0, 0.0));
        let mut list = DisplayList::new();
        explicit.paint_styled(
            &mut PaintContext::new(&mut list),
            &UiEnvironment::default(),
            bounds(),
            &style,
        );
        assert_eq!(first_color(&list), Color::rgb(1.0, 0.0, 0.0));
    }

    #[test]
    fn dss_color_reaches_the_mounted_icon() {
        let mut runtime = UiRuntime::new(Icon::new(IconName::Dot));
        runtime.environment_mut().set_stylesheet(Some(
            StyleSheet::parse("icon { color: #ff0000; }").expect("valid DSS"),
        ));
        runtime
            .layout(Constraints::loose(
                Size::new(40.0, 40.0).expect("valid constraints"),
            ))
            .expect("icon layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("icon paint succeeds");
        assert_eq!(first_color(&list), Color::rgb(1.0, 0.0, 0.0));
    }

    #[test]
    fn stroke_override_thickens_the_capsules() {
        let default = capsules(&painted(
            &Icon::new(IconName::Minus).with_color(Color::WHITE),
        ));
        let thick = capsules(&painted(
            &Icon::new(IconName::Minus)
                .with_color(Color::WHITE)
                .with_stroke(4.0),
        ));
        assert!((default[0].1 - 18.0 * 0.12 / 2.0).abs() < 0.01);
        assert!((thick[0].1 - 2.0).abs() < f32::EPSILON);
        // The painted stroke never exceeds half the box.
        let extreme = capsules(&painted(
            &Icon::new(IconName::Minus)
                .with_color(Color::WHITE)
                .with_stroke(100.0),
        ));
        assert!((extreme[0].1 - 4.5).abs() < f32::EPSILON);
    }

    #[test]
    fn zero_size_paints_nothing_and_icons_ignore_hits() {
        let mut list = DisplayList::new();
        paint_glyph(
            &mut PaintContext::new(&mut list),
            IconName::Check,
            Rect::new(Point::ZERO, Size::ZERO),
            2.0,
            Color::WHITE,
        );
        assert_eq!(list.commands().len(), 0);
        assert!(!Icon::new(IconName::Check).participates_in_hit_test());
    }
}
