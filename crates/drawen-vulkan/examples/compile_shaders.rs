//! Compiles `shaders/shape.wgsl` into the precompiled SPIR-V blob the renderer
//! embeds. Run after editing the shader:
//!
//! ```text
//! cargo run -p drawen-vulkan --example compile_shaders
//! ```
//!
//! The writer keeps naga's default `ADJUST_COORDINATE_SPACE` flag, which flips
//! clip-space Y for Vulkan exactly like wgpu's Vulkan backend does, so the CPU
//! vertex generation shared with drawen-wgpu stays correct.

use std::path::Path;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let wgsl = include_str!("../shaders/shape.wgsl");
    let module = naga::front::wgsl::parse_str(wgsl).map_err(|error| error.emit_to_string(wgsl))?;
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    );
    let info = validator.validate(&module)?;
    let mut options = naga::back::spv::Options::default();
    // Deterministic blob: no debug instructions that vary with the profile.
    options.flags &= !naga::back::spv::WriterFlags::DEBUG;
    let words = naga::back::spv::write_vec(&module, &info, &options, None)?;
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_ne_bytes()).collect();
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("shaders/shape.spv");
    std::fs::write(&out, &bytes)?;
    println!("wrote {} ({} bytes)", out.display(), bytes.len());
    Ok(())
}
