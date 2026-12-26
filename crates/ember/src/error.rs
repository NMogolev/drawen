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
    /// GPU memory could not be allocated or freed.
    Allocation(gpu_allocator::AllocationError),
    /// A host-visible operation was attempted on device-only memory.
    NotHostVisible,
    /// A read or write exceeds the resource's size.
    OutOfBounds,
    /// A size was zero or otherwise invalid for the resource.
    InvalidSize,
    /// Uploaded bytes do not match the destination's dimensions.
    SizeMismatch,
    /// A SPIR-V blob is not a whole number of 32-bit words.
    InvalidSpirv,
    /// A required optional Vulkan extension is not supported by this device.
    UnsupportedExtension(&'static str),
    /// A DMA-BUF descriptor, plane layout, or file descriptor was invalid.
    InvalidDmaBuf(&'static str),
}

impl Error {
    /// Whether this error reports `VK_ERROR_DEVICE_LOST`.
    ///
    /// A lost device can execute no further work and every object created
    /// from it is dead. Best-effort recovery means building a fresh context
    /// and resources, not retrying on the same device.
    #[must_use]
    pub fn is_device_lost(&self) -> bool {
        matches!(self, Self::Vulkan(ash::vk::Result::ERROR_DEVICE_LOST))
    }

    /// Whether this error reports that no usable Vulkan exists on this machine.
    ///
    /// Besides a missing loader, an old API version, or no suitable device,
    /// this covers `VK_ERROR_INCOMPATIBLE_DRIVER` from instance creation: the
    /// loader is present but no installed driver supports Vulkan 1.1, as on
    /// CI runners and machines without GPU drivers. That is an environment
    /// condition, not a bug: tests and benchmarks skip, and applications fall
    /// back to another renderer.
    #[must_use]
    pub fn is_missing_vulkan(&self) -> bool {
        matches!(
            self,
            Self::Loading(_)
                | Self::ApiVersion
                | Self::NoSuitableDevice
                | Self::Vulkan(ash::vk::Result::ERROR_INCOMPATIBLE_DRIVER)
        )
    }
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
            Self::Allocation(error) => write!(formatter, "GPU memory allocation failed: {error}"),
            Self::NotHostVisible => formatter.write_str("resource memory is not host-visible"),
            Self::OutOfBounds => formatter.write_str("read or write exceeds the resource size"),
            Self::InvalidSize => formatter.write_str("resource size is zero or invalid"),
            Self::SizeMismatch => {
                formatter.write_str("uploaded bytes do not match the destination dimensions")
            }
            Self::InvalidSpirv => {
                formatter.write_str("SPIR-V blob is not a whole number of 32-bit words")
            }
            Self::UnsupportedExtension(ext) => {
                write!(formatter, "required Vulkan extension is unavailable: {ext}")
            }
            Self::InvalidDmaBuf(detail) => {
                write!(formatter, "invalid DMA-BUF descriptor: {detail}")
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Loading(error) => Some(error),
            Self::Allocation(error) => Some(error),
            Self::Vulkan(_)
            | Self::Handle(_)
            | Self::ApiVersion
            | Self::NoSuitableDevice
            | Self::PresentUnsupported
            | Self::NoSurfaceFormat
            | Self::UnsupportedWindow(_)
            | Self::ValidationUnavailable
            | Self::NotHostVisible
            | Self::OutOfBounds
            | Self::InvalidSize
            | Self::SizeMismatch
            | Self::InvalidSpirv
            | Self::UnsupportedExtension(_)
            | Self::InvalidDmaBuf(_) => None,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_loss_is_classified() {
        assert!(Error::from(ash::vk::Result::ERROR_DEVICE_LOST).is_device_lost());
        assert!(!Error::from(ash::vk::Result::ERROR_OUT_OF_DATE_KHR).is_device_lost());
        assert!(!Error::InvalidSize.is_device_lost());
    }

    #[test]
    fn missing_vulkan_is_classified() {
        assert!(Error::from(ash::vk::Result::ERROR_INCOMPATIBLE_DRIVER).is_missing_vulkan());
        assert!(Error::ApiVersion.is_missing_vulkan());
        assert!(Error::NoSuitableDevice.is_missing_vulkan());
        assert!(!Error::from(ash::vk::Result::ERROR_DEVICE_LOST).is_missing_vulkan());
        assert!(!Error::from(ash::vk::Result::ERROR_OUT_OF_HOST_MEMORY).is_missing_vulkan());
        assert!(!Error::InvalidSize.is_missing_vulkan());
    }
}
