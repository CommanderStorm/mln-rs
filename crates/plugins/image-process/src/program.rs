//! The passes' program and the uniform block it reads.

use core::mem::offset_of;

use bytemuck::{Pod, Zeroable};
use mln_plugin::{
    AttributeDesc, AttributeFormat, BlockDesc, BlockMember, BlockMemberType, BufferDesc, BufferKind, Host, Program,
    ProgramDesc, ProjectionMode, Result, ShaderStages, TextureDesc, TextureRead, Variants,
};

use crate::{glsl, msl, wgsl};

/// A pass's block: how it samples its input through a kernel, and the
/// pointwise operations it then applies, in order.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub(crate) struct ImageProcessUBO {
    /// xy: 1 / `output_size` (a texel of what the pass draws, in uv);
    /// z: how many pointwise operations follow (0..=8);
    /// w: how many ramp stops are loaded (0..=8).
    pub pass_info: [f32; 4],
    /// xy: half the viewport size in logical pixels;
    /// z: minimum half-width of a threshold's antialiased edge, in coverage;
    /// w: unused.
    pub view_info: [f32; 4],
    /// x: filter kernel kind (0 copy, 1 blur, 2 convolve, 3 morph, 4 offset);
    /// y: blur linear taps each side (0..=31), convolve side (3/5/7), or morph
    ///    reach in steps (1..=64);
    /// z: blur combine (0 blur, 1 sharpen, 2 high-pass), or morph erode (1);
    /// w: sharpen amount.
    pub kernel_info: [f32; 4],
    /// xy: blur step, convolve logical-pixel step, or morph step, in uv;
    /// zw: offset sample delta in top-down uv (-dx / `logical_w`, -dy / `logical_h`).
    pub step: [f32; 4],
    /// Kernel payload (64 floats = 16 vec4s):
    /// - blur: [0] center weight, [1+2i] tap offset, [2+2i] tap weight;
    /// - convolve: row-major kernel weights (9, 25, or 49 floats).
    pub weights: [[f32; 4]; 16],
    /// Pointwise operations, 3 vec4s each (up to 8 ops).
    pub ops: [[f32; 4]; 24],
    /// Homography rows mapping NDC (`ndc_x`, `ndc_y`, 1) to camera-relative
    /// logical pixels (dx, dy, w) on the z = 0 ground plane.
    pub unproject: [[f32; 4]; 3],
    /// Ramp stop coverages (up to 8 stops packed across 2 vec4s).
    pub ramp_at: [[f32; 4]; 2],
    /// Ramp stop premultiplied RGBA colors (up to 8 stops).
    pub ramp_colors: [[f32; 4]; 8],
}

/// Creates the shader program that draws a pass over the whole of what it
/// draws into, from its input `image`, an optional shared target `other`
/// (for `combine`), and an optional pre-blur input `original` (for `sharpen`
/// and `high-pass`).
pub(crate) fn create_program(host: &Host<'_>) -> Result<Program> {
    let members = [
        BlockMember::new("pass_info", BlockMemberType::Vec4, offset_of!(ImageProcessUBO, pass_info) as u32),
        BlockMember::new("view_info", BlockMemberType::Vec4, offset_of!(ImageProcessUBO, view_info) as u32),
        BlockMember::new("kernel_info", BlockMemberType::Vec4, offset_of!(ImageProcessUBO, kernel_info) as u32),
        BlockMember::new("step", BlockMemberType::Vec4, offset_of!(ImageProcessUBO, step) as u32),
        BlockMember::new("weights", BlockMemberType::Vec4Array(16), offset_of!(ImageProcessUBO, weights) as u32),
        BlockMember::new("ops", BlockMemberType::Vec4Array(24), offset_of!(ImageProcessUBO, ops) as u32),
        BlockMember::new("unproject", BlockMemberType::Vec4Array(3), offset_of!(ImageProcessUBO, unproject) as u32),
        BlockMember::new("ramp_at", BlockMemberType::Vec4Array(2), offset_of!(ImageProcessUBO, ramp_at) as u32),
        BlockMember::new("ramp_colors", BlockMemberType::Vec4Array(8), offset_of!(ImageProcessUBO, ramp_colors) as u32),
    ];
    let buffers = [BufferDesc {
        name: "process",
        kind: BufferKind::Uniform,
        slot: 0,
        stages: ShaderStages::Fragment,
        variants: Variants::All,
        block: Some(BlockDesc {
            name: "ImageProcessUBO",
            byte_size: size_of::<ImageProcessUBO>() as u32,
            members: &members,
        }),
        storage_stride: 0,
    }];
    let attributes = [AttributeDesc::new("pos", AttributeFormat::Short2)];
    let textures = [
        TextureDesc {
            name: "image",
            read: TextureRead::Filtered,
            stages: ShaderStages::Fragment,
            variants: Variants::All,
        },
        TextureDesc {
            name: "other",
            read: TextureRead::Filtered,
            stages: ShaderStages::Fragment,
            variants: Variants::All,
        },
        TextureDesc {
            name: "original",
            read: TextureRead::Filtered,
            stages: ShaderStages::Fragment,
            variants: Variants::All,
        },
    ];
    host.create_program(&ProgramDesc {
        name: "ImageProcessShader",
        buffers: &buffers,
        paint_params: None,
        projection: ProjectionMode::None,
        attributes: &attributes,
        instance_attributes: &[],
        textures: &textures,
        properties: &[],
        wgsl: Some(wgsl::IMAGE_PROCESS),
        msl: Some(msl::IMAGE_PROCESS),
        glsl: Some(glsl::IMAGE_PROCESS),
        glsl_es: Some(glsl::IMAGE_PROCESS_ES),
    })
}
