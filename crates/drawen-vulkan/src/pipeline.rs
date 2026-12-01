//! Raw Vulkan pipeline objects for the shape SDF shader.
//!
//! Ember deliberately has no pipeline builder: the executor records its own
//! few pipelines through the documented raw escape hatches, keeping the lean
//! crate lean. The SPIR-V blob is precompiled from `shaders/shape.wgsl` (see
//! the `compile_shaders` example) and embedded at build time.

use ash::vk;

use crate::error::{Error, Result};
use crate::prepare::ShapeVertex;
use ember::Context;

/// The embedded shape shader, compiled with naga's Vulkan coordinate adjust.
const SHAPE_SPIRV: &[u8] = include_bytes!("../shaders/shape.spv");

/// The two shape pipelines: premultiplied source-over paint, and an unblended
/// variant that resets damaged regions to transparency.
pub(crate) struct Pipelines {
    context: Context,
    module: vk::ShaderModule,
    layout: vk::PipelineLayout,
    pub shape: vk::Pipeline,
    pub clear: vk::Pipeline,
}

impl Pipelines {
    /// Creates both pipelines against a compatible render pass.
    ///
    /// # Errors
    ///
    /// Returns an error when the shader module, layout, or a pipeline cannot
    /// be created.
    pub fn new(context: &Context, render_pass: vk::RenderPass) -> Result<Self> {
        let device = context.device();
        let words: Vec<u32>;
        let code: &[u32] = if SHAPE_SPIRV.as_ptr().align_offset(4) == 0 {
            // SAFETY: the blob is a whole number of 32-bit words (the compiler
            // wrote it) and the pointer is 4-byte aligned, checked above.
            #[allow(clippy::cast_ptr_alignment)]
            unsafe {
                core::slice::from_raw_parts(
                    SHAPE_SPIRV.as_ptr().cast::<u32>(),
                    SHAPE_SPIRV.len() / 4,
                )
            }
        } else {
            words = SHAPE_SPIRV
                .as_chunks::<4>()
                .0
                .iter()
                .map(|word| u32::from_ne_bytes(*word))
                .collect();
            &words
        };
        let module_info = vk::ShaderModuleCreateInfo::default().code(code);
        // SAFETY: the code slice is valid for the duration of the call.
        let module = unsafe { device.create_shader_module(&module_info, None) }?;
        // SAFETY: an empty layout is valid for a shader with no descriptors.
        let layout = unsafe {
            device.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default(), None)
        }?;
        let shape = match create_pipeline(device, module, layout, render_pass, true) {
            Ok(pipeline) => pipeline,
            Err(error) => {
                // SAFETY: the layout and module are idle.
                unsafe {
                    device.destroy_pipeline_layout(layout, None);
                    device.destroy_shader_module(module, None);
                }
                return Err(error);
            }
        };
        let clear = match create_pipeline(device, module, layout, render_pass, false) {
            Ok(pipeline) => pipeline,
            Err(error) => {
                // SAFETY: every object below is idle.
                unsafe {
                    device.destroy_pipeline(shape, None);
                    device.destroy_pipeline_layout(layout, None);
                    device.destroy_shader_module(module, None);
                }
                return Err(error);
            }
        };
        Ok(Self {
            context: context.clone(),
            module,
            layout,
            shape,
            clear,
        })
    }
}

impl Drop for Pipelines {
    fn drop(&mut self) {
        // SAFETY: every object belongs to this device; the renderer drains
        // in-flight work before dropping its pipelines.
        unsafe {
            let device = self.context.device();
            device.destroy_pipeline(self.shape, None);
            device.destroy_pipeline(self.clear, None);
            device.destroy_pipeline_layout(self.layout, None);
            device.destroy_shader_module(self.module, None);
        }
    }
}

/// Builds one graphics pipeline for the shape shader.
fn create_pipeline(
    device: &ash::Device,
    module: vk::ShaderModule,
    layout: vk::PipelineLayout,
    render_pass: vk::RenderPass,
    blend: bool,
) -> Result<vk::Pipeline> {
    let vertex_entry = c"vertex";
    let fragment_entry = c"fragment";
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
    let binding = vk::VertexInputBindingDescription::default()
        .binding(0)
        .stride(u32::try_from(core::mem::size_of::<ShapeVertex>()).unwrap_or(u32::MAX))
        .input_rate(vk::VertexInputRate::VERTEX);
    let attributes = [
        attribute(
            0,
            vk::Format::R32G32_SFLOAT,
            core::mem::offset_of!(ShapeVertex, position),
        ),
        attribute(
            1,
            vk::Format::R32G32_SFLOAT,
            core::mem::offset_of!(ShapeVertex, local_position),
        ),
        attribute(
            2,
            vk::Format::R32G32_SFLOAT,
            core::mem::offset_of!(ShapeVertex, size),
        ),
        attribute(
            3,
            vk::Format::R32_SFLOAT,
            core::mem::offset_of!(ShapeVertex, radius),
        ),
        attribute(
            4,
            vk::Format::R32_SFLOAT,
            core::mem::offset_of!(ShapeVertex, stroke_width),
        ),
        attribute(
            5,
            vk::Format::R32G32B32A32_SFLOAT,
            core::mem::offset_of!(ShapeVertex, color),
        ),
        attribute(
            6,
            vk::Format::R32_SFLOAT,
            core::mem::offset_of!(ShapeVertex, blur),
        ),
    ];
    let bindings = [binding];
    let vertex_input = vk::PipelineVertexInputStateCreateInfo::default()
        .vertex_binding_descriptions(&bindings)
        .vertex_attribute_descriptions(&attributes);
    let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
        .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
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
    // compatible with the attachment format the executor renders into.
    let pipelines =
        unsafe { device.create_graphics_pipelines(vk::PipelineCache::null(), &create_infos, None) }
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
