//! Optional bundled monospace TrueType font pack for Drawen.
//!
//! This crate is an internal asset pack consumed by `drawen-render` when its
//! `fonts-mono` feature is enabled. Every bundled TrueType face carries its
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
        family: "Cousine",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/cousine/Cousine-Bold.ttf"),
    },
    FontAsset {
        family: "Cousine",
        weight: 400,
        italic: true,
        bytes: include_bytes!("../assets/cousine/Cousine-Italic.ttf"),
    },
    FontAsset {
        family: "Cousine",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/cousine/Cousine-Regular.ttf"),
    },
    FontAsset {
        family: "Fira Code",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/fira-code/FiraCode-Bold.ttf"),
    },
    FontAsset {
        family: "Fira Code",
        weight: 500,
        italic: false,
        bytes: include_bytes!("../assets/fira-code/FiraCode-Medium.ttf"),
    },
    FontAsset {
        family: "Fira Code",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/fira-code/FiraCode-Regular.ttf"),
    },
    FontAsset {
        family: "Fira Code",
        weight: 600,
        italic: false,
        bytes: include_bytes!("../assets/fira-code/FiraCode-SemiBold.ttf"),
    },
    FontAsset {
        family: "IBM Plex Mono",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/ibm-plex-mono/IBMPlexMono-Bold.ttf"),
    },
    FontAsset {
        family: "IBM Plex Mono",
        weight: 400,
        italic: true,
        bytes: include_bytes!("../assets/ibm-plex-mono/IBMPlexMono-Italic.ttf"),
    },
    FontAsset {
        family: "IBM Plex Mono",
        weight: 500,
        italic: false,
        bytes: include_bytes!("../assets/ibm-plex-mono/IBMPlexMono-Medium.ttf"),
    },
    FontAsset {
        family: "IBM Plex Mono",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/ibm-plex-mono/IBMPlexMono-Regular.ttf"),
    },
    FontAsset {
        family: "IBM Plex Mono",
        weight: 600,
        italic: false,
        bytes: include_bytes!("../assets/ibm-plex-mono/IBMPlexMono-SemiBold.ttf"),
    },
    FontAsset {
        family: "Inconsolata",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/inconsolata/Inconsolata-Bold.ttf"),
    },
    FontAsset {
        family: "Inconsolata",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/inconsolata/Inconsolata-Regular.ttf"),
    },
    FontAsset {
        family: "JetBrains Mono",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/jetbrains-mono/JetBrainsMono-Bold.ttf"),
    },
    FontAsset {
        family: "JetBrains Mono",
        weight: 400,
        italic: true,
        bytes: include_bytes!("../assets/jetbrains-mono/JetBrainsMono-Italic.ttf"),
    },
    FontAsset {
        family: "JetBrains Mono",
        weight: 500,
        italic: false,
        bytes: include_bytes!("../assets/jetbrains-mono/JetBrainsMono-Medium.ttf"),
    },
    FontAsset {
        family: "JetBrains Mono",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/jetbrains-mono/JetBrainsMono-Regular.ttf"),
    },
    FontAsset {
        family: "JetBrains Mono",
        weight: 600,
        italic: false,
        bytes: include_bytes!("../assets/jetbrains-mono/JetBrainsMono-SemiBold.ttf"),
    },
    FontAsset {
        family: "Liberation Mono",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/liberation-mono/LiberationMono-Bold.ttf"),
    },
    FontAsset {
        family: "Liberation Mono",
        weight: 700,
        italic: true,
        bytes: include_bytes!("../assets/liberation-mono/LiberationMono-BoldItalic.ttf"),
    },
    FontAsset {
        family: "Liberation Mono",
        weight: 400,
        italic: true,
        bytes: include_bytes!("../assets/liberation-mono/LiberationMono-Italic.ttf"),
    },
    FontAsset {
        family: "Liberation Mono",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/liberation-mono/LiberationMono-Regular.ttf"),
    },
    FontAsset {
        family: "Noto Sans Mono",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/noto-sans-mono/NotoSansMono-Bold.ttf"),
    },
    FontAsset {
        family: "Noto Sans Mono",
        weight: 300,
        italic: false,
        bytes: include_bytes!("../assets/noto-sans-mono/NotoSansMono-Light.ttf"),
    },
    FontAsset {
        family: "Noto Sans Mono",
        weight: 500,
        italic: false,
        bytes: include_bytes!("../assets/noto-sans-mono/NotoSansMono-Medium.ttf"),
    },
    FontAsset {
        family: "Noto Sans Mono",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/noto-sans-mono/NotoSansMono-Regular.ttf"),
    },
    FontAsset {
        family: "Roboto Mono",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/roboto-mono/RobotoMono-Bold.ttf"),
    },
    FontAsset {
        family: "Roboto Mono",
        weight: 400,
        italic: true,
        bytes: include_bytes!("../assets/roboto-mono/RobotoMono-Italic.ttf"),
    },
    FontAsset {
        family: "Roboto Mono",
        weight: 500,
        italic: false,
        bytes: include_bytes!("../assets/roboto-mono/RobotoMono-Medium.ttf"),
    },
    FontAsset {
        family: "Roboto Mono",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/roboto-mono/RobotoMono-Regular.ttf"),
    },
    FontAsset {
        family: "Source Code Pro",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/source-code-pro/SourceCodePro-Bold.ttf"),
    },
    FontAsset {
        family: "Source Code Pro",
        weight: 500,
        italic: false,
        bytes: include_bytes!("../assets/source-code-pro/SourceCodePro-Medium.ttf"),
    },
    FontAsset {
        family: "Source Code Pro",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/source-code-pro/SourceCodePro-Regular.ttf"),
    },
    FontAsset {
        family: "Source Code Pro",
        weight: 600,
        italic: false,
        bytes: include_bytes!("../assets/source-code-pro/SourceCodePro-SemiBold.ttf"),
    },
    FontAsset {
        family: "Space Mono",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/space-mono/SpaceMono-Bold.ttf"),
    },
    FontAsset {
        family: "Space Mono",
        weight: 400,
        italic: true,
        bytes: include_bytes!("../assets/space-mono/SpaceMono-Italic.ttf"),
    },
    FontAsset {
        family: "Space Mono",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/space-mono/SpaceMono-Regular.ttf"),
    },
    FontAsset {
        family: "Ubuntu Mono",
        weight: 700,
        italic: false,
        bytes: include_bytes!("../assets/ubuntu-mono/UbuntuMono-Bold.ttf"),
    },
    FontAsset {
        family: "Ubuntu Mono",
        weight: 400,
        italic: true,
        bytes: include_bytes!("../assets/ubuntu-mono/UbuntuMono-Italic.ttf"),
    },
    FontAsset {
        family: "Ubuntu Mono",
        weight: 400,
        italic: false,
        bytes: include_bytes!("../assets/ubuntu-mono/UbuntuMono-Regular.ttf"),
    },
];
