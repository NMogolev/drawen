//! Explicit Vulkan synchronization primitives: binary/`sync_file` semaphores,
//! timeline semaphores, and structured queue-submit sync descriptors.
//!
//! Used by DRM/Wayland compositors to wait on client acquire fences
//! (`wp_linux_drm_syncobj_v1`, `zwp_linux_explicit_synchronization_v1`,
//! `DMA_BUF_IOCTL_EXPORT_SYNC_FILE`) before sampling client textures and to
//! signal release semaphores or export Linux `sync_file` fds after rendering.

#[cfg(unix)]
use std::os::fd::{BorrowedFd, FromRawFd, IntoRawFd, OwnedFd};

use ash::vk::{self, Handle};

use crate::context::Context;
use crate::error::{Error, Result};

/// One semaphore to wait on before a Vulkan queue submission executes.
#[derive(Clone, Copy, Debug)]
pub struct WaitSemaphore {
    /// Binary or timeline semaphore handle.
    pub semaphore: vk::Semaphore,
    /// Pipeline stage at which GPU execution stalls until `semaphore` is
    /// signaled (for example `vk::PipelineStageFlags::FRAGMENT_SHADER` before
    /// sampling client DMA-BUF textures).
    pub stage: vk::PipelineStageFlags,
    /// Timeline counter value to wait for, or `None` for a binary semaphore.
    pub timeline_value: Option<u64>,
}

impl WaitSemaphore {
    /// Waits on a binary semaphore at `stage`.
    #[must_use]
    pub const fn binary(semaphore: vk::Semaphore, stage: vk::PipelineStageFlags) -> Self {
        Self {
            semaphore,
            stage,
            timeline_value: None,
        }
    }

    /// Waits on a timeline semaphore until its counter reaches `value` at `stage`.
    #[must_use]
    pub const fn timeline(
        semaphore: vk::Semaphore,
        stage: vk::PipelineStageFlags,
        value: u64,
    ) -> Self {
        Self {
            semaphore,
            stage,
            timeline_value: Some(value),
        }
    }
}

/// One semaphore to signal once a Vulkan queue submission completes.
#[derive(Clone, Copy, Debug)]
pub struct SignalSemaphore {
    /// Binary or timeline semaphore handle.
    pub semaphore: vk::Semaphore,
    /// Timeline counter value to signal, or `None` for a binary semaphore.
    pub timeline_value: Option<u64>,
}

impl SignalSemaphore {
    /// Signals a binary semaphore upon completion.
    #[must_use]
    pub const fn binary(semaphore: vk::Semaphore) -> Self {
        Self {
            semaphore,
            timeline_value: None,
        }
    }

    /// Signals a timeline semaphore to `value` upon completion.
    #[must_use]
    pub const fn timeline(semaphore: vk::Semaphore, value: u64) -> Self {
        Self {
            semaphore,
            timeline_value: Some(value),
        }
    }
}

/// Explicit wait/signal synchronization attached to a Vulkan queue submit.
#[derive(Clone, Copy, Debug, Default)]
pub struct SubmitSync<'a> {
    /// Semaphores to wait on before GPU execution.
    pub waits: &'a [WaitSemaphore],
    /// Semaphores to signal after GPU execution.
    pub signals: &'a [SignalSemaphore],
    /// Optional external fence to signal (`vk::Fence::null()` uses the
    /// renderer's internal slot fence).
    pub fence: vk::Fence,
}

/// An owned binary `VkSemaphore`, optionally configured for Linux `sync_file`
/// fd import/export (`VK_KHR_external_semaphore_fd`).
pub struct SyncSemaphore {
    context: Context,
    handle: vk::Semaphore,
}

impl SyncSemaphore {
    /// Creates a plain binary Vulkan semaphore.
    ///
    /// # Errors
    ///
    /// Returns a Vulkan error if the semaphore cannot be created.
    pub fn new(context: &Context) -> Result<Self> {
        let info = vk::SemaphoreCreateInfo::default();
        // SAFETY: default binary semaphore create info is valid for this device.
        let handle = unsafe { context.device().create_semaphore(&info, None) }?;
        Ok(Self {
            context: context.clone(),
            handle,
        })
    }

    /// Creates a binary Vulkan semaphore capable of exporting Linux `sync_file`
    /// file descriptors (`VK_EXTERNAL_SEMAPHORE_HANDLE_TYPE_SYNC_FD_BIT`).
    ///
    /// # Errors
    ///
    /// Returns [`Error::UnsupportedExtension`] if `VK_KHR_external_semaphore_fd`
    /// is not enabled on `context`, or a Vulkan error.
    #[cfg(unix)]
    pub fn new_exportable_sync_fd(context: &Context) -> Result<Self> {
        if !context.external_semaphore_fd_supported() {
            return Err(Error::UnsupportedExtension("VK_KHR_external_semaphore_fd"));
        }
        let mut export_info = vk::ExportSemaphoreCreateInfo::default()
            .handle_types(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
        let info = vk::SemaphoreCreateInfo::default().push_next(&mut export_info);
        // SAFETY: `export_info` lives for the duration of `create_semaphore`.
        let handle = unsafe { context.device().create_semaphore(&info, None) }?;
        Ok(Self {
            context: context.clone(),
            handle,
        })
    }

    /// Temporarily imports a Linux `sync_file` file descriptor into this
    /// semaphore so a subsequent queue submit waits on it.
    ///
    /// `fd` is duplicated internally so the caller retains ownership of the
    /// original descriptor.
    ///
    /// # Errors
    ///
    /// Returns [`Error::UnsupportedExtension`] if `VK_KHR_external_semaphore_fd`
    /// is unavailable, [`Error::InvalidDmaBuf`] if `fd` cannot be duplicated,
    /// or a Vulkan error.
    #[cfg(unix)]
    pub fn import_sync_fd(&self, fd: BorrowedFd<'_>) -> Result<()> {
        if !self.context.external_semaphore_fd_supported() {
            return Err(Error::UnsupportedExtension("VK_KHR_external_semaphore_fd"));
        }
        let dup = fd
            .try_clone_to_owned()
            .map_err(|_| Error::InvalidDmaBuf("failed to duplicate sync_file fd"))?;
        let raw_fd = dup.into_raw_fd();
        let loader = ash::khr::external_semaphore_fd::Device::new(
            self.context.instance(),
            self.context.device(),
        );
        let import_info = vk::ImportSemaphoreFdInfoKHR::default()
            .semaphore(self.handle)
            .flags(vk::SemaphoreImportFlags::TEMPORARY)
            .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD)
            .fd(raw_fd);
        // SAFETY: `raw_fd` is an owned duplicate; on success Vulkan takes
        // ownership, and on error we reclaim it immediately below.
        match unsafe { loader.import_semaphore_fd(&import_info) } {
            Ok(()) => Ok(()),
            Err(error) => {
                // SAFETY: Vulkan did not take ownership of `raw_fd` on error.
                let _ = unsafe { OwnedFd::from_raw_fd(raw_fd) };
                Err(error.into())
            }
        }
    }

    /// Exports a Linux `sync_file` file descriptor representing the pending
    /// signal operation on this semaphore (created with
    /// [`Self::new_exportable_sync_fd`] and submitted in `pSignalSemaphores`).
    ///
    /// Returns `Ok(None)` when the semaphore is already signaled (Vulkan
    /// returns `-1` for an already-signaled `SYNC_FD`).
    ///
    /// # Errors
    ///
    /// Returns [`Error::UnsupportedExtension`] if `VK_KHR_external_semaphore_fd`
    /// is unavailable, or a Vulkan error.
    #[cfg(unix)]
    pub fn export_sync_fd(&self) -> Result<Option<OwnedFd>> {
        if !self.context.external_semaphore_fd_supported() {
            return Err(Error::UnsupportedExtension("VK_KHR_external_semaphore_fd"));
        }
        let loader = ash::khr::external_semaphore_fd::Device::new(
            self.context.instance(),
            self.context.device(),
        );
        let get_info = vk::SemaphoreGetFdInfoKHR::default()
            .semaphore(self.handle)
            .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
        // SAFETY: `self.handle` was created with `SYNC_FD` export capability.
        let raw_fd = unsafe { loader.get_semaphore_fd(&get_info) }?;
        if raw_fd < 0 {
            Ok(None)
        } else {
            // SAFETY: Vulkan transfers ownership of `raw_fd` (>= 0) to the caller.
            Ok(Some(unsafe { OwnedFd::from_raw_fd(raw_fd) }))
        }
    }

    /// Raw Vulkan semaphore handle.
    #[must_use]
    pub const fn handle(&self) -> vk::Semaphore {
        self.handle
    }
}

impl Drop for SyncSemaphore {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: caller ensures GPU work referencing this semaphore has completed.
            unsafe { self.context.device().destroy_semaphore(self.handle, None) };
        }
    }
}

/// An owned Vulkan timeline semaphore (`VK_KHR_timeline_semaphore`), for
/// `wp_linux_drm_syncobj_v1` and multi-point explicit synchronization.
pub struct TimelineSemaphore {
    context: Context,
    handle: vk::Semaphore,
}

impl TimelineSemaphore {
    /// Creates a timeline semaphore initialized to `initial_value`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::UnsupportedExtension`] if `VK_KHR_timeline_semaphore`
    /// is not enabled on `context`, or a Vulkan error.
    pub fn new(context: &Context, initial_value: u64) -> Result<Self> {
        if !context.timeline_semaphore_supported() {
            return Err(Error::UnsupportedExtension("VK_KHR_timeline_semaphore"));
        }
        let mut type_info = vk::SemaphoreTypeCreateInfo::default()
            .semaphore_type(vk::SemaphoreType::TIMELINE)
            .initial_value(initial_value);
        let info = vk::SemaphoreCreateInfo::default().push_next(&mut type_info);
        // SAFETY: `type_info` lives for the duration of `create_semaphore`.
        let handle = unsafe { context.device().create_semaphore(&info, None) }?;
        Ok(Self {
            context: context.clone(),
            handle,
        })
    }

    /// Queries the current 64-bit counter value of this timeline semaphore.
    ///
    /// # Errors
    ///
    /// Returns a Vulkan error if the query fails.
    pub fn counter_value(&self) -> Result<u64> {
        let loader = ash::khr::timeline_semaphore::Device::new(
            self.context.instance(),
            self.context.device(),
        );
        // SAFETY: `self.handle` is a live timeline semaphore on this device.
        unsafe { loader.get_semaphore_counter_value(self.handle) }.map_err(Into::into)
    }

    /// Signals this timeline semaphore from the host to `value`.
    ///
    /// # Errors
    ///
    /// Returns a Vulkan error if the signal fails.
    pub fn signal(&self, value: u64) -> Result<()> {
        let loader = ash::khr::timeline_semaphore::Device::new(
            self.context.instance(),
            self.context.device(),
        );
        let info = vk::SemaphoreSignalInfo::default()
            .semaphore(self.handle)
            .value(value);
        // SAFETY: `self.handle` is a live timeline semaphore on this device.
        unsafe { loader.signal_semaphore(&info) }.map_err(Into::into)
    }

    /// Waits on the host until this timeline semaphore reaches `value` or
    /// `timeout_ns` elapses. Returns `Ok(true)` if signaled, `Ok(false)` on
    /// timeout.
    ///
    /// # Errors
    ///
    /// Returns a Vulkan error on failure other than `VK_TIMEOUT`.
    pub fn wait(&self, value: u64, timeout_ns: u64) -> Result<bool> {
        let loader = ash::khr::timeline_semaphore::Device::new(
            self.context.instance(),
            self.context.device(),
        );
        let semaphores = [self.handle];
        let values = [value];
        let info = vk::SemaphoreWaitInfo::default()
            .semaphores(&semaphores)
            .values(&values);
        // SAFETY: slices live for the duration of `wait_semaphores`.
        match unsafe { loader.wait_semaphores(&info, timeout_ns) } {
            Ok(()) => Ok(true),
            Err(vk::Result::TIMEOUT) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// Raw Vulkan semaphore handle.
    #[must_use]
    pub const fn handle(&self) -> vk::Semaphore {
        self.handle
    }
}

impl Drop for TimelineSemaphore {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: caller ensures GPU work referencing this semaphore has completed.
            unsafe { self.context.device().destroy_semaphore(self.handle, None) };
        }
    }
}
