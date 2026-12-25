//! A file drop area with hover/drag highlighting and no native dialog coupling.

use std::path::PathBuf;

use drawen_core::{Constraints, InputEvent, Key, NamedKey, Point, PointerButton, Rect, Size};
use drawen_render::{PaintContext, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityAction, AccessibilityActions, AccessibilityRole,
    AccessibilityState, DssStyle, EventContext, EventPhase, EventStatus, LayoutContext,
    LayoutResult, Property, PropertyRegistration, Signal, StyleTarget, UiEnvironment, Widget,
};

use crate::icon::{IconName, paint_glyph};

const DEFAULT_WIDTH: f32 = 340.0;
const DEFAULT_HEIGHT: f32 = 156.0;
const ICON_BADGE_SIZE: f32 = 40.0;
const ICON_SIZE: f32 = 20.0;
const DASH_LEN: f32 = 8.0;
const DASH_GAP: f32 = 6.0;

/// A convenience alias for [`DropZone`].
pub type FileDropArea = DropZone;

/// A drop target area for files without coupling to any platform file dialog.
///
/// Clicking the zone (or pressing `Enter`/`Space` while focused) emits
/// [`Self::browse_requested`] so the application can open a native picker.
/// When the platform reports dragged or dropped files, drive
/// [`Self::dragging`] / [`Self::set_dragging`] and call [`Self::drop_files`] to
/// validate against [`Self::with_accept`] and emit [`Self::files_dropped`].
pub struct DropZone {
    title: String,
    subtitle: String,
    accept: Vec<String>,
    dragging: Property<bool>,
    enabled: Property<bool>,
    browse_requested: Signal<()>,
    files_dropped: Signal<Vec<PathBuf>>,
    hovered: bool,
    focused: bool,
    size: Size,
    label: Option<String>,
}

impl DropZone {
    /// Creates a [`DropZone`] with default prompt copy.
    #[must_use]
    pub fn new() -> Self {
        Self {
            title: "Drop files here".to_string(),
            subtitle: "or click to browse".to_string(),
            accept: Vec::new(),
            dragging: Property::new(false),
            enabled: Property::new(true),
            browse_requested: Signal::new(),
            files_dropped: Signal::new(),
            hovered: false,
            focused: false,
            size: Size::ZERO,
            label: None,
        }
    }

    /// Sets the primary heading text.
    #[must_use]
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    /// Sets the secondary hint text.
    #[must_use]
    pub fn with_subtitle(mut self, subtitle: impl Into<String>) -> Self {
        self.subtitle = subtitle.into();
        self
    }

    /// Restricts accepted file extensions (case-insensitive, with or without leading dot).
    #[must_use]
    pub fn with_accept<I, S>(mut self, extensions: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.accept = extensions
            .into_iter()
            .map(|ext| ext.into().trim_start_matches('.').to_ascii_lowercase())
            .filter(|ext| !ext.is_empty())
            .collect();
        self
    }

    /// Sets whether an external drag is currently hovering this zone.
    #[must_use]
    pub fn with_dragging(self, dragging: bool) -> Self {
        self.dragging.set(dragging);
        self
    }

    /// Updates the external drag highlight state.
    pub fn set_dragging(&mut self, dragging: bool) {
        self.dragging.set(dragging);
    }

    /// Returns the shared drag-highlight property.
    pub fn dragging(&self) -> Property<bool> {
        self.dragging.clone()
    }

    /// Enables or disables interaction.
    #[must_use]
    pub fn with_enabled(self, enabled: bool) -> Self {
        self.enabled.set(enabled);
        self
    }

    /// Updates whether the zone accepts clicks and drops.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled.set(enabled);
    }

    /// Returns the shared enabled property.
    pub fn enabled(&self) -> Property<bool> {
        self.enabled.clone()
    }

    /// Sets an accessible label.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns a signal emitted when the user asks to browse for files.
    #[must_use]
    pub fn browse_requested(&self) -> Signal<()> {
        self.browse_requested.clone()
    }

    /// Returns a signal emitted with accepted paths delivered by [`Self::drop_files`].
    #[must_use]
    pub fn files_dropped(&self) -> Signal<Vec<PathBuf>> {
        self.files_dropped.clone()
    }

    /// Delivers dropped file paths from the platform window layer.
    ///
    /// Clears the drag highlight, filters paths against [`Self::with_accept`]
    /// (when configured), and emits [`Self::files_dropped`] if at least one
    /// path is accepted. Returns the accepted paths.
    pub fn drop_files(&mut self, paths: Vec<PathBuf>) -> Vec<PathBuf> {
        self.dragging.set(false);
        if !self.enabled.get() {
            return Vec::new();
        }
        let accepted: Vec<PathBuf> = if self.accept.is_empty() {
            paths
        } else {
            paths
                .into_iter()
                .filter(|path| {
                    path.extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| self.accept.iter().any(|a| a.eq_ignore_ascii_case(ext)))
                })
                .collect()
        };
        if !accepted.is_empty() {
            self.files_dropped.emit(&accepted);
        }
        accepted
    }
}

impl Default for DropZone {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for DropZone {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.paint(&self.dragging);
        properties.paint(&self.enabled);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("drop-zone")
    }

    fn layout(
        &mut self,
        _context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width().min(DEFAULT_WIDTH)
        } else {
            DEFAULT_WIDTH
        };
        let height = if max.height().is_finite() {
            max.height().min(DEFAULT_HEIGHT)
        } else {
            DEFAULT_HEIGHT
        };
        self.size = constraints.constrain(size(width, height));
        LayoutResult::new(self.size)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.paint_styled(context, environment, bounds, &DssStyle::default());
    }

    #[allow(clippy::too_many_lines)]
    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        let theme = environment.theme();
        let enabled = self.enabled.get();
        let dragging = enabled && self.dragging.get();
        let active = enabled && (dragging || self.hovered);
        let accent = style.accent_or(theme.accent());
        let foreground = if enabled {
            style.foreground_or(theme.foreground())
        } else {
            theme.disabled_foreground()
        };
        let radius = style.corner_radius_or(theme.corner_radius_lg());

        let bg = if dragging {
            theme.surface().mix_linear(accent, 0.10)
        } else if active {
            theme.surface().mix_linear(accent, 0.04)
        } else {
            theme.surface()
        };
        let border = if dragging {
            accent
        } else if self.focused || self.hovered {
            theme.border().mix_linear(accent, 0.45)
        } else {
            theme.border()
        };
        if !crate::glass::try_paint_glass_panel(context, bounds, radius, bg, theme) {
            context.fill_rounded_rect(bounds, radius, bg);
        }
        paint_dashed_border(context, bounds, border, if dragging { 2.0 } else { 1.4 });

        let cx = bounds.origin.x + bounds.size.width() / 2.0;
        let cy = bounds.origin.y + bounds.size.height() / 2.0;
        let has_accept = !self.accept.is_empty();
        let badge_y = cy - if has_accept { 44.0 } else { 36.0 };
        let badge_rect = Rect::new(
            Point::new(cx - ICON_BADGE_SIZE / 2.0, badge_y),
            size(ICON_BADGE_SIZE, ICON_BADGE_SIZE),
        );
        let badge_color = if active {
            accent
        } else {
            theme.muted_foreground()
        };
        context.fill_rounded_rect(
            badge_rect,
            ICON_BADGE_SIZE / 2.0,
            badge_color.with_alpha(if dragging { 0.20 } else { 0.12 }),
        );
        let inset = (ICON_BADGE_SIZE - ICON_SIZE) / 2.0;
        paint_glyph(
            context,
            IconName::ArrowUp,
            Rect::new(
                Point::new(badge_rect.origin.x + inset, badge_rect.origin.y + inset),
                size(ICON_SIZE, ICON_SIZE),
            ),
            1.8,
            badge_color,
        );

        let shaper = environment.text_shaper();
        let font = environment.font_for(style);
        let title_layout = shaper.layout(
            &self.title,
            &TextStyle::new_with_font(font.clone(), foreground),
            None,
        );
        let title_y = badge_rect.bottom() + 10.0;
        context.draw_text(
            title_layout.clone(),
            Point::new(cx - title_layout.size().width() / 2.0, title_y),
        );

        let mut small_font = font;
        small_font.set_size(drawen_render::FontSize::Pixels(theme.font_size_sm()));
        let sub_layout = shaper.layout(
            &self.subtitle,
            &TextStyle::new_with_font(small_font.clone(), theme.muted_foreground()),
            None,
        );
        let sub_y = title_y + title_layout.size().height() + 4.0;
        context.draw_text(
            sub_layout.clone(),
            Point::new(cx - sub_layout.size().width() / 2.0, sub_y),
        );

        if has_accept {
            let hint = self
                .accept
                .iter()
                .map(|ext| format!(".{ext}"))
                .collect::<Vec<_>>()
                .join("  ");
            let hint_layout = shaper.layout(
                &hint,
                &TextStyle::new_with_font(small_font, theme.muted_foreground().with_alpha(0.8)),
                None,
            );
            context.draw_text(
                hint_layout.clone(),
                Point::new(
                    cx - hint_layout.size().width() / 2.0,
                    sub_y + sub_layout.size().height() + 4.0,
                ),
            );
        }
    }

    fn handle_event(&mut self, context: &mut EventContext<'_>, event: &InputEvent) -> EventStatus {
        if context.phase() != EventPhase::Target {
            return EventStatus::Ignored;
        }
        if !self.enabled.get() {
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
                self.browse_requested.emit(&());
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::KeyDown(key)
                if matches!(key.key, Key::Named(NamedKey::Enter | NamedKey::Space)) =>
            {
                self.browse_requested.emit(&());
                EventStatus::Handled
            }
            InputEvent::FocusChanged(focus) => {
                self.focused = focus.focused == Some(context.current_target());
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::HoveredFile(_) => {
                self.dragging.set(true);
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::HoveredFileCancelled => {
                self.dragging.set(false);
                context.request_redraw();
                EventStatus::Handled
            }
            InputEvent::DroppedFile(path) => {
                let _ = self.drop_files(vec![path.clone()]);
                context.request_redraw();
                EventStatus::Handled
            }
            _ => EventStatus::Ignored,
        }
    }

    fn accepts_focus(&self) -> bool {
        self.enabled.get()
    }

    fn accessibility(&self) -> Accessibility {
        let mut states = AccessibilityState::FOCUSABLE;
        if !self.enabled.get() {
            states |= AccessibilityState::DISABLED;
        }
        let accessibility = Accessibility::new(AccessibilityRole::Button)
            .with_value(self.subtitle.clone())
            .with_actions(AccessibilityActions::CLICK)
            .with_states(states);
        match &self.label {
            Some(label) => accessibility.with_label(label.clone()),
            None => accessibility.with_label(self.title.clone()),
        }
    }

    fn accessibility_action(&mut self, action: &AccessibilityAction) -> bool {
        if self.enabled.get() && matches!(action, AccessibilityAction::Click) {
            self.browse_requested.emit(&());
            true
        } else {
            false
        }
    }
}

fn paint_dashed_border(
    context: &mut PaintContext<'_>,
    bounds: Rect,
    color: drawen_core::Color,
    thickness: f32,
) {
    let inset = thickness;
    let left = bounds.origin.x + inset;
    let right = bounds.right() - inset;
    let top = bounds.origin.y + inset;
    let bottom = bounds.bottom() - inset;
    let stride = DASH_LEN + DASH_GAP;
    let mut x = left + 10.0;
    while x < right - 10.0 {
        let len = DASH_LEN.min(right - 10.0 - x);
        context.fill_rounded_rect(
            Rect::new(Point::new(x, top), size(len, thickness)),
            thickness / 2.0,
            color,
        );
        context.fill_rounded_rect(
            Rect::new(Point::new(x, bottom - thickness), size(len, thickness)),
            thickness / 2.0,
            color,
        );
        x += stride;
    }
    let mut y = top + 10.0;
    while y < bottom - 10.0 {
        let len = DASH_LEN.min(bottom - 10.0 - y);
        context.fill_rounded_rect(
            Rect::new(Point::new(left, y), size(thickness, len)),
            thickness / 2.0,
            color,
        );
        context.fill_rounded_rect(
            Rect::new(Point::new(right - thickness, y), size(thickness, len)),
            thickness / 2.0,
            color,
        );
        y += stride;
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0)).expect("drop zone sizes are non-negative and finite")
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use drawen_core::{Modifiers, PointerButtons, PointerEvent, PointerId};
    use drawen_ui::UiRuntime;

    use super::*;

    #[test]
    fn clicking_emits_browse_requested() {
        let zone = DropZone::new();
        let clicks = Rc::new(RefCell::new(0_usize));
        let _sub = zone.browse_requested().subscribe({
            let clicks = Rc::clone(&clicks);
            move |()| *clicks.borrow_mut() += 1
        });
        let mut runtime = UiRuntime::new(zone);
        runtime
            .layout(Constraints::loose(size(400.0, 200.0)))
            .expect("layout succeeds");
        let down = InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(80.0, 60.0),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        });
        assert_eq!(runtime.dispatch_event(&down), EventStatus::Handled);
        assert_eq!(*clicks.borrow(), 1);
    }

    #[test]
    fn drop_files_filters_by_extension_and_clears_dragging() {
        let mut zone = DropZone::new()
            .with_accept(["png", ".JPG"])
            .with_dragging(true);
        let dropped = Rc::new(RefCell::new(Vec::new()));
        let _sub = zone.files_dropped().subscribe({
            let dropped = Rc::clone(&dropped);
            move |paths| *dropped.borrow_mut() = paths.clone()
        });
        let accepted = zone.drop_files(vec![
            PathBuf::from("photo.png"),
            PathBuf::from("notes.txt"),
            PathBuf::from("cover.jpg"),
        ]);
        assert!(!zone.dragging().get());
        assert_eq!(
            accepted,
            vec![PathBuf::from("photo.png"), PathBuf::from("cover.jpg")]
        );
        assert_eq!(*dropped.borrow(), accepted);
    }

    #[test]
    fn file_drag_events_drive_dragging_and_drop_files() {
        let zone = DropZone::new().with_accept(["png"]);
        let dragging = zone.dragging();
        let dropped = Rc::new(RefCell::new(Vec::new()));
        let _sub = zone.files_dropped().subscribe({
            let dropped = Rc::clone(&dropped);
            move |paths| *dropped.borrow_mut() = paths.clone()
        });
        let mut runtime = UiRuntime::new(zone);
        runtime
            .layout(Constraints::loose(size(400.0, 200.0)))
            .expect("layout succeeds");
        let down = InputEvent::PointerDown(PointerEvent {
            pointer_id: PointerId(1),
            position: Point::new(80.0, 60.0),
            button: Some(PointerButton::Primary),
            buttons: PointerButtons::PRIMARY,
            modifiers: Modifiers::NONE,
            ..Default::default()
        });
        assert_eq!(runtime.dispatch_event(&down), EventStatus::Handled);

        assert_eq!(
            runtime.dispatch_event(&InputEvent::HoveredFile(PathBuf::from("photo.png"))),
            EventStatus::Handled
        );
        assert!(dragging.get());

        assert_eq!(
            runtime.dispatch_event(&InputEvent::HoveredFileCancelled),
            EventStatus::Handled
        );
        assert!(!dragging.get());

        assert_eq!(
            runtime.dispatch_event(&InputEvent::HoveredFile(PathBuf::from("photo.png"))),
            EventStatus::Handled
        );
        assert!(dragging.get());

        assert_eq!(
            runtime.dispatch_event(&InputEvent::DroppedFile(PathBuf::from("photo.png"))),
            EventStatus::Handled
        );
        assert!(!dragging.get());
        assert_eq!(*dropped.borrow(), vec![PathBuf::from("photo.png")]);
    }
}
