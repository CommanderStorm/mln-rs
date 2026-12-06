//! Shader program and uniform block layouts for `org.maplibre.gltf`.

use core::mem::offset_of;

use bytemuck::{Pod, Zeroable};
use mln_plugin::{
    AttributeDesc, AttributeFormat, BlockDesc, BlockMember, BlockMemberType, BufferDesc, BufferKind, GlslEsSource,
    GlslSource, Host, MslSource, Program, ProgramDesc, ProjectionMode, Result, ShaderStages, TextureDesc, TextureRead,
    Variants, WgslSource,
};

use crate::{glsl, msl, wgsl};

/// Per-draw storage block (`drawableVector`, read by both vertex and fragment stages).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct GltfDrawableUbo {
    /// Linear RGBA base color factor from the glTF material.
    pub(crate) base_color_factor: [f32; 4],
    /// `xyz` = linear emissive factor, `w` = alpha test cutoff for `ALPHA_MODE_MASK`.
    pub(crate) emissive_and_cutoff: [f32; 4],
    /// `x` = `canonical_y / 2^z`, `y` = `1 / (8192 * 2^z)`,
    /// `z` = `(8192 * 2^z) / (2 * pi * EARTH_RADIUS_M)`, `w` = `pixels_to_tile_units`.
    pub(crate) tile_scale: [f32; 4],
    /// Binder zoom interpolation factors: `[heading_t, pitch_t, roll_t, scale_t]`.
    pub(crate) interp_a: [f32; 4],
    /// `[altitude_t, color_t, globe_extrude_scale, 0.0]`.
    pub(crate) interp_b: [f32; 4],
    /// `0` = OPAQUE, `1` = MASK, `2` = BLEND.
    pub(crate) alpha_mode: i32,
    /// Non-zero when `KHR_materials_unlit` is active on this primitive.
    pub(crate) unlit: i32,
    /// Non-zero when a base-color texture is bound.
    pub(crate) has_texture: i32,
    pub(crate) pad: i32,
}

/// Layer-wide uniform block (`props`, shared by every draw of the layer in a frame).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct GltfPropsUbo {
    /// Premultiplied sRGB tint from constant `model-color`.
    pub(crate) color: [f32; 4],
    /// `xyz` = directional light direction in `(East, South, Up)`, `w` = light intensity.
    pub(crate) light_dir: [f32; 4],
    /// `xyz` = directional light direction in globe unit-sphere frame, `w` = effective layer opacity.
    pub(crate) globe_light_dir: [f32; 4],
    /// `xyz` = linear light RGB color, `w` = unused.
    pub(crate) light_color: [f32; 4],
    pub(crate) heading: f32,
    pub(crate) pitch: f32,
    pub(crate) roll: f32,
    pub(crate) scale: f32,
    pub(crate) altitude: f32,
    /// `0` = `"meters"`, `1` = `"viewport"`.
    pub(crate) scale_mode: i32,
    pub(crate) pad1: f32,
    pub(crate) pad2: f32,
}

const _: () = {
    assert!(size_of::<GltfDrawableUbo>() == 96);
    assert!(size_of::<GltfPropsUbo>() == 96);
};

pub(crate) fn create_program(host: &Host<'_>) -> Result<Program> {
    let drawable_members = [
        BlockMember::new(
            "base_color_factor",
            BlockMemberType::Vec4,
            offset_of!(GltfDrawableUbo, base_color_factor) as u32,
        ),
        BlockMember::new(
            "emissive_and_cutoff",
            BlockMemberType::Vec4,
            offset_of!(GltfDrawableUbo, emissive_and_cutoff) as u32,
        ),
        BlockMember::new("tile_scale", BlockMemberType::Vec4, offset_of!(GltfDrawableUbo, tile_scale) as u32),
        BlockMember::new("interp_a", BlockMemberType::Vec4, offset_of!(GltfDrawableUbo, interp_a) as u32),
        BlockMember::new("interp_b", BlockMemberType::Vec4, offset_of!(GltfDrawableUbo, interp_b) as u32),
        BlockMember::new("alpha_mode", BlockMemberType::Int, offset_of!(GltfDrawableUbo, alpha_mode) as u32),
        BlockMember::new("unlit", BlockMemberType::Int, offset_of!(GltfDrawableUbo, unlit) as u32),
        BlockMember::new("has_texture", BlockMemberType::Int, offset_of!(GltfDrawableUbo, has_texture) as u32),
        BlockMember::new("pad", BlockMemberType::Int, offset_of!(GltfDrawableUbo, pad) as u32),
    ];

    let props_members = [
        BlockMember::new("color", BlockMemberType::Vec4, offset_of!(GltfPropsUbo, color) as u32),
        BlockMember::new("light_dir", BlockMemberType::Vec4, offset_of!(GltfPropsUbo, light_dir) as u32),
        BlockMember::new("globe_light_dir", BlockMemberType::Vec4, offset_of!(GltfPropsUbo, globe_light_dir) as u32),
        BlockMember::new("light_color", BlockMemberType::Vec4, offset_of!(GltfPropsUbo, light_color) as u32),
        BlockMember::new("heading", BlockMemberType::Float, offset_of!(GltfPropsUbo, heading) as u32),
        BlockMember::new("pitch", BlockMemberType::Float, offset_of!(GltfPropsUbo, pitch) as u32),
        BlockMember::new("roll", BlockMemberType::Float, offset_of!(GltfPropsUbo, roll) as u32),
        BlockMember::new("scale", BlockMemberType::Float, offset_of!(GltfPropsUbo, scale) as u32),
        BlockMember::new("altitude", BlockMemberType::Float, offset_of!(GltfPropsUbo, altitude) as u32),
        BlockMember::new("scale_mode", BlockMemberType::Int, offset_of!(GltfPropsUbo, scale_mode) as u32),
        BlockMember::new("pad1", BlockMemberType::Float, offset_of!(GltfPropsUbo, pad1) as u32),
        BlockMember::new("pad2", BlockMemberType::Float, offset_of!(GltfPropsUbo, pad2) as u32),
    ];

    let buffers = [
        BufferDesc {
            name: "drawableVector",
            kind: BufferKind::Storage,
            slot: 0,
            stages: ShaderStages::Both,
            variants: Variants::All,
            block: Some(BlockDesc {
                name: "GltfDrawableUBO",
                byte_size: size_of::<GltfDrawableUbo>() as u32,
                members: &drawable_members,
            }),
            storage_stride: size_of::<GltfDrawableUbo>() as u32,
        },
        BufferDesc {
            name: "props",
            kind: BufferKind::Uniform,
            slot: 1,
            stages: ShaderStages::Both,
            variants: Variants::All,
            block: Some(BlockDesc {
                name: "GltfPropsUBO",
                byte_size: size_of::<GltfPropsUbo>() as u32,
                members: &props_members,
            }),
            storage_stride: 0,
        },
    ];

    let attributes = [
        AttributeDesc::new("pos", AttributeFormat::Float3),
        AttributeDesc::new("normal", AttributeFormat::Float3),
        AttributeDesc::new("texcoord", AttributeFormat::Float2),
        AttributeDesc::new("vertex_color", AttributeFormat::UByte4Normalized),
    ];

    let instance_attributes = [
        AttributeDesc::new("anchor", AttributeFormat::Short2),
        AttributeDesc::new("heading", AttributeFormat::Float2),
        AttributeDesc::new("pitch", AttributeFormat::Float2),
        AttributeDesc::new("roll", AttributeFormat::Float2),
        AttributeDesc::new("scale", AttributeFormat::Float2),
        AttributeDesc::new("altitude", AttributeFormat::Float2),
        AttributeDesc::new("color", AttributeFormat::Float4),
        AttributeDesc::standing("ground_height", AttributeFormat::Float),
    ];

    let textures = [TextureDesc {
        name: "base_color",
        read: TextureRead::Filtered,
        stages: ShaderStages::Fragment,
        variants: Variants::All,
    }];

    let properties = ["heading", "pitch", "roll", "scale", "altitude", "color"];

    host.create_program(&ProgramDesc {
        name: "GltfShader",
        buffers: &buffers,
        paint_params: Some(ShaderStages::Vertex),
        projection: ProjectionMode::PerDraw,
        attributes: &attributes,
        instance_attributes: &instance_attributes,
        textures: &textures,
        properties: &properties,
        wgsl: Some(WgslSource { vertex: wgsl::VERTEX, fragment: wgsl::FRAGMENT, prelude: wgsl::PRELUDE }),
        msl: Some(MslSource {
            vertex_main_function: "vertexMain",
            fragment_main_function: "fragmentMain",
            source: msl::SOURCE,
            fast_math: true,
        }),
        glsl: Some(GlslSource { vertex: glsl::VERTEX, fragment: glsl::FRAGMENT }),
        glsl_es: Some(GlslEsSource {
            vertex: glsl::VERTEX,
            fragment: glsl::FRAGMENT,
            member_precisions: &[],
            attribute_precisions: &[],
            highp_samplers: &[],
        }),
    })
}

#[cfg(all(test, not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))))]
mod tests {
    use core::mem::offset_of;

    use mln_gfx::gfx_types::AttributeDataType;
    use mln_gfx::shaders::bindings::FIRST_UNIFORM_ID;
    use mln_gfx::shaders::block::{Block, Member, MemberType};
    use mln_gfx::shaders::program::{
        Attribute, BufferKind as GfxBufferKind, Program as GfxProgram, ProgramBuffer, ProgramTexture, Projection,
        Property, Stage, Stages, TextureRead as GfxTextureRead, Variants as GfxVariants,
    };
    use mln_gfx::shaders::source::{GlslSource as GfxGlslSource, Sources};

    use super::{GltfDrawableUbo, GltfPropsUbo};
    use crate::glsl;

    #[test]
    fn glsl_validates_in_all_projection_and_property_variants() {
        static DRAWABLE_BLOCK: Block = Block {
            name: "GltfDrawableUBO",
            size: size_of::<GltfDrawableUbo>(),
            members: &[
                Member {
                    name: "base_color_factor",
                    ty: MemberType::Vec4,
                    offset: offset_of!(GltfDrawableUbo, base_color_factor),
                },
                Member {
                    name: "emissive_and_cutoff",
                    ty: MemberType::Vec4,
                    offset: offset_of!(GltfDrawableUbo, emissive_and_cutoff),
                },
                Member { name: "tile_scale", ty: MemberType::Vec4, offset: offset_of!(GltfDrawableUbo, tile_scale) },
                Member { name: "interp_a", ty: MemberType::Vec4, offset: offset_of!(GltfDrawableUbo, interp_a) },
                Member { name: "interp_b", ty: MemberType::Vec4, offset: offset_of!(GltfDrawableUbo, interp_b) },
                Member { name: "alpha_mode", ty: MemberType::Int, offset: offset_of!(GltfDrawableUbo, alpha_mode) },
                Member { name: "unlit", ty: MemberType::Int, offset: offset_of!(GltfDrawableUbo, unlit) },
                Member { name: "has_texture", ty: MemberType::Int, offset: offset_of!(GltfDrawableUbo, has_texture) },
                Member { name: "pad", ty: MemberType::Int, offset: offset_of!(GltfDrawableUbo, pad) },
            ],
        };
        static PROPS_BLOCK: Block = Block {
            name: "GltfPropsUBO",
            size: size_of::<GltfPropsUbo>(),
            members: &[
                Member { name: "color", ty: MemberType::Vec4, offset: offset_of!(GltfPropsUbo, color) },
                Member { name: "light_dir", ty: MemberType::Vec4, offset: offset_of!(GltfPropsUbo, light_dir) },
                Member {
                    name: "globe_light_dir",
                    ty: MemberType::Vec4,
                    offset: offset_of!(GltfPropsUbo, globe_light_dir),
                },
                Member { name: "light_color", ty: MemberType::Vec4, offset: offset_of!(GltfPropsUbo, light_color) },
                Member { name: "heading", ty: MemberType::Float, offset: offset_of!(GltfPropsUbo, heading) },
                Member { name: "pitch", ty: MemberType::Float, offset: offset_of!(GltfPropsUbo, pitch) },
                Member { name: "roll", ty: MemberType::Float, offset: offset_of!(GltfPropsUbo, roll) },
                Member { name: "scale", ty: MemberType::Float, offset: offset_of!(GltfPropsUbo, scale) },
                Member { name: "altitude", ty: MemberType::Float, offset: offset_of!(GltfPropsUbo, altitude) },
                Member { name: "scale_mode", ty: MemberType::Int, offset: offset_of!(GltfPropsUbo, scale_mode) },
                Member { name: "pad1", ty: MemberType::Float, offset: offset_of!(GltfPropsUbo, pad1) },
                Member { name: "pad2", ty: MemberType::Float, offset: offset_of!(GltfPropsUbo, pad2) },
            ],
        };
        static GLSL_SRC: GfxGlslSource = GfxGlslSource { vertex: glsl::VERTEX, fragment: glsl::FRAGMENT };
        static PROGRAM: GfxProgram = GfxProgram {
            name: "GltfShader",
            buffers: &[
                ProgramBuffer {
                    id: Stages::Both.id(),
                    name: "drawableVector",
                    kind: GfxBufferKind::Storage { block: &DRAWABLE_BLOCK, stride: size_of::<GltfDrawableUbo>() },
                    stages: Stages::Both,
                    variants: GfxVariants::All,
                },
                ProgramBuffer {
                    id: FIRST_UNIFORM_ID + 1,
                    name: "props",
                    kind: GfxBufferKind::Uniform(&PROPS_BLOCK),
                    stages: Stages::Both,
                    variants: GfxVariants::All,
                },
            ],
            paint_params: Some(Stages::Vertex),
            projection: Projection::PerDraw,
            clip_layer_depth: false,
            attributes: &[
                Attribute::new("pos", AttributeDataType::Float3),
                Attribute::new("normal", AttributeDataType::Float3),
                Attribute::new("texcoord", AttributeDataType::Float2),
                Attribute::new("vertex_color", AttributeDataType::UByte4Normalized),
            ],
            instance_attributes: &[
                Attribute::new("anchor", AttributeDataType::Short2),
                Attribute::new("heading", AttributeDataType::Float2),
                Attribute::new("pitch", AttributeDataType::Float2),
                Attribute::new("roll", AttributeDataType::Float2),
                Attribute::new("scale", AttributeDataType::Float2),
                Attribute::new("altitude", AttributeDataType::Float2),
                Attribute::new("color", AttributeDataType::Float4),
                Attribute::new("ground_height", AttributeDataType::Float).only_in(GfxVariants::Standing),
            ],
            textures: &[ProgramTexture {
                name: "base_color",
                read: GfxTextureRead::Filtered,
                stages: Stages::Fragment,
                variants: GfxVariants::All,
            }],
            properties: &[
                Property { name: "heading" },
                Property { name: "pitch" },
                Property { name: "roll" },
                Property { name: "scale" },
                Property { name: "altitude" },
                Property { name: "color" },
            ],
            sources: Sources::NONE.glsl(&GLSL_SRC),
        };

        let uniform_all = "#define HAS_UNIFORM_u_heading\n#define HAS_UNIFORM_u_pitch\n#define HAS_UNIFORM_u_roll\n#define HAS_UNIFORM_u_scale\n#define HAS_UNIFORM_u_altitude\n#define HAS_UNIFORM_u_color\n";
        let projection_defines =
            ["", "#define PROJECTION_GLOBE\n", "#define TERRAIN\n", "#define PROJECTION_GLOBE\n#define TERRAIN\n"];

        for proj_def in projection_defines {
            for prop_def in ["", uniform_all] {
                let defines = format!("{proj_def}{prop_def}");
                for stage in [Stage::Vertex, Stage::Fragment] {
                    let composed = mln_glsl::compose(&GLSL_SRC, &PROGRAM, stage, &defines)
                        .unwrap_or_else(|e| panic!("compose failed ({stage:?}, {defines}): {e}"));
                    mln_glsl::Module::parse(stage, &composed)
                        .unwrap_or_else(|e| panic!("naga GLSL parse failed ({stage:?}, {defines}):\n{e}"));
                }
            }
        }
    }
}
