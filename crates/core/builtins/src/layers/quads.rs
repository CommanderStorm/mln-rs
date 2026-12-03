//! The built-in layers' quads: a tile's, the quads that draw the parts of
//! a raster or raster-dem tile that its mask keeps, and their grids on the
//! globe, which the layers that draw whole tiles share.

use std::collections::{BTreeMap, BTreeSet};

use mln_engine::draw::globe::{NORTH_POLE_Y, SOUTH_POLE_Y, tile_mesh};
use mln_engine::draw::{DrawRange, IndexBuffer, Resources, VertexAttribute, VertexBinding, VertexBuffer};
use mln_engine::layer::RasterLayoutVertex;
use mln_gfx::AttributeDataType;
use mln_gfx::projection_variant::ProjectionVariant;
use mln_style::constants::EXTENT;
use mln_style::geometry::Point;
use mln_style::subdivision_granularity::SubdivisionGranularitySetting;
use mln_style::tile_id::CanonicalTileID;

use crate::layers::segments::{Indexed, MAX_SEGMENT_VERTICES, SegmentBase};

/// The parts of a raster or raster-dem tile's extent that it draws: the
/// whole tile's, `(0, 0, 0)`, unless better tiles cover some of it.
pub(crate) type TileMask = BTreeSet<CanonicalTileID>;

/// The most quads a segment draws: as many as its 16-bit indices reach.
const SEGMENT_QUADS: usize = MAX_SEGMENT_VERTICES / 4;

/// The attributes of position-only vertices, `[i16; 2]` each.
const POSITION: &[VertexAttribute] = &[VertexAttribute { name: "pos", format: AttributeDataType::Short2, offset: 0 }];

/// `buffer`'s position-only vertices, `[i16; 2]` each, as the attribute
/// `pos`.
#[must_use]
pub(crate) fn positions(buffer: &VertexBuffer) -> VertexBinding {
    VertexBinding::new(buffer, size_of::<[i16; 2]>() as u32, POSITION)
}

/// The tile's four corners, as position-only vertices (`a_pos`).
#[must_use]
pub(crate) fn tile_vertices() -> Vec<[i16; 2]> {
    let extent = EXTENT as i16;
    vec![[0, 0], [extent, 0], [0, extent], [extent, extent]]
}

/// The two triangles of a quad of four vertices: top left, top right,
/// bottom left, bottom right.
#[must_use]
pub(crate) fn quad_triangle_indices() -> Vec<u16> {
    vec![0, 1, 2, 1, 2, 3]
}

/// The draw call of a quad's two triangles.
pub(crate) const QUAD_RANGE: DrawRange = DrawRange::indexes(6);

/// The quad of a whole tile that samples a whole image.
#[must_use]
fn raster_vertices() -> Vec<RasterLayoutVertex> {
    let e = EXTENT as i16;
    let t = EXTENT as u16;
    vec![
        RasterLayoutVertex::new(Point::new(0, 0), Point::new(0, 0)),
        RasterLayoutVertex::new(Point::new(e, 0), Point::new(t, 0)),
        RasterLayoutVertex::new(Point::new(0, e), Point::new(0, t)),
        RasterLayoutVertex::new(Point::new(e, e), Point::new(t, t)),
    ]
}

/// The draw calls that draw `quads` quads that are in the vertex buffer,
/// one after the other, from the shared quad indexes
/// ([`Resources::quad_indexes`]).
#[must_use]
pub(crate) fn quads_ranges(quads: usize) -> Vec<DrawRange> {
    (0..quads)
        .step_by(SEGMENT_QUADS)
        .map(|first| {
            let count = SEGMENT_QUADS.min(quads - first);
            SegmentBase::with_lengths(4 * first, 0, 4 * count, 6 * count).range()
        })
        .collect()
}

/// The draw calls that draw `quads` quads from the shared quad indexes
/// ([`Resources::quad_indexes`]), for a shader that reads each quad from
/// storage buffers by its number: the instance index plus the vertex index
/// over four. Each call starts at its first quad's instance, not vertex.
#[must_use]
pub(crate) fn pulled_quads_ranges(quads: usize) -> Vec<DrawRange> {
    quads_ranges(quads)
        .into_iter()
        .map(|range| DrawRange { base_vertex: 0, first_instance: range.base_vertex as u32 / 4, ..range })
        .collect()
}

/// The vertices, indices and segments of a quad for each tile of `mask`,
/// none for a mask that keeps the whole tile, which draws the tile's quad.
#[must_use]
fn mask_quads(mask: &TileMask) -> (Vec<RasterLayoutVertex>, Vec<u16>, Vec<SegmentBase>) {
    let mut vertices = Vec::new();
    let (mut indices, mut segments) = (Vec::new(), Vec::new());
    if mask.len() == 1 && mask.first() == Some(&CanonicalTileID::new(0, 0, 0)) {
        return (vertices, indices, segments);
    }
    for id in mask {
        let extent = EXTENT >> id.z;
        let (left, top) = ((id.x as i32).wrapping_mul(extent), (id.y as i32).wrapping_mul(extent));
        let first = vertices.len();
        for (x, y) in [(left, top), (left + extent, top), (left, top + extent), (left + extent, top + extent)] {
            vertices.push(RasterLayoutVertex::new(Point::new(x as i16, y as i16), Point::new(x as u16, y as u16)));
        }
        let mut triangles = Indexed { indexes: &mut indices, segments: &mut segments };
        triangles.add(&mut vertices, first, [[0, 1, 2], [1, 2, 3]]);
    }
    (vertices, indices, segments)
}

/// The pole-capped globe grid of the parts of a tile that its mask keeps:
/// its vertices, indices and segments. Each part is gridded like the tile
/// it stands in for, so it meets that tile's neighbours edge to edge;
/// texture positions stay inside the tile so the pole rows sample the
/// tile's edge.
struct GlobeMeshData {
    vertices: Vec<RasterLayoutVertex>,
    indices: Vec<u16>,
    segments: Vec<SegmentBase>,
}

/// The globe grid of the parts of the tile `canonical` that `mask` keeps.
fn globe_mesh_data(canonical: &CanonicalTileID, mask: &TileMask) -> GlobeMeshData {
    let mut vertices = Vec::new();
    let (mut indices, mut segments) = (Vec::new(), Vec::new());
    for part in mask {
        // The part's grid is the grid of the tile it stands in for.
        let z = canonical.z.wrapping_add(part.z);
        let stands_for = CanonicalTileID::new(z, (canonical.x << part.z) + part.x, (canonical.y << part.z) + part.y);
        let mesh = tile_mesh(&stands_for, false, SubdivisionGranularitySetting::globe().tile);
        let first = vertices.len();
        let extent = EXTENT >> part.z;
        for &[x, y] in &mesh.vertices {
            let position = Point::new(
                (part.x as i32 * extent + (i32::from(x) >> part.z)) as i16,
                if y == NORTH_POLE_Y || y == SOUTH_POLE_Y {
                    y
                } else {
                    (part.y as i32 * extent + (i32::from(y) >> part.z)) as i16
                },
            );
            // Texture positions stay inside the tile.
            let clamp = |value: i16| i32::from(value).clamp(0, EXTENT) as u16;
            let texture = Point::new(clamp(position.x), clamp(position.y));
            vertices.push(RasterLayoutVertex::new(position, texture));
        }
        let mut triangles = Indexed { indexes: &mut indices, segments: &mut segments };
        triangles.add(&mut vertices, first, mesh.triangles.iter().map(|t| t.map(u32::from)));
    }
    GlobeMeshData { vertices, indices, segments }
}

/// The geometry of a raster or raster-dem tile's draw: `vertex_count`
/// vertices of `vertices`, and `ranges` of `indexes`.
#[derive(Clone)]
pub(crate) struct TileGeometry {
    pub(crate) vertices: VertexBuffer,
    pub(crate) vertex_count: usize,
    pub(crate) indexes: IndexBuffer,
    pub(crate) ranges: Vec<DrawRange>,
}

impl TileGeometry {
    /// The geometry of `vertices`, drawn by `segments` of `indices`, made
    /// through `res`.
    fn new(
        res: &mut Resources<'_>,
        vertices: &[RasterLayoutVertex],
        indices: &[u16],
        segments: &[SegmentBase],
    ) -> TileGeometry {
        TileGeometry {
            vertices: res.vertices(vertices),
            vertex_count: vertices.len(),
            indexes: res.indexes(indices),
            ranges: segments.iter().map(SegmentBase::range).collect(),
        }
    }
}

/// A layer's geometry of raster or raster-dem tiles by their masks: the
/// whole tile's quad, made once, and the globe's grids.
pub(crate) struct MaskedTileGeometry {
    quad: Option<(VertexBuffer, IndexBuffer)>,
    globe_meshes: GlobeTileMeshCache,
}

impl MaskedTileGeometry {
    #[must_use]
    pub(crate) fn new() -> Self {
        MaskedTileGeometry { quad: None, globe_meshes: GlobeTileMeshCache::new() }
    }

    /// The whole tile's quad, made through `res` the first time.
    pub(crate) fn quad(&mut self, res: &mut Resources<'_>) -> TileGeometry {
        let (vertices, indexes) =
            self.quad.get_or_insert_with(|| (res.vertices(&raster_vertices()), res.indexes(&quad_triangle_indices())));
        TileGeometry { vertices: vertices.clone(), vertex_count: 4, indexes: indexes.clone(), ranges: vec![QUAD_RANGE] }
    }

    /// The geometry of the parts of the tile `canonical` that `mask` keeps,
    /// made through `res`: on the globe, the pole-capped grid of them, and
    /// otherwise the mask's quads, the whole tile's quad, or nothing for a
    /// tile that better tiles cover.
    pub(crate) fn of_mask(
        &mut self,
        res: &mut Resources<'_>,
        projection: ProjectionVariant,
        canonical: &CanonicalTileID,
        mask: &TileMask,
    ) -> TileGeometry {
        if projection == ProjectionVariant::Globe {
            return self.globe_meshes.get(res, canonical, mask).clone();
        }
        if mask.is_empty() {
            return TileGeometry { vertex_count: 0, ranges: Vec::new(), ..self.quad(res) };
        }
        let (vertices, indices, segments) = mask_quads(mask);
        if vertices.is_empty() {
            return self.quad(res);
        }
        TileGeometry::new(res, &vertices, &indices, &segments)
    }

    /// Lets go of the globe's grids in a frame of plain Mercator.
    pub(crate) fn prepare(&mut self, projection: ProjectionVariant) {
        if projection == ProjectionVariant::Mercator {
            self.globe_meshes.clear();
        }
    }
}

struct Entry {
    mesh: TileGeometry,
    last_use: u64,
}

/// The grids a layer has built so far, one per zoom, pole row and mask: the
/// mesh depends on nothing else.
struct GlobeTileMeshCache {
    uses: u64,
    meshes: BTreeMap<(u8, bool, bool, TileMask), Entry>,
}

impl GlobeTileMeshCache {
    const MAX_MESHES: usize = 64;

    /// An empty cache.
    #[must_use]
    fn new() -> Self {
        GlobeTileMeshCache { uses: 0, meshes: BTreeMap::new() }
    }

    /// The globe grid of the parts of the tile `canonical` that `mask`
    /// keeps, made through `res`.
    fn get(&mut self, res: &mut Resources<'_>, canonical: &CanonicalTileID, mask: &TileMask) -> &TileGeometry {
        let key = (canonical.z, canonical.y == 0, canonical.y == (1u32 << canonical.z) - 1, mask.clone());
        // Tiles that are loading go through many masks; the one used longest
        // ago makes room, so the meshes every frame draws stay. The draws share
        // the meshes' buffers, so they keep theirs.
        if !self.meshes.contains_key(&key)
            && self.meshes.len() >= Self::MAX_MESHES
            && let Some(oldest) = self.meshes.iter().min_by_key(|(_, entry)| entry.last_use).map(|(key, _)| key.clone())
        {
            self.meshes.remove(&oldest);
        }
        self.uses += 1;
        let entry = self.meshes.entry(key).or_insert_with(|| {
            let GlobeMeshData { vertices, indices, segments } = globe_mesh_data(canonical, mask);
            Entry { mesh: TileGeometry::new(res, &vertices, &indices, &segments), last_use: 0 }
        });
        entry.last_use = self.uses;
        &entry.mesh
    }

    /// Lets go of every mesh.
    fn clear(&mut self) {
        self.meshes.clear();
    }

    #[cfg(test)]
    #[must_use]
    fn len(&self) -> usize {
        self.meshes.len()
    }
}

#[cfg(test)]
#[path = "quads_test.rs"]
mod tests;
