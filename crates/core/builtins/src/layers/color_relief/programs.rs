//! The color reliefs' program.

use mln_engine::draw::POS;
use mln_gfx::shaders::program::{Program, ProgramBuffer, ProgramTexture, Projection, Stages};
use mln_gfx::shaders::source::Sources;

use super::ubo::{ColorReliefDrawableUBO, ColorReliefEvaluatedPropsUBO, ColorReliefTilePropsUBO};
use super::{glsl, msl, wgsl};
use crate::shaders::{IMAGE, TEXTURE_POS};

pub static COLOR_RELIEF: Program = Program {
    name: "ColorReliefShader",
    buffers: &[
        ProgramBuffer::storage::<ColorReliefDrawableUBO>("drawableVector", Stages::Vertex),
        ProgramBuffer::storage::<ColorReliefTilePropsUBO>("tilePropsVector", Stages::Both),
        ProgramBuffer::uniform::<ColorReliefEvaluatedPropsUBO>("props", 1, Stages::Fragment),
    ],
    paint_params: None,
    projection: Projection::PerDraw,
    clip_layer_depth: true,
    attributes: &[POS, TEXTURE_POS],
    instance_attributes: &[],
    textures: &[
        IMAGE,
        ProgramTexture::unfilterable("elevation_stops", Stages::Fragment),
        ProgramTexture::new("color_stops", Stages::Fragment),
    ],
    properties: &[],
    sources: Sources::NONE
        .wgsl(&wgsl::COLOR_RELIEF)
        .msl(&msl::COLOR_RELIEF)
        .glsl(&glsl::COLOR_RELIEF)
        .glsl_es(&glsl::COLOR_RELIEF_ES),
};
