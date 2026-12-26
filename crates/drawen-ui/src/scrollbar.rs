//! Shared overlay-scrollbar geometry, interaction state, and painting.
//!
//! Scrollable widgets keep ownership of their offset (a [`Property`] or plain
//! state) and their scroll signals; this module is plain data they embed. A
//! widget measures its viewport and content during layout, asks for a
//! [`ScrollbarGeometry`], routes pointer presses through [`Scrollbar::press`],
//! applies the returned intent with its own offset write, and paints with
//! [`Scrollbar::paint`]. Nothing here is a widget: there is no second tree,
//! no focus stop, and no platform access.
//!
//! [`Property`]: crate::Property

use drawen_core::{Point, PointerButton, PointerEvent, PointerId, Rect, Size};
use drawen_render::PaintContext;

use crate::{Theme, paint_glass_surface_with_tint};

/// The axis a scrollbar runs along.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ScrollbarAxis {
    /// A horizontal bar along the bottom edge.
    Horizontal,
    /// A vertical bar along the trailing (right) edge.
    #[default]
    Vertical,
}

/// Size inputs of a scrollbar, in logical pixels.
///
/// [`Self::from_theme`] reads the theme's scrollbar token family; a widget
/// with a reserved (non-overlay) bar can supply its own metrics instead.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollbarMetrics {
    /// Track thickness across the axis.
    pub thickness: f32,
    /// Gap between the track and the viewport ends, and between the track
    /// and the trailing edge. The hit strip extends to the edge.
    pub inset: f32,
    /// Shortest thumb, so a very long content's scrollbar stays grabbable.
    pub min_thumb: f32,
    /// Shrink of the thumb inside the track across the axis, per side.
    pub thumb_inset: f32,
}

impl ScrollbarMetrics {
    /// Reads the overlay-scrollbar metrics from the theme tokens.
    #[must_use]
    pub fn from_theme(theme: &dyn Theme) -> Self {
        Self {
            thickness: theme.scrollbar_thickness(),
            inset: theme.scrollbar_inset(),
            min_thumb: theme.scrollbar_min_thumb(),
            thumb_inset: 0.0,
        }
    }
}

/// The hit strip, painted track, and thumb of a scrollbar, in widget-local
/// coordinates. Present only while the content overflows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollbarGeometry {
    /// Pointer hit area: the track plus the inset gap to the viewport edge.
    pub strip: Rect,
    /// The painted track.
    pub track: Rect,
    /// The thumb within the track, sized by the visible fraction and
    /// positioned by the offset.
    pub thumb: Rect,
}

impl ScrollbarGeometry {
    /// Computes the bar along the trailing edge of `viewport`.
    ///
    /// `offset` is clamped into `0.0..=max_offset`; `visible` and `content`
    /// are the axis lengths of the viewport and the full content. Returns
    /// `None` when nothing overflows or the track has no room.
    #[must_use]
    pub fn new(
        viewport: Rect,
        axis: ScrollbarAxis,
        metrics: ScrollbarMetrics,
        offset: f32,
        max_offset: f32,
        visible: f32,
        content: f32,
    ) -> Option<Self> {
        if max_offset <= 0.0 || content <= 0.0 || metrics.thickness <= 0.0 {
            return None;
        }
        let along = axis_length(viewport.size, axis);
        let track_length = along - metrics.inset * 2.0;
        if track_length <= 0.0 {
            return None;
        }
        let cross_end = match axis {
            ScrollbarAxis::Horizontal => viewport.bottom(),
            ScrollbarAxis::Vertical => viewport.right(),
        };
        let cross_start = cross_end - metrics.inset - metrics.thickness;
        let along_start = axis_origin(viewport, axis);
        let thumb_length = (track_length * visible.max(0.0) / content)
            .max(metrics.min_thumb)
            .min(track_length);
        let travel = track_length - thumb_length;
        let ratio = offset.clamp(0.0, max_offset) / max_offset;
        let thumb_start = along_start + metrics.inset + ratio * travel;
        let thumb_cross = (metrics.thickness - metrics.thumb_inset * 2.0).max(0.0);
        let (strip, track, thumb) = match axis {
            ScrollbarAxis::Horizontal => (
                rect(
                    along_start,
                    cross_start,
                    along,
                    metrics.thickness + metrics.inset,
                ),
                rect(
                    along_start + metrics.inset,
                    cross_start,
                    track_length,
                    metrics.thickness,
                ),
                rect(
                    thumb_start,
                    cross_start + metrics.thumb_inset,
                    thumb_length,
                    thumb_cross,
                ),
            ),
            ScrollbarAxis::Vertical => (
                rect(
                    cross_start,
                    along_start,
                    metrics.thickness + metrics.inset,
                    along,
                ),
                rect(
                    cross_start,
                    along_start + metrics.inset,
                    metrics.thickness,
                    track_length,
                ),
                rect(
                    cross_start + metrics.thumb_inset,
                    thumb_start,
                    thumb_cross,
                    thumb_length,
                ),
            ),
        };
        Some(Self {
            strip,
            track,
            thumb,
        })
    }
}

/// What a primary press on the bar did.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScrollbarPress {
    /// The thumb was grabbed; captured moves report [`Scrollbar::drag_offset`].
    Grab,
    /// The track was pressed outside the thumb. `direction` is `-1.0` or
    /// `1.0` toward the press for a one-viewport page step; `jump` is the
    /// offset that centers the thumb under the pointer, and the drag
    /// continues from there for widgets that grab on a track press.
    Track {
        /// Page direction toward the press.
        direction: f32,
        /// Offset centering the thumb under the press.
        jump: f32,
    },
}

/// Interaction state of one scrollbar: hover and a captured thumb drag.
///
/// The widget owns the offset; this state only remembers the grab and the
/// hover tint. Construct it with [`Self::new`] and keep it in the widget.
#[derive(Debug, Default)]
pub struct Scrollbar {
    hover: bool,
    drag: Option<PointerId>,
    grab: f32,
}

impl Scrollbar {
    /// Creates an idle scrollbar.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            hover: false,
            drag: None,
            grab: 0.0,
        }
    }

    /// Returns whether a thumb drag is captured.
    #[must_use]
    pub const fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// Returns the pointer dragging the thumb, if any.
    #[must_use]
    pub const fn dragging_pointer(&self) -> Option<PointerId> {
        self.drag
    }

    /// Returns whether the pointer hovers the hit strip.
    #[must_use]
    pub const fn is_hovered(&self) -> bool {
        self.hover
    }

    /// Handles a primary press, returning `None` when it lands outside the
    /// hit strip. A thumb press grabs it; a track press reports the page
    /// direction and the centered jump, and arms the drag so a widget that
    /// captures the pointer can continue scrolling from the track press.
    /// A widget that only pages on a track click calls [`Self::cancel`].
    pub fn press(
        &mut self,
        pointer: &PointerEvent,
        geometry: &ScrollbarGeometry,
        axis: ScrollbarAxis,
        max_offset: f32,
    ) -> Option<ScrollbarPress> {
        if pointer.button != Some(PointerButton::Primary)
            || !geometry.strip.contains(pointer.position)
        {
            return None;
        }
        let coordinate = axis_coordinate(pointer.position, axis);
        if geometry.thumb.contains(pointer.position) {
            self.drag = Some(pointer.pointer_id);
            self.grab = coordinate - axis_origin(geometry.thumb, axis);
            return Some(ScrollbarPress::Grab);
        }
        let track_origin = axis_origin(geometry.track, axis);
        let thumb_length = axis_length(geometry.thumb.size, axis);
        let travel = axis_length(geometry.track.size, axis) - thumb_length;
        let center = axis_origin(geometry.thumb, axis) + thumb_length / 2.0;
        let direction = if coordinate < center { -1.0 } else { 1.0 };
        let top = (coordinate - thumb_length / 2.0 - track_origin).clamp(0.0, travel.max(0.0));
        let jump = if travel > 0.0 {
            top / travel * max_offset
        } else {
            0.0
        };
        self.drag = Some(pointer.pointer_id);
        self.grab = (coordinate - track_origin - top).clamp(0.0, thumb_length);
        Some(ScrollbarPress::Track { direction, jump })
    }

    /// Returns the offset for a captured drag move, or `None` when this
    /// pointer is not dragging or the thumb fills the track. The value is a
    /// ratio of `max_offset`; the widget's own setter clamps and signals.
    #[must_use]
    pub fn drag_offset(
        &self,
        pointer: &PointerEvent,
        geometry: &ScrollbarGeometry,
        axis: ScrollbarAxis,
        max_offset: f32,
    ) -> Option<f32> {
        if self.drag != Some(pointer.pointer_id) {
            return None;
        }
        let travel =
            axis_length(geometry.track.size, axis) - axis_length(geometry.thumb.size, axis);
        if travel <= 0.0 {
            return None;
        }
        let origin = axis_coordinate(pointer.position, axis) - self.grab;
        let ratio = ((origin - axis_origin(geometry.track, axis)) / travel).clamp(0.0, 1.0);
        Some(ratio * max_offset)
    }

    /// Ends a captured drag, returning whether this pointer was dragging.
    pub fn release(&mut self, pointer_id: PointerId) -> bool {
        if self.drag == Some(pointer_id) {
            self.drag = None;
            true
        } else {
            false
        }
    }

    /// Drops an armed drag without a pointer event, for widgets that page on
    /// a track press instead of continuing a drag from it.
    pub fn cancel(&mut self) {
        self.drag = None;
    }

    /// Updates the hover tint from a pointer move (`Some`) or leave (`None`),
    /// returning whether the tint changed and a redraw is due.
    pub fn update_hover(
        &mut self,
        position: Option<Point>,
        geometry: Option<&ScrollbarGeometry>,
    ) -> bool {
        let hovered = position
            .zip(geometry)
            .is_some_and(|(position, geometry)| geometry.strip.contains(position));
        let changed = hovered != self.hover;
        self.hover = hovered;
        changed
    }

    /// Paints the track and thumb at `origin` (the widget's bounds origin),
    /// tinted by the theme's scrollbar tokens and the hover/drag state.
    pub fn paint(
        &self,
        context: &mut PaintContext<'_>,
        origin: Point,
        geometry: &ScrollbarGeometry,
        theme: &dyn Theme,
    ) {
        let track = offset_rect(geometry.track, origin);
        let thumb = offset_rect(geometry.thumb, origin);
        context.fill_rounded_rect(
            track,
            cross_thickness(track.size) / 2.0,
            theme.scrollbar_track(),
        );
        let thumb_color = if self.drag.is_some() {
            theme.scrollbar_thumb_active()
        } else if self.hover {
            theme.scrollbar_thumb_hover()
        } else {
            theme.scrollbar_thumb()
        };
        let thumb_radius = cross_thickness(thumb.size) / 2.0;
        let material = theme.glass_material();
        if material.is_glass() {
            let spec = material
                .with_elevation(0.0)
                .with_blur_radius(material.blur_radius * 0.35)
                .with_refraction(material.refraction * 0.5)
                .with_chromatic(material.chromatic * 0.5)
                .with_specular_alpha(material.specular_alpha * 0.85)
                .with_border_highlight(material.border_highlight * 0.9)
                .with_tint_alpha(thumb_color.alpha.max(material.tint_alpha * 0.85));
            paint_glass_surface_with_tint(context, thumb, thumb_radius, thumb_color, spec, theme);
        } else {
            context.fill_rounded_rect(thumb, thumb_radius, thumb_color);
        }
    }
}

fn cross_thickness(size: Size) -> f32 {
    size.width().min(size.height())
}

fn offset_rect(rect: Rect, origin: Point) -> Rect {
    Rect::new(
        Point::new(rect.origin.x + origin.x, rect.origin.y + origin.y),
        rect.size,
    )
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect::new(
        Point::new(x, y),
        Size::new(width.max(0.0), height.max(0.0)).expect("scrollbar sizes are finite"),
    )
}

fn axis_length(size: Size, axis: ScrollbarAxis) -> f32 {
    match axis {
        ScrollbarAxis::Horizontal => size.width(),
        ScrollbarAxis::Vertical => size.height(),
    }
}

fn axis_coordinate(point: Point, axis: ScrollbarAxis) -> f32 {
    match axis {
        ScrollbarAxis::Horizontal => point.x,
        ScrollbarAxis::Vertical => point.y,
    }
}

fn axis_origin(rect: Rect, axis: ScrollbarAxis) -> f32 {
    match axis {
        ScrollbarAxis::Horizontal => rect.origin.x,
        ScrollbarAxis::Vertical => rect.origin.y,
    }
}

#[cfg(test)]
mod tests {
    use drawen_core::{Modifiers, PointerButtons};

    use super::*;
    use crate::LightTheme;

    fn metrics() -> ScrollbarMetrics {
        ScrollbarMetrics {
            thickness: 6.0,
            inset: 2.0,
            min_thumb: 24.0,
            thumb_inset: 0.0,
        }
    }

    fn viewport() -> Rect {
        Rect::new(
            Point::ZERO,
            Size::new(100.0, 200.0).expect("valid viewport"),
        )
    }

    fn geometry(offset: f32) -> ScrollbarGeometry {
        ScrollbarGeometry::new(
            viewport(),
            ScrollbarAxis::Vertical,
            metrics(),
            offset,
            200.0,
            200.0,
            400.0,
        )
        .expect("overflowing content has a bar")
    }

    fn pointer(x: f32, y: f32) -> PointerEvent {
        PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(x, y),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        }
    }

    #[test]
    fn theme_metrics_derive_from_the_thickness_token() {
        let metrics = ScrollbarMetrics::from_theme(&LightTheme);
        assert_eq!(metrics.thickness, 6.0);
        assert_eq!(metrics.inset, 2.0);
        assert_eq!(metrics.min_thumb, 24.0);
        assert_eq!(metrics.thumb_inset, 0.0);
    }

    #[test]
    fn vertical_geometry_positions_the_thumb_by_the_offset() {
        let bar = geometry(100.0);
        assert_eq!(
            bar.strip,
            Rect::new(Point::new(92.0, 0.0), Size::new(8.0, 200.0).unwrap())
        );
        assert_eq!(
            bar.track,
            Rect::new(Point::new(92.0, 2.0), Size::new(6.0, 196.0).unwrap())
        );
        // Half the content is visible, so the thumb is half the track and
        // sits at the middle of its travel.
        assert_eq!(
            bar.thumb,
            Rect::new(Point::new(92.0, 51.0), Size::new(6.0, 98.0).unwrap())
        );
    }

    #[test]
    fn no_overflow_means_no_bar() {
        assert!(
            ScrollbarGeometry::new(
                viewport(),
                ScrollbarAxis::Vertical,
                metrics(),
                0.0,
                0.0,
                200.0,
                200.0,
            )
            .is_none()
        );
    }

    #[test]
    fn a_long_content_keeps_the_thumb_grabbable_and_clamps_the_offset() {
        let bar = ScrollbarGeometry::new(
            viewport(),
            ScrollbarAxis::Vertical,
            metrics(),
            1_000_000.0,
            200.0,
            200.0,
            1_000_000.0,
        )
        .expect("overflowing content has a bar");
        assert_eq!(bar.thumb.size.height(), 24.0);
        // The clamped ratio puts the thumb at the end of its travel.
        assert_eq!(bar.thumb.origin.y, 2.0 + 196.0 - 24.0);
    }

    #[test]
    fn horizontal_geometry_mirrors_the_vertical_one() {
        let viewport = Rect::new(Point::ZERO, Size::new(200.0, 100.0).unwrap());
        let bar = ScrollbarGeometry::new(
            viewport,
            ScrollbarAxis::Horizontal,
            metrics(),
            100.0,
            200.0,
            200.0,
            400.0,
        )
        .expect("overflowing content has a bar");
        assert_eq!(
            bar.strip,
            Rect::new(Point::new(0.0, 92.0), Size::new(200.0, 8.0).unwrap())
        );
        assert_eq!(
            bar.track,
            Rect::new(Point::new(2.0, 92.0), Size::new(196.0, 6.0).unwrap())
        );
        assert_eq!(
            bar.thumb,
            Rect::new(Point::new(51.0, 92.0), Size::new(98.0, 6.0).unwrap())
        );
    }

    #[test]
    fn a_reserved_bar_shrinks_the_thumb_inside_the_track() {
        let reserved = ScrollbarMetrics {
            thickness: 10.0,
            inset: 0.0,
            min_thumb: 24.0,
            thumb_inset: 1.0,
        };
        let bar = ScrollbarGeometry::new(
            viewport(),
            ScrollbarAxis::Vertical,
            reserved,
            0.0,
            200.0,
            200.0,
            400.0,
        )
        .expect("overflowing content has a bar");
        assert_eq!(
            bar.track,
            Rect::new(Point::new(90.0, 0.0), Size::new(10.0, 200.0).unwrap())
        );
        assert_eq!(
            bar.thumb,
            Rect::new(Point::new(91.0, 0.0), Size::new(8.0, 100.0).unwrap())
        );
        assert_eq!(bar.strip, bar.track);
    }

    #[test]
    fn pressing_the_thumb_grabs_and_dragging_reports_the_offset() {
        let mut bar = Scrollbar::new();
        let geometry = geometry(100.0);
        let press = bar
            .press(
                &pointer(95.0, 60.0),
                &geometry,
                ScrollbarAxis::Vertical,
                200.0,
            )
            .expect("the press lands on the thumb");
        assert_eq!(press, ScrollbarPress::Grab);
        assert!(bar.is_dragging());
        // The grab keeps the pointer 9px into the thumb: moving to y=100
        // puts the thumb top at 91, a ratio of 89/98 over the travel.
        let offset = bar
            .drag_offset(
                &pointer(95.0, 100.0),
                &geometry,
                ScrollbarAxis::Vertical,
                200.0,
            )
            .expect("the captured pointer drags");
        assert!((offset - 89.0 / 98.0 * 200.0).abs() < 0.01);
        assert!(bar.release(PointerId(1)));
        assert!(!bar.is_dragging());
        assert!(
            bar.drag_offset(
                &pointer(95.0, 100.0),
                &geometry,
                ScrollbarAxis::Vertical,
                200.0
            )
            .is_none()
        );
    }

    #[test]
    fn pressing_the_track_pages_toward_the_click_and_centers_the_jump() {
        let mut bar = Scrollbar::new();
        let geometry = geometry(100.0);
        let press = bar
            .press(
                &pointer(95.0, 10.0),
                &geometry,
                ScrollbarAxis::Vertical,
                200.0,
            )
            .expect("the press lands on the track");
        let ScrollbarPress::Track { direction, jump } = press else {
            panic!("a track press reports a page intent");
        };
        assert_eq!(direction, -1.0);
        assert_eq!(jump, 0.0);
        // The drag stays armed for widgets that continue from a track press;
        // a paging widget cancels it.
        assert!(bar.is_dragging());
        bar.cancel();
        assert!(!bar.is_dragging());

        let below = bar
            .press(
                &pointer(95.0, 190.0),
                &geometry,
                ScrollbarAxis::Vertical,
                200.0,
            )
            .expect("the press lands on the track");
        let ScrollbarPress::Track { direction, jump } = below else {
            panic!("a track press reports a page intent");
        };
        assert_eq!(direction, 1.0);
        assert!(jump > 100.0, "the jump centers the thumb under the press");
    }

    #[test]
    fn presses_outside_the_strip_and_secondary_presses_are_ignored() {
        let mut bar = Scrollbar::new();
        let geometry = geometry(100.0);
        assert!(
            bar.press(
                &pointer(50.0, 60.0),
                &geometry,
                ScrollbarAxis::Vertical,
                200.0
            )
            .is_none()
        );
        let mut secondary = pointer(95.0, 60.0);
        secondary.button = Some(PointerButton::Secondary);
        assert!(
            bar.press(&secondary, &geometry, ScrollbarAxis::Vertical, 200.0)
                .is_none()
        );
        assert!(!bar.is_dragging());
    }

    #[test]
    fn hover_tracks_the_strip_and_reports_changes_once() {
        let mut bar = Scrollbar::new();
        let geometry = geometry(100.0);
        assert!(bar.update_hover(Some(Point::new(95.0, 60.0)), Some(&geometry)));
        assert!(bar.is_hovered());
        assert!(!bar.update_hover(Some(Point::new(96.0, 60.0)), Some(&geometry)));
        assert!(bar.update_hover(Some(Point::new(50.0, 60.0)), Some(&geometry)));
        assert!(!bar.is_hovered());
        assert!(bar.update_hover(Some(Point::new(95.0, 60.0)), Some(&geometry)));
        assert!(bar.update_hover(None, Some(&geometry)));
        assert!(!bar.is_hovered());
        // Without a bar there is nothing to hover.
        assert!(!bar.update_hover(Some(Point::new(95.0, 60.0)), None));
    }
}
