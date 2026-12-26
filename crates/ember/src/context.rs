//! Vulkan instance, device selection, and the shared graphics queue.

use core::ffi::{CStr, c_void};
use std::{cell::RefCell, sync::Arc};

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
];

const VALIDATION_LAYER: &CStr = c"VK_LAYER_KHRONOS_validation";

/// Configures a [`Context`] before creation.
///
/// Validation is opt-in: it stays off unless the `EMBER_VALIDATION`
/// environment variable is `1`/`true` or [`ContextBuilder::validation`]
/// enables it. The Khronos layer adds hundreds of megabytes of host memory,
/// so frugal defaults keep it out of everyday debug runs.
#[derive(Clone, Copy, Debug, Default)]
pub struct ContextBuilder {
    validation: Option<bool>,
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

        let (physical_device, queue_family, device_name) = match select_device(&instance) {
            Ok(selected) => selected,
            Err(error) => {
                // SAFETY: nothing else was created from this instance yet.
                unsafe { destroy_instance_parts(&instance, debug_messenger) };
                return Err(error);
            }
        };

        let priorities = [1.0];
        let queue_info = vk::DeviceQueueCreateInfo::default()
            .queue_family_index(queue_family)
            .queue_priorities(&priorities);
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
        let mut device_extensions = vec![ash::khr::swapchain::NAME.as_ptr()];
        let dmabuf_supported = has_extension(
            &available_device_extensions,
            ash::khr::external_memory_fd::NAME,
        ) && has_extension(
            &available_device_extensions,
            ash::ext::external_memory_dma_buf::NAME,
        );
        if dmabuf_supported {
            device_extensions.push(ash::khr::external_memory_fd::NAME.as_ptr());
            device_extensions.push(ash::ext::external_memory_dma_buf::NAME.as_ptr());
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
            device_extensions.push(ash::khr::image_format_list::NAME.as_ptr());
            device_extensions.push(ash::ext::image_drm_format_modifier::NAME.as_ptr());
        }
        let queue_family_foreign_supported = has_extension(
            &available_device_extensions,
            ash::ext::queue_family_foreign::NAME,
        );
        if queue_family_foreign_supported {
            device_extensions.push(ash::ext::queue_family_foreign::NAME.as_ptr());
        }
        let device_info = vk::DeviceCreateInfo::default()
            .queue_create_infos(core::slice::from_ref(&queue_info))
            .enabled_extension_names(&device_extensions);
        // SAFETY: the instance outlives the device; queue and extension
        // pointers are valid for the duration of the call.
        let device = match unsafe { instance.create_device(physical_device, &device_info, None) } {
            Ok(device) => device,
            Err(error) => {
                // SAFETY: the device was not created.
                unsafe { destroy_instance_parts(&instance, debug_messenger) };
                return Err(error.into());
            }
        };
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
                surface_supported,
                dmabuf_supported,
                drm_format_modifier_supported,
                queue_family_foreign_supported,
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
    surface_supported: bool,
    dmabuf_supported: bool,
    drm_format_modifier_supported: bool,
    queue_family_foreign_supported: bool,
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

/// Picks the best physical device: discrete GPUs first, then integrated, then
/// anything else (including software rasterizers) that still satisfies
/// Vulkan 1.1, a graphics queue, and swapchain support.
fn select_device(instance: &ash::Instance) -> Result<(vk::PhysicalDevice, u32, String)> {
    // SAFETY: the instance is alive and the calls only read device properties.
    let devices = unsafe { instance.enumerate_physical_devices() }?;
    let mut best: Option<(u32, vk::PhysicalDevice, u32, String)> = None;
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
        if !has_extension(&extensions, ash::khr::swapchain::NAME) {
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
            best = Some((score, device, queue_family, name));
        }
    }
    best.map(|(_, device, queue_family, name)| (device, queue_family, name))
        .ok_or(Error::NoSuitableDevice)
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
