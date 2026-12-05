//! Binary transfer layouts shared between tile/resource workers and the render
//! thread for `org.maplibre.gltf`.

use bytemuck::{Pod, Zeroable};
use mln_plugin::{PointI16, SamplerState, TextureFilter, TextureWrap};

/// glTF material alpha modes encoded in [`DecodedPrimitive::alpha_mode`].
pub(crate) const ALPHA_MODE_OPAQUE: u8 = 0;
pub(crate) const ALPHA_MODE_MASK: u8 = 1;
pub(crate) const ALPHA_MODE_BLEND: u8 = 2;

/// Sentinel [`DecodedPrimitive::image_index`] when a primitive has no base-color texture.
pub(crate) const NO_IMAGE: u32 = u32::MAX;

/// Packed sampler flags in [`DecodedPrimitive::sampler_flags`].
pub(crate) const SAMPLER_NEAREST: u32 = 1 << 0;
pub(crate) const SAMPLER_CLAMP_U: u32 = 1 << 1;
pub(crate) const SAMPLER_CLAMP_V: u32 = 1 << 2;

/// Resource buffer slot indices emitted by `LayerPlugin::decode_resource`.
pub(crate) const BUFFER_PRIMITIVES: usize = 0;
pub(crate) const BUFFER_VERTICES: usize = 1;
pub(crate) const BUFFER_INDICES: usize = 2;

/// Baked per-vertex attributes of a decoded glTF model in glTF local space
/// (right-handed, `+Y` up, `+Z` forward, meters).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub(crate) struct ModelVertex {
    pub(crate) pos: [f32; 3],
    pub(crate) normal: [f32; 3],
    pub(crate) texcoord: [f32; 2],
    /// Linear RGBA8 vertex color (`[255, 255, 255, 255]` when `COLOR_0` is absent).
    pub(crate) color: [u8; 4],
}

/// Metadata for one draw-ready primitive slice inside a decoded model's shared
/// vertex and index buffers.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub(crate) struct DecodedPrimitive {
    /// Linear RGBA base color factor from `pbrMetallicRoughness.baseColorFactor`.
    pub(crate) base_color_factor: [f32; 4],
    /// Linear RGB emissive factor from `material.emissiveFactor`.
    pub(crate) emissive_factor: [f32; 3],
    /// Alpha test threshold for [`ALPHA_MODE_MASK`].
    pub(crate) alpha_cutoff: f32,
    /// First vertex in [`BUFFER_VERTICES`] (used as `DrawRange::base_vertex`).
    pub(crate) first_vertex: u32,
    /// Number of vertices belonging to this primitive chunk.
    pub(crate) vertex_count: u32,
    /// First index in [`BUFFER_INDICES`] (`DrawRange::first_index`).
    pub(crate) first_index: u32,
    /// Number of triangle indices (`DrawRange::index_count`).
    pub(crate) index_count: u32,
    /// Index into `LoadedResource::image`, or [`NO_IMAGE`] when untextured.
    pub(crate) image_index: u32,
    /// Bitmask of `SAMPLER_*` flags.
    pub(crate) sampler_flags: u32,
    /// `ALPHA_MODE_OPAQUE`, `ALPHA_MODE_MASK`, or `ALPHA_MODE_BLEND`.
    pub(crate) alpha_mode: u8,
    /// Non-zero when `material.doubleSided` is true.
    pub(crate) double_sided: u8,
    /// Non-zero when `KHR_materials_unlit` is present on the material.
    pub(crate) unlit: u8,
    pub(crate) pad: u8,
    pub(crate) pad2: u32,
}

impl DecodedPrimitive {
    #[must_use]
    pub(crate) const fn sampler_state(&self) -> SamplerState {
        SamplerState {
            filter: if (self.sampler_flags & SAMPLER_NEAREST) != 0 {
                TextureFilter::Nearest
            } else {
                TextureFilter::Linear
            },
            wrap_u: if (self.sampler_flags & SAMPLER_CLAMP_U) != 0 { TextureWrap::Clamp } else { TextureWrap::Repeat },
            wrap_v: if (self.sampler_flags & SAMPLER_CLAMP_V) != 0 { TextureWrap::Clamp } else { TextureWrap::Repeat },
            max_anisotropy: 1,
            mipmapped: false,
        }
    }

    #[must_use]
    pub(crate) const fn has_texture(&self) -> bool {
        self.image_index != NO_IMAGE
    }
}

/// One contiguous run of tile instances sharing a single draw resource index.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub(crate) struct ResourceGroup {
    pub(crate) resource_idx: u32,
    pub(crate) first_instance: u32,
    pub(crate) instance_count: u32,
}

/// Encodes per-tile resource groups and instance anchors into `TileGeometry` metadata.
pub(crate) fn encode_tile_metadata(groups: &[ResourceGroup], anchors: &[PointI16]) -> Vec<u8> {
    let group_bytes = size_of_val(groups);
    let anchor_bytes = size_of_val(anchors);
    let mut out = Vec::with_capacity(4 + group_bytes + anchor_bytes);
    out.extend_from_slice(&(groups.len() as u32).to_le_bytes());
    for g in groups {
        out.extend_from_slice(&g.resource_idx.to_le_bytes());
        out.extend_from_slice(&g.first_instance.to_le_bytes());
        out.extend_from_slice(&g.instance_count.to_le_bytes());
    }
    for a in anchors {
        out.extend_from_slice(&a.x.to_le_bytes());
        out.extend_from_slice(&a.y.to_le_bytes());
    }
    out
}

/// Decodes per-tile resource groups and instance anchors from `TileGeometry` metadata.
///
/// Returns empty slices if `bytes` is malformed or truncated.
pub(crate) fn decode_tile_metadata(bytes: &[u8]) -> (Vec<ResourceGroup>, Vec<PointI16>) {
    let Some((header, rest)) = bytes.split_at_checked(4) else {
        return (Vec::new(), Vec::new());
    };
    let group_count = u32::from_le_bytes([header[0], header[1], header[2], header[3]]) as usize;
    let Some(group_bytes) = group_count.checked_mul(12) else {
        return (Vec::new(), Vec::new());
    };
    let Some((group_slice, anchor_slice)) = rest.split_at_checked(group_bytes) else {
        return (Vec::new(), Vec::new());
    };
    let mut groups = Vec::with_capacity(group_count);
    for chunk in group_slice.as_chunks::<12>().0 {
        groups.push(ResourceGroup {
            resource_idx: u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]),
            first_instance: u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]),
            instance_count: u32::from_le_bytes([chunk[8], chunk[9], chunk[10], chunk[11]]),
        });
    }
    let anchor_count = anchor_slice.len() / 4;
    let mut anchors = Vec::with_capacity(anchor_count);
    for chunk in anchor_slice.as_chunks::<4>().0 {
        anchors.push(PointI16::new(i16::from_le_bytes([chunk[0], chunk[1]]), i16::from_le_bytes([chunk[2], chunk[3]])));
    }
    (groups, anchors)
}

/// Reads a slice of [`DecodedPrimitive`] entries from worker buffer 0 safely.
pub(crate) fn decode_primitives(bytes: &[u8]) -> Vec<DecodedPrimitive> {
    const STRIDE: usize = size_of::<DecodedPrimitive>();
    if !bytes.len().is_multiple_of(STRIDE) {
        return Vec::new();
    }
    bytes.as_chunks::<STRIDE>().0.iter().map(|chunk| bytemuck::pod_read_unaligned(chunk)).collect()
}

/// Reads `u16` indices from worker buffer 2 safely.
pub(crate) fn decode_indices(bytes: &[u8]) -> Vec<u16> {
    if !bytes.len().is_multiple_of(2) {
        return Vec::new();
    }
    bytes.as_chunks::<2>().0.iter().map(|chunk| u16::from_le_bytes(*chunk)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_metadata_round_trips() {
        let groups = vec![
            ResourceGroup { resource_idx: 0, first_instance: 0, instance_count: 2 },
            ResourceGroup { resource_idx: 3, first_instance: 2, instance_count: 1 },
        ];
        let anchors = vec![PointI16::new(100, 200), PointI16::new(-50, 4096), PointI16::new(8191, 0)];
        let encoded = encode_tile_metadata(&groups, &anchors);
        let (dec_groups, dec_anchors) = decode_tile_metadata(&encoded);
        assert_eq!(dec_groups, groups);
        assert_eq!(dec_anchors, anchors);
    }

    #[test]
    fn truncated_metadata_returns_empty() {
        assert_eq!(decode_tile_metadata(&[]), (Vec::new(), Vec::new()));
        assert_eq!(decode_tile_metadata(&[1, 0, 0, 0, 1, 2]), (Vec::new(), Vec::new()));
    }

    #[test]
    fn primitive_struct_layout_and_sampler_flags() {
        assert_eq!(size_of::<ModelVertex>(), 36);
        assert_eq!(size_of::<DecodedPrimitive>(), 64);
        let prim = DecodedPrimitive {
            base_color_factor: [1.0, 0.5, 0.25, 1.0],
            emissive_factor: [0.0; 3],
            alpha_cutoff: 0.5,
            first_vertex: 0,
            vertex_count: 3,
            first_index: 0,
            index_count: 3,
            image_index: 0,
            sampler_flags: SAMPLER_NEAREST | SAMPLER_CLAMP_U,
            alpha_mode: ALPHA_MODE_MASK,
            double_sided: 1,
            unlit: 0,
            pad: 0,
            pad2: 0,
        };
        let sampler = prim.sampler_state();
        assert_eq!(sampler.filter, TextureFilter::Nearest);
        assert_eq!(sampler.wrap_u, TextureWrap::Clamp);
        assert_eq!(sampler.wrap_v, TextureWrap::Repeat);
        let bytes = bytemuck::bytes_of(&prim);
        assert_eq!(decode_primitives(bytes), vec![prim]);
    }
}
