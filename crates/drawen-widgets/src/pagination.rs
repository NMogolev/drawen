//! Page navigation for non-virtualized tables and lists.
//!
//! [`Pagination`] owns the item count and page size, paints previous/next
//! buttons and a compact window of page numbers, and reports user navigation
//! through [`Pagination::page_changed`]. The application slices its own data
//! with [`Pagination::current`] and the page size.

use drawen_core::{
    Color, Constraints, InputEvent, Key, NamedKey, Point, PointerButton, Rect, Size,
};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, DssStyle, EventContext, EventPhase, EventStatus, LayoutContext,
    LayoutResult, Property, PropertyRegistration, Signal, StyleTarget, UiEnvironment, Widget,
};

const BUTTON_PADDING: f32 = 6.0;
const MIN_BUTTON: f32 = 28.0;
const GAP: f32 = 4.0;
const MIN_HEIGHT: f32 = 32.0;
const MAX_VISIBLE: usize = 7;
const PREV_GLYPH: &str = "‹";
const NEXT_GLYPH: &str = "›";
const ELLIPSIS: &str = "…";

/// One painted region of the pager: an edge button, a page number, or the
/// ellipsis standing in for skipped pages.
#[derive(Clone, Copy, Debug, PartialEq)]
enum SlotKind {
    Prev,
    Page(usize),
    Ellipsis,
    Next,
}

#[derive(Clone, Copy, Debug)]
struct Slot {
    kind: SlotKind,
    bounds: Rect,
}

/// A compact page navigator: previous/next buttons around a window of page
/// numbers, with ellipses when the page count is large.
///
/// The pager is data-driven: configure [`Self::with_total_items`] and
/// [`Self::with_page_size`] (or [`Self::set_counts`] when the data changes),
/// and slice application data with `current().get() * page_size()`. At most
/// seven page numbers are shown: the first, the last, and the neighborhood of
/// the current page, with ellipses for the gaps. Ellipses are decorative.
///
/// [`Self::current`] is a zero-based [`Property`]. User clicks and arrow keys
/// move it and emit [`Self::page_changed`]; programmatic writes and
/// `runtime.bind` copies emit only the property's own change signal. The value
/// is clamped to the page count on each layout, so bind with
/// `runtime.bind_layout(&pager.current(), &state.page)`.
///
/// Keyboard: `ArrowLeft`/`ArrowRight` step one page, `Home`/`End` jump to the
/// first/last page. The edge buttons are disabled at the bounds.
pub struct Pagination {
    total_items: usize,
    page_size: usize,
    current: Property<usize>,
    page_changed: Signal<usize>,
    slots: Vec<Slot>,
    texts: Vec<TextLayout>,
    hovered: Option<usize>,
    focused: bool,
    size: Size,
}

impl Pagination {
    /// Creates an empty pager with a page size of ten.
    #[must_use]
    pub fn new() -> Self {
        Self {
            total_items: 0,
            page_size: 10,
            current: Property::new(0),
            page_changed: Signal::new(),
            slots: Vec::new(),
            texts: Vec::new(),
            hovered: None,
            focused: false,
            size: Size::ZERO,
        }
    }

    /// Returns this pager navigating `total_items` items.
    #[must_use]
    pub fn with_total_items(mut self, total_items: usize) -> Self {
        self.total_items = total_items;
        self
    }

    /// Returns this pager splitting items into pages of `page_size`.
    ///
    /// A zero page size is treated as one.
    #[must_use]
    pub fn with_page_size(mut self, page_size: usize) -> Self {
        self.page_size = page_size.max(1);
        self
    }

    /// Returns this pager starting at `page`, without emitting
    /// [`Self::page_changed`]. Clamped to the page count on the next layout.
    #[must_use]
    pub fn with_current(self, page: usize) -> Self {
        self.current.set(page);
        self
    }

    /// Replaces the item count and page size, clamping the current page.
    ///
    /// Emits the property's change signal when the clamp moves the page, but
    /// not the user-only [`Self::page_changed`]. A zero page size becomes one.
    pub fn set_counts(&mut self, total_items: usize, page_size: usize) {
        self.total_items = total_items;
        self.page_size = page_size.max(1);
        self.clamp_current();
        self.slots.clear();
        self.texts.clear();
        self.hovered = None;
    }

    /// Returns the number of items being paged.
    #[must_use]
    pub const fn total_items(&self) -> usize {
        self.total_items
    }

    /// Returns the number of items per page, at least one.
    #[must_use]
    pub const fn page_size(&self) -> usize {
        self.page_size
    }

    /// Returns the number of pages: `total_items` rounded up by `page_size`.
    #[must_use]
    pub fn page_count(&self) -> usize {
        self.total_items.div_ceil(self.page_size)
    }

    /// Returns the zero-based current-page property shared with this pager.
    ///
    /// User navigation writes this property and emits [`Self::page_changed`];
    /// programmatic writes emit only the property's change signal. The value
    /// is clamped to the page count on each layout, so bind with `bind_layout`.
    pub fn current(&self) -> Property<usize> {
        self.current.clone()
    }

    /// Sets the current page programmatically, without emitting
    /// [`Self::page_changed`]. Clamped to the page count on the next layout.
    pub fn set_current(&mut self, page: usize) {
        self.current.set(page);
    }

    /// Returns a signal emitted with the new zero-based page on user
    /// navigation: page clicks, edge buttons, and keyboard stepping.
    #[must_use]
    pub fn page_changed(&self) -> Signal<usize> {
        self.page_changed.clone()
    }

    fn clamp_current(&mut self) {
        let count = self.page_count();
        if count > 0 {
            self.current.set(self.current.get().min(count - 1));
        }
    }

    fn page_kinds(&self) -> Vec<SlotKind> {
        let count = self.page_count();
        if count == 0 {
            return Vec::new();
        }
        let current = self.current.get().min(count - 1);
        if count <= MAX_VISIBLE {
            let mut pages: Vec<usize> = (0..count).collect();
            return Self::pages_to_kinds(&mut pages);
        }
        let last = count - 1;
        let mut pages = [
            0,
            last,
            current.saturating_sub(1),
            current,
            (current + 1).min(last),
        ];
        Self::pages_to_kinds(&mut pages)
    }

    /// A narrower window for tight containers: first, last, and the current
    /// page, with ellipses for the gaps.
    fn compact_kinds(&self) -> Vec<SlotKind> {
        let count = self.page_count();
        if count == 0 {
            return Vec::new();
        }
        let current = self.current.get().min(count - 1);
        let mut pages = [0, count - 1, current];
        Self::pages_to_kinds(&mut pages)
    }

    /// The smallest window: the edge buttons around the current page only.
    fn minimal_kinds(&self) -> Vec<SlotKind> {
        let count = self.page_count();
        if count == 0 {
            return Vec::new();
        }
        let current = self.current.get().min(count - 1);
        let mut pages = [current];
        Self::pages_to_kinds(&mut pages)
    }

    /// Wraps a sorted, deduplicated page set in edge buttons, inserting an
    /// ellipsis wherever consecutive pages skip a gap.
    fn pages_to_kinds(pages: &mut [usize]) -> Vec<SlotKind> {
        pages.sort_unstable();
        let mut kinds = vec![SlotKind::Prev];
        let mut previous: Option<usize> = None;
        for &page in pages.iter() {
            if previous == Some(page) {
                continue;
            }
            if let Some(previous) = previous
                && page > previous + 1
            {
                kinds.push(SlotKind::Ellipsis);
            }
            kinds.push(SlotKind::Page(page));
            previous = Some(page);
        }
        kinds.push(SlotKind::Next);
        kinds
    }

    fn slot_at(&self, point: Point) -> Option<usize> {
        self.slots
            .iter()
            .position(|slot| slot.bounds.contains(point))
    }

    /// Enabled state is derived from the current page so it stays correct
    /// between layouts, when user navigation has already moved the page.
    fn enabled(&self, kind: SlotKind) -> bool {
        let current = self.current.get();
        match kind {
            SlotKind::Prev => current > 0,
            SlotKind::Next => current + 1 < self.page_count(),
            SlotKind::Page(page) => page != current,
            SlotKind::Ellipsis => false,
        }
    }

    fn go_to_user(&mut self, page: usize, context: &mut EventContext<'_>) {
        if self.current.get() != page {
            self.current.set(page);
            self.page_changed.emit(&page);
            // The visible page window can shift, which changes geometry.
            context.request_layout();
        }
        context.request_redraw();
    }

    fn step_user(&mut self, forward: bool, context: &mut EventContext<'_>) {
        let count = self.page_count();
        if count == 0 {
            return;
        }
        let current = self.current.get();
        let page = if forward {
            (current + 1).min(count - 1)
        } else {
            current.saturating_sub(1)
        };
        self.go_to_user(page, context);
    }

    fn step_accessibility(&mut self, forward: bool) -> bool {
        let count = self.page_count();
        if count == 0 {
            return false;
        }
        let current = self.current.get();
        let page = if forward {
            (current + 1).min(count - 1)
        } else {
            current.saturating_sub(1)
        };
        if self.current.get() == page {
            return false;
        }
        self.current.set(page);
        self.page_changed.emit(&page);
        true
    }
}

impl Default for Pagination {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for Pagination {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.current);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("pagination")
    }

    #[allow(clippy::cast_precision_loss)]
    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        self.clamp_current();
        let style = context.style();
        let environment = context.environment();
        let font = environment.font_for(&style);
        let font_size = font.pixel_size(environment.logical_dpi());
        let foreground = style.foreground_or(environment.theme().foreground());
        let muted = environment.theme().muted_foreground();
        let text_style = TextStyle::new_with_font(font.clone(), foreground);
        let muted_style = TextStyle::new_with_font(font, muted);
        let shaper = environment.text_shaper();

        let max = constraints.max();
        let available = max.width();
        let measure = |kinds: &[SlotKind]| -> (Vec<TextLayout>, Vec<f32>, f32) {
            let texts: Vec<TextLayout> = kinds
                .iter()
                .map(|kind| match kind {
                    SlotKind::Prev => shaper.layout(PREV_GLYPH, &muted_style, None),
                    SlotKind::Next => shaper.layout(NEXT_GLYPH, &muted_style, None),
                    SlotKind::Ellipsis => shaper.layout(ELLIPSIS, &muted_style, None),
                    SlotKind::Page(page) => {
                        shaper.layout(&(page + 1).to_string(), &text_style, None)
                    }
                })
                .collect();
            let widths: Vec<f32> = texts
                .iter()
                .map(|text| (text.size().width() + 2.0 * BUTTON_PADDING).max(MIN_BUTTON))
                .collect();
            let natural = widths.iter().sum::<f32>() + GAP * kinds.len().saturating_sub(1) as f32;
            (texts, widths, natural)
        };

        // Prefer the full page window. In a narrow container fall back to a
        // compact window and then to just the current page, so every painted
        // slot stays inside the bounds and reachable instead of being clipped.
        let mut kinds = self.page_kinds();
        let (mut texts, mut widths, mut natural) = measure(&kinds);
        let mut gap = GAP;
        if available.is_finite() && natural > available {
            for candidate in [self.compact_kinds(), self.minimal_kinds()] {
                (texts, widths, natural) = measure(&candidate);
                kinds = candidate;
                if natural <= available {
                    break;
                }
            }
            if natural > available {
                // Even the smallest window overflows: give up padding and gap
                // before touching the labels, and only scale the labels when
                // the container is narrower than the text itself.
                let base: Vec<f32> = texts.iter().map(|text| text.size().width()).collect();
                let base_sum: f32 = base.iter().sum();
                if base_sum <= available {
                    let flexible = (natural - base_sum).max(f32::EPSILON);
                    let factor = ((available - base_sum) / flexible).clamp(0.0, 1.0);
                    for (width, base) in widths.iter_mut().zip(&base) {
                        *width = base + (*width - base) * factor;
                    }
                    gap *= factor;
                } else {
                    let factor = (available / natural).clamp(0.0, 1.0);
                    for width in &mut widths {
                        *width *= factor;
                    }
                    gap *= factor;
                }
                natural = widths.iter().sum::<f32>() + gap * kinds.len().saturating_sub(1) as f32;
            }
        }
        self.texts = texts;

        let width = if available.is_finite() {
            natural.min(available)
        } else {
            natural
        };
        let height = (font_size + 12.0).max(MIN_HEIGHT);
        let height = if max.height().is_finite() {
            height.min(max.height())
        } else {
            height
        };
        self.size = constraints.constrain(size(width, height));

        self.slots.clear();
        let mut x = 0.0;
        for (index, kind) in kinds.into_iter().enumerate() {
            self.slots.push(Slot {
                kind,
                bounds: Rect::new(Point::new(x, 0.0), size(widths[index], self.size.height())),
            });
            x += widths[index] + gap;
        }
        if self.hovered.is_some_and(|hovered| {
            !self
                .slots
                .get(hovered)
                .is_some_and(|slot| self.enabled(slot.kind))
        }) {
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
        let disabled = theme.border();
        let hover = theme.control_hover_background();
        let radius = style.corner_radius_or(theme.corner_radius());
        if let Some(background) = style.background
            && !crate::glass::try_paint_glass_panel(context, bounds, radius, background, theme)
        {
            context.fill_rect(bounds, background);
        }
        let current = self.current.get();
        context.with_clip(bounds, |context| {
            for (index, slot) in self.slots.iter().enumerate() {
                let rect = offset_rect(slot.bounds, bounds.origin);
                let is_current = slot.kind == SlotKind::Page(current);
                let enabled = self.enabled(slot.kind);
                if is_current {
                    if !crate::glass::try_paint_glass_control(context, rect, radius, accent, theme)
                    {
                        context.fill_rounded_rect(rect, radius, accent);
                    }
                } else if enabled
                    && self.hovered == Some(index)
                    && !crate::glass::try_paint_glass_control(context, rect, radius, hover, theme)
                {
                    context.fill_rounded_rect(rect, radius, hover);
                }
                if self.focused && is_current {
                    context.stroke_rounded_rect(
                        rect,
                        crate::glass::glass_corners(radius, theme),
                        1.5,
                        accent,
                    );
                }
                let color = match slot.kind {
                    SlotKind::Page(page) if page == current => theme.accent_foreground(),
                    SlotKind::Page(_) => foreground,
                    SlotKind::Ellipsis => muted,
                    SlotKind::Prev | SlotKind::Next => {
                        if enabled {
                            foreground
                        } else {
                            disabled
                        }
                    }
                };
                let text = &self.texts[index];
                let text_size = text.size();
                context.draw_text(
                    recolor(text, color),
                    Point::new(
                        rect.origin.x + (rect.size.width() - text_size.width()) / 2.0,
                        rect.origin.y + (rect.size.height() - text_size.height()) / 2.0,
                    ),
                );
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
                    .filter(|index| self.enabled(self.slots[*index].kind));
                if hovered != self.hovered {
                    self.hovered = hovered;
                    context.request_redraw();
                }
                EventStatus::Ignored
            }
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                let Some(index) = self.slot_at(pointer.position) else {
                    return EventStatus::Ignored;
                };
                let slot = self.slots[index];
                if !self.enabled(slot.kind) {
                    return EventStatus::Ignored;
                }
                context.request_focus();
                let current = self.current.get();
                let page = match slot.kind {
                    SlotKind::Prev => current.saturating_sub(1),
                    SlotKind::Next => current + 1,
                    SlotKind::Page(page) => page,
                    SlotKind::Ellipsis => return EventStatus::Ignored,
                };
                self.go_to_user(page, context);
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
                Key::Named(NamedKey::ArrowLeft) => {
                    self.step_user(false, context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::ArrowRight) => {
                    self.step_user(true, context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::Home) => {
                    self.go_to_user(0, context);
                    EventStatus::Handled
                }
                Key::Named(NamedKey::End) => {
                    self.go_to_user(self.page_count().saturating_sub(1), context);
                    EventStatus::Handled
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
        let count = self.page_count();
        let value = if count > 0 {
            format!("Page {} of {}", self.current.get() + 1, count)
        } else {
            String::new()
        };
        Accessibility::new(AccessibilityRole::Toolbar)
            .with_value(value)
            .with_states(AccessibilityState::FOCUSABLE)
            .with_actions(
                AccessibilityActions::FOCUS
                    | AccessibilityActions::INCREMENT
                    | AccessibilityActions::DECREMENT,
            )
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        match action {
            AccessibilityAction::Increment => self.step_accessibility(true),
            AccessibilityAction::Decrement => self.step_accessibility(false),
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
    Size::new(width, height).expect("pagination sizes are non-negative and not NaN")
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // tests assert exact expected geometry by design
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use drawen_core::{KeyCode, Modifiers, PointerButtons, PointerEvent, PointerId};
    use drawen_ui::{UiEnvironment, UiRuntime};

    use super::*;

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

    fn button_width(environment: &UiEnvironment, label: &str) -> f32 {
        (text_width(environment, label) + 2.0 * BUTTON_PADDING).max(MIN_BUTTON)
    }

    /// X of the center of slot `index` in a row of buttons with these labels.
    fn slot_center(environment: &UiEnvironment, labels: &[&str], index: usize) -> f32 {
        let mut x = 0.0;
        for label in labels.iter().take(index) {
            x += button_width(environment, label) + GAP;
        }
        x + button_width(environment, labels[index]) / 2.0
    }

    fn observe(pager: &Pagination) -> (Rc<RefCell<Vec<usize>>>, drawen_ui::Subscription) {
        let observed = Rc::new(RefCell::new(Vec::new()));
        let subscription = pager.page_changed().subscribe({
            let observed = Rc::clone(&observed);
            move |page| observed.borrow_mut().push(*page)
        });
        (observed, subscription)
    }

    #[test]
    fn clicking_pages_and_edges_emits_user_navigation() {
        let environment = UiEnvironment::default();
        let pager = Pagination::new().with_total_items(50).with_page_size(10);
        let current = pager.current();
        let (observed, _subscription) = observe(&pager);
        let mut runtime = UiRuntime::new(pager);
        runtime
            .layout(Constraints::loose(size(600.0, 40.0)))
            .expect("layout succeeds");
        // Five pages fit without ellipses: [‹, 1, 2, 3, 4, 5, ›].
        let labels = [PREV_GLYPH, "1", "2", "3", "4", "5", NEXT_GLYPH];
        let x = slot_center(&environment, &labels, 3);
        assert!(runtime.dispatch_event(&pointer_down(x, 16.0)).is_handled());
        assert_eq!(current.get(), 2);
        // User navigation requests a layout pass; the host relayouts before
        // the next frame, so mirror that here between pointer events.
        runtime
            .layout(Constraints::loose(size(600.0, 40.0)))
            .expect("layout succeeds");
        let next = slot_center(&environment, &labels, 6);
        assert!(
            runtime
                .dispatch_event(&pointer_down(next, 16.0))
                .is_handled()
        );
        assert_eq!(current.get(), 3);
        runtime
            .layout(Constraints::loose(size(600.0, 40.0)))
            .expect("layout succeeds");
        let prev = slot_center(&environment, &labels, 0);
        assert!(
            runtime
                .dispatch_event(&pointer_down(prev, 16.0))
                .is_handled()
        );
        assert_eq!(current.get(), 2);
        assert_eq!(*observed.borrow(), vec![2, 3, 2]);
    }

    #[test]
    fn edge_buttons_are_disabled_at_bounds() {
        let environment = UiEnvironment::default();
        let pager = Pagination::new().with_total_items(50).with_page_size(10);
        let (observed, _subscription) = observe(&pager);
        let mut runtime = UiRuntime::new(pager);
        runtime
            .layout(Constraints::loose(size(600.0, 40.0)))
            .expect("layout succeeds");
        let labels = [PREV_GLYPH, "1", "2", "3", "4", "5", NEXT_GLYPH];
        // Take focus and move off the first page, then walk back to it.
        let second = slot_center(&environment, &labels, 2);
        assert!(
            runtime
                .dispatch_event(&pointer_down(second, 16.0))
                .is_handled()
        );
        runtime
            .layout(Constraints::loose(size(600.0, 40.0)))
            .expect("layout succeeds");
        let prev = slot_center(&environment, &labels, 0);
        assert!(
            runtime
                .dispatch_event(&pointer_down(prev, 16.0))
                .is_handled()
        );
        runtime
            .layout(Constraints::loose(size(600.0, 40.0)))
            .expect("layout succeeds");
        assert!(
            !runtime
                .dispatch_event(&pointer_down(prev, 16.0))
                .is_handled()
        );
        assert!(runtime.dispatch_event(&key(NamedKey::End)).is_handled());
        runtime
            .layout(Constraints::loose(size(600.0, 40.0)))
            .expect("layout succeeds");
        let next = slot_center(&environment, &labels, 6);
        assert!(
            !runtime
                .dispatch_event(&pointer_down(next, 16.0))
                .is_handled()
        );
        assert_eq!(*observed.borrow(), vec![1, 0, 4]);
    }

    #[test]
    fn keyboard_steps_and_jumps() {
        let environment = UiEnvironment::default();
        let pager = Pagination::new().with_total_items(50).with_page_size(10);
        let current = pager.current();
        let (observed, _subscription) = observe(&pager);
        let mut runtime = UiRuntime::new(pager);
        runtime
            .layout(Constraints::loose(size(600.0, 40.0)))
            .expect("layout succeeds");
        // Click a page to take focus before driving the keyboard.
        let labels = [PREV_GLYPH, "1", "2", "3", "4", "5", NEXT_GLYPH];
        let second = slot_center(&environment, &labels, 2);
        assert!(
            runtime
                .dispatch_event(&pointer_down(second, 16.0))
                .is_handled()
        );
        assert!(
            runtime
                .dispatch_event(&key(NamedKey::ArrowRight))
                .is_handled()
        );
        assert!(runtime.dispatch_event(&key(NamedKey::Home)).is_handled());
        assert!(runtime.dispatch_event(&key(NamedKey::End)).is_handled());
        assert!(
            runtime
                .dispatch_event(&key(NamedKey::ArrowLeft))
                .is_handled()
        );
        assert_eq!(current.get(), 3);
        assert_eq!(*observed.borrow(), vec![1, 2, 0, 4, 3]);
    }

    #[test]
    fn large_page_count_collapses_to_a_window_with_ellipses() {
        let environment = UiEnvironment::default();
        let pager = Pagination::new()
            .with_total_items(1000)
            .with_page_size(10)
            .with_current(50);
        let (observed, _subscription) = observe(&pager);
        let mut runtime = UiRuntime::new(pager);
        runtime
            .layout(Constraints::loose(size(600.0, 40.0)))
            .expect("layout succeeds");
        // [‹, 1, …, 50, 51, 52, …, 100, ›]; the ellipsis is decorative.
        let labels = [
            PREV_GLYPH, "1", ELLIPSIS, "50", "51", "52", ELLIPSIS, "100", NEXT_GLYPH,
        ];
        let ellipsis = slot_center(&environment, &labels, 2);
        assert!(
            !runtime
                .dispatch_event(&pointer_down(ellipsis, 16.0))
                .is_handled()
        );
        let first = slot_center(&environment, &labels, 1);
        assert!(
            runtime
                .dispatch_event(&pointer_down(first, 16.0))
                .is_handled()
        );
        assert_eq!(*observed.borrow(), vec![0]);
    }

    #[test]
    fn set_counts_clamps_the_current_page() {
        let mut pager = Pagination::new()
            .with_total_items(100)
            .with_page_size(10)
            .with_current(9);
        let current = pager.current();
        pager.set_counts(25, 10);
        assert_eq!(pager.page_count(), 3);
        assert_eq!(current.get(), 2);
        // Out-of-range writes are clamped on the next layout.
        let mut runtime = UiRuntime::new(pager);
        current.set(99);
        runtime
            .layout(Constraints::loose(size(600.0, 40.0)))
            .expect("layout succeeds");
        assert_eq!(current.get(), 2);
    }

    #[test]
    fn empty_pager_paints_nothing_and_ignores_clicks() {
        let pager = Pagination::new();
        let (observed, _subscription) = observe(&pager);
        let mut runtime = UiRuntime::new(pager);
        let result = runtime
            .layout(Constraints::loose(size(600.0, 40.0)))
            .expect("layout succeeds");
        assert_eq!(result.size().width(), 0.0);
        assert!(
            !runtime
                .dispatch_event(&pointer_down(10.0, 16.0))
                .is_handled()
        );
        assert!(observed.borrow().is_empty());
    }

    #[test]
    fn current_is_bindable() {
        let pager = Pagination::new().with_total_items(50).with_page_size(10);
        let current = pager.current();
        let state = Property::new(0_usize);
        let mut runtime = UiRuntime::new(pager);
        let _binding = runtime.bind_layout(&current, &state);
        runtime
            .layout(Constraints::loose(size(600.0, 40.0)))
            .expect("layout succeeds");
        state.set(3);
        assert_eq!(current.get(), 3);
    }

    #[test]
    fn narrow_container_keeps_every_slot_inside_the_bounds() {
        let pager = Pagination::new()
            .with_total_items(1000)
            .with_page_size(10)
            .with_current(50);
        let current = pager.current();
        let (observed, _subscription) = observe(&pager);
        let mut runtime = UiRuntime::new(pager);
        let available = 120.0;
        let width = runtime
            .layout(Constraints::loose(size(available, 40.0)))
            .expect("layout succeeds")
            .size()
            .width();
        assert!(width <= available);
        let pager = runtime
            .widget_as::<Pagination>(runtime.root())
            .expect("root is the pager");
        assert!(!pager.slots.is_empty());
        for slot in &pager.slots {
            assert!(slot.bounds.origin.x >= 0.0);
            assert!(slot.bounds.right() <= width + 0.01);
        }
        // The Next edge button survives the narrow layout and stays clickable.
        let next = pager
            .slots
            .iter()
            .find(|slot| slot.kind == SlotKind::Next)
            .expect("Next stays visible");
        let center = next.bounds.origin.x + next.bounds.size.width() / 2.0;
        assert!(
            runtime
                .dispatch_event(&pointer_down(center, 16.0))
                .is_handled()
        );
        assert_eq!(current.get(), 51);
        assert_eq!(*observed.borrow(), vec![51]);
    }

    #[test]
    fn very_narrow_container_compresses_but_stays_reachable() {
        let pager = Pagination::new()
            .with_total_items(1000)
            .with_page_size(10)
            .with_current(50);
        let mut runtime = UiRuntime::new(pager);
        // Narrower than the minimal window's natural width.
        let available = 40.0;
        let width = runtime
            .layout(Constraints::loose(size(available, 40.0)))
            .expect("layout succeeds")
            .size()
            .width();
        assert!(width <= available + 0.01);
        let pager = runtime
            .widget_as::<Pagination>(runtime.root())
            .expect("root is the pager");
        // Prev, current, Next all remain, each inside the bounds.
        assert_eq!(pager.slots.len(), 3);
        for slot in &pager.slots {
            assert!(slot.bounds.origin.x >= 0.0);
            assert!(slot.bounds.right() <= width + 0.01);
        }
    }
}
