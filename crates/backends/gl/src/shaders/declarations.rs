// A program's GL ES declarations, written from the program: the std140
// uniform blocks of the engine's and the program's buffers that each stage
// reads, its textures' samplers and its attributes, in the variants that
// read each, at the precisions of `precision`, which the program's GL ES
// declarations (`GlslEsDeclarations`) give.
//
// - Each uniform block has an instance of the buffer's name, so shared GLSL
//   reads `<buffer>.<member>` across OpenGL and Vulkan without member-name
//   collisions. A program reads the engine's projection through
//   `MLN_PROJECTION`, which only a program with a projection defines.
// - A storage buffer's block is a window of its elements ([`ElementArray`]):
//   an array of structs of the block's members, which the buffer's name, a
//   macro, indexes at the draw's element. A draw binds the window that holds
//   its element and sets `mln_global_index`, the draw's global index, and
//   `mln_<buffer>_offset`, the element of the window at global index 0.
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
use mln_gfx::shaders::program::{
    Attribute, BufferKind, PAINT_PARAMS, PROJECTION, Program, ProgramBuffer, Projection, Stages, write_conditional,
};
use mln_gfx::shaders::source::GlslEsDeclarations;

use super::precision;
use super::shader_source::ElementArray;
use crate::enums::attribute_format;

/// The uniform that holds a draw's global index, in a stage that reads
/// elements of a storage buffer.
pub(crate) const GLOBAL_INDEX: &str = "mln_global_index";

/// The uniform that holds the element of the storage buffer `buffer` that
/// the window a draw binds holds at global index 0.
pub(crate) fn element_offset(buffer: &str) -> String {
    format!("mln_{buffer}_offset")
}

/// The engine's declarations that `stage`'s prelude reads: in a stage that
/// reads elements of storage buffers, the draw's global index, and in the
/// vertex stage of a program with a projection, its block and
/// `MLN_PROJECTION`. GL binds windows of storage buffers at multiples of
/// `alignment` bytes.
pub(crate) fn engine(program: &Program, stage: Stage, alignment: usize, packed: bool) -> Result<String, String> {
    let mut out = String::new();
    if reads_windowed_elements(program, stage, alignment, packed)? {
        let _ = writeln!(out, "uniform highp int {GLOBAL_INDEX};");
    }
    if stage == Stage::Vertex {
        let block = ProjectionUBO::BLOCK;
        let declarations = &GlslEsDeclarations::DEFAULT;
        match program.projection {
            Projection::None => {}
            Projection::Own => {
                let _ = writeln!(out, "layout(std140) uniform {} {{", block.name);
                for member in block.members {
                    declare_member(&mut out, declarations, block, member);
                }
                out.push_str("} projection;\n#define MLN_PROJECTION projection\n");
            }
            Projection::PerDraw => {
                let elements = ElementArray::for_context(block.size, alignment, packed)?;
                if elements.is_window() {
                    declare_elements(&mut out, declarations, block, PROJECTION.name, elements);
                    let _ = writeln!(out, "#define MLN_PROJECTION {}", PROJECTION.name);
                } else {
                    let _ = writeln!(out, "layout(std140) uniform {} {{", block.name);
                    for member in block.members {
                        declare_member(&mut out, declarations, block, member);
                    }
                    out.push_str("} projection;\n#define MLN_PROJECTION projection\n");
                }
            }
        }
    }
    Ok(out)
}

/// Whether `stage` of `program` indexes any storage buffer through a packed
/// window (requiring `mln_global_index`).
fn reads_windowed_elements(program: &Program, stage: Stage, alignment: usize, packed: bool) -> Result<bool, String> {
    if !packed {
        return Ok(false);
    }
    if stage == Stage::Vertex
        && program.projection == Projection::PerDraw
        && ElementArray::for_context(ProjectionUBO::BLOCK.size, alignment, true)?.is_window()
    {
        return Ok(true);
    }
    for (buffer, stages) in blocks(program) {
        if stage.reads(stages)
            && let BufferKind::Storage { stride, .. } = buffer.kind
            && ElementArray::for_context(stride, alignment, true)?.is_window()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The declarations of what `stage` of `program` reads: its attributes, its
/// blocks, with the paint parameters', and its textures' samplers, as the
/// program's GL ES `declarations` qualify them. GL binds windows of storage
/// buffers at multiples of `alignment` bytes. Fails for a vertex buffer,
/// which GL ES binds as attributes, and a storage buffer whose elements no
/// window holds.
pub(crate) fn program(
    program: &Program,
    declarations: &GlslEsDeclarations,
    stage: Stage,
    alignment: usize,
    packed: bool,
) -> Result<String, String> {
    let mut out = String::new();
    if stage == Stage::Vertex {
        for (location, _, attribute) in program.locations() {
            let ty = input_type(program, attribute);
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
        let elements = match buffer.kind {
            BufferKind::Storage { stride, .. } => {
                let array = ElementArray::for_context(stride, alignment, packed)?;
                array.is_window().then_some(array)
            }
            _ => None,
        };
        write_conditional(&mut out, program.variant_condition(buffer.variants).as_deref(), |out| {
            if let Some(elements) = elements {
                declare_elements(out, declarations, block, buffer.name, elements);
            } else {
                let _ = writeln!(out, "layout(std140) uniform {} {{", block.name);
                for member in block.members {
                    declare_member(out, declarations, block, member);
                }
                let _ = writeln!(out, "}} {};", buffer.name);
            }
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

/// Writes the declarations of the storage buffer `name` of elements of
/// `block`, a window of `elements` of them: the struct of an element, padded
/// to the elements' stride, the block of the window, the uniform of the
/// window's offset, and `name`, which reads the draw's element.
fn declare_elements(
    out: &mut String,
    declarations: &GlslEsDeclarations,
    block: &Block,
    name: &str,
    elements: ElementArray,
) {
    let _ = writeln!(out, "struct {}Element {{", block.name);
    for member in block.members {
        declare_member(out, declarations, block, member);
    }
    // `ElementArray::new` makes the stride a multiple of 16 past the block.
    let padding = elements.stride.saturating_sub(block.size) / 16;
    if padding > 0 {
        let _ = writeln!(out, "    highp vec4 mln_padding[{padding}];");
    }
    let offset = element_offset(name);
    let _ = writeln!(out, "}};");
    let _ = writeln!(out, "layout(std140) uniform {} {{", block.name);
    let _ = writeln!(out, "    {}Element elements[{}];", block.name, elements.len);
    let _ = writeln!(out, "}} {name}_window;");
    let _ = writeln!(out, "uniform highp int {offset};");
    let _ = writeln!(out, "#define {name} {name}_window.elements[{GLOBAL_INDEX} + {offset}]");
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
fn input_type(program: &Program, attribute: &Attribute) -> &'static str {
    let format = attribute_format(attribute.format);
    match format.components {
        1 if program.is_property(attribute) => "vec2",
        1 => "float",
        2 => "vec2",
        3 => "vec3",
        _ => "vec4",
    }
}
