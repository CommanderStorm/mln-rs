//! The passes' program and the uniform block it reads.

use core::mem::offset_of;

use bytemuck::{Pod, Zeroable};
use mln_plugin::{
    AttributeDesc, AttributeFormat, BlockDesc, BlockMember, BlockMemberType, BufferDesc, BufferKind, Host, Program,
    ProgramDesc, ProjectionMode, Result, ShaderStages, TextureDesc, TextureRead, Variants,
};

use crate::{glsl, msl, wgsl};

/// A pass's block: how it samples its input, and the operations it then
/// applies, in order.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub(crate) struct ImageProcessUBO {
    /// xy: a texel of what the pass draws, in uv; z: how many operations
    /// it applies.
    pub texel: [f32; 4],
    /// xy: a texel of the input along the blur's axis, in uv; z: the
    /// blur's taps each side, none for a copy; w: the weight of the
    /// texel at the center.
    pub blur: [f32; 4],
    /// The blur's taps, each its offset in texels and its weight, two
    /// to a vector.
    pub taps: [[f32; 4]; 16],
    /// The operations, two vectors each: the kind (1 threshold, 2 color,
    /// 3 opacity, 4 combine) and its parameter (a threshold's cutoff,
    /// from 0 to 1, an opacity, or the combine's mode), then a color's
    /// premultiplied value.
    pub ops: [[f32; 4]; 16],
}

/// Creates the shader program that draws a pass over the whole of what it
/// draws into, from its input `image` and, for a combine, the shared target
/// `other`, sampled at the fragment's place in what it draws.
pub(crate) fn create_program(host: &Host<'_>) -> Result<Program> {
    let members = [
        BlockMember::new("texel", BlockMemberType::Vec4, offset_of!(ImageProcessUBO, texel) as u32),
        BlockMember::new("blur", BlockMemberType::Vec4, offset_of!(ImageProcessUBO, blur) as u32),
        BlockMember::new("taps", BlockMemberType::Vec4Array(16), offset_of!(ImageProcessUBO, taps) as u32),
        BlockMember::new("ops", BlockMemberType::Vec4Array(16), offset_of!(ImageProcessUBO, ops) as u32),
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
