use drawen_core::{Color, Constraints, Insets, Point, Rect, Size};
use drawen_render::{FontWeight, PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityRole, ChildLayout, DssStyle, LayoutContext, LayoutResult,
    StyleTarget, Theme, UiEnvironment, Widget,
};

const DEFAULT_PADDING: Insets = Insets::all(24.0);
const DEFAULT_ICON_SIZE: f32 = 48.0;
const ICON_STROKE: f32 = 2.0;

/// Which status glyph and default tone a state surface paints.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StatusKind {
    Empty,
    Error,
}

impl StatusKind {
    fn icon_color(self, theme: &dyn Theme) -> Color {
        match self {
            Self::Empty => theme.muted_foreground(),
            Self::Error => theme.danger(),
        }
    }
}

/// Shared state and geometry for the centered status surfaces.
struct StatusContent {
    title: Option<String>,
    message: Option<String>,
    padding: Insets,
    icon_size: f32,
    icon_color: Option<Color>,
    title_layout: Option<TextLayout>,
    message_layout: Option<TextLayout>,
    content_width: f32,
    content_height: f32,
}

impl StatusContent {
    fn new() -> Self {
        Self {
            title: None,
            message: None,
            padding: DEFAULT_PADDING,
            icon_size: DEFAULT_ICON_SIZE,
            icon_color: None,
            title_layout: None,
            message_layout: None,
            content_width: 0.0,
            content_height: 0.0,
        }
    }

    #[allow(clippy::cast_precision_loss)]
    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        let environment = context.environment();
        let theme = environment.theme();
        let padding = style.padding_or(self.padding);
        let gap = theme.spacing();
        let max = constraints.max();
        let inner_width = if max.width().is_finite() {
            (max.width() - padding.horizontal()).max(0.0)
        } else {
            f32::INFINITY
        };
        let wrap_width = max.width().is_finite().then_some(inner_width);

        let base_font = environment.font_for(&style);
        let title_color = style.foreground_or(theme.foreground());
        let message_color = theme.muted_foreground();
        self.title_layout = self
            .title
            .as_deref()
            .filter(|title| !title.is_empty())
            .map(|title| {
                let mut font = base_font.clone();
                font.set_weight(FontWeight::BOLD);
                environment.text_shaper().layout(
                    title,
                    &TextStyle::new_with_font(font, title_color),
                    wrap_width,
                )
            });
        self.message_layout = self
            .message
            .as_deref()
            .filter(|message| !message.is_empty())
            .map(|message| {
                environment.text_shaper().layout(
                    message,
                    &TextStyle::new_with_font(base_font.clone(), message_color),
                    wrap_width,
                )
            });

        let mut children = Vec::new();
        let action = if context.child_count() >= 1 {
            let (id, layout) = context
                .layout_child(0, Constraints::loose(size(inner_width, f32::INFINITY)))
                .expect("runtime child index is valid");
            Some((id, layout.size()))
        } else {
            None
        };

        let icon_height = self.icon_size.max(0.0);
        let title_size = self.title_layout.as_ref().map(TextLayout::size);
        let message_size = self.message_layout.as_ref().map(TextLayout::size);
        let action_size = action.map(|(_, size)| size);

        let content_width = icon_height
            .max(title_size.map_or(0.0, Size::width))
            .max(message_size.map_or(0.0, Size::width))
            .max(action_size.map_or(0.0, Size::width));
        let heights = [
            (icon_height > 0.0).then_some(icon_height),
            title_size.map(Size::height),
            message_size.map(Size::height),
            action_size.map(Size::height),
        ];
        let present: Vec<f32> = heights.into_iter().flatten().collect();
        let content_height =
            present.iter().sum::<f32>() + gap * present.len().saturating_sub(1) as f32;
        self.content_width = content_width;
        self.content_height = content_height;

        let width = if max.width().is_finite() {
            max.width()
        } else {
            content_width + padding.horizontal()
        };
        let height = if max.height().is_finite() {
            max.height()
        } else {
            content_height + padding.vertical()
        };
        let size = constraints.constrain(size(width, height));

        let block = self.block_origin(size, padding);
        let mut cursor = block.y;
        if icon_height > 0.0 {
            cursor += icon_height + gap;
        }
        if let Some(size) = title_size {
            cursor += size.height() + gap;
        }
        if let Some(size) = message_size {
            cursor += size.height() + gap;
        }
        if let Some((id, size)) = action {
            children.push(ChildLayout::new(
                id,
                Point::new(
                    block.x + ((content_width - size.width()) / 2.0).max(0.0),
                    cursor,
                ),
            ));
        }
        LayoutResult::with_children(size, children)
    }

    fn block_origin(&self, size: Size, padding: Insets) -> Point {
        let available_width = (size.width() - padding.horizontal()).max(0.0);
        let available_height = (size.height() - padding.vertical()).max(0.0);
        Point::new(
            padding.left + ((available_width - self.content_width) / 2.0).max(0.0),
            padding.top + ((available_height - self.content_height) / 2.0).max(0.0),
        )
    }

    fn paint(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
        kind: StatusKind,
    ) {
        let theme = environment.theme();
        let radius = style.corner_radius_or(theme.corner_radius());
        if let Some(background) = style.background
            && !crate::glass::try_paint_glass_panel(context, bounds, radius, background, theme)
        {
            context.fill_rounded_rect(bounds, radius, background);
        }
        if let Some(border) = style.border {
            context.stroke_rounded_rect(
                bounds,
                crate::glass::glass_corners(radius, theme),
                border.width,
                border.color,
            );
        }
        let padding = style.padding_or(self.padding);
        let gap = theme.spacing();
        let block = self.block_origin(bounds.size, padding);
        let origin = Point::new(bounds.origin.x + block.x, bounds.origin.y + block.y);
        let mut cursor = origin.y;

        let icon_height = self.icon_size.max(0.0);
        if icon_height > 0.0 {
            let color = self.icon_color.unwrap_or_else(|| kind.icon_color(theme));
            let icon_x = origin.x + ((self.content_width - icon_height) / 2.0).max(0.0);
            paint_icon(
                context,
                Rect::new(Point::new(icon_x, cursor), size(icon_height, icon_height)),
                color,
                kind,
            );
            cursor += icon_height + gap;
        }
        if let Some(layout) = &self.title_layout {
            let x = origin.x + ((self.content_width - layout.size().width()) / 2.0).max(0.0);
            context.draw_text(layout.clone(), Point::new(x, cursor));
            cursor += layout.size().height() + gap;
        }
        if let Some(layout) = &self.message_layout {
            let x = origin.x + ((self.content_width - layout.size().width()) / 2.0).max(0.0);
            context.draw_text(layout.clone(), Point::new(x, cursor));
        }
    }

    fn accessibility(&self) -> Accessibility {
        let mut accessibility = Accessibility::new(AccessibilityRole::Group);
        if let Some(label) = self.title.as_ref().or(self.message.as_ref()) {
            accessibility = accessibility.with_label(label.clone());
        }
        accessibility
    }
}

fn paint_icon(context: &mut PaintContext<'_>, rect: Rect, color: Color, kind: StatusKind) {
    let extent = rect.size.width();
    context.stroke_rounded_rect(rect, extent / 2.0, ICON_STROKE, color);
    let center_x = rect.origin.x + extent / 2.0;
    match kind {
        StatusKind::Empty => {
            let bar_width = extent * 0.42;
            let bar = Rect::new(
                Point::new(
                    center_x - bar_width / 2.0,
                    rect.origin.y + extent / 2.0 - ICON_STROKE / 2.0,
                ),
                size(bar_width, ICON_STROKE),
            );
            context.fill_rounded_rect(bar, ICON_STROKE / 2.0, color);
        }
        StatusKind::Error => {
            let stem_width = ICON_STROKE + 0.5;
            let stem_height = extent * 0.34;
            let stem = Rect::new(
                Point::new(center_x - stem_width / 2.0, rect.origin.y + extent * 0.24),
                size(stem_width, stem_height),
            );
            context.fill_rounded_rect(stem, stem_width / 2.0, color);
            let dot = Rect::new(
                Point::new(center_x - stem_width / 2.0, rect.origin.y + extent * 0.66),
                size(stem_width, stem_width),
            );
            context.fill_rounded_rect(dot, stem_width / 2.0, color);
        }
    }
}

/// A centered placeholder shown when a view has no content.
///
/// It paints a muted glyph, an optional bold title, and an optional muted
/// message, and centers an optional action child below them. Append a
/// [`crate::Button`] (or a [`drawen_ui::Row`] of buttons) as the single child to
/// offer a way forward, such as "Create item" or "Refresh". The surface fills the
/// bounded space its parent offers and centers the whole block, so it works as a
/// drop-in placeholder for an empty list, table, or search result.
///
/// ```text
/// empty_state
/// ├── (painted glyph, title, message)
/// └── button        (optional action child, centered below)
/// ```
pub struct EmptyState {
    content: StatusContent,
}

impl EmptyState {
    /// Creates an empty-state surface with no text.
    #[must_use]
    pub fn new() -> Self {
        Self {
            content: StatusContent::new(),
        }
    }

    /// Returns this surface with a bold title.
    #[must_use]
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.content.title = Some(title.into());
        self
    }

    /// Returns this surface with a muted message.
    #[must_use]
    pub fn with_message(mut self, message: impl Into<String>) -> Self {
        self.content.message = Some(message.into());
        self
    }

    /// Returns this surface with explicit content padding.
    #[must_use]
    pub const fn with_padding(mut self, padding: Insets) -> Self {
        self.content.padding = padding;
        self
    }

    /// Returns this surface with an explicit glyph size in logical pixels.
    #[must_use]
    pub fn with_icon_size(mut self, size: f32) -> Self {
        self.content.icon_size = size.max(0.0);
        self
    }

    /// Returns this surface with an explicit glyph color.
    #[must_use]
    pub const fn with_icon_color(mut self, color: Color) -> Self {
        self.content.icon_color = Some(color);
        self
    }
}

impl Default for EmptyState {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for EmptyState {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("empty-state")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        self.content.layout(context, constraints)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.content.paint(
            context,
            environment,
            bounds,
            &DssStyle::default(),
            StatusKind::Empty,
        );
    }

    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        self.content
            .paint(context, environment, bounds, style, StatusKind::Empty);
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }

    fn accessibility(&self) -> Accessibility {
        self.content.accessibility()
    }
}

/// A centered placeholder shown when content failed to load.
///
/// It paints a danger-toned glyph, an optional bold title, and an optional muted
/// message, and centers an optional action child below them. Append a
/// [`crate::Button`] labelled "Retry" as the single child and subscribe to its
/// `activated()` signal to reload; the state surface itself is decorative and
/// never absorbs input. Like [`EmptyState`], it fills the bounded space its
/// parent offers and centers the whole block.
pub struct ErrorState {
    content: StatusContent,
}

impl ErrorState {
    /// Creates an error-state surface with no text.
    #[must_use]
    pub fn new() -> Self {
        Self {
            content: StatusContent::new(),
        }
    }

    /// Returns this surface with a bold title.
    #[must_use]
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.content.title = Some(title.into());
        self
    }

    /// Returns this surface with a muted message.
    #[must_use]
    pub fn with_message(mut self, message: impl Into<String>) -> Self {
        self.content.message = Some(message.into());
        self
    }

    /// Returns this surface with explicit content padding.
    #[must_use]
    pub const fn with_padding(mut self, padding: Insets) -> Self {
        self.content.padding = padding;
        self
    }

    /// Returns this surface with an explicit glyph size in logical pixels.
    #[must_use]
    pub fn with_icon_size(mut self, size: f32) -> Self {
        self.content.icon_size = size.max(0.0);
        self
    }

    /// Returns this surface with an explicit glyph color.
    #[must_use]
    pub const fn with_icon_color(mut self, color: Color) -> Self {
        self.content.icon_color = Some(color);
        self
    }
}

impl Default for ErrorState {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for ErrorState {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("error-state")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        self.content.layout(context, constraints)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.content.paint(
            context,
            environment,
            bounds,
            &DssStyle::default(),
            StatusKind::Error,
        );
    }

    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        self.content
            .paint(context, environment, bounds, style, StatusKind::Error);
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }

    fn accessibility(&self) -> Accessibility {
        self.content.accessibility()
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("status sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use drawen_core::{Color, Constraints, Insets, Size};
    use drawen_render::{DisplayCommand, DisplayList, PaintContext, TextStyle};
    use drawen_ui::{LightTheme, Theme, UiRuntime};

    use super::{EmptyState, ErrorState};
    use crate::{Button, Text};

    fn size(width: f32, height: f32) -> Size {
        Size::new(width, height).expect("valid test size")
    }

    #[test]
    fn fills_the_available_area_and_centers_the_block() {
        let mut runtime = UiRuntime::new(
            EmptyState::new()
                .with_title("No results")
                .with_message("Try a different search."),
        );
        let result = runtime
            .layout(Constraints::loose(size(300.0, 200.0)))
            .expect("empty state layout succeeds");
        assert_eq!(result.size(), size(300.0, 200.0));
    }

    #[test]
    fn paints_the_glyph_and_both_text_blocks() {
        let mut runtime = UiRuntime::new(
            ErrorState::new()
                .with_title("Failed to load")
                .with_message("Check your connection."),
        );
        let measured = runtime
            .layout(Constraints::loose(size(300.0, 200.0)))
            .expect("error state layout succeeds")
            .size();
        runtime
            .layout(Constraints::tight(measured).expect("valid constraints"))
            .expect("error state relayout succeeds");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("error state paint succeeds");

        assert!(list.commands().iter().any(|command| matches!(
            command,
            DisplayCommand::StrokeRoundedRect { color, .. } if *color == LightTheme.danger()
        )));
        assert_eq!(
            list.commands()
                .iter()
                .filter(|command| matches!(command, DisplayCommand::DrawText { .. }))
                .count(),
            2
        );
    }

    #[test]
    fn centers_the_action_child_below_the_message() {
        let mut runtime = UiRuntime::new(
            ErrorState::new()
                .with_title("Failed to load")
                .with_padding(Insets::all(10.0)),
        );
        let button = runtime
            .append_child(runtime.root(), Button::new())
            .expect("error state exists");
        runtime
            .append_child(
                button,
                Text::styled("Retry", TextStyle::new(14.0, Color::BLACK)),
            )
            .expect("button exists");
        runtime
            .layout(Constraints::loose(size(300.0, 200.0)))
            .expect("error state layout succeeds");
        let bounds = runtime.bounds(button).expect("button remains live");
        // The action is horizontally centered inside the 300-wide surface.
        let center = bounds.origin.x + bounds.size.width() / 2.0;
        assert!((center - 150.0).abs() < 1.0);
        assert!(bounds.origin.y > 100.0);
    }

    #[test]
    fn shrink_wraps_when_unbounded() {
        let mut runtime = UiRuntime::new(EmptyState::new().with_title("Nothing here"));
        let result = runtime
            .layout(Constraints::UNBOUNDED)
            .expect("empty state layout succeeds");
        assert!(result.size().width() < 300.0);
        assert!(result.size().height() > 48.0);
    }
}
