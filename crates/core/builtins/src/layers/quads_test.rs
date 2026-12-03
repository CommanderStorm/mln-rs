use std::collections::BTreeSet;

use mln_engine::draw::globe::{NORTH_POLE_Y, tile_mesh};
use mln_engine::layer::RasterLayoutVertex;
use mln_style::constants::EXTENT;
use mln_style::geometry::Point;
use mln_style::subdivision_granularity::SubdivisionGranularitySetting;
use mln_style::tile_id::CanonicalTileID;

use super::{
    GlobeTileMeshCache, MAX_SEGMENT_VERTICES, MaskQuads, StoredQuads, TileMask, globe_mesh_data, mask_quads,
    pulled_quads_ranges, quads_ranges,
};
use crate::layers::test_support::with_resources;

/// `EXTENT` as a tile coordinate.
const EXTENT_I16: i16 = EXTENT as i16;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct GlobeTestVertex {
    position: [i16; 2],
    texture: [u16; 2],
}

fn globe_test_vertex(position: Point<i16>, texture: Point<u16>) -> GlobeTestVertex {
    GlobeTestVertex { position: [position.x, position.y], texture: [texture.x, texture.y] }
}

fn mask(parts: &[(u8, u32, u32)]) -> TileMask {
    parts.iter().map(|&(z, x, y)| CanonicalTileID::new(z, x, y)).collect()
}

#[test]
fn a_masked_globe_mesh_keeps_the_uncovered_parts_gridded_like_their_tiles() {
    let tile = CanonicalTileID::new(1, 0, 0);
    let masked = globe_mesh_data(&tile, &mask(&[(1, 1, 0), (1, 0, 1), (1, 1, 1)]), globe_test_vertex);
    let child = globe_mesh_data(&CanonicalTileID::new(2, 0, 0), &mask(&[(0, 0, 0)]), globe_test_vertex);
    let vertices = &masked.vertices;
    let indices = &masked.indices;
    assert_eq!(1, masked.segments.len());

    for triangle in indices.as_chunks::<3>().0 {
        let mut x = 0.0;
        let mut y = 0.0;
        for &index in triangle {
            x += f64::from(vertices[usize::from(index)].position[0]) / 3.0;
            y += f64::from(vertices[usize::from(index)].position[1]) / 3.0;
        }
        assert!(
            !(x < f64::from(EXTENT / 2) && y >= 0.0 && y < f64::from(EXTENT / 2)),
            "triangle in the covered quadrant at {x}, {y}"
        );
    }

    let mut masked_edge = BTreeSet::new();
    for vertex in vertices {
        if vertex.position[0] == EXTENT_I16 / 2 && vertex.position[1] >= 0 && vertex.position[1] <= EXTENT_I16 / 2 {
            masked_edge.insert(vertex.position[1]);
        }
    }
    let mut child_edge = BTreeSet::new();
    for vertex in &child.vertices {
        if vertex.position[0] == EXTENT_I16 && vertex.position[1] >= 0 {
            child_edge.insert(vertex.position[1] / 2);
        }
    }
    assert_eq!(child_edge, masked_edge);
    assert_eq!(33, masked_edge.len());

    let mut north_pole = 0;
    for vertex in vertices {
        if vertex.position[1] == NORTH_POLE_Y {
            assert!(vertex.position[0] >= EXTENT_I16 / 2);
            north_pole += 1;
        }
    }
    assert_eq!(33, north_pole);

    let full = globe_mesh_data(&tile, &mask(&[(0, 0, 0)]), globe_test_vertex);
    let grid = tile_mesh(&tile, false, SubdivisionGranularitySetting::globe().tile);
    assert_eq!(grid.vertices.len(), full.vertices.len());
    for (grid, vertex) in grid.vertices.iter().zip(&full.vertices) {
        assert_eq!(*grid, vertex.position);
    }
    assert_eq!(grid.triangles.as_flattened(), full.indices);

    assert_eq!(globe_mesh_data(&tile, &TileMask::new(), globe_test_vertex).vertices.len(), 0);
}

// However many masks the tiles go through while they load, a layer's cache of
// globe meshes stays bounded.
#[test]
fn globe_mesh_cache_stays_bounded() {
    with_resources(|res| {
        let mut cache: GlobeTileMeshCache<GlobeTestVertex> = GlobeTileMeshCache::new();
        let tile = CanonicalTileID::new(3, 2, 2);
        for i in 0..1000u32 {
            let child = i % 256;
            cache.get(res, &tile, &mask(&[(4, child % 16, child / 16)]), globe_test_vertex);
            assert!(cache.len() <= 64, "{i}");
        }
    });
}

// A frame draws most tiles whole while one loading tile goes through a new
// mask each time: the whole tile's mesh, used every frame, outlasts the
// masks.
#[test]
fn globe_mesh_cache_keeps_the_meshes_in_use() {
    with_resources(|res| {
        let mut cache: GlobeTileMeshCache<GlobeTestVertex> = GlobeTileMeshCache::new();
        let tile = CanonicalTileID::new(3, 2, 2);
        let whole = mask(&[(0, 0, 0)]);
        let vertices = cache.get(res, &tile, &whole, globe_test_vertex).vertices.clone();
        for i in 0..256u32 {
            cache.get(res, &tile, &mask(&[(4, i % 16, i / 16)]), globe_test_vertex);
            assert!(vertices == cache.get(res, &tile, &whole, globe_test_vertex).vertices, "{i}");
        }
    });
}

#[test]
fn a_mask_draws_a_quad_for_each_of_its_parts() {
    // The rectangles of the quads, left, top, right and bottom.
    for (parts, quads) in [
        (&[][..], &[][..]),
        // The whole tile draws the tile's own quad.
        (&[(0, 0, 0)], &[]),
        (&[(1, 0, 0), (1, 1, 1)], &[(0, 0, 4096, 4096), (4096, 4096, 8192, 8192)]),
        (
            &[(1, 0, 1), (1, 1, 0), (2, 2, 3), (2, 3, 2), (3, 6, 7), (3, 7, 6)],
            &[
                (0, 4096, 4096, 8192),
                (4096, 0, 8192, 4096),
                (4096, 6144, 6144, 8192),
                (6144, 4096, 8192, 6144),
                (6144, 7168, 7168, 8192),
                (7168, 6144, 8192, 7168),
            ],
        ),
    ] {
        let (vertices, indices, segments) = mask_quads(&mask(parts));
        let corner = |x: i16, y: i16| RasterLayoutVertex::new(Point::new(x, y), Point::new(x as u16, y as u16));
        let expected: Vec<RasterLayoutVertex> =
            quads.iter().flat_map(|&(l, t, r, b)| [corner(l, t), corner(r, t), corner(l, b), corner(r, b)]).collect();
        assert_eq!(vertices, expected, "{parts:?}");
        let expected: Vec<u16> = (0..quads.len() as u16).flat_map(|q| [0, 1, 2, 1, 2, 3].map(|i| 4 * q + i)).collect();
        assert_eq!(indices, expected, "{parts:?}");
        let segments: Vec<_> =
            segments.iter().map(|s| (s.vertex_offset, s.index_offset, s.vertex_length, s.index_length)).collect();
        let expected = if quads.is_empty() { vec![] } else { vec![(0, 0, 4 * quads.len(), 6 * quads.len())] };
        assert_eq!(segments, expected, "{parts:?}");
    }
}

#[test]
fn a_masks_stored_quads_are_its_quads() {
    with_resources(|res| {
        let MaskQuads::Quads(quads) = StoredQuads::of_mask(res, &mask(&[(1, 0, 0), (1, 1, 1)])) else {
            panic!("the mask's quads");
        };
        assert_eq!(quads.vertices.count(), 8);
        assert!(
            matches!(StoredQuads::of_mask(res, &mask(&[(0, 0, 0)])), MaskQuads::Whole),
            "the whole tile draws the tile's quad"
        );
        assert!(matches!(StoredQuads::of_mask(res, &mask(&[])), MaskQuads::Nothing), "a covered tile draws nothing");
    });
}

// The ranges draw every quad from the start of the shared quad indexes,
// which address no more vertices than 16 bits do.
#[test]
fn quad_ranges_draw_every_quad_within_the_index_limit() {
    let most = MAX_SEGMENT_VERTICES / 4;
    let ranges = |ranges: Vec<mln_engine::draw::DrawRange>| -> Vec<_> {
        ranges
            .iter()
            .map(|r| (r.base_vertex, r.first_instance, r.first_index, r.index_count, r.instance_count))
            .collect()
    };
    assert_eq!(ranges(quads_ranges(0)), []);
    let (most_u32, most_i32) = (most as u32, most as i32);
    assert_eq!(ranges(quads_ranges(most + 2)), [(0, 0, 0, 6 * most_u32, 1), (4 * most_i32, 0, 0, 12, 1)]);
    // A shader that pulls each quad by its number starts each range at its
    // first quad's instance instead.
    assert_eq!(ranges(pulled_quads_ranges(most + 2)), [(0, 0, 0, 6 * most_u32, 1), (0, most_u32, 0, 12, 1)]);
}
