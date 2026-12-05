//! Pure-Rust, panic-free binary glTF 2.0 (`.glb`) parser and mesh baker.
//!
//! Treats all input bytes as untrusted: every length, offset, index, node
//! hierarchy edge, and allocation is bounds-checked and capped.

use std::collections::BTreeMap;

use glam::{Mat3, Mat4, Quat, Vec2, Vec3};
use mln_plugin::{Error, Result};
use serde_json::Value;

use crate::wire::{
    ALPHA_MODE_BLEND, ALPHA_MODE_MASK, ALPHA_MODE_OPAQUE, DecodedPrimitive, ModelVertex, NO_IMAGE, SAMPLER_CLAMP_U,
    SAMPLER_CLAMP_V, SAMPLER_NEAREST,
};

const GLB_MAGIC: u32 = 0x4654_6C67; // "glTF"
const GLB_VERSION: u32 = 2;
const CHUNK_JSON: u32 = 0x4E4F_534A; // "JSON"
const CHUNK_BIN: u32 = 0x004E_4942; // "BIN\0"

/// Maximum total `.glb` payload accepted (64 MiB).
pub(crate) const MAX_GLB_BYTES: usize = 64 * 1024 * 1024;
/// Maximum JSON chunk length accepted (16 MiB).
pub(crate) const MAX_JSON_BYTES: usize = 16 * 1024 * 1024;
/// Maximum scene-graph nesting depth.
pub(crate) const MAX_NODE_DEPTH: usize = 128;
/// Maximum baked vertices per model.
pub(crate) const MAX_MODEL_VERTICES: usize = 200_000;
/// Maximum baked triangle indices per model (200k triangles).
pub(crate) const MAX_MODEL_INDICES: usize = 600_000;
/// Maximum emitted draw primitives per model (after `u16` splitting).
pub(crate) const MAX_MODEL_PRIMITIVES: usize = 256;
/// Maximum distinct embedded images decoded per model.
pub(crate) const MAX_MODEL_IMAGES: usize = 64;
/// Maximum vertices per primitive chunk so every `u16` index stays `< 0xFFFF`.
const MAX_CHUNK_VERTICES: usize = u16::MAX as usize;

/// Supported `extensionsRequired` entries.
const SUPPORTED_EXTENSIONS: &[&str] = &["KHR_mesh_quantization", "KHR_materials_unlit"];

/// Result of parsing and baking one `.glb` file on a worker.
#[derive(Debug)]
pub(crate) struct DecodedModel<'a> {
    pub(crate) vertices: Vec<ModelVertex>,
    pub(crate) indices: Vec<u16>,
    pub(crate) primitives: Vec<DecodedPrimitive>,
    /// Deduplicated encoded image slices (PNG/JPEG/WebP) referencing the BIN chunk.
    pub(crate) images: Vec<&'a [u8]>,
}

/// Parses a binary glTF 2.0 (`.glb`) buffer and bakes the default scene's node
/// hierarchy into draw-ready geometry and embedded image slices.
pub(crate) fn parse_glb(bytes: &[u8]) -> Result<DecodedModel<'_>> {
    if bytes.len() > MAX_GLB_BYTES {
        return Err(Error::invalid_argument(format!(
            "GLB payload ({} bytes) exceeds maximum ({MAX_GLB_BYTES} bytes)",
            bytes.len()
        )));
    }
    if bytes.len() < 12 {
        return Err(Error::invalid_argument("GLB header truncated (fewer than 12 bytes)"));
    }

    let magic = read_u32_le(bytes, 0)?;
    if magic != GLB_MAGIC {
        return Err(Error::invalid_argument("invalid GLB magic (expected 'glTF')"));
    }
    let version = read_u32_le(bytes, 4)?;
    if version != GLB_VERSION {
        return Err(Error::invalid_argument(format!("unsupported GLB version {version} (expected 2)")));
    }
    let declared_len = read_u32_le(bytes, 8)? as usize;
    if declared_len < 12 || declared_len > bytes.len() {
        return Err(Error::invalid_argument(format!(
            "invalid GLB declared length {declared_len} for {} byte input",
            bytes.len()
        )));
    }
    let payload = &bytes[..declared_len];

    // Parse GLB chunks: chunk 0 must be JSON; optional BIN chunk follows;
    // unknown chunks are skipped per glTF 2.0 §4.4.3.2.
    let mut offset = 12usize;
    let mut json_chunk: Option<&[u8]> = None;
    let mut bin_chunk: Option<&[u8]> = None;
    let mut chunk_index = 0usize;

    while offset < payload.len() {
        let header_end = offset.checked_add(8).ok_or_else(|| Error::invalid_argument("GLB chunk offset overflow"))?;
        if header_end > payload.len() {
            return Err(Error::invalid_argument("truncated GLB chunk header"));
        }
        let chunk_len = read_u32_le(payload, offset)? as usize;
        let chunk_type = read_u32_le(payload, offset + 4)?;
        let data_end =
            header_end.checked_add(chunk_len).ok_or_else(|| Error::invalid_argument("GLB chunk length overflow"))?;
        if data_end > payload.len() {
            return Err(Error::invalid_argument("GLB chunk extends past end of file"));
        }
        let chunk_data = &payload[header_end..data_end];
        if chunk_index == 0 {
            if chunk_type != CHUNK_JSON {
                return Err(Error::invalid_argument("first GLB chunk must be JSON"));
            }
            if chunk_len > MAX_JSON_BYTES {
                return Err(Error::invalid_argument("GLB JSON chunk exceeds size limit"));
            }
            json_chunk = Some(chunk_data);
        } else if chunk_type == CHUNK_BIN && bin_chunk.is_none() {
            bin_chunk = Some(chunk_data);
        }
        offset = data_end;
        chunk_index += 1;
    }

    let json_bytes = json_chunk.ok_or_else(|| Error::invalid_argument("GLB missing JSON chunk"))?;
    let doc: Value = serde_json::from_slice(json_bytes)
        .map_err(|e| Error::invalid_argument(format!("invalid glTF JSON chunk: {e}")))?;
    let root = doc.as_object().ok_or_else(|| Error::invalid_argument("glTF JSON root must be an object"))?;

    validate_asset_and_extensions(root)?;

    let ctx = GltfDoc {
        root,
        bin: bin_chunk.unwrap_or(&[]),
        buffer_views: parse_buffer_views(root, bin_chunk)?,
        accessors: parse_accessors(root)?,
    };

    ctx.bake()
}

fn validate_asset_and_extensions(root: &serde_json::Map<String, Value>) -> Result<()> {
    let asset = root
        .get("asset")
        .and_then(Value::as_object)
        .ok_or_else(|| Error::invalid_argument("glTF missing 'asset' object"))?;
    let version = asset
        .get("version")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::invalid_argument("glTF missing 'asset.version' string"))?;
    if !version.starts_with("2.") {
        return Err(Error::invalid_argument(format!("unsupported glTF asset version '{version}' (expected 2.x)")));
    }

    if let Some(required) = root.get("extensionsRequired") {
        let arr =
            required.as_array().ok_or_else(|| Error::invalid_argument("glTF 'extensionsRequired' must be an array"))?;
        for item in arr {
            let ext = item
                .as_str()
                .ok_or_else(|| Error::invalid_argument("glTF 'extensionsRequired' entry must be a string"))?;
            if !SUPPORTED_EXTENSIONS.contains(&ext) {
                return Err(Error::invalid_argument(format!("unsupported required glTF extension '{ext}'")));
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
struct BufferView {
    byte_offset: usize,
    byte_length: usize,
    byte_stride: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ComponentType {
    I8,
    U8,
    I16,
    U16,
    U32,
    F32,
}

impl ComponentType {
    fn from_gltf(code: u64) -> Result<Self> {
        match code {
            5120 => Ok(Self::I8),
            5121 => Ok(Self::U8),
            5122 => Ok(Self::I16),
            5123 => Ok(Self::U16),
            5125 => Ok(Self::U32),
            5126 => Ok(Self::F32),
            other => Err(Error::invalid_argument(format!("unsupported accessor componentType {other}"))),
        }
    }

    const fn byte_size(self) -> usize {
        match self {
            Self::I8 | Self::U8 => 1,
            Self::I16 | Self::U16 => 2,
            Self::U32 | Self::F32 => 4,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AccessorType {
    Scalar,
    Vec2,
    Vec3,
    Vec4,
    Mat2,
    Mat3,
    Mat4,
}

impl AccessorType {
    fn from_gltf(s: &str) -> Result<Self> {
        match s {
            "SCALAR" => Ok(Self::Scalar),
            "VEC2" => Ok(Self::Vec2),
            "VEC3" => Ok(Self::Vec3),
            "VEC4" => Ok(Self::Vec4),
            "MAT2" => Ok(Self::Mat2),
            "MAT3" => Ok(Self::Mat3),
            "MAT4" => Ok(Self::Mat4),
            other => Err(Error::invalid_argument(format!("unsupported accessor type '{other}'"))),
        }
    }

    const fn components(self) -> usize {
        match self {
            Self::Scalar => 1,
            Self::Vec2 => 2,
            Self::Vec3 => 3,
            Self::Vec4 | Self::Mat2 => 4,
            Self::Mat3 => 9,
            Self::Mat4 => 16,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct SparseAccessor {
    count: usize,
    indices_view: usize,
    indices_byte_offset: usize,
    indices_component_type: ComponentType,
    values_view: usize,
    values_byte_offset: usize,
}

#[derive(Clone, Copy, Debug)]
struct Accessor {
    buffer_view: Option<usize>,
    byte_offset: usize,
    component_type: ComponentType,
    normalized: bool,
    count: usize,
    ty: AccessorType,
    sparse: Option<SparseAccessor>,
}

fn parse_buffer_views(root: &serde_json::Map<String, Value>, bin: Option<&[u8]>) -> Result<Vec<BufferView>> {
    let buffers = root.get("buffers").and_then(Value::as_array);
    let bin_len = bin.map_or(0, <[u8]>::len);

    // Check buffer 0 (the GLB BIN buffer) declared byteLength if present.
    let mut buffer_lens: Vec<Option<usize>> = Vec::new();
    if let Some(bufs) = buffers {
        for (idx, b) in bufs.iter().enumerate() {
            let obj = b.as_object().ok_or_else(|| Error::invalid_argument("glTF buffer entry must be an object"))?;
            let byte_length = read_usize(obj, "byteLength")?;
            let has_uri = obj.get("uri").and_then(Value::as_str).is_some();
            if idx == 0 && !has_uri {
                if byte_length > bin_len {
                    return Err(Error::invalid_argument(format!(
                        "glTF buffer[0].byteLength ({byte_length}) exceeds BIN chunk length ({bin_len})"
                    )));
                }
                buffer_lens.push(Some(byte_length));
            } else {
                // External or secondary buffers are not embedded in GLB.
                buffer_lens.push(None);
            }
        }
    }

    let Some(views_val) = root.get("bufferViews") else {
        return Ok(Vec::new());
    };
    let views = views_val.as_array().ok_or_else(|| Error::invalid_argument("glTF 'bufferViews' must be an array"))?;

    let mut out = Vec::with_capacity(views.len());
    for (idx, v) in views.iter().enumerate() {
        let obj =
            v.as_object().ok_or_else(|| Error::invalid_argument(format!("bufferView[{idx}] must be an object")))?;
        let buffer_idx = read_usize(obj, "buffer")?;
        let Some(Some(buf_len)) = buffer_lens.get(buffer_idx) else {
            return Err(Error::invalid_argument(format!(
                "bufferView[{idx}] references unsupported or missing buffer[{buffer_idx}]"
            )));
        };
        let byte_offset = read_optional_usize(obj, "byteOffset")?.unwrap_or(0);
        let byte_length = read_usize(obj, "byteLength")?;
        let end = byte_offset
            .checked_add(byte_length)
            .ok_or_else(|| Error::invalid_argument(format!("bufferView[{idx}] byte range overflow")))?;
        if end > *buf_len {
            return Err(Error::invalid_argument(format!(
                "bufferView[{idx}] range {byte_offset}..{end} exceeds buffer length {buf_len}"
            )));
        }
        let byte_stride = read_optional_usize(obj, "byteStride")?;
        if let Some(stride) = byte_stride
            && (!(4..=252).contains(&stride) || !stride.is_multiple_of(4))
        {
            return Err(Error::invalid_argument(format!("bufferView[{idx}] invalid byteStride {stride}")));
        }
        out.push(BufferView { byte_offset, byte_length, byte_stride });
    }
    Ok(out)
}

fn parse_accessors(root: &serde_json::Map<String, Value>) -> Result<Vec<Accessor>> {
    let Some(acc_val) = root.get("accessors") else {
        return Ok(Vec::new());
    };
    let accs = acc_val.as_array().ok_or_else(|| Error::invalid_argument("glTF 'accessors' must be an array"))?;

    let mut out = Vec::with_capacity(accs.len());
    for (idx, a) in accs.iter().enumerate() {
        let obj = a.as_object().ok_or_else(|| Error::invalid_argument(format!("accessor[{idx}] must be an object")))?;
        let buffer_view = read_optional_usize(obj, "bufferView")?;
        let byte_offset = read_optional_usize(obj, "byteOffset")?.unwrap_or(0);
        let comp_code = obj
            .get("componentType")
            .and_then(Value::as_u64)
            .ok_or_else(|| Error::invalid_argument(format!("accessor[{idx}] missing componentType")))?;
        let component_type = ComponentType::from_gltf(comp_code)?;
        let normalized = obj.get("normalized").and_then(Value::as_bool).unwrap_or(false);
        let count = read_usize(obj, "count")?;
        let ty_str = obj
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::invalid_argument(format!("accessor[{idx}] missing type")))?;
        let ty = AccessorType::from_gltf(ty_str)?;

        let sparse = if let Some(sparse_val) = obj.get("sparse") {
            let s_obj = sparse_val
                .as_object()
                .ok_or_else(|| Error::invalid_argument(format!("accessor[{idx}].sparse must be an object")))?;
            let s_count = read_usize(s_obj, "count")?;
            if s_count > count {
                return Err(Error::invalid_argument(format!(
                    "accessor[{idx}].sparse.count ({s_count}) exceeds accessor count ({count})"
                )));
            }
            let idx_obj = s_obj
                .get("indices")
                .and_then(Value::as_object)
                .ok_or_else(|| Error::invalid_argument(format!("accessor[{idx}].sparse missing indices")))?;
            let val_obj = s_obj
                .get("values")
                .and_then(Value::as_object)
                .ok_or_else(|| Error::invalid_argument(format!("accessor[{idx}].sparse missing values")))?;
            let idx_comp = idx_obj.get("componentType").and_then(Value::as_u64).ok_or_else(|| {
                Error::invalid_argument(format!("accessor[{idx}].sparse.indices missing componentType"))
            })?;
            let indices_component_type = ComponentType::from_gltf(idx_comp)?;
            if !matches!(indices_component_type, ComponentType::U8 | ComponentType::U16 | ComponentType::U32) {
                return Err(Error::invalid_argument(format!(
                    "accessor[{idx}].sparse.indices must be unsigned integer"
                )));
            }
            Some(SparseAccessor {
                count: s_count,
                indices_view: read_usize(idx_obj, "bufferView")?,
                indices_byte_offset: read_optional_usize(idx_obj, "byteOffset")?.unwrap_or(0),
                indices_component_type,
                values_view: read_usize(val_obj, "bufferView")?,
                values_byte_offset: read_optional_usize(val_obj, "byteOffset")?.unwrap_or(0),
            })
        } else {
            None
        };

        out.push(Accessor { buffer_view, byte_offset, component_type, normalized, count, ty, sparse });
    }
    Ok(out)
}

struct GltfDoc<'a, 'b> {
    root: &'b serde_json::Map<String, Value>,
    bin: &'a [u8],
    buffer_views: Vec<BufferView>,
    accessors: Vec<Accessor>,
}

struct BakeState<'a> {
    vertices: Vec<ModelVertex>,
    indices: Vec<u16>,
    primitives: Vec<DecodedPrimitive>,
    images: Vec<&'a [u8]>,
    image_map: BTreeMap<usize, u32>,
}

impl<'a> GltfDoc<'a, '_> {
    fn bake(&self) -> Result<DecodedModel<'a>> {
        let scenes = self.root.get("scenes").and_then(Value::as_array);
        let nodes = self.root.get("nodes").and_then(Value::as_array);

        let Some(nodes) = nodes else {
            return Err(Error::invalid_argument("glTF contains no nodes"));
        };

        let root_node_indices: Vec<usize> = if let Some(scenes) = scenes {
            if scenes.is_empty() {
                return Err(Error::invalid_argument("glTF contains no scenes"));
            }
            let scene_idx = read_optional_usize(self.root, "scene")?.unwrap_or(0);
            let scene = scenes
                .get(scene_idx)
                .and_then(Value::as_object)
                .ok_or_else(|| Error::invalid_argument(format!("glTF scene index {scene_idx} out of bounds")))?;
            let Some(scene_nodes) = scene.get("nodes").and_then(Value::as_array) else {
                return Err(Error::invalid_argument("glTF default scene has no nodes"));
            };
            let mut list = Vec::with_capacity(scene_nodes.len());
            for n in scene_nodes {
                let idx = value_to_usize(n, "scene node index")?;
                list.push(idx);
            }
            list
        } else {
            return Err(Error::invalid_argument("glTF contains no scenes"));
        };

        let mut visited = vec![false; nodes.len()];
        let mut state = BakeState {
            vertices: Vec::new(),
            indices: Vec::new(),
            primitives: Vec::new(),
            images: Vec::new(),
            image_map: BTreeMap::new(),
        };

        for root_idx in root_node_indices {
            self.visit_node(nodes, root_idx, Mat4::IDENTITY, 0, &mut visited, &mut state)?;
        }

        if state.primitives.is_empty() {
            return Err(Error::invalid_argument("glTF scene produced no renderable triangle primitives"));
        }

        Ok(DecodedModel {
            vertices: state.vertices,
            indices: state.indices,
            primitives: state.primitives,
            images: state.images,
        })
    }

    fn visit_node(
        &self,
        nodes: &[Value],
        node_idx: usize,
        parent_world: Mat4,
        depth: usize,
        visited: &mut [bool],
        state: &mut BakeState<'a>,
    ) -> Result<()> {
        if depth > MAX_NODE_DEPTH {
            return Err(Error::invalid_argument("glTF node hierarchy exceeds maximum depth"));
        }
        let Some(flag) = visited.get_mut(node_idx) else {
            return Err(Error::invalid_argument(format!("glTF node index {node_idx} out of bounds")));
        };
        if *flag {
            return Err(Error::invalid_argument(format!(
                "glTF node {node_idx} referenced more than once (cycle or DAG reuse)"
            )));
        }
        *flag = true;

        let node = nodes
            .get(node_idx)
            .and_then(Value::as_object)
            .ok_or_else(|| Error::invalid_argument(format!("glTF node[{node_idx}] must be an object")))?;

        let local = parse_node_transform(node)?;
        let world = parent_world * local;

        if let Some(mesh_idx) = read_optional_usize(node, "mesh")? {
            self.bake_mesh(mesh_idx, world, state)?;
        }

        if let Some(children_val) = node.get("children") {
            let children = children_val
                .as_array()
                .ok_or_else(|| Error::invalid_argument(format!("node[{node_idx}].children must be an array")))?;
            for child in children {
                let child_idx = value_to_usize(child, "child node index")?;
                self.visit_node(nodes, child_idx, world, depth + 1, visited, state)?;
            }
        }

        Ok(())
    }

    fn bake_mesh(&self, mesh_idx: usize, world: Mat4, state: &mut BakeState<'a>) -> Result<()> {
        let meshes = self
            .root
            .get("meshes")
            .and_then(Value::as_array)
            .ok_or_else(|| Error::invalid_argument("glTF references a mesh but 'meshes' is missing"))?;
        let mesh = meshes
            .get(mesh_idx)
            .and_then(Value::as_object)
            .ok_or_else(|| Error::invalid_argument(format!("glTF mesh index {mesh_idx} out of bounds")))?;
        let primitives = mesh
            .get("primitives")
            .and_then(Value::as_array)
            .ok_or_else(|| Error::invalid_argument(format!("glTF mesh[{mesh_idx}] missing primitives")))?;

        for prim_val in primitives {
            let prim =
                prim_val.as_object().ok_or_else(|| Error::invalid_argument("glTF mesh primitive must be an object"))?;
            self.bake_primitive(prim, world, state)?;
        }
        Ok(())
    }

    fn bake_primitive(
        &self,
        prim: &serde_json::Map<String, Value>,
        world: Mat4,
        state: &mut BakeState<'a>,
    ) -> Result<()> {
        // Mode defaults to 4 (TRIANGLES). Non-triangle modes (POINTS/LINES) are skipped.
        let mode = prim.get("mode").and_then(Value::as_u64).unwrap_or(4);
        if !matches!(mode, 4..=6) {
            return Ok(());
        }

        let attrs = prim
            .get("attributes")
            .and_then(Value::as_object)
            .ok_or_else(|| Error::invalid_argument("glTF primitive missing 'attributes'"))?;
        let pos_acc = read_usize(attrs, "POSITION")?;
        let positions = self.read_vec3_accessor(pos_acc)?;
        if positions.is_empty() {
            return Ok(());
        }
        for p in &positions {
            if !p.is_finite() {
                return Err(Error::invalid_argument("glTF POSITION contains non-finite coordinate"));
            }
        }
        let src_vertex_count = positions.len();

        let normals = if let Some(norm_acc) = read_optional_usize(attrs, "NORMAL")? {
            let n = self.read_vec3_accessor(norm_acc)?;
            if n.len() != src_vertex_count {
                return Err(Error::invalid_argument("glTF NORMAL count does not match POSITION count"));
            }
            Some(n)
        } else {
            None
        };

        let texcoords = if let Some(uv_acc) = read_optional_usize(attrs, "TEXCOORD_0")? {
            let uv = self.read_vec2_accessor(uv_acc)?;
            if uv.len() != src_vertex_count {
                return Err(Error::invalid_argument("glTF TEXCOORD_0 count does not match POSITION count"));
            }
            Some(uv)
        } else {
            None
        };

        let colors = if let Some(col_acc) = read_optional_usize(attrs, "COLOR_0")? {
            let c = self.read_color_accessor(col_acc)?;
            if c.len() != src_vertex_count {
                return Err(Error::invalid_argument("glTF COLOR_0 count does not match POSITION count"));
            }
            Some(c)
        } else {
            None
        };

        let raw_indices: Vec<u32> = if let Some(idx_acc) = read_optional_usize(prim, "indices")? {
            let idx = self.read_index_accessor(idx_acc)?;
            for &i in &idx {
                if (i as usize) >= src_vertex_count {
                    return Err(Error::invalid_argument(format!(
                        "glTF primitive index {i} out of bounds for {src_vertex_count} vertices"
                    )));
                }
            }
            idx
        } else {
            if src_vertex_count > MAX_MODEL_INDICES {
                return Err(Error::invalid_argument("glTF primitive exceeds maximum index count"));
            }
            (0..src_vertex_count as u32).collect()
        };

        let mut triangles = assemble_triangles(mode, &raw_indices)?;
        if triangles.is_empty() {
            return Ok(());
        }

        let det = world.determinant();
        let flip_winding = det < 0.0;
        if flip_winding {
            for tri in &mut triangles {
                tri.swap(1, 2);
            }
        }

        let normal_mat = normal_matrix_from_mat4(world, det);
        let material = self.parse_material(read_optional_usize(prim, "material")?, state)?;

        let transform_pos = |i: usize| world.transform_point3(positions[i]);
        let uv_at = |i: usize| {
            texcoords.as_ref().map_or([0.0, 0.0], |uv| {
                let v = uv[i];
                if v.is_finite() { v.to_array() } else { [0.0, 0.0] }
            })
        };
        let color_at = |i: usize| colors.as_ref().map_or([255, 255, 255, 255], |c| c[i]);

        if let Some(ref src_normals) = normals {
            if src_vertex_count <= MAX_CHUNK_VERTICES {
                // Fast path: preserve vertex sharing directly in one u16-indexed primitive.
                check_caps(
                    state.vertices.len().saturating_add(src_vertex_count),
                    state.indices.len().saturating_add(triangles.len() * 3),
                    state.primitives.len().saturating_add(1),
                )?;
                let first_vertex = state.vertices.len() as u32;
                let first_index = state.indices.len() as u32;

                for (i, &raw_n) in src_normals.iter().enumerate().take(src_vertex_count) {
                    let pos = transform_pos(i);
                    let n = if raw_n.is_finite() {
                        (normal_mat * raw_n).try_normalize().unwrap_or(Vec3::Y)
                    } else {
                        Vec3::Y
                    };
                    state.vertices.push(ModelVertex {
                        pos: pos.to_array(),
                        normal: n.to_array(),
                        texcoord: uv_at(i),
                        color: color_at(i),
                    });
                }
                for [a, b, c] in triangles {
                    state.indices.push(a as u16);
                    state.indices.push(b as u16);
                    state.indices.push(c as u16);
                }
                state.primitives.push(material.to_primitive(
                    first_vertex,
                    src_vertex_count as u32,
                    first_index,
                    (state.indices.len() as u32) - first_index,
                ));
            } else {
                // Large mesh: split into <= 65,535-vertex u16 chunks while preserving sharing per chunk.
                let mut remap: BTreeMap<u32, u16> = BTreeMap::new();
                let mut chunk_first_vertex = state.vertices.len() as u32;
                let mut chunk_first_index = state.indices.len() as u32;
                let mut chunk_vert_count = 0usize;

                for [a, b, c] in triangles {
                    let needed = usize::from(!remap.contains_key(&a))
                        + usize::from(!remap.contains_key(&b))
                        + usize::from(!remap.contains_key(&c));
                    if chunk_vert_count + needed > MAX_CHUNK_VERTICES && chunk_vert_count > 0 {
                        check_caps(state.vertices.len(), state.indices.len(), state.primitives.len() + 1)?;
                        state.primitives.push(material.to_primitive(
                            chunk_first_vertex,
                            chunk_vert_count as u32,
                            chunk_first_index,
                            (state.indices.len() as u32) - chunk_first_index,
                        ));
                        remap.clear();
                        chunk_first_vertex = state.vertices.len() as u32;
                        chunk_first_index = state.indices.len() as u32;
                        chunk_vert_count = 0;
                    }
                    check_caps(
                        state.vertices.len().saturating_add(needed),
                        state.indices.len().saturating_add(3),
                        state.primitives.len().saturating_add(1),
                    )?;
                    for idx in [a, b, c] {
                        let local = if let Some(&existing) = remap.get(&idx) {
                            existing
                        } else {
                            let local = chunk_vert_count as u16;
                            remap.insert(idx, local);
                            chunk_vert_count += 1;
                            let i = idx as usize;
                            let pos = transform_pos(i);
                            let raw_n = src_normals[i];
                            let n = if raw_n.is_finite() {
                                (normal_mat * raw_n).try_normalize().unwrap_or(Vec3::Y)
                            } else {
                                Vec3::Y
                            };
                            state.vertices.push(ModelVertex {
                                pos: pos.to_array(),
                                normal: n.to_array(),
                                texcoord: uv_at(i),
                                color: color_at(i),
                            });
                            local
                        };
                        state.indices.push(local);
                    }
                }
                if chunk_vert_count > 0 {
                    check_caps(state.vertices.len(), state.indices.len(), state.primitives.len() + 1)?;
                    state.primitives.push(material.to_primitive(
                        chunk_first_vertex,
                        chunk_vert_count as u32,
                        chunk_first_index,
                        (state.indices.len() as u32) - chunk_first_index,
                    ));
                }
            }
        } else {
            // Flat-shaded path per glTF 2.0 §3.7.2.1: compute face normals from baked CCW triangles.
            let max_tris_per_chunk = MAX_CHUNK_VERTICES / 3;
            for tri_chunk in triangles.chunks(max_tris_per_chunk) {
                let vcount = tri_chunk.len() * 3;
                check_caps(
                    state.vertices.len().saturating_add(vcount),
                    state.indices.len().saturating_add(vcount),
                    state.primitives.len().saturating_add(1),
                )?;
                let first_vertex = state.vertices.len() as u32;
                let first_index = state.indices.len() as u32;
                for (t_idx, &[a, b, c]) in tri_chunk.iter().enumerate() {
                    let (ia, ib, ic) = (a as usize, b as usize, c as usize);
                    let (pa, pb, pc) = (transform_pos(ia), transform_pos(ib), transform_pos(ic));
                    let face_n = (pb - pa).cross(pc - pa).try_normalize().unwrap_or(Vec3::Y).to_array();
                    let base = (t_idx * 3) as u16;
                    for (offset, (i, p)) in [(ia, pa), (ib, pb), (ic, pc)].into_iter().enumerate() {
                        state.vertices.push(ModelVertex {
                            pos: p.to_array(),
                            normal: face_n,
                            texcoord: uv_at(i),
                            color: color_at(i),
                        });
                        state.indices.push(base + offset as u16);
                    }
                }
                state.primitives.push(material.to_primitive(first_vertex, vcount as u32, first_index, vcount as u32));
            }
        }

        Ok(())
    }

    fn parse_material(&self, mat_idx: Option<usize>, state: &mut BakeState<'a>) -> Result<ParsedMaterial> {
        let Some(mat_idx) = mat_idx else {
            return Ok(ParsedMaterial::default());
        };
        let materials = self
            .root
            .get("materials")
            .and_then(Value::as_array)
            .ok_or_else(|| Error::invalid_argument("glTF references a material but 'materials' is missing"))?;
        let mat = materials
            .get(mat_idx)
            .and_then(Value::as_object)
            .ok_or_else(|| Error::invalid_argument(format!("glTF material index {mat_idx} out of bounds")))?;

        let mut parsed = ParsedMaterial::default();

        if let Some(pbr) = mat.get("pbrMetallicRoughness").and_then(Value::as_object) {
            if let Some(factor) = pbr.get("baseColorFactor") {
                let arr = read_f32_array::<4>(factor, "baseColorFactor")?;
                parsed.base_color_factor = arr.map(|v| v.clamp(0.0, 1.0));
            }
            if let Some(tex_info) = pbr.get("baseColorTexture").and_then(Value::as_object) {
                let tex_idx = read_usize(tex_info, "index")?;
                let (img_slot, sampler_flags) = self.resolve_texture(tex_idx, state)?;
                parsed.image_index = img_slot;
                parsed.sampler_flags = sampler_flags;
            }
        }

        if let Some(emissive) = mat.get("emissiveFactor") {
            let arr = read_f32_array::<3>(emissive, "emissiveFactor")?;
            parsed.emissive_factor = arr.map(|v| v.clamp(0.0, 1.0));
        }

        if let Some(mode) = mat.get("alphaMode").and_then(Value::as_str) {
            parsed.alpha_mode = match mode {
                "OPAQUE" => ALPHA_MODE_OPAQUE,
                "MASK" => ALPHA_MODE_MASK,
                "BLEND" => ALPHA_MODE_BLEND,
                other => return Err(Error::invalid_argument(format!("invalid glTF alphaMode '{other}'"))),
            };
        }

        if let Some(cutoff) = mat.get("alphaCutoff").and_then(Value::as_f64)
            && cutoff.is_finite()
        {
            parsed.alpha_cutoff = (cutoff as f32).clamp(0.0, 1.0);
        }

        parsed.double_sided = mat.get("doubleSided").and_then(Value::as_bool).unwrap_or(false);
        parsed.unlit = mat
            .get("extensions")
            .and_then(Value::as_object)
            .is_some_and(|exts| exts.contains_key("KHR_materials_unlit"));

        Ok(parsed)
    }

    fn resolve_texture(&self, tex_idx: usize, state: &mut BakeState<'a>) -> Result<(u32, u32)> {
        let textures = self
            .root
            .get("textures")
            .and_then(Value::as_array)
            .ok_or_else(|| Error::invalid_argument("glTF references a texture but 'textures' is missing"))?;
        let tex = textures
            .get(tex_idx)
            .and_then(Value::as_object)
            .ok_or_else(|| Error::invalid_argument(format!("glTF texture index {tex_idx} out of bounds")))?;

        let Some(src_idx) = read_optional_usize(tex, "source")? else {
            return Ok((NO_IMAGE, 0));
        };

        let img_slot = if let Some(&existing) = state.image_map.get(&src_idx) {
            existing
        } else {
            if state.images.len() >= MAX_MODEL_IMAGES {
                return Err(Error::invalid_argument(format!(
                    "glTF exceeds maximum embedded images ({MAX_MODEL_IMAGES})"
                )));
            }
            let images = self
                .root
                .get("images")
                .and_then(Value::as_array)
                .ok_or_else(|| Error::invalid_argument("glTF references an image but 'images' is missing"))?;
            let img = images
                .get(src_idx)
                .and_then(Value::as_object)
                .ok_or_else(|| Error::invalid_argument(format!("glTF image index {src_idx} out of bounds")))?;
            let view_idx = read_usize(img, "bufferView").map_err(|_| {
                Error::invalid_argument(format!("glTF image[{src_idx}] must reference an embedded bufferView in GLB"))
            })?;
            let view = self.buffer_views.get(view_idx).ok_or_else(|| {
                Error::invalid_argument(format!("glTF image[{src_idx}] invalid bufferView {view_idx}"))
            })?;
            let img_bytes = self
                .bin
                .get(view.byte_offset..view.byte_offset + view.byte_length)
                .ok_or_else(|| Error::invalid_argument("glTF image bufferView out of bounds"))?;
            let slot = state.images.len() as u32;
            state.images.push(img_bytes);
            state.image_map.insert(src_idx, slot);
            slot
        };

        let mut sampler_flags = 0u32;
        if let Some(sampler_idx) = read_optional_usize(tex, "sampler")?
            && let Some(sampler) = self
                .root
                .get("samplers")
                .and_then(Value::as_array)
                .and_then(|s| s.get(sampler_idx))
                .and_then(Value::as_object)
        {
            let mag = sampler.get("magFilter").and_then(Value::as_u64);
            let min = sampler.get("minFilter").and_then(Value::as_u64);
            if mag == Some(9728) || (mag.is_none() && matches!(min, Some(9728 | 9984 | 9986))) {
                sampler_flags |= SAMPLER_NEAREST;
            }
            if sampler.get("wrapS").and_then(Value::as_u64) == Some(33071) {
                sampler_flags |= SAMPLER_CLAMP_U;
            }
            if sampler.get("wrapT").and_then(Value::as_u64) == Some(33071) {
                sampler_flags |= SAMPLER_CLAMP_V;
            }
        }

        Ok((img_slot, sampler_flags))
    }

    fn accessor_slice(&self, acc: &Accessor) -> Result<Option<(&'a [u8], usize)>> {
        let elem_size = acc
            .ty
            .components()
            .checked_mul(acc.component_type.byte_size())
            .ok_or_else(|| Error::invalid_argument("accessor element size overflow"))?;
        let Some(view_idx) = acc.buffer_view else {
            return Ok(None);
        };
        let view = self
            .buffer_views
            .get(view_idx)
            .ok_or_else(|| Error::invalid_argument(format!("accessor references invalid bufferView {view_idx}")))?;
        let stride = view.byte_stride.unwrap_or(elem_size);
        if stride < elem_size {
            return Err(Error::invalid_argument("bufferView byteStride smaller than accessor element size"));
        }
        if acc.count > 0 {
            let last_elem_start = (acc.count - 1)
                .checked_mul(stride)
                .and_then(|n| n.checked_add(acc.byte_offset))
                .ok_or_else(|| Error::invalid_argument("accessor byte span overflow"))?;
            let end = last_elem_start
                .checked_add(elem_size)
                .ok_or_else(|| Error::invalid_argument("accessor byte end overflow"))?;
            if end > view.byte_length {
                return Err(Error::invalid_argument(format!(
                    "accessor exceeds bufferView byteLength ({end} > {})",
                    view.byte_length
                )));
            }
        }
        let start = view
            .byte_offset
            .checked_add(acc.byte_offset)
            .ok_or_else(|| Error::invalid_argument("accessor global offset overflow"))?;
        let end = view
            .byte_offset
            .checked_add(view.byte_length)
            .ok_or_else(|| Error::invalid_argument("bufferView end overflow"))?;
        let slice =
            self.bin.get(start..end).ok_or_else(|| Error::invalid_argument("accessor slice out of BIN bounds"))?;
        Ok(Some((slice, stride)))
    }

    fn read_accessor_floats(&self, acc_idx: usize, expected_ty: AccessorType) -> Result<Vec<f32>> {
        let acc = self
            .accessors
            .get(acc_idx)
            .ok_or_else(|| Error::invalid_argument(format!("accessor index {acc_idx} out of bounds")))?;
        if acc.ty != expected_ty {
            return Err(Error::invalid_argument(format!(
                "accessor[{acc_idx}] type {:?} does not match expected {:?}",
                acc.ty, expected_ty
            )));
        }
        if acc.count > MAX_MODEL_VERTICES {
            return Err(Error::invalid_argument(format!(
                "accessor[{acc_idx}] count ({}) exceeds limit ({MAX_MODEL_VERTICES})",
                acc.count
            )));
        }
        let comps = acc.ty.components();
        let total =
            acc.count.checked_mul(comps).ok_or_else(|| Error::invalid_argument("accessor float count overflow"))?;
        let mut out = vec![0.0f32; total];

        if let Some((slice, stride)) = self.accessor_slice(acc)? {
            for i in 0..acc.count {
                let base = i * stride;
                for c in 0..comps {
                    let off = base + c * acc.component_type.byte_size();
                    out[i * comps + c] = read_component_f32(slice, off, acc.component_type, acc.normalized)?;
                }
            }
        }

        if let Some(sparse) = acc.sparse {
            self.apply_sparse_floats(acc, sparse, &mut out)?;
        }

        Ok(out)
    }

    fn apply_sparse_floats(&self, acc: &Accessor, sparse: SparseAccessor, out: &mut [f32]) -> Result<()> {
        if sparse.count == 0 {
            return Ok(());
        }
        let comps = acc.ty.components();
        let idx_stride = sparse.indices_component_type.byte_size();
        let idx_slice =
            self.sparse_view_slice(sparse.indices_view, sparse.indices_byte_offset, sparse.count, idx_stride)?;
        let val_stride = comps * acc.component_type.byte_size();
        let val_slice =
            self.sparse_view_slice(sparse.values_view, sparse.values_byte_offset, sparse.count, val_stride)?;

        for s in 0..sparse.count {
            let target_idx = read_uint(idx_slice, s * idx_stride, sparse.indices_component_type)? as usize;
            if target_idx >= acc.count {
                return Err(Error::invalid_argument("sparse accessor index out of bounds"));
            }
            let val_base = s * val_stride;
            for c in 0..comps {
                let off = val_base + c * acc.component_type.byte_size();
                out[target_idx * comps + c] = read_component_f32(val_slice, off, acc.component_type, acc.normalized)?;
            }
        }
        Ok(())
    }

    fn sparse_view_slice(
        &self,
        view_idx: usize,
        byte_offset: usize,
        count: usize,
        elem_size: usize,
    ) -> Result<&'a [u8]> {
        let view = self
            .buffer_views
            .get(view_idx)
            .ok_or_else(|| Error::invalid_argument(format!("sparse bufferView {view_idx} out of bounds")))?;
        if view.byte_stride.is_some() {
            return Err(Error::invalid_argument("sparse bufferView must not define byteStride"));
        }
        let span = count
            .checked_mul(elem_size)
            .and_then(|n| n.checked_add(byte_offset))
            .ok_or_else(|| Error::invalid_argument("sparse byte span overflow"))?;
        if span > view.byte_length {
            return Err(Error::invalid_argument("sparse bufferView slice exceeds byteLength"));
        }
        let start = view
            .byte_offset
            .checked_add(byte_offset)
            .ok_or_else(|| Error::invalid_argument("sparse offset overflow"))?;
        let end = view.byte_offset.checked_add(span).ok_or_else(|| Error::invalid_argument("sparse end overflow"))?;
        self.bin.get(start..end).ok_or_else(|| Error::invalid_argument("sparse slice out of BIN bounds"))
    }

    fn read_vec3_accessor(&self, acc_idx: usize) -> Result<Vec<Vec3>> {
        let floats = self.read_accessor_floats(acc_idx, AccessorType::Vec3)?;
        Ok(floats.as_chunks::<3>().0.iter().map(|c| Vec3::new(c[0], c[1], c[2])).collect())
    }

    fn read_vec2_accessor(&self, acc_idx: usize) -> Result<Vec<Vec2>> {
        let floats = self.read_accessor_floats(acc_idx, AccessorType::Vec2)?;
        Ok(floats.as_chunks::<2>().0.iter().map(|c| Vec2::new(c[0], c[1])).collect())
    }

    fn read_color_accessor(&self, acc_idx: usize) -> Result<Vec<[u8; 4]>> {
        let acc = self
            .accessors
            .get(acc_idx)
            .ok_or_else(|| Error::invalid_argument(format!("accessor index {acc_idx} out of bounds")))?;
        match acc.ty {
            AccessorType::Vec3 => {
                let floats = self.read_accessor_floats(acc_idx, AccessorType::Vec3)?;
                Ok(floats
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .map(|c| [to_u8_color(c[0]), to_u8_color(c[1]), to_u8_color(c[2]), 255])
                    .collect())
            }
            AccessorType::Vec4 => {
                let floats = self.read_accessor_floats(acc_idx, AccessorType::Vec4)?;
                Ok(floats
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|c| [to_u8_color(c[0]), to_u8_color(c[1]), to_u8_color(c[2]), to_u8_color(c[3])])
                    .collect())
            }
            other => Err(Error::invalid_argument(format!("glTF COLOR_0 must be VEC3 or VEC4, got {other:?}"))),
        }
    }

    fn read_index_accessor(&self, acc_idx: usize) -> Result<Vec<u32>> {
        let acc = self
            .accessors
            .get(acc_idx)
            .ok_or_else(|| Error::invalid_argument(format!("index accessor {acc_idx} out of bounds")))?;
        if acc.ty != AccessorType::Scalar {
            return Err(Error::invalid_argument("glTF index accessor must be SCALAR"));
        }
        if !matches!(acc.component_type, ComponentType::U8 | ComponentType::U16 | ComponentType::U32) {
            return Err(Error::invalid_argument("glTF index accessor must be unsigned integer"));
        }
        if acc.count > MAX_MODEL_INDICES {
            return Err(Error::invalid_argument(format!(
                "index accessor count ({}) exceeds limit ({MAX_MODEL_INDICES})",
                acc.count
            )));
        }
        let mut out = vec![0u32; acc.count];
        if let Some((slice, stride)) = self.accessor_slice(acc)? {
            for (i, dst) in out.iter_mut().enumerate() {
                *dst = read_uint(slice, i * stride, acc.component_type)?;
            }
        }
        if let Some(sparse) = acc.sparse
            && sparse.count > 0
        {
            let idx_stride = sparse.indices_component_type.byte_size();
            let idx_slice =
                self.sparse_view_slice(sparse.indices_view, sparse.indices_byte_offset, sparse.count, idx_stride)?;
            let val_stride = acc.component_type.byte_size();
            let val_slice =
                self.sparse_view_slice(sparse.values_view, sparse.values_byte_offset, sparse.count, val_stride)?;
            for s in 0..sparse.count {
                let target = read_uint(idx_slice, s * idx_stride, sparse.indices_component_type)? as usize;
                if target >= acc.count {
                    return Err(Error::invalid_argument("sparse index accessor target out of bounds"));
                }
                out[target] = read_uint(val_slice, s * val_stride, acc.component_type)?;
            }
        }
        Ok(out)
    }
}

struct ParsedMaterial {
    base_color_factor: [f32; 4],
    emissive_factor: [f32; 3],
    alpha_cutoff: f32,
    alpha_mode: u8,
    double_sided: bool,
    unlit: bool,
    image_index: u32,
    sampler_flags: u32,
}

impl Default for ParsedMaterial {
    fn default() -> Self {
        Self {
            base_color_factor: [1.0, 1.0, 1.0, 1.0],
            emissive_factor: [0.0, 0.0, 0.0],
            alpha_cutoff: 0.5,
            alpha_mode: ALPHA_MODE_OPAQUE,
            double_sided: false,
            unlit: false,
            image_index: NO_IMAGE,
            sampler_flags: 0,
        }
    }
}

impl ParsedMaterial {
    const fn to_primitive(
        &self,
        first_vertex: u32,
        vertex_count: u32,
        first_index: u32,
        index_count: u32,
    ) -> DecodedPrimitive {
        DecodedPrimitive {
            base_color_factor: self.base_color_factor,
            emissive_factor: self.emissive_factor,
            alpha_cutoff: self.alpha_cutoff,
            first_vertex,
            vertex_count,
            first_index,
            index_count,
            image_index: self.image_index,
            sampler_flags: self.sampler_flags,
            alpha_mode: self.alpha_mode,
            double_sided: if self.double_sided { 1 } else { 0 },
            unlit: if self.unlit { 1 } else { 0 },
            pad: 0,
            pad2: 0,
        }
    }
}

fn check_caps(vertices: usize, indices: usize, primitives: usize) -> Result<()> {
    if vertices > MAX_MODEL_VERTICES {
        return Err(Error::invalid_argument(format!("glTF model exceeds maximum vertex count ({MAX_MODEL_VERTICES})")));
    }
    if indices > MAX_MODEL_INDICES {
        return Err(Error::invalid_argument(format!("glTF model exceeds maximum index count ({MAX_MODEL_INDICES})")));
    }
    if primitives > MAX_MODEL_PRIMITIVES {
        return Err(Error::invalid_argument(format!(
            "glTF model exceeds maximum primitive count ({MAX_MODEL_PRIMITIVES})"
        )));
    }
    Ok(())
}

fn assemble_triangles(mode: u64, raw: &[u32]) -> Result<Vec<[u32; 3]>> {
    match mode {
        4 => {
            let tri_count = raw.len() / 3;
            let mut tris = Vec::with_capacity(tri_count);
            for chunk in raw.as_chunks::<3>().0 {
                tris.push(*chunk);
            }
            Ok(tris)
        }
        5 => {
            if raw.len() < 3 {
                return Ok(Vec::new());
            }
            let tri_count = raw.len() - 2;
            if tri_count.saturating_mul(3) > MAX_MODEL_INDICES {
                return Err(Error::invalid_argument("glTF triangle strip exceeds maximum index count"));
            }
            let mut tris = Vec::with_capacity(tri_count);
            for i in 0..tri_count {
                let (a, b, c) =
                    if i % 2 == 0 { (raw[i], raw[i + 1], raw[i + 2]) } else { (raw[i + 1], raw[i], raw[i + 2]) };
                if a != b && b != c && a != c {
                    tris.push([a, b, c]);
                }
            }
            Ok(tris)
        }
        6 => {
            if raw.len() < 3 {
                return Ok(Vec::new());
            }
            let tri_count = raw.len() - 2;
            if tri_count.saturating_mul(3) > MAX_MODEL_INDICES {
                return Err(Error::invalid_argument("glTF triangle fan exceeds maximum index count"));
            }
            let mut tris = Vec::with_capacity(tri_count);
            for i in 0..tri_count {
                let (a, b, c) = (raw[0], raw[i + 1], raw[i + 2]);
                if a != b && b != c && a != c {
                    tris.push([a, b, c]);
                }
            }
            Ok(tris)
        }
        _ => Ok(Vec::new()),
    }
}

/// Computes the sign-preserving cofactor matrix of `world`'s upper-left 3×3
/// block (`sign(det) * cofactor(A)`), matching `(A^-1)^T` up to a positive
/// scalar without dividing by near-zero determinants.
fn normal_matrix_from_mat4(world: Mat4, det: f32) -> Mat3 {
    let upper = Mat3::from_mat4(world);
    let c0 = upper.x_axis;
    let c1 = upper.y_axis;
    let c2 = upper.z_axis;
    let cof = Mat3::from_cols(c1.cross(c2), c2.cross(c0), c0.cross(c1));
    if det < 0.0 { -cof } else { cof }
}

fn parse_node_transform(node: &serde_json::Map<String, Value>) -> Result<Mat4> {
    if let Some(mat_val) = node.get("matrix") {
        let cols = read_f32_array::<16>(mat_val, "node.matrix")?;
        return Ok(Mat4::from_cols_array(&cols));
    }
    let translation = if let Some(t) = node.get("translation") {
        Vec3::from_array(read_f32_array::<3>(t, "node.translation")?)
    } else {
        Vec3::ZERO
    };
    let rotation = if let Some(r) = node.get("rotation") {
        let q = read_f32_array::<4>(r, "node.rotation")?;
        let raw = Quat::from_xyzw(q[0], q[1], q[2], q[3]);
        if raw.length_squared() > 0.0 { raw.normalize() } else { Quat::IDENTITY }
    } else {
        Quat::IDENTITY
    };
    let scale = if let Some(s) = node.get("scale") {
        Vec3::from_array(read_f32_array::<3>(s, "node.scale")?)
    } else {
        Vec3::ONE
    };
    Ok(Mat4::from_scale_rotation_translation(scale, rotation, translation))
}

fn to_u8_color(v: f32) -> u8 {
    if !v.is_finite() {
        return 255;
    }
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Result<u32> {
    let slice = bytes
        .get(offset..offset.checked_add(4).ok_or_else(|| Error::invalid_argument("offset overflow"))?)
        .ok_or_else(|| Error::invalid_argument("unexpected end of GLB data"))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_uint(slice: &[u8], offset: usize, ty: ComponentType) -> Result<u32> {
    match ty {
        ComponentType::U8 => slice
            .get(offset)
            .copied()
            .map(u32::from)
            .ok_or_else(|| Error::invalid_argument("unexpected end of u8 buffer")),
        ComponentType::U16 => {
            let s =
                slice.get(offset..offset + 2).ok_or_else(|| Error::invalid_argument("unexpected end of u16 buffer"))?;
            Ok(u32::from(u16::from_le_bytes([s[0], s[1]])))
        }
        ComponentType::U32 => read_u32_le(slice, offset),
        _ => Err(Error::invalid_argument("expected unsigned integer component type")),
    }
}

fn read_component_f32(slice: &[u8], offset: usize, ty: ComponentType, normalized: bool) -> Result<f32> {
    match ty {
        ComponentType::I8 => {
            let b = *slice.get(offset).ok_or_else(|| Error::invalid_argument("unexpected end of i8 buffer"))? as i8;
            Ok(if normalized { (f32::from(b) / 127.0).max(-1.0) } else { f32::from(b) })
        }
        ComponentType::U8 => {
            let b = *slice.get(offset).ok_or_else(|| Error::invalid_argument("unexpected end of u8 buffer"))?;
            Ok(if normalized { f32::from(b) / 255.0 } else { f32::from(b) })
        }
        ComponentType::I16 => {
            let s =
                slice.get(offset..offset + 2).ok_or_else(|| Error::invalid_argument("unexpected end of i16 buffer"))?;
            let v = i16::from_le_bytes([s[0], s[1]]);
            Ok(if normalized { (f32::from(v) / 32767.0).max(-1.0) } else { f32::from(v) })
        }
        ComponentType::U16 => {
            let s =
                slice.get(offset..offset + 2).ok_or_else(|| Error::invalid_argument("unexpected end of u16 buffer"))?;
            let v = u16::from_le_bytes([s[0], s[1]]);
            Ok(if normalized { f32::from(v) / 65535.0 } else { f32::from(v) })
        }
        ComponentType::U32 => {
            let v = read_u32_le(slice, offset)?;
            Ok(v as f32)
        }
        ComponentType::F32 => {
            let s =
                slice.get(offset..offset + 4).ok_or_else(|| Error::invalid_argument("unexpected end of f32 buffer"))?;
            Ok(f32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        }
    }
}

fn value_to_usize(val: &Value, label: &str) -> Result<usize> {
    let n =
        val.as_u64().ok_or_else(|| Error::invalid_argument(format!("glTF {label} must be a non-negative integer")))?;
    usize::try_from(n).map_err(|_| Error::invalid_argument(format!("glTF {label} overflows usize")))
}

fn read_usize(obj: &serde_json::Map<String, Value>, key: &str) -> Result<usize> {
    let val = obj.get(key).ok_or_else(|| Error::invalid_argument(format!("glTF object missing '{key}'")))?;
    value_to_usize(val, key)
}

fn read_optional_usize(obj: &serde_json::Map<String, Value>, key: &str) -> Result<Option<usize>> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(val) => value_to_usize(val, key).map(Some),
    }
}

fn read_f32_array<const N: usize>(val: &Value, label: &str) -> Result<[f32; N]> {
    let arr = val.as_array().ok_or_else(|| Error::invalid_argument(format!("glTF '{label}' must be an array")))?;
    if arr.len() != N {
        return Err(Error::invalid_argument(format!("glTF '{label}' expected {N} numbers, got {}", arr.len())));
    }
    let mut out = [0.0f32; N];
    for (dst, elem) in out.iter_mut().zip(arr.iter()) {
        let f =
            elem.as_f64().ok_or_else(|| Error::invalid_argument(format!("glTF '{label}' entry must be a number")))?;
        if !f.is_finite() {
            return Err(Error::invalid_argument(format!("glTF '{label}' contains non-finite number")));
        }
        *dst = f as f32;
    }
    Ok(out)
}

/// Builds a minimal valid GLB v2 payload from a JSON object and BIN bytes.
#[cfg(test)]
pub(crate) fn pack_glb(json: &Value, bin: &[u8]) -> Vec<u8> {
    let mut json_bytes = serde_json::to_vec(json).expect("serialize glTF JSON");
    while !json_bytes.len().is_multiple_of(4) {
        json_bytes.push(b' ');
    }
    let mut bin_padded = bin.to_vec();
    while !bin_padded.len().is_multiple_of(4) {
        bin_padded.push(0);
    }
    let has_bin = !bin_padded.is_empty();
    let total_len = 12 + 8 + json_bytes.len() + if has_bin { 8 + bin_padded.len() } else { 0 };
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&GLB_MAGIC.to_le_bytes());
    out.extend_from_slice(&GLB_VERSION.to_le_bytes());
    out.extend_from_slice(&(total_len as u32).to_le_bytes());
    out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&CHUNK_JSON.to_le_bytes());
    out.extend_from_slice(&json_bytes);
    if has_bin {
        out.extend_from_slice(&(bin_padded.len() as u32).to_le_bytes());
        out.extend_from_slice(&CHUNK_BIN.to_le_bytes());
        out.extend_from_slice(&bin_padded);
    }
    out
}

#[cfg(test)]
mod tests {
    use approx::assert_abs_diff_eq;
    use serde_json::json;

    use super::*;

    fn single_triangle_glb(extra_root: &Value, node_transform: &Value, material: Option<Value>) -> Vec<u8> {
        let positions: [[f32; 3]; 3] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        let indices: [u16; 3] = [0, 1, 2];
        let mut bin = Vec::new();
        bin.extend_from_slice(bytemuck::cast_slice(&positions));
        let idx_offset = bin.len();
        bin.extend_from_slice(bytemuck::cast_slice(&indices));

        let mut node = json!({ "mesh": 0 });
        if let Some(obj) = node_transform.as_object() {
            for (k, v) in obj {
                node[k] = v.clone();
            }
        }

        let mut prim = json!({ "attributes": { "POSITION": 0 }, "indices": 1 });
        if material.is_some() {
            prim["material"] = json!(0);
        }

        let mut root = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [node],
            "meshes": [{ "primitives": [prim] }],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": 0, "byteLength": 36 },
                { "buffer": 0, "byteOffset": idx_offset, "byteLength": 6 }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3" },
                { "bufferView": 1, "componentType": 5123, "count": 3, "type": "SCALAR" }
            ]
        });
        if let Some(mat) = material {
            root["materials"] = json!([mat]);
        }
        if let Some(obj) = extra_root.as_object() {
            for (k, v) in obj {
                root[k] = v.clone();
            }
        }
        pack_glb(&root, &bin)
    }

    #[test]
    fn parses_indexed_triangle_and_generates_flat_normals() {
        let glb = single_triangle_glb(&json!({}), &json!({}), None);
        let decoded = parse_glb(&glb).expect("valid GLB");
        assert_eq!(decoded.primitives.len(), 1);
        assert_eq!(decoded.vertices.len(), 3);
        assert_eq!(decoded.indices, vec![0, 1, 2]);
        for v in &decoded.vertices {
            assert_abs_diff_eq!(Vec3::from(v.normal), Vec3::Z, epsilon = 1e-5);
            assert_eq!(v.color, [255, 255, 255, 255]);
        }
    }

    #[test]
    fn applies_node_hierarchy_trs_and_negative_determinant_winding_fix() {
        // Parent translates by (0, 2, 0), child mirrors X (scale [-1, 1, 1]).
        let positions: [[f32; 3]; 3] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        let normals: [[f32; 3]; 3] = [[0.0, 0.0, 1.0]; 3];
        let mut bin = Vec::new();
        bin.extend_from_slice(bytemuck::cast_slice(&positions));
        bin.extend_from_slice(bytemuck::cast_slice(&normals));

        let root = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [
                { "translation": [0.0, 2.0, 0.0], "children": [1] },
                { "scale": [-1.0, 1.0, 1.0], "mesh": 0 }
            ],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0, "NORMAL": 1 } }] }],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": 0, "byteLength": 36 },
                { "buffer": 0, "byteOffset": 36, "byteLength": 36 }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3" },
                { "bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3" }
            ]
        });
        let bytes = pack_glb(&root, &bin);
        let decoded = parse_glb(&bytes).expect("mirrored GLB");
        // Negative determinant swaps indices 1 and 2 so CCW winding is preserved.
        assert_eq!(decoded.indices, vec![0, 2, 1]);
        assert_abs_diff_eq!(Vec3::from(decoded.vertices[1].pos), Vec3::new(-1.0, 2.0, 0.0), epsilon = 1e-5);
        // Normal pointing +Z remains +Z under X-reflection (not inverted to -Z!).
        assert_abs_diff_eq!(Vec3::from(decoded.vertices[0].normal), Vec3::Z, epsilon = 1e-5);
    }

    #[test]
    fn supports_khr_mesh_quantization_normalized_i16_positions() {
        let positions: [[i16; 3]; 3] = [[0, 0, 0], [32767, 0, 0], [0, 32767, 0]];
        let bin = bytemuck::cast_slice(&positions);
        let root = json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": ["KHR_mesh_quantization"],
            "extensionsRequired": ["KHR_mesh_quantization"],
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "mesh": 0 }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": bin.len() }],
            "accessors": [{
                "bufferView": 0,
                "componentType": 5122,
                "normalized": true,
                "count": 3,
                "type": "VEC3"
            }]
        });
        let bytes = pack_glb(&root, bin);
        let decoded = parse_glb(&bytes).expect("quantized GLB");
        assert_abs_diff_eq!(Vec3::from(decoded.vertices[1].pos), Vec3::X, epsilon = 1e-4);
        assert_abs_diff_eq!(Vec3::from(decoded.vertices[2].pos), Vec3::Y, epsilon = 1e-4);
    }

    #[test]
    fn parses_embedded_texture_and_deduplicates_images() {
        let positions: [[f32; 3]; 3] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        let uvs: [[f32; 2]; 3] = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
        let fake_png = [0x89u8, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        let mut bin = Vec::new();
        bin.extend_from_slice(bytemuck::cast_slice(&positions));
        let uv_off = bin.len();
        bin.extend_from_slice(bytemuck::cast_slice(&uvs));
        let img_off = bin.len();
        bin.extend_from_slice(&fake_png);

        let root = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "mesh": 0 }],
            "meshes": [{
                "primitives": [
                    { "attributes": { "POSITION": 0, "TEXCOORD_0": 1 }, "material": 0 },
                    { "attributes": { "POSITION": 0, "TEXCOORD_0": 1 }, "material": 1 }
                ]
            }],
            "materials": [
                {
                    "pbrMetallicRoughness": {
                        "baseColorFactor": [0.8, 0.6, 0.4, 1.0],
                        "baseColorTexture": { "index": 0 }
                    },
                    "doubleSided": true
                },
                {
                    "pbrMetallicRoughness": {
                        "baseColorTexture": { "index": 1 }
                    },
                    "alphaMode": "MASK",
                    "alphaCutoff": 0.25
                }
            ],
            "textures": [
                { "source": 0, "sampler": 0 },
                { "source": 0 }
            ],
            "samplers": [{ "magFilter": 9728, "wrapS": 33071, "wrapT": 10497 }],
            "images": [{ "bufferView": 2, "mimeType": "image/png" }],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": 0, "byteLength": 36 },
                { "buffer": 0, "byteOffset": uv_off, "byteLength": 24 },
                { "buffer": 0, "byteOffset": img_off, "byteLength": fake_png.len() }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3" },
                { "bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC2" }
            ]
        });

        let bytes = pack_glb(&root, &bin);
        let decoded = parse_glb(&bytes).expect("textured GLB");
        assert_eq!(decoded.images.len(), 1, "shared image should be deduplicated");
        assert_eq!(decoded.images[0], &fake_png);
        assert_eq!(decoded.primitives.len(), 2);
        assert_eq!(decoded.primitives[0].image_index, 0);
        assert_eq!(decoded.primitives[0].sampler_flags, SAMPLER_NEAREST | SAMPLER_CLAMP_U);
        assert_eq!(decoded.primitives[0].double_sided, 1);
        assert_eq!(decoded.primitives[1].image_index, 0);
        assert_eq!(decoded.primitives[1].alpha_mode, ALPHA_MODE_MASK);
        assert_abs_diff_eq!(decoded.primitives[1].alpha_cutoff, 0.25);
    }

    #[test]
    fn rejects_unsupported_required_extensions() {
        for ext in ["KHR_draco_mesh_compression", "EXT_meshopt_compression"] {
            let glb = single_triangle_glb(&json!({ "extensionsRequired": [ext] }), &json!({}), None);
            let err = parse_glb(&glb).unwrap_err();
            assert!(err.to_string().contains(ext), "error should name extension {ext}: {err}");
        }
    }

    #[test]
    fn rejects_hostile_and_corrupt_inputs_without_panicking() {
        // Truncated header / bad magic / bad version
        assert!(parse_glb(&[]).is_err());
        assert!(parse_glb(&[0u8; 11]).is_err());
        assert!(parse_glb(b"NOPE\x02\x00\x00\x00\x0c\x00\x00\x00").is_err());
        assert!(parse_glb(b"glTF\x01\x00\x00\x00\x0c\x00\x00\x00").is_err());

        // Declared length past EOF
        assert!(parse_glb(b"glTF\x02\x00\x00\x00\xff\x00\x00\x00").is_err());

        // Cycle in node graph (0 -> 1 -> 0)
        let cycle = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [
                { "children": [1] },
                { "children": [0] }
            ]
        });
        assert!(parse_glb(&pack_glb(&cycle, &[])).is_err());

        // Diamond DAG reuse (exponential blowup defense: node 1 referenced twice)
        let dag = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [
                { "children": [1, 1] },
                {}
            ]
        });
        assert!(parse_glb(&pack_glb(&dag, &[])).is_err());

        // Accessor out of bufferView bounds
        let oob = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "mesh": 0 }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }],
            "buffers": [{ "byteLength": 12 }],
            "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": 12 }],
            "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3" }]
        });
        assert!(parse_glb(&pack_glb(&oob, &[0u8; 12])).is_err());

        // Index out of vertex bounds
        let oob_idx = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "mesh": 0 }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 }, "indices": 1 }] }],
            "buffers": [{ "byteLength": 42 }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": 0, "byteLength": 36 },
                { "buffer": 0, "byteOffset": 36, "byteLength": 6 }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3" },
                { "bufferView": 1, "componentType": 5123, "count": 3, "type": "SCALAR" }
            ]
        });
        let mut oob_bin = vec![0u8; 36];
        oob_bin.extend_from_slice(bytemuck::cast_slice(&[0u16, 1, 99]));
        assert!(parse_glb(&pack_glb(&oob_idx, &oob_bin)).is_err());
    }

    #[test]
    fn splits_primitives_exceeding_u16_vertex_limit() {
        // 70,000 vertices (> 65,535) with u32 indices should cleanly split into 2 chunks.
        let count = 66_000usize;
        let positions: Vec<[f32; 3]> = (0..count).map(|i| [i as f32, 0.0, 0.0]).collect();
        let normals: Vec<[f32; 3]> = vec![[0.0, 1.0, 0.0]; count];
        let indices: Vec<u32> = (0..count as u32).collect();
        let mut bin = Vec::new();
        bin.extend_from_slice(bytemuck::cast_slice(&positions));
        let n_off = bin.len();
        bin.extend_from_slice(bytemuck::cast_slice(&normals));
        let i_off = bin.len();
        bin.extend_from_slice(bytemuck::cast_slice(&indices));

        let root = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "mesh": 0 }],
            "meshes": [{
                "primitives": [{
                    "attributes": { "POSITION": 0, "NORMAL": 1 },
                    "indices": 2
                }]
            }],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": 0, "byteLength": count * 12 },
                { "buffer": 0, "byteOffset": n_off, "byteLength": count * 12 },
                { "buffer": 0, "byteOffset": i_off, "byteLength": count * 4 }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": count, "type": "VEC3" },
                { "bufferView": 1, "componentType": 5126, "count": count, "type": "VEC3" },
                { "bufferView": 2, "componentType": 5125, "count": count, "type": "SCALAR" }
            ]
        });
        let bytes = pack_glb(&root, &bin);
        let decoded = parse_glb(&bytes).expect("large u32-indexed GLB");
        assert_eq!(decoded.primitives.len(), 2);
        assert!(decoded.primitives.iter().all(|p| (p.vertex_count as usize) <= MAX_CHUNK_VERTICES));
        assert_eq!(decoded.indices.len(), count);
    }

    #[test]
    fn supports_triangle_strip_fan_and_sparse_accessors() {
        // Quad as TRIANGLE_STRIP (mode 5) with sparse override moving vertex 3 up to Y=2.
        let positions: [[f32; 3]; 4] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 1.0]];
        let sparse_idx: [u16; 1] = [3];
        let sparse_val: [[f32; 3]; 1] = [[1.0, 2.0, 1.0]];
        let mut bin = Vec::new();
        bin.extend_from_slice(bytemuck::cast_slice(&positions));
        let si_off = bin.len();
        bin.extend_from_slice(bytemuck::cast_slice(&sparse_idx));
        bin.extend_from_slice(&[0u8; 2]); // pad to 4
        let sv_off = bin.len();
        bin.extend_from_slice(bytemuck::cast_slice(&sparse_val));

        let root = json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": ["KHR_materials_unlit"],
            "extensionsRequired": ["KHR_materials_unlit"],
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "mesh": 0 }],
            "meshes": [{
                "primitives": [
                    { "attributes": { "POSITION": 0 }, "mode": 5, "material": 0 },
                    { "attributes": { "POSITION": 0 }, "mode": 6, "material": 0 }
                ]
            }],
            "materials": [{ "extensions": { "KHR_materials_unlit": {} } }],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": 0, "byteLength": 48 },
                { "buffer": 0, "byteOffset": si_off, "byteLength": 2 },
                { "buffer": 0, "byteOffset": sv_off, "byteLength": 12 }
            ],
            "accessors": [{
                "bufferView": 0,
                "componentType": 5126,
                "count": 4,
                "type": "VEC3",
                "sparse": {
                    "count": 1,
                    "indices": { "bufferView": 1, "componentType": 5123 },
                    "values": { "bufferView": 2 }
                }
            }]
        });
        let bytes = pack_glb(&root, &bin);
        let decoded = parse_glb(&bytes).expect("strip + fan + sparse GLB");
        assert_eq!(decoded.primitives.len(), 2);
        assert_eq!(decoded.primitives[0].index_count, 6);
        assert_eq!(decoded.primitives[1].index_count, 6);
        assert_eq!(decoded.primitives[0].unlit, 1);
        assert!(decoded.vertices.iter().any(|v| (v.pos[1] - 2.0).abs() < 1e-5));
    }
}
