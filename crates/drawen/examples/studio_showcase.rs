//! Drawen Studio — a product-style showcase: team messenger, code workspace,
//! insight dashboard, and a component gallery in one dark, themeable shell.
//!
//! Run with `cargo run -p drawen --example studio_showcase`.
//!
//! Where `style_showcase` is a laboratory of every widget, this example is a
//! small believable application: a sidebar workspace with live accent and
//! dark/light theming, a command palette (Ctrl+K), a chat whose replies arrive
//! from a worker thread, a code page with a file tree, highlighted sources,
//! Markdown, a diff and a build console fed by `TaskPool`, and an overview
//! dashboard. Repeated compositions (panel cards, chat messages) are
//! `Stratagem` recipes placed as cheap gems.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use drawen::{
    Binding, Color, Constraints, Font, FontWeight, InputEvent, Insets, Key, Modifiers, NamedKey,
    Property, Size, Subscription, UiEnvironment, UiRuntime, Widget, WidgetId,
    charts::{CalendarHeatmap, Legend, LegendItem, PieChart, RadialProgress, Slice, Sparkline},
    dss::{PseudoClass, Styled},
    layout::{
        AlignItems, Column, Divider, Flexible, Grid, JustifyContent, Padding, Row, ScrollView,
        SizedBox, Spacer,
    },
    overlays::{
        CommandPalette, Modal, ModalHandle, PaletteCommand, Toast, ToastHandle, ToastHost,
        ToastTone,
    },
    platform::{
        WindowAction, WindowApplication, WindowEvent, WindowOptions, WindowPresentation,
        WindowWaker, action_for,
    },
    render::{DisplayList, FrameDamage, PaintContext, TextLayout, TextStyle},
    stratagem::{SlotKey, Slots, Stratagem},
    tasks::{TaskPool, UiDispatcher, UiSender},
    theme::{SurfaceStyle, Theme},
    widgets::{
        Avatar, AvatarStatus, Badge, BadgeTone, BreadcrumbItem, Breadcrumbs, Button, Card,
        CardStyle, Checkbox, CodeLanguage, CodeView, DiffMode, DiffView, FormField, LogEntry,
        LogLevel, LogView, LogViewHandle, MarkdownView, NavigationItem, ProgressBar, Rating,
        SegmentedControl, Sidebar, Skeleton, Slider, Switch, TabBar, TextEdit, TextField, TreeNode,
        TreeView, WindowChromeState, WindowControl, WindowFrame, Wizard,
    },
};

const WINDOW_WIDTH: f32 = 1_440.0;
const WINDOW_HEIGHT: f32 = 860.0;
const WINDOW_WIDTH_PX: u32 = 1_440;
const WINDOW_HEIGHT_PX: u32 = 860;
const TITLE_BAR_HEIGHT: f32 = 44.0;
const SIDEBAR_WIDTH: f32 = 252.0;
const PAGE_COUNT: usize = 4;
const ACCENT_HUES: [f32; 6] = [168.0, 210.0, 262.0, 330.0, 24.0, 140.0];

fn main() -> Result<(), drawen_platform_winit::RunError> {
    if std::env::args().any(|argument| argument == "--snapshot") {
        write_snapshots();
        return Ok(());
    }
    drawen_platform_winit::run(StudioApp::new())
}

/// Renders every page and code tab to `target/studio/*.png` without a window.
fn write_snapshots() {
    std::fs::create_dir_all("target/studio").expect("snapshot directory is writable");
    for (index, name) in ["overview", "messages", "code", "components"]
        .iter()
        .enumerate()
    {
        let mut app = StudioApp::new();
        app.show_page(index);
        app.layout(app.size);
        render_snapshot(&mut app, name);
    }
    let mut app = StudioApp::new();
    app.show_page(2);
    for (tab, name) in ["code-theme", "code-readme", "code-diff"]
        .iter()
        .enumerate()
    {
        app.mount_code_tab(tab + 1);
        app.layout(app.size);
        render_snapshot(&mut app, name);
    }
    app.mount_code_tab(0);
    app.toggle_editing();
    app.layout(app.size);
    render_snapshot(&mut app, "code-editing");
}

fn render_snapshot(app: &mut StudioApp, name: &str) {
    use drawen::software::{PixelBuffer, SoftwareRenderer};

    let mut display_list = DisplayList::new();
    app.runtime
        .paint(&mut PaintContext::new(&mut display_list))
        .expect("studio paints");
    let mut pixels =
        PixelBuffer::new(WINDOW_WIDTH_PX, WINDOW_HEIGHT_PX).expect("snapshot buffer is valid");
    SoftwareRenderer
        .render(&display_list, &mut pixels)
        .expect("studio renders");
    let path = format!("target/studio/{name}.png");
    pixels.write_png(&path).expect("snapshot is saved");
    println!("{path}");
}

// ---------------------------------------------------------------------------
// Live theme
// ---------------------------------------------------------------------------

/// Shared appearance state: every theme value derives from these two cells.
struct Appearance {
    dark: Property<bool>,
    hue: Property<f32>,
}

#[derive(Clone, Copy)]
struct Palette {
    background: Color,
    surface: Color,
    raised: Color,
    control: Color,
    hover: Color,
    pressed: Color,
    foreground: Color,
    muted: Color,
    border: Color,
    accent: Color,
    accent_foreground: Color,
}

fn palette_for(dark: bool, hue: f32) -> Palette {
    let (background, surface, raised, control, hover, pressed, foreground, muted, border) = if dark
    {
        (
            Color::rgba8(11, 14, 19, 255),
            Color::rgba8(16, 20, 27, 255),
            Color::rgba8(21, 26, 35, 255),
            Color::rgba8(28, 34, 45, 255),
            Color::rgba8(38, 46, 60, 255),
            Color::rgba8(20, 25, 34, 255),
            Color::rgba8(231, 235, 243, 255),
            Color::rgba8(148, 157, 171, 255),
            Color::rgba(1.0, 1.0, 1.0, 0.09),
        )
    } else {
        (
            Color::rgba8(246, 247, 249, 255),
            Color::rgba8(255, 255, 255, 255),
            Color::rgba8(255, 255, 255, 255),
            Color::rgba8(238, 241, 245, 255),
            Color::rgba8(228, 232, 238, 255),
            Color::rgba8(218, 223, 230, 255),
            Color::rgba8(24, 28, 35, 255),
            Color::rgba8(105, 112, 125, 255),
            Color::rgba(0.0, 0.0, 0.0, 0.12),
        )
    };
    let accent = hsl(
        hue,
        if dark { 0.62 } else { 0.66 },
        if dark { 0.60 } else { 0.42 },
    );
    Palette {
        background,
        surface,
        raised,
        control,
        hover,
        pressed,
        foreground,
        muted,
        border,
        accent,
        accent_foreground: contrast_on(accent),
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

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn hex(color: Color) -> String {
    let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u32;
    format!(
        "#{:02x}{:02x}{:02x}",
        channel(color.red),
        channel(color.green),
        channel(color.blue)
    )
}

/// Semantic theme backed by the shared appearance cells, so every standard
/// widget follows dark/light and accent changes at paint time.
struct StudioTheme {
    appearance: Rc<Appearance>,
}

impl StudioTheme {
    fn palette(&self) -> Palette {
        palette_for(self.appearance.dark.get(), self.appearance.hue.get())
    }
}

impl Theme for StudioTheme {
    fn background(&self) -> Color {
        self.palette().background
    }
    fn surface(&self) -> Color {
        self.palette().surface
    }
    fn raised_surface(&self) -> Color {
        self.palette().raised
    }
    fn foreground(&self) -> Color {
        self.palette().foreground
    }
    fn muted_foreground(&self) -> Color {
        self.palette().muted
    }
    fn accent(&self) -> Color {
        self.palette().accent
    }
    fn accent_foreground(&self) -> Color {
        self.palette().accent_foreground
    }
    fn border(&self) -> Color {
        self.palette().border
    }
    fn control_background(&self) -> Color {
        self.palette().control
    }
    fn control_hover_background(&self) -> Color {
        self.palette().hover
    }
    fn control_pressed_background(&self) -> Color {
        self.palette().pressed
    }
    fn title_bar_background(&self) -> Color {
        self.palette().surface
    }
    fn control_padding(&self) -> Insets {
        Insets::new(7.0, 12.0, 7.0, 12.0)
    }
    fn spacing(&self) -> f32 {
        8.0
    }
    fn font_size(&self) -> f32 {
        14.0
    }
    fn corner_radius(&self) -> f32 {
        10.0
    }
    fn focus_ring(&self) -> Color {
        // A quiet ring: full-strength accent reads as a selection border.
        self.palette().accent.with_alpha(0.45)
    }
}

/// The stylesheet is regenerated whenever the appearance changes, so DSS
/// classes (`.primary`, `.swatch-*`, …) follow the live accent too.
fn studio_dss(palette: Palette) -> String {
    use std::fmt::Write as _;
    let mut sheet = format!(
        r"
        button {{ padding: 7px 14px; border-radius: 9px; }}
        button.primary {{ background: {}; color: {}; font-weight: 600; }}
        button.primary:hover {{ background: {}; }}
        button.primary:pressed {{ background: {}; }}
        button.outline {{ background: rgb(0 0 0 / 0); border: 1px solid {}; }}
        button.outline:hover {{ background: {}; }}
        button.ghost {{ background: rgb(0 0 0 / 0); }}
        button.ghost:hover {{ background: {}; }}
        button.danger {{ background: #e5484d; color: #ffffff; }}
        button.danger:hover {{ background: #f2555a; }}
        button.search {{ background: {}; border: 1px solid {}; border-radius: 10px; padding: 8px 12px; }}
        button.search:hover {{ background: {}; }}
        button.icon {{ padding: 6px 12px; }}
        button.swatch {{ padding: 0px; width: 18px; height: 18px; border-radius: 999px; border: 2px solid rgb(0 0 0 / 0); }}
        button.swatch:active {{ border: 2px solid {}; }}
        ",
        hex(palette.accent),
        hex(palette.accent_foreground),
        hex(palette.accent.mix(Color::WHITE, 0.14)),
        hex(palette.accent.mix(Color::BLACK, 0.18)),
        hex(palette.border),
        hex(palette.hover),
        hex(palette.hover),
        hex(palette.control),
        hex(palette.border),
        hex(palette.hover),
        hex(palette.foreground),
    );
    for (index, hue) in ACCENT_HUES.into_iter().enumerate() {
        let _ = writeln!(
            sheet,
            "button.swatch-{index} {{ background: {}; }}",
            hex(hsl(hue, 0.65, 0.55))
        );
    }
    let _ = writeln!(
        sheet,
        "text-edit.code-edit {{ font-family: \"Consolas\", \"Cascadia Mono\", monospace; \
         font-size: 13px; background: {}; border: 1px solid {}; border-radius: 10px; }}",
        hex(palette.control),
        hex(palette.border)
    );
    sheet
}

// ---------------------------------------------------------------------------
// Theme-aware presentation widgets
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Tone {
    Primary,
    Muted,
    Accent,
    OnAccent,
    Fixed(Color),
}

impl Tone {
    fn color(self, environment: &UiEnvironment) -> Color {
        let theme = environment.theme();
        match self {
            Self::Primary => theme.foreground(),
            Self::Muted => theme.muted_foreground(),
            Self::Accent => theme.accent(),
            Self::OnAccent => theme.accent_foreground(),
            Self::Fixed(color) => color,
        }
    }
}

enum LabelText {
    Fixed(String),
    Bound(Property<String>),
}

/// Text that reshapes against the live theme font and recolors without
/// reshaping. The bound variant follows a `Property<String>` and declares it
/// in `register_properties`, so writes invalidate layout by themselves.
struct Label {
    text: LabelText,
    scale: f32,
    tone: Tone,
    bold: bool,
    memo: MemoText,
}

impl Label {
    fn new(text: impl Into<String>, scale: f32, tone: Tone) -> Self {
        Self {
            text: LabelText::Fixed(text.into()),
            scale,
            tone,
            bold: false,
            memo: MemoText::default(),
        }
    }

    fn bound(text: Property<String>, scale: f32, tone: Tone) -> Self {
        Self {
            text: LabelText::Bound(text),
            scale,
            tone,
            bold: false,
            memo: MemoText::default(),
        }
    }

    fn bold(mut self) -> Self {
        self.bold = true;
        self
    }
}

impl Widget for Label {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn register_properties(&self, properties: &drawen::PropertyRegistration<'_>) {
        if let LabelText::Bound(text) = &self.text {
            properties.layout(text);
        }
    }

    fn layout(
        &mut self,
        context: &mut drawen::LayoutContext<'_>,
        constraints: Constraints,
    ) -> drawen::LayoutResult {
        let environment = context.environment();
        let max = constraints.max();
        let wrap = max.width().is_finite().then_some(max.width());
        let color = self.tone.color(environment);
        let layout = match &self.text {
            LabelText::Fixed(text) => {
                self.memo
                    .resolve(environment, text, self.scale, self.bold, color, wrap)
            }
            LabelText::Bound(text) => text.with(|text| {
                self.memo
                    .resolve_live(environment, text, self.scale, self.bold, color, wrap)
            }),
        };
        drawen::LayoutResult::new(constraints.constrain(layout.size()))
    }

    fn paint(&self, context: &mut PaintContext<'_>, _: &UiEnvironment, bounds: drawen::Rect) {
        if let Some(layout) = &self.memo.layout {
            context.draw_text(layout.clone(), bounds.origin);
        }
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// Chat bubble surface: theme-aware fill, accent tint for own messages.
struct Bubble {
    mine: bool,
}

impl Bubble {
    const PADDING: Insets = Insets::new(8.0, 12.0, 8.0, 12.0);

    fn new(mine: bool) -> Self {
        Self { mine }
    }
}

impl Widget for Bubble {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn layout(
        &mut self,
        context: &mut drawen::LayoutContext<'_>,
        constraints: Constraints,
    ) -> drawen::LayoutResult {
        let max = constraints.max();
        let inner = valid_size(
            (max.width() - Self::PADDING.horizontal()).max(0.0),
            (max.height() - Self::PADDING.vertical()).max(0.0),
        );
        let mut children = Vec::new();
        let child_size = if context.child_count() == 1 {
            let (id, layout) = context
                .layout_child(0, Constraints::loose(inner))
                .expect("bubble owns one child");
            children.push(drawen::layout::ChildLayout::new(
                id,
                drawen::Point::new(Self::PADDING.left, Self::PADDING.top),
            ));
            layout.size()
        } else {
            Size::ZERO
        };
        let size = valid_size(
            child_size.width() + Self::PADDING.horizontal(),
            child_size.height() + Self::PADDING.vertical(),
        );
        drawen::LayoutResult::with_children(constraints.constrain(size), children)
    }

    fn paint(
        &self,
        context: &mut PaintContext<'_>,
        environment: &UiEnvironment,
        bounds: drawen::Rect,
    ) {
        let theme = environment.theme();
        let (fill, border) = if self.mine {
            (
                theme.accent().with_alpha(0.16),
                theme.accent().with_alpha(0.40),
            )
        } else {
            (theme.control_background(), theme.border())
        };
        context.fill_rounded_rect(bounds, 12.0, fill);
        context.stroke_rounded_rect(bounds, 12.0, 1.0, border);
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// Caps the width offered to its single child, keeping the natural height.
struct CapWidth {
    width: f32,
}

impl CapWidth {
    const fn new(width: f32) -> Self {
        Self { width }
    }
}

impl Widget for CapWidth {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn layout(
        &mut self,
        context: &mut drawen::LayoutContext<'_>,
        constraints: Constraints,
    ) -> drawen::LayoutResult {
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
                .expect("cap-width child exists");
            children.push(drawen::layout::ChildLayout::new(id, drawen::Point::ZERO));
            layout.size()
        } else {
            Size::ZERO
        };
        drawen::LayoutResult::with_children(constraints.constrain(child_size), children)
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// Forces its single child to fill the available width, keeping the natural
/// height. Grid cells and form fields use it so cards line up in columns.
struct FillWidth;

impl FillWidth {
    const fn new() -> Self {
        Self
    }
}

impl Widget for FillWidth {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn layout(
        &mut self,
        context: &mut drawen::LayoutContext<'_>,
        constraints: Constraints,
    ) -> drawen::LayoutResult {
        let max = constraints.max();
        let width = max.width();
        let mut children = Vec::new();
        let child_size = if context.child_count() == 1 {
            let child_max = valid_size(width, max.height());
            let child_min = valid_size(if width.is_finite() { width } else { 0.0 }, 0.0);
            let child_constraints = Constraints::new(child_min, child_max)
                .unwrap_or_else(|_| Constraints::loose(child_max));
            let (id, layout) = context
                .layout_child(0, child_constraints)
                .expect("fill-width child exists");
            children.push(drawen::layout::ChildLayout::new(id, drawen::Point::ZERO));
            layout.size()
        } else {
            Size::ZERO
        };
        drawen::LayoutResult::with_children(constraints.constrain(child_size), children)
    }

    fn participates_in_hit_test(&self) -> bool {
        false
    }
}

/// Shaping memo: geometry is keyed without color, recoloring reuses glyphs.
#[derive(Default)]
struct MemoText {
    key: Option<TextGeometryKey>,
    layout: Option<TextLayout>,
}

#[derive(PartialEq)]
struct TextGeometryKey {
    font: Font,
    width: Option<f32>,
    generation: u64,
    text: String,
}

impl MemoText {
    fn resolve(
        &mut self,
        environment: &UiEnvironment,
        text: &str,
        scale: f32,
        bold: bool,
        color: Color,
        wrap: Option<f32>,
    ) -> &TextLayout {
        self.resolve_inner(environment, text, scale, bold, color, wrap, false)
    }

    fn resolve_live(
        &mut self,
        environment: &UiEnvironment,
        text: &str,
        scale: f32,
        bold: bool,
        color: Color,
        wrap: Option<f32>,
    ) -> &TextLayout {
        self.resolve_inner(environment, text, scale, bold, color, wrap, true)
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_inner(
        &mut self,
        environment: &UiEnvironment,
        text: &str,
        scale: f32,
        bold: bool,
        color: Color,
        wrap: Option<f32>,
        live: bool,
    ) -> &TextLayout {
        let mut font = environment.default_font();
        font.set_pixel_size(environment.theme().font_size() * scale);
        if bold {
            font.set_weight(FontWeight::BOLD);
        }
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

fn valid_size(width: f32, height: f32) -> Size {
    Size::new(width.max(0.0), height.max(0.0))
}

// ---------------------------------------------------------------------------
// Stratagem recipes: panel cards and chat messages
// ---------------------------------------------------------------------------

struct PanelOut {
    body: WidgetId,
}

struct PanelRecipe {
    stratagem: Stratagem,
    title: SlotKey<String>,
    subtitle: SlotKey<String>,
}

/// One card composition for every dashboard and gallery panel.
fn panel_recipe() -> PanelRecipe {
    let mut slots = Slots::new();
    let title = slots.add("title", String::from("Panel"));
    let subtitle = slots.add("subtitle", String::new());
    let stratagem = Stratagem::new("studio-panel", slots, {
        let title = title.clone();
        let subtitle = subtitle.clone();
        move |context| {
            let title = context.slot(&title)?;
            let subtitle = context.slot(&subtitle)?;
            // The fill wrapper makes every card span its grid cell exactly.
            let root = context.append(FillWidth::new())?;
            let card = context.append_to(
                root,
                Card::new().with_style({
                    let mut style = CardStyle::default();
                    style.surface = SurfaceStyle {
                        padding: Some(Insets::all(18.0)),
                        ..SurfaceStyle::default()
                    };
                    style.elevation = 10.0;
                    style.shadow_color = None;
                    style
                }),
            )?;
            let column = context.append_to(card, Column::new().with_gap(10.0))?;
            context.append_to(column, Label::new(title, 1.12, Tone::Primary).bold())?;
            if !subtitle.is_empty() {
                context.append_to(column, Label::new(subtitle, 0.86, Tone::Muted))?;
            }
            let body = context.append_to(column, Column::new().with_gap(10.0))?;
            context.set_output(PanelOut { body });
            Ok(root)
        }
    });
    PanelRecipe {
        stratagem,
        title,
        subtitle,
    }
}

struct MessageRecipe {
    stratagem: Stratagem,
    initials: SlotKey<String>,
    name: SlotKey<String>,
    time: SlotKey<String>,
    body: SlotKey<String>,
    mine: SlotKey<bool>,
    tint: SlotKey<Color>,
}

/// One chat row composition: avatar, name/time header, wrapped bubble.
fn message_avatar(initials: &str, name: &str, tint: Color) -> Avatar {
    Avatar::new()
        .with_diameter(34.0)
        .with_initials(initials)
        .with_background(tint)
        .with_foreground(Color::WHITE)
        .with_label(name)
}

fn message_recipe() -> MessageRecipe {
    let mut slots = Slots::new();
    let initials = slots.add("initials", String::from("??"));
    let name = slots.add("name", String::from("Someone"));
    let time = slots.add("time", String::from("12:00"));
    let body = slots.add("body", String::new());
    let mine = slots.add("mine", false);
    let tint = slots.add("tint", Color::rgba8(90, 105, 240, 255));
    let stratagem = Stratagem::new("studio-message", slots, {
        let initials = initials.clone();
        let name = name.clone();
        let time = time.clone();
        let body = body.clone();
        let mine = mine.clone();
        let tint = tint.clone();
        move |context| {
            let initials = context.slot(&initials)?;
            let name = context.slot(&name)?;
            let time = context.slot(&time)?;
            let body = context.slot(&body)?;
            let mine = context.slot(&mine)?;
            let tint = context.slot(&tint)?;

            let justify = if mine {
                JustifyContent::End
            } else {
                JustifyContent::Start
            };
            let row = context.append(
                Row::new()
                    .with_gap(10.0)
                    .with_align(AlignItems::Start)
                    .with_justify(justify),
            )?;
            if !mine {
                context.append_to(row, message_avatar(&initials, &name, tint))?;
            }
            let column = context.append_to(row, Column::new().with_gap(4.0))?;
            let header =
                context.append_to(column, Row::new().with_gap(8.0).with_justify(justify))?;
            context.append_to(header, Label::new(name.clone(), 0.92, Tone::Primary).bold())?;
            context.append_to(header, Label::new(time, 0.78, Tone::Muted))?;
            let bubble = context.append_to(column, Bubble::new(mine))?;
            // Bubble already insets its child by PADDING; cap the text width.
            let cap = context.append_to(bubble, CapWidth::new(560.0))?;
            context.append_to(cap, Label::new(body, 1.0, Tone::Primary))?;
            if mine {
                context.append_to(row, message_avatar(&initials, &name, tint))?;
            }
            Ok(row)
        }
    });
    MessageRecipe {
        stratagem,
        initials,
        name,
        time,
        body,
        mine,
        tint,
    }
}

// ---------------------------------------------------------------------------
// Application model
// ---------------------------------------------------------------------------

struct ChatMessage {
    initials: &'static str,
    name: &'static str,
    body: String,
    mine: bool,
    tint: Color,
}

const fn tint(red: u8, green: u8, blue: u8) -> Color {
    Color::rgba(
        red as f32 / 255.0,
        green as f32 / 255.0,
        blue as f32 / 255.0,
        1.0,
    )
}

const MIRA_TINT: Color = tint(236, 72, 153);
const JONAS_TINT: Color = tint(245, 158, 11);
const ADA_TINT: Color = tint(46, 220, 179);
const YOU_TINT: Color = tint(90, 105, 240);

fn initial_messages() -> Vec<ChatMessage> {
    vec![
        ChatMessage {
            initials: "MK",
            name: "Mira Kade",
            body: "Morning! The 0.9 frame-time graph looks flat finally — 6.4 ms p95 on the wgpu backend.".into(),
            mine: false,
            tint: MIRA_TINT,
        },
        ChatMessage {
            initials: "JO",
            name: "Jonas Ohm",
            body: "Nice. I pushed the glyph-cache budget change, review.diff has the whole story.".into(),
            mine: false,
            tint: JONAS_TINT,
        },
        ChatMessage {
            initials: "YO",
            name: "You",
            body: "Reading it now. The eviction curve looks much calmer.".into(),
            mine: true,
            tint: YOU_TINT,
        },
        ChatMessage {
            initials: "AL",
            name: "Ada Lind",
            body: "Reminder: freeze on Friday. Anything that still needs a landing, put it in the Code page console run so we see the warnings together.".into(),
            mine: false,
            tint: ADA_TINT,
        },
        ChatMessage {
            initials: "MK",
            name: "Mira Kade",
            body: "Also try Ctrl+K — the palette jumps between pages and runs the check without touching the mouse.".into(),
            mine: false,
            tint: MIRA_TINT,
        },
    ]
}

const BOT_REPLIES: [&str; 4] = [
    "Got it — picking that up right after the standup.",
    "Agreed. I'll fold it into the 0.9 branch and rerun the check.",
    "Good catch. The console on the Code page should show the same warning.",
    "Sounds right. Ping me if the diff looks off after the rebase.",
];

/// Values delivered from worker threads to the UI thread.
enum WorkerMessage {
    Reply(String),
    Log(LogLevel, String, String),
    BuildDone,
}

struct ChatState {
    column: WidgetId,
    scroll: Property<f32>,
    composer: Property<String>,
    composer_id: WidgetId,
    typing: Option<WidgetId>,
    pending: Cell<bool>,
    clock: Cell<u32>,
    reply_index: Cell<usize>,
}

struct CodeState {
    tab_host: WidgetId,
    tab_bar: WidgetId,
    log: LogViewHandle,
    path: Property<String>,
    /// Live document per tab; the editor binds two-way into these.
    sources: Vec<Property<String>>,
    editing: Cell<bool>,
    current_tab: Cell<usize>,
    edit_button: WidgetId,
    edit_label: Property<String>,
    edit_id: Option<WidgetId>,
    edit_binding: Option<Binding>,
}

struct StudioApp {
    runtime: UiRuntime,
    size: Size,
    chrome: WindowChromeState,
    appearance: Rc<Appearance>,
    page: Property<usize>,
    page_title: Property<String>,
    page_subtitle: Property<String>,
    theme_dirty: Rc<Cell<bool>>,
    sidebar_id: WidgetId,
    swatches: Vec<WidgetId>,
    chat: ChatState,
    code: CodeState,
    build_busy: Cell<bool>,
    build_status: Property<String>,
    build_sender: Rc<RefCell<Option<UiSender<WorkerMessage>>>>,
    pool: TaskPool,
    dispatcher: Option<UiDispatcher<WorkerMessage>>,
    palette: ModalHandle,
    palette_id: WidgetId,
    toasts: ToastHandle,
    toast_queue: Rc<RefCell<Vec<(String, ToastTone)>>>,
    page_request: Rc<Cell<Option<usize>>>,
    tab_request: Rc<Cell<Option<usize>>>,
    palette_request: Rc<Cell<bool>>,
    palette_action: Rc<Cell<Option<usize>>>,
    send_request: Rc<Cell<bool>>,
    build_request: Rc<Cell<bool>>,
    edit_request: Rc<Cell<bool>>,
    focused: Option<WidgetId>,
    messages: Rc<RefCell<Vec<ChatMessage>>>,
    message_recipe: MessageRecipe,
    _subscriptions: Vec<Subscription>,
    _bindings: Vec<Binding>,
}

impl StudioApp {
    #[allow(clippy::too_many_lines)]
    fn new() -> Self {
        let size = valid_size(WINDOW_WIDTH, WINDOW_HEIGHT);
        let appearance = Rc::new(Appearance {
            dark: Property::new(true),
            hue: Property::new(ACCENT_HUES[0]),
        });
        let page = Property::new(0usize);
        let page_title = Property::new(String::from("Overview"));
        let page_subtitle = Property::new(String::from(
            "Frame health, release readiness, and the team at a glance",
        ));
        let theme_label = Property::new(String::from("Light mode"));
        let theme_dirty = Rc::new(Cell::new(false));
        let toast_queue = Rc::new(RefCell::new(Vec::new()));
        let page_request = Rc::new(Cell::new(None));
        let tab_request = Rc::new(Cell::new(None));
        let palette_request = Rc::new(Cell::new(false));
        let palette_action = Rc::new(Cell::new(None));
        let send_request = Rc::new(Cell::new(false));
        let build_request = Rc::new(Cell::new(false));
        let edit_request = Rc::new(Cell::new(false));
        let build_status = Property::new(String::from("build passing · 0 errors"));
        let build_sender = Rc::new(RefCell::new(None));
        let messages = Rc::new(RefCell::new(initial_messages()));

        let palette = palette_for(true, ACCENT_HUES[0]);
        let mut environment = UiEnvironment::from_dss(
            StudioTheme {
                appearance: Rc::clone(&appearance),
            },
            &studio_dss(palette),
        )
        .expect("studio DSS is valid");
        environment.use_system_fallback_fonts();

        let chrome = WindowChromeState::new();
        let frame = WindowFrame::new()
            .with_title_bar_height(TITLE_BAR_HEIGHT)
            .with_resize_border(7.0);
        let mut runtime = UiRuntime::with_environment(frame, environment);
        let root = runtime.root();
        let title_bar = drawen::widgets::TitleBar::new("Drawen Studio")
            .with_icon("◆")
            .with_subtitle("  team workspace · messages, code, insight")
            .with_controls([
                WindowControl::Minimize,
                WindowControl::Maximize,
                WindowControl::ToggleFullscreen,
                WindowControl::Close,
            ])
            .with_state(chrome.clone())
            .with_style({
                let mut style = drawen::widgets::TitleBarStyle::default();
                style.height = TITLE_BAR_HEIGHT;
                style
            });
        runtime.append_child(root, title_bar).expect("frame exists");

        let mut subscriptions = Vec::new();
        let mut bindings = Vec::new();

        // Shell: fixed sidebar column + flexible main column.
        let shell = runtime
            .append_child(root, Row::new().with_align(AlignItems::Stretch))
            .expect("frame exists");
        let sidebar_box = runtime
            .append_child(shell, SizedBox::new(Some(SIDEBAR_WIDTH), None))
            .expect("shell exists");
        let sidebar_column = runtime
            .append_child(
                sidebar_box,
                Padding::new(Insets::new(14.0, 14.0, 14.0, 14.0)),
            )
            .expect("sidebar box exists");
        let sidebar_column = runtime
            .append_child(sidebar_column, Column::new().with_gap(12.0))
            .expect("padding exists");

        // Brand row.
        let brand = runtime
            .append_child(
                sidebar_column,
                Row::new().with_gap(10.0).with_align(AlignItems::Center),
            )
            .expect("sidebar column exists");
        runtime
            .append_child(
                brand,
                Avatar::new()
                    .with_diameter(34.0)
                    .with_initials("D")
                    .with_background(YOU_TINT)
                    .with_foreground(Color::WHITE)
                    .with_label("Drawen Studio"),
            )
            .expect("brand row exists");
        let brand_text = runtime
            .append_child(brand, Column::new().with_gap(2.0))
            .expect("brand row exists");
        runtime
            .append_child(
                brand_text,
                Label::new("Drawen Studio", 1.05, Tone::Primary).bold(),
            )
            .expect("brand text exists");
        runtime
            .append_child(
                brand_text,
                Label::new("v0.6 · workspace", 0.78, Tone::Muted),
            )
            .expect("brand text exists");
        runtime
            .append_child(brand, Spacer::expanded())
            .expect("brand row exists");
        let version = runtime
            .append_child(brand, Badge::new().with_tone(BadgeTone::Accent))
            .expect("brand row exists");
        runtime
            .append_child(version, Label::new("0.6", 0.75, Tone::OnAccent))
            .expect("badge exists");
        runtime
            .append_child(sidebar_column, Divider::new())
            .expect("sidebar column exists");

        // Navigation.
        let sidebar = Sidebar::new().with_items(vec![
            NavigationItem::section("Workspace"),
            NavigationItem::new("overview", "Overview").with_glyph("◆"),
            NavigationItem::new("messages", "Messages").with_glyph("●"),
            NavigationItem::new("code", "Code").with_glyph("▲"),
            NavigationItem::new("components", "Components").with_glyph("■"),
        ]);
        let mut sidebar = sidebar;
        sidebar.set_selected(Some("overview"));
        subscriptions.push(sidebar.changed().subscribe({
            let page_request = Rc::clone(&page_request);
            move |id| {
                let index = match id.as_deref() {
                    Some("messages") => 1,
                    Some("code") => 2,
                    Some("components") => 3,
                    _ => 0,
                };
                page_request.set(Some(index));
            }
        }));
        let sidebar_fill = runtime
            .append_child(sidebar_column, Flexible::expanded())
            .expect("sidebar column exists");
        let sidebar_id = runtime
            .append_child(sidebar_fill, sidebar)
            .expect("flexible exists");
        runtime
            .append_child(sidebar_column, Divider::new())
            .expect("sidebar column exists");

        // Theme block: accent swatches + dark switch.
        let theme_block = runtime
            .append_child(sidebar_column, Column::new().with_gap(8.0))
            .expect("sidebar column exists");
        runtime
            .append_child(theme_block, Label::new("Theme", 0.75, Tone::Muted).bold())
            .expect("theme block exists");
        let swatch_row = runtime
            .append_child(theme_block, Row::new().with_gap(8.0))
            .expect("theme block exists");
        let mut swatches = Vec::new();
        for (index, hue) in ACCENT_HUES.into_iter().enumerate() {
            let swatch = runtime
                .append_child(
                    swatch_row,
                    Styled::new(Button::new())
                        .with_class("swatch")
                        .with_class(format!("swatch-{index}")),
                )
                .expect("swatch row exists");
            subscriptions.push(
                runtime
                    .widget_as::<Button>(swatch)
                    .expect("swatch is a button")
                    .activated()
                    .subscribe({
                        let appearance = Rc::clone(&appearance);
                        let theme_dirty = Rc::clone(&theme_dirty);
                        move |()| {
                            appearance.hue.set(hue);
                            theme_dirty.set(true);
                        }
                    }),
            );
            swatches.push(swatch);
        }
        let dark_row = runtime
            .append_child(theme_block, Row::new().with_align(AlignItems::Center))
            .expect("theme block exists");
        runtime
            .append_child(dark_row, Label::new("Dark mode", 0.9, Tone::Primary))
            .expect("dark row exists");
        runtime
            .append_child(dark_row, Spacer::expanded())
            .expect("dark row exists");
        let dark_switch = Switch::new();
        bindings.push(runtime.bind(&dark_switch.checked(), &appearance.dark));
        subscriptions.push(dark_switch.toggled().subscribe({
            let dark = appearance.dark.clone();
            move |checked| {
                dark.set(*checked);
            }
        }));
        runtime
            .append_child(dark_row, dark_switch)
            .expect("dark row exists");
        runtime
            .append_child(
                theme_block,
                Label::new("Ctrl K · command palette", 0.75, Tone::Muted),
            )
            .expect("theme block exists");

        // Main column: header, page wizard, status bar.
        let main_fill = runtime
            .append_child(shell, Flexible::expanded())
            .expect("shell exists");
        let main = runtime
            .append_child(main_fill, Column::new())
            .expect("flexible exists");
        let header_padding = runtime
            .append_child(main, Padding::new(Insets::new(16.0, 24.0, 12.0, 24.0)))
            .expect("main column exists");
        let header = runtime
            .append_child(
                header_padding,
                Row::new().with_gap(12.0).with_align(AlignItems::Center),
            )
            .expect("header padding exists");
        let header_text = runtime
            .append_child(header, Column::new().with_gap(2.0))
            .expect("header exists");
        let title_label = Label::bound(page_title.clone(), 1.3, Tone::Primary).bold();
        runtime
            .append_child(header_text, title_label)
            .expect("header text exists");
        let subtitle_label = Label::bound(page_subtitle.clone(), 0.85, Tone::Muted);
        runtime
            .append_child(header_text, subtitle_label)
            .expect("header text exists");
        runtime
            .append_child(header, Spacer::expanded())
            .expect("header exists");

        let search = runtime
            .append_child(header, Styled::new(Button::new()).with_class("search"))
            .expect("header exists");
        let search_row = runtime
            .append_child(search, Row::new().with_gap(14.0))
            .expect("search button exists");
        runtime
            .append_child(
                search_row,
                Label::new("Search or command…", 0.9, Tone::Muted),
            )
            .expect("search row exists");
        runtime
            .append_child(search_row, Label::new("Ctrl K", 0.75, Tone::Muted))
            .expect("search row exists");
        subscriptions.push(
            runtime
                .widget_as::<Button>(search)
                .expect("search is a button")
                .activated()
                .subscribe({
                    let palette_request = Rc::clone(&palette_request);
                    move |()| palette_request.set(true)
                }),
        );

        let theme_button = runtime
            .append_child(header, Styled::new(Button::new()).with_class("outline"))
            .expect("header exists");
        runtime
            .append_child(
                theme_button,
                Label::bound(theme_label.clone(), 0.9, Tone::Primary),
            )
            .expect("theme button exists");
        subscriptions.push(
            runtime
                .widget_as::<Button>(theme_button)
                .expect("theme button is a button")
                .activated()
                .subscribe({
                    let dark = appearance.dark.clone();
                    move |()| {
                        dark.set(!dark.get());
                    }
                }),
        );

        let new_button = runtime
            .append_child(header, Styled::new(Button::new()).with_class("primary"))
            .expect("header exists");
        runtime
            .append_child(new_button, Label::new("+ New", 0.9, Tone::OnAccent).bold())
            .expect("new button exists");
        subscriptions.push(
            runtime
                .widget_as::<Button>(new_button)
                .expect("new button is a button")
                .activated()
                .subscribe({
                    let toast_queue = Rc::clone(&toast_queue);
                    move |()| {
                        toast_queue.borrow_mut().push((
                            "Draft created — say hi in Messages.".into(),
                            ToastTone::Info,
                        ));
                    }
                }),
        );
        runtime
            .append_child(main, Divider::new())
            .expect("main column exists");

        // Pages: the wizard lays out exactly one page child at a time.
        let wizard_fill = runtime
            .append_child(main, Flexible::expanded())
            .expect("main column exists");
        let wizard = Wizard::new();
        bindings.push(runtime.bind_layout(&wizard.current(), &page));
        let wizard = runtime
            .append_child(wizard_fill, wizard)
            .expect("flexible exists");

        let panel = panel_recipe();
        let message_recipe = message_recipe();

        // Pages mount in index order: the wizard shows child `page`.
        append_overview_page(&mut runtime, wizard, &panel);
        let chat = append_messages_page(
            &mut runtime,
            &mut subscriptions,
            wizard,
            &message_recipe,
            &messages,
            &send_request,
        );
        let code = append_code_page(
            &mut runtime,
            &mut subscriptions,
            &mut bindings,
            wizard,
            &tab_request,
            &build_request,
            &edit_request,
        );
        append_components_page(
            &mut runtime,
            &mut subscriptions,
            &mut bindings,
            wizard,
            &panel,
            &toast_queue,
        );

        // Status bar.
        let status = runtime
            .append_child(
                main,
                drawen::widgets::StatusBar::new().with_padding(Insets::new(5.0, 24.0, 5.0, 24.0)),
            )
            .expect("main column exists");
        let left = runtime
            .append_child(status, Row::new().with_gap(16.0))
            .expect("status bar exists");
        runtime
            .append_child(left, Label::new("main", 0.82, Tone::Muted))
            .expect("left group exists");
        runtime
            .append_child(left, Label::new("0 errors · 0 warnings", 0.82, Tone::Muted))
            .expect("left group exists");
        runtime
            .append_child(left, Label::bound(build_status.clone(), 0.82, Tone::Accent))
            .expect("left group exists");
        let right = runtime
            .append_child(status, Row::new().with_gap(16.0))
            .expect("status bar exists");
        runtime
            .append_child(right, Label::new("UTF-8", 0.82, Tone::Muted))
            .expect("right group exists");
        runtime
            .append_child(right, Label::new("Rust", 0.82, Tone::Muted))
            .expect("right group exists");
        runtime
            .append_child(right, Label::new("3 online", 0.82, Tone::Muted))
            .expect("right group exists");

        // Overlays: toast host and the command palette modal.
        let host = ToastHost::new();
        let toasts = host.handle();
        runtime.append_child(root, host).expect("frame exists");
        let modal = Modal::new();
        let palette = modal.handle();
        let modal = runtime.append_child(root, modal).expect("frame exists");
        let palette_widget = CommandPalette::new([
            PaletteCommand::new("Go to Overview").with_hint("1"),
            PaletteCommand::new("Go to Messages").with_hint("2"),
            PaletteCommand::new("Go to Code").with_hint("3"),
            PaletteCommand::new("Go to Components").with_hint("4"),
            PaletteCommand::new("Toggle dark mode"),
            PaletteCommand::new("Run cargo check"),
            PaletteCommand::new("Show a success toast"),
            PaletteCommand::new("New draft"),
        ])
        .with_placeholder("Type a command…");
        subscriptions.push(palette_widget.executed().subscribe({
            let palette_action = Rc::clone(&palette_action);
            move |index| palette_action.set(Some(*index))
        }));
        let palette_id = runtime
            .append_child(modal, palette_widget)
            .expect("modal exists");

        // Appearance watchers: regenerate the DSS sheet on any change.
        subscriptions.push(appearance.dark.subscribe({
            let theme_label = theme_label.clone();
            let theme_dirty = Rc::clone(&theme_dirty);
            move |dark| {
                theme_label.set(if *dark { "Light mode" } else { "Dark mode" }.to_owned());
                theme_dirty.set(true);
            }
        }));
        subscriptions.push(appearance.hue.subscribe({
            let theme_dirty = Rc::clone(&theme_dirty);
            move |_| theme_dirty.set(true)
        }));

        let mut app = Self {
            runtime,
            size,
            chrome,
            appearance,
            page,
            page_title,
            page_subtitle,
            theme_dirty,
            sidebar_id,
            swatches,
            chat,
            code,
            build_busy: Cell::new(false),
            build_status,
            build_sender,
            pool: TaskPool::new(2).expect("worker threads start"),
            dispatcher: None,
            palette,
            palette_id,
            toasts,
            toast_queue,
            page_request,
            tab_request,
            palette_request,
            palette_action,
            send_request,
            build_request,
            edit_request,
            focused: None,
            messages,
            message_recipe,
            _subscriptions: subscriptions,
            _bindings: bindings,
        };
        app.mark_active_swatch(0);
        app.mount_code_tab(0);
        app.layout(size);
        app
    }

    fn layout(&mut self, size: Size) {
        self.size = size;
        if let Ok(constraints) = Constraints::tight(size) {
            let _ = self.runtime.layout(constraints);
        }
    }

    fn mark_active_swatch(&mut self, active: usize) {
        for (index, id) in self.swatches.iter().enumerate() {
            let _ = self
                .runtime
                .set_state(*id, PseudoClass::custom("active"), index == active);
        }
    }

    fn apply_theme(&mut self) {
        let palette = palette_for(self.appearance.dark.get(), self.appearance.hue.get());
        let sheet =
            drawen::dss::StyleSheet::parse(&studio_dss(palette)).expect("studio DSS is valid");
        self.runtime.environment_mut().set_stylesheet(Some(sheet));
        self.runtime.invalidate_layout();
    }

    fn show_page(&mut self, index: usize) {
        let index = index.min(PAGE_COUNT - 1);
        self.page.set(index);
        let (id, title, subtitle) = match index {
            1 => (
                "messages",
                "Messages",
                "# general · release 0.9 coordination",
            ),
            2 => (
                "code",
                "Code",
                "Sources, review diff, and the build console",
            ),
            3 => (
                "components",
                "Components",
                "The same widgets the workspace is built from",
            ),
            _ => (
                "overview",
                "Overview",
                "Frame health, release readiness, and the team at a glance",
            ),
        };
        if let Some(sidebar) = self.runtime.widget_mut_as::<Sidebar>(self.sidebar_id) {
            sidebar.set_selected(Some(id));
        }
        self.page_title.set(title.to_owned());
        self.page_subtitle.set(subtitle.to_owned());
    }

    fn open_palette(&mut self) {
        self.palette.open();
        self.runtime.invalidate_layout();
        self.layout(self.size);
        let _ = self.runtime.focus_widget(self.palette_id);
    }

    fn scroll_chat_to_bottom(&mut self) {
        self.chat.scroll.set(1_000_000.0);
        self.runtime.invalidate_layout();
    }

    fn append_message(&mut self, message: &ChatMessage) {
        let time = format!("12:{:02}", 10 + self.chat.clock.get());
        self.chat.clock.set(self.chat.clock.get() + 1);
        let gem = self
            .message_recipe
            .stratagem
            .gem()
            .fork(&self.message_recipe.initials, message.initials.to_owned())
            .fork(&self.message_recipe.name, message.name.to_owned())
            .fork(&self.message_recipe.time, time)
            .fork(&self.message_recipe.body, message.body.clone())
            .fork(&self.message_recipe.mine, message.mine)
            .fork(&self.message_recipe.tint, message.tint);
        let _ = self.runtime.place(self.chat.column, gem);
        self.messages.borrow_mut().push(ChatMessage {
            initials: message.initials,
            name: message.name,
            body: message.body.clone(),
            mine: message.mine,
            tint: message.tint,
        });
        self.scroll_chat_to_bottom();
    }

    fn send_message(&mut self) {
        let text = self.chat.composer.get().trim().to_owned();
        if text.is_empty() {
            return;
        }
        self.chat.composer.set(String::new());
        self.append_message(&ChatMessage {
            initials: "YO",
            name: "You",
            body: text,
            mine: true,
            tint: YOU_TINT,
        });
        if self.chat.pending.get() {
            return;
        }
        self.chat.pending.set(true);
        let typing = self
            .runtime
            .append_child(
                self.chat.column,
                Row::new().with_gap(8.0).with_align(AlignItems::Center),
            )
            .expect("chat column exists");
        let ring = self
            .runtime
            .append_child(typing, SizedBox::new(Some(16.0), Some(16.0)))
            .expect("typing row exists");
        self.runtime
            .append_child(ring, RadialProgress::new())
            .expect("sized box exists");
        self.runtime
            .append_child(typing, Label::new("Mira is typing…", 0.85, Tone::Muted))
            .expect("typing row exists");
        self.chat.typing = Some(typing);
        self.scroll_chat_to_bottom();

        let reply = BOT_REPLIES[self.chat.reply_index.get() % BOT_REPLIES.len()].to_owned();
        self.chat.reply_index.set(self.chat.reply_index.get() + 1);
        if let Some(sender) = self.build_sender.borrow().clone() {
            let handle = self.pool.spawn(move || {
                // Stand-in for network latency; the worker owns plain data only.
                std::thread::sleep(Duration::from_millis(1_100));
                let _ = sender.send(WorkerMessage::Reply(reply));
            });
            drop(handle);
        } else {
            self.chat.pending.set(false);
        }
    }

    fn start_build(&mut self) {
        if self.build_busy.replace(true) {
            return;
        }
        self.build_status.set("building…".to_owned());
        let Some(sender) = self.build_sender.borrow().clone() else {
            self.build_busy.set(false);
            return;
        };
        let steps: Vec<(LogLevel, String)> = vec![
            (LogLevel::Info, "Compiling drawen-core v0.6.0".into()),
            (
                LogLevel::Debug,
                "glyph cache budget: 256 KiB per surface".into(),
            ),
            (LogLevel::Info, "Compiling drawen-render v0.6.0".into()),
            (
                LogLevel::Warn,
                "unused import: `TextSpan` in studio.rs".into(),
            ),
            (LogLevel::Info, "Compiling drawen-ui v0.6.0".into()),
            (LogLevel::Info, "Compiling drawen-widgets v0.6.0".into()),
            (LogLevel::Debug, "virtual list retention: 96 rows".into()),
            (LogLevel::Info, "Compiling drawen v0.6.0".into()),
            (LogLevel::Info, "Finished `dev` profile in 4.21s".into()),
        ];
        let handle = self.pool.spawn(move || {
            for (index, (level, text)) in steps.into_iter().enumerate() {
                std::thread::sleep(Duration::from_millis(160));
                let stamp = format!("12:04:{:02}", index * 2);
                let _ = sender.send(WorkerMessage::Log(level, text, stamp));
            }
            let _ = sender.send(WorkerMessage::BuildDone);
        });
        drop(handle);
    }

    fn mount_code_tab(&mut self, index: usize) {
        self.code.current_tab.set(index);
        self.code.edit_binding = None;
        self.code.edit_id = None;
        if let Some(children) = self.runtime.children(self.code.tab_host) {
            let children: Vec<WidgetId> = children.to_vec();
            for child in children {
                let _ = self.runtime.remove_subtree(child);
            }
        }
        let host = self.code.tab_host;
        let editing = self.code.editing.get() && index != 3;
        if editing {
            self.mount_editor(index);
        } else {
            match index {
                1 => {
                    let _ = self.runtime.append_child(
                        host,
                        CodeView::new(self.code.sources[1].get()).with_language(CodeLanguage::Rust),
                    );
                }
                2 => {
                    let _ = self
                        .runtime
                        .append_child(host, MarkdownView::new(self.code.sources[2].get()));
                }
                3 => {
                    let column = self
                        .runtime
                        .append_child(host, Column::new().with_gap(10.0))
                        .expect("tab host exists");
                    let stats = self
                        .runtime
                        .append_child(column, Row::new().with_gap(8.0))
                        .expect("column exists");
                    for (tone, text) in [
                        (BadgeTone::Success, "live diff"),
                        (BadgeTone::Neutral, "main.rs vs 0.8 baseline"),
                    ] {
                        let badge = self
                            .runtime
                            .append_child(stats, Badge::new().with_tone(tone))
                            .expect("stats row exists");
                        let label_tone = match tone {
                            BadgeTone::Neutral => Tone::Primary,
                            _ => Tone::Fixed(Color::WHITE),
                        };
                        self.runtime
                            .append_child(badge, Label::new(text, 0.78, label_tone))
                            .expect("badge exists");
                    }
                    // The diff tracks the edited main.rs document live.
                    let _ = self.runtime.append_child(
                        column,
                        DiffView::new(MAIN_RS_OLD, self.code.sources[0].get())
                            .with_mode(DiffMode::Unified),
                    );
                }
                _ => {
                    let _ = self.runtime.append_child(
                        host,
                        CodeView::new(self.code.sources[0].get()).with_language(CodeLanguage::Rust),
                    );
                }
            }
        }
        let path = match index {
            1 => "drawen › crates › drawen-ui › theme.rs",
            2 => "drawen › docs › README.md",
            3 => "drawen › review › main.rs.diff",
            _ => "drawen › crates › drawen › main.rs",
        };
        self.code.path.set(if editing {
            format!("{path} · editing")
        } else {
            path.to_owned()
        });
        if let Some(tabs) = self.runtime.widget_mut_as::<TabBar>(self.code.tab_bar) {
            tabs.set_selected(Some(index));
        }
        if let Some(button) = self.runtime.widget_mut_as::<Button>(self.code.edit_button) {
            button.set_enabled(index != 3);
        }
        self.runtime.invalidate_layout();
    }

    /// Plain-text monospace editor over the same document property the
    /// highlighted view reads, so edits survive tab switches.
    fn mount_editor(&mut self, index: usize) {
        let host = self.code.tab_host;
        let fill = self
            .runtime
            .append_child(host, Flexible::expanded())
            .expect("tab host exists");
        let wide = self
            .runtime
            .append_child(fill, FillWidth::new())
            .expect("flexible exists");
        let edit = Styled::new(TextEdit::with_text(self.code.sources[index].get()))
            .with_class("code-edit");
        let id = self.runtime.append_child(wide, edit).expect("fill exists");
        let text = self
            .runtime
            .widget_as::<TextEdit>(id)
            .expect("editor is a text edit")
            .text();
        self.code.edit_binding = Some(
            self.runtime
                .bind_two_way_layout(&text, &self.code.sources[index]),
        );
        self.code.edit_id = Some(id);
        let _ = self.runtime.focus_widget(id);
    }

    fn toggle_editing(&mut self) {
        let tab = self.code.current_tab.get();
        if tab == 3 {
            self.toast_queue.borrow_mut().push((
                "The diff is read-only — edit main.rs instead.".into(),
                ToastTone::Info,
            ));
            return;
        }
        let next = !self.code.editing.get();
        self.code.editing.set(next);
        self.code
            .edit_label
            .set(if next { "Done" } else { "Edit" }.to_owned());
        self.mount_code_tab(tab);
        if !next {
            self.toast_queue.borrow_mut().push((
                "Saved — highlighting and the live diff refreshed.".into(),
                ToastTone::Success,
            ));
        }
    }

    fn drain_workers(&mut self) -> bool {
        let Some(dispatcher) = &self.dispatcher else {
            return false;
        };
        let messages = dispatcher.drain();
        if messages.is_empty() {
            return false;
        }
        for message in messages {
            match message {
                WorkerMessage::Reply(body) => {
                    self.chat.pending.set(false);
                    if let Some(typing) = self.chat.typing.take() {
                        let _ = self.runtime.remove_subtree(typing);
                    }
                    self.append_message(&ChatMessage {
                        initials: "MK",
                        name: "Mira Kade",
                        body,
                        mine: false,
                        tint: MIRA_TINT,
                    });
                    if self.page.get() != 1 {
                        self.toast_queue
                            .borrow_mut()
                            .push(("Mira replied in #general".into(), ToastTone::Info));
                    }
                }
                WorkerMessage::Log(level, text, stamp) => {
                    self.code
                        .log
                        .push(LogEntry::new(level, text).with_timestamp(stamp));
                }
                WorkerMessage::BuildDone => {
                    self.build_busy.set(false);
                    self.build_status.set("build passing · 0 errors".to_owned());
                    self.toast_queue.borrow_mut().push((
                        "cargo check finished · 1 warning".into(),
                        ToastTone::Success,
                    ));
                }
            }
        }
        self.runtime.invalidate_layout();
        true
    }

    fn drain_toasts(&mut self) {
        let queued: Vec<(String, ToastTone)> = self.toast_queue.borrow_mut().drain(..).collect();
        if queued.is_empty() {
            return;
        }
        for (message, tone) in queued {
            let _ = self.toasts.show(Toast::new(message).with_tone(tone));
        }
        self.runtime.invalidate_paint();
    }

    fn process_requests(&mut self) {
        if let Some(index) = self.page_request.replace(None) {
            self.show_page(index);
        }
        if let Some(index) = self.tab_request.replace(None) {
            self.mount_code_tab(index);
        }
        if self.palette_request.replace(false) {
            self.open_palette();
        }
        if let Some(action) = self.palette_action.replace(None) {
            match action {
                0..=3 => self.show_page(action),
                4 => {
                    self.appearance.dark.set(!self.appearance.dark.get());
                }
                5 => self.build_request.set(true),
                6 => self
                    .toast_queue
                    .borrow_mut()
                    .push(("Saved — everything is green.".into(), ToastTone::Success)),
                _ => self.toast_queue.borrow_mut().push((
                    "Draft created — say hi in Messages.".into(),
                    ToastTone::Info,
                )),
            }
        }
        if self.send_request.replace(false) {
            self.send_message();
        }
        if self.build_request.replace(false) {
            self.start_build();
        }
        if self.edit_request.replace(false) {
            self.toggle_editing();
        }
        if self.theme_dirty.replace(false) {
            let hue = self.appearance.hue.get();
            let active = ACCENT_HUES
                .iter()
                .position(|candidate| (*candidate - hue).abs() < f32::EPSILON)
                .unwrap_or(0);
            self.mark_active_swatch(active);
            self.apply_theme();
        }
    }
}

impl WindowApplication for StudioApp {
    fn window_options(&self) -> WindowOptions {
        WindowOptions::new("Drawen Studio", self.size)
            .with_decorations(false)
            .with_resizable(true)
            .with_min_size(valid_size(1_024.0, 640.0))
    }

    fn attach_clipboard(&mut self, clipboard: Box<dyn drawen::platform::Clipboard>) {
        self.runtime.set_clipboard(clipboard);
    }

    fn attach_waker(&mut self, waker: WindowWaker) {
        let (dispatcher, sender) = UiDispatcher::new(move || waker.wake());
        *self.build_sender.borrow_mut() = Some(sender);
        self.dispatcher = Some(dispatcher);
    }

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
                if let InputEvent::FocusChanged(change) = &event {
                    self.focused = change.focused;
                }
                // Global chords are application intent, not widget input.
                if let InputEvent::KeyDown(key) = &event {
                    let chord = key.modifiers.contains(Modifiers::CONTROL)
                        || key.modifiers.contains(Modifiers::META);
                    if chord && matches!(&key.key, Key::Character(c) if c.eq_ignore_ascii_case("k"))
                    {
                        self.palette_request.set(true);
                        self.process_requests();
                        return WindowAction::RequestRedraw;
                    }
                    if key.key == Key::Named(NamedKey::Enter)
                        && !key.modifiers.contains(Modifiers::SHIFT)
                        && self.page.get() == 1
                        && !self.palette.is_open()
                        && self.focused == Some(self.chat.composer_id)
                    {
                        self.send_request.set(true);
                    }
                }
                let _ = self.runtime.dispatch_event(&event);
                self.process_requests();
                self.drain_workers();
                self.drain_toasts();
                let mut action = WindowAction::None;
                for command in self.runtime.take_window_commands() {
                    action = action_for(command);
                }
                if action == WindowAction::None && self.runtime.take_redraw_request() {
                    WindowAction::RequestRedraw
                } else {
                    action
                }
            }
            WindowEvent::RedrawRequested => {
                self.drain_workers();
                self.drain_toasts();
                if self.runtime.take_redraw_request() {
                    WindowAction::RequestRedraw
                } else {
                    WindowAction::None
                }
            }
            WindowEvent::Visible(_) | WindowEvent::Minimized(_) | WindowEvent::Occluded(_) => {
                WindowAction::None
            }
            WindowEvent::Notification(_)
            | WindowEvent::Tray(_)
            | WindowEvent::ScaleFactorChanged(_)
            | WindowEvent::Moved(_)
            | WindowEvent::HoveredFile(_)
            | WindowEvent::DroppedFile(_)
            | WindowEvent::HoveredFileCancelled
            | _ => WindowAction::None,
        }
    }

    fn presentation_changed(&mut self, presentation: WindowPresentation) -> WindowAction {
        self.runtime.set_presented(presentation.is_presented());
        WindowAction::None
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

// ---------------------------------------------------------------------------
// Pages
// ---------------------------------------------------------------------------

fn append_messages_page(
    runtime: &mut UiRuntime,
    subscriptions: &mut Vec<Subscription>,
    wizard: WidgetId,
    recipe: &MessageRecipe,
    messages: &Rc<RefCell<Vec<ChatMessage>>>,
    send_request: &Rc<Cell<bool>>,
) -> ChatState {
    let page = runtime
        .append_child(wizard, Padding::new(Insets::new(16.0, 24.0, 16.0, 24.0)))
        .expect("wizard exists");
    let column = runtime
        .append_child(page, Column::new().with_gap(12.0))
        .expect("padding exists");
    let header = runtime
        .append_child(
            column,
            Row::new().with_gap(10.0).with_align(AlignItems::Center),
        )
        .expect("page column exists");
    runtime
        .append_child(header, Label::new("# general", 1.15, Tone::Primary).bold())
        .expect("header exists");
    let online = runtime
        .append_child(header, Badge::new().with_tone(BadgeTone::Accent))
        .expect("header exists");
    runtime
        .append_child(online, Label::new("3 online", 0.75, Tone::OnAccent))
        .expect("badge exists");
    runtime
        .append_child(
            header,
            Label::new("Release 0.9 coordination", 0.85, Tone::Muted),
        )
        .expect("header exists");

    let scroll_fill = runtime
        .append_child(column, Flexible::expanded())
        .expect("page column exists");
    let scroll = ScrollView::vertical();
    let scroll_offset = scroll.offset();
    let scroll = runtime
        .append_child(scroll_fill, scroll)
        .expect("flexible exists");
    let chat_column = runtime
        .append_child(scroll, Column::new().with_gap(14.0))
        .expect("scroll view exists");
    for (index, message) in messages.borrow().iter().enumerate() {
        let gem = recipe
            .stratagem
            .gem()
            .fork(&recipe.initials, message.initials.to_owned())
            .fork(&recipe.name, message.name.to_owned())
            .fork(&recipe.time, format!("12:{:02}", 10 + index))
            .fork(&recipe.body, message.body.clone())
            .fork(&recipe.mine, message.mine)
            .fork(&recipe.tint, message.tint);
        let _ = runtime.place(chat_column, gem);
    }

    let composer_row = runtime
        .append_child(
            column,
            Row::new().with_gap(10.0).with_align(AlignItems::Center),
        )
        .expect("page column exists");
    let field_fill = runtime
        .append_child(composer_row, Flexible::expanded())
        .expect("composer row exists");
    let field = TextField::new();
    let composer = field.text();
    let composer_id = runtime
        .append_child(field_fill, field)
        .expect("flexible exists");
    let send = runtime
        .append_child(
            composer_row,
            Styled::new(Button::new()).with_class("primary"),
        )
        .expect("composer row exists");
    runtime
        .append_child(send, Label::new("Send", 0.9, Tone::OnAccent).bold())
        .expect("send button exists");
    subscriptions.push(
        runtime
            .widget_as::<Button>(send)
            .expect("send is a button")
            .activated()
            .subscribe({
                let send_request = Rc::clone(send_request);
                move |()| send_request.set(true)
            }),
    );

    ChatState {
        column: chat_column,
        scroll: scroll_offset,
        composer,
        composer_id,
        typing: None,
        pending: Cell::new(false),
        clock: Cell::new(u32::try_from(messages.borrow().len()).expect("message count fits u32")),
        reply_index: Cell::new(0),
    }
}

#[allow(clippy::too_many_lines)]
fn append_code_page(
    runtime: &mut UiRuntime,
    subscriptions: &mut Vec<Subscription>,
    bindings: &mut Vec<Binding>,
    wizard: WidgetId,
    tab_request: &Rc<Cell<Option<usize>>>,
    build_request: &Rc<Cell<bool>>,
    edit_request: &Rc<Cell<bool>>,
) -> CodeState {
    let page = runtime
        .append_child(wizard, Padding::new(Insets::new(16.0, 24.0, 16.0, 24.0)))
        .expect("wizard exists");
    let row = runtime
        .append_child(
            page,
            Row::new().with_gap(16.0).with_align(AlignItems::Stretch),
        )
        .expect("padding exists");

    // Explorer.
    let explorer_box = runtime
        .append_child(row, SizedBox::new(Some(210.0), None))
        .expect("code row exists");
    let explorer = runtime
        .append_child(explorer_box, Column::new().with_gap(8.0))
        .expect("explorer box exists");
    runtime
        .append_child(explorer, Label::new("Explorer", 0.75, Tone::Muted).bold())
        .expect("explorer exists");
    let tree_fill = runtime
        .append_child(explorer, Flexible::expanded())
        .expect("explorer exists");
    let tree = TreeView::new().with_roots(vec![
        TreeNode::new("src", "src")
            .child(TreeNode::new("main", "main.rs"))
            .child(TreeNode::new("theme", "theme.rs")),
        TreeNode::new("docs", "docs").child(TreeNode::new("readme", "README.md")),
        TreeNode::new("diff", "review.diff"),
    ]);
    subscriptions.push(tree.activated().subscribe({
        let tab_request = Rc::clone(tab_request);
        move |id| {
            let index = match id.as_str() {
                "theme" => 1,
                "readme" => 2,
                "diff" => 3,
                _ => 0,
            };
            tab_request.set(Some(index));
        }
    }));
    let tree = runtime
        .append_child(tree_fill, tree)
        .expect("flexible exists");
    if let Some(tree) = runtime.widget_mut_as::<TreeView>(tree) {
        tree.expand("src");
        tree.expand("docs");
    }

    // Editor column.
    let editor_fill = runtime
        .append_child(row, Flexible::expanded())
        .expect("code row exists");
    let editor = runtime
        .append_child(editor_fill, Column::new().with_gap(10.0))
        .expect("flexible exists");
    let trail_row = runtime
        .append_child(
            editor,
            Row::new().with_gap(12.0).with_align(AlignItems::Center),
        )
        .expect("editor column exists");
    let path = Property::new(String::from("drawen › crates › drawen › main.rs"));
    let breadcrumbs = Breadcrumbs::new().with_items(vec![
        BreadcrumbItem::new("root", "drawen"),
        BreadcrumbItem::new("crates", "crates"),
        BreadcrumbItem::new("file", "main.rs"),
    ]);
    runtime
        .append_child(trail_row, breadcrumbs)
        .expect("trail row exists");
    runtime
        .append_child(trail_row, Label::bound(path.clone(), 0.82, Tone::Muted))
        .expect("trail row exists");
    runtime
        .append_child(trail_row, Spacer::expanded())
        .expect("trail row exists");
    let run = runtime
        .append_child(trail_row, Styled::new(Button::new()).with_class("primary"))
        .expect("trail row exists");
    runtime
        .append_child(
            run,
            Label::new("Run cargo check", 0.9, Tone::OnAccent).bold(),
        )
        .expect("run button exists");
    subscriptions.push(
        runtime
            .widget_as::<Button>(run)
            .expect("run is a button")
            .activated()
            .subscribe({
                let build_request = Rc::clone(build_request);
                move |()| build_request.set(true)
            }),
    );
    let edit_label = Property::new(String::from("Edit"));
    let edit_button = runtime
        .append_child(trail_row, Styled::new(Button::new()).with_class("outline"))
        .expect("trail row exists");
    runtime
        .append_child(
            edit_button,
            Label::bound(edit_label.clone(), 0.9, Tone::Primary),
        )
        .expect("edit button exists");
    subscriptions.push(
        runtime
            .widget_as::<Button>(edit_button)
            .expect("edit is a button")
            .activated()
            .subscribe({
                let edit_request = Rc::clone(edit_request);
                move |()| edit_request.set(true)
            }),
    );

    let tabs = TabBar::new(["main.rs", "theme.rs", "README.md", "review.diff"]);
    let mut tabs = tabs;
    tabs.set_selected(Some(0));
    subscriptions.push(tabs.changed().subscribe({
        let tab_request = Rc::clone(tab_request);
        move |index| tab_request.set(Some(*index))
    }));
    let tab_bar = runtime
        .append_child(editor, tabs)
        .expect("editor column exists");
    let tab_fill = runtime
        .append_child(editor, Flexible::expanded())
        .expect("editor column exists");
    let tab_host = runtime
        .append_child(tab_fill, Column::new())
        .expect("flexible exists");

    runtime
        .append_child(editor, Divider::new())
        .expect("editor column exists");
    let console_row = runtime
        .append_child(
            editor,
            Row::new().with_gap(12.0).with_align(AlignItems::Center),
        )
        .expect("editor column exists");
    runtime
        .append_child(console_row, Label::new("Console", 0.75, Tone::Muted).bold())
        .expect("console row exists");
    runtime
        .append_child(console_row, Spacer::expanded())
        .expect("console row exists");
    let filter = SegmentedControl::new(["All", "Info", "Warn", "Error"]).with_selected(0);
    let min_level = Property::new(LogLevel::Trace);
    subscriptions.push(filter.changed().subscribe({
        let min_level = min_level.clone();
        move |index| {
            min_level.set(match index {
                1 => LogLevel::Info,
                2 => LogLevel::Warn,
                3 => LogLevel::Error,
                _ => LogLevel::Trace,
            });
        }
    }));
    runtime
        .append_child(console_row, filter)
        .expect("console row exists");
    let console_box = runtime
        .append_child(editor, SizedBox::new(None, Some(160.0)))
        .expect("editor column exists");
    let log = LogView::new().with_capacity(2_000);
    let log_handle = log.handle();
    bindings.push(runtime.bind_layout(&log.min_level(), &min_level));
    let log = runtime
        .append_child(console_box, log)
        .expect("console box exists");
    let _ = log;
    for (level, text, stamp) in [
        (
            LogLevel::Info,
            "workspace ready · 4 pages mounted",
            "12:00:00",
        ),
        (LogLevel::Debug, "theme: dark · accent mint", "12:00:01"),
        (
            LogLevel::Info,
            "hint: press Ctrl+K for the command palette",
            "12:00:02",
        ),
    ] {
        log_handle.push(LogEntry::new(level, text).with_timestamp(stamp));
    }

    CodeState {
        tab_host,
        tab_bar,
        log: log_handle,
        path,
        sources: vec![
            Property::new(MAIN_RS.to_owned()),
            Property::new(THEME_RS.to_owned()),
            Property::new(README_MD.to_owned()),
            Property::new(String::new()),
        ],
        editing: Cell::new(false),
        current_tab: Cell::new(0),
        edit_button,
        edit_label,
        edit_id: None,
        edit_binding: None,
    }
}

#[allow(clippy::too_many_lines)]
fn append_overview_page(runtime: &mut UiRuntime, wizard: WidgetId, panel: &PanelRecipe) {
    let page = runtime
        .append_child(wizard, Padding::new(Insets::all(24.0)))
        .expect("wizard exists");
    let scroll = runtime
        .append_child(page, ScrollView::vertical())
        .expect("padding exists");
    let column = runtime
        .append_child(scroll, Column::new().with_gap(16.0))
        .expect("scroll view exists");

    // Team strip.
    let team = runtime
        .append_child(column, Card::new())
        .expect("overview column exists");
    let team_row = runtime
        .append_child(
            team,
            Row::new().with_gap(20.0).with_align(AlignItems::Center),
        )
        .expect("team card exists");
    for (initials, name, status, tint) in [
        ("MK", "Mira", AvatarStatus::Online, MIRA_TINT),
        ("JO", "Jonas", AvatarStatus::Away, JONAS_TINT),
        ("AL", "Ada", AvatarStatus::Online, ADA_TINT),
        ("YO", "You", AvatarStatus::Online, YOU_TINT),
    ] {
        let member = runtime
            .append_child(
                team_row,
                Column::new().with_gap(6.0).with_align(AlignItems::Center),
            )
            .expect("team row exists");
        runtime
            .append_child(
                member,
                Avatar::new()
                    .with_diameter(40.0)
                    .with_initials(initials)
                    .with_background(tint)
                    .with_foreground(Color::WHITE)
                    .with_status(status)
                    .with_label(name),
            )
            .expect("member column exists");
        runtime
            .append_child(member, Label::new(name, 0.8, Tone::Muted))
            .expect("member column exists");
    }
    runtime
        .append_child(team_row, Spacer::expanded())
        .expect("team row exists");
    let sprint = runtime
        .append_child(team_row, Column::new().with_gap(2.0))
        .expect("team row exists");
    runtime
        .append_child(
            sprint,
            Label::new("Sprint 42 · ends Friday", 0.95, Tone::Primary).bold(),
        )
        .expect("sprint column exists");
    runtime
        .append_child(sprint, Label::new("4 members · 3 online", 0.8, Tone::Muted))
        .expect("sprint column exists");

    let grid = runtime
        .append_child(column, Grid::new(2).with_spacing(16.0))
        .expect("overview column exists");

    // Frame time.
    let placed = runtime
        .place(
            grid,
            panel
                .stratagem
                .gem()
                .fork(&panel.title, String::from("Frame time"))
                .fork(&panel.subtitle, String::from("p95 over the last 24 hours")),
        )
        .expect("grid exists");
    let body = placed
        .output::<PanelOut>()
        .expect("panel exposes its body")
        .body;
    let headline = runtime
        .append_child(
            body,
            Row::new().with_gap(10.0).with_align(AlignItems::Center),
        )
        .expect("panel body exists");
    runtime
        .append_child(headline, Label::new("6.4 ms", 2.0, Tone::Primary).bold())
        .expect("headline exists");
    let delta = runtime
        .append_child(headline, Badge::new().with_tone(BadgeTone::Success))
        .expect("headline exists");
    runtime
        .append_child(delta, Label::new("−12%", 0.78, Tone::Fixed(Color::WHITE)))
        .expect("badge exists");
    let samples: Vec<f64> = (0..48)
        .map(|index| {
            let x = f64::from(index) / 8.0;
            6.4 + 0.9 * (-x * 0.35).exp() * (x * 1.7).sin()
        })
        .collect();
    runtime
        .append_child(
            body,
            Sparkline::new(samples)
                .with_area(true)
                .with_size(430.0, 72.0),
        )
        .expect("panel body exists");

    // Release readiness.
    let placed = runtime
        .place(
            grid,
            panel
                .stratagem
                .gem()
                .fork(&panel.title, String::from("Release readiness"))
                .fork(&panel.subtitle, String::from("0.9.0 · freeze on Friday")),
        )
        .expect("grid exists");
    let body = placed
        .output::<PanelOut>()
        .expect("panel exposes its body")
        .body;
    let readiness = runtime
        .append_child(
            body,
            Row::new().with_gap(18.0).with_align(AlignItems::Center),
        )
        .expect("panel body exists");
    let ring_box = runtime
        .append_child(readiness, SizedBox::new(Some(112.0), Some(112.0)))
        .expect("readiness row exists");
    runtime
        .append_child(ring_box, RadialProgress::with_value(0.86).with_label("86%"))
        .expect("ring box exists");
    let bars = runtime
        .append_child(readiness, Column::new().with_gap(8.0))
        .expect("readiness row exists");
    for (label, value) in [("Tests", 0.92), ("Docs", 0.71), ("Changelog", 0.48)] {
        let group = runtime
            .append_child(bars, Column::new().with_gap(4.0))
            .expect("bars column exists");
        runtime
            .append_child(group, Label::new(label, 0.82, Tone::Muted))
            .expect("group exists");
        runtime
            .append_child(group, ProgressBar::with_progress(value))
            .expect("group exists");
    }

    // Language mix.
    let placed = runtime
        .place(
            grid,
            panel
                .stratagem
                .gem()
                .fork(&panel.title, String::from("Language mix"))
                .fork(&panel.subtitle, String::from("lines of code by weight")),
        )
        .expect("grid exists");
    let body = placed
        .output::<PanelOut>()
        .expect("panel exposes its body")
        .body;
    let mix = runtime
        .append_child(
            body,
            Row::new().with_gap(18.0).with_align(AlignItems::Center),
        )
        .expect("panel body exists");
    let pie_box = runtime
        .append_child(mix, SizedBox::new(Some(140.0), Some(140.0)))
        .expect("mix row exists");
    runtime
        .append_child(
            pie_box,
            PieChart::donut(vec![
                Slice::new("Rust", 62.0),
                Slice::new("WGSL", 18.0),
                Slice::new("Python", 12.0),
                Slice::new("TOML", 8.0),
            ]),
        )
        .expect("pie box exists");
    runtime
        .append_child(
            mix,
            Legend::new(vec![
                LegendItem::new("Rust"),
                LegendItem::new("WGSL"),
                LegendItem::new("Python"),
                LegendItem::new("TOML"),
            ]),
        )
        .expect("mix row exists");

    // Commit activity.
    let placed = runtime
        .place(
            grid,
            panel
                .stratagem
                .gem()
                .fork(&panel.title, String::from("Commit activity"))
                .fork(&panel.subtitle, String::from("September – December 2026")),
        )
        .expect("grid exists");
    let body = placed
        .output::<PanelOut>()
        .expect("panel exposes its body")
        .body;
    let mut values = Vec::new();
    let mut seed = 0x5EED_u64;
    for (month, days) in [(9u8, 30u8), (10, 31), (11, 30), (12, 11)] {
        for day in 1..=days {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            #[allow(clippy::cast_precision_loss)]
            let roll = ((seed >> 40) as f64) / 16_777_216.0;
            let value = if roll < 0.22 { 0.0 } else { roll * 9.0 };
            values.push((
                drawen::widgets::Date::new(2026, month, day).expect("valid date"),
                value,
            ));
        }
    }
    runtime
        .append_child(
            body,
            CalendarHeatmap::with_values(
                drawen::widgets::Date::new(2026, 9, 1).expect("valid date"),
                drawen::widgets::Date::new(2026, 12, 11).expect("valid date"),
                values,
            ),
        )
        .expect("panel body exists");
}

#[allow(clippy::too_many_lines)]
fn append_components_page(
    runtime: &mut UiRuntime,
    subscriptions: &mut Vec<Subscription>,
    bindings: &mut Vec<Binding>,
    wizard: WidgetId,
    panel: &PanelRecipe,
    toast_queue: &Rc<RefCell<Vec<(String, ToastTone)>>>,
) {
    let page = runtime
        .append_child(wizard, Padding::new(Insets::all(24.0)))
        .expect("wizard exists");
    let scroll = runtime
        .append_child(page, ScrollView::vertical())
        .expect("padding exists");
    let grid = runtime
        .append_child(scroll, Grid::new(2).with_spacing(16.0))
        .expect("scroll view exists");

    // Buttons & counter.
    let placed = runtime
        .place(
            grid,
            panel
                .stratagem
                .gem()
                .fork(&panel.title, String::from("Buttons"))
                .fork(
                    &panel.subtitle,
                    String::from("DSS variants over one Button widget"),
                ),
        )
        .expect("grid exists");
    let body = placed
        .output::<PanelOut>()
        .expect("panel exposes its body")
        .body;
    let variants = runtime
        .append_child(body, Row::new().with_gap(8.0))
        .expect("panel body exists");
    for (class, label, tone) in [
        ("primary", "Primary", Tone::OnAccent),
        ("", "Secondary", Tone::Primary),
        ("outline", "Outline", Tone::Primary),
        ("ghost", "Ghost", Tone::Primary),
        ("danger", "Destructive", Tone::Fixed(Color::WHITE)),
    ] {
        let button = if class.is_empty() {
            runtime.append_child(variants, Button::new())
        } else {
            runtime.append_child(variants, Styled::new(Button::new()).with_class(class))
        }
        .expect("variants row exists");
        runtime
            .append_child(button, Label::new(label, 0.9, tone))
            .expect("button exists");
    }
    let counter_row = runtime
        .append_child(
            body,
            Row::new().with_gap(10.0).with_align(AlignItems::Center),
        )
        .expect("panel body exists");
    let count = Property::new(0i32);
    let readout = Property::new(String::from("0"));
    for (label, delta) in [("−", -1i32), ("+", 1i32)] {
        let button = runtime
            .append_child(
                counter_row,
                Styled::new(Button::new())
                    .with_class("outline")
                    .with_class("icon"),
            )
            .expect("counter row exists");
        runtime
            .append_child(button, Label::new(label, 1.0, Tone::Primary))
            .expect("counter button exists");
        subscriptions.push(
            runtime
                .widget_as::<Button>(button)
                .expect("counter is a button")
                .activated()
                .subscribe({
                    let count = count.clone();
                    let readout = readout.clone();
                    move |()| {
                        let next = (count.get() + delta).clamp(0, 99);
                        count.set(next);
                        readout.set(next.to_string());
                    }
                }),
        );
        if delta < 0 {
            runtime
                .append_child(
                    counter_row,
                    Label::bound(readout.clone(), 1.2, Tone::Primary).bold(),
                )
                .expect("counter row exists");
        }
    }
    runtime
        .append_child(counter_row, Spacer::expanded())
        .expect("counter row exists");
    runtime
        .append_child(
            counter_row,
            Label::new("state is a Property, intent is a Signal", 0.8, Tone::Muted),
        )
        .expect("counter row exists");

    // Selection & forms.
    let placed = runtime
        .place(
            grid,
            panel
                .stratagem
                .gem()
                .fork(&panel.title, String::from("Selection & forms"))
                .fork(
                    &panel.subtitle,
                    String::from("toggles, segments, and labelled fields"),
                ),
        )
        .expect("grid exists");
    let body = placed
        .output::<PanelOut>()
        .expect("panel exposes its body")
        .body;
    let toggles = runtime
        .append_child(
            body,
            Row::new().with_gap(18.0).with_align(AlignItems::Center),
        )
        .expect("panel body exists");
    let checkbox = Checkbox::with_checked(true);
    let checkbox = runtime
        .append_child(toggles, checkbox)
        .expect("toggles row exists");
    runtime
        .append_child(checkbox, Label::new("Accept terms", 0.9, Tone::Primary))
        .expect("checkbox exists");
    let beta = Switch::new();
    subscriptions.push(beta.toggled().subscribe({
        let toast_queue = Rc::clone(toast_queue);
        move |on| {
            toast_queue.borrow_mut().push((
                if *on {
                    "Beta channel enabled"
                } else {
                    "Beta channel disabled"
                }
                .into(),
                ToastTone::Info,
            ));
        }
    }));
    runtime
        .append_child(toggles, beta)
        .expect("toggles row exists");
    runtime
        .append_child(toggles, Label::new("Beta channel", 0.9, Tone::Primary))
        .expect("toggles row exists");
    let segments = SegmentedControl::new(["Day", "Week", "Month"]).with_selected(1);
    subscriptions.push(segments.changed().subscribe({
        let toast_queue = Rc::clone(toast_queue);
        move |index| {
            let name = ["Day", "Week", "Month"][*index];
            toast_queue
                .borrow_mut()
                .push((format!("Range: {name}"), ToastTone::Info));
        }
    }));
    runtime
        .append_child(body, segments)
        .expect("panel body exists");
    let field = FormField::new()
        .with_label("Display name")
        .with_hint("Shown next to your messages");
    let field = runtime
        .append_child(body, field)
        .expect("panel body exists");
    let field_fill = runtime
        .append_child(field, FillWidth::new())
        .expect("form field exists");
    runtime
        .append_child(field_fill, TextField::with_text("Nick"))
        .expect("fill exists");

    // Badges & progress.
    let placed = runtime
        .place(
            grid,
            panel
                .stratagem
                .gem()
                .fork(&panel.title, String::from("Badges & progress"))
                .fork(
                    &panel.subtitle,
                    String::from("tones, a bound slider, and placeholders"),
                ),
        )
        .expect("grid exists");
    let body = placed
        .output::<PanelOut>()
        .expect("panel exposes its body")
        .body;
    let badges = runtime
        .append_child(body, Row::new().with_gap(8.0))
        .expect("panel body exists");
    for (tone, label, label_tone) in [
        (BadgeTone::Neutral, "Neutral", Tone::Primary),
        (BadgeTone::Accent, "Accent", Tone::OnAccent),
        (BadgeTone::Success, "Success", Tone::Fixed(Color::WHITE)),
        (
            BadgeTone::Warning,
            "Warning",
            Tone::Fixed(Color::rgba8(24, 18, 4, 255)),
        ),
        (BadgeTone::Danger, "Danger", Tone::Fixed(Color::WHITE)),
    ] {
        let badge = runtime
            .append_child(badges, Badge::new().with_tone(tone))
            .expect("badges row exists");
        runtime
            .append_child(badge, Label::new(label, 0.78, label_tone))
            .expect("badge exists");
    }
    let fraction = Property::new(0.64f32);
    let slider = Slider::with_value(0.0, 1.0, 0.64);
    bindings.push(runtime.bind(&fraction, &slider.value()));
    let slider = runtime
        .append_child(body, slider)
        .expect("panel body exists");
    let _ = slider;
    let bar = ProgressBar::new();
    bindings.push(runtime.bind(&bar.progress(), &fraction));
    runtime.append_child(body, bar).expect("panel body exists");
    let skeletons = runtime
        .append_child(body, Row::new().with_gap(10.0))
        .expect("panel body exists");
    runtime
        .append_child(skeletons, Skeleton::new().with_size(150.0, 14.0))
        .expect("skeletons row exists");
    runtime
        .append_child(skeletons, Skeleton::new().with_size(90.0, 14.0))
        .expect("skeletons row exists");
    let sync = runtime
        .append_child(
            body,
            Row::new().with_gap(10.0).with_align(AlignItems::Center),
        )
        .expect("panel body exists");
    let ring = runtime
        .append_child(sync, SizedBox::new(Some(18.0), Some(18.0)))
        .expect("sync row exists");
    runtime
        .append_child(ring, RadialProgress::with_value(0.62))
        .expect("ring box exists");
    runtime
        .append_child(
            sync,
            Label::new("Layout cache warm · 62%", 0.85, Tone::Muted),
        )
        .expect("sync row exists");

    // Feedback.
    let placed = runtime
        .place(
            grid,
            panel
                .stratagem
                .gem()
                .fork(&panel.title, String::from("Feedback"))
                .fork(
                    &panel.subtitle,
                    String::from("alerts, toasts, and a star rating"),
                ),
        )
        .expect("grid exists");
    let body = placed
        .output::<PanelOut>()
        .expect("panel exposes its body")
        .body;
    runtime
        .append_child(
            body,
            drawen::widgets::Alert::new()
                .with_tone(drawen::widgets::AlertTone::Danger)
                .with_title("Check failed once")
                .with_message("The console kept the warning — run cargo check on the Code page."),
        )
        .expect("panel body exists");
    let toast_row = runtime
        .append_child(body, Row::new().with_gap(8.0))
        .expect("panel body exists");
    for (label, tone) in [
        ("Info", ToastTone::Info),
        ("Success", ToastTone::Success),
        ("Warning", ToastTone::Warning),
        ("Danger", ToastTone::Danger),
    ] {
        let button = runtime
            .append_child(toast_row, Styled::new(Button::new()).with_class("outline"))
            .expect("toast row exists");
        runtime
            .append_child(button, Label::new(label, 0.85, Tone::Primary))
            .expect("toast button exists");
        subscriptions.push(
            runtime
                .widget_as::<Button>(button)
                .expect("toast button is a button")
                .activated()
                .subscribe({
                    let toast_queue = Rc::clone(toast_queue);
                    move |()| {
                        toast_queue
                            .borrow_mut()
                            .push((format!("{label} toast from the gallery"), tone));
                    }
                }),
        );
    }
    let rating_row = runtime
        .append_child(
            body,
            Row::new().with_gap(10.0).with_align(AlignItems::Center),
        )
        .expect("panel body exists");
    let rating = Rating::new()
        .with_max(5)
        .with_half_steps(true)
        .with_value(3.5);
    let rating_text = Property::new(String::from("3.5 / 5"));
    subscriptions.push(rating.changed().subscribe({
        let rating_text = rating_text.clone();
        move |value| {
            rating_text.set(format!("{value:.1} / 5"));
        }
    }));
    runtime
        .append_child(rating_row, rating)
        .expect("rating row exists");
    runtime
        .append_child(rating_row, Label::bound(rating_text, 0.9, Tone::Muted))
        .expect("rating row exists");
}

// ---------------------------------------------------------------------------
// Demo sources
// ---------------------------------------------------------------------------

const MAIN_RS: &str = r"//! Drawen Studio entry point.
use drawen::{
    Color,
    UiRuntime,
    widgets::WindowFrame,
};

fn main() -> Result<(), drawen_platform_winit::RunError> {
    let frame = WindowFrame::new()
        .with_title_bar_height(44.0)
        .with_resize_border(7.0);
    let mut runtime = UiRuntime::new(frame);
    runtime.environment_mut().use_system_fallback_fonts();
    // The shell is ordinary widgets: Row, Column, Flexible.
    let shell = runtime.append_child(runtime.root(), drawen::layout::Row::new())?;
    let sidebar = runtime.append_child(shell, sidebar())?;
    let pages = runtime.append_child(shell, pages())?;
    runtime.layout(drawen::Constraints::tight(size())?)?;
    drawen_platform_winit::run(Studio { runtime })
}

fn size() -> drawen::Size {
    drawen::Size::new(1440.0, 860.0)
}
";

const MAIN_RS_OLD: &str = r"//! Drawen Studio entry point.
use drawen::{
    Color,
    UiRuntime,
    widgets::WindowFrame,
};

fn main() -> Result<(), drawen_platform_winit::RunError> {
    let frame = WindowFrame::new();
    let mut runtime = UiRuntime::new(frame);
    // The shell is ordinary widgets: Row, Column, Flexible.
    let shell = runtime.append_child(runtime.root(), drawen::layout::Row::new())?;
    let sidebar = runtime.append_child(shell, sidebar())?;
    runtime.layout(drawen::Constraints::tight(size())?)?;
    drawen_platform_winit::run(Studio { runtime })
}

fn size() -> drawen::Size {
    drawen::Size::new(1280.0, 720.0)
}
";

const THEME_RS: &str = r"//! Semantic theme values shared by every standard widget.
pub trait Theme {
    fn background(&self) -> Color;
    fn foreground(&self) -> Color;
    fn accent(&self) -> Color;

    fn surface(&self) -> Color {
        self.background()
    }

    fn border(&self) -> Color {
        let fg = self.foreground();
        Color::rgba(fg.red, fg.green, fg.blue, fg.alpha * 0.16)
    }

    fn corner_radius(&self) -> f32;
}

/// The studio theme derives everything from two live cells.
struct StudioTheme {
    dark: Property<bool>,
    hue: Property<f32>,
}
";

const README_MD: &str = r"# Drawen Studio

A small team workspace built entirely from the `drawen` facade.

## What to try

- Press **Ctrl+K** and jump between pages without the mouse.
- Send a message in *Messages* — the reply arrives from a worker thread.
- Press **Edit** on the *Code* page and type real code; **Done** re-highlights
  it and the `review.diff` tab tracks your changes against the 0.8 baseline.
- Run `cargo check` on the *Code* page and watch the console fill.
- Switch the accent swatches or the dark mode toggle in the sidebar.

## Architecture

1. Application state is plain Rust plus `Property<T>` cells.
2. Repeated compositions are `Stratagem` recipes placed as gems.
3. Workers own plain data; the UI thread drains delivered values.

> Frugal by default: hidden pages stop animating and idle windows
> schedule no frames.

Read more in the [AI guide](https://example.com/docs/AI_GUIDE.md).
";

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_workspace_goes_idle_without_input() {
        let mut app = StudioApp::new();
        app.runtime.advance_animations(Duration::from_secs(2));
        assert_eq!(
            app.runtime.next_frame_in(),
            None,
            "an untouched workspace must not schedule frames"
        );
    }

    #[test]
    fn navigation_switches_the_visible_page() {
        let mut app = StudioApp::new();
        app.show_page(2);
        assert_eq!(app.page.get(), 2);
        assert_eq!(app.page_title.get(), "Code");
        app.show_page(1);
        assert_eq!(app.page.get(), 1);
    }

    #[test]
    fn sending_appends_a_message_and_scrolls() {
        let mut app = StudioApp::new();
        let before = app
            .runtime
            .children(app.chat.column)
            .expect("chat mounts")
            .len();
        app.chat.composer.set("Hello from the test".into());
        app.send_message();
        let after = app
            .runtime
            .children(app.chat.column)
            .expect("chat mounts")
            .len();
        // User message plus the typing indicator row.
        assert_eq!(after, before + 2);
        assert!(app.chat.composer.get().is_empty());
        assert!(app.chat.scroll.get() > 0.0);
    }

    #[test]
    fn every_page_and_code_tab_paints() {
        let mut app = StudioApp::new();
        for index in 0..PAGE_COUNT {
            app.show_page(index);
            let tabs = if index == 2 { 4 } else { 1 };
            for tab in 0..tabs {
                if index == 2 {
                    app.mount_code_tab(tab);
                }
                app.layout(app.size);
                let mut display_list = DisplayList::new();
                let _ = app.runtime.paint(&mut PaintContext::new(&mut display_list));
                assert!(
                    !display_list.is_empty(),
                    "page {index} tab {tab} must paint something"
                );
            }
        }
    }

    #[test]
    fn editing_code_flows_back_into_the_document_and_diff() {
        let mut app = StudioApp::new();
        app.show_page(2);
        app.toggle_editing();
        let edit = app.code.edit_id.expect("edit mode mounts an editor");
        app.runtime
            .widget_mut_as::<TextEdit>(edit)
            .expect("editor is a text edit")
            .set_text("fn main() {\n    println!(\"typed by hand\");\n}\n");
        assert!(
            app.code.sources[0].get().contains("typed by hand"),
            "user edits flow back into the document property"
        );
        app.toggle_editing();
        assert!(app.code.edit_id.is_none(), "Done returns to the viewer");
        app.mount_code_tab(3);
        app.layout(app.size);
        let mut display_list = DisplayList::new();
        let _ = app.runtime.paint(&mut PaintContext::new(&mut display_list));
        assert!(!display_list.is_empty(), "the live diff paints");
    }

    #[test]
    fn theme_changes_restyle_without_rebuilding() {
        let mut app = StudioApp::new();
        let root_children = app
            .runtime
            .children(app.runtime.root())
            .expect("root")
            .len();
        app.appearance.dark.set(false);
        app.appearance.hue.set(ACCENT_HUES[3]);
        app.process_requests();
        app.layout(app.size);
        assert_eq!(
            app.runtime
                .children(app.runtime.root())
                .expect("root")
                .len(),
            root_children,
            "theming restyles mounted nodes, it never recreates them"
        );
        assert!(!app.appearance.dark.get(), "the toggle flipped the mode");
        let mut display_list = DisplayList::new();
        let _ = app.runtime.paint(&mut PaintContext::new(&mut display_list));
        assert!(!display_list.is_empty(), "the light theme still paints");
    }
}
