//! Compiles `shaders/*.wgsl` into the precompiled SPIR-V blobs the renderer
//! embeds. Run after editing a shader:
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
    for name in [
        "shape", "quad", "external", "gradient", "layer", "backdrop", "path",
    ] {
        compile(name)?;
    }
    Ok(())
}

fn compile(name: &str) -> Result<(), Box<dyn std::error::Error>> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let wgsl_path = manifest.join(format!("shaders/{name}.wgsl"));
    let wgsl = std::fs::read_to_string(&wgsl_path)?;
    let module =
        naga::front::wgsl::parse_str(&wgsl).map_err(|error| error.emit_to_string(&wgsl))?;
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
    let out = manifest.join(format!("shaders/{name}.spv"));
    std::fs::write(&out, &bytes)?;
    println!("wrote {} ({} bytes)", out.display(), bytes.len());
    Ok(())
}
