use std::sync::Arc;

use glam::DVec2;
use mln_style::constants::EXTENT;
use mln_style::feature::{GeometryCollection, GeometryCoordinate, GeometryCoordinates};
use mln_style::geometry::Point;
use mln_style::tile_id::CanonicalTileID;

use super::{FillBuffers, point, subdivide_rounded, tile_point};
use crate::layers::fill::bucket::FillLayoutVertex;
use crate::layers::fill::corners::{Moving, round_polygon};
use crate::layers::segments::{Indexed, MAX_SEGMENT_VERTICES, SegmentBase};
use crate::layers::subdivision::{
    SubdividedPolygon, TILE_BORDER_STRIP_WIDTH, add_tile_border_strips, subdivide_polygon,
};
use crate::layers::tessellator::Tessellator;
use crate::layers::test_support::square;

/// `EXTENT` as a tile coordinate.
const EXTENT_I16: i16 = EXTENT as i16;

fn p(x: i16, y: i16) -> GeometryCoordinate {
    Point::new(x, y)
}

type Triangle = [i16; 6];
type Line = [i16; 4];

/// The buffers of a fill bucket.
#[derive(Default)]
struct Buffers {
    fill_vertices: Vec<FillLayoutVertex>,
    fill_indexes: Vec<u16>,
    fill_segments: Vec<SegmentBase>,
    basic_line_indexes: Vec<u16>,
    basic_line_segments: Vec<SegmentBase>,
    outline_ends: Vec<FillLayoutVertex>,
}

/// Adds the polygons of `geometry` to fresh buffers, and checks that the
/// outline's instances draw the segments its lines do.
fn generate(geometry: &GeometryCollection, canonical: &CanonicalTileID, granularity: u32) -> Buffers {
    let mut buffers = Buffers::default();
    FillBuffers {
        vertices: &mut buffers.fill_vertices,
        outline_ends: &mut buffers.outline_ends,
        triangles: Indexed { indexes: &mut buffers.fill_indexes, segments: &mut buffers.fill_segments },
        lines: Indexed { indexes: &mut buffers.basic_line_indexes, segments: &mut buffers.basic_line_segments },
        arcs: None,
    }
    .add_polygons(geometry, canonical, granularity, &mut Tessellator::default());
    let mut lines = drawn_lines(&buffers.fill_vertices, &buffers.basic_line_indexes, &buffers.basic_line_segments);
    lines.retain(|line| line[..2] != line[2..]);
    lines.sort_unstable();
    assert_eq!(lines, instanced_lines(&buffers));
    buffers
}

/// The segments of the outline's instances, one from each vertex to its
/// outline end, sorted.
fn instanced_lines(buffers: &Buffers) -> Vec<Line> {
    assert_eq!(buffers.fill_vertices.len(), buffers.outline_ends.len());
    let mut lines: Vec<Line> = buffers
        .fill_vertices
        .iter()
        .zip(&buffers.outline_ends)
        .filter(|(vertex, end)| vertex != end)
        .map(|(vertex, end)| [vertex.a1[0], vertex.a1[1], end.a1[0], end.a1[1]])
        .collect();
    lines.sort_unstable();
    lines
}

// The triangles and lines a draw of every segment fetches, in order.
fn drawn_triangles(vertices: &[FillLayoutVertex], indexes: &[u16], segments: &[SegmentBase]) -> Vec<Triangle> {
    let mut triangles = Vec::new();
    for segment in segments {
        assert!(segment.vertex_length <= MAX_SEGMENT_VERTICES);
        let mut i = segment.index_offset;
        while i + 3 <= segment.index_offset + segment.index_length {
            let mut triangle: Triangle = [0; 6];
            for k in 0..3 {
                let position = vertices[segment.vertex_offset + usize::from(indexes[i + k])].a1;
                triangle[k * 2] = position[0];
                triangle[k * 2 + 1] = position[1];
            }
            triangles.push(triangle);
            i += 3;
        }
    }
    triangles
}

fn drawn_lines(vertices: &[FillLayoutVertex], indexes: &[u16], segments: &[SegmentBase]) -> Vec<Line> {
    let mut lines = Vec::new();
    for segment in segments {
        assert!(segment.vertex_length <= MAX_SEGMENT_VERTICES);
        let mut i = segment.index_offset;
        while i + 2 <= segment.index_offset + segment.index_length {
            let a = vertices[segment.vertex_offset + usize::from(indexes[i])].a1;
            let b = vertices[segment.vertex_offset + usize::from(indexes[i + 1])].a1;
            lines.push([a[0], a[1], b[0], b[1]]);
            i += 2;
        }
    }
    lines
}

fn mesh_triangles(mesh: &SubdividedPolygon) -> Vec<Triangle> {
    let position = |i: u32| mesh.vertices[i as usize];
    mesh.triangles
        .iter()
        .map(|&[a, b, c]| {
            let [a, b, c] = [position(a), position(b), position(c)];
            [a.x, a.y, b.x, b.y, c.x, c.y]
        })
        .collect()
}

fn mesh_lines(mesh: &SubdividedPolygon) -> Vec<Line> {
    let position = |i: u32| mesh.vertices[i as usize];
    mesh.lines
        .iter()
        .map(|&[a, b]| {
            let [a, b] = [position(a), position(b)];
            [a.x, a.y, b.x, b.y]
        })
        .collect()
}

fn any_line_outside_tile_x(lines: &[Line]) -> bool {
    lines.iter().any(|line| [line[0], line[2]].iter().any(|&x| x < 0 || i32::from(x) > EXTENT))
}

#[test]
fn the_zoom_zero_globe_outline_stays_inside_the_tile() {
    let wide = square(-2000, 1000, EXTENT_I16 + 2000, 2000);
    for zoom in [0u8, 1] {
        let buffers = generate(&wide, &CanonicalTileID::new(zoom, 0, 0), 8);
        let lines = drawn_lines(&buffers.fill_vertices, &buffers.basic_line_indexes, &buffers.basic_line_segments);
        assert_ne!(lines, Vec::<Line>::new());
        // Only the zoom 0 tile wraps onto itself; every other zoom keeps the
        // outline of its buffer.
        assert_eq!(zoom != 0, any_line_outside_tile_x(&lines), "zoom {zoom}");
    }
}

// MLT tiles carry triangles made for the flat tile: the globe subdivides the
// polygon instead, outline included, exactly as it does a polygon without
// them, while Mercator keeps the tile's own triangles.
#[test]
fn the_globe_subdivides_pretessellated_polygons() {
    const TRIANGLES: [u32; 6] = [0, 1, 2, 0, 2, 3];
    // How many vertices, triangle indexes and outline indexes the fill gets.
    let counts = |geometry: &GeometryCollection, granularity: u32| {
        let buffers = generate(geometry, &CanonicalTileID::new(1, 0, 0), granularity);
        (buffers.fill_vertices.len(), buffers.fill_indexes.len(), buffers.basic_line_indexes.len())
    };
    let mut pretessellated = square(1000, 1000, 7000, 7000);
    pretessellated.set_triangles(Arc::from(&TRIANGLES[..]), 0..TRIANGLES.len());
    assert_eq!(counts(&square(1000, 1000, 7000, 7000), 8), counts(&pretessellated, 8));
    let (vertices, indices, _outline) = counts(&pretessellated, 1);
    assert_eq!(5, vertices);
    assert_eq!(TRIANGLES.len(), indices);
}

#[test]
fn a_subdivided_polygon_beyond_the_index_limit_keeps_its_granularity() {
    // A comb of 400 teeth hanging from a thin bar: 800 vertical edges each
    // crossing 127 cell rows need more vertices than a 16-bit index space
    // holds, so the fill spreads them over several segments rather than
    // coarsening them.
    const TEETH: i16 = 400;
    const STEP: i16 = EXTENT_I16 / (TEETH * 2);
    const BAR: i16 = EXTENT_I16 - STEP;
    let mut ring = GeometryCoordinates::new();
    for i in 0..TEETH {
        let x0 = i * 2 * STEP;
        let x1 = x0 + STEP;
        ring.push(p(x0, BAR));
        ring.push(p(x0, 0));
        ring.push(p(x1, 0));
        ring.push(p(x1, BAR));
    }
    ring.push(p(EXTENT_I16, BAR));
    ring.push(p(EXTENT_I16, EXTENT_I16));
    ring.push(p(0, EXTENT_I16));
    ring.push(p(0, BAR));
    let polygon = GeometryCollection::from(vec![ring]);
    let tile = CanonicalTileID::new(3, 4, 4);

    let buffers = generate(&polygon, &tile, 128);

    let mut full = subdivide_polygon(&polygon, &tile, 128, true, &mut Tessellator::default());
    add_tile_border_strips(&mut full, &tile, TILE_BORDER_STRIP_WIDTH);
    assert!(full.vertices.len() > MAX_SEGMENT_VERTICES);
    assert!(buffers.fill_segments.len() > 1);
    let expected_triangles = mesh_triangles(&full);
    let triangles = drawn_triangles(&buffers.fill_vertices, &buffers.fill_indexes, &buffers.fill_segments);
    assert_eq!(expected_triangles.len(), triangles.len());
    assert_eq!(expected_triangles, triangles);
    let expected_lines = mesh_lines(&full);
    let lines = drawn_lines(&buffers.fill_vertices, &buffers.basic_line_indexes, &buffers.basic_line_segments);
    assert_eq!(expected_lines.len(), lines.len());
    assert_eq!(expected_lines, lines);
}

// On the globe the subdivided rings share their vertices, so a hole that
// touches the outer ring at a vertex starts two segments of the outline
// there: the instanced outline draws the second from a copy of the vertex.
#[test]
fn globe_outline_segments_from_a_shared_vertex() {
    let polygon = GeometryCollection::from(vec![
        vec![p(0, 0), p(0, 2000), p(0, 4000), p(4000, 4000), p(4000, 0), p(0, 0)],
        vec![p(0, 2000), p(1000, 1000), p(1000, 3000), p(0, 2000)],
    ]);
    let buffers = generate(&polygon, &CanonicalTileID::new(3, 4, 4), 8);
    let segments_from_the_shared_vertex = buffers
        .fill_vertices
        .iter()
        .zip(&buffers.outline_ends)
        .filter(|(vertex, end)| vertex.a1 == [0, 2000] && vertex != end)
        .count();
    assert_eq!(2, segments_from_the_shared_vertex);
}

/// Twice the area the triangles cover, counting overlaps twice.
fn covered_area(triangles: &[Triangle]) -> i64 {
    triangles
        .iter()
        .map(|t| {
            let [x0, y0, x1, y1, x2, y2] = t.map(i64::from);
            ((x1 - x0) * (y2 - y0) - (x2 - x0) * (y1 - y0)).abs()
        })
        .sum()
}

/// The outlines and triangles a geometry draws.
fn drawn(buffers: &Buffers) -> (Vec<Triangle>, Vec<Line>) {
    (
        drawn_triangles(&buffers.fill_vertices, &buffers.fill_indexes, &buffers.fill_segments),
        drawn_lines(&buffers.fill_vertices, &buffers.basic_line_indexes, &buffers.basic_line_segments),
    )
}

/// A tile with one layer, `polygons`, of these geometries, which mlt-core
/// stores with their triangles.
fn tessellated_mlt(geometries: &[geo_types::Geometry<i32>]) -> Vec<u8> {
    use mlt_core::encoder::{EncoderConfig, Network, Profile, Tessellation};

    let mut builder = mlt_core::TileLayer::builder("polygons", EXTENT as u32).expect("layer");
    for geometry in geometries {
        builder.feature(geometry.clone()).finish().expect("feature");
    }
    let config = EncoderConfig::from_profile(Profile::Native(Network::Cellular4G))
        .with_tessellation(Tessellation::Always)
        .with_fastpfor(false);
    builder.finish().encode(config).expect("encode")
}

/// The triangles of each polygon feature of `tile`'s only layer, as
/// mlt-core reads them from the tile.
fn carried_triangles(tile: &[u8]) -> Vec<Vec<Triangle>> {
    let mut layers = mlt_core::Parser::default().parse_layers(tile).expect("parse");
    let mlt_core::ParsedLayer::Tag01(layer) =
        layers.remove(0).decode_all(&mut mlt_core::Decoder::default()).expect("decode")
    else {
        panic!("a version 1 layer");
    };
    let values = layer.geometry_values();
    let vertices = values.vertices().expect("vertices");
    let indices = values.index_buffer().expect("an index buffer");
    let offsets = values.triangle_offsets().expect("triangle offsets");
    offsets
        .windows(2)
        .map(|run| {
            indices[run[0] as usize * 3..run[1] as usize * 3]
                .as_chunks::<3>()
                .0
                .iter()
                .map(|corners| {
                    let mut triangle: Triangle = [0; 6];
                    for (k, &i) in corners.iter().enumerate() {
                        triangle[k * 2] = vertices[i as usize * 2] as i16;
                        triangle[k * 2 + 1] = vertices[i as usize * 2 + 1] as i16;
                    }
                    triangle
                })
                .collect()
        })
        .collect()
}

// A polygon from an MLT tile that carries its triangles is filled with
// them, and draws the area and outlines the earcut path draws. Rings with
// holes and multi-polygons check that the indices skip the closing vertex
// each decoded ring gets.
#[test]
fn mlt_polygons_fill_with_the_triangles_the_tile_carries() {
    use geo_types::{Geometry, LineString, MultiPolygon, Polygon};
    use mln_engine::tile::{MltTile, TileData};

    let ring =
        |coords: &[(i32, i32)]| LineString::from(coords.iter().map(|&(x, y)| (x * 20, y * 20)).collect::<Vec<_>>());
    let square = ring(&[(0, 0), (100, 0), (100, 100), (0, 100)]);
    let hole_a = ring(&[(10, 10), (10, 20), (20, 20), (20, 10)]);
    let hole_b = ring(&[(30, 30), (30, 40), (40, 40), (40, 30)]);
    let small = ring(&[(150, 150), (190, 150), (190, 190)]);
    let geometries = [
        Geometry::Polygon(Polygon::new(square.clone(), vec![hole_a.clone(), hole_b])),
        Geometry::MultiPolygon(MultiPolygon(vec![
            Polygon::new(square.clone(), vec![hole_a]),
            Polygon::new(small.clone(), vec![]),
            Polygon::new(small, vec![]),
        ])),
        Geometry::Polygon(Polygon::new(square, vec![])),
    ];
    let tile = tessellated_mlt(&geometries);
    let carried = carried_triangles(&tile);
    let data = TileData::Mlt(MltTile::new(Arc::new(tile), false));
    let layer = data.layer("polygons").expect("layer").expect("the polygons layer");
    let canonical = CanonicalTileID::new(14, 0, 0);
    for (i, carried) in carried.iter().enumerate() {
        let feature = layer.feature(i).expect("feature");
        let geometry = feature.geometry().expect("geometry");
        assert!(!geometry.triangles().is_empty(), "feature {i}");

        let tessellated = generate(&geometry, &canonical, 1);
        let earcut = generate(&GeometryCollection::from(geometry.to_vec()), &canonical, 1);
        let (triangles, lines) = drawn(&tessellated);
        let (earcut_triangles, earcut_lines) = drawn(&earcut);
        assert_eq!(carried, &triangles, "feature {i}");
        assert_eq!(covered_area(&earcut_triangles), covered_area(&triangles), "feature {i}");
        assert_eq!(earcut_lines, lines, "feature {i}");
    }
}

// Triangles that can't be drawn are ignored, and the polygon is
// triangulated as one without them.
#[test]
fn malformed_triangles_fall_back_to_earcut() {
    let polygon = GeometryCollection::from(vec![
        vec![p(0, 0), p(4000, 0), p(4000, 4000), p(0, 4000), p(0, 0)],
        vec![p(1000, 1000), p(1000, 2000), p(2000, 2000), p(2000, 1000), p(1000, 1000)],
    ]);
    let canonical = CanonicalTileID::new(14, 0, 0);
    let earcut = generate(&polygon, &canonical, 1);
    let past_the_vertices: &[u32] = &[0, 1, 2, 0, 2, 10];
    let incomplete: &[u32] = &[0, 1, 2, 0];
    let wrapped: &[u32] = &[0, 1, u32::MAX];
    for triangles in [past_the_vertices, incomplete, wrapped] {
        let mut malformed = polygon.clone();
        malformed.set_triangles(Arc::from(triangles), 0..triangles.len());
        let buffers = generate(&malformed, &canonical, 1);
        assert_eq!(drawn(&earcut), drawn(&buffers), "{triangles:?}");
        assert_eq!(earcut.fill_indexes, buffers.fill_indexes, "{triangles:?}");
    }
}

// A geometry with more vertices than a segment holds is filled with its
// triangles all the same, from several segments.
#[test]
fn pretessellated_geometries_beyond_a_segment_keep_their_triangles() {
    // Rings of 20,001 vertices on a line, which have no area to outline.
    let ring = |y: i16| (0..=20_000).map(|x| p(x, y)).collect::<GeometryCoordinates>();
    let mut geometry = GeometryCollection::from(vec![ring(0), ring(1), ring(2), ring(3)]);
    geometry.set_triangles(Arc::from(&[0u32, 1, 20_001, 0, 20_001, 80_003][..]), 0..6);
    let buffers = generate(&geometry, &CanonicalTileID::new(14, 0, 0), 1);
    assert_eq!(drawn(&buffers), (vec![[0, 0, 1, 0, 0, 1], [0, 0, 0, 1, 20_000, 3]], vec![]));
}

// A ring without an area between two with one keeps its vertices for the
// tile's triangles but draws no outline, and the outline after it still
// follows its own ring.
#[test]
fn pretessellated_outlines_skip_rings_without_an_area() {
    let outer = vec![p(0, 0), p(4000, 0), p(4000, 4000), p(0, 4000), p(0, 0)];
    let flat = vec![p(100, 100), p(200, 100), p(300, 100), p(100, 100)];
    let hole = vec![p(1000, 1000), p(1000, 2000), p(2000, 2000), p(2000, 1000), p(1000, 1000)];
    let geometry = GeometryCollection::from(vec![outer, flat, hole]);
    let mut pretessellated = geometry.clone();
    pretessellated.set_triangles(Arc::from(&[0u32, 1, 2][..]), 0..3);
    let canonical = CanonicalTileID::new(14, 0, 0);
    let earcut = generate(&geometry, &canonical, 1);
    let (_, earcut_lines) = drawn(&earcut);
    let buffers = generate(&pretessellated, &canonical, 1);
    let (_, lines) = drawn(&buffers);
    assert_eq!(earcut_lines, lines);
}

/// Twice the area that `triangles` over `vertices` cover at `cut` tile
/// units of distance, counting overlaps twice.
fn area_at(vertices: &[Moving], triangles: &[[u32; 3]], cut: f64) -> f64 {
    let at = |i: u32| vertices[i as usize].at(cut);
    triangles.iter().map(|t| (at(t[1]) - at(t[0])).perp_dot(at(t[2]) - at(t[0])).abs()).sum()
}

#[test]
fn a_subdivided_rounded_polygon_covers_what_it_does_whole_at_every_distance() {
    let ring = |points: &[(i16, i16)]| points.iter().map(|&(x, y)| Point::new(x, y)).collect::<Vec<_>>();
    let cases = [
        // A large L with a hole, whose corners' cuts span many cells.
        (
            "large",
            vec![
                ring(&[(500, 500), (7500, 500), (7500, 4000), (4000, 4000), (4000, 7500), (500, 7500)]),
                ring(&[(1500, 1500), (1500, 3000), (3000, 3000), (3000, 1500)]),
            ],
            Some(&[0.0, 100.0, 400.0, 1000.0, 2000.0][..]),
        ),
        // Corners whose arcs are a few units long, which round to fewer
        // places than they have vertices, across a cell's border: too
        // small for the area subdivision covers to hold to its rounding.
        ("short", vec![ring(&[(1018, 1018), (1032, 1018), (1032, 1032), (1018, 1032)])], None),
        // Corners some of whose triangles round to lines at whole units,
        // which share vertices with triangles that keep an area: those
        // vertices still move with their corners. Away from 0, the flat
        // triangles that subdivision drops leave sub-unit gaps.
        ("thin", vec![ring(&[(1012, 1012), (1064, 1012), (1064, 1064), (1012, 1064)])], Some(&[0.0][..])),
    ];
    for (name, polygon, area_cuts) in cases {
        check_subdivided(name, &polygon, area_cuts);
    }
}

/// Checks that the subdivided mesh of `polygon` covers what the whole
/// one does at each of `area_cuts`, and that the polygon's vertices
/// move in it as they do whole.
fn check_subdivided(name: &str, polygon: &[Vec<Point<i16>>], area_cuts: Option<&[f64]>) {
    let rounded = round_polygon(polygon).expect("rounds");
    let core_rings: Vec<Vec<Point<f64>>> = rounded
        .core
        .iter()
        .map(|ring| ring.iter().map(|&i| point(rounded.vertices[i as usize].at_max())).collect())
        .collect();
    let core_vertices: Vec<u32> = rounded.core.iter().flatten().copied().collect();
    let mut triangles: Vec<[u32; 3]> =
        Tessellator::default().triangulate(&core_rings).iter().map(|t| t.map(|i| core_vertices[i as usize])).collect();
    triangles.extend_from_slice(&rounded.corners);

    let canonical = CanonicalTileID::new(3, 4, 3);
    let (vertices, subdivided) = subdivide_rounded(&rounded, &triangles, &canonical, 64);
    for &cut in area_cuts.unwrap_or_default() {
        let whole = area_at(&rounded.vertices, &triangles, cut);
        let pieces = area_at(&vertices, &subdivided, cut);
        // Subdivision rounds the vertices it adds to whole units.
        assert!((pieces - whole).abs() < 1e-3 * whole, "{name} at {cut}: {pieces} vs {whole}");
    }
    // Each vertex of a triangle that subdivision keeps, one with an area
    // at whole units, still moves as it does whole, even where several
    // are at one place at their greatest distance.
    let drawn: Vec<u32> = subdivided.iter().flatten().copied().collect();
    let at_max = |i: u32| {
        let p = tile_point(rounded.vertices[i as usize].at_max());
        DVec2::new(f64::from(p.x), f64::from(p.y))
    };
    let kept = triangles.iter().filter(|t| (at_max(t[1]) - at_max(t[0])).perp_dot(at_max(t[2]) - at_max(t[0])) != 0.0);
    for vertex in kept.flatten().map(|&i| &rounded.vertices[i as usize]) {
        let moves_alike =
            |other: &Moving| [0.0, 1.0, 2.0, 1e9].iter().all(|&cut| (other.at(cut) - vertex.at(cut)).length() < 1e-9);
        assert!(drawn.iter().any(|&j| moves_alike(&vertices[j as usize])), "{name}: {vertex:?}");
    }
}
