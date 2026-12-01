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
        Err(
            ember::Error::Loading(_) | ember::Error::ApiVersion | ember::Error::NoSuitableDevice,
        ) => {
            eprintln!("no Vulkan available on this machine; skipping");
        }
        Err(error) => panic!("unexpected context error: {error}"),
    }
}
