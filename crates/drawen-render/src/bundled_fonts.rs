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

#[cfg(any(
    feature = "fonts-sans",
    feature = "fonts-serif",
    feature = "fonts-mono",
    feature = "fonts-display"
))]
fn build_pack_faces<T>(
    assets: &[T],
    fields: impl Fn(&T) -> (&str, u16, bool, &[u8]),
) -> Vec<FontFace> {
    assets
        .iter()
        .map(|asset| {
            let (family, weight, italic, bytes) = fields(asset);
            let style = if italic {
                FontStyle::Italic
            } else {
                FontStyle::Normal
            };
            FontFace::from_bytes_with_descriptor(
                bytes,
                FontDescriptor::new(
                    family,
                    FontWeight::new(weight).expect("valid bundled font weight"),
                    style,
                ),
            )
            .expect("bundled font asset must be valid")
        })
        .collect()
}

#[cfg(feature = "fonts-sans")]
pub(crate) fn add_sans_fonts(database: &mut FontDatabase) {
    static FACES: OnceLock<Vec<FontFace>> = OnceLock::new();
    let faces = FACES.get_or_init(|| {
        build_pack_faces(drawen_fonts_sans::FACES, |a| {
            (a.family, a.weight, a.italic, a.bytes)
        })
    });
    for face in faces {
        database.add_face(face.clone());
    }
}

#[cfg(feature = "fonts-serif")]
pub(crate) fn add_serif_fonts(database: &mut FontDatabase) {
    static FACES: OnceLock<Vec<FontFace>> = OnceLock::new();
    let faces = FACES.get_or_init(|| {
        build_pack_faces(drawen_fonts_serif::FACES, |a| {
            (a.family, a.weight, a.italic, a.bytes)
        })
    });
    for face in faces {
        database.add_face(face.clone());
    }
}

#[cfg(feature = "fonts-mono")]
pub(crate) fn add_mono_fonts(database: &mut FontDatabase) {
    static FACES: OnceLock<Vec<FontFace>> = OnceLock::new();
    let faces = FACES.get_or_init(|| {
        build_pack_faces(drawen_fonts_mono::FACES, |a| {
            (a.family, a.weight, a.italic, a.bytes)
        })
    });
    for face in faces {
        database.add_face(face.clone());
    }
}

#[cfg(feature = "fonts-display")]
pub(crate) fn add_display_fonts(database: &mut FontDatabase) {
    static FACES: OnceLock<Vec<FontFace>> = OnceLock::new();
    let faces = FACES.get_or_init(|| {
        build_pack_faces(drawen_fonts_display::FACES, |a| {
            (a.family, a.weight, a.italic, a.bytes)
        })
    });
    for face in faces {
        database.add_face(face.clone());
    }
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
