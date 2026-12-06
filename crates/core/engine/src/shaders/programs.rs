//! The engine's programs.

use mln_gfx::shaders::program::{Program, ProgramBuffer, ProgramTexture, Projection, Stages};
use mln_gfx::shaders::source::Sources;

use super::ubo::{AtmospherePropsUBO, LayerCompositeUBO, SkyPropsUBO};
use super::{glsl, msl, wgsl};
use crate::draw::POS;

pub static CLIPPING_MASK: Program = Program {
    name: "ClippingMaskProgram",
    buffers: &[],
    paint_params: None,
    projection: Projection::Own,
    clip_layer_depth: false,
    attributes: &[POS],
    instance_attributes: &[],
    textures: &[],
    properties: &[],
    sources: Sources::NONE
        .wgsl(&wgsl::CLIPPING_MASK)
        .msl(&msl::CLIPPING_MASK)
        .glsl(&glsl::CLIPPING_MASK)
        .glsl_es(&glsl::CLIPPING_MASK_ES),
};

pub static GLOBE_DEPTH: Program = Program {
    name: "GlobeDepthShader",
    buffers: &[],
    paint_params: None,
    projection: Projection::PerDraw,
    clip_layer_depth: false,
    attributes: &[POS],
    instance_attributes: &[],
    textures: &[],
    properties: &[],
    sources: Sources::NONE
        .wgsl(&wgsl::GLOBE_DEPTH)
        .msl(&msl::GLOBE_DEPTH)
        .glsl(&glsl::GLOBE_DEPTH)
        .glsl_es(&glsl::GLOBE_DEPTH_ES),
};

pub static SKY: Program = Program {
    name: "SkyShader",
    buffers: &[ProgramBuffer::uniform::<SkyPropsUBO>("sky", 0, Stages::Both)],
    paint_params: None,
    projection: Projection::None,
    clip_layer_depth: false,
    attributes: &[POS],
    instance_attributes: &[],
    textures: &[],
    properties: &[],
    sources: Sources::NONE.wgsl(&wgsl::SKY).msl(&msl::SKY).glsl(&glsl::SKY).glsl_es(&glsl::SKY_ES),
};

pub static ATMOSPHERE: Program = Program {
    name: "AtmosphereShader",
    buffers: &[ProgramBuffer::uniform::<AtmospherePropsUBO>("atmosphere", 0, Stages::Both)],
    paint_params: None,
    projection: Projection::None,
    clip_layer_depth: false,
    attributes: &[POS],
    instance_attributes: &[],
    textures: &[],
    properties: &[],
    sources: Sources::NONE
        .wgsl(&wgsl::ATMOSPHERE)
        .msl(&msl::ATMOSPHERE)
        .glsl(&glsl::ATMOSPHERE)
        .glsl_es(&glsl::ATMOSPHERE_ES),
};

/// A layer drawn into a texture, composited onto the frame.
pub static LAYER_COMPOSITE: Program = Program {
    name: "LayerCompositeShader",
    buffers: &[ProgramBuffer::uniform::<LayerCompositeUBO>("props", 0, Stages::Fragment)],
    paint_params: None,
    projection: Projection::None,
    clip_layer_depth: false,
    attributes: &[POS],
    instance_attributes: &[],
    textures: &[
        ProgramTexture::texels("image", Stages::Fragment),
        ProgramTexture::texels("backdrop", Stages::Fragment),
    ],
    properties: &[],
    sources: Sources::NONE
        .wgsl(&wgsl::LAYER_COMPOSITE)
        .msl(&msl::LAYER_COMPOSITE)
        .glsl(&glsl::LAYER_COMPOSITE)
        .glsl_es(&glsl::LAYER_COMPOSITE_ES),
};
