//! Failure modes of the lean Vulkan layer.

use core::fmt;

/// A result whose error is an [`Error`].
pub type Result<T> = core::result::Result<T, Error>;

/// Something ember could not do.
///
/// Ember is experimental: variants describe concrete failures instead of
/// hiding them behind one opaque catch-all, so callers can decide what is
/// worth retrying.
#[derive(Debug)]
pub enum Error {
    /// The Vulkan loader could not be loaded.
    Loading(ash::LoadingError),
    /// A Vulkan call returned an error.
    Vulkan(ash::vk::Result),
    /// A native window or display handle could not be obtained.
    Handle(raw_window_handle::HandleError),
    /// The loader does not support Vulkan 1.1, which ember requires.
    ApiVersion,
    /// No physical device offers Vulkan 1.1, a graphics queue, and swapchains.
    NoSuitableDevice,
    /// The selected graphics queue cannot present to this surface.
    PresentUnsupported,
    /// The surface advertises no color format.
    NoSurfaceFormat,
    /// This kind of native window is not supported yet.
    UnsupportedWindow(&'static str),
    /// Validation was explicitly requested but the Khronos layer is missing.
    ValidationUnavailable,
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Loading(error) => write!(formatter, "could not load Vulkan: {error}"),
            Self::Vulkan(result) => write!(formatter, "Vulkan call failed: {result:?}"),
            Self::Handle(error) => write!(formatter, "native handle unavailable: {error}"),
            Self::ApiVersion => formatter.write_str("ember requires a Vulkan 1.1 loader"),
            Self::NoSuitableDevice => {
                formatter.write_str("no Vulkan 1.1 device with a graphics queue and swapchains")
            }
            Self::PresentUnsupported => {
                formatter.write_str("the graphics queue cannot present to this surface")
            }
            Self::NoSurfaceFormat => formatter.write_str("the surface advertises no color format"),
            Self::UnsupportedWindow(detail) => {
                write!(formatter, "unsupported native window: {detail}")
            }
            Self::ValidationUnavailable => {
                formatter.write_str("VK_LAYER_KHRONOS_validation is not installed")
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Loading(error) => Some(error),
            Self::Vulkan(_)
            | Self::Handle(_)
            | Self::ApiVersion
            | Self::NoSuitableDevice
            | Self::PresentUnsupported
            | Self::NoSurfaceFormat
            | Self::UnsupportedWindow(_)
            | Self::ValidationUnavailable => None,
        }
    }
}

impl From<ash::LoadingError> for Error {
    fn from(error: ash::LoadingError) -> Self {
        Self::Loading(error)
    }
}

impl From<ash::vk::Result> for Error {
    fn from(result: ash::vk::Result) -> Self {
        Self::Vulkan(result)
    }
}

impl From<raw_window_handle::HandleError> for Error {
    fn from(error: raw_window_handle::HandleError) -> Self {
        Self::Handle(error)
    }
}
