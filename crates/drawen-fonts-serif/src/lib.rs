//! Optional bundled serif TrueType font pack for Drawen.
//!
//! This crate is an internal asset pack consumed by `drawen-render` when its
//! `fonts-serif` feature is enabled. Every bundled TrueType face carries its
//! license text alongside the font files in `assets/`.

/// Static metadata and raw TrueType bytes for one bundled font face.
#[derive(Clone, Copy, Debug)]
pub struct FontAsset {
    /// Registered font family name.
    pub family: &'static str,
    /// Numeric CSS/OpenType weight (for example `400` normal, `700` bold).
    pub weight: u16,
    /// Whether this face is italic.
    pub italic: bool,
    /// Raw static TrueType bytes.
    pub bytes: &'static [u8],
}

/// All bundled font faces in this pack.
pub const FACES: &[FontAsset] = &[
    FontAsset {
        family: "Bitter",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/bitter/Bitter-Bold.ttf"),
    },
    FontAsset {
        family: "Bitter",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/bitter/Bitter-Regular.ttf"),
    },
    FontAsset {
        family: "Bitter",
        weight: 600,
        italic: false,
        bytes: include_bytes!("../assets/bitter/Bitter-SemiBold.ttf"),
    },
    FontAsset {
        family: "Cormorant Garamond",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/cormorant-garamond/CormorantGaramond-Bold.ttf"),
    },
    FontAsset {
        family: "Cormorant Garamond",
        weight: 400,
        italic: true,
        bytes: include_bytes!("../assets/cormorant-garamond/CormorantGaramond-Italic.ttf"),
    },
    FontAsset {
        family: "Cormorant Garamond",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/cormorant-garamond/CormorantGaramond-Regular.ttf"),
    },
    FontAsset {
        family: "Cormorant Garamond",
        weight: 600,
        italic: false,
        bytes: include_bytes!("../assets/cormorant-garamond/CormorantGaramond-SemiBold.ttf"),
    },
    FontAsset {
        family: "Crimson Pro",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/crimson-pro/CrimsonPro-Bold.ttf"),
    },
    FontAsset {
        family: "Crimson Pro",
        weight: 400,
        italic: true,
        bytes: include_bytes!("../assets/crimson-pro/CrimsonPro-Italic.ttf"),
    },
    FontAsset {
        family: "Crimson Pro",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/crimson-pro/CrimsonPro-Regular.ttf"),
    },
    FontAsset {
        family: "Crimson Pro",
        weight: 600,
        italic: false,
        bytes: include_bytes!("../assets/crimson-pro/CrimsonPro-SemiBold.ttf"),
    },
    FontAsset {
        family: "EB Garamond",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/eb-garamond/EBGaramond-Bold.ttf"),
    },
    FontAsset {
        family: "EB Garamond",
        weight: 400,
        italic: true,
        bytes: include_bytes!("../assets/eb-garamond/EBGaramond-Italic.ttf"),
    },
    FontAsset {
        family: "EB Garamond",
        weight: 500,
        italic: false,
        bytes: include_bytes!("../assets/eb-garamond/EBGaramond-Medium.ttf"),
    },
    FontAsset {
        family: "EB Garamond",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/eb-garamond/EBGaramond-Regular.ttf"),
    },
    FontAsset {
        family: "IBM Plex Serif",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/ibm-plex-serif/IBMPlexSerif-Bold.ttf"),
    },
    FontAsset {
        family: "IBM Plex Serif",
        weight: 400,
        italic: true,
        bytes: include_bytes!("../assets/ibm-plex-serif/IBMPlexSerif-Italic.ttf"),
    },
    FontAsset {
        family: "IBM Plex Serif",
        weight: 500,
        italic: false,
        bytes: include_bytes!("../assets/ibm-plex-serif/IBMPlexSerif-Medium.ttf"),
    },
    FontAsset {
        family: "IBM Plex Serif",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/ibm-plex-serif/IBMPlexSerif-Regular.ttf"),
    },
    FontAsset {
        family: "Liberation Serif",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/liberation-serif/LiberationSerif-Bold.ttf"),
    },
    FontAsset {
        family: "Liberation Serif",
        weight: 700,
        italic: true,
        bytes: include_bytes!("../assets/liberation-serif/LiberationSerif-BoldItalic.ttf"),
    },
    FontAsset {
        family: "Liberation Serif",
        weight: 400,
        italic: true,
        bytes: include_bytes!("../assets/liberation-serif/LiberationSerif-Italic.ttf"),
    },
    FontAsset {
        family: "Liberation Serif",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/liberation-serif/LiberationSerif-Regular.ttf"),
    },
    FontAsset {
        family: "Libre Baskerville",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/libre-baskerville/LibreBaskerville-Bold.ttf"),
    },
    FontAsset {
        family: "Libre Baskerville",
        weight: 400,
        italic: true,
        bytes: include_bytes!("../assets/libre-baskerville/LibreBaskerville-Italic.ttf"),
    },
    FontAsset {
        family: "Libre Baskerville",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/libre-baskerville/LibreBaskerville-Regular.ttf"),
    },
    FontAsset {
        family: "Lora",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/lora/Lora-Bold.ttf"),
    },
    FontAsset {
        family: "Lora",
        weight: 400,
        italic: true,
        bytes: include_bytes!("../assets/lora/Lora-Italic.ttf"),
    },
    FontAsset {
        family: "Lora",
        weight: 500,
        italic: false,
        bytes: include_bytes!("../assets/lora/Lora-Medium.ttf"),
    },
    FontAsset {
        family: "Lora",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/lora/Lora-Regular.ttf"),
    },
    FontAsset {
        family: "Merriweather",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/merriweather/Merriweather-Bold.ttf"),
    },
    FontAsset {
        family: "Merriweather",
        weight: 400,
        italic: true,
        bytes: include_bytes!("../assets/merriweather/Merriweather-Italic.ttf"),
    },
    FontAsset {
        family: "Merriweather",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/merriweather/Merriweather-Regular.ttf"),
    },
    FontAsset {
        family: "Noto Serif",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/noto-serif/NotoSerif-Bold.ttf"),
    },
    FontAsset {
        family: "Noto Serif",
        weight: 700,
        italic: true,
        bytes: include_bytes!("../assets/noto-serif/NotoSerif-BoldItalic.ttf"),
    },
    FontAsset {
        family: "Noto Serif",
        weight: 400,
        italic: true,
        bytes: include_bytes!("../assets/noto-serif/NotoSerif-Italic.ttf"),
    },
    FontAsset {
        family: "Noto Serif",
        weight: 300,
        italic: false,
        bytes: include_bytes!("../assets/noto-serif/NotoSerif-Light.ttf"),
    },
    FontAsset {
        family: "Noto Serif",
        weight: 500,
        italic: false,
        bytes: include_bytes!("../assets/noto-serif/NotoSerif-Medium.ttf"),
    },
    FontAsset {
        family: "Noto Serif",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/noto-serif/NotoSerif-Regular.ttf"),
    },
    FontAsset {
        family: "Playfair Display",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/playfair-display/PlayfairDisplay-Bold.ttf"),
    },
    FontAsset {
        family: "Playfair Display",
        weight: 400,
        italic: true,
        bytes: include_bytes!("../assets/playfair-display/PlayfairDisplay-Italic.ttf"),
    },
    FontAsset {
        family: "Playfair Display",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/playfair-display/PlayfairDisplay-Regular.ttf"),
    },
    FontAsset {
        family: "PT Serif",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/pt-serif/PTSerif-Bold.ttf"),
    },
    FontAsset {
        family: "PT Serif",
        weight: 400,
        italic: true,
        bytes: include_bytes!("../assets/pt-serif/PTSerif-Italic.ttf"),
    },
    FontAsset {
        family: "PT Serif",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/pt-serif/PTSerif-Regular.ttf"),
    },
    FontAsset {
        family: "Source Serif 4",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/source-serif-4/SourceSerif4-Bold.ttf"),
    },
    FontAsset {
        family: "Source Serif 4",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/source-serif-4/SourceSerif4-Regular.ttf"),
    },
    FontAsset {
        family: "Source Serif 4",
        weight: 600,
        italic: false,
        bytes: include_bytes!("../assets/source-serif-4/SourceSerif4-SemiBold.ttf"),
    },
];
