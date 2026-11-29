//! Where a query's lines of sight meet the extrusions, as GL JS's
//! `checkIntersection` finds it: against the roofs and walls projected into
//! the view.

use geometry::Point;
use glam::Vec2;
use mln_engine::geo::intersection_tests::{polygons_intersect, ring_contains, rings_cross};
use mln_engine::layer::{Hit, QueryRegion};
use mln_style::feature::{GeometryCollection, GeometryCoordinate, classify_rings};

use crate::layers::fill_extrusion::bucket::polygon_centroid;
use crate::layers::fill_extrusion::rings::is_boundary_edge;

/// A point of an extrusion as the view shows it: in pixels from the view's
/// bottom left, and how far from the camera.
#[derive(Clone, Copy)]
struct Shown {
    at: Vec2,
    distance: f64,
}

/// Where `region`'s query meets the extrusions of the polygons of
/// `geometry`, from `base` to `height` meters up and moved by `offset` tile
/// units: at the distance from the camera of the nearest roof or wall it
/// meets ([`distance`]). Over terrain, each polygon stands on the ground
/// under its centroid, as the layer draws it, its base 10 m lower where it
/// is at the ground. Like the layer, it has no walls along the lines the
/// tile was clipped at.
pub(crate) fn hit(
    region: &QueryRegion<'_>,
    geometry: &GeometryCollection,
    base: f64,
    height: f64,
    offset: Vec2,
) -> Hit {
    let size = region.view.size();
    let query: Vec<Vec2> =
        region.screen.iter().map(|p| Vec2::new(p.x as f32, size.height as f32 - p.y as f32)).collect();
    let show = |p: &GeometryCoordinate, elevation: f64| {
        let point = Point::new(f64::from(p.x) + f64::from(offset.x), f64::from(p.y) + f64::from(offset.y));
        let projected = region.projector.project(&point, elevation);
        let at = Vec2::new(
            (projected.point.x as f32 + 1.0) * size.width as f32 * 0.5,
            (projected.point.y as f32 + 1.0) * size.height as f32 * 0.5,
        );
        Shown { at, distance: projected.signed_distance_from_camera }
    };
    let positions = |ring: &[Shown]| ring.iter().map(|p| p.at).collect::<Vec<_>>();

    let mut nearest = f64::INFINITY;
    for polygon in classify_rings(geometry) {
        let [x, y] = polygon_centroid(&polygon);
        let ground = region.ground_height(GeometryCoordinate::new(x, y));
        let base = if region.ground.is_some() && base == 0.0 { -10.0 } else { base };
        let rings: Vec<(Vec<Shown>, Vec<Shown>)> = polygon
            .iter()
            .map(|ring| {
                let shown = |elevation| ring.iter().map(|p| show(p, ground + elevation)).collect::<Vec<_>>();
                (shown(base), shown(height))
            })
            .collect();

        let roof: Vec<Vec<Vec2>> = rings.iter().map(|(_, top)| positions(top)).collect();
        if meets_roof(&query, &roof)
            && let Some((_, outer)) = rings.first()
        {
            nearest = nearest.min(distance(&query, outer));
        }
        for (ring, (bottom, top)) in polygon.iter().zip(&rings) {
            for i in 0..top.len() {
                let j = (i + 1) % top.len();
                if ring[i] == ring[j] || is_boundary_edge(ring[i], ring[j]) {
                    continue;
                }
                let face = [top[i], top[j], bottom[j], bottom[i]];
                if polygons_intersect(&query, &positions(&face)) {
                    nearest = nearest.min(distance(&query, &face));
                }
            }
        }
    }
    if nearest.is_finite() { Hit::At(nearest) } else { Hit::Miss }
}

/// Whether `query` meets the roof of `rings`, an outer ring and its holes,
/// as the view shows them: it meets the outer ring and doesn't lie inside a
/// hole.
fn meets_roof(query: &[Vec2], rings: &[Vec<Vec2>]) -> bool {
    let Some((outer, holes)) = rings.split_first() else {
        return false;
    };
    polygons_intersect(query, outer)
        && !holes.iter().any(|hole| query.iter().all(|&p| ring_contains(hole, p)) && !rings_cross(query, hole))
}

/// How far from the camera `query` meets the flat `face`: for a point, where
/// its line of sight meets the face's plane, through the first corners that
/// span it; for a polygon, the face's nearest corner. Infinite for a face
/// with no span.
fn distance(query: &[Vec2], face: &[Shown]) -> f64 {
    let [point] = query else {
        return face.iter().map(|p| p.distance).fold(f64::INFINITY, f64::min);
    };
    let Some((a, rest)) = face.split_first() else {
        return f64::INFINITY;
    };
    let Some(i) = rest.iter().position(|b| b.at != a.at) else {
        return f64::INFINITY;
    };
    let b = rest[i];
    // The inverse of the distance runs linearly across the view.
    let (p, ab) = (point.as_dvec2() - a.at.as_dvec2(), b.at.as_dvec2() - a.at.as_dvec2());
    for c in &rest[i + 1..] {
        let ac = c.at.as_dvec2() - a.at.as_dvec2();
        let (ab_ab, ab_ac, ac_ac) = (ab.dot(ab), ab.dot(ac), ac.dot(ac));
        let denominator = ab_ab * ac_ac - ab_ac * ab_ac;
        let v = (ac_ac * p.dot(ab) - ab_ac * p.dot(ac)) / denominator;
        let w = (ab_ab * p.dot(ac) - ab_ac * p.dot(ab)) / denominator;
        let u = 1.0 - v - w;
        let inverse = u / a.distance + v / b.distance + w / c.distance;
        let distance = 1.0 / inverse;
        if distance.is_finite() {
            return distance;
        }
    }
    f64::INFINITY
}

#[cfg(test)]
mod tests {
    use glam::Vec2;

    use super::meets_roof;

    #[test]
    fn a_query_in_a_courtyard_misses_the_roof() {
        let square = |min: f32, max: f32| {
            vec![Vec2::new(min, min), Vec2::new(max, min), Vec2::new(max, max), Vec2::new(min, max)]
        };
        let roof = [square(0.0, 10.0), square(3.0, 7.0)];
        assert!(!meets_roof(&[Vec2::splat(5.0)], &roof));
        assert!(!meets_roof(&square(4.0, 6.0), &roof));
        assert!(meets_roof(&[Vec2::splat(1.0)], &roof));
        assert!(meets_roof(&square(2.0, 6.0), &roof));
        assert!(meets_roof(&square(-1.0, 11.0), &roof));
    }
}
