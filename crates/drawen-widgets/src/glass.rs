//! Shared helpers for wiring [`Theme::glass_material`](drawen_ui::Theme::glass_material)
//! into built-in widgets while keeping opaque themes (`GlassSpec::SOLID`)
//! byte-for-byte identical.

use drawen_core::{Color, CornerRadii, Rect, ShapeCorners};
use drawen_render::PaintContext;
use drawen_ui::{
    Border, BorderSides, DssStyle, GlassSpec, Theme, paint_border_sides,
    paint_glass_surface_with_tint,
};

/// Upgrades `corners` with the theme's glass squircle exponent when a glass
/// material is active, leaving opaque themes untouched.
#[inline]
pub(crate) fn glass_corners(corners: impl Into<ShapeCorners>, theme: &dyn Theme) -> ShapeCorners {
    let corners = corners.into();
    let material = theme.glass_material();
    if material.is_glass() && material.squircle.is_finite() && material.squircle > 2.0 {
        corners.with_squircle(material.squircle)
    } else {
        corners
    }
}

/// Resolves `ShapeCorners` from `radii`, preferring an explicit DSS
/// `border-squircle` over the theme's glass material squircle.
#[inline]
pub(crate) fn style_corners(
    radii: CornerRadii,
    style: &DssStyle,
    theme: &dyn Theme,
) -> ShapeCorners {
    if let Some(squircle) = style.corner_squircle {
        ShapeCorners::new(radii).with_squircle(squircle)
    } else {
        glass_corners(radii, theme)
    }
}

/// Paints a local uniform border or DSS uniform/per-side borders around
/// `bounds`. Returns `true` when any border declaration was present.
pub(crate) fn paint_surface_border(
    context: &mut PaintContext<'_>,
    bounds: Rect,
    corners: ShapeCorners,
    local_border: Option<Border>,
    style: &DssStyle,
) -> bool {
    let Some(sides) = local_border
        .map(BorderSides::all)
        .or_else(|| style.resolved_border_sides())
    else {
        return false;
    };
    paint_border_sides(context, bounds, corners, sides);
    true
}

/// Applies the active glass material's translucency to an inner sub-surface
/// (such as a table header or inline code block) painted on top of an already
/// blurred glass panel, leaving opaque themes unchanged.
#[inline]
pub(crate) fn glass_tint(color: Color, theme: &dyn Theme) -> Color {
    let material = theme.glass_material();
    if material.is_glass() {
        let alpha = theme.surface_alpha().min(material.tint_alpha);
        color.with_alpha(color.alpha.min(alpha))
    } else {
        color
    }
}

/// Scales `material` for compact interactive controls (buttons, inputs, chips,
/// tracks) so they participate in frosted and liquid-glass themes without
/// overpowering surrounding panels.
#[inline]
pub(crate) fn control_spec(material: GlassSpec) -> GlassSpec {
    material
        .with_elevation(0.0)
        .with_blur_radius(material.blur_radius * 0.5)
        .with_refraction(material.refraction * 0.65)
        .with_chromatic(material.chromatic * 0.65)
        .with_specular_alpha(material.specular_alpha * 0.85)
        .with_border_highlight(material.border_highlight * 0.9)
        .with_tint_alpha(material.tint_alpha.max(0.50))
}

/// Paints a raised/floating glass surface when `theme.glass_material().is_glass()`.
/// Returns `true` if painted, or `false` when the theme is opaque.
pub(crate) fn try_paint_glass_floating(
    context: &mut PaintContext<'_>,
    rect: Rect,
    corners: impl Into<ShapeCorners>,
    base_color: Color,
    elevation: f32,
    theme: &dyn Theme,
) -> bool {
    let material = theme.glass_material();
    if !material.is_glass() {
        return false;
    }
    let spec = material.with_elevation(elevation);
    paint_glass_surface_with_tint(context, rect, corners, base_color, spec, theme);
    true
}

/// Variant of [`try_paint_glass_floating`] that scales tint, rim, and specular
/// opacity by `alpha` for animated overlays (popovers, drawers, sheets).
#[allow(dead_code)]
pub(crate) fn try_paint_glass_floating_with_alpha(
    context: &mut PaintContext<'_>,
    rect: Rect,
    corners: impl Into<ShapeCorners>,
    base_color: Color,
    elevation: f32,
    alpha: f32,
    theme: &dyn Theme,
) -> bool {
    let material = theme.glass_material();
    if !material.is_glass() {
        return false;
    }
    let alpha = alpha.clamp(0.0, 1.0);
    let spec = material
        .with_elevation(elevation)
        .with_tint_alpha(material.tint_alpha * alpha)
        .with_border_highlight(material.border_highlight * alpha)
        .with_specular_alpha(material.specular_alpha * alpha);
    paint_glass_surface_with_tint(
        context,
        rect,
        corners,
        base_color.with_alpha(base_color.alpha * alpha),
        spec,
        theme,
    );
    true
}

/// Paints a flat structural glass panel (bars, containers, data views, charts)
/// when `theme.glass_material().is_glass()`.
pub(crate) fn try_paint_glass_panel(
    context: &mut PaintContext<'_>,
    rect: Rect,
    corners: impl Into<ShapeCorners>,
    base_color: Color,
    theme: &dyn Theme,
) -> bool {
    try_paint_glass_panel_with_blur(context, rect, corners, base_color, None, theme)
}

/// Variant of [`try_paint_glass_panel`] that honours an optional local
/// `backdrop_blur` override.
pub(crate) fn try_paint_glass_panel_with_blur(
    context: &mut PaintContext<'_>,
    rect: Rect,
    corners: impl Into<ShapeCorners>,
    base_color: Color,
    blur_override: Option<f32>,
    theme: &dyn Theme,
) -> bool {
    let material = theme.glass_material();
    if !material.is_glass() {
        return false;
    }
    let mut spec = material
        .with_elevation(0.0)
        .with_tint_alpha(theme.surface_alpha().min(material.tint_alpha));
    if let Some(blur) = blur_override {
        spec = spec.with_blur_radius(blur);
    }
    paint_glass_surface_with_tint(context, rect, corners, base_color, spec, theme);
    true
}

/// Paints an interactive glass control surface (buttons, inputs, chips, tracks)
/// when `theme.glass_material().is_glass()`.
pub(crate) fn try_paint_glass_control(
    context: &mut PaintContext<'_>,
    rect: Rect,
    corners: impl Into<ShapeCorners>,
    base_color: Color,
    theme: &dyn Theme,
) -> bool {
    try_paint_glass_control_with_blur(context, rect, corners, base_color, None, theme)
}

/// Variant of [`try_paint_glass_control`] that honours an optional local
/// `backdrop_blur` override.
pub(crate) fn try_paint_glass_control_with_blur(
    context: &mut PaintContext<'_>,
    rect: Rect,
    corners: impl Into<ShapeCorners>,
    base_color: Color,
    blur_override: Option<f32>,
    theme: &dyn Theme,
) -> bool {
    let material = theme.glass_material();
    if !material.is_glass() {
        return false;
    }
    let mut spec = control_spec(material);
    if let Some(blur) = blur_override {
        spec = spec.with_blur_radius(blur);
    }
    paint_glass_surface_with_tint(context, rect, corners, base_color, spec, theme);
    true
}

#[cfg(test)]
mod tests {
    use drawen_core::{Constraints, Size};
    use drawen_render::{DisplayCommand, DisplayList, PaintContext};
    use drawen_ui::{DarkTheme, GlassTheme, ThemeColor, UiEnvironment, UiRuntime, Widget};

    use crate::{
        Accordion, Alert, Badge, BarChart, Button, Calendar, CalendarHeatmap, Checkbox, Chip,
        CodeView, ColorPicker, Column, Container, CopyButton, Date, DatePicker, DateRangePicker,
        DiffView, DropZone, Dropdown, Expander, Heatmap, Histogram, JsonView, Kbd, KeybindInput,
        Knob, LogView, MarkdownView, MenuBar, Meter, MiniMap, MultiSelect, NodeGraph, NumberInput,
        PasswordField, PieChart, PinInput, Plot, ProgressBar, PropertyGrid, RadioButton,
        RadioGroup, RangeSlider, SearchField, SegmentedControl, Skeleton, Slider, StatusBar,
        StructuredValue, Switch, TabBar, TagInput, Terminal, TextEdit, TextField, TimePicker,
        TitleBar, Toolbar, TreeTable, TreeView, VirtualDataSource, VirtualList, VirtualTable,
        Waveform, WindowFrame,
    };

    struct SimpleRows(Vec<String>);

    impl VirtualDataSource for SimpleRows {
        fn row_count(&self) -> usize {
            self.0.len()
        }

        fn row_key(&self, row: usize) -> u64 {
            row as u64
        }

        fn row_text(&self, row: usize, buffer: &mut String) {
            buffer.push_str(&self.0[row]);
        }
    }

    impl crate::VirtualTableSource for SimpleRows {
        fn row_count(&self) -> usize {
            self.0.len()
        }

        fn row_key(&self, row: usize) -> u64 {
            row as u64
        }

        fn column_count(&self) -> usize {
            1
        }

        fn column_title(&self, _column: usize) -> String {
            "Name".to_string()
        }

        fn column_width(&self, _column: usize) -> f32 {
            120.0
        }

        fn cell_text(&self, row: usize, _column: usize) -> String {
            self.0[row].clone()
        }
    }

    fn paint_with_theme<W: Widget + 'static>(
        widget: W,
        theme: impl drawen_ui::Theme + 'static,
    ) -> DisplayList {
        let mut runtime = UiRuntime::with_environment(widget, UiEnvironment::new(theme));
        let bounds = Constraints::tight(Size::new(260.0, 140.0).expect("valid size"))
            .expect("valid constraints");
        runtime.layout(bounds).expect("layout");
        let mut list = DisplayList::new();
        runtime
            .paint(&mut PaintContext::new(&mut list))
            .expect("paint");
        list
    }

    fn has_liquid_glass(list: &DisplayList) -> bool {
        list.commands().iter().any(|cmd| {
            matches!(
                cmd,
                DisplayCommand::BackdropBlur {
                    radius,
                    refraction,
                    chromatic,
                    ..
                } if *radius > 0.0 && *refraction > 0.0 && *chromatic > 0.0
            )
        })
    }

    fn has_backdrop_blur(list: &DisplayList) -> bool {
        list.commands()
            .iter()
            .any(|cmd| matches!(cmd, DisplayCommand::BackdropBlur { radius, .. } if *radius > 0.0))
    }

    fn assert_liquid_glass_widget<W: Widget + 'static>(name: &str, make: impl Fn() -> W) {
        let solid = paint_with_theme(make(), DarkTheme);
        assert!(
            !has_backdrop_blur(&solid),
            "{name} should emit zero BackdropBlur commands under DarkTheme"
        );
        let liquid = paint_with_theme(make(), GlassTheme::liquid(DarkTheme));
        assert!(
            has_liquid_glass(&liquid),
            "{name} should emit liquid-glass BackdropBlur (refraction + chromatic) under GlassTheme::liquid"
        );
    }

    #[test]
    fn widgets_emit_liquid_glass_under_liquid_theme_and_stay_solid_under_dark_theme() {
        assert_liquid_glass_widget("Button", Button::new);
        assert_liquid_glass_widget("Checkbox", Checkbox::new);
        assert_liquid_glass_widget("RadioButton", || RadioButton::new(RadioGroup::new(), 0_u8));
        assert_liquid_glass_widget("Switch", Switch::new);
        assert_liquid_glass_widget("Slider", || Slider::new(0.0, 1.0));
        assert_liquid_glass_widget("RangeSlider", || RangeSlider::new(0.0, 1.0));
        assert_liquid_glass_widget("Knob", || Knob::new(0.0, 1.0, 0.5));
        assert_liquid_glass_widget("Chip", || Chip::new("Glass"));
        assert_liquid_glass_widget("Badge", Badge::new);
        assert_liquid_glass_widget("Kbd", || Kbd::new("Ctrl+K"));
        assert_liquid_glass_widget("CopyButton", || CopyButton::new("copy"));
        assert_liquid_glass_widget("SegmentedControl", || SegmentedControl::new(["One", "Two"]));
        assert_liquid_glass_widget("Dropdown", || Dropdown::new(["A", "B"]));
        assert_liquid_glass_widget("MultiSelect", || MultiSelect::new(["A", "B"]));
        assert_liquid_glass_widget("TextField", TextField::new);
        assert_liquid_glass_widget("TextEdit", TextEdit::new);
        assert_liquid_glass_widget("PasswordField", PasswordField::new);
        assert_liquid_glass_widget("SearchField", SearchField::new);
        assert_liquid_glass_widget("NumberInput", NumberInput::new);
        assert_liquid_glass_widget("PinInput", PinInput::new);
        assert_liquid_glass_widget("TagInput", TagInput::new);
        assert_liquid_glass_widget("KeybindInput", KeybindInput::new);
        assert_liquid_glass_widget("Box(Surface)", || {
            Container::new().with_theme_background(ThemeColor::Surface)
        });
        assert_liquid_glass_widget("TitleBar", || TitleBar::new("Title"));
        assert_liquid_glass_widget("WindowFrame", WindowFrame::new);
        assert_liquid_glass_widget("Toolbar", Toolbar::new);
        assert_liquid_glass_widget("StatusBar", StatusBar::new);
        assert_liquid_glass_widget("MenuBar", || MenuBar::new(["File", "Edit"]));
        assert_liquid_glass_widget("TabBar", || TabBar::new(["Tab 1", "Tab 2"]));
        assert_liquid_glass_widget("Accordion", || Accordion::new(["Section 1"]));
        assert_liquid_glass_widget("Expander", || Expander::new("Details"));
        assert_liquid_glass_widget("Alert", Alert::new);
        assert_liquid_glass_widget("DropZone", DropZone::new);
        assert_liquid_glass_widget("ProgressBar", || ProgressBar::with_progress(0.5));
        assert_liquid_glass_widget("Meter", || Meter::new(0.6));
        assert_liquid_glass_widget("Skeleton", Skeleton::new);
        assert_liquid_glass_widget("Calendar", || Calendar::new(2026, 12));
        assert_liquid_glass_widget("DatePicker", DatePicker::new);
        assert_liquid_glass_widget("DateRangePicker", DateRangePicker::new);
        assert_liquid_glass_widget("TimePicker", TimePicker::new);
        assert_liquid_glass_widget("ColorPicker", ColorPicker::new);
        assert_liquid_glass_widget("VirtualList", || {
            VirtualList::new(SimpleRows(vec!["row 1".to_string()]), 28.0)
        });
        assert_liquid_glass_widget("VirtualTable", || {
            VirtualTable::new(
                SimpleRows(vec!["Item".to_string()]),
                vec![Column::new("Name", 120.0)],
            )
        });
        assert_liquid_glass_widget("TreeView", TreeView::new);
        assert_liquid_glass_widget("TreeTable", || {
            TreeTable::new(vec![Column::new("Name", 120.0)], vec![])
        });
        assert_liquid_glass_widget("PropertyGrid", || PropertyGrid::new(vec![]));
        assert_liquid_glass_widget("LogView", LogView::new);
        assert_liquid_glass_widget("DiffView", || DiffView::new("a\n", "b\n"));
        assert_liquid_glass_widget("MarkdownView", || MarkdownView::new("# Title"));
        assert_liquid_glass_widget("CodeView", || CodeView::new("fn main() {}"));
        assert_liquid_glass_widget("JsonView", || {
            JsonView::new(StructuredValue::parse_json("{\"a\":1}").expect("valid json"))
        });
        assert_liquid_glass_widget("Terminal", Terminal::new);
        assert_liquid_glass_widget("NodeGraph", || NodeGraph::new(vec![], vec![]));
        assert_liquid_glass_widget("MiniMap", MiniMap::new);
        assert_liquid_glass_widget("Plot", Plot::new);
        assert_liquid_glass_widget("BarChart", || BarChart::new(vec![]));
        assert_liquid_glass_widget("Histogram", || Histogram::new(vec![1.0, 2.0, 3.0], 3));
        assert_liquid_glass_widget("Heatmap", || {
            Heatmap::new(
                vec!["R1".to_string()],
                vec!["C1".to_string(), "C2".to_string()],
                vec![vec![1.0, 2.0]],
            )
        });
        assert_liquid_glass_widget("CalendarHeatmap", || {
            CalendarHeatmap::new(
                Date::new(2026, 1, 1).expect("valid date"),
                Date::new(2026, 1, 14).expect("valid date"),
            )
        });
        assert_liquid_glass_widget("PieChart", || PieChart::new(vec![]));
        assert_liquid_glass_widget("Waveform", || Waveform::new(vec![0.1, -0.5, 0.8]));
        assert_liquid_glass_widget("Avatar", crate::Avatar::new);
        assert_liquid_glass_widget("ColorSwatch", || {
            crate::ColorSwatch::new(drawen_core::Color::rgba8(80, 160, 255, 255))
        });
        assert_liquid_glass_widget("QrCode", || crate::QrCode::new("drawen"));
    }

    #[test]
    fn root_window_background_box_stays_free_of_backdrop_blur() {
        let liquid = paint_with_theme(
            Container::new().with_theme_background(ThemeColor::Background),
            GlassTheme::liquid(DarkTheme),
        );
        assert!(
            !has_backdrop_blur(&liquid),
            "Box(ThemeColor::Background) is the window canvas and must not emit BackdropBlur"
        );
    }
}
