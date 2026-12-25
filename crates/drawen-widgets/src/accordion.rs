//! A group of collapsible sections with optional single-open mode and unified
//! keyboard navigation.

use std::time::Duration;

use drawen_core::{Constraints, InputEvent, Key, NamedKey, Point, PointerButton, Rect, Size};
use drawen_render::{Easing, PaintContext, Progress, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, Border, ChildLayout, DssStyle, EventContext, EventPhase, EventStatus,
    LayoutContext, LayoutResult, Property, PropertyRegistration, Signal, StyleTarget,
    UiEnvironment, Widget,
};

const MIN_HEADER_HEIGHT: f32 = 32.0;
const HEADER_VERTICAL_PADDING: f32 = 16.0;
const TITLE_GAP: f32 = 4.0;
const TRAILING_PADDING: f32 = 12.0;
const DEFAULT_GAP: f32 = 6.0;

struct SectionState {
    title: String,
    open: bool,
    progress: Progress,
    body_height: f32,
    header_y: f32,
    header_height: f32,
    title_layout: Option<TextLayout>,
}

/// A stack of collapsible sections with unified keyboard navigation and an
/// optional single-open mode.
///
/// Pass the section titles to [`Accordion::new`] and append one body child per
/// section in the same order via `UiRuntime::append_child`. Clicking a header
/// toggles its section; while focused, `ArrowUp`/`ArrowDown` move between
/// headers (with wrap-around), `Home`/`End` jump to the edges, and
/// `Enter`/`Space` toggle the focused section.
///
/// With [`Self::with_single_open`] enabled (the default), opening one section
/// collapses every other section. Section heights animate using the theme's
/// `animation_duration` and `motion_curve`, snapping when reduced motion is
/// active and scheduling no frames once settled.
#[allow(clippy::struct_excessive_bools)]
pub struct Accordion {
    sections: Vec<SectionState>,
    single_open: bool,
    expanded: Property<Option<usize>>,
    toggled: Signal<(usize, bool)>,
    gap: f32,
    cursor: usize,
    focused: bool,
    pressed_index: Option<usize>,
    size: Size,
    animation: Duration,
    curve: Easing,
    reduced_motion: bool,
    laid_out: bool,
}

impl Accordion {
    /// Creates a collapsed accordion with one section per title.
    #[must_use]
    pub fn new<I, S>(titles: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let sections = titles
            .into_iter()
            .map(|title| SectionState {
                title: title.into(),
                open: false,
                progress: Progress::at(0.0),
                body_height: 0.0,
                header_y: 0.0,
                header_height: MIN_HEADER_HEIGHT,
                title_layout: None,
            })
            .collect();
        Self {
            sections,
            single_open: true,
            expanded: Property::new(None),
            toggled: Signal::new(),
            gap: DEFAULT_GAP,
            cursor: 0,
            focused: false,
            pressed_index: None,
            size: Size::ZERO,
            animation: Duration::ZERO,
            curve: Easing::SMOOTH,
            reduced_motion: false,
            laid_out: false,
        }
    }

    /// Configures whether at most one section may remain open at a time.
    #[must_use]
    pub fn with_single_open(mut self, single_open: bool) -> Self {
        self.single_open = single_open;
        if single_open {
            let active = self.expanded.get();
            for (index, section) in self.sections.iter_mut().enumerate() {
                let keep = active == Some(index);
                section.open = keep;
                section.progress = Progress::at(f32::from(keep));
            }
        }
        self
    }

    /// Sets the vertical gap between adjacent sections.
    #[must_use]
    pub fn with_gap(mut self, gap: f32) -> Self {
        self.gap = gap.max(0.0);
        self
    }

    /// Opens the section at `index` initially (or closes all when `None`).
    #[must_use]
    pub fn with_expanded_index(mut self, index: Option<usize>) -> Self {
        self.set_expanded_index(index);
        self
    }

    /// Returns the number of configured sections.
    #[must_use]
    pub fn section_count(&self) -> usize {
        self.sections.len()
    }

    /// Returns whether single-open mode is enabled.
    #[must_use]
    pub const fn single_open(&self) -> bool {
        self.single_open
    }

    /// Returns the active expanded section index property.
    ///
    /// In single-open mode this is the sole open section; when multiple
    /// sections may be open it reflects the most recently opened section.
    /// Bind with `bind_layout` because expanding changes geometry.
    pub fn expanded(&self) -> Property<Option<usize>> {
        self.expanded.clone()
    }

    /// Returns whether the section at `index` is currently expanded.
    #[must_use]
    pub fn is_expanded(&self, index: usize) -> bool {
        self.sections.get(index).is_some_and(|section| section.open)
    }

    /// Returns the currently focused header index.
    #[must_use]
    pub const fn focused_index(&self) -> usize {
        self.cursor
    }

    /// Sets the sole expanded section index without emitting [`Self::toggled`].
    pub fn set_expanded_index(&mut self, index: Option<usize>) {
        let valid = index.filter(|&i| i < self.sections.len());
        self.expanded.set(valid);
        for (i, section) in self.sections.iter_mut().enumerate() {
            let open = valid == Some(i);
            section.open = open;
            if !self.laid_out || self.reduced_motion {
                section.progress = Progress::at(f32::from(open));
            }
        }
    }

    /// Opens or closes section `index` without emitting [`Self::toggled`].
    pub fn set_section_expanded(&mut self, index: usize, open: bool) {
        if index >= self.sections.len() {
            return;
        }
        if open && self.single_open {
            self.set_expanded_index(Some(index));
            return;
        }
        self.sections[index].open = open;
        if !self.laid_out || self.reduced_motion {
            self.sections[index].progress = Progress::at(f32::from(open));
        }
        if open {
            self.expanded.set(Some(index));
        } else if self.expanded.get() == Some(index) {
            let fallback = self.sections.iter().position(|section| section.open);
            self.expanded.set(fallback);
        }
    }

    /// Returns a signal emitted with `(index, is_open)` when the user toggles a section.
    #[must_use]
    pub fn toggled(&self) -> Signal<(usize, bool)> {
        self.toggled.clone()
    }

    fn toggle_user(&mut self, index: usize, context: &mut EventContext<'_>) {
        let Some(current) = self.sections.get(index).map(|section| section.open) else {
            return;
        };
        let next = !current;
        self.cursor = index;
        if next && self.single_open {
            for (i, section) in self.sections.iter_mut().enumerate() {
                if i != index && section.open {
                    section.open = false;
                }
            }
        }
        self.sections[index].open = next;
        if next {
            self.expanded.set(Some(index));
        } else if self.expanded.get() == Some(index) {
            let fallback = self.sections.iter().position(|section| section.open);
            self.expanded.set(fallback);
        }
        self.toggled.emit(&(index, next));
        context.request_layout();
    }

    fn header_at(&self, position: Point) -> Option<usize> {
        if position.x < 0.0 || position.x > self.size.width() {
            return None;
        }
        self.sections.iter().position(|section| {
            position.y >= section.header_y && position.y <= section.header_y + section.header_height
        })
    }
}

impl Widget for Accordion {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.expanded);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("accordion")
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

        let width = if constraints.max().width().is_finite() {
            constraints.max().width()
        } else {
            constraints.min().width().max(260.0)
        };
        let font = environment.font_for(&style);
        let text_style = TextStyle::new_with_font(font, style.foreground_or(theme.foreground()));
        let shaper = environment.text_shaper();
        let max_title_width = (width - MIN_HEADER_HEIGHT - TITLE_GAP - TRAILING_PADDING).max(0.0);
        let shaped_titles: Vec<TextLayout> = self
            .sections
            .iter()
            .map(|section| shaper.layout(&section.title, &text_style, Some(max_title_width)))
            .collect();
        let child_count = context.child_count();
        let gap = style.spacing_or(self.gap).max(0.0);

        let mut children = Vec::with_capacity(self.sections.len().min(child_count));
        let mut y = 0.0_f32;
        for (index, (section, title_layout)) in
            self.sections.iter_mut().zip(shaped_titles).enumerate()
        {
            let target = f32::from(section.open);
            if !self.laid_out || self.reduced_motion {
                section.progress = Progress::at(target);
            }
            let header_height =
                (title_layout.size().height() + HEADER_VERTICAL_PADDING).max(MIN_HEADER_HEIGHT);
            section.header_y = y;
            section.header_height = header_height;
            section.title_layout = Some(title_layout);
            y += header_height;

            let mut body_height = 0.0_f32;
            if index < child_count {
                let on_screen = section.open || section.progress.value() > 0.0;
                let body_constraints = if on_screen {
                    Constraints::loose(size(width, f32::INFINITY))
                } else {
                    Constraints::tight(Size::ZERO).expect("zero constraints are valid")
                };
                let (id, layout) = context
                    .layout_child(index, body_constraints)
                    .expect("runtime child index is valid");
                if on_screen {
                    section.body_height = layout.size().height();
                    body_height =
                        section.body_height * section.progress.eased(self.curve).clamp(0.0, 1.0);
                }
                children.push(ChildLayout::with_visibility(
                    id,
                    Point::new(0.0, y),
                    on_screen,
                ));
            }
            y += body_height + gap;
        }
        self.laid_out = true;
        let total_height = if self.sections.is_empty() {
            0.0
        } else {
            (y - gap).max(0.0)
        };
        self.size = constraints.constrain(size(width, total_height));
        LayoutResult::with_children(self.size, children)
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
        let accent = style.accent_or(theme.accent());
        let radius = style.corner_radius_or(theme.corner_radius());
        let icon_color = style.foreground_or(theme.foreground());
        let base_border = style
            .border
            .unwrap_or_else(|| Border::new(1.0, theme.border()));

        for (index, section) in self.sections.iter().enumerate() {
            let header = Rect::new(
                Point::new(bounds.origin.x, bounds.origin.y + section.header_y),
                size(bounds.size.width(), section.header_height),
            );
            let is_cursor = self.focused && index == self.cursor;
            let is_pressed = self.pressed_index == Some(index);
            let bg = if is_pressed {
                theme.control_pressed_background()
            } else if section.open {
                theme.raised_surface().mix_linear(accent, 0.04)
            } else {
                style.background.unwrap_or_else(|| theme.raised_surface())
            };
            if !crate::glass::try_paint_glass_control(context, header, radius, bg, theme) {
                context.fill_rounded_rect(header, radius, bg);
            }
            let border_color = if is_cursor { accent } else { base_border.color };
            let border_width = if is_cursor { 1.5 } else { base_border.width };
            context.stroke_rounded_rect(
                header,
                crate::glass::glass_corners(radius, theme),
                border_width,
                border_color,
            );

            let icon_size = (section.header_height * 0.34).clamp(6.0, 12.0);
            let bar_thickness = (icon_size * 0.17).max(1.5);
            let center = Point::new(
                header.origin.x + section.header_height / 2.0,
                header.origin.y + section.header_height / 2.0,
            );
            context.fill_rounded_rect(
                Rect::new(
                    Point::new(center.x - icon_size / 2.0, center.y - bar_thickness / 2.0),
                    size(icon_size, bar_thickness),
                ),
                bar_thickness / 2.0,
                if section.open { accent } else { icon_color },
            );
            if !section.open {
                context.fill_rounded_rect(
                    Rect::new(
                        Point::new(center.x - bar_thickness / 2.0, center.y - icon_size / 2.0),
                        size(bar_thickness, icon_size),
                    ),
                    bar_thickness / 2.0,
                    icon_color,
                );
            }

            if let Some(layout) = &section.title_layout {
                let text_size = layout.size();
                context.draw_text(
                    layout.clone(),
                    Point::new(
                        header.origin.x + section.header_height + TITLE_GAP,
                        header.origin.y + (section.header_height - text_size.height()) / 2.0,
                    ),
                );
            }
        }
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                if let Some(index) = self.header_at(pointer.position) {
                    context.request_focus();
                    self.pressed_index = Some(index);
                    context.capture_pointer(pointer.pointer_id);
                    context.request_redraw();
                    return EventStatus::Handled;
                }
                EventStatus::Ignored
            }
            InputEvent::PointerUp(pointer) if pointer.button == Some(PointerButton::Primary) => {
                let Some(pressed) = self.pressed_index.take() else {
                    return EventStatus::Ignored;
                };
                context.release_pointer(pointer.pointer_id);
                if self.header_at(pointer.position) == Some(pressed) {
                    self.toggle_user(pressed, context);
                } else {
                    context.request_redraw();
                }
                EventStatus::Handled
            }
            InputEvent::PointerCancel(pointer) => {
                if self.pressed_index.take().is_some() {
                    context.release_pointer(pointer.pointer_id);
                    context.request_redraw();
                    return EventStatus::Handled;
                }
                EventStatus::Ignored
            }
            InputEvent::KeyDown(key) => {
                let count = self.sections.len();
                if count == 0 {
                    return EventStatus::Ignored;
                }
                match key.key {
                    Key::Named(NamedKey::ArrowDown) => {
                        self.cursor = (self.cursor + 1) % count;
                        context.request_redraw();
                        EventStatus::Handled
                    }
                    Key::Named(NamedKey::ArrowUp) => {
                        self.cursor = (self.cursor + count - 1) % count;
                        context.request_redraw();
                        EventStatus::Handled
                    }
                    Key::Named(NamedKey::Home) => {
                        self.cursor = 0;
                        context.request_redraw();
                        EventStatus::Handled
                    }
                    Key::Named(NamedKey::End) => {
                        self.cursor = count - 1;
                        context.request_redraw();
                        EventStatus::Handled
                    }
                    Key::Named(NamedKey::Enter | NamedKey::Space) => {
                        self.toggle_user(self.cursor, context);
                        EventStatus::Handled
                    }
                    _ => EventStatus::Ignored,
                }
            }
            InputEvent::FocusChanged(focus) => {
                self.focused = focus.focused == Some(context.current_target());
                context.request_redraw();
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn advance_animation(&mut self, delta: Duration, settle: bool) -> bool {
        if self.sections.is_empty() {
            return false;
        }
        let step = if settle || self.reduced_motion || self.animation.is_zero() {
            1.0
        } else {
            delta.as_secs_f32() / self.animation.as_secs_f32()
        };
        let mut moved = false;
        for section in &mut self.sections {
            let target = f32::from(section.open);
            let current = section.progress.value();
            if (current - target).abs() <= f32::EPSILON {
                continue;
            }
            let next = if current < target {
                (current + step).min(target)
            } else {
                (current - step).max(target)
            };
            section.progress = Progress::at(next);
            moved = true;
        }
        moved
    }

    fn is_animating(&self) -> bool {
        self.sections.iter().any(|section| {
            (section.progress.value() - f32::from(section.open)).abs() > f32::EPSILON
        })
    }

    fn accepts_focus(&self) -> bool {
        !self.sections.is_empty()
    }

    fn accessibility(&self) -> Accessibility {
        let mut states = AccessibilityState::FOCUSABLE;
        if self.expanded.get().is_some() {
            states |= AccessibilityState::EXPANDED;
        }
        let label = self
            .sections
            .get(self.cursor)
            .map_or_else(|| "Accordion".to_string(), |s| s.title.clone());
        Accessibility::new(AccessibilityRole::List)
            .with_label(label)
            .with_actions(AccessibilityActions::CLICK)
            .with_states(states)
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        if !matches!(action, AccessibilityAction::Click) || self.sections.is_empty() {
            return false;
        }
        let index = self.cursor.min(self.sections.len() - 1);
        let next = !self.sections[index].open;
        self.set_section_expanded(index, next);
        self.toggled.emit(&(index, next));
        true
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0))
        .expect("accordion layout sizes are non-negative and finite")
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use drawen_core::{KeyCode, Modifiers};
    use drawen_ui::UiRuntime;

    use super::*;
    use crate::SizedBox;

    fn key(named: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(named),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    fn mounted(accordion: Accordion) -> UiRuntime {
        let count = accordion.section_count();
        let mut runtime = UiRuntime::new(accordion);
        runtime.environment_mut().set_animations_enabled(false);
        let root = runtime.root();
        for _ in 0..count {
            runtime
                .append_child(root, SizedBox::new(Some(200.0), Some(40.0)))
                .expect("accordion exists");
        }
        runtime
            .layout(Constraints::loose(size(300.0, 500.0)))
            .expect("layout succeeds");
        runtime.focus_widget(root).expect("accordion accepts focus");
        runtime
    }

    #[test]
    fn single_open_collapses_previous_section() {
        let accordion = Accordion::new(["One", "Two", "Three"]).with_expanded_index(Some(0));
        let expanded = accordion.expanded();
        let events = Rc::new(RefCell::new(Vec::new()));
        let _sub = accordion.toggled().subscribe({
            let events = Rc::clone(&events);
            move |entry| events.borrow_mut().push(*entry)
        });
        let mut runtime = mounted(accordion);
        assert_eq!(expanded.get(), Some(0));

        let _ = runtime.dispatch_event(&key(NamedKey::ArrowDown));
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        assert_eq!(expanded.get(), Some(1));
        let widget = runtime.widget_as::<Accordion>(runtime.root()).unwrap();
        assert!(!widget.is_expanded(0));
        assert!(widget.is_expanded(1));
        assert_eq!(*events.borrow(), vec![(1, true)]);
    }

    #[test]
    fn multi_open_allows_multiple_sections_and_wraps_navigation() {
        let accordion = Accordion::new(["A", "B"]).with_single_open(false);
        let mut runtime = mounted(accordion);
        let _ = runtime.dispatch_event(&key(NamedKey::Space));
        let _ = runtime.dispatch_event(&key(NamedKey::ArrowUp)); // wraps to index 1
        let _ = runtime.dispatch_event(&key(NamedKey::Enter));
        let widget = runtime.widget_as::<Accordion>(runtime.root()).unwrap();
        assert!(widget.is_expanded(0));
        assert!(widget.is_expanded(1));
    }
}
