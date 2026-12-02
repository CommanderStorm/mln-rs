//! Shader program validation, creation, and lookup for plugin layers.

use std::sync::Arc;

use mln_gfx::gfx_types::AttributeDataType;
use mln_gfx::shaders::bindings::{
    FIRST_UNIFORM_ID, FIRST_VERTICES_ID, MAX_ATTRIBUTES, MAX_TEXTURES, UNIFORM_SLOTS, VERTICES_SLOTS,
};
use mln_gfx::shaders::block::{Block, Member, MemberType};
use mln_gfx::shaders::program::{
    Attribute, BufferKind, Program, ProgramBuffer, ProgramTexture, Projection, Property, Stages, TextureRead, Variants,
    VertexWord,
};
use mln_gfx::shaders::source::{
    GlslEsDeclarations, GlslEsSource, GlslSource, MslSource, Precision, Sources, WgslSource,
};
use mln_style::error::ErrorKind;
use mln_style::hash::{HashMap, HashSet};

use crate::abi::read_sized;
use crate::buffer;
use crate::error::Error;
use crate::generated::types::{
    MLN_PLUGIN_ATTRIBUTE_BYTE, MLN_PLUGIN_ATTRIBUTE_BYTE2, MLN_PLUGIN_ATTRIBUTE_BYTE3, MLN_PLUGIN_ATTRIBUTE_BYTE4,
    MLN_PLUGIN_ATTRIBUTE_FLOAT, MLN_PLUGIN_ATTRIBUTE_FLOAT2, MLN_PLUGIN_ATTRIBUTE_FLOAT3, MLN_PLUGIN_ATTRIBUTE_FLOAT4,
    MLN_PLUGIN_ATTRIBUTE_INT, MLN_PLUGIN_ATTRIBUTE_INT2, MLN_PLUGIN_ATTRIBUTE_INT3, MLN_PLUGIN_ATTRIBUTE_INT4,
    MLN_PLUGIN_ATTRIBUTE_SHORT, MLN_PLUGIN_ATTRIBUTE_SHORT2, MLN_PLUGIN_ATTRIBUTE_SHORT3, MLN_PLUGIN_ATTRIBUTE_SHORT4,
    MLN_PLUGIN_ATTRIBUTE_UBYTE, MLN_PLUGIN_ATTRIBUTE_UBYTE2, MLN_PLUGIN_ATTRIBUTE_UBYTE3, MLN_PLUGIN_ATTRIBUTE_UBYTE4,
    MLN_PLUGIN_ATTRIBUTE_UBYTE4_NORMALIZED, MLN_PLUGIN_ATTRIBUTE_UINT, MLN_PLUGIN_ATTRIBUTE_UINT2,
    MLN_PLUGIN_ATTRIBUTE_UINT3, MLN_PLUGIN_ATTRIBUTE_UINT4, MLN_PLUGIN_ATTRIBUTE_USHORT, MLN_PLUGIN_ATTRIBUTE_USHORT2,
    MLN_PLUGIN_ATTRIBUTE_USHORT3, MLN_PLUGIN_ATTRIBUTE_USHORT4, MLN_PLUGIN_BLOCK_MEMBER_FLOAT,
    MLN_PLUGIN_BLOCK_MEMBER_INT, MLN_PLUGIN_BLOCK_MEMBER_MAT4, MLN_PLUGIN_BLOCK_MEMBER_UINT,
    MLN_PLUGIN_BLOCK_MEMBER_VEC2, MLN_PLUGIN_BLOCK_MEMBER_VEC3, MLN_PLUGIN_BLOCK_MEMBER_VEC4,
    MLN_PLUGIN_BLOCK_MEMBER_VEC4_ARRAY, MLN_PLUGIN_BUFFER_KIND_DRAW_UNIFORM, MLN_PLUGIN_BUFFER_KIND_STORAGE,
    MLN_PLUGIN_BUFFER_KIND_UNIFORM, MLN_PLUGIN_BUFFER_KIND_VERTICES_FLOAT, MLN_PLUGIN_BUFFER_KIND_VERTICES_UINT,
    MLN_PLUGIN_GLSL_PRECISION_HIGH, MLN_PLUGIN_GLSL_PRECISION_LOW, MLN_PLUGIN_GLSL_PRECISION_MEDIUM,
    MLN_PLUGIN_PROJECTION_MODE_NONE, MLN_PLUGIN_PROJECTION_MODE_OWN, MLN_PLUGIN_PROJECTION_MODE_PER_DRAW,
    MLN_PLUGIN_SHADER_STAGES_BOTH, MLN_PLUGIN_SHADER_STAGES_FRAGMENT, MLN_PLUGIN_SHADER_STAGES_VERTEX,
    MLN_PLUGIN_TEXTURE_READ_FILTERED, MLN_PLUGIN_TEXTURE_READ_TEXELS, MLN_PLUGIN_TEXTURE_READ_UNFILTERED,
    MLN_PLUGIN_VARIANTS_ALL, MLN_PLUGIN_VARIANTS_DEFINED, MLN_PLUGIN_VARIANTS_PER_VERTEX, MLN_PLUGIN_VARIANTS_STANDING,
    mln_buffer_view, mln_diagnostic, mln_plugin_attribute_desc, mln_plugin_attribute_format, mln_plugin_block_desc,
    mln_plugin_block_member_type, mln_plugin_glsl_precision, mln_plugin_program, mln_plugin_program_desc,
    mln_plugin_projection_mode, mln_plugin_shader_stages, mln_plugin_texture_read, mln_plugin_variants_kind,
    mln_status,
};
use crate::handles::{self, HandleKind, HandleTable};
use crate::plugin_layer::status_call;

static PROGRAMS: HandleTable<&'static Program> = HandleTable::new(HandleKind::PluginProgram);

pub(crate) fn resolve(handle: mln_plugin_program) -> Result<&'static Program, Error> {
    PROGRAMS.get(handle).map(|p| *p)
}

pub(crate) fn release(handle: mln_plugin_program) -> Result<(), Error> {
    PROGRAMS.remove(handle)?;
    Ok(())
}

/// Resolves an attribute name against `program`'s declared vertex and instance
/// attributes, returning its `&'static str` name without allocating or leaking.
pub(crate) fn resolve_attribute_name(program: &'static Program, name: &str) -> Result<&'static str, Error> {
    for attr in program.attributes.iter().chain(program.instance_attributes.iter()) {
        if attr.name == name {
            return Ok(attr.name);
        }
    }
    Err(Error::invalid_argument(format!("program '{}' has no attribute named '{name}'", program.name)))
}

/// Resolves a shared layer uniform block (`BufferKind::Uniform`) by buffer name
/// on `program`.
pub(crate) fn resolve_uniform_block(program: &'static Program, buffer_name: &str) -> Result<&'static Block, Error> {
    for buffer in program.buffers {
        if buffer.name == buffer_name {
            return match buffer.kind {
                BufferKind::Uniform(block) => Ok(block),
                _ => Err(Error::invalid_argument(format!(
                    "buffer '{buffer_name}' on program '{}' is not a shared layer uniform block",
                    program.name
                ))),
            };
        }
    }
    Err(Error::invalid_argument(format!("program '{}' has no uniform buffer named '{buffer_name}'", program.name)))
}

pub(crate) fn to_attribute_format(format: mln_plugin_attribute_format) -> Result<AttributeDataType, Error> {
    match format {
        MLN_PLUGIN_ATTRIBUTE_BYTE => Ok(AttributeDataType::Byte),
        MLN_PLUGIN_ATTRIBUTE_BYTE2 => Ok(AttributeDataType::Byte2),
        MLN_PLUGIN_ATTRIBUTE_BYTE3 => Ok(AttributeDataType::Byte3),
        MLN_PLUGIN_ATTRIBUTE_BYTE4 => Ok(AttributeDataType::Byte4),
        MLN_PLUGIN_ATTRIBUTE_UBYTE => Ok(AttributeDataType::UByte),
        MLN_PLUGIN_ATTRIBUTE_UBYTE2 => Ok(AttributeDataType::UByte2),
        MLN_PLUGIN_ATTRIBUTE_UBYTE3 => Ok(AttributeDataType::UByte3),
        MLN_PLUGIN_ATTRIBUTE_UBYTE4 => Ok(AttributeDataType::UByte4),
        MLN_PLUGIN_ATTRIBUTE_SHORT => Ok(AttributeDataType::Short),
        MLN_PLUGIN_ATTRIBUTE_SHORT2 => Ok(AttributeDataType::Short2),
        MLN_PLUGIN_ATTRIBUTE_SHORT3 => Ok(AttributeDataType::Short3),
        MLN_PLUGIN_ATTRIBUTE_SHORT4 => Ok(AttributeDataType::Short4),
        MLN_PLUGIN_ATTRIBUTE_USHORT => Ok(AttributeDataType::UShort),
        MLN_PLUGIN_ATTRIBUTE_USHORT2 => Ok(AttributeDataType::UShort2),
        MLN_PLUGIN_ATTRIBUTE_USHORT3 => Ok(AttributeDataType::UShort3),
        MLN_PLUGIN_ATTRIBUTE_USHORT4 => Ok(AttributeDataType::UShort4),
        MLN_PLUGIN_ATTRIBUTE_INT => Ok(AttributeDataType::Int),
        MLN_PLUGIN_ATTRIBUTE_INT2 => Ok(AttributeDataType::Int2),
        MLN_PLUGIN_ATTRIBUTE_INT3 => Ok(AttributeDataType::Int3),
        MLN_PLUGIN_ATTRIBUTE_INT4 => Ok(AttributeDataType::Int4),
        MLN_PLUGIN_ATTRIBUTE_UINT => Ok(AttributeDataType::UInt),
        MLN_PLUGIN_ATTRIBUTE_UINT2 => Ok(AttributeDataType::UInt2),
        MLN_PLUGIN_ATTRIBUTE_UINT3 => Ok(AttributeDataType::UInt3),
        MLN_PLUGIN_ATTRIBUTE_UINT4 => Ok(AttributeDataType::UInt4),
        MLN_PLUGIN_ATTRIBUTE_FLOAT => Ok(AttributeDataType::Float),
        MLN_PLUGIN_ATTRIBUTE_FLOAT2 => Ok(AttributeDataType::Float2),
        MLN_PLUGIN_ATTRIBUTE_FLOAT3 => Ok(AttributeDataType::Float3),
        MLN_PLUGIN_ATTRIBUTE_FLOAT4 => Ok(AttributeDataType::Float4),
        MLN_PLUGIN_ATTRIBUTE_UBYTE4_NORMALIZED => Ok(AttributeDataType::UByte4Normalized),
        _ => Err(Error::invalid_argument(format!("unknown mln_plugin_attribute_format {format}"))),
    }
}

fn to_stages(stages: mln_plugin_shader_stages) -> Result<Stages, Error> {
    match stages {
        MLN_PLUGIN_SHADER_STAGES_VERTEX => Ok(Stages::Vertex),
        MLN_PLUGIN_SHADER_STAGES_FRAGMENT => Ok(Stages::Fragment),
        MLN_PLUGIN_SHADER_STAGES_BOTH => Ok(Stages::Both),
        _ => Err(Error::invalid_argument(format!("unknown mln_plugin_shader_stages {stages}"))),
    }
}

fn to_projection(mode: mln_plugin_projection_mode) -> Result<Projection, Error> {
    match mode {
        MLN_PLUGIN_PROJECTION_MODE_NONE => Ok(Projection::None),
        MLN_PLUGIN_PROJECTION_MODE_PER_DRAW => Ok(Projection::PerDraw),
        MLN_PLUGIN_PROJECTION_MODE_OWN => Ok(Projection::Own),
        _ => Err(Error::invalid_argument(format!("unknown mln_plugin_projection_mode {mode}"))),
    }
}

fn to_texture_read(read: mln_plugin_texture_read) -> Result<TextureRead, Error> {
    match read {
        MLN_PLUGIN_TEXTURE_READ_FILTERED => Ok(TextureRead::Filtered),
        MLN_PLUGIN_TEXTURE_READ_UNFILTERED => Ok(TextureRead::Unfiltered),
        MLN_PLUGIN_TEXTURE_READ_TEXELS => Ok(TextureRead::Texels),
        _ => Err(Error::invalid_argument(format!("unknown mln_plugin_texture_read {read}"))),
    }
}

fn to_precision(precision: mln_plugin_glsl_precision) -> Result<Precision, Error> {
    match precision {
        MLN_PLUGIN_GLSL_PRECISION_LOW => Ok(Precision::Low),
        MLN_PLUGIN_GLSL_PRECISION_MEDIUM => Ok(Precision::Medium),
        MLN_PLUGIN_GLSL_PRECISION_HIGH => Ok(Precision::High),
        _ => Err(Error::invalid_argument(format!("unknown mln_plugin_glsl_precision {precision}"))),
    }
}

fn member_layout(ty: mln_plugin_block_member_type, array_length: u32) -> Result<(MemberType, usize, usize), Error> {
    match ty {
        MLN_PLUGIN_BLOCK_MEMBER_FLOAT => Ok((MemberType::Float, 4, 4)),
        MLN_PLUGIN_BLOCK_MEMBER_INT => Ok((MemberType::Int, 4, 4)),
        MLN_PLUGIN_BLOCK_MEMBER_UINT => Ok((MemberType::Uint, 4, 4)),
        MLN_PLUGIN_BLOCK_MEMBER_VEC2 => Ok((MemberType::Vec2, 8, 8)),
        MLN_PLUGIN_BLOCK_MEMBER_VEC3 => Ok((MemberType::Vec3, 16, 12)),
        MLN_PLUGIN_BLOCK_MEMBER_VEC4 => Ok((MemberType::Vec4, 16, 16)),
        MLN_PLUGIN_BLOCK_MEMBER_MAT4 => Ok((MemberType::Mat4, 16, 64)),
        MLN_PLUGIN_BLOCK_MEMBER_VEC4_ARRAY => {
            if array_length == 0 {
                return Err(Error::invalid_argument("VEC4_ARRAY member must have array_length > 0"));
            }
            let len = usize::try_from(array_length)
                .map_err(|_| Error::invalid_argument("VEC4_ARRAY array_length out of range"))?;
            let size =
                len.checked_mul(16).ok_or_else(|| Error::invalid_argument("VEC4_ARRAY member byte size overflow"))?;
            Ok((MemberType::Vec4Array(len), 16, size))
        }
        _ => Err(Error::invalid_argument(format!("unknown mln_plugin_block_member_type {ty}"))),
    }
}

// ---------------------------------------------------------------------------
// Validated owned representation (allocated cleanly on heap; leaked only once
// every single validation rule has passed)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct ValidatedMember {
    name: String,
    ty: MemberType,
    offset: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ValidatedBlock {
    name: String,
    size: usize,
    members: Vec<ValidatedMember>,
}

enum ValidatedVariants {
    All,
    Standing,
    PerVertex,
    Defined(String),
}

enum ValidatedBufferKind {
    Uniform(ValidatedBlock),
    DrawUniform(ValidatedBlock),
    Storage { block: ValidatedBlock, stride: usize },
    Vertices(VertexWord),
}

struct ValidatedBuffer {
    id: usize,
    name: String,
    kind: ValidatedBufferKind,
    stages: Stages,
    variants: ValidatedVariants,
}

struct ValidatedAttribute {
    name: String,
    format: AttributeDataType,
    variants: ValidatedVariants,
}

struct ValidatedTexture {
    name: String,
    read: TextureRead,
    stages: Stages,
    variants: ValidatedVariants,
}

struct ValidatedWgsl {
    vertex: Option<String>,
    fragment: Option<String>,
    prelude: Option<String>,
}

struct ValidatedMsl {
    vertex_main: String,
    fragment_main: String,
    source: String,
    fast_math: bool,
}

struct ValidatedGlsl {
    vertex: String,
    fragment: String,
}

struct ValidatedGlslEs {
    vertex: String,
    fragment: String,
    members: Vec<(String, Precision, Vec<String>)>,
    attributes: Vec<(Precision, Vec<String>)>,
    highp_samplers: Vec<String>,
}

struct ValidatedProgram {
    name: String,
    buffers: Vec<ValidatedBuffer>,
    paint_params: Option<Stages>,
    projection: Projection,
    attributes: Vec<ValidatedAttribute>,
    instance_attributes: Vec<ValidatedAttribute>,
    textures: Vec<ValidatedTexture>,
    properties: Vec<String>,
    wgsl: Option<ValidatedWgsl>,
    msl: Option<ValidatedMsl>,
    glsl: Option<ValidatedGlsl>,
    glsl_es: Option<ValidatedGlslEs>,
}

/// # Safety
///
/// `ptr` is null (only allowed when `count == 0`) or points to `count` readable items.
unsafe fn slice_from_raw<'a, T>(ptr: *const T, count: usize, name: &str) -> Result<&'a [T], Error> {
    if count == 0 {
        return Ok(&[]);
    }
    if ptr.is_null() {
        return Err(Error::invalid_argument(format!("{name} is null with a nonzero count")));
    }
    // SAFETY: non-null and the caller's contract.
    Ok(unsafe { core::slice::from_raw_parts(ptr, count) })
}

/// # Safety
///
/// `view` follows `mln_buffer_view`'s contract.
unsafe fn read_variants(
    kind: mln_plugin_variants_kind,
    define: mln_buffer_view,
    label: &str,
) -> Result<ValidatedVariants, Error> {
    match kind {
        MLN_PLUGIN_VARIANTS_ALL => Ok(ValidatedVariants::All),
        MLN_PLUGIN_VARIANTS_STANDING => Ok(ValidatedVariants::Standing),
        MLN_PLUGIN_VARIANTS_PER_VERTEX => Ok(ValidatedVariants::PerVertex),
        MLN_PLUGIN_VARIANTS_DEFINED => {
            // SAFETY: caller's contract.
            let text = unsafe { buffer::text(define, label) }?;
            if text.is_empty() {
                return Err(Error::invalid_argument(format!("{label} must not be empty for VARIANTS_DEFINED")));
            }
            Ok(ValidatedVariants::Defined(text.to_owned()))
        }
        _ => Err(Error::invalid_argument(format!("unknown mln_plugin_variants_kind {kind}"))),
    }
}

/// # Safety
///
/// `ptr` is null or points to a readable sized `mln_plugin_block_desc`.
unsafe fn validate_block(ptr: *const mln_plugin_block_desc, context: &str) -> Result<ValidatedBlock, Error> {
    if ptr.is_null() {
        return Err(Error::invalid_argument(format!("{context} requires a non-null block descriptor")));
    }
    // SAFETY: caller's contract.
    let desc = unsafe { read_sized(ptr) }?;
    // SAFETY: caller's contract.
    let name = unsafe { buffer::text(desc.name, "block.name") }?;
    if name.is_empty() {
        return Err(Error::invalid_argument(format!("{context}: block name must not be empty")));
    }
    let byte_size = desc.byte_size as usize;
    if byte_size == 0 || !byte_size.is_multiple_of(16) {
        return Err(Error::invalid_argument(format!(
            "block '{name}' byte_size ({byte_size}) must be non-zero and a multiple of 16"
        )));
    }
    // SAFETY: caller's contract.
    let raw_members = unsafe { slice_from_raw(desc.members, desc.member_count, "block.members") }?;
    let mut members = Vec::with_capacity(raw_members.len());
    let mut seen_members: HashSet<String> = HashSet::default();
    let mut running_offset = 0usize;

    for raw in raw_members {
        // SAFETY: caller's contract.
        let m_name = unsafe { buffer::text(raw.name, "block.member.name") }?;
        if m_name.is_empty() {
            return Err(Error::invalid_argument(format!("block '{name}' has a member with an empty name")));
        }
        if !seen_members.insert(m_name.to_owned()) {
            return Err(Error::invalid_argument(format!("block '{name}' has duplicate member '{m_name}'")));
        }
        let (ty, align, elem_size) = member_layout(raw.type_, raw.array_length)?;
        let offset = raw.offset as usize;
        if offset != running_offset {
            return Err(Error::invalid_argument(format!(
                "block '{name}' member '{m_name}' offset {offset} does not match expected contiguous offset {running_offset}"
            )));
        }
        if !offset.is_multiple_of(align) {
            return Err(Error::invalid_argument(format!(
                "block '{name}' member '{m_name}' offset {offset} is not aligned to {align} bytes"
            )));
        }
        running_offset = running_offset
            .checked_add(elem_size)
            .ok_or_else(|| Error::invalid_argument(format!("block '{name}' member offset overflow")))?;
        members.push(ValidatedMember { name: m_name.to_owned(), ty, offset });
    }

    if running_offset != byte_size {
        return Err(Error::invalid_argument(format!(
            "block '{name}' members end at {running_offset} bytes, expected byte_size {byte_size}"
        )));
    }

    Ok(ValidatedBlock { name: name.to_owned(), size: byte_size, members })
}

/// # Safety
///
/// `desc_ptr` points to a readable sized `mln_plugin_program_desc` and all nested
/// pointers are valid for the duration of the call.
unsafe fn validate_program(desc_ptr: *const mln_plugin_program_desc) -> Result<ValidatedProgram, Error> {
    // SAFETY: caller's contract.
    let desc = unsafe { read_sized(desc_ptr) }?;
    // SAFETY: caller's contract.
    let name = unsafe { buffer::text(desc.name, "program.name") }?;
    if name.is_empty() {
        return Err(Error::invalid_argument("program.name must not be empty"));
    }

    let paint_params = if desc.has_paint_params { Some(to_stages(desc.paint_params_stages)?) } else { None };
    let projection = to_projection(desc.projection)?;

    // Validate buffers.
    // SAFETY: caller's contract.
    let raw_buffers = unsafe { slice_from_raw(desc.buffers, desc.buffer_count, "program.buffers") }?;
    let mut buffers = Vec::with_capacity(raw_buffers.len());
    let mut seen_buffer_ids = HashSet::default();
    let mut seen_buffer_names = HashSet::default();
    let mut blocks_by_name: HashMap<String, ValidatedBlock> = HashMap::default();

    for (idx, raw) in raw_buffers.iter().enumerate() {
        // SAFETY: slice element is readable.
        let b = unsafe { read_sized(core::ptr::from_ref(raw)) }?;
        // SAFETY: caller's contract.
        let b_name = unsafe { buffer::text(b.name, "buffer.name") }?;
        if b_name.is_empty() {
            return Err(Error::invalid_argument(format!("program '{name}' buffer[{idx}] name must not be empty")));
        }
        if !seen_buffer_names.insert(b_name.to_owned()) {
            return Err(Error::invalid_argument(format!("program '{name}' has duplicate buffer name '{b_name}'")));
        }
        let stages = to_stages(b.stages)?;
        // SAFETY: caller's contract.
        let variants = unsafe { read_variants(b.variants, b.variant_define, "buffer.variant_define") }?;

        let (id, kind) = match b.kind {
            MLN_PLUGIN_BUFFER_KIND_UNIFORM => {
                let slot = b.slot as usize;
                if slot >= UNIFORM_SLOTS {
                    return Err(Error::invalid_argument(format!(
                        "uniform buffer '{b_name}' slot {slot} exceeds maximum ({UNIFORM_SLOTS})"
                    )));
                }
                // SAFETY: caller's contract.
                let block = unsafe { validate_block(b.block, b_name) }?;
                (FIRST_UNIFORM_ID + slot, ValidatedBufferKind::Uniform(block))
            }
            MLN_PLUGIN_BUFFER_KIND_DRAW_UNIFORM => {
                // SAFETY: caller's contract.
                let block = unsafe { validate_block(b.block, b_name) }?;
                (stages.id(), ValidatedBufferKind::DrawUniform(block))
            }
            MLN_PLUGIN_BUFFER_KIND_STORAGE => {
                // SAFETY: caller's contract.
                let block = unsafe { validate_block(b.block, b_name) }?;
                let stride = if b.storage_stride == 0 { block.size } else { b.storage_stride as usize };
                if stride < block.size || !stride.is_multiple_of(16) {
                    return Err(Error::invalid_argument(format!(
                        "storage buffer '{b_name}' stride ({stride}) must be >= block byte_size ({}) and a multiple of 16",
                        block.size
                    )));
                }
                (stages.id(), ValidatedBufferKind::Storage { block, stride })
            }
            MLN_PLUGIN_BUFFER_KIND_VERTICES_UINT | MLN_PLUGIN_BUFFER_KIND_VERTICES_FLOAT => {
                let slot = b.slot as usize;
                if slot >= VERTICES_SLOTS {
                    return Err(Error::invalid_argument(format!(
                        "vertex storage buffer '{b_name}' slot {slot} exceeds maximum ({VERTICES_SLOTS})"
                    )));
                }
                if stages != Stages::Vertex {
                    return Err(Error::invalid_argument(format!(
                        "vertex storage buffer '{b_name}' must use MLN_PLUGIN_SHADER_STAGES_VERTEX"
                    )));
                }
                if !b.block.is_null() {
                    return Err(Error::invalid_argument(format!(
                        "vertex storage buffer '{b_name}' must have a null block pointer"
                    )));
                }
                let word =
                    if b.kind == MLN_PLUGIN_BUFFER_KIND_VERTICES_UINT { VertexWord::Uint } else { VertexWord::Float };
                (FIRST_VERTICES_ID + slot, ValidatedBufferKind::Vertices(word))
            }
            other => {
                return Err(Error::invalid_argument(format!("unknown mln_plugin_buffer_kind {other}")));
            }
        };

        if !seen_buffer_ids.insert(id) {
            return Err(Error::invalid_argument(format!(
                "program '{name}' buffer '{b_name}' collides on binding id {id}"
            )));
        }

        if let ValidatedBufferKind::Uniform(ref block)
        | ValidatedBufferKind::DrawUniform(ref block)
        | ValidatedBufferKind::Storage { ref block, .. } = kind
        {
            if let Some(existing) = blocks_by_name.get(&block.name) {
                if existing != block {
                    return Err(Error::invalid_argument(format!(
                        "program '{name}' declares block '{}' with conflicting layouts",
                        block.name
                    )));
                }
            } else {
                blocks_by_name.insert(block.name.clone(), block.clone());
            }
        }

        buffers.push(ValidatedBuffer { id, name: b_name.to_owned(), kind, stages, variants });
    }

    // Validate vertex and instance attributes.
    if desc.attribute_count.saturating_add(desc.instance_attribute_count) > MAX_ATTRIBUTES {
        return Err(Error::invalid_argument(format!(
            "program '{name}' declares {} attributes, exceeding maximum ({MAX_ATTRIBUTES})",
            desc.attribute_count.saturating_add(desc.instance_attribute_count)
        )));
    }
    let mut seen_attrs = HashSet::default();
    // SAFETY: caller's contract.
    let attributes = unsafe {
        validate_attributes(
            slice_from_raw(desc.attributes, desc.attribute_count, "program.attributes")?,
            name,
            &mut seen_attrs,
        )
    }?;
    // SAFETY: caller's contract.
    let instance_attributes = unsafe {
        validate_attributes(
            slice_from_raw(desc.instance_attributes, desc.instance_attribute_count, "program.instance_attributes")?,
            name,
            &mut seen_attrs,
        )
    }?;

    // Validate textures.
    if desc.texture_count > MAX_TEXTURES {
        return Err(Error::invalid_argument(format!(
            "program '{name}' declares {} textures, exceeding maximum ({MAX_TEXTURES})",
            desc.texture_count
        )));
    }
    // SAFETY: caller's contract.
    let raw_textures = unsafe { slice_from_raw(desc.textures, desc.texture_count, "program.textures") }?;
    let mut textures = Vec::with_capacity(raw_textures.len());
    let mut seen_textures = HashSet::default();
    for raw in raw_textures {
        // SAFETY: slice element is readable.
        let t = unsafe { read_sized(core::ptr::from_ref(raw)) }?;
        // SAFETY: caller's contract.
        let t_name = unsafe { buffer::text(t.name, "texture.name") }?;
        if t_name.is_empty() {
            textures.push(ValidatedTexture {
                name: String::new(),
                read: TextureRead::Filtered,
                stages: Stages::Both,
                variants: ValidatedVariants::All,
            });
            continue;
        }
        if !seen_textures.insert(t_name.to_owned()) {
            return Err(Error::invalid_argument(format!("program '{name}' has duplicate texture name '{t_name}'")));
        }
        let read = to_texture_read(t.read)?;
        let stages = to_stages(t.stages)?;
        // SAFETY: caller's contract.
        let variants = unsafe { read_variants(t.variants, t.variant_define, "texture.variant_define") }?;
        textures.push(ValidatedTexture { name: t_name.to_owned(), read, stages, variants });
    }

    // Validate properties.
    // SAFETY: caller's contract.
    let raw_props = unsafe { slice_from_raw(desc.properties, desc.property_count, "program.properties") }?;
    let mut properties = Vec::with_capacity(raw_props.len());
    let mut seen_props = HashSet::default();
    for &raw in raw_props {
        // SAFETY: caller's contract.
        let p_name = unsafe { buffer::text(raw, "property.name") }?;
        if p_name.is_empty() {
            return Err(Error::invalid_argument(format!("program '{name}' has an empty property name")));
        }
        if !seen_props.insert(p_name.to_owned()) {
            return Err(Error::invalid_argument(format!("program '{name}' has duplicate property '{p_name}'")));
        }
        properties.push(p_name.to_owned());
    }

    // Validate shader sources.
    let wgsl = if desc.wgsl.is_null() {
        None
    } else {
        // SAFETY: caller's contract.
        let src = unsafe { read_sized(desc.wgsl) }?;
        // SAFETY: caller's contract.
        let vertex = unsafe { buffer::text(src.vertex, "wgsl.vertex") }?;
        // SAFETY: caller's contract.
        let fragment = unsafe { buffer::text(src.fragment, "wgsl.fragment") }?;
        // SAFETY: caller's contract.
        let prelude = unsafe { buffer::text(src.prelude, "wgsl.prelude") }?;
        if vertex.is_empty() && fragment.is_empty() {
            return Err(Error::invalid_argument(format!(
                "program '{name}' wgsl source must provide vertex or fragment text"
            )));
        }
        Some(ValidatedWgsl {
            vertex: (!vertex.is_empty()).then(|| vertex.to_owned()),
            fragment: (!fragment.is_empty()).then(|| fragment.to_owned()),
            prelude: (!prelude.is_empty()).then(|| prelude.to_owned()),
        })
    };

    let msl = if desc.msl.is_null() {
        None
    } else {
        // SAFETY: caller's contract.
        let src = unsafe { read_sized(desc.msl) }?;
        // SAFETY: caller's contract.
        let vertex_main = unsafe { buffer::text(src.vertex_main_function, "msl.vertex_main_function") }?;
        // SAFETY: caller's contract.
        let fragment_main = unsafe { buffer::text(src.fragment_main_function, "msl.fragment_main_function") }?;
        // SAFETY: caller's contract.
        let source = unsafe { buffer::text(src.source, "msl.source") }?;
        if vertex_main.is_empty() || fragment_main.is_empty() || source.is_empty() {
            return Err(Error::invalid_argument(format!(
                "program '{name}' msl source must provide non-empty vertex_main_function, fragment_main_function, and source"
            )));
        }
        Some(ValidatedMsl {
            vertex_main: vertex_main.to_owned(),
            fragment_main: fragment_main.to_owned(),
            source: source.to_owned(),
            fast_math: src.fast_math,
        })
    };

    let glsl = if desc.glsl.is_null() {
        None
    } else {
        // SAFETY: caller's contract.
        let src = unsafe { read_sized(desc.glsl) }?;
        // SAFETY: caller's contract.
        let vertex = unsafe { buffer::text(src.vertex, "glsl.vertex") }?;
        // SAFETY: caller's contract.
        let fragment = unsafe { buffer::text(src.fragment, "glsl.fragment") }?;
        if vertex.is_empty() || fragment.is_empty() {
            return Err(Error::invalid_argument(format!(
                "program '{name}' glsl source must provide non-empty vertex and fragment text"
            )));
        }
        Some(ValidatedGlsl { vertex: vertex.to_owned(), fragment: fragment.to_owned() })
    };

    let glsl_es = if desc.glsl_es.is_null() {
        None
    } else {
        // SAFETY: caller's contract.
        let src = unsafe { read_sized(desc.glsl_es) }?;
        // SAFETY: caller's contract.
        let vertex = unsafe { buffer::text(src.vertex, "glsl_es.vertex") }?;
        // SAFETY: caller's contract.
        let fragment = unsafe { buffer::text(src.fragment, "glsl_es.fragment") }?;
        if vertex.is_empty() || fragment.is_empty() {
            return Err(Error::invalid_argument(format!(
                "program '{name}' glsl_es source must provide non-empty vertex and fragment text"
            )));
        }

        // Validate member precisions against declared blocks & members.
        // SAFETY: caller's contract.
        let raw_mp =
            unsafe { slice_from_raw(src.member_precisions, src.member_precision_count, "glsl_es.member_precisions") }?;
        let mut members = Vec::with_capacity(raw_mp.len());
        for mp in raw_mp {
            // SAFETY: caller's contract.
            let block_name = unsafe { buffer::text(mp.block_name, "glsl_es.member_precision.block_name") }?;
            let Some(block) = blocks_by_name.get(block_name) else {
                return Err(Error::invalid_argument(format!(
                    "program '{name}' glsl_es references unknown block '{block_name}'"
                )));
            };
            let precision = to_precision(mp.precision)?;
            // SAFETY: caller's contract.
            let m_names =
                unsafe { slice_from_raw(mp.member_names, mp.member_count, "glsl_es.member_precision.member_names") }?;
            let mut names = Vec::with_capacity(m_names.len());
            for &v in m_names {
                // SAFETY: caller's contract.
                let m_name = unsafe { buffer::text(v, "glsl_es.member_precision.member_name") }?;
                if !block.members.iter().any(|m| m.name == m_name) {
                    return Err(Error::invalid_argument(format!(
                        "program '{name}' glsl_es references unknown member '{m_name}' on block '{block_name}'"
                    )));
                }
                names.push(m_name.to_owned());
            }
            members.push((block_name.to_owned(), precision, names));
        }

        // Validate attribute precisions against declared attributes.
        // SAFETY: caller's contract.
        let raw_ap = unsafe {
            slice_from_raw(src.attribute_precisions, src.attribute_precision_count, "glsl_es.attribute_precisions")
        }?;
        let mut attr_precs = Vec::with_capacity(raw_ap.len());
        for ap in raw_ap {
            let precision = to_precision(ap.precision)?;
            // SAFETY: caller's contract.
            let a_names = unsafe {
                slice_from_raw(ap.attribute_names, ap.attribute_count, "glsl_es.attribute_precision.attribute_names")
            }?;
            let mut names = Vec::with_capacity(a_names.len());
            for &v in a_names {
                // SAFETY: caller's contract.
                let a_name = unsafe { buffer::text(v, "glsl_es.attribute_precision.attribute_name") }?;
                if !seen_attrs.contains(a_name) {
                    return Err(Error::invalid_argument(format!(
                        "program '{name}' glsl_es references unknown attribute '{a_name}'"
                    )));
                }
                names.push(a_name.to_owned());
            }
            attr_precs.push((precision, names));
        }

        // Validate highp samplers against declared textures.
        // SAFETY: caller's contract.
        let raw_hp = unsafe { slice_from_raw(src.highp_samplers, src.highp_sampler_count, "glsl_es.highp_samplers") }?;
        let mut highp_samplers = Vec::with_capacity(raw_hp.len());
        for &v in raw_hp {
            // SAFETY: caller's contract.
            let t_name = unsafe { buffer::text(v, "glsl_es.highp_sampler") }?;
            if !seen_textures.contains(t_name) {
                return Err(Error::invalid_argument(format!(
                    "program '{name}' glsl_es references unknown texture '{t_name}'"
                )));
            }
            highp_samplers.push(t_name.to_owned());
        }

        Some(ValidatedGlslEs {
            vertex: vertex.to_owned(),
            fragment: fragment.to_owned(),
            members,
            attributes: attr_precs,
            highp_samplers,
        })
    };

    Ok(ValidatedProgram {
        name: name.to_owned(),
        buffers,
        paint_params,
        projection,
        attributes,
        instance_attributes,
        textures,
        properties,
        wgsl,
        msl,
        glsl,
        glsl_es,
    })
}

/// # Safety
///
/// `raw_attrs` elements are readable sized `mln_plugin_attribute_desc`.
unsafe fn validate_attributes(
    raw_attrs: &[mln_plugin_attribute_desc],
    program_name: &str,
    seen: &mut HashSet<String>,
) -> Result<Vec<ValidatedAttribute>, Error> {
    let mut out = Vec::with_capacity(raw_attrs.len());
    for raw in raw_attrs {
        // SAFETY: slice element is readable.
        let a = unsafe { read_sized(core::ptr::from_ref(raw)) }?;
        // SAFETY: caller's contract.
        let a_name = unsafe { buffer::text(a.name, "attribute.name") }?;
        if a_name.is_empty() {
            return Err(Error::invalid_argument(format!("program '{program_name}' has an empty attribute name")));
        }
        if !seen.insert(a_name.to_owned()) {
            return Err(Error::invalid_argument(format!(
                "program '{program_name}' has duplicate attribute '{a_name}'"
            )));
        }
        let format = to_attribute_format(a.format)?;
        // SAFETY: caller's contract.
        let variants = unsafe { read_variants(a.variants, a.variant_define, "attribute.variant_define") }?;
        out.push(ValidatedAttribute { name: a_name.to_owned(), format, variants });
    }
    Ok(out)
}

fn leak_str(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

fn leak_slice<T>(v: Vec<T>) -> &'static [T] {
    Box::leak(v.into_boxed_slice())
}

fn leak_variants(v: ValidatedVariants) -> Variants {
    match v {
        ValidatedVariants::All => Variants::All,
        ValidatedVariants::Standing => Variants::Standing,
        ValidatedVariants::PerVertex => Variants::PerVertex,
        ValidatedVariants::Defined(s) => Variants::Defined(leak_str(s)),
    }
}

fn leak_block(block: ValidatedBlock, cache: &mut HashMap<String, &'static Block>) -> &'static Block {
    if let Some(&existing) = cache.get(&block.name) {
        return existing;
    }
    let key = block.name.clone();
    let members: Vec<Member> =
        block.members.into_iter().map(|m| Member { name: leak_str(m.name), ty: m.ty, offset: m.offset }).collect();
    let leaked: &'static Block =
        Box::leak(Box::new(Block { name: leak_str(block.name), size: block.size, members: leak_slice(members) }));
    cache.insert(key, leaked);
    leaked
}

fn leak_program(validated: ValidatedProgram) -> &'static Program {
    let mut block_cache: HashMap<String, &'static Block> = HashMap::default();

    let buffers: Vec<ProgramBuffer> = validated
        .buffers
        .into_iter()
        .map(|b| {
            let kind = match b.kind {
                ValidatedBufferKind::Uniform(block) => BufferKind::Uniform(leak_block(block, &mut block_cache)),
                ValidatedBufferKind::DrawUniform(block) => BufferKind::DrawUniform(leak_block(block, &mut block_cache)),
                ValidatedBufferKind::Storage { block, stride } => {
                    BufferKind::Storage { block: leak_block(block, &mut block_cache), stride }
                }
                ValidatedBufferKind::Vertices(word) => BufferKind::Vertices(word),
            };
            ProgramBuffer {
                id: b.id,
                name: leak_str(b.name),
                kind,
                stages: b.stages,
                variants: leak_variants(b.variants),
            }
        })
        .collect();

    let attributes: Vec<Attribute> = validated
        .attributes
        .into_iter()
        .map(|a| Attribute { name: leak_str(a.name), format: a.format, variants: leak_variants(a.variants) })
        .collect();

    let instance_attributes: Vec<Attribute> = validated
        .instance_attributes
        .into_iter()
        .map(|a| Attribute { name: leak_str(a.name), format: a.format, variants: leak_variants(a.variants) })
        .collect();

    let textures: Vec<ProgramTexture> = validated
        .textures
        .into_iter()
        .map(|t| {
            if t.name.is_empty() {
                ProgramTexture::UNUSED
            } else {
                ProgramTexture {
                    name: leak_str(t.name),
                    read: t.read,
                    stages: t.stages,
                    variants: leak_variants(t.variants),
                }
            }
        })
        .collect();

    let properties: Vec<Property> =
        validated.properties.into_iter().map(|name| Property { name: leak_str(name) }).collect();

    let mut sources = Sources::NONE;
    if let Some(wgsl) = validated.wgsl {
        let leaked = Box::leak(Box::new(WgslSource {
            vertex: wgsl.vertex.map(leak_str),
            fragment: wgsl.fragment.map(leak_str),
            prelude: wgsl.prelude.map(leak_str),
        }));
        sources = sources.wgsl(leaked);
    }
    if let Some(msl) = validated.msl {
        let leaked = Box::leak(Box::new(MslSource {
            vertex_main_function: leak_str(msl.vertex_main),
            fragment_main_function: leak_str(msl.fragment_main),
            source: leak_str(msl.source),
            fast_math: msl.fast_math,
        }));
        sources = sources.msl(leaked);
    }
    if let Some(glsl) = validated.glsl {
        let leaked =
            Box::leak(Box::new(GlslSource { vertex: leak_str(glsl.vertex), fragment: leak_str(glsl.fragment) }));
        sources = sources.glsl(leaked);
    }
    if let Some(glsl_es) = validated.glsl_es {
        let member_decls: Vec<(&'static Block, Precision, &'static [&'static str])> = glsl_es
            .members
            .into_iter()
            .filter_map(|(block_name, prec, names)| {
                let block = *block_cache.get(&block_name)?;
                let leaked_names: Vec<&'static str> = names.into_iter().map(leak_str).collect();
                Some((block, prec, leak_slice(leaked_names)))
            })
            .collect();
        let attr_decls: Vec<(Precision, &'static [&'static str])> = glsl_es
            .attributes
            .into_iter()
            .map(|(prec, names)| {
                let leaked_names: Vec<&'static str> = names.into_iter().map(leak_str).collect();
                (prec, leak_slice(leaked_names))
            })
            .collect();
        let highp_samplers: Vec<&'static str> = glsl_es.highp_samplers.into_iter().map(leak_str).collect();
        let declarations: &'static GlslEsDeclarations = Box::leak(Box::new(GlslEsDeclarations {
            members: leak_slice(member_decls),
            attributes: leak_slice(attr_decls),
            highp_samplers: leak_slice(highp_samplers),
        }));
        let leaked = Box::leak(Box::new(GlslEsSource {
            vertex: leak_str(glsl_es.vertex),
            fragment: leak_str(glsl_es.fragment),
            declarations,
        }));
        sources = sources.glsl_es(leaked);
    }

    Box::leak(Box::new(Program {
        name: leak_str(validated.name),
        buffers: leak_slice(buffers),
        paint_params: validated.paint_params,
        projection: validated.projection,
        attributes: leak_slice(attributes),
        instance_attributes: leak_slice(instance_attributes),
        textures: leak_slice(textures),
        properties: leak_slice(properties),
        sources,
    }))
}

/// `mln_plugin_program_create()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_program_create(
    desc: *const mln_plugin_program_desc,
    out_program: *mut mln_plugin_program,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // Validate out_program and full descriptor before leaking anything.
        // SAFETY: caller's contract.
        let out_program = unsafe { handles::out_handle(out_program, "out_program") }?;
        // SAFETY: caller's contract.
        let validated = unsafe { validate_program(desc) }?;
        let program = leak_program(validated);
        *out_program = PROGRAMS.insert(Arc::new(program))?;
        Ok(())
    })
}

/// `mln_plugin_program_release()`.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_program_release(program: mln_plugin_program) {
    crate::export::catch_and_log(|| {
        let _ = release(program);
    });
}

/// `mln_plugin_program_texture_slot()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_program_texture_slot(
    program: mln_plugin_program,
    name: mln_buffer_view,
    out_slot: *mut u32,
) -> mln_status {
    status_call(|| {
        if out_slot.is_null() {
            return Err(Error::invalid_argument("out_slot must not be null"));
        }
        let program = resolve(program)?;
        // SAFETY: caller's contract.
        let name = unsafe { buffer::text(name, "name") }?;
        for (slot, tex) in program.textures.iter().enumerate() {
            if !tex.is_unused() && tex.name == name {
                // SAFETY: non-null and caller's contract.
                unsafe { out_slot.write(slot as u32) };
                return Ok(());
            }
        }
        Err(Error::new(ErrorKind::NotFound, format!("program '{}' has no texture named '{name}'", program.name)))
    })
}

/// `mln_plugin_program_buffer_id()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_program_buffer_id(
    program: mln_plugin_program,
    name: mln_buffer_view,
    out_id: *mut u32,
) -> mln_status {
    status_call(|| {
        if out_id.is_null() {
            return Err(Error::invalid_argument("out_id must not be null"));
        }
        let program = resolve(program)?;
        // SAFETY: caller's contract.
        let name = unsafe { buffer::text(name, "name") }?;
        for buf in program.buffers {
            if buf.name == name {
                // SAFETY: non-null and caller's contract.
                unsafe { out_id.write(buf.id as u32) };
                return Ok(());
            }
        }
        Err(Error::new(ErrorKind::NotFound, format!("program '{}' has no buffer named '{name}'", program.name)))
    })
}
