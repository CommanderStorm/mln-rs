// A program's GL ES declarations, written from the program: the std140
// uniform blocks of the engine's and the program's buffers that each stage
// reads, its textures' samplers and its attributes, in the variants that
// read each, at the precisions of `precision`, which the program's GL ES
// declarations (`GlslEsDeclarations`) give.
//
// - Each uniform block has an instance of the buffer's name (and the engine's
//   projection, which every vertex stage declares for its prelude, is
//   `projection`), so shared GLSL reads `<buffer>.<member>` across OpenGL and
//   Vulkan without member-name collisions.
// - A storage buffer's block is the element of it that a draw binds.
// - The blocks that both stages read come first, in both stages: SwiftShader
//   misreads a fragment stage whose blocks shared with the vertex stage
//   don't come first, in the vertex stage's order
//   (maplibre/maplibre-native#4625).
// - A texture is the sampler `u_<name>`, which samples the texture unit of
//   its slot.
// - An attribute is `a_<name>`, at its location, of floats, which GL
//   converts its format to. A property's attribute is in the variants that
//   read the property per vertex, as the pair of values that its
//   zoom-dependent values are: a `vec2` of a property of one value.

use std::fmt::Write as _;

use mln_gfx::shaders::block::{Block, Member, MemberType, UniformBlock};
use mln_gfx::shaders::layer_ubo::ProjectionUBO;
pub(crate) use mln_gfx::shaders::program::Stage;
use mln_gfx::shaders::program::{Attribute, PAINT_PARAMS, Program, ProgramBuffer, Stages, write_conditional};
use mln_gfx::shaders::source::GlslEsDeclarations;

use super::precision;
use crate::enums::attribute_format;

/// The engine's declarations that `stage`'s prelude reads: the projection
/// block, in a vertex stage.
pub(crate) fn engine(stage: Stage) -> String {
    let mut out = String::new();
    if stage == Stage::Vertex {
        let block = ProjectionUBO::BLOCK;
        let _ = writeln!(out, "layout(std140) uniform {} {{", block.name);
        for member in block.members {
            declare_member(&mut out, &GlslEsDeclarations::DEFAULT, block, member);
        }
        out.push_str("} projection;\n");
    }
    out
}

/// The declarations of what `stage` of `program` reads: its attributes, its
/// blocks, with the paint parameters', and its textures' samplers, as the
/// program's GL ES `declarations` qualify them. Fails for an attribute of a
/// format that GL can't bind and for a vertex buffer, which GL ES binds as
/// attributes.
pub(crate) fn program(program: &Program, declarations: &GlslEsDeclarations, stage: Stage) -> Result<String, String> {
    let mut out = String::new();
    if stage == Stage::Vertex {
        for (location, _, attribute) in program.locations() {
            let ty = input_type(program, attribute)?;
            let precision = precision::attribute(declarations, attribute).qualifier();
            write_conditional(&mut out, program.attribute_condition(attribute).as_deref(), |out| {
                let _ = writeln!(out, "layout(location = {location}) in {precision} {ty} a_{};", attribute.name);
            });
        }
    }
    let shared = blocks(program).filter(|&(_, stages)| stages == Stages::Both);
    let own = blocks(program).filter(|&(_, stages)| stages != Stages::Both && stage.reads(stages));
    for (buffer, _) in shared.chain(own) {
        let block = block(buffer)?;
        write_conditional(&mut out, program.variant_condition(buffer.variants).as_deref(), |out| {
            let _ = writeln!(out, "layout(std140) uniform {} {{", block.name);
            for member in block.members {
                declare_member(out, declarations, block, member);
            }
            let _ = writeln!(out, "}} {};", buffer.name);
        });
    }
    for texture in program.textures {
        if texture.is_unused() || !stage.reads(texture.stages) {
            continue;
        }
        let precision = precision::sampler(declarations, texture)
            .map_or(String::new(), |precision| format!("{} ", precision.qualifier()));
        write_conditional(&mut out, program.variant_condition(texture.variants).as_deref(), |out| {
            let _ = writeln!(out, "uniform {precision}sampler2D u_{};", texture.name);
        });
    }
    Ok(out)
}

/// The buffers whose blocks `program`'s stages declare, but the
/// projection's, with the stages that read each: the paint parameters, if
/// the program reads them, and the program's own.
pub(crate) fn blocks(program: &Program) -> impl Iterator<Item = (&ProgramBuffer, Stages)> {
    let paint_params = program.paint_params.map(|stages| (&PAINT_PARAMS, stages));
    paint_params.into_iter().chain(program.buffers.iter().map(|buffer| (buffer, buffer.stages)))
}

/// The block of `buffer`. Fails for a vertex buffer, which GL ES binds as
/// attributes.
fn block(buffer: &ProgramBuffer) -> Result<&'static Block, String> {
    buffer.block().ok_or_else(|| format!("GL ES binds vertex buffer {} as attributes", buffer.name))
}

/// Writes the declaration of `member` of `block`, of a program of
/// `declarations`.
fn declare_member(out: &mut String, declarations: &GlslEsDeclarations, block: &Block, member: &Member) {
    let precision = precision::member(declarations, block, member).qualifier();
    let name = member.name;
    let _ = match member.ty {
        MemberType::Float => writeln!(out, "    {precision} float {name};"),
        MemberType::Int => writeln!(out, "    {precision} int {name};"),
        MemberType::Uint => writeln!(out, "    {precision} uint {name};"),
        MemberType::Vec2 => writeln!(out, "    {precision} vec2 {name};"),
        MemberType::Vec3 => writeln!(out, "    {precision} vec3 {name};"),
        MemberType::Vec4 => writeln!(out, "    {precision} vec4 {name};"),
        MemberType::Mat4 => writeln!(out, "    {precision} mat4 {name};"),
        MemberType::Vec4Array(count) => writeln!(out, "    {precision} vec4 {name}[{count}];"),
    };
}

/// The GLSL type that reads `program`'s `attribute`: floats, as many as its
/// format has, or two of a property of one.
fn input_type(program: &Program, attribute: &Attribute) -> Result<&'static str, String> {
    let format = attribute_format(attribute.format)
        .ok_or_else(|| format!("GL binds no attribute of {:?}, as {} is", attribute.format, attribute.name))?;
    Ok(match format.components {
        1 if program.is_property(attribute) => "vec2",
        1 => "float",
        2 => "vec2",
        3 => "vec3",
        _ => "vec4",
    })
}
