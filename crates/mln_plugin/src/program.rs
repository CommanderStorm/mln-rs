//! Shader program descriptors and RAII program handles over `plugin_layer.h`.

use crate::error::{Result, check_diagnostic, check_status, new_diagnostic};
use crate::sys;

/// Which shader stages read a buffer, paint parameters, or texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShaderStages {
    Vertex,
    Fragment,
    Both,
}

impl ShaderStages {
    #[must_use]
    pub const fn to_raw(self) -> sys::mln_plugin_shader_stages {
        match self {
            Self::Vertex => sys::MLN_PLUGIN_SHADER_STAGES_VERTEX,
            Self::Fragment => sys::MLN_PLUGIN_SHADER_STAGES_FRAGMENT,
            Self::Both => sys::MLN_PLUGIN_SHADER_STAGES_BOTH,
        }
    }
}

/// How a shader program receives its tile/frame projection uniforms.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProjectionMode {
    #[default]
    None,
    PerDraw,
    Own,
}

impl ProjectionMode {
    #[must_use]
    pub const fn to_raw(self) -> sys::mln_plugin_projection_mode {
        match self {
            Self::None => sys::MLN_PLUGIN_PROJECTION_MODE_NONE,
            Self::PerDraw => sys::MLN_PLUGIN_PROJECTION_MODE_PER_DRAW,
            Self::Own => sys::MLN_PLUGIN_PROJECTION_MODE_OWN,
        }
    }
}

/// Which compiled shader variants include a buffer, attribute, or texture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Variants<'a> {
    #[default]
    All,
    Standing,
    PerVertex,
    Defined(&'a str),
}

impl Variants<'_> {
    #[must_use]
    pub(crate) const fn to_raw(self) -> (sys::mln_plugin_variants_kind, sys::mln_buffer_view) {
        match self {
            Self::All => (sys::MLN_PLUGIN_VARIANTS_ALL, sys::mln_buffer_view::empty()),
            Self::Standing => (sys::MLN_PLUGIN_VARIANTS_STANDING, sys::mln_buffer_view::empty()),
            Self::PerVertex => (sys::MLN_PLUGIN_VARIANTS_PER_VERTEX, sys::mln_buffer_view::empty()),
            Self::Defined(name) => (sys::MLN_PLUGIN_VARIANTS_DEFINED, sys::mln_buffer_view::from_str(name)),
        }
    }
}

/// Member type inside a shader uniform or storage block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockMemberType {
    Float,
    Int,
    Uint,
    Vec2,
    Vec3,
    Vec4,
    Mat4,
    Vec4Array(u32),
}

impl BlockMemberType {
    #[must_use]
    const fn to_raw(self) -> (sys::mln_plugin_block_member_type, u32) {
        match self {
            Self::Float => (sys::MLN_PLUGIN_BLOCK_MEMBER_FLOAT, 0),
            Self::Int => (sys::MLN_PLUGIN_BLOCK_MEMBER_INT, 0),
            Self::Uint => (sys::MLN_PLUGIN_BLOCK_MEMBER_UINT, 0),
            Self::Vec2 => (sys::MLN_PLUGIN_BLOCK_MEMBER_VEC2, 0),
            Self::Vec3 => (sys::MLN_PLUGIN_BLOCK_MEMBER_VEC3, 0),
            Self::Vec4 => (sys::MLN_PLUGIN_BLOCK_MEMBER_VEC4, 0),
            Self::Mat4 => (sys::MLN_PLUGIN_BLOCK_MEMBER_MAT4, 0),
            Self::Vec4Array(len) => (sys::MLN_PLUGIN_BLOCK_MEMBER_VEC4_ARRAY, len),
        }
    }
}

/// Field description inside a [`BlockDesc`].
#[derive(Clone, Copy, Debug)]
pub struct BlockMember<'a> {
    pub name: &'a str,
    pub ty: BlockMemberType,
    pub offset: u32,
}

impl<'a> BlockMember<'a> {
    #[must_use]
    pub const fn new(name: &'a str, ty: BlockMemberType, offset: u32) -> Self {
        Self { name, ty, offset }
    }
}

/// Std140/std430 buffer block layout description.
#[derive(Clone, Copy, Debug)]
pub struct BlockDesc<'a> {
    pub name: &'a str,
    pub byte_size: u32,
    pub members: &'a [BlockMember<'a>],
}

/// Binding kind for a shader buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BufferKind {
    Uniform,
    DrawUniform,
    Storage,
    VerticesUint,
    VerticesFloat,
}

impl BufferKind {
    #[must_use]
    const fn to_raw(self) -> sys::mln_plugin_buffer_kind {
        match self {
            Self::Uniform => sys::MLN_PLUGIN_BUFFER_KIND_UNIFORM,
            Self::DrawUniform => sys::MLN_PLUGIN_BUFFER_KIND_DRAW_UNIFORM,
            Self::Storage => sys::MLN_PLUGIN_BUFFER_KIND_STORAGE,
            Self::VerticesUint => sys::MLN_PLUGIN_BUFFER_KIND_VERTICES_UINT,
            Self::VerticesFloat => sys::MLN_PLUGIN_BUFFER_KIND_VERTICES_FLOAT,
        }
    }
}

/// Descriptor for one uniform, storage, or vertex-data buffer declared by a program.
#[derive(Clone, Copy, Debug)]
pub struct BufferDesc<'a> {
    pub name: &'a str,
    pub kind: BufferKind,
    pub slot: u32,
    pub stages: ShaderStages,
    pub variants: Variants<'a>,
    pub block: Option<BlockDesc<'a>>,
    pub storage_stride: u32,
}

/// Vertex or instance attribute data format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttributeFormat {
    Byte,
    Byte2,
    Byte3,
    Byte4,
    UByte,
    UByte2,
    UByte3,
    UByte4,
    Short,
    Short2,
    Short3,
    Short4,
    UShort,
    UShort2,
    UShort3,
    UShort4,
    Int,
    Int2,
    Int3,
    Int4,
    UInt,
    UInt2,
    UInt3,
    UInt4,
    Float,
    Float2,
    Float3,
    Float4,
    UByte4Normalized,
}

impl AttributeFormat {
    #[must_use]
    pub const fn to_raw(self) -> sys::mln_plugin_attribute_format {
        match self {
            Self::Byte => sys::MLN_PLUGIN_ATTRIBUTE_BYTE,
            Self::Byte2 => sys::MLN_PLUGIN_ATTRIBUTE_BYTE2,
            Self::Byte3 => sys::MLN_PLUGIN_ATTRIBUTE_BYTE3,
            Self::Byte4 => sys::MLN_PLUGIN_ATTRIBUTE_BYTE4,
            Self::UByte => sys::MLN_PLUGIN_ATTRIBUTE_UBYTE,
            Self::UByte2 => sys::MLN_PLUGIN_ATTRIBUTE_UBYTE2,
            Self::UByte3 => sys::MLN_PLUGIN_ATTRIBUTE_UBYTE3,
            Self::UByte4 => sys::MLN_PLUGIN_ATTRIBUTE_UBYTE4,
            Self::Short => sys::MLN_PLUGIN_ATTRIBUTE_SHORT,
            Self::Short2 => sys::MLN_PLUGIN_ATTRIBUTE_SHORT2,
            Self::Short3 => sys::MLN_PLUGIN_ATTRIBUTE_SHORT3,
            Self::Short4 => sys::MLN_PLUGIN_ATTRIBUTE_SHORT4,
            Self::UShort => sys::MLN_PLUGIN_ATTRIBUTE_USHORT,
            Self::UShort2 => sys::MLN_PLUGIN_ATTRIBUTE_USHORT2,
            Self::UShort3 => sys::MLN_PLUGIN_ATTRIBUTE_USHORT3,
            Self::UShort4 => sys::MLN_PLUGIN_ATTRIBUTE_USHORT4,
            Self::Int => sys::MLN_PLUGIN_ATTRIBUTE_INT,
            Self::Int2 => sys::MLN_PLUGIN_ATTRIBUTE_INT2,
            Self::Int3 => sys::MLN_PLUGIN_ATTRIBUTE_INT3,
            Self::Int4 => sys::MLN_PLUGIN_ATTRIBUTE_INT4,
            Self::UInt => sys::MLN_PLUGIN_ATTRIBUTE_UINT,
            Self::UInt2 => sys::MLN_PLUGIN_ATTRIBUTE_UINT2,
            Self::UInt3 => sys::MLN_PLUGIN_ATTRIBUTE_UINT3,
            Self::UInt4 => sys::MLN_PLUGIN_ATTRIBUTE_UINT4,
            Self::Float => sys::MLN_PLUGIN_ATTRIBUTE_FLOAT,
            Self::Float2 => sys::MLN_PLUGIN_ATTRIBUTE_FLOAT2,
            Self::Float3 => sys::MLN_PLUGIN_ATTRIBUTE_FLOAT3,
            Self::Float4 => sys::MLN_PLUGIN_ATTRIBUTE_FLOAT4,
            Self::UByte4Normalized => sys::MLN_PLUGIN_ATTRIBUTE_UBYTE4_NORMALIZED,
        }
    }
}

/// Vertex or instance attribute declared by a program.
#[derive(Clone, Copy, Debug)]
pub struct AttributeDesc<'a> {
    pub name: &'a str,
    pub format: AttributeFormat,
    pub variants: Variants<'a>,
}

impl<'a> AttributeDesc<'a> {
    #[must_use]
    pub const fn new(name: &'a str, format: AttributeFormat) -> Self {
        Self { name, format, variants: Variants::All }
    }

    #[must_use]
    pub const fn standing(name: &'a str, format: AttributeFormat) -> Self {
        Self { name, format, variants: Variants::Standing }
    }
}

/// How a shader samples a texture binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextureRead {
    Filtered,
    Unfiltered,
    Texels,
}

impl TextureRead {
    #[must_use]
    const fn to_raw(self) -> sys::mln_plugin_texture_read {
        match self {
            Self::Filtered => sys::MLN_PLUGIN_TEXTURE_READ_FILTERED,
            Self::Unfiltered => sys::MLN_PLUGIN_TEXTURE_READ_UNFILTERED,
            Self::Texels => sys::MLN_PLUGIN_TEXTURE_READ_TEXELS,
        }
    }
}

/// Texture binding slot declared by a program.
///
/// Use [`TextureDesc::UNUSED`] for an unoccupied slot to keep binding indices
/// aligned with shader source declarations.
#[derive(Clone, Copy, Debug)]
pub struct TextureDesc<'a> {
    pub name: &'a str,
    pub read: TextureRead,
    pub stages: ShaderStages,
    pub variants: Variants<'a>,
}

impl TextureDesc<'_> {
    /// Placeholder for an unused texture slot.
    pub const UNUSED: Self =
        Self { name: "", read: TextureRead::Filtered, stages: ShaderStages::Fragment, variants: Variants::All };
}

/// GLSL ES precision qualifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlslPrecision {
    Low,
    Medium,
    High,
}

impl GlslPrecision {
    #[must_use]
    const fn to_raw(self) -> sys::mln_plugin_glsl_precision {
        match self {
            Self::Low => sys::MLN_PLUGIN_GLSL_PRECISION_LOW,
            Self::Medium => sys::MLN_PLUGIN_GLSL_PRECISION_MEDIUM,
            Self::High => sys::MLN_PLUGIN_GLSL_PRECISION_HIGH,
        }
    }
}

/// WGSL shader source strings.
#[derive(Clone, Copy, Debug)]
pub struct WgslSource<'a> {
    pub vertex: &'a str,
    pub fragment: &'a str,
    pub prelude: &'a str,
}

/// Metal Shading Language source strings.
#[derive(Clone, Copy, Debug)]
pub struct MslSource<'a> {
    pub vertex_main_function: &'a str,
    pub fragment_main_function: &'a str,
    pub source: &'a str,
    pub fast_math: bool,
}

/// Vulkan GLSL 450 shader source strings.
#[derive(Clone, Copy, Debug)]
pub struct GlslSource<'a> {
    pub vertex: &'a str,
    pub fragment: &'a str,
}

/// GLSL ES precision override for members of a uniform block.
#[derive(Clone, Copy, Debug)]
pub struct GlslEsMemberPrecision<'a> {
    pub block_name: &'a str,
    pub precision: GlslPrecision,
    pub member_names: &'a [&'a str],
}

/// GLSL ES precision override for vertex attributes.
#[derive(Clone, Copy, Debug)]
pub struct GlslEsAttributePrecision<'a> {
    pub precision: GlslPrecision,
    pub attribute_names: &'a [&'a str],
}

/// GLSL ES 3.00 shader source strings and precision overrides.
#[derive(Clone, Copy, Debug)]
pub struct GlslEsSource<'a> {
    pub vertex: &'a str,
    pub fragment: &'a str,
    pub member_precisions: &'a [GlslEsMemberPrecision<'a>],
    pub attribute_precisions: &'a [GlslEsAttributePrecision<'a>],
    pub highp_samplers: &'a [&'a str],
}

/// Complete multi-backend shader program descriptor.
#[derive(Clone, Copy, Debug)]
pub struct ProgramDesc<'a> {
    pub name: &'a str,
    pub buffers: &'a [BufferDesc<'a>],
    pub paint_params: Option<ShaderStages>,
    pub projection: ProjectionMode,
    pub attributes: &'a [AttributeDesc<'a>],
    pub instance_attributes: &'a [AttributeDesc<'a>],
    pub textures: &'a [TextureDesc<'a>],
    pub properties: &'a [&'a str],
    pub wgsl: Option<WgslSource<'a>>,
    pub msl: Option<MslSource<'a>>,
    pub glsl: Option<GlslSource<'a>>,
    pub glsl_es: Option<GlslEsSource<'a>>,
}

/// Owned handle to a validated host shader program (`mln_plugin_program`).
#[derive(Debug)]
pub struct Program {
    raw: sys::mln_plugin_program,
}

// `mln_plugin_program` is an immutable handle in the host's synchronized handle table.
unsafe impl Send for Program {}
unsafe impl Sync for Program {}

impl Program {
    /// Registers a shader program description with the host and returns an owned handle.
    pub fn create(desc: &ProgramDesc<'_>) -> Result<Self> {
        let mut block_members_storage: Vec<Vec<sys::mln_plugin_block_member>> = Vec::with_capacity(desc.buffers.len());
        let mut block_descs: Vec<Option<sys::mln_plugin_block_desc>> = Vec::with_capacity(desc.buffers.len());
        for buf in desc.buffers {
            if let Some(block) = buf.block {
                let members: Vec<sys::mln_plugin_block_member> = block
                    .members
                    .iter()
                    .map(|m| {
                        let (type_, array_length) = m.ty.to_raw();
                        sys::mln_plugin_block_member {
                            name: sys::mln_buffer_view::from_str(m.name),
                            type_,
                            array_length,
                            offset: m.offset,
                        }
                    })
                    .collect();
                block_members_storage.push(members);
                let Some(stored) = block_members_storage.last() else {
                    block_descs.push(None);
                    continue;
                };
                block_descs.push(Some(sys::mln_plugin_block_desc {
                    size: size_of::<sys::mln_plugin_block_desc>() as u32,
                    name: sys::mln_buffer_view::from_str(block.name),
                    byte_size: block.byte_size,
                    members: if stored.is_empty() { core::ptr::null() } else { stored.as_ptr() },
                    member_count: stored.len(),
                }));
            } else {
                block_descs.push(None);
            }
        }

        let raw_buffers: Vec<sys::mln_plugin_buffer_desc> = desc
            .buffers
            .iter()
            .zip(block_descs.iter())
            .map(|(buf, block)| {
                let (variants, variant_define) = buf.variants.to_raw();
                sys::mln_plugin_buffer_desc {
                    size: size_of::<sys::mln_plugin_buffer_desc>() as u32,
                    name: sys::mln_buffer_view::from_str(buf.name),
                    kind: buf.kind.to_raw(),
                    slot: buf.slot,
                    stages: buf.stages.to_raw(),
                    variants,
                    variant_define,
                    block: block.as_ref().map_or(core::ptr::null(), core::ptr::from_ref),
                    storage_stride: buf.storage_stride,
                }
            })
            .collect();

        let raw_attrs: Vec<sys::mln_plugin_attribute_desc> = desc
            .attributes
            .iter()
            .map(|a| {
                let (variants, variant_define) = a.variants.to_raw();
                sys::mln_plugin_attribute_desc {
                    size: size_of::<sys::mln_plugin_attribute_desc>() as u32,
                    name: sys::mln_buffer_view::from_str(a.name),
                    format: a.format.to_raw(),
                    variants,
                    variant_define,
                }
            })
            .collect();

        let raw_inst_attrs: Vec<sys::mln_plugin_attribute_desc> = desc
            .instance_attributes
            .iter()
            .map(|a| {
                let (variants, variant_define) = a.variants.to_raw();
                sys::mln_plugin_attribute_desc {
                    size: size_of::<sys::mln_plugin_attribute_desc>() as u32,
                    name: sys::mln_buffer_view::from_str(a.name),
                    format: a.format.to_raw(),
                    variants,
                    variant_define,
                }
            })
            .collect();

        let raw_textures: Vec<sys::mln_plugin_texture_desc> = desc
            .textures
            .iter()
            .map(|t| {
                let (variants, variant_define) = t.variants.to_raw();
                sys::mln_plugin_texture_desc {
                    size: size_of::<sys::mln_plugin_texture_desc>() as u32,
                    name: sys::mln_buffer_view::from_str(t.name),
                    read: t.read.to_raw(),
                    stages: t.stages.to_raw(),
                    variants,
                    variant_define,
                }
            })
            .collect();

        let raw_props: Vec<sys::mln_buffer_view> =
            desc.properties.iter().map(|p| sys::mln_buffer_view::from_str(p)).collect();

        let raw_wgsl = desc.wgsl.map(|w| sys::mln_plugin_wgsl_source {
            size: size_of::<sys::mln_plugin_wgsl_source>() as u32,
            vertex: sys::mln_buffer_view::from_str(w.vertex),
            fragment: sys::mln_buffer_view::from_str(w.fragment),
            prelude: sys::mln_buffer_view::from_str(w.prelude),
        });

        let raw_msl = desc.msl.map(|m| sys::mln_plugin_msl_source {
            size: size_of::<sys::mln_plugin_msl_source>() as u32,
            vertex_main_function: sys::mln_buffer_view::from_str(m.vertex_main_function),
            fragment_main_function: sys::mln_buffer_view::from_str(m.fragment_main_function),
            source: sys::mln_buffer_view::from_str(m.source),
            fast_math: m.fast_math,
        });

        let raw_glsl = desc.glsl.map(|g| sys::mln_plugin_glsl_source {
            size: size_of::<sys::mln_plugin_glsl_source>() as u32,
            vertex: sys::mln_buffer_view::from_str(g.vertex),
            fragment: sys::mln_buffer_view::from_str(g.fragment),
        });

        let mut es_member_names: Vec<Vec<sys::mln_buffer_view>> = Vec::new();
        let mut es_member_precs: Vec<sys::mln_plugin_glsl_es_member_precision> = Vec::new();
        let mut es_attr_names: Vec<Vec<sys::mln_buffer_view>> = Vec::new();
        let mut es_attr_precs: Vec<sys::mln_plugin_glsl_es_attribute_precision> = Vec::new();
        let mut es_highp: Vec<sys::mln_buffer_view> = Vec::new();
        let raw_glsl_es = desc.glsl_es.map(|g| {
            for mp in g.member_precisions {
                let names: Vec<sys::mln_buffer_view> =
                    mp.member_names.iter().map(|n| sys::mln_buffer_view::from_str(n)).collect();
                es_member_names.push(names);
            }
            for (mp, stored) in g.member_precisions.iter().zip(es_member_names.iter()) {
                es_member_precs.push(sys::mln_plugin_glsl_es_member_precision {
                    block_name: sys::mln_buffer_view::from_str(mp.block_name),
                    precision: mp.precision.to_raw(),
                    member_names: if stored.is_empty() { core::ptr::null() } else { stored.as_ptr() },
                    member_count: stored.len(),
                });
            }
            for ap in g.attribute_precisions {
                let names: Vec<sys::mln_buffer_view> =
                    ap.attribute_names.iter().map(|n| sys::mln_buffer_view::from_str(n)).collect();
                es_attr_names.push(names);
            }
            for (ap, stored) in g.attribute_precisions.iter().zip(es_attr_names.iter()) {
                es_attr_precs.push(sys::mln_plugin_glsl_es_attribute_precision {
                    precision: ap.precision.to_raw(),
                    attribute_names: if stored.is_empty() { core::ptr::null() } else { stored.as_ptr() },
                    attribute_count: stored.len(),
                });
            }
            es_highp.extend(g.highp_samplers.iter().map(|s| sys::mln_buffer_view::from_str(s)));
            sys::mln_plugin_glsl_es_source {
                size: size_of::<sys::mln_plugin_glsl_es_source>() as u32,
                vertex: sys::mln_buffer_view::from_str(g.vertex),
                fragment: sys::mln_buffer_view::from_str(g.fragment),
                member_precisions: if es_member_precs.is_empty() {
                    core::ptr::null()
                } else {
                    es_member_precs.as_ptr()
                },
                member_precision_count: es_member_precs.len(),
                attribute_precisions: if es_attr_precs.is_empty() { core::ptr::null() } else { es_attr_precs.as_ptr() },
                attribute_precision_count: es_attr_precs.len(),
                highp_samplers: if es_highp.is_empty() { core::ptr::null() } else { es_highp.as_ptr() },
                highp_sampler_count: es_highp.len(),
            }
        });

        let raw_desc = sys::mln_plugin_program_desc {
            size: size_of::<sys::mln_plugin_program_desc>() as u32,
            name: sys::mln_buffer_view::from_str(desc.name),
            buffers: if raw_buffers.is_empty() { core::ptr::null() } else { raw_buffers.as_ptr() },
            buffer_count: raw_buffers.len(),
            has_paint_params: desc.paint_params.is_some(),
            paint_params_stages: desc.paint_params.map_or(0, ShaderStages::to_raw),
            projection: desc.projection.to_raw(),
            attributes: if raw_attrs.is_empty() { core::ptr::null() } else { raw_attrs.as_ptr() },
            attribute_count: raw_attrs.len(),
            instance_attributes: if raw_inst_attrs.is_empty() { core::ptr::null() } else { raw_inst_attrs.as_ptr() },
            instance_attribute_count: raw_inst_attrs.len(),
            textures: if raw_textures.is_empty() { core::ptr::null() } else { raw_textures.as_ptr() },
            texture_count: raw_textures.len(),
            properties: if raw_props.is_empty() { core::ptr::null() } else { raw_props.as_ptr() },
            property_count: raw_props.len(),
            wgsl: raw_wgsl.as_ref().map_or(core::ptr::null(), core::ptr::from_ref),
            msl: raw_msl.as_ref().map_or(core::ptr::null(), core::ptr::from_ref),
            glsl: raw_glsl.as_ref().map_or(core::ptr::null(), core::ptr::from_ref),
            glsl_es: raw_glsl_es.as_ref().map_or(core::ptr::null(), core::ptr::from_ref),
        };

        let mut out_program: sys::mln_plugin_program = sys::MLN_HANDLE_NULL;
        let mut diag = new_diagnostic();
        // SAFETY: All borrowed buffers and slices inside `raw_desc` live through this call.
        let status =
            unsafe { sys::mln_plugin_program_create(&raw const raw_desc, &raw mut out_program, &raw mut diag) };
        check_diagnostic(status, &diag)?;
        Ok(Self { raw: out_program })
    }

    /// Raw C handle value (`mln_plugin_program`).
    #[must_use]
    pub const fn raw(&self) -> sys::mln_plugin_program {
        self.raw
    }

    /// Looks up the texture binding slot for `name`.
    pub fn texture_slot(&self, name: &str) -> Result<u32> {
        let mut slot = 0u32;
        // SAFETY: `self.raw` is a live program handle and `slot` is writable.
        let status = unsafe {
            sys::mln_plugin_program_texture_slot(self.raw, sys::mln_buffer_view::from_str(name), &raw mut slot)
        };
        check_status(status)?;
        Ok(slot)
    }

    /// Looks up the buffer binding ID for `name`.
    pub fn buffer_id(&self, name: &str) -> Result<u32> {
        let mut id = 0u32;
        // SAFETY: `self.raw` is a live program handle and `id` is writable.
        let status =
            unsafe { sys::mln_plugin_program_buffer_id(self.raw, sys::mln_buffer_view::from_str(name), &raw mut id) };
        check_status(status)?;
        Ok(id)
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        if self.raw != sys::MLN_HANDLE_NULL {
            // SAFETY: `self.raw` is exclusively owned by this `Program`.
            unsafe { sys::mln_plugin_program_release(self.raw) };
        }
    }
}
