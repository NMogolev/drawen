use drawen_core::{Constraints, Insets, Point, Rect, Size};
use drawen_render::{FontWeight, PaintContext, TextLayout, TextStyle};
use drawen_ui::{
    Accessibility, AccessibilityRole, AccessibilityState, ChildLayout, DssStyle, LayoutContext,
    LayoutResult, Property, PropertyRegistration, StyleTarget, UiEnvironment, Widget,
};

const DEFAULT_FORM_SPACING: f32 = 12.0;
const DEFAULT_FIELD_GAP: f32 = 4.0;
const REQUIRED_GAP: f32 = 2.0;

/// A vertical container that stacks form fields with a consistent rhythm.
///
/// Unlike a bare [`drawen_ui::Column`], a form separates its children by
/// `spacing` (12 logical pixels by default, overridable through the DSS `gap`
/// property) and fills the bounded width its parent offers, so fields and
/// section headings share one vertical rhythm. Children keep their natural
/// heights and receive the form's width as a loose maximum.
///
/// ```text
/// form
/// ├── form_field   (label + text field + hint)
/// ├── form_field   (label + dropdown + error)
/// └── row          (submit / cancel buttons)
/// ```
pub struct Form {
    spacing: f32,
}

impl Form {
    /// Creates a form with the default vertical rhythm.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            spacing: DEFAULT_FORM_SPACING,
        }
    }

    /// Returns this form with an explicit gap between children.
    ///
    /// Negative values are treated as zero.
    #[must_use]
    pub fn with_spacing(mut self, spacing: f32) -> Self {
        self.spacing = spacing.max(0.0);
        self
    }
}

impl Default for Form {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for Form {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("form")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        let spacing = style.spacing_or(self.spacing).max(0.0);
        let max = constraints.max();
        let child_constraints = Constraints::loose(size(max.width(), f32::INFINITY));
        let mut width = 0.0_f32;
        let mut height = 0.0_f32;
        let mut children = Vec::with_capacity(context.child_count());
        for index in 0..context.child_count() {
            let (id, result) = context
                .layout_child(index, child_constraints)
                .expect("runtime child index is valid");
            let child_size = result.size();
            if index > 0 {
                height += spacing;
            }
            children.push(ChildLayout::new(id, Point::new(0.0, height)));
            width = width.max(child_size.width());
            height += child_size.height();
        }
        let width = if max.width().is_finite() {
            max.width()
        } else {
            width
        };
        LayoutResult::with_children(constraints.constrain(size(width, height)), children)
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }

    fn accessibility(&self) -> Accessibility {
        Accessibility::new(AccessibilityRole::Group)
    }
}

/// A labeled wrapper around a single input control.
///
/// The field paints a bold label above its child, an optional danger-colored
/// `*` marker when [`Self::with_required`] is set, and one line of supporting
/// text below: the validation error when present, otherwise the muted hint.
/// The child is the actual control — a [`crate::TextField`], [`crate::Dropdown`],
/// [`crate::Checkbox`], or any other widget — and keeps receiving all input;
/// the field itself is decorative and hit-test transparent.
///
/// Validation state is a [`Property`]: bind application state with
/// `runtime.bind_layout(&field.error(), &state.error)`, where `None` (or an
/// empty string) means valid and `Some(message)` shows the error in place of
/// the hint. The error changes the field's height, so use `bind_layout`; a
/// direct `field.error().set(..)` write needs `runtime.invalidate_layout()`.
/// The field reports the `required` and `invalid` accessibility states to
/// match.
///
/// Children receive the field's width as a loose maximum. Wrap a control in
/// `SizedBox::new(None, None)` to stretch it across the full field width.
///
/// ```text
/// form_field
/// ├── (painted label, optional * marker)
/// ├── text_field   (the input child)
/// └── (painted error, or hint when valid)
/// ```
pub struct FormField {
    label: Option<String>,
    hint: Option<String>,
    required: bool,
    error: Property<Option<String>>,
    padding: Insets,
    gap: f32,
    label_layout: Option<TextLayout>,
    required_layout: Option<TextLayout>,
    message_layout: Option<TextLayout>,
    label_height: f32,
    child_height: f32,
}

impl FormField {
    /// Creates a field with no label, hint, or error.
    #[must_use]
    pub fn new() -> Self {
        Self {
            label: None,
            hint: None,
            required: false,
            error: Property::new(None),
            padding: Insets::ZERO,
            gap: DEFAULT_FIELD_GAP,
            label_layout: None,
            required_layout: None,
            message_layout: None,
            label_height: 0.0,
            child_height: 0.0,
        }
    }

    /// Returns this field with a bold label painted above the control.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Returns this field with a muted hint painted below the control.
    ///
    /// The hint is hidden while a validation error is present.
    #[must_use]
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// Marks the field as required, painting a danger-colored `*` after the
    /// label and reporting the `required` accessibility state.
    #[must_use]
    pub const fn with_required(mut self, required: bool) -> Self {
        self.required = required;
        self
    }

    /// Returns this field with an initial validation error.
    #[must_use]
    pub fn with_error(self, message: impl Into<String>) -> Self {
        self.error.set(Some(message.into()));
        self
    }

    /// Returns this field with explicit content padding.
    #[must_use]
    pub const fn with_padding(mut self, padding: Insets) -> Self {
        self.padding = padding;
        self
    }

    /// Returns the validation-error property shared with this field.
    ///
    /// `None` or an empty string means valid; `Some(message)` replaces the hint
    /// with the danger-colored error. Bind with `runtime.bind_layout` because
    /// the error changes the field's height.
    pub fn error(&self) -> Property<Option<String>> {
        self.error.clone()
    }

    fn message(&self) -> Option<(String, bool)> {
        if let Some(error) = self.error.get().filter(|error| !error.is_empty()) {
            return Some((error, true));
        }
        self.hint
            .as_ref()
            .filter(|hint| !hint.is_empty())
            .map(|hint| (hint.clone(), false))
    }

    /// Shapes the label, required marker, and supporting message.
    fn layout_texts(
        &mut self,
        environment: &UiEnvironment,
        style: &DssStyle,
        wrap_width: Option<f32>,
    ) {
        let theme = environment.theme();
        let base_font = environment.font_for(style);
        let foreground = style.foreground_or(theme.foreground());
        self.label_layout = self
            .label
            .as_deref()
            .filter(|label| !label.is_empty())
            .map(|label| {
                let mut font = base_font.clone();
                font.set_weight(FontWeight::BOLD);
                environment.text_shaper().layout(
                    label,
                    &TextStyle::new_with_font(font, foreground),
                    wrap_width,
                )
            });
        self.required_layout = (self.required && self.label_layout.is_some()).then(|| {
            environment.text_shaper().layout(
                "*",
                &TextStyle::new_with_font(base_font.clone(), theme.danger()),
                None,
            )
        });
        let message = self.message();
        self.message_layout = message.as_ref().map(|(text, is_error)| {
            let color = if *is_error {
                theme.danger()
            } else {
                theme.muted_foreground()
            };
            environment.text_shaper().layout(
                text,
                &TextStyle::new_with_font(base_font.clone(), color),
                wrap_width,
            )
        });
    }
}

impl Default for FormField {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for FormField {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &PropertyRegistration<'_>) {
        properties.layout(&self.error);
    }

    fn style_target(&self) -> StyleTarget {
        StyleTarget::new("form-field")
    }

    fn layout(
        &mut self,
        context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        let style = context.style();
        let environment = context.environment();
        let padding = style.padding_or(self.padding);
        let gap = style.spacing_or(self.gap).max(0.0);
        let max = constraints.max();
        let inner_width = if max.width().is_finite() {
            (max.width() - padding.horizontal()).max(0.0)
        } else {
            f32::INFINITY
        };
        let wrap_width = max.width().is_finite().then_some(inner_width);
        self.layout_texts(environment, &style, wrap_width);

        let mut child_id = None;
        let child_size = if context.child_count() >= 1 {
            let (id, layout) = context
                .layout_child(0, Constraints::loose(size(inner_width, f32::INFINITY)))
                .expect("runtime child index is valid");
            child_id = Some(id);
            layout.size()
        } else {
            Size::ZERO
        };
        self.child_height = child_size.height();

        let label_width = self.label_layout.as_ref().map_or(0.0, |layout| {
            layout.size().width()
                + self
                    .required_layout
                    .as_ref()
                    .map_or(0.0, |star| REQUIRED_GAP + star.size().width())
        });
        self.label_height = self
            .label_layout
            .as_ref()
            .map_or(0.0, |layout| layout.size().height())
            .max(
                self.required_layout
                    .as_ref()
                    .map_or(0.0, |star| star.size().height()),
            );
        let has_label = self.label_layout.is_some();
        let has_child = context.child_count() >= 1;
        let has_message = self.message_layout.is_some();
        let message_height = self
            .message_layout
            .as_ref()
            .map_or(0.0, |layout| layout.size().height());
        let message_width = self
            .message_layout
            .as_ref()
            .map_or(0.0, |layout| layout.size().width());

        let content_width = label_width.max(child_size.width()).max(message_width);
        let mut content_height = 0.0_f32;
        let mut parts = 0_usize;
        for (present, height) in [
            (has_label, self.label_height),
            (has_child, child_size.height()),
            (has_message, message_height),
        ] {
            if present {
                if parts > 0 {
                    content_height += gap;
                }
                content_height += height;
                parts += 1;
            }
        }

        let width = if max.width().is_finite() {
            max.width()
        } else {
            content_width + padding.horizontal()
        };
        let height = content_height + padding.vertical();
        let size = constraints.constrain(size(width, height));

        let children = child_id
            .map(|id| {
                ChildLayout::new(
                    id,
                    Point::new(
                        padding.left,
                        padding.top + self.label_height + if has_label { gap } else { 0.0 },
                    ),
                )
            })
            .into_iter()
            .collect();
        LayoutResult::with_children(size, children)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        self.paint_styled(context, environment, bounds, &DssStyle::default());
    }

    fn paint_styled(
        &self,
        context: &mut PaintContext<'_>,
        _: &UiEnvironment,
        bounds: Rect,
        style: &DssStyle,
    ) {
        let padding = style.padding_or(self.padding);
        let gap = style.spacing_or(self.gap).max(0.0);
        let origin = Point::new(
            bounds.origin.x + padding.left,
            bounds.origin.y + padding.top,
        );
        let mut cursor = origin.y;
        if let Some(layout) = &self.label_layout {
            context.draw_text(layout.clone(), Point::new(origin.x, cursor));
            if let Some(star) = &self.required_layout {
                context.draw_text(
                    star.clone(),
                    Point::new(origin.x + layout.size().width() + REQUIRED_GAP, cursor),
                );
            }
            cursor += self.label_height + gap;
        }
        cursor += self.child_height;
        if let Some(layout) = &self.message_layout {
            context.draw_text(layout.clone(), Point::new(origin.x, cursor + gap));
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }

    fn accessibility(&self) -> Accessibility {
        let mut accessibility = Accessibility::new(AccessibilityRole::Group);
        if let Some(label) = &self.label {
            accessibility = accessibility.with_label(label.clone());
        }
        if self.required {
            accessibility.states |= AccessibilityState::REQUIRED;
        }
        if self
            .error
            .with(|error| error.as_ref().is_some_and(|error| !error.is_empty()))
        {
            accessibility.states |= AccessibilityState::INVALID;
        }
        accessibility
    }
}

fn size(width: f32, height: f32) -> Size {
    Size::new(width, height).expect("form sizes are non-negative and not NaN")
}

#[cfg(test)]
mod tests {
    use drawen_core::{Constraints, Point, Size};
    use drawen_render::{DisplayCommand, DisplayList, PaintContext};
    use drawen_ui::{LightTheme, Property, Theme, UiRuntime};

    use super::{Form, FormField};
    use crate::SizedBox;

    fn size(width: f32, height: f32) -> Size {
        Size::new(width, height).expect("valid test size")
    }

    fn paint_commands(runtime: &mut UiRuntime) -> DisplayList {
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("form paint succeeds");
        list
    }

    #[test]
    fn form_stacks_children_with_rhythm_and_fills_width() {
        let mut runtime = UiRuntime::new(Form::new().with_spacing(12.0));
        let first = runtime
            .append_child(runtime.root(), SizedBox::new(Some(40.0), Some(10.0)))
            .expect("form exists");
        let second = runtime
            .append_child(runtime.root(), SizedBox::new(Some(40.0), Some(10.0)))
            .expect("form exists");
        let result = runtime
            .layout(Constraints::loose(size(200.0, 200.0)))
            .expect("form layout succeeds");
        assert_eq!(result.size(), size(200.0, 32.0));
        assert_eq!(runtime.bounds(first).expect("live").origin, Point::ZERO);
        assert_eq!(
            runtime.bounds(second).expect("live").origin,
            Point::new(0.0, 22.0)
        );
    }

    #[test]
    fn field_paints_label_above_and_hint_below_the_child() {
        let mut runtime = UiRuntime::new(
            FormField::new()
                .with_label("Name")
                .with_hint("Your full name"),
        );
        let child = runtime
            .append_child(runtime.root(), SizedBox::new(Some(100.0), Some(20.0)))
            .expect("field exists");
        let measured = runtime
            .layout(Constraints::loose(size(300.0, 400.0)))
            .expect("field layout succeeds")
            .size();
        assert_eq!(measured.width(), 300.0);
        let bounds = runtime.bounds(child).expect("child remains live");
        assert!(bounds.origin.y > 0.0);
        assert_eq!(bounds.origin.x, 0.0);
        runtime
            .layout(Constraints::tight(measured).expect("valid constraints"))
            .expect("field relayout succeeds");
        let list = paint_commands(&mut runtime);
        assert_eq!(
            list.commands()
                .iter()
                .filter(|command| matches!(command, DisplayCommand::DrawText { .. }))
                .count(),
            2
        );
    }

    #[test]
    fn error_replaces_the_hint_and_paints_in_danger() {
        let field = FormField::new()
            .with_label("Email")
            .with_hint("Work address");
        let error = field.error();
        let mut runtime = UiRuntime::new(field);
        runtime
            .append_child(runtime.root(), SizedBox::new(Some(100.0), Some(20.0)))
            .expect("field exists");
        runtime
            .layout(Constraints::loose(size(300.0, 400.0)))
            .expect("field layout succeeds");
        error.set(Some("Enter a valid address".to_owned()));
        runtime.invalidate_layout();
        let measured = runtime
            .layout(Constraints::loose(size(300.0, 400.0)))
            .expect("field relayout succeeds")
            .size();
        runtime
            .layout(Constraints::tight(measured).expect("valid constraints"))
            .expect("field relayout succeeds");
        let list = paint_commands(&mut runtime);
        let texts: Vec<_> = list
            .commands()
            .iter()
            .filter_map(|command| match command {
                DisplayCommand::DrawText { layout, .. } => Some(layout.color()),
                _ => None,
            })
            .collect();
        assert_eq!(texts.len(), 2);
        assert!(texts.contains(&LightTheme.danger()));
        assert!(!texts.contains(&LightTheme.muted_foreground()));
    }

    #[test]
    fn bound_error_follows_application_state() {
        let field = FormField::new()
            .with_label("Email")
            .with_hint("Work address");
        let error = field.error();
        let mut runtime = UiRuntime::new(field);
        runtime
            .append_child(runtime.root(), SizedBox::new(Some(100.0), Some(20.0)))
            .expect("field exists");
        let state: Property<Option<String>> = Property::new(None);
        let _binding = runtime.bind_layout(&error, &state);
        runtime
            .layout(Constraints::loose(size(300.0, 400.0)))
            .expect("field layout succeeds");
        state.set(Some("Required".to_owned()));
        let measured = runtime
            .layout(Constraints::loose(size(300.0, 400.0)))
            .expect("field relayout succeeds")
            .size();
        runtime
            .layout(Constraints::tight(measured).expect("valid constraints"))
            .expect("field relayout succeeds");
        let list = paint_commands(&mut runtime);
        assert!(list.commands().iter().any(|command| matches!(
            command,
            DisplayCommand::DrawText { layout, .. } if layout.color() == LightTheme.danger()
        )));
    }

    #[test]
    fn required_marker_paints_next_to_the_label() {
        let mut runtime = UiRuntime::new(
            FormField::new()
                .with_label("Name")
                .with_required(true)
                .with_hint("Your full name"),
        );
        runtime
            .append_child(runtime.root(), SizedBox::new(Some(100.0), Some(20.0)))
            .expect("field exists");
        let measured = runtime
            .layout(Constraints::loose(size(300.0, 400.0)))
            .expect("field layout succeeds")
            .size();
        runtime
            .layout(Constraints::tight(measured).expect("valid constraints"))
            .expect("field relayout succeeds");
        let list = paint_commands(&mut runtime);
        assert_eq!(
            list.commands()
                .iter()
                .filter(|command| matches!(command, DisplayCommand::DrawText { .. }))
                .count(),
            3
        );
    }

    #[test]
    fn accessibility_reports_required_and_invalid() {
        use drawen_ui::{AccessibilityState, Widget};

        let field = FormField::new()
            .with_label("Email")
            .with_required(true)
            .with_error("Required");
        let accessibility = field.accessibility();
        assert!(accessibility.states.contains(AccessibilityState::REQUIRED));
        assert!(accessibility.states.contains(AccessibilityState::INVALID));
        let valid = FormField::new().with_label("Email");
        assert!(valid.accessibility().states.is_empty());
    }
}
