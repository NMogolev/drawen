use drawen_core::{Color, Constraints, CornerRadii, Insets, Point, Rect, Size};
use drawen_render::PaintContext;
use drawen_ui::{
    Accessibility, AccessibilityRole, AccessibilityState, ChildLayout, DssStyle, LayoutContext,
    LayoutResult, StyleTarget, SurfaceStyle, UiEnvironment, Widget, paint_glass_surface_with_tint,
    tint_surface,
};

const DEFAULT_PADDING: Insets = Insets::all(20.0);
const DEFAULT_ELEVATION: f32 = 16.0;

/// The visual panel of a modal dialog.
///
/// `Dialog` is a single-child surface with rounded corners, a border, padding,
/// and a soft shadow. It reports [`AccessibilityRole::Dialog`] with the modal
/// state, so assistive technologies announce the centered panel rather than the
/// invisible [`crate::Modal`] host around it.
///
/// Place it as the only child of a [`crate::Modal`] and put the title, body, and
/// action row inside a [`drawen_ui::Column`]:
///
/// ```text
/// modal
/// └── dialog
///     └── column
///         ├── text      (title)
///         ├── text      (body)
///         └── row       (cancel, confirm)
/// ```
pub struct Dialog {
    style: SurfaceStyle,
    elevation: f32,
    shadow_color: Option<Color>,
}

impl Dialog {
    /// Creates a dialog panel with theme surface, padding, and elevation.
    #[must_use]
    pub fn new() -> Self {
        Self {
            style: SurfaceStyle {
                background: None,
                border: None,
                corner_radius: None,
                padding: Some(DEFAULT_PADDING),
                backdrop_blur: None,
            },
            elevation: DEFAULT_ELEVATION,
            shadow_color: None,
        }
    }

    /// Returns this dialog with an explicit background color.
    #[must_use]
    pub const fn with_background(mut self, color: Color) -> Self {
        self.style.background = Some(color);
        self
    }

    /// Returns this dialog with a border.
    #[must_use]
    pub const fn with_border(mut self, border: drawen_ui::Border) -> Self {
        self.style.border = Some(border);
        self
    }

    /// Returns this dialog with rounded corners of `radius` logical pixels.
    #[must_use]
    pub const fn with_corner_radius(mut self, radius: f32) -> Self {
        self.style.corner_radius = Some(radius);
        self
    }

    /// Returns this dialog with an inset between its edge and direct child.
    #[must_use]
    pub const fn with_padding(mut self, padding: Insets) -> Self {
        self.style.padding = Some(padding);
        self
    }

    /// Returns this dialog with a Kawase backdrop blur of `radius` logical
    /// pixels behind its surface.
    #[must_use]
    pub const fn with_backdrop_blur(mut self, radius: f32) -> Self {
        self.style.backdrop_blur = Some(radius.max(0.0));
        self
    }

    /// Returns this dialog with an explicit shadow elevation.
    #[must_use]
    pub const fn with_elevation(mut self, elevation: f32) -> Self {
        self.elevation = elevation.max(0.0);
        self
    }

    /// Returns this dialog with an explicit shadow color.
    #[must_use]
    pub const fn with_shadow_color(mut self, color: Color) -> Self {
        self.shadow_color = Some(color);
        self
    }
}

impl Default for Dialog {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for Dialog {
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
        let padding = self
            .style
            .padding
            .or(style.padding)
            .unwrap_or(DEFAULT_PADDING);
        let max = constraints.max();
        let child_max = size(
            (max.width() - padding.horizontal()).max(0.0),
            (max.height() - padding.vertical()).max(0.0),
        );
        let mut children = Vec::new();
        let child_size = if context.child_count() == 1 {
            let (id, layout) = context
                .layout_child(0, Constraints::loose(child_max))
                .expect("runtime child index is valid");
            children.push(ChildLayout::new(id, Point::new(padding.left, padding.top)));
            layout.size()
        } else {
            Size::ZERO
        };
        LayoutResult::with_children(
            constraints.constrain(size(
                child_size.width() + padding.horizontal(),
                child_size.height() + padding.vertical(),
            )),
            children,
        )
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("dialog")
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
        let radius = self
            .style
            .corner_radius
            .map(CornerRadii::all)
            .or(style.corner_radius)
            .unwrap_or_else(|| CornerRadii::all(theme.corner_radius()));
        let corners = crate::glass::style_corners(radius, style, theme);
        let dss_gradient = self
            .style
            .background
            .is_none()
            .then_some(style.background_gradient.as_ref())
            .flatten();
        if let Some(gradient) = dss_gradient {
            let shadow = self.shadow_color.unwrap_or_else(|| theme.shadow());
            context.draw_elevation(bounds, corners, self.elevation, shadow);
            if let Some(blur) = self.style.backdrop_blur
                && blur > 0.0
            {
                context.backdrop_blur(bounds, corners, blur);
            }
            context.fill_rounded_gradient(bounds, corners, std::sync::Arc::clone(gradient));
            crate::glass::paint_surface_border(context, bounds, corners, self.style.border, style);
            return;
        }
        let background = self
            .style
            .background
            .or(style.background)
            .unwrap_or_else(|| theme.raised_surface());
        let material = theme.glass_material();
        if material.is_glass() {
            let mut spec = material.with_elevation(self.elevation);
            if let Some(blur) = self.style.backdrop_blur {
                spec = spec.with_blur_radius(blur);
            }
            if let Some(squircle) = style.corner_squircle {
                spec = spec.with_squircle(squircle);
            }
            paint_glass_surface_with_tint(context, bounds, corners, background, spec, theme);
            crate::glass::paint_surface_border(context, bounds, corners, self.style.border, style);
            return;
        }
        let shadow = self.shadow_color.unwrap_or_else(|| theme.shadow());
        context.draw_elevation(bounds, corners, self.elevation, shadow);
        if let Some(blur) = self.style.backdrop_blur
            && blur > 0.0
        {
            context.backdrop_blur(bounds, corners, blur);
        }
        let background = tint_surface(background, theme.elevation_tint(self.elevation));
        context.fill_rounded_rect(bounds, corners, background);
        crate::glass::paint_surface_border(context, bounds, corners, self.style.border, style);
    }

    fn accessibility(&self) -> Accessibility {
        Accessibility::new(AccessibilityRole::Dialog).with_states(AccessibilityState::MODAL)
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("dialog sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use drawen_core::{Color, Constraints, Insets, Size};
    use drawen_render::{DisplayCommand, DisplayList, PaintContext};
    use drawen_ui::UiRuntime;

    use super::Dialog;
    use crate::Text;

    fn size(width: f32, height: f32) -> Size {
        Size::new(width, height).expect("valid test size")
    }

    #[test]
    fn measures_padding_and_content() {
        let mut runtime = UiRuntime::new(Dialog::new().with_padding(Insets::all(10.0)));
        let root = runtime.root();
        runtime
            .append_child(
                root,
                Text::styled("Body", drawen_render::TextStyle::new(12.0, Color::BLACK)),
            )
            .expect("content");
        runtime
            .layout(Constraints::loose(size(400.0, 300.0)))
            .expect("layout succeeds");
        let bounds = runtime.bounds(root).expect("root has bounds");
        assert!(bounds.size.width() > 20.0);
        assert!(bounds.size.height() > 20.0);
    }

    #[test]
    fn reports_the_dialog_role_and_modal_state() {
        use drawen_ui::{AccessibilityRole, AccessibilityState, Widget};

        let accessibility = Dialog::new().accessibility();
        assert_eq!(accessibility.role, AccessibilityRole::Dialog);
        assert!(accessibility.states.contains(AccessibilityState::MODAL));
    }

    #[test]
    fn paints_a_shadow_then_the_surface() {
        let mut runtime = UiRuntime::new(Dialog::new().with_elevation(4.0));
        let mut display_list = DisplayList::new();
        runtime
            .layout(Constraints::tight(size(120.0, 80.0)).expect("valid constraints"))
            .expect("layout succeeds");
        runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");

        let commands = display_list.commands();
        assert!(matches!(commands[0], DisplayCommand::Shadow { .. }));
        assert!(matches!(
            commands.last(),
            Some(DisplayCommand::FillRoundedRect { .. })
        ));
    }
}
