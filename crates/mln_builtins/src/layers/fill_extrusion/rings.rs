//! The fill extrusions' rings: where the tile's clip cut them, and their
//! corners rounded by `fill-extrusion-rounded-corner-distance`.

use std::f64::consts::PI;

use geometry::Point;
use mln_style::constants::EXTENT;
use mln_style::feature::{GeometryCollection, GeometryCoordinates};

/// Whether the edge from `a` to `b` runs along a line the tile was clipped
/// at. Clipping cuts on the buffer around the tile, so such an edge lies
/// outside it, and belongs to the cut rather than to the feature.
#[must_use]
pub(crate) fn is_boundary_edge(a: Point<i16>, b: Point<i16>) -> bool {
    let outside = |v: i16| v < 0 || i32::from(v) > EXTENT;
    (a.x == b.x && outside(a.x)) || (a.y == b.y && outside(a.y))
}

/// Whether all of `ring` lies beyond one edge of the tile, in its buffer.
#[must_use]
pub(crate) fn is_entirely_outside(ring: &[Point<i16>]) -> bool {
    let extent = |v: i16| i32::from(v);
    ring.iter().all(|p| p.x < 0)
        || ring.iter().all(|p| extent(p.x) > EXTENT)
        || ring.iter().all(|p| p.y < 0)
        || ring.iter().all(|p| extent(p.y) > EXTENT)
}

/// Replaces each corner of the rings of `polygon` with an arc whose ends
/// lie `corner_distance` tile units from the corner along its edges, or 20%
/// of the shorter edge if that is less, in steps of at most 30°.
///
/// Corners that turn by less than 5° or nearly reverse stay sharp, and so
/// do corners on a line the tile was clipped at: the neighbouring tile cuts
/// the feature elsewhere, and the two halves have to meet. The vertices are
/// rounded to whole tile units, dropping any that then repeat the one
/// before, since arcs finer than a unit would triangulate into spikes. A
/// ring with fewer than three distinct vertices, before or after rounding,
/// is kept as it is. Closed rings stay closed.
#[must_use]
pub(crate) fn round_polygon_corners(polygon: &GeometryCollection, corner_distance: f64) -> GeometryCollection {
    GeometryCollection::from(polygon.iter().map(|ring| round_ring(ring, corner_distance)).collect::<Vec<_>>())
}

fn round_ring(ring: &GeometryCoordinates, corner_distance: f64) -> GeometryCoordinates {
    let closed = ring.len() > 1 && ring.first() == ring.last();
    let vertex_count = if closed { ring.len() - 1 } else { ring.len() };
    if vertex_count < 3 {
        return ring.clone();
    }

    let mut rounded = Vec::with_capacity(vertex_count * 4);
    let mut previous_is_boundary = is_boundary_edge(ring[vertex_count - 1], ring[0]);
    for i in 0..vertex_count {
        let previous = ring[(i + vertex_count - 1) % vertex_count];
        let corner = ring[i];
        let next = ring[(i + 1) % vertex_count];
        let next_is_boundary = is_boundary_edge(corner, next);
        if previous_is_boundary || next_is_boundary {
            rounded.push(Point::new(f64::from(corner.x), f64::from(corner.y)));
        } else {
            append_round_corner(&mut rounded, previous, corner, next, corner_distance);
        }
        previous_is_boundary = next_is_boundary;
    }

    // Halves round up, as in GL JS. The arcs lie within the corners they
    // replace, so they fit an i16.
    let snap = |v: f64| (v + 0.5).floor() as i16;
    let mut snapped = GeometryCoordinates::with_capacity(rounded.len() + 1);
    for p in rounded {
        let p = Point::new(snap(p.x), snap(p.y));
        if snapped.last() != Some(&p) {
            snapped.push(p);
        }
    }
    while snapped.len() > 1 && snapped.first() == snapped.last() {
        snapped.pop();
    }
    if snapped.len() < 3 {
        return ring.clone();
    }
    if closed {
        snapped.push(snapped[0]);
    }
    snapped
}

/// Appends to `ring` the arc that replaces `corner`, between `previous` and
/// `next`, or the corner itself when it is too shallow or too sharp to
/// round.
fn append_round_corner(
    ring: &mut Vec<Point<f64>>,
    previous: Point<i16>,
    corner: Point<i16>,
    next: Point<i16>,
    corner_distance: f64,
) {
    const MAX_EDGE_FRACTION: f64 = 0.2;

    let c = Point::new(f64::from(corner.x), f64::from(corner.y));
    let towards = |p: Point<i16>| Point::new(f64::from(p.x) - c.x, f64::from(p.y) - c.y);
    let (a, b) = (towards(previous), towards(next));
    let (len_a, len_b) = (a.x.hypot(a.y), b.x.hypot(b.y));
    if len_a == 0.0 || len_b == 0.0 {
        ring.push(c);
        return;
    }
    let ua = Point::new(a.x / len_a, a.y / len_a);
    let ub = Point::new(b.x / len_b, b.y / len_b);

    let dot = ua.x * ub.x + ua.y * ub.y;
    if dot.abs() > mln_style::math::deg2rad(5.0).cos() {
        ring.push(c);
        return;
    }

    let r = corner_distance.min(len_a * MAX_EDGE_FRACTION).min(len_b * MAX_EDGE_FRACTION);
    let tangent_a = Point::new(c.x + ua.x * r, c.y + ua.y * r);
    let tangent_b = Point::new(c.x + ub.x * r, c.y + ub.y * r);

    // The arc's center lies on the bisector, r / cos(θ/2) from the corner.
    let bisector = Point::new(ua.x + ub.x, ua.y + ub.y);
    let to_center = r / f64::midpoint(1.0, dot).sqrt() / bisector.x.hypot(bisector.y);
    let center = Point::new(c.x + bisector.x * to_center, c.y + bisector.y * to_center);

    // Rotates tangent A around the center onto tangent B, the short way.
    let from = Point::new(tangent_a.x - center.x, tangent_a.y - center.y);
    let to = Point::new(tangent_b.x - center.x, tangent_b.y - center.y);
    let sweep = (from.x * to.y - from.y * to.x).atan2(from.x * to.x + from.y * to.y);
    // The epsilon keeps rounding error from adding a step at a multiple of 30°.
    let steps = ((sweep.abs() / (PI / 6.0) - 1e-6).ceil() as i32).max(2);
    for step in 0..=steps {
        let (sin, cos) = (sweep * f64::from(step) / f64::from(steps)).sin_cos();
        ring.push(Point::new(center.x + cos * from.x - sin * from.y, center.y + sin * from.x + cos * from.y));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ring(points: &[(i16, i16)]) -> GeometryCoordinates {
        points.iter().map(|&(x, y)| Point::new(x, y)).collect()
    }

    fn collection(rings: &[&[(i16, i16)]]) -> GeometryCollection {
        GeometryCollection::from(rings.iter().map(|r| ring(r)).collect::<Vec<_>>())
    }

    fn points(ring: &GeometryCoordinates) -> Vec<(i16, i16)> {
        ring.iter().map(|p| (p.x, p.y)).collect()
    }

    #[test]
    fn round_polygon_corners_square() {
        let polygon = collection(&[&[(0, 0), (100, 0), (100, 100), (0, 100), (0, 0)]]);
        let rounded = round_polygon_corners(&polygon, 10.0);

        // Each right angle turns in three 30° steps around a center 10 units
        // in from the corner, and the vertices snap to whole units.
        assert_eq!(
            points(&rounded[0]),
            [
                (0, 10),
                (1, 5),
                (5, 1),
                (10, 0),
                (90, 0),
                (95, 1),
                (99, 5),
                (100, 10),
                (100, 90),
                (99, 95),
                (95, 99),
                (90, 100),
                (10, 100),
                (5, 99),
                (1, 95),
                (0, 90),
                (0, 10),
            ]
        );
    }

    #[test]
    fn round_polygon_corners_clamps_to_a_fifth_of_the_shorter_edge() {
        let polygon = collection(&[&[(0, 0), (100, 0), (100, 50), (0, 50), (0, 0)]]);
        let rounded = round_polygon_corners(&polygon, 1000.0);

        // The shorter edges are 50 long: every arc starts and ends 10 away.
        assert_eq!(points(&rounded[0])[..5], [(0, 10), (1, 5), (5, 1), (10, 0), (90, 0)]);
    }

    #[test]
    fn round_polygon_corners_keeps_corners_on_clip_lines_sharp() {
        // The edge at x = -64 is where the tile's buffer clipped the feature.
        let polygon = collection(&[&[(-64, 0), (100, 0), (100, 100), (-64, 100), (-64, 0)]]);
        let rounded = round_polygon_corners(&polygon, 10.0);

        let rounded = points(&rounded[0]);
        assert_eq!(rounded.len(), 2 * 4 + 2 + 1);
        assert_eq!(rounded[0], (-64, 0));
        assert!(rounded.contains(&(-64, 100)));
        assert!(!rounded.contains(&(100, 0)));
    }

    #[test]
    fn round_polygon_corners_drops_vertices_that_snap_together() {
        // Arcs under half a unit snap back onto their corners.
        let polygon = collection(&[&[(0, 0), (100, 0), (100, 100), (0, 100), (0, 0)]]);
        assert_eq!(round_polygon_corners(&polygon, 0.4), polygon);
    }

    #[test]
    fn round_polygon_corners_rounds_every_ring() {
        let polygon = collection(&[
            &[(0, 0), (100, 0), (100, 100), (0, 100), (0, 0)],
            &[(25, 25), (25, 75), (75, 75), (75, 25), (25, 25)],
        ]);
        let rounded = round_polygon_corners(&polygon, 5.0);

        assert_eq!(rounded.len(), 2);
        assert_eq!(rounded[0].len(), 17);
        assert_eq!(rounded[1].len(), 17);
        assert_eq!(rounded[1].first(), rounded[1].last());
        assert_eq!(points(&rounded[1])[0], (30, 25));
    }

    #[test]
    fn round_polygon_corners_keeps_straight_and_reversing_vertices() {
        // (50, 0) lies on a straight edge; at (200, 1) the ring turns back.
        let polygon = collection(&[&[(0, 0), (50, 0), (200, 1), (0, 2), (0, 0)]]);
        let rounded = points(&round_polygon_corners(&polygon, 10.0)[0]);

        assert!(rounded.contains(&(50, 0)));
        assert!(rounded.contains(&(200, 1)));
    }

    #[test]
    fn is_entirely_outside_needs_every_vertex_past_one_edge() {
        assert!(is_entirely_outside(&ring(&[(8200, 0), (9000, 100), (8193, 9000)])));
        assert!(is_entirely_outside(&ring(&[(0, -5), (100, -1), (50, -2000)])));
        // Each vertex is outside, but past different edges.
        assert!(!is_entirely_outside(&ring(&[(-10, 100), (100, -10), (-10, -10)])));
        assert!(!is_entirely_outside(&ring(&[(8192, 0), (9000, 100), (9000, 9000)])));
    }

    #[test]
    fn round_polygon_corners_keeps_degenerate_rings() {
        let polygon = collection(&[&[], &[(1, 1)], &[(1, 1), (1, 1)], &[(0, 0), (9, 0), (0, 0)]]);
        assert_eq!(round_polygon_corners(&polygon, 10.0), polygon);
    }
}
