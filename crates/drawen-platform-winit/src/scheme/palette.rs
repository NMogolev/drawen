//! Full environment palettes: Omarchy's `colors.toml`, Qt color schemes
//! (qtengine, qt6ct/qt5ct), and KDE's `kdeglobals`.
//!
//! The portal reports a preference and an accent; these files report the
//! desktop's actual theme. The formats are flat key/value assignments, so the
//! parsers are small and dependency-free, and they run over the file text —
//! the readers are thin wrappers over the well-known paths. A palette is
//! re-read on every scheme refresh (startup, portal change, focus regain),
//! never polled. The first available source wins: Omarchy, then Qt, then KDE.

use drawen_core::{Color, ColorSchemePreference, SystemPalette};

use super::decode::mode_for_background;

/// Reads the first available environment palette and its appearance mode.
///
/// Omarchy's authored palette wins, then the Qt color scheme the user's Qt
/// platform theme points at (qtengine, qt6ct/qt5ct), then KDE's globals.
pub(super) fn read() -> Option<(SystemPalette, ColorSchemePreference)> {
    omarchy::read().or_else(qt::read).or_else(kde::read)
}

/// Parses `#rgb`, `#rrggbb`, or `#rrggbbaa` into a color.
fn parse_hex(text: &str) -> Option<Color> {
    let hex = text.strip_prefix('#')?;
    if !hex.is_ascii() {
        return None;
    }
    let byte = |range: &str| u8::from_str_radix(range, 16).ok();
    let (red, green, blue, alpha) = match hex.len() {
        3 => (
            byte(&hex[0..1].repeat(2))?,
            byte(&hex[1..2].repeat(2))?,
            byte(&hex[2..3].repeat(2))?,
            255,
        ),
        6 => (byte(&hex[0..2])?, byte(&hex[2..4])?, byte(&hex[4..6])?, 255),
        8 => (
            byte(&hex[0..2])?,
            byte(&hex[2..4])?,
            byte(&hex[4..6])?,
            byte(&hex[6..8])?,
        ),
        _ => return None,
    };
    Some(Color::rgba8(red, green, blue, alpha))
}

mod omarchy {
    use std::{
        collections::HashMap,
        fs,
        path::{Path, PathBuf},
    };

    use drawen_core::{Color, ColorSchemePreference, SystemPalette};

    use super::{mode_for_background, parse_hex};

    /// Reads the active Omarchy theme's palette.
    ///
    /// The materialized copy under `~/.local/state/omarchy/current/theme` is
    /// the primary source; the theme name resolves to a user-installed or
    /// system theme directory as a fallback.
    pub(super) fn read() -> Option<(SystemPalette, ColorSchemePreference)> {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        let state = home.join(".local/state/omarchy/current");
        if let Some(parsed) = read_file(&state.join("theme/colors.toml")) {
            return Some(parsed);
        }
        let name = fs::read_to_string(state.join("theme.name")).ok()?;
        let slug = name.trim();
        // The name becomes a path component: keep it a single plain segment.
        if slug.is_empty() || slug.contains('/') || slug.contains("..") {
            return None;
        }
        let user = home.join(".config/omarchy/themes").join(slug);
        let system = PathBuf::from(
            std::env::var_os("OMARCHY_PATH").unwrap_or_else(|| "/usr/share/omarchy".into()),
        )
        .join("themes")
        .join(slug);
        read_file(&user.join("colors.toml")).or_else(|| read_file(&system.join("colors.toml")))
    }

    fn read_file(path: &Path) -> Option<(SystemPalette, ColorSchemePreference)> {
        parse(&fs::read_to_string(path).ok()?)
    }

    /// Parses the flat `colors.toml` assignment format.
    ///
    /// Themes share the core roles but name their surface and foreground
    /// companions differently (`lighter_bg` vs `lighter_background`, `fg` vs
    /// `foreground`), so each role accepts its known aliases.
    pub(super) fn parse(text: &str) -> Option<(SystemPalette, ColorSchemePreference)> {
        let mut values: HashMap<&str, &str> = HashMap::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            if let Some(value) = unquote(value.trim()) {
                values.insert(key.trim(), value);
            }
        }
        let color = |keys: &[&str]| -> Option<Color> {
            keys.iter()
                .find_map(|key| values.get(key).and_then(|value| parse_hex(value)))
        };
        let surface = color(&["lighter_background", "lighter_bg"]);
        let mut palette = SystemPalette::new();
        palette.background = color(&["background", "bg"]);
        palette.surface = surface;
        palette.raised_surface = surface;
        palette.foreground = color(&["foreground", "fg"]);
        palette.accent = color(&["accent"]);
        palette.border = color(&["border"]);
        palette.control_background = surface;
        palette.selection = color(&["selection_background", "selection"]);
        palette.muted_foreground = color(&["readable_muted", "dark_foreground", "dark_fg"]);
        palette.disabled_foreground = color(&["muted", "dark_fg", "dark_foreground"]);
        palette.success = color(&["bright_green", "green"]);
        palette.warning = color(&["bright_yellow", "yellow"]);
        palette.danger = color(&["bright_red", "red"]);
        palette.title_bar_background = color(&["dark_background", "dark_bg"]);
        if palette.is_empty() {
            return None;
        }
        let mode = match values.get("mode").copied() {
            Some("light") => ColorSchemePreference::Light,
            Some("dark") => ColorSchemePreference::Dark,
            _ => palette
                .background
                .map_or(ColorSchemePreference::Dark, mode_for_background),
        };
        Some((palette, mode))
    }

    /// The quoted value up to its closing quote, ignoring trailing comments.
    fn unquote(value: &str) -> Option<&str> {
        let rest = value.strip_prefix('"')?;
        let end = rest.find('"')?;
        Some(&rest[..end])
    }

    #[cfg(test)]
    mod tests {
        use drawen_core::{Color, ColorSchemePreference};

        use super::parse;

        const CITY: &str = r##"
# City palette
mode = "dark"
accent = "#ad2222"
foreground = "#b9bec6"
background = "#181a1f"
selection_background = "#2b2f37"
readable_muted = "#8f949c"
border = "#4b515b"
bg = "#181a1f"
lighter_bg = "#20232a"
muted = "#4b515b"
dark_fg = "#6a707a"
fg = "#b9bec6"
red = "#e53939"
yellow = "#9e1a1a"
green = "#dce0e6"
bright_red = "#ff5c5c"
bright_yellow = "#f04a4a"
bright_green = "#eceff2"
dark_bg = "#101216"
"##;

        const TOKYO: &str = r##"
mode = "dark"
accent = "#7aa2f7"
selection = "#292e42"
muted = "#414868"
background = "#1a1b26"
dark_background = "#13141c"
lighter_background = "#24283b"
foreground = "#a9b1d6"
dark_foreground = "#565f89"
green = "#9ece6a"
yellow = "#e0af68"
red = "#f7768e"
"##;

        #[test]
        fn parses_the_authored_companion_aliases() {
            let (palette, mode) = parse(CITY).expect("city palette");
            assert_eq!(mode, ColorSchemePreference::Dark);
            assert_eq!(
                palette.background,
                Some(Color::rgba8(0x18, 0x1a, 0x1f, 255))
            );
            assert_eq!(
                palette.foreground,
                Some(Color::rgba8(0xb9, 0xbe, 0xc6, 255))
            );
            assert_eq!(palette.accent, Some(Color::rgba8(0xad, 0x22, 0x22, 255)));
            assert_eq!(palette.surface, Some(Color::rgba8(0x20, 0x23, 0x2a, 255)));
            assert_eq!(palette.control_background, palette.surface);
            assert_eq!(palette.selection, Some(Color::rgba8(0x2b, 0x2f, 0x37, 255)));
            assert_eq!(
                palette.muted_foreground,
                Some(Color::rgba8(0x8f, 0x94, 0x9c, 255))
            );
            assert_eq!(palette.border, Some(Color::rgba8(0x4b, 0x51, 0x5b, 255)));
            // The bright companions are the readable status colors.
            assert_eq!(palette.danger, Some(Color::rgba8(0xff, 0x5c, 0x5c, 255)));
            assert_eq!(palette.warning, Some(Color::rgba8(0xf0, 0x4a, 0x4a, 255)));
            assert_eq!(
                palette.title_bar_background,
                Some(Color::rgba8(0x10, 0x12, 0x16, 255))
            );
        }

        #[test]
        fn parses_the_standard_theme_keys() {
            let (palette, mode) = parse(TOKYO).expect("tokyo palette");
            assert_eq!(mode, ColorSchemePreference::Dark);
            assert_eq!(
                palette.background,
                Some(Color::rgba8(0x1a, 0x1b, 0x26, 255))
            );
            assert_eq!(palette.surface, Some(Color::rgba8(0x24, 0x28, 0x3b, 255)));
            assert_eq!(palette.selection, Some(Color::rgba8(0x29, 0x2e, 0x42, 255)));
            assert_eq!(
                palette.muted_foreground,
                Some(Color::rgba8(0x56, 0x5f, 0x89, 255))
            );
            assert_eq!(palette.success, Some(Color::rgba8(0x9e, 0xce, 0x6a, 255)));
            // Unreported roles stay empty for the theme to derive.
            assert_eq!(palette.border, None);
            assert_eq!(palette.accent_foreground, None);
        }

        #[test]
        fn light_mode_and_inline_comments_parse() {
            let (palette, mode) = parse(
                "mode = \"light\" # the appearance\nbackground = \"#FFFCF0\"\nforeground = \"#100F0F\"\n",
            )
            .expect("light palette");
            assert_eq!(mode, ColorSchemePreference::Light);
            assert_eq!(
                palette.background,
                Some(Color::rgba8(0xFF, 0xFC, 0xF0, 255))
            );
        }

        #[test]
        fn mode_falls_back_to_the_background_luminance() {
            let (_, mode) = parse("background = \"#FFFCF0\"\n").expect("palette");
            assert_eq!(mode, ColorSchemePreference::Light);
            let (_, mode) = parse("background = \"#181a1f\"\n").expect("palette");
            assert_eq!(mode, ColorSchemePreference::Dark);
        }

        #[test]
        fn garbage_and_empty_files_report_no_palette() {
            assert!(parse("").is_none());
            assert!(parse("# only comments\nnot an assignment\n").is_none());
            assert!(parse("background = \"#12345z\"\n").is_none());
            assert!(parse("background = \"№123456\"\n").is_none());
        }
    }
}

mod qt {
    use std::{fs, path::PathBuf};

    use drawen_core::{ColorSchemePreference, SystemPalette};

    /// Reads the Qt color scheme the user's Qt platform theme points at.
    ///
    /// qtengine (Omarchy's Qt theme engine) names its scheme in
    /// `qtengine/config.json`; qt6ct/qt5ct name theirs under
    /// `[Appearance] color_scheme_path`. The `.colors` files use the KDE
    /// color-scheme format, so the KDE parser reads them unchanged.
    pub(super) fn read() -> Option<(SystemPalette, ColorSchemePreference)> {
        for path in scheme_paths() {
            if let Ok(text) = fs::read_to_string(&path)
                && let Some(parsed) = super::kde::parse(&text)
            {
                return Some(parsed);
            }
        }
        None
    }

    fn scheme_paths() -> Vec<PathBuf> {
        let mut paths = Vec::new();
        let Some(config) = super::kde::config_home() else {
            return paths;
        };
        if let Ok(text) = fs::read_to_string(config.join("qtengine/config.json"))
            && let Some(path) = color_scheme_from_json(&text)
        {
            paths.push(expand_tilde(&path));
        }
        for dir in ["qt6ct", "qt5ct"] {
            if let Ok(text) = fs::read_to_string(config.join(dir).join(format!("{dir}.conf")))
                && let Some(path) = color_scheme_from_conf(&text)
            {
                paths.push(expand_tilde(path));
            }
        }
        paths
    }

    /// The `theme.colorScheme` string from a qtengine config.
    fn color_scheme_from_json(text: &str) -> Option<String> {
        let value: serde_json::Value = serde_json::from_str(text).ok()?;
        Some(value.pointer("/theme/colorScheme")?.as_str()?.to_owned())
    }

    /// The `color_scheme_path` value under `[Appearance]` in a qtct config.
    fn color_scheme_from_conf(text: &str) -> Option<&str> {
        let mut in_appearance = false;
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('[') && line.ends_with(']') {
                in_appearance = &line[1..line.len() - 1] == "Appearance";
                continue;
            }
            if !in_appearance {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            if key.trim() == "color_scheme_path" {
                let value = value.trim().trim_matches('"');
                if !value.is_empty() {
                    return Some(value);
                }
            }
        }
        None
    }

    fn expand_tilde(path: &str) -> PathBuf {
        if let Some(rest) = path.strip_prefix("~/")
            && let Some(home) = std::env::var_os("HOME")
        {
            return PathBuf::from(home).join(rest);
        }
        PathBuf::from(path)
    }

    #[cfg(test)]
    mod tests {
        use super::{color_scheme_from_conf, color_scheme_from_json};

        #[test]
        fn qtengine_config_names_the_scheme() {
            let config = r#"{
                "theme": {
                    "colorScheme": "~/.local/state/omarchy/current/theme/qtengine.colors",
                    "iconTheme": "Adwaita",
                    "style": "Fusion"
                }
            }"#;
            assert_eq!(
                color_scheme_from_json(config),
                Some(String::from(
                    "~/.local/state/omarchy/current/theme/qtengine.colors"
                ))
            );
            assert_eq!(color_scheme_from_json("{}"), None);
            assert_eq!(color_scheme_from_json("not json"), None);
            assert_eq!(
                color_scheme_from_json(r#"{"theme": {"colorScheme": 3}}"#),
                None
            );
        }

        #[test]
        fn qtct_conf_names_the_scheme_under_appearance() {
            let conf = "\
[Appearance]
style=Fusion
color_scheme_path=/home/user/.config/qt6ct/colors/city.colors
custom_palette=true

[Interface]
activate_item_on_single_click=1
";
            assert_eq!(
                color_scheme_from_conf(conf),
                Some("/home/user/.config/qt6ct/colors/city.colors")
            );
            // The key outside [Appearance] does not count.
            assert_eq!(
                color_scheme_from_conf("[Interface]\ncolor_scheme_path=/x.colors\n"),
                None
            );
            assert_eq!(color_scheme_from_conf("[Appearance]\nstyle=Fusion\n"), None);
        }
    }
}

mod kde {
    use std::{collections::HashMap, fs, path::PathBuf};

    use drawen_core::{Color, ColorSchemePreference, SystemPalette};

    use super::mode_for_background;

    /// Reads the KDE global color scheme from `kdeglobals`.
    pub(super) fn read() -> Option<(SystemPalette, ColorSchemePreference)> {
        let config = config_home()?;
        parse(&fs::read_to_string(config.join("kdeglobals")).ok()?)
    }

    /// The XDG config directory, shared with the Qt scheme readers.
    pub(super) fn config_home() -> Option<PathBuf> {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
    }

    /// Parses the `kdeglobals` INI color groups.
    ///
    /// KDE stores colors as `r,g,b` triples under `[Colors:Role]` groups. The
    /// selection group is the desktop highlight: it becomes the accent, with
    /// its foreground as the accent ink; Drawen's translucent selection tint
    /// derives from that accent like the Theme default.
    pub(super) fn parse(text: &str) -> Option<(SystemPalette, ColorSchemePreference)> {
        let mut colors: HashMap<(String, String), Color> = HashMap::new();
        let mut group = String::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                line[1..line.len() - 1].clone_into(&mut group);
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            if let Some(color) = parse_triple(value.trim()) {
                colors.insert((group.clone(), key.trim().to_owned()), color);
            }
        }
        let get = |group: &str, key: &str| colors.get(&(group.to_owned(), key.to_owned())).copied();
        let background = get("Colors:Window", "BackgroundNormal")?;
        let button = get("Colors:Button", "BackgroundNormal");
        let mut palette = SystemPalette::new();
        palette.background = Some(background);
        palette.surface = get("Colors:View", "BackgroundNormal");
        palette.raised_surface = button;
        palette.foreground = get("Colors:Window", "ForegroundNormal");
        palette.accent = get("Colors:Selection", "BackgroundNormal");
        palette.accent_foreground = get("Colors:Selection", "ForegroundNormal");
        palette.control_background = button;
        palette.disabled_foreground = get("Colors:Window", "ForegroundInactive");
        palette.success = get("Colors:Window", "ForegroundPositive");
        palette.warning = get("Colors:Window", "ForegroundNeutral");
        palette.danger = get("Colors:Window", "ForegroundNegative");
        Some((palette, mode_for_background(background)))
    }

    /// Parses a KDE `r,g,b` (or `r,g,b,a`) color triple.
    fn parse_triple(text: &str) -> Option<Color> {
        let mut parts = text.split(',').map(str::trim);
        let red = parts.next()?.parse::<u8>().ok()?;
        let green = parts.next()?.parse::<u8>().ok()?;
        let blue = parts.next()?.parse::<u8>().ok()?;
        let alpha = match parts.next() {
            Some(part) => part.parse::<u8>().ok()?,
            None => 255,
        };
        if parts.next().is_some() {
            return None;
        }
        Some(Color::rgba8(red, green, blue, alpha))
    }

    #[cfg(test)]
    mod tests {
        use drawen_core::{Color, ColorSchemePreference};

        use super::parse;

        const BREEZE_DARK: &str = "\
[Colors:Window]
BackgroundNormal=32,34,40
ForegroundNormal=239,240,241
ForegroundInactive=127,132,140
ForegroundPositive=39,174,96
ForegroundNeutral=246,116,0
ForegroundNegative=218,68,83

[Colors:View]
BackgroundNormal=27,30,36

[Colors:Button]
BackgroundNormal=41,44,52

[Colors:Selection]
BackgroundNormal=61,174,233
ForegroundNormal=239,240,241
";

        #[test]
        fn parses_the_kde_color_roles() {
            let (palette, mode) = parse(BREEZE_DARK).expect("breeze palette");
            assert_eq!(mode, ColorSchemePreference::Dark);
            assert_eq!(palette.background, Some(Color::rgba8(32, 34, 40, 255)));
            assert_eq!(palette.foreground, Some(Color::rgba8(239, 240, 241, 255)));
            assert_eq!(palette.surface, Some(Color::rgba8(27, 30, 36, 255)));
            assert_eq!(
                palette.control_background,
                Some(Color::rgba8(41, 44, 52, 255))
            );
            assert_eq!(palette.accent, Some(Color::rgba8(61, 174, 233, 255)));
            assert_eq!(
                palette.accent_foreground,
                Some(Color::rgba8(239, 240, 241, 255))
            );
            assert_eq!(palette.success, Some(Color::rgba8(39, 174, 96, 255)));
            assert_eq!(palette.warning, Some(Color::rgba8(246, 116, 0, 255)));
            assert_eq!(palette.danger, Some(Color::rgba8(218, 68, 83, 255)));
            assert_eq!(
                palette.disabled_foreground,
                Some(Color::rgba8(127, 132, 140, 255))
            );
            // The translucent selection tint derives from the accent.
            assert_eq!(palette.selection, None);
        }

        #[test]
        fn a_light_background_implies_the_light_appearance() {
            let (_, mode) =
                parse("[Colors:Window]\nBackgroundNormal=252,252,252\nForegroundNormal=35,38,41\n")
                    .expect("light palette");
            assert_eq!(mode, ColorSchemePreference::Light);
        }

        #[test]
        fn files_without_a_window_background_report_no_palette() {
            assert!(parse("").is_none());
            assert!(parse("[General]\nColorScheme=BreezeDark\n").is_none());
            assert!(parse("[Colors:Window]\nBackgroundNormal=not,a,color\n").is_none());
        }
    }
}

#[cfg(test)]
mod tests {
    use drawen_core::Color;

    use super::parse_hex;

    #[test]
    fn hex_forms_parse() {
        assert_eq!(parse_hex("#fff"), Some(Color::rgba8(255, 255, 255, 255)));
        assert_eq!(
            parse_hex("#181a1f"),
            Some(Color::rgba8(0x18, 0x1a, 0x1f, 255))
        );
        assert_eq!(
            parse_hex("#181a1f80"),
            Some(Color::rgba8(0x18, 0x1a, 0x1f, 0x80))
        );
        assert_eq!(parse_hex("181a1f"), None);
        assert_eq!(parse_hex("#12"), None);
        assert_eq!(parse_hex("#1234567"), None);
    }
}
