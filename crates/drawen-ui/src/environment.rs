use std::{cell::RefCell, collections::HashMap, rc::Rc, sync::Arc};

use drawen_render::{DEFAULT_DPI, Font, FontdueTextShaper, TextShaper};

use crate::{DssError, DssStyle, LightTheme, StyleSheet, StyleTarget, Theme};

struct SharedUiContextInner {
    theme: Arc<dyn Theme>,
    stylesheet: Option<StyleSheet>,
    shaper: FontdueTextShaper,
    locale: String,
    animations_enabled: bool,
    revision: u64,
}

/// Process-wide shared UI services ([`Theme`], [`StyleSheet`], and
/// [`FontdueTextShaper`] with its [`drawen_render::FontDatabase`] and text
/// layout cache) shared across multiple independent [`crate::UiRuntime`]s.
///
/// Desktop shells host several surfaces in one process (top bars per monitor,
/// launcher, notifications, OSD, lockscreen). Creating each surface from one
/// [`SharedUiContext`] keeps a single `FontDatabase` and layout cache in memory
/// and lets live theme updates (for example from Omarchy `colors.toml`)
/// propagate to every runtime in O(1) via [`crate::UiRuntime::sync_shared`].
#[derive(Clone)]
pub struct SharedUiContext {
    inner: Rc<RefCell<SharedUiContextInner>>,
}

impl SharedUiContext {
    /// Creates a shared context with `theme` and Drawen's bundled text shaper.
    #[must_use]
    pub fn new(theme: impl Theme + 'static) -> Self {
        Self::with_shaper(theme, FontdueTextShaper::bundled())
    }

    /// Creates a shared context with `theme` and an explicit
    /// [`FontdueTextShaper`] (for example [`FontdueTextShaper::multilingual`]
    /// or one populated with custom system fonts).
    #[must_use]
    pub fn with_shaper(theme: impl Theme + 'static, shaper: FontdueTextShaper) -> Self {
        Self {
            inner: Rc::new(RefCell::new(SharedUiContextInner {
                theme: Arc::new(theme),
                stylesheet: None,
                shaper,
                locale: "und".to_owned(),
                animations_enabled: true,
                revision: 1,
            })),
        }
    }

    /// Replaces the shared theme and bumps the revision so synced runtimes
    /// restyle on their next check.
    pub fn set_theme(&self, theme: impl Theme + 'static) {
        self.set_theme_arc(Arc::new(theme));
    }

    /// Replaces the shared theme from an existing [`Arc<dyn Theme>`].
    pub fn set_theme_arc(&self, theme: Arc<dyn Theme>) {
        let mut inner = self.inner.borrow_mut();
        inner.theme = theme;
        inner.revision = inner.revision.saturating_add(1);
    }

    /// Installs or clears the shared DSS stylesheet.
    pub fn set_stylesheet(&self, stylesheet: Option<StyleSheet>) {
        let mut inner = self.inner.borrow_mut();
        inner.stylesheet = stylesheet;
        inner.revision = inner.revision.saturating_add(1);
    }

    /// Updates the shared locale tag on the shared text shaper.
    pub fn set_locale(&self, locale: impl Into<String>) {
        let locale = locale.into();
        let mut inner = self.inner.borrow_mut();
        if inner.locale == locale {
            return;
        }
        inner.shaper.set_locale(Some(&locale));
        inner.locale = locale;
        inner.revision = inner.revision.saturating_add(1);
    }

    /// Enables or disables interaction animations across all synced runtimes.
    pub fn set_animations_enabled(&self, enabled: bool) {
        let mut inner = self.inner.borrow_mut();
        if inner.animations_enabled == enabled {
            return;
        }
        inner.animations_enabled = enabled;
        inner.revision = inner.revision.saturating_add(1);
    }

    /// Switches the shared shaper to bundled fonts with lazy system font fallback.
    pub fn use_system_fallback_fonts(&self) {
        let mut inner = self.inner.borrow_mut();
        let mut shaper = FontdueTextShaper::multilingual();
        shaper.set_locale(Some(&inner.locale));
        inner.shaper = shaper;
        inner.revision = inner.revision.saturating_add(1);
    }

    /// Returns a shared handle to the active theme.
    #[must_use]
    pub fn theme(&self) -> Arc<dyn Theme> {
        Arc::clone(&self.inner.borrow().theme)
    }

    /// Returns a cheap clone of the shared [`FontdueTextShaper`] (sharing its
    /// `FontDatabase` and layout cache behind `Arc`).
    #[must_use]
    pub fn shaper(&self) -> FontdueTextShaper {
        self.inner.borrow().shaper.clone()
    }

    /// Monotonic revision counter bumped on every theme/stylesheet/locale/motion change.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.inner.borrow().revision
    }

    /// Builds a [`UiEnvironment`] backed by this shared context's theme,
    /// stylesheet, and font/layout caches.
    #[must_use]
    pub fn environment(&self) -> UiEnvironment {
        UiEnvironment::from_shared(self)
    }
}

/// Maximum number of resolved node styles retained by the environment.
///
/// Style targets include per-widget ids and ancestor chains, so a long-lived
/// application that creates and removes widgets would otherwise grow this
/// memo forever. Resolution is cheap, so the cache evicts its least recently
/// used entry when full; hot styles survive widget churn instead of the whole
/// memo restarting cold.
const STYLE_CACHE_CAPACITY: usize = 1024;

/// A resolved style plus the access counter used for LRU eviction.
struct CachedStyle {
    style: Arc<DssStyle>,
    last_used: u64,
}

/// Bounded memo of resolved node styles with least-recently-used eviction.
#[derive(Default)]
struct StyleCache {
    entries: HashMap<StyleTarget, CachedStyle>,
    next_access: u64,
    hits: u64,
    misses: u64,
    evictions: u64,
}

/// A snapshot of the environment's resolved-style memo.
///
/// Applications watch these counters the same way [`crate::UiRuntime::stats`]
/// exposes layout and paint work, to see whether widget churn is thrashing
/// the style cascade.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StyleCacheStats {
    /// Number of targets currently memoized.
    pub entries: usize,
    /// Lookups served from the memo without resolving the cascade.
    pub hits: u64,
    /// Lookups that resolved the cascade from the stylesheet.
    pub misses: u64,
    /// Entries evicted to keep the memo within its capacity.
    pub evictions: u64,
}

/// Runtime-wide services and semantic settings available to widgets.
///
/// The environment is owned by [`crate::UiRuntime`], so a widget observes the
/// same values during both layout and paint. It intentionally uses logical
/// pixels: platform adapters convert physical input and output using
/// [`Self::scale_factor`].
pub struct UiEnvironment {
    theme: Arc<dyn Theme>,
    stylesheet: Option<StyleSheet>,
    empty_style: Arc<DssStyle>,
    style_cache: RefCell<StyleCache>,
    scale_factor: f32,
    logical_dpi: f32,
    application_font: Option<Font>,
    text_shaper: Box<dyn TextShaper>,
    text_shaper_generation: u64,
    locale: String,
    animations_enabled: bool,
    media_color_scheme: Option<crate::MediaColorScheme>,
    viewport_width: Option<f32>,
    shared_revision: u64,
}

impl UiEnvironment {
    /// Creates an environment with `theme`, a scale factor of `1.0`, Drawen's
    /// bundled text services, and the invariant locale.
    #[must_use]
    pub fn new(theme: impl Theme + 'static) -> Self {
        Self {
            theme: Arc::new(theme),
            stylesheet: None,
            empty_style: Arc::new(DssStyle::default()),
            style_cache: RefCell::new(StyleCache::default()),
            scale_factor: 1.0,
            logical_dpi: DEFAULT_DPI,
            application_font: None,
            text_shaper: Box::new(FontdueTextShaper::bundled()),
            text_shaper_generation: 0,
            locale: "und".to_owned(),
            animations_enabled: true,
            media_color_scheme: None,
            viewport_width: None,
            shared_revision: 0,
        }
    }

    /// Creates an environment sharing its theme, stylesheet, and
    /// `FontDatabase`/layout cache with `shared`.
    #[must_use]
    pub fn from_shared(shared: &SharedUiContext) -> Self {
        let inner = shared.inner.borrow();
        Self {
            theme: Arc::clone(&inner.theme),
            stylesheet: inner.stylesheet.clone(),
            empty_style: Arc::new(DssStyle::default()),
            style_cache: RefCell::new(StyleCache::default()),
            scale_factor: 1.0,
            logical_dpi: DEFAULT_DPI,
            application_font: None,
            text_shaper: Box::new(inner.shaper.clone()),
            text_shaper_generation: 0,
            locale: inner.locale.clone(),
            animations_enabled: inner.animations_enabled,
            media_color_scheme: None,
            viewport_width: None,
            shared_revision: inner.revision,
        }
    }

    /// Synchronizes theme, stylesheet, shaper, locale, and motion preference
    /// from `shared` if `shared.revision()` has advanced. Returns `true` when
    /// anything changed.
    pub fn sync_from_shared(&mut self, shared: &SharedUiContext) -> bool {
        let inner = shared.inner.borrow();
        if self.shared_revision == inner.revision {
            return false;
        }
        self.theme = Arc::clone(&inner.theme);
        self.stylesheet.clone_from(&inner.stylesheet);
        self.style_cache.get_mut().entries.clear();
        self.text_shaper = Box::new(inner.shaper.clone());
        self.text_shaper_generation = self.text_shaper_generation.saturating_add(1);
        self.locale.clone_from(&inner.locale);
        self.animations_enabled = inner.animations_enabled;
        self.shared_revision = inner.revision;
        true
    }

    /// Creates an environment by resolving DSS source over `theme`.
    ///
    /// DSS values override the supplied semantic theme; properties absent from
    /// the sheet preserve the fallback theme's behavior.
    ///
    /// # Errors
    ///
    /// Returns [`DssError`] if `source` is invalid.
    pub fn from_dss(theme: impl Theme + 'static, source: &str) -> Result<Self, DssError> {
        let stylesheet = StyleSheet::parse(source)?;
        let mut environment = Self::new(stylesheet.theme(theme));
        environment.stylesheet = Some(stylesheet);
        Ok(environment)
    }

    /// Returns the theme used by standard widgets.
    #[must_use]
    pub fn theme(&self) -> &dyn Theme {
        self.theme.as_ref()
    }

    /// Returns the parsed stylesheet, when the environment was created with
    /// DSS or a stylesheet was installed later.
    #[must_use]
    pub fn stylesheet(&self) -> Option<&StyleSheet> {
        self.stylesheet.as_ref()
    }

    /// Installs or removes the runtime stylesheet.
    ///
    /// Widgets resolve their node styles from this sheet during the style pass.
    /// The semantic theme remains the fallback for values the sheet omits.
    pub fn set_stylesheet(&mut self, stylesheet: Option<StyleSheet>) {
        self.stylesheet = stylesheet;
        self.style_cache.get_mut().entries.clear();
    }

    /// Returns the active [`MediaContext`](crate::MediaContext) used when
    /// evaluating `@media` rules in the attached stylesheet.
    ///
    /// When no explicit color scheme override is set, `color_scheme` derives
    /// from the active theme's background luminance (`> 0.5` -> `Light`, else
    /// `Dark`), and `reduced_motion` mirrors `!animations_enabled()`.
    #[must_use]
    pub fn media_context(&self) -> crate::MediaContext {
        let color_scheme = self.media_color_scheme.unwrap_or_else(|| {
            if self.theme.background().relative_luminance() > 0.5 {
                crate::MediaColorScheme::Light
            } else {
                crate::MediaColorScheme::Dark
            }
        });
        crate::MediaContext {
            color_scheme,
            reduced_motion: !self.animations_enabled,
            viewport_width: self.viewport_width,
        }
    }

    /// Overrides the `prefers-color-scheme` value reported to `@media` rules
    /// (`None` derives it automatically from the active theme).
    pub fn set_media_color_scheme(&mut self, scheme: Option<crate::MediaColorScheme>) {
        if self.media_color_scheme != scheme {
            self.media_color_scheme = scheme;
            self.style_cache.get_mut().entries.clear();
        }
    }

    /// Updates the viewport width used by `@media (min-width / max-width)`.
    /// Returns `true` when the width changed and the stylesheet uses viewport
    /// media queries.
    pub fn set_viewport_width(&mut self, width: Option<f32>) -> bool {
        let changed = match (self.viewport_width, width) {
            (Some(a), Some(b)) => (a - b).abs() > f32::EPSILON,
            (None, None) => false,
            _ => true,
        };
        if !changed {
            return false;
        }
        self.viewport_width = width;
        if self
            .stylesheet
            .as_ref()
            .is_some_and(StyleSheet::uses_viewport_media_queries)
        {
            self.style_cache.get_mut().entries.clear();
            return true;
        }
        false
    }

    /// Resolves the cascade for `target`, optionally inheriting scoped `--*`
    /// custom properties from a parent node.
    #[must_use]
    pub fn style_for_with_vars(
        &self,
        target: &StyleTarget,
        inherited_vars: Option<&std::collections::HashMap<String, String>>,
    ) -> Arc<DssStyle> {
        let Some(stylesheet) = self.stylesheet.as_ref() else {
            return Arc::clone(&self.empty_style);
        };
        if let Some(vars) = inherited_vars
            && !vars.is_empty()
            && stylesheet.uses_scoped_custom_properties()
        {
            let media = self.media_context();
            return Arc::new(stylesheet.resolve_with_context(target, &media, Some(vars)));
        }
        self.style_for(target)
    }

    /// Resolves the cascade for `target`.
    ///
    /// Results are cached because the runtime asks for the same control style
    /// repeatedly while laying out and painting. The resolved style is shared
    /// behind [`Arc`], so a cache hit hands out a reference-counted handle
    /// without copying the style's optional vectors and borders. The memo is
    /// bounded: at 1024 targets it evicts the least recently used entry, so
    /// applications that churn through widget ids keep their hot styles
    /// cached instead of restarting cold. Custom widgets and tooling can use
    /// this method to resolve styles with exactly the same contract as
    /// standard widgets.
    #[must_use]
    pub fn style_for(&self, target: &StyleTarget) -> Arc<DssStyle> {
        let Some(stylesheet) = self.stylesheet.as_ref() else {
            return Arc::clone(&self.empty_style);
        };
        let media = self.media_context();
        // A single mutable borrow spans the hit check, the (pure, non-reentrant)
        // cascade resolve, and the insert. The hit path borrows the key by
        // reference and never clones it; only a miss clones the target to own it
        // in the cache.
        let mut cache = self.style_cache.borrow_mut();
        cache.next_access = cache.next_access.wrapping_add(1);
        let access = cache.next_access;
        if let Some(entry) = cache.entries.get_mut(target) {
            entry.last_used = access;
            let style = Arc::clone(&entry.style);
            cache.hits += 1;
            return style;
        }
        cache.misses += 1;
        let style = Arc::new(stylesheet.resolve_with_media(target, &media));
        if cache.entries.len() >= STYLE_CACHE_CAPACITY {
            // The capacity is small, so scanning for the oldest access is
            // cheaper than maintaining a second ordered index of targets.
            let oldest = cache
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(target, _)| target.clone());
            if let Some(oldest) = oldest {
                cache.entries.remove(&oldest);
                cache.evictions += 1;
            }
        }
        cache.entries.insert(
            target.clone(),
            CachedStyle {
                style: Arc::clone(&style),
                last_used: access,
            },
        );
        style
    }

    /// Returns a snapshot of the resolved-style memo for profiling.
    #[must_use]
    pub fn style_cache_stats(&self) -> StyleCacheStats {
        let cache = self.style_cache.borrow();
        StyleCacheStats {
            entries: cache.entries.len(),
            hits: cache.hits,
            misses: cache.misses,
            evictions: cache.evictions,
        }
    }

    /// Resolves the `:root` style used as the inheritance root.
    #[must_use]
    pub fn root_style(&self) -> Arc<DssStyle> {
        self.style_for(&StyleTarget::root())
    }

    /// Replaces the theme used by standard widgets.
    pub fn set_theme(&mut self, theme: impl Theme + 'static) {
        self.set_theme_arc(Arc::new(theme));
    }

    /// Replaces the theme with a shared [`Arc<dyn Theme>`] handle.
    pub fn set_theme_arc(&mut self, theme: Arc<dyn Theme>) {
        self.theme = theme;
        if self
            .stylesheet
            .as_ref()
            .is_some_and(StyleSheet::uses_media_queries)
        {
            self.style_cache.get_mut().entries.clear();
        }
    }

    /// Returns a shared [`Arc<dyn Theme>`] handle to the active theme.
    #[must_use]
    pub fn theme_arc(&self) -> Arc<dyn Theme> {
        Arc::clone(&self.theme)
    }

    /// Returns the application-wide default font request.
    ///
    /// An explicit application font takes precedence; otherwise the request is
    /// derived from the current theme. This is the application-font equivalent
    /// of `QApplication::font()`.
    #[must_use]
    pub fn default_font(&self) -> Font {
        self.application_font
            .clone()
            .unwrap_or_else(|| self.theme.font())
    }

    /// Sets an application-wide default font that overrides the theme font.
    pub fn set_default_font(&mut self, font: Font) {
        self.application_font = Some(font);
    }

    /// Restores the theme-derived default font.
    pub fn clear_default_font(&mut self) {
        self.application_font = None;
    }

    /// Resolves a node style into a font request.
    ///
    /// The result starts from [`Self::default_font`] and applies the style's
    /// `font-family`, `font-size`, `font-weight`, and `font-style` values.
    #[must_use]
    pub fn font_for(&self, style: &DssStyle) -> Font {
        self.font_from(&self.default_font(), style)
    }

    /// Applies style font values on top of an existing font request.
    ///
    /// This is useful for widgets that carry their own base font, such as
    /// [`crate::UiEnvironment`]-independent previews or document text.
    #[must_use]
    pub fn font_from(&self, base: &Font, style: &DssStyle) -> Font {
        let mut font = base.clone();
        if let Some(families) = &style.font_families {
            font.set_families(families.iter().cloned());
        }
        if let Some(size) = style.font_size {
            font.set_pixel_size(size.pixels_at(self.logical_dpi));
        }
        if let Some(weight) = style.font_weight {
            font.set_weight(weight);
        }
        if let Some(font_style) = style.font_style {
            font.set_style(font_style);
        }
        font
    }

    /// Resolves a node style's font size to logical pixels.
    #[must_use]
    pub fn font_size_for(&self, style: &DssStyle) -> f32 {
        style
            .font_size_pixels(self.logical_dpi)
            .unwrap_or_else(|| self.default_font().pixel_size(self.logical_dpi))
    }

    /// Returns the logical DPI used to resolve typographic point sizes.
    #[must_use]
    pub const fn logical_dpi(&self) -> f32 {
        self.logical_dpi
    }

    /// Updates the logical DPI used to resolve typographic point sizes.
    ///
    /// # Panics
    ///
    /// Panics when `dpi` is not finite or is not positive.
    pub fn set_logical_dpi(&mut self, dpi: f32) {
        assert!(
            dpi.is_finite() && dpi > 0.0,
            "logical DPI must be finite and positive"
        );
        self.logical_dpi = dpi;
    }

    /// Returns the number of physical pixels per logical pixel.
    #[must_use]
    pub const fn scale_factor(&self) -> f32 {
        self.scale_factor
    }

    /// Updates the number of physical pixels per logical pixel.
    ///
    /// # Panics
    ///
    /// Panics when `scale_factor` is not finite or is not positive.
    pub fn set_scale_factor(&mut self, scale_factor: f32) {
        assert!(
            scale_factor.is_finite() && scale_factor > 0.0,
            "scale factor must be finite and positive"
        );
        self.scale_factor = scale_factor;
    }

    /// Returns the text shaper used by standard widgets.
    #[must_use]
    pub fn text_shaper(&self) -> &dyn TextShaper {
        self.text_shaper.as_ref()
    }

    /// Returns the generation of the installed text shaper.
    ///
    /// Widgets can use this to invalidate layouts produced by a previous
    /// shaper without depending on a concrete shaper implementation.
    #[must_use]
    pub const fn text_shaper_generation(&self) -> u64 {
        self.text_shaper_generation
    }

    /// Supplies the text shaper used by widgets that shape text at runtime.
    ///
    /// The environment's locale is applied to the new shaper so locale-aware
    /// shaping survives shaper replacement.
    pub fn set_text_shaper(&mut self, mut text_shaper: impl TextShaper + 'static) {
        text_shaper.set_locale(Some(&self.locale));
        self.text_shaper = Box::new(text_shaper);
        self.text_shaper_generation = self.text_shaper_generation.saturating_add(1);
    }

    /// Restores Drawen's bundled default text shaper.
    pub fn clear_text_shaper(&mut self) {
        let mut shaper = FontdueTextShaper::bundled();
        shaper.set_locale(Some(&self.locale));
        self.text_shaper = Box::new(shaper);
        self.text_shaper_generation = self.text_shaper_generation.saturating_add(1);
    }

    /// Installs Drawen's bundled family with lazy system font fallback.
    ///
    /// The bundled family keeps deterministic typography for Latin, Greek, and
    /// Cyrillic. Characters outside its coverage are resolved from the
    /// operating system's installed fonts on demand. Use this for
    /// user-supplied text that may contain any script; the default environment
    /// remains bundled-only so headless tests do not depend on installed fonts.
    pub fn use_system_fallback_fonts(&mut self) {
        self.set_text_shaper(FontdueTextShaper::multilingual());
    }

    /// Returns the locale requested by the application.
    #[must_use]
    pub fn locale(&self) -> &str {
        &self.locale
    }

    /// Updates the locale requested by the application.
    ///
    /// The tag reaches the installed text shaper: locale-aware shaping
    /// (language-specific substitution, Han fallback flavor) follows it, and
    /// a changed tag bumps the shaper generation so widgets reshape text
    /// cached under the previous locale. An equal write is silent.
    pub fn set_locale(&mut self, locale: impl Into<String>) {
        let locale = locale.into();
        if locale == self.locale {
            return;
        }
        self.locale = locale;
        self.text_shaper.set_locale(Some(&self.locale));
        self.text_shaper_generation = self.text_shaper_generation.saturating_add(1);
    }

    /// Returns whether hover, press, and focus transitions are animated.
    #[must_use]
    pub const fn animations_enabled(&self) -> bool {
        self.animations_enabled
    }

    /// Enables or disables interaction animations.
    ///
    /// Applications can set this to `false` to honor a reduced-motion
    /// preference. Disabling animation makes every transition snap directly to
    /// its target state on the next frame.
    pub fn set_animations_enabled(&mut self, enabled: bool) {
        if self.animations_enabled != enabled {
            self.animations_enabled = enabled;
            if self
                .stylesheet
                .as_ref()
                .is_some_and(StyleSheet::uses_media_queries)
            {
                self.style_cache.get_mut().entries.clear();
            }
        }
    }
}

impl Default for UiEnvironment {
    fn default() -> Self {
        Self::new(LightTheme)
    }
}

#[cfg(test)]
mod tests {
    use drawen_core::Color;
    use drawen_render::{Font, FontFamily, FontSize, FontStyle, FontWeight};

    use super::{STYLE_CACHE_CAPACITY, UiEnvironment};
    use crate::{DssStyle, LightTheme, StyleTarget, Theme};

    #[test]
    fn style_cache_evicts_cold_targets_and_keeps_hot_ones() {
        let environment = UiEnvironment::from_dss(LightTheme, "button { background: #112233; }")
            .expect("valid DSS");
        let hot = StyleTarget::new("button").with_id("hot");
        let first = environment.style_for(&hot);
        for index in 0..(STYLE_CACHE_CAPACITY * 2) {
            let target = StyleTarget::new("button").with_id(format!("widget-{index}"));
            let _ = environment.style_for(&target);
            let _ = environment.style_for(&hot);
        }
        let stats = environment.style_cache_stats();
        assert!(stats.entries <= STYLE_CACHE_CAPACITY);
        assert!(stats.evictions > 0);
        // The hot target survived the churn: no cold restart re-resolved it.
        assert!(std::sync::Arc::ptr_eq(&first, &environment.style_for(&hot)));
    }

    #[test]
    fn style_for_without_stylesheet_bypasses_cache() {
        let environment = UiEnvironment::new(LightTheme);
        let a = environment.style_for(&StyleTarget::new("button").with_id("a"));
        let b = environment.style_for(&StyleTarget::new("button").with_id("b"));
        assert!(std::sync::Arc::ptr_eq(&a, &b));
        let stats = environment.style_cache_stats();
        assert_eq!(stats.entries, 0);
        assert_eq!(stats.misses, 0);
        assert_eq!(stats.evictions, 0);
    }

    #[test]
    fn style_cache_hits_share_one_resolved_style() {
        let environment = UiEnvironment::from_dss(LightTheme, "button { background: #445566; }")
            .expect("valid DSS");
        let target = StyleTarget::new("button");
        let first = environment.style_for(&target);
        let second = environment.style_for(&target);
        assert!(std::sync::Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn constructs_a_theme_from_dss_source() {
        let environment = UiEnvironment::from_dss(
            LightTheme,
            ":root { color: #112233; } button { background: #445566; }",
        )
        .expect("valid DSS");

        assert_eq!(
            environment.theme().foreground(),
            Color::rgba8(17, 34, 51, 255)
        );
        assert_eq!(
            environment.theme().control_background(),
            LightTheme.control_background()
        );
        assert_eq!(
            environment
                .style_for(&StyleTarget::new("button"))
                .background,
            Some(Color::rgba8(68, 85, 102, 255))
        );
    }

    #[test]
    fn applies_style_font_values_over_the_application_default() {
        let mut environment = UiEnvironment::new(LightTheme);
        environment.set_default_font(Font::from_family("Ubuntu").with_pixel_size(13.0));

        let style = DssStyle {
            font_families: Some(vec![FontFamily::new("Inter")]),
            font_size: Some(FontSize::points(12.0)),
            font_weight: Some(FontWeight::BOLD),
            font_style: Some(FontStyle::Italic),
            ..DssStyle::default()
        };

        let font = environment.font_for(&style);
        assert_eq!(font.family().map(FontFamily::as_str), Some("Inter"));
        assert!((font.pixel_size(96.0) - 16.0).abs() < f32::EPSILON);
        assert_eq!(font.weight(), FontWeight::BOLD);
        assert_eq!(font.style(), FontStyle::Italic);
        assert!((environment.font_size_for(&style) - 16.0).abs() < f32::EPSILON);
    }

    #[test]
    fn resolves_point_sizes_at_the_environment_dpi() {
        let mut environment = UiEnvironment::new(LightTheme);
        environment.set_logical_dpi(144.0);

        let style = DssStyle {
            font_size: Some(FontSize::points(12.0)),
            ..DssStyle::default()
        };

        assert!((environment.font_size_for(&style) - 24.0).abs() < f32::EPSILON);
    }

    #[test]
    fn application_font_overrides_the_theme_font() {
        let mut environment = UiEnvironment::new(LightTheme);
        assert_eq!(environment.default_font().family(), None);

        environment.set_default_font(Font::from_family("Inter"));
        assert_eq!(
            environment.default_font().family().map(FontFamily::as_str),
            Some("Inter")
        );

        environment.clear_default_font();
        assert_eq!(environment.default_font().family(), None);
    }

    #[test]
    fn locale_change_bumps_the_shaper_generation_and_equal_writes_are_silent() {
        let mut environment = UiEnvironment::new(LightTheme);
        let before = environment.text_shaper_generation();
        environment.set_locale("ja-JP");
        assert_eq!(environment.locale(), "ja-JP");
        assert!(environment.text_shaper_generation() > before);

        let settled = environment.text_shaper_generation();
        environment.set_locale("ja-JP");
        assert_eq!(environment.text_shaper_generation(), settled);
    }

    #[test]
    fn a_replacement_shaper_inherits_the_environment_locale() {
        use std::{cell::RefCell, rc::Rc};

        use drawen_render::{FontdueTextShaper, TextLayout, TextShaper, TextStyle};

        struct LocaleSpy {
            seen: Rc<RefCell<Option<String>>>,
            inner: FontdueTextShaper,
        }
        impl TextShaper for LocaleSpy {
            fn layout(&self, text: &str, style: &TextStyle, width: Option<f32>) -> TextLayout {
                self.inner.layout(text, style, width)
            }
            fn set_locale(&mut self, locale: Option<&str>) {
                *self.seen.borrow_mut() = locale.map(str::to_owned);
                self.inner.set_locale(locale);
            }
        }

        let mut environment = UiEnvironment::new(LightTheme);
        environment.set_locale("ko-KR");
        let seen = Rc::new(RefCell::new(None));
        environment.set_text_shaper(LocaleSpy {
            seen: Rc::clone(&seen),
            inner: FontdueTextShaper::ubuntu_light(),
        });
        assert_eq!(seen.borrow().as_deref(), Some("ko-KR"));
    }
}
