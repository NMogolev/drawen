//! Follows the desktop's color scheme live.
//!
//! The winit adapter's opt-in `system-scheme` feature reads the desktop's
//! color scheme once before the first layout and watches for changes: the
//! XDG Settings portal plus Omarchy/Qt/KDE palettes on Linux, system colors
//! on macOS, the registry preference and DWM accent on Windows. Every
//! delivery arrives as `color_scheme_changed`. The app installs
//! `SystemTheme::from_scheme` — the environment palette's roles over the
//! built-in light or dark palette, with the desktop accent re-deriving
//! selection, focus, and highlight colors — and refreshes the label
//! stylesheet, so the whole window restyles without rebuilding a single
//! widget.
//!
//! Run it with `cargo run -p drawen --example system_scheme`, then toggle the
//! desktop's dark/light preference or accent color and watch the window
//! follow. Without a scheme source the app keeps Drawen's default dark
//! appearance.

use std::{cell::RefCell, rc::Rc};

use drawen::{
    Button, ChildLayout, Color, ColorSchemePreference, Constraints, LayoutContext, LayoutResult,
    Point, ProgressBar, Rect, Size, Slider, StyleSheet, Switch, SystemColorScheme, SystemTheme,
    Text, TextField, Theme, UiEnvironment, UiRuntime, Widget,
    platform::{WindowAction, WindowApplication, WindowEvent, WindowOptions, WindowPresentation},
    render::{DisplayList, FrameDamage, PaintContext, TextStyle},
};

fn main() -> Result<(), drawen_platform_winit::RunError> {
    drawen_platform_winit::run(SchemeApp::new())
}

struct SchemeApp {
    runtime: UiRuntime,
    size: Size,
    scheme: Rc<RefCell<SystemColorScheme>>,
}

impl SchemeApp {
    fn new() -> Self {
        let scheme = Rc::new(RefCell::new(SystemColorScheme::default()));
        let mut runtime = UiRuntime::with_environment(
            SchemeView {
                scheme: Rc::clone(&scheme),
            },
            UiEnvironment::new(SystemTheme::default()),
        );
        let root = runtime.root();

        let button = runtime
            .append_child(root, Button::new())
            .expect("root exists");
        // The label color comes from the stylesheet installed with each
        // scheme, so it follows the palette foreground in both appearances.
        runtime
            .append_child(
                button,
                Text::styled("Follow the desktop", TextStyle::new(14.0, Color::WHITE)),
            )
            .expect("button exists");
        runtime
            .append_child(root, Switch::new())
            .expect("root exists");
        runtime
            .append_child(root, Slider::with_value(0.0, 100.0, 65.0))
            .expect("root exists");
        runtime
            .append_child(root, ProgressBar::with_progress(0.65))
            .expect("root exists");
        runtime
            .append_child(root, TextField::new())
            .expect("root exists");

        let size = Size::new(480.0, 440.0).expect("window size is valid");
        let mut app = Self {
            runtime,
            size,
            scheme,
        };
        // Readable labels from the very first frame; the adapter delivers the
        // real desktop scheme before the first layout and restyles from there.
        app.apply_scheme(&SystemColorScheme::default());
        app.layout(size);
        app
    }

    /// Installs the palette and label colors for one desktop scheme.
    ///
    /// `environment_mut` invalidates layout and paint, so the mounted tree
    /// restyles in place — no widget is recreated.
    fn apply_scheme(&mut self, scheme: &SystemColorScheme) {
        *self.scheme.borrow_mut() = *scheme;
        let theme = SystemTheme::from_scheme(scheme);
        let sheet = StyleSheet::parse(&label_dss(theme.foreground())).expect("valid label DSS");
        let environment = self.runtime.environment_mut();
        environment.set_theme(theme);
        environment.set_stylesheet(Some(sheet));
    }

    fn layout(&mut self, size: Size) {
        self.size = size;
        if let Ok(constraints) = Constraints::tight(size) {
            let _ = self.runtime.layout(constraints);
        }
    }
}

impl WindowApplication for SchemeApp {
    fn window_options(&self) -> WindowOptions {
        WindowOptions::new("Drawen system scheme", self.size)
    }

    fn window_event(&mut self, event: WindowEvent) -> WindowAction {
        match event {
            WindowEvent::CloseRequested => WindowAction::Exit,
            WindowEvent::Resized(size) => {
                self.layout(size);
                WindowAction::RequestRedraw
            }
            WindowEvent::Input(event) => {
                let _ = self.runtime.dispatch_event(&event);
                if self.runtime.take_redraw_request() {
                    WindowAction::RequestRedraw
                } else {
                    WindowAction::None
                }
            }
            _ => WindowAction::None,
        }
    }

    fn presentation_changed(&mut self, presentation: WindowPresentation) -> WindowAction {
        self.runtime.set_presented(presentation.is_presented());
        WindowAction::None
    }

    fn motion_preference_changed(&mut self, reduced_motion: bool) -> WindowAction {
        self.runtime
            .environment_mut()
            .set_animations_enabled(!reduced_motion);
        self.runtime.settle_animations();
        WindowAction::RequestRedraw
    }

    fn color_scheme_changed(&mut self, scheme: SystemColorScheme) -> WindowAction {
        println!("desktop color scheme: {scheme:?}");
        self.apply_scheme(&scheme);
        WindowAction::RequestRedraw
    }

    fn frame_damage(&self) -> FrameDamage {
        self.runtime.frame_damage()
    }

    fn redraw(&mut self) -> DisplayList {
        let mut display_list = DisplayList::new();
        let _ = self
            .runtime
            .paint(&mut PaintContext::new(&mut display_list));
        display_list
    }

    fn tick(&mut self, delta: std::time::Duration) -> bool {
        self.runtime.tick(delta)
    }

    fn next_frame_in(&self) -> Option<std::time::Duration> {
        self.runtime.next_frame_in()
    }
}

/// The window surface: theme background, a title, and the live scheme line.
///
/// It reads the shared scheme and the environment theme while painting, so a
/// scheme change needs no widget writes — the theme swap already invalidates
/// the frame.
struct SchemeView {
    scheme: Rc<RefCell<SystemColorScheme>>,
}

impl Widget for SchemeView {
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
        let size = available_size(constraints);
        let theme = context.environment().theme();
        let padding = theme.spacing_xl();
        let gap = theme.spacing_lg();
        let width = (size.width() - padding * 2.0).max(0.0);
        let mut children = Vec::new();
        let mut y = 96.0;
        for index in 0..context.child_count() {
            let (id, layout) = context
                .layout_child(
                    index,
                    Constraints::loose(Size::new(width, size.height()).expect("valid child size")),
                )
                .expect("scheme view owns its children");
            children.push(ChildLayout::new(id, Point::new(padding, y)));
            y += layout.size().height() + gap;
        }
        LayoutResult::with_children(size, children)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        context.fill_rect(bounds, theme.background());
        let shaper = environment.text_shaper();
        let title = shaper.layout(
            "Drawen system scheme",
            &TextStyle::new(16.0, theme.foreground()),
            None,
        );
        context.draw_text(
            title,
            Point::new(bounds.origin.x + 24.0, bounds.origin.y + 24.0),
        );
        let description = describe(&self.scheme.borrow());
        let line = shaper.layout(
            &description,
            &TextStyle::new(13.0, theme.muted_foreground()),
            None,
        );
        context.draw_text(
            line,
            Point::new(bounds.origin.x + 24.0, bounds.origin.y + 52.0),
        );
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// One line describing the delivered scheme for the window header.
fn describe(scheme: &SystemColorScheme) -> String {
    let preference = match scheme.preference() {
        ColorSchemePreference::Dark => "dark",
        ColorSchemePreference::Light => "light",
        ColorSchemePreference::NoPreference => "no preference",
    };
    let palette = scheme.palette();
    let accent = palette
        .and_then(|palette| palette.accent)
        .or(scheme.accent());
    let accent = match accent {
        Some(accent) => format!(
            "#{:02x}{:02x}{:02x}",
            channel(accent.red),
            channel(accent.green),
            channel(accent.blue)
        ),
        None => String::from("palette accent"),
    };
    let source = if palette.is_some() {
        " · environment palette"
    } else {
        ""
    };
    format!("System: {preference} · accent {accent}{source}")
}

/// Label colors follow the palette foreground in both appearances.
fn label_dss(foreground: Color) -> String {
    format!(
        "text {{ color: #{:02x}{:02x}{:02x}; }}",
        channel(foreground.red),
        channel(foreground.green),
        channel(foreground.blue)
    )
}

// The value is clamped to 0.0..=1.0 and scaled to 0..=255 before the cast,
// so it always fits an unsigned byte.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn channel(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn available_size(constraints: Constraints) -> Size {
    let maximum = constraints.max();
    let minimum = constraints.min();
    constraints.constrain(
        Size::new(
            if maximum.width().is_finite() {
                maximum.width()
            } else {
                minimum.width()
            },
            if maximum.height().is_finite() {
                maximum.height()
            } else {
                minimum.height()
            },
        )
        .expect("layout dimensions are finite and non-negative"),
    )
}

#[cfg(test)]
mod tests {
    use drawen::{DarkTheme, LightTheme, SystemPalette};

    use super::*;

    #[test]
    fn scheme_changes_restyle_without_rebuilding() {
        let mut app = SchemeApp::new();
        let root = app.runtime.root();
        let root_children = app.runtime.children(root).expect("root").len();

        let accent = Color::rgb(0.9, 0.3, 0.2);
        app.apply_scheme(&SystemColorScheme::new(ColorSchemePreference::Light).with_accent(accent));
        assert_eq!(
            app.runtime.environment().theme().background(),
            LightTheme.background()
        );
        assert_eq!(app.runtime.environment().theme().accent(), accent);
        assert_eq!(
            app.runtime.children(root).expect("root").len(),
            root_children,
            "theming restyles mounted nodes, it never recreates them"
        );
        let mut display_list = DisplayList::new();
        app.runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");
        assert!(!display_list.is_empty(), "the light theme still paints");

        // No preference returns to Drawen's default dark appearance.
        app.apply_scheme(&SystemColorScheme::default());
        assert_eq!(
            app.runtime.environment().theme().background(),
            DarkTheme.background()
        );
    }

    #[test]
    fn an_environment_palette_themes_the_whole_surface() {
        let mut app = SchemeApp::new();
        let palette = SystemPalette {
            background: Some(Color::rgba8(0x18, 0x1a, 0x1f, 255)),
            foreground: Some(Color::rgba8(0xb9, 0xbe, 0xc6, 255)),
            accent: Some(Color::rgba8(0xad, 0x22, 0x22, 255)),
            ..SystemPalette::new()
        };
        app.apply_scheme(
            &SystemColorScheme::new(ColorSchemePreference::Dark).with_palette(palette),
        );
        let theme = app.runtime.environment().theme();
        assert_eq!(theme.background(), palette.background.expect("background"));
        assert_eq!(theme.foreground(), palette.foreground.expect("foreground"));
        assert_eq!(theme.accent(), palette.accent.expect("accent"));
        // Unreported roles still derive a complete theme.
        assert_eq!(
            theme.selection(),
            palette.accent.expect("accent").with_alpha(0.24)
        );
        let mut display_list = DisplayList::new();
        app.runtime
            .paint(&mut PaintContext::new(&mut display_list))
            .expect("paint succeeds");
        assert!(!display_list.is_empty(), "the environment palette paints");
    }

    #[test]
    fn the_environment_palette_reaches_rendered_pixels() {
        let mut app = SchemeApp::new();
        let palette = SystemPalette {
            background: Some(Color::rgba8(0x18, 0x1a, 0x1f, 255)),
            foreground: Some(Color::rgba8(0xb9, 0xbe, 0xc6, 255)),
            accent: Some(Color::rgba8(0xad, 0x22, 0x22, 255)),
            ..SystemPalette::new()
        };
        app.apply_scheme(
            &SystemColorScheme::new(ColorSchemePreference::Dark).with_palette(palette),
        );
        // The same display list the GPU executors consume: the theme is
        // already baked into its colors, no backend-specific plumbing.
        let display_list = app.redraw();
        let mut target = drawen::software::PixelBuffer::new(480, 440).expect("pixel buffer");
        drawen::software::SoftwareRenderer
            .render(&display_list, &mut target)
            .expect("software render succeeds");
        // A corner pixel is the window surface: the environment background,
        // not the built-in dark palette.
        assert_eq!(
            target.get(2, 2),
            Some(drawen::software::Pixel::rgba(0x18, 0x1a, 0x1f, 255))
        );
    }
}
