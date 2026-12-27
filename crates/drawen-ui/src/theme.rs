use std::time::Duration;

use drawen_core::{
    Color, ColorSchemePreference, Insets, Point, Rect, ShapeCorners, Size, SystemColorScheme,
    SystemPalette,
};
use drawen_render::{Easing, Font, FontStyle, FontWeight, Gradient, GradientStop, PaintContext};

/// How the runtime marks the keyboard-focused control.
///
/// The indicator is painted by the runtime above the whole tree, so every
/// focusable control gains one without painting it itself. Widgets that paint
/// their own focus state (row cursors, tinted input borders) return
/// [`FocusStyle::None`] from [`crate::Widget::focus_style`]; applications
/// override the choice per node through DSS `focus-style` or
/// [`crate::UiRuntime::set_focus_style`].
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum FocusStyle {
    /// Animated rounded outline just outside the control bounds.
    #[default]
    Ring,
    /// Rounded accent border hugging the control bounds, the focused-panel
    /// pattern used by file trees and code views. Row widgets keep painting
    /// their own cursor tint underneath it.
    Border,
    /// Accent bar on the leading edge inside the bounds, the list-row pattern
    /// used by settings and service panels.
    Bar,
    /// Accent underline along the bottom edge, growing from the center.
    Underline,
    /// No runtime indicator; the widget paints its own focus state.
    None,
}

/// A semantic color slot resolved against the active [`Theme`] at paint time.
///
/// Pass a `ThemeColor` to container helpers such as
/// `Box::with_theme_background` instead of baking `theme.background()` into a
/// static [`Color`] at construction time, so surfaces follow live theme
/// switches (`environment_mut().set_theme(...)`) without rebuilding or manual
/// updates.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ThemeColor {
    /// [`Theme::background`].
    Background,
    /// [`Theme::surface`].
    Surface,
    /// [`Theme::raised_surface`].
    RaisedSurface,
    /// [`Theme::control_background`].
    ControlBackground,
    /// [`Theme::foreground`].
    Foreground,
    /// [`Theme::muted_foreground`].
    MutedForeground,
    /// [`Theme::accent`].
    Accent,
    /// [`Theme::accent_foreground`].
    AccentForeground,
    /// [`Theme::border`].
    Border,
    /// [`Theme::success`].
    Success,
    /// [`Theme::warning`].
    Warning,
    /// [`Theme::danger`].
    Danger,
}

impl ThemeColor {
    /// Resolves this semantic slot against `theme`.
    #[must_use]
    pub fn resolve(self, theme: &dyn Theme) -> Color {
        match self {
            Self::Background => theme.background(),
            Self::Surface => theme.surface(),
            Self::RaisedSurface => theme.raised_surface(),
            Self::ControlBackground => theme.control_background(),
            Self::Foreground => theme.foreground(),
            Self::MutedForeground => theme.muted_foreground(),
            Self::Accent => theme.accent(),
            Self::AccentForeground => theme.accent_foreground(),
            Self::Border => theme.border(),
            Self::Success => theme.success(),
            Self::Warning => theme.warning(),
            Self::Danger => theme.danger(),
        }
    }
}

/// A small, typed set of visual values shared by standard widgets.
///
/// The trait intentionally exposes semantic values rather than a generic
/// key-value map. A future `.dss` stylesheet can resolve its cascade into a
/// `Theme` without changing widget APIs.
///
/// Scale steps (spacing, type, radius, motion, and elevation) are default
/// methods derived from the base tokens, so overriding a base value —
/// including through a DSS `:root` rule — rescales the whole family.
pub trait Theme {
    /// Main background color for application surfaces.
    fn background(&self) -> Color;

    /// Default foreground color for text and icons.
    fn foreground(&self) -> Color;

    /// Highlight color for focused and selected controls.
    fn accent(&self) -> Color;

    /// Main surface color for panels, cards, popups, and input fields.
    ///
    /// The default preserves the single-surface appearance of older custom
    /// themes. Modern themes usually return a slightly different tone from
    /// [`Self::background`].
    fn surface(&self) -> Color {
        self.background()
    }

    /// Surface color raised above [`Self::surface`], such as a card or menu.
    fn raised_surface(&self) -> Color {
        self.control_background()
    }

    /// Default outline color for dividers, inputs, and grouped surfaces.
    ///
    /// The default is a translucent foreground tint, so it follows both light
    /// and dark custom palettes without requiring another theme value.
    fn border(&self) -> Color {
        let foreground = self.foreground();
        Color::rgba(
            foreground.red,
            foreground.green,
            foreground.blue,
            foreground.alpha * 0.16,
        )
    }

    /// Color of the keyboard focus ring painted around the focused control.
    ///
    /// The default softens the accent to ~0.7 alpha so the ring reads as a
    /// hint rather than a second border; the runtime pairs the ring with a
    /// soft halo tinted by [`Self::shadow_subtle`].
    fn focus_ring(&self) -> Color {
        let accent = self.accent();
        accent.with_alpha(accent.alpha * 0.7)
    }

    /// Indicator the runtime paints around the keyboard-focused control.
    ///
    /// The default keeps the animated outline. Themes whose controls paint
    /// their own focus state can return [`FocusStyle::None`]; DSS `:root`
    /// `focus-style` overrides this through [`crate::DssTheme`].
    fn focus_style(&self) -> FocusStyle {
        FocusStyle::Ring
    }

    /// Tint used for a soft drop shadow below elevated surfaces.
    fn shadow(&self) -> Color {
        Color::rgba(0.0, 0.0, 0.0, 0.45)
    }

    /// A softer variant of [`Self::shadow`] for barely-raised surfaces.
    ///
    /// The default halves the shadow's alpha, so it follows any custom shadow
    /// tint without another theme value.
    fn shadow_subtle(&self) -> Color {
        let shadow = self.shadow();
        shadow.with_alpha(shadow.alpha * 0.5)
    }

    /// A stronger variant of [`Self::shadow`] for floating surfaces.
    ///
    /// The default scales the shadow's alpha by 1.5, clamped to fully opaque.
    fn shadow_strong(&self) -> Color {
        let shadow = self.shadow();
        shadow.with_alpha((shadow.alpha * 1.5).min(1.0))
    }

    /// Tint of the drop shadow painted for a node styled with DSS `elevation`.
    ///
    /// The default is black at 22% opacity. A stylesheet-backed theme reads
    /// the same `:root { shadow-color: ...; }` value as [`Self::shadow`], so
    /// one token recolors every shadow; a plain theme keeps its own
    /// [`Self::shadow`] for hand-painted widget shadows and this value here.
    fn shadow_color(&self) -> Color {
        Color::rgba(0.0, 0.0, 0.0, 0.22)
    }

    /// Surface tint layered over a raised surface at `elevation`.
    ///
    /// Dark palettes brighten elevated surfaces slightly so depth reads
    /// even where a shadow falls on nothing; light palettes keep the surface
    /// untinted. The returned color is an overlay: composite it over the
    /// surface background with [`tint_surface`]. The default is transparent,
    /// so themes that do not opt in paint byte-identical surfaces.
    fn elevation_tint(&self, elevation: f32) -> Color {
        let _ = elevation;
        Color::TRANSPARENT
    }

    /// A translucent foreground tint for layering over surfaces.
    ///
    /// This is the building block for interaction states: mixing
    /// `overlay(alpha)` into a surface color brightens it on dark palettes and
    /// darkens it on light palettes, so one formula serves both appearances.
    /// `alpha` is clamped to `0.0..=1.0`.
    fn overlay(&self, alpha: f32) -> Color {
        let foreground = self.foreground();
        Color::rgba(
            foreground.red,
            foreground.green,
            foreground.blue,
            alpha.clamp(0.0, 1.0),
        )
    }

    /// Thickness of an overlay scrollbar's track and thumb, in logical
    /// pixels. The base of the scrollbar token family.
    fn scrollbar_thickness(&self) -> f32 {
        6.0
    }

    /// Gap between the scrollbar track and the viewport ends, and between
    /// the track and the trailing edge. The hit strip extends to the edge.
    ///
    /// The default is a third of [`Self::scrollbar_thickness`].
    fn scrollbar_inset(&self) -> f32 {
        self.scrollbar_thickness() / 3.0
    }

    /// Shortest scrollbar thumb, so a very long content's bar stays
    /// grabbable. The default is four thicknesses.
    fn scrollbar_min_thumb(&self) -> f32 {
        self.scrollbar_thickness() * 4.0
    }

    /// Tint of the scrollbar track. The default is a barely-there overlay.
    fn scrollbar_track(&self) -> Color {
        self.overlay(0.06)
    }

    /// Resting tint of the scrollbar thumb; hover and drag brighten it
    /// through [`Self::scrollbar_thumb_hover`] and
    /// [`Self::scrollbar_thumb_active`].
    fn scrollbar_thumb(&self) -> Color {
        self.overlay(0.32)
    }

    /// Thumb tint while the pointer hovers the bar. The default scales the
    /// resting alpha by 1.4, clamped to fully opaque.
    fn scrollbar_thumb_hover(&self) -> Color {
        let thumb = self.scrollbar_thumb();
        thumb.with_alpha((thumb.alpha * 1.4).min(1.0))
    }

    /// Thumb tint while a drag is captured. The default scales the resting
    /// alpha by 1.9, clamped to fully opaque.
    fn scrollbar_thumb_active(&self) -> Color {
        let thumb = self.scrollbar_thumb();
        thumb.with_alpha((thumb.alpha * 1.9).min(1.0))
    }

    /// Translucent backdrop painted behind a modal overlay.
    ///
    /// The runtime fills the window with this color before painting a modal
    /// panel. Return a fully transparent color to disable the dimming while
    /// keeping input blocking and the focus trap.
    fn scrim(&self) -> Color {
        Color::rgba(0.0, 0.0, 0.0, 0.4)
    }

    /// Kawase blur radius (logical pixels) applied to the content beneath a
    /// modal overlay before the [`Self::scrim`] tint.
    ///
    /// The default `0.0` records no blur, so the scrim paints byte-identically
    /// to a plain fill. A positive radius frosts the backdrop: the runtime
    /// captures the pixels behind the overlay, blurs them, and composites the
    /// result through the scrim. Non-finite values are treated as `0.0`.
    fn backdrop_blur(&self) -> f32 {
        0.0
    }

    /// Default alpha coverage for translucent/glass surfaces, in `0.0..=1.0`.
    ///
    /// The default `1.0` keeps built-in themes fully opaque and byte-identical.
    /// Themes that opt into frosted glass override this alongside
    /// [`Self::backdrop_blur`] or [`Self::glass_material`].
    fn surface_alpha(&self) -> f32 {
        1.0
    }

    /// Material specification used by [`paint_glass_surface`] when a theme opts
    /// into frosted glass surfaces.
    ///
    /// Defaults to an opaque, flat [`GlassSpec::SOLID`] when both
    /// [`Self::backdrop_blur`] is zero and [`Self::surface_alpha`] is `1.0`,
    /// recording zero blur, specular, or rim overhead. When a theme enables a
    /// positive backdrop blur or translucent surface alpha, a balanced frosted
    /// spec is derived from those tokens automatically.
    fn glass_material(&self) -> GlassSpec {
        let blur = if self.backdrop_blur().is_finite() {
            self.backdrop_blur().max(0.0)
        } else {
            0.0
        };
        let alpha = if self.surface_alpha().is_finite() {
            self.surface_alpha().clamp(0.0, 1.0)
        } else {
            1.0
        };
        if blur <= 0.0 && alpha >= 1.0 {
            GlassSpec::SOLID
        } else {
            GlassSpec::new(blur, alpha)
                .with_border_highlight(0.18)
                .with_specular_alpha(0.08)
                .with_squircle(3.2)
        }
    }

    /// Text and icon color placed on top of an [`Self::accent`] fill.
    fn accent_foreground(&self) -> Color {
        Color::WHITE
    }

    /// Background tint behind selected text or rows.
    fn selection(&self) -> Color {
        self.accent().with_alpha(0.24)
    }

    /// Foreground color for disabled text and icons.
    fn disabled_foreground(&self) -> Color {
        self.muted_foreground()
    }

    /// Foreground color for secondary labels and hints.
    ///
    /// The default derives a slightly transparent version of
    /// [`Self::foreground`] so existing themes remain usable without changes.
    fn muted_foreground(&self) -> Color {
        let foreground = self.foreground();
        Color::rgba(
            foreground.red,
            foreground.green,
            foreground.blue,
            foreground.alpha * 0.7,
        )
    }

    /// Color that communicates success or a positive state.
    fn success(&self) -> Color {
        Color::rgba8(46, 204, 113, 255)
    }

    /// Color that communicates a warning.
    fn warning(&self) -> Color {
        Color::rgba8(241, 196, 15, 255)
    }

    /// Color that communicates danger or a destructive action.
    fn danger(&self) -> Color {
        Color::rgba8(231, 76, 60, 255)
    }

    /// Idle color of a docking splitter line.
    fn dock_splitter(&self) -> Color {
        self.border()
    }

    /// Color of a docking splitter while hovered or dragged.
    fn dock_splitter_hover(&self) -> Color {
        self.accent()
    }

    /// Background tint behind a hovered dock tab.
    fn dock_tab_hover(&self) -> Color {
        self.control_hover_background()
    }

    /// Translucent fill previewing a dock drop target during a drag.
    fn dock_drop_preview(&self) -> Color {
        self.accent().with_alpha(0.18)
    }

    /// Tint behind a placeholder for a panel missing from the application.
    fn dock_missing(&self) -> Color {
        self.danger()
    }

    /// Background color for a custom title bar.
    fn title_bar_background(&self) -> Color {
        self.control_background()
    }

    /// Foreground color for a custom title bar.
    fn title_bar_foreground(&self) -> Color {
        self.foreground()
    }

    /// Hover background for a title-bar window control.
    fn title_bar_hover_background(&self) -> Color {
        self.control_hover_background()
    }

    /// Default background color for an interactive control surface.
    ///
    /// This is a neutral control surface, not "the button color": menu bars,
    /// toolbars, text fields, tracks, and checkboxes may all use it. DSS
    /// selectors such as `button { ... }` target individual nodes and do not
    /// rewrite this theme value.
    fn control_background(&self) -> Color {
        self.background()
    }

    /// Background color for a pressed control.
    ///
    /// The default composites a 12% [`Self::overlay`] over
    /// [`Self::control_background`], so custom themes get a visible pressed
    /// state on both light and dark palettes without extra values.
    fn control_pressed_background(&self) -> Color {
        let base = self.control_background();
        let overlay = self.overlay(0.12);
        base.mix(overlay, overlay.alpha).with_alpha(base.alpha)
    }

    /// Background color for a control whose pointer is hovering over it.
    ///
    /// The default composites an 8% [`Self::overlay`] over
    /// [`Self::control_background`], a subtler step than the pressed state.
    fn control_hover_background(&self) -> Color {
        let base = self.control_background();
        let overlay = self.overlay(0.08);
        base.mix(overlay, overlay.alpha).with_alpha(base.alpha)
    }

    /// Default inset between a control edge and its content, in logical pixels.
    ///
    /// The default preserves the historic control padding for existing custom
    /// themes.
    fn control_padding(&self) -> Insets {
        Insets::all(8.0)
    }

    /// Standard gap between related controls, in logical pixels.
    fn spacing(&self) -> f32;

    /// Extra-tight spacing: half of [`Self::spacing`].
    fn spacing_xs(&self) -> f32 {
        self.spacing() * 0.5
    }

    /// Small spacing: [`Self::spacing`] itself.
    fn spacing_sm(&self) -> f32 {
        self.spacing()
    }

    /// Medium spacing: 1.5 × [`Self::spacing`].
    fn spacing_md(&self) -> f32 {
        self.spacing() * 1.5
    }

    /// Large spacing: 2 × [`Self::spacing`].
    fn spacing_lg(&self) -> f32 {
        self.spacing() * 2.0
    }

    /// Extra-large spacing: 3 × [`Self::spacing`].
    fn spacing_xl(&self) -> f32 {
        self.spacing() * 3.0
    }

    /// Default text size, in logical pixels.
    fn font_size(&self) -> f32;

    /// Small text: [`Self::font_size`] minus 2px, never below 1px.
    fn font_size_sm(&self) -> f32 {
        (self.font_size() - 2.0).max(1.0)
    }

    /// Body text: [`Self::font_size`] itself.
    fn font_size_md(&self) -> f32 {
        self.font_size()
    }

    /// Large text: [`Self::font_size`] plus 2px.
    fn font_size_lg(&self) -> f32 {
        self.font_size() + 2.0
    }

    /// Heading text: [`Self::font_size`] plus 6px.
    fn font_size_xl(&self) -> f32 {
        self.font_size() + 6.0
    }

    /// Display text: [`Self::font_size`] plus 10px.
    fn font_size_xxl(&self) -> f32 {
        self.font_size() + 10.0
    }

    /// Tight letter spacing: −2% of [`Self::font_size`], for dense labels.
    fn letter_spacing_tight(&self) -> f32 {
        self.font_size() * -0.02
    }

    /// Default letter spacing: zero extra gap between clusters.
    fn letter_spacing_normal(&self) -> f32 {
        0.0
    }

    /// Wide letter spacing: +5% of [`Self::font_size`], for caps and badges.
    fn letter_spacing_wide(&self) -> f32 {
        self.font_size() * 0.05
    }

    /// Preferred font family for application text.
    ///
    /// Returning `None` lets the text shaper use its default face. Custom
    /// themes can return a registered family name to opt into a specific font.
    fn font_family(&self) -> Option<&str> {
        None
    }

    /// Default font weight for application text.
    fn font_weight(&self) -> FontWeight {
        FontWeight::NORMAL
    }

    /// Default font style for application text.
    fn font_style(&self) -> FontStyle {
        FontStyle::Normal
    }

    /// Returns the theme's default font request.
    ///
    /// The request combines [`Self::font_size`], [`Self::font_weight`],
    /// [`Self::font_style`], and [`Self::font_family`]. Widgets normally use
    /// [`crate::UiEnvironment::font_for`], which applies per-node DSS values on
    /// top of this request.
    fn font(&self) -> Font {
        let mut font = Font::from_pixel_size(self.font_size())
            .with_weight(self.font_weight())
            .with_style(self.font_style());
        if let Some(family) = self.font_family() {
            font.set_family(family);
        }
        font
    }

    /// Default corner radius for controls, in logical pixels.
    fn corner_radius(&self) -> f32;

    /// Small corner radius: half of [`Self::corner_radius`].
    fn corner_radius_sm(&self) -> f32 {
        self.corner_radius() * 0.5
    }

    /// Medium corner radius: [`Self::corner_radius`] itself.
    fn corner_radius_md(&self) -> f32 {
        self.corner_radius()
    }

    /// Large corner radius: 1.5 × [`Self::corner_radius`].
    fn corner_radius_lg(&self) -> f32 {
        self.corner_radius() * 1.5
    }

    /// Extra-large corner radius: 2 × [`Self::corner_radius`].
    fn corner_radius_xl(&self) -> f32 {
        self.corner_radius() * 2.0
    }

    /// Pill corner radius: large enough to fully round any control edge.
    ///
    /// Renderers clamp the radius to half the smaller side, so this value
    /// produces a capsule on short controls and a circle on square ones.
    fn corner_radius_pill(&self) -> f32 {
        9999.0
    }

    /// Standard interactive row height for lists, trees, property grids, and
    /// popup entries.
    fn row_height(&self) -> f32 {
        28.0
    }

    /// Compact row height for dense tooling surfaces such as code, log, and
    /// diff views.
    fn row_height_compact(&self) -> f32 {
        22.0
    }

    /// Column-header row height for tables and tree tables.
    fn header_height(&self) -> f32 {
        30.0
    }

    /// Duration of hover, press, and focus color transitions.
    ///
    /// Return [`Duration::ZERO`] to switch interactions instantly for this
    /// theme. Applications can also disable animation globally through
    /// [`crate::UiEnvironment::set_animations_enabled`].
    fn animation_duration(&self) -> Duration {
        Duration::from_millis(140)
    }

    /// Fast motion: half of [`Self::animation_duration`], for micro-feedback.
    fn motion_fast(&self) -> Duration {
        self.animation_duration().mul_f32(0.5)
    }

    /// Standard motion: [`Self::animation_duration`] itself.
    fn motion_normal(&self) -> Duration {
        self.animation_duration()
    }

    /// Slow motion: 2 × [`Self::animation_duration`], for large surfaces.
    fn motion_slow(&self) -> Duration {
        self.animation_duration().mul_f32(2.0)
    }

    /// Easing curve for hover, press, and focus transitions and for fades.
    ///
    /// A node's own DSS `transition` curve takes precedence over this value.
    fn motion_curve(&self) -> Easing {
        Easing::MICRO
    }
}

/// Composites an elevation overlay over a surface background.
///
/// Source-over in sRGB: the tint's alpha decides how much of the surface
/// shows through, and the result keeps the surface's own alpha coverage, so
/// a translucent surface does not become opaque when tinted. A transparent
/// tint (the light-theme default) returns the background unchanged.
#[must_use]
pub fn tint_surface(background: Color, tint: Color) -> Color {
    if tint.alpha <= 0.0 || background.alpha <= 0.0 {
        return background;
    }
    if tint.alpha >= 1.0 {
        return tint.with_alpha(background.alpha);
    }
    let keep = background.alpha * (1.0 - tint.alpha);
    let total = tint.alpha + keep;
    Color::rgba(
        (tint.red * tint.alpha + background.red * keep) / total,
        (tint.green * tint.alpha + background.green * keep) / total,
        (tint.blue * tint.alpha + background.blue * keep) / total,
        background.alpha,
    )
}

/// Visual parameters for a frosted / translucent glass surface.
///
/// A [`GlassSpec`] describes the material layers painted by
/// [`paint_glass_surface`]: drop shadow elevation, Kawase backdrop blur,
/// translucent tint opacity, crisp inner rim highlight, optional top-down
/// specular sheen, and corner squircle exponent.
///
/// [`GlassSpec::default()`] is [`GlassSpec::SOLID`] (opaque, flat, circular,
/// zero blur/specular/rim) so opting out records no extra commands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlassSpec {
    /// Kawase backdrop blur radius in logical pixels. Zero disables blur.
    pub blur_radius: f32,
    /// Alpha multiplier applied to the surface's tint fill, in `0.0..=1.0`.
    pub tint_alpha: f32,
    /// Strength of the thin inner rim highlight (bright top/edges, subtly
    /// shaded bottom), in `0.0..=1.0`. Zero disables the rim.
    pub border_highlight: f32,
    /// Peak opacity of the soft top-down specular sheen gradient, in
    /// `0.0..=1.0`. Zero disables the specular pass.
    pub specular_alpha: f32,
    /// Corner superellipse (Lp) exponent applied to [`ShapeCorners`], clamped
    /// into `2.0..=8.0` (`2.0` is a circular arc).
    pub squircle: f32,
    /// Drop-shadow elevation in logical pixels. Zero disables the shadow.
    pub elevation: f32,
    /// Edge lens refraction displacement in logical pixels (`0.0` = plain
    /// Kawase blur).
    pub refraction: f32,
    /// Edge chromatic aberration offset in logical pixels (`0.0` = disabled).
    pub chromatic: f32,
}

impl GlassSpec {
    /// Opaque, flat, circular surface with zero blur, specular, or rim cost.
    pub const SOLID: Self = Self {
        blur_radius: 0.0,
        tint_alpha: 1.0,
        border_highlight: 0.0,
        specular_alpha: 0.0,
        squircle: 2.0,
        elevation: 0.0,
        refraction: 0.0,
        chromatic: 0.0,
    };

    /// Lightly frosted panel material (toolbars, sidebars, subtle cards).
    pub const SUBTLE: Self = Self {
        blur_radius: 10.0,
        tint_alpha: 0.72,
        border_highlight: 0.14,
        specular_alpha: 0.06,
        squircle: 3.0,
        elevation: 4.0,
        refraction: 0.0,
        chromatic: 0.0,
    };

    /// Standard frosted glass material (cards, popovers, floating panels).
    pub const FROSTED: Self = Self {
        blur_radius: 18.0,
        tint_alpha: 0.62,
        border_highlight: 0.22,
        specular_alpha: 0.10,
        squircle: 3.4,
        elevation: 10.0,
        refraction: 0.0,
        chromatic: 0.0,
    };

    /// High-clarity liquid glass material (dialogs, hero overlays, docks) with
    /// subtle edge lens refraction and micro chromatic dispersion.
    pub const CRYSTAL: Self = Self {
        blur_radius: 26.0,
        tint_alpha: 0.48,
        border_highlight: 0.30,
        specular_alpha: 0.16,
        squircle: 4.0,
        elevation: 16.0,
        refraction: 6.0,
        chromatic: 1.25,
    };

    /// Creates a glass spec from `blur_radius` and `tint_alpha`, leaving rim,
    /// specular, squircle, and elevation at their solid defaults.
    #[must_use]
    pub const fn new(blur_radius: f32, tint_alpha: f32) -> Self {
        Self {
            blur_radius: if blur_radius.is_finite() && blur_radius > 0.0 {
                blur_radius
            } else {
                0.0
            },
            tint_alpha: clamp_unit(tint_alpha),
            ..Self::SOLID
        }
    }

    /// Returns this spec with `radius` logical pixels of Kawase backdrop blur.
    #[must_use]
    pub const fn with_blur_radius(mut self, radius: f32) -> Self {
        self.blur_radius = if radius.is_finite() && radius > 0.0 {
            radius
        } else {
            0.0
        };
        self
    }

    /// Returns this spec with surface tint opacity `alpha` in `0.0..=1.0`.
    #[must_use]
    pub const fn with_tint_alpha(mut self, alpha: f32) -> Self {
        self.tint_alpha = clamp_unit(alpha);
        self
    }

    /// Returns this spec with inner rim-highlight strength in `0.0..=1.0`.
    #[must_use]
    pub const fn with_border_highlight(mut self, strength: f32) -> Self {
        self.border_highlight = clamp_unit(strength);
        self
    }

    /// Returns this spec with top-down specular sheen opacity in `0.0..=1.0`.
    #[must_use]
    pub const fn with_specular_alpha(mut self, alpha: f32) -> Self {
        self.specular_alpha = clamp_unit(alpha);
        self
    }

    /// Returns this spec with corner squircle exponent clamped to `2.0..=8.0`.
    #[must_use]
    pub const fn with_squircle(mut self, exponent: f32) -> Self {
        self.squircle = if exponent.is_finite() && exponent > 2.0 {
            if exponent < 8.0 { exponent } else { 8.0 }
        } else {
            2.0
        };
        self
    }

    /// Returns this spec with drop-shadow `elevation` in logical pixels.
    #[must_use]
    pub const fn with_elevation(mut self, elevation: f32) -> Self {
        self.elevation = if elevation.is_finite() && elevation > 0.0 {
            elevation
        } else {
            0.0
        };
        self
    }

    /// Returns this spec with edge lens refraction displacement in logical
    /// pixels (`0.0` disables refraction).
    #[must_use]
    pub const fn with_refraction(mut self, refraction: f32) -> Self {
        self.refraction = if refraction.is_finite() && refraction > 0.0 {
            refraction
        } else {
            0.0
        };
        self
    }

    /// Returns this spec with edge chromatic aberration offset in logical
    /// pixels (`0.0` disables chromatic dispersion).
    #[must_use]
    pub const fn with_chromatic(mut self, chromatic: f32) -> Self {
        self.chromatic = if chromatic.is_finite() && chromatic > 0.0 {
            chromatic
        } else {
            0.0
        };
        self
    }

    /// Returns whether this spec activates any glass effect (backdrop blur,
    /// translucency, rim highlight, specular sheen, or squircle corners).
    ///
    /// Built-in opaque themes return [`GlassSpec::SOLID`], for which this is
    /// `false`, letting widgets stay on their zero-overhead solid paint path.
    #[must_use]
    pub fn is_glass(self) -> bool {
        (self.blur_radius.is_finite() && self.blur_radius > 0.0)
            || (self.tint_alpha.is_finite() && self.tint_alpha < 1.0)
            || (self.border_highlight.is_finite() && self.border_highlight > 0.0)
            || (self.specular_alpha.is_finite() && self.specular_alpha > 0.0)
            || (self.squircle.is_finite() && self.squircle > 2.0)
    }
}

impl Default for GlassSpec {
    fn default() -> Self {
        Self::SOLID
    }
}

const fn clamp_unit(value: f32) -> f32 {
    if !value.is_finite() || value <= 0.0 {
        0.0
    } else if value >= 1.0 {
        1.0
    } else {
        value
    }
}

/// Paints a layered glass surface inside `rect` using `theme.raised_surface()`
/// as the base tint color.
///
/// The pass records up to four layers back-to-front, skipping any layer whose
/// parameter is zero so an opaque, flat [`GlassSpec::SOLID`] emits only the
/// base fill:
///
/// 1. Drop shadow via [`PaintContext::draw_elevation`] (`spec.elevation > 0.0`).
/// 2. Kawase backdrop blur via [`PaintContext::backdrop_blur`]
///    (`spec.blur_radius > 0.0`).
/// 3. Translucent surface fill tinted with [`Theme::elevation_tint`] via
///    [`tint_surface`], scaled by `spec.tint_alpha`.
/// 4. Optional soft top-down specular gradient (`spec.specular_alpha > 0.0`)
///    and thin inner rim highlight (`spec.border_highlight > 0.0`: bright
///    top/edges, subtly darker bottom).
///
/// When `spec.squircle > 2.0`, `corners` is upgraded with
/// [`ShapeCorners::with_squircle`] for every layer so shadow, blur, fill,
/// sheen, and rim follow the same superellipse.
pub fn paint_glass_surface(
    context: &mut PaintContext<'_>,
    rect: Rect,
    corners: impl Into<ShapeCorners>,
    spec: GlassSpec,
    theme: &dyn Theme,
) {
    paint_glass_surface_with_tint(context, rect, corners, theme.raised_surface(), spec, theme);
}

/// Variant of [`paint_glass_surface`] that accepts an explicit `base_color`
/// instead of reading [`Theme::raised_surface`].
pub fn paint_glass_surface_with_tint(
    context: &mut PaintContext<'_>,
    rect: Rect,
    corners: impl Into<ShapeCorners>,
    base_color: Color,
    spec: GlassSpec,
    theme: &dyn Theme,
) {
    if rect.is_empty() {
        return;
    }
    let mut corners = corners.into();
    if spec.squircle.is_finite() && spec.squircle > 2.0 {
        corners = corners.with_squircle(spec.squircle);
    }

    let elevation = if spec.elevation.is_finite() && spec.elevation > 0.0 {
        spec.elevation
    } else {
        0.0
    };
    if elevation > 0.0 {
        context.draw_elevation(rect, corners, elevation, theme.shadow());
    }

    let blur_radius = if spec.blur_radius.is_finite() && spec.blur_radius > 0.0 {
        spec.blur_radius
    } else {
        0.0
    };
    if blur_radius > 0.0 {
        let refraction = if spec.refraction.is_finite() && spec.refraction > 0.0 {
            spec.refraction
        } else {
            0.0
        };
        let chromatic = if spec.chromatic.is_finite() && spec.chromatic > 0.0 {
            spec.chromatic
        } else {
            0.0
        };
        context.backdrop_glass(rect, corners, blur_radius, refraction, chromatic);
    }

    let tint_alpha = if spec.tint_alpha.is_finite() {
        spec.tint_alpha.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let tinted = tint_surface(base_color, theme.elevation_tint(elevation));
    let fill = tinted.with_alpha(tinted.alpha.min(tint_alpha));
    let specular = clamp_unit(spec.specular_alpha);
    if specular > 0.0 {
        // Fuse the translucent tint fill and vertical specular sheen into a
        // single cached `Arc<Gradient>` so each glass widget saves a full-rect
        // fill command/overdraw pass and hits the GPU gradient ramp cache.
        let base = if fill.alpha > 0.0 {
            fill
        } else {
            Color::TRANSPARENT
        };
        let sheen = cached_glass_sheen(base, specular);
        context.fill_rounded_gradient(rect, corners, sheen);
    } else if fill.alpha > 0.0 {
        context.fill_rounded_rect(rect, corners, fill);
    }

    let rim = clamp_unit(spec.border_highlight);
    if rim > 0.0 {
        paint_glass_rim(context, rect, corners, rim);
    }
}

const GLASS_SHEEN_CACHE_CAP: usize = 64;

fn srgb_to_linear_channel(channel: f32) -> f32 {
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb_channel(channel: f32) -> f32 {
    let clamped = channel.clamp(0.0, 1.0);
    if clamped <= 0.003_130_8 {
        clamped * 12.92
    } else {
        1.055 * clamped.powf(1.0 / 2.4) - 0.055
    }
}

fn white_over_fill(fill: Color, white_alpha: f32) -> Color {
    let sa = white_alpha.clamp(0.0, 1.0);
    let da = fill.alpha.clamp(0.0, 1.0);
    if da <= 0.0 {
        return Color::rgba(1.0, 1.0, 1.0, sa);
    }
    if sa <= 0.0 {
        return fill;
    }
    let out_a = sa + da * (1.0 - sa);
    let inv = 1.0 / out_a;
    let mix = |channel: f32| {
        let lin = sa + srgb_to_linear_channel(channel.clamp(0.0, 1.0)) * da * (1.0 - sa);
        linear_to_srgb_channel(lin * inv)
    };
    Color::rgba(mix(fill.red), mix(fill.green), mix(fill.blue), out_a)
}

fn cached_glass_sheen(fill: Color, specular: f32) -> std::sync::Arc<Gradient> {
    use std::cell::RefCell;
    use std::sync::Arc;

    type Key = [u32; 5];
    thread_local! {
        static CACHE: RefCell<Vec<(Key, Arc<Gradient>)>> = const { RefCell::new(Vec::new()) };
    }

    let key = [
        fill.red.to_bits(),
        fill.green.to_bits(),
        fill.blue.to_bits(),
        fill.alpha.to_bits(),
        specular.to_bits(),
    ];
    CACHE.with(|cache| {
        let mut entries = cache.borrow_mut();
        if let Some(pos) = entries.iter().position(|(k, _)| *k == key) {
            let entry = entries.remove(pos);
            let gradient = Arc::clone(&entry.1);
            entries.push(entry);
            return gradient;
        }
        let gradient = Arc::new(Gradient::linear(
            90.0,
            vec![
                GradientStop::new(0.0, white_over_fill(fill, specular)),
                GradientStop::new(0.42, white_over_fill(fill, specular * 0.22)),
                GradientStop::new(1.0, fill),
            ],
        ));
        if entries.len() >= GLASS_SHEEN_CACHE_CAP {
            entries.remove(0);
        }
        entries.push((key, Arc::clone(&gradient)));
        gradient
    })
}

/// Paints a crisp 1px inner bevel: bright perimeter highlight, stronger top
/// catch-light, and subtle bottom shade.
fn paint_glass_rim(
    context: &mut PaintContext<'_>,
    rect: Rect,
    corners: ShapeCorners,
    strength: f32,
) {
    let inset = 0.5;
    let width = rect.size.width() - inset * 2.0;
    let height = rect.size.height() - inset * 2.0;
    let Ok(inner_size) = Size::new(width, height) else {
        return;
    };
    if inner_size.width() <= 0.0 || inner_size.height() <= 0.0 {
        return;
    }
    let inner_rect = Rect::new(
        Point::new(rect.origin.x + inset, rect.origin.y + inset),
        inner_size,
    );
    let inner_corners = ShapeCorners {
        radii: corners.radii.expanded(-inset).floored(0.0),
        squircle: corners.squircle,
    };
    context.stroke_rounded_rect(
        inner_rect,
        inner_corners,
        1.0,
        Color::rgba(1.0, 1.0, 1.0, strength),
    );

    // Directional top catch-light and subtle bottom shade along the straight
    // horizontal spans between corner arcs.
    let top_left = rect.origin.x + corners.radii.top_left.max(inset);
    let top_right = rect.origin.x + rect.size.width() - corners.radii.top_right.max(inset);
    if top_right > top_left {
        let y = rect.origin.y + inset;
        context.draw_line(
            Point::new(top_left, y),
            Point::new(top_right, y),
            1.0,
            Color::rgba(1.0, 1.0, 1.0, (strength * 0.65).min(1.0)),
        );
    }

    let bottom_left = rect.origin.x + corners.radii.bottom_left.max(inset);
    let bottom_right = rect.origin.x + rect.size.width() - corners.radii.bottom_right.max(inset);
    if bottom_right > bottom_left {
        let y = rect.origin.y + rect.size.height() - inset;
        context.draw_line(
            Point::new(bottom_left, y),
            Point::new(bottom_right, y),
            1.0,
            Color::rgba(0.0, 0.0, 0.0, (strength * 0.35).min(1.0)),
        );
    }
}

/// Built-in dark color theme.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DarkTheme;

impl Theme for DarkTheme {
    fn background(&self) -> Color {
        Color::rgba8(15, 17, 23, 255)
    }

    fn surface(&self) -> Color {
        Color::rgba8(22, 26, 35, 255)
    }

    fn raised_surface(&self) -> Color {
        Color::rgba8(28, 34, 48, 255)
    }

    fn foreground(&self) -> Color {
        Color::rgba8(231, 235, 243, 255)
    }

    fn accent(&self) -> Color {
        Color::rgba8(124, 156, 255, 255)
    }

    fn accent_foreground(&self) -> Color {
        Color::rgba8(11, 16, 32, 255)
    }

    fn control_background(&self) -> Color {
        Color::rgba8(34, 42, 57, 255)
    }

    fn control_pressed_background(&self) -> Color {
        Color::rgba8(55, 66, 90, 255)
    }

    fn control_hover_background(&self) -> Color {
        Color::rgba8(43, 52, 70, 255)
    }

    fn border(&self) -> Color {
        Color::rgba8(44, 53, 72, 255)
    }

    fn shadow(&self) -> Color {
        // A blue-tinted shadow reads as depth on the dark palette instead of
        // the flat black hole a pure black tint produces.
        Color::rgba8(4, 8, 20, 128)
    }

    fn elevation_tint(&self, elevation: f32) -> Color {
        // The dark elevation overlay: the higher the surface, the more
        // foreground tint it carries, topping out at 16% above 24 px.
        const KNOTS: [(f32, f32); 10] = [
            (0.0, 0.0),
            (1.0, 0.05),
            (2.0, 0.07),
            (3.0, 0.08),
            (4.0, 0.09),
            (6.0, 0.11),
            (8.0, 0.12),
            (12.0, 0.14),
            (16.0, 0.15),
            (24.0, 0.16),
        ];
        if !elevation.is_finite() || elevation <= 0.0 {
            return Color::TRANSPARENT;
        }
        let height = elevation.min(24.0);
        let upper = KNOTS
            .iter()
            .position(|&(knot, _)| knot >= height)
            .unwrap_or(KNOTS.len() - 1);
        let lower = upper.saturating_sub(1);
        let (lo_height, lo_alpha) = KNOTS[lower];
        let (hi_height, hi_alpha) = KNOTS[upper];
        let span = hi_height - lo_height;
        let t = if span > 0.0 {
            (height - lo_height) / span
        } else {
            0.0
        };
        self.overlay(lo_alpha + (hi_alpha - lo_alpha) * t)
    }

    fn selection(&self) -> Color {
        Color::rgba8(124, 156, 255, 64)
    }

    fn muted_foreground(&self) -> Color {
        Color::rgba8(154, 166, 188, 255)
    }

    fn disabled_foreground(&self) -> Color {
        Color::rgba8(110, 121, 140, 255)
    }

    fn success(&self) -> Color {
        Color::rgba8(74, 222, 128, 255)
    }

    fn warning(&self) -> Color {
        Color::rgba8(251, 191, 36, 255)
    }

    fn danger(&self) -> Color {
        Color::rgba8(251, 113, 133, 255)
    }

    fn title_bar_background(&self) -> Color {
        Color::rgba8(17, 21, 29, 255)
    }

    fn title_bar_hover_background(&self) -> Color {
        Color::rgba8(32, 40, 56, 255)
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
        8.0
    }
}

/// Built-in light color theme.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LightTheme;

impl Theme for LightTheme {
    fn background(&self) -> Color {
        Color::rgba8(246, 247, 251, 255)
    }

    fn surface(&self) -> Color {
        // Slightly off-white so a pure-white raised card or menu still reads
        // as elevated above the panel surface.
        Color::rgba8(251, 252, 254, 255)
    }

    fn raised_surface(&self) -> Color {
        Color::rgba8(255, 255, 255, 255)
    }

    fn foreground(&self) -> Color {
        Color::rgba8(27, 31, 39, 255)
    }

    fn accent(&self) -> Color {
        Color::rgba8(37, 99, 235, 255)
    }

    fn accent_foreground(&self) -> Color {
        Color::WHITE
    }

    fn control_background(&self) -> Color {
        Color::rgba8(238, 241, 246, 255)
    }

    fn control_pressed_background(&self) -> Color {
        Color::rgba8(216, 223, 234, 255)
    }

    fn control_hover_background(&self) -> Color {
        Color::rgba8(228, 233, 242, 255)
    }

    fn border(&self) -> Color {
        Color::rgba8(213, 219, 230, 255)
    }

    fn shadow(&self) -> Color {
        Color::rgba8(22, 30, 50, 56)
    }

    fn selection(&self) -> Color {
        Color::rgba8(37, 99, 235, 64)
    }

    fn muted_foreground(&self) -> Color {
        Color::rgba8(98, 107, 122, 255)
    }

    fn disabled_foreground(&self) -> Color {
        Color::rgba8(150, 158, 170, 255)
    }

    fn success(&self) -> Color {
        Color::rgba8(22, 163, 74, 255)
    }

    fn warning(&self) -> Color {
        Color::rgba8(217, 119, 6, 255)
    }

    fn danger(&self) -> Color {
        Color::rgba8(220, 38, 38, 255)
    }

    fn title_bar_background(&self) -> Color {
        Color::rgba8(241, 243, 248, 255)
    }

    fn title_bar_hover_background(&self) -> Color {
        Color::rgba8(227, 232, 241, 255)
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
        8.0
    }
}

/// Appearance reported by a platform adapter.
///
/// `drawen-ui` has no platform dependency, so querying the operating system is
/// deliberately delegated to the platform adapter: it observes the desktop's
/// color scheme and delivers it through `WindowApplication::color_scheme_changed`.
/// The application creates a [`SystemTheme`] from the reported scheme with
/// [`SystemTheme::from_scheme`] and installs it again when the scheme changes.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SystemAppearance {
    /// Use the light palette.
    Light,
    /// Use the dark palette.
    #[default]
    Dark,
}

impl From<ColorSchemePreference> for SystemAppearance {
    fn from(preference: ColorSchemePreference) -> Self {
        match preference {
            ColorSchemePreference::Light => Self::Light,
            // Drawen's default appearance is dark; a desktop that expresses no
            // preference keeps it.
            ColorSchemePreference::Dark | ColorSchemePreference::NoPreference => Self::Dark,
        }
    }
}

/// Theme selected from the color scheme supplied by the operating system.
///
/// Without an environment palette every token comes from the built-in
/// [`LightTheme`] or [`DarkTheme`] palette. A desktop accent — the highlight
/// color the user picks in system settings — replaces the palette accent and
/// re-derives the whole accent family (selection, focus ring, dock highlights,
/// and a contrast-checked accent foreground) the same way the [`Theme`]
/// defaults do. A full [`SystemPalette`] — the environment's own theme, such
/// as an Omarchy or KDE color scheme — overrides the roles it reports and
/// leaves the rest to the same derivations, so the app renders in the
/// desktop's colors when the user wants that.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SystemTheme {
    appearance: SystemAppearance,
    accent: Option<Color>,
    palette: SystemPalette,
}

impl SystemTheme {
    /// Creates a system theme using the appearance reported by a platform adapter.
    #[must_use]
    pub const fn new(appearance: SystemAppearance) -> Self {
        Self {
            appearance,
            accent: None,
            palette: SystemPalette::new(),
        }
    }

    /// Creates a system theme from a desktop color scheme.
    ///
    /// A [`ColorSchemePreference::NoPreference`] keeps Drawen's default dark
    /// appearance. The scheme's full palette, when present, overrides the
    /// built-in roles; the palette accent wins over the scheme accent, and
    /// either overrides the built-in palette accent.
    #[must_use]
    pub fn from_scheme(scheme: &SystemColorScheme) -> Self {
        let palette = scheme.palette().unwrap_or_default();
        Self {
            appearance: scheme.preference().into(),
            accent: palette.accent.or(scheme.accent()),
            palette,
        }
    }

    /// Returns this theme with the desktop's accent color overriding the
    /// palette accent.
    #[must_use]
    pub const fn with_accent(mut self, accent: Color) -> Self {
        self.accent = Some(accent);
        self
    }

    /// Returns this theme with a full environment palette overriding the
    /// built-in roles it reports.
    #[must_use]
    pub const fn with_palette(mut self, palette: SystemPalette) -> Self {
        if let Some(accent) = palette.accent {
            self.accent = Some(accent);
        }
        self.palette = palette;
        self
    }

    /// Returns the currently selected system appearance.
    #[must_use]
    pub const fn appearance(self) -> SystemAppearance {
        self.appearance
    }

    /// Returns the environment palette this theme applies.
    #[must_use]
    pub const fn palette(&self) -> SystemPalette {
        self.palette
    }

    /// Updates this theme after the platform reports an appearance change.
    pub fn set_appearance(&mut self, appearance: SystemAppearance) {
        self.appearance = appearance;
    }

    /// Updates the desktop accent override; `None` restores the palette accent.
    pub fn set_accent(&mut self, accent: Option<Color>) {
        self.accent = accent;
    }

    /// Whether an environment palette supplies any role.
    const fn has_palette(&self) -> bool {
        !self.palette.is_empty()
    }
}

/// The readable ink on a system accent: whichever of white and the dark
/// palette's accent ink contrasts better against it (WCAG contrast ratio).
fn accent_ink(accent: Color) -> Color {
    let dark = Color::rgba8(11, 16, 32, 255);
    if accent.contrast_ratio(Color::WHITE) >= accent.contrast_ratio(dark) {
        Color::WHITE
    } else {
        dark
    }
}

impl Theme for SystemTheme {
    fn background(&self) -> Color {
        self.palette
            .background
            .unwrap_or_else(|| match self.appearance {
                SystemAppearance::Light => LightTheme.background(),
                SystemAppearance::Dark => DarkTheme.background(),
            })
    }

    fn foreground(&self) -> Color {
        self.palette
            .foreground
            .unwrap_or_else(|| match self.appearance {
                SystemAppearance::Light => LightTheme.foreground(),
                SystemAppearance::Dark => DarkTheme.foreground(),
            })
    }

    fn accent(&self) -> Color {
        self.accent.unwrap_or_else(|| match self.appearance {
            SystemAppearance::Light => LightTheme.accent(),
            SystemAppearance::Dark => DarkTheme.accent(),
        })
    }

    fn surface(&self) -> Color {
        self.palette
            .surface
            .unwrap_or_else(|| match self.appearance {
                SystemAppearance::Light => LightTheme.surface(),
                SystemAppearance::Dark => DarkTheme.surface(),
            })
    }

    fn raised_surface(&self) -> Color {
        self.palette
            .raised_surface
            .unwrap_or_else(|| match self.appearance {
                SystemAppearance::Light => LightTheme.raised_surface(),
                SystemAppearance::Dark => DarkTheme.raised_surface(),
            })
    }

    fn border(&self) -> Color {
        self.palette
            .border
            .unwrap_or_else(|| match self.appearance {
                SystemAppearance::Light => LightTheme.border(),
                SystemAppearance::Dark => DarkTheme.border(),
            })
    }

    fn focus_ring(&self) -> Color {
        // Same derivation as the Theme default, over the effective accent.
        if let Some(accent) = self.accent {
            return accent.with_alpha(accent.alpha * 0.7);
        }
        match self.appearance {
            SystemAppearance::Light => LightTheme.focus_ring(),
            SystemAppearance::Dark => DarkTheme.focus_ring(),
        }
    }

    fn shadow(&self) -> Color {
        match self.appearance {
            SystemAppearance::Light => LightTheme.shadow(),
            SystemAppearance::Dark => DarkTheme.shadow(),
        }
    }

    fn elevation_tint(&self, elevation: f32) -> Color {
        match self.appearance {
            SystemAppearance::Light => LightTheme.elevation_tint(elevation),
            SystemAppearance::Dark => DarkTheme.elevation_tint(elevation),
        }
    }

    fn accent_foreground(&self) -> Color {
        if let Some(ink) = self.palette.accent_foreground {
            return ink;
        }
        if let Some(accent) = self.accent {
            return accent_ink(accent);
        }
        match self.appearance {
            SystemAppearance::Light => LightTheme.accent_foreground(),
            SystemAppearance::Dark => DarkTheme.accent_foreground(),
        }
    }

    fn selection(&self) -> Color {
        if let Some(selection) = self.palette.selection {
            return selection;
        }
        // Same derivation as the Theme default, over the effective accent.
        if let Some(accent) = self.accent {
            return accent.with_alpha(0.24);
        }
        match self.appearance {
            SystemAppearance::Light => LightTheme.selection(),
            SystemAppearance::Dark => DarkTheme.selection(),
        }
    }

    fn disabled_foreground(&self) -> Color {
        self.palette
            .disabled_foreground
            .unwrap_or_else(|| match self.appearance {
                SystemAppearance::Light => LightTheme.disabled_foreground(),
                SystemAppearance::Dark => DarkTheme.disabled_foreground(),
            })
    }

    fn control_background(&self) -> Color {
        self.palette
            .control_background
            .unwrap_or_else(|| match self.appearance {
                SystemAppearance::Light => LightTheme.control_background(),
                SystemAppearance::Dark => DarkTheme.control_background(),
            })
    }

    fn control_pressed_background(&self) -> Color {
        // With an environment palette the interaction states derive from the
        // effective tokens, exactly like the Theme defaults, so they follow
        // the desktop's surfaces instead of the built-in ones.
        if self.has_palette() {
            let base = self.control_background();
            let overlay = self.overlay(0.12);
            return base.mix(overlay, overlay.alpha).with_alpha(base.alpha);
        }
        match self.appearance {
            SystemAppearance::Light => LightTheme.control_pressed_background(),
            SystemAppearance::Dark => DarkTheme.control_pressed_background(),
        }
    }

    fn control_hover_background(&self) -> Color {
        if self.has_palette() {
            let base = self.control_background();
            let overlay = self.overlay(0.08);
            return base.mix(overlay, overlay.alpha).with_alpha(base.alpha);
        }
        match self.appearance {
            SystemAppearance::Light => LightTheme.control_hover_background(),
            SystemAppearance::Dark => DarkTheme.control_hover_background(),
        }
    }

    fn muted_foreground(&self) -> Color {
        self.palette
            .muted_foreground
            .unwrap_or_else(|| match self.appearance {
                SystemAppearance::Light => LightTheme.muted_foreground(),
                SystemAppearance::Dark => DarkTheme.muted_foreground(),
            })
    }

    fn success(&self) -> Color {
        self.palette
            .success
            .unwrap_or_else(|| match self.appearance {
                SystemAppearance::Light => LightTheme.success(),
                SystemAppearance::Dark => DarkTheme.success(),
            })
    }

    fn warning(&self) -> Color {
        self.palette
            .warning
            .unwrap_or_else(|| match self.appearance {
                SystemAppearance::Light => LightTheme.warning(),
                SystemAppearance::Dark => DarkTheme.warning(),
            })
    }

    fn danger(&self) -> Color {
        self.palette
            .danger
            .unwrap_or_else(|| match self.appearance {
                SystemAppearance::Light => LightTheme.danger(),
                SystemAppearance::Dark => DarkTheme.danger(),
            })
    }

    fn title_bar_background(&self) -> Color {
        self.palette
            .title_bar_background
            .unwrap_or_else(|| match self.appearance {
                SystemAppearance::Light => LightTheme.title_bar_background(),
                SystemAppearance::Dark => DarkTheme.title_bar_background(),
            })
    }

    fn title_bar_foreground(&self) -> Color {
        match self.appearance {
            SystemAppearance::Light => LightTheme.title_bar_foreground(),
            SystemAppearance::Dark => DarkTheme.title_bar_foreground(),
        }
    }

    fn title_bar_hover_background(&self) -> Color {
        if self.has_palette() {
            return self.control_hover_background();
        }
        match self.appearance {
            SystemAppearance::Light => LightTheme.title_bar_hover_background(),
            SystemAppearance::Dark => DarkTheme.title_bar_hover_background(),
        }
    }

    fn control_padding(&self) -> Insets {
        match self.appearance {
            SystemAppearance::Light => LightTheme.control_padding(),
            SystemAppearance::Dark => DarkTheme.control_padding(),
        }
    }

    fn spacing(&self) -> f32 {
        match self.appearance {
            SystemAppearance::Light => LightTheme.spacing(),
            SystemAppearance::Dark => DarkTheme.spacing(),
        }
    }

    fn font_size(&self) -> f32 {
        match self.appearance {
            SystemAppearance::Light => LightTheme.font_size(),
            SystemAppearance::Dark => DarkTheme.font_size(),
        }
    }

    fn corner_radius(&self) -> f32 {
        match self.appearance {
            SystemAppearance::Light => LightTheme.corner_radius(),
            SystemAppearance::Dark => DarkTheme.corner_radius(),
        }
    }
}

/// Opt-in frosted/liquid glass wrapper around any [`Theme`].
///
/// `GlassTheme` keeps the wrapped palette's colors, typography, and spacing
/// intact while enabling Kawase [`Theme::backdrop_blur`], translucent
/// [`Theme::surface`] / [`Theme::raised_surface`] fills, larger squircle-ready
/// corners, and [`Theme::glass_material`] so raised widgets (`Card`, `Dialog`,
/// `ToastHost`, `Menu`, `DropdownPopup`, `CommandPalette`, `Tooltip`,
/// `Sidebar`, `NavigationRail`) paint frosted glass with specular sheen and
/// inner rim highlights.
///
/// The built-in [`DarkTheme`], [`LightTheme`], and [`SystemTheme`] stay opaque
/// and untouched unless explicitly wrapped in `GlassTheme`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlassTheme<T> {
    inner: T,
    spec: GlassSpec,
    background_alpha: f32,
    surface_alpha: f32,
    min_corner_radius: f32,
    corner_radius: Option<f32>,
}

impl<T> GlassTheme<T> {
    /// Wraps `inner` in a balanced frosted-glass preset (`GlassSpec::FROSTED`,
    /// 18 px blur, squircle 3.4, corners at least 12 px).
    #[must_use]
    pub const fn frosted(inner: T) -> Self {
        Self {
            inner,
            spec: GlassSpec::FROSTED,
            background_alpha: 1.0,
            surface_alpha: 0.70,
            min_corner_radius: 12.0,
            corner_radius: None,
        }
    }

    /// Wraps `inner` in a high-clarity liquid-glass preset (`GlassSpec::CRYSTAL`,
    /// 26 px blur, squircle 4.0, corners at least 16 px).
    #[must_use]
    pub const fn liquid(inner: T) -> Self {
        Self {
            inner,
            spec: GlassSpec::CRYSTAL,
            background_alpha: 1.0,
            surface_alpha: 0.54,
            min_corner_radius: 16.0,
            corner_radius: None,
        }
    }

    /// Wraps `inner` in an understated frosted preset (`GlassSpec::SUBTLE`,
    /// 10 px blur, squircle 3.0, corners at least 10 px).
    #[must_use]
    pub const fn subtle(inner: T) -> Self {
        Self {
            inner,
            spec: GlassSpec::SUBTLE,
            background_alpha: 1.0,
            surface_alpha: 0.80,
            min_corner_radius: 10.0,
            corner_radius: None,
        }
    }

    /// Wraps `inner` with a custom [`GlassSpec`].
    #[must_use]
    pub const fn with_spec(inner: T, spec: GlassSpec) -> Self {
        Self {
            inner,
            spec,
            background_alpha: 1.0,
            surface_alpha: clamp_unit(spec.tint_alpha + 0.08),
            min_corner_radius: 0.0,
            corner_radius: None,
        }
    }

    /// Overrides the glass material specification.
    #[must_use]
    pub const fn with_material(mut self, spec: GlassSpec) -> Self {
        self.spec = spec;
        self
    }

    /// Overrides the alpha applied to [`Theme::background`] for transparent
    /// windows (`WindowOptions::with_transparent(true)`).
    ///
    /// Defaults to `1.0` so opaque windows stay solid unless opted in.
    #[must_use]
    pub const fn with_background_alpha(mut self, alpha: f32) -> Self {
        self.background_alpha = clamp_unit(alpha);
        self
    }

    /// Overrides the alpha applied to [`Theme::surface`] panels.
    #[must_use]
    pub const fn with_surface_alpha(mut self, alpha: f32) -> Self {
        self.surface_alpha = clamp_unit(alpha);
        self
    }

    /// Overrides the base corner radius in logical pixels.
    #[must_use]
    pub const fn with_corner_radius(mut self, radius: f32) -> Self {
        self.corner_radius = Some(if radius.is_finite() && radius > 0.0 {
            radius
        } else {
            0.0
        });
        self
    }

    /// Returns a reference to the wrapped base theme.
    #[must_use]
    pub const fn inner(&self) -> &T {
        &self.inner
    }

    /// Returns a mutable reference to the wrapped base theme.
    pub fn inner_mut(&mut self) -> &mut T {
        &mut self.inner
    }

    /// Returns the active [`GlassSpec`].
    #[must_use]
    pub const fn material(&self) -> GlassSpec {
        self.spec
    }
}

impl<T: Theme> Theme for GlassTheme<T> {
    fn background(&self) -> Color {
        let base = self.inner.background();
        base.with_alpha(base.alpha * self.background_alpha)
    }

    fn foreground(&self) -> Color {
        self.inner.foreground()
    }

    fn accent(&self) -> Color {
        self.inner.accent()
    }

    fn surface(&self) -> Color {
        let base = self.inner.surface();
        base.with_alpha(base.alpha * self.surface_alpha)
    }

    fn raised_surface(&self) -> Color {
        let base = self.inner.raised_surface();
        base.with_alpha(base.alpha * clamp_unit(self.spec.tint_alpha))
    }

    fn border(&self) -> Color {
        let base = self.inner.border();
        let highlight = self.inner.foreground();
        let rim = clamp_unit(self.spec.border_highlight);
        base.mix(highlight, (rim * 0.6).min(0.4))
            .with_alpha((0.28 + rim * 0.6).min(0.75))
    }

    fn focus_ring(&self) -> Color {
        self.inner.focus_ring()
    }

    fn focus_style(&self) -> FocusStyle {
        self.inner.focus_style()
    }

    fn shadow(&self) -> Color {
        self.inner.shadow()
    }

    fn shadow_color(&self) -> Color {
        self.inner.shadow_color()
    }

    fn elevation_tint(&self, elevation: f32) -> Color {
        self.inner.elevation_tint(elevation)
    }

    fn scrim(&self) -> Color {
        self.inner.scrim()
    }

    fn backdrop_blur(&self) -> f32 {
        self.spec.blur_radius
    }

    fn surface_alpha(&self) -> f32 {
        self.surface_alpha
    }

    fn glass_material(&self) -> GlassSpec {
        self.spec
    }

    fn accent_foreground(&self) -> Color {
        self.inner.accent_foreground()
    }

    fn selection(&self) -> Color {
        self.inner.selection()
    }

    fn disabled_foreground(&self) -> Color {
        self.inner.disabled_foreground()
    }

    fn muted_foreground(&self) -> Color {
        self.inner.muted_foreground()
    }

    fn success(&self) -> Color {
        self.inner.success()
    }

    fn warning(&self) -> Color {
        self.inner.warning()
    }

    fn danger(&self) -> Color {
        self.inner.danger()
    }

    fn dock_splitter(&self) -> Color {
        self.inner.dock_splitter()
    }

    fn dock_splitter_hover(&self) -> Color {
        self.inner.dock_splitter_hover()
    }

    fn dock_tab_hover(&self) -> Color {
        self.inner.dock_tab_hover()
    }

    fn dock_drop_preview(&self) -> Color {
        self.inner.dock_drop_preview()
    }

    fn dock_missing(&self) -> Color {
        self.inner.dock_missing()
    }

    fn title_bar_background(&self) -> Color {
        let base = self.inner.title_bar_background();
        base.with_alpha(base.alpha * self.surface_alpha)
    }

    fn title_bar_foreground(&self) -> Color {
        self.inner.title_bar_foreground()
    }

    fn title_bar_hover_background(&self) -> Color {
        self.inner.title_bar_hover_background()
    }

    fn control_background(&self) -> Color {
        self.inner.control_background()
    }

    fn control_pressed_background(&self) -> Color {
        self.inner.control_pressed_background()
    }

    fn control_hover_background(&self) -> Color {
        self.inner.control_hover_background()
    }

    fn control_padding(&self) -> Insets {
        self.inner.control_padding()
    }

    fn spacing(&self) -> f32 {
        self.inner.spacing()
    }

    fn font_size(&self) -> f32 {
        self.inner.font_size()
    }

    fn font_family(&self) -> Option<&str> {
        self.inner.font_family()
    }

    fn font_weight(&self) -> FontWeight {
        self.inner.font_weight()
    }

    fn font_style(&self) -> FontStyle {
        self.inner.font_style()
    }

    fn corner_radius(&self) -> f32 {
        self.corner_radius
            .unwrap_or_else(|| self.inner.corner_radius().max(self.min_corner_radius))
    }

    fn row_height(&self) -> f32 {
        self.inner.row_height()
    }

    fn header_height(&self) -> f32 {
        self.inner.header_height()
    }

    fn animation_duration(&self) -> Duration {
        self.inner.animation_duration()
    }

    fn motion_curve(&self) -> Easing {
        self.inner.motion_curve()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use drawen_core::{Color, ColorSchemePreference, Insets, SystemColorScheme, SystemPalette};
    use drawen_render::Easing;

    use super::{DarkTheme, LightTheme, SystemAppearance, SystemTheme, Theme};

    #[test]
    fn built_in_palettes_have_distinct_surfaces() {
        assert_ne!(DarkTheme.background(), LightTheme.background());
        assert_ne!(DarkTheme.surface(), DarkTheme.background());
        assert_ne!(LightTheme.surface(), LightTheme.background());
        assert_ne!(LightTheme.raised_surface(), LightTheme.surface());
        assert_ne!(DarkTheme.raised_surface(), DarkTheme.surface());
        assert_eq!(DarkTheme.foreground(), Color::rgba8(231, 235, 243, 255));
        assert_eq!(DarkTheme.accent_foreground(), Color::rgba8(11, 16, 32, 255));
        assert!(LightTheme.shadow().alpha < DarkTheme.shadow().alpha);
        // The dark shadow is a blue tint, not pure black.
        assert!(DarkTheme.shadow().blue > DarkTheme.shadow().red);
    }

    #[test]
    fn default_control_states_composite_foreground_overlays() {
        struct MinimalTheme;
        impl Theme for MinimalTheme {
            fn background(&self) -> Color {
                Color::rgba8(20, 24, 32, 255)
            }
            fn foreground(&self) -> Color {
                Color::rgba8(220, 228, 240, 255)
            }
            fn accent(&self) -> Color {
                Color::rgba8(90, 140, 250, 255)
            }
            fn spacing(&self) -> f32 {
                8.0
            }
            fn font_size(&self) -> f32 {
                14.0
            }
            fn corner_radius(&self) -> f32 {
                6.0
            }
        }

        let theme = MinimalTheme;
        let base = theme.control_background();
        let hover = theme.control_hover_background();
        let pressed = theme.control_pressed_background();
        assert_eq!(hover, base.mix(theme.foreground(), 0.08));
        assert_eq!(pressed, base.mix(theme.foreground(), 0.12));
        assert_ne!(hover, base);
        assert_ne!(pressed, hover);
        // On a dark palette the overlays brighten the control surface.
        assert!(hover.red > base.red);
        assert!(pressed.red > hover.red);
    }

    #[test]
    fn system_theme_tracks_the_reported_appearance() {
        let mut theme = SystemTheme::new(SystemAppearance::Light);
        assert_eq!(theme.background(), LightTheme.background());

        theme.set_appearance(SystemAppearance::Dark);
        assert_eq!(theme.appearance(), SystemAppearance::Dark);
        assert_eq!(theme.background(), DarkTheme.background());
    }

    #[test]
    fn system_theme_from_scheme_maps_preference_and_accent() {
        let accent = Color::rgb(0.2, 0.4, 0.8);
        let scheme = SystemColorScheme::new(ColorSchemePreference::Light).with_accent(accent);
        let theme = SystemTheme::from_scheme(&scheme);
        assert_eq!(theme.appearance(), SystemAppearance::Light);
        assert_eq!(theme.background(), LightTheme.background());
        assert_eq!(theme.accent(), accent);

        // No preference keeps Drawen's default dark appearance; a scheme
        // without an accent keeps the palette accent.
        let bare = SystemTheme::from_scheme(&SystemColorScheme::default());
        assert_eq!(bare.appearance(), SystemAppearance::Dark);
        assert_eq!(bare.accent(), DarkTheme.accent());
    }

    #[test]
    fn system_accent_rederives_the_accent_family() {
        let accent = Color::rgb(0.9, 0.3, 0.2);
        let mut theme = SystemTheme::new(SystemAppearance::Dark).with_accent(accent);
        assert_eq!(theme.accent(), accent);
        assert_eq!(theme.selection(), accent.with_alpha(0.24));
        assert_eq!(theme.focus_ring(), accent.with_alpha(accent.alpha * 0.7));
        assert_eq!(theme.dock_splitter_hover(), accent);
        assert_eq!(theme.dock_drop_preview(), accent.with_alpha(0.18));
        // The ink is the better-contrasting of white and the dark palette ink,
        // and reads comfortably on this accent.
        let ink = theme.accent_foreground();
        let dark_ink = Color::rgba8(11, 16, 32, 255);
        assert!(ink == Color::WHITE || ink == dark_ink);
        assert!(accent.contrast_ratio(ink) >= accent.contrast_ratio(Color::WHITE));
        assert!(accent.contrast_ratio(ink) >= accent.contrast_ratio(dark_ink));
        assert!(accent.contrast_ratio(ink) >= 4.5);
        // Surfaces stay with the appearance palette.
        assert_eq!(theme.background(), DarkTheme.background());

        theme.set_accent(None);
        assert_eq!(theme.accent(), DarkTheme.accent());
        assert_eq!(theme.selection(), DarkTheme.selection());
        assert_eq!(theme.focus_ring(), DarkTheme.focus_ring());
        assert_eq!(theme.accent_foreground(), DarkTheme.accent_foreground());
    }

    #[test]
    fn system_theme_without_accent_matches_the_palettes() {
        for (appearance, palette) in [
            (SystemAppearance::Light, &LightTheme as &dyn Theme),
            (SystemAppearance::Dark, &DarkTheme as &dyn Theme),
        ] {
            let theme = SystemTheme::new(appearance);
            assert_eq!(theme.accent(), palette.accent());
            assert_eq!(theme.accent_foreground(), palette.accent_foreground());
            assert_eq!(theme.selection(), palette.selection());
            assert_eq!(theme.focus_ring(), palette.focus_ring());
        }
    }

    #[test]
    fn environment_palette_overrides_the_builtin_roles() {
        let palette = SystemPalette {
            background: Some(Color::rgb(0.094, 0.102, 0.122)),
            surface: Some(Color::rgb(0.125, 0.137, 0.165)),
            foreground: Some(Color::rgb(0.725, 0.745, 0.776)),
            accent: Some(Color::rgb(0.678, 0.133, 0.133)),
            border: Some(Color::rgba8(0x4b, 0x51, 0x5b, 255)),
            selection: Some(Color::rgb(0.169, 0.184, 0.216)),
            muted_foreground: Some(Color::rgb(0.561, 0.580, 0.612)),
            danger: Some(Color::rgb(1.0, 0.361, 0.361)),
            title_bar_background: Some(Color::rgb(0.063, 0.071, 0.086)),
            ..SystemPalette::new()
        };
        let scheme = SystemColorScheme::new(ColorSchemePreference::Dark).with_palette(palette);
        let theme = SystemTheme::from_scheme(&scheme);
        assert_eq!(theme.background(), palette.background.expect("background"));
        assert_eq!(theme.surface(), palette.surface.expect("surface"));
        assert_eq!(theme.foreground(), palette.foreground.expect("foreground"));
        assert_eq!(theme.accent(), palette.accent.expect("accent"));
        assert_eq!(theme.border(), palette.border.expect("border"));
        assert_eq!(theme.selection(), palette.selection.expect("selection"));
        assert_eq!(
            theme.muted_foreground(),
            palette.muted_foreground.expect("muted")
        );
        assert_eq!(theme.danger(), palette.danger.expect("danger"));
        assert_eq!(
            theme.title_bar_background(),
            palette.title_bar_background.expect("title bar")
        );
        // Unreported roles keep the appearance palette's values.
        assert_eq!(theme.raised_surface(), DarkTheme.raised_surface());
        assert_eq!(theme.success(), DarkTheme.success());
        assert_eq!(theme.spacing(), DarkTheme.spacing());
    }

    #[test]
    fn palette_interaction_states_derive_from_its_surfaces() {
        let base = Color::rgb(0.125, 0.137, 0.165);
        let foreground = Color::rgb(0.725, 0.745, 0.776);
        let palette = SystemPalette {
            control_background: Some(base),
            foreground: Some(foreground),
            ..SystemPalette::new()
        };
        let theme = SystemTheme::from_scheme(
            &SystemColorScheme::new(ColorSchemePreference::Dark).with_palette(palette),
        );
        let hover_overlay = foreground.with_alpha(0.08);
        let pressed_overlay = foreground.with_alpha(0.12);
        assert_eq!(
            theme.control_hover_background(),
            base.mix(hover_overlay, 0.08).with_alpha(base.alpha)
        );
        assert_eq!(
            theme.control_pressed_background(),
            base.mix(pressed_overlay, 0.12).with_alpha(base.alpha)
        );
        assert_eq!(
            theme.title_bar_hover_background(),
            theme.control_hover_background()
        );
    }

    #[test]
    fn palette_accent_wins_over_the_scheme_accent() {
        let palette_accent = Color::rgb(0.678, 0.133, 0.133);
        let palette = SystemPalette {
            accent: Some(palette_accent),
            ..SystemPalette::new()
        };
        let scheme = SystemColorScheme::new(ColorSchemePreference::Dark)
            .with_accent(Color::rgb(0.2, 0.4, 0.8))
            .with_palette(palette);
        let theme = SystemTheme::from_scheme(&scheme);
        assert_eq!(theme.accent(), palette_accent);
        assert_eq!(theme.selection(), palette_accent.with_alpha(0.24));
        assert_eq!(theme.focus_ring(), palette_accent.with_alpha(0.7));
    }

    #[test]
    fn an_empty_palette_keeps_the_builtin_derivations() {
        let scheme =
            SystemColorScheme::new(ColorSchemePreference::Light).with_palette(SystemPalette::new());
        let theme = SystemTheme::from_scheme(&scheme);
        let plain = SystemTheme::new(SystemAppearance::Light);
        assert_eq!(theme.background(), plain.background());
        assert_eq!(
            theme.control_hover_background(),
            plain.control_hover_background()
        );
        assert_eq!(
            theme.control_pressed_background(),
            plain.control_pressed_background()
        );
        assert_eq!(
            theme.title_bar_hover_background(),
            plain.title_bar_hover_background()
        );
    }

    #[test]
    fn built_in_controls_use_comfortable_padding_and_corners() {
        assert_eq!(
            LightTheme.control_padding(),
            Insets::new(7.0, 12.0, 7.0, 12.0)
        );
        assert_eq!(
            DarkTheme.control_padding(),
            Insets::new(7.0, 12.0, 7.0, 12.0)
        );
        assert!((DarkTheme.corner_radius() - 8.0).abs() < f32::EPSILON);
    }

    #[test]
    fn token_scales_derive_from_the_base_values() {
        assert!((DarkTheme.spacing_xs() - 4.0).abs() < f32::EPSILON);
        assert!((DarkTheme.spacing_sm() - 8.0).abs() < f32::EPSILON);
        assert!((DarkTheme.spacing_md() - 12.0).abs() < f32::EPSILON);
        assert!((DarkTheme.spacing_lg() - 16.0).abs() < f32::EPSILON);
        assert!((DarkTheme.spacing_xl() - 24.0).abs() < f32::EPSILON);
        assert!((DarkTheme.corner_radius_sm() - 4.0).abs() < f32::EPSILON);
        assert!((DarkTheme.corner_radius_md() - 8.0).abs() < f32::EPSILON);
        assert!((DarkTheme.corner_radius_lg() - 12.0).abs() < f32::EPSILON);
        assert!((DarkTheme.corner_radius_xl() - 16.0).abs() < f32::EPSILON);
        assert!(DarkTheme.corner_radius_pill() > 1000.0);
        assert!((DarkTheme.font_size_sm() - 12.0).abs() < f32::EPSILON);
        assert!((DarkTheme.font_size_md() - 14.0).abs() < f32::EPSILON);
        assert!((DarkTheme.font_size_lg() - 16.0).abs() < f32::EPSILON);
        assert!((DarkTheme.font_size_xl() - 20.0).abs() < f32::EPSILON);
        assert!((DarkTheme.font_size_xxl() - 24.0).abs() < f32::EPSILON);
        assert!((DarkTheme.letter_spacing_tight() + 0.28).abs() < 1e-6);
        assert!((DarkTheme.letter_spacing_normal()).abs() < f32::EPSILON);
        assert!((DarkTheme.letter_spacing_wide() - 0.7).abs() < 1e-6);
        assert_eq!(DarkTheme.motion_fast(), Duration::from_millis(70));
        assert_eq!(DarkTheme.motion_normal(), Duration::from_millis(140));
        assert_eq!(DarkTheme.motion_slow(), Duration::from_millis(280));
        assert_eq!(DarkTheme.motion_curve(), Easing::MICRO);
        assert_eq!(LightTheme.motion_curve(), DarkTheme.motion_curve());
        assert_eq!(DarkTheme.shadow_color(), Color::rgba(0.0, 0.0, 0.0, 0.22));
        assert_ne!(DarkTheme.shadow_color(), DarkTheme.shadow());
        assert_eq!(
            DarkTheme.shadow_subtle().alpha,
            DarkTheme.shadow().alpha * 0.5
        );
        assert_eq!(
            DarkTheme.shadow_strong().alpha,
            (DarkTheme.shadow().alpha * 1.5).min(1.0)
        );
    }

    #[test]
    fn overlay_tints_with_the_foreground_color() {
        let foreground = DarkTheme.foreground();
        let overlay = DarkTheme.overlay(0.08);
        assert_eq!(overlay.red, foreground.red);
        assert_eq!(overlay.green, foreground.green);
        assert_eq!(overlay.blue, foreground.blue);
        assert_eq!(overlay.alpha, 0.08);
        assert_eq!(DarkTheme.overlay(2.0).alpha, 1.0);
        assert_eq!(DarkTheme.overlay(-1.0).alpha, 0.0);
    }

    #[test]
    fn glass_tokens_default_to_solid_and_derive_when_opted_in() {
        struct FrostedTheme;
        impl Theme for FrostedTheme {
            fn background(&self) -> Color {
                DarkTheme.background()
            }
            fn foreground(&self) -> Color {
                DarkTheme.foreground()
            }
            fn accent(&self) -> Color {
                DarkTheme.accent()
            }
            fn spacing(&self) -> f32 {
                DarkTheme.spacing()
            }
            fn font_size(&self) -> f32 {
                DarkTheme.font_size()
            }
            fn corner_radius(&self) -> f32 {
                DarkTheme.corner_radius()
            }
            fn backdrop_blur(&self) -> f32 {
                16.0
            }
            fn surface_alpha(&self) -> f32 {
                0.65
            }
        }

        assert!((DarkTheme.surface_alpha() - 1.0).abs() <= f32::EPSILON);
        assert_eq!(DarkTheme.glass_material(), super::GlassSpec::SOLID);
        assert_eq!(LightTheme.glass_material(), super::GlassSpec::SOLID);

        let spec = FrostedTheme.glass_material();
        assert!((spec.blur_radius - 16.0).abs() <= f32::EPSILON);
        assert!((spec.tint_alpha - 0.65).abs() <= f32::EPSILON);
        assert!(spec.border_highlight > 0.0);
        assert!(spec.specular_alpha > 0.0);
        assert!(spec.squircle > 2.0);
    }

    #[test]
    fn paint_glass_surface_solid_records_only_the_fill() {
        let mut list = drawen_render::DisplayList::new();
        let rect = super::Rect::new(
            super::Point::new(10.0, 20.0),
            super::Size::new(120.0, 80.0).expect("valid size"),
        );
        super::paint_glass_surface(
            &mut drawen_render::PaintContext::new(&mut list),
            rect,
            12.0,
            super::GlassSpec::SOLID,
            &DarkTheme,
        );
        assert!(matches!(
            list.commands(),
            [drawen_render::DisplayCommand::FillRoundedRect {
                rect: painted,
                corners,
                color,
            }] if *painted == rect
                && corners.radii == drawen_core::CornerRadii::all(12.0)
                && (corners.squircle - 2.0).abs() <= f32::EPSILON
                && *color == DarkTheme.raised_surface()
        ));
    }

    #[test]
    fn paint_glass_surface_records_elevation_blur_tint_specular_and_rim_in_order() {
        let mut list = drawen_render::DisplayList::new();
        let rect = super::Rect::new(
            super::Point::new(0.0, 0.0),
            super::Size::new(160.0, 96.0).expect("valid size"),
        );
        let spec = super::GlassSpec::FROSTED;
        super::paint_glass_surface(
            &mut drawen_render::PaintContext::new(&mut list),
            rect,
            14.0,
            spec,
            &DarkTheme,
        );

        let commands = list.commands();
        // 3 elevation shadows -> 1 backdrop blur -> 1 fused tint+specular
        // gradient -> 1 inner rim stroke -> 2 top/bottom rim lines
        assert_eq!(commands.len(), 8);
        for shadow in &commands[0..3] {
            assert!(matches!(
                shadow,
                drawen_render::DisplayCommand::Shadow { corners, .. }
                    if (corners.squircle - spec.squircle).abs() <= f32::EPSILON
            ));
        }
        assert!(matches!(
            commands[3],
            drawen_render::DisplayCommand::BackdropBlur {
                bounds,
                corners,
                radius,
                ..
            } if bounds == rect
                && (corners.squircle - spec.squircle).abs() <= f32::EPSILON
                && (radius - spec.blur_radius).abs() <= f32::EPSILON
        ));
        let expected_fill = super::tint_surface(
            DarkTheme.raised_surface(),
            DarkTheme.elevation_tint(spec.elevation),
        )
        .with_alpha(spec.tint_alpha);
        let drawen_render::DisplayCommand::FillGradient {
            corners, gradient, ..
        } = &commands[4]
        else {
            panic!("expected fused tint+specular FillGradient at index 4");
        };
        assert!((corners.squircle - spec.squircle).abs() <= f32::EPSILON);
        assert_eq!(
            gradient.stops().last().expect("bottom stop").color,
            expected_fill
        );
        assert!(matches!(
            commands[5],
            drawen_render::DisplayCommand::StrokeRoundedRect { corners, width, .. }
                if (corners.squircle - spec.squircle).abs() <= f32::EPSILON
                    && (width - 1.0).abs() <= f32::EPSILON
        ));
        assert!(matches!(
            commands[6],
            drawen_render::DisplayCommand::DrawLine { .. }
        ));
        assert!(matches!(
            commands[7],
            drawen_render::DisplayCommand::DrawLine { .. }
        ));

        // Repeated calls with the same tint and specular share the cached
        // `Arc<Gradient>` identity so GPU ramp caches hit.
        let mut second = drawen_render::DisplayList::new();
        super::paint_glass_surface(
            &mut drawen_render::PaintContext::new(&mut second),
            rect,
            14.0,
            spec,
            &DarkTheme,
        );
        let drawen_render::DisplayCommand::FillGradient {
            gradient: second_gradient,
            ..
        } = &second.commands()[4]
        else {
            panic!("expected FillGradient");
        };
        assert!(std::sync::Arc::ptr_eq(gradient, second_gradient));
    }

    #[test]
    fn glass_theme_presets_configure_blur_translucency_corners_and_material() {
        let frosted = super::GlassTheme::frosted(DarkTheme);
        let liquid = super::GlassTheme::liquid(LightTheme);

        assert_eq!(frosted.background(), DarkTheme.background());
        assert_eq!(frosted.foreground(), DarkTheme.foreground());
        assert_eq!(frosted.accent(), DarkTheme.accent());
        assert!(frosted.backdrop_blur() > 0.0);
        assert!(frosted.surface().alpha < 1.0);
        assert!(frosted.raised_surface().alpha < 1.0);
        assert!(frosted.corner_radius() >= 12.0);
        assert!(frosted.glass_material().is_glass());

        assert!(liquid.backdrop_blur() > frosted.backdrop_blur());
        assert!(liquid.surface().alpha < frosted.surface().alpha);
        assert!(liquid.corner_radius() >= 16.0);
        assert!(liquid.glass_material().squircle > frosted.glass_material().squircle);

        let custom = frosted.with_corner_radius(20.0);
        assert!((custom.corner_radius() - 20.0).abs() <= f32::EPSILON);
    }
}
