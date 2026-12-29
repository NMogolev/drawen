//! Interactive component laboratory for the whole Drawen library.
//!
//! Run with `cargo run -p drawen --example style_showcase`.
//!
//! The showcase follows the Qt/AUI idea of a directly configurable interface:
//! the "Appearance" page edits the same semantic theme that every standard
//! widget resolves during layout and paint, so palette, typography, density,
//! corner radius, and animation changes apply live. Its "System color scheme"
//! card shows the other source: a "Follow system" switch pulls the palette from
//! the desktop through the winit adapter's `system-scheme` feature
//! (`color_scheme_changed` → `SystemTheme::from_scheme`), restyling the tree in
//! place while the manual knobs stay available. Twenty pages cover the
//! full surface of the toolkit: controls, data entry, virtualized data views,
//! layout primitives, docking, media, software 3D, DSS styling, overlays,
//! background tasks and frame diagnostics, the agent bridge, Servo interop,
//! analytics charts, developer tooling surfaces, navigation, modern inputs,
//! decorative surfaces with rich text, and the visual foundations (token
//! scales, depth, shape, icons, motion, typography, and materials).

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{Arc, OnceLock},
    time::Duration,
};

use drawen::{
    Binding, Color, Constraints, CornerRadii, Font, FontWeight, Insets, KeyChord, LayoutContext,
    LayoutResult, Point, Property, Rect, ShapeCorners, Size, Subscription, UiEnvironment,
    UiRuntime, Widget,
    charts::{
        Bar, BarChart, CalendarHeatmap, Gauge, Heatmap, Histogram, Legend, LegendItem, PieChart,
        Plot, PlotSeries, PlotView, RadialProgress, Slice, Sparkline, Waveform,
    },
    custom_widget::{
        BindingBag, ComponentBuilder, CustomWidget, EventCtx, EventStatus, InputEvent, LayoutCtx,
        PaintCtx, PressOutcome, PressTracker, PropertyRegistration, PseudoClass, StyleTarget,
        constrain_size,
    },
    dss::Styled,
    layout::{
        Align, AlignItems, Alignment, AspectRatio, Center, ChildLayout, Container, Divider,
        Flexible, Grid, JustifyContent, Padding, Row, ScrollView, SizedBox, Spacer, SplitAxis,
        Splitter, Stack, Wrap,
    },
    overlays::{
        BottomSheet, CommandPalette, ContextMenu, Drawer, DrawerEdge, Menu, MenuBar, MenuEntry,
        Modal, PaletteCommand, Popover, PopoverTrigger, Toast, ToastHandle, ToastHost, ToastTone,
        Tooltip,
    },
    platform::{Clipboard, FileDialog, NoopFileDialog},
    platform::{
        WindowAction, WindowApplication, WindowEvent, WindowOptions, WindowPresentation,
        WindowWaker, action_for,
    },
    render::{
        DisplayList, Easing, FillRule, FrameDamage, Gradient, GradientSpace, ImageFilter, LineCap,
        LineJoin, PaintContext, Path, RasterImage, Spring, SpringMotion, StrokeStyle, TextIcon,
        TextLayout, TextOverflow, TextSpan, TextStyle, Tracking,
    },
    tasks::{TaskHandle, TaskPool, UiDispatcher, UiSender},
    theme::{
        ColorSchemePreference, GlassSpec, SurfaceStyle, SystemColorScheme, SystemTheme, Theme,
        paint_glass_surface, paint_glass_surface_with_tint, tint_surface,
    },
    widgets::{
        Alert, AlertTone, Autocomplete, Avatar, AvatarStatus, Background, Badge, BadgeTone,
        BreadcrumbItem, Breadcrumbs, Button, Canvas, Card, CardStyle, Checkbox, Chip, CodeLanguage,
        CodeView, ColorPicker, ColorSwatch, Date, DatePicker, DateRangePicker, DiffMode, DiffView,
        DropZone, Dropdown, EmptyState, ErrorState, Expander, Form, FormField, GradientEditor,
        GradientStop, GraphEdge, GraphNode, GraphPort, Icon, IconName, Image, ImageViewer,
        JsonView, Keybind, KeybindInput, Knob, ListView, LogEntry, LogLevel, LogView, MarkdownView,
        MiniMap, MiniMapBand, MultiSelect, NavigationItem, NavigationRail, NavigationSplitView,
        NodeGraph, NumberInput, Pagination, PasswordField, PatternKind, PinInput, ProgressBar,
        PropertyEntry, PropertyGrid, PropertyValue, RadioButton, RadioGroup, RangeSlider, Rating,
        SearchField, SegmentedControl, SelectionMode, Sidebar, Skeleton, Slider, Spinner,
        SplitButton, Stepper, StepperStep, Switch, TabBar, TagInput, Terminal, Text, TextEdit,
        TextField, Time, TimePicker, TitleBar, TitleBarStyle, Toolbar, TreeNode, TreeTable,
        TreeTableRow, TreeView, VirtualDataSource, VirtualList, VirtualTable, VirtualTableSource,
        WindowChromeState, WindowControl, WindowFrame, Wizard,
    },
    workspace::{DockArea, DockAxis, LayoutNode, PanelId, WorkspaceLayout},
};

#[cfg(feature = "cubex")]
use drawen::{
    cubex::CubeXView,
    cubex::{
        AlphaMode, Camera, Color as SceneColor, DirectionalLight, FilterMode, Fog, Material, Mesh,
        PointLight, Sampler, Scene, Texture, TextureArray, Transform, Vec2, Vec3, Vertex, WrapMode,
    },
};

#[cfg(feature = "media")]
use drawen::media::{
    AnimatedImage, AnimationFrame, AudioPlayer, AudioPlayerLayout, PlayerBehavior, PlayerTheme,
    Video, VideoControls,
};

const WINDOW_WIDTH: f32 = 1_440.0;
const WINDOW_HEIGHT: f32 = 860.0;
const WINDOW_WIDTH_PX: u32 = 1_440;
const WINDOW_HEIGHT_PX: u32 = 860;
const MENU_MAX_HEIGHT: f32 = 58.0;
const TOOLBAR_MAX_HEIGHT: f32 = 78.0;
const STATUS_HEIGHT: f32 = 28.0;
const TITLE_BAR_HEIGHT: f32 = 42.0;
const PAGE_PADDING: f32 = 24.0;
const BASE_FONT_SIZE: f32 = 14.0;
const BASE_SPACING: f32 = 8.0;
const PAGE_COUNT: usize = 22;

/// Pages that must stay mounted while inactive. Inactive pages are unmounted by
/// default so only the tab the user is on costs widgets, shaping, and memory.
/// Add a page index here to forbid its unmount — the single line of code that
/// pins a page (e.g. to keep ongoing playback or scroll state alive).
const KEEP_ALIVE_PAGES: &[usize] = &[];

/// Scoped DSS rules used by the dedicated stylesheet page, plus one rule that
/// keeps the twenty-tab navigation legible: equal-width tabs at the body size
/// clip ``Widgets`` and ``Runtime`` at this window width. They deliberately
/// leave the semantic-theme laboratory untouched otherwise.
const SHOWCASE_DSS: &str = r"
    :root {
        --sample-space: 10px;
        --sample-radius: 12px;
        --sample-accent: hsl(168 76% 52%);
    }

    tab-bar.lab-tabs { font-size: 11px; }

    box.dss-sample {
        background: rgb(12 24 44 / 0.92);
        border: calc(var(--sample-space) / 5) solid var(--sample-accent);
        border-radius: var(--sample-radius);
        padding: calc(var(--sample-space) * 1.5);
    }

    .dss-sample > box { padding: var(--sample-space); }
    .dss-sample button { background: steelblue; padding: 7px calc(var(--sample-space) * 1.5); }
    .dss-sample button:not(.emphasis) { border: 1px solid rgb(255 255 255 / 0.28); }
    .dss-sample button:nth-child(2) { background: hsl(38 92% 52%); }
    .dss-sample button:is(.emphasis, :last-child) { border-radius: calc(var(--sample-radius) * 1.5); }
    .dss-sample button:last-child { background: rebeccapurple !important; }
    .dss-sample checkbox:checked { accent-color: var(--sample-accent); }
    .dss-sample text { color: white; font-size: calc(12px + 2px); }

    box.dss-glass {
        backdrop-filter: blur(16px);
        background: rgb(22 30 48 / 0.42);
        border: 1px solid rgb(255 255 255 / 0.28);
        border-radius: calc(var(--sample-radius) * 1.25);
        padding: 16px 20px;
    }
";

#[cfg(test)]
mod system_theme {
    use drawen::theme::{DarkTheme, LightTheme, SystemPalette};

    use super::*;

    #[test]
    fn following_the_system_swaps_the_palette_but_keeps_manual_density() {
        let appearance = Rc::new(RefCell::new(Appearance {
            font_scale: 1.3,
            radius: 16.0,
            ..Appearance::default()
        }));
        let scheme = Rc::new(RefCell::new(SystemColorScheme::new(
            ColorSchemePreference::Light,
        )));
        let theme = ShowcaseTheme {
            appearance: Rc::clone(&appearance),
            scheme: Rc::clone(&scheme),
        };

        // The manual preset palette is the default.
        assert_eq!(
            theme.background(),
            palette_for(&appearance.borrow()).background
        );

        // Following the desktop resolves the light preference to the light
        // palette, while density and shape stay manual.
        appearance.borrow_mut().follow_system = true;
        assert_eq!(theme.background(), LightTheme.background());
        assert_eq!(theme.foreground(), LightTheme.foreground());
        assert_eq!(theme.font_size(), BASE_FONT_SIZE * 1.3);
        assert_eq!(theme.corner_radius(), 16.0);

        // An environment palette overrides the built-in roles.
        *scheme.borrow_mut() =
            SystemColorScheme::new(ColorSchemePreference::Dark).with_palette(SystemPalette {
                background: Some(Color::rgba8(0x18, 0x1a, 0x1f, 255)),
                accent: Some(Color::rgba8(0xad, 0x22, 0x22, 255)),
                ..SystemPalette::new()
            });
        assert_eq!(theme.background(), Color::rgba8(0x18, 0x1a, 0x1f, 255));
        assert_eq!(theme.accent(), Color::rgba8(0xad, 0x22, 0x22, 255));

        // No preference returns to the default dark appearance.
        *scheme.borrow_mut() = SystemColorScheme::default();
        assert_eq!(theme.background(), DarkTheme.background());

        // Toggling back restores the manual preset untouched.
        appearance.borrow_mut().follow_system = false;
        assert_eq!(
            theme.background(),
            palette_for(&appearance.borrow()).background
        );
    }
}

#[cfg(test)]
mod idle_probe {
    use super::*;

    /// Regression test for the idle render loop: every page must stop
    /// scheduling frames once its one-shot animations have played out and no
    /// input arrives. The media page's procedural loop used to play forever,
    /// keeping the whole showcase at frame rate while untouched.
    #[test]
    fn every_page_goes_idle_without_input() {
        for page in 0..PAGE_COUNT {
            // The media page intentionally shows a looping AnimatedImage that
            // animates while visible; its freeze-while-hidden is covered by
            // `the_looping_media_animation_freezes_while_hidden` below.
            #[cfg(feature = "media")]
            if page == 6 {
                continue;
            }
            let mut app = StyleShowcase::new(page);
            // Advance well past the longest one-shot animation (12 × 90 ms).
            app.runtime.advance_animations(Duration::from_secs(2));
            assert_eq!(
                app.runtime.next_frame_in(),
                None,
                "page {page} keeps scheduling frames while idle"
            );
        }
    }

    /// The media page's looping clip animates while the window is presented but
    /// must stop scheduling frames once the window is hidden — frugal even
    /// though it loops forever on screen.
    #[cfg(feature = "media")]
    #[test]
    fn the_looping_media_animation_freezes_while_hidden() {
        let mut app = StyleShowcase::new(6);
        app.runtime.advance_animations(Duration::from_secs(2));
        assert!(
            app.runtime.next_frame_in().is_some(),
            "the visible looping clip schedules frames"
        );
        app.runtime.set_presented(false);
        assert_eq!(
            app.runtime.next_frame_in(),
            None,
            "a hidden looping clip must not schedule frames"
        );
    }
}

#[cfg(test)]
mod page_lifecycle {
    use super::*;

    #[test]
    fn switching_tabs_unmounts_the_inactive_page() {
        let mut app = StyleShowcase::new(0);
        let host0 = app.page_hosts[0];
        let content = app.runtime.children(host0).expect("page 0 mounts")[0];
        assert!(app.runtime.bounds(content).is_some());

        app.mount_page(1);
        assert!(
            app.runtime.children(host0).is_some_and(|c| c.is_empty()),
            "leaving a tab clears its host"
        );
        assert!(
            app.runtime.bounds(content).is_none(),
            "the inactive page's widgets are deallocated"
        );
        assert!(
            app.runtime
                .children(app.page_hosts[1])
                .is_some_and(|c| !c.is_empty()),
            "the requested page mounts"
        );
        assert_eq!(app.active_page, Some(1));

        app.mount_page(0);
        assert!(
            app.runtime.children(host0).is_some_and(|c| !c.is_empty()),
            "returning remounts the page"
        );
    }

    #[test]
    fn a_keep_alive_page_stays_mounted_while_inactive() {
        let mut app = StyleShowcase::new(0);
        let host0 = app.page_hosts[0];
        app.pages[0].as_mut().expect("page 0 mounts").keep_alive = true;

        app.mount_page(1);
        assert!(
            app.runtime.children(host0).is_some_and(|c| !c.is_empty()),
            "a pinned page is not unmounted"
        );
        assert!(app.pages[0].is_some());
    }
}

#[cfg(test)]
mod text_memo {
    use drawen::render::{FontdueTextShaper, TextShaper};

    use super::*;

    struct CountingShaper {
        calls: Rc<Cell<usize>>,
        inner: FontdueTextShaper,
    }

    impl TextShaper for CountingShaper {
        fn layout(&self, text: &str, style: &TextStyle, width: Option<f32>) -> TextLayout {
            self.calls.set(self.calls.get() + 1);
            self.inner.layout(text, style, width)
        }
    }

    fn counting_environment() -> (UiEnvironment, Rc<Cell<usize>>) {
        let calls = Rc::new(Cell::new(0));
        let mut environment = UiEnvironment::default();
        environment.set_text_shaper(CountingShaper {
            calls: Rc::clone(&calls),
            inner: FontdueTextShaper::bundled(),
        });
        (environment, calls)
    }

    /// A static label must reshape only when its geometry inputs change, not on
    /// every layout pass. Before memoization each pass re-hashed the text and
    /// re-locked the shaper cache for every label on the page.
    #[test]
    fn a_static_label_reshapes_only_when_its_inputs_change() {
        let (environment, calls) = counting_environment();
        let mut runtime = UiRuntime::with_environment(
            Label::new("cached label", 1.0, TextTone::Primary),
            environment,
        );

        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("first layout succeeds");
        assert_eq!(calls.get(), 1);

        // Force the widget to lay out again with identical inputs: the memo must
        // serve the cached geometry without a shaping call.
        runtime.invalidate_layout();
        runtime
            .layout(Constraints::UNBOUNDED)
            .expect("unchanged layout succeeds");
        assert_eq!(calls.get(), 1, "an unchanged pass must not reshape");

        // A width change is a real geometry change and must reshape.
        runtime.invalidate_layout();
        runtime
            .layout(Constraints::loose(Size::new(40.0, 40.0)))
            .expect("resized layout succeeds");
        assert_eq!(calls.get(), 2);
    }

    /// The memo recolors cached geometry without reshaping, and live text
    /// reshapes only when its content actually changes.
    #[test]
    fn memo_recolors_without_reshaping_and_tracks_live_content() {
        let (environment, calls) = counting_environment();
        let mut memo = MemoText::default();

        memo.resolve(&environment, "hello", 1.0, Color::BLACK, None);
        assert_eq!(calls.get(), 1);
        memo.resolve(&environment, "hello", 1.0, Color::BLACK, None);
        assert_eq!(
            calls.get(),
            1,
            "unchanged static text is served from the memo"
        );
        memo.resolve(&environment, "hello", 1.0, Color::WHITE, None);
        assert_eq!(calls.get(), 1, "a color change recolors without reshaping");
        assert_eq!(
            memo.layout.as_ref().expect("memo holds a layout").color(),
            Color::WHITE
        );
        memo.resolve(&environment, "hello", 1.0, Color::WHITE, Some(20.0));
        assert_eq!(calls.get(), 2, "a wrap-width change reshapes");

        let mut live = MemoText::default();
        live.resolve_live(&environment, "report a", 1.0, Color::BLACK, None);
        assert_eq!(calls.get(), 3);
        live.resolve_live(&environment, "report a", 1.0, Color::BLACK, None);
        assert_eq!(
            calls.get(),
            3,
            "unchanged live text is served from the memo"
        );
        live.resolve_live(&environment, "report b", 1.0, Color::BLACK, None);
        assert_eq!(calls.get(), 4, "changed live content reshapes");
    }
}

fn main() -> Result<(), drawen_platform_winit::RunError> {
    if std::env::args().any(|argument| argument == "--snapshot") {
        write_snapshots();
        return Ok(());
    }
    drawen_platform_winit::run(StyleShowcase::new(0))
}

/// Renders every page to `target/showcase/*.png` without opening a window.
fn write_snapshots() {
    std::fs::create_dir_all("target/showcase").expect("snapshot directory is writable");
    for (index, name) in [
        "overview",
        "components",
        "entry",
        "data",
        "layout",
        "workspace",
        "media",
        "cubex",
        "appearance",
        "dss",
        "overlays",
        "runtime",
        "agents",
        "servo",
        "charts",
        "tooling",
        "navigation",
        "inputs",
        "surfaces",
        "visuals",
        "vector",
        "studio",
    ]
    .iter()
    .enumerate()
    {
        let mut app = StyleShowcase::new(index);
        render_snapshot(&mut app, name);
    }

    let mut light = StyleShowcase::new(8);
    {
        let mut appearance = light.appearance.borrow_mut();
        appearance.preset = Preset::Daylight;
        appearance.accent_hue = 215.0;
        appearance.font_scale = 1.18;
        appearance.spacing_scale = 1.22;
        appearance.radius = 16.0;
        appearance.animations = false;
    }
    light
        .runtime
        .environment_mut()
        .set_animations_enabled(false);
    light.runtime.invalidate_layout();
    render_snapshot(&mut light, "appearance-light");

    let mut components = StyleShowcase::new(1);
    components.layout(valid_size(WINDOW_WIDTH, 3_600.0));
    render_snapshot_sized(&mut components, "components-tall", WINDOW_WIDTH_PX, 3_600);

    let mut visuals = StyleShowcase::new(19);
    visuals.layout(valid_size(WINDOW_WIDTH, 2_640.0));
    render_snapshot_sized(&mut visuals, "visuals-tall", WINDOW_WIDTH_PX, 2_640);

    let mut vector = StyleShowcase::new(20);
    vector.layout(valid_size(WINDOW_WIDTH, 1_520.0));
    render_snapshot_sized(&mut vector, "vector-tall", WINDOW_WIDTH_PX, 1_520);

    let mut inputs = StyleShowcase::new(17);
    inputs.layout(valid_size(WINDOW_WIDTH, 2_200.0));
    render_snapshot_sized(&mut inputs, "inputs-tall", WINDOW_WIDTH_PX, 2_200);

    let mut liquid = StyleShowcase::new(21);
    {
        let mut appearance = liquid.appearance.borrow_mut();
        appearance.glass = GlassPreset::Crystal;
        appearance.backdrop_blur = GlassSpec::CRYSTAL.blur_radius;
        appearance.glass_tint_alpha = GlassSpec::CRYSTAL.tint_alpha;
        appearance.glass_refraction = GlassSpec::CRYSTAL.refraction;
        appearance.glass_chromatic = GlassSpec::CRYSTAL.chromatic;
    }
    liquid.liquid_glass_toggle.set(true);
    liquid.runtime.invalidate_layout();
    liquid.runtime.advance_animations(Duration::from_secs(1));
    render_snapshot(&mut liquid, "liquid-glass");
}

fn render_snapshot(app: &mut StyleShowcase, name: &str) {
    render_snapshot_sized(app, name, WINDOW_WIDTH_PX, WINDOW_HEIGHT_PX);
}

fn render_snapshot_sized(app: &mut StyleShowcase, name: &str, width: u32, height: u32) {
    use drawen::software::{PixelBuffer, SoftwareRenderer};

    let mut display_list = DisplayList::new();
    app.runtime
        .paint(&mut PaintContext::new(&mut display_list))
        .expect("showcase paints");
    let mut pixels = PixelBuffer::new(width, height).expect("snapshot buffer is valid");
    SoftwareRenderer
        .render(&display_list, &mut pixels)
        .expect("showcase renders");
    let path = format!("target/showcase/{name}.png");
    pixels.write_png(&path).expect("snapshot is saved");
    println!("{path}");
}

// ---------------------------------------------------------------------------
// Appearance model
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Preset {
    Midnight,
    Daylight,
    Graphite,
}

impl Preset {
    const ALL: [Self; 3] = [Self::Midnight, Self::Daylight, Self::Graphite];
    const LABELS: [&'static str; 3] = ["Midnight", "Daylight", "Graphite"];

    const fn label(self) -> &'static str {
        match self {
            Self::Midnight => "Midnight",
            Self::Daylight => "Daylight",
            Self::Graphite => "Graphite",
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::Midnight => 0,
            Self::Daylight => 1,
            Self::Graphite => 2,
        }
    }

    const fn is_dark(self) -> bool {
        !matches!(self, Self::Daylight)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GlassPreset {
    Solid,
    Subtle,
    Frosted,
    Crystal,
}

impl GlassPreset {
    const ALL: [Self; 4] = [Self::Solid, Self::Subtle, Self::Frosted, Self::Crystal];
    const LABELS: [&'static str; 4] = ["Solid", "Subtle", "Frosted", "Crystal"];

    const fn label(self) -> &'static str {
        match self {
            Self::Solid => "Solid",
            Self::Subtle => "Subtle",
            Self::Frosted => "Frosted",
            Self::Crystal => "Crystal",
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::Solid => 0,
            Self::Subtle => 1,
            Self::Frosted => 2,
            Self::Crystal => 3,
        }
    }

    const fn spec(self) -> GlassSpec {
        match self {
            Self::Solid => GlassSpec::SOLID,
            Self::Subtle => GlassSpec::SUBTLE,
            Self::Frosted => GlassSpec::FROSTED,
            Self::Crystal => GlassSpec::CRYSTAL,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Appearance {
    preset: Preset,
    accent_hue: f32,
    font_scale: f32,
    spacing_scale: f32,
    radius: f32,
    animations: bool,
    backdrop_blur: f32,
    /// Opt-in global glass material applied to cards, dialogs, menus, tooltips,
    /// dropdowns, toasts, and sidebars via `Theme::glass_material()`.
    glass: GlassPreset,
    glass_tint_alpha: f32,
    glass_refraction: f32,
    glass_chromatic: f32,
    /// Pull palette roles from the desktop color scheme instead of the preset.
    /// Density, typography, radius, and motion stay manual either way.
    follow_system: bool,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            preset: Preset::Midnight,
            accent_hue: 168.0,
            font_scale: 1.0,
            spacing_scale: 1.0,
            radius: 10.0,
            animations: true,
            backdrop_blur: 12.0,
            glass: GlassPreset::Solid,
            glass_tint_alpha: 0.62,
            glass_refraction: 0.0,
            glass_chromatic: 0.0,
            follow_system: false,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Palette {
    background: Color,
    surface: Color,
    raised: Color,
    control: Color,
    control_hover: Color,
    control_pressed: Color,
    foreground: Color,
    muted: Color,
    border: Color,
    accent: Color,
    accent_foreground: Color,
    title_bar: Color,
    shadow: Color,
}

fn palette_for(appearance: &Appearance) -> Palette {
    let (
        background,
        surface,
        raised,
        control,
        control_hover,
        control_pressed,
        foreground,
        muted,
        border,
        shadow,
    ) = match appearance.preset {
        Preset::Midnight => (
            Color::rgba8(12, 15, 23, 255),
            Color::rgba8(19, 24, 35, 255),
            Color::rgba8(25, 31, 45, 255),
            Color::rgba8(32, 40, 56, 255),
            Color::rgba8(42, 52, 71, 255),
            Color::rgba8(54, 65, 88, 255),
            Color::rgba8(233, 238, 247, 255),
            Color::rgba8(151, 163, 186, 255),
            Color::rgba8(48, 58, 79, 255),
            Color::rgba8(0, 0, 0, 150),
        ),
        Preset::Daylight => (
            Color::rgba8(242, 245, 250, 255),
            Color::rgba8(255, 255, 255, 255),
            Color::rgba8(255, 255, 255, 255),
            Color::rgba8(237, 241, 247, 255),
            Color::rgba8(226, 232, 241, 255),
            Color::rgba8(214, 222, 234, 255),
            Color::rgba8(28, 32, 41, 255),
            Color::rgba8(101, 110, 126, 255),
            Color::rgba8(211, 219, 231, 255),
            Color::rgba8(23, 32, 53, 42),
        ),
        Preset::Graphite => (
            Color::rgba8(28, 29, 32, 255),
            Color::rgba8(36, 37, 41, 255),
            Color::rgba8(44, 45, 50, 255),
            Color::rgba8(50, 52, 58, 255),
            Color::rgba8(60, 62, 69, 255),
            Color::rgba8(72, 74, 83, 255),
            Color::rgba8(241, 242, 245, 255),
            Color::rgba8(166, 169, 178, 255),
            Color::rgba8(61, 63, 70, 255),
            Color::rgba8(0, 0, 0, 135),
        ),
    };

    let accent = accent_color(appearance.preset.is_dark(), appearance.accent_hue);
    Palette {
        background,
        surface,
        raised,
        control,
        control_hover,
        control_pressed,
        foreground,
        muted,
        border,
        accent,
        accent_foreground: contrast_on(accent),
        title_bar: background.mix(surface, 0.5),
        shadow,
    }
}

fn accent_color(dark: bool, hue: f32) -> Color {
    if dark {
        hsl(hue, 0.64, 0.62)
    } else {
        hsl(hue, 0.72, 0.43)
    }
}

fn accent_name(hue: f32) -> &'static str {
    let hue = hue.rem_euclid(360.0);
    if !(20.0..340.0).contains(&hue) {
        "Crimson"
    } else if hue < 45.0 {
        "Amber"
    } else if hue < 70.0 {
        "Lemon"
    } else if hue < 150.0 {
        "Emerald"
    } else if hue < 195.0 {
        "Mint"
    } else if hue < 250.0 {
        "Azure"
    } else if hue < 290.0 {
        "Lilac"
    } else if hue < 320.0 {
        "Purple"
    } else {
        "Rose"
    }
}

fn hsl(hue: f32, saturation: f32, lightness: f32) -> Color {
    let hue = hue.rem_euclid(360.0);
    let chroma = (1.0 - (2.0 * lightness - 1.0).abs()) * saturation;
    let scaled = hue / 60.0;
    let x = chroma * (1.0 - (scaled % 2.0 - 1.0).abs());
    #[allow(clippy::cast_possible_truncation)]
    let sector = scaled.floor() as i32;
    let (red, green, blue) = match sector {
        0 => (chroma, x, 0.0),
        1 => (x, chroma, 0.0),
        2 => (0.0, chroma, x),
        3 => (0.0, x, chroma),
        4 => (x, 0.0, chroma),
        _ => (chroma, 0.0, x),
    };
    let m = lightness - chroma / 2.0;
    Color::rgb(red + m, green + m, blue + m)
}

fn contrast_on(color: Color) -> Color {
    let luminance = 0.2126 * color.red + 0.7152 * color.green + 0.0722 * color.blue;
    if luminance > 0.58 {
        Color::rgba8(13, 16, 22, 255)
    } else {
        Color::WHITE
    }
}

/// One line describing the delivered desktop scheme for the Appearance readout.
fn describe_scheme(scheme: &SystemColorScheme) -> String {
    let preference = match scheme.preference() {
        ColorSchemePreference::Dark => "dark",
        ColorSchemePreference::Light => "light",
        ColorSchemePreference::NoPreference | _ => "no preference",
    };
    let palette = scheme.palette();
    let accent = palette
        .and_then(|palette| palette.accent)
        .or(scheme.accent());
    let accent = match accent {
        Some(accent) => format!(
            "#{:02x}{:02x}{:02x}",
            color_component(accent.red),
            color_component(accent.green),
            color_component(accent.blue)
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

/// Semantic theme backed by the shared, live [`Appearance`] state.
struct ShowcaseTheme {
    appearance: Rc<RefCell<Appearance>>,
    scheme: Rc<RefCell<SystemColorScheme>>,
}

impl ShowcaseTheme {
    fn palette(&self) -> Palette {
        let appearance = self.appearance.borrow();
        if appearance.follow_system {
            // Pull the palette roles straight from the desktop scheme; the
            // manual preset is left untouched so toggling back restores it.
            return system_palette(&SystemTheme::from_scheme(&self.scheme.borrow()));
        }
        palette_for(&appearance)
    }

    fn appearance(&self) -> Appearance {
        *self.appearance.borrow()
    }
}

/// Maps a system theme's roles onto the showcase palette so every color the
/// laboratory reads follows the desktop when `follow_system` is on.
fn system_palette(theme: &SystemTheme) -> Palette {
    Palette {
        background: theme.background(),
        surface: theme.surface(),
        raised: theme.raised_surface(),
        control: theme.control_background(),
        control_hover: theme.control_hover_background(),
        control_pressed: theme.control_pressed_background(),
        foreground: theme.foreground(),
        muted: theme.muted_foreground(),
        border: theme.border(),
        accent: theme.accent(),
        accent_foreground: theme.accent_foreground(),
        title_bar: theme.title_bar_background(),
        shadow: theme.shadow(),
    }
}

impl Theme for ShowcaseTheme {
    fn background(&self) -> Color {
        if self.glass_material().is_glass() {
            Color::TRANSPARENT
        } else {
            self.palette().background
        }
    }

    fn surface(&self) -> Color {
        let base = self.palette().surface;
        if self.glass_material().is_glass() {
            base.with_alpha(0.32)
        } else {
            base
        }
    }

    fn raised_surface(&self) -> Color {
        self.palette().raised
    }

    fn foreground(&self) -> Color {
        self.palette().foreground
    }

    fn accent(&self) -> Color {
        self.palette().accent
    }

    fn accent_foreground(&self) -> Color {
        self.palette().accent_foreground
    }

    fn control_background(&self) -> Color {
        self.palette().control
    }

    fn control_hover_background(&self) -> Color {
        self.palette().control_hover
    }

    fn control_pressed_background(&self) -> Color {
        self.palette().control_pressed
    }

    fn border(&self) -> Color {
        self.palette().border
    }

    fn focus_ring(&self) -> Color {
        self.palette().accent
    }

    fn shadow(&self) -> Color {
        self.palette().shadow
    }

    fn elevation_tint(&self, elevation: f32) -> Color {
        let appearance = self.appearance();
        if appearance.follow_system {
            return SystemTheme::from_scheme(&self.scheme.borrow()).elevation_tint(elevation);
        }
        // Dark palettes lift a raised surface toward the foreground so depth
        // reads even where the black shadow has nothing to fall on. Light
        // palettes keep their surfaces untinted, matching the built-in themes.
        if !appearance.preset.is_dark() || !elevation.is_finite() || elevation <= 0.0 {
            return Color::TRANSPARENT;
        }
        self.overlay((elevation / 24.0).clamp(0.0, 1.0) * 0.14)
    }

    fn muted_foreground(&self) -> Color {
        self.palette().muted
    }

    fn title_bar_background(&self) -> Color {
        self.palette().title_bar
    }

    fn title_bar_hover_background(&self) -> Color {
        self.palette().control_hover
    }

    fn control_padding(&self) -> Insets {
        let scale = self.appearance().spacing_scale;
        let vertical = 6.0 + scale * 1.5;
        let horizontal = 10.0 + scale * 3.0;
        Insets::new(vertical, horizontal, vertical, horizontal)
    }

    fn spacing(&self) -> f32 {
        BASE_SPACING * self.appearance().spacing_scale
    }

    fn font_size(&self) -> f32 {
        BASE_FONT_SIZE * self.appearance().font_scale
    }

    fn corner_radius(&self) -> f32 {
        self.appearance().radius
    }

    fn animation_duration(&self) -> Duration {
        if self.appearance().animations {
            Duration::from_millis(150)
        } else {
            Duration::ZERO
        }
    }

    fn backdrop_blur(&self) -> f32 {
        self.appearance().backdrop_blur
    }

    fn surface_alpha(&self) -> f32 {
        let appearance = self.appearance();
        if matches!(appearance.glass, GlassPreset::Solid) {
            1.0
        } else {
            (appearance.glass_tint_alpha + 0.08).clamp(0.1, 1.0)
        }
    }

    fn glass_material(&self) -> GlassSpec {
        let appearance = self.appearance();
        if matches!(appearance.glass, GlassPreset::Solid) {
            return GlassSpec::SOLID;
        }
        appearance
            .glass
            .spec()
            .with_blur_radius(appearance.backdrop_blur)
            .with_tint_alpha(appearance.glass_tint_alpha)
            .with_refraction(appearance.glass_refraction)
            .with_chromatic(appearance.glass_chromatic)
    }
}

// ---------------------------------------------------------------------------
// Background work model
// ---------------------------------------------------------------------------

/// Values delivered from the worker pool to the UI thread.
enum TaskMessage {
    Progress(f32),
    Finished(u64),
    Cancelled,
}

/// Plain data owned by the UI thread; workers only capture the sender.
struct TaskDemo {
    pool: TaskPool,
    sender: RefCell<Option<UiSender<TaskMessage>>>,
    handle: RefCell<Option<TaskHandle<()>>>,
    progress: Property<f32>,
    status: Property<String>,
    busy: Cell<bool>,
}

impl TaskDemo {
    fn new() -> Self {
        Self {
            pool: TaskPool::new(2).expect("worker threads start"),
            sender: RefCell::new(None),
            handle: RefCell::new(None),
            progress: Property::new(0.0),
            status: Property::new("Idle — run the checksum job.".to_owned()),
            busy: Cell::new(false),
        }
    }

    fn start(&self) {
        if self.busy.replace(true) {
            return;
        }
        self.progress.set(0.0);
        self.status.set("Running on a worker thread…".to_owned());
        let Some(sender) = self.sender.borrow().clone() else {
            self.busy.set(false);
            self.status.set("No dispatcher attached yet.".to_owned());
            return;
        };

        let progress_sender = sender.clone();
        let finish_sender = sender;
        let handle = self.pool.spawn_with_progress(
            move |context| {
                const STEPS: u64 = 160;
                let mut checksum = 0u64;
                for step in 0..STEPS {
                    if context.is_cancelled() {
                        let _ = finish_sender.send(TaskMessage::Cancelled);
                        return;
                    }
                    // Stand-in for decoding, parsing, or network work.
                    std::thread::sleep(Duration::from_millis(10));
                    checksum = checksum.wrapping_add(step * step);
                    context.report_units(step + 1, STEPS);
                }
                let _ = finish_sender.send(TaskMessage::Finished(checksum));
            },
            move |progress| {
                let _ =
                    progress_sender.send(TaskMessage::Progress(progress.fraction().unwrap_or(0.0)));
            },
        );
        *self.handle.borrow_mut() = Some(handle);
    }

    fn cancel(&self) {
        if let Some(handle) = self.handle.borrow().as_ref() {
            handle.cancel();
            self.status.set("Cancelling…".to_owned());
        }
    }
}

// ---------------------------------------------------------------------------
// Application shell
// ---------------------------------------------------------------------------

/// Subscriptions and bindings owned by one mounted page. Dropping the value
/// disconnects the page's callbacks when its content is torn down.
struct MountedPage {
    _subscriptions: Vec<Subscription>,
    _bindings: Vec<Binding>,
    /// Keeps typed `PlacedComponent` instances (and their `BindingBag`s) alive
    /// for exactly as long as the page stays mounted.
    _guards: BindingBag,
    /// When true the page is never unmounted while inactive (see
    /// [`KEEP_ALIVE_PAGES`]); its content stays in the tree, hidden by the tab bar.
    keep_alive: bool,
}

struct StyleShowcase {
    runtime: UiRuntime,
    size: Size,
    chrome: WindowChromeState,
    appearance: Rc<RefCell<Appearance>>,
    scheme: Rc<RefCell<SystemColorScheme>>,
    dirty: Rc<Cell<bool>>,
    liquid_glass_toggle: Property<bool>,
    #[cfg(feature = "agent")]
    agent_observation_requested: Rc<Cell<bool>>,
    #[cfg(feature = "agent")]
    agent_report: Property<String>,
    toast_queue: Rc<RefCell<Vec<ToastTone>>>,
    toast_handle: Option<ToastHandle>,
    task_demo: Rc<TaskDemo>,
    task_dispatcher: Option<UiDispatcher<TaskMessage>>,
    file_dialog: Box<dyn FileDialog>,
    diagnostics: Property<String>,
    drop_zone: Option<drawen::WidgetId>,
    drop_status: Property<String>,
    // One lightweight empty host per tab; heavy content mounts on first
    // activation, so hidden pages cost no widgets, shaping, or image memory.
    page_hosts: Vec<drawen::WidgetId>,
    pages: Vec<Option<MountedPage>>,
    page_request: Rc<Cell<Option<usize>>>,
    /// The tab whose content is currently mounted and visible. Switching tabs
    /// unmounts this page (unless pinned) before mounting the requested one.
    active_page: Option<usize>,
    #[cfg(feature = "media")]
    media_import_requested: Rc<Cell<Option<MediaImport>>>,
    #[cfg(feature = "audio")]
    media_preview_frame: Option<drawen::WidgetId>,
    #[cfg(feature = "audio")]
    media_preview: Option<drawen::WidgetId>,
    #[cfg(feature = "audio")]
    audio_preview_parent: Option<drawen::WidgetId>,
    #[cfg(feature = "audio")]
    audio_preview: Option<drawen::WidgetId>,
    #[cfg(feature = "cubex")]
    cubex_mount: Option<drawen::WidgetId>,
    #[cfg(feature = "cubex")]
    cubex_view: Option<drawen::WidgetId>,
    #[cfg(feature = "cubex")]
    cubex_start_requested: Rc<Cell<bool>>,
    _bindings: Vec<Binding>,
    _subscriptions: Vec<Subscription>,
}

#[cfg(feature = "media")]
#[derive(Clone, Copy)]
enum MediaImport {
    Video,
    Audio,
}

impl StyleShowcase {
    #[allow(clippy::too_many_lines)]
    fn new(selected_tab: usize) -> Self {
        let size = valid_size(WINDOW_WIDTH, WINDOW_HEIGHT);
        let appearance = Rc::new(RefCell::new(Appearance::default()));
        let scheme = Rc::new(RefCell::new(SystemColorScheme::default()));
        let dirty = Rc::new(Cell::new(false));
        let liquid_glass_toggle =
            Property::new(matches!(appearance.borrow().glass, GlassPreset::Crystal));
        #[cfg(feature = "agent")]
        let agent_observation_requested = Rc::new(Cell::new(false));
        #[cfg(feature = "agent")]
        let agent_report = Property::new(
            "Press \"Capture semantic tree\" to inspect this retained UI through drawen-agent."
                .to_owned(),
        );
        let toast_queue = Rc::new(RefCell::new(Vec::new()));
        let task_demo = Rc::new(TaskDemo::new());
        let diagnostics = Property::new(
            "Interact with the lab — counters sample on every input event.".to_owned(),
        );
        let drop_status = Property::new(
            "No files dropped yet — drag a file over the window or click the zone.".to_owned(),
        );
        #[cfg(feature = "media")]
        let media_import_requested = Rc::new(Cell::new(None));
        #[cfg(feature = "cubex")]
        let cubex_start_requested = Rc::new(Cell::new(false));
        let chrome = WindowChromeState::new();
        let mut environment = UiEnvironment::from_dss(
            ShowcaseTheme {
                appearance: Rc::clone(&appearance),
                scheme: Rc::clone(&scheme),
            },
            SHOWCASE_DSS,
        )
        .expect("showcase DSS is valid");
        environment.use_system_fallback_fonts();
        environment.set_animations_enabled(appearance.borrow().animations);
        let frame = WindowFrame::new()
            .with_title_bar_height(TITLE_BAR_HEIGHT)
            .with_resize_border(7.0);
        let mut runtime = UiRuntime::with_environment(frame, environment);
        let root = runtime.root();
        let title_bar = TitleBar::new("Drawen Style Lab")
            .with_icon("◆")
            .with_subtitle("  the complete component and platform laboratory")
            .with_controls([
                WindowControl::Minimize,
                WindowControl::Maximize,
                WindowControl::ToggleFullscreen,
                WindowControl::Close,
            ])
            .with_state(chrome.clone())
            .with_style({
                let mut style = TitleBarStyle::default();
                style.height = TITLE_BAR_HEIGHT;
                style
            });
        runtime
            .append_child(root, title_bar)
            .expect("window frame exists");
        let root = runtime
            .append_child(root, ShowcaseShell::new(Rc::clone(&appearance)))
            .expect("window frame exists");
        let mut subscriptions = Vec::new();
        let mut bindings = Vec::new();

        let menu = MenuBar::new(["File", "Edit", "View", "Help"]);
        subscriptions.push(menu.activated().subscribe(|index| {
            let names = ["File", "Edit", "View", "Help"];
            println!("MenuBar: opened section \"{}\".", names[*index]);
        }));
        runtime
            .append_child(root, menu)
            .expect("showcase root exists");

        let toolbar = runtime
            .append_child(
                root,
                Toolbar::new().with_padding(Insets::new(6.0, 10.0, 6.0, 10.0)),
            )
            .expect("showcase root exists");
        for (label, message) in [
            ("+ New", "Created a new document."),
            ("Save", "State saved."),
            ("Undo", "Reverted the last action."),
            ("Settings", "Open the \"Theme\" tab."),
        ] {
            append_tool_button(&mut runtime, &mut subscriptions, toolbar, label, message);
        }
        let liquid_switch = Switch::with_checked(liquid_glass_toggle.get());
        bindings.push(runtime.bind(&liquid_switch.checked(), &liquid_glass_toggle));
        subscriptions.push(liquid_switch.toggled().subscribe({
            let appearance = Rc::clone(&appearance);
            let dirty = Rc::clone(&dirty);
            let liquid_glass_toggle = liquid_glass_toggle.clone();
            move |enabled| {
                liquid_glass_toggle.set(*enabled);
                let mut settings = appearance.borrow_mut();
                if *enabled {
                    let spec = GlassSpec::CRYSTAL;
                    settings.glass = GlassPreset::Crystal;
                    settings.backdrop_blur = spec.blur_radius;
                    settings.glass_tint_alpha = spec.tint_alpha;
                    settings.glass_refraction = spec.refraction;
                    settings.glass_chromatic = spec.chromatic;
                } else {
                    settings.glass = GlassPreset::Solid;
                    settings.glass_refraction = 0.0;
                    settings.glass_chromatic = 0.0;
                }
                dirty.set(true);
            }
        }));
        runtime
            .append_child(toolbar, liquid_switch)
            .expect("toolbar exists");
        append_label(
            &mut runtime,
            toolbar,
            "Liquid Glass",
            0.9,
            TextTone::Primary,
        );

        let mut tabs = TabBar::new([
            "Home", "Widgets", "Entry", "Data", "Layout", "Dock", "Media", "3D", "Theme", "DSS",
            "Layers", "Runtime", "Agents", "Servo", "Charts", "Tools", "Nav", "Inputs", "Extras",
            "Visuals", "Vector", "Studio",
        ]);
        tabs.set_selected(Some(selected_tab.min(PAGE_COUNT - 1)));
        let page_request = Rc::new(Cell::new(None));
        subscriptions.push(tabs.changed().subscribe({
            let page_request = Rc::clone(&page_request);
            move |index| {
                println!("TabBar: opened page {}.", index + 1);
                page_request.set(Some(*index));
            }
        }));
        let tabs = runtime
            .append_child(root, Styled::new(tabs).with_class("lab-tabs"))
            .expect("showcase root exists");

        // Pages mount lazily: every tab keeps an empty host so tab indices stay
        // stable, and the page's content is built only when it is first opened.
        // Snapshot mode therefore builds just the requested page.
        let mut page_hosts = Vec::with_capacity(PAGE_COUNT);
        for _ in 0..PAGE_COUNT {
            page_hosts.push(runtime.append_child(tabs, Page).expect("tab bar exists"));
        }

        runtime
            .append_child(root, StatusBar::new(Rc::clone(&appearance)))
            .expect("showcase root exists");

        let mut app = Self {
            runtime,
            size,
            chrome,
            appearance,
            scheme,
            dirty,
            liquid_glass_toggle,
            #[cfg(feature = "agent")]
            agent_observation_requested,
            #[cfg(feature = "agent")]
            agent_report,
            toast_queue,
            toast_handle: None,
            task_demo,
            task_dispatcher: None,
            file_dialog: Box::new(NoopFileDialog),
            diagnostics,
            drop_zone: None,
            drop_status,
            page_hosts,
            pages: (0..PAGE_COUNT).map(|_| None).collect(),
            page_request,
            active_page: None,
            #[cfg(feature = "media")]
            media_import_requested,
            #[cfg(feature = "audio")]
            media_preview_frame: None,
            #[cfg(feature = "audio")]
            media_preview: None,
            #[cfg(feature = "audio")]
            audio_preview_parent: None,
            #[cfg(feature = "audio")]
            audio_preview: None,
            #[cfg(feature = "cubex")]
            cubex_mount: None,
            #[cfg(feature = "cubex")]
            cubex_view: None,
            #[cfg(feature = "cubex")]
            cubex_start_requested,
            _bindings: bindings,
            _subscriptions: subscriptions,
        };
        app.mount_page(selected_tab.min(PAGE_COUNT - 1));
        app.layout(size);
        app
    }

    fn layout(&mut self, size: Size) {
        self.size = size;
        if let Ok(constraints) = Constraints::tight(size) {
            let _ = self.runtime.layout(constraints);
        }
    }

    /// Builds a page's content into its empty host on first activation.
    ///
    /// Hidden tabs keep only the lightweight host, so unopened pages cost no
    /// widgets, text shaping, or procedural images. Per-page subscriptions and
    /// bindings stay alive exactly as long as the page content does.
    #[allow(clippy::too_many_lines)]
    fn mount_page(&mut self, index: usize) {
        // Leaving a tab unmounts its page unless it is pinned keep-alive, so
        // only the active tab (plus any pinned pages) retains content.
        if let Some(previous) = self.active_page
            && previous != index
        {
            self.unmount_page(previous);
        }
        self.active_page = Some(index);
        if self.pages[index].is_some() {
            return;
        }
        let host = self.page_hosts[index];
        let mut subscriptions = Vec::new();
        let mut bindings = Vec::new();
        let mut guards = BindingBag::new();
        match index {
            0 => append_overview_page(&mut self.runtime, host),
            1 => append_components_page(&mut self.runtime, &mut subscriptions, host),
            2 => append_entry_page(&mut self.runtime, &mut subscriptions, &mut bindings, host),
            3 => append_data_page(&mut self.runtime, &mut subscriptions, host),
            4 => append_layout_page(&mut self.runtime, host),
            5 => append_workspace_page(&mut self.runtime, host),
            6 => {
                let previews = append_media_page(
                    &mut self.runtime,
                    &mut subscriptions,
                    #[cfg(feature = "media")]
                    &self.media_import_requested,
                    host,
                );
                #[cfg(feature = "audio")]
                {
                    let (frame, preview, audio_parent, audio) = previews;
                    self.media_preview_frame = Some(frame);
                    self.media_preview = Some(preview);
                    self.audio_preview_parent = Some(audio_parent);
                    self.audio_preview = Some(audio);
                }
                #[cfg(not(feature = "audio"))]
                let _ = previews;
            }
            7 => {
                #[cfg(feature = "cubex")]
                {
                    self.cubex_mount = Some(append_cubex_page(
                        &mut self.runtime,
                        &mut subscriptions,
                        &self.cubex_start_requested,
                        host,
                    ));
                }
                #[cfg(not(feature = "cubex"))]
                let _ = append_cubex_page(&mut self.runtime, &mut subscriptions, host);
            }
            8 => append_appearance_page(
                &mut self.runtime,
                &mut subscriptions,
                &mut bindings,
                &self.appearance,
                &self.scheme,
                &self.dirty,
                host,
            ),
            9 => append_dss_page(&mut self.runtime, host),
            10 => {
                self.toast_handle = Some(append_overlay_page(
                    &mut self.runtime,
                    &mut subscriptions,
                    &self.dirty,
                    &self.toast_queue,
                    host,
                ));
            }
            11 => append_runtime_page(
                &mut self.runtime,
                &mut subscriptions,
                &self.task_demo,
                &self.diagnostics,
                &mut bindings,
                host,
            ),
            12 => append_agent_page(
                &mut self.runtime,
                &mut subscriptions,
                #[cfg(feature = "agent")]
                &self.agent_observation_requested,
                #[cfg(feature = "agent")]
                &self.agent_report,
                host,
            ),
            13 => append_servo_page(&mut self.runtime, host),
            14 => append_charts_page(&mut self.runtime, &mut subscriptions, &mut bindings, host),
            15 => append_tooling_page(&mut self.runtime, &mut subscriptions, &mut bindings, host),
            16 => {
                append_navigation_page(&mut self.runtime, &mut subscriptions, &mut bindings, host);
            }
            17 => {
                self.drop_zone = Some(append_inputs_page(
                    &mut self.runtime,
                    &mut subscriptions,
                    &mut bindings,
                    &self.drop_status,
                    host,
                ));
            }
            18 => append_surfaces_page(&mut self.runtime, &mut subscriptions, &self.dirty, host),
            19 => append_visuals_page(&mut self.runtime, host),
            20 => append_vector_page(&mut self.runtime, host),
            21 => append_studio_page(
                &mut self.runtime,
                &mut subscriptions,
                &mut bindings,
                &mut guards,
                host,
            ),
            _ => unreachable!("page index is bounded by PAGE_COUNT"),
        }
        self.pages[index] = Some(MountedPage {
            _subscriptions: subscriptions,
            _bindings: bindings,
            _guards: guards,
            keep_alive: KEEP_ALIVE_PAGES.contains(&index),
        });
        self.runtime.invalidate_layout();
    }

    /// Tears down an inactive page: removes its content from the host (keeping
    /// the empty host so tab indices stay stable), drops its subscriptions and
    /// bindings, and clears the cross-page handles that pointed into it. A page
    /// pinned through [`KEEP_ALIVE_PAGES`] is left mounted.
    fn unmount_page(&mut self, index: usize) {
        let Some(page) = self.pages[index].take() else {
            return;
        };
        if page.keep_alive {
            self.pages[index] = Some(page);
            return;
        }
        self.clear_page_handles(index);
        let host = self.page_hosts[index];
        let children = self
            .runtime
            .children(host)
            .map(<[drawen::WidgetId]>::to_vec)
            .unwrap_or_default();
        for child in children {
            let _ = self.runtime.remove_subtree(child);
        }
        // `page` drops here, disconnecting the page's callbacks.
        self.runtime.invalidate_layout();
    }

    /// Resets the app-level handles that reference widgets inside `index`, so a
    /// torn-down page never leaves a stale `WidgetId` behind.
    fn clear_page_handles(&mut self, index: usize) {
        match index {
            #[cfg(feature = "audio")]
            6 => {
                self.media_preview_frame = None;
                self.media_preview = None;
                self.audio_preview_parent = None;
                self.audio_preview = None;
            }
            #[cfg(feature = "cubex")]
            7 => {
                self.cubex_mount = None;
                self.cubex_view = None;
            }
            10 => self.toast_handle = None,
            17 => self.drop_zone = None,
            _ => {}
        }
    }

    #[cfg(feature = "cubex")]
    fn start_cubex_demo(&mut self) -> bool {
        if !self.cubex_start_requested.replace(false) || self.cubex_view.is_some() {
            return false;
        }
        let Some(mount) = self.cubex_mount else {
            return false;
        };
        let frame = self
            .runtime
            .append_child(mount, FixedHeight::new(470.0))
            .expect("CubeX mount remains in the showcase tree");
        let view = self
            .runtime
            .append_child(frame, cubex_demo_view())
            .expect("CubeX frame remains in the showcase tree");
        self.cubex_view = Some(view);
        self.runtime.invalidate_layout();
        true
    }

    /// Delivers worker results on the UI thread; returns true when anything
    /// arrived. The progress property binding damages the bar by itself.
    fn drain_tasks(&mut self) -> bool {
        let Some(dispatcher) = &self.task_dispatcher else {
            return false;
        };
        let messages = dispatcher.drain();
        if messages.is_empty() {
            return false;
        }
        for message in messages {
            match message {
                TaskMessage::Progress(fraction) => {
                    self.task_demo.progress.set(fraction);
                }
                TaskMessage::Finished(checksum) => {
                    self.task_demo.busy.set(false);
                    self.task_demo
                        .status
                        .set(format!("Done · checksum {checksum}"));
                }
                TaskMessage::Cancelled => {
                    self.task_demo.busy.set(false);
                    self.task_demo.status.set("Cancelled.".to_owned());
                }
            }
        }
        true
    }

    /// Samples the runtime's frame diagnostics into the watched readout
    /// property. Equal reports are silent; a changed report invalidates
    /// through the watch installed when the page mounted.
    fn capture_diagnostics(&mut self) {
        let stats = self.runtime.stats();
        let damage = match self.runtime.frame_damage() {
            FrameDamage::Full => "full frame".to_owned(),
            FrameDamage::Region(rect) => format!(
                "region {:.0}×{:.0} at ({:.0}, {:.0})",
                rect.size.width(),
                rect.size.height(),
                rect.origin.x,
                rect.origin.y
            ),
            FrameDamage::Regions(regions) => format!("{} disjoint regions", regions.len()),
            FrameDamage::Unchanged => "unchanged (retained frame)".to_owned(),
        };
        let fallback = self
            .runtime
            .environment()
            .text_shaper()
            .system_fallback_stats();
        let text_cache = stats.last_text_cache();
        let text = format!(
            "layout passes: {} · paint passes: {}\nlast layout: {} µs{}\nlast paint: {} µs · {} commands{}\nframe damage: {}\nsystem fallback: {} faces indexed · {} loaded ({} KiB) · {} chars memoized\ntext cache: {} layouts · {} KiB · {} hits / {} misses / {} evictions",
            stats.layout_passes(),
            stats.paint_passes(),
            stats.last_layout_time().as_micros(),
            if stats.last_layout_reused() {
                " (reused)"
            } else {
                ""
            },
            stats.last_paint_time().as_micros(),
            stats.last_paint_command_count(),
            if stats.last_paint_reused() {
                " (reused)"
            } else {
                ""
            },
            damage,
            fallback.discovered_faces,
            fallback.loaded_faces,
            fallback.loaded_bytes / 1024,
            fallback.coverage_entries,
            text_cache.entries,
            text_cache.retained_bytes / 1024,
            text_cache.hits,
            text_cache.misses,
            text_cache.evictions,
        );
        self.diagnostics.set(text);
    }

    #[cfg(feature = "audio")]
    fn import_media(&mut self, import: MediaImport) {
        let options = drawen::platform::FileDialogOptions::new()
            .with_title(match import {
                MediaImport::Video => "Import video with audio into Drawen Style Lab",
                MediaImport::Audio => "Import audio into Drawen Style Lab",
            })
            .with_filter(
                match import {
                    MediaImport::Video => "Video",
                    MediaImport::Audio => "Audio",
                },
                match import {
                    MediaImport::Video => ["mp4", "mkv", "webm", "mov", "avi"].as_slice(),
                    MediaImport::Audio => ["mp3", "flac", "wav", "ogg", "m4a", "aac"].as_slice(),
                }
                .iter()
                .copied(),
            );
        let Some(path) = self.file_dialog.pick_file(&options) else {
            return;
        };

        match import {
            MediaImport::Video => {
                let (Some(frame), Some(preview)) = (self.media_preview_frame, self.media_preview)
                else {
                    return;
                };
                match Video::open_paleo_audio(&path) {
                    Ok(video) => {
                        self.runtime
                            .remove_subtree(preview)
                            .expect("media preview remains in the showcase tree");
                        self.media_preview = Some(
                            self.runtime
                                .append_child(frame, video)
                                .expect("media preview frame remains in the showcase tree"),
                        );
                        self.runtime.invalidate_layout();
                    }
                    Err(error) => eprintln!("Could not open {}: {error}", path.display()),
                }
            }
            MediaImport::Audio => {
                let (Some(parent), Some(preview)) = (self.audio_preview_parent, self.audio_preview)
                else {
                    return;
                };
                match AudioPlayer::open(&path) {
                    Ok(player) => {
                        self.runtime
                            .remove_subtree(preview)
                            .expect("audio preview remains in the showcase tree");
                        self.audio_preview = Some(
                            self.runtime
                                .append_child(parent, player)
                                .expect("media card remains in the showcase tree"),
                        );
                        self.runtime.invalidate_layout();
                    }
                    Err(error) => eprintln!("Could not open {}: {error}", path.display()),
                }
            }
        }
    }

    #[cfg(all(feature = "media", not(feature = "audio")))]
    #[allow(clippy::unused_self)] // mirrors the audio-enabled signature
    fn import_media(&mut self, _: MediaImport) {
        eprintln!(
            "Audio playback is disabled. Run `cargo run -p drawen --example style_showcase --features audio`."
        );
    }
}

impl WindowApplication for StyleShowcase {
    fn window_options(&self) -> WindowOptions {
        WindowOptions::new("Drawen — Style Lab / Complete Gallery", self.size)
            .with_decorations(false)
            .with_resizable(true)
            .with_min_size(valid_size(720.0, 520.0))
    }

    fn attach_clipboard(&mut self, clipboard: Box<dyn Clipboard>) {
        self.runtime.set_clipboard(clipboard);
    }

    fn attach_file_dialog(&mut self, dialog: Box<dyn FileDialog>) {
        self.file_dialog = dialog;
    }

    fn attach_waker(&mut self, waker: WindowWaker) {
        let (dispatcher, sender) = UiDispatcher::new(move || waker.wake());
        *self.task_demo.sender.borrow_mut() = Some(sender);
        self.task_dispatcher = Some(dispatcher);
    }

    #[allow(clippy::too_many_lines)]
    fn window_event(&mut self, event: WindowEvent) -> WindowAction {
        match event {
            WindowEvent::CloseRequested => WindowAction::Exit,
            WindowEvent::Resized(size) => {
                self.layout(size);
                WindowAction::RequestRedraw
            }
            WindowEvent::Maximized(maximized) => {
                self.chrome.set_maximized(maximized);
                WindowAction::RequestRedraw
            }
            WindowEvent::Fullscreen(fullscreen) => {
                self.chrome.set_fullscreen(fullscreen);
                WindowAction::RequestRedraw
            }
            WindowEvent::Input(event) => {
                let _ = self.runtime.dispatch_event(&event);
                if let Some(index) = self.page_request.replace(None) {
                    self.mount_page(index);
                }
                #[cfg(feature = "cubex")]
                let cubex_started = self.start_cubex_demo();
                self.drain_tasks();
                let toasts: Vec<ToastTone> = self.toast_queue.borrow_mut().drain(..).collect();
                if !toasts.is_empty() {
                    for tone in toasts {
                        let message = match tone {
                            ToastTone::Info => "Queued · informational",
                            ToastTone::Success => "Queued · success",
                            ToastTone::Warning => "Queued · warning",
                            ToastTone::Danger => "Queued · danger",
                            _ => "Queued",
                        };
                        if let Some(handle) = &self.toast_handle {
                            let _ = handle.show(Toast::new(message).with_tone(tone));
                        }
                    }
                    self.runtime.invalidate_paint();
                }
                #[cfg(feature = "agent")]
                if self.agent_observation_requested.replace(false) {
                    let snapshot = drawen::agent::Agent::new().observe(&self.runtime);
                    self.agent_report
                        .set(compact_agent_report(&snapshot.to_text()));
                }
                #[cfg(feature = "media")]
                if let Some(import) = self.media_import_requested.replace(None) {
                    self.import_media(import);
                }
                if self.dirty.replace(false) {
                    let (animations, is_liquid) = {
                        let settings = self.appearance.borrow();
                        (
                            settings.animations,
                            matches!(settings.glass, GlassPreset::Crystal),
                        )
                    };
                    self.liquid_glass_toggle.set(is_liquid);
                    self.runtime
                        .environment_mut()
                        .set_animations_enabled(animations);
                    self.runtime.invalidate_layout();
                }
                self.capture_diagnostics();
                let mut action = WindowAction::None;
                for command in self.runtime.take_window_commands() {
                    action = action_for(command);
                }
                if action == WindowAction::None
                    && (self.runtime.take_redraw_request() || {
                        #[cfg(feature = "cubex")]
                        {
                            cubex_started
                        }
                        #[cfg(not(feature = "cubex"))]
                        {
                            false
                        }
                    })
                {
                    WindowAction::RequestRedraw
                } else {
                    action
                }
            }
            // Lifecycle changes only affect whether a frame is worth drawing;
            // the platform asks for a redraw when content becomes visible.
            WindowEvent::Visible(_) | WindowEvent::Minimized(_) | WindowEvent::Occluded(_) => {
                WindowAction::None
            }
            WindowEvent::HoveredFile(path) => {
                if let Some(id) = self.drop_zone
                    && let Some(zone) = self.runtime.widget_mut_as::<DropZone>(id)
                {
                    zone.set_dragging(true);
                }
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
                self.drop_status
                    .set(format!("Dragging over window: {name}"));
                self.runtime.invalidate_paint();
                WindowAction::RequestRedraw
            }
            WindowEvent::HoveredFileCancelled => {
                if let Some(id) = self.drop_zone
                    && let Some(zone) = self.runtime.widget_mut_as::<DropZone>(id)
                {
                    zone.set_dragging(false);
                }
                self.drop_status.set(
                    "Drag cancelled — drop a file over the window or click the zone.".to_owned(),
                );
                self.runtime.invalidate_paint();
                WindowAction::RequestRedraw
            }
            WindowEvent::DroppedFile(path) => {
                let accepted = if let Some(id) = self.drop_zone
                    && let Some(zone) = self.runtime.widget_mut_as::<DropZone>(id)
                {
                    zone.drop_files(vec![path.clone()])
                } else {
                    Vec::new()
                };
                if accepted.is_empty() {
                    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
                    self.drop_status.set(format!(
                        "Ignored {name} (accepted: .png, .jpg, .svg, .webp)"
                    ));
                } else {
                    let names: Vec<_> = accepted
                        .iter()
                        .map(|p| p.file_name().and_then(|n| n.to_str()).unwrap_or("file"))
                        .collect();
                    self.drop_status
                        .set(format!("Dropped: {}", names.join(", ")));
                }
                self.runtime.invalidate_paint();
                WindowAction::RequestRedraw
            }
            WindowEvent::RedrawRequested => {
                self.drain_tasks();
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

    fn color_scheme_changed(&mut self, scheme: SystemColorScheme) -> WindowAction {
        // Store the delivered scheme; `ShowcaseTheme` reads it live, so when
        // "Follow system" is on the whole tree restyles without a rebuild.
        *self.scheme.borrow_mut() = scheme;
        self.runtime.invalidate_layout();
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

    fn tick(&mut self, delta: Duration) -> bool {
        self.runtime.tick(delta)
    }

    fn next_frame_in(&self) -> Option<Duration> {
        self.runtime.next_frame_in()
    }
}

/// Menu bar, quick actions, tabbed content area, and status bar.
struct ShowcaseShell {
    appearance: Rc<RefCell<Appearance>>,
}

impl ShowcaseShell {
    fn new(appearance: Rc<RefCell<Appearance>>) -> Self {
        Self { appearance }
    }
}

impl Widget for ShowcaseShell {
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
        let (menu, menu_layout) = context
            .layout_child(
                0,
                Constraints::loose(valid_size(size.width(), MENU_MAX_HEIGHT)),
            )
            .expect("shell menu exists");
        let menu_height = menu_layout.size().height().min(size.height());

        let remaining = (size.height() - menu_height).max(0.0);
        let (toolbar, toolbar_layout) = context
            .layout_child(
                1,
                Constraints::loose(valid_size(size.width(), TOOLBAR_MAX_HEIGHT.min(remaining))),
            )
            .expect("shell toolbar exists");
        let toolbar_height = toolbar_layout.size().height().min(remaining);

        let status_height =
            STATUS_HEIGHT.min((size.height() - menu_height - toolbar_height).max(0.0));
        let tabs_height = (size.height() - menu_height - toolbar_height - status_height).max(0.0);
        let (tabs, _) = context
            .layout_child(2, tight(size.width(), tabs_height))
            .expect("shell tabs exists");
        let (status, _) = context
            .layout_child(3, tight(size.width(), status_height))
            .expect("shell status exists");

        LayoutResult::with_children(
            size,
            vec![
                ChildLayout::new(menu, Point::ZERO),
                ChildLayout::new(toolbar, Point::new(0.0, menu_height)),
                ChildLayout::new(tabs, Point::new(0.0, menu_height + toolbar_height)),
                ChildLayout::new(
                    status,
                    Point::new(0.0, menu_height + toolbar_height + tabs_height),
                ),
            ],
        )
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        if !theme.glass_material().is_glass() {
            context.fill_rect(bounds, theme.background());
            return;
        }
        // In glass / liquid-glass mode paint a rich chromatic backdrop across
        // the entire window so every card, dialog, menu, tooltip, and sidebar
        // visibly refracts and blurs real color behind it.
        let is_dark = self.appearance.borrow().preset.is_dark();
        let stops = if is_dark {
            vec![
                GradientStop::new(0.0, Color::rgba8(10, 22, 42, 255)),
                GradientStop::new(0.35, Color::rgba8(24, 28, 68, 255)),
                GradientStop::new(0.7, Color::rgba8(56, 22, 66, 255)),
                GradientStop::new(1.0, Color::rgba8(12, 46, 58, 255)),
            ]
        } else {
            vec![
                GradientStop::new(0.0, Color::rgba8(219, 234, 254, 255)),
                GradientStop::new(0.35, Color::rgba8(237, 233, 254, 255)),
                GradientStop::new(0.7, Color::rgba8(252, 231, 243, 255)),
                GradientStop::new(1.0, Color::rgba8(204, 251, 241, 255)),
            ]
        };
        context.fill_rounded_gradient(bounds, 0.0, Gradient::linear(135.0, stops));
        let alpha: u8 = if is_dark { 110 } else { 140 };
        for (cx, cy, r, rgb) in [
            (0.18, 0.28, 0.42, [20, 184, 166]),
            (0.82, 0.24, 0.40, [139, 92, 246]),
            (0.54, 0.80, 0.46, [236, 72, 153]),
        ] {
            let glow = Gradient::radial(vec![
                GradientStop::new(0.0, Color::rgba8(rgb[0], rgb[1], rgb[2], alpha)),
                GradientStop::new(1.0, Color::rgba8(rgb[0], rgb[1], rgb[2], 0)),
            ])
            .with_center(cx, cy)
            .with_radius(r);
            context.fill_rounded_gradient(bounds, 0.0, glow);
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// A tab page that paints the theme background behind a scrollable child.
struct Page;

impl Widget for Page {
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
        let mut children = Vec::new();
        if context.child_count() == 1 {
            let (id, _) = context
                .layout_child(0, tight(size.width(), size.height()))
                .expect("page scroll child exists");
            children.push(ChildLayout::new(id, Point::ZERO));
        }
        LayoutResult::with_children(size, children)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        if !theme.glass_material().is_glass() {
            context.fill_rect(bounds, theme.background());
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }

    fn clips_children(&self) -> bool {
        true
    }
}

/// Vertical stack with a real gap and optional padding.
struct VStack {
    gap: f32,
    padding: Insets,
}

impl VStack {
    const fn new(gap: f32) -> Self {
        Self {
            gap,
            padding: Insets::ZERO,
        }
    }

    const fn with_padding(mut self, padding: Insets) -> Self {
        self.padding = padding;
        self
    }
}

impl Widget for VStack {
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
        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width()
        } else {
            constraints.min().width()
        };
        let inner_width = (width - self.padding.horizontal()).max(0.0);
        let mut cursor = self.padding.top;
        let mut widest: f32 = 0.0;
        let mut children = Vec::with_capacity(context.child_count());
        for index in 0..context.child_count() {
            let (id, layout) = context
                .layout_child(
                    index,
                    Constraints::loose(valid_size(inner_width, f32::INFINITY)),
                )
                .expect("stack child index is valid");
            let child = layout.size();
            children.push(ChildLayout::new(id, Point::new(self.padding.left, cursor)));
            cursor += child.height();
            if index + 1 < context.child_count() {
                cursor += self.gap;
            }
            widest = widest.max(child.width());
        }
        let content_width = if max.width().is_finite() {
            width
        } else {
            widest + self.padding.horizontal()
        };
        let height = (cursor + self.padding.bottom).max(0.0);
        LayoutResult::with_children(
            constraints.constrain(valid_size(content_width, height)),
            children,
        )
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// Horizontal stack. In `equal` mode children receive equal-width cells.
struct HStack {
    gap: f32,
    equal: bool,
}

impl HStack {
    const fn new(gap: f32) -> Self {
        Self { gap, equal: false }
    }

    const fn with_equal(mut self, equal: bool) -> Self {
        self.equal = equal;
        self
    }
}

impl Widget for HStack {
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
        let max = constraints.max();
        let count = context.child_count();
        let total_gap = if count > 1 {
            self.gap * usize_to_f32(count - 1)
        } else {
            0.0
        };
        let width = if max.width().is_finite() {
            max.width()
        } else {
            constraints.min().width()
        };
        let cell_width = if self.equal && count > 0 {
            ((width - total_gap) / usize_to_f32(count)).max(0.0)
        } else {
            width
        };
        let mut children = Vec::with_capacity(count);
        let mut cursor = 0.0;
        let mut height: f32 = 0.0;
        for index in 0..count {
            let child_width = if self.equal { cell_width } else { width };
            let (id, layout) = context
                .layout_child(
                    index,
                    Constraints::loose(valid_size(child_width, f32::INFINITY)),
                )
                .expect("row child index is valid");
            let origin_x = if self.equal {
                usize_to_f32(index) * (cell_width + self.gap)
            } else {
                cursor
            };
            children.push(ChildLayout::new(id, Point::new(origin_x, 0.0)));
            height = height.max(layout.size().height());
            cursor = origin_x + layout.size().width() + self.gap;
        }
        let content_width = if self.equal || max.width().is_finite() {
            width
        } else {
            (cursor - self.gap).max(0.0)
        };
        LayoutResult::with_children(
            constraints.constrain(valid_size(content_width, height)),
            children,
        )
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// A theme-aware card surface with one content child.
struct SurfaceCard {
    elevation: f32,
}

impl SurfaceCard {
    const fn new(elevation: f32) -> Self {
        Self { elevation }
    }
}

impl Widget for SurfaceCard {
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
        let theme = context.environment().theme();
        let padding = (theme.spacing() * 2.0).max(14.0);
        let max = constraints.max();
        let child_max = valid_size(
            (max.width() - padding * 2.0).max(0.0),
            (max.height() - padding * 2.0).max(0.0),
        );
        let mut children = Vec::new();
        let child_size = if context.child_count() == 1 {
            let (id, layout) = context
                .layout_child(0, Constraints::loose(child_max))
                .expect("card content exists");
            children.push(ChildLayout::new(id, Point::new(padding, padding)));
            layout.size()
        } else {
            Size::ZERO
        };
        LayoutResult::with_children(
            constraints.constrain(valid_size(
                child_size.width() + padding * 2.0,
                child_size.height() + padding * 2.0,
            )),
            children,
        )
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        let radius = theme.corner_radius() * 1.35;
        let material = theme.glass_material();
        if material.is_glass() {
            let spec = material
                .with_elevation(self.elevation)
                .with_tint_alpha(theme.surface_alpha().min(material.tint_alpha));
            paint_glass_surface_with_tint(
                context,
                bounds,
                radius,
                theme.raised_surface(),
                spec,
                theme,
            );
        } else {
            context.draw_elevation(bounds, radius, self.elevation, theme.shadow_color());
            let fill = tint_surface(theme.raised_surface(), theme.elevation_tint(self.elevation));
            context.fill_rounded_rect(bounds, radius, fill);
            context.stroke_rounded_rect(bounds, radius, 1.0, theme.border());
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// Gives its single child a fixed height while keeping the available width.
struct FixedHeight {
    height: f32,
}

impl FixedHeight {
    const fn new(height: f32) -> Self {
        Self { height }
    }
}

impl Widget for FixedHeight {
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
        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width()
        } else {
            constraints.min().width().max(320.0)
        };
        let height = self.height.min(max.height().max(0.0));
        let mut children = Vec::new();
        if context.child_count() == 1 {
            let (id, _) = context
                .layout_child(0, tight(width, height))
                .expect("fixed-height child exists");
            children.push(ChildLayout::new(id, Point::ZERO));
        }
        LayoutResult::with_children(valid_size(width, height), children)
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// Caps the width offered to its single child, keeping the child's natural
/// height. Used to keep calendars and numeric fields at a readable size.
struct MaxWidth {
    width: f32,
}

impl MaxWidth {
    const fn new(width: f32) -> Self {
        Self { width }
    }
}

impl Widget for MaxWidth {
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
        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width().min(self.width)
        } else {
            self.width
        };
        let mut children = Vec::new();
        let child_size = if context.child_count() == 1 {
            let (id, layout) = context
                .layout_child(0, Constraints::loose(valid_size(width, max.height())))
                .expect("max-width child exists");
            children.push(ChildLayout::new(id, Point::ZERO));
            layout.size()
        } else {
            Size::ZERO
        };
        LayoutResult::with_children(constraints.constrain(child_size), children)
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// Theme-aware text and presentation widgets
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextTone {
    Primary,
    Muted,
    OnAccent,
}

impl TextTone {
    fn color(self, environment: &UiEnvironment) -> Color {
        let theme = environment.theme();
        match self {
            Self::Primary => theme.foreground(),
            Self::Muted => theme.muted_foreground(),
            Self::OnAccent => theme.accent_foreground(),
        }
    }
}

/// Text that reshapes against the live theme font and color during layout.
struct Label {
    text: String,
    scale: f32,
    tone: TextTone,
    memo: MemoText,
}

impl Label {
    fn new(text: impl Into<String>, scale: f32, tone: TextTone) -> Self {
        Self {
            text: text.into(),
            scale,
            tone,
            memo: MemoText::default(),
        }
    }
}

impl Widget for Label {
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
        let environment = context.environment();
        let max = constraints.max();
        let wrap = max.width().is_finite().then_some(max.width());
        let layout = self.memo.resolve(
            environment,
            &self.text,
            self.scale,
            self.tone.color(environment),
            wrap,
        );
        LayoutResult::new(constraints.constrain(layout.size()))
    }

    fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
        if let Some(layout) = &self.memo.layout {
            context.draw_text(layout.clone(), bounds.origin);
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// Live, clipped report text over a shared `Property<String>`.
///
/// Like [`Label`], this readout reshapes against the live semantic theme,
/// which the standard [`Text`] widget's fixed color cannot follow. The string
/// itself is application state: the page installs `runtime.watch_layout` on
/// the property, so every changed write invalidates by itself — no manual
/// cache, dirty flag, or region bookkeeping. Equal writes are silent.
struct LiveText {
    text: Property<String>,
    memo: MemoText,
}

impl LiveText {
    fn new(text: Property<String>) -> Self {
        Self {
            text,
            memo: MemoText::default(),
        }
    }
}

impl Widget for LiveText {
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
        self.text.with(|text| {
            self.memo.resolve_live(
                context.environment(),
                text,
                0.82,
                context.environment().theme().foreground(),
                Some((size.width() - 24.0).max(0.0)),
            );
        });
        LayoutResult::new(size)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        context.fill_rounded_rect(
            bounds,
            environment.theme().corner_radius(),
            environment.theme().surface(),
        );
        context.stroke_rounded_rect(
            bounds,
            environment.theme().corner_radius(),
            1.0,
            environment.theme().border(),
        );
        if let Some(layout) = &self.memo.layout {
            context.draw_text(
                layout.clone(),
                Point::new(bounds.origin.x + 12.0, bounds.origin.y + 12.0),
            );
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }

    fn clips_children(&self) -> bool {
        true
    }
}

/// A row of rounded pill chips with theme-tinted accent fills.
struct Chips {
    labels: Vec<&'static str>,
    memos: Vec<MemoText>,
    chip_widths: Vec<f32>,
    height: f32,
}

impl Chips {
    fn new(labels: &[&'static str]) -> Self {
        Self {
            labels: labels.to_vec(),
            memos: Vec::new(),
            chip_widths: Vec::new(),
            height: 0.0,
        }
    }
}

impl Widget for Chips {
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
        let environment = context.environment();
        let theme = environment.theme();
        let padding = theme.spacing() * 1.4;
        let gap = theme.spacing() * 0.75;
        self.memos.resize_with(self.labels.len(), MemoText::default);
        self.chip_widths.clear();
        let mut total = 0.0;
        for (index, label) in self.labels.iter().enumerate() {
            let layout = self.memos[index].resolve(environment, label, 0.84, theme.accent(), None);
            let width = layout.size().width() + padding;
            total += width + gap;
            self.chip_widths.push(width);
        }
        if !self.labels.is_empty() {
            total -= gap;
        }
        self.height = (theme.font_size() * 1.9).max(24.0);
        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width()
        } else {
            total
        };
        LayoutResult::new(constraints.constrain(valid_size(width, self.height)))
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        let gap = theme.spacing() * 0.75;
        let radius = self.height / 2.0;
        let mut cursor = 0.0;
        for ((memo, width), _) in self.memos.iter().zip(&self.chip_widths).zip(&self.labels) {
            let chip = Rect::new(
                Point::new(bounds.origin.x + cursor, bounds.origin.y),
                valid_size(*width, self.height),
            );
            context.fill_rounded_rect(chip, radius, theme.accent().with_alpha(0.14));
            context.stroke_rounded_rect(chip, radius, 1.0, theme.accent().with_alpha(0.34));
            if let Some(layout) = &memo.layout {
                let text_height = layout.size().height();
                context.draw_text(
                    layout.clone(),
                    Point::new(
                        chip.origin.x + (chip.size.width() - layout.size().width()) / 2.0,
                        chip.origin.y + (self.height - text_height) / 2.0,
                    ),
                );
            }
            cursor += width + gap;
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// A compact dashboard metric.
struct StatCard {
    value: &'static str,
    caption: &'static str,
    value_memo: MemoText,
    caption_memo: MemoText,
}

impl StatCard {
    fn new(value: &'static str, caption: &'static str) -> Self {
        Self {
            value,
            caption,
            value_memo: MemoText::default(),
            caption_memo: MemoText::default(),
        }
    }
}

impl Widget for StatCard {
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
        let environment = context.environment();
        let theme = environment.theme();
        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width()
        } else {
            180.0
        };
        let height = (theme.font_size() * 4.4).max(86.0);
        let wrap = Some((width - 28.0).max(0.0));
        self.value_memo
            .resolve(environment, self.value, 1.9, theme.accent(), wrap);
        self.caption_memo.resolve(
            environment,
            self.caption,
            0.84,
            theme.muted_foreground(),
            wrap,
        );
        LayoutResult::new(constraints.constrain(valid_size(width, height)))
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        let radius = theme.corner_radius() * 1.2;
        context.fill_rounded_rect(bounds, radius, theme.surface());
        context.stroke_rounded_rect(bounds, radius, 1.0, theme.border());
        let padding = 14.0;
        if let Some(layout) = &self.value_memo.layout {
            context.draw_text(
                layout.clone(),
                Point::new(bounds.origin.x + padding, bounds.origin.y + padding),
            );
        }
        if let Some(layout) = &self.caption_memo.layout {
            context.draw_text(
                layout.clone(),
                Point::new(
                    bounds.origin.x + padding,
                    bounds.origin.y + bounds.size.height() - padding - layout.size().height(),
                ),
            );
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// Live palette preview painted from the current semantic theme.
struct PalettePreview;

impl Widget for PalettePreview {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width()
        } else {
            360.0
        };
        let height = constraints.constrain(valid_size(width, 96.0)).height();
        LayoutResult::new(valid_size(width, height))
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        let radius = theme.corner_radius();
        context.fill_rounded_rect(bounds, radius, theme.surface());
        context.stroke_rounded_rect(bounds, radius, 1.0, theme.border());

        let entries = [
            ("background", theme.background()),
            ("surface", theme.surface()),
            ("raised", theme.raised_surface()),
            ("control", theme.control_background()),
            ("accent", theme.accent()),
            ("text", theme.foreground()),
        ];
        let gap = 8.0;
        let inset = 12.0;
        let available = (bounds.size.width() - inset * 2.0 - gap * 5.0).max(0.0);
        let cell = (available / 6.0).max(0.0);
        for (index, (label, color)) in entries.iter().enumerate() {
            let x = bounds.origin.x + inset + usize_to_f32(index) * (cell + gap);
            let swatch = Rect::new(
                Point::new(x, bounds.origin.y + inset),
                valid_size(cell, 42.0),
            );
            context.fill_rounded_rect(swatch, (radius * 0.7).max(4.0), *color);
            context.stroke_rounded_rect(swatch, (radius * 0.7).max(4.0), 1.0, theme.border());
            let text = layout_text(
                environment,
                label,
                0.72,
                theme.muted_foreground(),
                Some(cell),
            );
            context.draw_text(
                text.clone(),
                Point::new(
                    x + (cell - text.size().width()) / 2.0,
                    bounds.origin.y + inset + 48.0,
                ),
            );
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// Settings row
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum Metric {
    FontSize,
    Spacing,
    Radius,
    Accent,
    Preset,
    Animation,
    Backdrop,
    Glass,
    GlassTint,
    GlassRefraction,
    GlassChromatic,
}

impl Metric {
    fn text(self, appearance: &Appearance) -> String {
        match self {
            Self::FontSize => format!("{:.1} px", BASE_FONT_SIZE * appearance.font_scale),
            Self::Spacing => format!("{:.1} px", BASE_SPACING * appearance.spacing_scale),
            Self::Radius => format!("{:.0} px", appearance.radius),
            Self::Accent => format!(
                "{} · {:.0}°",
                accent_name(appearance.accent_hue),
                appearance.accent_hue
            ),
            Self::Preset => appearance.preset.label().to_owned(),
            Self::Animation => {
                if appearance.animations {
                    "Smooth".to_owned()
                } else {
                    "Instant".to_owned()
                }
            }
            Self::Backdrop => {
                if appearance.backdrop_blur > 0.0 {
                    format!("{:.0} px", appearance.backdrop_blur)
                } else {
                    "Off".to_owned()
                }
            }
            Self::Glass => appearance.glass.label().to_owned(),
            Self::GlassTint => format!("{:.0}%", appearance.glass_tint_alpha * 100.0),
            Self::GlassRefraction => {
                if appearance.glass_refraction > 0.0 {
                    format!("{:.1} px", appearance.glass_refraction)
                } else {
                    "Off".to_owned()
                }
            }
            Self::GlassChromatic => {
                if appearance.glass_chromatic > 0.0 {
                    format!("{:.2} px", appearance.glass_chromatic)
                } else {
                    "Off".to_owned()
                }
            }
        }
    }

    fn swatch(self, appearance: &Appearance) -> Option<Color> {
        match self {
            Self::Accent => Some(accent_color(
                appearance.preset.is_dark(),
                appearance.accent_hue,
            )),
            _ => None,
        }
    }
}

/// Title / description / live value header above one control.
struct FormRow {
    title: String,
    description: Option<String>,
    metric: Option<Metric>,
    static_metric: Option<String>,
    appearance: Option<Rc<RefCell<Appearance>>>,
    align_end: bool,
    stretch: bool,
    title_memo: MemoText,
    description_memo: MemoText,
    metric_memo: MemoText,
    metric_swatch: Option<Color>,
    title_height: f32,
    description_y: f32,
    metric_x: f32,
}

impl FormRow {
    fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            description: None,
            metric: None,
            static_metric: None,
            appearance: None,
            align_end: false,
            stretch: true,
            title_memo: MemoText::default(),
            description_memo: MemoText::default(),
            metric_memo: MemoText::default(),
            metric_swatch: None,
            title_height: 0.0,
            description_y: 0.0,
            metric_x: 0.0,
        }
    }

    fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    fn with_metric(mut self, metric: Metric, appearance: Rc<RefCell<Appearance>>) -> Self {
        self.metric = Some(metric);
        self.appearance = Some(appearance);
        self
    }

    fn with_static_metric(mut self, metric: impl Into<String>) -> Self {
        self.static_metric = Some(metric.into());
        self
    }

    const fn align_end(mut self) -> Self {
        self.align_end = true;
        self
    }

    const fn without_stretch(mut self) -> Self {
        self.stretch = false;
        self
    }
}

impl Widget for FormRow {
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
        let environment = context.environment();
        let theme = environment.theme();
        let max = constraints.max();
        let width = if max.width().is_finite() {
            max.width()
        } else {
            constraints.min().width().max(320.0)
        };

        let appearance = self.appearance.as_ref().map(|value| *value.borrow());
        let metric_text = self
            .metric
            .zip(appearance)
            .map(|(metric, appearance)| metric.text(&appearance))
            .or_else(|| self.static_metric.clone());

        let mut metric_width = 0.0;
        self.metric_swatch = None;
        if let Some(text) = metric_text {
            let layout =
                self.metric_memo
                    .resolve_live(environment, &text, 0.86, theme.accent(), None);
            metric_width = layout.size().width();
            self.metric_swatch = self
                .metric
                .zip(appearance)
                .and_then(|(metric, appearance)| metric.swatch(&appearance));
        }
        let metric_space = if self.metric_memo.layout.is_some() {
            metric_width + 26.0
        } else {
            0.0
        };
        self.metric_x = (width - metric_width).max(0.0);

        let title_wrap = (width - metric_space).max(0.0);
        let title = self.title_memo.resolve(
            environment,
            &self.title,
            1.0,
            theme.foreground(),
            Some(title_wrap),
        );
        self.title_height = title.size().height();

        self.description_y = self.title_height;
        if let Some(description) = &self.description {
            let layout = self.description_memo.resolve(
                environment,
                description,
                0.84,
                theme.muted_foreground(),
                Some(width),
            );
            self.description_y += 3.0;
            self.title_height += 3.0 + layout.size().height();
        }

        let gap = theme.spacing() * 0.9;
        let child_y = self.title_height + gap;
        let child_max_height = if max.height().is_finite() {
            (max.height() - child_y).max(0.0)
        } else {
            f32::INFINITY
        };
        let child_constraints = if self.stretch {
            Constraints::new(valid_size(width, 0.0), valid_size(width, child_max_height))
                .expect("stretched form constraints are valid")
        } else {
            Constraints::loose(valid_size(width, child_max_height))
        };
        let mut children = Vec::new();
        let mut total = self.title_height;
        if context.child_count() == 1 {
            let (id, layout) = context
                .layout_child(0, child_constraints)
                .expect("form control exists");
            let child = layout.size();
            let x = if self.align_end && width.is_finite() {
                (width - child.width()).max(0.0)
            } else {
                0.0
            };
            children.push(ChildLayout::new(id, Point::new(x, child_y)));
            total = child_y + child.height();
        }
        LayoutResult::with_children(constraints.constrain(valid_size(width, total)), children)
    }

    fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
        if let Some(layout) = &self.title_memo.layout {
            context.draw_text(layout.clone(), bounds.origin);
        }
        if let Some(layout) = &self.metric_memo.layout {
            let mut x = bounds.origin.x + self.metric_x;
            if let Some(color) = self.metric_swatch {
                let swatch = Rect::new(
                    Point::new(x - 18.0, bounds.origin.y + (self.title_height - 11.0) / 2.0),
                    valid_size(11.0, 11.0),
                );
                context.fill_rounded_rect(swatch, 3.0, color);
                x += 0.0;
            }
            context.draw_text(layout.clone(), Point::new(x, bounds.origin.y));
        }
        if let Some(layout) = &self.description_memo.layout {
            context.draw_text(
                layout.clone(),
                Point::new(bounds.origin.x, bounds.origin.y + self.description_y),
            );
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// Page content: overview
// ---------------------------------------------------------------------------

/// Rich hero banner combining an `OKLab` gradient, rounded path clipping, and
/// procedural vector artwork (orbital arcs, smooth cubic wave ribbons, dashed
/// reticle, and glowing accent nodes). Follows the live theme and accent hue.
#[allow(clippy::struct_field_names)]
struct HeroBanner {
    eyebrow_memo: MemoText,
    title_memo: MemoText,
    subtitle_memo: MemoText,
}

impl HeroBanner {
    fn new() -> Self {
        Self {
            eyebrow_memo: MemoText::default(),
            title_memo: MemoText::default(),
            subtitle_memo: MemoText::default(),
        }
    }
}

impl Widget for HeroBanner {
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
        let environment = context.environment();
        let theme = environment.theme();
        let width = available_size(constraints).width();
        let text_width = (width * 0.62 - 56.0).max(220.0);
        let accent = theme.accent();
        self.eyebrow_memo.resolve(
            environment,
            "DRAWEN UI  ·  0.7+  ·  RETAINED GRAPHICS",
            0.78,
            accent,
            Some(text_width),
        );
        self.title_memo.resolve(
            environment,
            "Drawen Style Lab",
            2.45,
            theme.foreground(),
            Some(text_width),
        );
        self.subtitle_memo.resolve(
            environment,
            "A complete component & graphics laboratory: live semantic themes, antialiased vector paths, OKLab gradients, 3D software rendering, docking, media, and modern input controls — all in one frugal retained tree.",
            0.98,
            theme.muted_foreground(),
            Some(text_width),
        );
        LayoutResult::new(valid_size(width, 206.0))
    }

    #[allow(clippy::too_many_lines)]
    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        let radius = theme.corner_radius_xl();
        let corners = ShapeCorners::uniform(radius).with_squircle(3.2);
        let accent = theme.accent();
        let surface = theme.surface();
        let bg = theme.background();
        let is_dark = theme.foreground().red > 0.5;

        // Subtle analytic elevation shadow beneath the banner.
        context.draw_elevation(bounds, corners, 8.0, theme.shadow_color());

        // Rich diagonal OKLab gradient base.
        let deep = if is_dark {
            bg.mix_oklab(surface, 0.55)
        } else {
            surface.mix_oklab(accent, 0.06)
        };
        let glow = if is_dark {
            surface.mix_oklab(accent, 0.22)
        } else {
            surface.mix_oklab(accent, 0.16)
        };
        let secondary = hsl(
            (accent_hue_approx(accent) + 52.0) % 360.0,
            0.68,
            if is_dark { 0.58 } else { 0.48 },
        );

        let gradient = Gradient::linear(
            135.0,
            vec![
                GradientStop::new(0.0, deep),
                GradientStop::new(0.58, deep.mix_oklab(glow, 0.52)),
                GradientStop::new(1.0, glow.mix_oklab(secondary, 0.22)),
            ],
        )
        .with_space(GradientSpace::Oklab);
        context.fill_rounded_gradient(bounds, corners, gradient);

        // Vector artwork clipped cleanly inside the rounded banner.
        context.with_rounded_clip(bounds, corners, |ctx| {
            let cx = bounds.right() - 185.0;
            let cy = bounds.origin.y + bounds.size.height() * 0.52;

            // Soft radial ambient circles behind the orbital motif.
            ctx.fill_circle(
                Point::new(cx, cy),
                170.0,
                accent.with_alpha(if is_dark { 0.09 } else { 0.11 }),
            );
            ctx.fill_circle(
                Point::new(cx + 88.0, cy - 58.0),
                110.0,
                secondary.with_alpha(0.10),
            );

            // Flowing cubic Bézier wave ribbons across the lower right.
            let mut wave1 = Path::new();
            wave1
                .move_to(Point::new(
                    bounds.origin.x + bounds.size.width() * 0.34,
                    bounds.bottom() + 4.0,
                ))
                .cubic_to(
                    Point::new(
                        bounds.origin.x + bounds.size.width() * 0.52,
                        bounds.bottom() - 62.0,
                    ),
                    Point::new(
                        bounds.origin.x + bounds.size.width() * 0.72,
                        bounds.bottom() + 8.0,
                    ),
                    Point::new(bounds.right() + 6.0, bounds.bottom() - 88.0),
                )
                .line_to(Point::new(bounds.right() + 6.0, bounds.bottom() + 6.0))
                .close();
            ctx.fill_path(
                Arc::new(wave1),
                accent.with_alpha(if is_dark { 0.10 } else { 0.08 }),
            );

            let mut wave2 = Path::new();
            wave2
                .move_to(Point::new(
                    bounds.origin.x + bounds.size.width() * 0.42,
                    bounds.bottom() + 2.0,
                ))
                .cubic_to(
                    Point::new(
                        bounds.origin.x + bounds.size.width() * 0.60,
                        bounds.bottom() - 96.0,
                    ),
                    Point::new(
                        bounds.origin.x + bounds.size.width() * 0.78,
                        bounds.bottom() - 18.0,
                    ),
                    Point::new(bounds.right() + 6.0, bounds.bottom() - 134.0),
                );
            ctx.stroke_path(
                Arc::new(wave2),
                StrokeStyle::new(1.75).with_cap(LineCap::Round),
                accent.with_alpha(if is_dark { 0.42 } else { 0.35 }),
            );

            // Concentric orbital rings & gauge arcs.
            let center = Point::new(cx, cy);
            ctx.stroke_circle(
                center,
                118.0,
                StrokeStyle::new(1.0).with_dash([5.0, 7.0], 0.0),
                theme
                    .foreground()
                    .with_alpha(if is_dark { 0.14 } else { 0.16 }),
            );
            ctx.stroke_circle(
                center,
                84.0,
                StrokeStyle::new(1.25),
                accent.with_alpha(if is_dark { 0.25 } else { 0.24 }),
            );
            ctx.stroke_arc(
                center,
                84.0,
                -1.15,
                2.35,
                StrokeStyle::new(3.5).with_cap(LineCap::Round),
                accent.with_alpha(0.90),
            );
            ctx.stroke_arc(
                center,
                60.0,
                0.65,
                3.20,
                StrokeStyle::new(2.5).with_cap(LineCap::Round),
                secondary.with_alpha(0.85),
            );
            ctx.stroke_arc(
                center,
                38.0,
                -2.6,
                1.95,
                StrokeStyle::new(2.0).with_cap(LineCap::Round),
                theme
                    .foreground()
                    .with_alpha(if is_dark { 0.45 } else { 0.38 }),
            );

            // Intersecting rotated orbital ellipses.
            ctx.with_translation(center, |c| {
                c.with_rotation(-0.48, |r| {
                    let size = valid_size(144.0, 48.0);
                    r.stroke_ellipse(
                        Rect::new(Point::new(-72.0, -24.0), size),
                        StrokeStyle::new(1.25),
                        accent.with_alpha(0.32),
                    );
                });
                c.with_rotation(0.62, |r| {
                    let size = valid_size(136.0, 44.0);
                    r.stroke_ellipse(
                        Rect::new(Point::new(-68.0, -22.0), size),
                        StrokeStyle::new(1.25),
                        secondary.with_alpha(0.30),
                    );
                });
            });

            // Orbiting vector nodes.
            for (angle, dist, r_dot, color) in [
                (-1.15_f32, 84.0_f32, 4.5_f32, accent),
                (1.20_f32, 84.0_f32, 3.5_f32, accent),
                (0.65_f32, 60.0_f32, 4.0_f32, secondary),
                (3.85_f32, 60.0_f32, 3.0_f32, secondary),
                (
                    -0.42_f32,
                    118.0_f32,
                    3.5_f32,
                    theme.foreground().with_alpha(0.75),
                ),
            ] {
                let p = Point::new(cx + angle.cos() * dist, cy + angle.sin() * dist);
                ctx.fill_circle(p, r_dot + 3.0, color.with_alpha(0.22));
                ctx.fill_circle(p, r_dot, color);
            }

            // Crisp diamond core mark at center.
            let mut diamond = Path::new();
            diamond
                .move_to(Point::new(cx, cy - 16.0))
                .line_to(Point::new(cx + 16.0, cy))
                .line_to(Point::new(cx, cy + 16.0))
                .line_to(Point::new(cx - 16.0, cy))
                .close();
            let diamond_arc = Arc::new(diamond);
            ctx.fill_path(Arc::clone(&diamond_arc), accent.with_alpha(0.28));
            ctx.stroke_path(
                diamond_arc,
                StrokeStyle::new(2.0).with_join(LineJoin::Round),
                accent,
            );
            ctx.fill_circle(center, 3.5, theme.foreground());
        });

        // Subtle crisp border framing the banner.
        context.stroke_rounded_rect(
            bounds,
            corners,
            1.0,
            theme.border().mix_oklab(accent, 0.28).with_alpha(0.65),
        );

        // Typography inside left column.
        let x = bounds.origin.x + 28.0;
        let mut y = bounds.origin.y + 30.0;
        if let Some(layout) = &self.eyebrow_memo.layout {
            context.draw_text(layout.clone(), Point::new(x, y));
            y += layout.size().height() + 10.0;
        }
        if let Some(layout) = &self.title_memo.layout {
            context.draw_text(layout.clone(), Point::new(x, y));
            y += layout.size().height() + 10.0;
        }
        if let Some(layout) = &self.subtitle_memo.layout {
            context.draw_text(layout.clone(), Point::new(x, y));
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// Rough HSL hue extraction from an RGB color so procedural accents harmonize
/// with whatever live palette or desktop color scheme is active.
fn accent_hue_approx(c: Color) -> f32 {
    let max = c.red.max(c.green).max(c.blue);
    let min = c.red.min(c.green).min(c.blue);
    let delta = max - min;
    if delta < 1e-4 {
        return 190.0;
    }
    let hue = if (max - c.red).abs() < 1e-4 {
        ((c.green - c.blue) / delta).rem_euclid(6.0)
    } else if (max - c.green).abs() < 1e-4 {
        (c.blue - c.red) / delta + 2.0
    } else {
        (c.red - c.green) / delta + 4.0
    };
    hue * 60.0
}

fn append_overview_page(runtime: &mut UiRuntime, tabs: drawen::WidgetId) {
    let stack = append_scroll_page(runtime, tabs);

    runtime
        .append_child(stack, HeroBanner::new())
        .expect("overview stack exists");

    let stats_row = runtime
        .append_child(stack, HStack::new(14.0).with_equal(true))
        .expect("overview stack exists");
    for (value, caption) in [
        ("21", "showcase pages"),
        ("70+", "widgets & primitives"),
        ("3+", "live & system palettes"),
    ] {
        runtime
            .append_child(stats_row, StatCard::new(value, caption))
            .expect("stats row exists");
    }

    runtime
        .append_child(
            stack,
            Chips::new(&[
                "Vector paths",
                "OKLab gradients",
                "Live palette",
                "Retained tree",
                "Frame damage",
                "EN / RU input",
                "Headless snapshots",
            ]),
        )
        .expect("overview stack exists");

    let palette_card = append_card(
        runtime,
        stack,
        "Palette",
        "Every color below is read from the current theme. Open the \"Theme\" page to change them or follow the desktop.",
    );
    runtime
        .append_child(palette_card, PalettePreview)
        .expect("palette card exists");

    let map_card = append_card(
        runtime,
        stack,
        "Capability map",
        "Each page demonstrates one area of the library. Everything below is live — click, type, drag, and scroll.",
    );
    for line in [
        "Widgets — text editing, selectable labels, choice controls, buttons, status widgets, alerts, expanders.",
        "Entry — NumberInput, RangeSlider, Autocomplete, DatePicker, and one-way Property bindings.",
        "Data — TreeView, VirtualList (10,000 rows), VirtualTable, ListView, and the zoomable ImageViewer.",
        "Layout — Splitter, Row / Column / Stack / Align / Padding / SizedBox, and horizontal scrolling.",
        "Dock — DockArea with a serializable panel model, tabs, and draggable splits.",
        "Media — Video and AudioPlayer with configurable controls, plus frame-based AnimatedImage.",
        "3D — CubeXView: Minecraft-style voxel diorama with wgpu 4x MSAA (automatic CPU fallback), TextureArray, AO, shadows, and fog.",
        "Theme — live semantic theme, desktop color-scheme sync, palette, typography, density, radius, motion.",
        "DSS — scoped stylesheet: custom properties, calc(), combinators, pseudo-classes, !important.",
        "Layers — Tooltip, Popover, Menu, Modal, CommandPalette, SplitButton, and refined ToastHost cards.",
        "Runtime — TaskPool background work with a UiDispatcher, plus live frame-damage diagnostics.",
        "Charts & Tools — Plot, gauges, heatmaps, TreeTable, PropertyGrid, LogView, DiffView, editable CodeView.",
        "Inputs — SearchField, MultiSelect, TagInput, PinInput, PasswordField, KeybindInput, Knob, GradientEditor, DropZone.",
        "Visuals & Vector — design tokens, elevation, squircles, smooth vector curves, Path clips, arcs, and ImageFilter.",
    ] {
        append_label(runtime, map_card, line, 0.9, TextTone::Muted);
    }

    let atlas = append_card(
        runtime,
        stack,
        "Raster and typography",
        "The image is drawn through the display list, and labels are reshaped when the theme changes.",
    );
    runtime
        .append_child(atlas, Image::with_size(drawen_logo(), 72.0, 72.0))
        .expect("atlas card exists");
    append_label(
        runtime,
        atlas,
        "Logo · 16×16 RGBA · scales without losing paint commands",
        0.86,
        TextTone::Muted,
    );
}

// ---------------------------------------------------------------------------
// Page content: components
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_lines)]
fn append_components_page(
    runtime: &mut UiRuntime,
    subscriptions: &mut Vec<Subscription>,
    tabs: drawen::WidgetId,
) {
    let stack = append_scroll_page(runtime, tabs);

    let text_card = append_card(
        runtime,
        stack,
        "Text",
        "Single-line and multiline editing, plus selectable read-only labels. Type in any language — missing scripts fall back to the system fonts.",
    );
    let field = TextField::with_text("Hello, Drawen! Edit this text.");
    subscriptions.push(
        field
            .changed()
            .subscribe(|text| println!("TextField: {text}")),
    );
    append_form(
        runtime,
        text_card,
        FormRow::new("Single-line field").with_description(
            "Click the field and start typing — the caret, selection, and IME work as expected.",
        ),
        field,
    );

    let editor = TextEdit::with_text(
        "This is a multiline TextEdit.\nCheck line wrapping, selection, and scrolling.\nEnglish text: The quick brown fox jumps over the lazy dog.\nUnicode text: Ελληνικά · 日本語 · العربية · हिन्दी · 한국어.",
    );
    subscriptions.push(
        editor
            .changed()
            .subscribe(|text| println!("TextEdit: {} characters", text.chars().count())),
    );
    append_form(
        runtime,
        text_card,
        FormRow::new("Multiline editor").with_description(
            "TextEdit reuses TextField's grapheme navigation, undo, and clipboard behavior.",
        ),
        editor,
    );
    append_form(
        runtime,
        text_card,
        FormRow::new("Selectable label").with_description(
            "Drag to select, double-click a word, Ctrl+C copies to the OS clipboard, Ctrl+A selects all.",
        ),
        Text::styled(
            "Drawen keeps a retained widget tree: select this sentence and copy it with Ctrl+C — the text reaches the native clipboard.",
            TextStyle::new(BASE_FONT_SIZE, Color::rgba8(148, 163, 184, 255)),
        )
        .selectable(),
    );

    let choice_card = append_card(
        runtime,
        stack,
        "Choice",
        "Checkboxes, switches, lists, segments, and sliders — every element reads the same theme.",
    );
    let checkbox = append_form(
        runtime,
        choice_card,
        FormRow::new("Checkbox")
            .with_description("A binary state with focus and keyboard activation."),
        Checkbox::with_checked(true),
    );
    append_label(
        runtime,
        checkbox,
        "Show hover hints",
        0.96,
        TextTone::Primary,
    );
    append_form(
        runtime,
        choice_card,
        FormRow::new("Switch")
            .with_description("Applies a setting immediately.")
            .align_end()
            .without_stretch(),
        Switch::with_checked(true),
    );
    let mut dropdown = Dropdown::new(["Auto", "Compact", "Roomy"]);
    dropdown.set_selected(Some(0));
    subscriptions.push(
        dropdown
            .changed()
            .subscribe(|index| println!("Dropdown: selected option {index}")),
    );
    let dropdown_popup = dropdown.popup();
    let dropdown = append_form(
        runtime,
        choice_card,
        FormRow::new("Dropdown").with_description(
            "The list floats below the field; arrows highlight, Enter or a click commits.",
        ),
        dropdown,
    );
    runtime
        .append_child(dropdown, dropdown_popup)
        .expect("dropdown exists");
    let segments = SegmentedControl::new(["Left", "Center", "Right"]).with_selected(1);
    subscriptions.push(
        segments
            .changed()
            .subscribe(|index| println!("SegmentedControl: segment {index}")),
    );
    append_form(
        runtime,
        choice_card,
        FormRow::new("Segmented control")
            .with_description("Mutually exclusive options on one line."),
        segments,
    );
    let slider = Slider::with_value(0.0, 100.0, 64.0);
    subscriptions.push(
        slider
            .changed()
            .subscribe(|value| println!("Slider: {value:.0}%")),
    );
    append_form(
        runtime,
        choice_card,
        FormRow::new("Slider")
            .with_description("A continuous range with keyboard control.")
            .with_static_metric("64%"),
        slider,
    );

    let radio_card = append_card(
        runtime,
        stack,
        "Radio buttons",
        "RadioGroup stores the selected value separately from the widgets and emits a signal.",
    );
    let group = RadioGroup::new();
    group.set_selected(&"All");
    subscriptions.push(
        group
            .changed()
            .subscribe(|value| println!("RadioGroup: {}", *value)),
    );
    let radio_row = runtime
        .append_child(
            radio_card,
            FormRow::new("Notifications")
                .with_description("Select one option — the others reset automatically."),
        )
        .expect("radio card exists");
    let radios = runtime
        .append_child(radio_row, VStack::new(7.0))
        .expect("radio row exists");
    for option in ["All", "Important", "None"] {
        let radio = runtime
            .append_child(radios, RadioButton::new(group.clone(), option))
            .expect("radio stack exists");
        append_label(runtime, radio, option, 0.96, TextTone::Primary);
    }

    let action_card = append_card(
        runtime,
        stack,
        "Actions and status",
        "Standard buttons, indicators, badges, avatars, and semantic alerts.",
    );
    let actions = runtime
        .append_child(action_card, HStack::new(10.0))
        .expect("action card exists");
    for (label, message) in [
        ("Primary", "Primary action"),
        ("Secondary", "Secondary action"),
        ("Danger", "Dangerous action"),
    ] {
        append_button(runtime, subscriptions, actions, label, message);
    }
    append_form(
        runtime,
        action_card,
        FormRow::new("Progress").with_static_metric("72%"),
        ProgressBar::with_progress(0.72),
    );
    let indicators = runtime
        .append_child(action_card, HStack::new(18.0))
        .expect("action card exists");
    runtime
        .append_child(indicators, Spinner::new().with_diameter(28.0))
        .expect("indicator row exists");
    runtime
        .append_child(indicators, Skeleton::new().with_size(170.0, 18.0))
        .expect("indicator row exists");
    runtime
        .append_child(
            indicators,
            Avatar::new()
                .with_diameter(42.0)
                .with_initials("TR")
                .with_status(AvatarStatus::Online)
                .with_label("Drawen"),
        )
        .expect("indicator row exists");

    let badges = runtime
        .append_child(action_card, HStack::new(8.0))
        .expect("action card exists");
    for (tone, text) in [
        (BadgeTone::Neutral, "Neutral"),
        (BadgeTone::Accent, "Accent"),
        (BadgeTone::Success, "Success"),
        (BadgeTone::Warning, "Warning"),
        (BadgeTone::Danger, "Error"),
    ] {
        append_badge(runtime, badges, tone, text);
    }

    let variants_card = append_card(
        runtime,
        stack,
        "Button variants",
        "Buttons resolve background, hover, and press colors from the theme; local builders override geometry and state without breaking the palette.",
    );
    let variants = runtime
        .append_child(variants_card, HStack::new(10.0))
        .expect("variants card exists");
    let disabled = Button::new().with_enabled(false);
    let disabled = runtime
        .append_child(variants, disabled)
        .expect("variants row exists");
    append_label(runtime, disabled, "Disabled", 0.96, TextTone::Muted);
    let pill = Button::new().with_corner_radius(20.0);
    subscriptions.push(pill.activated().subscribe(|()| println!("Pill button.")));
    let pill = runtime
        .append_child(variants, pill)
        .expect("variants row exists");
    append_label(runtime, pill, "Pill radius", 0.96, TextTone::Primary);
    let roomy = Button::new().with_padding(Insets::new(12.0, 26.0, 12.0, 26.0));
    subscriptions.push(roomy.activated().subscribe(|()| println!("Roomy button.")));
    let roomy = runtime
        .append_child(variants, roomy)
        .expect("variants row exists");
    append_label(runtime, roomy, "Roomy padding", 0.96, TextTone::Primary);

    let surfaces_card = append_card(
        runtime,
        stack,
        "Card surfaces",
        "Card is the standard raised container: rounded surface, border, padding, and a soft multi-layer shadow. CardStyle overrides elevation and padding locally.",
    );
    let surfaces = runtime
        .append_child(surfaces_card, HStack::new(14.0).with_equal(true))
        .expect("surfaces card exists");
    let plain = runtime
        .append_child(surfaces, Card::new())
        .expect("surfaces row exists");
    append_label(
        runtime,
        plain,
        "Default card · elevation 6 · padding 12",
        0.9,
        TextTone::Muted,
    );
    let raised = runtime
        .append_child(
            surfaces,
            Card::new().with_style({
                let mut style = CardStyle::default();
                style.surface = SurfaceStyle {
                    padding: Some(Insets::all(16.0)),
                    ..SurfaceStyle::default()
                };
                style.elevation = 16.0;
                style.shadow_color = None;
                style
            }),
        )
        .expect("surfaces row exists");
    append_label(
        runtime,
        raised,
        "CardStyle · elevation 16 · padding 16",
        0.9,
        TextTone::Muted,
    );

    let alert_card = append_card(
        runtime,
        stack,
        "Notifications",
        "Alert uses the theme's semantic colors: accent, success, warning, and danger.",
    );
    for (tone, title, message) in [
        (
            AlertTone::Info,
            "Information",
            "Theme tokens pick up the new accent automatically.",
        ),
        (
            AlertTone::Success,
            "Done",
            "Appearance changes apply without restarting the application.",
        ),
        (
            AlertTone::Warning,
            "Warning",
            "A very small radius can reduce the readability of borders.",
        ),
        (
            AlertTone::Danger,
            "Error",
            "This is how a destructive action looks in the current palette.",
        ),
    ] {
        runtime
            .append_child(
                alert_card,
                Alert::new()
                    .with_tone(tone)
                    .with_title(title)
                    .with_message(message),
            )
            .expect("alert card exists");
    }

    let expander_card = append_card(
        runtime,
        stack,
        "Expandable sections",
        "Expander keeps its body in the tree but excludes it from layout, paint, and hit testing while collapsed.",
    );
    let expander = runtime
        .append_child(
            expander_card,
            Expander::new("Advanced options").with_expanded(true),
        )
        .expect("expander card exists");
    let body = runtime
        .append_child(expander, VStack::new(8.0))
        .expect("expander exists");
    append_label(
        runtime,
        body,
        "A section can contain any child widgets: forms, lists, and tables.",
        0.92,
        TextTone::Muted,
    );
    append_label(
        runtime,
        body,
        "Space and Enter toggle the state, as in native dialogs.",
        0.92,
        TextTone::Muted,
    );
}

// ---------------------------------------------------------------------------
// Page content: data entry
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_lines)]
fn append_entry_page(
    runtime: &mut UiRuntime,
    subscriptions: &mut Vec<Subscription>,
    bindings: &mut Vec<Binding>,
    tabs: drawen::WidgetId,
) {
    let stack = append_scroll_page(runtime, tabs);

    let numeric_card = append_card(
        runtime,
        stack,
        "Numeric entry",
        "NumberInput clamps to its range and steps with the arrows; RangeSlider keeps two thumbs ordered on one track.",
    );
    let number = NumberInput::new()
        .with_range(0.0, 240.0)
        .with_step(0.5)
        .with_value(42.0);
    subscriptions.push(
        number
            .changed()
            .subscribe(|value| println!("NumberInput: {value:.1}")),
    );
    let number_row = runtime
        .append_child(
            numeric_card,
            FormRow::new("NumberInput")
                .with_description("Type a value, use the steppers, or press ArrowUp/ArrowDown. Out-of-range input clamps on commit. Range 0–240, step 0.5.")
                .without_stretch(),
        )
        .expect("numeric card exists");
    let number_width = runtime
        .append_child(number_row, MaxWidth::new(220.0))
        .expect("quantity row exists");
    runtime
        .append_child(number_width, number)
        .expect("max-width wrapper exists");

    let range = RangeSlider::new()
        .with_range(0.0, 100.0)
        .with_value(20.0, 80.0);
    subscriptions.push(range.changed().subscribe(|(lower, upper)| {
        println!("RangeSlider: {lower:.0} – {upper:.0}");
    }));
    append_form(
        runtime,
        numeric_card,
        FormRow::new("RangeSlider")
            .with_description("Drag either thumb; it stops at the other. ArrowDown/Up pick a thumb, ArrowLeft/Right step it."),
        range,
    );

    let autocomplete_card = append_card(
        runtime,
        stack,
        "Autocomplete",
        "An editable combobox: typing filters options into a floating suggestion list measured only while open.",
    );
    let cities = Autocomplete::new([
        "Amsterdam",
        "Berlin",
        "Lisbon",
        "London",
        "Paris",
        "Prague",
        "Seoul",
        "Singapore",
        "Stockholm",
        "Sydney",
        "Tokyo",
        "Toronto",
        "Vienna",
        "Warsaw",
        "Zurich",
        "Москва",
        "Новосибирск",
        "Санкт-Петербург",
    ])
    .with_placeholder("Search cities…");
    subscriptions.push(cities.selected().subscribe(|index| {
        println!("Autocomplete: committed option {index}");
    }));
    let popup = cities.popup();
    let cities = append_form(
        runtime,
        autocomplete_card,
        FormRow::new("City").with_description(
            "ArrowUp/ArrowDown move the highlight; Enter or a click commits; Escape closes.",
        ),
        cities,
    );
    runtime
        .append_child(cities, popup)
        .expect("autocomplete exists");

    let calendar_card = append_card(
        runtime,
        stack,
        "Calendar",
        "DatePicker never reads the platform clock — the application supplies the initial date. Weeks start on Monday.",
    );
    let picker = DatePicker::with_month(2026, 11)
        .with_value(Date::new(2026, 11, 27).expect("demo date is valid"));
    subscriptions.push(picker.changed().subscribe(|date| {
        println!(
            "DatePicker: {}",
            date.map_or_else(|| "<none>".to_owned(), |date| date.to_string())
        );
    }));
    let picker_row = runtime
        .append_child(
            calendar_card,
            FormRow::new("Deadline")
                .with_description("Header arrows and PageUp/PageDown page months; arrow keys walk days and weeks; Enter selects.")
                .without_stretch(),
        )
        .expect("calendar card exists");
    let picker_width = runtime
        .append_child(picker_row, MaxWidth::new(340.0))
        .expect("deadline row exists");
    runtime
        .append_child(picker_width, picker)
        .expect("max-width wrapper exists");

    let binding_card = append_card(
        runtime,
        stack,
        "Live bindings",
        "Property + runtime.bind is a thin one-way copy that wakes redraws — no callbacks, no dependency graph. Drag the slider: the progress bar follows through a binding alone.",
    );
    let drive = Slider::with_value(0.0, 100.0, 64.0);
    let drive_value = drive.value();
    append_form(
        runtime,
        binding_card,
        FormRow::new("Drive").with_description("The source property."),
        drive,
    );
    let follower = ProgressBar::with_progress(0.64);
    bindings.push(runtime.bind(&follower.progress(), &drive_value));
    append_form(
        runtime,
        binding_card,
        FormRow::new("Follower")
            .with_description("ProgressBar.progress() bound to the slider's value."),
        follower,
    );

    let source = NumberInput::new()
        .with_range(0.0, 1_000.0)
        .with_step(1.0)
        .with_value(128.0);
    let source_value = source.value();
    let source_row = runtime
        .append_child(
            binding_card,
            FormRow::new("Source")
                .with_description("Edit this field…")
                .without_stretch(),
        )
        .expect("binding card exists");
    let source_width = runtime
        .append_child(source_row, MaxWidth::new(220.0))
        .expect("source row exists");
    runtime
        .append_child(source_width, source)
        .expect("max-width wrapper exists");
    let mirror = NumberInput::new()
        .with_range(0.0, 1_000.0)
        .with_step(1.0)
        .with_value(128.0);
    bindings.push(runtime.bind(&mirror.value(), &source_value));
    let mirror_row = runtime
        .append_child(
            binding_card,
            FormRow::new("Mirror (one-way)")
                .with_description("…and the mirror updates. Editing the mirror does not write back: bindings are one-way by design.")
                .without_stretch(),
        )
        .expect("binding card exists");
    let mirror_width = runtime
        .append_child(mirror_row, MaxWidth::new(220.0))
        .expect("mirror row exists");
    runtime
        .append_child(mirror_width, mirror)
        .expect("max-width wrapper exists");

    let validation_card = append_card(
        runtime,
        stack,
        "Validated form",
        "Form and FormField provide a shared rhythm, accessible required state, and a hint-or-error line. Validation remains ordinary application state.",
    );
    let form = runtime
        .append_child(validation_card, Form::new().with_spacing(14.0))
        .expect("validation card exists");
    let name_error = Property::new(None::<String>);
    let name_field = FormField::new()
        .with_label("Display name")
        .with_required(true)
        .with_hint("Use at least three characters.");
    bindings.push(runtime.bind_layout(&name_field.error(), &name_error));
    let name_field = runtime.append_child(form, name_field).expect("form exists");
    let name_width = runtime
        .append_child(name_field, SizedBox::new(None, None))
        .expect("form field exists");
    let name = TextField::with_text("Ada Lovelace");
    subscriptions.push(name.changed().subscribe(move |value| {
        let value = value.trim();
        name_error.set(
            (value.chars().count() < 3)
                .then(|| "Display name must contain at least three characters.".to_owned()),
        );
    }));
    runtime
        .append_child(name_width, name)
        .expect("name field wrapper exists");
}

// ---------------------------------------------------------------------------
// Page content: data views
// ---------------------------------------------------------------------------

/// Ten thousand log rows backed by plain data, never by widgets.
struct LogSource;

impl VirtualDataSource for LogSource {
    fn row_count(&self) -> usize {
        10_000
    }

    fn row_key(&self, row: usize) -> u64 {
        row as u64
    }

    fn row_text(&self, row: usize, buffer: &mut String) {
        use std::fmt::Write;
        write!(
            buffer,
            "[{row:05}] event=frame.commit channel=render severity=info"
        )
        .expect("writing to a String cannot fail");
    }

    fn label(&self) -> Option<String> {
        Some("Render log".to_owned())
    }
}

/// Five thousand table rows with four typed columns.
struct SceneTable;

impl VirtualTableSource for SceneTable {
    fn row_count(&self) -> usize {
        5_000
    }

    fn row_key(&self, row: usize) -> u64 {
        row as u64
    }

    fn column_count(&self) -> usize {
        4
    }

    fn column_title(&self, column: usize) -> String {
        ["ID", "Name", "Kind", "Score"][column].to_owned()
    }

    fn column_width(&self, column: usize) -> f32 {
        [80.0, 240.0, 180.0, 100.0][column]
    }

    fn cell_text(&self, row: usize, column: usize) -> String {
        match column {
            0 => format!("{row:05}"),
            1 => format!("node-{:04}", row % 1_000),
            2 => ["Mesh", "Light", "Camera", "Material"][row % 4].to_owned(),
            _ => format!("{}", (row * 37) % 100),
        }
    }

    fn label(&self) -> Option<String> {
        Some("Scene graph".to_owned())
    }
}

#[allow(clippy::too_many_lines)]
fn append_data_page(
    runtime: &mut UiRuntime,
    subscriptions: &mut Vec<Subscription>,
    tabs: drawen::WidgetId,
) {
    let stack = append_scroll_page(runtime, tabs);

    let tree_card = append_card(
        runtime,
        stack,
        "TreeView",
        "Hierarchical data with expandable branches. Selection addresses stable node ids, so it survives expanding, collapsing, and replacing the roots.",
    );
    let tree = TreeView::new().with_roots(vec![
        TreeNode::new("assets", "assets")
            .child(TreeNode::new("textures", "textures").child(TreeNode::new("logo", "logo.png")))
            .child(TreeNode::new("audio", "audio")),
        TreeNode::new("scenes", "scenes").child(TreeNode::new("main", "main.graph")),
        TreeNode::new("src", "src")
            .child(TreeNode::new("lib", "lib.rs"))
            .child(TreeNode::new("main_rs", "main.rs")),
        TreeNode::new("docs", "docs"),
    ]);
    subscriptions.push(tree.changed().subscribe(|id| {
        println!("TreeView: selected {}", id.as_deref().unwrap_or("<none>"));
    }));
    subscriptions.push(
        tree.activated()
            .subscribe(|id| println!("TreeView: open {id}")),
    );
    subscriptions.push(tree.toggled().subscribe(|(id, expanded)| {
        println!("TreeView: {id} expanded={expanded}");
    }));
    let tree_frame = runtime
        .append_child(tree_card, FixedHeight::new(280.0))
        .expect("tree card exists");
    runtime
        .append_child(tree_frame, tree)
        .expect("tree frame exists");
    append_label(
        runtime,
        tree_card,
        "Click a twisty to expand, a row to select; double-click or Enter activates. Arrow keys navigate, expand, and collapse.",
        0.86,
        TextTone::Muted,
    );

    let list_card = append_card(
        runtime,
        stack,
        "VirtualList · 10,000 rows",
        "Only visible rows plus overscan are measured and painted. Ctrl-click and Shift-click extend the selection; the data source is plain Rust, not widgets.",
    );
    let mut log = VirtualList::new(LogSource, 24.0);
    log.selection_mut().set_mode(SelectionMode::Multiple);
    subscriptions.push(log.selection_changed().subscribe(|rows| {
        println!("VirtualList: {} rows selected", rows.len());
    }));
    subscriptions.push(
        log.activated()
            .subscribe(|row| println!("VirtualList: activated row {row}")),
    );
    let log_frame = runtime
        .append_child(list_card, FixedHeight::new(260.0))
        .expect("virtual list card exists");
    runtime
        .append_child(log_frame, log)
        .expect("virtual list frame exists");

    let table_card = append_card(
        runtime,
        stack,
        "VirtualTable · 5,000 rows",
        "Column headers, stable row keys, and the same selection model as VirtualList. Double-click a cell to activate it.",
    );
    let table = VirtualTable::new(
        SceneTable,
        vec![
            drawen::widgets::TableColumn::new("ID", 80.0),
            drawen::widgets::TableColumn::new("Name", 240.0),
            drawen::widgets::TableColumn::new("Kind", 180.0),
            drawen::widgets::TableColumn::new("Score", 100.0),
        ],
    );
    subscriptions.push(table.selection_changed().subscribe(|rows| {
        println!("VirtualTable: {} rows selected", rows.len());
    }));
    subscriptions.push(table.activated().subscribe(|(row, column)| {
        println!("VirtualTable: activated cell ({row}, {column})");
    }));
    let table_frame = runtime
        .append_child(table_card, FixedHeight::new(260.0))
        .expect("table card exists");
    runtime
        .append_child(table_frame, table)
        .expect("table frame exists");

    let custom_card = append_card(
        runtime,
        stack,
        "ListView",
        "The offset-virtualized list for custom row widgets: only visible rows plus overscan are measured and painted.",
    );
    let list_frame = runtime
        .append_child(custom_card, FixedHeight::new(286.0))
        .expect("list card exists");
    let list = runtime
        .append_child(list_frame, ListView::new(46.0))
        .expect("list frame exists");
    for index in 0..36 {
        runtime
            .append_child(list, ListRow { index })
            .expect("list view exists");
    }

    let viewer_card = append_card(
        runtime,
        stack,
        "ImageViewer",
        "Drag to pan, wheel to zoom. The zoom is a Property, so application state can drive or follow it.",
    );
    let viewer = ImageViewer::new(shared_showcase_texture())
        .with_label("Procedural 128×128 texture · drag to pan · wheel to zoom");
    subscriptions.push(
        viewer
            .zoom_changed()
            .subscribe(|zoom| println!("ImageViewer: zoom {zoom:.2}×")),
    );
    let viewer_frame = runtime
        .append_child(viewer_card, FixedHeight::new(280.0))
        .expect("viewer card exists");
    runtime
        .append_child(viewer_frame, viewer)
        .expect("viewer frame exists");
}

// ---------------------------------------------------------------------------
// Page content: appearance
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_lines)]
fn append_appearance_page(
    runtime: &mut UiRuntime,
    subscriptions: &mut Vec<Subscription>,
    bindings: &mut Vec<Binding>,
    appearance: &Rc<RefCell<Appearance>>,
    scheme: &Rc<RefCell<SystemColorScheme>>,
    dirty: &Rc<Cell<bool>>,
    tabs: drawen::WidgetId,
) {
    let stack = append_scroll_page(runtime, tabs);

    let card = append_card(
        runtime,
        stack,
        "Appearance",
        "Tune the interface. The values below change the semantic theme used by every standard widget.",
    );

    let preset =
        SegmentedControl::new(Preset::LABELS).with_selected(appearance.borrow().preset.index());
    subscriptions.push(preset.changed().subscribe({
        let appearance = Rc::clone(appearance);
        let dirty = Rc::clone(dirty);
        move |index| {
            if let Some(next) = Preset::ALL.get(*index) {
                appearance.borrow_mut().preset = *next;
                dirty.set(true);
            }
        }
    }));
    append_form(
        runtime,
        card,
        FormRow::new("Palette")
            .with_description("Base surfaces, contrast, and shadows.")
            .with_metric(Metric::Preset, Rc::clone(appearance)),
        preset,
    );

    let accent = Slider::with_value(0.0, 360.0, appearance.borrow().accent_hue);
    subscriptions.push(accent.changed().subscribe({
        let appearance = Rc::clone(appearance);
        let dirty = Rc::clone(dirty);
        move |value| {
            let mut settings = appearance.borrow_mut();
            settings.accent_hue = *value;
            dirty.set(true);
        }
    }));
    append_form(
        runtime,
        card,
        FormRow::new("Accent color")
            .with_description("Hue in HSL space; saturation and lightness adapt to the palette.")
            .with_metric(Metric::Accent, Rc::clone(appearance)),
        accent,
    );

    let font = Slider::with_value(0.8, 1.6, appearance.borrow().font_scale);
    subscriptions.push(font.changed().subscribe({
        let appearance = Rc::clone(appearance);
        let dirty = Rc::clone(dirty);
        move |value| {
            let mut settings = appearance.borrow_mut();
            settings.font_scale = *value;
            dirty.set(true);
        }
    }));
    append_form(
        runtime,
        card,
        FormRow::new("Font size")
            .with_description(
                "The theme's base size. Every standard control recalculates text and height.",
            )
            .with_metric(Metric::FontSize, Rc::clone(appearance)),
        font,
    );

    let spacing = Slider::with_value(0.6, 1.8, appearance.borrow().spacing_scale);
    subscriptions.push(spacing.changed().subscribe({
        let appearance = Rc::clone(appearance);
        let dirty = Rc::clone(dirty);
        move |value| {
            let mut settings = appearance.borrow_mut();
            settings.spacing_scale = *value;
            dirty.set(true);
        }
    }));
    append_form(
        runtime,
        card,
        FormRow::new("Density")
            .with_description("Scales spacing, gaps, and control padding.")
            .with_metric(Metric::Spacing, Rc::clone(appearance)),
        spacing,
    );

    let radius = Slider::with_value(0.0, 22.0, appearance.borrow().radius);
    subscriptions.push(radius.changed().subscribe({
        let appearance = Rc::clone(appearance);
        let dirty = Rc::clone(dirty);
        move |value| {
            let mut settings = appearance.borrow_mut();
            settings.radius = *value;
            dirty.set(true);
        }
    }));
    append_form(
        runtime,
        card,
        FormRow::new("Corner radius")
            .with_description(
                "Radius of controls and cards. Zero produces a strict rectangular interface.",
            )
            .with_metric(Metric::Radius, Rc::clone(appearance)),
        radius,
    );

    let animations = Switch::with_checked(appearance.borrow().animations);
    subscriptions.push(animations.toggled().subscribe({
        let appearance = Rc::clone(appearance);
        let dirty = Rc::clone(dirty);
        move |enabled| {
            appearance.borrow_mut().animations = *enabled;
            dirty.set(true);
        }
    }));
    append_form(
        runtime,
        card,
        FormRow::new("Animations")
            .with_description(
                "Smooth hover, press, and focus transitions. Disable for reduced motion.",
            )
            .with_metric(Metric::Animation, Rc::clone(appearance))
            .align_end()
            .without_stretch(),
        animations,
    );

    let glass_card = append_card(
        runtime,
        stack,
        "Glass & liquid glass",
        "Opt-in GlassSpec material applied globally through Theme::glass_material() and Theme::surface_alpha(). Card, Dialog, ToastHost, Menu, DropdownPopup, CommandPalette, Tooltip, Sidebar, and NavigationRail switch automatically to paint_glass_surface_with_tint when active. GPU backends run SDF edge lens refraction, chromatic dispersion, and Fresnel rim highlight inside the existing layer composite pass.",
    );

    let blur_value = Property::new(appearance.borrow().backdrop_blur);
    let tint_value = Property::new(appearance.borrow().glass_tint_alpha);
    let refraction_value = Property::new(appearance.borrow().glass_refraction);
    let chromatic_value = Property::new(appearance.borrow().glass_chromatic);

    let glass_preset =
        SegmentedControl::new(GlassPreset::LABELS).with_selected(appearance.borrow().glass.index());
    subscriptions.push(glass_preset.changed().subscribe({
        let appearance = Rc::clone(appearance);
        let dirty = Rc::clone(dirty);
        let blur_value = blur_value.clone();
        let tint_value = tint_value.clone();
        let refraction_value = refraction_value.clone();
        let chromatic_value = chromatic_value.clone();
        move |index| {
            if let Some(next) = GlassPreset::ALL.get(*index) {
                let mut settings = appearance.borrow_mut();
                settings.glass = *next;
                if !matches!(next, GlassPreset::Solid) {
                    let spec = next.spec();
                    settings.backdrop_blur = spec.blur_radius;
                    settings.glass_tint_alpha = spec.tint_alpha;
                    settings.glass_refraction = spec.refraction;
                    settings.glass_chromatic = spec.chromatic;
                    blur_value.set(spec.blur_radius);
                    tint_value.set(spec.tint_alpha);
                    refraction_value.set(spec.refraction);
                    chromatic_value.set(spec.chromatic);
                }
                dirty.set(true);
            }
        }
    }));
    append_form(
        runtime,
        glass_card,
        FormRow::new("Material preset")
            .with_description("Solid keeps built-in zero-overhead opaque surfaces. Crystal enables liquid glass refraction and dispersion.")
            .with_metric(Metric::Glass, Rc::clone(appearance)),
        glass_preset,
    );

    let blur = Slider::with_value(0.0, 32.0, appearance.borrow().backdrop_blur);
    let blur_slider_prop = blur.value();
    bindings.push(runtime.bind(&blur_slider_prop, &blur_value));
    subscriptions.push(blur.changed().subscribe({
        let appearance = Rc::clone(appearance);
        let dirty = Rc::clone(dirty);
        move |value| {
            appearance.borrow_mut().backdrop_blur = *value;
            dirty.set(true);
        }
    }));
    append_form(
        runtime,
        glass_card,
        FormRow::new("Backdrop blur")
            .with_description(
                "Kawase blur radius in logical pixels (also drives Theme::backdrop_blur() under modal scrims).",
            )
            .with_metric(Metric::Backdrop, Rc::clone(appearance)),
        blur,
    );

    let tint = Slider::with_value(0.1, 1.0, appearance.borrow().glass_tint_alpha);
    let tint_slider_prop = tint.value();
    bindings.push(runtime.bind(&tint_slider_prop, &tint_value));
    subscriptions.push(tint.changed().subscribe({
        let appearance = Rc::clone(appearance);
        let dirty = Rc::clone(dirty);
        move |value| {
            appearance.borrow_mut().glass_tint_alpha = *value;
            dirty.set(true);
        }
    }));
    append_form(
        runtime,
        glass_card,
        FormRow::new("Surface tint alpha")
            .with_description(
                "Opacity of the elevation-tinted fill layered over the blurred backdrop.",
            )
            .with_metric(Metric::GlassTint, Rc::clone(appearance)),
        tint,
    );

    let refraction = Slider::with_value(0.0, 16.0, appearance.borrow().glass_refraction);
    let refraction_slider_prop = refraction.value();
    bindings.push(runtime.bind(&refraction_slider_prop, &refraction_value));
    subscriptions.push(refraction.changed().subscribe({
        let appearance = Rc::clone(appearance);
        let dirty = Rc::clone(dirty);
        move |value| {
            appearance.borrow_mut().glass_refraction = *value;
            dirty.set(true);
        }
    }));
    append_form(
        runtime,
        glass_card,
        FormRow::new("Lens refraction")
            .with_description("SDF rim UV displacement in logical pixels (GPU backends: wgpu and ember/Vulkan; CPU falls back to rim sheen).")
            .with_metric(Metric::GlassRefraction, Rc::clone(appearance)),
        refraction,
    );

    let chromatic = Slider::with_value(0.0, 4.0, appearance.borrow().glass_chromatic);
    let chromatic_slider_prop = chromatic.value();
    bindings.push(runtime.bind(&chromatic_slider_prop, &chromatic_value));
    subscriptions.push(chromatic.changed().subscribe({
        let appearance = Rc::clone(appearance);
        let dirty = Rc::clone(dirty);
        move |value| {
            appearance.borrow_mut().glass_chromatic = *value;
            dirty.set(true);
        }
    }));
    append_form(
        runtime,
        glass_card,
        FormRow::new("Chromatic dispersion")
            .with_description("Micro R/G/B separation along the rim normal for liquid-glass edges.")
            .with_metric(Metric::GlassChromatic, Rc::clone(appearance)),
        chromatic,
    );

    runtime
        .append_child(glass_card, GlassGalleryPanel::new(Rc::clone(appearance)))
        .expect("glass card exists");
    append_label(
        runtime,
        glass_card,
        "For OS-level translucency behind the native window itself, opt into WindowOptions::with_transparent(true) and WindowOptions::with_backdrop(WindowBackdrop::Blur | Mica | TabbedMica | Acrylic).",
        0.88,
        TextTone::Muted,
    );

    append_divider(runtime, card);

    append_label(runtime, card, "Preview", 1.12, TextTone::Primary);
    runtime
        .append_child(card, PalettePreview)
        .expect("appearance card exists");

    let system_card = append_card(
        runtime,
        stack,
        "System color scheme",
        "Pull the palette from the desktop instead of the preset. The winit adapter's opt-in system-scheme feature delivers color_scheme_changed; the theme reads it live, so the tree restyles in place. Density, typography, radius, and motion stay manual.",
    );
    let follow = Switch::with_checked(appearance.borrow().follow_system);
    subscriptions.push(follow.toggled().subscribe({
        let appearance = Rc::clone(appearance);
        let dirty = Rc::clone(dirty);
        move |enabled| {
            appearance.borrow_mut().follow_system = *enabled;
            dirty.set(true);
        }
    }));
    append_form(
        runtime,
        system_card,
        FormRow::new("Follow system")
            .with_description(
                "Use the desktop's light/dark preference, accent, and environment palette.",
            )
            .align_end()
            .without_stretch(),
        follow,
    );
    runtime
        .append_child(
            system_card,
            SchemeReadout::new(Rc::clone(appearance), Rc::clone(scheme)),
        )
        .expect("system card exists");
    append_label(
        runtime,
        system_card,
        "Toggle your desktop's dark/light preference or accent and watch the lab follow. Without a scheme source it keeps Drawen's default dark appearance.",
        0.92,
        TextTone::Muted,
    );

    let hint_card = append_card(
        runtime,
        stack,
        "How it works",
        "Drawen separates the semantic theme from DSS styles. The showcase changes only the theme, so every standard widget picks up the change through environment.theme().",
    );
    append_label(
        runtime,
        hint_card,
        "1. A control changes Appearance through a callback.\n2. The showcase sets a dirty flag and calls invalidate_layout().\n3. The next frame recalculates layout and resolves theme tokens again.",
        0.92,
        TextTone::Muted,
    );
}

// ---------------------------------------------------------------------------
// Page content: layout
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_lines)]
fn append_layout_page(runtime: &mut UiRuntime, tabs: drawen::WidgetId) {
    let stack = append_scroll_page(runtime, tabs);

    let card = append_card(
        runtime,
        stack,
        "Splitter",
        "Drag the vertical splitter. Both panels receive new tight constraints instead of simply shifting.",
    );
    let frame = runtime
        .append_child(card, FixedHeight::new(310.0))
        .expect("layout card exists");
    let splitter = runtime
        .append_child(frame, Splitter::new(SplitAxis::Horizontal, 0.46))
        .expect("fixed splitter frame exists");
    runtime
        .append_child(
            splitter,
            PanelCard::new(
                "First panel",
                "Panels paint their background from theme.surface() with a slight accent tint, so switching palettes is immediately visible.",
                0.07,
            ),
        )
        .expect("splitter exists");
    runtime
        .append_child(
            splitter,
            PanelCard::new(
                "Second panel",
                "Splitter works with the pointer and keyboard while keeping focus inside the retained tree.",
                0.13,
            ),
        )
        .expect("splitter exists");

    let primitives_card = append_card(
        runtime,
        stack,
        "Layout primitives",
        "Row, Column, Stack, Align, Padding, and SizedBox are the standard building blocks; the showcase's own VStack/HStack above are built from the same Widget contract.",
    );
    let demos = runtime
        .append_child(primitives_card, HStack::new(16.0).with_equal(true))
        .expect("primitives card exists");

    let row_demo = runtime
        .append_child(demos, VStack::new(8.0))
        .expect("demos row exists");
    let row = runtime
        .append_child(row_demo, Row::new())
        .expect("row demo exists");
    for (width, color) in [
        (44.0, Color::rgba8(94, 234, 212, 255)),
        (60.0, Color::rgba8(167, 139, 250, 255)),
        (80.0, Color::rgba8(251, 191, 36, 255)),
    ] {
        let cell = runtime
            .append_child(
                row,
                Container::new()
                    .with_background(color)
                    .with_corner_radius(8.0),
            )
            .expect("row exists");
        runtime
            .append_child(cell, SizedBox::new(Some(width), Some(44.0)))
            .expect("colored box exists");
    }
    append_label(
        runtime,
        row_demo,
        "Row · sums child widths",
        0.8,
        TextTone::Muted,
    );

    let column_demo = runtime
        .append_child(demos, VStack::new(8.0))
        .expect("demos row exists");
    let column = runtime
        .append_child(column_demo, drawen::layout::Column::new())
        .expect("column demo exists");
    for color in [
        Color::rgba8(94, 234, 212, 255),
        Color::rgba8(167, 139, 250, 255),
    ] {
        let cell = runtime
            .append_child(
                column,
                Container::new()
                    .with_background(color)
                    .with_corner_radius(6.0),
            )
            .expect("column exists");
        runtime
            .append_child(cell, SizedBox::new(Some(120.0), Some(26.0)))
            .expect("colored box exists");
    }
    append_label(
        runtime,
        column_demo,
        "Column · stacks children",
        0.8,
        TextTone::Muted,
    );

    let stack_demo = runtime
        .append_child(demos, VStack::new(8.0))
        .expect("demos row exists");
    let overlay = runtime
        .append_child(stack_demo, Stack::new())
        .expect("stack demo exists");
    let base = runtime
        .append_child(
            overlay,
            Container::new()
                .with_background(Color::rgba8(94, 234, 212, 70))
                .with_corner_radius(8.0),
        )
        .expect("stack exists");
    runtime
        .append_child(base, SizedBox::new(Some(110.0), Some(66.0)))
        .expect("base layer box exists");
    let inset = runtime
        .append_child(overlay, Padding::new(Insets::new(18.0, 0.0, 0.0, 26.0)))
        .expect("stack exists");
    let top = runtime
        .append_child(
            inset,
            Container::new()
                .with_background(Color::rgba8(167, 139, 250, 255))
                .with_corner_radius(6.0),
        )
        .expect("padding exists");
    runtime
        .append_child(top, SizedBox::new(Some(64.0), Some(36.0)))
        .expect("top layer box exists");
    append_label(
        runtime,
        stack_demo,
        "Stack · overlays at the origin",
        0.8,
        TextTone::Muted,
    );

    let align_demo = runtime
        .append_child(demos, VStack::new(8.0))
        .expect("demos row exists");
    let align_width = runtime
        .append_child(align_demo, MaxWidth::new(220.0))
        .expect("align demo exists");
    let align_frame = runtime
        .append_child(align_width, FixedHeight::new(88.0))
        .expect("max width exists");
    let align = runtime
        .append_child(align_frame, Align::new(Alignment::End, Alignment::Center))
        .expect("fixed frame exists");
    let aligned = runtime
        .append_child(
            align,
            Container::new()
                .with_background(Color::rgba8(251, 191, 36, 255))
                .with_corner_radius(8.0),
        )
        .expect("align exists");
    runtime
        .append_child(aligned, SizedBox::new(Some(40.0), Some(40.0)))
        .expect("aligned box exists");
    append_label(
        runtime,
        align_demo,
        "Align · end / center",
        0.8,
        TextTone::Muted,
    );

    let padding_demo = runtime
        .append_child(demos, VStack::new(8.0))
        .expect("demos row exists");
    let outer = runtime
        .append_child(
            padding_demo,
            Container::new()
                .with_background(Color::rgba8(128, 140, 160, 60))
                .with_corner_radius(8.0),
        )
        .expect("padding demo exists");
    let padded = runtime
        .append_child(outer, Padding::new(Insets::all(14.0)))
        .expect("outer box exists");
    let inner = runtime
        .append_child(
            padded,
            Container::new()
                .with_background(Color::rgba8(94, 234, 212, 255))
                .with_corner_radius(6.0),
        )
        .expect("padding exists");
    runtime
        .append_child(inner, SizedBox::new(Some(72.0), Some(40.0)))
        .expect("inner box exists");
    append_label(
        runtime,
        padding_demo,
        "Padding · insets around a child",
        0.8,
        TextTone::Muted,
    );

    let scroll_card = append_card(
        runtime,
        stack,
        "Horizontal scrolling",
        "ScrollView::horizontal() gives its child unbounded width; the Row below is wider than the page, so the wheel and drag scroll it.",
    );
    let scroll_frame = runtime
        .append_child(scroll_card, FixedHeight::new(150.0))
        .expect("scroll card exists");
    let scroll = runtime
        .append_child(scroll_frame, ScrollView::horizontal())
        .expect("scroll frame exists");
    let tiles = runtime
        .append_child(scroll, Row::new())
        .expect("horizontal scroll exists");
    for index in 0..16 {
        let tile = runtime
            .append_child(tiles, Padding::new(Insets::new(6.0, 12.0, 6.0, 0.0)))
            .expect("tiles row exists");
        let column = runtime
            .append_child(tile, VStack::new(6.0))
            .expect("tile exists");
        runtime
            .append_child(
                column,
                Image::with_size(shared_showcase_texture(), 88.0, 88.0),
            )
            .expect("tile column exists");
        append_label(
            runtime,
            column,
            &format!("Tile {:02}", index + 1),
            0.8,
            TextTone::Muted,
        );
    }

    let responsive_card = append_card(
        runtime,
        stack,
        "Responsive composition",
        "Wrap flows compact content into new lines, Grid divides the available width into uniform cells, and AspectRatio, Center, and Canvas compose a custom visual without a bespoke widget.",
    );
    let tag_wrap = runtime
        .append_child(
            responsive_card,
            Wrap::new()
                .with_spacing(8.0)
                .with_run_spacing(8.0)
                .with_alignment(Alignment::Center),
        )
        .expect("responsive card exists");
    for (tone, label) in [
        (BadgeTone::Accent, "Wrap"),
        (BadgeTone::Success, "Grid"),
        (BadgeTone::Warning, "Canvas"),
        (BadgeTone::Neutral, "AspectRatio"),
    ] {
        append_badge(runtime, tag_wrap, tone, label);
    }
    let grid = runtime
        .append_child(
            responsive_card,
            Grid::new(3).with_spacing(8.0).with_run_spacing(8.0),
        )
        .expect("responsive card exists");
    for (label, color) in [
        ("one", Color::rgba8(94, 234, 212, 150)),
        ("two", Color::rgba8(167, 139, 250, 150)),
        ("three", Color::rgba8(251, 191, 36, 150)),
    ] {
        let cell = runtime
            .append_child(
                grid,
                Container::new()
                    .with_background(color)
                    .with_corner_radius(8.0),
            )
            .expect("grid exists");
        let sized = runtime
            .append_child(cell, SizedBox::new(None, Some(56.0)))
            .expect("grid cell exists");
        let centered = runtime
            .append_child(sized, Center::new())
            .expect("sized grid cell exists");
        runtime
            .append_child(
                centered,
                Text::styled(label, TextStyle::new(12.0, Color::BLACK)),
            )
            .expect("center exists");
    }
    let ratio = runtime
        .append_child(responsive_card, AspectRatio::new(16.0 / 5.0))
        .expect("responsive card exists");
    runtime
        .append_child(
            ratio,
            Canvas::new(|context, bounds, environment| {
                let theme = environment.theme();
                context.fill_rounded_rect(bounds, theme.corner_radius(), theme.raised_surface());
                context.stroke_rounded_rect(bounds, theme.corner_radius(), 1.0, theme.accent());
                let line = Rect::new(
                    Point::new(
                        bounds.origin.x + 16.0,
                        bounds.origin.y + bounds.size.height() / 2.0,
                    ),
                    valid_size((bounds.size.width() - 32.0).max(0.0), 2.0),
                );
                context.fill_rect(line, theme.accent());
            })
            .with_label("Custom painted accent line"),
        )
        .expect("aspect ratio exists");

    let flex_card = append_card(
        runtime,
        stack,
        "Flex layout and spacers",
        "Flex is opt-in through Widget::flex_params. Flexible::expanded() and Spacer::expanded() grow into bounded space, with_justify places leftover space, and with_gap adds fixed gaps. Without flex parameters the natural measurement is unchanged.",
    );
    let toolbar = runtime
        .append_child(
            flex_card,
            Row::new().with_gap(10.0).with_align(AlignItems::Center),
        )
        .expect("flex card exists");
    let back = runtime
        .append_child(toolbar, Button::new())
        .expect("toolbar exists");
    append_label(runtime, back, "Back", 0.94, TextTone::Primary);
    let search_slot = runtime
        .append_child(toolbar, Flexible::expanded())
        .expect("toolbar exists");
    runtime
        .append_child(
            search_slot,
            SearchField::new().with_placeholder("Flexible::expanded() fills the middle"),
        )
        .expect("search slot exists");
    let settings = runtime
        .append_child(toolbar, Button::new())
        .expect("toolbar exists");
    append_label(runtime, settings, "Settings", 0.94, TextTone::Primary);
    append_label(
        runtime,
        flex_card,
        "The search field grows; the two buttons keep their natural width. Drag the window edge to watch the row re-measure.",
        0.86,
        TextTone::Muted,
    );

    let spread = runtime
        .append_child(flex_card, Row::new().with_gap(8.0))
        .expect("flex card exists");
    append_label(runtime, spread, "Left", 0.94, TextTone::Primary);
    runtime
        .append_child(spread, Spacer::expanded())
        .expect("spread row exists");
    append_label(runtime, spread, "Right", 0.94, TextTone::Primary);
    let spaced = runtime
        .append_child(
            flex_card,
            Row::new().with_justify(JustifyContent::SpaceBetween),
        )
        .expect("flex card exists");
    append_label(runtime, spaced, "SpaceBetween", 0.9, TextTone::Muted);
    append_label(runtime, spaced, "leftover space", 0.9, TextTone::Muted);
}

// ---------------------------------------------------------------------------
// Page content: dock workspace
// ---------------------------------------------------------------------------

fn append_workspace_page(runtime: &mut UiRuntime, tabs: drawen::WidgetId) {
    let page = runtime
        .append_child(tabs, WorkspacePage)
        .expect("tab bar exists");
    let layout = Rc::new(RefCell::new(
        WorkspaceLayout::new(LayoutNode::split(
            DockAxis::Horizontal,
            0.25,
            LayoutNode::Panel {
                id: PanelId::from("navigator"),
            },
            LayoutNode::tabs(vec![PanelId::from("scene"), PanelId::from("inspector")]),
        ))
        .expect("showcase workspace layout is valid"),
    ));
    let mut dock = DockArea::new(layout);
    dock.register_panel(PanelId::from("navigator"))
        .expect("panel is unique");
    dock.register_panel(PanelId::from("scene"))
        .expect("panel is unique");
    dock.register_panel(PanelId::from("inspector"))
        .expect("panel is unique");
    let dock = runtime
        .append_child(page, dock)
        .expect("workspace page exists");
    for panel in [
        PanelCard::new(
            "Navigator",
            "DockArea projects the stable WorkspaceLayout model onto retained children.",
            0.05,
        ),
        PanelCard::new(
            "Scene",
            "Switch tabs and drag the splitter between groups.",
            0.10,
        ),
        PanelCard::new(
            "Inspector",
            "DockArea keeps the UI separate from the serializable panel model.",
            0.15,
        ),
    ] {
        runtime.append_child(dock, panel).expect("dock area exists");
    }
}

struct WorkspacePage;

impl Widget for WorkspacePage {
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
        let inset = PAGE_PADDING
            .min(size.width() / 12.0)
            .min(size.height() / 12.0);
        let mut children = Vec::new();
        if context.child_count() == 1 {
            let (id, _) = context
                .layout_child(
                    0,
                    tight(
                        (size.width() - inset * 2.0).max(0.0),
                        (size.height() - inset * 2.0).max(0.0),
                    ),
                )
                .expect("workspace dock exists");
            children.push(ChildLayout::new(id, Point::new(inset, inset)));
        }
        LayoutResult::with_children(size, children)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        context.fill_rect(bounds, environment.theme().background());
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }

    fn clips_children(&self) -> bool {
        true
    }
}

// ---------------------------------------------------------------------------
// Page content: media
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_lines)]
#[cfg_attr(not(feature = "media"), allow(unused_variables, clippy::ptr_arg))]
fn append_media_page(
    runtime: &mut UiRuntime,
    subscriptions: &mut Vec<Subscription>,
    #[cfg(feature = "media")] media_import_requested: &Rc<Cell<Option<MediaImport>>>,
    tabs: drawen::WidgetId,
) -> (
    drawen::WidgetId,
    drawen::WidgetId,
    drawen::WidgetId,
    drawen::WidgetId,
) {
    let stack = append_scroll_page(runtime, tabs);

    #[cfg(feature = "media")]
    {
        let anim_card = append_card(
            runtime,
            stack,
            "AnimatedImage",
            "Frame-based animation on the media clock: each frame is a RasterImage with a duration. from_gif() decodes real GIF bytes; this loop is generated procedurally.",
        );
        let anim_row = runtime
            .append_child(anim_card, HStack::new(18.0))
            .expect("animated image card exists");
        runtime
            .append_child(
                anim_row,
                AnimatedImage::new(animation_frames())
                    .with_size(120.0, 120.0)
                    .with_looping(true)
                    .with_label("Looping · animates while visible"),
            )
            .expect("animated row exists");
        runtime
            .append_child(
                anim_row,
                AnimatedImage::new(animation_frames())
                    .with_size(120.0, 120.0)
                    .with_looping(false)
                    .with_label("Plays once · then goes idle"),
            )
            .expect("animated row exists");
        append_label(
            runtime,
            anim_row,
            "Both advance through UiRuntime::tick. The looping clip keeps scheduling frames while it is on screen; the plays-once clip stops after its last frame so an untouched page goes idle. Either freezes while the window is hidden or the page is offscreen — no forced frames.",
            0.9,
            TextTone::Muted,
        );

        let media_card = append_card(
            runtime,
            stack,
            "Media players",
            "Video and AudioPlayer expose configurable native controls. These previews use local frames and manual clocks, so they need no decoder or external media file.",
        );
        let video_frame = runtime
            .append_child(media_card, FixedHeight::new(420.0))
            .expect("media card exists");
        let media_preview = runtime
            .append_child(
                video_frame,
                Video::with_frame(procedural_texture(0.35))
                    .with_title("Drawen release overview")
                    .with_subtitle("Manual frame · minimal overlay")
                    .with_duration(Duration::from_secs(215))
                    .with_position(Duration::from_secs(74))
                    .with_control_set(VideoControls::minimal())
                    .with_behavior(PlayerBehavior::new().with_auto_hide(None))
                    .with_theme(PlayerTheme::new().with_accent(Color::rgba8(94, 234, 212, 255))),
            )
            .expect("video frame exists");
        let full_frame = runtime
            .append_child(media_card, FixedHeight::new(420.0))
            .expect("media card exists");
        runtime
            .append_child(
                full_frame,
                Video::with_frame(showcase_texture())
                    .with_title("Full control set")
                    .with_subtitle("VideoControls::new() · volume, rate, fullscreen")
                    .with_duration(Duration::from_secs(180))
                    .with_position(Duration::from_secs(42))
                    .with_control_set(VideoControls::new()),
            )
            .expect("full-control frame exists");
        let import_video = Button::new();
        subscriptions.push(import_video.activated().subscribe({
            let media_import_requested = Rc::clone(media_import_requested);
            move |()| media_import_requested.set(Some(MediaImport::Video))
        }));
        let import_video = runtime
            .append_child(media_card, import_video)
            .expect("media card exists");
        append_label(
            runtime,
            import_video,
            "Import video with audio…",
            0.96,
            TextTone::Primary,
        );
        append_label(
            runtime,
            media_card,
            "Run with `--features audio` to play the chosen video's audio track. The video player then follows the audio-mastered clock.",
            0.86,
            TextTone::Muted,
        );
        let audio_preview = runtime
            .append_child(
                media_card,
                AudioPlayer::new()
                    .with_title("Night drive")
                    .with_subtitle("AudioPlayer · inline layout")
                    .with_duration(Duration::from_secs(214))
                    .with_position(Duration::from_secs(86))
                    .with_volume(0.7)
                    .with_cover(procedural_texture(0.6)),
            )
            .expect("media card exists");
        let import_audio = Button::new();
        subscriptions.push(import_audio.activated().subscribe({
            let media_import_requested = Rc::clone(media_import_requested);
            move |()| media_import_requested.set(Some(MediaImport::Audio))
        }));
        let import_audio = runtime
            .append_child(media_card, import_audio)
            .expect("media card exists");
        append_label(
            runtime,
            import_audio,
            "Import audio…",
            0.96,
            TextTone::Primary,
        );
        runtime
            .append_child(
                media_card,
                AudioPlayer::new()
                    .with_title("Compact queue item")
                    .with_duration(Duration::from_secs(182))
                    .with_position(Duration::from_secs(35))
                    .with_layout(AudioPlayerLayout::Compact),
            )
            .expect("media card exists");

        (video_frame, media_preview, media_card, audio_preview)
    }
    #[cfg(not(feature = "media"))]
    {
        let card = append_card(
            runtime,
            stack,
            "Media",
            "Media playback is disabled in this build. Enable Drawen's `media` feature for Video, AudioPlayer, and AnimatedImage; add `audio` for audio-mastered playback.",
        );
        append_label(
            runtime,
            card,
            "cargo run -p drawen --example style_showcase --features audio",
            0.92,
            TextTone::Muted,
        );
        (stack, stack, stack, stack)
    }
}

// ---------------------------------------------------------------------------
// Page content: 3D (CubeX voxel diorama)
// ---------------------------------------------------------------------------

#[cfg(feature = "cubex")]
fn append_cubex_page(
    runtime: &mut UiRuntime,
    subscriptions: &mut Vec<Subscription>,
    start_requested: &Rc<Cell<bool>>,
    tabs: drawen::WidgetId,
) -> drawen::WidgetId {
    let stack = append_scroll_page(runtime, tabs);
    let card = append_card(
        runtime,
        stack,
        "CubeX · Voxel Diorama (wgpu)",
        "A face-culled Minecraft-style island rendered with wgpu 4x MSAA (and automatic software fallback). Drag to orbit, scroll to zoom.",
    );
    runtime
        .append_child(
            card,
            Chips::new(&[
                "wgpu 4x MSAA + CPU fallback",
                "16×16 TextureArray",
                "Per-vertex AO",
                "Shadows · Fog · Water",
            ]),
        )
        .expect("cubex card exists");

    append_label(
        runtime,
        card,
        "Includes a culled opaque chunk mesh, translucent water pass, emissive lanterns with warm point lighting, oak trees, and a cozy cottage.",
        0.88,
        TextTone::Muted,
    );
    let start = Button::new();
    subscriptions.push(start.activated().subscribe({
        let start_requested = Rc::clone(start_requested);
        move |()| start_requested.set(true)
    }));
    let start = runtime
        .append_child(card, start)
        .expect("cubex card exists");
    append_label(
        runtime,
        start,
        "Launch voxel diorama",
        0.96,
        TextTone::Primary,
    );
    runtime
        .append_child(card, VStack::new(0.0))
        .expect("cubex card exists")
}

#[cfg(feature = "cubex")]
fn cubex_demo_view() -> CubeXView {
    let (opaque_mesh, water_mesh, emissive_mesh, lantern_positions) = build_voxel_diorama();
    let atlas = Arc::new(build_voxel_texture_array());

    let mut scene = Scene::new()
        .with_background_gradient(
            SceneColor::from_srgb8(76, 138, 224, 255),
            SceneColor::from_srgb8(212, 228, 248, 255),
        )
        .with_ambient(SceneColor::linear_rgb(0.24, 0.27, 0.34))
        .with_fog(Fog::linear(
            SceneColor::from_srgb8(204, 222, 244, 255),
            26.0,
            62.0,
        ))
        .with_shadows(true);

    // Warm afternoon sun casting crisp blocky shadows across the island.
    scene.add_light(
        DirectionalLight::new(
            Vec3::new(-0.55, 0.85, 0.45),
            SceneColor::from_srgb8(255, 242, 214, 255),
        )
        .with_intensity(1.25),
    );

    // Warm glowing point lights emitted from the cottage & dock lanterns.
    for pos in lantern_positions {
        scene.add_point_light(
            PointLight::new(pos, SceneColor::from_srgb8(255, 178, 86, 255))
                .with_intensity(4.2)
                .with_range(9.0),
        );
    }

    // Center the 16x16 island around the origin.
    let center = Transform::from_translation(Vec3::new(-8.0, -3.5, -8.0));

    scene.add(
        opaque_mesh,
        center,
        Material::new(SceneColor::WHITE).with_base_color_texture_array(Arc::clone(&atlas)),
    );
    scene.add(
        emissive_mesh,
        center,
        Material::new(SceneColor::WHITE)
            .with_base_color_texture_array(Arc::clone(&atlas))
            .with_emissive(SceneColor::from_srgb8(255, 190, 92, 255))
            .with_unlit(true),
    );
    scene.add(
        water_mesh,
        center,
        Material::new(SceneColor::linear_rgba(0.85, 0.94, 1.0, 0.72))
            .with_base_color_texture_array(atlas)
            .with_alpha_mode(AlphaMode::Blend)
            .with_roughness(0.18),
    );

    CubeXView::new(
        scene,
        Camera::orbiting(Vec3::new(0.0, 0.6, 0.0), 21.5, 0.65, 0.48),
    )
    .with_resolution(1_360, 470)
    // wgpu rasterizes with 4x MSAA at live widget bounds; software falls back
    // to the exact same scene on the CPU.
    .with_gpu(true)
    .with_auto_rotate(0.22)
    .with_label("Minecraft-style voxel diorama")
}

#[cfg(feature = "cubex")]
const VOXEL_W: usize = 16;
#[cfg(feature = "cubex")]
const VOXEL_H: usize = 14;
#[cfg(feature = "cubex")]
const VOXEL_D: usize = 16;

#[cfg(feature = "cubex")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Block {
    Air,
    Grass,
    Dirt,
    Stone,
    Cobble,
    Log,
    Planks,
    Leaves,
    Sand,
    Water,
    Roof,
    Glass,
    Lantern,
}

#[cfg(feature = "cubex")]
impl Block {
    fn is_opaque(self) -> bool {
        !matches!(self, Self::Air | Self::Water)
    }

    fn is_emissive(self) -> bool {
        matches!(self, Self::Lantern)
    }

    /// `TextureArray` layer index for a face normal `(nx, ny, nz)`.
    fn layer(self, ny: i32) -> u32 {
        match self {
            Self::Air => 0,
            Self::Grass => match ny.cmp(&0) {
                std::cmp::Ordering::Greater => 0, // grass top
                std::cmp::Ordering::Less => 2,    // dirt bottom
                std::cmp::Ordering::Equal => 1,   // grass side
            },
            Self::Dirt => 2,
            Self::Stone => 3,
            Self::Cobble => 4,
            Self::Log => {
                if ny != 0 {
                    6 // log rings
                } else {
                    5 // log bark
                }
            }
            Self::Planks => 7,
            Self::Leaves => 8,
            Self::Sand => 9,
            Self::Water => 10,
            Self::Roof => 11,
            Self::Glass => 12,
            Self::Lantern => 13,
        }
    }
}

#[cfg(feature = "cubex")]
struct VoxelGrid {
    cells: Vec<Block>,
}

#[cfg(feature = "cubex")]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::unused_self
)]
impl VoxelGrid {
    fn new() -> Self {
        Self {
            cells: vec![Block::Air; VOXEL_W * VOXEL_H * VOXEL_D],
        }
    }

    fn index(x: usize, y: usize, z: usize) -> usize {
        (y * VOXEL_D + z) * VOXEL_W + x
    }

    fn get(&self, x: i32, y: i32, z: i32) -> Block {
        if x < 0
            || y < 0
            || z < 0
            || x >= VOXEL_W as i32
            || y >= VOXEL_H as i32
            || z >= VOXEL_D as i32
        {
            return Block::Air;
        }
        self.cells[Self::index(x as usize, y as usize, z as usize)]
    }

    fn set(&mut self, x: usize, y: usize, z: usize, block: Block) {
        if x < VOXEL_W && y < VOXEL_H && z < VOXEL_D {
            self.cells[Self::index(x, y, z)] = block;
        }
    }

    fn is_occluder(&self, x: i32, y: i32, z: i32) -> bool {
        let b = self.get(x, y, z);
        b.is_opaque() && !matches!(b, Block::Glass | Block::Leaves)
    }

    /// Classic Minecraft corner ambient occlusion (0.48..=1.0).
    fn vertex_ao(&self, s1: bool, s2: bool, c: bool) -> f32 {
        let level = if s1 && s2 {
            0
        } else {
            3 - (u8::from(s1) + u8::from(s2) + u8::from(c))
        };
        match level {
            0 => 0.48,
            1 => 0.66,
            2 => 0.83,
            _ => 1.0,
        }
    }
}

#[cfg(feature = "cubex")]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]
fn place_tree(grid: &mut VoxelGrid, tx: usize, ty: usize, tz: usize, height: usize) {
    for y in 0..height {
        grid.set(tx, ty + y, tz, Block::Log);
    }
    let top = ty + height;
    for dy in -2i32..=1 {
        let radius = if dy <= -1 { 2i32 } else { 1i32 };
        for dz in -radius..=radius {
            for dx in -radius..=radius {
                if dx.abs() == radius && dz.abs() == radius && (dy == -2 || dy == 1) {
                    continue;
                }
                let x = tx as i32 + dx;
                let y = top as i32 + dy;
                let z = tz as i32 + dz;
                if x >= 0 && y >= 0 && z >= 0 && grid.get(x, y, z) == Block::Air {
                    grid.set(x as usize, y as usize, z as usize, Block::Leaves);
                }
            }
        }
    }
}

#[cfg(feature = "cubex")]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::similar_names,
    clippy::too_many_lines,
    clippy::type_complexity
)]
fn build_voxel_diorama() -> (Mesh, Mesh, Mesh, Vec<Vec3>) {
    let mut grid = VoxelGrid::new();
    let water_level = 3usize;

    // 1. Layered island terrain with a meandering pond.
    for z in 0..VOXEL_D {
        for x in 0..VOXEL_W {
            let fx = x as f32 - 7.5;
            let fz = z as f32 - 7.5;

            // Pond basin tucked into the front-right corner.
            let pond_dx = x as f32 - 11.2;
            let pond_dz = z as f32 - 10.8;
            let pond_dist = (pond_dx * pond_dx + pond_dz * pond_dz).sqrt();

            // Gentle grassy rise behind the cottage.
            let hill = if z < 6 && x < 10 {
                let h = 1.0 - ((fx + 3.0) * (fx + 3.0) + (fz + 4.5) * (fz + 4.5)) / 42.0;
                (h * 2.1).max(0.0) as usize
            } else {
                0
            };

            let mut ground_h = 3usize + hill.min(2);
            if pond_dist < 3.8 {
                ground_h = 2;
            } else if pond_dist < 4.7 {
                ground_h = 3;
            }

            for y in 0..=ground_h {
                let block = if y == 0 || (y == 1 && (x + z) % 3 != 0) {
                    Block::Stone
                } else if y < ground_h {
                    Block::Dirt
                } else if pond_dist < 4.65 {
                    Block::Sand
                } else {
                    Block::Grass
                };
                grid.set(x, y, z, block);
            }

            if pond_dist < 3.8 {
                grid.set(x, water_level, z, Block::Water);
            }
        }
    }

    // 2. Cozy cobblestone + oak cottage on the flat grassy terrace.
    let cx = 3usize;
    let cz = 4usize;
    let cw = 6usize; // x: 3..9
    let cd = 5usize; // z: 4..9
    let base_y = 4usize;

    // Flatten pad underneath the cottage.
    for z in (cz - 1)..=(cz + cd) {
        for x in (cx - 1)..=(cx + cw) {
            for y in 0..base_y {
                if y <= 1 {
                    grid.set(x, y, z, Block::Stone);
                } else if y == base_y - 1 {
                    grid.set(x, y, z, Block::Grass);
                } else {
                    grid.set(x, y, z, Block::Dirt);
                }
            }
            for y in base_y..VOXEL_H {
                grid.set(x, y, z, Block::Air);
            }
        }
    }

    // Floor + cobblestone foundation + oak walls + log corners.
    for z in cz..(cz + cd) {
        for x in cx..(cx + cw) {
            grid.set(x, base_y, z, Block::Cobble);
            let on_x = x == cx || x == cx + cw - 1;
            let on_z = z == cz || z == cz + cd - 1;
            if on_x || on_z {
                for dy in 1..=3 {
                    let block = if on_x && on_z {
                        Block::Log
                    } else if dy == 1 {
                        Block::Cobble
                    } else {
                        Block::Planks
                    };
                    grid.set(x, base_y + dy, z, block);
                }
            }
        }
    }

    // Front doorway facing +Z (carved open with a warm recessed lantern inside).
    grid.set(cx + 2, base_y + 1, cz + cd - 1, Block::Air);
    grid.set(cx + 2, base_y + 2, cz + cd - 1, Block::Air);
    grid.set(cx + 2, base_y + 1, cz + cd - 2, Block::Lantern);

    // Side & front glass windows.
    grid.set(cx + 4, base_y + 2, cz + cd - 1, Block::Glass);
    grid.set(cx, base_y + 2, cz + 2, Block::Glass);
    grid.set(cx + cw - 1, base_y + 2, cz + 2, Block::Glass);
    grid.set(cx + 2, base_y + 2, cz, Block::Glass);
    grid.set(cx + 3, base_y + 2, cz, Block::Glass);

    // Pitched red-tiled roof with 1-block overhang.
    for step in 0..=2usize {
        let ry = base_y + 4 + step;
        let z0 = (cz - 1) + step;
        let z1 = (cz + cd) - step;
        for x in (cx - 1)..=(cx + cw) {
            grid.set(x, ry, z0, Block::Roof);
            grid.set(x, ry, z1, Block::Roof);
        }
        // Fill gable ends with oak planks.
        if step < 2 {
            for z in (z0 + 1)..z1 {
                grid.set(cx, ry, z, Block::Planks);
                grid.set(cx + cw - 1, ry, z, Block::Planks);
            }
        }
    }
    // Roof ridge cap.
    for x in (cx - 1)..=(cx + cw) {
        grid.set(x, base_y + 6, cz + 2, Block::Roof);
    }

    // Cobblestone chimney rising through the roof.
    for dy in 4..=8 {
        grid.set(cx + 1, base_y + dy, cz + 1, Block::Cobble);
    }

    // Cobblestone garden path from the cottage door to the pond dock.
    for (px, pz) in [(5, 9), (5, 10), (6, 10), (7, 10), (7, 11), (8, 11), (9, 11)] {
        grid.set(px, 3, pz, Block::Cobble);
    }

    // Small wooden dock extending over the pond.
    for x in 8..=10 {
        grid.set(x, water_level, 10, Block::Planks);
    }
    grid.set(10, water_level + 1, 10, Block::Log);
    grid.set(10, water_level + 2, 10, Block::Lantern);

    // Porch lantern post beside the doorway.
    grid.set(cx + 1, base_y, cz + cd, Block::Log);
    grid.set(cx + 1, base_y + 1, cz + cd, Block::Lantern);

    // 3. Blocky oak trees framing the cottage.
    place_tree(&mut grid, 12, 4, 4, 5);
    place_tree(&mut grid, 1, 4, 12, 4);
    place_tree(&mut grid, 13, 4, 7, 4);

    let lantern_positions = vec![
        Vec3::new(
            (cx + 1) as f32 + 0.5 - 8.0,
            (base_y + 1) as f32 + 0.6 - 3.5,
            (cz + cd) as f32 + 0.5 - 8.0,
        ),
        Vec3::new(10.5 - 8.0, (water_level + 2) as f32 + 0.6 - 3.5, 10.5 - 8.0),
    ];

    // 4. Emit face-culled meshes with corner ambient occlusion.
    let mut opaque_v = Vec::new();
    let mut opaque_i = Vec::new();
    let mut water_v = Vec::new();
    let mut water_i = Vec::new();
    let mut emissive_v = Vec::new();
    let mut emissive_i = Vec::new();

    // (normal, 4 CCW corners, UV per corner)
    let faces: [([i32; 3], [[f32; 3]; 4], [[f32; 2]; 4]); 6] = [
        // +Y top
        (
            [0, 1, 0],
            [
                [0.0, 1.0, 1.0],
                [1.0, 1.0, 1.0],
                [1.0, 1.0, 0.0],
                [0.0, 1.0, 0.0],
            ],
            [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]],
        ),
        // -Y bottom
        (
            [0, -1, 0],
            [
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 0.0, 1.0],
                [0.0, 0.0, 1.0],
            ],
            [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]],
        ),
        // +Z front
        (
            [0, 0, 1],
            [
                [0.0, 0.0, 1.0],
                [1.0, 0.0, 1.0],
                [1.0, 1.0, 1.0],
                [0.0, 1.0, 1.0],
            ],
            [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]],
        ),
        // -Z back
        (
            [0, 0, -1],
            [
                [1.0, 0.0, 0.0],
                [0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [1.0, 1.0, 0.0],
            ],
            [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]],
        ),
        // +X right
        (
            [1, 0, 0],
            [
                [1.0, 0.0, 1.0],
                [1.0, 0.0, 0.0],
                [1.0, 1.0, 0.0],
                [1.0, 1.0, 1.0],
            ],
            [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]],
        ),
        // -X left
        (
            [-1, 0, 0],
            [
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                [0.0, 1.0, 1.0],
                [0.0, 1.0, 0.0],
            ],
            [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]],
        ),
    ];

    for y in 0..VOXEL_H as i32 {
        for z in 0..VOXEL_D as i32 {
            for x in 0..VOXEL_W as i32 {
                let block = grid.get(x, y, z);
                if block == Block::Air {
                    continue;
                }
                for (normal, corners, uvs) in faces {
                    let nx = x + normal[0];
                    let ny = y + normal[1];
                    let nz = z + normal[2];
                    let neighbor = grid.get(nx, ny, nz);

                    let emit = if block == Block::Water {
                        // Only emit the top surface and exposed sides of water.
                        neighbor == Block::Air && normal[1] >= 0
                    } else if block.is_emissive() {
                        !neighbor.is_opaque()
                    } else {
                        !neighbor.is_opaque() || (neighbor == Block::Glass && block != Block::Glass)
                    };
                    if !emit {
                        continue;
                    }

                    let (verts, idxs) = if block == Block::Water {
                        (&mut water_v, &mut water_i)
                    } else if block.is_emissive() {
                        (&mut emissive_v, &mut emissive_i)
                    } else {
                        (&mut opaque_v, &mut opaque_i)
                    };

                    let base_index = verts.len() as u32;
                    let nvec = Vec3::new(normal[0] as f32, normal[1] as f32, normal[2] as f32);
                    let layer = block.layer(normal[1]);
                    let mut ao = [1.0f32; 4];

                    for i in 0..4 {
                        let px = x as f32 + corners[i][0];
                        let mut py = y as f32 + corners[i][1];
                        let pz = z as f32 + corners[i][2];
                        if block == Block::Water && corners[i][1] > 0.5 {
                            py -= 0.14;
                        }
                        let shade = if block == Block::Water || block.is_emissive() {
                            1.0
                        } else {
                            // Tangent offsets for corner AO in the neighbor plane.
                            let dx = if corners[i][0] > 0.5 { 1 } else { -1 };
                            let dy = if corners[i][1] > 0.5 { 1 } else { -1 };
                            let dz = if corners[i][2] > 0.5 { 1 } else { -1 };
                            let (s1, s2, c) = if normal[0] != 0 {
                                (
                                    grid.is_occluder(nx, y + dy, z),
                                    grid.is_occluder(nx, y, z + dz),
                                    grid.is_occluder(nx, y + dy, z + dz),
                                )
                            } else if normal[1] != 0 {
                                (
                                    grid.is_occluder(x + dx, ny, z),
                                    grid.is_occluder(x, ny, z + dz),
                                    grid.is_occluder(x + dx, ny, z + dz),
                                )
                            } else {
                                (
                                    grid.is_occluder(x + dx, y, nz),
                                    grid.is_occluder(x, y + dy, nz),
                                    grid.is_occluder(x + dx, y + dy, nz),
                                )
                            };
                            grid.vertex_ao(s1, s2, c)
                        };
                        ao[i] = shade;
                        verts.push(
                            Vertex::new(Vec3::new(px, py, pz), nvec)
                                .with_uv(Vec2::new(uvs[i][0], uvs[i][1]))
                                .with_color(SceneColor::linear_rgb(shade, shade, shade))
                                .with_texture_layer(layer),
                        );
                    }

                    // Flip quad diagonal to avoid AO shading asymmetry.
                    if ao[0] + ao[2] > ao[1] + ao[3] {
                        idxs.extend_from_slice(&[
                            base_index,
                            base_index + 1,
                            base_index + 2,
                            base_index,
                            base_index + 2,
                            base_index + 3,
                        ]);
                    } else {
                        idxs.extend_from_slice(&[
                            base_index + 1,
                            base_index + 2,
                            base_index + 3,
                            base_index + 1,
                            base_index + 3,
                            base_index,
                        ]);
                    }
                }
            }
        }
    }

    (
        Mesh::new(opaque_v, opaque_i).expect("opaque voxel mesh is valid"),
        Mesh::new(water_v, water_i).expect("water voxel mesh is valid"),
        Mesh::new(emissive_v, emissive_i).expect("emissive voxel mesh is valid"),
        lantern_positions,
    )
}

#[cfg(feature = "cubex")]
#[allow(clippy::cast_possible_wrap)]
fn tex_hash(x: u32, y: u32, seed: u32) -> i32 {
    let mut h = x
        .wrapping_mul(374_761_393)
        .wrapping_add(y.wrapping_mul(668_265_263))
        .wrapping_add(seed.wrapping_mul(2_246_822_519));
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    ((h ^ (h >> 16)) & 0xff).cast_signed()
}

#[cfg(feature = "cubex")]
#[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
fn shift_rgb(base: [u8; 3], delta: i32, alpha: u8) -> [u8; 4] {
    [
        (i32::from(base[0]) + delta).clamp(0, 255) as u8,
        (i32::from(base[1]) + delta).clamp(0, 255) as u8,
        (i32::from(base[2]) + delta).clamp(0, 255) as u8,
        alpha,
    ]
}

#[cfg(feature = "cubex")]
fn make_tile(mut f: impl FnMut(u32, u32) -> [u8; 4]) -> Texture {
    let mut pixels = Vec::with_capacity(16 * 16 * 4);
    for y in 0..16u32 {
        for x in 0..16u32 {
            pixels.extend_from_slice(&f(x, y));
        }
    }
    Texture::from_rgba8(16, 16, pixels).expect("16x16 voxel tile has valid byte count")
}

/// Builds a crisp 16×16 pixel-art `TextureArray` for the voxel diorama.
#[cfg(feature = "cubex")]
#[allow(
    clippy::too_many_lines,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::comparison_chain
)]
fn build_voxel_texture_array() -> TextureArray {
    let grass_top = make_tile(|x, y| {
        let n = (tex_hash(x, y, 1) % 28) - 14;
        let blade = if tex_hash(x, y, 2) > 205 { 14 } else { 0 };
        shift_rgb([92, 164, 62], n + blade, 255)
    });
    let grass_side = make_tile(|x, y| {
        let overhang = 3 + ((tex_hash(x, 0, 3) % 3) as u32);
        let n = (tex_hash(x, y, 4) % 22) - 11;
        if y < overhang {
            shift_rgb([92, 164, 62], n, 255)
        } else if y == overhang {
            shift_rgb([68, 128, 48], n / 2, 255)
        } else {
            shift_rgb([132, 92, 60], n, 255)
        }
    });
    let dirt = make_tile(|x, y| {
        let n = (tex_hash(x, y, 5) % 26) - 13;
        let pebble = if tex_hash(x, y, 6) > 228 { -18 } else { 0 };
        shift_rgb([132, 92, 60], n + pebble, 255)
    });
    let stone = make_tile(|x, y| {
        let n = (tex_hash(x, y, 7) % 22) - 11;
        let crack = if (x + y * 2) % 9 == 0 && tex_hash(x, y, 8) > 150 {
            -22
        } else {
            0
        };
        shift_rgb([126, 130, 136], n + crack, 255)
    });
    let cobble = make_tile(|x, y| {
        let seam = (y % 5 == 0) || ((x + (y / 5) * 3) % 6 == 0);
        let n = (tex_hash(x, y, 9) % 24) - 12;
        if seam {
            shift_rgb([74, 78, 84], n / 2, 255)
        } else {
            shift_rgb([138, 140, 146], n, 255)
        }
    });
    let log_side = make_tile(|x, y| {
        let ridge = if x % 3 == 0 { -18 } else { 6 };
        let n = (tex_hash(x, y / 2, 10) % 16) - 8;
        shift_rgb([102, 74, 46], ridge + n, 255)
    });
    let log_top = make_tile(|x, y| {
        let dx = (x as i32 - 8).abs();
        let dy = (y as i32 - 8).abs();
        let ring = dx.max(dy);
        let n = (tex_hash(x, y, 11) % 12) - 6;
        if ring >= 6 {
            shift_rgb([92, 66, 40], n, 255)
        } else if ring % 2 == 0 {
            shift_rgb([168, 134, 88], n, 255)
        } else {
            shift_rgb([138, 106, 66], n, 255)
        }
    });
    let planks = make_tile(|x, y| {
        let seam = y % 4 == 0;
        let butt = x == ((y / 4) * 5 + 3) % 16;
        let n = (tex_hash(x, y, 12) % 18) - 9;
        if seam || butt {
            shift_rgb([108, 76, 44], n / 2, 255)
        } else {
            shift_rgb([176, 136, 84], n, 255)
        }
    });
    let leaves = make_tile(|x, y| {
        let n = (tex_hash(x, y, 13) % 34) - 17;
        let shade = if tex_hash(x, y, 14) < 70 { -24 } else { 0 };
        shift_rgb([64, 134, 52], n + shade, 255)
    });
    let sand = make_tile(|x, y| {
        let n = (tex_hash(x, y, 15) % 20) - 10;
        shift_rgb([224, 206, 142], n, 255)
    });
    let water = make_tile(|x, y| {
        let wave = if (x + y * 2) % 7 == 0 { 22 } else { 0 };
        let n = (tex_hash(x, y, 16) % 16) - 8;
        shift_rgb([56, 146, 224], n + wave, 196)
    });
    let roof = make_tile(|x, y| {
        let row = y / 4;
        let tile_seam = y % 4 == 0 || (x + row * 2) % 4 == 0;
        let n = (tex_hash(x, y, 17) % 16) - 8;
        if tile_seam {
            shift_rgb([116, 44, 38], n / 2, 255)
        } else {
            shift_rgb([168, 66, 54], n, 255)
        }
    });
    let glass = make_tile(|x, y| {
        let border = x == 0 || y == 0 || x == 15 || y == 15;
        let glint = (x + y == 7 || x + y == 8) && x > 1 && x < 7;
        if border {
            [116, 92, 68, 255]
        } else if glint {
            [236, 246, 255, 255]
        } else {
            [198, 214, 192, 255]
        }
    });
    let lantern = make_tile(|x, y| {
        let border = x <= 1 || y <= 1 || x >= 14 || y >= 14;
        let dx = (x as i32 - 8).abs();
        let dy = (y as i32 - 8).abs();
        if border {
            [72, 54, 42, 255]
        } else if dx <= 3 && dy <= 3 {
            [255, 244, 186, 255]
        } else {
            [255, 196, 86, 255]
        }
    });

    TextureArray::new(vec![
        grass_top, grass_side, dirt, stone, cobble, log_side, log_top, planks, leaves, sand, water,
        roof, glass, lantern,
    ])
    .expect("all voxel tiles share 16x16 dimensions")
    .with_sampler(
        Sampler::new()
            .with_filter(FilterMode::Nearest)
            .with_wrap(WrapMode::Repeat),
    )
}

#[cfg(not(feature = "cubex"))]
fn append_cubex_page(
    runtime: &mut UiRuntime,
    _: &mut Vec<Subscription>,
    tabs: drawen::WidgetId,
) -> drawen::WidgetId {
    let stack = append_scroll_page(runtime, tabs);
    let card = append_card(
        runtime,
        stack,
        "CubeX · software 3D",
        "The cubex feature is disabled in this build. Enable Drawen's `cubex` feature to present deterministic software-rasterized 3D scenes through CubeXView.",
    );
    append_label(
        runtime,
        card,
        "cargo run -p drawen --example style_showcase --features cubex",
        0.92,
        TextTone::Muted,
    )
}

// ---------------------------------------------------------------------------
// Page content: DSS
// ---------------------------------------------------------------------------

fn append_dss_page(runtime: &mut UiRuntime, tabs: drawen::WidgetId) {
    let stack = append_scroll_page(runtime, tabs);

    let card = append_card(
        runtime,
        stack,
        "Drawen Style Sheets",
        "This isolated sample is styled by SHOWCASE_DSS. The rest of the lab continues to use the live semantic theme, so the two styling layers stay easy to compare.",
    );
    append_label(
        runtime,
        card,
        "Custom properties · calc() · modern rgb()/hsl() · descendant and child combinators · structural and semantic states · !important",
        0.9,
        TextTone::Muted,
    );

    let sample = runtime
        .append_child(card, Styled::new(Container::new()).with_class("dss-sample"))
        .expect("DSS card exists");
    let direct_child = runtime
        .append_child(sample, Container::new())
        .expect("DSS sample exists");
    let controls = runtime
        .append_child(direct_child, VStack::new(8.0))
        .expect("DSS direct child exists");
    let buttons = runtime
        .append_child(controls, VStack::new(8.0))
        .expect("DSS controls exist");

    append_dss_button(runtime, buttons, "First child: :not(.emphasis)", None);
    append_dss_button(
        runtime,
        buttons,
        "Second child: :nth-child(2) + :is(.emphasis)",
        Some("emphasis"),
    );
    append_dss_button(runtime, buttons, "Last child: !important wins", None);

    let checkbox = runtime
        .append_child(controls, Checkbox::with_checked(true))
        .expect("DSS controls exist");
    runtime
        .append_child(
            checkbox,
            Text::styled(
                "Toggle me: checkbox:checked changes the accent",
                TextStyle::new(BASE_FONT_SIZE, Color::WHITE),
            ),
        )
        .expect("DSS checkbox exists");

    let explanation = append_card(
        runtime,
        stack,
        "What to inspect",
        "The outer panel obtains its background, border, radius, and padding from `box.dss-sample`. Its direct child demonstrates `>`. The buttons are descendants: the middle rule wins through :nth-child and :is(), while the final purple background wins because it is !important. Toggle the checkbox to observe the semantic :checked selector.",
    );
    append_label(
        runtime,
        explanation,
        "All custom properties are global stylesheet tokens by design; undefined tokens and invalid expressions fail when parsing the sheet rather than being ignored at paint time.",
        0.9,
        TextTone::Muted,
    );

    let dss_glass_card = append_card(
        runtime,
        stack,
        "DSS backdrop-filter: blur()",
        "Declarative glass through `box.dss-glass { backdrop-filter: blur(16px); background: rgb(22 30 48 / 0.42); }`. DSS accepts both `backdrop-blur: <px>` and `backdrop-filter: blur(<px>)` (clamped to 0..=256px, never inherited).",
    );
    let glass_bg = runtime
        .append_child(
            dss_glass_card,
            Background::new()
                .with_linear_gradient(
                    120.0,
                    vec![
                        GradientStop::new(0.0, Color::rgba8(94, 234, 212, 255)),
                        GradientStop::new(0.35, Color::rgba8(129, 140, 248, 255)),
                        GradientStop::new(0.7, Color::rgba8(244, 114, 182, 255)),
                        GradientStop::new(1.0, Color::rgba8(251, 191, 36, 255)),
                    ],
                )
                .with_radius(14.0),
        )
        .expect("dss glass card exists");
    let glass_pad = runtime
        .append_child(glass_bg, Padding::new(Insets::all(20.0)))
        .expect("dss glass bg exists");
    let dss_glass_box = runtime
        .append_child(
            glass_pad,
            Styled::new(Container::new()).with_class("dss-glass"),
        )
        .expect("dss glass pad exists");
    runtime
        .append_child(
            dss_glass_box,
            Text::styled(
                "Frosted via DSS backdrop-filter: blur(16px) — zero manual PaintContext calls.",
                TextStyle::new(BASE_FONT_SIZE, Color::WHITE),
            ),
        )
        .expect("dss glass box exists");
}

fn append_dss_button(
    runtime: &mut UiRuntime,
    parent: drawen::WidgetId,
    label: &str,
    class: Option<&str>,
) {
    let button = match class {
        Some(class) => Styled::new(Button::new()).with_class(class),
        None => Styled::new(Button::new()),
    };
    let button = runtime
        .append_child(parent, button)
        .expect("DSS controls exist");
    runtime
        .append_child(
            button,
            Text::styled(label, TextStyle::new(BASE_FONT_SIZE, Color::WHITE)),
        )
        .expect("DSS button exists");
}

// ---------------------------------------------------------------------------
// Page content: overlays
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_lines)]
fn append_overlay_page(
    runtime: &mut UiRuntime,
    subscriptions: &mut Vec<Subscription>,
    dirty: &Rc<Cell<bool>>,
    toast_queue: &Rc<RefCell<Vec<ToastTone>>>,
    tabs: drawen::WidgetId,
) -> ToastHandle {
    let stack = append_scroll_page(runtime, tabs);
    let card = append_card(
        runtime,
        stack,
        "Floating surfaces",
        "Tooltips, menus, dialogs, palettes, and toast notifications use the runtime overlay layer: they float above siblings without changing the parent layout.",
    );

    let controls = runtime
        .append_child(card, HStack::new(10.0))
        .expect("overlay card exists");
    let tooltip = runtime
        .append_child(controls, Tooltip::new("A delayed floating hint"))
        .expect("overlay controls exist");
    let tooltip_button = runtime
        .append_child(tooltip, Button::new())
        .expect("tooltip exists");
    append_label(
        runtime,
        tooltip_button,
        "Hover for tooltip",
        0.94,
        TextTone::Primary,
    );

    let popover = runtime
        .append_child(
            controls,
            Popover::new().with_trigger(PopoverTrigger::Primary),
        )
        .expect("overlay controls exist");
    let menu_button = runtime
        .append_child(popover, Button::new())
        .expect("popover exists");
    append_label(runtime, menu_button, "Open menu", 0.94, TextTone::Primary);
    let menu = Menu::new([
        MenuEntry::item("Duplicate").with_shortcut("Ctrl+D"),
        MenuEntry::item("Rename").with_shortcut("F2"),
        MenuEntry::separator(),
        MenuEntry::item("Archive").with_shortcut("Del"),
    ]);
    subscriptions.push(
        menu.selected()
            .subscribe(|index| println!("Popover menu selected row {index}.")),
    );
    runtime.append_child(popover, menu).expect("popover exists");

    let toast_card = append_card(
        runtime,
        stack,
        "Toast notifications",
        "ToastHost stacks transient notifications in a window corner. Each tone resolves a semantic theme color; the queue is drained on the UI thread after the input event.",
    );
    let toast_host = ToastHost::new();
    let toast_handle = toast_host.handle();
    let tones = runtime
        .append_child(toast_card, HStack::new(10.0))
        .expect("toast card exists");
    for (tone, label) in [
        (ToastTone::Info, "Info toast"),
        (ToastTone::Success, "Success toast"),
        (ToastTone::Warning, "Warning toast"),
        (ToastTone::Danger, "Danger toast"),
    ] {
        let button = Button::new();
        subscriptions.push(button.activated().subscribe({
            let toast_queue = Rc::clone(toast_queue);
            move |()| toast_queue.borrow_mut().push(tone)
        }));
        let button = runtime
            .append_child(tones, button)
            .expect("toast tone row exists");
        append_label(runtime, button, label, 0.94, TextTone::Primary);
    }
    let clear = Button::new();
    subscriptions.push(clear.activated().subscribe({
        let toast_handle = toast_handle.clone();
        move |()| toast_handle.clear()
    }));
    let clear = runtime
        .append_child(tones, clear)
        .expect("toast tone row exists");
    append_label(runtime, clear, "Clear all", 0.94, TextTone::Primary);

    let corner_card = append_card(
        runtime,
        stack,
        "Toast corners",
        "ToastHost::with_corner picks any window corner. This second host stacks to the top-left; its handle shows a longer-lived toast directly.",
    );
    let corner_host = ToastHost::new().with_corner(drawen::overlays::ToastCorner::TopLeft);
    let corner_handle = corner_host.handle();
    let corner_button = Button::new();
    subscriptions.push(corner_button.activated().subscribe({
        let corner_handle = corner_handle.clone();
        move |()| {
            let _ = corner_handle.show(
                Toast::new("Top-left corner · 8 s lifetime")
                    .with_tone(ToastTone::Success)
                    .with_duration(Duration::from_secs(8)),
            );
        }
    }));
    let corner_button = runtime
        .append_child(corner_card, corner_button)
        .expect("corner card exists");
    append_label(
        runtime,
        corner_button,
        "Show top-left toast",
        0.94,
        TextTone::Primary,
    );

    let modal_card = append_card(
        runtime,
        stack,
        "Modal dialog and command palette",
        "Both surfaces trap sequential focus and close through the overlay layer on Escape or a scrim click.",
    );

    let dialog_modal = Modal::new();
    let dialog_handle = dialog_modal.handle();
    let dialog_modal = runtime
        .append_child(modal_card, dialog_modal)
        .expect("modal card exists");
    let dialog = runtime
        .append_child(dialog_modal, drawen::overlays::Dialog::new())
        .expect("modal exists");
    let dialog_content = runtime
        .append_child(dialog, VStack::new(10.0))
        .expect("dialog exists");
    append_label(
        runtime,
        dialog_content,
        "Discard draft?",
        1.18,
        TextTone::Primary,
    );
    append_label(
        runtime,
        dialog_content,
        "This dialog is centered by the runtime and receives keyboard focus before the underlying page.",
        0.9,
        TextTone::Muted,
    );
    let close_dialog = Button::new();
    subscriptions.push(close_dialog.activated().subscribe({
        let dialog_handle = dialog_handle.clone();
        let dirty = Rc::clone(dirty);
        move |()| {
            dialog_handle.close();
            dirty.set(true);
        }
    }));
    let close_dialog = runtime
        .append_child(dialog_content, close_dialog)
        .expect("dialog exists");
    append_label(
        runtime,
        close_dialog,
        "Keep editing",
        0.92,
        TextTone::Primary,
    );

    let open_dialog = Button::new();
    subscriptions.push(open_dialog.activated().subscribe({
        let dialog_handle = dialog_handle.clone();
        let dirty = Rc::clone(dirty);
        move |()| {
            dialog_handle.open();
            dirty.set(true);
        }
    }));
    let open_dialog = runtime
        .append_child(modal_card, open_dialog)
        .expect("modal card exists");
    append_label(runtime, open_dialog, "Open dialog", 0.94, TextTone::Primary);

    let palette_modal = Modal::new();
    let palette_handle = palette_modal.handle();
    let palette_modal = runtime
        .append_child(modal_card, palette_modal)
        .expect("modal card exists");
    let palette = CommandPalette::new([
        PaletteCommand::new("Open component gallery").with_hint("Ctrl+O"),
        PaletteCommand::new("Save appearance preset").with_hint("Ctrl+S"),
        PaletteCommand::new("Toggle reduced motion"),
    ]);
    subscriptions.push(
        palette
            .executed()
            .subscribe(|index| println!("Command palette executed command {index}.")),
    );
    runtime
        .append_child(palette_modal, palette)
        .expect("palette modal exists");
    let open_palette = Button::new();
    subscriptions.push(open_palette.activated().subscribe({
        let palette_handle = palette_handle.clone();
        let dirty = Rc::clone(dirty);
        move |()| {
            palette_handle.open();
            dirty.set(true);
        }
    }));
    let open_palette = runtime
        .append_child(modal_card, open_palette)
        .expect("modal card exists");
    append_label(
        runtime,
        open_palette,
        "Open command palette",
        0.94,
        TextTone::Primary,
    );

    let split_card = append_card(
        runtime,
        stack,
        "Split button",
        "The main segment runs the default action; the arrow opens a floating Menu child.",
    );
    let split = SplitButton::new("Save");
    subscriptions.push(split.activated().subscribe(|()| println!("Saved draft.")));
    let split = runtime
        .append_child(split_card, split)
        .expect("split card exists");
    let split_menu = Menu::new([
        MenuEntry::item("Save as…").with_shortcut("Ctrl+Shift+S"),
        MenuEntry::item("Save all"),
    ]);
    subscriptions.push(
        split_menu
            .selected()
            .subscribe(|index| println!("Split button selected action {index}.")),
    );
    runtime
        .append_child(split, split_menu)
        .expect("split button exists");

    runtime
        .append_child(stack, toast_host)
        .expect("overlay stack exists");
    runtime
        .append_child(stack, corner_host)
        .expect("overlay stack exists");
    toast_handle
}

// ---------------------------------------------------------------------------
// Page content: runtime, tasks, diagnostics
// ---------------------------------------------------------------------------

fn append_runtime_page(
    runtime: &mut UiRuntime,
    subscriptions: &mut Vec<Subscription>,
    task_demo: &Rc<TaskDemo>,
    diagnostics: &Property<String>,
    bindings: &mut Vec<Binding>,
    tabs: drawen::WidgetId,
) {
    // The readouts share the application's state properties; watching them
    // turns every changed write into invalidation. Watching is idempotent,
    // so remounting the page never stacks duplicate watchers.
    runtime.watch_layout(&task_demo.status);
    runtime.watch_layout(diagnostics);
    let stack = append_scroll_page(runtime, tabs);

    let task_card = append_card(
        runtime,
        stack,
        "Background tasks",
        "TaskPool runs the job on a worker thread; a UiSender delivers progress and the result to a UiDispatcher, and the UI thread drains them in window_event. Workers never touch widgets, signals, or subscriptions.",
    );
    let actions = runtime
        .append_child(task_card, HStack::new(10.0))
        .expect("task card exists");
    let run = Button::new();
    subscriptions.push(run.activated().subscribe({
        let task_demo = Rc::clone(task_demo);
        move |()| task_demo.start()
    }));
    let run = runtime
        .append_child(actions, run)
        .expect("task actions exist");
    append_label(runtime, run, "Run checksum job", 0.94, TextTone::Primary);
    let cancel = Button::new();
    subscriptions.push(cancel.activated().subscribe({
        let task_demo = Rc::clone(task_demo);
        move |()| task_demo.cancel()
    }));
    let cancel = runtime
        .append_child(actions, cancel)
        .expect("task actions exist");
    append_label(runtime, cancel, "Cancel", 0.94, TextTone::Primary);

    let bar = ProgressBar::with_progress(0.0);
    bindings.push(runtime.bind(&bar.progress(), &task_demo.progress));
    append_form(
        runtime,
        task_card,
        FormRow::new("Progress").with_description(
            "Bound to the task's progress Property — no callbacks in the widget.",
        ),
        bar,
    );
    let status_frame = runtime
        .append_child(task_card, FixedHeight::new(56.0))
        .expect("task card exists");
    runtime
        .append_child(status_frame, LiveText::new(task_demo.status.clone()))
        .expect("status frame exists");

    let diag_card = append_card(
        runtime,
        stack,
        "Frame diagnostics",
        "UiRuntime::stats reports layout/paint passes, timings, command counts, and cache reuse. The readout below is a watched Property sampled after every input event: equal reports are silent, and a changed report invalidates through the watch.",
    );
    let diag_frame = runtime
        .append_child(diag_card, FixedHeight::new(120.0))
        .expect("diagnostics card exists");
    runtime
        .append_child(diag_frame, LiveText::new(diagnostics.clone()))
        .expect("diagnostics frame exists");

    let damage_card = append_card(
        runtime,
        stack,
        "Frame damage contract",
        "The showcase forwards UiRuntime::frame_damage from WindowApplication::frame_damage, so the backend repaints only the damaged region.",
    );
    for line in [
        "Full — rasterize the whole frame; the conservative default.",
        "Region(rect) — only this logical-pixel region changed; the rest keeps its previous pixels.",
        "Unchanged — the frame is identical; the backend still presents the retained frame.",
        "Local changes use invalidate_paint_for(id) / invalidate_rect(rect); geometry changes invalidate layout.",
    ] {
        append_label(runtime, damage_card, line, 0.9, TextTone::Muted);
    }
}

// ---------------------------------------------------------------------------
// Page content: agent bridge
// ---------------------------------------------------------------------------

#[cfg(feature = "agent")]
fn append_agent_page(
    runtime: &mut UiRuntime,
    subscriptions: &mut Vec<Subscription>,
    observation_requested: &Rc<Cell<bool>>,
    report: &Property<String>,
    tabs: drawen::WidgetId,
) {
    runtime.watch_layout(report);
    let stack = append_scroll_page(runtime, tabs);
    let card = append_card(
        runtime,
        stack,
        "Semantic UI inspector",
        "drawen-agent reads the same accessibility tree used by assistive technology. It returns owned data, so an LLM can inspect and drive a UI without screenshots or GPU access.",
    );
    let button = Button::new();
    subscriptions.push(button.activated().subscribe({
        let observation_requested = Rc::clone(observation_requested);
        move |()| observation_requested.set(true)
    }));
    let button = runtime
        .append_child(card, button)
        .expect("agent card exists");
    append_label(
        runtime,
        button,
        "Capture semantic tree",
        0.96,
        TextTone::Primary,
    );
    let frame = runtime
        .append_child(card, FixedHeight::new(260.0))
        .expect("agent card exists");
    runtime
        .append_child(frame, LiveText::new(report.clone()))
        .expect("agent report frame exists");
    append_label(
        runtime,
        card,
        "The report is intentionally compact. Agent::execute can then target a current widget by id, name, or role and receives a fresh snapshot after every action.",
        0.88,
        TextTone::Muted,
    );
}

#[cfg(not(feature = "agent"))]
fn append_agent_page(runtime: &mut UiRuntime, _: &mut Vec<Subscription>, tabs: drawen::WidgetId) {
    let stack = append_scroll_page(runtime, tabs);
    let card = append_card(
        runtime,
        stack,
        "Semantic UI inspector",
        "The agent bridge is opt-in, keeping ordinary applications free of serde and transport dependencies.",
    );
    append_label(
        runtime,
        card,
        "Run `cargo run -p drawen --example style_showcase --features agent` to activate the live semantic-tree inspector. Use `agent-serve` when an external process should use the loopback JSON-lines bridge.",
        0.92,
        TextTone::Muted,
    );
}

// ---------------------------------------------------------------------------
// Page content: Servo browser interop
// ---------------------------------------------------------------------------

fn append_servo_page(runtime: &mut UiRuntime, tabs: drawen::WidgetId) {
    let stack = append_scroll_page(runtime, tabs);
    let card = append_card(
        runtime,
        stack,
        "Servo browser surface",
        "Drawen composites a browser frame through a platform shared texture instead of copying pixels through the CPU.",
    );
    runtime
        .append_child(
            card,
            Chips::new(&[
                "Servo producer",
                "SharedTexture",
                "wgpu consumer",
                "BrowserView",
            ]),
        )
        .expect("Servo card exists");
    append_label(
        runtime,
        card,
        "1. The Servo adapter starts a producer frame on BrowserSurface.  2. Servo renders into the native shared texture and signals it ready.  3. Drawen waits, composites BrowserView in the display list, then releases the texture back to Servo.",
        0.92,
        TextTone::Muted,
    );

    append_label(
        runtime,
        card,
        "Servo shared-texture interop lives in the standalone `drawen-browser` crate (exposing BrowserSurface, SharedTexture, and BrowserView) so wgpu upgrades stay decoupled from the core `drawen` facade. A real browser embedding supplies Servo's native producer context; the showcase intentionally does not fabricate one.",
        0.88,
        TextTone::Muted,
    );

    let contract = append_card(
        runtime,
        stack,
        "Frame ownership contract",
        "The hand-off is explicit so producer and consumer never write or sample the texture at the same time.",
    );
    for text in [
        "begin_producer_frame() → Servo owns the native producer texture.",
        "signal_producer_ready() → makes the completed frame available to Drawen.",
        "begin_consumer_frame() → Drawen waits before submitting BrowserView.",
        "finish_consumer_frame() → returns ownership after the final GPU submission.",
    ] {
        append_label(runtime, contract, text, 0.9, TextTone::Primary);
    }
}

// ---------------------------------------------------------------------------
// Page content: analytics charts
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_lines)]
fn append_charts_page(
    runtime: &mut UiRuntime,
    subscriptions: &mut Vec<Subscription>,
    bindings: &mut Vec<Binding>,
    tabs: drawen::WidgetId,
) {
    let stack = append_scroll_page(runtime, tabs);

    let plot_card = append_card(
        runtime,
        stack,
        "Plot",
        "An XY chart with point, area, and scatter series on one view. Drag to pan, wheel to zoom around the pointer, and press Home or 0 to reset. The crosshair reports data coordinates through cursor_moved(); the application owns the readout.",
    );
    let markers: Vec<(f64, f64)> = (0..=11)
        .map(|index| {
            #[allow(clippy::cast_precision_loss)]
            let x = -6.0 + 1.1 * f64::from(index);
            (x, (x * 0.9).cos())
        })
        .collect();
    let plot = Plot::new()
        .with_series(
            PlotSeries::points(chart_samples())
                .with_label("samples")
                .with_color(Color::rgba8(90, 170, 210, 255)),
        )
        .with_series(
            PlotSeries::area_function(|x| 0.34 + 0.12 * (x * 1.7).sin())
                .with_label("band")
                .with_baseline(-1.25)
                .with_fill_alpha(0.18),
        )
        .with_series(
            PlotSeries::scatter(markers)
                .with_label("markers")
                .with_radius(3.0),
        )
        .with_view(PlotView::new(-6.0, 6.0, -1.5, 1.5))
        .with_x_label("x")
        .with_y_label("y");
    subscriptions.push(plot.view_changed().subscribe(|view| {
        println!(
            "Plot: view x {:.2}..{:.2}, y {:.2}..{:.2}",
            view.x_min(),
            view.x_max(),
            view.y_min(),
            view.y_max()
        );
    }));
    subscriptions.push(plot.cursor_moved().subscribe(|position| {
        if let Some((x, y)) = *position {
            println!("Plot: cursor ({x:.3}, {y:.3})");
        }
    }));
    let plot_frame = runtime
        .append_child(plot_card, FixedHeight::new(300.0))
        .expect("plot card exists");
    runtime
        .append_child(plot_frame, plot)
        .expect("plot frame exists");

    let trends_card = append_card(
        runtime,
        stack,
        "Sparkline, BarChart, and Histogram",
        "Compact analytics widgets over plain data. Bars and buckets expose a Property<Option<usize>> selection and emit changed() only on user picks; the handles replace data without rebuilding the tree.",
    );
    let trend_row = runtime
        .append_child(trends_card, HStack::new(18.0).with_equal(true))
        .expect("trends card exists");
    let spark_column = runtime
        .append_child(trend_row, VStack::new(8.0))
        .expect("trends row exists");
    append_label(runtime, spark_column, "Sparkline", 1.0, TextTone::Primary);
    let spark_frame = runtime
        .append_child(spark_column, FixedHeight::new(94.0))
        .expect("spark column exists");
    runtime
        .append_child(
            spark_frame,
            Sparkline::new(histogram_samples())
                .with_area(true)
                .with_label("Latency trend"),
        )
        .expect("spark frame exists");
    append_label(
        runtime,
        spark_column,
        "A single inline curve with no axes.",
        0.84,
        TextTone::Muted,
    );

    let bar_column = runtime
        .append_child(trend_row, VStack::new(8.0))
        .expect("trends row exists");
    append_label(runtime, bar_column, "BarChart", 1.0, TextTone::Primary);
    let bar_frame = runtime
        .append_child(bar_column, FixedHeight::new(210.0))
        .expect("bar column exists");
    let bars = BarChart::new(vec![
        Bar::new("paint", 58.0),
        Bar::new("layout", 31.0),
        Bar::new("events", 19.0),
        Bar::new("idle", 7.0),
    ])
    .with_values(true);
    subscriptions.push(bars.changed().subscribe(|selection| {
        println!("BarChart: selected {selection:?}");
    }));
    runtime
        .append_child(bar_frame, bars)
        .expect("bar frame exists");
    append_label(
        runtime,
        bar_column,
        "Click a bar or use the arrow keys to select.",
        0.84,
        TextTone::Muted,
    );

    let histogram_column = runtime
        .append_child(trend_row, VStack::new(8.0))
        .expect("trends row exists");
    append_label(
        runtime,
        histogram_column,
        "Histogram",
        1.0,
        TextTone::Primary,
    );
    let histogram_frame = runtime
        .append_child(histogram_column, FixedHeight::new(210.0))
        .expect("histogram column exists");
    let histogram = Histogram::new(histogram_samples(), 16).with_counts(true);
    subscriptions.push(histogram.changed().subscribe(|selection| {
        println!("Histogram: bucket {selection:?}");
    }));
    runtime
        .append_child(histogram_frame, histogram)
        .expect("histogram frame exists");
    append_label(
        runtime,
        histogram_column,
        "Values are re-binned when the data changes.",
        0.84,
        TextTone::Muted,
    );

    let share_card = append_card(
        runtime,
        stack,
        "PieChart and Legend",
        "A donut with percentages and a companion legend. The legend's selection is bound one-way to the chart's, so a slice click highlights its legend row. Slice and legend colors come from the shared series palette.",
    );
    let share_row = runtime
        .append_child(share_card, HStack::new(18.0).with_equal(true))
        .expect("share card exists");
    let pie_frame = runtime
        .append_child(share_row, FixedHeight::new(250.0))
        .expect("share row exists");
    let pie = PieChart::donut(vec![
        Slice::new("paint", 58.0),
        Slice::new("layout", 31.0),
        Slice::new("events", 11.0),
    ])
    .with_percentages(true);
    let pie_selection = pie.selected();
    subscriptions.push(pie.changed().subscribe(|selection| {
        println!("PieChart: selected slice {selection:?}");
    }));
    runtime
        .append_child(pie_frame, pie)
        .expect("pie frame exists");
    let legend_frame = runtime
        .append_child(share_row, FixedHeight::new(250.0))
        .expect("share row exists");
    let legend = Legend::new(vec![
        LegendItem::new("paint"),
        LegendItem::new("layout"),
        LegendItem::new("events"),
    ])
    .with_vertical(true);
    bindings.push(runtime.bind(&legend.selected(), &pie_selection));
    subscriptions.push(legend.changed().subscribe(|selection| {
        println!("Legend: selected item {selection:?}");
    }));
    runtime
        .append_child(legend_frame, legend)
        .expect("legend frame exists");

    let radial_card = append_card(
        runtime,
        stack,
        "Gauge and RadialProgress",
        "Radial readouts render budgeted procedural arc rasters; ticks and needles stay native rotated rects, so they remain sharp at any size. Both expose normalized value properties and cache_stats() budgets.",
    );
    let radial_row = runtime
        .append_child(radial_card, HStack::new(18.0).with_equal(true))
        .expect("radial card exists");
    let gauge_column = runtime
        .append_child(radial_row, VStack::new(8.0))
        .expect("radial row exists");
    append_label(runtime, gauge_column, "Gauge", 1.0, TextTone::Primary);
    let gauge_frame = runtime
        .append_child(gauge_column, FixedHeight::new(230.0))
        .expect("gauge column exists");
    runtime
        .append_child(
            gauge_frame,
            Gauge::with_value(0.0, 100.0, 42.0)
                .with_units("\u{00B0}C")
                .with_sweep(240.0)
                .with_ticks(9)
                .with_label("Temperature gauge"),
        )
        .expect("gauge frame exists");
    append_label(
        runtime,
        gauge_column,
        "A 240-degree arc with a needle and nine ticks.",
        0.84,
        TextTone::Muted,
    );

    let ring_column = runtime
        .append_child(radial_row, VStack::new(8.0))
        .expect("radial row exists");
    append_label(
        runtime,
        ring_column,
        "RadialProgress",
        1.0,
        TextTone::Primary,
    );
    let ring_frame = runtime
        .append_child(ring_column, FixedHeight::new(230.0))
        .expect("ring column exists");
    runtime
        .append_child(
            ring_frame,
            RadialProgress::with_value(0.62)
                .with_percentage(true)
                .with_label("Completion ring"),
        )
        .expect("ring frame exists");
    append_label(
        runtime,
        ring_column,
        "A determinate ring with a percentage center label.",
        0.84,
        TextTone::Muted,
    );

    let heat_card = append_card(
        runtime,
        stack,
        "Heatmap",
        "A tabular value-density grid painted as native rounded rects. Click a cell or use the arrows; the selected cell is a normalized property.",
    );
    let heat_frame = runtime
        .append_child(heat_card, FixedHeight::new(300.0))
        .expect("heat card exists");
    let heatmap = Heatmap::new(
        vec![
            "Mon".to_owned(),
            "Tue".to_owned(),
            "Wed".to_owned(),
            "Thu".to_owned(),
            "Fri".to_owned(),
        ],
        vec![
            "00".to_owned(),
            "06".to_owned(),
            "12".to_owned(),
            "18".to_owned(),
        ],
        vec![
            vec![1.0, 4.0, 9.0, 3.0],
            vec![2.0, 7.0, 5.0, 1.0],
            vec![6.0, 8.0, 11.0, 4.0],
            vec![0.0, 3.0, 7.0, 9.0],
            vec![5.0, 6.0, 8.0, 2.0],
        ],
    )
    .with_values(true)
    .with_label("Requests by weekday and hour");
    subscriptions.push(heatmap.changed().subscribe(|cell| {
        println!("Heatmap: selected cell {cell:?}");
    }));
    runtime
        .append_child(heat_frame, heatmap)
        .expect("heat frame exists");

    let calendar_card = append_card(
        runtime,
        stack,
        "CalendarHeatmap",
        "A GitHub-style calendar. The application supplies the date range and values; the widget never reads the platform clock.",
    );
    let start = Date::new(2024, 1, 1).expect("demo date is valid");
    let end = Date::new(2024, 12, 31).expect("demo date is valid");
    let calendar_frame = runtime
        .append_child(calendar_card, FixedHeight::new(210.0))
        .expect("calendar card exists");
    let calendar = CalendarHeatmap::with_values(start, end, calendar_activity(start))
        .with_label("Commits in 2024");
    subscriptions.push(calendar.changed().subscribe(|day| {
        println!("CalendarHeatmap: selected {day:?}");
    }));
    runtime
        .append_child(calendar_frame, calendar)
        .expect("calendar frame exists");
}

// ---------------------------------------------------------------------------
// Page content: developer tooling
// ---------------------------------------------------------------------------

const CODE_VIEW_SAMPLE: &str = r#"use drawen::{
    UiRuntime,
    widgets::{Button, Text},
};

fn append_button(runtime: &mut UiRuntime, label: &str) {
    let button = Button::new();
    runtime
        .append_child(runtime.root(), button)
        .expect("root exists");
    // Every widget is retained; text stays a child of the button.
    let _ = Text::styled(label, TextStyle::new(13.0, Color::WHITE));
}

fn main() {
    println!("tooling surfaces keep documents virtualized");
}
"#;

const MARKDOWN_SAMPLE: &str = r"# Drawen tooling surfaces

A modest Markdown subset rendered over a **bounded** block cache.

- Headings, quotes, lists, and fenced code
- Inline *emphasis*, `code`, and [links](https://drawen.dev/docs)
- Links emit intent; the application navigates

> The application owns the document and the navigation.

```rust
let view = MarkdownView::new(source);
```
";

const DIFF_OLD_SAMPLE: &str =
    "fn main() {\n    let theme = Theme::dark();\n    render(theme);\n}\n";
const DIFF_NEW_SAMPLE: &str =
    "fn main() {\n    let theme = Theme::light();\n    render(theme);\n    trace(\"ready\");\n}\n";

#[allow(clippy::too_many_lines)]
fn append_tooling_page(
    runtime: &mut UiRuntime,
    subscriptions: &mut Vec<Subscription>,
    bindings: &mut Vec<Binding>,
    tabs: drawen::WidgetId,
) {
    let stack = append_scroll_page(runtime, tabs);

    let code_card = append_card(
        runtime,
        stack,
        "CodeView",
        "Syntax-highlighted, fixed-row, virtualized code with a line-number gutter. The language is a bindable property; long lines clip and selection emits user-only intent.",
    );
    let code = CodeView::new(CODE_VIEW_SAMPLE).with_language(CodeLanguage::Rust);
    subscriptions.push(code.selection_changed().subscribe(|line| {
        println!("CodeView: selected line {line:?}");
    }));
    let code_frame = runtime
        .append_child(code_card, FixedHeight::new(300.0))
        .expect("code card exists");
    runtime
        .append_child(code_frame, code)
        .expect("code frame exists");

    let diff_card = append_card(
        runtime,
        stack,
        "DiffView",
        "An in-house Myers line diff bounded to 4000 lines and 1024 edits. The mode is bindable; stats() reports added, removed, and unchanged rows.",
    );
    let diff = DiffView::new(DIFF_OLD_SAMPLE, DIFF_NEW_SAMPLE).with_mode(DiffMode::SideBySide);
    subscriptions.push(diff.selection_changed().subscribe(|row| {
        println!("DiffView: selected row {row:?}");
    }));
    let diff_frame = runtime
        .append_child(diff_card, FixedHeight::new(260.0))
        .expect("diff card exists");
    runtime
        .append_child(diff_frame, diff)
        .expect("diff frame exists");

    let markdown_card = append_card(
        runtime,
        stack,
        "MarkdownView",
        "Rendered Markdown with shaped blocks in a bounded cache. Links paint with an underline and emit link_activated(); the application owns navigation.",
    );
    let markdown = MarkdownView::new(MARKDOWN_SAMPLE);
    subscriptions.push(
        markdown
            .link_activated()
            .subscribe(|url| println!("MarkdownView: navigate to {url}")),
    );
    let markdown_frame = runtime
        .append_child(markdown_card, FixedHeight::new(320.0))
        .expect("markdown card exists");
    runtime
        .append_child(markdown_frame, markdown)
        .expect("markdown frame exists");

    let tree_card = append_card(
        runtime,
        stack,
        "TreeTable",
        "Hierarchical rows stored flat with stable ids and parent links. Expansion lives in the widget; selection, activation, and twisty toggles are reported as intent.",
    );
    let tree = TreeTable::new(
        vec![
            drawen::widgets::TableColumn::new("Name", 260.0),
            drawen::widgets::TableColumn::new("Size", 100.0),
            drawen::widgets::TableColumn::new("Kind", 140.0),
        ],
        vec![
            TreeTableRow::new(
                "src",
                vec!["src".into(), "\u{2014}".into(), "folder".into()],
            ),
            TreeTableRow::new(
                "main",
                vec!["main.rs".into(), "4 KiB".into(), "source".into()],
            )
            .with_parent("src"),
            TreeTableRow::new(
                "lib",
                vec!["lib.rs".into(), "18 KiB".into(), "source".into()],
            )
            .with_parent("src"),
            TreeTableRow::new(
                "assets",
                vec!["assets".into(), "\u{2014}".into(), "folder".into()],
            ),
            TreeTableRow::new(
                "logo",
                vec!["logo.png".into(), "2 KiB".into(), "image".into()],
            )
            .with_parent("assets"),
            TreeTableRow::new(
                "readme",
                vec!["README.md".into(), "6 KiB".into(), "document".into()],
            ),
        ],
    )
    .with_label("Workspace files");
    subscriptions.push(tree.changed().subscribe(|id| {
        println!("TreeTable: selected {id:?}");
    }));
    subscriptions.push(
        tree.activated()
            .subscribe(|id| println!("TreeTable: activated {id}")),
    );
    subscriptions.push(tree.toggled().subscribe(|(id, expanded)| {
        println!("TreeTable: {id} expanded={expanded}");
    }));
    let tree_frame = runtime
        .append_child(tree_card, FixedHeight::new(250.0))
        .expect("tree card exists");
    runtime
        .append_child(tree_frame, tree)
        .expect("tree frame exists");

    let grid_card = append_card(
        runtime,
        stack,
        "Inspector (PropertyGrid)",
        "Typed property values pick their own editors: text and number edit inline, booleans toggle, choices cycle. changed() fires on user edits only and the application owns the model.",
    );
    let grid = PropertyGrid::new(vec![
        PropertyEntry::new("name", "Name", PropertyValue::Text("drawen".into())),
        PropertyEntry::new("width", "Width", PropertyValue::Number(240.0)),
        PropertyEntry::new("visible", "Visible", PropertyValue::Bool(true)),
        PropertyEntry::new(
            "align",
            "Align",
            PropertyValue::choice(vec!["start".into(), "center".into(), "end".into()], 1),
        ),
        PropertyEntry::new("path", "Path", PropertyValue::Text("/src/lib.rs".into()))
            .with_read_only(true),
    ])
    .with_label("Widget properties");
    subscriptions.push(grid.changed().subscribe(|(id, value)| {
        println!("Inspector: {id} = {value:?}");
    }));
    let grid_frame = runtime
        .append_child(grid_card, FixedHeight::new(250.0))
        .expect("grid card exists");
    runtime
        .append_child(grid_frame, grid)
        .expect("grid frame exists");

    let log_card = append_card(
        runtime,
        stack,
        "LogView",
        "A bounded console that follows the tail. The filter field below is bound to the log's query property with bind_layout, because filtering changes the visible row count. Timestamps are application strings.",
    );
    let filter = SearchField::new().with_placeholder("Filter log entries\u{2026}");
    let log = LogView::with_entries(vec![
        LogEntry::new(LogLevel::Info, "window created at 1440x860").with_timestamp("12:00:01"),
        LogEntry::new(LogLevel::Debug, "layout pass 1: 318 nodes").with_timestamp("12:00:01"),
        LogEntry::new(LogLevel::Info, "bound 6 properties").with_timestamp("12:00:02"),
        LogEntry::new(LogLevel::Warn, "animations disabled in snapshot mode")
            .with_timestamp("12:00:03"),
        LogEntry::new(LogLevel::Error, "media element has no source").with_timestamp("12:00:04"),
        LogEntry::new(LogLevel::Info, "frame damage: 4 regions").with_timestamp("12:00:04"),
        LogEntry::new(LogLevel::Debug, "cache hits 97.4%").with_timestamp("12:00:05"),
        LogEntry::new(LogLevel::Info, "ready").with_timestamp("12:00:06"),
    ])
    .with_capacity(2_000);
    let log_query = log.query();
    bindings.push(runtime.bind_layout(&log_query, &filter.query()));
    append_form(
        runtime,
        log_card,
        FormRow::new("Query")
            .with_description("Typing filters the visible rows; Enter or Escape keeps the query.")
            .without_stretch(),
        filter,
    );
    let log_frame = runtime
        .append_child(log_card, FixedHeight::new(240.0))
        .expect("log card exists");
    runtime
        .append_child(log_frame, log)
        .expect("log frame exists");
}

// ---------------------------------------------------------------------------
// Page content: navigation and progression
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_lines)]
fn append_navigation_page(
    runtime: &mut UiRuntime,
    subscriptions: &mut Vec<Subscription>,
    bindings: &mut Vec<Binding>,
    tabs: drawen::WidgetId,
) {
    let stack = append_scroll_page(runtime, tabs);

    let surfaces_card = append_card(
        runtime,
        stack,
        "Sidebar and NavigationRail",
        "Data-driven navigation addressed by stable ids. Sections paint headers, glyphs paint rail icons, and disabled entries are skipped. changed() fires only on user picks.",
    );
    let surfaces_row = runtime
        .append_child(surfaces_card, HStack::new(18.0).with_equal(true))
        .expect("surfaces card exists");
    let sidebar_column = runtime
        .append_child(surfaces_row, VStack::new(8.0))
        .expect("surfaces row exists");
    append_label(runtime, sidebar_column, "Sidebar", 1.0, TextTone::Primary);
    let sidebar_frame = runtime
        .append_child(sidebar_column, SizedBox::new(Some(300.0), Some(280.0)))
        .expect("sidebar column exists");
    let sidebar = Sidebar::new().with_items(vec![
        NavigationItem::section("Library"),
        NavigationItem::new("books", "Books").with_glyph("B"),
        NavigationItem::new("authors", "Authors").with_glyph("A"),
        NavigationItem::section("System"),
        NavigationItem::new("settings", "Settings").with_enabled(false),
        NavigationItem::new("about", "About"),
    ]);
    subscriptions.push(sidebar.changed().subscribe(|id| {
        println!("Sidebar: selected {id:?}");
    }));
    runtime
        .append_child(sidebar_frame, sidebar)
        .expect("sidebar frame exists");

    let rail_column = runtime
        .append_child(surfaces_row, VStack::new(8.0))
        .expect("surfaces row exists");
    append_label(
        runtime,
        rail_column,
        "NavigationRail",
        1.0,
        TextTone::Primary,
    );
    let rail_frame = runtime
        .append_child(rail_column, SizedBox::new(Some(200.0), Some(280.0)))
        .expect("rail column exists");
    let rail = NavigationRail::new()
        .with_items(vec![
            NavigationItem::new("home", "Home").with_glyph("H"),
            NavigationItem::new("search", "Search").with_glyph("S"),
            NavigationItem::new("library", "Library").with_glyph("L"),
            NavigationItem::new("profile", "Profile").with_glyph("P"),
        ])
        .with_labels(true);
    subscriptions.push(rail.changed().subscribe(|id| {
        println!("NavigationRail: selected {id:?}");
    }));
    runtime
        .append_child(rail_frame, rail)
        .expect("rail frame exists");

    let split_card = append_card(
        runtime,
        stack,
        "NavigationSplitView",
        "Exactly two children: the master pane first and the detail pane second. Drag the divider to resize; resized() fires only for pointer drags and sidebar_width() is a clamped bindable property.",
    );
    let split_frame = runtime
        .append_child(split_card, FixedHeight::new(300.0))
        .expect("split card exists");
    let split = NavigationSplitView::new().with_sidebar_width(230.0);
    subscriptions.push(split.resized().subscribe(|width| {
        println!("NavigationSplitView: sidebar width {width:.0}");
    }));
    let split = runtime
        .append_child(split_frame, split)
        .expect("split frame exists");
    let master = runtime
        .append_child(
            split,
            Sidebar::new().with_items(vec![
                NavigationItem::section("Inbox"),
                NavigationItem::new("today", "Today").with_glyph("T"),
                NavigationItem::new("starred", "Starred").with_glyph("S"),
                NavigationItem::new("archive", "Archive").with_glyph("A"),
            ]),
        )
        .expect("split exists");
    let _ = master;
    let detail = runtime
        .append_child(split, VStack::new(10.0).with_padding(Insets::all(18.0)))
        .expect("split exists");
    append_label(runtime, detail, "Detail pane", 1.3, TextTone::Primary);
    append_label(
        runtime,
        detail,
        "The master width is an ordinary property: drag the divider, or bind it with bind_layout to persist the size. Zero collapses the master pane entirely.",
        0.9,
        TextTone::Muted,
    );
    append_badge(runtime, detail, BadgeTone::Accent, "resizable");

    let crumbs_card = append_card(
        runtime,
        stack,
        "Breadcrumbs",
        "A navigation trail where the last item is the current page and never emits. When space runs out the trail collapses to [first, ellipsis, current]; the ellipsis reports overflow().",
    );
    let crumbs = Breadcrumbs::new()
        .with_items(vec![
            BreadcrumbItem::new("home", "Home"),
            BreadcrumbItem::new("projects", "Projects"),
            BreadcrumbItem::new("drawen", "Drawen"),
            BreadcrumbItem::new("docs", "Documentation"),
            BreadcrumbItem::new("navigation", "Navigation"),
            BreadcrumbItem::new("crumbs", "Breadcrumbs"),
        ])
        .with_separator("/");
    subscriptions.push(
        crumbs
            .navigated()
            .subscribe(|id| println!("Breadcrumbs: navigate to {id}")),
    );
    subscriptions.push(
        crumbs
            .overflow()
            .subscribe(|()| println!("Breadcrumbs: overflow menu requested")),
    );
    runtime
        .append_child(crumbs_card, crumbs)
        .expect("crumbs card exists");

    let flow_card = append_card(
        runtime,
        stack,
        "Stepper and Wizard",
        "Stepper reports step intent; Wizard lays out exactly one page child. Both are bound to the same application-owned step property, while Back/Next drive a WizardHandle.",
    );
    let stepper = Stepper::new([
        StepperStep::new("Account"),
        StepperStep::new("Profile").with_description("Name and avatar"),
        StepperStep::new("Review"),
    ]);
    let step = Property::new(0_usize);
    bindings.push(runtime.bind(&stepper.current(), &step));
    subscriptions.push(stepper.step_clicked().subscribe({
        let step = step.clone();
        move |index| {
            step.set(*index);
        }
    }));
    runtime
        .append_child(flow_card, stepper)
        .expect("flow card exists");

    let wizard = Wizard::new();
    let handle = wizard.handle();
    bindings.push(runtime.bind_layout(&wizard.current(), &step));
    subscriptions.push(handle.step_changed().subscribe({
        let step = step.clone();
        move |index| {
            step.set(*index);
        }
    }));
    subscriptions.push(
        handle
            .finished()
            .subscribe(|()| println!("Wizard: submitted on the last step")),
    );
    let wizard_frame = runtime
        .append_child(flow_card, FixedHeight::new(170.0))
        .expect("flow card exists");
    let wizard = runtime
        .append_child(wizard_frame, wizard)
        .expect("wizard frame exists");
    for (title, message) in [
        (
            "Step 1 \u{2014} Account",
            "Create the account. The wizard only lays out the active page.",
        ),
        (
            "Step 2 \u{2014} Profile",
            "Pick a display name and an avatar. Validation stays in application state.",
        ),
        (
            "Step 3 \u{2014} Review",
            "Confirm the details. Next on the last step emits finished().",
        ),
    ] {
        let page = runtime
            .append_child(wizard, VStack::new(8.0).with_padding(Insets::all(18.0)))
            .expect("wizard exists");
        append_label(runtime, page, title, 1.15, TextTone::Primary);
        append_label(runtime, page, message, 0.9, TextTone::Muted);
    }
    let controls = runtime
        .append_child(flow_card, HStack::new(10.0))
        .expect("flow card exists");
    append_action_button(runtime, subscriptions, controls, "Back", {
        let handle = handle.clone();
        move || handle.back()
    });
    append_action_button(runtime, subscriptions, controls, "Next", {
        let handle = handle.clone();
        move || handle.next()
    });
    append_label(
        runtime,
        flow_card,
        "Back and Next call WizardHandle; the step_changed subscription writes the shared property, and the bind_layout copy switches the visible page.",
        0.86,
        TextTone::Muted,
    );

    let pager_card = append_card(
        runtime,
        stack,
        "Pagination",
        "A compact page navigator for non-virtualized data. User clicks and arrow keys move current and emit page_changed(); the application slices its own data and binds current with bind_layout.",
    );
    let pager = Pagination::new()
        .with_total_items(240)
        .with_page_size(20)
        .with_current(2);
    subscriptions.push(pager.page_changed().subscribe(|page| {
        println!("Pagination: page {}", page + 1);
    }));
    runtime
        .append_child(pager_card, pager)
        .expect("pager card exists");
}

// ---------------------------------------------------------------------------
// Page content: modern inputs
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_lines)]
fn append_inputs_page(
    runtime: &mut UiRuntime,
    subscriptions: &mut Vec<Subscription>,
    bindings: &mut Vec<Binding>,
    drop_status: &Property<String>,
    tabs: drawen::WidgetId,
) -> drawen::WidgetId {
    let stack = append_scroll_page(runtime, tabs);

    let search_card = append_card(
        runtime,
        stack,
        "SearchField",
        "A dedicated search input, not a TextField variant: magnifier, clear button, and a debounce timer that keeps elapsing while hidden and schedules no frames when idle.",
    );
    let search = SearchField::with_query("drawen")
        .with_placeholder("Search documentation\u{2026}")
        .with_debounce(Duration::from_millis(300));
    subscriptions.push(
        search
            .changed()
            .subscribe(|query| println!("SearchField: {query}")),
    );
    subscriptions.push(
        search
            .debounced()
            .subscribe(|query| println!("SearchField debounced: {query}")),
    );
    subscriptions.push(
        search
            .submitted()
            .subscribe(|query| println!("SearchField submitted: {query}")),
    );
    subscriptions.push(
        search
            .cleared()
            .subscribe(|previous| println!("SearchField cleared: {previous}")),
    );
    append_form(
        runtime,
        search_card,
        FormRow::new("Query")
            .with_description("Typing updates immediately; the debounced signal fires after 300 ms of quiet, and Enter submits.")
            .without_stretch(),
        search,
    );

    let multi_card = append_card(
        runtime,
        stack,
        "MultiSelect",
        "A compact control whose options carry checkboxes. The list expands inline (unlike Dropdown, whose list floats), and selected() normalizes sorted, deduplicated, in-range indices on every write.",
    );
    let multi = MultiSelect::new(["Rust", "wgpu", "Vulkan", "Software", "Servo"])
        .with_placeholder("Renderer backends");
    subscriptions.push(multi.changed().subscribe(|indices| {
        println!("MultiSelect: selected {indices:?}");
    }));
    append_form(
        runtime,
        multi_card,
        FormRow::new("Backends")
            .with_description("Click the header to expand, then toggle any number of options.")
            .without_stretch(),
        multi,
    );

    let tag_card = append_card(
        runtime,
        stack,
        "Chips and TagInput",
        "Chip is a selectable filter toggle or a removable token; TagInput turns typed text into trimmed, deduplicated chips. The pending text keeps selection, clipboard, and undo.",
    );
    let chip_row = runtime
        .append_child(tag_card, HStack::new(8.0))
        .expect("tag card exists");
    for (index, label) in ["Stable", "Experimental", "Deprecated"].iter().enumerate() {
        let chip = Chip::new(*label)
            .with_selectable(true)
            .with_selected(index == 0);
        subscriptions.push(chip.toggled().subscribe(move |on| {
            println!("Chip {label}: toggled {on}");
        }));
        runtime
            .append_child(chip_row, chip)
            .expect("chip row exists");
    }
    let removable = Chip::new("Windows")
        .with_removable(true)
        .with_selected(true);
    subscriptions.push(
        removable
            .removed()
            .subscribe(|()| println!("Chip Windows: removed")),
    );
    runtime
        .append_child(chip_row, removable)
        .expect("chip row exists");
    let tag_input = TagInput::new()
        .with_tags(["retained", "frugal"])
        .with_placeholder("Add a tag\u{2026}");
    subscriptions.push(tag_input.changed().subscribe(|tags| {
        println!("TagInput: {tags:?}");
    }));
    append_form(
        runtime,
        tag_card,
        FormRow::new("Tags")
            .with_description(
                "Enter or comma commits a tag; Backspace on an empty editor removes the last one.",
            )
            .without_stretch(),
        tag_input,
    );

    let clock_card = append_card(
        runtime,
        stack,
        "TimePicker and DateRangePicker",
        "Neither widget reads the platform clock: the application supplies the initial time and month. Time steps by the active hour or minute column; the range picker takes two clicks for an inclusive start-end range.",
    );
    let clock_row = runtime
        .append_child(clock_card, HStack::new(18.0).with_equal(true))
        .expect("clock card exists");
    let time_column = runtime
        .append_child(clock_row, VStack::new(8.0))
        .expect("clock row exists");
    append_label(runtime, time_column, "TimePicker", 1.0, TextTone::Primary);
    let time =
        TimePicker::with_time(Time::new(9, 30).expect("demo time is valid")).with_minute_step(5);
    subscriptions.push(
        time.changed()
            .subscribe(|value| println!("TimePicker: {value}")),
    );
    append_form(
        runtime,
        time_column,
        FormRow::new("Alarm")
            .with_description(
                "Arrows and the wheel step the focused column; typing digits edits it.",
            )
            .without_stretch(),
        time,
    );
    append_label(
        runtime,
        time_column,
        "Minutes step by five; hours wrap at 24.",
        0.84,
        TextTone::Muted,
    );

    let range_column = runtime
        .append_child(clock_row, VStack::new(8.0))
        .expect("clock row exists");
    append_label(
        runtime,
        range_column,
        "DateRangePicker",
        1.0,
        TextTone::Primary,
    );
    let range = DateRangePicker::with_month(2026, 11).with_range(
        Date::new(2026, 11, 20).expect("demo date is valid"),
        Date::new(2026, 11, 27).expect("demo date is valid"),
    );
    subscriptions.push(range.changed().subscribe(|range| {
        println!("DateRangePicker: {range:?}");
    }));
    let range_width = runtime
        .append_child(range_column, MaxWidth::new(380.0))
        .expect("range column exists");
    runtime
        .append_child(range_width, range)
        .expect("range width exists");
    append_label(
        runtime,
        range_column,
        "The first click anchors the start, the second completes the range.",
        0.84,
        TextTone::Muted,
    );

    let color_card = append_card(
        runtime,
        stack,
        "ColorPicker, ColorSwatch, and Rating",
        "The picker edits saturation/value, hue, alpha, a hex field, and a palette. Swatches preview alpha over a checkerboard; Rating quantizes stars (the embedded font has no star glyphs, so stars are cached procedural rasters).",
    );
    let color_row = runtime
        .append_child(color_card, HStack::new(18.0).with_equal(true))
        .expect("color card exists");
    let picker_column = runtime
        .append_child(color_row, VStack::new(8.0))
        .expect("color row exists");
    append_label(
        runtime,
        picker_column,
        "ColorPicker",
        1.0,
        TextTone::Primary,
    );
    let picker = ColorPicker::with_color(Color::rgba(0.2, 0.55, 0.85, 0.9));
    let color = picker.color();
    subscriptions.push(
        picker
            .changed()
            .subscribe(|color| println!("ColorPicker: {color:?}")),
    );
    let picker_frame = runtime
        .append_child(picker_column, FixedHeight::new(320.0))
        .expect("picker column exists");
    runtime
        .append_child(picker_frame, picker)
        .expect("picker frame exists");

    let swatch_column = runtime
        .append_child(color_row, VStack::new(12.0))
        .expect("color row exists");
    append_label(
        runtime,
        swatch_column,
        "ColorSwatch (bound)",
        1.0,
        TextTone::Primary,
    );
    let swatches = runtime
        .append_child(swatch_column, HStack::new(10.0))
        .expect("swatch column exists");
    let swatch = ColorSwatch::new(Color::rgba(0.2, 0.55, 0.85, 0.9)).with_size(96.0, 42.0);
    bindings.push(runtime.bind(&swatch.color(), &color));
    runtime
        .append_child(swatches, swatch)
        .expect("swatches row exists");
    let opaque = ColorSwatch::new(Color::rgba(0.2, 0.55, 0.85, 1.0))
        .with_size(96.0, 42.0)
        .with_corner_radius(6.0);
    bindings.push(runtime.bind(&opaque.color(), &color));
    runtime
        .append_child(swatches, opaque)
        .expect("swatches row exists");
    append_label(
        runtime,
        swatch_column,
        "Both swatches follow the picker through one-way bindings; the left one shows alpha over a checkerboard.",
        0.86,
        TextTone::Muted,
    );
    append_label(runtime, swatch_column, "Rating", 1.0, TextTone::Primary);
    let rating = Rating::new()
        .with_max(5)
        .with_half_steps(true)
        .with_value(3.5);
    subscriptions.push(
        rating
            .changed()
            .subscribe(|value| println!("Rating: {value:.1}")),
    );
    runtime
        .append_child(swatch_column, rating)
        .expect("swatch column exists");
    append_label(
        runtime,
        swatch_column,
        "Click a star half for half steps; arrows, Home, and End work from the keyboard.",
        0.86,
        TextTone::Muted,
    );

    // --- New widgets: Security & shortcuts ---
    let security_card = append_card(
        runtime,
        stack,
        "PinInput, PasswordField, and KeybindInput",
        "Focused modern input controls: segmented OTP/PIN entry with auto-advance and masking, a password box with reveal toggle and strength meter, and a shortcut recorder paired with KeyChord parsing.",
    );
    let security_row = runtime
        .append_child(security_card, HStack::new(22.0).with_equal(true))
        .expect("security card exists");

    let pin_col = runtime
        .append_child(security_row, VStack::new(10.0))
        .expect("security row exists");
    append_label(
        runtime,
        pin_col,
        "PinInput · 6-digit OTP",
        0.96,
        TextTone::Primary,
    );
    let otp = PinInput::new().with_value("482");
    subscriptions.push(otp.changed().subscribe(|code| {
        println!("PinInput (OTP): {code}");
    }));
    subscriptions.push(otp.completed().subscribe(|code| {
        println!("PinInput (OTP) completed: {code}");
    }));
    runtime
        .append_child(pin_col, otp)
        .expect("pin column exists");
    append_label(
        runtime,
        pin_col,
        "PinInput · masked 4-digit PIN",
        0.96,
        TextTone::Primary,
    );
    let masked_pin = PinInput::with_cell_count(4)
        .with_masked(true)
        .with_value("19");
    subscriptions.push(masked_pin.changed().subscribe(|code| {
        println!("PinInput (PIN): {code}");
    }));
    runtime
        .append_child(pin_col, masked_pin)
        .expect("pin column exists");

    let pw_col = runtime
        .append_child(security_row, VStack::new(10.0))
        .expect("security row exists");
    append_label(
        runtime,
        pw_col,
        "PasswordField · strength & reveal",
        0.96,
        TextTone::Primary,
    );
    let password = PasswordField::new()
        .with_placeholder("Create a passphrase\u{2026}")
        .with_value("Drawen!2026");
    subscriptions.push(password.changed().subscribe(|_| {
        println!("PasswordField: updated");
    }));
    runtime
        .append_child(pw_col, password)
        .expect("password column exists");

    append_label(
        runtime,
        pw_col,
        "KeybindInput · KeyChord formatter",
        0.96,
        TextTone::Primary,
    );
    let initial_bind = KeyChord::parse("Ctrl+Shift+K")
        .map(|chord| Keybind::new(chord.modifiers(), chord.key().clone()));
    let keybind = KeybindInput::new().with_value(initial_bind);
    let parsed_preview = KeyChord::parse("Ctrl+Shift+P")
        .map(|c| format!("KeyChord::parse(\"Ctrl+Shift+P\") \u{2192} {c}"))
        .unwrap_or_default();
    subscriptions.push(keybind.changed().subscribe(|bind| {
        println!("KeybindInput: {bind:?}");
    }));
    runtime
        .append_child(pw_col, keybind)
        .expect("password column exists");
    append_label(runtime, pw_col, &parsed_preview, 0.80, TextTone::Muted);

    // --- New widgets: Knob & GradientEditor ---
    let studio_card = append_card(
        runtime,
        stack,
        "Knob and GradientEditor",
        "Precision rotary dials for audio and parameter inspectors, plus an interactive multi-stop gradient editor bound live to a full-resolution FillGradient preview surface.",
    );
    let studio_row = runtime
        .append_child(studio_card, HStack::new(24.0).with_equal(true))
        .expect("studio card exists");

    let knobs_col = runtime
        .append_child(studio_row, VStack::new(10.0))
        .expect("studio row exists");
    append_label(
        runtime,
        knobs_col,
        "Rotary Knobs (drag vertically or scroll)",
        0.96,
        TextTone::Primary,
    );
    let knob_row = runtime
        .append_child(knobs_col, HStack::new(18.0))
        .expect("knobs column exists");
    for (label, min, max, value, unit, step) in [
        ("Gain", -24.0, 12.0, -3.5, " dB", 0.5),
        ("Drive", 0.0, 100.0, 62.0, "%", 1.0),
        ("Cutoff", 20.0, 2000.0, 840.0, " Hz", 10.0),
        ("Mix", 0.0, 100.0, 45.0, "%", 1.0),
    ] {
        let knob = Knob::new(min, max, value)
            .with_label(label)
            .with_unit(unit)
            .with_step(step)
            .with_default_value(value)
            .with_diameter(62.0);
        subscriptions.push(knob.changed().subscribe(move |v| {
            println!("Knob {label}: {v:.1}{unit}");
        }));
        runtime
            .append_child(knob_row, knob)
            .expect("knob row exists");
    }
    append_label(
        runtime,
        knobs_col,
        "Hold Shift for fine adjustments; double-click or press R to reset to default.",
        0.82,
        TextTone::Muted,
    );

    let grad_col = runtime
        .append_child(studio_row, VStack::new(10.0))
        .expect("studio row exists");
    append_label(
        runtime,
        grad_col,
        "GradientEditor (live OKLab preview)",
        0.96,
        TextTone::Primary,
    );
    let initial_stops = vec![
        GradientStop::new(0.0, Color::rgba8(56, 189, 248, 255)),
        GradientStop::new(0.5, Color::rgba8(139, 92, 246, 255)),
        GradientStop::new(1.0, Color::rgba8(244, 114, 182, 255)),
    ];
    let editor = GradientEditor::new(initial_stops.clone());
    let editor_stops = editor.stops();
    subscriptions.push(editor.changed().subscribe(|stops| {
        println!("GradientEditor: {} stops", stops.len());
    }));
    runtime
        .append_child(grad_col, editor)
        .expect("gradient column exists");
    runtime
        .append_child(grad_col, LiveGradientPreview::new(editor_stops))
        .expect("gradient column exists");
    append_label(
        runtime,
        grad_col,
        "Click the bar to add a stop, drag handles to reposition, Delete to remove.",
        0.82,
        TextTone::Muted,
    );

    // --- New widget: DropZone ---
    let drop_card = append_card(
        runtime,
        stack,
        "DropZone",
        "A dedicated drag-and-drop file target decoupled from platform dialogs. Pair it with WindowEvent::FilesDropped and set_dragging for live hover feedback.",
    );
    let drop = DropZone::new()
        .with_title("Drop images or vectors here")
        .with_subtitle("Accepts .png, .jpg, .svg, .webp — or click to browse")
        .with_accept(["png", "jpg", "svg", "webp"]);
    let drop_dragging = drop.dragging();
    subscriptions.push(drop.browse_requested().subscribe(|()| {
        println!("DropZone: browse requested");
    }));
    subscriptions.push(drop.files_dropped().subscribe(|files| {
        println!("DropZone: dropped {files:?}");
    }));
    let drop_id = runtime
        .append_child(drop_card, drop)
        .expect("drop card exists");
    let preview_row = runtime
        .append_child(drop_card, HStack::new(12.0))
        .expect("drop card exists");
    let drag_toggle = Switch::new();
    bindings.push(runtime.bind(&drop_dragging, &drag_toggle.checked()));
    runtime
        .append_child(preview_row, drag_toggle)
        .expect("preview row exists");
    append_label(
        runtime,
        preview_row,
        "Preview active drag-hover highlight",
        0.88,
        TextTone::Muted,
    );
    let status_label = Text::styled(
        drop_status.get(),
        TextStyle::new(
            runtime.environment().theme().font_size_sm(),
            runtime.environment().theme().muted_foreground(),
        ),
    );
    bindings.push(runtime.bind_layout(&status_label.text(), drop_status));
    runtime
        .append_child(drop_card, status_label)
        .expect("drop card exists");
    drop_id
}

/// Live gradient preview bound to a `GradientEditor`'s stop property.
struct LiveGradientPreview {
    stops: Property<Vec<GradientStop>>,
}

impl LiveGradientPreview {
    fn new(stops: Property<Vec<GradientStop>>) -> Self {
        Self { stops }
    }
}

impl Widget for LiveGradientPreview {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &drawen::PropertyRegistration<'_>) {
        properties.paint(&self.stops);
    }

    fn layout(
        &mut self,
        _context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        LayoutResult::new(valid_size(available_size(constraints).width(), 54.0))
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        let corners = ShapeCorners::uniform(theme.corner_radius_md());
        let gradient = Gradient::linear(90.0, self.stops.get()).with_space(GradientSpace::Oklab);
        context.fill_rounded_gradient(bounds, corners, gradient);
        context.stroke_rounded_rect(bounds, corners, 1.0, theme.border().with_alpha(0.55));
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// Page content: decorative surfaces and rich text
// ---------------------------------------------------------------------------

/// Rounded specimen tile that clips a `Background` child and renders a crisp
/// high-contrast caption pill over the bottom-left corner.
struct SurfaceCaptionTile {
    title: &'static str,
    subtitle: &'static str,
    title_memo: MemoText,
    subtitle_memo: MemoText,
}

impl SurfaceCaptionTile {
    fn new(title: &'static str, subtitle: &'static str) -> Self {
        Self {
            title,
            subtitle,
            title_memo: MemoText::default(),
            subtitle_memo: MemoText::default(),
        }
    }
}

impl Widget for SurfaceCaptionTile {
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
        let size = valid_size(292.0, 132.0);
        let child_constraints = Constraints::tight(size).unwrap_or(constraints);
        let mut children = Vec::new();
        for index in 0..context.child_count() {
            if let Ok((id, _)) = context.layout_child(index, child_constraints) {
                children.push(ChildLayout::new(id, Point::ZERO));
            }
        }
        let environment = context.environment();
        self.title_memo
            .resolve(environment, self.title, 0.96, Color::WHITE, None);
        self.subtitle_memo.resolve(
            environment,
            self.subtitle,
            0.76,
            Color::rgba8(220, 228, 242, 235),
            None,
        );
        LayoutResult::with_children(size, children)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        let corners = ShapeCorners::uniform(theme.corner_radius_lg());
        context.draw_elevation(bounds, corners, 4.0, theme.shadow_color());
        context.stroke_rounded_rect(bounds, corners, 1.0, theme.border().with_alpha(0.6));
    }

    fn paint_above_children(
        &self,
        context: &mut PaintContext<'_>,
        _environment: &UiEnvironment,
        bounds: Rect,
    ) {
        let pill_rect = Rect::new(
            Point::new(bounds.origin.x + 12.0, bounds.bottom() - 50.0),
            valid_size(bounds.size.width() - 24.0, 38.0),
        );
        let pill_corners = ShapeCorners::uniform(8.0);
        context.fill_rounded_rect(pill_rect, pill_corners, Color::rgba8(8, 12, 20, 178));
        context.stroke_rounded_rect(
            pill_rect,
            pill_corners,
            1.0,
            Color::rgba8(255, 255, 255, 36),
        );
        if let Some(layout) = &self.title_memo.layout {
            context.draw_text(
                layout.clone(),
                Point::new(pill_rect.origin.x + 10.0, pill_rect.origin.y + 4.0),
            );
        }
        if let Some(layout) = &self.subtitle_memo.layout {
            context.draw_text(
                layout.clone(),
                Point::new(pill_rect.origin.x + 10.0, pill_rect.origin.y + 20.0),
            );
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

#[allow(clippy::too_many_lines)]
fn append_surfaces_page(
    runtime: &mut UiRuntime,
    subscriptions: &mut Vec<Subscription>,
    dirty: &Rc<Cell<bool>>,
    tabs: drawen::WidgetId,
) {
    let stack = append_scroll_page(runtime, tabs);

    let background_card = append_card(
        runtime,
        stack,
        "Background gradients and patterns",
        "One decorative widget for gradients and tiles. Gradients paint as first-class FillGradient commands (sharp at any size, corner radius honored); patterns render into one budgeted cached raster. Backgrounds never absorb pointer input.",
    );
    let background_row = runtime
        .append_child(
            background_card,
            Wrap::new().with_spacing(14.0).with_run_spacing(14.0),
        )
        .expect("background card exists");
    let gradients: [(&str, &str, Background); 4] = [
        (
            "Linear 135\u{00B0}",
            "OKLab interpolation",
            Background::new()
                .with_linear_gradient(
                    135.0,
                    GradientStop::even(&[
                        Color::rgba(0.08, 0.28, 0.56, 1.0),
                        Color::rgba(0.46, 0.16, 0.58, 1.0),
                    ]),
                )
                .with_space(GradientSpace::Oklab),
        ),
        (
            "Radial glow",
            "Off-center focal light",
            Background::new()
                .with_radial_gradient(GradientStop::even(&[
                    Color::rgba(0.32, 0.90, 0.80, 1.0),
                    Color::rgba(0.08, 0.14, 0.28, 1.0),
                ]))
                .with_center(0.30, 0.28)
                .with_radius(0.92),
        ),
        (
            "Dots",
            "Cached procedural tile",
            Background::new().with_pattern(
                PatternKind::Dots,
                Color::rgba(0.82, 0.88, 1.0, 0.26),
                Color::rgba(0.08, 0.11, 0.18, 1.0),
                14.0,
            ),
        ),
        (
            "Grid",
            "Blueprint coordinate field",
            Background::new().with_pattern(
                PatternKind::Grid,
                Color::rgba(0.32, 0.90, 0.80, 0.30),
                Color::rgba(0.07, 0.11, 0.18, 1.0),
                18.0,
            ),
        ),
    ];
    for (title, subtitle, background) in gradients {
        let tile = runtime
            .append_child(background_row, SurfaceCaptionTile::new(title, subtitle))
            .expect("background row exists");
        runtime
            .append_child(tile, background.with_size(292.0, 132.0))
            .expect("surface tile exists");
    }

    let states_card = append_card(
        runtime,
        stack,
        "EmptyState and ErrorState",
        "Centered glyph, title, and message blocks with room for one action child. The first child keeps its input; the decorative glyph and text stay transparent to hit-testing.",
    );
    let states_row = runtime
        .append_child(states_card, HStack::new(18.0).with_equal(true))
        .expect("states card exists");
    let empty_frame = runtime
        .append_child(states_row, FixedHeight::new(250.0))
        .expect("states row exists");
    let empty = runtime
        .append_child(
            empty_frame,
            EmptyState::new()
                .with_title("No matching widgets")
                .with_message("Try a broader search or clear the active filters."),
        )
        .expect("empty frame exists");
    append_action_button(runtime, subscriptions, empty, "Clear filters", || {
        println!("EmptyState: clear filters");
    });
    let error_frame = runtime
        .append_child(states_row, FixedHeight::new(250.0))
        .expect("states row exists");
    let error = runtime
        .append_child(
            error_frame,
            ErrorState::new()
                .with_title("Could not load the report")
                .with_message("The renderer did not respond. Check the device and try again."),
        )
        .expect("error frame exists");
    append_action_button(runtime, subscriptions, error, "Retry", || {
        println!("ErrorState: retry");
    });

    let context_card = append_card(
        runtime,
        stack,
        "ContextMenu",
        "Right-click anywhere inside the target to float this menu at the pointer. A primary press outside, Escape, or losing focus closes it; placement flips at the screen edge.",
    );
    let context = ContextMenu::new();
    subscriptions.push(
        context
            .opened()
            .subscribe(|()| println!("ContextMenu: opened")),
    );
    subscriptions.push(
        context
            .closed()
            .subscribe(|()| println!("ContextMenu: closed")),
    );
    let context = runtime
        .append_child(context_card, context)
        .expect("context card exists");
    let target_frame = runtime
        .append_child(context, FixedHeight::new(96.0))
        .expect("context exists");
    let target = runtime
        .append_child(
            target_frame,
            Container::new()
                .with_background(Color::rgba(0.5, 0.55, 0.65, 0.16))
                .with_corner_radius(10.0),
        )
        .expect("context exists");
    let target_pad = runtime
        .append_child(target, Padding::new(Insets::all(18.0)))
        .expect("target exists");
    append_label(
        runtime,
        target_pad,
        "Right-click this region for a context menu.",
        0.96,
        TextTone::Primary,
    );
    let menu = Menu::new([
        MenuEntry::item("Rename").with_shortcut("F2"),
        MenuEntry::item("Duplicate").with_shortcut("Ctrl+D"),
        MenuEntry::separator(),
        MenuEntry::item("Delete").with_shortcut("Del"),
    ]);
    subscriptions.push(
        menu.selected()
            .subscribe(|index| println!("ContextMenu: command {index}")),
    );
    runtime.append_child(context, menu).expect("context exists");

    let overlay_card = append_card(
        runtime,
        stack,
        "Drawer and BottomSheet",
        "Edge-anchored modal panels on the runtime overlay layer: themed scrim, input blocking, focus trap and restore, and light dismissal. The child owns its surface.",
    );
    let button_row = runtime
        .append_child(overlay_card, HStack::new(10.0))
        .expect("overlay card exists");
    let drawer = Drawer::new(DrawerEdge::Left);
    let drawer_handle = drawer.handle();
    subscriptions.push(
        drawer_handle
            .opened()
            .subscribe(|()| println!("Drawer: opened")),
    );
    subscriptions.push(
        drawer_handle
            .closed()
            .subscribe(|()| println!("Drawer: closed")),
    );
    let drawer = runtime
        .append_child(overlay_card, drawer)
        .expect("overlay card exists");
    let panel = runtime
        .append_child(drawer, Card::new())
        .expect("drawer exists");
    let panel_column = runtime
        .append_child(panel, VStack::new(10.0))
        .expect("panel exists");
    append_label(
        runtime,
        panel_column,
        "Left drawer",
        1.25,
        TextTone::Primary,
    );
    append_label(
        runtime,
        panel_column,
        "Scrim click, Escape, or focus loss closes this panel and restores focus to the opener.",
        0.9,
        TextTone::Muted,
    );
    append_action_button(runtime, subscriptions, panel_column, "Close drawer", {
        let handle = drawer_handle.clone();
        let dirty = Rc::clone(dirty);
        move || {
            handle.close();
            dirty.set(true);
        }
    });
    append_action_button(runtime, subscriptions, button_row, "Open drawer", {
        let handle = drawer_handle;
        let dirty = Rc::clone(dirty);
        move || {
            handle.open();
            dirty.set(true);
        }
    });

    let sheet = BottomSheet::new();
    let sheet_handle = sheet.handle();
    let sheet = runtime
        .append_child(overlay_card, sheet)
        .expect("overlay card exists");
    let sheet_panel = runtime
        .append_child(sheet, Card::new())
        .expect("sheet exists");
    let sheet_column = runtime
        .append_child(sheet_panel, VStack::new(10.0))
        .expect("sheet panel exists");
    append_label(
        runtime,
        sheet_column,
        "Bottom sheet",
        1.25,
        TextTone::Primary,
    );
    append_label(
        runtime,
        sheet_column,
        "The bottom edge hosts a sheet instead of a side panel; the same handle and dismissal rules apply.",
        0.9,
        TextTone::Muted,
    );
    append_action_button(runtime, subscriptions, sheet_column, "Close sheet", {
        let handle = sheet_handle.clone();
        let dirty = Rc::clone(dirty);
        move || {
            handle.close();
            dirty.set(true);
        }
    });
    append_action_button(runtime, subscriptions, button_row, "Open sheet", {
        let handle = sheet_handle;
        let dirty = Rc::clone(dirty);
        move || {
            handle.open();
            dirty.set(true);
        }
    });

    let text_card = append_card(
        runtime,
        stack,
        "Rich text: spans, links, icons, and selection",
        "TextSpan recolors or refonts byte ranges when the label reshapes; TextLink underlines ranges and emits link_activated() on click; TextIcon fills a U+FFFC placeholder with an inline image. Selection is drivable programmatically.",
    );
    let base_style = TextStyle::new(BASE_FONT_SIZE, Color::rgba8(148, 163, 184, 255));
    let link_source = "Open the release notes or browse the changelog for the full story.";
    let notes = link_source
        .find("release notes")
        .expect("sample text contains the link label");
    let changelog = link_source
        .find("changelog")
        .expect("sample text contains the link label");
    let rich = Text::styled(link_source, base_style.clone())
        .with_link(
            notes..notes + "release notes".len(),
            "https://drawen.dev/releases",
        )
        .with_link(
            changelog..changelog + "changelog".len(),
            "https://drawen.dev/changelog",
        )
        .selectable();
    subscriptions.push(
        rich.link_activated()
            .subscribe(|url| println!("Text link: navigate to {url}")),
    );
    runtime
        .append_child(text_card, rich)
        .expect("text card exists");

    let span_source = "Colored spans and a linked phrase, shaped once.";
    let linked = span_source
        .find("linked phrase")
        .expect("sample text contains the link label");
    let spans = Text::styled(span_source, base_style.clone())
        .with_spans(vec![
            TextSpan::colored(0..13, Color::rgba8(94, 234, 212, 255)),
            TextSpan::colored(18..33, Color::rgba8(167, 139, 250, 255)),
        ])
        .with_link(
            linked..linked + "linked phrase".len(),
            "https://drawen.dev/text",
        );
    runtime
        .append_child(text_card, spans)
        .expect("text card exists");

    let icon_source = "Release readiness \u{FFFC} verified by the runtime suite.";
    let icon_byte = icon_source
        .find('\u{FFFC}')
        .expect("sample text contains an icon placeholder");
    let icon = TextIcon::new(icon_byte, Arc::new(drawen_logo()), Size::new(18.0, 18.0));
    runtime
        .append_child(
            text_card,
            Text::styled(icon_source, base_style.clone()).with_icons(vec![icon]),
        )
        .expect("text card exists");

    let mut selected = Text::styled(
        "This paragraph highlights its first four words programmatically.",
        base_style,
    )
    .selectable();
    let _ = selected.select(0.."This".len());
    runtime
        .append_child(text_card, selected)
        .expect("text card exists");
}

// ---------------------------------------------------------------------------
// Page content: visual foundations
// ---------------------------------------------------------------------------

/// One step of a theme token scale, visualized by the foundations page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScaleToken {
    Xs,
    Sm,
    Md,
    Lg,
    Xl,
    Xxl,
    Pill,
}

impl ScaleToken {
    const SPACING: [Self; 5] = [Self::Xs, Self::Sm, Self::Md, Self::Lg, Self::Xl];
    const TYPE: [Self; 5] = [Self::Sm, Self::Md, Self::Lg, Self::Xl, Self::Xxl];
    const RADIUS: [Self; 5] = [Self::Sm, Self::Md, Self::Lg, Self::Xl, Self::Pill];

    const fn label(self) -> &'static str {
        match self {
            Self::Xs => "xs",
            Self::Sm => "sm",
            Self::Md => "md",
            Self::Lg => "lg",
            Self::Xl => "xl",
            Self::Xxl => "xxl",
            Self::Pill => "pill",
        }
    }

    fn spacing(self, theme: &dyn Theme) -> f32 {
        match self {
            Self::Xs => theme.spacing_xs(),
            Self::Sm => theme.spacing_sm(),
            Self::Md => theme.spacing_md(),
            Self::Lg => theme.spacing_lg(),
            Self::Xl => theme.spacing_xl(),
            Self::Xxl => theme.spacing_xl() * 1.5,
            Self::Pill => theme.spacing_xl() * 2.0,
        }
    }

    fn type_size(self, theme: &dyn Theme) -> f32 {
        match self {
            Self::Sm | Self::Xs | Self::Pill => theme.font_size_sm(),
            Self::Md => theme.font_size_md(),
            Self::Lg => theme.font_size_lg(),
            Self::Xl => theme.font_size_xl(),
            Self::Xxl => theme.font_size_xxl(),
        }
    }

    fn radius(self, theme: &dyn Theme) -> f32 {
        match self {
            Self::Sm | Self::Xs | Self::Xxl => theme.corner_radius_sm(),
            Self::Md => theme.corner_radius_md(),
            Self::Lg => theme.corner_radius_lg(),
            Self::Xl => theme.corner_radius_xl(),
            Self::Pill => theme.corner_radius_pill(),
        }
    }
}

/// A horizontal bar whose width is one live theme spacing token.
struct SpacingBar {
    token: ScaleToken,
    memo: MemoText,
}

impl SpacingBar {
    fn new(token: ScaleToken) -> Self {
        Self {
            token,
            memo: MemoText::default(),
        }
    }
}

impl Widget for SpacingBar {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn layout(&mut self, context: &mut LayoutContext<'_>, _: Constraints) -> LayoutResult {
        let environment = context.environment();
        let value = self.token.spacing(environment.theme());
        let bar = value * 2.4 + 6.0;
        let text = format!("{value:.0} px");
        let layout = self.memo.resolve_live(
            environment,
            &text,
            0.7,
            environment.theme().muted_foreground(),
            None,
        );
        LayoutResult::new(valid_size(bar + 10.0 + layout.size().width(), 20.0))
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        let value = self.token.spacing(theme);
        let bar = Rect::new(
            bounds.origin,
            valid_size(value * 2.4 + 6.0, bounds.size.height()),
        );
        let radius = (bar.size.height() * 0.5).min(theme.corner_radius_sm().max(2.0));
        context.fill_rounded_rect(bar, radius, theme.accent().mix(theme.surface(), 0.15));
        if let Some(layout) = &self.memo.layout {
            context.draw_text(
                layout.clone(),
                Point::new(
                    bar.right() + 10.0,
                    bar.origin.y + (bar.size.height() - layout.size().height()) * 0.5,
                ),
            );
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// A square whose rounded corners are one live theme radius token.
struct RadiusSample {
    token: ScaleToken,
}

impl RadiusSample {
    const fn new(token: ScaleToken) -> Self {
        Self { token }
    }
}

impl Widget for RadiusSample {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn layout(&mut self, _: &mut LayoutContext<'_>, _: Constraints) -> LayoutResult {
        LayoutResult::new(valid_size(64.0, 64.0))
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        let radii = self.token.radius(theme);
        context.fill_rounded_rect(bounds, radii, theme.surface().mix(theme.accent(), 0.28));
        context.stroke_rounded_rect(bounds, radii, 1.0, theme.border());
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// A sample line shaped at one live theme font size.
struct TypeSample {
    token: ScaleToken,
    memo: MemoText,
}

impl TypeSample {
    fn new(token: ScaleToken) -> Self {
        Self {
            token,
            memo: MemoText::default(),
        }
    }
}

impl Widget for TypeSample {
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
        let environment = context.environment();
        let theme = environment.theme();
        let scale = self.token.type_size(theme) / theme.font_size().max(1.0);
        let layout = self
            .memo
            .resolve(environment, "Aa 0123", scale, theme.foreground(), None);
        LayoutResult::new(constraints.constrain(layout.size()))
    }

    fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: Rect) {
        if let Some(layout) = &self.memo.layout {
            context.draw_text(layout.clone(), bounds.origin);
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// One raised tile on the elevation ladder.
struct ElevationSample {
    elevation: f32,
}

impl ElevationSample {
    const fn new(elevation: f32) -> Self {
        Self { elevation }
    }
}

impl Widget for ElevationSample {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
        let width = available_size(constraints).width();
        LayoutResult::new(valid_size(width, 108.0))
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        let surface = bounds.inset(Insets::new(26.0, 10.0, 30.0, 10.0));
        let radius = theme.corner_radius_lg();
        context.draw_elevation(surface, radius, self.elevation, theme.shadow_color());
        let fill = tint_surface(
            theme.raised_surface().mix(theme.accent(), 0.06),
            theme.elevation_tint(self.elevation),
        );
        context.fill_rounded_rect(surface, radius, fill);
        context.stroke_rounded_rect(surface, radius, 1.0, theme.border());
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// The corner recipes the shape row demonstrates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShapeKind {
    Uniform,
    PerCorner,
    Squircle,
    Pill,
}

impl ShapeKind {
    const ALL: [Self; 4] = [Self::Uniform, Self::PerCorner, Self::Squircle, Self::Pill];

    const fn label(self) -> &'static str {
        match self {
            Self::Uniform => "uniform",
            Self::PerCorner => "per-corner",
            Self::Squircle => "squircle",
            Self::Pill => "pill",
        }
    }
}

/// A rounded surface painted with one [`ShapeCorners`] recipe.
struct ShapeSample {
    kind: ShapeKind,
}

impl ShapeSample {
    const fn new(kind: ShapeKind) -> Self {
        Self { kind }
    }

    fn corners(&self, theme: &dyn Theme) -> ShapeCorners {
        match self.kind {
            ShapeKind::Uniform => ShapeCorners::uniform(theme.corner_radius_lg()),
            ShapeKind::PerCorner => ShapeCorners::new(CornerRadii::new(
                theme.corner_radius_xl(),
                theme.corner_radius_sm(),
                0.0,
                theme.corner_radius_lg(),
            )),
            ShapeKind::Squircle => {
                ShapeCorners::uniform(theme.corner_radius_lg()).with_squircle(4.5)
            }
            ShapeKind::Pill => ShapeCorners::uniform(theme.corner_radius_pill()),
        }
    }
}

impl Widget for ShapeSample {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
        let width = available_size(constraints).width();
        LayoutResult::new(valid_size(width, 116.0))
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        let side = (bounds.size.height() - 24.0)
            .min(bounds.size.width() - 16.0)
            .max(16.0);
        let surface = Rect::new(
            Point::new(
                bounds.origin.x + (bounds.size.width() - side) * 0.5,
                bounds.origin.y + (bounds.size.height() - side) * 0.5,
            ),
            valid_size(side, side),
        );
        let corners = self.corners(theme);
        context.fill_rounded_rect(surface, corners, theme.surface().mix(theme.accent(), 0.24));
        context.stroke_rounded_rect(surface, corners, 1.0, theme.border());
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// The easing presets plotted as sampled dots.
const EASING_CURVES: [(Easing, &str, [u8; 3]); 4] = [
    (Easing::LINEAR, "Linear", [148, 163, 184]),
    (Easing::SMOOTH, "Smooth", [94, 234, 212]),
    (Easing::EASE_OUT, "Ease out", [167, 139, 250]),
    (Easing::EASE_IN_OUT, "Ease in-out", [251, 191, 36]),
];

/// A static plot of the built-in easing curves.
struct EasingPlot {
    memos: Vec<MemoText>,
}

impl EasingPlot {
    fn new() -> Self {
        Self {
            memos: (0..EASING_CURVES.len())
                .map(|_| MemoText::default())
                .collect(),
        }
    }
}

impl Widget for EasingPlot {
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
        let environment = context.environment();
        let theme = environment.theme();
        for (memo, (_, label, _)) in self.memos.iter_mut().zip(EASING_CURVES) {
            memo.resolve(environment, label, 0.76, theme.muted_foreground(), None);
        }
        let width = available_size(constraints).width();
        LayoutResult::new(valid_size(width, 200.0))
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        let background = theme.background().mix(theme.surface(), 0.4);
        context.fill_rounded_rect(bounds, theme.corner_radius_sm(), background);
        let plot = bounds.inset(Insets::new(14.0, 14.0, 48.0, 14.0));
        context.fill_rounded_rect(
            plot,
            theme.corner_radius_sm(),
            theme.surface().mix(background, 0.35),
        );
        // Subtle dashed horizontal gridlines.
        for step in 0..=4 {
            let y = plot.origin.y + plot.size.height() * usize_to_f32(step) / 4.0;
            context.draw_line_styled(
                Point::new(plot.origin.x, y),
                Point::new(plot.right(), y),
                StrokeStyle::new(1.0).with_dash([4.0, 5.0], 0.0),
                theme.overlay(if step == 0 || step == 4 { 0.16 } else { 0.08 }),
            );
        }
        // Subtle vertical quarter ticks.
        for step in 1..4 {
            let x = plot.origin.x + plot.size.width() * usize_to_f32(step) / 4.0;
            context.draw_line_styled(
                Point::new(x, plot.origin.y),
                Point::new(x, plot.bottom()),
                StrokeStyle::new(1.0).with_dash([3.0, 6.0], 0.0),
                theme.overlay(0.06),
            );
        }
        let samples: usize = 64;
        for (idx, (curve, _, rgb)) in EASING_CURVES.iter().enumerate() {
            let color = Color::rgba8(rgb[0], rgb[1], rgb[2], 255);
            let mut path = Path::new();
            let mut area = Path::new();
            for step in 0..=samples {
                let t = usize_to_f32(step) / usize_to_f32(samples);
                let x = plot.origin.x + t * plot.size.width();
                let y = plot.bottom() - curve.at(t) * plot.size.height();
                if step == 0 {
                    path.move_to(Point::new(x, y));
                    area.move_to(Point::new(x, plot.bottom()));
                    area.line_to(Point::new(x, y));
                } else {
                    path.line_to(Point::new(x, y));
                    area.line_to(Point::new(x, y));
                }
            }
            if idx == 1 {
                area.line_to(Point::new(plot.right(), plot.bottom()));
                area.close();
                context.fill_path(Arc::new(area), color.with_alpha(0.11));
            }
            context.stroke_path(
                Arc::new(path),
                StrokeStyle::new(2.25)
                    .with_cap(LineCap::Round)
                    .with_join(LineJoin::Round),
                color,
            );
            // Crisp endpoint anchor dot.
            let end_y = plot.bottom() - curve.at(1.0) * plot.size.height();
            context.fill_circle(Point::new(plot.right(), end_y), 3.0, color);
        }
        let legend_y = bounds.bottom() - 34.0;
        for (index, (memo, (_, _, rgb))) in self.memos.iter().zip(EASING_CURVES).enumerate() {
            let column = usize_to_f32(index % 2);
            let row = usize_to_f32(index / 2);
            let x = bounds.origin.x + 14.0 + column * (bounds.size.width() * 0.5);
            let y = legend_y + row * 17.0;
            context.fill_rounded_rect(
                Rect::new(Point::new(x, y + 3.0), valid_size(12.0, 4.0)),
                2.0,
                Color::rgba8(rgb[0], rgb[1], rgb[2], 255),
            );
            if let Some(layout) = &memo.layout {
                context.draw_text(layout.clone(), Point::new(x + 18.0, y));
            }
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// The spring presets, integrated once when the widget is built.
const SPRING_CURVES: [(Spring, &str, [u8; 3]); 3] = [
    (Spring::SOFT, "Soft", [148, 163, 184]),
    (Spring::STANDARD, "Standard", [94, 234, 212]),
    (Spring::BOUNCY, "Bouncy", [251, 191, 36]),
];

/// A static plot of sampled spring motion.
struct SpringPlot {
    series: [Vec<f32>; 3],
    memos: Vec<MemoText>,
}

impl SpringPlot {
    fn new() -> Self {
        let series = SPRING_CURVES.map(|(spring, _, _)| {
            let mut motion = SpringMotion::new(0.0, 0.0);
            let mut values = Vec::with_capacity(140);
            for _ in 0..140 {
                motion.advance(spring, 1.0, Duration::from_millis(8));
                values.push(motion.value());
            }
            values
        });
        Self {
            series,
            memos: (0..SPRING_CURVES.len())
                .map(|_| MemoText::default())
                .collect(),
        }
    }
}

impl Widget for SpringPlot {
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
        let environment = context.environment();
        let theme = environment.theme();
        for (memo, (_, label, _)) in self.memos.iter_mut().zip(SPRING_CURVES) {
            memo.resolve(environment, label, 0.76, theme.muted_foreground(), None);
        }
        let width = available_size(constraints).width();
        LayoutResult::new(valid_size(width, 200.0))
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        let background = theme.background().mix(theme.surface(), 0.4);
        context.fill_rounded_rect(bounds, theme.corner_radius_sm(), background);
        let plot = bounds.inset(Insets::new(14.0, 14.0, 48.0, 14.0));
        context.fill_rounded_rect(
            plot,
            theme.corner_radius_sm(),
            theme.surface().mix(background, 0.35),
        );
        let baseline = plot.bottom() - (1.0 / 1.55) * plot.size.height();
        let zero_line = plot.bottom() - (0.2 / 1.55) * plot.size.height();
        context.draw_line_styled(
            Point::new(plot.origin.x, zero_line),
            Point::new(plot.right(), zero_line),
            StrokeStyle::new(1.0).with_dash([3.0, 5.0], 0.0),
            theme.overlay(0.08),
        );
        context.draw_line_styled(
            Point::new(plot.origin.x, baseline),
            Point::new(plot.right(), baseline),
            StrokeStyle::new(1.25).with_dash([5.0, 4.0], 0.0),
            theme.overlay(0.24),
        );
        for (idx, (values, (_, _, rgb))) in self.series.iter().zip(SPRING_CURVES).enumerate() {
            let color = Color::rgba8(rgb[0], rgb[1], rgb[2], 255);
            let last = usize_to_f32(values.len().saturating_sub(1)).max(1.0);
            let mut path = Path::new();
            let mut area = Path::new();
            for (index, value) in values.iter().enumerate() {
                let t = usize_to_f32(index) / last;
                let normalized = (value + 0.2) / 1.55;
                let x = plot.origin.x + t * plot.size.width();
                let y = plot.bottom() - normalized * plot.size.height();
                if index == 0 {
                    path.move_to(Point::new(x, y));
                    area.move_to(Point::new(x, zero_line));
                    area.line_to(Point::new(x, y));
                } else {
                    path.line_to(Point::new(x, y));
                    area.line_to(Point::new(x, y));
                }
            }
            if idx == 1 {
                area.line_to(Point::new(plot.right(), zero_line));
                area.close();
                context.fill_path(Arc::new(area), color.with_alpha(0.10));
            }
            context.stroke_path(
                Arc::new(path),
                StrokeStyle::new(2.25)
                    .with_cap(LineCap::Round)
                    .with_join(LineJoin::Round),
                color,
            );
        }
        let legend_y = bounds.bottom() - 30.0;
        for (index, (memo, (_, _, rgb))) in self.memos.iter().zip(SPRING_CURVES).enumerate() {
            let x = bounds.origin.x + 14.0 + usize_to_f32(index) * (bounds.size.width() / 3.0);
            context.fill_rounded_rect(
                Rect::new(Point::new(x, legend_y + 5.0), valid_size(12.0, 4.0)),
                2.0,
                Color::rgba8(rgb[0], rgb[1], rgb[2], 255),
            );
            if let Some(layout) = &memo.layout {
                context.draw_text(layout.clone(), Point::new(x + 18.0, legend_y));
            }
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// Vivid chromatic backdrop with four `paint_glass_surface` panes comparing
/// `Solid`, `Subtle`, `Frosted`, and `Crystal` (liquid glass with refraction
/// and chromatic dispersion).
struct GlassGalleryPanel {
    appearance: Option<Rc<RefCell<Appearance>>>,
    labels: [MemoText; 4],
    captions: [MemoText; 4],
}

impl GlassGalleryPanel {
    fn new(appearance: Rc<RefCell<Appearance>>) -> Self {
        Self {
            appearance: Some(appearance),
            labels: std::array::from_fn(|_| MemoText::default()),
            captions: std::array::from_fn(|_| MemoText::default()),
        }
    }

    fn static_gallery() -> Self {
        Self {
            appearance: None,
            labels: std::array::from_fn(|_| MemoText::default()),
            captions: std::array::from_fn(|_| MemoText::default()),
        }
    }

    const TINTS: [[u8; 3]; 6] = [
        [20, 184, 166],
        [99, 102, 241],
        [236, 72, 153],
        [245, 158, 11],
        [56, 189, 248],
        [139, 92, 246],
    ];

    fn paint_backdrop(context: &mut PaintContext<'_>, bounds: Rect) {
        let radius = 14.0;
        context.with_rounded_clip(bounds, radius, |context| {
            let band_width = bounds.size.width() / usize_to_f32(Self::TINTS.len());
            for (index, rgb) in Self::TINTS.iter().enumerate() {
                let band = Rect::new(
                    Point::new(
                        bounds.origin.x + usize_to_f32(index) * band_width,
                        bounds.origin.y,
                    ),
                    valid_size(band_width + 1.0, bounds.size.height()),
                );
                context.fill_rect(band, Color::rgba8(rgb[0], rgb[1], rgb[2], 255));
            }
            // High-contrast rings and diagonal stripes make SDF edge refraction and
            // chromatic R/G/B dispersion immediately visible around liquid-glass rims.
            for ring in 0..4 {
                let t = usize_to_f32(ring);
                let center = Point::new(
                    bounds.origin.x + bounds.size.width() * (0.14 + t * 0.24),
                    bounds.origin.y
                        + bounds.size.height() * if ring % 2 == 0 { 0.34 } else { 0.66 },
                );
                context.fill_circle(center, 34.0, Color::rgba8(255, 255, 255, 200));
                context.stroke_circle(
                    center,
                    44.0,
                    StrokeStyle::new(4.0),
                    Color::rgba8(15, 23, 42, 210),
                );
            }
            for i in 0..16 {
                let x = bounds.origin.x + usize_to_f32(i) * (bounds.size.width() / 14.0) - 40.0;
                context.draw_line(
                    Point::new(x, bounds.origin.y),
                    Point::new(x + 90.0, bounds.origin.y + bounds.size.height()),
                    3.0,
                    Color::rgba8(255, 255, 255, 90),
                );
            }
        });
    }
}

impl Widget for GlassGalleryPanel {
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
        let width = available_size(constraints).width();
        let pane_width = ((width - 64.0) / 4.0 - 20.0).max(40.0);
        let env = context.environment();
        let fg = env.theme().foreground();
        let caption_color = fg.with_alpha(0.84);
        let specs = [
            ("Solid", "opaque · 0 px blur"),
            ("Subtle", "10 px · 0.72 tint"),
            ("Frosted", "18 px · 0.62 tint"),
            ("Crystal", "26 px · refr 6 · disp 1.25"),
        ];
        for (i, (title, caption)) in specs.iter().enumerate() {
            self.labels[i].resolve(env, title, 0.96, fg, Some(pane_width));
            self.captions[i].resolve(env, caption, 0.72, caption_color, Some(pane_width));
        }
        LayoutResult::new(valid_size(width, 196.0))
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        Self::paint_backdrop(context, bounds);
        let gap = 14.0;
        let pad_x = 18.0;
        let pad_y = 22.0;
        let inner_w = (bounds.size.width() - pad_x * 2.0 - gap * 3.0).max(80.0);
        let pane_w = inner_w / 4.0;
        let pane_h = (bounds.size.height() - pad_y * 2.0).max(40.0);
        let live = self.appearance.as_ref().map(|a| *a.borrow());
        let specs = [
            (GlassPreset::Solid, GlassSpec::SOLID),
            (GlassPreset::Subtle, GlassSpec::SUBTLE),
            (GlassPreset::Frosted, GlassSpec::FROSTED),
            (GlassPreset::Crystal, GlassSpec::CRYSTAL),
        ];
        for (i, (preset, default_spec)) in specs.iter().enumerate() {
            let pane = Rect::new(
                Point::new(
                    bounds.origin.x + pad_x + usize_to_f32(i) * (pane_w + gap),
                    bounds.origin.y + pad_y,
                ),
                valid_size(pane_w, pane_h),
            );
            let spec = if let Some(app) = live
                && app.glass == *preset
                && !matches!(preset, GlassPreset::Solid)
            {
                default_spec
                    .with_blur_radius(app.backdrop_blur)
                    .with_tint_alpha(app.glass_tint_alpha)
                    .with_refraction(app.glass_refraction)
                    .with_chromatic(app.glass_chromatic)
            } else {
                *default_spec
            };
            let radius = theme.corner_radius_xl().max(16.0);
            paint_glass_surface(context, pane, radius, spec, theme);
            if let Some(app) = live
                && app.glass == *preset
            {
                context.stroke_rounded_rect(
                    pane,
                    ShapeCorners::uniform(radius).with_squircle(spec.squircle),
                    2.0,
                    theme.accent(),
                );
            }
            if let Some(title) = &self.labels[i].layout {
                context.draw_text(
                    title.clone(),
                    Point::new(pane.origin.x + 14.0, pane.origin.y + 18.0),
                );
            }
            if let Some(caption) = &self.captions[i].layout {
                context.draw_text(
                    caption.clone(),
                    Point::new(pane.origin.x + 14.0, pane.origin.y + 44.0),
                );
            }
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// A strip of saturated color seen through a frosted rounded pane.
struct FrostedPanel {
    memo: MemoText,
}

impl FrostedPanel {
    fn new() -> Self {
        Self {
            memo: MemoText::default(),
        }
    }

    const TINTS: [[u8; 3]; 6] = [
        [94, 234, 212],
        [167, 139, 250],
        [251, 191, 36],
        [244, 114, 182],
        [96, 165, 250],
        [52, 211, 153],
    ];
}

impl Widget for FrostedPanel {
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
        let width = available_size(constraints).width();
        self.memo.resolve(
            context.environment(),
            "backdrop_blur · Kawase radius from the layer pool",
            0.78,
            context.environment().theme().foreground(),
            Some((width - 64.0).max(0.0)),
        );
        LayoutResult::new(valid_size(width, 160.0))
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        let band_width = bounds.size.width() / usize_to_f32(Self::TINTS.len());
        for (index, rgb) in Self::TINTS.iter().enumerate() {
            let band = Rect::new(
                Point::new(
                    bounds.origin.x + usize_to_f32(index) * band_width,
                    bounds.origin.y,
                ),
                valid_size(band_width + 1.0, bounds.size.height()),
            );
            context.fill_rect(band, Color::rgba8(rgb[0], rgb[1], rgb[2], 255));
        }
        let glass = bounds.inset(Insets::new(22.0, 18.0, 22.0, 18.0));
        let radius = theme.corner_radius_xl();
        context.backdrop_blur(glass, radius, 10.0);
        context.fill_rounded_rect(glass, radius, theme.raised_surface().with_alpha(0.38));
        context.stroke_rounded_rect(glass, radius, 1.0, theme.foreground().with_alpha(0.28));
        if let Some(layout) = &self.memo.layout {
            context.draw_text(
                layout.clone(),
                Point::new(glass.origin.x + 18.0, glass.origin.y + 16.0),
            );
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

const fn icon_label(name: IconName) -> &'static str {
    match name {
        IconName::Check => "Check",
        IconName::Close => "Close",
        IconName::Plus => "Plus",
        IconName::Minus => "Minus",
        IconName::ChevronUp => "Chevron up",
        IconName::ChevronDown => "Chevron down",
        IconName::ChevronLeft => "Chevron left",
        IconName::ChevronRight => "Chevron right",
        IconName::ArrowUp => "Arrow up",
        IconName::ArrowDown => "Arrow down",
        IconName::ArrowLeft => "Arrow left",
        IconName::ArrowRight => "Arrow right",
        IconName::Search => "Search",
        IconName::Menu => "Menu",
        IconName::Info => "Info",
        IconName::Warning => "Warning",
        IconName::Error => "Error",
        IconName::Dot => "Dot",
        _ => "Icon",
    }
}

#[allow(clippy::too_many_lines)]
fn append_visuals_page(runtime: &mut UiRuntime, tabs: drawen::WidgetId) {
    let stack = append_scroll_page(runtime, tabs);
    let base_font = runtime.environment().theme().font_size();
    let foreground = runtime.environment().theme().foreground();
    let muted = runtime.environment().theme().muted_foreground();

    let tokens = append_card(
        runtime,
        stack,
        "Design tokens",
        "Every scale below derives from one base value per family and is read from the live theme during layout and paint. Change density, type size, or radius on \"Theme\" and return here to watch every step move.",
    );
    append_label(
        runtime,
        tokens,
        "Spacing · half to three times theme.spacing()",
        0.96,
        TextTone::Primary,
    );
    let spacing_row = runtime
        .append_child(tokens, HStack::new(20.0).with_equal(true))
        .expect("tokens card exists");
    for token in ScaleToken::SPACING {
        let cell = runtime
            .append_child(spacing_row, VStack::new(6.0))
            .expect("spacing row exists");
        runtime
            .append_child(cell, SpacingBar::new(token))
            .expect("spacing cell exists");
        append_label(runtime, cell, token.label(), 0.74, TextTone::Muted);
    }
    append_label(
        runtime,
        tokens,
        "Corner radius · sm to pill",
        0.96,
        TextTone::Primary,
    );
    let radius_row = runtime
        .append_child(tokens, HStack::new(18.0).with_equal(true))
        .expect("tokens card exists");
    for token in ScaleToken::RADIUS {
        let cell = runtime
            .append_child(radius_row, VStack::new(6.0))
            .expect("radius row exists");
        runtime
            .append_child(cell, RadiusSample::new(token))
            .expect("radius cell exists");
        append_label(runtime, cell, token.label(), 0.74, TextTone::Muted);
    }
    append_label(
        runtime,
        tokens,
        "Type scale · sm to xxl",
        0.96,
        TextTone::Primary,
    );
    let type_row = runtime
        .append_child(tokens, HStack::new(20.0).with_equal(true))
        .expect("tokens card exists");
    for token in ScaleToken::TYPE {
        let cell = runtime
            .append_child(type_row, VStack::new(4.0))
            .expect("type row exists");
        runtime
            .append_child(cell, TypeSample::new(token))
            .expect("type cell exists");
        append_label(runtime, cell, token.label(), 0.72, TextTone::Muted);
    }

    let depth = append_card(
        runtime,
        stack,
        "Depth · the elevation ladder",
        "draw_elevation records an ambient halo, a penumbra, and an umbra core from the shared analytic table, tinted by shadow_color(). The surface itself is raised_surface() with elevation_tint() composited in, so height reads even where the shadow falls on nothing.",
    );
    let elevation_row = runtime
        .append_child(depth, HStack::new(14.0).with_equal(true))
        .expect("depth card exists");
    for elevation in [0.0, 2.0, 4.0, 8.0, 16.0, 24.0] {
        let cell = runtime
            .append_child(elevation_row, VStack::new(4.0))
            .expect("elevation row exists");
        runtime
            .append_child(cell, ElevationSample::new(elevation))
            .expect("elevation cell exists");
        append_label(
            runtime,
            cell,
            &format!("{elevation:.0} px"),
            0.74,
            TextTone::Muted,
        );
    }

    let shape = append_card(
        runtime,
        stack,
        "Shape · per-corner radii and squircles",
        "fill_rounded_rect, shadows, and focus rings all accept one ShapeCorners value: four independent CornerRadii plus an Lp squircle exponent. Exponent 2 is a circular arc; larger values flatten the curve toward a continuous app-icon corner. Pill clamps to half the shorter side.",
    );
    let shape_row = runtime
        .append_child(shape, HStack::new(16.0).with_equal(true))
        .expect("shape card exists");
    for kind in ShapeKind::ALL {
        let cell = runtime
            .append_child(shape_row, VStack::new(4.0))
            .expect("shape row exists");
        runtime
            .append_child(cell, ShapeSample::new(kind))
            .expect("shape cell exists");
        append_label(runtime, cell, kind.label(), 0.74, TextTone::Muted);
    }

    let icons = append_card(
        runtime,
        stack,
        "Icons · procedural glyphs",
        "Icon paints named geometry from capsules, rings, and dots — no icon font, raster, or cache. Color cascades from with_color, DSS color, then the theme foreground; stroke width defaults to 12% of the box. IconName::ALL is the exhaustive gallery below.",
    );
    for chunk in IconName::ALL.chunks(6) {
        let row = runtime
            .append_child(icons, HStack::new(16.0).with_equal(true))
            .expect("icons card exists");
        for name in chunk {
            let cell = runtime
                .append_child(row, VStack::new(6.0))
                .expect("icon row exists");
            let icon_slot = runtime
                .append_child(cell, Center::new())
                .expect("icon cell exists");
            runtime
                .append_child(icon_slot, Icon::new(*name).with_size(26.0))
                .expect("icon slot exists");
            let label_slot = runtime
                .append_child(cell, Center::new())
                .expect("icon cell exists");
            runtime
                .append_child(
                    label_slot,
                    Label::new(icon_label(*name), 0.7, TextTone::Muted),
                )
                .expect("icon label exists");
        }
    }

    let motion = append_card(
        runtime,
        stack,
        "Motion · easing and springs",
        "Easing and Spring are plain data. Curves are sampled here, not animated, so the page settles and schedules no frames. Hover and press on any standard control to see the theme motion curve in a PaintTransition; motion_fast, motion_normal, and motion_slow derive from animation_duration(), which \"Theme\" can make instant.",
    );
    let plots = runtime
        .append_child(motion, HStack::new(16.0).with_equal(true))
        .expect("motion card exists");
    runtime
        .append_child(plots, EasingPlot::new())
        .expect("motion plots exist");
    runtime
        .append_child(plots, SpringPlot::new())
        .expect("motion plots exist");
    append_label(
        runtime,
        motion,
        "Left: Easing presets (LINEAR, SMOOTH, EASE_OUT, EASE_IN_OUT). Right: Spring presets (SOFT, STANDARD, BOUNCY) integrated with semi-implicit Euler. ENTER and EXIT alias ease-out and ease-in; MICRO aliases smoothstep.",
        0.86,
        TextTone::Muted,
    );

    let typography = append_card(
        runtime,
        stack,
        "Typography · tracking, weights, optical centering",
        "The Ubuntu family ships Regular, Medium, Bold, and the legacy Light face; no synthetic bold or oblique. Tracking, cap-height centering, grid snap, overflow, and line height are baked into glyph positions during shaping and join the layout cache key. These samples are shaped once when the page mounts.",
    );
    append_label(
        runtime,
        typography,
        "Tracking · size-relative letter spacing",
        0.96,
        TextTone::Primary,
    );
    let tracking_row = runtime
        .append_child(typography, HStack::new(20.0).with_equal(true))
        .expect("typography card exists");
    for (tracking, caption) in [
        (Tracking::Tight, "Tight · −2%"),
        (Tracking::Normal, "Normal · 0"),
        (Tracking::Wide, "Wide · +5%"),
    ] {
        let cell = runtime
            .append_child(tracking_row, VStack::new(6.0))
            .expect("tracking row exists");
        runtime
            .append_child(
                cell,
                Text::styled(
                    "HANDGLOVES 0123",
                    TextStyle::new(base_font * 1.25, foreground).with_tracking(tracking),
                ),
            )
            .expect("tracking cell exists");
        append_label(runtime, cell, caption, 0.72, TextTone::Muted);
    }
    append_label(
        runtime,
        typography,
        "Weight · real faces, not synthesized",
        0.96,
        TextTone::Primary,
    );
    let weight_row = runtime
        .append_child(typography, HStack::new(20.0).with_equal(true))
        .expect("typography card exists");
    for (weight, caption) in [
        (FontWeight::NORMAL, "Regular"),
        (FontWeight::MEDIUM, "Medium"),
        (FontWeight::BOLD, "Bold"),
    ] {
        let cell = runtime
            .append_child(weight_row, VStack::new(6.0))
            .expect("weight row exists");
        let font = Font::from_pixel_size(base_font * 1.15).with_weight(weight);
        runtime
            .append_child(
                cell,
                Text::styled(
                    "Ubuntu — the quick brown fox",
                    TextStyle::new_with_font(font, foreground),
                ),
            )
            .expect("weight cell exists");
        append_label(runtime, cell, caption, 0.72, TextTone::Muted);
    }
    append_label(
        runtime,
        typography,
        "Optical centering, overflow, and grid snap",
        0.96,
        TextTone::Primary,
    );
    let detail_row = runtime
        .append_child(typography, HStack::new(20.0).with_equal(true))
        .expect("typography card exists");
    for (enabled, caption) in [(false, "Default baseline"), (true, "cap_height_centering")] {
        let cell = runtime
            .append_child(detail_row, VStack::new(6.0))
            .expect("detail row exists");
        runtime
            .append_child(
                cell,
                Text::styled(
                    "CAP HEIGHT",
                    TextStyle::new(base_font * 1.8, foreground)
                        .with_tracking(Tracking::Wide)
                        .with_cap_height_centering(enabled),
                ),
            )
            .expect("detail cell exists");
        append_label(runtime, cell, caption, 0.72, TextTone::Muted);
    }
    let overflow_cell = runtime
        .append_child(detail_row, VStack::new(6.0))
        .expect("detail row exists");
    let clipped = runtime
        .append_child(overflow_cell, MaxWidth::new(280.0))
        .expect("overflow cell exists");
    runtime
        .append_child(
            clipped,
            Text::styled(
                "One line, then an ellipsis when the label must keep a fixed width.",
                TextStyle::new(base_font, muted).with_overflow(TextOverflow::Ellipsis),
            ),
        )
        .expect("clipped label exists");
    append_label(
        runtime,
        overflow_cell,
        "with_overflow · Ellipsis",
        0.72,
        TextTone::Muted,
    );
    let snapped_cell = runtime
        .append_child(detail_row, VStack::new(6.0))
        .expect("detail row exists");
    runtime
        .append_child(
            snapped_cell,
            Text::styled(
                "Two lines\nsnapped to the 4 pt grid",
                TextStyle::new(base_font, muted).with_grid_snap(true),
            ),
        )
        .expect("snapped label exists");
    append_label(
        runtime,
        snapped_cell,
        "with_grid_snap · true",
        0.72,
        TextTone::Muted,
    );

    let materials = append_card(
        runtime,
        stack,
        "Materials · frosted & liquid glass",
        "GlassSpec unifies elevation shadow, Kawase backdrop blur (with optional GPU SDF edge lens refraction and chromatic dispersion), elevation-tinted fill, top-down specular sheen, and inner rim highlight. Toggle presets globally on \"Theme\" to restyle every floating widget and Card live.",
    );
    runtime
        .append_child(materials, GlassGalleryPanel::static_gallery())
        .expect("materials card exists");
    runtime
        .append_child(materials, FrostedPanel::new())
        .expect("materials card exists");
}

// ---------------------------------------------------------------------------
// Page content: vector graphics & image filters
// ---------------------------------------------------------------------------

fn star_path(center: Point, outer: f32, inner: f32, points: usize) -> Path {
    let mut path = Path::new();
    let total = points * 2;
    for i in 0..total {
        let angle = -std::f32::consts::FRAC_PI_2
            + usize_to_f32(i) * std::f32::consts::TAU / usize_to_f32(total);
        let r = if i % 2 == 0 { outer } else { inner };
        let p = Point::new(center.x + angle.cos() * r, center.y + angle.sin() * r);
        if i == 0 {
            path.move_to(p);
        } else {
            path.line_to(p);
        }
    }
    path.close();
    path
}

fn pentagram_path(center: Point, radius: f32) -> Path {
    let mut path = Path::new();
    // Connect every second vertex of a regular pentagon so the center overlaps.
    for step in 0..5 {
        let vertex = (step * 2) % 5;
        let angle =
            -std::f32::consts::FRAC_PI_2 + usize_to_f32(vertex) * std::f32::consts::TAU / 5.0;
        let p = Point::new(
            center.x + angle.cos() * radius,
            center.y + angle.sin() * radius,
        );
        if step == 0 {
            path.move_to(p);
        } else {
            path.line_to(p);
        }
    }
    path.close();
    path
}

fn hexagon_path(center: Point, radius: f32) -> Path {
    let mut path = Path::new();
    for i in 0..6 {
        let angle = -std::f32::consts::FRAC_PI_6 + usize_to_f32(i) * std::f32::consts::TAU / 6.0;
        let p = Point::new(
            center.x + angle.cos() * radius,
            center.y + angle.sin() * radius,
        );
        if i == 0 {
            path.move_to(p);
        } else {
            path.line_to(p);
        }
    }
    path.close();
    path
}

/// Layered vector aurora & mountain ridge scene rendered purely from
/// `Path::cubic_to`, `fill_path`, `stroke_path`, `fill_circle`, and
/// `with_rounded_clip`.
struct VectorSceneWidget;

impl Widget for VectorSceneWidget {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn layout(
        &mut self,
        _context: &mut LayoutContext<'_>,
        constraints: Constraints,
    ) -> LayoutResult {
        LayoutResult::new(valid_size(available_size(constraints).width(), 240.0))
    }

    #[allow(clippy::too_many_lines)]
    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        let corners = ShapeCorners::uniform(theme.corner_radius_lg()).with_squircle(3.0);
        let accent = theme.accent();
        let hue = accent_hue_approx(accent);
        let aurora_a = hsl((hue + 14.0) % 360.0, 0.78, 0.62);
        let aurora_b = hsl((hue + 78.0) % 360.0, 0.72, 0.64);
        let aurora_c = hsl((hue + 135.0) % 360.0, 0.75, 0.68);

        context.with_rounded_clip(bounds, corners, |ctx| {
            // Twilight sky gradient.
            let sky = Gradient::linear(
                180.0,
                vec![
                    GradientStop::new(0.0, Color::rgba8(9, 13, 28, 255)),
                    GradientStop::new(0.55, Color::rgba8(18, 26, 52, 255)),
                    GradientStop::new(1.0, Color::rgba8(28, 42, 68, 255)),
                ],
            )
            .with_space(GradientSpace::Oklab);
            ctx.fill_rounded_gradient(bounds, 0.0, sky);

            let w = bounds.size.width();
            let h = bounds.size.height();
            let ox = bounds.origin.x;
            let oy = bounds.origin.y;

            // Starfield dots.
            for (sx, sy, r, a) in [
                (0.07, 0.16, 1.3, 0.75),
                (0.14, 0.28, 1.0, 0.55),
                (0.21, 0.11, 1.6, 0.85),
                (0.28, 0.22, 1.0, 0.45),
                (0.35, 0.14, 1.2, 0.68),
                (0.43, 0.25, 1.4, 0.60),
                (0.52, 0.12, 1.1, 0.72),
                (0.60, 0.20, 1.7, 0.80),
                (0.67, 0.09, 1.0, 0.50),
                (0.76, 0.26, 1.3, 0.65),
                (0.85, 0.15, 1.5, 0.78),
                (0.93, 0.22, 1.1, 0.60),
                (0.11, 0.36, 0.9, 0.42),
                (0.48, 0.33, 1.0, 0.40),
                (0.71, 0.31, 1.2, 0.52),
            ] {
                ctx.fill_circle(
                    Point::new(ox + w * sx, oy + h * sy),
                    r,
                    Color::rgba(0.95, 0.98, 1.0, a),
                );
            }

            // Glowing moon.
            let moon = Point::new(ox + w * 0.78, oy + h * 0.28);
            ctx.fill_circle(moon, 56.0, aurora_b.with_alpha(0.08));
            ctx.fill_circle(moon, 34.0, Color::rgba(0.96, 0.98, 1.0, 0.12));
            ctx.fill_circle(moon, 21.0, Color::rgba8(244, 248, 255, 245));
            // Subtle crescent cutout matching the upper twilight sky.
            ctx.fill_circle(
                Point::new(moon.x - 8.5, moon.y - 3.5),
                18.5,
                Color::rgba8(14, 20, 41, 255),
            );

            // Flowing aurora ribbons as filled closed cubic Bézier bands (zero stroke-join seams).
            for (y_base, amp, half_band, color, alpha) in [
                (0.41, 0.16, 15.0, aurora_a, 0.24),
                (0.36, -0.13, 11.0, aurora_b, 0.22),
                (0.45, 0.10, 7.0, aurora_c, 0.18),
            ] {
                let mut ribbon = Path::new();
                let y0 = oy + h * (y_base + 0.08);
                let cy1 = oy + h * (y_base - amp);
                let cy2 = oy + h * (y_base + amp * 1.1);
                let y1 = oy + h * (y_base - 0.10);
                ribbon
                    .move_to(Point::new(ox - 10.0, y0 - half_band))
                    .cubic_to(
                        Point::new(ox + w * 0.28, cy1 - half_band * 1.15),
                        Point::new(ox + w * 0.62, cy2 - half_band * 0.85),
                        Point::new(ox + w + 10.0, y1 - half_band * 0.7),
                    )
                    .line_to(Point::new(ox + w + 10.0, y1 + half_band * 0.7))
                    .cubic_to(
                        Point::new(ox + w * 0.62, cy2 + half_band * 0.85),
                        Point::new(ox + w * 0.28, cy1 + half_band * 1.15),
                        Point::new(ox - 10.0, y0 + half_band),
                    )
                    .close();
                ctx.fill_path(Arc::new(ribbon), color.with_alpha(alpha));
            }

            // Distant misty ridge.
            let mut ridge1 = Path::new();
            ridge1
                .move_to(Point::new(ox, oy + h * 0.72))
                .cubic_to(
                    Point::new(ox + w * 0.16, oy + h * 0.44),
                    Point::new(ox + w * 0.30, oy + h * 0.64),
                    Point::new(ox + w * 0.46, oy + h * 0.50),
                )
                .cubic_to(
                    Point::new(ox + w * 0.60, oy + h * 0.38),
                    Point::new(ox + w * 0.78, oy + h * 0.66),
                    Point::new(ox + w, oy + h * 0.52),
                )
                .line_to(Point::new(ox + w, oy + h + 2.0))
                .line_to(Point::new(ox, oy + h + 2.0))
                .close();
            ctx.fill_path(Arc::new(ridge1), Color::rgba8(24, 34, 56, 255));

            // Mid ridge with rim highlight stroke.
            let mut ridge2 = Path::new();
            ridge2
                .move_to(Point::new(ox, oy + h * 0.80))
                .cubic_to(
                    Point::new(ox + w * 0.22, oy + h * 0.58),
                    Point::new(ox + w * 0.38, oy + h * 0.76),
                    Point::new(ox + w * 0.56, oy + h * 0.62),
                )
                .cubic_to(
                    Point::new(ox + w * 0.72, oy + h * 0.50),
                    Point::new(ox + w * 0.86, oy + h * 0.74),
                    Point::new(ox + w, oy + h * 0.64),
                );
            let mut ridge2_fill = ridge2.clone();
            ridge2_fill
                .line_to(Point::new(ox + w, oy + h + 2.0))
                .line_to(Point::new(ox, oy + h + 2.0))
                .close();
            ctx.fill_path(Arc::new(ridge2_fill), Color::rgba8(15, 22, 38, 255));
            ctx.stroke_path(
                Arc::new(ridge2),
                StrokeStyle::new(1.5).with_cap(LineCap::Round),
                aurora_a.with_alpha(0.38),
            );

            // Foreground silhouette ridge.
            let mut ridge3 = Path::new();
            ridge3
                .move_to(Point::new(ox, oy + h * 0.88))
                .cubic_to(
                    Point::new(ox + w * 0.18, oy + h * 0.76),
                    Point::new(ox + w * 0.44, oy + h * 0.94),
                    Point::new(ox + w * 0.68, oy + h * 0.80),
                )
                .cubic_to(
                    Point::new(ox + w * 0.84, oy + h * 0.72),
                    Point::new(ox + w * 0.92, oy + h * 0.84),
                    Point::new(ox + w, oy + h * 0.78),
                )
                .line_to(Point::new(ox + w, oy + h + 2.0))
                .line_to(Point::new(ox, oy + h + 2.0))
                .close();
            ctx.fill_path(Arc::new(ridge3), Color::rgba8(9, 13, 24, 255));
        });

        context.stroke_rounded_rect(bounds, corners, 1.0, theme.border().with_alpha(0.65));
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// Three-column specimen of the new vector drawing primitives:
/// concentric arcs/ellipses, line caps & dashes, and `NonZero` vs `EvenOdd` fill rules.
struct VectorPrimitivesWidget {
    labels: [MemoText; 3],
    sub_labels: [MemoText; 5],
}

impl VectorPrimitivesWidget {
    fn new() -> Self {
        Self {
            labels: std::array::from_fn(|_| MemoText::default()),
            sub_labels: std::array::from_fn(|_| MemoText::default()),
        }
    }
}

impl Widget for VectorPrimitivesWidget {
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
        let env = context.environment();
        let fg = env.theme().foreground();
        let muted = env.theme().muted_foreground();
        for (memo, text) in
            self.labels
                .iter_mut()
                .zip(["Arcs & ellipses", "Caps & dashes", "Fill rules"])
        {
            memo.resolve(env, text, 0.92, fg, None);
        }
        for (memo, text) in self
            .sub_labels
            .iter_mut()
            .zip(["Butt", "Round", "Square", "NonZero", "EvenOdd"])
        {
            memo.resolve(env, text, 0.74, muted, None);
        }
        LayoutResult::new(valid_size(available_size(constraints).width(), 210.0))
    }

    #[allow(clippy::too_many_lines)]
    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        let accent = theme.accent();
        let hue = accent_hue_approx(accent);
        let secondary = hsl((hue + 65.0) % 360.0, 0.70, 0.62);
        let tertiary = hsl((hue + 145.0) % 360.0, 0.72, 0.66);

        let gap = 16.0;
        let panel_w = ((bounds.size.width() - gap * 2.0) / 3.0).max(120.0);
        let panel_bg = theme.background().mix(theme.surface(), 0.45);
        let corners = ShapeCorners::uniform(theme.corner_radius_md());

        for i in 0..3 {
            let panel = Rect::new(
                Point::new(
                    bounds.origin.x + usize_to_f32(i) * (panel_w + gap),
                    bounds.origin.y,
                ),
                valid_size(panel_w, bounds.size.height()),
            );
            context.fill_rounded_rect(panel, corners, panel_bg);
            context.stroke_rounded_rect(panel, corners, 1.0, theme.border().with_alpha(0.5));
            if let Some(layout) = &self.labels[i].layout {
                context.draw_text(
                    layout.clone(),
                    Point::new(panel.origin.x + 14.0, panel.origin.y + 12.0),
                );
            }

            let cx = panel.origin.x + panel.size.width() * 0.5;
            let cy = panel.origin.y + panel.size.height() * 0.56;

            match i {
                0 => {
                    let center = Point::new(cx, cy);
                    for (r, track, sweep, color, width) in [
                        (60.0_f32, -2.2_f32, 4.1_f32, accent, 8.0_f32),
                        (44.0_f32, -1.6_f32, 3.2_f32, secondary, 7.0_f32),
                        (28.0_f32, -0.9_f32, 2.5_f32, tertiary, 6.0_f32),
                    ] {
                        context.stroke_circle(
                            center,
                            r,
                            StrokeStyle::new(width),
                            theme.overlay(0.08),
                        );
                        context.stroke_arc(
                            center,
                            r,
                            track,
                            sweep,
                            StrokeStyle::new(width).with_cap(LineCap::Round),
                            color,
                        );
                    }
                    context.fill_circle(center, 6.0, theme.foreground().with_alpha(0.85));
                }
                1 => {
                    let x0 = panel.origin.x + 28.0;
                    let x1 = panel.right() - 28.0;
                    let rows = [
                        (LineCap::Butt, Vec::<f32>::new(), accent, 0),
                        (LineCap::Round, Vec::<f32>::new(), secondary, 1),
                        (LineCap::Square, Vec::<f32>::new(), tertiary, 2),
                        (
                            LineCap::Round,
                            vec![14.0, 9.0, 4.0, 9.0],
                            theme.foreground().with_alpha(0.82),
                            99,
                        ),
                    ];
                    for (row_idx, (cap, dash, color, label_idx)) in rows.into_iter().enumerate() {
                        let y = panel.origin.y + 62.0 + usize_to_f32(row_idx) * 34.0;
                        let style = StrokeStyle::new(10.0).with_cap(cap).with_dash(dash, 0.0);
                        context.draw_line_styled(
                            Point::new(x0, y),
                            Point::new(x1, y),
                            style,
                            color,
                        );
                        // Thin endpoint guides so Butt / Round / Square difference is unmistakable.
                        context.draw_line(
                            Point::new(x0, y - 10.0),
                            Point::new(x0, y + 10.0),
                            1.0,
                            theme.foreground().with_alpha(0.28),
                        );
                        context.draw_line(
                            Point::new(x1, y - 10.0),
                            Point::new(x1, y + 10.0),
                            1.0,
                            theme.foreground().with_alpha(0.28),
                        );
                        if label_idx < 3
                            && let Some(sub) = &self.sub_labels[label_idx].layout
                        {
                            context.draw_text(sub.clone(), Point::new(x0, y + 9.0));
                        }
                    }
                }
                _ => {
                    let offset = panel.size.width() * 0.22;
                    let left = Point::new(cx - offset, cy - 4.0);
                    let right = Point::new(cx + offset, cy - 4.0);
                    let nz = Arc::new(pentagram_path(left, 50.0));
                    let eo = Arc::new(pentagram_path(right, 50.0));
                    context.fill_path_with_rule(Arc::clone(&nz), FillRule::NonZero, accent);
                    context.stroke_path(
                        nz,
                        StrokeStyle::new(1.5).with_join(LineJoin::Round),
                        theme.foreground().with_alpha(0.5),
                    );
                    context.fill_path_with_rule(Arc::clone(&eo), FillRule::EvenOdd, secondary);
                    context.stroke_path(
                        eo,
                        StrokeStyle::new(1.5).with_join(LineJoin::Round),
                        theme.foreground().with_alpha(0.5),
                    );
                    if let Some(sub) = &self.sub_labels[3].layout {
                        context.draw_text(
                            sub.clone(),
                            Point::new(left.x - sub.size().width() * 0.5, panel.bottom() - 28.0),
                        );
                    }
                    if let Some(sub) = &self.sub_labels[4].layout {
                        context.draw_text(
                            sub.clone(),
                            Point::new(right.x - sub.size().width() * 0.5, panel.bottom() - 28.0),
                        );
                    }
                }
            }
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// Demonstrates `with_path_clip` clipping gradients and geometric stripes
/// directly through hexagon and star vector paths (no offscreen layer).
struct VectorPathClipWidget {
    labels: [MemoText; 2],
}

impl VectorPathClipWidget {
    fn new() -> Self {
        Self {
            labels: [MemoText::default(), MemoText::default()],
        }
    }
}

impl Widget for VectorPathClipWidget {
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
        let env = context.environment();
        let muted = env.theme().muted_foreground();
        self.labels[0].resolve(env, "with_path_clip · Hexagon", 0.80, muted, None);
        self.labels[1].resolve(env, "with_path_clip · 8-point star", 0.80, muted, None);
        LayoutResult::new(valid_size(available_size(constraints).width(), 200.0))
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        let accent = theme.accent();
        let hue = accent_hue_approx(accent);
        let c1 = hsl((hue + 0.0) % 360.0, 0.78, 0.60);
        let c2 = hsl((hue + 85.0) % 360.0, 0.76, 0.62);
        let c3 = hsl((hue + 170.0) % 360.0, 0.74, 0.58);

        let gap = 16.0;
        let half_w = ((bounds.size.width() - gap) * 0.5).max(160.0);
        let bg = theme.background().mix(theme.surface(), 0.45);
        let corners = ShapeCorners::uniform(theme.corner_radius_md());

        for (idx, label) in self.labels.iter().enumerate() {
            let panel = Rect::new(
                Point::new(
                    bounds.origin.x + usize_to_f32(idx) * (half_w + gap),
                    bounds.origin.y,
                ),
                valid_size(half_w, bounds.size.height()),
            );
            context.fill_rounded_rect(panel, corners, bg);
            context.stroke_rounded_rect(panel, corners, 1.0, theme.border().with_alpha(0.5));

            let center = Point::new(
                panel.origin.x + panel.size.width() * 0.5,
                panel.origin.y + panel.size.height() * 0.45,
            );
            let clip_path = if idx == 0 {
                Arc::new(hexagon_path(center, 66.0))
            } else {
                Arc::new(star_path(center, 68.0, 38.0, 8))
            };
            let grad = Gradient::linear(
                if idx == 0 { 125.0 } else { 45.0 },
                vec![
                    GradientStop::new(0.0, c1),
                    GradientStop::new(0.5, c2),
                    GradientStop::new(1.0, c3),
                ],
            )
            .with_space(GradientSpace::Oklab);

            context.with_path_clip(Arc::clone(&clip_path), FillRule::NonZero, |ctx| {
                ctx.fill_rounded_gradient(panel, 0.0, grad);
                for stripe in -10_i16..12 {
                    let x = center.x + f32::from(stripe) * 14.0;
                    ctx.draw_line(
                        Point::new(x - 40.0, center.y - 80.0),
                        Point::new(x + 40.0, center.y + 80.0),
                        4.0,
                        Color::rgba(1.0, 1.0, 1.0, 0.16),
                    );
                }
            });
            context.stroke_path(
                clip_path,
                StrokeStyle::new(2.0).with_join(LineJoin::Round),
                theme.foreground().with_alpha(0.75),
            );
            if let Some(layout) = &label.layout {
                context.draw_text(
                    layout.clone(),
                    Point::new(
                        center.x - layout.size().width() * 0.5,
                        panel.bottom() - 28.0,
                    ),
                );
            }
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// Side-by-side comparison of `ImageFilter::Linear`, `ImageFilter::Nearest`,
/// and a cropped source sub-rectangle using `draw_image_region`.
struct ImageFilterComparisonWidget {
    image: Arc<RasterImage>,
    labels: [MemoText; 3],
}

impl ImageFilterComparisonWidget {
    fn new() -> Self {
        Self {
            image: Arc::new(drawen_logo()),
            labels: std::array::from_fn(|_| MemoText::default()),
        }
    }
}

impl Widget for ImageFilterComparisonWidget {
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
        let env = context.environment();
        let muted = env.theme().muted_foreground();
        for (memo, text) in self.labels.iter_mut().zip([
            "ImageFilter::Linear",
            "ImageFilter::Nearest",
            "Cropped 10×10 · Nearest",
        ]) {
            memo.resolve(env, text, 0.80, muted, None);
        }
        LayoutResult::new(valid_size(available_size(constraints).width(), 164.0))
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        let bg = theme.background().mix(theme.surface(), 0.45);
        let corners = ShapeCorners::uniform(theme.corner_radius_md());
        let gap = 16.0;
        let cell_w = ((bounds.size.width() - gap * 2.0) / 3.0).max(120.0);

        let configs: [(Option<Rect>, ImageFilter); 3] = [
            (None, ImageFilter::Linear),
            (None, ImageFilter::Nearest),
            (
                Some(Rect::new(Point::new(0.0, 0.0), valid_size(10.0, 10.0))),
                ImageFilter::Nearest,
            ),
        ];

        for (i, (source, filter)) in configs.into_iter().enumerate() {
            let panel = Rect::new(
                Point::new(
                    bounds.origin.x + usize_to_f32(i) * (cell_w + gap),
                    bounds.origin.y,
                ),
                valid_size(cell_w, bounds.size.height()),
            );
            context.fill_rounded_rect(panel, corners, bg);
            context.stroke_rounded_rect(panel, corners, 1.0, theme.border().with_alpha(0.5));
            let side = 96.0;
            let dst = Rect::new(
                Point::new(
                    panel.origin.x + (panel.size.width() - side) * 0.5,
                    panel.origin.y + 20.0,
                ),
                valid_size(side, side),
            );
            context.draw_image_region(Arc::clone(&self.image), source, dst, filter);
            context.stroke_rounded_rect(dst, 6.0, 1.0, theme.border().with_alpha(0.45));
            if let Some(layout) = &self.labels[i].layout {
                context.draw_text(
                    layout.clone(),
                    Point::new(
                        panel.origin.x + (panel.size.width() - layout.size().width()) * 0.5,
                        panel.bottom() - 28.0,
                    ),
                );
            }
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

fn append_vector_page(runtime: &mut UiRuntime, tabs: drawen::WidgetId) {
    let stack = append_scroll_page(runtime, tabs);

    let scene_card = append_card(
        runtime,
        stack,
        "Vector paths · cubic Bézier aurora scene",
        "Composed purely from Path::cubic_to, fill_path, stroke_path, fill_circle, and with_rounded_clip — zero raster assets, sharp at every DPI across software, wgpu, and Vulkan.",
    );
    runtime
        .append_child(scene_card, VectorSceneWidget)
        .expect("scene card exists");

    let prim_card = append_card(
        runtime,
        stack,
        "Primitives, strokes, and fill rules",
        "stroke_arc with rounded caps, draw_line_styled (Butt, Round, Square, and custom dash patterns), and NonZero vs EvenOdd winding on an overlapping pentagram.",
    );
    runtime
        .append_child(prim_card, VectorPrimitivesWidget::new())
        .expect("primitives card exists");

    let clip_card = append_card(
        runtime,
        stack,
        "Vector path clipping",
        "with_path_clip intersects the active clip with any arbitrary Path without allocating an offscreen layer. Here an OKLab gradient and diagonal stripes are clipped to a hexagon and an 8-point star.",
    );
    runtime
        .append_child(clip_card, VectorPathClipWidget::new())
        .expect("clip card exists");

    let img_card = append_card(
        runtime,
        stack,
        "Image crop and sampling filter",
        "draw_image_region draws an optional source sub-rectangle with explicit ImageFilter::Linear (smooth bilinear) or ImageFilter::Nearest (crisp pixel art).",
    );
    runtime
        .append_child(img_card, ImageFilterComparisonWidget::new())
        .expect("image card exists");
}

/// A theme-tinted information panel used by the splitter and dock areas.
struct PanelCard {
    title: &'static str,
    body: &'static str,
    tint: f32,
    title_memo: MemoText,
    body_memo: MemoText,
}

impl PanelCard {
    fn new(title: &'static str, body: &'static str, tint: f32) -> Self {
        Self {
            title,
            body,
            tint,
            title_memo: MemoText::default(),
            body_memo: MemoText::default(),
        }
    }
}

impl Widget for PanelCard {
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
        let environment = context.environment();
        let theme = environment.theme();
        let size = available_size(constraints);
        let wrap = (size.width() - 36.0).max(0.0);
        self.title_memo.resolve(
            environment,
            self.title,
            1.28,
            theme.foreground(),
            Some(wrap),
        );
        self.body_memo.resolve(
            environment,
            self.body,
            0.94,
            theme.muted_foreground(),
            Some(wrap),
        );
        LayoutResult::new(size)
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        let radius = theme.corner_radius() * 1.2;
        let background = theme.surface().mix(theme.accent(), self.tint);
        context.fill_rounded_rect(bounds, radius, background);
        context.stroke_rounded_rect(bounds, radius, 1.0, theme.border());
        context.fill_rounded_rect(
            Rect::new(
                Point::new(bounds.origin.x + 18.0, bounds.origin.y + 18.0),
                valid_size(52.0, 4.0),
            ),
            2.0,
            theme.accent(),
        );
        if let Some(layout) = &self.title_memo.layout {
            context.draw_text(
                layout.clone(),
                Point::new(bounds.origin.x + 18.0, bounds.origin.y + 32.0),
            );
        }
        if let Some(layout) = &self.body_memo.layout {
            let title_height = self
                .title_memo
                .layout
                .as_ref()
                .map_or(0.0, |layout| layout.size().height());
            context.draw_text(
                layout.clone(),
                Point::new(
                    bounds.origin.x + 18.0,
                    bounds.origin.y + 34.0 + title_height,
                ),
            );
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// A row painted by `ListView`.
struct ListRow {
    index: usize,
}

impl Widget for ListRow {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
        LayoutResult::new(available_size(constraints))
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        let background = if self.index.is_multiple_of(2) {
            theme.surface()
        } else {
            theme.raised_surface()
        };
        context.fill_rect(bounds, background);
        context.fill_rect(
            Rect::new(
                Point::new(
                    bounds.origin.x,
                    bounds.origin.y + bounds.size.height() - 1.0,
                ),
                valid_size(bounds.size.width(), 1.0),
            ),
            theme.border(),
        );
        let text = format!(
            "{:02}    virtualized row · retained tree · display list",
            self.index + 1
        );
        let layout = layout_text(
            environment,
            &text,
            0.96,
            theme.foreground(),
            Some((bounds.size.width() - 36.0).max(0.0)),
        );
        context.draw_text(
            layout.clone(),
            Point::new(
                bounds.origin.x + 18.0,
                bounds.origin.y + (bounds.size.height() - layout.size().height()) / 2.0,
            ),
        );
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// Status bar
// ---------------------------------------------------------------------------

struct StatusBar {
    appearance: Rc<RefCell<Appearance>>,
}

impl StatusBar {
    const fn new(appearance: Rc<RefCell<Appearance>>) -> Self {
        Self { appearance }
    }
}

impl Widget for StatusBar {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
        let max = constraints.max();
        LayoutResult::new(constraints.constrain(valid_size(
            if max.width().is_finite() {
                max.width()
            } else {
                640.0
            },
            STATUS_HEIGHT,
        )))
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        let appearance = *self.appearance.borrow();
        context.fill_rect(bounds, theme.surface());
        context.fill_rect(
            Rect::new(bounds.origin, valid_size(bounds.size.width(), 1.0)),
            theme.border(),
        );
        let left_text = format!(
            "Drawen Style Lab · {} · accent {} · {:.1} px · density {:.2}×",
            appearance.preset.label(),
            accent_name(appearance.accent_hue),
            BASE_FONT_SIZE * appearance.font_scale,
            appearance.spacing_scale
        );
        let right_text = "Tab: focus · Enter: activate";
        let left = layout_text(environment, &left_text, 0.8, theme.muted_foreground(), None);
        let right = layout_text(environment, right_text, 0.8, theme.muted_foreground(), None);
        context.draw_text(
            left.clone(),
            Point::new(
                bounds.origin.x + 14.0,
                bounds.origin.y + (bounds.size.height() - left.size().height()) / 2.0,
            ),
        );
        context.draw_text(
            right.clone(),
            Point::new(
                bounds.origin.x + bounds.size.width() - right.size().width() - 14.0,
                bounds.origin.y + (bounds.size.height() - right.size().height()) / 2.0,
            ),
        );
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// Live readout of the delivered desktop color scheme on the Appearance page.
///
/// It reads the shared scheme and the follow flag while painting, so a scheme
/// delivery or a toggle restyles it through the same invalidation as the tree.
struct SchemeReadout {
    appearance: Rc<RefCell<Appearance>>,
    scheme: Rc<RefCell<SystemColorScheme>>,
}

impl SchemeReadout {
    const fn new(
        appearance: Rc<RefCell<Appearance>>,
        scheme: Rc<RefCell<SystemColorScheme>>,
    ) -> Self {
        Self { appearance, scheme }
    }
}

impl Widget for SchemeReadout {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn layout(&mut self, _: &mut LayoutContext<'_>, constraints: Constraints) -> LayoutResult {
        let max = constraints.max();
        LayoutResult::new(constraints.constrain(valid_size(
            if max.width().is_finite() {
                max.width()
            } else {
                640.0
            },
            60.0,
        )))
    }

    fn paint(&self, context: &mut PaintContext<'_>, environment: &UiEnvironment, bounds: Rect) {
        let theme = environment.theme();
        context.fill_rounded_rect(bounds, theme.corner_radius(), theme.surface());
        context.stroke_rounded_rect(bounds, theme.corner_radius(), 1.0, theme.border());
        let summary = describe_scheme(&self.scheme.borrow());
        let status = if self.appearance.borrow().follow_system {
            "Following the desktop palette."
        } else {
            "Manual theme active."
        };
        let wrap = Some((bounds.size.width() - 24.0).max(0.0));
        let summary = layout_text(environment, &summary, 0.86, theme.foreground(), wrap);
        let status = layout_text(environment, status, 0.82, theme.muted_foreground(), wrap);
        context.draw_text(
            summary,
            Point::new(bounds.origin.x + 12.0, bounds.origin.y + 12.0),
        );
        context.draw_text(
            status,
            Point::new(bounds.origin.x + 12.0, bounds.origin.y + 34.0),
        );
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// Builders
// ---------------------------------------------------------------------------

/// Fills a page host with a scrollable stack. The host itself is created up
/// front so tab indices stay stable while content mounts lazily.
// ---------------------------------------------------------------------------
// Page content: studio (NodeGraph, Waveform, JsonView, MiniMap, Terminal)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum GlassTileKind {
    Panel,
    Control,
    Floating,
    Crystal,
}

struct GlassPulseTile {
    title: &'static str,
    helper: &'static str,
    kind: GlassTileKind,
    count: Property<u32>,
    press: PressTracker,
    selected: drawen::Signal<()>,
}

impl GlassPulseTile {
    fn new(title: &'static str, helper: &'static str, kind: GlassTileKind) -> Self {
        Self {
            title,
            helper,
            kind,
            count: Property::new(0),
            press: PressTracker::new(),
            selected: drawen::Signal::new(),
        }
    }
}

impl CustomWidget for GlassPulseTile {
    fn register(&self, props: &PropertyRegistration<'_>) {
        props.paint(&self.count);
    }

    fn style_target(&self) -> StyleTarget {
        let mut target = StyleTarget::new("glass-pulse-tile");
        if self.press.is_hovered() {
            target = target.with_state(PseudoClass::Hover);
        }
        if self.press.is_pressed() {
            target = target.with_state(PseudoClass::Pressed);
        }
        target
    }

    fn layout(&mut self, _ctx: &mut LayoutCtx<'_, '_>, constraints: Constraints) -> LayoutResult {
        LayoutResult::new(constrain_size(constraints, 240.0, 112.0))
    }

    fn paint(&self, ctx: &mut PaintCtx<'_, '_>) {
        let bounds = ctx.bounds();
        let t = ctx.tokens();
        let radius = t.corner_radius * 1.15;
        let base = if self.press.is_pressed() {
            t.control_pressed_background.mix(t.accent, 0.24)
        } else if self.press.is_hovered() {
            t.control_hover_background.mix(t.accent, 0.14)
        } else {
            t.surface
        };
        let corners = ctx.glass_corners(radius);

        match self.kind {
            GlassTileKind::Panel => {
                ctx.fill_surface(Some(base), radius);
            }
            GlassTileKind::Control => {
                ctx.fill_glass_control(bounds, corners, base);
            }
            GlassTileKind::Floating => {
                ctx.fill_glass_floating(bounds, corners, base, 10.0);
            }
            GlassTileKind::Crystal => {
                ctx.fill_glass_surface(bounds, corners, base, GlassSpec::CRYSTAL);
            }
        }

        let border_color = if self.press.is_pressed() {
            t.accent
        } else if self.press.is_hovered() {
            t.accent.with_alpha(0.75)
        } else {
            t.border.with_alpha(if t.is_glass { 0.55 } else { 1.0 })
        };
        let pad_x = 14.0;
        let max_w = Some((bounds.size.width() - pad_x * 2.0).max(0.0));
        let badge_text = format!(
            "clicks: {}  ·  {}",
            self.count.get(),
            match self.kind {
                GlassTileKind::Crystal => "always glass",
                _ if t.is_glass => "theme glass",
                _ => "solid fallback",
            }
        );

        let (paint, env, _style) = ctx.split();
        paint.stroke_rounded_rect(bounds, corners, 1.0, border_color);

        let shaper = env.text_shaper();
        let title_layout = shaper.layout(
            self.title,
            &TextStyle::new(t.font_size * 0.96, t.foreground),
            max_w,
        );
        let helper_layout = shaper.layout(
            self.helper,
            &TextStyle::new(t.font_size * 0.78, t.muted_foreground),
            max_w,
        );
        let badge_layout = shaper.layout(
            &badge_text,
            &TextStyle::new(t.font_size * 0.76, t.accent),
            max_w,
        );

        paint.draw_text(
            title_layout,
            Point::new(bounds.origin.x + pad_x, bounds.origin.y + 14.0),
        );
        paint.draw_text(
            helper_layout,
            Point::new(bounds.origin.x + pad_x, bounds.origin.y + 42.0),
        );
        paint.draw_text(
            badge_layout,
            Point::new(
                bounds.origin.x + pad_x,
                bounds.origin.y + bounds.size.height() - 28.0,
            ),
        );
    }

    fn event(&mut self, ctx: &mut EventCtx<'_, '_>, event: &InputEvent) -> EventStatus {
        match self.press.handle(ctx, event, true) {
            PressOutcome::None => EventStatus::Ignored,
            PressOutcome::Changed => EventStatus::Handled,
            PressOutcome::Activated => {
                self.count.set(self.count.get() + 1);
                self.selected.emit(&());
                EventStatus::Handled
            }
        }
    }
}

fn append_custom_widget_card(
    runtime: &mut UiRuntime,
    bindings: &mut Vec<Binding>,
    guards: &mut BindingBag,
    stack: drawen::WidgetId,
) {
    let card = append_card(
        runtime,
        stack,
        "CustomWidget & ComponentBuilder · liquid glass",
        "Four reusable instances built with drawen::custom_widget (CustomWidgetHost + PressTracker + ComponentBuilder + BindingBag). Click any tile or toggle Liquid Glass in the toolbar.",
    );
    let status = Property::new(
        "Click a custom tile to test PressTracker, self-watching Property, and typed ComponentBuilder bindings.".to_owned(),
    );

    let mut builder = ComponentBuilder::<Property<u32>>::new("glass-pulse-tile");
    let title_slot = builder.slot("title", "Surface");
    let helper_slot = builder.slot("helper", "ctx.fill_surface()");
    let kind_slot = builder.slot("kind", GlassTileKind::Panel);
    let status_slot = builder.slot("status", status.clone());

    let (title_k, helper_k, kind_k, status_k) = (
        title_slot.clone(),
        helper_slot.clone(),
        kind_slot.clone(),
        status_slot.clone(),
    );
    let tile_component = builder.build(move |scope| {
        let title = scope.slot(&title_k)?;
        let helper = scope.slot(&helper_k)?;
        let kind = scope.slot(&kind_k)?;
        let status_out = scope.slot(&status_k)?;
        let widget = GlassPulseTile::new(title, helper, kind);
        let count = widget.count.clone();
        let count_for_cb = count.clone();
        let status_for_cb = status_out;
        scope.subscribe(&widget.selected, move |()| {
            status_for_cb.set(format!(
                "Activated \"{title}\" ({helper}) — instance count: {}.",
                count_for_cb.get()
            ));
        });
        let id = scope.append_custom(widget)?;
        Ok((id, count))
    });

    let row = runtime
        .append_child(card, Row::new().with_gap(12.0))
        .expect("custom widget card exists");
    for (title, helper, kind) in [
        ("Panel", "ctx.fill_surface()", GlassTileKind::Panel),
        (
            "Control",
            "ctx.fill_glass_control()",
            GlassTileKind::Control,
        ),
        (
            "Floating",
            "ctx.fill_glass_floating()",
            GlassTileKind::Floating,
        ),
        (
            "Crystal",
            "ctx.fill_glass_surface(CRYSTAL)",
            GlassTileKind::Crystal,
        ),
    ] {
        let slot = runtime
            .append_child(row, Flexible::expanded())
            .expect("custom widget row exists");
        let placed = tile_component
            .gem()
            .fork(&title_slot, title)
            .fork(&helper_slot, helper)
            .fork(&kind_slot, kind)
            .fork(&status_slot, status.clone())
            .place(runtime, slot)
            .expect("custom tile component places");
        guards.push(placed);
    }

    let status_label = Text::styled(
        status.get(),
        TextStyle::new(
            runtime.environment().theme().font_size() * 0.86,
            runtime.environment().theme().muted_foreground(),
        ),
    );
    bindings.push(runtime.bind_layout(&status_label.text(), &status));
    runtime
        .append_child(card, status_label)
        .expect("custom widget card exists");
}

#[allow(clippy::too_many_lines)]
fn append_studio_page(
    runtime: &mut UiRuntime,
    subscriptions: &mut Vec<Subscription>,
    bindings: &mut Vec<Binding>,
    guards: &mut BindingBag,
    tabs: drawen::WidgetId,
) {
    let stack = append_scroll_page(runtime, tabs);

    // 0. CustomWidget & ComponentBuilder showcase
    append_custom_widget_card(runtime, bindings, guards, stack);

    // 1. NodeGraph
    let graph_card = append_card(
        runtime,
        stack,
        "NodeGraph · interactive shader pipeline",
        "Drag nodes, pan the canvas, scroll to zoom, and connect output ports to input ports. Styled here as the liquid-glass pipeline running behind every translucent card.",
    );
    let nodes = vec![
        GraphNode::new(1, "Backdrop Source", Point::new(24.0, 72.0))
            .with_width(168.0)
            .with_color(Color::rgba8(20, 184, 166, 255))
            .with_port(GraphPort::output(10, "RGBA").with_color(Color::rgba8(94, 234, 212, 255))),
        GraphNode::new(2, "Kawase Blur", Point::new(248.0, 28.0))
            .with_width(168.0)
            .with_color(Color::rgba8(99, 102, 241, 255))
            .with_port(GraphPort::input(20, "Image").with_color(Color::rgba8(94, 234, 212, 255)))
            .with_port(
                GraphPort::output(21, "Blurred").with_color(Color::rgba8(165, 180, 252, 255)),
            ),
        GraphNode::new(3, "SDF Corners", Point::new(248.0, 146.0))
            .with_width(168.0)
            .with_color(Color::rgba8(236, 72, 153, 255))
            .with_port(
                GraphPort::output(30, "Normal").with_color(Color::rgba8(249, 168, 212, 255)),
            ),
        GraphNode::new(4, "Liquid Glass", Point::new(476.0, 68.0))
            .with_width(176.0)
            .with_color(Color::rgba8(56, 189, 248, 255))
            .with_port(
                GraphPort::input(40, "Backdrop").with_color(Color::rgba8(165, 180, 252, 255)),
            )
            .with_port(GraphPort::input(41, "SDF").with_color(Color::rgba8(249, 168, 212, 255)))
            .with_port(
                GraphPort::output(42, "Composite").with_color(Color::rgba8(251, 191, 36, 255)),
            ),
        GraphNode::new(5, "Swapchain Out", Point::new(712.0, 84.0))
            .with_width(160.0)
            .with_color(Color::rgba8(245, 158, 11, 255))
            .with_port(GraphPort::input(50, "Frame").with_color(Color::rgba8(251, 191, 36, 255))),
    ];
    let edges = vec![
        GraphEdge {
            from_node: 1,
            from_port: 10,
            to_node: 2,
            to_port: 20,
        },
        GraphEdge {
            from_node: 2,
            from_port: 21,
            to_node: 4,
            to_port: 40,
        },
        GraphEdge {
            from_node: 3,
            from_port: 30,
            to_node: 4,
            to_port: 41,
        },
        GraphEdge {
            from_node: 4,
            from_port: 42,
            to_node: 5,
            to_port: 50,
        },
    ];
    let graph = NodeGraph::new(nodes, edges).with_label("Liquid glass node graph");
    let graph_status = Property::new("Select or drag a node to inspect the pipeline.".to_owned());
    subscriptions.push(graph.selection_changed().subscribe({
        let graph_status = graph_status.clone();
        move |selected| {
            let text = match selected {
                Some(id) => format!(
                    "Selected node #{id} · drag to reposition or drag between ports to connect."
                ),
                None => "Select or drag a node to inspect the pipeline.".to_owned(),
            };
            graph_status.set(text);
        }
    }));
    let graph_frame = runtime
        .append_child(graph_card, FixedHeight::new(260.0))
        .expect("graph card exists");
    runtime
        .append_child(graph_frame, graph)
        .expect("graph frame exists");
    let graph_label = Text::styled(
        graph_status.get(),
        TextStyle::new(
            runtime.environment().theme().font_size() * 0.86,
            runtime.environment().theme().muted_foreground(),
        ),
    );
    bindings.push(runtime.bind_layout(&graph_label.text(), &graph_status));
    runtime
        .append_child(graph_card, graph_label)
        .expect("graph card exists");

    // 2. Waveform
    let wave_card = append_card(
        runtime,
        stack,
        "Waveform · seekable audio envelope",
        "Procedural stereo-like envelope rendered from samples. Click to seek or drag across a range to select a loop region.",
    );
    let samples: Vec<f32> = (0..1_200)
        .map(|i| {
            let t = usize_to_f32(i) / 1_200.0;
            let env = (t * std::f32::consts::PI).sin().powf(0.45);
            let tone = (t * 48.0).sin() * 0.55 + (t * 117.0).cos() * 0.30 + (t * 17.0).sin() * 0.15;
            env * tone
        })
        .collect();
    let waveform = Waveform::from_samples(&samples, 180)
        .with_position(0.36)
        .with_selection(Some((0.22, 0.58)))
        .with_label("Demo audio waveform");
    let wave_frame = runtime
        .append_child(wave_card, FixedHeight::new(112.0))
        .expect("wave card exists");
    runtime
        .append_child(wave_frame, waveform)
        .expect("wave frame exists");

    // 3. JsonView + MiniMap side by side
    let inspect_card = append_card(
        runtime,
        stack,
        "JsonView & MiniMap",
        "Expandable structured JSON tree with search filter on the left, paired with a source MiniMap showing viewport thumb and diagnostic/diff bands on the right.",
    );
    let row = runtime
        .append_child(inspect_card, Row::new().with_gap(16.0))
        .expect("inspect card exists");

    let json_sample = r#"{
  "theme": "GlassTheme::liquid",
  "material": {
    "preset": "CRYSTAL",
    "blur_radius": 26.0,
    "tint_alpha": 0.48,
    "squircle": 4.0,
    "elevation": 16.0,
    "refraction": 6.0,
    "chromatic": 1.25
  },
  "backends": ["drawen-wgpu", "drawen-vulkan", "drawen-software"],
  "window": {
    "transparent": true,
    "backdrop": "Blur"
  }
}"#;
    let json_flex = runtime
        .append_child(row, Flexible::expanded())
        .expect("row exists");
    let json_frame = runtime
        .append_child(json_flex, FixedHeight::new(220.0))
        .expect("json flex exists");
    let mut json_view = JsonView::from_json(json_sample)
        .expect("sample JSON is valid")
        .with_label("GlassSpec JSON");
    json_view.expand_all();
    runtime
        .append_child(json_frame, json_view)
        .expect("json frame exists");

    let code_preview = "\
fn paint_glass(ctx: &mut PaintContext<'_>, rect: Rect, spec: GlassSpec) {
    let corners = ShapeCorners::uniform(16.0).with_squircle(spec.squircle);
    ctx.draw_elevation(rect, corners, spec.elevation, shadow);
    ctx.backdrop_glass(
        rect,
        corners,
        spec.blur_radius,
        spec.refraction,
        spec.chromatic,
    );
    ctx.fill_rounded_rect(rect, corners, fill);
    ctx.stroke_rounded_rect(rect, corners, 1.0, rim);
}
fn main() {
    let theme = GlassTheme::liquid(DarkTheme);
    let _ = theme.glass_material();
}
// additional lines for minimap thumb
// kawase downsample pass 0..3
// kawase upsample pass 3..0
// sdf gradient normal calculation
// chromatic r/g/b offset sampling
// fresnel rim highlight blend
";
    let minimap = MiniMap::new()
        .with_text_preview(code_preview, 72)
        .with_viewport_start(0.18)
        .with_viewport_size(0.38)
        .with_bands(vec![
            MiniMapBand::new(0.12, 0.22, Color::rgba8(94, 234, 212, 220)),
            MiniMapBand::new(0.45, 0.56, Color::rgba8(245, 158, 11, 220)),
            MiniMapBand::new(0.76, 0.84, Color::rgba8(236, 72, 153, 220)),
        ])
        .with_label("Source minimap");
    let map_box = runtime
        .append_child(row, SizedBox::new(Some(140.0), Some(220.0)))
        .expect("row exists");
    runtime
        .append_child(map_box, minimap)
        .expect("map box exists");

    // 4. Terminal
    let term_card = append_card(
        runtime,
        stack,
        "Terminal · cell grid & scrollback",
        "Retained character-cell terminal emulator with pen colors, cursor state, scrollback, and keyboard input signals.",
    );
    let terminal = Terminal::with_grid(76, 9).with_label("Demo terminal");
    let term = terminal.handle();
    term.set_pen(Some(Color::rgba8(94, 234, 212, 255)), None);
    term.write_str("drawen@lab");
    term.set_pen(Some(Color::rgba8(148, 163, 184, 255)), None);
    term.write_str(":");
    term.set_pen(Some(Color::rgba8(129, 140, 248, 255)), None);
    term.write_str("~/drawen");
    term.set_pen(None, None);
    term.write_str("$ cargo run -p drawen --example ember_style_showcase\r\n");
    term.set_pen(Some(Color::rgba8(52, 211, 153, 255)), None);
    term.write_str("    Finished ");
    term.set_pen(None, None);
    term.write_str("dev profile [optimized] — Vulkan ember backend ready\r\n");
    term.set_pen(Some(Color::rgba8(251, 191, 36, 255)), None);
    term.write_str("  [glass] ");
    term.set_pen(None, None);
    term.write_str("GlassSpec::CRYSTAL active (blur 26px · refr 6.0 · disp 1.25)\r\n");
    term.set_pen(Some(Color::rgba8(244, 114, 182, 255)), None);
    term.write_str("  [shader] ");
    term.set_pen(None, None);
    term.write_str("layer.wgsl SDF refraction + Fresnel rim highlight compiled\r\n");
    term.set_pen(Some(Color::rgba8(94, 234, 212, 255)), None);
    term.write_str("drawen@lab");
    term.set_pen(None, None);
    term.write_str(":~/drawen$ ");
    term.set_cursor_visible(true);
    let term_frame = runtime
        .append_child(term_card, FixedHeight::new(208.0))
        .expect("term card exists");
    runtime
        .append_child(term_frame, terminal)
        .expect("term frame exists");
}

fn append_scroll_page(runtime: &mut UiRuntime, page: drawen::WidgetId) -> drawen::WidgetId {
    let scroll = runtime
        .append_child(page, ScrollView::vertical())
        .expect("page host exists");
    runtime
        .append_child(
            scroll,
            VStack::new(18.0).with_padding(Insets::all(PAGE_PADDING)),
        )
        .expect("scroll view exists")
}

fn append_card(
    runtime: &mut UiRuntime,
    parent: drawen::WidgetId,
    title: &str,
    description: &str,
) -> drawen::WidgetId {
    let surface = runtime
        .append_child(parent, SurfaceCard::new(8.0))
        .expect("page stack exists");
    let column = runtime
        .append_child(surface, VStack::new(12.0))
        .expect("card surface exists");
    append_label(runtime, column, title, 1.42, TextTone::Primary);
    append_label(runtime, column, description, 0.92, TextTone::Muted);
    append_divider(runtime, column);
    column
}

fn append_label(
    runtime: &mut UiRuntime,
    parent: drawen::WidgetId,
    text: &str,
    scale: f32,
    tone: TextTone,
) -> drawen::WidgetId {
    runtime
        .append_child(parent, Label::new(text, scale, tone))
        .expect("label parent exists")
}

fn append_divider(runtime: &mut UiRuntime, parent: drawen::WidgetId) {
    runtime
        .append_child(parent, Divider::new())
        .expect("divider parent exists");
}

fn append_form<W>(
    runtime: &mut UiRuntime,
    parent: drawen::WidgetId,
    row: FormRow,
    control: W,
) -> drawen::WidgetId
where
    W: Widget + 'static,
{
    let row = runtime
        .append_child(parent, row)
        .expect("form parent exists");
    runtime.append_child(row, control).expect("form row exists")
}

fn append_button(
    runtime: &mut UiRuntime,
    subscriptions: &mut Vec<Subscription>,
    parent: drawen::WidgetId,
    text: &str,
    message: &'static str,
) {
    let button = Button::new();
    subscriptions.push(
        button
            .activated()
            .subscribe(move |()| println!("{message}")),
    );
    let button = runtime
        .append_child(parent, button)
        .expect("button parent exists");
    append_label(runtime, button, text, 0.98, TextTone::Primary);
}

/// Appends a standard button that runs `action` when activated.
fn append_action_button(
    runtime: &mut UiRuntime,
    subscriptions: &mut Vec<Subscription>,
    parent: drawen::WidgetId,
    text: &str,
    action: impl Fn() + 'static,
) {
    let button = Button::new();
    subscriptions.push(button.activated().subscribe(move |()| action()));
    let button = runtime
        .append_child(parent, button)
        .expect("button parent exists");
    append_label(runtime, button, text, 0.96, TextTone::Primary);
}

fn append_tool_button(
    runtime: &mut UiRuntime,
    subscriptions: &mut Vec<Subscription>,
    toolbar: drawen::WidgetId,
    text: &'static str,
    message: &'static str,
) {
    let button = Button::new();
    subscriptions.push(
        button
            .activated()
            .subscribe(move |()| println!("{message}")),
    );
    let button = runtime
        .append_child(toolbar, button)
        .expect("toolbar exists");
    append_label(runtime, button, text, 0.94, TextTone::Primary);
}

fn append_badge(runtime: &mut UiRuntime, parent: drawen::WidgetId, tone: BadgeTone, text: &str) {
    let badge = runtime
        .append_child(parent, Badge::new().with_tone(tone))
        .expect("badge parent exists");
    let label_tone = match tone {
        BadgeTone::Accent | BadgeTone::Success | BadgeTone::Warning | BadgeTone::Danger => {
            TextTone::OnAccent
        }
        BadgeTone::Neutral | _ => TextTone::Primary,
    };
    append_label(runtime, badge, text, 0.78, label_tone);
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Memoized shaped text for showcase widgets that lay out every pass.
///
/// Mirrors the library [`Text`] widget: a geometry key (resolved font, wrap
/// width, shaper generation) decides when to reshape, and color is applied to
/// the cached geometry without reshaping. An unchanged pass therefore never
/// re-hashes the text or locks the shaper cache — a page of static labels costs
/// one font compare per pass instead of a full shaping query per label.
///
/// Use [`Self::resolve`] for text that is fixed for the widget's lifetime and
/// [`Self::resolve_live`] for text that may change (its content joins the key).
#[derive(Default)]
struct MemoText {
    key: Option<TextGeometryKey>,
    layout: Option<TextLayout>,
}

/// The inputs that determine shaped geometry. Color is deliberately excluded:
/// recoloring shares the cached glyphs instead of reshaping them.
#[derive(PartialEq)]
struct TextGeometryKey {
    font: Font,
    width: Option<f32>,
    generation: u64,
    /// Empty for static text; holds the last content for live text so a change
    /// is detected without reshaping unchanged reports.
    text: String,
}

impl MemoText {
    /// Resolves text that never changes over the widget's lifetime.
    fn resolve(
        &mut self,
        environment: &UiEnvironment,
        text: &str,
        scale: f32,
        color: Color,
        wrap: Option<f32>,
    ) -> &TextLayout {
        self.resolve_inner(environment, text, scale, color, wrap, false)
    }

    /// Resolves text whose content may change between passes.
    fn resolve_live(
        &mut self,
        environment: &UiEnvironment,
        text: &str,
        scale: f32,
        color: Color,
        wrap: Option<f32>,
    ) -> &TextLayout {
        self.resolve_inner(environment, text, scale, color, wrap, true)
    }

    fn resolve_inner(
        &mut self,
        environment: &UiEnvironment,
        text: &str,
        scale: f32,
        color: Color,
        wrap: Option<f32>,
        live: bool,
    ) -> &TextLayout {
        let mut font = environment.default_font();
        font.set_pixel_size(environment.theme().font_size() * scale);
        // Match the shaper: a sub-pixel wrap width is unconstrained, so it shares
        // the key (and the cached geometry) of the equivalent unwrapped request.
        let width = wrap.filter(|value| value.is_finite() && *value >= 1.0);
        let generation = environment.text_shaper_generation();
        let unchanged = self.layout.is_some()
            && self.key.as_ref().is_some_and(|key| {
                key.font == font
                    && key.width == width
                    && key.generation == generation
                    && (!live || key.text == text)
            });
        if !unchanged {
            let style = TextStyle::new_with_font(font.clone(), color);
            self.layout = Some(environment.text_shaper().layout(text, &style, width));
            self.key = Some(TextGeometryKey {
                font,
                width,
                generation,
                text: if live { text.to_owned() } else { String::new() },
            });
        } else if self
            .layout
            .as_ref()
            .is_some_and(|layout| layout.color() != color)
        {
            let layout = self.layout.take().expect("unchanged memo holds a layout");
            self.layout = Some(layout.with_color(color));
        }
        self.layout.as_ref().expect("memo resolves a layout")
    }
}

/// Deterministic measurement samples: a damped sine with a small ripple.
fn chart_samples() -> Vec<(f64, f64)> {
    (0..=240)
        .map(|index| {
            #[allow(clippy::cast_precision_loss)]
            let x = -6.0 + 12.0 * f64::from(index) / 240.0;
            let y = x.sin() * (-x * x / 18.0).exp() + 0.08 * (7.0 * x).sin();
            (x, y)
        })
        .collect()
}

/// A deterministic bell-shaped distribution from a small LCG.
fn histogram_samples() -> Vec<f64> {
    let mut seed = 0x2545_F491_u64;
    (0..400)
        .map(|_| {
            let mut sum = 0.0;
            for _ in 0..3 {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                #[allow(clippy::cast_precision_loss)]
                {
                    sum += ((seed >> 40) as f64) / 16_777_216.0;
                }
            }
            sum * 10.0
        })
        .collect()
}

/// One year of deterministic calendar activity starting at `start`.
fn calendar_activity(start: Date) -> Vec<(Date, f64)> {
    (0..366)
        .filter_map(|offset| {
            start
                .add_days(offset)
                .map(|day| (day, f64::from((offset * 7) % 13)))
        })
        .collect()
}

fn layout_text(
    environment: &UiEnvironment,
    text: &str,
    scale: f32,
    color: Color,
    wrap_width: Option<f32>,
) -> TextLayout {
    let mut font = environment.default_font();
    font.set_pixel_size(environment.theme().font_size() * scale);
    environment
        .text_shaper()
        .layout(text, &TextStyle::new_with_font(font, color), wrap_width)
}

fn drawen_logo() -> RasterImage {
    let mut pixels = Vec::with_capacity(16 * 16 * 4);
    for y in 0..16 {
        for x in 0..16 {
            let color = if x == 7 || y == 7 || (x > 3 && x < 12 && y > 3 && y < 12) {
                Color::rgba8(94, 234, 212, 255)
            } else if (x + y) % 3 == 0 {
                Color::rgba8(167, 139, 250, 255)
            } else {
                Color::rgba8(26, 36, 62, 255)
            };
            pixels.extend_from_slice(&[
                color_component(color.red),
                color_component(color.green),
                color_component(color.blue),
                color_component(color.alpha),
            ]);
        }
    }
    RasterImage::new(16, 16, pixels).expect("built-in logo has valid RGBA pixels")
}

/// A procedural 128×128 texture for the image viewer and scroll tiles.
fn showcase_texture() -> RasterImage {
    procedural_texture(0.0)
}

/// One shared allocation of the showcase texture. Every tile and the image
/// viewer reference the same `Arc`, so the pixels exist once in CPU memory and
/// the GPU backend uploads a single texture for all of them.
fn shared_showcase_texture() -> Arc<RasterImage> {
    static TEXTURE: OnceLock<Arc<RasterImage>> = OnceLock::new();
    Arc::clone(TEXTURE.get_or_init(|| Arc::new(showcase_texture())))
}

/// A procedural texture whose palette rotates with `phase` (0..1), so media
/// previews and tiles can show distinct frames without external assets.
fn procedural_texture(phase: f32) -> RasterImage {
    const SIZE: usize = 128;
    let mut pixels = Vec::with_capacity(SIZE * SIZE * 4);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let u = usize_to_f32(x) / 127.0;
            let v = usize_to_f32(y) / 127.0;
            let diagonal = f32::midpoint(u, v);
            let grid = if x % 16 == 0 || y % 16 == 0 {
                0.16
            } else {
                0.0
            };
            let wave = (diagonal + phase).rem_euclid(1.0);
            let color = Color::rgb(
                0.10 + 0.27 * wave + grid,
                0.14 + 0.78 * diagonal * (1.0 - v * 0.4) + grid,
                0.24 + 0.59 * (1.0 - wave) + grid,
            );
            pixels.extend_from_slice(&[
                color_component(color.red),
                color_component(color.green),
                color_component(color.blue),
                255,
            ]);
        }
    }
    RasterImage::new(128, 128, pixels).expect("procedural texture has valid RGBA pixels")
}

/// Twelve procedural frames for the `AnimatedImage` demo loop.
#[cfg(feature = "media")]
fn animation_frames() -> Vec<AnimationFrame> {
    const SIZE: usize = 64;
    (0..12)
        .map(|frame| {
            let angle = usize_to_f32(frame) / 12.0 * std::f32::consts::TAU;
            let center_x = 32.0 + angle.cos() * 18.0;
            let center_y = 32.0 + angle.sin() * 18.0;
            let hue = usize_to_f32(frame) * 30.0;
            let dot = hsl(hue, 0.7, 0.6);
            let mut pixels = Vec::with_capacity(SIZE * SIZE * 4);
            for y in 0..SIZE {
                for x in 0..SIZE {
                    let dx = usize_to_f32(x) - center_x;
                    let dy = usize_to_f32(y) - center_y;
                    let distance = (dx * dx + dy * dy).sqrt();
                    let color = if distance < 9.0 {
                        dot
                    } else if distance < 11.0 {
                        dot.with_alpha(0.4)
                    } else {
                        Color::rgba8(19, 24, 35, 255)
                    };
                    pixels.extend_from_slice(&[
                        color_component(color.red),
                        color_component(color.green),
                        color_component(color.blue),
                        color_component(color.alpha),
                    ]);
                }
            }
            let image =
                RasterImage::new(64, 64, pixels).expect("animation frame has valid RGBA pixels");
            AnimationFrame::new(image, Duration::from_millis(90))
        })
        .collect()
}

fn color_component(value: f32) -> u8 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        (value.clamp(0.0, 1.0) * 255.0).round() as u8
    }
}

#[cfg(feature = "agent")]
fn compact_agent_report(snapshot: &str) -> String {
    const MAX_LINES: usize = 14;

    let mut lines = snapshot.lines();
    let mut report = lines
        .by_ref()
        .take(MAX_LINES)
        .collect::<Vec<_>>()
        .join("\n");
    if lines.next().is_some() {
        report.push_str("\n… capture a subtree by id for the remaining nodes");
    }
    report
}

fn available_size(constraints: Constraints) -> Size {
    let max = constraints.max();
    let min = constraints.min();
    let width = if max.width().is_finite() {
        max.width()
    } else {
        min.width()
    };
    let height = if max.height().is_finite() {
        max.height()
    } else {
        min.height()
    };
    constraints.constrain(valid_size(width, height))
}

fn tight(width: f32, height: f32) -> Constraints {
    Constraints::tight(valid_size(width, height)).expect("showcase child bounds are valid")
}

fn valid_size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0))
}

fn usize_to_f32(value: usize) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    {
        value as f32
    }
}
