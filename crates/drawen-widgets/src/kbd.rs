//! Compact keyboard shortcut badge driven by theme tokens.

use drawen_core::{Constraints, Point, Rect, Size};
use drawen_render::{PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityRole, DssStyle, LayoutContext, LayoutResult, StyleTarget,
    UiEnvironment, Widget,
};

const CAP_PAD_H: f32 = 6.0;
const CAP_PAD_V: f32 = 2.0;
const MIN_CAP_WIDTH: f32 = 20.0;
const PLUS_GAP: f32 = 3.0;
const BOTTOM_LIP: f32 = 1.0;

/// A convenience alias for [`Kbd`].
pub type ShortcutBadge = Kbd;

/// A compact, non-interactive badge that renders a keyboard shortcut such as
/// `Ctrl + K` as themed keycaps.
///
/// Useful inside menus, `CommandPalette` rows, tooltips, and documentation.
pub struct Kbd {
    keys: Vec<String>,
    separator: String,
    cap_layouts: Vec<TextLayout>,
    sep_layout: Option<TextLayout>,
    size: Size,
}

impl Kbd {
    /// Creates a badge by splitting `shortcut` on `+` (for example `"Ctrl+Shift+K"`).
    ///
    /// Whitespace around each key is trimmed; an empty string yields an empty badge.
    #[must_use]
    pub fn new(shortcut: impl AsRef<str>) -> Self {
        let keys = shortcut
            .as_ref()
            .split('+')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(str::to_string)
            .collect();
        Self::from_keys(keys)
    }

    /// Creates a badge from explicit key labels such as `["Ctrl", "K"]`.
    #[must_use]
    pub fn keys<I, S>(keys: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let keys = keys
            .into_iter()
            .map(Into::into)
            .filter(|part| !part.is_empty())
            .collect();
        Self::from_keys(keys)
    }

    /// Creates a badge from a recorded [`crate::Keybind`].
    #[must_use]
    pub fn from_keybind(keybind: &crate::Keybind) -> Self {
        Self::new(keybind.label())
    }

    fn from_keys(keys: Vec<String>) -> Self {
        Self {
            keys,
            separator: "+".to_string(),
            cap_layouts: Vec::new(),
            sep_layout: None,
            size: Size::ZERO,
        }
    }

    /// Sets the separator drawn between keycaps (`"+"` by default).
    #[must_use]
    pub fn with_separator(mut self, separator: impl Into<String>) -> Self {
        self.separator = separator.into();
        self
    }

    /// Replaces the displayed key labels. Call `UiRuntime::invalidate_layout`
    /// after mutating a mounted widget.
    pub fn set_keys<I, S>(&mut self, keys: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.keys = keys
            .into_iter()
            .map(Into::into)
            .filter(|part| !part.is_empty())
            .collect();
    }

    /// Returns the displayed key labels in order.
    #[must_use]
    pub fn key_labels(&self) -> &[String] {
        &self.keys
    }

    /// Formats the full shortcut label joined by `separator`.
    #[must_use]
    pub fn label(&self) -> String {
        if self.separator.is_empty() {
            self.keys.join(" ")
        } else {
            self.keys.join(&format!(" {} ", self.separator))
        }
    }
}

impl Default for Kbd {
    fn default() -> Self {
        Self::from_keys(Vec::new())
    }
}

impl Widget for Kbd {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("kbd")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        if self.keys.is_empty() {
            self.cap_layouts.clear();
            self.sep_layout = None;
            self.size = constraints.constrain(Size::ZERO);
            return LayoutResult::new(self.size);
        }
        let style = context.style();
        let environment = context.environment();
        let theme = environment.theme();
        let mut font = environment.font_for(&style);
        font.set_size(drawen_render::FontSize::Pixels(theme.font_size_sm()));
        let key_style =
            TextStyle::new_with_font(font.clone(), style.foreground_or(theme.foreground()));
        let sep_style = TextStyle::new_with_font(font, theme.muted_foreground());
        let shaper = environment.text_shaper();

        self.cap_layouts = self
            .keys
            .iter()
            .map(|key| shaper.layout(key, &key_style, None))
            .collect();
        self.sep_layout = (!self.separator.is_empty() && self.keys.len() > 1)
            .then(|| shaper.layout(&self.separator, &sep_style, None));

        let sep_w = self
            .sep_layout
            .as_ref()
            .map_or(0.0, |layout| layout.size().width() + 2.0 * PLUS_GAP);
        let mut total_width = 0.0_f32;
        let mut max_height = 0.0_f32;
        for (index, layout) in self.cap_layouts.iter().enumerate() {
            if index > 0 {
                total_width += if self.sep_layout.is_some() {
                    sep_w
                } else {
                    PLUS_GAP
                };
            }
            let cap_w = (layout.size().width() + 2.0 * CAP_PAD_H).max(MIN_CAP_WIDTH);
            let cap_h = layout.size().height() + 2.0 * CAP_PAD_V + BOTTOM_LIP;
            total_width += cap_w;
            max_height = max_height.max(cap_h);
        }
        self.size = constraints.constrain(size(total_width, max_height));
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
        if self.cap_layouts.is_empty() {
            return;
        }
        let theme = environment.theme();
        let radius = style.corner_radius_or(theme.corner_radius_sm());
        let cap_bg = style
            .background
            .unwrap_or_else(|| theme.control_background());
        let border = theme.border();
        let lip_color = theme.border().mix_linear(theme.foreground(), 0.08);
        let fg = style.foreground_or(theme.foreground());
        let sep_fg = theme.muted_foreground();

        let mut x = bounds.origin.x;
        let h = bounds.size.height();
        for (index, layout) in self.cap_layouts.iter().enumerate() {
            if index > 0 {
                if let Some(sep) = &self.sep_layout {
                    let sep_x = x + PLUS_GAP;
                    let sep_y = bounds.origin.y + (h - sep.size().height()) / 2.0;
                    context.draw_text(sep.clone().with_color(sep_fg), Point::new(sep_x, sep_y));
                    x += sep.size().width() + 2.0 * PLUS_GAP;
                } else {
                    x += PLUS_GAP;
                }
            }
            let cap_w = (layout.size().width() + 2.0 * CAP_PAD_H).max(MIN_CAP_WIDTH);
            let cap_h = (layout.size().height() + 2.0 * CAP_PAD_V).min((h - BOTTOM_LIP).max(0.0));
            let cap_y = bounds.origin.y + (h - cap_h - BOTTOM_LIP) / 2.0;
            let lip_rect = Rect::new(Point::new(x, cap_y + BOTTOM_LIP), size(cap_w, cap_h));
            let cap_rect = Rect::new(Point::new(x, cap_y), size(cap_w, cap_h));
            context.fill_rounded_rect(
                lip_rect,
                crate::glass::glass_corners(radius, theme),
                lip_color,
            );
            if !crate::glass::try_paint_glass_control(context, cap_rect, radius, cap_bg, theme) {
                context.fill_rounded_rect(cap_rect, radius, cap_bg);
            }
            context.stroke_rounded_rect(
                cap_rect,
                crate::glass::glass_corners(radius, theme),
                1.0,
                border,
            );

            let tx = x + (cap_w - layout.size().width()) / 2.0;
            let ty = cap_y + (cap_h - layout.size().height()) / 2.0;
            context.draw_text(layout.clone().with_color(fg), Point::new(tx, ty));
            x += cap_w;
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }

    fn accessibility(&self) -> Accessibility {
        Accessibility::new(AccessibilityRole::Label).with_label(self.label())
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0)).expect("kbd sizes are non-negative and finite")
}

#[cfg(test)]
mod tests {
    use drawen_render::{DisplayCommand, DisplayList};
    use drawen_ui::UiRuntime;

    use super::*;

    #[test]
    fn parses_shortcut_string_and_paints_each_cap() {
        let kbd = Kbd::new("Ctrl + Shift + K");
        assert_eq!(kbd.key_labels(), &["Ctrl", "Shift", "K"]);
        let mut runtime = UiRuntime::new(kbd);
        runtime
            .layout(Constraints::loose(size(300.0, 60.0)))
            .expect("layout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint succeeds");
        let texts: Vec<_> = list
            .commands()
            .iter()
            .filter_map(|cmd| match cmd {
                DisplayCommand::DrawText { layout, .. } => Some(layout.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(texts.contains(&"Ctrl".to_string()));
        assert!(texts.contains(&"Shift".to_string()));
        assert!(texts.contains(&"K".to_string()));
        assert!(texts.contains(&"+".to_string()));
    }

    #[test]
    fn empty_shortcut_measures_zero() {
        let mut runtime = UiRuntime::new(Kbd::new(""));
        runtime
            .layout(Constraints::loose(size(200.0, 40.0)))
            .expect("layout succeeds");
        assert_eq!(runtime.bounds(runtime.root()).unwrap().size, Size::ZERO);
    }
}
