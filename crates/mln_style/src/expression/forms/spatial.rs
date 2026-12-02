//! Shared 2D bounding-box, segment, and polygon ray-casting helpers for the
//! `distance` (`f64`) and `within` (`i64`, widened to `i128` for exact
//! products) expression forms.

use std::ops::{Mul, Sub};

use geojson::GeoJson;

use crate::geometry::Point;

/// A bounding box: `[min_x, min_y, max_x, max_y]`.
pub(super) type BBox<T> = [T; 4];

/// Whether a point on a polygon's boundary is within it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BoundaryMode {
    Inside,
    Outside,
}

/// Scalar coordinates supported by the shared 2D spatial predicates.
pub(super) trait Scalar: Copy + PartialOrd {
    /// The empty bounding box `[min_x, min_y, max_x, max_y]`.
    const EMPTY_BBOX: BBox<Self>;
    /// Widened coordinate type used for differences and cross products.
    type Wide: Copy + PartialOrd + Sub<Output = Self::Wide> + Mul<Output = Self::Wide>;
    const WIDE_ZERO: Self::Wide;

    fn min_coord(self, other: Self) -> Self;
    fn max_coord(self, other: Self) -> Self;
    fn widen(self) -> Self::Wide;

    /// Whether a ray from `p` toward `+x` crosses the edge from `p1` to `p2`,
    /// given that `p.y` lies strictly between `p1.y` and `p2.y` (inclusive on
    /// the lower endpoint).
    fn ray_crosses_edge(p: &Point<Self>, p1: &Point<Self>, p2: &Point<Self>) -> bool;
}

impl Scalar for f64 {
    const EMPTY_BBOX: BBox<Self> = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    type Wide = f64;
    const WIDE_ZERO: Self::Wide = 0.0;

    fn min_coord(self, other: Self) -> Self {
        self.min(other)
    }

    fn max_coord(self, other: Self) -> Self {
        self.max(other)
    }

    fn widen(self) -> Self::Wide {
        self
    }

    fn ray_crosses_edge(p: &Point<Self>, p1: &Point<Self>, p2: &Point<Self>) -> bool {
        p.x < (p2.x - p1.x) * (p.y - p1.y) / (p2.y - p1.y) + p1.x
    }
}

impl Scalar for i64 {
    const EMPTY_BBOX: BBox<Self> = [i64::MAX, i64::MAX, i64::MIN, i64::MIN];
    type Wide = i128;
    const WIDE_ZERO: Self::Wide = 0;

    fn min_coord(self, other: Self) -> Self {
        Ord::min(self, other)
    }

    fn max_coord(self, other: Self) -> Self {
        Ord::max(self, other)
    }

    fn widen(self) -> Self::Wide {
        i128::from(self)
    }

    fn ray_crosses_edge(p: &Point<Self>, p1: &Point<Self>, p2: &Point<Self>) -> bool {
        // Compare without division by multiplying both sides by the edge's
        // non-zero height in `i128` so tile-coordinate crossings stay exact.
        let edge = delta(p1, p2);
        let to_p = delta(p1, p);
        let (lhs, rhs) = (to_p.x * edge.y, edge.x * to_p.y);
        if edge.y > 0 { lhs < rhs } else { lhs > rhs }
    }
}

/// Expands `bbox` to include `p`.
pub(super) fn update_bbox<T: Scalar>(bbox: &mut BBox<T>, p: &Point<T>) {
    bbox[0] = bbox[0].min_coord(p.x);
    bbox[1] = bbox[1].min_coord(p.y);
    bbox[2] = bbox[2].max_coord(p.x);
    bbox[3] = bbox[3].max_coord(p.y);
}

/// Returns whether `bbox1` lies strictly within `bbox2`.
pub(super) fn box_within_box<T: PartialOrd>(bbox1: &BBox<T>, bbox2: &BBox<T>) -> bool {
    !(bbox1[0] <= bbox2[0] || bbox1[2] >= bbox2[2] || bbox1[1] <= bbox2[1] || bbox1[3] >= bbox2[3])
}

/// `to - from`, widened for products.
fn delta<T: Scalar>(from: &Point<T>, to: &Point<T>) -> Point<T::Wide> {
    Point::new(to.x.widen() - from.x.widen(), to.y.widen() - from.y.widen())
}

/// The z component of the cross product of `u` and `v`.
fn cross<T: Scalar>(u: &Point<T::Wide>, v: &Point<T::Wide>) -> T::Wide {
    u.x * v.y - u.y * v.x
}

/// Whether a ray from `p` toward `+x` crosses the edge from `p1` to `p2`.
pub(super) fn ray_intersect<T: Scalar>(p: &Point<T>, p1: &Point<T>, p2: &Point<T>) -> bool {
    ((p1.y > p.y) != (p2.y > p.y)) && T::ray_crosses_edge(p, p1, p2)
}

/// Returns whether `p` lies on the closed segment from `p1` to `p2`.
pub(super) fn point_on_boundary<T: Scalar>(p: &Point<T>, p1: &Point<T>, p2: &Point<T>) -> bool {
    let v1 = delta(p1, p);
    let v2 = delta(p2, p);
    cross::<T>(&v1, &v2) == T::WIDE_ZERO && v1.x * v2.x <= T::WIDE_ZERO && v1.y * v2.y <= T::WIDE_ZERO
}

/// Returns whether the non-parallel segments `a -> b` and `c -> d` strictly
/// cross each other.
pub(super) fn segment_intersect_segment<T: Scalar>(a: &Point<T>, b: &Point<T>, c: &Point<T>, d: &Point<T>) -> bool {
    if cross::<T>(&delta(c, d), &delta(a, b)) == T::WIDE_ZERO {
        return false;
    }

    let two_sided = |p1: &Point<T>, p2: &Point<T>, q1: &Point<T>, q2: &Point<T>| {
        let q = delta(q1, q2);
        let ret1 = cross::<T>(&delta(q1, p1), &q);
        let ret2 = cross::<T>(&delta(q1, p2), &q);
        (ret1 > T::WIDE_ZERO && ret2 < T::WIDE_ZERO) || (ret1 < T::WIDE_ZERO && ret2 > T::WIDE_ZERO)
    };

    two_sided(a, b, c, d) && two_sided(c, d, a, b)
}

/// Ray casting test for whether `point` lies in `polygon`. Rings with fewer
/// than two points have no edges.
pub(super) fn point_within_polygon<T: Scalar>(
    point: &Point<T>,
    polygon: &[Vec<Point<T>>],
    boundary_mode: BoundaryMode,
) -> bool {
    let mut within = false;
    for ring in polygon {
        for edge in ring.windows(2) {
            if point_on_boundary(point, &edge[0], &edge[1]) {
                return boundary_mode == BoundaryMode::Inside;
            }
            if ray_intersect(point, &edge[0], &edge[1]) {
                within = !within;
            }
        }
    }
    within
}

/// The geometry of each feature of `geojson` that has one; a bare geometry
/// is one.
pub(super) fn geojson_geometries(geojson: &GeoJson) -> Vec<&geojson::Geometry> {
    match geojson {
        GeoJson::Geometry(geometry) => vec![geometry],
        GeoJson::Feature(feature) => feature.geometry.iter().collect(),
        GeoJson::FeatureCollection(collection) => {
            collection.features.iter().filter_map(|f| f.geometry.as_ref()).collect()
        }
    }
}
