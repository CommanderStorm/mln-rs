use mln_engine::layer::binders::LayerBinders;
use mln_style::constants::EXTENT;
use mln_style::feature::{GeometryCollection, GeometryCoordinates};
use mln_style::geometry::Point;
use mln_style::layers::fill_extrusion_layer_properties::FillExtrusionLayoutProperties;
use mln_style::property::evaluated::Evaluated;
use mln_style::property::stage::PossiblyEvaluated;
use mln_style::subdivision_granularity::SubdivisionGranularitySetting;
use mln_style::tile_id::CanonicalTileID;

use super::{FillExtrusionBucket, shared_wall_normals};
use crate::layers::fill_extrusion::rings::is_boundary_edge;
use crate::layers::segments::MAX_SEGMENT_VERTICES;
use crate::layers::subdivision::subdivide_polygon;
use crate::layers::tessellator::Tessellator;
use crate::layers::test_support::{collection, square};

/// `EXTENT` as a tile coordinate.
const E: i16 = EXTENT as i16;

#[test]
fn walls_by_clip_lines_keep_their_own_normals() {
    // The edge from (-64, 100) to (-64, 0) is a clip line, and the ring goes
    // on almost straight from it.
    let ring = [(-64, 100), (-64, 0), (-60, -100), (-56, -200)].map(|(x, y)| Point::new(x, y));
    let shared = shared_wall_normals(&ring, |a, b| a != b && !is_boundary_edge(a, b));
    assert_eq!(shared[1], None);
    assert!(shared[2].is_some());
}

#[test]
fn a_polygon_rounded_off_the_tile_adds_nothing() {
    // Only the corner at (0, 100) is on the tile, and rounding cuts it off.
    let triangle = collection(&[&[(0, 100), (-10, 90), (-10, 110), (0, 100)]]);
    let layout = FillExtrusionLayoutProperties::<PossiblyEvaluated> {
        fill_extrusion_rounded_corner_distance: Evaluated::Constant(100.0),
    };
    let mut bucket = FillExtrusionBucket::new(layout, LayerBinders::default(), SubdivisionGranularitySetting::none());
    bucket.add_geometry(&triangle, &CanonicalTileID::new(16, 32768, 32768), &mut Tessellator::default());
    assert!(!bucket.has_data());
}

/// Extrudes `polygon` on the globe tile `tile`, and checks that every
/// segment has something to draw, stays within its 16-bit indexes and keeps
/// to its own vertices.
fn extrude_on_the_globe(polygon: &GeometryCollection, tile: &CanonicalTileID) -> FillExtrusionBucket {
    let mut bucket = FillExtrusionBucket::new(
        FillExtrusionLayoutProperties::<PossiblyEvaluated>::default(),
        LayerBinders::default(),
        SubdivisionGranularitySetting::globe(),
    );
    bucket.add_geometry(polygon, tile, &mut Tessellator::default());
    let mut segments_end = 0;
    let triangles = bucket.triangles.data();
    for segment in &bucket.triangle_segments {
        assert!(segment.vertex_length <= MAX_SEGMENT_VERTICES);
        assert!(segment.index_length > 0);
        assert!(segment.vertex_offset >= segments_end);
        let indexes = &triangles[segment.index_offset..segment.index_offset + segment.index_length];
        assert!(indexes.iter().all(|&i| usize::from(i) < segment.vertex_length));
        segments_end = segment.vertex_offset + segment.vertex_length;
    }
    drop(triangles);
    assert!(segments_end <= bucket.vertices.len());
    bucket
}

/// A ring with a fine zigzag along two of its sides: about 9,600 vertices on
/// a tile, whatever the granularity.
fn fine_zigzag() -> GeometryCollection {
    let mut ring = GeometryCoordinates::new();
    for x in 0..E {
        ring.push(Point::new(x, if x % 2 == 0 { 0 } else { 2 }));
    }
    for y in (0..E).step_by(6) {
        ring.push(Point::new(if y % 12 == 0 { E } else { E - 2 }, y));
    }
    ring.extend([Point::new(E, E), Point::new(0, E), Point::new(0, 0)]);
    GeometryCollection::from(vec![ring])
}

/// The granularity the roof was subdivided at, found from the triangles
/// drawn last; 0 when there is none.
fn roof_granularity(bucket: &FillExtrusionBucket, polygon: &GeometryCollection, tile: &CanonicalTileID) -> u32 {
    let (vertices, triangles) = (bucket.vertices.data(), bucket.triangles.data());
    let drawn: Vec<[i16; 2]> = bucket
        .triangle_segments
        .iter()
        .flat_map(|segment| {
            triangles[segment.index_offset..segment.index_offset + segment.index_length]
                .iter()
                .map(|&i| vertices[segment.vertex_offset + usize::from(i)].a1)
        })
        .collect();
    let mut granularity = SubdivisionGranularitySetting::globe().fill.granularity_for_zoom_level(tile.z);
    while granularity >= 1 {
        let roof = subdivide_polygon(polygon, tile, granularity, false, &mut Tessellator::default());
        let corners: Vec<[i16; 2]> =
            roof.triangles.iter().flatten().map(|&i| roof.vertices[i as usize]).map(|v| [v.x, v.y]).collect();
        if drawn.ends_with(&corners) {
            return granularity;
        }
        granularity /= 2;
    }
    0
}

#[test]
fn a_roof_counts_its_vertices_once() {
    // A tile-sized roof at zoom 0 has 16,899 vertices: too many to count five
    // times over, few enough to fit once.
    let tile = CanonicalTileID::new(0, 0, 0);
    let polygon = square(0, 0, E, E);
    assert_eq!(128, roof_granularity(&extrude_on_the_globe(&polygon, &tile), &polygon, &tile));
}

#[test]
fn a_roof_beside_long_walls_takes_a_segment_of_its_own() {
    // The zigzag makes a ring of 9,644 vertices, which only the walls draw,
    // and a roof of 42,372 at the zoom's granularity, few enough for a
    // segment of their own.
    let polygon = fine_zigzag();
    let tile = CanonicalTileID::new(4, 5, 5);
    let bucket = extrude_on_the_globe(&polygon, &tile);
    let roof = subdivide_polygon(&polygon, &tile, 8, false, &mut Tessellator::default());
    let last = bucket.triangle_segments.last().expect("segment");
    assert_eq!(roof.vertices.len(), last.vertex_length);
    assert_eq!(roof.triangles.len() * 3, last.index_length);
    assert_eq!(8, roof_granularity(&bucket, &polygon, &tile));
}

#[test]
fn a_roof_beyond_the_index_limit_keeps_its_granularity() {
    // At zoom 1 the zigzag's roof needs more vertices than a 16-bit index
    // space holds, so it is spread over several segments rather than
    // coarsened.
    let polygon = fine_zigzag();
    let tile = CanonicalTileID::new(1, 0, 0);
    let roof = subdivide_polygon(&polygon, &tile, 64, false, &mut Tessellator::default());
    assert!(roof.vertices.len() > MAX_SEGMENT_VERTICES);
    let bucket = extrude_on_the_globe(&polygon, &tile);
    assert!(bucket.triangle_segments.len() >= 2);
    assert_eq!(64, roof_granularity(&bucket, &polygon, &tile));
}
