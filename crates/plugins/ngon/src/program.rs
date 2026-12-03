//! The shader program and uniform block layouts for `org.maplibre.ngon`.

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
pub(crate) struct NgonDrawableUbo {
    pub(crate) matrix: [f32; 16],
    pub(crate) extrude_scale: [f32; 2],
    pub(crate) radius_t: f32,
    pub(crate) corners_t: f32,
    pub(crate) rotate_t: f32,
    pub(crate) color_t: f32,
    pub(crate) blur_t: f32,
    pub(crate) opacity_t: f32,
    pub(crate) stroke_width_t: f32,
    pub(crate) stroke_color_t: f32,
    pub(crate) stroke_opacity_t: f32,
    pub(crate) globe_extrude_scale: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct NgonEvaluatedPropsUbo {
    pub(crate) color: [f32; 4],
    pub(crate) stroke_color: [f32; 4],
    pub(crate) radius: f32,
    pub(crate) corners: f32,
    pub(crate) rotate: f32,
    pub(crate) blur: f32,
    pub(crate) opacity: f32,
    pub(crate) stroke_width: f32,
    pub(crate) stroke_opacity: f32,
    pub(crate) scale_with_map: i32,
    pub(crate) pitch_with_map: i32,
    pub(crate) pad1: f32,
    pub(crate) pad2: f32,
    pub(crate) pad3: f32,
}

pub(crate) fn create_program(host: &Host<'_>) -> Result<Program> {
    let drawable_members = [
        BlockMember::new("matrix", BlockMemberType::Mat4, offset_of!(NgonDrawableUbo, matrix) as u32),
        BlockMember::new("extrude_scale", BlockMemberType::Vec2, offset_of!(NgonDrawableUbo, extrude_scale) as u32),
        BlockMember::new("radius_t", BlockMemberType::Float, offset_of!(NgonDrawableUbo, radius_t) as u32),
        BlockMember::new("corners_t", BlockMemberType::Float, offset_of!(NgonDrawableUbo, corners_t) as u32),
        BlockMember::new("rotate_t", BlockMemberType::Float, offset_of!(NgonDrawableUbo, rotate_t) as u32),
        BlockMember::new("color_t", BlockMemberType::Float, offset_of!(NgonDrawableUbo, color_t) as u32),
        BlockMember::new("blur_t", BlockMemberType::Float, offset_of!(NgonDrawableUbo, blur_t) as u32),
        BlockMember::new("opacity_t", BlockMemberType::Float, offset_of!(NgonDrawableUbo, opacity_t) as u32),
        BlockMember::new("stroke_width_t", BlockMemberType::Float, offset_of!(NgonDrawableUbo, stroke_width_t) as u32),
        BlockMember::new("stroke_color_t", BlockMemberType::Float, offset_of!(NgonDrawableUbo, stroke_color_t) as u32),
        BlockMember::new(
            "stroke_opacity_t",
            BlockMemberType::Float,
            offset_of!(NgonDrawableUbo, stroke_opacity_t) as u32,
        ),
        BlockMember::new(
            "globe_extrude_scale",
            BlockMemberType::Float,
            offset_of!(NgonDrawableUbo, globe_extrude_scale) as u32,
        ),
    ];
    let props_members = [
        BlockMember::new("color", BlockMemberType::Vec4, offset_of!(NgonEvaluatedPropsUbo, color) as u32),
        BlockMember::new("stroke_color", BlockMemberType::Vec4, offset_of!(NgonEvaluatedPropsUbo, stroke_color) as u32),
        BlockMember::new("radius", BlockMemberType::Float, offset_of!(NgonEvaluatedPropsUbo, radius) as u32),
        BlockMember::new("corners", BlockMemberType::Float, offset_of!(NgonEvaluatedPropsUbo, corners) as u32),
        BlockMember::new("rotate", BlockMemberType::Float, offset_of!(NgonEvaluatedPropsUbo, rotate) as u32),
        BlockMember::new("blur", BlockMemberType::Float, offset_of!(NgonEvaluatedPropsUbo, blur) as u32),
        BlockMember::new("opacity", BlockMemberType::Float, offset_of!(NgonEvaluatedPropsUbo, opacity) as u32),
        BlockMember::new(
            "stroke_width",
            BlockMemberType::Float,
            offset_of!(NgonEvaluatedPropsUbo, stroke_width) as u32,
        ),
        BlockMember::new(
            "stroke_opacity",
            BlockMemberType::Float,
            offset_of!(NgonEvaluatedPropsUbo, stroke_opacity) as u32,
        ),
        BlockMember::new(
            "scale_with_map",
            BlockMemberType::Int,
            offset_of!(NgonEvaluatedPropsUbo, scale_with_map) as u32,
        ),
        BlockMember::new(
            "pitch_with_map",
            BlockMemberType::Int,
            offset_of!(NgonEvaluatedPropsUbo, pitch_with_map) as u32,
        ),
        BlockMember::new("pad1", BlockMemberType::Float, offset_of!(NgonEvaluatedPropsUbo, pad1) as u32),
        BlockMember::new("pad2", BlockMemberType::Float, offset_of!(NgonEvaluatedPropsUbo, pad2) as u32),
        BlockMember::new("pad3", BlockMemberType::Float, offset_of!(NgonEvaluatedPropsUbo, pad3) as u32),
    ];

    let buffers = [
        BufferDesc {
            name: "drawableVector",
            kind: BufferKind::Storage,
            slot: 0,
            stages: ShaderStages::Vertex,
            variants: Variants::All,
            block: Some(BlockDesc {
                name: "NgonDrawableUBO",
                byte_size: size_of::<NgonDrawableUbo>() as u32,
                members: &drawable_members,
            }),
            storage_stride: size_of::<NgonDrawableUbo>() as u32,
        },
        BufferDesc {
            name: "props",
            kind: BufferKind::Uniform,
            slot: 0,
            stages: ShaderStages::Both,
            variants: Variants::All,
            block: Some(BlockDesc {
                name: "NgonEvaluatedPropsUBO",
                byte_size: size_of::<NgonEvaluatedPropsUbo>() as u32,
                members: &props_members,
            }),
            storage_stride: 0,
        },
    ];
    let attributes = [
        AttributeDesc::new("pos", AttributeFormat::Short2),
        AttributeDesc::new("radius", AttributeFormat::Float2),
        AttributeDesc::new("corners", AttributeFormat::Float2),
        AttributeDesc::new("rotate", AttributeFormat::Float2),
        AttributeDesc::new("color", AttributeFormat::Float4),
        AttributeDesc::new("blur", AttributeFormat::Float2),
        AttributeDesc::new("opacity", AttributeFormat::Float2),
        AttributeDesc::new("stroke_width", AttributeFormat::Float2),
        AttributeDesc::new("stroke_color", AttributeFormat::Float4),
        AttributeDesc::new("stroke_opacity", AttributeFormat::Float2),
        AttributeDesc::standing("ground_height", AttributeFormat::Float),
    ];
    let textures = [
        TextureDesc::UNUSED,
        TextureDesc {
            name: "ground_depth",
            read: TextureRead::Texels,
            stages: ShaderStages::Vertex,
            variants: Variants::Standing,
        },
    ];
    let properties =
        ["radius", "corners", "rotate", "color", "blur", "opacity", "stroke_width", "stroke_color", "stroke_opacity"];

    let wgsl_vert = format!("{GROUND_VISIBILITY_WGSL}{}", wgsl::VERTEX);
    let msl_src = format!("{GROUND_VISIBILITY_MSL}{}", msl::SOURCE);
    let glsl_vert = format!("{GROUND_VISIBILITY_GLSL}{}", glsl::VERTEX);
    let highp_samplers = ["ground_depth"];

    host.create_program(&ProgramDesc {
        name: "NgonShader",
        buffers: &buffers,
        paint_params: Some(ShaderStages::Vertex),
        projection: ProjectionMode::PerDraw,
        attributes: &attributes,
        instance_attributes: &[],
        textures: &textures,
        properties: &properties,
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
