//! Raw Vulkan pipeline objects for the shape SDF and textured-quad shaders.
//!
//! Ember deliberately has no pipeline builder: the executor records its own
//! few pipelines through the documented raw escape hatches, keeping the lean
//! crate lean. The SPIR-V blobs are precompiled from `shaders/*.wgsl` (see the
//! `compile_shaders` example) and embedded at build time.

use ash::vk;

use crate::error::{Error, Result};
use crate::prepare::{
    BackdropInstance, GradientInstance, LayerInstance, PathVertex, QuadInstance, ShapeInstance,
};
use ember::Context;

/// The embedded shape shader, compiled with naga's Vulkan coordinate adjust.
const SHAPE_SPIRV: &[u8] = include_bytes!("../shaders/shape.spv");
/// The embedded textured-quad shader, shared by text and raster images.
const QUAD_SPIRV: &[u8] = include_bytes!("../shaders/quad.spv");
/// The embedded external-texture shader (premultiplied sRGB producers).
const EXTERNAL_SPIRV: &[u8] = include_bytes!("../shaders/external.spv");
/// The embedded gradient shader (analytic coordinate + stop-list ramp).
const GRADIENT_SPIRV: &[u8] = include_bytes!("../shaders/gradient.spv");
/// The embedded layer-composite shader (rounded-box SDF × layer texture).
const LAYER_SPIRV: &[u8] = include_bytes!("../shaders/layer.spv");
/// The embedded Kawase backdrop shader: one vertex stage plus the `blit`,
/// `down`, and `up` fragment passes of the blur chain.
const BACKDROP_SPIRV: &[u8] = include_bytes!("../shaders/backdrop.spv");
/// The embedded tessellated vector-path shader (triangle list).
const PATH_SPIRV: &[u8] = include_bytes!("../shaders/path.spv");

/// The executor's pipelines: premultiplied source-over shape paint, an unblended
/// shape variant that resets damaged regions, a textured-quad pipeline for text
/// and images, and an external-texture variant that un-premultiplies browser
/// compositor output. Also owns the shared texture+sampler descriptor set layout.
pub(crate) struct Pipelines {
    context: Context,
    shape_module: vk::ShaderModule,
    pub shape_layout: vk::PipelineLayout,
    pub shape: vk::Pipeline,
    pub clear: vk::Pipeline,
    path_module: vk::ShaderModule,
    pub path: vk::Pipeline,
    quad_module: vk::ShaderModule,
    external_module: vk::ShaderModule,
    gradient_module: vk::ShaderModule,
    layer_module: vk::ShaderModule,
    backdrop_module: vk::ShaderModule,
    pub descriptor_set_layout: vk::DescriptorSetLayout,
    pub quad_layout: vk::PipelineLayout,
    pub quad: vk::Pipeline,
    pub external: vk::Pipeline,
    pub gradient: vk::Pipeline,
    pub layer: vk::Pipeline,
    pub backdrop_blit: vk::Pipeline,
    pub backdrop_down: vk::Pipeline,
    pub backdrop_up: vk::Pipeline,
}

impl Pipelines {
    /// Creates every pipeline against a compatible render pass, recording
    /// them into `cache` so a later run can seed the same cache from disk.
    ///
    /// # Errors
    ///
    /// Returns an error when a shader module, layout, or pipeline cannot be
    /// created.
    #[allow(clippy::too_many_lines)]
    pub fn new(
        context: &Context,
        render_pass: vk::RenderPass,
        cache: vk::PipelineCache,
    ) -> Result<Self> {
        let device = context.device();
        // Both pipeline layouts declare the same 16-byte VERTEX|FRAGMENT push
        // constant range (`inv_target_size: vec2<f32>`, `sdr_white_level: f32`,
        // `hdr_output: f32`), so one push per render pass stays valid across
        // every pipeline bind.
        let push_constant_ranges = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)
            .offset(0)
            .size(u32::try_from(core::mem::size_of::<[f32; 4]>()).unwrap_or(u32::MAX))];
        let shape_words = shader_words(SHAPE_SPIRV);
        let shape_module = create_module(device, &shape_words)?;
        let shape_layout_info =
            vk::PipelineLayoutCreateInfo::default().push_constant_ranges(&push_constant_ranges);
        // SAFETY: the push constant range slice is alive for the call.
        let shape_layout = unsafe { device.create_pipeline_layout(&shape_layout_info, None) }?;
        let shape = match create_shape_pipeline(
            device,
            shape_module,
            shape_layout,
            render_pass,
            true,
            cache,
        ) {
            Ok(pipeline) => pipeline,
            Err(error) => {
                // SAFETY: the layout and module are idle.
                unsafe {
                    device.destroy_pipeline_layout(shape_layout, None);
                    device.destroy_shader_module(shape_module, None);
                }
                return Err(error);
            }
        };
        let clear = match create_shape_pipeline(
            device,
            shape_module,
            shape_layout,
            render_pass,
            false,
            cache,
        ) {
            Ok(pipeline) => pipeline,
            Err(error) => {
                // SAFETY: every object below is idle.
                unsafe {
                    device.destroy_pipeline(shape, None);
                    device.destroy_pipeline_layout(shape_layout, None);
                    device.destroy_shader_module(shape_module, None);
                }
                return Err(error);
            }
        };

        let quad_words = shader_words(QUAD_SPIRV);
        let quad_module = match create_module(device, &quad_words) {
            Ok(module) => module,
            Err(error) => {
                // SAFETY: the shape objects are idle.
                unsafe {
                    device.destroy_pipeline(clear, None);
                    device.destroy_pipeline(shape, None);
                    device.destroy_pipeline_layout(shape_layout, None);
                    device.destroy_shader_module(shape_module, None);
                }
                return Err(error);
            }
        };
        let descriptor_set_layout = match create_descriptor_set_layout(device) {
            Ok(layout) => layout,
            Err(error) => {
                // SAFETY: the shape objects and quad module are idle.
                unsafe {
                    device.destroy_shader_module(quad_module, None);
                    device.destroy_pipeline(clear, None);
                    device.destroy_pipeline(shape, None);
                    device.destroy_pipeline_layout(shape_layout, None);
                    device.destroy_shader_module(shape_module, None);
                }
                return Err(error);
            }
        };
        let set_layouts = [descriptor_set_layout];
        let quad_layout_info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(&set_layouts)
            .push_constant_ranges(&push_constant_ranges);
        // SAFETY: the set layout is alive for the call.
        let quad_layout = match unsafe { device.create_pipeline_layout(&quad_layout_info, None) } {
            Ok(layout) => layout,
            Err(error) => {
                // SAFETY: every object below is idle.
                unsafe {
                    device.destroy_descriptor_set_layout(descriptor_set_layout, None);
                    device.destroy_shader_module(quad_module, None);
                    device.destroy_pipeline(clear, None);
                    device.destroy_pipeline(shape, None);
                    device.destroy_pipeline_layout(shape_layout, None);
                    device.destroy_shader_module(shape_module, None);
                }
                return Err(error.into());
            }
        };
        let quad = match create_quad_pipeline(device, quad_module, quad_layout, render_pass, cache)
        {
            Ok(pipeline) => pipeline,
            Err(error) => {
                // SAFETY: every object below is idle.
                unsafe {
                    device.destroy_pipeline_layout(quad_layout, None);
                    device.destroy_descriptor_set_layout(descriptor_set_layout, None);
                    device.destroy_shader_module(quad_module, None);
                    device.destroy_pipeline(clear, None);
                    device.destroy_pipeline(shape, None);
                    device.destroy_pipeline_layout(shape_layout, None);
                    device.destroy_shader_module(shape_module, None);
                }
                return Err(error);
            }
        };
        let external_words = shader_words(EXTERNAL_SPIRV);
        let external_module = match create_module(device, &external_words) {
            Ok(module) => module,
            Err(error) => {
                // SAFETY: every object below is idle.
                unsafe {
                    device.destroy_pipeline(quad, None);
                    device.destroy_pipeline_layout(quad_layout, None);
                    device.destroy_descriptor_set_layout(descriptor_set_layout, None);
                    device.destroy_shader_module(quad_module, None);
                    device.destroy_pipeline(clear, None);
                    device.destroy_pipeline(shape, None);
                    device.destroy_pipeline_layout(shape_layout, None);
                    device.destroy_shader_module(shape_module, None);
                }
                return Err(error);
            }
        };
        // The external variant shares the quad vertex input and pipeline layout;
        // only the fragment stage differs (premultiplied sRGB input).
        let external =
            match create_quad_pipeline(device, external_module, quad_layout, render_pass, cache) {
                Ok(pipeline) => pipeline,
                Err(error) => {
                    // SAFETY: every object below is idle.
                    unsafe {
                        device.destroy_shader_module(external_module, None);
                        device.destroy_pipeline(quad, None);
                        device.destroy_pipeline_layout(quad_layout, None);
                        device.destroy_descriptor_set_layout(descriptor_set_layout, None);
                        device.destroy_shader_module(quad_module, None);
                        device.destroy_pipeline(clear, None);
                        device.destroy_pipeline(shape, None);
                        device.destroy_pipeline_layout(shape_layout, None);
                        device.destroy_shader_module(shape_module, None);
                    }
                    return Err(error);
                }
            };
        // The gradient variant shares the quad pipeline layout (one sampled
        // texture plus sampler); only the vertex input and fragment differ.
        let gradient_words = shader_words(GRADIENT_SPIRV);
        let gradient_module = match create_module(device, &gradient_words) {
            Ok(module) => module,
            Err(error) => {
                // SAFETY: every object below is idle.
                unsafe {
                    device.destroy_pipeline(external, None);
                    device.destroy_shader_module(external_module, None);
                    device.destroy_pipeline(quad, None);
                    device.destroy_pipeline_layout(quad_layout, None);
                    device.destroy_descriptor_set_layout(descriptor_set_layout, None);
                    device.destroy_shader_module(quad_module, None);
                    device.destroy_pipeline(clear, None);
                    device.destroy_pipeline(shape, None);
                    device.destroy_pipeline_layout(shape_layout, None);
                    device.destroy_shader_module(shape_module, None);
                }
                return Err(error);
            }
        };
        let gradient = match create_gradient_pipeline(
            device,
            gradient_module,
            quad_layout,
            render_pass,
            cache,
        ) {
            Ok(pipeline) => pipeline,
            Err(error) => {
                // SAFETY: every object below is idle.
                unsafe {
                    device.destroy_shader_module(gradient_module, None);
                    device.destroy_pipeline(external, None);
                    device.destroy_shader_module(external_module, None);
                    device.destroy_pipeline(quad, None);
                    device.destroy_pipeline_layout(quad_layout, None);
                    device.destroy_descriptor_set_layout(descriptor_set_layout, None);
                    device.destroy_shader_module(quad_module, None);
                    device.destroy_pipeline(clear, None);
                    device.destroy_pipeline(shape, None);
                    device.destroy_pipeline_layout(shape_layout, None);
                    device.destroy_shader_module(shape_module, None);
                }
                return Err(error);
            }
        };
        // The layer composite shares the quad pipeline layout (one sampled
        // texture plus sampler); its vertex input carries the rounded clip.
        let layer_words = shader_words(LAYER_SPIRV);
        let layer_module = match create_module(device, &layer_words) {
            Ok(module) => module,
            Err(error) => {
                // SAFETY: every object below is idle.
                unsafe {
                    device.destroy_pipeline(gradient, None);
                    device.destroy_shader_module(gradient_module, None);
                    device.destroy_pipeline(external, None);
                    device.destroy_shader_module(external_module, None);
                    device.destroy_pipeline(quad, None);
                    device.destroy_pipeline_layout(quad_layout, None);
                    device.destroy_descriptor_set_layout(descriptor_set_layout, None);
                    device.destroy_shader_module(quad_module, None);
                    device.destroy_pipeline(clear, None);
                    device.destroy_pipeline(shape, None);
                    device.destroy_pipeline_layout(shape_layout, None);
                    device.destroy_shader_module(shape_module, None);
                }
                return Err(error);
            }
        };
        let layer =
            match create_layer_pipeline(device, layer_module, quad_layout, render_pass, cache) {
                Ok(pipeline) => pipeline,
                Err(error) => {
                    // SAFETY: every object below is idle.
                    unsafe {
                        device.destroy_shader_module(layer_module, None);
                        device.destroy_pipeline(gradient, None);
                        device.destroy_shader_module(gradient_module, None);
                        device.destroy_pipeline(external, None);
                        device.destroy_shader_module(external_module, None);
                        device.destroy_pipeline(quad, None);
                        device.destroy_pipeline_layout(quad_layout, None);
                        device.destroy_descriptor_set_layout(descriptor_set_layout, None);
                        device.destroy_shader_module(quad_module, None);
                        device.destroy_pipeline(clear, None);
                        device.destroy_pipeline(shape, None);
                        device.destroy_pipeline_layout(shape_layout, None);
                        device.destroy_shader_module(shape_module, None);
                    }
                    return Err(error);
                }
            };
        // The backdrop chain shares the quad pipeline layout (one sampled
        // texture plus sampler); three fragment entries ride one module.
        let (backdrop_module, backdrop_blit, backdrop_down, backdrop_up) =
            match create_backdrop_pipelines(device, quad_layout, render_pass, cache) {
                Ok(pipelines) => pipelines,
                Err(error) => {
                    // SAFETY: every object below is idle.
                    unsafe {
                        device.destroy_pipeline(layer, None);
                        device.destroy_shader_module(layer_module, None);
                        device.destroy_pipeline(gradient, None);
                        device.destroy_shader_module(gradient_module, None);
                        device.destroy_pipeline(external, None);
                        device.destroy_shader_module(external_module, None);
                        device.destroy_pipeline(quad, None);
                        device.destroy_pipeline_layout(quad_layout, None);
                        device.destroy_descriptor_set_layout(descriptor_set_layout, None);
                        device.destroy_shader_module(quad_module, None);
                        device.destroy_pipeline(clear, None);
                        device.destroy_pipeline(shape, None);
                        device.destroy_pipeline_layout(shape_layout, None);
                        device.destroy_shader_module(shape_module, None);
                    }
                    return Err(error);
                }
            };
        context.set_object_name(shape, c"ember pipeline: shape");
        context.set_object_name(clear, c"ember pipeline: clear");
        context.set_object_name(quad, c"ember pipeline: quad");
        context.set_object_name(external, c"ember pipeline: external");
        context.set_object_name(gradient, c"ember pipeline: gradient");
        context.set_object_name(layer, c"ember pipeline: layer");
        context.set_object_name(backdrop_blit, c"ember pipeline: backdrop blit");
        context.set_object_name(backdrop_down, c"ember pipeline: backdrop down");
        context.set_object_name(backdrop_up, c"ember pipeline: backdrop up");
        let path_words = shader_words(PATH_SPIRV);
        let path_module = create_module(device, &path_words)?;
        let path = create_path_pipeline(device, path_module, shape_layout, render_pass, cache)?;
        context.set_object_name(path, c"ember pipeline: path");
        Ok(Self {
            context: context.clone(),
            shape_module,
            shape_layout,
            shape,
            clear,
            path_module,
            path,
            quad_module,
            external_module,
            gradient_module,
            layer_module,
            backdrop_module,
            descriptor_set_layout,
            quad_layout,
            quad,
            external,
            gradient,
            layer,
            backdrop_blit,
            backdrop_down,
            backdrop_up,
        })
    }
}

impl Drop for Pipelines {
    fn drop(&mut self) {
        // SAFETY: every object belongs to this device; the renderer drains
        // in-flight work before dropping its pipelines.
        unsafe {
            let device = self.context.device();
            device.destroy_pipeline(self.backdrop_up, None);
            device.destroy_pipeline(self.backdrop_down, None);
            device.destroy_pipeline(self.backdrop_blit, None);
            device.destroy_shader_module(self.backdrop_module, None);
            device.destroy_pipeline(self.layer, None);
            device.destroy_shader_module(self.layer_module, None);
            device.destroy_pipeline(self.gradient, None);
            device.destroy_shader_module(self.gradient_module, None);
            device.destroy_pipeline(self.external, None);
            device.destroy_shader_module(self.external_module, None);
            device.destroy_pipeline(self.quad, None);
            device.destroy_pipeline_layout(self.quad_layout, None);
            device.destroy_descriptor_set_layout(self.descriptor_set_layout, None);
            device.destroy_shader_module(self.quad_module, None);
            device.destroy_pipeline(self.path, None);
            device.destroy_shader_module(self.path_module, None);
            device.destroy_pipeline(self.shape, None);
            device.destroy_pipeline(self.clear, None);
            device.destroy_pipeline_layout(self.shape_layout, None);
            device.destroy_shader_module(self.shape_module, None);
        }
    }
}

/// Reinterprets a SPIR-V blob as 32-bit words. The compiler emits a whole number
/// of words; copying avoids any alignment assumption about the embedded bytes.
fn shader_words(blob: &[u8]) -> Vec<u32> {
    blob.as_chunks::<4>()
        .0
        .iter()
        .map(|word| u32::from_ne_bytes(*word))
        .collect()
}

fn create_module(device: &ash::Device, code: &[u32]) -> Result<vk::ShaderModule> {
    let info = vk::ShaderModuleCreateInfo::default().code(code);
    // SAFETY: the code slice is valid for the duration of the call.
    Ok(unsafe { device.create_shader_module(&info, None) }?)
}

/// One fragment-only descriptor set: a sampled texture at binding 0 and a
/// sampler at binding 1, matching the wgpu texture bind group layout.
fn create_descriptor_set_layout(device: &ash::Device) -> Result<vk::DescriptorSetLayout> {
    let bindings = [
        vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::FRAGMENT),
        vk::DescriptorSetLayoutBinding::default()
            .binding(1)
            .descriptor_type(vk::DescriptorType::SAMPLER)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::FRAGMENT),
    ];
    let info = vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings);
    // SAFETY: the bindings slice is valid for the duration of the call.
    Ok(unsafe { device.create_descriptor_set_layout(&info, None) }?)
}

/// Builds one graphics pipeline for the shape shader.
fn create_shape_pipeline(
    device: &ash::Device,
    module: vk::ShaderModule,
    layout: vk::PipelineLayout,
    render_pass: vk::RenderPass,
    blend: bool,
    cache: vk::PipelineCache,
) -> Result<vk::Pipeline> {
    let binding = vk::VertexInputBindingDescription::default()
        .binding(0)
        .stride(u32::try_from(core::mem::size_of::<ShapeInstance>()).unwrap_or(u32::MAX))
        .input_rate(vk::VertexInputRate::INSTANCE);
    let attributes = [
        attribute(
            0,
            vk::Format::R32G32_SFLOAT,
            core::mem::offset_of!(ShapeInstance, origin),
        ),
        attribute(
            1,
            vk::Format::R32G32B32A32_SFLOAT,
            core::mem::offset_of!(ShapeInstance, xform),
        ),
        attribute(
            2,
            vk::Format::R32G32_SFLOAT,
            core::mem::offset_of!(ShapeInstance, size),
        ),
        attribute(
            3,
            vk::Format::R32G32B32A32_SFLOAT,
            core::mem::offset_of!(ShapeInstance, radii),
        ),
        attribute(
            4,
            vk::Format::R32_SFLOAT,
            core::mem::offset_of!(ShapeInstance, squircle),
        ),
        attribute(
            5,
            vk::Format::R32_SFLOAT,
            core::mem::offset_of!(ShapeInstance, stroke_width),
        ),
        attribute(
            6,
            vk::Format::R32G32B32A32_SFLOAT,
            core::mem::offset_of!(ShapeInstance, color),
        ),
        attribute(
            7,
            vk::Format::R32_SFLOAT,
            core::mem::offset_of!(ShapeInstance, blur),
        ),
        attribute(
            8,
            vk::Format::R32G32B32A32_SFLOAT,
            core::mem::offset_of!(ShapeInstance, inset),
        ),
    ];
    create_pipeline(
        device,
        module,
        layout,
        render_pass,
        blend,
        &binding,
        &attributes,
        cache,
        c"fragment",
    )
}

/// Builds a textured-quad pipeline (text, images, or external textures); the
/// caller picks the fragment behavior through the shader module.
fn create_quad_pipeline(
    device: &ash::Device,
    module: vk::ShaderModule,
    layout: vk::PipelineLayout,
    render_pass: vk::RenderPass,
    cache: vk::PipelineCache,
) -> Result<vk::Pipeline> {
    let binding = vk::VertexInputBindingDescription::default()
        .binding(0)
        .stride(u32::try_from(core::mem::size_of::<QuadInstance>()).unwrap_or(u32::MAX))
        .input_rate(vk::VertexInputRate::INSTANCE);
    let attributes = [
        attribute(
            0,
            vk::Format::R32G32_SFLOAT,
            core::mem::offset_of!(QuadInstance, origin),
        ),
        attribute(
            1,
            vk::Format::R32G32B32A32_SFLOAT,
            core::mem::offset_of!(QuadInstance, xform),
        ),
        attribute(
            2,
            vk::Format::R32G32B32A32_SFLOAT,
            core::mem::offset_of!(QuadInstance, uv_rect),
        ),
        attribute(
            3,
            vk::Format::R32G32B32A32_SFLOAT,
            core::mem::offset_of!(QuadInstance, tint),
        ),
    ];
    create_pipeline(
        device,
        module,
        layout,
        render_pass,
        true,
        &binding,
        &attributes,
        cache,
        c"fragment",
    )
}

/// Builds the gradient pipeline: its own eight-attribute instance input,
/// sharing the textured-quad descriptor set layout and premultiplied blending.
fn create_gradient_pipeline(
    device: &ash::Device,
    module: vk::ShaderModule,
    layout: vk::PipelineLayout,
    render_pass: vk::RenderPass,
    cache: vk::PipelineCache,
) -> Result<vk::Pipeline> {
    let binding = vk::VertexInputBindingDescription::default()
        .binding(0)
        .stride(u32::try_from(core::mem::size_of::<GradientInstance>()).unwrap_or(u32::MAX))
        .input_rate(vk::VertexInputRate::INSTANCE);
    let attributes = [
        attribute(
            0,
            vk::Format::R32G32_SFLOAT,
            core::mem::offset_of!(GradientInstance, origin),
        ),
        attribute(
            1,
            vk::Format::R32G32B32A32_SFLOAT,
            core::mem::offset_of!(GradientInstance, xform),
        ),
        attribute(
            2,
            vk::Format::R32G32_SFLOAT,
            core::mem::offset_of!(GradientInstance, size),
        ),
        attribute(
            3,
            vk::Format::R32G32B32A32_SFLOAT,
            core::mem::offset_of!(GradientInstance, radii),
        ),
        attribute(
            4,
            vk::Format::R32_SFLOAT,
            core::mem::offset_of!(GradientInstance, squircle),
        ),
        attribute(
            5,
            vk::Format::R32G32B32A32_SFLOAT,
            core::mem::offset_of!(GradientInstance, axis),
        ),
        attribute(
            6,
            vk::Format::R32G32B32A32_SFLOAT,
            core::mem::offset_of!(GradientInstance, radial),
        ),
        attribute(
            7,
            vk::Format::R32_SFLOAT,
            core::mem::offset_of!(GradientInstance, opacity),
        ),
    ];
    create_pipeline(
        device,
        module,
        layout,
        render_pass,
        true,
        &binding,
        &attributes,
        cache,
        c"fragment",
    )
}

/// Builds the layer-composite pipeline: its own eight-attribute instance input
/// (destination transform, sample uv mapping, and the rounded clip), sharing
/// the textured-quad descriptor set layout and premultiplied blending.
fn create_layer_pipeline(
    device: &ash::Device,
    module: vk::ShaderModule,
    layout: vk::PipelineLayout,
    render_pass: vk::RenderPass,
    cache: vk::PipelineCache,
) -> Result<vk::Pipeline> {
    let binding = vk::VertexInputBindingDescription::default()
        .binding(0)
        .stride(u32::try_from(core::mem::size_of::<LayerInstance>()).unwrap_or(u32::MAX))
        .input_rate(vk::VertexInputRate::INSTANCE);
    let attributes = [
        attribute(
            0,
            vk::Format::R32G32_SFLOAT,
            core::mem::offset_of!(LayerInstance, origin),
        ),
        attribute(
            1,
            vk::Format::R32G32B32A32_SFLOAT,
            core::mem::offset_of!(LayerInstance, xform),
        ),
        attribute(
            2,
            vk::Format::R32G32B32A32_SFLOAT,
            core::mem::offset_of!(LayerInstance, uv_rect),
        ),
        attribute(
            3,
            vk::Format::R32G32_SFLOAT,
            core::mem::offset_of!(LayerInstance, size),
        ),
        attribute(
            4,
            vk::Format::R32G32B32A32_SFLOAT,
            core::mem::offset_of!(LayerInstance, radii),
        ),
        attribute(
            5,
            vk::Format::R32_SFLOAT,
            core::mem::offset_of!(LayerInstance, squircle),
        ),
        attribute(
            6,
            vk::Format::R32_SFLOAT,
            core::mem::offset_of!(LayerInstance, opacity),
        ),
        attribute(
            7,
            vk::Format::R32G32B32A32_SFLOAT,
            core::mem::offset_of!(LayerInstance, glass),
        ),
    ];
    create_pipeline(
        device,
        module,
        layout,
        render_pass,
        true,
        &binding,
        &attributes,
        cache,
        c"fragment",
    )
}

/// Builds the three backdrop-chain pipelines from one module: the capture
/// blit and the Kawase down/up passes. Every pass overwrites its whole
/// target, so blending is off; the sRGB attachment stores premultiplied
/// linear light exactly as the software reference round-trips it.
fn create_backdrop_pipelines(
    device: &ash::Device,
    layout: vk::PipelineLayout,
    render_pass: vk::RenderPass,
    cache: vk::PipelineCache,
) -> Result<(vk::ShaderModule, vk::Pipeline, vk::Pipeline, vk::Pipeline)> {
    let words = shader_words(BACKDROP_SPIRV);
    let module = create_module(device, &words)?;
    let blit = match create_backdrop_pipeline(device, module, layout, render_pass, cache, c"blit") {
        Ok(pipeline) => pipeline,
        Err(error) => {
            // SAFETY: the module is idle.
            unsafe { device.destroy_shader_module(module, None) };
            return Err(error);
        }
    };
    let down = match create_backdrop_pipeline(device, module, layout, render_pass, cache, c"down") {
        Ok(pipeline) => pipeline,
        Err(error) => {
            // SAFETY: the module and blit pipeline are idle.
            unsafe {
                device.destroy_pipeline(blit, None);
                device.destroy_shader_module(module, None);
            }
            return Err(error);
        }
    };
    let up = match create_backdrop_pipeline(device, module, layout, render_pass, cache, c"up") {
        Ok(pipeline) => pipeline,
        Err(error) => {
            // SAFETY: the module and both finished pipelines are idle.
            unsafe {
                device.destroy_pipeline(down, None);
                device.destroy_pipeline(blit, None);
                device.destroy_shader_module(module, None);
            }
            return Err(error);
        }
    };
    Ok((module, blit, down, up))
}

/// One backdrop pass pipeline: the shared two-attribute full-screen instance
/// input and the named fragment entry, sharing the textured-quad descriptor
/// set layout.
fn create_backdrop_pipeline(
    device: &ash::Device,
    module: vk::ShaderModule,
    layout: vk::PipelineLayout,
    render_pass: vk::RenderPass,
    cache: vk::PipelineCache,
    fragment_entry: &core::ffi::CStr,
) -> Result<vk::Pipeline> {
    let binding = vk::VertexInputBindingDescription::default()
        .binding(0)
        .stride(u32::try_from(core::mem::size_of::<BackdropInstance>()).unwrap_or(u32::MAX))
        .input_rate(vk::VertexInputRate::INSTANCE);
    let attributes = [
        attribute(
            0,
            vk::Format::R32G32B32A32_SFLOAT,
            core::mem::offset_of!(BackdropInstance, uv_rect),
        ),
        attribute(
            1,
            vk::Format::R32G32_SFLOAT,
            core::mem::offset_of!(BackdropInstance, texel_size),
        ),
    ];
    create_pipeline(
        device,
        module,
        layout,
        render_pass,
        false,
        &binding,
        &attributes,
        cache,
        fragment_entry,
    )
}

/// Shared graphics-pipeline state: instanced 4-vertex triangle strip, no
/// culling, dynamic viewport and scissor, and premultiplied source-over
/// blending into the sRGB target. The fragment entry point selects the
/// shader's pass (`fragment` for paint, `blit`/`down`/`up` for the backdrop
/// chain).
fn create_path_pipeline(
    device: &ash::Device,
    module: vk::ShaderModule,
    layout: vk::PipelineLayout,
    render_pass: vk::RenderPass,
    cache: vk::PipelineCache,
) -> Result<vk::Pipeline> {
    let binding = vk::VertexInputBindingDescription::default()
        .binding(0)
        .stride(u32::try_from(core::mem::size_of::<PathVertex>()).unwrap_or(u32::MAX))
        .input_rate(vk::VertexInputRate::VERTEX);
    let attributes = [
        attribute(
            0,
            vk::Format::R32G32_SFLOAT,
            core::mem::offset_of!(PathVertex, position),
        ),
        attribute(
            1,
            vk::Format::R32G32B32A32_SFLOAT,
            core::mem::offset_of!(PathVertex, color),
        ),
    ];
    create_pipeline_with_topology(
        device,
        module,
        layout,
        render_pass,
        true,
        &binding,
        &attributes,
        cache,
        c"fragment",
        vk::PrimitiveTopology::TRIANGLE_LIST,
    )
}

#[allow(clippy::too_many_arguments)]
fn create_pipeline(
    device: &ash::Device,
    module: vk::ShaderModule,
    layout: vk::PipelineLayout,
    render_pass: vk::RenderPass,
    blend: bool,
    binding: &vk::VertexInputBindingDescription,
    attributes: &[vk::VertexInputAttributeDescription],
    cache: vk::PipelineCache,
    fragment_entry: &core::ffi::CStr,
) -> Result<vk::Pipeline> {
    create_pipeline_with_topology(
        device,
        module,
        layout,
        render_pass,
        blend,
        binding,
        attributes,
        cache,
        fragment_entry,
        vk::PrimitiveTopology::TRIANGLE_STRIP,
    )
}

#[allow(clippy::too_many_arguments)]
fn create_pipeline_with_topology(
    device: &ash::Device,
    module: vk::ShaderModule,
    layout: vk::PipelineLayout,
    render_pass: vk::RenderPass,
    blend: bool,
    binding: &vk::VertexInputBindingDescription,
    attributes: &[vk::VertexInputAttributeDescription],
    cache: vk::PipelineCache,
    fragment_entry: &core::ffi::CStr,
    topology: vk::PrimitiveTopology,
) -> Result<vk::Pipeline> {
    let vertex_entry = c"vertex";
    let stages = [
        vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::VERTEX)
            .module(module)
            .name(vertex_entry),
        vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::FRAGMENT)
            .module(module)
            .name(fragment_entry),
    ];
    let bindings = [*binding];
    let vertex_input = vk::PipelineVertexInputStateCreateInfo::default()
        .vertex_binding_descriptions(&bindings)
        .vertex_attribute_descriptions(attributes);
    let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default().topology(topology);
    // Viewport and scissor are set per draw; nothing is baked into the
    // pipeline, so a resize never rebuilds it.
    let viewport_state = vk::PipelineViewportStateCreateInfo::default()
        .viewport_count(1)
        .scissor_count(1);
    let rasterization = vk::PipelineRasterizationStateCreateInfo::default()
        .polygon_mode(vk::PolygonMode::FILL)
        .cull_mode(vk::CullModeFlags::NONE)
        .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
        .line_width(1.0);
    let multisample = vk::PipelineMultisampleStateCreateInfo::default()
        .rasterization_samples(vk::SampleCountFlags::TYPE_1);
    // Premultiplied source-over, matching wgpu's PREMULTIPLIED_ALPHA_BLENDING:
    // the shader outputs linear premultiplied color and the sRGB attachment
    // encodes it on write.
    let attachment_blend = vk::PipelineColorBlendAttachmentState::default()
        .blend_enable(blend)
        .src_color_blend_factor(vk::BlendFactor::ONE)
        .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
        .color_blend_op(vk::BlendOp::ADD)
        .src_alpha_blend_factor(vk::BlendFactor::ONE)
        .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
        .alpha_blend_op(vk::BlendOp::ADD)
        .color_write_mask(vk::ColorComponentFlags::RGBA);
    let attachments = [attachment_blend];
    let color_blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&attachments);
    let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
    let dynamic_state =
        vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
    let create_info = vk::GraphicsPipelineCreateInfo::default()
        .stages(&stages)
        .vertex_input_state(&vertex_input)
        .input_assembly_state(&input_assembly)
        .viewport_state(&viewport_state)
        .rasterization_state(&rasterization)
        .multisample_state(&multisample)
        .color_blend_state(&color_blend)
        .dynamic_state(&dynamic_state)
        .layout(layout)
        .render_pass(render_pass)
        .subpass(0);
    let create_infos = [create_info];
    // SAFETY: every referenced slice is alive for the call; the render pass is
    // compatible with the attachment format the executor renders into, and
    // the cache (when non-null) belongs to this device.
    let pipelines = unsafe { device.create_graphics_pipelines(cache, &create_infos, None) }
        .map_err(|(_, error)| Error::from(error))?;
    Ok(pipelines[0])
}

fn attribute(
    location: u32,
    format: vk::Format,
    offset: usize,
) -> vk::VertexInputAttributeDescription {
    vk::VertexInputAttributeDescription::default()
        .location(location)
        .binding(0)
        .format(format)
        .offset(u32::try_from(offset).unwrap_or(u32::MAX))
}
