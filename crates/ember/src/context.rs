//! Vulkan instance, device selection, and the shared graphics queue.

use core::ffi::{CStr, c_void};
use core::fmt;
use std::{cell::RefCell, ffi::CString, sync::Arc};

use ash::{Entry, vk};
use gpu_allocator::{
    AllocationSizes, AllocatorDebugSettings,
    vulkan::{Allocator, AllocatorCreateDesc},
};

use crate::error::{Error, Result};

/// The Vulkan API version ember targets.
const API_VERSION: u32 = vk::make_api_version(0, 1, 1, 0);

/// Instance extensions ember enables when the loader offers them. Surface
/// extensions are enabled up front so a headless [`Context`] can later back
/// any supported window system without recreation.
const OPTIONAL_INSTANCE_EXTENSIONS: &[&CStr] = &[
    ash::khr::surface::NAME,
    ash::khr::win32_surface::NAME,
    ash::khr::xcb_surface::NAME,
    ash::khr::xlib_surface::NAME,
    ash::khr::wayland_surface::NAME,
    // Zero-cost when no debugger/RenderDoc is attached; enables object names
    // and command-buffer labels in both debug and release builds.
    ash::ext::debug_utils::NAME,
    // Enables HDR10 ST2084 and scRGB extended-linear swapchain color spaces.
    ash::ext::swapchain_colorspace::NAME,
];

const VALIDATION_LAYER: &CStr = c"VK_LAYER_KHRONOS_validation";

/// Major/minor device number pair identifying a Linux DRM primary or render
/// node (for example `/dev/dri/card0` or `/dev/dri/renderD128`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct DrmNode {
    /// Kernel major device number (typically `226` for DRM).
    pub major: i64,
    /// Kernel minor device number (`0..63` for primary, `128..191` for render).
    pub minor: i64,
}

impl DrmNode {
    /// Creates a DRM device node identifier.
    #[must_use]
    pub const fn new(major: i64, minor: i64) -> Self {
        Self { major, minor }
    }
}

/// DRM primary and render node identifiers advertised by a Vulkan physical
/// device through `VK_EXT_physical_device_drm`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct DrmDeviceProperties {
    /// Primary node (`cardN`), when the physical device exposes one.
    pub primary: Option<DrmNode>,
    /// Render node (`renderDN`), when the physical device exposes one.
    pub render: Option<DrmNode>,
}

impl DrmDeviceProperties {
    /// Returns whether `node` matches either the primary or render node of this
    /// physical device.
    #[must_use]
    pub fn matches(self, node: DrmNode) -> bool {
        self.primary == Some(node) || self.render == Some(node)
    }
}

/// Global GPU queue scheduling priority requested through
/// `VK_EXT_global_priority` (or `VK_KHR_global_priority`).
///
/// Compositors and low-latency overlays request [`Self::High`] (or
/// [`Self::Realtime`] when running with `CAP_SYS_NICE` / DRM master privilege)
/// so UI and frame-pacing work preempts a GPU-bound fullscreen game. If the
/// device does not support global queue priorities or the process lacks
/// privilege for the requested level, [`ContextBuilder::build`] gracefully
/// steps down to the highest permitted priority.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum QueuePriority {
    /// Background / best-effort priority (`VK_QUEUE_GLOBAL_PRIORITY_LOW_EXT`).
    Low,
    /// Standard default priority (`VK_QUEUE_GLOBAL_PRIORITY_MEDIUM_EXT`).
    #[default]
    Medium,
    /// Elevated compositor/overlay priority (`VK_QUEUE_GLOBAL_PRIORITY_HIGH_EXT`).
    High,
    /// Highest real-time priority (`VK_QUEUE_GLOBAL_PRIORITY_REALTIME_EXT`,
    /// typically requires `CAP_SYS_NICE` on Linux).
    Realtime,
}

impl QueuePriority {
    const fn to_vk(self) -> vk::QueueGlobalPriorityEXT {
        match self {
            Self::Low => vk::QueueGlobalPriorityEXT::LOW,
            Self::Medium => vk::QueueGlobalPriorityEXT::MEDIUM,
            Self::High => vk::QueueGlobalPriorityEXT::HIGH,
            Self::Realtime => vk::QueueGlobalPriorityEXT::REALTIME,
        }
    }

    /// Fallback ladder from `self` down to standard priority if the driver
    /// rejects an elevated priority with `VK_ERROR_NOT_PERMITTED_EXT`.
    const fn fallback_chain(self) -> &'static [Self] {
        match self {
            Self::Realtime => &[Self::Realtime, Self::High, Self::Medium],
            Self::High => &[Self::High, Self::Medium],
            Self::Medium => &[Self::Medium],
            Self::Low => &[Self::Low, Self::Medium],
        }
    }
}

type DevicePredicate = Box<dyn Fn(&ash::Instance, vk::PhysicalDevice) -> bool>;

/// Configures a [`Context`] before creation.
///
/// Validation is opt-in: it stays off unless the `EMBER_VALIDATION`
/// environment variable is `1`/`true` or [`ContextBuilder::validation`]
/// enables it. The Khronos layer adds hundreds of megabytes of host memory,
/// so frugal defaults keep it out of everyday debug runs.
///
/// Compositors and interop hosts can pin device selection to a specific Linux
/// DRM node ([`Self::drm_node`] / [`Self::drm_device`]), supply a custom
/// physical-device predicate ([`Self::select_device`]), relax swapchain
/// requirements for pure DRM/KMS outputs ([`Self::require_swapchain`]), and
/// request additional required or optional Vulkan device extensions
/// ([`Self::require_device_extension`], [`Self::optional_device_extension`]).
pub struct ContextBuilder {
    validation: Option<bool>,
    drm_node: Option<DrmNode>,
    device_filter: Option<DevicePredicate>,
    require_swapchain: bool,
    queue_priority: Option<QueuePriority>,
    required_device_extensions: Vec<&'static CStr>,
    optional_device_extensions: Vec<&'static CStr>,
}

impl Default for ContextBuilder {
    fn default() -> Self {
        Self {
            validation: None,
            drm_node: None,
            device_filter: None,
            require_swapchain: true,
            queue_priority: None,
            required_device_extensions: Vec::new(),
            optional_device_extensions: Vec::new(),
        }
    }
}

impl fmt::Debug for ContextBuilder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ContextBuilder")
            .field("validation", &self.validation)
            .field("drm_node", &self.drm_node)
            .field("has_device_filter", &self.device_filter.is_some())
            .field("require_swapchain", &self.require_swapchain)
            .field("queue_priority", &self.queue_priority)
            .field(
                "required_device_extensions",
                &self.required_device_extensions,
            )
            .field(
                "optional_device_extensions",
                &self.optional_device_extensions,
            )
            .finish()
    }
}

impl ContextBuilder {
    /// Explicitly enables or disables the Khronos validation layer.
    ///
    /// Requesting validation on a system without the layer is an error; the
    /// automatic default silently skips a missing layer.
    #[must_use]
    pub fn validation(mut self, enabled: bool) -> Self {
        self.validation = Some(enabled);
        self
    }

    /// Pins physical-device selection to the GPU matching `node` (either its
    /// DRM primary node or render node via `VK_EXT_physical_device_drm`).
    ///
    /// Essential for DRM/KMS compositors on hybrid iGPU + dGPU machines so
    /// Vulkan rendering and KMS scanout are guaranteed to use the same GPU.
    #[must_use]
    pub fn drm_node(mut self, node: DrmNode) -> Self {
        self.drm_node = Some(node);
        self
    }

    /// Convenience shorthand for [`Self::drm_node`] taking raw kernel
    /// `(major, minor)` device numbers (e.g. from `stat` on `/dev/dri/renderD128`).
    #[must_use]
    pub fn drm_device(mut self, major: i64, minor: i64) -> Self {
        self.drm_node = Some(DrmNode::new(major, minor));
        self
    }

    /// Supplies a custom physical-device predicate evaluated during device
    /// selection. Only devices for which `predicate` returns `true` are
    /// considered.
    #[must_use]
    pub fn select_device(
        mut self,
        predicate: impl Fn(&ash::Instance, vk::PhysicalDevice) -> bool + 'static,
    ) -> Self {
        self.device_filter = Some(Box::new(predicate));
        self
    }

    /// Controls whether `VK_KHR_swapchain` is required during device selection
    /// (default: `true`).
    ///
    /// Pure DRM/KMS or headless hosts that render into [`crate::RenderTarget`]
    /// without `VkSwapchainKHR` may pass `false`; when `VK_KHR_swapchain` is
    /// still advertised by the chosen device, it remains enabled.
    #[must_use]
    pub fn require_swapchain(mut self, required: bool) -> Self {
        self.require_swapchain = required;
        self
    }

    /// Requests a global GPU scheduling priority for the graphics queue via
    /// `VK_EXT_global_priority` (or `VK_KHR_global_priority`).
    ///
    /// Compositors should request [`QueuePriority::High`] (or
    /// [`QueuePriority::Realtime`] with `CAP_SYS_NICE`) so UI overlays and
    /// frame pacing are not starved by a GPU-bound fullscreen game. If the
    /// device lacks the extension or the process lacks privilege
    /// (`VK_ERROR_NOT_PERMITTED_EXT`), [`Self::build`] gracefully steps down to
    /// the highest permitted priority; inspect the active level via
    /// [`Context::queue_priority`].
    #[must_use]
    pub fn queue_priority(mut self, priority: QueuePriority) -> Self {
        self.queue_priority = Some(priority);
        self
    }

    /// Marks `name` as a required Vulkan device extension.
    ///
    /// Physical devices that do not advertise `name` (or its required feature
    /// bit, such as `timelineSemaphore` for `VK_KHR_timeline_semaphore`) are
    /// skipped during device selection; if no device qualifies, [`Self::build`]
    /// returns [`Error::NoSuitableDevice`].
    #[must_use]
    pub fn require_device_extension(mut self, name: &'static CStr) -> Self {
        if !self.required_device_extensions.contains(&name) {
            self.required_device_extensions.push(name);
        }
        self
    }

    /// Marks every extension in `names` as a required Vulkan device extension.
    #[must_use]
    pub fn require_device_extensions(
        mut self,
        names: impl IntoIterator<Item = &'static CStr>,
    ) -> Self {
        for name in names {
            self = self.require_device_extension(name);
        }
        self
    }

    /// Marks `name` as an optional Vulkan device extension: enabled on the
    /// logical device when advertised by the selected physical device, and
    /// queried afterwards via [`Context::has_device_extension`].
    #[must_use]
    pub fn optional_device_extension(mut self, name: &'static CStr) -> Self {
        if !self.optional_device_extensions.contains(&name) {
            self.optional_device_extensions.push(name);
        }
        self
    }

    /// Marks every extension in `names` as an optional Vulkan device extension.
    #[must_use]
    pub fn optional_device_extensions(
        mut self,
        names: impl IntoIterator<Item = &'static CStr>,
    ) -> Self {
        for name in names {
            self = self.optional_device_extension(name);
        }
        self
    }

    /// Creates the context.
    ///
    /// # Errors
    ///
    /// Returns an error when the loader, a Vulkan 1.1 instance, a suitable
    /// physical device, or the logical device cannot be created, or when
    /// validation was explicitly requested but is not installed.
    #[allow(clippy::too_many_lines)]
    pub fn build(self) -> Result<Context> {
        let requested = self.validation.unwrap_or_else(validation_default);
        // SAFETY: the entry is kept alive inside the context for as long as
        // the instance and device loaded from it exist.
        let entry = unsafe { Entry::load() }?;
        let version = unsafe { entry.try_enumerate_instance_version() }?;
        if version.unwrap_or(vk::API_VERSION_1_0) < API_VERSION {
            return Err(Error::ApiVersion);
        }

        let available_extensions = unsafe { entry.enumerate_instance_extension_properties(None) }?;
        let extensions: Vec<*const i8> = OPTIONAL_INSTANCE_EXTENSIONS
            .iter()
            .filter(|name| has_extension(&available_extensions, name))
            .map(|name| name.as_ptr())
            .collect();
        let surface_supported = has_extension(&available_extensions, ash::khr::surface::NAME);
        let debug_utils_supported =
            has_extension(&available_extensions, ash::ext::debug_utils::NAME);
        let swapchain_colorspace_supported =
            has_extension(&available_extensions, ash::ext::swapchain_colorspace::NAME);

        let mut layers: Vec<*const i8> = Vec::new();
        if requested {
            let available_layers = unsafe { entry.enumerate_instance_layer_properties() }?;
            let installed = available_layers.iter().any(
                |layer| unsafe { CStr::from_ptr(layer.layer_name.as_ptr()) } == VALIDATION_LAYER,
            );
            if installed {
                layers.push(VALIDATION_LAYER.as_ptr());
            } else if self.validation == Some(true) {
                return Err(Error::ValidationUnavailable);
            }
        }

        let application = vk::ApplicationInfo::default()
            .application_name(c"ember")
            .engine_name(c"ember")
            .api_version(API_VERSION);
        let create_info = vk::InstanceCreateInfo::default()
            .application_info(&application)
            .enabled_extension_names(&extensions)
            .enabled_layer_names(&layers);
        // SAFETY: `entry` outlives the instance; the extension and layer name
        // pointers above are valid for the duration of the call.
        let instance = unsafe { entry.create_instance(&create_info, None) }?;

        let debug_messenger = if layers.is_empty() || !debug_utils_supported {
            None
        } else {
            let loader = ash::ext::debug_utils::Instance::new(&entry, &instance);
            let info = vk::DebugUtilsMessengerCreateInfoEXT::default()
                .message_severity(
                    vk::DebugUtilsMessageSeverityFlagsEXT::ERROR
                        | vk::DebugUtilsMessageSeverityFlagsEXT::WARNING,
                )
                .message_type(
                    vk::DebugUtilsMessageTypeFlagsEXT::GENERAL
                        | vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION
                        | vk::DebugUtilsMessageTypeFlagsEXT::PERFORMANCE,
                )
                .pfn_user_callback(Some(validation_callback));
            // SAFETY: the messenger is destroyed before the instance.
            let messenger = unsafe { loader.create_debug_utils_messenger(&info, None) }?;
            Some((loader, messenger))
        };

        let (physical_device, queue_family, device_name, drm_properties) =
            match select_device(&instance, &self) {
                Ok(selected) => selected,
                Err(error) => {
                    // SAFETY: nothing else was created from this instance yet.
                    unsafe { destroy_instance_parts(&instance, debug_messenger) };
                    return Err(error);
                }
            };

        let priorities = [1.0];
        // SAFETY: `physical_device` was enumerated from `instance`.
        let available_device_extensions =
            match unsafe { instance.enumerate_device_extension_properties(physical_device) } {
                Ok(exts) => exts,
                Err(error) => {
                    // SAFETY: the device was not created.
                    unsafe { destroy_instance_parts(&instance, debug_messenger) };
                    return Err(error.into());
                }
            };

        let mut enabled_ext_names: Vec<&'static CStr> = Vec::new();
        let mut push_unique = |name: &'static CStr| {
            if !enabled_ext_names.contains(&name) {
                enabled_ext_names.push(name);
            }
        };

        if has_extension(&available_device_extensions, ash::khr::swapchain::NAME) {
            push_unique(ash::khr::swapchain::NAME);
        }
        let dmabuf_supported = has_extension(
            &available_device_extensions,
            ash::khr::external_memory_fd::NAME,
        ) && has_extension(
            &available_device_extensions,
            ash::ext::external_memory_dma_buf::NAME,
        );
        if dmabuf_supported {
            push_unique(ash::khr::external_memory_fd::NAME);
            push_unique(ash::ext::external_memory_dma_buf::NAME);
        }
        let drm_format_modifier_supported = dmabuf_supported
            && has_extension(
                &available_device_extensions,
                ash::khr::image_format_list::NAME,
            )
            && has_extension(
                &available_device_extensions,
                ash::ext::image_drm_format_modifier::NAME,
            );
        if drm_format_modifier_supported {
            push_unique(ash::khr::image_format_list::NAME);
            push_unique(ash::ext::image_drm_format_modifier::NAME);
        }
        let queue_family_foreign_supported = has_extension(
            &available_device_extensions,
            ash::ext::queue_family_foreign::NAME,
        );
        if queue_family_foreign_supported {
            push_unique(ash::ext::queue_family_foreign::NAME);
        }
        let external_semaphore_fd_supported = has_extension(
            &available_device_extensions,
            ash::khr::external_semaphore_fd::NAME,
        );
        if external_semaphore_fd_supported {
            push_unique(ash::khr::external_semaphore_fd::NAME);
        }
        let timeline_semaphore_supported =
            has_extension(
                &available_device_extensions,
                ash::khr::timeline_semaphore::NAME,
            ) && supports_timeline_semaphore(&instance, physical_device);
        if timeline_semaphore_supported {
            push_unique(ash::khr::timeline_semaphore::NAME);
        }
        let present_wait_supported =
            has_extension(&available_device_extensions, ash::khr::present_id::NAME)
                && has_extension(&available_device_extensions, ash::khr::present_wait::NAME)
                && supports_present_wait(&instance, physical_device);
        if present_wait_supported {
            push_unique(ash::khr::present_id::NAME);
            push_unique(ash::khr::present_wait::NAME);
        }
        let global_priority_ext = if has_extension(
            &available_device_extensions,
            ash::khr::global_priority::NAME,
        ) {
            Some(ash::khr::global_priority::NAME)
        } else if has_extension(
            &available_device_extensions,
            ash::ext::global_priority::NAME,
        ) {
            Some(ash::ext::global_priority::NAME)
        } else {
            None
        };
        let global_priority_supported = global_priority_ext.is_some();
        if let Some(ext_name) = global_priority_ext {
            push_unique(ext_name);
        }

        // Caller-requested required extensions (already verified by `select_device`)
        // and optional extensions (enabled when advertised).
        for &name in &self.required_device_extensions {
            push_unique(name);
        }
        for &name in &self.optional_device_extensions {
            if has_extension(&available_device_extensions, name) {
                push_unique(name);
            }
        }

        let device_extensions: Vec<*const i8> =
            enabled_ext_names.iter().map(|name| name.as_ptr()).collect();
        let (device, active_queue_priority) = match create_logical_device(
            &instance,
            physical_device,
            queue_family,
            &priorities,
            &device_extensions,
            timeline_semaphore_supported,
            present_wait_supported,
            self.queue_priority.filter(|_| global_priority_supported),
        ) {
            Ok(result) => result,
            Err(error) => {
                // SAFETY: the device was not created.
                unsafe { destroy_instance_parts(&instance, debug_messenger) };
                return Err(error);
            }
        };
        let enabled_device_extensions: Vec<CString> = enabled_ext_names
            .iter()
            .map(|name| CString::from(*name))
            .collect();
        // SAFETY: the queue family and index were advertised by the device.
        let queue = unsafe { device.get_device_queue(queue_family, 0) };
        let debug_utils =
            debug_utils_supported.then(|| ash::ext::debug_utils::Device::new(&instance, &device));
        // SAFETY: the physical device belongs to this instance.
        let timestamp_period_ns = unsafe {
            instance
                .get_physical_device_properties(physical_device)
                .limits
                .timestamp_period
        };
        // SAFETY: the physical device belongs to this instance.
        let queue_families =
            unsafe { instance.get_physical_device_queue_family_properties(physical_device) };
        let timestamps_supported = timestamp_period_ns > 0.0
            && queue_families
                .get(queue_family as usize)
                .is_some_and(|props| props.timestamp_valid_bits > 0);

        Ok(Context {
            // The allocator's RefCell makes the context intentionally
            // single-threaded, matching Drawen's UI-thread-only rule.
            #[allow(clippy::arc_with_non_send_sync)]
            inner: Arc::new(Inner {
                entry,
                instance,
                debug_messenger,
                debug_utils,
                physical_device,
                device,
                queue,
                queue_family,
                device_name,
                drm_properties,
                enabled_device_extensions,
                surface_supported,
                swapchain_colorspace_supported,
                dmabuf_supported,
                drm_format_modifier_supported,
                queue_family_foreign_supported,
                external_semaphore_fd_supported,
                timeline_semaphore_supported,
                present_wait_supported,
                global_priority_supported,
                queue_priority: active_queue_priority,
                timestamp_period_ns,
                timestamps_supported,
                allocator: RefCell::new(None),
            }),
        })
    }
}

/// A shared Vulkan context: instance, physical device, logical device, and
/// one graphics queue.
///
/// Cloning a context shares the underlying device, like `wgpu::Device`. The
/// device is destroyed once the last clone drops. Ember is not thread-safe by
/// contract: keep the context and its swapchains on one thread, matching
/// Drawen's UI-thread-only rule.
#[derive(Clone)]
pub struct Context {
    inner: Arc<Inner>,
}

#[allow(clippy::struct_excessive_bools)]
struct Inner {
    entry: Entry,
    instance: ash::Instance,
    debug_messenger: Option<(ash::ext::debug_utils::Instance, vk::DebugUtilsMessengerEXT)>,
    debug_utils: Option<ash::ext::debug_utils::Device>,
    physical_device: vk::PhysicalDevice,
    device: ash::Device,
    queue: vk::Queue,
    queue_family: u32,
    device_name: String,
    drm_properties: Option<DrmDeviceProperties>,
    enabled_device_extensions: Vec<CString>,
    surface_supported: bool,
    swapchain_colorspace_supported: bool,
    dmabuf_supported: bool,
    drm_format_modifier_supported: bool,
    queue_family_foreign_supported: bool,
    external_semaphore_fd_supported: bool,
    timeline_semaphore_supported: bool,
    present_wait_supported: bool,
    global_priority_supported: bool,
    queue_priority: QueuePriority,
    timestamp_period_ns: f32,
    timestamps_supported: bool,
    /// Created on the first allocation; small blocks that grow on demand keep
    /// a quiet application from reserving hundreds of megabytes up front.
    allocator: RefCell<Option<Allocator>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        // SAFETY: all swapchains and other device children are destroyed by
        // their owners before the last context clone drops; waiting here
        // drains any work still in flight.
        unsafe {
            let _ = self.device.device_wait_idle();
            // Free suballocated memory while the device is still alive; any
            // resource still held by the application is reported as a leak.
            drop(self.allocator.borrow_mut().take());
            if let Some((loader, messenger)) = self.debug_messenger.take() {
                loader.destroy_debug_utils_messenger(messenger, None);
            }
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}

impl Context {
    /// Creates a context with the default configuration.
    ///
    /// # Errors
    ///
    /// See [`ContextBuilder::build`].
    pub fn new() -> Result<Self> {
        ContextBuilder::default().build()
    }

    /// Returns a builder for explicit configuration.
    #[must_use]
    pub fn builder() -> ContextBuilder {
        ContextBuilder::default()
    }

    /// The name of the selected physical device.
    #[must_use]
    pub fn device_name(&self) -> &str {
        &self.inner.device_name
    }

    /// The index of the graphics queue family used by this context.
    #[must_use]
    pub fn queue_family(&self) -> u32 {
        self.inner.queue_family
    }

    /// Whether the instance could enable `VK_KHR_surface`.
    pub(crate) fn surface_supported(&self) -> bool {
        self.inner.surface_supported
    }

    /// Whether `VK_EXT_debug_utils` is enabled for object names and command
    /// buffer labels (visible in `RenderDoc` and validation messages).
    #[must_use]
    pub fn debug_utils_supported(&self) -> bool {
        self.inner.debug_utils.is_some()
    }

    /// Whether `VK_EXT_swapchain_colorspace` is enabled on the Vulkan instance
    /// (allowing `HDR10_ST2084_EXT` and `EXTENDED_SRGB_LINEAR_EXT` swapchains).
    #[must_use]
    pub fn swapchain_colorspace_supported(&self) -> bool {
        self.inner.swapchain_colorspace_supported
    }

    /// Whether `VK_KHR_external_memory_fd` and `VK_EXT_external_memory_dma_buf`
    /// are enabled on this device for zero-copy DMA-BUF import/export.
    #[must_use]
    pub fn dmabuf_supported(&self) -> bool {
        self.inner.dmabuf_supported
    }

    /// Whether `VK_EXT_image_drm_format_modifier` is enabled alongside DMA-BUF
    /// support, allowing explicit DRM format modifiers and multi-plane layouts.
    #[must_use]
    pub fn drm_format_modifier_supported(&self) -> bool {
        self.inner.drm_format_modifier_supported
    }

    /// Whether `VK_EXT_queue_family_foreign` is enabled on this device.
    #[must_use]
    pub fn queue_family_foreign_supported(&self) -> bool {
        self.inner.queue_family_foreign_supported
    }

    /// Whether `VK_KHR_external_semaphore_fd` is enabled on this device (for
    /// `sync_file` / `drm_syncobj` explicit-sync interop).
    #[must_use]
    pub fn external_semaphore_fd_supported(&self) -> bool {
        self.inner.external_semaphore_fd_supported
    }

    /// Whether `VK_KHR_timeline_semaphore` (and its `timelineSemaphore`
    /// feature bit) is enabled on this device (for `wp_linux_drm_syncobj_v1`).
    #[must_use]
    pub fn timeline_semaphore_supported(&self) -> bool {
        self.inner.timeline_semaphore_supported
    }

    /// Whether `VK_KHR_present_wait` and `VK_KHR_present_id` (and their
    /// feature bits) are enabled on this device for exact display-pacing waits.
    #[must_use]
    pub fn present_wait_supported(&self) -> bool {
        self.inner.present_wait_supported
    }

    /// Whether `VK_EXT_global_priority` or `VK_KHR_global_priority` is enabled
    /// on this device.
    #[must_use]
    pub fn global_priority_supported(&self) -> bool {
        self.inner.global_priority_supported
    }

    /// The active global priority of this context's graphics queue.
    ///
    /// Returns [`QueuePriority::Medium`] when no explicit priority was
    /// requested or when the driver stepped down due to missing extension
    /// support or privileges.
    #[must_use]
    pub fn queue_priority(&self) -> QueuePriority {
        self.inner.queue_priority
    }

    /// Returns whether the Vulkan device extension `name` is enabled on this
    /// logical device (covering both built-in and caller-requested extensions).
    #[must_use]
    pub fn has_device_extension(&self, name: &CStr) -> bool {
        self.inner
            .enabled_device_extensions
            .iter()
            .any(|enabled| enabled.as_c_str() == name)
    }

    /// Returns the Linux DRM primary/render node numbers advertised by the
    /// selected physical device through `VK_EXT_physical_device_drm`, or `None`
    /// if the extension is not supported.
    #[must_use]
    pub fn drm_properties(&self) -> Option<DrmDeviceProperties> {
        self.inner.drm_properties
    }

    /// Whether the graphics queue supports GPU timestamp queries.
    #[must_use]
    pub fn timestamps_supported(&self) -> bool {
        self.inner.timestamps_supported
    }

    /// Nanoseconds per GPU timestamp tick advertised by the physical device.
    #[must_use]
    pub fn timestamp_period_ns(&self) -> f32 {
        self.inner.timestamp_period_ns
    }

    /// Assigns a debug name to a Vulkan object when `VK_EXT_debug_utils` is
    /// enabled; silent no-op otherwise.
    pub fn set_object_name<H: vk::Handle + Copy>(&self, handle: H, name: &CStr) {
        let Some(debug_utils) = &self.inner.debug_utils else {
            return;
        };
        if handle.is_null() {
            return;
        }
        let info = vk::DebugUtilsObjectNameInfoEXT::default()
            .object_handle(handle)
            .object_name(name);
        // SAFETY: `handle` belongs to this device and `name` is alive for the call.
        let _ = unsafe { debug_utils.set_debug_utils_object_name(&info) };
    }

    /// Opens a debug label region in a recording command buffer (visible in
    /// `RenderDoc`); no-op when `VK_EXT_debug_utils` is unavailable.
    ///
    /// # Safety
    ///
    /// `commands` must belong to this context's device and be in the recording
    /// state. Every call must be balanced with [`Self::end_debug_label`].
    pub unsafe fn begin_debug_label(
        &self,
        commands: vk::CommandBuffer,
        name: &CStr,
        color: [f32; 4],
    ) {
        let Some(debug_utils) = &self.inner.debug_utils else {
            return;
        };
        let label = vk::DebugUtilsLabelEXT::default()
            .label_name(name)
            .color(color);
        // SAFETY: caller guarantees `commands` is recording on this device.
        unsafe { debug_utils.cmd_begin_debug_utils_label(commands, &label) };
    }

    /// Closes the most recently opened debug label region in `commands`.
    ///
    /// # Safety
    ///
    /// `commands` must belong to this context's device, be recording, and have
    /// an open label from [`Self::begin_debug_label`].
    pub unsafe fn end_debug_label(&self, commands: vk::CommandBuffer) {
        let Some(debug_utils) = &self.inner.debug_utils else {
            return;
        };
        // SAFETY: caller guarantees `commands` has an open debug label.
        unsafe { debug_utils.cmd_end_debug_utils_label(commands) };
    }

    /// Inserts an instantaneous debug marker in a recording command buffer.
    ///
    /// # Safety
    ///
    /// `commands` must belong to this context's device and be recording.
    pub unsafe fn insert_debug_label(
        &self,
        commands: vk::CommandBuffer,
        name: &CStr,
        color: [f32; 4],
    ) {
        let Some(debug_utils) = &self.inner.debug_utils else {
            return;
        };
        let label = vk::DebugUtilsLabelEXT::default()
            .label_name(name)
            .color(color);
        // SAFETY: caller guarantees `commands` is recording on this device.
        unsafe { debug_utils.cmd_insert_debug_utils_label(commands, &label) };
    }

    /// The loader entry, for constructing instance-level extension wrappers.
    pub(crate) fn entry(&self) -> &Entry {
        &self.inner.entry
    }

    /// Runs `f` with the shared suballocator, creating it on first use.
    ///
    /// Blocks start at 4 MiB and double on demand up to 64 MiB (device) and
    /// 16 MiB (host), so memory scales with what the application actually
    /// allocates instead of a fixed reservation.
    pub(crate) fn with_allocator<R>(
        &self,
        f: impl FnOnce(&mut Allocator) -> Result<R>,
    ) -> Result<R> {
        let mut slot = self.inner.allocator.borrow_mut();
        if slot.is_none() {
            const MIB: u64 = 1024 * 1024;
            let mut debug_settings = AllocatorDebugSettings::default();
            debug_settings.log_leaks_on_shutdown = cfg!(debug_assertions);
            let desc = AllocatorCreateDesc {
                instance: self.inner.instance.clone(),
                device: self.inner.device.clone(),
                physical_device: self.inner.physical_device,
                debug_settings,
                buffer_device_address: false,
                allocation_sizes: AllocationSizes::new(4 * MIB, 4 * MIB)
                    .with_max_device_memblock_size(64 * MIB)
                    .with_max_host_memblock_size(16 * MIB),
            };
            *slot = Some(Allocator::new(&desc).map_err(Error::Allocation)?);
        }
        f(slot.as_mut().expect("allocator was just created"))
    }

    /// Raw escape hatch: the Vulkan instance.
    ///
    /// The handle stays valid while any clone of this context is alive.
    #[must_use]
    pub fn instance(&self) -> &ash::Instance {
        &self.inner.instance
    }

    /// Raw escape hatch: the selected physical device.
    #[must_use]
    pub fn physical_device(&self) -> vk::PhysicalDevice {
        self.inner.physical_device
    }

    /// Raw escape hatch: the logical device.
    ///
    /// Do not destroy the device through this handle; ember owns its lifetime.
    #[must_use]
    pub fn device(&self) -> &ash::Device {
        &self.inner.device
    }

    /// Raw escape hatch: the graphics queue.
    #[must_use]
    pub fn queue(&self) -> vk::Queue {
        self.inner.queue
    }
}

/// Picks the best physical device matching `builder`: discrete GPUs first,
/// then integrated, then anything else (including software rasterizers) that
/// satisfies Vulkan 1.1, a graphics queue, optional DRM node / custom filter,
/// and all required device extensions.
fn select_device(
    instance: &ash::Instance,
    builder: &ContextBuilder,
) -> Result<(vk::PhysicalDevice, u32, String, Option<DrmDeviceProperties>)> {
    // SAFETY: the instance is alive and the calls only read device properties.
    let devices = unsafe { instance.enumerate_physical_devices() }?;
    let mut best: Option<(
        u32,
        vk::PhysicalDevice,
        u32,
        String,
        Option<DrmDeviceProperties>,
    )> = None;
    for device in devices {
        // SAFETY: `device` was enumerated from this instance.
        let properties = unsafe { instance.get_physical_device_properties(device) };
        if properties.api_version < API_VERSION {
            continue;
        }
        // SAFETY: `device` was enumerated from this instance.
        let families = unsafe { instance.get_physical_device_queue_family_properties(device) };
        let Some(queue_family) = families
            .iter()
            .position(|family| {
                family.queue_count > 0 && family.queue_flags.contains(vk::QueueFlags::GRAPHICS)
            })
            .and_then(|index| u32::try_from(index).ok())
        else {
            continue;
        };
        // SAFETY: `device` was enumerated from this instance.
        let extensions = unsafe { instance.enumerate_device_extension_properties(device) }?;
        if builder.require_swapchain && !has_extension(&extensions, ash::khr::swapchain::NAME) {
            continue;
        }
        if builder.required_device_extensions.iter().any(|&required| {
            !has_extension(&extensions, required)
                || (required == ash::khr::timeline_semaphore::NAME
                    && !supports_timeline_semaphore(instance, device))
        }) {
            continue;
        }
        let drm_props = query_drm_properties(instance, device, &extensions);
        if let Some(target_node) = builder.drm_node
            && !drm_props.is_some_and(|props| props.matches(target_node))
        {
            continue;
        }
        if let Some(filter) = &builder.device_filter
            && !filter(instance, device)
        {
            continue;
        }
        let score = match properties.device_type {
            vk::PhysicalDeviceType::DISCRETE_GPU => 3,
            vk::PhysicalDeviceType::INTEGRATED_GPU => 2,
            vk::PhysicalDeviceType::VIRTUAL_GPU => 1,
            _ => 0,
        };
        let name = unsafe { CStr::from_ptr(properties.device_name.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        if best
            .as_ref()
            .is_none_or(|(best_score, ..)| score > *best_score)
        {
            best = Some((score, device, queue_family, name, drm_props));
        }
    }
    best.map(|(_, device, queue_family, name, drm_props)| (device, queue_family, name, drm_props))
        .ok_or(Error::NoSuitableDevice)
}

fn query_drm_properties(
    instance: &ash::Instance,
    device: vk::PhysicalDevice,
    extensions: &[vk::ExtensionProperties],
) -> Option<DrmDeviceProperties> {
    if !has_extension(extensions, ash::ext::physical_device_drm::NAME) {
        return None;
    }
    let mut drm = vk::PhysicalDeviceDrmPropertiesEXT::default();
    let mut props2 = vk::PhysicalDeviceProperties2::default().push_next(&mut drm);
    // SAFETY: `device` belongs to `instance` and advertises `VK_EXT_physical_device_drm`.
    unsafe { instance.get_physical_device_properties2(device, &mut props2) };
    let primary = (drm.has_primary == vk::TRUE).then_some(DrmNode {
        major: drm.primary_major,
        minor: drm.primary_minor,
    });
    let render = (drm.has_render == vk::TRUE).then_some(DrmNode {
        major: drm.render_major,
        minor: drm.render_minor,
    });
    Some(DrmDeviceProperties { primary, render })
}

fn supports_timeline_semaphore(instance: &ash::Instance, device: vk::PhysicalDevice) -> bool {
    let mut timeline = vk::PhysicalDeviceTimelineSemaphoreFeaturesKHR::default();
    let mut features2 = vk::PhysicalDeviceFeatures2::default().push_next(&mut timeline);
    // SAFETY: `device` belongs to `instance` and supports Vulkan 1.1 `get_physical_device_features2`.
    unsafe { instance.get_physical_device_features2(device, &mut features2) };
    timeline.timeline_semaphore == vk::TRUE
}

fn supports_present_wait(instance: &ash::Instance, device: vk::PhysicalDevice) -> bool {
    let mut present_id = vk::PhysicalDevicePresentIdFeaturesKHR::default();
    let mut present_wait = vk::PhysicalDevicePresentWaitFeaturesKHR::default();
    let mut features2 = vk::PhysicalDeviceFeatures2::default()
        .push_next(&mut present_id)
        .push_next(&mut present_wait);
    // SAFETY: `device` belongs to `instance` and supports Vulkan 1.1 `get_physical_device_features2`.
    unsafe { instance.get_physical_device_features2(device, &mut features2) };
    present_id.present_id == vk::TRUE && present_wait.present_wait == vk::TRUE
}

#[allow(clippy::too_many_arguments)]
fn create_logical_device(
    instance: &ash::Instance,
    physical_device: vk::PhysicalDevice,
    queue_family: u32,
    priorities: &[f32],
    device_extensions: &[*const i8],
    timeline_semaphore_supported: bool,
    present_wait_supported: bool,
    requested_priority: Option<QueuePriority>,
) -> Result<(ash::Device, QueuePriority)> {
    if let Some(requested) = requested_priority {
        for &candidate in requested.fallback_chain() {
            let mut global_priority = vk::DeviceQueueGlobalPriorityCreateInfoEXT::default()
                .global_priority(candidate.to_vk());
            let queue_info = vk::DeviceQueueCreateInfo::default()
                .queue_family_index(queue_family)
                .queue_priorities(priorities)
                .push_next(&mut global_priority);
            let mut timeline_features =
                vk::PhysicalDeviceTimelineSemaphoreFeaturesKHR::default().timeline_semaphore(true);
            let mut present_id_features =
                vk::PhysicalDevicePresentIdFeaturesKHR::default().present_id(true);
            let mut present_wait_features =
                vk::PhysicalDevicePresentWaitFeaturesKHR::default().present_wait(true);
            let mut device_info = vk::DeviceCreateInfo::default()
                .queue_create_infos(core::slice::from_ref(&queue_info))
                .enabled_extension_names(device_extensions);
            if timeline_semaphore_supported {
                device_info = device_info.push_next(&mut timeline_features);
            }
            if present_wait_supported {
                device_info = device_info
                    .push_next(&mut present_id_features)
                    .push_next(&mut present_wait_features);
            }
            // SAFETY: the instance outlives the device; queue, feature, and
            // extension pointers are valid for the duration of the call.
            match unsafe { instance.create_device(physical_device, &device_info, None) } {
                Ok(device) => return Ok((device, candidate)),
                Err(vk::Result::ERROR_NOT_PERMITTED_EXT) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    let queue_info = vk::DeviceQueueCreateInfo::default()
        .queue_family_index(queue_family)
        .queue_priorities(priorities);
    let mut timeline_features =
        vk::PhysicalDeviceTimelineSemaphoreFeaturesKHR::default().timeline_semaphore(true);
    let mut present_id_features =
        vk::PhysicalDevicePresentIdFeaturesKHR::default().present_id(true);
    let mut present_wait_features =
        vk::PhysicalDevicePresentWaitFeaturesKHR::default().present_wait(true);
    let mut device_info = vk::DeviceCreateInfo::default()
        .queue_create_infos(core::slice::from_ref(&queue_info))
        .enabled_extension_names(device_extensions);
    if timeline_semaphore_supported {
        device_info = device_info.push_next(&mut timeline_features);
    }
    if present_wait_supported {
        device_info = device_info
            .push_next(&mut present_id_features)
            .push_next(&mut present_wait_features);
    }
    // SAFETY: the instance outlives the device; queue, feature, and
    // extension pointers are valid for the duration of the call.
    let device = unsafe { instance.create_device(physical_device, &device_info, None) }?;
    Ok((device, QueuePriority::Medium))
}

fn has_extension(properties: &[vk::ExtensionProperties], name: &CStr) -> bool {
    properties
        .iter()
        .any(|property| unsafe { CStr::from_ptr(property.extension_name.as_ptr()) } == name)
}

fn validation_default() -> bool {
    matches!(
        std::env::var("EMBER_VALIDATION").as_deref(),
        Ok("1" | "true")
    )
}

/// Destroys the messenger and instance after a failed device setup.
///
/// # Safety
///
/// The device must not exist; the messenger must belong to this instance.
unsafe fn destroy_instance_parts(
    instance: &ash::Instance,
    messenger: Option<(ash::ext::debug_utils::Instance, vk::DebugUtilsMessengerEXT)>,
) {
    // SAFETY: the caller guarantees the device does not exist and the
    // messenger belongs to this instance.
    unsafe {
        if let Some((loader, messenger)) = messenger {
            loader.destroy_debug_utils_messenger(messenger, None);
        }
        instance.destroy_instance(None);
    }
}

unsafe extern "system" fn validation_callback(
    _severity: vk::DebugUtilsMessageSeverityFlagsEXT,
    _types: vk::DebugUtilsMessageTypeFlagsEXT,
    data: *const vk::DebugUtilsMessengerCallbackDataEXT,
    _user_data: *mut c_void,
) -> vk::Bool32 {
    if !data.is_null() {
        // SAFETY: the callback data and its message string are provided by the
        // validation layer for the duration of this call.
        let message = unsafe { CStr::from_ptr((*data).p_message) };
        eprintln!("ember validation: {}", message.to_string_lossy());
    }
    vk::FALSE
}
