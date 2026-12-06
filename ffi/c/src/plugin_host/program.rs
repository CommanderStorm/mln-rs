//! Shader program validation, creation, and lookup for the Plugin ABI.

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
use mln_plugin_abi::json::{
    AttributeDescJson, AttributeFormatJson, BlockDescJson, BlockMemberTypeJson, BufferKindJson, GlslPrecisionJson,
    ProgramDescJson, ProjectionModeJson, ShaderStagesJson, TextureReadJson, VariantsJson,
};
use mln_plugin_abi::wire::{NameReq, U32Reply, WireAttributeFormat};
use mln_plugin_abi::{decode_json, decode_wire, pod};
use mln_style::error::ErrorKind;
use mln_style::hash::{HashMap, HashSet};

use crate::error::Error;
use crate::plugin_host::{GLOBAL_HANDLES, HandleOwner, HostReply, abi_error, next_handle};

pub(crate) fn resolve(owner: HandleOwner, handle: u64) -> Result<&'static Program, Error> {
    if handle == 0 {
        return Err(Error::invalid_argument("program handle must not be 0"));
    }
    GLOBAL_HANDLES
        .lock()
        .programs
        .get(owner, handle)
        .copied()
        .ok_or_else(|| Error::invalid_argument(format!("unknown program handle {handle}")))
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

pub(crate) fn wire_to_attribute_format(format: WireAttributeFormat) -> AttributeDataType {
    match format {
        WireAttributeFormat::Byte => AttributeDataType::Byte,
        WireAttributeFormat::Byte2 => AttributeDataType::Byte2,
        WireAttributeFormat::Byte3 => AttributeDataType::Byte3,
        WireAttributeFormat::Byte4 => AttributeDataType::Byte4,
        WireAttributeFormat::UByte => AttributeDataType::UByte,
        WireAttributeFormat::UByte2 => AttributeDataType::UByte2,
        WireAttributeFormat::UByte3 => AttributeDataType::UByte3,
        WireAttributeFormat::UByte4 => AttributeDataType::UByte4,
        WireAttributeFormat::Short => AttributeDataType::Short,
        WireAttributeFormat::Short2 => AttributeDataType::Short2,
        WireAttributeFormat::Short3 => AttributeDataType::Short3,
        WireAttributeFormat::Short4 => AttributeDataType::Short4,
        WireAttributeFormat::UShort => AttributeDataType::UShort,
        WireAttributeFormat::UShort2 => AttributeDataType::UShort2,
        WireAttributeFormat::UShort3 => AttributeDataType::UShort3,
        WireAttributeFormat::UShort4 => AttributeDataType::UShort4,
        WireAttributeFormat::Int => AttributeDataType::Int,
        WireAttributeFormat::Int2 => AttributeDataType::Int2,
        WireAttributeFormat::Int3 => AttributeDataType::Int3,
        WireAttributeFormat::Int4 => AttributeDataType::Int4,
        WireAttributeFormat::UInt => AttributeDataType::UInt,
        WireAttributeFormat::UInt2 => AttributeDataType::UInt2,
        WireAttributeFormat::UInt3 => AttributeDataType::UInt3,
        WireAttributeFormat::UInt4 => AttributeDataType::UInt4,
        WireAttributeFormat::Float => AttributeDataType::Float,
        WireAttributeFormat::Float2 => AttributeDataType::Float2,
        WireAttributeFormat::Float3 => AttributeDataType::Float3,
        WireAttributeFormat::Float4 => AttributeDataType::Float4,
        WireAttributeFormat::UByte4Normalized => AttributeDataType::UByte4Normalized,
    }
}

fn json_to_attribute_format(format: AttributeFormatJson) -> AttributeDataType {
    match format {
        AttributeFormatJson::Byte => AttributeDataType::Byte,
        AttributeFormatJson::Byte2 => AttributeDataType::Byte2,
        AttributeFormatJson::Byte3 => AttributeDataType::Byte3,
        AttributeFormatJson::Byte4 => AttributeDataType::Byte4,
        AttributeFormatJson::UByte => AttributeDataType::UByte,
        AttributeFormatJson::UByte2 => AttributeDataType::UByte2,
        AttributeFormatJson::UByte3 => AttributeDataType::UByte3,
        AttributeFormatJson::UByte4 => AttributeDataType::UByte4,
        AttributeFormatJson::Short => AttributeDataType::Short,
        AttributeFormatJson::Short2 => AttributeDataType::Short2,
        AttributeFormatJson::Short3 => AttributeDataType::Short3,
        AttributeFormatJson::Short4 => AttributeDataType::Short4,
        AttributeFormatJson::UShort => AttributeDataType::UShort,
        AttributeFormatJson::UShort2 => AttributeDataType::UShort2,
        AttributeFormatJson::UShort3 => AttributeDataType::UShort3,
        AttributeFormatJson::UShort4 => AttributeDataType::UShort4,
        AttributeFormatJson::Int => AttributeDataType::Int,
        AttributeFormatJson::Int2 => AttributeDataType::Int2,
        AttributeFormatJson::Int3 => AttributeDataType::Int3,
        AttributeFormatJson::Int4 => AttributeDataType::Int4,
        AttributeFormatJson::UInt => AttributeDataType::UInt,
        AttributeFormatJson::UInt2 => AttributeDataType::UInt2,
        AttributeFormatJson::UInt3 => AttributeDataType::UInt3,
        AttributeFormatJson::UInt4 => AttributeDataType::UInt4,
        AttributeFormatJson::Float => AttributeDataType::Float,
        AttributeFormatJson::Float2 => AttributeDataType::Float2,
        AttributeFormatJson::Float3 => AttributeDataType::Float3,
        AttributeFormatJson::Float4 => AttributeDataType::Float4,
        AttributeFormatJson::UByte4Normalized => AttributeDataType::UByte4Normalized,
    }
}

fn to_stages(stages: ShaderStagesJson) -> Stages {
    match stages {
        ShaderStagesJson::Vertex => Stages::Vertex,
        ShaderStagesJson::Fragment => Stages::Fragment,
        ShaderStagesJson::Both => Stages::Both,
    }
}

fn to_projection(mode: ProjectionModeJson) -> Projection {
    match mode {
        ProjectionModeJson::None => Projection::None,
        ProjectionModeJson::PerDraw => Projection::PerDraw,
        ProjectionModeJson::Own => Projection::Own,
    }
}

fn to_texture_read(read: TextureReadJson) -> TextureRead {
    match read {
        TextureReadJson::Filtered => TextureRead::Filtered,
        TextureReadJson::Unfiltered => TextureRead::Unfiltered,
        TextureReadJson::Texels => TextureRead::Texels,
    }
}

fn to_precision(precision: GlslPrecisionJson) -> Precision {
    match precision {
        GlslPrecisionJson::Low => Precision::Low,
        GlslPrecisionJson::Medium => Precision::Medium,
        GlslPrecisionJson::High => Precision::High,
    }
}

fn member_layout(ty: BlockMemberTypeJson) -> Result<(MemberType, usize, usize), Error> {
    match ty {
        BlockMemberTypeJson::Float => Ok((MemberType::Float, 4, 4)),
        BlockMemberTypeJson::Int => Ok((MemberType::Int, 4, 4)),
        BlockMemberTypeJson::Uint => Ok((MemberType::Uint, 4, 4)),
        BlockMemberTypeJson::Vec2 => Ok((MemberType::Vec2, 8, 8)),
        BlockMemberTypeJson::Vec3 => Ok((MemberType::Vec3, 16, 12)),
        BlockMemberTypeJson::Vec4 => Ok((MemberType::Vec4, 16, 16)),
        BlockMemberTypeJson::Mat4 => Ok((MemberType::Mat4, 16, 64)),
        BlockMemberTypeJson::Vec4Array(array_length) => {
            if array_length == 0 {
                return Err(Error::invalid_argument("VEC4_ARRAY member must have array_length > 0"));
            }
            let len = usize::try_from(array_length)
                .map_err(|_| Error::invalid_argument("VEC4_ARRAY array_length out of range"))?;
            let size =
                len.checked_mul(16).ok_or_else(|| Error::invalid_argument("VEC4_ARRAY member byte size overflow"))?;
            Ok((MemberType::Vec4Array(len), 16, size))
        }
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

fn validate_variants(variants: VariantsJson, label: &str) -> Result<ValidatedVariants, Error> {
    match variants {
        VariantsJson::All => Ok(ValidatedVariants::All),
        VariantsJson::Standing => Ok(ValidatedVariants::Standing),
        VariantsJson::PerVertex => Ok(ValidatedVariants::PerVertex),
        VariantsJson::Defined(text) => {
            if text.is_empty() {
                return Err(Error::invalid_argument(format!("{label} must not be empty for variants=defined")));
            }
            Ok(ValidatedVariants::Defined(text))
        }
    }
}

fn validate_block(desc: Option<BlockDescJson>, context: &str) -> Result<ValidatedBlock, Error> {
    let Some(desc) = desc else {
        return Err(Error::invalid_argument(format!("{context} requires a block descriptor")));
    };
    if desc.name.is_empty() {
        return Err(Error::invalid_argument(format!("{context}: block name must not be empty")));
    }
    let byte_size = desc.byte_size as usize;
    if byte_size == 0 || !byte_size.is_multiple_of(16) {
        return Err(Error::invalid_argument(format!(
            "block '{}' byte_size ({byte_size}) must be non-zero and a multiple of 16",
            desc.name
        )));
    }
    let mut members = Vec::with_capacity(desc.members.len());
    let mut seen_members: HashSet<String> = HashSet::default();
    let mut running_offset = 0usize;

    for raw in desc.members {
        if raw.name.is_empty() {
            return Err(Error::invalid_argument(format!("block '{}' has a member with an empty name", desc.name)));
        }
        if !seen_members.insert(raw.name.clone()) {
            return Err(Error::invalid_argument(format!("block '{}' has duplicate member '{}'", desc.name, raw.name)));
        }
        let (ty, align, elem_size) = member_layout(raw.ty)?;
        let offset = raw.offset as usize;
        if offset != running_offset {
            return Err(Error::invalid_argument(format!(
                "block '{}' member '{}' offset {offset} does not match expected contiguous offset {running_offset}",
                desc.name, raw.name
            )));
        }
        if !offset.is_multiple_of(align) {
            return Err(Error::invalid_argument(format!(
                "block '{}' member '{}' offset {offset} is not aligned to {align} bytes",
                desc.name, raw.name
            )));
        }
        running_offset = running_offset
            .checked_add(elem_size)
            .ok_or_else(|| Error::invalid_argument(format!("block '{}' member offset overflow", desc.name)))?;
        members.push(ValidatedMember { name: raw.name, ty, offset });
    }

    if running_offset != byte_size {
        return Err(Error::invalid_argument(format!(
            "block '{}' members end at {running_offset} bytes, expected byte_size {byte_size}",
            desc.name
        )));
    }

    Ok(ValidatedBlock { name: desc.name, size: byte_size, members })
}

fn validate_attributes(
    raw_attrs: Vec<AttributeDescJson>,
    program_name: &str,
    seen: &mut HashSet<String>,
) -> Result<Vec<ValidatedAttribute>, Error> {
    let mut out = Vec::with_capacity(raw_attrs.len());
    for a in raw_attrs {
        if a.name.is_empty() {
            return Err(Error::invalid_argument(format!("program '{program_name}' has an empty attribute name")));
        }
        if !seen.insert(a.name.clone()) {
            return Err(Error::invalid_argument(format!(
                "program '{program_name}' has duplicate attribute '{}'",
                a.name
            )));
        }
        let format = json_to_attribute_format(a.format);
        let variants = validate_variants(a.variants, "attribute.variants")?;
        out.push(ValidatedAttribute { name: a.name, format, variants });
    }
    Ok(out)
}

fn validate_program(desc: ProgramDescJson) -> Result<ValidatedProgram, Error> {
    if desc.name.is_empty() {
        return Err(Error::invalid_argument("program.name must not be empty"));
    }
    let name = desc.name;
    let paint_params = desc.paint_params.map(to_stages);
    let projection = to_projection(desc.projection);

    let mut buffers = Vec::with_capacity(desc.buffers.len());
    let mut seen_buffer_ids = HashSet::default();
    let mut seen_buffer_names = HashSet::default();
    let mut blocks_by_name: HashMap<String, ValidatedBlock> = HashMap::default();

    for (idx, b) in desc.buffers.into_iter().enumerate() {
        if b.name.is_empty() {
            return Err(Error::invalid_argument(format!("program '{name}' buffer[{idx}] name must not be empty")));
        }
        if !seen_buffer_names.insert(b.name.clone()) {
            return Err(Error::invalid_argument(format!("program '{name}' has duplicate buffer name '{}'", b.name)));
        }
        let stages = to_stages(b.stages);
        let variants = validate_variants(b.variants, "buffer.variants")?;

        let (id, kind) = match b.kind {
            BufferKindJson::Uniform => {
                let slot = b.slot as usize;
                if slot >= UNIFORM_SLOTS {
                    return Err(Error::invalid_argument(format!(
                        "uniform buffer '{}' slot {slot} exceeds maximum ({UNIFORM_SLOTS})",
                        b.name
                    )));
                }
                let block = validate_block(b.block, &b.name)?;
                (FIRST_UNIFORM_ID + slot, ValidatedBufferKind::Uniform(block))
            }
            BufferKindJson::DrawUniform => {
                let block = validate_block(b.block, &b.name)?;
                (stages.id(), ValidatedBufferKind::DrawUniform(block))
            }
            BufferKindJson::Storage => {
                let block = validate_block(b.block, &b.name)?;
                let stride = if b.storage_stride == 0 { block.size } else { b.storage_stride as usize };
                if stride < block.size || !stride.is_multiple_of(16) {
                    return Err(Error::invalid_argument(format!(
                        "storage buffer '{}' stride ({stride}) must be >= block byte_size ({}) and a multiple of 16",
                        b.name, block.size
                    )));
                }
                (stages.id(), ValidatedBufferKind::Storage { block, stride })
            }
            BufferKindJson::VerticesUint | BufferKindJson::VerticesFloat => {
                let slot = b.slot as usize;
                if slot >= VERTICES_SLOTS {
                    return Err(Error::invalid_argument(format!(
                        "vertex storage buffer '{}' slot {slot} exceeds maximum ({VERTICES_SLOTS})",
                        b.name
                    )));
                }
                if stages != Stages::Vertex {
                    return Err(Error::invalid_argument(format!(
                        "vertex storage buffer '{}' must use vertex stage only",
                        b.name
                    )));
                }
                if b.block.is_some() {
                    return Err(Error::invalid_argument(format!(
                        "vertex storage buffer '{}' must not declare a block",
                        b.name
                    )));
                }
                let word = if b.kind == BufferKindJson::VerticesUint { VertexWord::Uint } else { VertexWord::Float };
                (FIRST_VERTICES_ID + slot, ValidatedBufferKind::Vertices(word))
            }
        };

        if !seen_buffer_ids.insert(id) {
            return Err(Error::invalid_argument(format!(
                "program '{name}' buffer '{}' collides on binding id {id}",
                b.name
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

        buffers.push(ValidatedBuffer { id, name: b.name, kind, stages, variants });
    }

    let total_attrs = desc.attributes.len().saturating_add(desc.instance_attributes.len());
    if total_attrs > MAX_ATTRIBUTES {
        return Err(Error::invalid_argument(format!(
            "program '{name}' declares {total_attrs} attributes, exceeding maximum ({MAX_ATTRIBUTES})"
        )));
    }
    let mut seen_attrs = HashSet::default();
    let attributes = validate_attributes(desc.attributes, &name, &mut seen_attrs)?;
    let instance_attributes = validate_attributes(desc.instance_attributes, &name, &mut seen_attrs)?;

    if desc.textures.len() > MAX_TEXTURES {
        return Err(Error::invalid_argument(format!(
            "program '{name}' declares {} textures, exceeding maximum ({MAX_TEXTURES})",
            desc.textures.len()
        )));
    }
    let mut textures = Vec::with_capacity(desc.textures.len());
    let mut seen_textures = HashSet::default();
    for t in desc.textures {
        if t.name.is_empty() {
            textures.push(ValidatedTexture {
                name: String::new(),
                read: TextureRead::Filtered,
                stages: Stages::Both,
                variants: ValidatedVariants::All,
            });
            continue;
        }
        if !seen_textures.insert(t.name.clone()) {
            return Err(Error::invalid_argument(format!("program '{name}' has duplicate texture name '{}'", t.name)));
        }
        let read = to_texture_read(t.read);
        let stages = to_stages(t.stages);
        let variants = validate_variants(t.variants, "texture.variants")?;
        textures.push(ValidatedTexture { name: t.name, read, stages, variants });
    }

    let mut properties = Vec::with_capacity(desc.properties.len());
    let mut seen_props = HashSet::default();
    for p_name in desc.properties {
        if p_name.is_empty() {
            return Err(Error::invalid_argument(format!("program '{name}' has an empty property name")));
        }
        if !seen_props.insert(p_name.clone()) {
            return Err(Error::invalid_argument(format!("program '{name}' has duplicate property '{p_name}'")));
        }
        properties.push(p_name);
    }

    let wgsl = if let Some(src) = desc.wgsl {
        if src.vertex.is_empty() && src.fragment.is_empty() {
            return Err(Error::invalid_argument(format!(
                "program '{name}' wgsl source must provide vertex or fragment text"
            )));
        }
        Some(ValidatedWgsl {
            vertex: (!src.vertex.is_empty()).then_some(src.vertex),
            fragment: (!src.fragment.is_empty()).then_some(src.fragment),
            prelude: (!src.prelude.is_empty()).then_some(src.prelude),
        })
    } else {
        None
    };

    let msl = if let Some(src) = desc.msl {
        if src.vertex_main_function.is_empty() || src.fragment_main_function.is_empty() || src.source.is_empty() {
            return Err(Error::invalid_argument(format!(
                "program '{name}' msl source must provide non-empty vertex_main_function, fragment_main_function, and source"
            )));
        }
        Some(ValidatedMsl {
            vertex_main: src.vertex_main_function,
            fragment_main: src.fragment_main_function,
            source: src.source,
            fast_math: src.fast_math,
        })
    } else {
        None
    };

    let glsl = if let Some(src) = desc.glsl {
        if src.vertex.is_empty() || src.fragment.is_empty() {
            return Err(Error::invalid_argument(format!(
                "program '{name}' glsl source must provide non-empty vertex and fragment text"
            )));
        }
        Some(ValidatedGlsl { vertex: src.vertex, fragment: src.fragment })
    } else {
        None
    };

    let glsl_es = if let Some(src) = desc.glsl_es {
        if src.vertex.is_empty() || src.fragment.is_empty() {
            return Err(Error::invalid_argument(format!(
                "program '{name}' glsl_es source must provide non-empty vertex and fragment text"
            )));
        }
        let mut members = Vec::with_capacity(src.member_precisions.len());
        for mp in src.member_precisions {
            let Some(block) = blocks_by_name.get(&mp.block_name) else {
                return Err(Error::invalid_argument(format!(
                    "program '{name}' glsl_es references unknown block '{}'",
                    mp.block_name
                )));
            };
            let precision = to_precision(mp.precision);
            for m_name in &mp.member_names {
                if !block.members.iter().any(|m| m.name == *m_name) {
                    return Err(Error::invalid_argument(format!(
                        "program '{name}' glsl_es references unknown member '{m_name}' on block '{}'",
                        mp.block_name
                    )));
                }
            }
            members.push((mp.block_name, precision, mp.member_names));
        }

        let mut attr_precs = Vec::with_capacity(src.attribute_precisions.len());
        for ap in src.attribute_precisions {
            let precision = to_precision(ap.precision);
            for a_name in &ap.attribute_names {
                if !seen_attrs.contains(a_name) {
                    return Err(Error::invalid_argument(format!(
                        "program '{name}' glsl_es references unknown attribute '{a_name}'"
                    )));
                }
            }
            attr_precs.push((precision, ap.attribute_names));
        }

        for t_name in &src.highp_samplers {
            if !seen_textures.contains(t_name) {
                return Err(Error::invalid_argument(format!(
                    "program '{name}' glsl_es references unknown texture '{t_name}'"
                )));
            }
        }

        Some(ValidatedGlslEs {
            vertex: src.vertex,
            fragment: src.fragment,
            members,
            attributes: attr_precs,
            highp_samplers: src.highp_samplers,
        })
    } else {
        None
    };

    Ok(ValidatedProgram {
        name,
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
        clip_layer_depth: false,
        attributes: leak_slice(attributes),
        instance_attributes: leak_slice(instance_attributes),
        textures: leak_slice(textures),
        properties: leak_slice(properties),
        sources,
    }))
}

pub(crate) fn create_program(owner: HandleOwner, req: &[u8]) -> Result<HostReply, Error> {
    let desc: ProgramDescJson = decode_json(req).map_err(abi_error)?;
    let validated = validate_program(desc)?;
    let program = leak_program(validated);
    let handle = next_handle();
    GLOBAL_HANDLES.lock().programs.insert(owner, handle, program);
    Ok(HostReply::reply(pod::encode_u64(handle).to_vec()))
}

pub(crate) fn release_program(owner: HandleOwner, handle: u64) -> HostReply {
    if handle != 0 {
        let _ = GLOBAL_HANDLES.lock().programs.remove(owner, handle);
    }
    HostReply::empty()
}

pub(crate) fn buffer_id(owner: HandleOwner, handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let program = resolve(owner, handle)?;
    let NameReq { name } = decode_wire(req).map_err(abi_error)?;
    for buf in program.buffers {
        if buf.name == name {
            return HostReply::wire(&U32Reply { value: buf.id as u32 });
        }
    }
    Err(Error::new(ErrorKind::NotFound, format!("program '{}' has no buffer named '{name}'", program.name)))
}

pub(crate) fn texture_slot(owner: HandleOwner, handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let program = resolve(owner, handle)?;
    let NameReq { name } = decode_wire(req).map_err(abi_error)?;
    for (slot, tex) in program.textures.iter().enumerate() {
        if !tex.is_unused() && tex.name == name {
            return HostReply::wire(&U32Reply { value: slot as u32 });
        }
    }
    Err(Error::new(ErrorKind::NotFound, format!("program '{}' has no texture named '{name}'", program.name)))
}
