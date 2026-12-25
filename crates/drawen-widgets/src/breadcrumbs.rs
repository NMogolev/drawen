//! A horizontal path trail: clickable ancestors leading to the current page.
//!
//! [`Breadcrumbs`] is data-driven like [`crate::Sidebar`]: it owns its
//! [`BreadcrumbItem`] segments, paints its own separators, and reports
//! navigation intent through signals. The application owns the trail and
//! updates it after navigating.

use drawen_core::{
    Color, Constraints, InputEvent, Key, NamedKey, Point, PointerButton, Rect, Size,
};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, DssStyle, EventContext, EventPhase, EventStatus, LayoutContext,
    LayoutResult, Signal, StyleTarget, UiEnvironment, Widget,
};

const CRUMB_PADDING: f32 = 6.0;
const SEPARATOR_GAP: f32 = 4.0;
const MIN_HEIGHT: f32 = 24.0;
const DEFAULT_SEPARATOR: &str = "›";
const ELLIPSIS: &str = "…";

/// One segment of a [`Breadcrumbs`] trail.
///
/// Ids address navigation; labels are what the user reads. The last item in the
/// trail is the current page and is not clickable.
#[derive(Clone, Debug, PartialEq)]
pub struct BreadcrumbItem {
    id: String,
    label: String,
}

impl BreadcrumbItem {
    /// Creates a segment with a stable id and a visible label.
    #[must_use]
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
        }
    }

    /// Returns the stable navigation id.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Returns the visible label.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }
}

/// A laid-out region of the trail: an ancestor crumb, the current page, or the
/// overflow ellipsis that stands in for hidden middle crumbs.
#[derive(Clone, Copy, Debug, PartialEq)]
enum SlotKind {
    Crumb(usize),
    Ellipsis,
}

#[derive(Clone, Copy, Debug)]
struct Slot {
    kind: SlotKind,
    bounds: Rect,
    clickable: bool,
}

/// A horizontal breadcrumb trail with clickable ancestors and a current page.
///
/// Ancestors are links: clicking one emits [`Self::navigated`] with its id, and
/// the application truncates the trail and swaps the page. The last item is the
/// current page, painted in the foreground color and never clickable.
///
/// When the trail is wider than the available space it collapses to the first
/// crumb, an ellipsis, and the current page (or just the ellipsis and current
/// page when even that does not fit); a two-item trail hides its only ancestor
/// behind the ellipsis. Clicking the ellipsis emits [`Self::overflow`] so the
/// application can present the hidden crumbs, for example in a [`crate::Menu`]
/// or [`crate::Popover`].
///
/// Keyboard: `ArrowLeft`/`ArrowRight` move a cursor across the clickable crumbs,
/// `Home`/`End` jump to the ends, and `Enter`/`Space` activates the cursor crumb.
/// Keys the trail cannot act on — activation without a cursor, or navigation
/// without clickable crumbs — are left to an ancestor.
pub struct Breadcrumbs {
    items: Vec<BreadcrumbItem>,
    separator: String,
    navigated: Signal<String>,
    overflow: Signal<()>,
    crumb_texts: Vec<TextLayout>,
    separator_text: TextLayout,
    ellipsis_text: TextLayout,
    slots: Vec<Slot>,
    hovered: Option<usize>,
    cursor: Option<usize>,
    focused: bool,
    size: Size,
}

impl Breadcrumbs {
    /// Creates an empty trail with the default `›` separator.
    #[must_use]
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            separator: DEFAULT_SEPARATOR.to_owned(),
            navigated: Signal::new(),
            overflow: Signal::new(),
            crumb_texts: Vec::new(),
            separator_text: TextLayout::empty(DEFAULT_SEPARATOR, Color::TRANSPARENT),
            ellipsis_text: TextLayout::empty(ELLIPSIS, Color::TRANSPARENT),
            slots: Vec::new(),
            hovered: None,
            cursor: None,
            focused: false,
            size: Size::ZERO,
        }
    }

    /// Returns this trail displaying `items` in order, last item current.
    #[must_use]
    pub fn with_items(mut self, items: Vec<BreadcrumbItem>) -> Self {
        self.set_items(items);
        self
    }

    /// Returns this trail with a custom separator glyph between crumbs.
    ///
    /// Keep it to characters the theme font covers, such as `›`, `/`, or `»`.
    #[must_use]
    pub fn with_separator(mut self, separator: impl Into<String>) -> Self {
        self.separator = separator.into();
        self
    }

    /// Replaces the trail, resetting the keyboard cursor and hover.
    pub fn set_items(&mut self, items: Vec<BreadcrumbItem>) {
        self.items = items;
        self.cursor = None;
        self.hovered = None;
        self.slots.clear();
        self.crumb_texts.clear();
    }

    /// Returns the segments in display order.
    #[must_use]
    pub fn items(&self) -> &[BreadcrumbItem] {
        &self.items
    }

    /// Returns the separator glyph painted between crumbs.
    #[must_use]
    pub fn separator(&self) -> &str {
        &self.separator
    }

    /// Returns a signal emitted with the id of a clicked ancestor crumb.
    ///
    /// The current page never emits; the application owns the trail and updates
    /// it after navigating.
    #[must_use]
    pub fn navigated(&self) -> Signal<String> {
        self.navigated.clone()
    }

    /// Returns a signal emitted when the overflow ellipsis is clicked.
    ///
    /// Present only while the trail is collapsed; the application can show the
    /// hidden crumbs in a menu or popover.
    #[must_use]
    pub fn overflow(&self) -> Signal<()> {
        self.overflow.clone()
    }

    fn slot_at(&self, point: Point) -> Option<usize> {
        self.slots
            .iter()
            .position(|slot| slot.bounds.contains(point))
    }

    fn clickable_slots(&self) -> Vec<usize> {
        self.slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| slot.clickable)
            .map(|(index, _)| index)
            .collect()
    }

    fn activate(&mut self, slot: usize) {
        match self.slots[slot].kind {
            SlotKind::Crumb(index) => {
                if index + 1 < self.items.len() {
                    let id = self.items[index].id().to_owned();
                    self.navigated.emit(&id);
                }
            }
            SlotKind::Ellipsis => self.overflow.emit(&()),
        }
    }

    /// Moves the cursor across the clickable slots. Returns false when the
    /// trail has nothing clickable, leaving the key to an ancestor.
    fn step(&mut self, forward: bool) -> bool {
        let clickable = self.clickable_slots();
        if clickable.is_empty() {
            return false;
        }
        let position = self
            .cursor
            .and_then(|cursor| clickable.iter().position(|index| *index == cursor));
        let next = match position {
            Some(position) => {
                if forward {
                    (position + 1).min(clickable.len() - 1)
                } else {
                    position.saturating_sub(1)
                }
            }
            None => 0,
        };
        self.cursor = Some(clickable[next]);
        true
    }

    fn edge(&mut self, last: bool) -> bool {
        let clickable = self.clickable_slots();
        let Some(&index) = clickable.last() else {
            return false;
        };
        self.cursor = Some(if last { index } else { clickable[0] });
        true
    }

    fn finish_move(moved: bool, context: &mut EventContext<'_>) -> EventStatus {
        if moved {
            context.request_redraw();
            EventStatus::Handled
        } else {
            EventStatus::Ignored
        }
    }
}

impl Default for Breadcrumbs {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for Breadcrumbs {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("breadcrumbs")
    }

    #[allow(clippy::cast_precision_loss)]
    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        let environment = context.environment();
        let font = environment.font_for(&style);
        let font_size = font.pixel_size(environment.logical_dpi());
        let foreground = style.foreground_or(environment.theme().foreground());
        let muted = environment.theme().muted_foreground();
        let text_style = TextStyle::new_with_font(font.clone(), foreground);
        let muted_style = TextStyle::new_with_font(font, muted);
        let shaper = environment.text_shaper();
        self.separator_text = shaper.layout(&self.separator, &muted_style, None);
        self.ellipsis_text = shaper.layout(ELLIPSIS, &muted_style, None);
        self.crumb_texts = self
            .items
            .iter()
            .map(|item| shaper.layout(item.label(), &text_style, None))
            .collect();

        let count = self.items.len();
        let widths: Vec<f32> = self
            .crumb_texts
            .iter()
            .map(|text| text.size().width() + 2.0 * CRUMB_PADDING)
            .collect();
        let separator_width = self.separator_text.size().width() + 2.0 * SEPARATOR_GAP;
        let ellipsis_width = self.ellipsis_text.size().width() + 2.0 * CRUMB_PADDING;
        let natural = widths.iter().sum::<f32>() + separator_width * count.saturating_sub(1) as f32;
        let max = constraints.max();
        let available = if max.width().is_finite() {
            max.width()
        } else {
            natural
        };

        let kinds: Vec<SlotKind> = if count >= 2 && natural > available {
            if count >= 3 {
                let collapsed = widths[0]
                    + separator_width
                    + ellipsis_width
                    + separator_width
                    + widths[count - 1];
                if collapsed <= available {
                    vec![
                        SlotKind::Crumb(0),
                        SlotKind::Ellipsis,
                        SlotKind::Crumb(count - 1),
                    ]
                } else {
                    vec![SlotKind::Ellipsis, SlotKind::Crumb(count - 1)]
                }
            } else {
                // A two-item trail hides its only ancestor behind the ellipsis.
                vec![SlotKind::Ellipsis, SlotKind::Crumb(count - 1)]
            }
        } else {
            (0..count).map(SlotKind::Crumb).collect()
        };

        let height = (font_size + 12.0).max(MIN_HEIGHT);
        let width = if max.width().is_finite() {
            max.width()
        } else {
            natural
        };
        let max_height = if max.height().is_finite() {
            max.height()
        } else {
            height
        };
        self.size = constraints.constrain(size(width, max_height));

        self.slots.clear();
        let mut x = 0.0;
        let slot_count = kinds.len();
        for (slot_index, kind) in kinds.into_iter().enumerate() {
            let slot_width = match kind {
                SlotKind::Crumb(index) => widths[index],
                SlotKind::Ellipsis => ellipsis_width,
            };
            let clickable = match kind {
                SlotKind::Crumb(index) => index + 1 < count,
                SlotKind::Ellipsis => true,
            };
            self.slots.push(Slot {
                kind,
                bounds: Rect::new(Point::new(x, 0.0), size(slot_width, self.size.height())),
                clickable,
            });
            x += slot_width;
            if slot_index + 1 < slot_count {
                x += separator_width;
            }
        }
        if self
            .cursor
            .is_some_and(|cursor| !self.slots.get(cursor).is_some_and(|slot| slot.clickable))
        {
            self.cursor = None;
        }
        if self
            .hovered
            .is_some_and(|hovered| !self.slots.get(hovered).is_some_and(|slot| slot.clickable))
        {
            self.hovered = None;
        }
        LayoutResult::new(self.size)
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
        let foreground = style.foreground_or(theme.foreground());
        let accent = style.accent_or(theme.accent());
        let muted = theme.muted_foreground();
        let radius = style.corner_radius_or(theme.corner_radius());
        if let Some(background) = style.background
            && !crate::glass::try_paint_glass_panel(context, bounds, radius, background, theme)
        {
            context.fill_rect(bounds, background);
        }
        let current = self.items.len().saturating_sub(1);
        let last_slot = self.slots.len().saturating_sub(1);
        context.with_clip(bounds, |context| {
            for (slot_index, slot) in self.slots.iter().enumerate() {
                let rect = offset_rect(slot.bounds, bounds.origin);
                let active = self.hovered == Some(slot_index)
                    || (self.focused && self.cursor == Some(slot_index));
                if slot.clickable && active {
                    context.fill_rounded_rect(rect, radius, accent.with_alpha(0.12));
                }
                if slot.clickable && self.focused && self.cursor == Some(slot_index) {
                    context.stroke_rounded_rect(rect, radius, 1.0, accent);
                }
                let (text, color) = match slot.kind {
                    SlotKind::Crumb(index) => (
                        &self.crumb_texts[index],
                        if index == current { foreground } else { accent },
                    ),
                    SlotKind::Ellipsis => (&self.ellipsis_text, muted),
                };
                let text_height = text.size().height();
                context.draw_text(
                    recolor(text, color),
                    Point::new(
                        rect.origin.x + CRUMB_PADDING,
                        rect.origin.y + (rect.size.height() - text_height) / 2.0,
                    ),
                );
                if slot_index < last_slot {
                    let separator_height = self.separator_text.size().height();
                    context.draw_text(
                        recolor(&self.separator_text, muted),
                        Point::new(
                            rect.right() + SEPARATOR_GAP,
                            rect.origin.y + (rect.size.height() - separator_height) / 2.0,
                        ),
                    );
                }
            }
        });
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerMove(pointer) => {
                let hovered = self
                    .slot_at(pointer.position)
                    .filter(|index| self.slots[*index].clickable);
                if hovered != self.hovered {
                    self.hovered = hovered;
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                let Some(slot) = self.slot_at(pointer.position) else {
                    return EventStatus::Ignored;
                };
                if !self.slots[slot].clickable {
                    return EventStatus::Ignored;
                }
                context.request_focus();
                self.cursor = Some(slot);
                self.activate(slot);
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerLeave(_) => {
                if self.hovered.is_some() {
                    self.hovered = None;
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::KeyDown(key) if !key.repeat => match key.key {
                Key::Named(NamedKey::ArrowRight) => Self::finish_move(self.step(true), context),
                Key::Named(NamedKey::ArrowLeft) => Self::finish_move(self.step(false), context),
                Key::Named(NamedKey::Home) => Self::finish_move(self.edge(false), context),
                Key::Named(NamedKey::End) => Self::finish_move(self.edge(true), context),
                Key::Named(NamedKey::Enter | NamedKey::Space) => {
                    if let Some(slot) = self.cursor {
                        self.activate(slot);
                        context.request_redraw();
                        EventStatus::Handled
                    } else {
                        EventStatus::Ignored
                    }
                }
                _ => EventStatus::Ignored,
            },
            InputEvent::FocusChanged(focus) => {
                self.focused = focus.focused == Some(context.current_target());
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
        let current = self
            .items
            .last()
            .map(|item| item.label().to_owned())
            .unwrap_or_default();
        let mut accessibility = Accessibility::new(AccessibilityRole::List)
            .with_value(current)
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(
                AccessibilityActions::FOCUS
                    | AccessibilityActions::INCREMENT
                    | AccessibilityActions::DECREMENT
                    | AccessibilityActions::CLICK
                    | AccessibilityActions::SET_VALUE,
            );
        if let Some(cursor) = self.cursor {
            let clickable = self.clickable_slots();
            if let Some(position) = clickable.iter().position(|index| *index == cursor) {
                accessibility = accessibility.with_pos_in_set(position + 1, clickable.len());
            }
        }
        accessibility
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        match action {
            AccessibilityAction::Increment => self.step(true),
            AccessibilityAction::Decrement => self.step(false),
            AccessibilityAction::Click => {
                let Some(slot) = self.cursor else {
                    return false;
                };
                self.activate(slot);
                true
            }
            AccessibilityAction::SetValue(value) => {
                let slot = self.slots.iter().position(|slot| {
                    slot.clickable
                        && match slot.kind {
                            SlotKind::Crumb(index) => self.items[index].label() == value,
                            SlotKind::Ellipsis => false,
                        }
                });
                match slot {
                    Some(slot) => {
                        self.cursor = Some(slot);
                        true
                    }
                    None => false,
                }
            }
            _ => false,
        }
    }
}

fn offset_rect(rect: Rect, offset: Point) -> Rect {
    Rect::new(
        Point::new(rect.origin.x + offset.x, rect.origin.y + offset.y),
        rect.size,
    )
}

/// Reuses a shaped layout when the color matches, cloning only on a mismatch.
fn recolor(layout: &TextLayout, color: Color) -> TextLayout {
    if layout.color() == color {
        layout.clone()
    } else {
        layout.clone().with_color(color)
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("breadcrumb sizes are non-negative and not NaN")
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // tests assert exact expected geometry by design
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_core::{KeyCode, Modifiers, PointerButtons, PointerEvent, PointerId};
    use drawen_ui::{UiEnvironment, UiRuntime};

    use super::*;

    fn trail() -> Vec<BreadcrumbItem> {
        vec![
            BreadcrumbItem::new("home", "Home"),
            BreadcrumbItem::new("books", "Books"),
            BreadcrumbItem::new("current", "Current"),
        ]
    }

    fn pointer_down(x: f32, y: f32) -> InputEvent {
        InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(x, y),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        })
    }

    fn key(named: NamedKey) -> InputEvent {
        InputEvent::KeyDown(drawen_core::KeyEvent {
            key: Key::Named(named),
            code: KeyCode::Unidentified,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
    }

    fn text_width(environment: &UiEnvironment, text: &str) -> f32 {
        let font = environment.font_for(&DssStyle::default());
        let style = TextStyle::new_with_font(font, environment.theme().foreground());
        environment
            .text_shaper()
            .layout(text, &style, None)
            .size()
            .width()
    }

    #[test]
    fn clicking_an_ancestor_emits_its_id() {
        let breadcrumbs = Breadcrumbs::new().with_items(trail());
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = breadcrumbs.navigated().subscribe({
            let observed = Rc::clone(&observed);
            move |id| observed.borrow_mut().push(id.clone())
        });
        let mut runtime = UiRuntime::new(breadcrumbs);
        runtime
            .layout(Constraints::loose(size(600.0, 40.0)))
            .expect("layout succeeds");
        // The first crumb always starts at x = 0; click inside its padding.
        assert!(
            runtime
                .dispatch_event(&pointer_down(6.0, 10.0))
                .is_handled()
        );
        assert_eq!(*observed.borrow(), vec!["home".to_owned()]);
    }

    #[test]
    fn keyboard_moves_across_ancestors_and_enter_activates() {
        let breadcrumbs = Breadcrumbs::new().with_items(trail());
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = breadcrumbs.navigated().subscribe({
            let observed = Rc::clone(&observed);
            move |id| observed.borrow_mut().push(id.clone())
        });
        let mut runtime = UiRuntime::new(breadcrumbs);
        runtime
            .layout(Constraints::loose(size(600.0, 40.0)))
            .expect("layout succeeds");
        // Click the first ancestor to take focus and set the cursor.
        let _ = runtime.dispatch_event(&pointer_down(6.0, 10.0));
        assert!(
            runtime
                .dispatch_event(&key(NamedKey::ArrowRight))
                .is_handled()
        );
        assert!(runtime.dispatch_event(&key(NamedKey::Enter)).is_handled());
        // End jumps to the last clickable crumb (Books), never the current page.
        assert!(runtime.dispatch_event(&key(NamedKey::End)).is_handled());
        assert!(runtime.dispatch_event(&key(NamedKey::Enter)).is_handled());
        assert_eq!(
            *observed.borrow(),
            vec!["home".to_owned(), "books".to_owned(), "books".to_owned()]
        );
    }

    #[test]
    fn overflow_collapses_to_ellipsis_and_emits_overflow() {
        let breadcrumbs = Breadcrumbs::new().with_items(vec![
            BreadcrumbItem::new("home", "Home"),
            BreadcrumbItem::new("library", "Library"),
            BreadcrumbItem::new("books", "Books"),
            BreadcrumbItem::new("current", "Current"),
        ]);
        let navigated = Rc::new(RefCell::new(Vec::new()));
        let overflow = Rc::new(RefCell::new(0));
        let _navigated = breadcrumbs.navigated().subscribe({
            let navigated = Rc::clone(&navigated);
            move |id| navigated.borrow_mut().push(id.clone())
        });
        let _overflow = breadcrumbs.overflow().subscribe({
            let overflow = Rc::clone(&overflow);
            move |()| *overflow.borrow_mut() += 1
        });
        let mut runtime = UiRuntime::new(breadcrumbs);
        // A 20px viewport cannot fit even the first crumb, so the trail
        // collapses to [ellipsis, current]; the ellipsis sits at x = 0.
        runtime
            .layout(Constraints::loose(size(20.0, 40.0)))
            .expect("layout succeeds");
        assert!(
            runtime
                .dispatch_event(&pointer_down(6.0, 10.0))
                .is_handled()
        );
        assert_eq!(*overflow.borrow(), 1);
        assert!(navigated.borrow().is_empty());
    }

    #[test]
    fn middle_collapse_keeps_first_and_current_clickable() {
        let environment = UiEnvironment::default();
        let crumb = |label: &str| text_width(&environment, label) + 2.0 * CRUMB_PADDING;
        let separator = text_width(&environment, DEFAULT_SEPARATOR) + 2.0 * SEPARATOR_GAP;
        let ellipsis = text_width(&environment, ELLIPSIS) + 2.0 * CRUMB_PADDING;
        let first = crumb("Home");
        let current = crumb("Current Page");
        // Exactly enough room for [first, ellipsis, current] but not the full
        // four-crumb trail, so the middle collapses.
        let collapsed = first + separator + ellipsis + separator + current;
        let breadcrumbs = Breadcrumbs::new().with_items(vec![
            BreadcrumbItem::new("home", "Home"),
            BreadcrumbItem::new("library", "Library Section"),
            BreadcrumbItem::new("books", "Books Collection"),
            BreadcrumbItem::new("current", "Current Page"),
        ]);
        let navigated = Rc::new(RefCell::new(Vec::new()));
        let overflow = Rc::new(RefCell::new(0));
        let _navigated = breadcrumbs.navigated().subscribe({
            let navigated = Rc::clone(&navigated);
            move |id| navigated.borrow_mut().push(id.clone())
        });
        let _overflow = breadcrumbs.overflow().subscribe({
            let overflow = Rc::clone(&overflow);
            move |()| *overflow.borrow_mut() += 1
        });
        let mut runtime = UiRuntime::new(breadcrumbs);
        runtime
            .layout(Constraints::loose(size(collapsed, 40.0)))
            .expect("layout succeeds");
        // First crumb at x = 0, ellipsis after it plus one separator.
        assert!(
            runtime
                .dispatch_event(&pointer_down(6.0, 10.0))
                .is_handled()
        );
        assert_eq!(*navigated.borrow(), vec!["home".to_owned()]);
        let ellipsis_x = first + separator + CRUMB_PADDING;
        assert!(
            runtime
                .dispatch_event(&pointer_down(ellipsis_x, 10.0))
                .is_handled()
        );
        assert_eq!(*overflow.borrow(), 1);
    }

    #[test]
    fn single_current_page_is_not_clickable() {
        let breadcrumbs = Breadcrumbs::new().with_items(vec![BreadcrumbItem::new("home", "Home")]);
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = breadcrumbs.navigated().subscribe({
            let observed = Rc::clone(&observed);
            move |id| observed.borrow_mut().push(id.clone())
        });
        let mut runtime = UiRuntime::new(breadcrumbs);
        runtime
            .layout(Constraints::loose(size(600.0, 40.0)))
            .expect("layout succeeds");
        assert!(
            !runtime
                .dispatch_event(&pointer_down(6.0, 10.0))
                .is_handled()
        );
        assert!(observed.borrow().is_empty());
        // With nothing clickable, navigation keys are left to an ancestor.
        runtime
            .focus_widget(runtime.root())
            .expect("breadcrumbs accept focus");
        assert!(
            !runtime
                .dispatch_event(&key(NamedKey::ArrowRight))
                .is_handled()
        );
        assert!(!runtime.dispatch_event(&key(NamedKey::End)).is_handled());
    }

    #[test]
    fn two_item_trail_collapses_behind_the_ellipsis() {
        let environment = UiEnvironment::default();
        let crumb = |label: &str| text_width(&environment, label) + 2.0 * CRUMB_PADDING;
        let separator = text_width(&environment, DEFAULT_SEPARATOR) + 2.0 * SEPARATOR_GAP;
        let ellipsis = text_width(&environment, ELLIPSIS) + 2.0 * CRUMB_PADDING;
        let current = crumb("Current");
        // Room for [ellipsis, current] but not the full two-crumb trail.
        let available = ellipsis + separator + current;
        let breadcrumbs = Breadcrumbs::new().with_items(vec![
            BreadcrumbItem::new("home", "Home"),
            BreadcrumbItem::new("current", "Current"),
        ]);
        let navigated = Rc::new(RefCell::new(Vec::new()));
        let overflow = Rc::new(RefCell::new(0));
        let _navigated = breadcrumbs.navigated().subscribe({
            let navigated = Rc::clone(&navigated);
            move |id| navigated.borrow_mut().push(id.clone())
        });
        let _overflow = breadcrumbs.overflow().subscribe({
            let overflow = Rc::clone(&overflow);
            move |()| *overflow.borrow_mut() += 1
        });
        let mut runtime = UiRuntime::new(breadcrumbs);
        runtime
            .layout(Constraints::loose(size(available, 40.0)))
            .expect("layout succeeds");
        let root = runtime.root();
        // The ellipsis sits at x = 0 and reports the hidden ancestor.
        assert!(
            runtime
                .dispatch_event(&pointer_down(6.0, 10.0))
                .is_handled()
        );
        assert_eq!(*overflow.borrow(), 1);
        assert!(navigated.borrow().is_empty());
        // Accessibility reaches the ellipsis too.
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Increment));
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Click));
        assert_eq!(*overflow.borrow(), 2);
        // The current page stays unclickable at its collapsed position.
        assert!(
            !runtime
                .dispatch_event(&pointer_down(ellipsis + separator + CRUMB_PADDING, 10.0))
                .is_handled()
        );
        assert!(navigated.borrow().is_empty());
    }

    #[test]
    fn activation_without_a_cursor_is_left_to_the_ancestor() {
        let breadcrumbs = Breadcrumbs::new().with_items(trail());
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = breadcrumbs.navigated().subscribe({
            let observed = Rc::clone(&observed);
            move |id| observed.borrow_mut().push(id.clone())
        });
        let mut runtime = UiRuntime::new(breadcrumbs);
        runtime
            .layout(Constraints::loose(size(600.0, 40.0)))
            .expect("layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("breadcrumbs accept focus");
        assert!(!runtime.dispatch_event(&key(NamedKey::Enter)).is_handled());
        assert!(!runtime.dispatch_event(&key(NamedKey::Space)).is_handled());
        assert!(observed.borrow().is_empty());
        // Once a cursor exists, activation navigates.
        assert!(
            runtime
                .dispatch_event(&key(NamedKey::ArrowRight))
                .is_handled()
        );
        assert!(runtime.dispatch_event(&key(NamedKey::Enter)).is_handled());
        assert_eq!(*observed.borrow(), vec!["home".to_owned()]);
    }

    #[test]
    fn accessibility_walks_and_activates_the_trail() {
        let breadcrumbs = Breadcrumbs::new().with_items(trail());
        let observed = Rc::new(RefCell::new(Vec::new()));
        let _subscription = breadcrumbs.navigated().subscribe({
            let observed = Rc::clone(&observed);
            move |id| observed.borrow_mut().push(id.clone())
        });
        let mut runtime = UiRuntime::new(breadcrumbs);
        runtime
            .layout(Constraints::loose(size(600.0, 40.0)))
            .expect("layout succeeds");
        let root = runtime.root();
        // Without a cursor there is nothing to click.
        assert!(!runtime.perform_accessibility_action(root, &AccessibilityAction::Click));
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Increment));
        let tree = runtime.semantic_tree();
        let node = tree.node(root).expect("breadcrumbs are semantic");
        assert_eq!(node.pos_in_set(), Some(1));
        assert_eq!(node.set_size(), Some(2));
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Click));
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Increment));
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Decrement));
        // SetValue addresses a clickable crumb by label, never the current page.
        assert!(runtime.perform_accessibility_action(
            root,
            &AccessibilityAction::SetValue("Books".to_owned())
        ));
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Click));
        assert!(!runtime.perform_accessibility_action(
            root,
            &AccessibilityAction::SetValue("Current".to_owned())
        ));
        assert!(!runtime.perform_accessibility_action(
            root,
            &AccessibilityAction::SetValue("Nowhere".to_owned())
        ));
        assert_eq!(
            *observed.borrow(),
            vec!["home".to_owned(), "books".to_owned()]
        );
    }
}
