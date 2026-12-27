//! Headless context smoke test.
//!
//! Machines without a Vulkan loader or device (some CI runners) skip instead
//! of failing; anything else is a real regression.

#[test]
fn context_creation() {
    match ember::Context::builder().validation(false).build() {
        Ok(context) => {
            assert_ne!(context.device_name(), "");
            let _ = context.queue();
        }
        Err(error) if error.is_missing_vulkan() => {
            eprintln!("no Vulkan available on this machine; skipping");
        }
        Err(error) => panic!("unexpected context error: {error}"),
    }
}

#[test]
fn context_drm_node_selection_and_mismatch() {
    let context = match ember::Context::builder().validation(false).build() {
        Ok(ctx) => ctx,
        Err(error) if error.is_missing_vulkan() => return,
        Err(error) => panic!("unexpected context error: {error}"),
    };
    if let Some(props) = context.drm_properties()
        && let Some(node) = props.render.or(props.primary)
    {
        let pinned = ember::Context::builder()
            .validation(false)
            .drm_node(node)
            .require_swapchain(false)
            .build()
            .expect("selecting the active DRM node must succeed");
        assert_eq!(pinned.drm_properties(), Some(props));
    }
    let impossible = ember::Context::builder()
        .validation(false)
        .drm_device(999, 999)
        .build();
    assert!(matches!(impossible, Err(ember::Error::NoSuitableDevice)));
}

#[test]
fn context_custom_device_extensions_and_timeline_semaphore() {
    let base = match ember::Context::builder()
        .validation(false)
        .optional_device_extension(c"VK_EXT_does_not_exist_12345")
        .build()
    {
        Ok(ctx) => ctx,
        Err(error) if error.is_missing_vulkan() => return,
        Err(error) => panic!("unexpected context error: {error}"),
    };
    assert!(!base.has_device_extension(c"VK_EXT_does_not_exist_12345"));
    assert_eq!(
        base.external_semaphore_fd_supported(),
        base.has_device_extension(ash::khr::external_semaphore_fd::NAME)
    );
    assert_eq!(
        base.timeline_semaphore_supported(),
        base.has_device_extension(ash::khr::timeline_semaphore::NAME)
    );
    assert_eq!(
        base.present_wait_supported(),
        base.has_device_extension(ash::khr::present_wait::NAME)
            && base.has_device_extension(ash::khr::present_id::NAME)
    );

    let missing_req = ember::Context::builder()
        .validation(false)
        .require_device_extension(c"VK_EXT_does_not_exist_12345")
        .build();
    assert!(matches!(missing_req, Err(ember::Error::NoSuitableDevice)));

    // If timeline semaphores are supported, verify the feature bit is actually
    // enabled by creating a real timeline semaphore on the logical device.
    if base.timeline_semaphore_supported() {
        let mut type_info = ash::vk::SemaphoreTypeCreateInfo::default()
            .semaphore_type(ash::vk::SemaphoreType::TIMELINE)
            .initial_value(0);
        let create_info = ash::vk::SemaphoreCreateInfo::default().push_next(&mut type_info);
        // SAFETY: `base.device()` is live and `VK_KHR_timeline_semaphore` + feature are enabled.
        let sem = unsafe { base.device().create_semaphore(&create_info, None) }
            .expect("timeline semaphore creation must succeed");
        // SAFETY: `sem` is unused and belongs to `base.device()`.
        unsafe { base.device().destroy_semaphore(sem, None) };
    }
}

#[test]
fn context_queue_global_priority_negotiation_and_fallback() {
    let default_ctx = match ember::Context::builder().validation(false).build() {
        Ok(ctx) => ctx,
        Err(error) if error.is_missing_vulkan() => return,
        Err(error) => panic!("unexpected context error: {error}"),
    };
    assert_eq!(default_ctx.queue_priority(), ember::QueuePriority::Medium);
    assert_eq!(
        default_ctx.global_priority_supported(),
        default_ctx.has_device_extension(ash::khr::global_priority::NAME)
            || default_ctx.has_device_extension(ash::ext::global_priority::NAME)
    );

    // Requesting High or Realtime must never fail even without CAP_SYS_NICE:
    // the builder steps down cleanly to the highest permitted priority.
    for requested in [
        ember::QueuePriority::Low,
        ember::QueuePriority::Medium,
        ember::QueuePriority::High,
        ember::QueuePriority::Realtime,
    ] {
        let ctx = ember::Context::builder()
            .validation(false)
            .queue_priority(requested)
            .build()
            .expect("queue_priority must succeed or fall back cleanly");
        if !ctx.global_priority_supported() {
            assert_eq!(ctx.queue_priority(), ember::QueuePriority::Medium);
        }
    }
}
