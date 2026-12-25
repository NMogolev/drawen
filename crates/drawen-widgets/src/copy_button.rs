//! A copy-to-clipboard button with timed confirmation feedback driven by
//! `Widget::advance_animation` (no timers or threads).

use std::time::Duration;

use drawen_core::{
    Color, Constraints, InputEvent, Key, NamedKey, Point, PointerButton, Rect, Size,
};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, DssStyle, EventContext, EventPhase, EventStatus, LayoutContext,
    LayoutResult, Property, PropertyRegistration, Signal, StyleTarget, UiEnvironment, Widget,
};

use crate::icon::{IconName, paint_glyph};

const DEFAULT_FEEDBACK: Duration = Duration::from_millis(1600);
const ICON_SIZE: f32 = 14.0;
const ICON_GAP: f32 = 6.0;
const PAD_H: f32 = 10.0;
const PAD_V: f32 = 6.0;

/// A button that writes its text to the clipboard and briefly switches its icon
/// and label to a confirmation state.
///
/// The confirmation timeout runs strictly through [`Widget::advance_animation`]
/// and [`Widget::next_animation_change_in`]: while confirming, the runtime
/// sleeps for the entire remaining duration instead of running a continuous
/// frame loop, and schedules zero frames once idle.
pub struct CopyButton {
    text: Property<String>,
    label: String,
    copied_label: String,
    feedback_duration: Duration,
    remaining: Duration,
    hovered: bool,
    pressed: bool,
    focused: bool,
    copied: Signal<String>,
    label_layout: Option<TextLayout>,
    copied_layout: Option<TextLayout>,
    size: Size,
}

impl CopyButton {
    /// Creates a copy button that writes `text` to the clipboard when clicked.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: Property::new(text.into()),
            label: "Copy".to_string(),
            copied_label: "Copied".to_string(),
            feedback_duration: DEFAULT_FEEDBACK,
            remaining: Duration::ZERO,
            hovered: false,
            pressed: false,
            focused: false,
            copied: Signal::new(),
            label_layout: None,
            copied_layout: None,
            size: Size::ZERO,
        }
    }

    /// Sets the idle button label (`"Copy"` by default).
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// Sets the temporary confirmation label (`"Copied"` by default).
    #[must_use]
    pub fn with_copied_label(mut self, label: impl Into<String>) -> Self {
        self.copied_label = label.into();
        self
    }

    /// Sets how long the confirmation state stays visible.
    #[must_use]
    pub const fn with_feedback_duration(mut self, duration: Duration) -> Self {
        self.feedback_duration = duration;
        self
    }

    /// Returns the shared text property copied on click.
    pub fn text(&self) -> Property<String> {
        self.text.clone()
    }

    /// Replaces the text to copy.
    pub fn set_text(&mut self, text: impl Into<String>) {
        self.text.set(text.into());
    }

    /// Returns whether the confirmation state is currently active.
    #[must_use]
    pub fn is_copied(&self) -> bool {
        !self.remaining.is_zero()
    }

    /// Returns a signal emitted with the copied text when the user triggers a copy.
    #[must_use]
    pub fn copied(&self) -> Signal<String> {
        self.copied.clone()
    }

    fn trigger_copy(&mut self, context: &mut EventContext<'_>) {
        let value = self.text.get();
        context.write_clipboard(&value);
        self.remaining = self.feedback_duration;
        self.copied.emit(&value);
        context.request_redraw();
    }
}

impl Widget for CopyButton {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.paint(&self.text);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("copy-button")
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
        let text_style = TextStyle::new_with_font(font, style.foreground_or(theme.foreground()));
        let shaper = environment.text_shaper();

        let idle = shaper.layout(&self.label, &text_style, None);
        let done = shaper.layout(&self.copied_label, &text_style, None);
        let text_w = idle.size().width().max(done.size().width());
        let text_h = idle.size().height().max(done.size().height());
        let has_text = !self.label.is_empty() || !self.copied_label.is_empty();
        let gap = if has_text { ICON_GAP } else { 0.0 };
        let width = 2.0 * PAD_H + ICON_SIZE + gap + text_w;
        let height = 2.0 * PAD_V + text_h.max(ICON_SIZE);

        self.label_layout = Some(idle);
        self.copied_layout = Some(done);
        self.size = constraints.constrain(size(width, height));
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
        let copied = self.is_copied();
        let accent = style.accent_or(theme.accent());
        let radius = style.corner_radius_or(theme.corner_radius());
        let tone = if copied {
            theme.success()
        } else {
            style.foreground_or(theme.foreground())
        };
        let bg = if self.pressed {
            theme.control_pressed_background()
        } else if copied {
            theme.control_background().mix_linear(theme.success(), 0.12)
        } else if self.hovered {
            theme.control_hover_background()
        } else {
            style
                .background
                .unwrap_or_else(|| theme.control_background())
        };
        let border = if copied {
            theme.success().with_alpha(0.55)
        } else if self.focused {
            accent
        } else {
            theme.border()
        };
        if !crate::glass::try_paint_glass_control(context, bounds, radius, bg, theme) {
            context.fill_rounded_rect(bounds, radius, bg);
        }
        context.stroke_rounded_rect(
            bounds,
            crate::glass::glass_corners(radius, theme),
            if self.focused { 1.5 } else { 1.0 },
            border,
        );

        let icon_rect = Rect::new(
            Point::new(
                bounds.origin.x + PAD_H,
                bounds.origin.y + (bounds.size.height() - ICON_SIZE) / 2.0,
            ),
            size(ICON_SIZE, ICON_SIZE),
        );
        if copied {
            paint_glyph(context, IconName::Check, icon_rect, 1.7, tone);
        } else {
            paint_copy_glyph(context, icon_rect, tone);
        }

        let active_layout = if copied {
            self.copied_layout.as_ref()
        } else {
            self.label_layout.as_ref()
        };
        if let Some(layout) = active_layout
            && !layout.text().is_empty()
        {
            context.draw_text(
                layout.clone().with_color(tone),
                Point::new(
                    icon_rect.right() + ICON_GAP,
                    bounds.origin.y + (bounds.size.height() - layout.size().height()) / 2.0,
                ),
            );
        }
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        match event {
            InputEvent::PointerEnter(_) => {
                self.hovered = true;
                context.request_redraw();
                EventStatus::Ignored
            }
            InputEvent::PointerLeave(_) => {
                self.hovered = false;
                context.request_redraw();
                EventStatus::Ignored
            }
            InputEvent::PointerDown(pointer) if pointer.button == Some(PointerButton::Primary) => {
                context.request_focus();
                self.pressed = true;
                context.capture_pointer(pointer.pointer_id);
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::PointerUp(pointer) if pointer.button == Some(PointerButton::Primary) => {
                let was_pressed = self.pressed;
                self.pressed = false;
                context.release_pointer(pointer.pointer_id);
                if was_pressed {
                    self.trigger_copy(context);
                } else {
                    context.request_redraw();
                }
                EventStatus::Handled
            }
            InputEvent::PointerCancel(pointer) => {
                if self.pressed {
                    self.pressed = false;
                    context.release_pointer(pointer.pointer_id);
                    context.request_redraw();
                    return EventStatus::Handled;
                }
                EventStatus::Ignored
            }
            InputEvent::KeyDown(key)
                if matches!(key.key, Key::Named(NamedKey::Enter | NamedKey::Space)) =>
            {
                self.trigger_copy(context);
                EventStatus::Handled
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
        if self.remaining.is_zero() {
            return false;
        }
        if settle {
            self.remaining = Duration::ZERO;
            return true;
        }
        let next = self.remaining.saturating_sub(delta);
        let expired = next.is_zero();
        self.remaining = next;
        expired
    }

    fn is_animating(&self) -> bool {
        !self.remaining.is_zero()
    }

    fn next_animation_change_in(&self) -> Option<Duration> {
        (!self.remaining.is_zero()).then_some(self.remaining)
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn accessibility(&self) -> Accessibility {
        let label = if self.is_copied() {
            self.copied_label.clone()
        } else {
            self.label.clone()
        };
        Accessibility::new(AccessibilityRole::Button)
            .with_label(label)
            .with_actions(AccessibilityActions::CLICK)
            .with_states(AccessibilityState::FOCUSABLE)
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        if !matches!(action, AccessibilityAction::Click) {
            return false;
        }
        self.remaining = self.feedback_duration;
        self.copied.emit(&self.text.get());
        true
    }
}

/// Paints two overlapping document outlines representing copy-to-clipboard.
fn paint_copy_glyph(context: &mut PaintContext<'_>, bounds: Rect, color: Color) {
    let w = bounds.size.width() * 0.64;
    let h = bounds.size.height() * 0.72;
    let back = Rect::new(
        Point::new(bounds.origin.x + 1.0, bounds.origin.y + 0.5),
        size(w, h),
    );
    let front = Rect::new(
        Point::new(bounds.right() - w - 1.0, bounds.bottom() - h - 0.5),
        size(w, h),
    );
    context.stroke_rounded_rect(back, 2.0, 1.3, color.with_alpha(0.75));
    context.stroke_rounded_rect(front, 2.0, 1.3, color);
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0))
        .expect("copy button sizes are non-negative and finite")
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use drawen_core::{Clipboard, Modifiers, PointerButtons, PointerEvent, PointerId};
    use drawen_ui::UiRuntime;

    use super::*;

    #[derive(Clone, Default)]
    struct SharedClipboard(Rc<RefCell<String>>);

    impl Clipboard for SharedClipboard {
        fn read_text(&mut self) -> Option<String> {
            let text = self.0.borrow();
            (!text.is_empty()).then(|| text.clone())
        }

        fn write_text(&mut self, text: &str) {
            text.clone_into(&mut self.0.borrow_mut());
        }
    }

    #[test]
    fn clicking_copies_text_sleeps_for_feedback_and_reverts() {
        let button = CopyButton::new("hello").with_feedback_duration(Duration::from_millis(800));
        let copied = Rc::new(RefCell::new(Vec::new()));
        let _sub = button.copied().subscribe({
            let copied = Rc::clone(&copied);
            move |text| copied.borrow_mut().push(text.clone())
        });
        let mut runtime = UiRuntime::new(button);
        let mut clipboard = SharedClipboard::default();
        runtime.set_clipboard(clipboard.clone());
        runtime
            .layout(Constraints::loose(size(200.0, 60.0)))
            .expect("layout succeeds");
        runtime
            .focus_widget(runtime.root())
            .expect("copy button accepts focus");
        runtime.settle_animations();

        assert!(runtime.next_frame_in().is_none());
        let down = InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(16.0, 12.0),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            pointer_type: drawen_core::PointerType::Mouse,
            pressure: 0.0,
            click_count: 1,
        });
        let up = InputEvent::PointerUp(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(16.0, 12.0),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::NONE,
            modifiers: Modifiers::NONE,
            pointer_type: drawen_core::PointerType::Mouse,
            pressure: 0.0,
            click_count: 1,
        });
        assert_eq!(runtime.dispatch_event(&down), EventStatus::Handled);
        assert_eq!(runtime.dispatch_event(&up), EventStatus::Handled);

        assert_eq!(clipboard.read_text().as_deref(), Some("hello"));
        assert_eq!(*copied.borrow(), vec!["hello".to_string()]);
        assert!(
            runtime
                .widget_as::<CopyButton>(runtime.root())
                .unwrap()
                .is_copied()
        );
        assert_eq!(runtime.next_frame_in(), Some(Duration::from_millis(800)));

        runtime.advance_animations(Duration::from_millis(800));
        assert!(
            !runtime
                .widget_as::<CopyButton>(runtime.root())
                .unwrap()
                .is_copied()
        );
        assert!(runtime.next_frame_in().is_none());
    }
}
