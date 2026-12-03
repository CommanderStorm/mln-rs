//! The shader program and draw block layout for `org.maplibre.location-puck`.

use core::mem::offset_of;

use bytemuck::{Pod, Zeroable};
use mln_plugin::shaders::{GROUND_VISIBILITY_GLSL, GROUND_VISIBILITY_MSL, GROUND_VISIBILITY_WGSL};
use mln_plugin::{
    AttributeDesc, AttributeFormat, BlockDesc, BlockMember, BlockMemberType, BufferDesc, BufferKind, GlslEsSource,
    GlslSource, Host, MslSource, Program, ProgramDesc, ProjectionMode, Result, ShaderStages, TextureDesc, TextureRead,
    Variants, WgslSource,
};

use crate::{glsl, msl, wgsl};

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct PartDraw {
    pub(crate) style: [f32; 4],
    pub(crate) fill: [f32; 4],
    pub(crate) border: [f32; 4],
    pub(crate) ground: [f32; 4],
    pub(crate) center: [f32; 2],
    pub(crate) axis_x: [f32; 2],
    pub(crate) axis_y: [f32; 2],
    pub(crate) pad1: f32,
    pub(crate) pad2: f32,
}

pub(crate) fn create_program(host: &Host<'_>) -> Result<Program> {
    let members = [
        BlockMember::new("style", BlockMemberType::Vec4, offset_of!(PartDraw, style) as u32),
        BlockMember::new("fill", BlockMemberType::Vec4, offset_of!(PartDraw, fill) as u32),
        BlockMember::new("border", BlockMemberType::Vec4, offset_of!(PartDraw, border) as u32),
        BlockMember::new("ground", BlockMemberType::Vec4, offset_of!(PartDraw, ground) as u32),
        BlockMember::new("center", BlockMemberType::Vec2, offset_of!(PartDraw, center) as u32),
        BlockMember::new("axis_x", BlockMemberType::Vec2, offset_of!(PartDraw, axis_x) as u32),
        BlockMember::new("axis_y", BlockMemberType::Vec2, offset_of!(PartDraw, axis_y) as u32),
        BlockMember::new("pad1", BlockMemberType::Float, offset_of!(PartDraw, pad1) as u32),
        BlockMember::new("pad2", BlockMemberType::Float, offset_of!(PartDraw, pad2) as u32),
    ];
    let buffers = [BufferDesc {
        name: "drawableVector",
        kind: BufferKind::Storage,
        slot: 0,
        stages: ShaderStages::Vertex,
        variants: Variants::All,
        block: Some(BlockDesc { name: "PartDraw", byte_size: size_of::<PartDraw>() as u32, members: &members }),
        storage_stride: size_of::<PartDraw>() as u32,
    }];
    let attributes = [AttributeDesc::new("pos", AttributeFormat::Short2)];
    let textures = [
        TextureDesc::UNUSED,
        TextureDesc {
            name: "ground_depth",
            read: TextureRead::Texels,
            stages: ShaderStages::Vertex,
            variants: Variants::Standing,
        },
    ];
    let wgsl_vert = format!("{GROUND_VISIBILITY_WGSL}{}", wgsl::VERTEX);
    let msl_src = format!("{GROUND_VISIBILITY_MSL}{}", msl::SOURCE);
    let glsl_vert = format!("{GROUND_VISIBILITY_GLSL}{}", glsl::VERTEX);
    let highp_samplers = ["ground_depth"];

    host.create_program(&ProgramDesc {
        name: "LocationPuckShader",
        buffers: &buffers,
        paint_params: Some(ShaderStages::Vertex),
        projection: ProjectionMode::PerDraw,
        attributes: &attributes,
        instance_attributes: &[],
        textures: &textures,
        properties: &[],
        wgsl: Some(WgslSource { vertex: &wgsl_vert, fragment: wgsl::FRAGMENT, prelude: wgsl::PRELUDE }),
        msl: Some(MslSource {
            vertex_main_function: "vertexMain",
            fragment_main_function: "fragmentMain",
            source: &msl_src,
            fast_math: true,
        }),
        glsl: Some(GlslSource { vertex: &glsl_vert, fragment: glsl::FRAGMENT }),
        glsl_es: Some(GlslEsSource {
            vertex: &glsl_vert,
            fragment: glsl::FRAGMENT,
            member_precisions: &[],
            attribute_precisions: &[],
            highp_samplers: &highp_samplers,
        }),
    })
}
