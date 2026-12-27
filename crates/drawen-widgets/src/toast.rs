use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use drawen_core::{
    Color, Constraints, CornerRadii, InputEvent, Insets, Point, PointerButton, Rect, Size,
};
use drawen_render::{Easing, PaintContext, Progress, TextLayout, TextOverflow, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole, DssStyle,
    EventContext, EventStatus, LayoutContext, LayoutResult, Property, PropertyRegistration, Signal,
    StyleTarget, UiEnvironment, Widget, tint_surface,
};

use crate::icon::{IconName, paint_glyph};

const DEFAULT_DURATION: Duration = Duration::from_secs(4);
const MAX_VISIBLE_TOASTS: usize = 5;
const MIN_WIDTH: f32 = 260.0;
const MAX_WIDTH: f32 = 380.0;
const DEFAULT_MARGIN: f32 = 16.0;
const GAP: f32 = 10.0;
const CARD_PADDING: Insets = Insets::new(12.0, 12.0, 12.0, 12.0);
const CARD_ELEVATION: f32 = 8.0;
const ICON_BADGE_SIZE: f32 = 28.0;
const ICON_SIZE: f32 = 16.0;
const ICON_GAP: f32 = 10.0;
const CLOSE_BUTTON_SIZE: f32 = 22.0;
const CLOSE_ICON_SIZE: f32 = 11.0;
const CLOSE_GAP: f32 = 6.0;
const SLIDE_DISTANCE: f32 = 14.0;

/// Semantic color family used by a [`Toast`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ToastTone {
    /// Informational message using the theme accent.
    #[default]
    Info,
    /// Positive confirmation.
    Success,
    /// Caution or pending state.
    Warning,
    /// Error or destructive state.
    Danger,
}

impl ToastTone {
    fn color(self, theme: &dyn drawen_ui::Theme) -> Color {
        match self {
            Self::Info => theme.accent(),
            Self::Success => theme.success(),
            Self::Warning => theme.warning(),
            Self::Danger => theme.danger(),
        }
    }

    const fn icon(self) -> IconName {
        match self {
            Self::Info => IconName::Info,
            Self::Success => IconName::Check,
            Self::Warning => IconName::Warning,
            Self::Danger => IconName::Error,
        }
    }
}

/// The window corner where a [`ToastHost`] stacks its notifications.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ToastCorner {
    /// Top-left corner; the newest toast sits at the top.
    TopLeft,
    /// Top-right corner; the newest toast sits at the top.
    TopRight,
    /// Bottom-left corner; the newest toast sits at the bottom.
    BottomLeft,
    /// Bottom-right corner; the newest toast sits at the bottom.
    #[default]
    BottomRight,
}

/// One transient notification shown by a [`ToastHost`].
///
/// A toast is plain data: the host owns the queue, paints the cards above the
/// tree, and removes them when their duration elapses.
#[derive(Clone, Debug, PartialEq)]
pub struct Toast {
    message: String,
    tone: ToastTone,
    duration: Duration,
    action: Option<String>,
    max_lines: Option<usize>,
}

impl Toast {
    /// Creates an informational toast that stays for four seconds.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            tone: ToastTone::Info,
            duration: DEFAULT_DURATION,
            action: None,
            max_lines: None,
        }
    }

    /// Returns this toast with an explicit tone.
    #[must_use]
    pub const fn with_tone(mut self, tone: ToastTone) -> Self {
        self.tone = tone;
        self
    }

    /// Returns this toast with a clickable action button labelled `label`.
    ///
    /// Clicking the button emits [`ToastHandle::action_clicked`] with the
    /// toast's identifier and closes the toast; the application performs the
    /// labelled work.
    #[must_use]
    pub fn with_action(mut self, label: impl Into<String>) -> Self {
        self.action = Some(label.into());
        self
    }

    /// Returns this toast with an explicit visible duration.
    #[must_use]
    pub const fn with_duration(mut self, duration: Duration) -> Self {
        self.duration = duration;
        self
    }

    /// Limits the message to at most `lines` wrapped lines, ending an
    /// overflowing final line with an ellipsis.
    ///
    /// Passing `0` removes the per-toast cap (falling back to the host's
    /// [`ToastHost::with_max_lines`], if set).
    #[must_use]
    pub const fn with_max_lines(mut self, lines: usize) -> Self {
        self.max_lines = if lines > 0 { Some(lines) } else { None };
        self
    }

    /// Returns the message text.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Returns the tone.
    #[must_use]
    pub const fn tone(&self) -> ToastTone {
        self.tone
    }

    /// Returns the visible duration.
    #[must_use]
    pub const fn duration(&self) -> Duration {
        self.duration
    }

    /// Returns the action button label, if this toast carries one.
    #[must_use]
    pub fn action(&self) -> Option<&str> {
        self.action.as_deref()
    }

    /// Returns the per-toast line limit, if set.
    #[must_use]
    pub const fn max_lines(&self) -> Option<usize> {
        self.max_lines
    }
}

struct ToastEntry {
    id: u64,
    toast: Toast,
    elapsed: Duration,
    remaining: Duration,
}

#[derive(Default)]
struct ToastQueue {
    entries: Vec<ToastEntry>,
    next_id: u64,
}

/// Shared queue handle for a [`ToastHost`].
///
/// The handle lets application code show and dismiss notifications after the
/// host has been appended to the runtime. Showing a toast does not request a
/// paint pass; set the application's dirty flag and invalidate paint once per
/// event, exactly like any other signal handler.
#[derive(Clone)]
pub struct ToastHandle {
    queue: Rc<RefCell<ToastQueue>>,
    revision: Property<u64>,
    shown: Signal<u64>,
    dismissed: Signal<u64>,
    action_clicked: Signal<u64>,
}

impl ToastHandle {
    /// Queues `toast` and returns its identifier.
    ///
    /// The queue keeps at most five toasts; showing a sixth drops the oldest.
    /// Emits [`Self::shown`] with the new identifier.
    #[must_use]
    pub fn show(&self, toast: Toast) -> u64 {
        let id = {
            let mut queue = self.queue.borrow_mut();
            let id = queue.next_id;
            queue.next_id += 1;
            let remaining = toast.duration();
            queue.entries.push(ToastEntry {
                id,
                toast,
                elapsed: Duration::ZERO,
                remaining,
            });
            if queue.entries.len() > MAX_VISIBLE_TOASTS {
                queue.entries.remove(0);
            }
            id
        };
        self.revision.update(|rev| *rev = rev.wrapping_add(1));
        self.shown.emit(&id);
        id
    }

    /// Removes the toast with `id` before its duration elapses.
    ///
    /// Returns whether a toast was removed.
    #[must_use]
    pub fn dismiss(&self, id: u64) -> bool {
        let removed = {
            let mut queue = self.queue.borrow_mut();
            let before = queue.entries.len();
            queue.entries.retain(|entry| entry.id != id);
            queue.entries.len() != before
        };
        if removed {
            self.revision.update(|rev| *rev = rev.wrapping_add(1));
        }
        removed
    }

    /// Removes every queued toast.
    pub fn clear(&self) {
        let had_entries = {
            let mut queue = self.queue.borrow_mut();
            let had_entries = !queue.entries.is_empty();
            queue.entries.clear();
            had_entries
        };
        if had_entries {
            self.revision.update(|rev| *rev = rev.wrapping_add(1));
        }
    }

    /// Returns the number of queued toasts.
    #[must_use]
    pub fn len(&self) -> usize {
        self.queue.borrow().entries.len()
    }

    /// Returns whether the queue is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.queue.borrow().entries.is_empty()
    }

    /// Returns a signal emitted with the identifier of each shown toast.
    #[must_use]
    pub fn shown(&self) -> Signal<u64> {
        self.shown.clone()
    }

    /// Returns a signal emitted with the identifier of a toast the user closed
    /// by clicking its body. Programmatic [`Self::dismiss`] does not emit it.
    #[must_use]
    pub fn dismissed(&self) -> Signal<u64> {
        self.dismissed.clone()
    }

    /// Returns a signal emitted with the identifier of a toast whose action
    /// button the user clicked. The toast closes; the application performs the
    /// labelled work.
    #[must_use]
    pub fn action_clicked(&self) -> Signal<u64> {
        self.action_clicked.clone()
    }
}

/// A zero-size host that stacks transient notifications in a window corner.
///
/// The host paints its cards through [`Widget::paint_floating`], so they appear
/// above the tree and any open overlays without participating in layout or
/// focus. Cards fade in, stay for their duration, fade out, and remove
/// themselves. They are also interactive: hovering a card pauses its countdown,
/// clicking its body closes it early (emitting [`Self::dismissed`]), and a toast
/// built with [`Toast::with_action`] paints an accent button whose click emits
/// [`Self::action_clicked`] and closes the toast.
///
/// ```rust,ignore
/// let host = ToastHost::new();
/// let handle = host.handle();
/// let host = runtime.append_child(root, host)?;
/// // From a signal handler or window_event:
/// handle.show(Toast::new("Project saved").with_tone(ToastTone::Success));
/// // ... then invalidate paint and request one redraw.
/// ```
///
/// Timed dismissal runs through [`Widget::advance_animation`]; while any toast
/// is queued the host reports [`Widget::is_animating`], so
/// [`drawen_ui::UiRuntime::next_frame_in`] keeps scheduling frames. Durations
/// keep elapsing while the window is hidden, so stale notifications do not pile
/// up and appear on restore. The queue keeps at most five toasts and drops the
/// oldest when a sixth arrives.
pub struct ToastHost {
    queue: Rc<RefCell<ToastQueue>>,
    revision: Property<u64>,
    corner: ToastCorner,
    margin: f32,
    max_width: f32,
    max_lines: Option<usize>,
    viewport: Option<Rect>,
    padding: Insets,
    radius: CornerRadii,
    fade_in: Duration,
    fade_out: Duration,
    curve: Easing,
    reduced_motion: bool,
    shown: Signal<u64>,
    dismissed: Signal<u64>,
    action_clicked: Signal<u64>,
    hovered: Cell<Option<HoverTarget>>,
    pressed: Cell<Option<Press>>,
    origin: Cell<Point>,
    cards: RefCell<Vec<CardGeometry>>,
}

/// Which part of a toast card the pointer is hovering.
#[derive(Clone, Copy, Eq, PartialEq)]
enum HoverTarget {
    Body(u64),
    Action(u64),
    Close(u64),
}

impl HoverTarget {
    const fn id(self) -> u64 {
        match self {
            Self::Body(id) | Self::Action(id) | Self::Close(id) => id,
        }
    }
}

/// The card a pointer press landed on, and whether it hit the action button.
#[derive(Clone, Copy)]
struct Press {
    id: u64,
    action: bool,
}

/// Cached window-space geometry of one painted card, shared by hit testing and
/// pointer handling so neither needs to reshape text.
#[derive(Clone, Copy)]
struct CardGeometry {
    id: u64,
    rect: Rect,
    action: Option<Rect>,
    close: Rect,
}

/// One positioned card with its shaped content, produced by [`ToastHost::place_cards`].
struct PlacedCard {
    id: u64,
    rect: Rect,
    tone: Color,
    icon: IconName,
    icon_badge: Rect,
    close: Rect,
    alpha: f32,
    message: TextLayout,
    action: Option<(Rect, TextLayout)>,
}

impl ToastHost {
    /// Creates an empty host stacking toasts in the bottom-right corner.
    #[must_use]
    pub fn new() -> Self {
        Self {
            queue: Rc::new(RefCell::new(ToastQueue::default())),
            revision: Property::new(0),
            corner: ToastCorner::BottomRight,
            margin: DEFAULT_MARGIN,
            max_width: MAX_WIDTH,
            max_lines: None,
            viewport: None,
            padding: CARD_PADDING,
            radius: CornerRadii::ZERO,
            fade_in: Duration::from_millis(140),
            fade_out: Duration::from_millis(280),
            curve: Easing::SMOOTH,
            reduced_motion: false,
            shown: Signal::new(),
            dismissed: Signal::new(),
            action_clicked: Signal::new(),
            hovered: Cell::new(None),
            pressed: Cell::new(None),
            origin: Cell::new(Point::ZERO),
            cards: RefCell::new(Vec::new()),
        }
    }

    /// Returns this host stacking toasts in `corner`.
    #[must_use]
    pub const fn with_corner(mut self, corner: ToastCorner) -> Self {
        self.corner = corner;
        self
    }

    /// Returns this host with a minimum distance from the window edges.
    #[must_use]
    pub const fn with_margin(mut self, margin: f32) -> Self {
        self.margin = margin.max(0.0);
        self
    }

    /// Returns this host with a custom maximum card width in logical pixels.
    ///
    /// Non-finite or non-positive values keep the default width (`380.0`).
    #[must_use]
    pub fn with_max_width(mut self, width: f32) -> Self {
        if width.is_finite() && width > 0.0 {
            self.max_width = width;
        }
        self
    }

    /// Limits every toast's message to at most `lines` wrapped lines, ending an
    /// overflowing final line with an ellipsis.
    ///
    /// Passing `0` removes the cap. Individual toasts may override this with
    /// [`Toast::with_max_lines`].
    #[must_use]
    pub const fn with_max_lines(mut self, lines: usize) -> Self {
        self.max_lines = if lines > 0 { Some(lines) } else { None };
        self
    }

    /// Returns a cloneable handle that shows and dismisses toasts.
    #[must_use]
    pub fn handle(&self) -> ToastHandle {
        ToastHandle {
            queue: Rc::clone(&self.queue),
            revision: self.revision.clone(),
            shown: self.shown.clone(),
            dismissed: self.dismissed.clone(),
            action_clicked: self.action_clicked.clone(),
        }
    }

    /// Returns a signal emitted with the identifier of a toast the user closed
    /// by clicking its body.
    #[must_use]
    pub fn dismissed(&self) -> Signal<u64> {
        self.dismissed.clone()
    }

    /// Returns a signal emitted with the identifier of a toast whose action
    /// button the user clicked.
    #[must_use]
    pub fn action_clicked(&self) -> Signal<u64> {
        self.action_clicked.clone()
    }

    /// Returns the alpha and horizontal slide offset of a toast: it rises and
    /// slides in over `fade_in`, holds still at full alpha, and fades/slides
    /// out over `fade_out`, both legs eased with the theme's motion curve.
    fn transition(&self, entry: &ToastEntry) -> (f32, f32) {
        if self.reduced_motion || self.fade_in.is_zero() {
            return (1.0, 0.0);
        }
        // Each leg is linear progress through the unit interval.
        let fade_in = Progress::at(entry.elapsed.as_secs_f32() / self.fade_in.as_secs_f32());
        let fade_out = Progress::at(
            entry.remaining.as_secs_f32() / self.fade_out.as_secs_f32().max(f32::EPSILON),
        );
        // A custom curve may overshoot; an alpha never leaves the unit interval.
        let alpha = fade_in
            .eased(self.curve)
            .min(fade_out.eased(self.curve))
            .clamp(0.0, 1.0);
        let direction = match self.corner {
            ToastCorner::TopLeft | ToastCorner::BottomLeft => -1.0,
            ToastCorner::TopRight | ToastCorner::BottomRight => 1.0,
        };
        let slide = (1.0 - alpha) * SLIDE_DISTANCE * direction;
        (alpha, slide)
    }

    /// Shapes and positions every queued card in window space.
    ///
    /// Paint, hit testing, and pointer handling all read this geometry so the
    /// clickable regions match the painted cards byte for byte.
    fn place_cards(&self, environment: &UiEnvironment) -> Vec<PlacedCard> {
        let Some(viewport) = self.viewport else {
            return Vec::new();
        };
        let queue = self.queue.borrow();
        if queue.entries.is_empty() {
            return Vec::new();
        }
        let theme = environment.theme();
        let font = environment.font_for(&DssStyle::default());
        let shaper = environment.text_shaper();
        let action_pad_h = theme.spacing_sm() * 1.25;
        let action_pad_v = theme.spacing_xs();
        let action_gap = theme.spacing_sm();
        let icon_reserved = ICON_BADGE_SIZE + ICON_GAP;
        let close_reserved = CLOSE_BUTTON_SIZE + CLOSE_GAP;

        let mut cards: Vec<PlacedCard> = Vec::new();
        let mut total_height = 0.0;
        for entry in &queue.entries {
            let tone = entry.toast.tone().color(theme);
            let icon = entry.toast.tone().icon();
            let (alpha, slide) = self.transition(entry);
            // Shape the action first so the message reserves its width.
            let action = entry.toast.action().map(|label| {
                let layout = shaper.layout(
                    label,
                    &TextStyle::new_with_font(font.clone(), theme.foreground()),
                    None,
                );
                let width = layout.size().width() + 2.0 * action_pad_h;
                let height = layout.size().height() + 2.0 * action_pad_v;
                (layout, size(width, height))
            });
            let action_reserved = action
                .as_ref()
                .map_or(0.0, |(_, action_size)| action_size.width() + action_gap);
            let max_width = self.max_width;
            let min_width = MIN_WIDTH.min(max_width);
            let max_text_width = (max_width
                - self.padding.horizontal()
                - icon_reserved
                - action_reserved
                - close_reserved)
                .max(1.0);
            let mut message_style = TextStyle::new_with_font(font.clone(), theme.foreground());
            if let Some(lines) = entry.toast.max_lines().or(self.max_lines) {
                message_style = message_style
                    .with_max_lines(lines)
                    .with_overflow(TextOverflow::Ellipsis);
            }
            let message =
                shaper.layout(entry.toast.message(), &message_style, Some(max_text_width));
            let width = (message.size().width()
                + icon_reserved
                + action_reserved
                + close_reserved
                + self.padding.horizontal())
            .clamp(min_width, max_width);
            let action_height = action.as_ref().map_or(0.0, |(_, s)| s.height());
            let content_height = message
                .size()
                .height()
                .max(action_height)
                .max(ICON_BADGE_SIZE)
                .max(CLOSE_BUTTON_SIZE);
            let height = content_height + self.padding.vertical();
            let x = match self.corner {
                ToastCorner::TopLeft | ToastCorner::BottomLeft => viewport.origin.x + self.margin,
                ToastCorner::TopRight | ToastCorner::BottomRight => {
                    viewport.right() - self.margin - width
                }
            } + slide;
            cards.push(PlacedCard {
                id: entry.id,
                rect: Rect::new(Point::new(x, 0.0), size(width, height)),
                tone,
                icon,
                icon_badge: Rect::new(Point::ZERO, size(ICON_BADGE_SIZE, ICON_BADGE_SIZE)),
                close: Rect::new(Point::ZERO, size(CLOSE_BUTTON_SIZE, CLOSE_BUTTON_SIZE)),
                alpha,
                message,
                action: action
                    .map(|(layout, action_size)| (Rect::new(Point::ZERO, action_size), layout)),
            });
            total_height += height;
        }
        #[allow(clippy::cast_precision_loss)]
        let gap_total = GAP * (cards.len() as f32 - 1.0);
        total_height += gap_total;

        let top = match self.corner {
            ToastCorner::TopLeft | ToastCorner::TopRight => viewport.origin.y + self.margin,
            ToastCorner::BottomLeft | ToastCorner::BottomRight => {
                viewport.bottom() - self.margin - total_height
            }
        };
        self.position_cards(&mut cards, top);
        cards
    }

    fn position_cards(&self, cards: &mut [PlacedCard], top: f32) {
        // Bottom corners keep the newest toast at the bottom edge; top corners
        // keep the newest at the top edge.
        let ordered: Vec<usize> = match self.corner {
            ToastCorner::TopLeft | ToastCorner::TopRight => (0..cards.len()).rev().collect(),
            ToastCorner::BottomLeft | ToastCorner::BottomRight => (0..cards.len()).collect(),
        };
        let mut y = top;
        for index in ordered {
            let card = &mut cards[index];
            card.rect.origin.y = y;
            card.icon_badge.origin = Point::new(
                card.rect.origin.x + self.padding.left,
                y + (card.rect.size.height() - ICON_BADGE_SIZE) / 2.0,
            );
            card.close.origin = Point::new(
                card.rect.right() - self.padding.right - CLOSE_BUTTON_SIZE,
                y + (card.rect.size.height() - CLOSE_BUTTON_SIZE) / 2.0,
            );
            if let Some((action_rect, _)) = &mut card.action {
                action_rect.origin.x = card.close.origin.x - CLOSE_GAP - action_rect.size.width();
                action_rect.origin.y =
                    y + (card.rect.size.height() - action_rect.size.height()) / 2.0;
            }
            y += card.rect.size.height() + GAP;
        }
    }

    fn paint_card(
        &self,
        context: &mut PaintContext<'_>,
        theme: &dyn drawen_ui::Theme,
        base_surface: Color,
        card: &PlacedCard,
    ) {
        let hovered = self.hovered.get();
        let pressed = self.pressed.get();
        let rect = card.rect;
        let alpha = card.alpha;
        let tone = card.tone;
        let card_hovered = hovered.map(HoverTarget::id) == Some(card.id);
        let card_pressed = pressed.is_some_and(|press| press.id == card.id && !press.action);
        let action_hovered = hovered == Some(HoverTarget::Action(card.id));
        let action_pressed = pressed.is_some_and(|press| press.id == card.id && press.action);
        let close_hovered = hovered == Some(HoverTarget::Close(card.id));
        let badge_radius = theme.corner_radius_md();
        let button_radius = theme.corner_radius_sm();
        let icon_inset = (ICON_BADGE_SIZE - ICON_SIZE) / 2.0;
        let close_inset = (CLOSE_BUTTON_SIZE - CLOSE_ICON_SIZE) / 2.0;

        let material = theme.glass_material();
        if material.is_glass() {
            let spec = material
                .with_elevation(CARD_ELEVATION)
                .with_tint_alpha(material.tint_alpha * alpha)
                .with_border_highlight(material.border_highlight * alpha)
                .with_specular_alpha(material.specular_alpha * alpha);
            let card_bg = base_surface.mix_linear(tone, 0.04).with_alpha(alpha);
            drawen_ui::paint_glass_surface_with_tint(
                context,
                rect,
                self.radius,
                card_bg,
                spec,
                theme,
            );
        } else {
            // Elevation shadow preserves the theme's native shadow opacity.
            let shadow = theme.shadow();
            context.draw_elevation(
                rect,
                self.radius,
                CARD_ELEVATION,
                shadow.with_alpha(shadow.alpha * alpha),
            );
            // Subtle linear-light tone wash on top of the elevated surface keeps
            // the card clean and legible in both dark and light themes.
            context.fill_rounded_rect(
                rect,
                self.radius,
                base_surface.mix_linear(tone, 0.04).with_alpha(alpha),
            );
        }
        // Hovering or pressing the card body lifts it gently toward foreground.
        let tint = if card_pressed {
            Some(theme.overlay(0.08))
        } else if card_hovered && !action_hovered && !close_hovered {
            Some(theme.overlay(0.04))
        } else {
            None
        };
        if let Some(tint) = tint {
            context.fill_rounded_rect(rect, self.radius, tint.with_alpha(alpha));
        }
        // Refined border that softens at rest and warms toward the tone on hover.
        let border_color = theme
            .border()
            .mix_linear(tone, if card_hovered { 0.28 } else { 0.14 })
            .with_alpha((if card_hovered { 0.90 } else { 0.72 }) * alpha);
        context.stroke_rounded_rect(rect, self.radius, 1.0, border_color);

        // Tinted badge with the semantic tone glyph.
        context.fill_rounded_rect(card.icon_badge, badge_radius, tone.with_alpha(0.14 * alpha));
        context.stroke_rounded_rect(
            card.icon_badge,
            badge_radius,
            1.0,
            tone.with_alpha(0.24 * alpha),
        );
        paint_glyph(
            context,
            card.icon,
            Rect::new(
                Point::new(
                    card.icon_badge.origin.x + icon_inset,
                    card.icon_badge.origin.y + icon_inset,
                ),
                size(ICON_SIZE, ICON_SIZE),
            ),
            (ICON_SIZE * 0.115).max(1.5),
            tone.with_alpha(alpha),
        );

        // Message text.
        let text_height = card.message.size().height();
        context.draw_text(
            card.message
                .clone()
                .with_color(theme.foreground().with_alpha(alpha)),
            Point::new(
                card.icon_badge.right() + ICON_GAP,
                rect.origin.y + (rect.size.height() - text_height) / 2.0,
            ),
        );

        paint_card_controls(
            context,
            theme,
            card,
            button_radius,
            action_hovered,
            action_pressed,
            close_hovered,
            close_inset,
        );
    }

    /// Converts a widget-local pointer position to window space.
    fn to_window(&self, local: Point) -> Point {
        let origin = self.origin.get();
        Point::new(local.x + origin.x, local.y + origin.y)
    }

    /// Returns the cached card covering a window-space position, topmost first.
    fn card_at(&self, position: Point) -> Option<CardGeometry> {
        self.cards
            .borrow()
            .iter()
            .rev()
            .find(|card| card.rect.contains(position))
            .copied()
    }

    /// Removes an entry and clears any hover/press that referenced it.
    fn remove_entry(&self, id: u64) {
        self.queue
            .borrow_mut()
            .entries
            .retain(|entry| entry.id != id);
        self.cards.borrow_mut().retain(|card| card.id != id);
        if self.hovered.get().map(HoverTarget::id) == Some(id) {
            self.hovered.set(None);
        }
        if self.pressed.get().is_some_and(|press| press.id == id) {
            self.pressed.set(None);
        }
    }
}

impl Default for ToastHost {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for ToastHost {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        _constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        let environment = context.environment();
        let theme = environment.theme();
        self.viewport = context.viewport();
        self.padding = style.padding.unwrap_or(CARD_PADDING);
        self.radius = style.corner_radius_or(theme.corner_radius_lg());
        self.fade_in = theme.animation_duration();
        self.fade_out = self.fade_in.saturating_mul(2);
        self.curve = theme.motion_curve();
        self.reduced_motion = !environment.animations_enabled() || self.fade_in.is_zero();
        LayoutResult::new(Size::ZERO)
    }

    fn paints_floating(&self) -> bool {
        true
    }

    fn paint_floating(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
    ) {
        // Events arrive widget-local; remember the host's absolute origin so
        // pointer handling can map them back onto these window-space cards.
        self.origin.set(bounds.origin);
        let cards = self.place_cards(environment);
        {
            let mut cache = self.cards.borrow_mut();
            cache.clear();
            for card in &cards {
                cache.push(CardGeometry {
                    id: card.id,
                    rect: card.rect,
                    action: card.action.as_ref().map(|(rect, _)| *rect),
                    close: card.close,
                });
            }
        }
        let theme = environment.theme();
        let base_surface =
            tint_surface(theme.raised_surface(), theme.elevation_tint(CARD_ELEVATION));
        for card in &cards {
            self.paint_card(context, theme, base_surface, card);
        }
    }

    fn hit_test_floating(&self, position: Point) -> bool {
        self.cards
            .borrow()
            .iter()
            .any(|card| card.rect.contains(position))
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        match event {
            InputEvent::PointerEnter(pointer) | InputEvent::PointerMove(pointer) => {
                let position = self.to_window(pointer.position);
                let next = self.card_at(position).map(|card| {
                    if card.action.is_some_and(|rect| rect.contains(position)) {
                        HoverTarget::Action(card.id)
                    } else if card.close.contains(position) {
                        HoverTarget::Close(card.id)
                    } else {
                        HoverTarget::Body(card.id)
                    }
                });
                if self.hovered.replace(next) != next {
                    context.request_redraw();
                }
                if next.is_some() {
                    context.request_cursor(drawen_core::CursorIcon::Pointer);
                    EventStatus::Handled
                } else {
                    EventStatus::Ignored
                }
            }
            InputEvent::PointerLeave(_) => {
                if self.hovered.replace(None).is_some() {
                    context.request_redraw();
                }
                EventStatus::Handled
            }
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                let position = self.to_window(pointer.position);
                let Some(card) = self.card_at(position) else {
                    return EventStatus::Ignored;
                };
                let action = card.action.is_some_and(|rect| rect.contains(position));
                self.pressed.set(Some(Press {
                    id: card.id,
                    action,
                }));
                context.capture_pointer(pointer.pointer_id);
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerUp(pointer) if pointer.button == Some(PointerButton::Primary) => {
                let Some(press) = self.pressed.take() else {
                    return EventStatus::Ignored;
                };
                context.release_pointer(pointer.pointer_id);
                let position = self.to_window(pointer.position);
                if let Some(card) = self.card_at(position)
                    && card.id == press.id
                {
                    let on_action = card.action.is_some_and(|rect| rect.contains(position));
                    if press.action {
                        if on_action {
                            self.remove_entry(press.id);
                            self.action_clicked.emit(&press.id);
                        }
                    } else {
                        self.remove_entry(press.id);
                        self.dismissed.emit(&press.id);
                    }
                }
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerCancel(_) => {
                self.pressed.set(None);
                if self.hovered.replace(None).is_some() {
                    context.request_redraw();
                }
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn advance_animation(&mut self, delta: Duration, settle: bool) -> bool {
        let fade_in = self.fade_in;
        let hovered = self.hovered.get().map(HoverTarget::id);
        let mut queue = self.queue.borrow_mut();
        let mut changed = false;
        queue.entries.retain_mut(|entry| {
            entry.elapsed = entry.elapsed.saturating_add(delta);
            if settle {
                entry.elapsed = entry.elapsed.max(fade_in);
            }
            // A hovered card holds its remaining time so the user can read it
            // and reach the action button; the clock resumes on pointer leave.
            if Some(entry.id) != hovered {
                entry.remaining = entry.remaining.saturating_sub(delta);
            }
            if entry.remaining.is_zero() {
                changed = true;
                false
            } else {
                true
            }
        });
        let fading = !self.reduced_motion
            && queue
                .entries
                .iter()
                .any(|entry| entry.elapsed < fade_in || entry.remaining < self.fade_out);
        changed || fading
    }

    fn is_animating(&self) -> bool {
        !self.queue.borrow().entries.is_empty()
    }

    fn next_animation_change_in(&self) -> Option<Duration> {
        let queue = self.queue.borrow();
        if queue.entries.is_empty() {
            return None;
        }
        let hovered = self.hovered.get().map(HoverTarget::id);
        // Mirrors `transition`: with reduced motion (or a zero fade-in) the card
        // holds full alpha and only changes when it expires.
        let static_alpha = self.reduced_motion || self.fade_in.is_zero();
        let mut wait: Option<Duration> = None;
        for entry in &queue.entries {
            if Some(entry.id) == hovered {
                // A hovered card holds its countdown and may resume the clock
                // the instant the pointer leaves; keep the standard cadence.
                return None;
            }
            let next = if static_alpha {
                entry.remaining
            } else if entry.elapsed < self.fade_in || entry.remaining < self.fade_out {
                // Fading in or out: alpha changes every frame.
                return None;
            } else {
                // Full-alpha hold: the next change is the start of fade-out.
                entry.remaining.saturating_sub(self.fade_out)
            };
            wait = Some(wait.map_or(next, |existing: Duration| existing.min(next)));
        }
        wait
    }

    fn advances_while_hidden(&self) -> bool {
        // Toast lifetimes are queue state, not pixels: durations must keep
        // elapsing while the window is hidden, otherwise the queue fills with
        // stale notifications that all appear at once on restore.
        self.is_animating()
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }

    fn register_properties(&self, registration: &PropertyRegistration) {
        registration.paint(&self.revision);
    }

    fn accessibility(&self) -> Accessibility {
        let queue = self.queue.borrow();
        let label = queue
            .entries
            .iter()
            .map(|entry| entry.toast.message())
            .collect::<Vec<_>>()
            .join("; ");
        let mut accessibility = Accessibility::new(AccessibilityRole::Label).with_label(label);
        if !queue.entries.is_empty() {
            accessibility = accessibility.with_actions(AccessibilityActions::CLICK);
        }
        Accessibility {
            hidden: queue.entries.is_empty(),
            ..accessibility
        }
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        if !matches!(action, AccessibilityAction::Click) {
            return false;
        }
        // Clicking the host closes the newest toast, mirroring a body click.
        let newest = self.queue.borrow().entries.last().map(|entry| entry.id);
        let Some(id) = newest else {
            return false;
        };
        self.remove_entry(id);
        self.dismissed.emit(&id);
        true
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("toast-host")
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("toast sizes are non-negative and not NaN")
}

#[allow(clippy::too_many_arguments)]
fn paint_card_controls(
    context: &mut PaintContext<'_>,
    theme: &dyn drawen_ui::Theme,
    card: &PlacedCard,
    button_radius: f32,
    action_hovered: bool,
    action_pressed: bool,
    close_hovered: bool,
    close_inset: f32,
) {
    let alpha = card.alpha;
    let tone = card.tone;
    if let Some((action_rect, label)) = &card.action {
        let bg_alpha = if action_pressed {
            0.30
        } else if action_hovered {
            0.22
        } else {
            0.14
        };
        context.fill_rounded_rect(
            *action_rect,
            button_radius,
            tone.with_alpha(bg_alpha * alpha),
        );
        context.stroke_rounded_rect(
            *action_rect,
            button_radius,
            1.0,
            tone.with_alpha((if action_hovered { 0.45 } else { 0.30 }) * alpha),
        );
        context.draw_text(
            label
                .clone()
                .with_color(theme.foreground().with_alpha(alpha)),
            Point::new(
                action_rect.origin.x + (action_rect.size.width() - label.size().width()) / 2.0,
                action_rect.origin.y + (action_rect.size.height() - label.size().height()) / 2.0,
            ),
        );
    }
    if close_hovered {
        context.fill_rounded_rect(card.close, button_radius, theme.overlay(0.10 * alpha));
    }
    let close_color = if close_hovered {
        theme.foreground().with_alpha(alpha)
    } else {
        theme.muted_foreground().with_alpha(0.65 * alpha)
    };
    paint_glyph(
        context,
        IconName::Close,
        Rect::new(
            Point::new(
                card.close.origin.x + close_inset,
                card.close.origin.y + close_inset,
            ),
            size(CLOSE_ICON_SIZE, CLOSE_ICON_SIZE),
        ),
        1.4,
        close_color,
    );
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use drawen_core::{
        Constraints, InputEvent, Modifiers, Point, PointerButton, PointerButtons, PointerEvent,
        PointerId, Size,
    };
    use drawen_render::{DisplayCommand, DisplayList, PaintContext};
    use drawen_ui::{AccessibilityAction, LightTheme, Theme, UiRuntime};

    use super::{Toast, ToastCorner, ToastHandle, ToastHost, ToastTone};

    fn size(width: f32, height: f32) -> Size {
        Size::new(width, height).expect("valid test size")
    }

    fn pointer_event(position: Point) -> PointerEvent {
        PointerEvent {
            pointer_id: PointerId(1),
            position,
            button: None,
            buttons: PointerButtons::NONE,
            modifiers: Modifiers::NONE,
            ..Default::default()
        }
    }

    fn pointer_move(position: Point) -> InputEvent {
        InputEvent::PointerMove(pointer_event(position))
    }

    fn pointer_down(position: Point) -> InputEvent {
        let mut event = pointer_event(position);
        event.button = Some(PointerButton::Primary);
        event.buttons = PointerButtons::PRIMARY;
        InputEvent::PointerDown(event)
    }

    fn pointer_up(position: Point) -> InputEvent {
        let mut event = pointer_event(position);
        event.button = Some(PointerButton::Primary);
        InputEvent::PointerUp(event)
    }

    fn click(runtime: &mut UiRuntime, position: Point) {
        let _ = runtime.dispatch_event(&pointer_down(position));
        let _ = runtime.dispatch_event(&pointer_up(position));
    }

    fn laid_out(host: ToastHost) -> (UiRuntime, ToastHandle) {
        let handle = host.handle();
        let mut runtime = UiRuntime::new(host);
        runtime
            .layout(Constraints::tight(size(400.0, 300.0)).expect("valid constraints"))
            .expect("layout succeeds");
        (runtime, handle)
    }

    fn painted_texts(runtime: &mut UiRuntime) -> Vec<(String, Point)> {
        runtime.invalidate_paint();
        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");
        display_list
            .commands()
            .iter()
            .filter_map(|command| match command {
                DisplayCommand::DrawText { layout, origin } => {
                    Some((layout.text().to_owned(), *origin))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn showing_a_toast_paints_a_card_above_the_tree() {
        let (mut runtime, handle) = laid_out(ToastHost::new());
        let shown = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let _subscription = handle.shown().subscribe({
            let shown = std::rc::Rc::clone(&shown);
            move |id| shown.borrow_mut().push(*id)
        });
        let _ = handle.show(Toast::new("Project saved").with_tone(ToastTone::Success));
        assert_eq!(*shown.borrow(), vec![0]);
        assert_eq!(handle.len(), 1);
        runtime.advance_animations(Duration::from_millis(200));

        let texts = painted_texts(&mut runtime);
        assert!(texts.iter().any(|(text, _)| text == "Project saved"));
        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");
        assert!(display_list.commands().iter().any(|command| matches!(
            command,
            DisplayCommand::Shadow { blur, .. } if *blur > 0.0
        )));
    }

    /// Paints the runtime and returns the alpha of the toast reading `text`.
    fn painted_text_alpha(runtime: &mut UiRuntime, text: &str) -> f32 {
        runtime.invalidate_paint();
        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");
        display_list
            .commands()
            .iter()
            .find_map(|command| match command {
                DisplayCommand::DrawText { layout, .. } if layout.text() == text => {
                    Some(layout.color().alpha)
                }
                _ => None,
            })
            .expect("toast painted")
    }

    #[test]
    fn the_fade_follows_the_theme_motion_curve() {
        let (mut runtime, handle) = laid_out(ToastHost::new());
        let _ = handle.show(Toast::new("Fading"));

        // A quarter of the theme's fade-in. Painting adds the wall-clock
        // time since the advance, so the eased value is checked with a margin.
        runtime.advance_animations(LightTheme.animation_duration() / 4);
        let alpha = painted_text_alpha(&mut runtime, "Fading") / LightTheme.foreground().alpha;
        // Linear progress would read 0.25; smoothstep maps it to 0.15625.
        assert!((0.15..0.22).contains(&alpha), "toast alpha was {alpha}");

        // The fade-in has ended: the card holds at full alpha until it expires.
        runtime.advance_animations(Duration::from_millis(150));
        let held = painted_text_alpha(&mut runtime, "Fading");
        assert!((held - 1.0).abs() < f32::EPSILON, "held alpha was {held}");
    }

    #[test]
    fn a_toast_removes_itself_after_its_duration() {
        let (mut runtime, handle) = laid_out(ToastHost::new());
        let _ = handle.show(Toast::new("Temporary").with_duration(Duration::from_millis(100)));
        runtime.advance_animations(Duration::from_millis(200));
        assert!(handle.is_empty());
        let texts = painted_texts(&mut runtime);
        assert_eq!(texts, [] as [(std::string::String, drawen_core::Point); 0]);
    }

    #[test]
    fn bottom_right_stacks_the_newest_toast_at_the_bottom() {
        let (mut runtime, handle) = laid_out(ToastHost::new());
        let _ = handle.show(Toast::new("First"));
        let _ = handle.show(Toast::new("Second"));
        runtime.advance_animations(Duration::from_millis(200));

        let texts = painted_texts(&mut runtime);
        let first = texts
            .iter()
            .find(|(text, _)| text == "First")
            .expect("first toast painted");
        let second = texts
            .iter()
            .find(|(text, _)| text == "Second")
            .expect("second toast painted");
        assert!(first.1.x > 120.0 && second.1.x > 120.0);
        assert!(first.1.y > 150.0 && second.1.y > 150.0);
        assert!(second.1.y > first.1.y);
    }

    #[test]
    fn top_left_stacks_the_newest_toast_at_the_top() {
        let (mut runtime, handle) = laid_out(ToastHost::new().with_corner(ToastCorner::TopLeft));
        let _ = handle.show(Toast::new("First"));
        let _ = handle.show(Toast::new("Second"));
        runtime.advance_animations(Duration::from_millis(200));

        let texts = painted_texts(&mut runtime);
        let first = texts
            .iter()
            .find(|(text, _)| text == "First")
            .expect("first toast painted");
        let second = texts
            .iter()
            .find(|(text, _)| text == "Second")
            .expect("second toast painted");
        assert!(first.1.x < 100.0 && second.1.x < 100.0);
        assert!(second.1.y < first.1.y);
    }

    #[test]
    fn the_queue_caps_at_five_and_dismiss_removes_early() {
        let (mut runtime, handle) = laid_out(ToastHost::new());
        let mut ids = Vec::new();
        for index in 0..6 {
            ids.push(handle.show(Toast::new(format!("Toast {index}"))));
        }
        assert_eq!(handle.len(), 5);
        assert!(!handle.dismiss(ids[0]));
        assert!(handle.dismiss(ids[5]));
        assert_eq!(handle.len(), 4);
        handle.clear();
        assert!(handle.is_empty());
        runtime.advance_animations(Duration::from_millis(16));
        assert_eq!(
            painted_texts(&mut runtime),
            [] as [(std::string::String, drawen_core::Point); 0]
        );
    }

    #[test]
    fn frames_are_scheduled_only_while_toasts_are_queued() {
        let (mut runtime, handle) = laid_out(ToastHost::new());
        assert!(runtime.next_frame_in().is_none());
        let _ = handle.show(Toast::new("Busy").with_duration(Duration::from_millis(100)));
        assert!(runtime.next_frame_in().is_some());
        runtime.advance_animations(Duration::from_millis(200));
        assert!(runtime.next_frame_in().is_none());
    }

    #[test]
    fn toasts_expire_while_the_window_is_hidden() {
        let (mut runtime, handle) = laid_out(ToastHost::new());
        runtime.set_presented(false);
        let _ = handle.show(Toast::new("Background").with_duration(Duration::from_millis(100)));
        assert!(
            runtime.next_frame_in().is_some(),
            "hidden window must keep ticking queued toasts"
        );
        assert!(runtime.tick(Duration::from_millis(200)));
        assert!(handle.is_empty(), "toast expired while hidden");
        assert!(runtime.next_frame_in().is_none());
    }

    #[test]
    fn hidden_toasts_do_not_pile_up_past_the_cap() {
        let (mut runtime, handle) = laid_out(ToastHost::new());
        runtime.set_presented(false);
        for index in 0..8 {
            let _ = handle.show(
                Toast::new(format!("Toast {index}")).with_duration(Duration::from_millis(100)),
            );
            assert!(runtime.tick(Duration::from_millis(120)));
        }
        assert!(handle.is_empty());
        runtime.set_presented(true);
        assert_eq!(
            painted_texts(&mut runtime),
            [] as [(std::string::String, drawen_core::Point); 0]
        );
    }

    /// Returns the painted origin of the toast reading `text`.
    fn text_origin(runtime: &mut UiRuntime, text: &str) -> Point {
        painted_texts(runtime)
            .into_iter()
            .find(|(label, _)| label == text)
            .map(|(_, origin)| origin)
            .expect("toast text painted")
    }

    #[test]
    fn hovering_pauses_the_countdown_and_leaving_resumes_it() {
        let (mut runtime, handle) = laid_out(ToastHost::new());
        let _ = handle.show(Toast::new("Hold").with_duration(Duration::from_millis(100)));
        let body = text_origin(&mut runtime, "Hold");
        let on_card = Point::new(body.x + 2.0, body.y + 2.0);

        // Hover the card: the countdown holds even past the duration.
        let _ = runtime.dispatch_event(&pointer_move(on_card));
        runtime.advance_animations(Duration::from_millis(200));
        assert_eq!(handle.len(), 1, "hovered toast must not expire");

        // Leave the card: the countdown resumes and the toast expires.
        let _ = runtime.dispatch_event(&pointer_move(Point::new(5.0, 5.0)));
        runtime.advance_animations(Duration::from_millis(200));
        assert!(handle.is_empty(), "toast expires once the pointer leaves");
    }

    #[test]
    fn a_held_toast_sleeps_until_its_fade_out_begins() {
        let (mut runtime, handle) = laid_out(ToastHost::new());
        let _ = handle.show(Toast::new("Hold").with_duration(Duration::from_millis(2000)));

        // Fade-in changes alpha every frame: the standard cadence.
        assert_eq!(runtime.next_frame_in(), Some(Duration::from_millis(16)));

        // Finish the 140 ms fade-in. The card now holds full alpha with
        // 1860 ms left, so the next change is fade-out at 280 ms remaining:
        // one frame in 1580 ms instead of a 60 fps loop for the whole hold.
        runtime.advance_animations(Duration::from_millis(140));
        assert_eq!(runtime.next_frame_in(), Some(Duration::from_millis(1580)));

        // Landing exactly on the fade-out boundary waits one immediate frame;
        // crossing it resumes the continuous cadence for the fade itself.
        runtime.advance_animations(Duration::from_millis(1580));
        assert_eq!(runtime.next_frame_in(), Some(Duration::ZERO));
        runtime.advance_animations(Duration::from_millis(1));
        assert_eq!(runtime.next_frame_in(), Some(Duration::from_millis(16)));
    }

    #[test]
    fn reduced_motion_sleeps_until_the_toast_expires() {
        let host = ToastHost::new();
        let handle = host.handle();
        let mut runtime = UiRuntime::new(host);
        runtime.environment_mut().set_animations_enabled(false);
        runtime
            .layout(Constraints::tight(size(400.0, 300.0)).expect("valid constraints"))
            .expect("layout succeeds");
        let _ = handle.show(Toast::new("Reduced").with_duration(Duration::from_millis(1000)));

        // No fade: full alpha until the card is removed, so wait the duration.
        assert_eq!(runtime.next_frame_in(), Some(Duration::from_millis(1000)));
        runtime.advance_animations(Duration::from_millis(1000));
        assert!(handle.is_empty());
        assert_eq!(runtime.next_frame_in(), None);
    }

    #[test]
    fn hovering_a_held_toast_keeps_the_standard_cadence() {
        let (mut runtime, handle) = laid_out(ToastHost::new());
        let _ = handle.show(Toast::new("Hover").with_duration(Duration::from_millis(2000)));
        runtime.advance_animations(Duration::from_millis(140));
        assert_eq!(runtime.next_frame_in(), Some(Duration::from_millis(1580)));

        // Hovering holds the countdown and may resume it on pointer leave, so
        // the host keeps scheduling frames while the pointer rests on a card.
        let body = text_origin(&mut runtime, "Hover");
        let _ = runtime.dispatch_event(&pointer_move(Point::new(body.x + 2.0, body.y + 2.0)));
        assert_eq!(runtime.next_frame_in(), Some(Duration::from_millis(16)));
    }

    #[test]
    fn clicking_the_body_dismisses_and_emits_dismissed() {
        let (mut runtime, handle) = laid_out(ToastHost::new());
        let dismissed = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let _subscription = handle.dismissed().subscribe({
            let dismissed = std::rc::Rc::clone(&dismissed);
            move |id| dismissed.borrow_mut().push(*id)
        });
        let id = handle.show(Toast::new("Click me"));
        let body = text_origin(&mut runtime, "Click me");
        click(&mut runtime, Point::new(body.x + 2.0, body.y + 2.0));
        assert!(handle.is_empty(), "body click closes the toast");
        assert_eq!(*dismissed.borrow(), vec![id]);
    }

    #[test]
    fn clicking_the_action_emits_action_clicked_and_closes() {
        let (mut runtime, handle) = laid_out(ToastHost::new());
        let actions = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let dismissals = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let _action_subscription = handle.action_clicked().subscribe({
            let actions = std::rc::Rc::clone(&actions);
            move |id| actions.borrow_mut().push(*id)
        });
        let _dismiss_subscription = handle.dismissed().subscribe({
            let dismissals = std::rc::Rc::clone(&dismissals);
            move |id| dismissals.borrow_mut().push(*id)
        });
        let id = handle.show(Toast::new("Deleted").with_action("Undo"));
        let action = text_origin(&mut runtime, "Undo");
        click(&mut runtime, Point::new(action.x + 2.0, action.y + 2.0));
        assert!(handle.is_empty(), "action click closes the toast");
        assert_eq!(*actions.borrow(), vec![id]);
        assert!(
            dismissals.borrow().is_empty(),
            "action is not a body dismiss"
        );
    }

    #[test]
    fn clicking_outside_the_cards_leaves_the_queue_alone() {
        let (mut runtime, handle) = laid_out(ToastHost::new());
        let _ = handle.show(Toast::new("Untouched"));
        let _ = text_origin(&mut runtime, "Untouched");
        click(&mut runtime, Point::new(5.0, 5.0));
        assert_eq!(handle.len(), 1);
    }

    #[test]
    fn accessibility_click_dismisses_the_newest_toast() {
        let (mut runtime, handle) = laid_out(ToastHost::new());
        let dismissed = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let _subscription = handle.dismissed().subscribe({
            let dismissed = std::rc::Rc::clone(&dismissed);
            move |id| dismissed.borrow_mut().push(*id)
        });
        let _older = handle.show(Toast::new("Older"));
        let newer = handle.show(Toast::new("Newer"));
        let root = runtime.root();
        assert!(runtime.perform_accessibility_action(root, &AccessibilityAction::Click));
        assert_eq!(handle.len(), 1);
        assert_eq!(*dismissed.borrow(), vec![newer]);
        assert!(!runtime.perform_accessibility_action(root, &AccessibilityAction::Increment));
    }

    #[test]
    fn toasts_slide_in_and_settle_at_rest() {
        let (mut runtime, handle) = laid_out(ToastHost::new());
        let _ = handle.show(Toast::new("Sliding").with_duration(Duration::from_secs(2)));

        // At a quarter of fade-in the card is offset to the right of its rest x.
        runtime.advance_animations(LightTheme.animation_duration() / 4);
        let entering = text_origin(&mut runtime, "Sliding");

        runtime.advance_animations(Duration::from_millis(200));
        let resting = text_origin(&mut runtime, "Sliding");
        assert!(
            entering.x > resting.x,
            "expected entering x ({}) > resting x ({})",
            entering.x,
            resting.x
        );
    }

    #[test]
    fn clicking_the_close_button_dismisses_and_emits_dismissed() {
        let (mut runtime, handle) = laid_out(ToastHost::new());
        let dismissed = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let _subscription = handle.dismissed().subscribe({
            let dismissed = std::rc::Rc::clone(&dismissed);
            move |id| dismissed.borrow_mut().push(*id)
        });
        let id = handle.show(Toast::new("Closable").with_action("Undo"));
        runtime.advance_animations(Duration::from_millis(200));
        // Paint once to populate cached close button geometry.
        let _ = text_origin(&mut runtime, "Closable");
        let close = {
            let mut display_list = DisplayList::new();
            runtime
                .paint(&mut PaintContext::new(&mut display_list))
                .expect("paint succeeds");
            // Card right edge sits at viewport.right() - margin = 400 - 16 = 384;
            // close button sits inside right padding (12) with size 22.
            let text_y = text_origin(&mut runtime, "Closable").y;
            Point::new(384.0 - 12.0 - 11.0, text_y + 4.0)
        };
        click(&mut runtime, close);
        assert!(handle.is_empty(), "close click dismisses the toast");
        assert_eq!(*dismissed.borrow(), vec![id]);
    }

    #[test]
    fn toast_shadow_preserves_the_theme_shadow_opacity() {
        let (mut runtime, handle) = laid_out(ToastHost::new());
        let _ = handle.show(Toast::new("Shadowed"));
        runtime.advance_animations(Duration::from_millis(200));
        runtime.invalidate_paint();
        let mut display_list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");
        let max_shadow_alpha = display_list
            .commands()
            .iter()
            .filter_map(|command| match command {
                DisplayCommand::Shadow { color, .. } => Some(color.alpha),
                _ => None,
            })
            .fold(0.0_f32, f32::max);
        assert!(max_shadow_alpha > 0.0);
        assert!(
            max_shadow_alpha <= LightTheme.shadow().alpha + f32::EPSILON,
            "shadow alpha {max_shadow_alpha} exceeded theme shadow alpha {}",
            LightTheme.shadow().alpha
        );
    }

    #[test]
    fn max_lines_and_max_width_cap_long_multiline_toasts_with_ellipsis() {
        let long = "Line one of a very long notification message that wraps across multiple lines \
                    so that uncapped layout grows taller than two lines and needs truncation.";
        let (mut runtime, handle) =
            laid_out(ToastHost::new().with_max_width(220.0).with_max_lines(2));
        let _ = handle.show(Toast::new(long));
        runtime.advance_animations(Duration::from_millis(200));

        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        let message_layout = list
            .commands()
            .iter()
            .find_map(|command| match command {
                DisplayCommand::DrawText { layout, .. } if layout.text() == long => Some(layout),
                _ => None,
            })
            .expect("toast message painted");
        assert_eq!(message_layout.lines().len(), 2);
        assert!(
            message_layout.size().width() <= 220.0,
            "width {} exceeded max_width 220",
            message_layout.size().width()
        );

        // Per-toast max_lines overrides the host setting.
        let (mut runtime_override, handle_override) =
            laid_out(ToastHost::new().with_max_width(220.0).with_max_lines(3));
        let _ = handle_override.show(Toast::new(long).with_max_lines(1));
        runtime_override.advance_animations(Duration::from_millis(200));
        let mut override_list = DisplayList::new();
        runtime_override
            .paint(&mut PaintContext::new(&mut override_list))
            .expect("paint succeeds");
        let override_layout = override_list
            .commands()
            .iter()
            .find_map(|command| match command {
                DisplayCommand::DrawText { layout, .. } if layout.text() == long => Some(layout),
                _ => None,
            })
            .expect("toast message painted");
        assert_eq!(override_layout.lines().len(), 1);
    }
}
