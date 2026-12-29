//! Optional bundled display and script TrueType font pack for Drawen.
//!
//! This crate is an internal asset pack consumed by `drawen-render` when its
//! `fonts-display` feature is enabled. Every bundled TrueType face carries its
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
        family: "Abril Fatface",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/abril-fatface/AbrilFatface-Regular.ttf"),
    },
    FontAsset {
        family: "Anton",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/anton/Anton-Regular.ttf"),
    },
    FontAsset {
        family: "Archivo",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/archivo/Archivo-Bold.ttf"),
    },
    FontAsset {
        family: "Archivo",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/archivo/Archivo-Regular.ttf"),
    },
    FontAsset {
        family: "Archivo",
        weight: 600,
        italic: false,
        bytes: include_bytes!("../assets/archivo/Archivo-SemiBold.ttf"),
    },
    FontAsset {
        family: "Barlow",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/barlow/Barlow-Bold.ttf"),
    },
    FontAsset {
        family: "Barlow",
        weight: 500,
        italic: false,
        bytes: include_bytes!("../assets/barlow/Barlow-Medium.ttf"),
    },
    FontAsset {
        family: "Barlow",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/barlow/Barlow-Regular.ttf"),
    },
    FontAsset {
        family: "Bebas Neue",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/bebas-neue/BebasNeue-Regular.ttf"),
    },
    FontAsset {
        family: "Caveat",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/caveat/Caveat-Bold.ttf"),
    },
    FontAsset {
        family: "Caveat",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/caveat/Caveat-Regular.ttf"),
    },
    FontAsset {
        family: "Comfortaa",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/comfortaa/Comfortaa-Bold.ttf"),
    },
    FontAsset {
        family: "Comfortaa",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/comfortaa/Comfortaa-Regular.ttf"),
    },
    FontAsset {
        family: "Dancing Script",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/dancing-script/DancingScript-Bold.ttf"),
    },
    FontAsset {
        family: "Dancing Script",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/dancing-script/DancingScript-Regular.ttf"),
    },
    FontAsset {
        family: "Josefin Sans",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/josefin-sans/JosefinSans-Bold.ttf"),
    },
    FontAsset {
        family: "Josefin Sans",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/josefin-sans/JosefinSans-Regular.ttf"),
    },
    FontAsset {
        family: "Josefin Sans",
        weight: 600,
        italic: false,
        bytes: include_bytes!("../assets/josefin-sans/JosefinSans-SemiBold.ttf"),
    },
    FontAsset {
        family: "Oswald",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/oswald/Oswald-Bold.ttf"),
    },
    FontAsset {
        family: "Oswald",
        weight: 500,
        italic: false,
        bytes: include_bytes!("../assets/oswald/Oswald-Medium.ttf"),
    },
    FontAsset {
        family: "Oswald",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/oswald/Oswald-Regular.ttf"),
    },
    FontAsset {
        family: "Pacifico",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/pacifico/Pacifico-Regular.ttf"),
    },
    FontAsset {
        family: "Quicksand",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/quicksand/Quicksand-Bold.ttf"),
    },
    FontAsset {
        family: "Quicksand",
        weight: 500,
        italic: false,
        bytes: include_bytes!("../assets/quicksand/Quicksand-Medium.ttf"),
    },
    FontAsset {
        family: "Quicksand",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/quicksand/Quicksand-Regular.ttf"),
    },
    FontAsset {
        family: "Space Grotesk",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/space-grotesk/SpaceGrotesk-Bold.ttf"),
    },
    FontAsset {
        family: "Space Grotesk",
        weight: 500,
        italic: false,
        bytes: include_bytes!("../assets/space-grotesk/SpaceGrotesk-Medium.ttf"),
    },
    FontAsset {
        family: "Space Grotesk",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/space-grotesk/SpaceGrotesk-Regular.ttf"),
    },
    FontAsset {
        family: "Syne",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/syne/Syne-Bold.ttf"),
    },
    FontAsset {
        family: "Syne",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/syne/Syne-Regular.ttf"),
    },
    FontAsset {
        family: "Syne",
        weight: 600,
        italic: false,
        bytes: include_bytes!("../assets/syne/Syne-SemiBold.ttf"),
    },
];
