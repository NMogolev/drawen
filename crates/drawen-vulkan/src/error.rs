//! Renderer errors, mirroring the shape-related subset of the wgpu executor.

use core::fmt;

/// Why a [`crate::VulkanRenderer`] could not execute a display list.
#[derive(Debug)]
pub enum Error {
    /// A coordinate, radius, width, or transform component was not finite.
    NonFiniteGeometry,
    /// A scale factor was not finite and positive.
    InvalidScaleFactor,
    /// A restore was issued without a preceding save.
    UnmatchedRestore,
    /// A clip pop was issued without a preceding clip.
    UnmatchedClipPop,
    /// Rendering ended with a state that was never restored.
    UnmatchedSave,
    /// The display list uses a command this milestone does not execute yet.
    UnsupportedCommand(&'static str),
    /// A surface or target size was zero.
    InvalidSize,
    /// No supported sRGB render-target format was found.
    UnsupportedFormat,
    /// Presentation was requested before any frame was rasterized.
    NoRetainedFrame,
    /// The glyph atlas overflowed even at maximum size after compaction.
    TextAtlasFull,
    /// A `DrawTexture` command referenced an identifier that was never registered.
    UnknownTexture,
    /// The underlying Vulkan layer failed.
    Ember(ember::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonFiniteGeometry => {
                formatter.write_str("renderer received non-finite or negative geometry")
            }
            Self::InvalidScaleFactor => {
                formatter.write_str("render scale factor must be finite and positive")
            }
            Self::UnmatchedRestore => {
                formatter.write_str("display list restored an empty state stack")
            }
            Self::UnmatchedClipPop => {
                formatter.write_str("display list popped an empty clip stack")
            }
            Self::UnmatchedSave => {
                formatter.write_str("display list ended with an unbalanced save")
            }
            Self::UnsupportedCommand(what) => {
                write!(formatter, "{what} rendering is not supported yet")
            }
            Self::InvalidSize => formatter.write_str("renderer size must be non-zero"),
            Self::UnsupportedFormat => {
                formatter.write_str("no supported sRGB render-target format")
            }
            Self::NoRetainedFrame => {
                formatter.write_str("no frame was rasterized before presentation")
            }
            Self::TextAtlasFull => {
                formatter.write_str("glyph atlas overflowed at maximum size after compaction")
            }
            Self::UnknownTexture => {
                formatter.write_str("display list drew a texture that was never registered")
            }
            Self::Ember(error) => write!(formatter, "Vulkan error: {error}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Ember(error) => Some(error),
            _ => None,
        }
    }
}

impl From<ember::Error> for Error {
    fn from(error: ember::Error) -> Self {
        Self::Ember(error)
    }
}

impl From<ash::vk::Result> for Error {
    fn from(result: ash::vk::Result) -> Self {
        Self::Ember(result.into())
    }
}

/// Convenience result for renderer operations.
pub type Result<T> = core::result::Result<T, Error>;
