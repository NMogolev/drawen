//! Optional bundled font packs and catalog metadata.
//!
//! Drawen always bundles the Ubuntu family (Regular, Medium, Bold, Light) as
//! its deterministic default in [`FontDatabase::bundled`]. Additional static
//! TrueType families are gated behind additive Cargo features so lightweight
//! headless builds pay no binary-size cost:
//!
//! - `fonts-sans` — 20 sans-serif UI families (Inter, Roboto, Open Sans, Lato,
//!   Montserrat, Poppins, Fira Sans, IBM Plex Sans, Source Sans 3, Work Sans,
//!   Nunito, Raleway, Rubik, PT Sans, DM Sans, Manrope, Plus Jakarta Sans,
//!   Outfit, Liberation Sans, Noto Sans).
//! - `fonts-serif` — 13 serif editorial families (Merriweather, Playfair
//!   Display, Lora, PT Serif, Libre Baskerville, IBM Plex Serif, EB Garamond,
//!   Crimson Pro, Source Serif 4, Cormorant Garamond, Bitter, Liberation Serif,
//!   Noto Serif).
//! - `fonts-mono` — 11 monospace coding families (`JetBrains Mono`, Fira Code,
//!   Source Code Pro, IBM Plex Mono, Space Mono, Inconsolata, Roboto Mono,
//!   Ubuntu Mono, Cousine, Liberation Mono, Noto Sans Mono).
//! - `fonts-display` — 14 display and script families (Oswald, Bebas Neue,
//!   Space Grotesk, Barlow, Quicksand, Comfortaa, Josefin Sans, Anton, Abril
//!   Fatface, Caveat, Pacifico, Dancing Script, Syne, Archivo).
//! - `fonts-all` — enables all four packs.
//!
//! Every face is parsed lazily on first access through a [`std::sync::OnceLock`],
//! and its license file sits alongside the font asset under
//! `crates/drawen-render/assets/fonts/`.

#[cfg(any(
    feature = "fonts-sans",
    feature = "fonts-serif",
    feature = "fonts-mono",
    feature = "fonts-display"
))]
use std::sync::OnceLock;

#[cfg(any(
    feature = "fonts-sans",
    feature = "fonts-serif",
    feature = "fonts-mono",
    feature = "fonts-display"
))]
use crate::{FontDatabase, FontDescriptor, FontFace};
use crate::{FontStyle, FontWeight};

/// Broad visual category for a bundled font face.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FontCategory {
    /// Sans-serif text and UI faces.
    Sans,
    /// Serif editorial and body faces.
    Serif,
    /// Fixed-width coding and terminal faces.
    Mono,
    /// Display, condensed, geometric, and script faces.
    Display,
}

/// Metadata describing one bundled font face.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BundledFontInfo {
    /// Registered font family name.
    pub family: &'static str,
    /// Visual category.
    pub category: FontCategory,
    /// Face weight.
    pub weight: FontWeight,
    /// Face posture.
    pub style: FontStyle,
    /// Short license identifier.
    pub license: &'static str,
}

#[cfg(any(
    feature = "fonts-sans",
    feature = "fonts-serif",
    feature = "fonts-mono",
    feature = "fonts-display"
))]
macro_rules! bundled_face {
    ($path:literal, $family:literal, $weight:expr, $style:expr) => {{
        static FACE: OnceLock<FontFace> = OnceLock::new();
        FACE.get_or_init(|| {
            FontFace::from_bytes_with_descriptor(
                include_bytes!($path).as_slice(),
                FontDescriptor::new($family, $weight, $style),
            )
            .expect(concat!("bundled font asset must be valid: ", $path))
        })
        .clone()
    }};
}

/// Returns metadata for every bundled font face compiled into this build.
///
/// The always-bundled Ubuntu family is listed first, followed by any faces
/// enabled through `fonts-sans`, `fonts-serif`, `fonts-mono`, and
/// `fonts-display`.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn bundled_font_catalog() -> &'static [BundledFontInfo] {
    static CATALOG: &[BundledFontInfo] = &[
        BundledFontInfo {
            family: "Ubuntu",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "Ubuntu Font Licence 1.0",
        },
        BundledFontInfo {
            family: "Ubuntu",
            category: FontCategory::Sans,
            weight: FontWeight::MEDIUM,
            style: FontStyle::Normal,
            license: "Ubuntu Font Licence 1.0",
        },
        BundledFontInfo {
            family: "Ubuntu",
            category: FontCategory::Sans,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "Ubuntu Font Licence 1.0",
        },
        BundledFontInfo {
            family: "Ubuntu",
            category: FontCategory::Sans,
            weight: FontWeight::LIGHT,
            style: FontStyle::Normal,
            license: "Ubuntu Font Licence 1.0",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "DM Sans",
            category: FontCategory::Sans,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "DM Sans",
            category: FontCategory::Sans,
            weight: FontWeight::MEDIUM,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "DM Sans",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Fira Sans",
            category: FontCategory::Sans,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Fira Sans",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Fira Sans",
            category: FontCategory::Sans,
            weight: FontWeight::MEDIUM,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Fira Sans",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "IBM Plex Sans",
            category: FontCategory::Sans,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "IBM Plex Sans",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "IBM Plex Sans",
            category: FontCategory::Sans,
            weight: FontWeight::MEDIUM,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "IBM Plex Sans",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "IBM Plex Sans",
            category: FontCategory::Sans,
            weight: FontWeight::SEMI_BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Inter",
            category: FontCategory::Sans,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Inter",
            category: FontCategory::Sans,
            weight: FontWeight::MEDIUM,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Inter",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Inter",
            category: FontCategory::Sans,
            weight: FontWeight::SEMI_BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Lato",
            category: FontCategory::Sans,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Lato",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Lato",
            category: FontCategory::Sans,
            weight: FontWeight::LIGHT,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Lato",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Liberation Sans",
            category: FontCategory::Sans,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Liberation Sans",
            category: FontCategory::Sans,
            weight: FontWeight::BOLD,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Liberation Sans",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Liberation Sans",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Manrope",
            category: FontCategory::Sans,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Manrope",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Manrope",
            category: FontCategory::Sans,
            weight: FontWeight::SEMI_BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Montserrat",
            category: FontCategory::Sans,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Montserrat",
            category: FontCategory::Sans,
            weight: FontWeight::MEDIUM,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Montserrat",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Montserrat",
            category: FontCategory::Sans,
            weight: FontWeight::SEMI_BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Noto Sans",
            category: FontCategory::Sans,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Noto Sans",
            category: FontCategory::Sans,
            weight: FontWeight::BOLD,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Noto Sans",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Noto Sans",
            category: FontCategory::Sans,
            weight: FontWeight::LIGHT,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Noto Sans",
            category: FontCategory::Sans,
            weight: FontWeight::MEDIUM,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Noto Sans",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Nunito",
            category: FontCategory::Sans,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Nunito",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Nunito",
            category: FontCategory::Sans,
            weight: FontWeight::SEMI_BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Open Sans",
            category: FontCategory::Sans,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Open Sans",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Open Sans",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Open Sans",
            category: FontCategory::Sans,
            weight: FontWeight::SEMI_BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Outfit",
            category: FontCategory::Sans,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Outfit",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Outfit",
            category: FontCategory::Sans,
            weight: FontWeight::SEMI_BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Plus Jakarta Sans",
            category: FontCategory::Sans,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Plus Jakarta Sans",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Plus Jakarta Sans",
            category: FontCategory::Sans,
            weight: FontWeight::SEMI_BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Poppins",
            category: FontCategory::Sans,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Poppins",
            category: FontCategory::Sans,
            weight: FontWeight::LIGHT,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Poppins",
            category: FontCategory::Sans,
            weight: FontWeight::MEDIUM,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Poppins",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Poppins",
            category: FontCategory::Sans,
            weight: FontWeight::SEMI_BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "PT Sans",
            category: FontCategory::Sans,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "PT Sans",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "PT Sans",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Raleway",
            category: FontCategory::Sans,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Raleway",
            category: FontCategory::Sans,
            weight: FontWeight::MEDIUM,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Raleway",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Roboto",
            category: FontCategory::Sans,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Roboto",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Roboto",
            category: FontCategory::Sans,
            weight: FontWeight::LIGHT,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Roboto",
            category: FontCategory::Sans,
            weight: FontWeight::MEDIUM,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Roboto",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Rubik",
            category: FontCategory::Sans,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Rubik",
            category: FontCategory::Sans,
            weight: FontWeight::MEDIUM,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Rubik",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Source Sans 3",
            category: FontCategory::Sans,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Source Sans 3",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Source Sans 3",
            category: FontCategory::Sans,
            weight: FontWeight::SEMI_BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Work Sans",
            category: FontCategory::Sans,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Work Sans",
            category: FontCategory::Sans,
            weight: FontWeight::MEDIUM,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-sans")]
        BundledFontInfo {
            family: "Work Sans",
            category: FontCategory::Sans,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Bitter",
            category: FontCategory::Serif,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Bitter",
            category: FontCategory::Serif,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Bitter",
            category: FontCategory::Serif,
            weight: FontWeight::SEMI_BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Cormorant Garamond",
            category: FontCategory::Serif,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Cormorant Garamond",
            category: FontCategory::Serif,
            weight: FontWeight::NORMAL,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Cormorant Garamond",
            category: FontCategory::Serif,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Cormorant Garamond",
            category: FontCategory::Serif,
            weight: FontWeight::SEMI_BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Crimson Pro",
            category: FontCategory::Serif,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Crimson Pro",
            category: FontCategory::Serif,
            weight: FontWeight::NORMAL,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Crimson Pro",
            category: FontCategory::Serif,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Crimson Pro",
            category: FontCategory::Serif,
            weight: FontWeight::SEMI_BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "EB Garamond",
            category: FontCategory::Serif,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "EB Garamond",
            category: FontCategory::Serif,
            weight: FontWeight::NORMAL,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "EB Garamond",
            category: FontCategory::Serif,
            weight: FontWeight::MEDIUM,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "EB Garamond",
            category: FontCategory::Serif,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "IBM Plex Serif",
            category: FontCategory::Serif,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "IBM Plex Serif",
            category: FontCategory::Serif,
            weight: FontWeight::NORMAL,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "IBM Plex Serif",
            category: FontCategory::Serif,
            weight: FontWeight::MEDIUM,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "IBM Plex Serif",
            category: FontCategory::Serif,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Liberation Serif",
            category: FontCategory::Serif,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Liberation Serif",
            category: FontCategory::Serif,
            weight: FontWeight::BOLD,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Liberation Serif",
            category: FontCategory::Serif,
            weight: FontWeight::NORMAL,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Liberation Serif",
            category: FontCategory::Serif,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Libre Baskerville",
            category: FontCategory::Serif,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Libre Baskerville",
            category: FontCategory::Serif,
            weight: FontWeight::NORMAL,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Libre Baskerville",
            category: FontCategory::Serif,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Lora",
            category: FontCategory::Serif,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Lora",
            category: FontCategory::Serif,
            weight: FontWeight::NORMAL,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Lora",
            category: FontCategory::Serif,
            weight: FontWeight::MEDIUM,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Lora",
            category: FontCategory::Serif,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Merriweather",
            category: FontCategory::Serif,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Merriweather",
            category: FontCategory::Serif,
            weight: FontWeight::NORMAL,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Merriweather",
            category: FontCategory::Serif,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Noto Serif",
            category: FontCategory::Serif,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Noto Serif",
            category: FontCategory::Serif,
            weight: FontWeight::BOLD,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Noto Serif",
            category: FontCategory::Serif,
            weight: FontWeight::NORMAL,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Noto Serif",
            category: FontCategory::Serif,
            weight: FontWeight::LIGHT,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Noto Serif",
            category: FontCategory::Serif,
            weight: FontWeight::MEDIUM,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Noto Serif",
            category: FontCategory::Serif,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Playfair Display",
            category: FontCategory::Serif,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Playfair Display",
            category: FontCategory::Serif,
            weight: FontWeight::NORMAL,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Playfair Display",
            category: FontCategory::Serif,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "PT Serif",
            category: FontCategory::Serif,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "PT Serif",
            category: FontCategory::Serif,
            weight: FontWeight::NORMAL,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "PT Serif",
            category: FontCategory::Serif,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Source Serif 4",
            category: FontCategory::Serif,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Source Serif 4",
            category: FontCategory::Serif,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-serif")]
        BundledFontInfo {
            family: "Source Serif 4",
            category: FontCategory::Serif,
            weight: FontWeight::SEMI_BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Cousine",
            category: FontCategory::Mono,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Cousine",
            category: FontCategory::Mono,
            weight: FontWeight::NORMAL,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Cousine",
            category: FontCategory::Mono,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Fira Code",
            category: FontCategory::Mono,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Fira Code",
            category: FontCategory::Mono,
            weight: FontWeight::MEDIUM,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Fira Code",
            category: FontCategory::Mono,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Fira Code",
            category: FontCategory::Mono,
            weight: FontWeight::SEMI_BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "IBM Plex Mono",
            category: FontCategory::Mono,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "IBM Plex Mono",
            category: FontCategory::Mono,
            weight: FontWeight::NORMAL,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "IBM Plex Mono",
            category: FontCategory::Mono,
            weight: FontWeight::MEDIUM,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "IBM Plex Mono",
            category: FontCategory::Mono,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "IBM Plex Mono",
            category: FontCategory::Mono,
            weight: FontWeight::SEMI_BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Inconsolata",
            category: FontCategory::Mono,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Inconsolata",
            category: FontCategory::Mono,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "JetBrains Mono",
            category: FontCategory::Mono,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "JetBrains Mono",
            category: FontCategory::Mono,
            weight: FontWeight::NORMAL,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "JetBrains Mono",
            category: FontCategory::Mono,
            weight: FontWeight::MEDIUM,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "JetBrains Mono",
            category: FontCategory::Mono,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "JetBrains Mono",
            category: FontCategory::Mono,
            weight: FontWeight::SEMI_BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Liberation Mono",
            category: FontCategory::Mono,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Liberation Mono",
            category: FontCategory::Mono,
            weight: FontWeight::BOLD,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Liberation Mono",
            category: FontCategory::Mono,
            weight: FontWeight::NORMAL,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Liberation Mono",
            category: FontCategory::Mono,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Noto Sans Mono",
            category: FontCategory::Mono,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Noto Sans Mono",
            category: FontCategory::Mono,
            weight: FontWeight::LIGHT,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Noto Sans Mono",
            category: FontCategory::Mono,
            weight: FontWeight::MEDIUM,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Noto Sans Mono",
            category: FontCategory::Mono,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Roboto Mono",
            category: FontCategory::Mono,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Roboto Mono",
            category: FontCategory::Mono,
            weight: FontWeight::NORMAL,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Roboto Mono",
            category: FontCategory::Mono,
            weight: FontWeight::MEDIUM,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Roboto Mono",
            category: FontCategory::Mono,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Source Code Pro",
            category: FontCategory::Mono,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Source Code Pro",
            category: FontCategory::Mono,
            weight: FontWeight::MEDIUM,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Source Code Pro",
            category: FontCategory::Mono,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Source Code Pro",
            category: FontCategory::Mono,
            weight: FontWeight::SEMI_BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Space Mono",
            category: FontCategory::Mono,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Space Mono",
            category: FontCategory::Mono,
            weight: FontWeight::NORMAL,
            style: FontStyle::Italic,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Space Mono",
            category: FontCategory::Mono,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Ubuntu Mono",
            category: FontCategory::Mono,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "Ubuntu Font Licence 1.0",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Ubuntu Mono",
            category: FontCategory::Mono,
            weight: FontWeight::NORMAL,
            style: FontStyle::Italic,
            license: "Ubuntu Font Licence 1.0",
        },
        #[cfg(feature = "fonts-mono")]
        BundledFontInfo {
            family: "Ubuntu Mono",
            category: FontCategory::Mono,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "Ubuntu Font Licence 1.0",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Abril Fatface",
            category: FontCategory::Display,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Anton",
            category: FontCategory::Display,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Archivo",
            category: FontCategory::Display,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Archivo",
            category: FontCategory::Display,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Archivo",
            category: FontCategory::Display,
            weight: FontWeight::SEMI_BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Barlow",
            category: FontCategory::Display,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Barlow",
            category: FontCategory::Display,
            weight: FontWeight::MEDIUM,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Barlow",
            category: FontCategory::Display,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Bebas Neue",
            category: FontCategory::Display,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Caveat",
            category: FontCategory::Display,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Caveat",
            category: FontCategory::Display,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Comfortaa",
            category: FontCategory::Display,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Comfortaa",
            category: FontCategory::Display,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Dancing Script",
            category: FontCategory::Display,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Dancing Script",
            category: FontCategory::Display,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Josefin Sans",
            category: FontCategory::Display,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Josefin Sans",
            category: FontCategory::Display,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Josefin Sans",
            category: FontCategory::Display,
            weight: FontWeight::SEMI_BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Oswald",
            category: FontCategory::Display,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Oswald",
            category: FontCategory::Display,
            weight: FontWeight::MEDIUM,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Oswald",
            category: FontCategory::Display,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Pacifico",
            category: FontCategory::Display,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Quicksand",
            category: FontCategory::Display,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Quicksand",
            category: FontCategory::Display,
            weight: FontWeight::MEDIUM,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Quicksand",
            category: FontCategory::Display,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Space Grotesk",
            category: FontCategory::Display,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Space Grotesk",
            category: FontCategory::Display,
            weight: FontWeight::MEDIUM,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Space Grotesk",
            category: FontCategory::Display,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Syne",
            category: FontCategory::Display,
            weight: FontWeight::BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Syne",
            category: FontCategory::Display,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
        #[cfg(feature = "fonts-display")]
        BundledFontInfo {
            family: "Syne",
            category: FontCategory::Display,
            weight: FontWeight::SEMI_BOLD,
            style: FontStyle::Normal,
            license: "SIL OFL 1.1",
        },
    ];
    CATALOG
}

#[cfg(feature = "fonts-sans")]
#[allow(clippy::too_many_lines)]
pub(crate) fn add_sans_fonts(database: &mut FontDatabase) {
    database.add_face(bundled_face!(
        "../assets/fonts/sans/dm-sans/DMSans-Bold.ttf",
        "DM Sans",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/dm-sans/DMSans-Medium.ttf",
        "DM Sans",
        FontWeight::MEDIUM,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/dm-sans/DMSans-Regular.ttf",
        "DM Sans",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/fira-sans/FiraSans-Bold.ttf",
        "Fira Sans",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/fira-sans/FiraSans-Italic.ttf",
        "Fira Sans",
        FontWeight::NORMAL,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/fira-sans/FiraSans-Medium.ttf",
        "Fira Sans",
        FontWeight::MEDIUM,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/fira-sans/FiraSans-Regular.ttf",
        "Fira Sans",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/ibm-plex-sans/IBMPlexSans-Bold.ttf",
        "IBM Plex Sans",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/ibm-plex-sans/IBMPlexSans-Italic.ttf",
        "IBM Plex Sans",
        FontWeight::NORMAL,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/ibm-plex-sans/IBMPlexSans-Medium.ttf",
        "IBM Plex Sans",
        FontWeight::MEDIUM,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/ibm-plex-sans/IBMPlexSans-Regular.ttf",
        "IBM Plex Sans",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/ibm-plex-sans/IBMPlexSans-SemiBold.ttf",
        "IBM Plex Sans",
        FontWeight::SEMI_BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/inter/Inter-Bold.ttf",
        "Inter",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/inter/Inter-Medium.ttf",
        "Inter",
        FontWeight::MEDIUM,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/inter/Inter-Regular.ttf",
        "Inter",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/inter/Inter-SemiBold.ttf",
        "Inter",
        FontWeight::SEMI_BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/lato/Lato-Bold.ttf",
        "Lato",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/lato/Lato-Italic.ttf",
        "Lato",
        FontWeight::NORMAL,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/lato/Lato-Light.ttf",
        "Lato",
        FontWeight::LIGHT,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/lato/Lato-Regular.ttf",
        "Lato",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/liberation-sans/LiberationSans-Bold.ttf",
        "Liberation Sans",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/liberation-sans/LiberationSans-BoldItalic.ttf",
        "Liberation Sans",
        FontWeight::BOLD,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/liberation-sans/LiberationSans-Italic.ttf",
        "Liberation Sans",
        FontWeight::NORMAL,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/liberation-sans/LiberationSans-Regular.ttf",
        "Liberation Sans",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/manrope/Manrope-Bold.ttf",
        "Manrope",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/manrope/Manrope-Regular.ttf",
        "Manrope",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/manrope/Manrope-SemiBold.ttf",
        "Manrope",
        FontWeight::SEMI_BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/montserrat/Montserrat-Bold.ttf",
        "Montserrat",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/montserrat/Montserrat-Medium.ttf",
        "Montserrat",
        FontWeight::MEDIUM,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/montserrat/Montserrat-Regular.ttf",
        "Montserrat",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/montserrat/Montserrat-SemiBold.ttf",
        "Montserrat",
        FontWeight::SEMI_BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/noto-sans/NotoSans-Bold.ttf",
        "Noto Sans",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/noto-sans/NotoSans-BoldItalic.ttf",
        "Noto Sans",
        FontWeight::BOLD,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/noto-sans/NotoSans-Italic.ttf",
        "Noto Sans",
        FontWeight::NORMAL,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/noto-sans/NotoSans-Light.ttf",
        "Noto Sans",
        FontWeight::LIGHT,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/noto-sans/NotoSans-Medium.ttf",
        "Noto Sans",
        FontWeight::MEDIUM,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/noto-sans/NotoSans-Regular.ttf",
        "Noto Sans",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/nunito/Nunito-Bold.ttf",
        "Nunito",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/nunito/Nunito-Regular.ttf",
        "Nunito",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/nunito/Nunito-SemiBold.ttf",
        "Nunito",
        FontWeight::SEMI_BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/open-sans/OpenSans-Bold.ttf",
        "Open Sans",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/open-sans/OpenSans-Italic.ttf",
        "Open Sans",
        FontWeight::NORMAL,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/open-sans/OpenSans-Regular.ttf",
        "Open Sans",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/open-sans/OpenSans-SemiBold.ttf",
        "Open Sans",
        FontWeight::SEMI_BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/outfit/Outfit-Bold.ttf",
        "Outfit",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/outfit/Outfit-Regular.ttf",
        "Outfit",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/outfit/Outfit-SemiBold.ttf",
        "Outfit",
        FontWeight::SEMI_BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/plus-jakarta-sans/PlusJakartaSans-Bold.ttf",
        "Plus Jakarta Sans",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/plus-jakarta-sans/PlusJakartaSans-Regular.ttf",
        "Plus Jakarta Sans",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/plus-jakarta-sans/PlusJakartaSans-SemiBold.ttf",
        "Plus Jakarta Sans",
        FontWeight::SEMI_BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/poppins/Poppins-Bold.ttf",
        "Poppins",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/poppins/Poppins-Light.ttf",
        "Poppins",
        FontWeight::LIGHT,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/poppins/Poppins-Medium.ttf",
        "Poppins",
        FontWeight::MEDIUM,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/poppins/Poppins-Regular.ttf",
        "Poppins",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/poppins/Poppins-SemiBold.ttf",
        "Poppins",
        FontWeight::SEMI_BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/pt-sans/PTSans-Bold.ttf",
        "PT Sans",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/pt-sans/PTSans-Italic.ttf",
        "PT Sans",
        FontWeight::NORMAL,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/pt-sans/PTSans-Regular.ttf",
        "PT Sans",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/raleway/Raleway-Bold.ttf",
        "Raleway",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/raleway/Raleway-Medium.ttf",
        "Raleway",
        FontWeight::MEDIUM,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/raleway/Raleway-Regular.ttf",
        "Raleway",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/roboto/Roboto-Bold.ttf",
        "Roboto",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/roboto/Roboto-Italic.ttf",
        "Roboto",
        FontWeight::NORMAL,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/roboto/Roboto-Light.ttf",
        "Roboto",
        FontWeight::LIGHT,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/roboto/Roboto-Medium.ttf",
        "Roboto",
        FontWeight::MEDIUM,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/roboto/Roboto-Regular.ttf",
        "Roboto",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/rubik/Rubik-Bold.ttf",
        "Rubik",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/rubik/Rubik-Medium.ttf",
        "Rubik",
        FontWeight::MEDIUM,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/rubik/Rubik-Regular.ttf",
        "Rubik",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/source-sans-3/SourceSans3-Bold.ttf",
        "Source Sans 3",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/source-sans-3/SourceSans3-Regular.ttf",
        "Source Sans 3",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/source-sans-3/SourceSans3-SemiBold.ttf",
        "Source Sans 3",
        FontWeight::SEMI_BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/work-sans/WorkSans-Bold.ttf",
        "Work Sans",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/work-sans/WorkSans-Medium.ttf",
        "Work Sans",
        FontWeight::MEDIUM,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/sans/work-sans/WorkSans-Regular.ttf",
        "Work Sans",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
}

#[cfg(feature = "fonts-serif")]
#[allow(clippy::too_many_lines)]
pub(crate) fn add_serif_fonts(database: &mut FontDatabase) {
    database.add_face(bundled_face!(
        "../assets/fonts/serif/bitter/Bitter-Bold.ttf",
        "Bitter",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/bitter/Bitter-Regular.ttf",
        "Bitter",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/bitter/Bitter-SemiBold.ttf",
        "Bitter",
        FontWeight::SEMI_BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/cormorant-garamond/CormorantGaramond-Bold.ttf",
        "Cormorant Garamond",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/cormorant-garamond/CormorantGaramond-Italic.ttf",
        "Cormorant Garamond",
        FontWeight::NORMAL,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/cormorant-garamond/CormorantGaramond-Regular.ttf",
        "Cormorant Garamond",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/cormorant-garamond/CormorantGaramond-SemiBold.ttf",
        "Cormorant Garamond",
        FontWeight::SEMI_BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/crimson-pro/CrimsonPro-Bold.ttf",
        "Crimson Pro",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/crimson-pro/CrimsonPro-Italic.ttf",
        "Crimson Pro",
        FontWeight::NORMAL,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/crimson-pro/CrimsonPro-Regular.ttf",
        "Crimson Pro",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/crimson-pro/CrimsonPro-SemiBold.ttf",
        "Crimson Pro",
        FontWeight::SEMI_BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/eb-garamond/EBGaramond-Bold.ttf",
        "EB Garamond",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/eb-garamond/EBGaramond-Italic.ttf",
        "EB Garamond",
        FontWeight::NORMAL,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/eb-garamond/EBGaramond-Medium.ttf",
        "EB Garamond",
        FontWeight::MEDIUM,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/eb-garamond/EBGaramond-Regular.ttf",
        "EB Garamond",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/ibm-plex-serif/IBMPlexSerif-Bold.ttf",
        "IBM Plex Serif",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/ibm-plex-serif/IBMPlexSerif-Italic.ttf",
        "IBM Plex Serif",
        FontWeight::NORMAL,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/ibm-plex-serif/IBMPlexSerif-Medium.ttf",
        "IBM Plex Serif",
        FontWeight::MEDIUM,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/ibm-plex-serif/IBMPlexSerif-Regular.ttf",
        "IBM Plex Serif",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/liberation-serif/LiberationSerif-Bold.ttf",
        "Liberation Serif",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/liberation-serif/LiberationSerif-BoldItalic.ttf",
        "Liberation Serif",
        FontWeight::BOLD,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/liberation-serif/LiberationSerif-Italic.ttf",
        "Liberation Serif",
        FontWeight::NORMAL,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/liberation-serif/LiberationSerif-Regular.ttf",
        "Liberation Serif",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/libre-baskerville/LibreBaskerville-Bold.ttf",
        "Libre Baskerville",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/libre-baskerville/LibreBaskerville-Italic.ttf",
        "Libre Baskerville",
        FontWeight::NORMAL,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/libre-baskerville/LibreBaskerville-Regular.ttf",
        "Libre Baskerville",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/lora/Lora-Bold.ttf",
        "Lora",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/lora/Lora-Italic.ttf",
        "Lora",
        FontWeight::NORMAL,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/lora/Lora-Medium.ttf",
        "Lora",
        FontWeight::MEDIUM,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/lora/Lora-Regular.ttf",
        "Lora",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/merriweather/Merriweather-Bold.ttf",
        "Merriweather",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/merriweather/Merriweather-Italic.ttf",
        "Merriweather",
        FontWeight::NORMAL,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/merriweather/Merriweather-Regular.ttf",
        "Merriweather",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/noto-serif/NotoSerif-Bold.ttf",
        "Noto Serif",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/noto-serif/NotoSerif-BoldItalic.ttf",
        "Noto Serif",
        FontWeight::BOLD,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/noto-serif/NotoSerif-Italic.ttf",
        "Noto Serif",
        FontWeight::NORMAL,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/noto-serif/NotoSerif-Light.ttf",
        "Noto Serif",
        FontWeight::LIGHT,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/noto-serif/NotoSerif-Medium.ttf",
        "Noto Serif",
        FontWeight::MEDIUM,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/noto-serif/NotoSerif-Regular.ttf",
        "Noto Serif",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/playfair-display/PlayfairDisplay-Bold.ttf",
        "Playfair Display",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/playfair-display/PlayfairDisplay-Italic.ttf",
        "Playfair Display",
        FontWeight::NORMAL,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/playfair-display/PlayfairDisplay-Regular.ttf",
        "Playfair Display",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/pt-serif/PTSerif-Bold.ttf",
        "PT Serif",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/pt-serif/PTSerif-Italic.ttf",
        "PT Serif",
        FontWeight::NORMAL,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/pt-serif/PTSerif-Regular.ttf",
        "PT Serif",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/source-serif-4/SourceSerif4-Bold.ttf",
        "Source Serif 4",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/source-serif-4/SourceSerif4-Regular.ttf",
        "Source Serif 4",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/serif/source-serif-4/SourceSerif4-SemiBold.ttf",
        "Source Serif 4",
        FontWeight::SEMI_BOLD,
        FontStyle::Normal
    ));
}

#[cfg(feature = "fonts-mono")]
#[allow(clippy::too_many_lines)]
pub(crate) fn add_mono_fonts(database: &mut FontDatabase) {
    database.add_face(bundled_face!(
        "../assets/fonts/mono/cousine/Cousine-Bold.ttf",
        "Cousine",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/cousine/Cousine-Italic.ttf",
        "Cousine",
        FontWeight::NORMAL,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/cousine/Cousine-Regular.ttf",
        "Cousine",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/fira-code/FiraCode-Bold.ttf",
        "Fira Code",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/fira-code/FiraCode-Medium.ttf",
        "Fira Code",
        FontWeight::MEDIUM,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/fira-code/FiraCode-Regular.ttf",
        "Fira Code",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/fira-code/FiraCode-SemiBold.ttf",
        "Fira Code",
        FontWeight::SEMI_BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/ibm-plex-mono/IBMPlexMono-Bold.ttf",
        "IBM Plex Mono",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/ibm-plex-mono/IBMPlexMono-Italic.ttf",
        "IBM Plex Mono",
        FontWeight::NORMAL,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/ibm-plex-mono/IBMPlexMono-Medium.ttf",
        "IBM Plex Mono",
        FontWeight::MEDIUM,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/ibm-plex-mono/IBMPlexMono-Regular.ttf",
        "IBM Plex Mono",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/ibm-plex-mono/IBMPlexMono-SemiBold.ttf",
        "IBM Plex Mono",
        FontWeight::SEMI_BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/inconsolata/Inconsolata-Bold.ttf",
        "Inconsolata",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/inconsolata/Inconsolata-Regular.ttf",
        "Inconsolata",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/jetbrains-mono/JetBrainsMono-Bold.ttf",
        "JetBrains Mono",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/jetbrains-mono/JetBrainsMono-Italic.ttf",
        "JetBrains Mono",
        FontWeight::NORMAL,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/jetbrains-mono/JetBrainsMono-Medium.ttf",
        "JetBrains Mono",
        FontWeight::MEDIUM,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/jetbrains-mono/JetBrainsMono-Regular.ttf",
        "JetBrains Mono",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/jetbrains-mono/JetBrainsMono-SemiBold.ttf",
        "JetBrains Mono",
        FontWeight::SEMI_BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/liberation-mono/LiberationMono-Bold.ttf",
        "Liberation Mono",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/liberation-mono/LiberationMono-BoldItalic.ttf",
        "Liberation Mono",
        FontWeight::BOLD,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/liberation-mono/LiberationMono-Italic.ttf",
        "Liberation Mono",
        FontWeight::NORMAL,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/liberation-mono/LiberationMono-Regular.ttf",
        "Liberation Mono",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/noto-sans-mono/NotoSansMono-Bold.ttf",
        "Noto Sans Mono",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/noto-sans-mono/NotoSansMono-Light.ttf",
        "Noto Sans Mono",
        FontWeight::LIGHT,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/noto-sans-mono/NotoSansMono-Medium.ttf",
        "Noto Sans Mono",
        FontWeight::MEDIUM,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/noto-sans-mono/NotoSansMono-Regular.ttf",
        "Noto Sans Mono",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/roboto-mono/RobotoMono-Bold.ttf",
        "Roboto Mono",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/roboto-mono/RobotoMono-Italic.ttf",
        "Roboto Mono",
        FontWeight::NORMAL,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/roboto-mono/RobotoMono-Medium.ttf",
        "Roboto Mono",
        FontWeight::MEDIUM,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/roboto-mono/RobotoMono-Regular.ttf",
        "Roboto Mono",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/source-code-pro/SourceCodePro-Bold.ttf",
        "Source Code Pro",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/source-code-pro/SourceCodePro-Medium.ttf",
        "Source Code Pro",
        FontWeight::MEDIUM,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/source-code-pro/SourceCodePro-Regular.ttf",
        "Source Code Pro",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/source-code-pro/SourceCodePro-SemiBold.ttf",
        "Source Code Pro",
        FontWeight::SEMI_BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/space-mono/SpaceMono-Bold.ttf",
        "Space Mono",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/space-mono/SpaceMono-Italic.ttf",
        "Space Mono",
        FontWeight::NORMAL,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/space-mono/SpaceMono-Regular.ttf",
        "Space Mono",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/ubuntu-mono/UbuntuMono-Bold.ttf",
        "Ubuntu Mono",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/ubuntu-mono/UbuntuMono-Italic.ttf",
        "Ubuntu Mono",
        FontWeight::NORMAL,
        FontStyle::Italic
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/mono/ubuntu-mono/UbuntuMono-Regular.ttf",
        "Ubuntu Mono",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
}

#[cfg(feature = "fonts-display")]
#[allow(clippy::too_many_lines)]
pub(crate) fn add_display_fonts(database: &mut FontDatabase) {
    database.add_face(bundled_face!(
        "../assets/fonts/display/abril-fatface/AbrilFatface-Regular.ttf",
        "Abril Fatface",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/anton/Anton-Regular.ttf",
        "Anton",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/archivo/Archivo-Bold.ttf",
        "Archivo",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/archivo/Archivo-Regular.ttf",
        "Archivo",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/archivo/Archivo-SemiBold.ttf",
        "Archivo",
        FontWeight::SEMI_BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/barlow/Barlow-Bold.ttf",
        "Barlow",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/barlow/Barlow-Medium.ttf",
        "Barlow",
        FontWeight::MEDIUM,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/barlow/Barlow-Regular.ttf",
        "Barlow",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/bebas-neue/BebasNeue-Regular.ttf",
        "Bebas Neue",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/caveat/Caveat-Bold.ttf",
        "Caveat",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/caveat/Caveat-Regular.ttf",
        "Caveat",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/comfortaa/Comfortaa-Bold.ttf",
        "Comfortaa",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/comfortaa/Comfortaa-Regular.ttf",
        "Comfortaa",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/dancing-script/DancingScript-Bold.ttf",
        "Dancing Script",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/dancing-script/DancingScript-Regular.ttf",
        "Dancing Script",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/josefin-sans/JosefinSans-Bold.ttf",
        "Josefin Sans",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/josefin-sans/JosefinSans-Regular.ttf",
        "Josefin Sans",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/josefin-sans/JosefinSans-SemiBold.ttf",
        "Josefin Sans",
        FontWeight::SEMI_BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/oswald/Oswald-Bold.ttf",
        "Oswald",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/oswald/Oswald-Medium.ttf",
        "Oswald",
        FontWeight::MEDIUM,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/oswald/Oswald-Regular.ttf",
        "Oswald",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/pacifico/Pacifico-Regular.ttf",
        "Pacifico",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/quicksand/Quicksand-Bold.ttf",
        "Quicksand",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/quicksand/Quicksand-Medium.ttf",
        "Quicksand",
        FontWeight::MEDIUM,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/quicksand/Quicksand-Regular.ttf",
        "Quicksand",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/space-grotesk/SpaceGrotesk-Bold.ttf",
        "Space Grotesk",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/space-grotesk/SpaceGrotesk-Medium.ttf",
        "Space Grotesk",
        FontWeight::MEDIUM,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/space-grotesk/SpaceGrotesk-Regular.ttf",
        "Space Grotesk",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/syne/Syne-Bold.ttf",
        "Syne",
        FontWeight::BOLD,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/syne/Syne-Regular.ttf",
        "Syne",
        FontWeight::NORMAL,
        FontStyle::Normal
    ));
    database.add_face(bundled_face!(
        "../assets/fonts/display/syne/Syne-SemiBold.ttf",
        "Syne",
        FontWeight::SEMI_BOLD,
        FontStyle::Normal
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(any(
        feature = "fonts-sans",
        feature = "fonts-serif",
        feature = "fonts-mono",
        feature = "fonts-display"
    ))]
    use crate::FontDatabase;

    #[test]
    fn catalog_always_includes_ubuntu() {
        let catalog = bundled_font_catalog();
        let ubuntu: Vec<_> = catalog.iter().filter(|f| f.family == "Ubuntu").collect();
        assert_eq!(ubuntu.len(), 4);
    }

    #[test]
    #[cfg(feature = "fonts-all")]
    fn all_bundled_fonts_parse_and_register() {
        let catalog = bundled_font_catalog();
        assert_eq!(catalog.len(), 199);

        let db = FontDatabase::with_all_bundled_fonts();
        let default = db.default_face().expect("default face is set");
        assert_eq!(default.family().as_str(), "Ubuntu");
        assert_eq!(default.weight(), FontWeight::NORMAL);

        let families = db.families();
        assert_eq!(families.len(), 59);
        assert_eq!(db.faces().len(), 199);

        for face in db.faces() {
            assert!(
                face.has_glyph('A'),
                "face {:?} {:?} {:?} missing ASCII 'A'",
                face.family(),
                face.weight(),
                face.style()
            );
        }
    }

    #[test]
    #[cfg(feature = "fonts-sans")]
    fn sans_pack_registers_expected_families() {
        let mut db = FontDatabase::bundled();
        db.add_sans_fonts();
        assert!(db.families().contains(&"Inter"));
        assert!(db.families().contains(&"Roboto"));
        assert!(db.families().contains(&"Liberation Sans"));
        assert!(db.families().contains(&"Noto Sans"));
    }

    #[test]
    #[cfg(feature = "fonts-serif")]
    fn serif_pack_registers_expected_families() {
        let mut db = FontDatabase::bundled();
        db.add_serif_fonts();
        assert!(db.families().contains(&"Merriweather"));
        assert!(db.families().contains(&"Playfair Display"));
        assert!(db.families().contains(&"Liberation Serif"));
        assert!(db.families().contains(&"Noto Serif"));
    }

    #[test]
    #[cfg(feature = "fonts-mono")]
    fn mono_pack_registers_expected_families() {
        let mut db = FontDatabase::bundled();
        db.add_mono_fonts();
        assert!(db.families().contains(&"JetBrains Mono"));
        assert!(db.families().contains(&"Fira Code"));
        assert!(db.families().contains(&"Liberation Mono"));
        assert!(db.families().contains(&"Noto Sans Mono"));
    }

    #[test]
    #[cfg(feature = "fonts-display")]
    fn display_pack_registers_expected_families() {
        let mut db = FontDatabase::bundled();
        db.add_display_fonts();
        assert!(db.families().contains(&"Oswald"));
        assert!(db.families().contains(&"Space Grotesk"));
        assert!(db.families().contains(&"Caveat"));
        assert!(db.families().contains(&"Pacifico"));
    }
}
