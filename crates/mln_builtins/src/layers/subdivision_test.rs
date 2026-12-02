use std::collections::{BTreeMap, BTreeSet};

use approx::assert_ulps_eq;
use mln_engine::draw::globe::{NORTH_POLE_Y, SOUTH_POLE_Y};
use mln_style::constants::EXTENT;
use mln_style::feature::{GeometryCollection, GeometryCoordinate};
use mln_style::geometry::Point;
use mln_style::subdivision_granularity::SubdivisionGranularityExpression;
use mln_style::tile_id::CanonicalTileID;

use super::{
    SubdividedPolygon, TILE_BORDER_STRIP_WIDTH, add_tile_border_strips, subdivide_polygon, subdivide_vertex_line,
};
use crate::layers::tessellator::Tessellator;
use crate::layers::test_support::square;

/// `EXTENT` as a tile coordinate.
const E: i16 = EXTENT as i16;

fn p(x: i16, y: i16) -> GeometryCoordinate {
    Point::new(x, y)
}

fn subdivide(polygon: &GeometryCollection, tile: CanonicalTileID, granularity: u32) -> SubdividedPolygon {
    subdivide_polygon(polygon, &tile, granularity, true, &mut Tessellator::default())
}

/// Twice the signed area of a triangle of `vertices`.
fn signed_area(vertices: &[Point<i16>], triangle: [u32; 3]) -> f64 {
    let [a, b, c] = triangle.map(|i| vertices[i as usize]).map(|p| (f64::from(p.x), f64::from(p.y)));
    (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
}

fn total_area(r: &SubdividedPolygon) -> f64 {
    r.triangles.iter().map(|&triangle| signed_area(&r.vertices, triangle).abs() / 2.0).sum()
}

/// Asserts that the mesh covers `area` with triangles all wound the same way.
fn assert_covers(r: &SubdividedPolygon, area: f64) {
    assert_ulps_eq!(area, total_area(r));
    assert!(r.triangles.iter().all(|&triangle| signed_area(&r.vertices, triangle) < 0.0));
}

type Edge = (u32, u32);

fn edge_counts(r: &SubdividedPolygon) -> BTreeMap<Edge, i32> {
    let mut edges = BTreeMap::new();
    for triangle in &r.triangles {
        for k in 0..3 {
            let (a, b) = (triangle[k], triangle[(k + 1) % 3]);
            *edges.entry((a.min(b), a.max(b))).or_insert(0) += 1;
        }
    }
    edges
}

// Every triangle with an edge on the tile's polar side gets its own quad up
// to the pole, and a polygon that reaches past that side has triangles on
// both sides of it, so edges into a pole and edges along that side are
// shared more than twice and are not part of the outline.
fn touches_pole(r: &SubdividedPolygon, edge: Edge) -> bool {
    let y0 = r.vertices[edge.0 as usize].y;
    let y1 = r.vertices[edge.1 as usize].y;
    let at_pole = |y: i16| y == NORTH_POLE_Y || y == SOUTH_POLE_Y;
    if at_pole(y0) || at_pole(y1) {
        return true;
    }
    if y0 != y1 {
        return false;
    }
    let has_vertex_at = |pole: i16| r.vertices.iter().any(|v| v.y == pole);
    (y0 == 0 && has_vertex_at(NORTH_POLE_Y)) || (y0 == E && has_vertex_at(SOUTH_POLE_Y))
}

/// Asserts that the mesh is watertight: no vertex twice, every interior edge
/// shared by exactly two triangles, no T-junctions, and the lines exactly
/// the exposed edges. At zoom 0 the triangles left and right of the tile are
/// dropped, which exposes cut edges that were never outline, so a mesh
/// `clipped_at_zoom_zero` skips that last comparison, as does one built
/// without outlines.
fn assert_watertight(r: &SubdividedPolygon, clipped_at_zoom_zero: bool) {
    let mut seen = BTreeSet::new();
    for (i, vertex) in r.vertices.iter().enumerate() {
        assert!(seen.insert((vertex.x, vertex.y)), "duplicate vertex {i}");
    }

    let edges = edge_counts(r);
    for (edge, count) in &edges {
        assert!(
            *count <= 2 || touches_pole(r, *edge),
            "edge {:?}-{:?} is shared by {count} triangles",
            r.vertices[edge.0 as usize],
            r.vertices[edge.1 as usize],
        );
    }

    // A T-junction is a boundary edge with a vertex strictly inside it.
    for (edge, _) in edges.iter().filter(|(_, count)| **count == 1) {
        let [a, b] = <[_; 2]>::from(*edge).map(|i| r.vertices[i as usize]).map(|v| (f64::from(v.x), f64::from(v.y)));
        for (v, vertex) in r.vertices.iter().enumerate() {
            if v == edge.0 as usize || v == edge.1 as usize {
                continue;
            }
            let (px, py) = (f64::from(vertex.x), f64::from(vertex.y));
            let cross = (b.0 - a.0) * (py - a.1) - (b.1 - a.1) * (px - a.0);
            let dot = (px - a.0) * (b.0 - a.0) + (py - a.1) * (b.1 - a.1);
            let len2 = (b.0 - a.0).powi(2) + (b.1 - a.1).powi(2);
            assert!(cross != 0.0 || dot <= 0.0 || dot >= len2, "T-junction at {vertex:?}");
        }
    }

    if clipped_at_zoom_zero || r.lines.is_empty() {
        return;
    }
    let exposed: BTreeSet<Edge> =
        edges.iter().filter(|(edge, count)| **count == 1 && !touches_pole(r, **edge)).map(|(edge, _)| *edge).collect();
    let mut outline = BTreeSet::new();
    for pair in &r.lines {
        let edge = (pair[0].min(pair[1]), pair[0].max(pair[1]));
        if !touches_pole(r, edge) {
            assert!(outline.insert(edge), "outline edge {}-{} twice", edge.0, edge.1);
        }
    }
    assert_eq!(exposed, outline);
}

fn y_coordinates(r: &SubdividedPolygon) -> BTreeSet<i16> {
    r.vertices.iter().map(|v| v.y).collect()
}

#[test]
fn granularity_halves_each_zoom_down_to_its_minimum() {
    let fill = SubdivisionGranularityExpression::new(128, 2);
    let surface = fill.with_surface_granularity(32);
    for (expression, zoom, expected) in [
        (&fill, 0, 128),
        (&fill, 1, 64),
        (&fill, 6, 2),
        (&fill, 12, 2),
        (&SubdivisionGranularityExpression::new(0, 0), 3, 1),
        // Past the surface granularity, each halving takes two zooms.
        (&surface, 2, 32),
        (&surface, 4, 8),
        (&surface, 5, 8),
        (&surface, 6, 4),
        (&surface, 7, 4),
        (&surface, 8, 2),
        (&surface, u8::MAX, 2),
    ] {
        assert_eq!(expression.granularity_for_zoom_level(zoom), expected, "zoom {zoom}");
    }
}

#[test]
fn a_granularity_of_one_keeps_the_polygon() {
    let result = subdivide(&square(0, 0, 20000, 20000), CanonicalTileID::new(3, 1, 1), 1);
    assert_eq!(vec![p(0, 0), p(20000, 0), p(20000, 20000), p(0, 20000)], result.vertices);
    assert_eq!(2, result.triangles.len());
    assert_covers(&result, 20000.0 * 20000.0);
    assert_eq!(vec![[0, 1], [1, 2], [2, 3], [3, 0]], result.lines);
    assert_watertight(&result, false);
}

#[test]
fn subdivision_splits_on_cell_boundaries_and_keeps_the_area() {
    let result = subdivide(&square(0, 0, E, E), CanonicalTileID::new(3, 1, 1), 4);
    // A 4x4 grid: 25 vertices, 32 triangles, 16 outline edges.
    assert_eq!(25, result.vertices.len());
    assert_eq!(32, result.triangles.len());
    assert_eq!(16, result.lines.len());
    assert_covers(&result, f64::from(EXTENT) * f64::from(EXTENT));
    assert_watertight(&result, false);
}

#[test]
fn border_strips_extend_each_edge_of_a_fill_that_ends_at_the_tile_border() {
    let tile = CanonicalTileID::new(9, 255, 149);
    let mut result = subdivide(&square(0, 0, E, E), tile, 4);
    add_tile_border_strips(&mut result, &tile, TILE_BORDER_STRIP_WIDTH);

    // The grid's 32 triangles, two more for each of its 16 cell edges on the
    // border, and five outer vertices a side.
    assert_eq!(64, result.triangles.len());
    let outside = |c: i16| c == -TILE_BORDER_STRIP_WIDTH || c == E + TILE_BORDER_STRIP_WIDTH;
    assert_eq!(20, result.vertices.iter().filter(|v| outside(v.x) || outside(v.y)).count());
    let width = f64::from(TILE_BORDER_STRIP_WIDTH);
    assert_covers(&result, f64::from(EXTENT) * f64::from(EXTENT) + 4.0 * f64::from(EXTENT) * width);
}

#[test]
fn border_strips_go_only_where_the_fill_ends_on_a_border_with_a_neighbor() {
    let full = square(0, 0, E, E);
    let mid_latitude = CanonicalTileID::new(9, 255, 149);
    // The sides with a strip: north, south, west, east.
    for (tile, polygon, sides) in [
        (mid_latitude, full.clone(), [true; 4]),
        // A fill that goes on past the border has triangles beyond it.
        (mid_latitude, square(-128, -128, E + 128, E + 128), [false; 4]),
        (mid_latitude, square(1000, 1000, 3000, 3000), [false; 4]),
        // Pole borders have no neighbor.
        (CanonicalTileID::new(1, 0, 0), full.clone(), [false, true, true, true]),
        (CanonicalTileID::new(1, 1, 1), full.clone(), [true, false, true, true]),
        // The zoom 0 tile's sides are the poles and the antimeridian.
        (CanonicalTileID::new(0, 0, 0), full, [false; 4]),
    ] {
        let mut result = subdivide(&polygon, tile, 4);
        add_tile_border_strips(&mut result, &tile, TILE_BORDER_STRIP_WIDTH);
        let (near, far) = (-TILE_BORDER_STRIP_WIDTH, E + TILE_BORDER_STRIP_WIDTH);
        let has = |at: fn(&Point<i16>) -> i16, value: i16| result.vertices.iter().any(|v| at(v) == value);
        let found = [has(|v| v.y, near), has(|v| v.y, far), has(|v| v.x, near), has(|v| v.x, far)];
        assert_eq!(found, sides, "{tile:?}, {:?}", polygon[0][0]);
    }
}

#[test]
fn pole_tiles_get_quads_up_to_their_pole() {
    let full = square(0, 0, E, E);
    for (tile, north, south) in [
        (CanonicalTileID::new(1, 0, 0), true, false),
        (CanonicalTileID::new(1, 0, 1), false, true),
        (CanonicalTileID::new(2, 1, 1), false, false),
    ] {
        let result = subdivide(&full, tile, 2);
        let ys = y_coordinates(&result);
        assert_eq!((ys.contains(&NORTH_POLE_Y), ys.contains(&SOUTH_POLE_Y)), (north, south), "{tile:?}");
        assert_watertight(&result, false);
    }
}

#[test]
fn pole_caps_reach_the_pole_where_the_input_touched_it() {
    // The polygon's corner sits on the north pole row, so it is moved off it
    // before the caps are built; the cap at that corner's x still needs a
    // vertex on the pole itself.
    let polygon =
        GeometryCollection::from(vec![vec![p(0, NORTH_POLE_Y), p(E, 0), p(E, E), p(0, E), p(0, NORTH_POLE_Y)]]);
    let result = subdivide(&polygon, CanonicalTileID::new(1, 0, 0), 64);
    let reaches_the_pole = result.triangles.iter().any(|triangle| {
        let has = |vertex: Point<i16>| triangle.iter().any(|&i| result.vertices[i as usize] == vertex);
        has(p(0, 0)) && has(p(0, NORTH_POLE_Y))
    });
    assert!(reaches_the_pole);
}

#[test]
fn zoom_zero_drops_geometry_outside_the_tile() {
    let wide = square(-2000, 1000, E + 2000, 2000);
    let result = subdivide(&wide, CanonicalTileID::new(0, 0, 0), 8);
    // A triangle with any vertex in the buffer is a wrapped copy of geometry
    // the tile itself draws.
    for &index in result.triangles.iter().flatten().chain(result.lines.iter().flatten()) {
        assert!((0..=E).contains(&result.vertices[index as usize].x));
    }
    assert_watertight(&result, true);
}

#[test]
fn a_world_polygon_with_a_buffer_subdivides_watertight() {
    const BUFFER: i16 = 512;
    let world = square(-BUFFER, -BUFFER, E + BUFFER, E + BUFFER);
    for z in [0u8, 1] {
        let result = subdivide(&world, CanonicalTileID::new(z, 0, 0), 128 >> z);
        assert_watertight(&result, z == 0);
    }
}

#[test]
fn a_vertex_line_gets_a_vertex_on_each_cell_boundary_it_crosses() {
    let (half, quarter) = (E / 2, E / 4);
    for (line, granularity, is_ring, expected) in [
        (vec![p(0, 0), p(E, 0)], 1, false, vec![p(0, 0), p(E, 0)]),
        (vec![p(0, 0), p(E, 0)], 4, false, vec![p(0, 0), p(quarter, 0), p(half, 0), p(half + quarter, 0), p(E, 0)]),
        (vec![p(0, 0), p(E, E)], 2, false, vec![p(0, 0), p(half, half), p(E, E)]),
        // A ring closes back at its start.
        (vec![p(0, 0), p(E, 0), p(E, E)], 1, true, vec![p(0, 0), p(E, 0), p(E, E), p(0, 0)]),
    ] {
        assert_eq!(subdivide_vertex_line(&line, granularity, is_ring), expected, "{line:?} at {granularity}");
    }
}
