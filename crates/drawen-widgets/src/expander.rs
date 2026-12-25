use std::{cell::OnceCell, rc::Rc, time::Duration};

use drawen_core::{
    Constraints, InputEvent, Key, NamedKey, Point, PointerButton, PointerId, Rect, Size,
};
use drawen_render::{Easing, PaintContext, Progress, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, Border, ChildLayout, DssStyle, EventContext, EventPhase, EventStatus,
    LayoutContext, LayoutResult, Property, PropertyDamage, PropertyRegistration, PseudoClass,
    Signal, StyleTarget, UiEnvironment, Widget,
};

const MIN_HEADER_HEIGHT: f32 = 30.0;
const HEADER_VERTICAL_PADDING: f32 = 16.0;
const TITLE_GAP: f32 = 4.0;
const TRAILING_PADDING: f32 = 12.0;

/// A collapsible section with a clickable header and one optional body child.
///
/// The expander keeps its body child retained while collapsed but excludes it
/// from layout, painting, hit testing, and focus traversal. Pointer clicks and
/// Space or Enter atomically toggle the section and emit [`Self::toggled`].
///
/// The section's height animates between the header alone and the header plus
/// the body over the theme's `animation_duration`, eased by its
/// `motion_curve`; the body keeps its natural size and the section clips it
/// while the height travels. With reduced motion
/// (`UiEnvironment::set_animations_enabled(false)`) or a zero theme duration
/// the height snaps, and a settled expander schedules no frames.
///
/// The expansion state is a [`Property`]: bind application state to it with
/// `runtime.bind_layout(&expander.expanded(), &state.open)`, because expanding
/// changes the section's geometry. User interaction additionally emits
/// [`Self::toggled`].
pub struct Expander {
    title: String,
    expanded: Property<bool>,
    toggled: Signal<bool>,
    pressed_pointer: Option<PointerId>,
    header_pressed: bool,
    header_height: f32,
    size: Size,
    title_layout: Option<TextLayout>,
    progress: Progress,
    body_height: f32,
    animation: Duration,
    curve: Easing,
    reduced_motion: bool,
    laid_out: bool,
    damage: OnceCell<Rc<PropertyDamage>>,
}

impl Expander {
    /// Creates a collapsed expander with `title`.
    #[must_use]
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            expanded: Property::new(false),
            toggled: Signal::new(),
            pressed_pointer: None,
            header_pressed: false,
            header_height: MIN_HEADER_HEIGHT,
            size: Size::ZERO,
            title_layout: None,
            progress: Progress::at(0.0),
            body_height: 0.0,
            animation: Duration::ZERO,
            curve: Easing::SMOOTH,
            reduced_motion: false,
            laid_out: false,
            damage: OnceCell::new(),
        }
    }

    /// Returns this expander with an initial expansion state.
    #[must_use]
    pub fn with_expanded(mut self, expanded: bool) -> Self {
        self.expanded.set(expanded);
        self.progress = Progress::at(f32::from(expanded));
        self
    }

    /// Returns the header title.
    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Returns the expansion property shared with this expander.
    ///
    /// Expanding changes the section's geometry, so bind application state with
    /// `runtime.bind_layout(&expander.expanded(), &state.open)` to invalidate
    /// layout (and therefore paint) on every change. The property's `changed`
    /// signal fires on every write, including programmatic ones;
    /// [`Self::toggled`] fires only on user interaction.
    pub fn expanded(&self) -> Property<bool> {
        self.expanded.clone()
    }

    /// Returns whether the section is expanded.
    #[must_use]
    pub fn is_expanded(&self) -> bool {
        self.expanded.get()
    }

    /// Sets the expansion state.
    ///
    /// Emits `expanded().changed()` when the value differs, but not
    /// [`Self::toggled`], which is reserved for user interaction. The caller is
    /// responsible for requesting a layout pass after the change, or bind the
    /// property with `bind_layout` so the runtime invalidates layout itself.
    pub fn set_expanded(&mut self, expanded: bool) {
        self.expanded.set(expanded);
    }

    /// Returns a signal emitted when user interaction changes the expansion state.
    #[must_use]
    pub fn toggled(&self) -> Signal<bool> {
        self.toggled.clone()
    }

    fn header_bounds(&self) -> Rect {
        Rect::new(
            Point::ZERO,
            size(
                self.size.width(),
                self.header_height.min(self.size.height()),
            ),
        )
    }

    fn toggle(&mut self, context: &mut EventContext<'_>) {
        let expanded = !self.expanded.get();
        self.expanded.set(expanded);
        self.toggled.emit(&expanded);
        context.request_layout();
    }

    fn set_expanded_without_context(&mut self, expanded: bool) -> bool {
        if self.expanded.get() == expanded {
            return false;
        }
        self.expanded.set(expanded);
        self.toggled.emit(&expanded);
        true
    }
}

impl Widget for Expander {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.expanded);
        let _ = self.damage.set(properties.damage());
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        let environment = context.environment();
        let theme = environment.theme();
        self.animation = theme.animation_duration();
        self.curve = theme.motion_curve();
        self.reduced_motion = !environment.animations_enabled() || self.animation.is_zero();
        let target = f32::from(self.expanded.get());
        if !self.laid_out || self.reduced_motion {
            // The first layout presents the configured state, never an
            // animation from it; reduced motion snaps every later layout too.
            self.progress = Progress::at(target);
            self.laid_out = true;
        }
        let font = environment.font_for(&style);
        let font_size = font.pixel_size(environment.logical_dpi());
        let text_style = TextStyle::new_with_font(font, style.foreground_or(theme.foreground()));
        let max = constraints.max();
        let provisional_header = (font_size + HEADER_VERTICAL_PADDING).max(MIN_HEADER_HEIGHT);
        let wrap_width = max
            .width()
            .is_finite()
            .then(|| (max.width() - provisional_header - TRAILING_PADDING).max(0.0));
        let title_layout = environment
            .text_shaper()
            .layout(&self.title, &text_style, wrap_width);
        self.header_height = (title_layout.size().height().max(font_size)
            + HEADER_VERTICAL_PADDING)
            .max(MIN_HEADER_HEIGHT);
        let width = if max.width().is_finite() {
            max.width()
        } else {
            title_layout.size().width() + self.header_height + TRAILING_PADDING
        };
        self.title_layout = Some(title_layout);

        let mut children = Vec::new();
        let mut body_height = 0.0;
        if context.child_count() == 1 {
            let remaining = if max.height().is_finite() {
                (max.height() - self.header_height).max(0.0)
            } else {
                f32::INFINITY
            };
            // The body keeps its natural size while any of it is on screen;
            // the section's animated height clips it. Only a fully collapsed
            // section measures the body at zero.
            let on_screen = self.expanded.get() || self.progress.value() > 0.0;
            let body_constraints = if on_screen {
                Constraints::loose(size(width, remaining))
            } else {
                Constraints::tight(Size::ZERO).expect("zero constraints are valid")
            };
            let (id, layout) = context
                .layout_child(0, body_constraints)
                .expect("runtime child index is valid");
            if on_screen {
                self.body_height = layout.size().height();
                body_height = self.body_height * self.progress.eased(self.curve).clamp(0.0, 1.0);
            }
            children.push(ChildLayout::with_visibility(
                id,
                Point::new(0.0, self.header_height),
                on_screen,
            ));
        }

        self.size = constraints.constrain(size(width, self.header_height + body_height));
        LayoutResult::with_children(self.size, children)
    }

    fn style_target(&self) -> StyleTarget {
        let target = StyleTarget::new("expander");
        if self.header_pressed {
            target.with_state(PseudoClass::Pressed)
        } else {
            target
        }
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
        let header = Rect::new(
            bounds.origin,
            size(
                bounds.size.width(),
                self.header_height.min(bounds.size.height()),
            ),
        );
        let background = style.background.unwrap_or_else(|| theme.raised_surface());
        if !crate::glass::try_paint_glass_control(context, header, radius, background, theme) {
            context.fill_rounded_rect(header, radius, background);
        }
        let border = style
            .border
            .unwrap_or_else(|| Border::new(1.0, theme.border()));
        context.stroke_rounded_rect(
            header,
            crate::glass::glass_corners(radius, theme),
            border.width,
            border.color,
        );

        let icon_color = style.foreground_or(theme.foreground());
        let icon_size = (self.header_height * 0.36).clamp(6.0, 14.0);
        let bar_thickness = (icon_size * 0.16).max(1.5);
        let center = Point::new(
            header.origin.x + self.header_height / 2.0,
            header.origin.y + self.header_height / 2.0,
        );
        context.fill_rounded_rect(
            Rect::new(
                Point::new(center.x - icon_size / 2.0, center.y - bar_thickness / 2.0),
                size(icon_size, bar_thickness),
            ),
            bar_thickness / 2.0,
            icon_color,
        );
        if !self.expanded.get() {
            context.fill_rounded_rect(
                Rect::new(
                    Point::new(center.x - bar_thickness / 2.0, center.y - icon_size / 2.0),
                    size(bar_thickness, icon_size),
                ),
                bar_thickness / 2.0,
                icon_color,
            );
        }

        if let Some(layout) = &self.title_layout {
            let text_size = layout.size();
            context.draw_text(
                layout.clone(),
                Point::new(
                    header.origin.x + self.header_height + TITLE_GAP,
                    header.origin.y + (self.header_height - text_size.height()) / 2.0,
                ),
            );
        }

        if (self.expanded.get() || self.progress.value() > 0.0)
            && bounds.size.height() > self.header_height
        {
            let divider = theme
                .muted_foreground()
                .with_alpha(theme.muted_foreground().alpha * 0.25);
            context.fill_rect(
                Rect::new(
                    Point::new(
                        bounds.origin.x + header.size.width() * 0.02,
                        bounds.origin.y + self.header_height - 1.0,
                    ),
                    size(header.size.width() * 0.96, 1.0),
                ),
                divider,
            );
        }
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer)
                if pointer.button == Some(PointerButton::Primary)
                    && self.header_bounds().contains(pointer.position) =>
            {
                self.pressed_pointer = Some(pointer.pointer_id);
                self.header_pressed = true;
                context.capture_pointer(pointer.pointer_id);
                context.request_focus();
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerUp(pointer)
                if pointer.button == Some(PointerButton::Primary)
                    && self.pressed_pointer == Some(pointer.pointer_id) =>
            {
                let activate =
                    self.header_pressed && self.header_bounds().contains(pointer.position);
                self.pressed_pointer = None;
                self.header_pressed = false;
                context.release_pointer(pointer.pointer_id);
                context.request_redraw();
                if activate {
                    self.toggle(context);
                }
                EventStatus::Handled
            }
            InputEvent::PointerCancel(pointer)
                if self.pressed_pointer == Some(pointer.pointer_id) =>
            {
                self.pressed_pointer = None;
                self.header_pressed = false;
                context.release_pointer(pointer.pointer_id);
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::KeyDown(key)
                if !key.repeat
                    && matches!(key.key, Key::Named(NamedKey::Space | NamedKey::Enter)) =>
            {
                self.toggle(context);
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn clips_children(&self) -> bool {
        true
    }

    fn advance_animation(&mut self, delta: Duration, settle: bool) -> bool {
        let target = f32::from(self.expanded.get());
        let step = if settle || self.reduced_motion || self.animation.is_zero() {
            1.0
        } else {
            (delta.as_secs_f32() / self.animation.as_secs_f32()).clamp(0.0, 1.0)
        };
        // Retargeting is not itself a change: only a value that moved needs
        // a new layout, because the section's height follows the progress.
        let _ = self.progress.set_target(target);
        if self.progress.advance(step) {
            if let Some(damage) = self.damage.get() {
                damage.mark_layout();
            }
            return true;
        }
        false
    }

    fn is_animating(&self) -> bool {
        (self.progress.value() - f32::from(self.expanded.get())).abs() > f32::EPSILON
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn accessibility(&self) -> Accessibility {
        let mut accessibility = Accessibility::new(AccessibilityRole::Button)
            .with_label(self.title.clone())
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(AccessibilityActions::FOCUS | AccessibilityActions::CLICK);
        if self.expanded.get() {
            accessibility = accessibility
                .with_states(AccessibilityState::EXPANDED)
                .with_actions(AccessibilityActions::COLLAPSE);
        } else {
            accessibility = accessibility.with_actions(AccessibilityActions::EXPAND);
        }
        accessibility
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        match action {
            AccessibilityAction::Click => self.set_expanded_without_context(!self.expanded.get()),
            AccessibilityAction::Expand => self.set_expanded_without_context(true),
            AccessibilityAction::Collapse => self.set_expanded_without_context(false),
            _ => false,
        }
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("expander sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc, time::Duration};

    use drawen_core::{Modifiers, PointerButtons, PointerEvent, PointerId, Size};
    use drawen_render::DisplayList;
    use drawen_ui::UiRuntime;

    use crate::SizedBox;

    use super::*;

    #[test]
    fn collapses_the_body_until_the_header_is_clicked() {
        let section = Expander::new("Advanced");
        let values = Rc::new(RefCell::new(Vec::new()));
        let _subscription = section.toggled().subscribe({
            let values = Rc::clone(&values);
            move |expanded| values.borrow_mut().push(*expanded)
        });
        let mut runtime = UiRuntime::new(section);
        runtime
            .append_child(runtime.root(), SizedBox::new(Some(60.0), Some(20.0)))
            .expect("expander root exists");
        let constraints = Constraints::loose(Size::new(120.0, 200.0).expect("valid constraints"));
        let collapsed = runtime
            .layout(constraints)
            .expect("collapsed expander layout succeeds")
            .size();

        let _ = runtime.dispatch_event(&pointer(true, Point::new(10.0, 5.0)));
        let _ = runtime.dispatch_event(&pointer(false, Point::new(10.0, 5.0)));
        runtime.settle_animations();
        let expanded = runtime
            .layout(constraints)
            .expect("expanded expander layout succeeds")
            .size();

        assert_eq!(*values.borrow(), vec![true]);
        assert!(expanded.height() > collapsed.height());
        assert!((expanded.height() - collapsed.height() - 20.0).abs() <= f32::EPSILON);
    }

    #[test]
    fn bound_expanded_follows_application_state() {
        let open = Property::new(false);
        let section = Expander::new("Advanced");
        let expanded = section.expanded();
        let mut runtime = UiRuntime::new(section);
        runtime
            .append_child(runtime.root(), SizedBox::new(Some(60.0), Some(20.0)))
            .expect("expander root exists");
        let _binding = runtime.bind_layout(&expanded, &open);
        let constraints = Constraints::loose(Size::new(120.0, 200.0).expect("valid constraints"));
        runtime
            .layout(constraints)
            .expect("collapsed expander layout succeeds");
        let root = runtime.root();
        let collapsed = runtime
            .bounds(root)
            .expect("root is laid out")
            .size
            .height();
        assert!(!expanded.get());

        // Expanding changes geometry; paint drains the layout damage and re-measures.
        open.set(true);
        assert!(expanded.get());
        runtime.settle_animations();
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("expanded expander paint succeeds");
        let grown = runtime
            .bounds(root)
            .expect("root is laid out")
            .size
            .height();
        assert!(grown > collapsed);
    }

    #[test]
    fn set_expanded_emits_changed_but_not_toggled() {
        let section = Expander::new("Advanced");
        let expanded = section.expanded();
        let toggled = section.toggled();
        let property_changes = Rc::new(RefCell::new(Vec::new()));
        let user_changes = Rc::new(RefCell::new(Vec::new()));
        let _property = expanded.subscribe({
            let property_changes = Rc::clone(&property_changes);
            move |value| property_changes.borrow_mut().push(*value)
        });
        let _user = toggled.subscribe({
            let user_changes = Rc::clone(&user_changes);
            move |value| user_changes.borrow_mut().push(*value)
        });
        let mut runtime = UiRuntime::new(section);
        runtime
            .layout(Constraints::loose(
                Size::new(120.0, 200.0).expect("valid constraints"),
            ))
            .expect("expander layout succeeds");

        // A programmatic write emits the property signal, never the user one.
        expanded.set(true);
        assert_eq!(*property_changes.borrow(), vec![true]);
        assert!(user_changes.borrow().is_empty());
    }

    #[test]
    fn expansion_animates_the_body_height() {
        let section = Expander::new("Advanced");
        let mut runtime = UiRuntime::new(section);
        let root = runtime.root();
        runtime
            .append_child(root, SizedBox::new(Some(60.0), Some(20.0)))
            .expect("expander root exists");
        let constraints = Constraints::loose(Size::new(120.0, 200.0).expect("valid constraints"));
        let collapsed = runtime
            .layout(constraints)
            .expect("collapsed expander layout succeeds")
            .size()
            .height();

        let _ = runtime.dispatch_event(&pointer(true, Point::new(10.0, 5.0)));
        let _ = runtime.dispatch_event(&pointer(false, Point::new(10.0, 5.0)));
        // Half of the theme's 140 ms transition: the body is partway revealed.
        // Paint drains the animation's layout damage and re-measures.
        runtime.advance_animations(Duration::from_millis(70));
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("midway expander paint succeeds");
        let midway = runtime
            .bounds(root)
            .expect("root is laid out")
            .size
            .height();
        assert!(midway > collapsed, "the height grows during the animation");
        assert!(midway < collapsed + 20.0, "the height has not settled yet");

        // A frame at least as long as the remaining transition settles it.
        runtime.advance_animations(Duration::from_millis(140));
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("settled expander paint succeeds");
        let expanded = runtime
            .bounds(root)
            .expect("root is laid out")
            .size
            .height();
        assert!((expanded - collapsed - 20.0).abs() <= f32::EPSILON);
        assert!(
            runtime.next_frame_in().is_none(),
            "a settled expander schedules no frames"
        );
    }

    #[test]
    fn collapse_animates_back_to_the_header() {
        let section = Expander::new("Advanced").with_expanded(true);
        let mut runtime = UiRuntime::new(section);
        let root = runtime.root();
        runtime
            .append_child(root, SizedBox::new(Some(60.0), Some(20.0)))
            .expect("expander root exists");
        let constraints = Constraints::loose(Size::new(120.0, 200.0).expect("valid constraints"));
        let expanded = runtime
            .layout(constraints)
            .expect("expanded expander layout succeeds")
            .size()
            .height();

        let _ = runtime.dispatch_event(&pointer(true, Point::new(10.0, 5.0)));
        let _ = runtime.dispatch_event(&pointer(false, Point::new(10.0, 5.0)));
        runtime.advance_animations(Duration::from_millis(70));
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("midway expander paint succeeds");
        let midway = runtime
            .bounds(root)
            .expect("root is laid out")
            .size
            .height();
        assert!(midway < expanded && midway > expanded - 20.0);

        runtime.settle_animations();
        runtime
            .paint(&mut PaintContext::new(&mut DisplayList::new()))
            .expect("collapsed expander paint succeeds");
        let collapsed = runtime
            .bounds(root)
            .expect("root is laid out")
            .size
            .height();
        assert!((expanded - collapsed - 20.0).abs() <= f32::EPSILON);
        assert!(runtime.next_frame_in().is_none());
    }

    #[test]
    fn reduced_motion_snaps_the_expansion() {
        let section = Expander::new("Advanced");
        let mut runtime = UiRuntime::new(section);
        runtime.environment_mut().set_animations_enabled(false);
        runtime
            .append_child(runtime.root(), SizedBox::new(Some(60.0), Some(20.0)))
            .expect("expander root exists");
        let constraints = Constraints::loose(Size::new(120.0, 200.0).expect("valid constraints"));
        let collapsed = runtime
            .layout(constraints)
            .expect("collapsed expander layout succeeds")
            .size()
            .height();

        let _ = runtime.dispatch_event(&pointer(true, Point::new(10.0, 5.0)));
        let _ = runtime.dispatch_event(&pointer(false, Point::new(10.0, 5.0)));
        let expanded = runtime
            .layout(constraints)
            .expect("expanded expander layout succeeds")
            .size()
            .height();
        assert!((expanded - collapsed - 20.0).abs() <= f32::EPSILON);
        // The press feedback transition settles with everything else.
        runtime.settle_animations();
        assert!(runtime.next_frame_in().is_none());
    }

    fn pointer(down: bool, position: Point) -> InputEvent {
        let event = PointerEvent {
            pointer_id: PointerId(1),
            position,
            button: Some(PointerButton::Primary),
            buttons: if down {
                PointerButtons::PRIMARY
            } else {
                PointerButtons::NONE
            },
            modifiers: Modifiers::NONE,
            ..Default::default()
        };
        if down {
            InputEvent::PointerDown(event)
        } else {
            InputEvent::PointerUp(event)
        }
    }
}
