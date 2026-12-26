use std::time::Duration;

use drawen_core::{Affine, Color, Constraints, CornerRadii, InputEvent, Insets, Point, Rect, Size};
use drawen_render::{Easing, PaintContext, Progress, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityRole, EventContext, EventStatus, LayoutContext, LayoutResult,
    OverlayOptions, OverlayPlacement, OverlaySide, StyleTarget, UiEnvironment, Widget,
    place_overlay,
};

const DEFAULT_DELAY: Duration = Duration::from_millis(500);
const DEFAULT_PADDING: Insets = Insets::new(5.0, 8.0, 5.0, 8.0);
const TRANSITION_EPSILON: f32 = 0.000_1;
const NIB_RADIUS: f32 = 4.0;

/// Which anchor interactions keep the hint visible.
#[derive(Clone, Copy, Default)]
struct Presence(u8);

impl Presence {
    const HOVERED: Self = Self(1 << 0);
    const FOCUSED: Self = Self(1 << 1);

    const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    fn set(&mut self, other: Self, present: bool) {
        if present {
            self.0 |= other.0;
        } else {
            self.0 &= !other.0;
        }
    }

    const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// A hover hint attached to a single anchor child.
///
/// The anchor is laid out normally. When the pointer rests over the anchor for
/// [`Self::delay`], or the anchor gains keyboard focus, the tooltip fades in
/// above or below it. It stays visible while either the pointer or focus
/// remains on the anchor. The fade runs for the theme's animation duration and
/// follows the theme's motion curve. The bubble is painted through the
/// runtime's floating pass, so it is not clipped by toolbars or covered by
/// later siblings. It is deliberately outside hit testing: moving the pointer
/// onto the bubble dismisses it.
///
/// The hint also becomes the anchor's accessible description, so assistive
/// technologies read it even while the bubble is hidden.
///
/// ```text
/// tooltip
/// └── button          (the anchor)
/// ```
pub struct Tooltip {
    text: String,
    placement: OverlayPlacement,
    delay: Duration,
    padding: Insets,
    presence: Presence,
    showing: bool,
    /// Linear fade progress; the painted alpha reads it through `curve`.
    fade: Progress,
    delay_remaining: Duration,
    animation: Duration,
    curve: Easing,
    reduced_motion: bool,
    anchor_size: Size,
    viewport: Option<Rect>,
    bubble_size: Size,
    text_layout: Option<TextLayout>,
    text_color: Color,
    radius: CornerRadii,
}

impl Tooltip {
    /// Creates a tooltip that displays `text`.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            placement: OverlayPlacement::top(),
            delay: DEFAULT_DELAY,
            padding: DEFAULT_PADDING,
            presence: Presence::default(),
            showing: false,
            fade: Progress::at(0.0),
            delay_remaining: Duration::ZERO,
            animation: Duration::ZERO,
            curve: Easing::SMOOTH,
            reduced_motion: false,
            anchor_size: Size::ZERO,
            viewport: None,
            bubble_size: Size::ZERO,
            text_layout: None,
            text_color: Color::BLACK,
            radius: CornerRadii::ZERO,
        }
    }

    /// Returns this tooltip with a preferred placement.
    #[must_use]
    pub const fn with_placement(mut self, placement: OverlayPlacement) -> Self {
        self.placement = placement;
        self
    }

    /// Returns this tooltip with a custom hover delay.
    #[must_use]
    pub const fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    /// Returns this tooltip with custom bubble padding.
    #[must_use]
    pub const fn with_padding(mut self, padding: Insets) -> Self {
        self.padding = padding;
        self
    }

    /// Returns the tooltip text.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Returns whether the bubble is currently visible.
    #[must_use]
    pub fn is_showing(&self) -> bool {
        self.showing || self.fade.value() > TRANSITION_EPSILON
    }

    fn anchor_contains(&self, point: Point) -> bool {
        Rect::new(Point::ZERO, self.anchor_size).contains(point)
    }

    /// Paints the anchor-facing nib on the edge the resolved side points from.
    ///
    /// The nib is a square rotated 45 degrees, painted before the bubble so
    /// only the outward half shows. After a placement flip it follows the
    /// resolved side, so it always points at the anchor.
    fn paint_nib(
        &self,
        context: &mut PaintContext<'_>,
        anchor: Rect,
        bubble: Rect,
        side: OverlaySide,
        color: Color,
    ) {
        // The nib clamps away from every rounded corner, so it follows the
        // largest one.
        let inset = NIB_RADIUS + self.radius.max();
        let center = match side {
            OverlaySide::Bottom => Point::new(
                (anchor.origin.x + anchor.size.width() / 2.0)
                    .clamp(bubble.origin.x + inset, bubble.right() - inset),
                bubble.origin.y,
            ),
            OverlaySide::Top => Point::new(
                (anchor.origin.x + anchor.size.width() / 2.0)
                    .clamp(bubble.origin.x + inset, bubble.right() - inset),
                bubble.bottom(),
            ),
            OverlaySide::Right => Point::new(
                bubble.origin.x,
                (anchor.origin.y + anchor.size.height() / 2.0)
                    .clamp(bubble.origin.y + inset, bubble.bottom() - inset),
            ),
            OverlaySide::Left => Point::new(
                bubble.right(),
                (anchor.origin.y + anchor.size.height() / 2.0)
                    .clamp(bubble.origin.y + inset, bubble.bottom() - inset),
            ),
        };
        let half = NIB_RADIUS / std::f32::consts::SQRT_2;
        let rotation = std::f32::consts::FRAC_PI_4.sin_cos();
        context.save();
        context.transform(Affine::new(
            rotation.1,
            -rotation.0,
            rotation.0,
            rotation.1,
            center.x,
            center.y,
        ));
        context.fill_rect(
            Rect::new(Point::new(-half, -half), size(half * 2.0, half * 2.0)),
            color,
        );
        context.restore();
    }

    /// Requests the bubble; the hover and focus flags gate it independently.
    fn start(&mut self, context: &mut EventContext<'_>) {
        if self.text.is_empty() {
            return;
        }
        if self.showing {
            context.request_redraw();
            return;
        }
        if self.delay.is_zero() {
            self.showing = true;
        } else {
            self.delay_remaining = self.delay;
        }
        context.request_redraw();
    }

    /// Hides the bubble only once both the pointer and focus have left.
    fn stop(&mut self, context: &mut EventContext<'_>) {
        if !self.presence.is_empty() {
            return;
        }
        if !self.showing && self.fade.value() <= TRANSITION_EPSILON {
            return;
        }
        self.showing = false;
        self.delay_remaining = Duration::ZERO;
        if self.reduced_motion || self.animation.is_zero() {
            self.fade = Progress::at(0.0);
        }
        context.request_redraw();
    }
}

impl Widget for Tooltip {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        let environment = context.environment();
        let theme = environment.theme();
        let font = environment.font_for(&style);
        self.text_color = style.foreground_or(theme.foreground());
        let text_style = TextStyle::new_with_font(font, self.text_color);
        let text_layout = environment
            .text_shaper()
            .layout(&self.text, &text_style, None);
        self.bubble_size = size(
            text_layout.size().width() + self.padding.horizontal(),
            text_layout.size().height() + self.padding.vertical(),
        );
        self.text_layout = Some(text_layout);
        self.animation = theme.animation_duration();
        self.curve = theme.motion_curve();
        self.reduced_motion = !environment.animations_enabled() || self.animation.is_zero();
        self.radius = style.corner_radius_or(theme.corner_radius() * 0.75);

        let mut children = Vec::new();
        if context.child_count() > 0 {
            let (anchor, anchor_layout) = context
                .layout_child(0, constraints)
                .expect("runtime child index is valid");
            self.anchor_size = anchor_layout.size();
            children.push(drawen_ui::ChildLayout::new(anchor, Point::ZERO));
        } else {
            self.anchor_size = Size::ZERO;
        }

        if self.reduced_motion && !self.presence.is_empty() {
            self.showing = true;
            self.fade = Progress::at(1.0);
            self.delay_remaining = Duration::ZERO;
        }
        self.viewport = context.viewport();

        LayoutResult::with_children(self.anchor_size, children)
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("tooltip")
    }

    fn paint(&self, _: &mut PaintContext<'_>, _: &UiEnvironment, _: Rect) {}

    fn paints_floating(&self) -> bool {
        true
    }

    fn paint_floating(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
    ) {
        // The linear fade eased with the theme's curve. A custom curve may
        // overshoot, and an alpha never leaves the unit interval.
        let opacity = self.fade.eased(self.curve).clamp(0.0, 1.0);
        if opacity <= TRANSITION_EPSILON {
            return;
        }
        let Some(text) = self.text_layout.as_ref() else {
            return;
        };
        // The anchor sits at the node origin, so the final node bounds are the
        // anchor's absolute rectangle. Layout-time origins cannot be used here:
        // ancestors may still translate this subtree after measurement.
        let anchor = bounds;
        let resolved = place_overlay(
            anchor,
            self.bubble_size,
            self.viewport,
            OverlayOptions::new(self.placement).with_margin(6.0),
        );
        // Shrink to the space available on the resolved side so a long hint
        // near a window edge clips instead of covering its anchor.
        let bubble_size = size(
            self.bubble_size.width().min(resolved.available.width()),
            self.bubble_size.height().min(resolved.available.height()),
        );
        let bubble = Rect::new(resolved.origin, bubble_size);
        let theme = environment.theme();
        let shadow = theme.shadow();
        let background = theme.raised_surface();
        let nib_color = background.with_alpha(background.alpha * opacity);
        self.paint_nib(context, anchor, bubble, resolved.side, nib_color);
        let material = theme.glass_material();
        if material.is_glass() {
            let spec = material
                .with_elevation(4.0)
                .with_tint_alpha(material.tint_alpha * opacity)
                .with_border_highlight(material.border_highlight * opacity)
                .with_specular_alpha(material.specular_alpha * opacity);
            drawen_ui::paint_glass_surface_with_tint(
                context,
                bubble,
                self.radius,
                nib_color,
                spec,
                theme,
            );
            let border = theme.border();
            let corners = drawen_core::ShapeCorners::new(self.radius).with_squircle(spec.squircle);
            context.stroke_rounded_rect(
                bubble,
                corners,
                1.0,
                border.with_alpha(border.alpha * opacity),
            );
        } else {
            context.draw_elevation(
                bubble,
                self.radius,
                4.0,
                shadow.with_alpha(shadow.alpha * opacity * 0.55),
            );
            context.fill_rounded_rect(bubble, self.radius, nib_color);
            let border = theme.border();
            context.stroke_rounded_rect(
                bubble,
                self.radius,
                1.0,
                border.with_alpha(border.alpha * opacity),
            );
        }
        let color = self.text_color;
        let text = text
            .clone()
            .with_color(color.with_alpha(color.alpha * opacity));
        context.with_clip(bubble, |context| {
            context.draw_text(
                text,
                Point::new(
                    bubble.origin.x + self.padding.left,
                    bubble.origin.y + self.padding.top,
                ),
            );
        });
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        match event {
            InputEvent::PointerEnter(pointer) if self.anchor_contains(pointer.position) => {
                if !self.presence.contains(Presence::HOVERED) {
                    self.presence.set(Presence::HOVERED, true);
                    self.start(context);
                }
                EventStatus::Handled
            }
            InputEvent::PointerLeave(pointer) if !self.anchor_contains(pointer.position) => {
                if self.presence.contains(Presence::HOVERED) {
                    self.presence.set(Presence::HOVERED, false);
                    self.stop(context);
                }
                EventStatus::Handled
            }
            InputEvent::FocusChanged(focus) => {
                // The transition bubbles from the anchor: `target` is the
                // widget that gained or lost focus, not this wrapper.
                let anchored = focus.focused == Some(context.target());
                if anchored != self.presence.contains(Presence::FOCUSED) {
                    self.presence.set(Presence::FOCUSED, anchored);
                    if anchored {
                        self.start(context);
                    } else {
                        self.stop(context);
                    }
                }
                EventStatus::Ignored
            }
            _ => EventStatus::Ignored,
        }
    }

    fn advance_animation(&mut self, delta: Duration, settle: bool) -> bool {
        let mut changed = false;
        if !self.delay_remaining.is_zero() {
            self.delay_remaining = if settle {
                Duration::ZERO
            } else {
                self.delay_remaining.saturating_sub(delta)
            };
            if self.delay_remaining.is_zero() {
                self.showing = true;
                changed = true;
            }
        }
        let target = f32::from(self.showing);
        let step = if settle || self.reduced_motion || self.animation.is_zero() {
            1.0
        } else {
            (delta.as_secs_f32() / self.animation.as_secs_f32()).clamp(0.0, 1.0)
        };
        // Retargeting the fade is not itself a change: only a value that
        // moved needs a repaint.
        let _ = self.fade.set_target(target);
        changed |= self.fade.advance(step);
        changed
    }

    fn is_animating(&self) -> bool {
        !self.delay_remaining.is_zero()
            || (self.fade.value() - f32::from(self.showing)).abs() > TRANSITION_EPSILON
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }

    fn accessibility(&self) -> Accessibility {
        let mut accessibility =
            Accessibility::new(AccessibilityRole::Tooltip).with_label(self.text.clone());
        accessibility.hidden = !self.is_showing();
        accessibility
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("tooltip sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use drawen_core::{Modifiers, PointerButtons, PointerEvent, PointerId, Size};
    use drawen_render::{DisplayCommand, DisplayList, PaintContext};
    use drawen_ui::{LightTheme, Theme, UiRuntime};

    use super::*;
    use crate::Button;

    fn size(width: f32, height: f32) -> Size {
        Size::new(width, height).expect("valid test size")
    }

    fn pointer(position: Point) -> InputEvent {
        InputEvent::PointerMove(PointerEvent {
            pointer_id: PointerId(1),
            position,
            button: None,
            buttons: PointerButtons::NONE,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    #[test]
    fn shows_after_the_hover_delay_and_hides_on_leave() {
        let mut runtime = UiRuntime::new(
            Tooltip::new("Refresh the list")
                .with_delay(Duration::from_millis(100))
                .with_placement(OverlayPlacement::bottom()),
        );
        let root = runtime.root();
        runtime
            .append_child(
                root,
                Button::new().with_padding(drawen_core::Insets::all(10.0)),
            )
            .expect("anchor");
        runtime
            .layout(Constraints::loose(size(320.0, 240.0)))
            .expect("layout succeeds");

        let _ = runtime.dispatch_event(&pointer(Point::new(5.0, 5.0)));
        runtime.advance_animations(Duration::from_millis(50));
        runtime.advance_animations(Duration::from_millis(60));
        runtime.advance_animations(Duration::from_millis(200));
        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("tooltip paint succeeds");
        assert!(display_list.commands().iter().any(|command| matches!(
            command,
            DisplayCommand::FillRoundedRect { color, .. } if *color == LightTheme.raised_surface()
        )));
        assert!(
            display_list.commands().iter().any(
                |command| matches!(command, DisplayCommand::Shadow { blur, .. } if *blur > 0.0)
            ),
            "visible bubble casts a soft shadow"
        );

        let _ = runtime.dispatch_event(&pointer(Point::new(200.0, 200.0)));
        runtime.advance_animations(Duration::from_millis(200));
        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("tooltip paint succeeds");
        assert!(!display_list.commands().iter().any(|command| matches!(
            command,
            DisplayCommand::FillRoundedRect { color, .. } if *color == LightTheme.raised_surface()
        )));
    }

    /// Paints the runtime and returns the alpha of the tooltip's hint text.
    fn painted_hint_alpha(runtime: &mut UiRuntime) -> f32 {
        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("tooltip paint succeeds");
        display_list
            .commands()
            .iter()
            .find_map(|command| match command {
                DisplayCommand::DrawText { layout, .. } if layout.text() == "Hint" => {
                    Some(layout.color().alpha)
                }
                _ => None,
            })
            .expect("hint painted")
    }

    #[test]
    fn the_fade_eases_with_the_theme_motion_curve() {
        let mut runtime = UiRuntime::new(
            Tooltip::new("Hint")
                .with_delay(Duration::ZERO)
                .with_placement(OverlayPlacement::bottom()),
        );
        let root = runtime.root();
        let _anchor = runtime
            .append_child(root, Button::new().with_padding(Insets::all(10.0)))
            .expect("anchor");
        runtime
            .layout(Constraints::loose(size(320.0, 240.0)))
            .expect("layout succeeds");
        let _ = runtime.dispatch_event(&pointer(Point::new(5.0, 5.0)));

        // A quarter of the theme's fade. Painting adds the wall-clock time
        // since the advance, so the eased value is checked with a margin.
        runtime.advance_animations(LightTheme.animation_duration() / 4);
        let alpha = painted_hint_alpha(&mut runtime) / LightTheme.foreground().alpha;
        // Linear progress would read 0.25; smoothstep maps it to 0.15625.
        assert!((0.15..0.22).contains(&alpha), "hint alpha was {alpha}");
    }

    #[test]
    fn the_nib_points_at_the_anchor_after_a_flip() {
        let tooltip = Tooltip::new("Hint")
            .with_delay(Duration::ZERO)
            .with_placement(OverlayPlacement::bottom());
        let mut runtime =
            UiRuntime::new(crate::Container::new().with_padding(Insets::new(70.0, 0.0, 0.0, 0.0)));
        let root = runtime.root();
        let tooltip = runtime.append_child(root, tooltip).expect("tooltip");
        let anchor = runtime
            .append_child(tooltip, Button::new().with_padding(Insets::all(10.0)))
            .expect("anchor");
        runtime
            .layout(Constraints::tight(size(320.0, 100.0)).expect("valid constraints"))
            .expect("layout succeeds");
        let anchor_bounds = runtime.bounds(anchor).expect("anchor has bounds");

        let _ = runtime.dispatch_event(&pointer(Point::new(
            anchor_bounds.origin.x + 5.0,
            anchor_bounds.origin.y + 5.0,
        )));
        runtime.advance_animations(Duration::from_millis(200));
        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");

        let bubble = display_list
            .commands()
            .iter()
            .find_map(|command| match command {
                DisplayCommand::FillRoundedRect { rect, color, .. }
                    if *color == LightTheme.raised_surface() =>
                {
                    Some(*rect)
                }
                _ => None,
            })
            .expect("bubble painted");
        assert!(
            bubble.bottom() <= anchor_bounds.origin.y,
            "bubble flipped above the anchor"
        );
        // The nib is a rotated square centered on the anchor-facing edge.
        let nib = display_list
            .commands()
            .iter()
            .find_map(|command| match command {
                DisplayCommand::Transform { transform } => Some(transform),
                _ => None,
            })
            .expect("nib transform painted");
        assert!(
            (nib.dy - bubble.bottom()).abs() < f32::EPSILON,
            "nib sits on the edge facing the anchor"
        );
        assert!(nib.dx >= bubble.origin.x && nib.dx <= bubble.right());
    }

    /// Returns whether the tooltip bubble is painted at full opacity.
    fn bubble_painted(runtime: &mut UiRuntime) -> bool {
        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("tooltip paint succeeds");
        display_list.commands().iter().any(|command| {
            matches!(
                command,
                DisplayCommand::FillRoundedRect { color, .. }
                    if *color == LightTheme.raised_surface()
            )
        })
    }

    #[test]
    fn focus_on_the_anchor_shows_the_hint_and_focus_loss_hides_it() {
        let mut runtime = UiRuntime::new(
            Tooltip::new("Hint")
                .with_delay(Duration::ZERO)
                .with_placement(OverlayPlacement::bottom()),
        );
        let root = runtime.root();
        let anchor = runtime
            .append_child(root, Button::new().with_padding(Insets::all(10.0)))
            .expect("anchor");
        runtime
            .layout(Constraints::loose(size(320.0, 240.0)))
            .expect("layout succeeds");
        runtime.focus_widget(anchor).expect("anchor accepts focus");
        runtime.advance_animations(Duration::from_millis(300));
        assert!(painted_hint_alpha(&mut runtime) > 0.9);
        // A pointer leave while the anchor keeps focus does not hide the hint.
        let _ = runtime.dispatch_event(&pointer(Point::new(5.0, 5.0)));
        let _ = runtime.dispatch_event(&pointer(Point::new(200.0, 200.0)));
        runtime.advance_animations(Duration::from_millis(300));
        assert!(painted_hint_alpha(&mut runtime) > 0.9);
        // Losing focus hides it.
        runtime.clear_focus();
        runtime.advance_animations(Duration::from_millis(300));
        assert!(!bubble_painted(&mut runtime));
    }

    #[test]
    fn the_anchor_carries_the_hint_as_its_accessible_description() {
        let mut runtime = UiRuntime::new(
            Tooltip::new("Refresh the list")
                .with_delay(Duration::ZERO)
                .with_placement(OverlayPlacement::bottom()),
        );
        let root = runtime.root();
        let anchor = runtime
            .append_child(root, Button::new().with_padding(Insets::all(10.0)))
            .expect("anchor");
        runtime
            .layout(Constraints::loose(size(320.0, 240.0)))
            .expect("layout succeeds");
        // The idle bubble stays out of the semantic tree, but the anchor is
        // exposed and described by the hint.
        let tree = runtime.semantic_tree();
        assert!(tree.node(root).is_none());
        let node = tree.node(anchor).expect("anchor is semantic");
        assert_eq!(node.description(), Some("Refresh the list"));
        assert_eq!(node.parent(), None);
        // A showing bubble joins the tree; the description stays.
        runtime.focus_widget(anchor).expect("anchor accepts focus");
        runtime.advance_animations(Duration::from_millis(300));
        let tree = runtime.semantic_tree();
        assert!(tree.node(root).is_some(), "showing bubble is semantic");
        assert_eq!(
            tree.node(anchor).expect("anchor is semantic").description(),
            Some("Refresh the list")
        );
    }
}
