// Distances are in meters, measured with a cheap ruler at the latitude of
// the feature's first point.

use std::cmp::Ordering;
use std::collections::BinaryHeap;

use cheap_ruler::{CheapRuler, DistanceUnit};
use geojson::GeoJson;
use geometry::Point;

use super::within::BoundaryMode;
use crate::conversion::{Convertible, Error};
use crate::crs::WorldMapping;
use crate::expression::parse::{ParseResult, ParsingContext};
use crate::expression::{EvalResult, EvaluationContext, EvaluationError, Expr, Node};
use crate::feature::{GeometryTileFeature, Value as FeatureValue, convert_geometry};
use crate::geometry::{FeatureType, to_feature_type};
use crate::log_target;
use crate::tile_id::CanonicalTileID;

// The algorithms work on `geometry`'s points, in the shapes below: a polygon
// is its rings, the exterior first. `Geometry::from_geo` converts to them.
type LineString<T> = Vec<Point<T>>;
type MultiPoint<T> = Vec<Point<T>>;
type MultiLineString<T> = Vec<LineString<T>>;
type Polygon<T> = Vec<LineString<T>>;

#[derive(Clone, Debug, PartialEq)]
enum Geometry<T> {
    Point(Point<T>),
    MultiPoint(MultiPoint<T>),
    LineString(LineString<T>),
    MultiLineString(MultiLineString<T>),
    Polygon(Polygon<T>),
    MultiPolygon(Vec<Polygon<T>>),
    /// A geometry collection, which has no distance.
    Collection,
}

impl Geometry<f64> {
    fn from_geo(geometry: &geo_types::Geometry<f64>) -> Self {
        let line = |l: &geo_types::LineString<f64>| l.0.iter().map(|&c| Point::from(c)).collect::<Vec<_>>();
        let polygon = |p: &geo_types::Polygon<f64>| {
            // A polygon of no rings has an empty exterior.
            let exterior = (!p.exterior().0.is_empty() || !p.interiors().is_empty()).then(|| p.exterior());
            exterior.into_iter().chain(p.interiors()).map(line).collect::<Vec<_>>()
        };
        match geometry {
            geo_types::Geometry::Point(p) => Geometry::Point(p.0.into()),
            geo_types::Geometry::MultiPoint(points) => {
                Geometry::MultiPoint(points.iter().map(|p| p.0.into()).collect())
            }
            geo_types::Geometry::Line(l) => Geometry::LineString(vec![l.start.into(), l.end.into()]),
            geo_types::Geometry::LineString(l) => Geometry::LineString(line(l)),
            geo_types::Geometry::MultiLineString(lines) => Geometry::MultiLineString(lines.iter().map(line).collect()),
            geo_types::Geometry::Polygon(p) => Geometry::Polygon(polygon(p)),
            geo_types::Geometry::MultiPolygon(polygons) => {
                Geometry::MultiPolygon(polygons.iter().map(polygon).collect())
            }
            geo_types::Geometry::Rect(r) => Geometry::Polygon(polygon(&r.to_polygon())),
            geo_types::Geometry::Triangle(t) => Geometry::Polygon(polygon(&t.to_polygon())),
            geo_types::Geometry::GeometryCollection(_) => Geometry::Collection,
        }
    }
}

/// A cheap ruler in meters, over `geometry`'s points.
struct Ruler(CheapRuler<f64>);

impl Ruler {
    fn new(latitude: f64) -> Self {
        Ruler(CheapRuler::new(latitude, DistanceUnit::Meters))
    }

    fn distance(&self, a: Point<f64>, b: Point<f64>) -> f64 {
        self.0.distance(&(a.x, a.y).into(), &(b.x, b.y).into())
    }
}

/// A bounding box: min x, min y, max x, max y.
type DistanceBBox = [f64; 4];
const DEFAULT_DISTANCE_BBOX: DistanceBBox = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];

fn update_bbox(bbox: &mut DistanceBBox, p: &Point<f64>) {
    bbox[0] = p.x.min(bbox[0]);
    bbox[1] = p.y.min(bbox[1]);
    bbox[2] = p.x.max(bbox[2]);
    bbox[3] = p.y.max(bbox[3]);
}

/// Check if bbox1 is within bbox2.
fn box_within_box(bbox1: &DistanceBBox, bbox2: &DistanceBBox) -> bool {
    if bbox1[0] <= bbox2[0] {
        return false;
    }
    if bbox1[2] >= bbox2[2] {
        return false;
    }
    if bbox1[1] <= bbox2[1] {
        return false;
    }
    if bbox1[3] >= bbox2[3] {
        return false;
    }
    true
}

fn ray_intersect(p: &Point<f64>, p1: &Point<f64>, p2: &Point<f64>) -> bool {
    ((p1.y > p.y) != (p2.y > p.y)) && (p.x < (p2.x - p1.x) * (p.y - p1.y) / (p2.y - p1.y) + p1.x)
}

/// Check if point p is on line segment with end points p1 and p2.
fn point_on_boundary(p: &Point<f64>, p1: &Point<f64>, p2: &Point<f64>) -> bool {
    // requirements of point p on line segment:
    // 1. colinear: cross product of vector p->p1(x1, y1) and vector
    //    p->p2(x2, y2) equals to 0
    // 2. p is between p1 and p2
    let x1 = p.x - p1.x;
    let y1 = p.y - p1.y;
    let x2 = p.x - p2.x;
    let y2 = p.y - p2.y;
    (x1 * y2 - x2 * y1 == 0.0) && (x1 * x2 <= 0.0) && (y1 * y2 <= 0.0)
}

fn segment_intersect_segment(a: &Point<f64>, b: &Point<f64>, c: &Point<f64>, d: &Point<f64>) -> bool {
    // a, b are end points for line segment1, c and d are end points for
    // line segment2
    let perp = |v1: &Point<f64>, v2: &Point<f64>| v1.x * v2.y - v1.y * v2.x;

    // check if two segments are parallel or not
    let vector_p = Point::new(b.x - a.x, b.y - a.y);
    let vector_q = Point::new(d.x - c.x, d.y - c.y);
    if perp(&vector_q, &vector_p) == 0.0 {
        return false;
    }

    // check if p1 and p2 are in different sides of line segment q1->q2
    let two_sided = |p1: &Point<f64>, p2: &Point<f64>, q1: &Point<f64>, q2: &Point<f64>| {
        // q1->p1 (x1, y1), q1->p2 (x2, y2), q1->q2 (x3, y3)
        let x1 = p1.x - q1.x;
        let y1 = p1.y - q1.y;
        let x2 = p2.x - q1.x;
        let y2 = p2.y - q1.y;
        let x3 = q2.x - q1.x;
        let y3 = q2.y - q1.y;
        let ret1 = x1 * y3 - x3 * y1;
        let ret2 = x2 * y3 - x3 * y2;
        (ret1 > 0.0 && ret2 < 0.0) || (ret1 < 0.0 && ret2 > 0.0)
    };

    // If lines are intersecting with each other, the relative location
    // should be: a and b lie in different sides of segment c->d, c and d lie
    // in different sides of segment a->b
    two_sided(a, b, c, d) && two_sided(c, d, a, b)
}

/// Ray casting algorithm for detecting if point is in polygon. A ring with
/// fewer than two points has no edges.
fn point_within_polygon(point: &Point<f64>, polygon: &Polygon<f64>, boundary_mode: BoundaryMode) -> bool {
    let mut within = false;
    for ring in polygon {
        // loop through every edge of the ring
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

const MIN_POINTS_SIZE: usize = 100;
const MIN_LINE_POINTS_SIZE: usize = 50;
const INFINITE_DISTANCE: f64 = f64::INFINITY;

/// Inclusive index range for a multipoint or linestring container.
type IndexRange = (usize, usize);

fn range_size(range: &IndexRange) -> usize {
    range.1 - range.0 + 1
}

fn is_range_safe(range: &IndexRange, threshold: usize) -> bool {
    let ret = range.1 >= range.0 && range.1 < threshold;
    if !ret {
        tracing::error!(target: log_target::STYLE, "Index is out of range");
    }
    ret
}

fn split_range(range: &IndexRange, is_line: bool) -> (Option<IndexRange>, Option<IndexRange>) {
    if range.0 > range.1 {
        return (None, None);
    }
    let size = range_size(range);
    if is_line {
        if size == 2 {
            return (Some(*range), None);
        }
        let size1 = size / 2;
        (Some((range.0, range.0 + size1)), Some((range.0 + size1, range.1)))
    } else {
        if size == 1 {
            return (Some(*range), None);
        }
        let size1 = size / 2 - 1;
        (Some((range.0, range.0 + size1)), Some((range.0 + size1 + 1, range.1)))
    }
}

/// The bounding box of `points[range]` (a multipoint or a linestring).
fn range_bbox(points: &[Point<f64>], range: &IndexRange) -> DistanceBBox {
    if !is_range_safe(range, points.len()) {
        return DEFAULT_DISTANCE_BBOX;
    }

    let mut bbox = DEFAULT_DISTANCE_BBOX;
    for p in &points[range.0..=range.1] {
        update_bbox(&mut bbox, p);
    }
    bbox
}

fn polygon_bbox(polygon: &Polygon<f64>) -> DistanceBBox {
    let mut bbox = DEFAULT_DISTANCE_BBOX;
    for p in polygon.iter().flatten() {
        update_bbox(&mut bbox, p);
    }
    bbox
}

fn is_multi_point_valid(points: &MultiPoint<f64>) -> bool {
    if points.is_empty() {
        tracing::error!(target: log_target::STYLE, "Invalid MultiPoint with empty geometry points");
        return false;
    }
    true
}

fn is_line_string_valid(line: &LineString<f64>) -> bool {
    if line.len() < 2 {
        tracing::error!(target: log_target::STYLE, "Invalid LineString with fewer than 2 geometry points");
        return false;
    }
    true
}

fn is_polygon_valid(polygon: &Polygon<f64>) -> bool {
    if polygon.is_empty() {
        tracing::error!(target: log_target::STYLE, "Invalid Polygon with empty rings");
        return false;
    }
    for ring in polygon {
        if ring.len() < 3 {
            tracing::error!(target: log_target::STYLE, "Invalid Polygon with ring having fewer than 3 geometry points");
            return false;
        }
    }
    true
}

/// The distance between two bounding boxes: the ruler's distance from
/// `{0, 0}` to `{dx, dy}`, the gaps between them on each axis. Zero when
/// they overlap.
fn bbox_to_bbox_distance(bbox1: &DistanceBBox, bbox2: &DistanceBBox, ruler: &Ruler) -> Option<f64> {
    if *bbox1 == DEFAULT_DISTANCE_BBOX || *bbox2 == DEFAULT_DISTANCE_BBOX {
        return None;
    }
    let mut dx = 0.0;
    let mut dy = 0.0;
    // bbox1 in left side
    if bbox1[2] < bbox2[0] {
        dx = bbox2[0] - bbox1[2];
    }
    // bbox1 in right side
    if bbox1[0] > bbox2[2] {
        dx = bbox1[0] - bbox2[2];
    }
    // bbox1 in above side
    if bbox1[1] > bbox2[3] {
        dy = bbox1[1] - bbox2[3];
    }
    // bbox1 in down side
    if bbox1[3] < bbox2[1] {
        dy = bbox2[1] - bbox1[3];
    }
    Some(ruler.distance(Point::new(0.0, 0.0), Point::new(dx, dy)))
}

/// The distance from `point` to the nearest point of `line`, which has at
/// least two points.
fn point_to_line_distance(point: &Point<f64>, line: &[Point<f64>], ruler: &Ruler) -> f64 {
    // The nearest of the segments' nearest points is the one that
    // CheapRuler::point_on_line finds, and the minimum of their distances is
    // the distance to it, without building a geo_types line.
    let p = (point.x, point.y).into();
    line.windows(2)
        .map(|s| ruler.0.point_to_segment_distance(&p, &(s[0].x, s[0].y).into(), &(s[1].x, s[1].y).into()))
        .fold(INFINITE_DISTANCE, f64::min)
}

/// Precondition: the two segments don't intersect.
fn segment_to_segment_distance(
    p1: &Point<f64>,
    p2: &Point<f64>,
    q1: &Point<f64>,
    q2: &Point<f64>,
    ruler: &Ruler,
) -> f64 {
    let q = [*q1, *q2];
    let p = [*p1, *p2];
    let dist1 = point_to_line_distance(p1, &q, ruler).min(point_to_line_distance(p2, &q, ruler));
    let dist2 = point_to_line_distance(q1, &p, ruler).min(point_to_line_distance(q2, &p, ruler));
    dist1.min(dist2)
}

fn line_to_line_range_distance(
    line1: &LineString<f64>,
    range1: &IndexRange,
    line2: &LineString<f64>,
    range2: &IndexRange,
    ruler: &Ruler,
) -> Option<f64> {
    let range_safe = is_range_safe(range1, line1.len()) && is_range_safe(range2, line2.len());
    if !range_safe {
        return None;
    }

    let mut dist = INFINITE_DISTANCE;
    for p in line1[range1.0..=range1.1].windows(2) {
        for q in line2[range2.0..=range2.1].windows(2) {
            if segment_intersect_segment(&p[0], &p[1], &q[0], &q[1]) {
                return Some(0.0);
            }
            dist = dist.min(segment_to_segment_distance(&p[0], &p[1], &q[0], &q[1], ruler));
        }
    }
    Some(dist)
}

fn points_to_points_range_distance(
    points1: &MultiPoint<f64>,
    range1: &IndexRange,
    points2: &MultiPoint<f64>,
    range2: &IndexRange,
    ruler: &Ruler,
) -> Option<f64> {
    let range_safe = is_range_safe(range1, points1.len()) && is_range_safe(range2, points2.len());
    if !range_safe {
        return None;
    }

    let mut dist = INFINITE_DISTANCE;
    for p in &points1[range1.0..=range1.1] {
        for q in &points2[range2.0..=range2.1] {
            dist = dist.min(ruler.distance(*p, *q));
            if dist == 0.0 {
                return Some(dist);
            }
        }
    }
    Some(dist)
}

fn point_to_polygon_distance(point: &Point<f64>, polygon: &Polygon<f64>, ruler: &Ruler) -> f64 {
    if point_within_polygon(point, polygon, BoundaryMode::Inside) {
        return 0.0;
    }
    let mut dist = INFINITE_DISTANCE;
    for ring in polygon {
        if let (Some(front), Some(back)) = (ring.first(), ring.last())
            && front != back
        {
            dist = dist.min(point_to_line_distance(point, &[*back, *front], ruler));
            if dist == 0.0 {
                return dist;
            }
        }
        dist = dist.min(point_to_line_distance(point, ring, ruler));
        if dist == 0.0 {
            return dist;
        }
    }
    dist
}

/// The edges of `ring`, closing it: (last, first), then (i - 1, i).
fn ring_edges(ring: &[Point<f64>]) -> impl Iterator<Item = (&Point<f64>, &Point<f64>)> {
    ring.last().into_iter().chain(ring.iter()).zip(ring.iter())
}

fn line_to_polygon_range_distance(
    line: &LineString<f64>,
    range: &IndexRange,
    polygon: &Polygon<f64>,
    ruler: &Ruler,
) -> Option<f64> {
    if !is_range_safe(range, line.len()) {
        return None;
    }
    let line = &line[range.0..=range.1];

    if line.iter().any(|p| point_within_polygon(p, polygon, BoundaryMode::Inside)) {
        return Some(0.0);
    }

    let mut dist = INFINITE_DISTANCE;
    for p in line.windows(2) {
        for ring in polygon {
            for (q1, q2) in ring_edges(ring) {
                if segment_intersect_segment(&p[0], &p[1], q1, q2) {
                    return Some(0.0);
                }
                dist = dist.min(segment_to_segment_distance(&p[0], &p[1], q1, q2, ruler));
            }
        }
    }
    Some(dist)
}

fn polygon_to_polygon_distance(
    polygon1: &Polygon<f64>,
    polygon2: &Polygon<f64>,
    ruler: &Ruler,
    current_mini_dist: f64,
) -> Option<f64> {
    let bbox1 = polygon_bbox(polygon1);
    let bbox2 = polygon_bbox(polygon2);
    if current_mini_dist != INFINITE_DISTANCE && bbox_to_bbox_distance(&bbox1, &bbox2, ruler)? >= current_mini_dist {
        return Some(current_mini_dist);
    }
    let polygon_intersect = |poly1: &Polygon<f64>, poly2: &Polygon<f64>| {
        poly1.iter().flatten().any(|p| point_within_polygon(p, poly2, BoundaryMode::Inside))
    };
    if box_within_box(&bbox1, &bbox2) {
        if polygon_intersect(polygon1, polygon2) {
            return Some(0.0);
        }
    } else if polygon_intersect(polygon2, polygon1) {
        return Some(0.0);
    }

    let mut dist = INFINITE_DISTANCE;
    for ring1 in polygon1 {
        for (p1, p2) in ring_edges(ring1) {
            for ring2 in polygon2 {
                for (q1, q2) in ring_edges(ring2) {
                    if segment_intersect_segment(p1, p2, q1, q2) {
                        return Some(0.0);
                    }
                    dist = dist.min(segment_to_segment_distance(p1, p2, q1, q2, ruler));
                }
            }
        }
    }
    Some(dist)
}

/// A distance and the two index ranges it was measured between, ordered by the
/// distance alone.
#[derive(Clone, Copy)]
struct DistPair(f64, IndexRange, IndexRange);

impl Ord for DistPair {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

impl PartialOrd for DistPair {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for DistPair {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for DistPair {}

/// The candidate range pairs, the one with the biggest distance on top.
fn dist_queue() -> BinaryHeap<DistPair> {
    BinaryHeap::new()
}

// Divide and conquer: O(n log n), against O(n²) by brute force. The ranges
// index into the geometries rather than copying them.

/// Precondition: `points` and `polygon` are valid.
fn points_to_polygon_distance(
    points: &MultiPoint<f64>,
    polygon: &Polygon<f64>,
    ruler: &Ruler,
    current_mini_dist: f64,
) -> Option<f64> {
    let mut mini_dist = ruler.distance(points[0], polygon[0][0]).min(current_mini_dist);
    if mini_dist == 0.0 {
        return Some(mini_dist);
    }

    let mut dist_queue = dist_queue();
    dist_queue.push(DistPair(0.0, (0, points.len() - 1), (0, 0)));

    let poly_bbox = polygon_bbox(polygon);
    while let Some(DistPair(dist, range, _)) = dist_queue.pop() {
        if dist >= mini_dist {
            continue;
        }

        // In case the set size are relatively small, we could use
        // brute-force directly
        if range_size(&range) <= MIN_LINE_POINTS_SIZE {
            if !is_range_safe(&range, points.len()) {
                tracing::error!(target: log_target::STYLE, "Index is out of range");
                return None;
            }
            for p in &points[range.0..=range.1] {
                let temp_dist = point_to_polygon_distance(p, polygon, ruler);
                mini_dist = mini_dist.min(temp_dist);
                if mini_dist == 0.0 {
                    return Some(0.0);
                }
            }
        } else {
            let new_ranges_a = split_range(&range, false);
            for range_a in [new_ranges_a.0, new_ranges_a.1].into_iter().flatten() {
                let temp_dist = bbox_to_bbox_distance(&range_bbox(points, &range_a), &poly_bbox, ruler)?;
                // Insert new pair to the queue if the bbox distance is less
                // than miniDist, The pair with biggest distance will be at
                // the top
                if temp_dist < mini_dist {
                    dist_queue.push(DistPair(temp_dist, range_a, (0, 0)));
                }
            }
        }
    }
    Some(mini_dist)
}

/// Precondition: `line` and `polygon` are valid.
fn line_to_polygon_distance(
    line: &LineString<f64>,
    polygon: &Polygon<f64>,
    ruler: &Ruler,
    current_mini_dist: f64,
) -> Option<f64> {
    let mut mini_dist = ruler.distance(line[0], polygon[0][0]).min(current_mini_dist);
    if mini_dist == 0.0 {
        return Some(mini_dist);
    }

    let mut dist_queue = dist_queue();
    dist_queue.push(DistPair(0.0, (0, line.len() - 1), (0, 0)));

    let poly_bbox = polygon_bbox(polygon);
    while let Some(DistPair(dist, range, _)) = dist_queue.pop() {
        if dist >= mini_dist {
            continue;
        }

        // In case the set size are relatively small, we could use
        // brute-force directly
        if range_size(&range) <= MIN_LINE_POINTS_SIZE {
            let temp_dist = line_to_polygon_range_distance(line, &range, polygon, ruler)?;
            if temp_dist == 0.0 {
                return Some(temp_dist);
            }
            mini_dist = mini_dist.min(temp_dist);
        } else {
            let new_ranges_a = split_range(&range, true);
            for range_a in [new_ranges_a.0, new_ranges_a.1].into_iter().flatten() {
                let temp_dist = bbox_to_bbox_distance(&range_bbox(line, &range_a), &poly_bbox, ruler)?;
                if temp_dist < mini_dist {
                    dist_queue.push(DistPair(temp_dist, range_a, (0, 0)));
                }
            }
        }
    }
    Some(mini_dist)
}

/// The four pairs of the halves of two split ranges.
fn split_pairs(
    a: (Option<IndexRange>, Option<IndexRange>),
    b: (Option<IndexRange>, Option<IndexRange>),
) -> impl Iterator<Item = (IndexRange, IndexRange)> {
    [(a.0, b.0), (a.0, b.1), (a.1, b.0), (a.1, b.1)].into_iter().filter_map(|(r1, r2)| Some((r1?, r2?)))
}

/// Precondition: both lines are valid.
fn line_to_line_distance(
    line1: &LineString<f64>,
    line2: &LineString<f64>,
    ruler: &Ruler,
    current_mini_dist: f64,
) -> Option<f64> {
    let mut mini_dist = ruler.distance(line1[0], line2[0]).min(current_mini_dist);
    if mini_dist == 0.0 {
        return Some(mini_dist);
    }

    let mut dist_queue = dist_queue();
    dist_queue.push(DistPair(0.0, (0, line1.len() - 1), (0, line2.len() - 1)));

    while let Some(DistPair(dist, range_a, range_b)) = dist_queue.pop() {
        if dist >= mini_dist {
            continue;
        }

        // In case the set size are relatively small, we could use
        // brute-force directly
        if range_size(&range_a) <= MIN_LINE_POINTS_SIZE && range_size(&range_b) <= MIN_LINE_POINTS_SIZE {
            let temp_dist = line_to_line_range_distance(line1, &range_a, line2, &range_b, ruler)?;
            if temp_dist == 0.0 {
                return Some(temp_dist);
            }
            mini_dist = mini_dist.min(temp_dist);
        } else {
            let pairs = split_pairs(split_range(&range_a, true), split_range(&range_b, true));
            for (range1, range2) in pairs {
                let temp_dist = bbox_to_bbox_distance(&range_bbox(line1, &range1), &range_bbox(line2, &range2), ruler)?;
                if temp_dist < mini_dist {
                    dist_queue.push(DistPair(temp_dist, range1, range2));
                }
            }
        }
    }
    Some(mini_dist)
}

/// Precondition: both point sets are valid.
fn points_to_points_distance(point_set1: &MultiPoint<f64>, point_set2: &MultiPoint<f64>, ruler: &Ruler) -> Option<f64> {
    let mut mini_dist = ruler.distance(point_set1[0], point_set2[0]);
    if mini_dist == 0.0 {
        return Some(mini_dist);
    }

    let mut dist_queue = dist_queue();
    dist_queue.push(DistPair(0.0, (0, point_set1.len() - 1), (0, point_set2.len() - 1)));

    while let Some(DistPair(dist, range_a, range_b)) = dist_queue.pop() {
        if dist >= mini_dist {
            continue;
        }

        // In case the set size are relatively small, we could use
        // brute-force directly
        if range_size(&range_a) <= MIN_POINTS_SIZE && range_size(&range_b) <= MIN_POINTS_SIZE {
            let temp_dist = points_to_points_range_distance(point_set1, &range_a, point_set2, &range_b, ruler)?;
            if temp_dist == 0.0 {
                return Some(temp_dist);
            }
            mini_dist = mini_dist.min(temp_dist);
        } else {
            let pairs = split_pairs(split_range(&range_a, false), split_range(&range_b, false));
            for (range1, range2) in pairs {
                let temp_dist =
                    bbox_to_bbox_distance(&range_bbox(point_set1, &range1), &range_bbox(point_set2, &range2), ruler)?;
                if temp_dist < mini_dist {
                    dist_queue.push(DistPair(temp_dist, range1, range2));
                }
            }
        }
    }
    Some(mini_dist)
}

/// Precondition: `points` and `line` are valid.
fn points_to_line_distance(
    points: &MultiPoint<f64>,
    line: &LineString<f64>,
    ruler: &Ruler,
    current_mini_dist: f64,
) -> Option<f64> {
    let mut mini_dist = current_mini_dist.min(ruler.distance(points[0], line[0]));
    if mini_dist == 0.0 {
        return Some(mini_dist);
    }

    let mut dist_queue = dist_queue();
    dist_queue.push(DistPair(0.0, (0, points.len() - 1), (0, line.len() - 1)));

    while let Some(DistPair(dist, range_a, range_b)) = dist_queue.pop() {
        if dist >= mini_dist {
            continue;
        }

        // In case the set size are relatively small, we could use
        // brute-force directly
        if range_size(&range_a) <= MIN_POINTS_SIZE && range_size(&range_b) <= MIN_LINE_POINTS_SIZE {
            if !is_range_safe(&range_a, points.len()) || !is_range_safe(&range_b, line.len()) {
                tracing::error!(target: log_target::STYLE, "Index is out of range");
                return None;
            }
            let sub_line: LineString<f64> = line[range_b.0..=range_b.1].to_vec();
            for p in &points[range_a.0..=range_a.1] {
                mini_dist = mini_dist.min(point_to_line_distance(p, &sub_line, ruler));
                if mini_dist == 0.0 {
                    return Some(0.0);
                }
            }
        } else {
            let pairs = split_pairs(split_range(&range_a, false), split_range(&range_b, true));
            for (range1, range2) in pairs {
                let temp_dist = bbox_to_bbox_distance(&range_bbox(points, &range1), &range_bbox(line, &range2), ruler)?;
                if temp_dist < mini_dist {
                    dist_queue.push(DistPair(temp_dist, range1, range2));
                }
            }
        }
    }
    Some(mini_dist)
}

fn points_to_lines_distance(points: &MultiPoint<f64>, lines: &MultiLineString<f64>, ruler: &Ruler) -> Option<f64> {
    let mut dist = INFINITE_DISTANCE;
    for line in lines {
        dist = dist.min(points_to_line_distance(points, line, ruler, dist)?);
        if dist == 0.0 {
            return Some(dist);
        }
    }
    Some(dist)
}

fn line_to_lines_distance(line: &LineString<f64>, lines: &MultiLineString<f64>, ruler: &Ruler) -> Option<f64> {
    let mut dist = INFINITE_DISTANCE;
    for l in lines {
        dist = dist.min(line_to_line_distance(line, l, ruler, dist)?);
        if dist == 0.0 {
            return Some(dist);
        }
    }
    Some(dist)
}

fn points_to_geometry_distance(points: &MultiPoint<f64>, geo_set: &Geometry<f64>) -> Option<f64> {
    if !is_multi_point_valid(points) {
        return None;
    }
    let first = points.first()?;
    let ruler = Ruler::new(first.y);
    match geo_set {
        Geometry::Point(p) => points_to_points_distance(&vec![*p], points, &ruler),
        Geometry::MultiPoint(points1) => {
            if !is_multi_point_valid(points1) {
                return None;
            }
            points_to_points_distance(points, points1, &ruler)
        }
        Geometry::LineString(line) => {
            if !is_line_string_valid(line) {
                return None;
            }
            points_to_line_distance(points, line, &ruler, INFINITE_DISTANCE)
        }
        Geometry::MultiLineString(lines) => {
            if !lines.iter().all(is_line_string_valid) {
                return None;
            }
            points_to_lines_distance(points, lines, &ruler)
        }
        Geometry::Polygon(polygon) => {
            if !is_polygon_valid(polygon) {
                return None;
            }
            points_to_polygon_distance(points, polygon, &ruler, INFINITE_DISTANCE)
        }
        Geometry::MultiPolygon(polygons) => {
            let mut dist = INFINITE_DISTANCE;
            for polygon in polygons {
                if !is_polygon_valid(polygon) {
                    return None;
                }
                let temp_dist = points_to_polygon_distance(points, polygon, &ruler, dist)?;
                dist = dist.min(temp_dist);
                if dist == 0.0 {
                    return Some(dist);
                }
            }
            Some(dist)
        }
        Geometry::Collection => None,
    }
}

fn line_to_geometry_distance(line: &LineString<f64>, geo_set: &Geometry<f64>) -> Option<f64> {
    if !is_line_string_valid(line) {
        return None;
    }
    let first = line.first()?;
    let ruler = Ruler::new(first.y);
    match geo_set {
        Geometry::Point(p) => points_to_line_distance(&vec![*p], line, &ruler, INFINITE_DISTANCE),
        Geometry::MultiPoint(points) => {
            if !is_multi_point_valid(points) {
                return None;
            }
            points_to_line_distance(points, line, &ruler, INFINITE_DISTANCE)
        }
        Geometry::LineString(line1) => {
            if !is_line_string_valid(line1) {
                return None;
            }
            line_to_line_distance(line, line1, &ruler, INFINITE_DISTANCE)
        }
        Geometry::MultiLineString(lines) => {
            if !lines.iter().all(is_line_string_valid) {
                return None;
            }
            line_to_lines_distance(line, lines, &ruler)
        }
        Geometry::Polygon(polygon) => {
            if !is_polygon_valid(polygon) {
                return None;
            }
            line_to_polygon_distance(line, polygon, &ruler, INFINITE_DISTANCE)
        }
        Geometry::MultiPolygon(polygons) => {
            let mut dist = INFINITE_DISTANCE;
            for polygon in polygons {
                if !is_polygon_valid(polygon) {
                    return None;
                }
                let temp_dist = line_to_polygon_distance(line, polygon, &ruler, dist)?;
                dist = dist.min(temp_dist);
                if dist == 0.0 {
                    return Some(dist);
                }
            }
            Some(dist)
        }
        Geometry::Collection => None,
    }
}

fn polygon_to_geometry_distance(polygon: &Polygon<f64>, geo_set: &Geometry<f64>) -> Option<f64> {
    if !is_polygon_valid(polygon) {
        return None;
    }
    let first = polygon.first()?.first()?;
    let ruler = Ruler::new(first.y);
    match geo_set {
        Geometry::Point(p) => Some(point_to_polygon_distance(p, polygon, &ruler)),
        Geometry::MultiPoint(points) => {
            if is_multi_point_valid(points) {
                points_to_polygon_distance(points, polygon, &ruler, INFINITE_DISTANCE)
            } else {
                None
            }
        }
        Geometry::LineString(line) => {
            if is_line_string_valid(line) {
                line_to_polygon_distance(line, polygon, &ruler, INFINITE_DISTANCE)
            } else {
                None
            }
        }
        Geometry::MultiLineString(lines) => {
            let mut dist = INFINITE_DISTANCE;
            for line in lines {
                if !is_line_string_valid(line) {
                    return None;
                }
                let temp_dist = line_to_polygon_distance(line, polygon, &ruler, dist)?;
                if temp_dist == 0.0 {
                    return Some(temp_dist);
                }
                dist = dist.min(temp_dist);
            }
            Some(dist)
        }
        Geometry::Polygon(polygon1) => {
            if is_polygon_valid(polygon1) {
                polygon_to_polygon_distance(polygon, polygon1, &ruler, INFINITE_DISTANCE)
            } else {
                None
            }
        }
        Geometry::MultiPolygon(polygons) => {
            let mut dist = INFINITE_DISTANCE;
            for polygon1 in polygons {
                if !is_polygon_valid(polygon1) {
                    return None;
                }
                let temp_dist = polygon_to_polygon_distance(polygon, polygon1, &ruler, dist)?;
                if temp_dist == 0.0 {
                    return Some(temp_dist);
                }
                dist = dist.min(temp_dist);
            }
            Some(dist)
        }
        Geometry::Collection => None,
    }
}

/// The distance from the feature, in `canonical` of the world square of
/// `world`, to the nearest of `geo_sets`; None when the feature's geometry
/// or one of theirs is invalid. Fails for a feature geometry that can't be
/// decoded, and with the error of `convert_geometry` for a point feature
/// without rings.
fn calculate_distance(
    feature: &dyn GeometryTileFeature,
    canonical: &CanonicalTileID,
    world: &WorldMapping,
    geo_sets: &[Geometry<f64>],
) -> Result<Option<f64>, EvaluationError> {
    let geometries = feature.geometries().map_err(|e| EvaluationError::new(e.to_string()))?;
    let geometry = convert_geometry(feature.feature_type(), &geometries, canonical, world)
        .map_err(|e| EvaluationError::new(e.to_string()))?;
    let geometry = Geometry::from_geo(&geometry);
    let mut dist = INFINITE_DISTANCE;
    for geo_set in geo_sets {
        let Some(temp_dist) = geometry_to_geometry_distance(&geometry, geo_set) else {
            return Ok(None);
        };
        if temp_dist == 0.0 {
            return Ok(Some(temp_dist));
        }
        dist = dist.min(temp_dist);
    }
    Ok(Some(dist))
}

fn geometry_to_geometry_distance(geometry: &Geometry<f64>, geo_set: &Geometry<f64>) -> Option<f64> {
    match geometry {
        Geometry::Point(point) => points_to_geometry_distance(&vec![*point], geo_set),
        Geometry::MultiPoint(points) => points_to_geometry_distance(points, geo_set),
        Geometry::LineString(line) => line_to_geometry_distance(line, geo_set),
        Geometry::MultiLineString(lines) => {
            let mut dist = INFINITE_DISTANCE;
            for line in lines {
                let temp_dist = line_to_geometry_distance(line, geo_set)?;
                if temp_dist == 0.0 {
                    return Some(temp_dist);
                }
                dist = dist.min(temp_dist);
            }
            Some(dist)
        }
        Geometry::Polygon(polygon) => polygon_to_geometry_distance(polygon, geo_set),
        Geometry::MultiPolygon(polygons) => {
            let mut dist = INFINITE_DISTANCE;
            for polygon in polygons {
                let temp_dist = polygon_to_geometry_distance(polygon, geo_set)?;
                if temp_dist == 0.0 {
                    return Some(temp_dist);
                }
                dist = dist.min(temp_dist);
            }
            Some(dist)
        }
        Geometry::Collection => None,
    }
}

fn parse_value(value: &Convertible<'_>, ctx: &mut ParsingContext) -> Option<GeoJson> {
    if value.is_array() {
        // object value, quoted with ["distance", GeoJSONObj]
        let length = value.array_length();
        if length != 2 {
            ctx.error(format!("'distance' expression requires one argument, but found {} instead.", length - 1));
            return None;
        }

        // Parse geometry info
        let argument = value.array_member(1);
        if argument.is_object() {
            let mut error = Error::default();
            let geojson = argument.to_geojson(&mut error);
            if let Some(geojson) = geojson
                && error.message.is_empty()
            {
                return Some(geojson);
            }
            ctx.error(error.message);
        }
    }
    ctx.error("'distance' expression needs to be an array with format [\"distance\", GeoJSONObj].".to_owned());
    None
}

const NO_SUPPORTED_GEOMETRY: &str =
    "'distance' expression requires valid geojson that contains Point/LineString/Polygon geometries.";

/// The distance in meters from the feature to the nearest of a GeoJSON
/// value's geometries.
#[derive(Clone, PartialEq)]
pub(crate) struct Distance {
    geojson_source: GeoJson,
    geometries: Vec<Geometry<f64>>,
}

/// A `distance` crosses as the style writes it, and finds its geometry again.
impl mln_wire::Wire for Distance {
    fn write(&self, w: &mut mln_wire::Writer) {
        self.serialize().write(w);
    }

    fn read(r: &mut mln_wire::Reader<'_>) -> Option<Self> {
        Distance::try_from(FeatureValue::read(r)?).ok().or_else(|| r.fail("invalid distance GeoJSON"))
    }
}

impl TryFrom<FeatureValue> for Distance {
    type Error = String;

    fn try_from(value: FeatureValue) -> Result<Self, String> {
        let mut ctx = ParsingContext::without_functions();
        parse_value(&Convertible::from(&value), &mut ctx)
            .and_then(|geojson_source| Distance::from_source(geojson_source, &mut ctx))
            .ok_or_else(|| ctx.combined_errors())
    }
}

impl From<Distance> for FeatureValue {
    fn from(distance: Distance) -> Self {
        distance.serialize()
    }
}

impl Distance {
    pub(crate) fn parse(value: &Convertible<'_>, ctx: &mut ParsingContext) -> ParseResult {
        let parsed_value = parse_value(value, ctx)?;
        Distance::from_source(parsed_value, ctx).map(|distance| Expr::new(Node::Distance(Box::new(distance))))
    }

    /// The `distance` to every Point, `LineString` and Polygon geometry (or a
    /// multi- one) in a GeoJSON value, skipping its other geometries. One
    /// without such a geometry, or with an invalid geometry, is an error.
    fn from_source(geojson_source: GeoJson, ctx: &mut ParsingContext) -> Option<Distance> {
        let mut geometries = Vec::new();
        for geometry in crate::expression::forms::within::geojson_geometries(&geojson_source) {
            match crate::feature::geojson::geometry(geometry.clone()) {
                Ok(geometry)
                    if matches!(
                        to_feature_type(Some(&geometry)),
                        FeatureType::Point | FeatureType::LineString | FeatureType::Polygon
                    ) =>
                {
                    geometries.push(Geometry::from_geo(&geometry));
                }
                Ok(_) => {}
                Err(e) => {
                    ctx.error(e.to_string());
                    return None;
                }
            }
        }
        if geometries.is_empty() {
            ctx.error(NO_SUPPORTED_GEOMETRY.to_owned());
            return None;
        }
        Some(Distance { geojson_source, geometries })
    }
}

impl Distance {
    pub(crate) fn eval_num(&self, params: &EvaluationContext<'_>) -> EvalResult<f64> {
        let (Some(feature), Some(canonical)) = (params.feature, params.canonical) else {
            return Err(EvaluationError::new("distance expression requires valid feature and canonical information."));
        };
        let geometry_type = feature.feature_type();
        if matches!(geometry_type, FeatureType::Point | FeatureType::LineString | FeatureType::Polygon)
            && let Some(distance) = calculate_distance(feature, canonical, params.world(), &self.geometries)?
        {
            debug_assert!(distance >= 0.0);
            return Ok(distance);
        }
        Err(EvaluationError::new(
            "distance expression currently only evaluates valid Point/LineString/Polygon geometries.",
        ))
    }

    pub(crate) fn serialize(&self) -> FeatureValue {
        FeatureValue::Array(vec![FeatureValue::String("distance".to_owned()), self.source_value()])
    }

    /// The GeoJSON, as a style value.
    fn source_value(&self) -> FeatureValue {
        crate::conversion::json_to_value(&serde_json::to_value(&self.geojson_source).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use approx::assert_relative_eq;

    use super::*;
    use crate::expression::parse::create_expression_from_str;
    use crate::expression::value::Value;
    use crate::expression::{EvaluationResult, Functions};
    use crate::feature::{
        GeometryCollection, GeometryCoordinate, Identifier, Value as FeatureValue, convert_geometry_to_tile,
    };

    struct Feature {
        type_: FeatureType,
        geometry: GeometryCollection,
    }

    impl GeometryTileFeature for Feature {
        fn feature_type(&self) -> FeatureType {
            self.type_
        }

        fn value(&self, _key: &str) -> Option<FeatureValue> {
            None
        }

        fn id(&self) -> Identifier {
            Identifier::Null
        }

        fn geometries(&self) -> Result<Cow<'_, GeometryCollection>, crate::error::Error> {
            Ok(Cow::Borrowed(&self.geometry))
        }
    }

    const CANONICAL: CanonicalTileID = CanonicalTileID { z: 15, x: 18653, y: 9484 };

    fn evaluate(expression: &str, feature: &Feature) -> EvaluationResult {
        let expression = create_expression_from_str(expression, &Functions::with_builtins())
            .unwrap_or_else(|| panic!("{expression} fails to parse"));
        expression.evaluate(&EvaluationContext::from_feature(Some(feature)).with_canonical_tile_id(Some(&CANONICAL)))
    }

    fn parse_errors(expression: &str) -> Vec<String> {
        let document: serde_json::Value = serde_json::from_str(expression).expect("test JSON");
        let mut ctx = ParsingContext::new(&Functions::with_builtins());
        let parsed = ctx.parse_expression(&Convertible::from(&document), None);
        assert!(parsed.is_none(), "{expression} parsed");
        ctx.errors().into_iter().map(|e| e.message).collect()
    }

    fn tile_feature(type_: FeatureType, rings: Vec<Vec<(i16, i16)>>) -> Feature {
        let rings: Vec<Vec<GeometryCoordinate>> =
            rings.into_iter().map(|ring| ring.into_iter().map(|(x, y)| Point::new(x, y)).collect()).collect();
        Feature { type_, geometry: GeometryCollection::from(rings) }
    }

    /// Malformed GeoJSON fails to parse with an error, never a panic.
    #[test]
    fn malformed_argument_is_a_parse_error() {
        let point = r#"{"type": "Point", "coordinates": [0, 0]}"#;
        for expression in [
            r#"["distance"]"#.to_owned(),
            format!(r#"["distance", {point}, {point}]"#),
            r#"["distance", 1]"#.to_owned(),
            r#"["distance", "Point"]"#.to_owned(),
            r#"["distance", {}]"#.to_owned(),
            r#"["distance", {"type": "Point"}]"#.to_owned(),
            r#"["distance", {"type": "Point", "coordinates": "here"}]"#.to_owned(),
            r#"["distance", {"type": "Unknown", "coordinates": [0, 0]}]"#.to_owned(),
            r#"["distance", {"type": "GeometryCollection", "geometries": [{"type": "Point", "coordinates": [0, 0]}]}]"#
                .to_owned(),
            r#"["distance", {"type": "Feature", "properties": {}, "geometry": {"type": "GeometryCollection", "geometries": []}}]"#.to_owned(),
        ] {
            let errors = parse_errors(&expression);
            assert!(!errors.is_empty(), "{expression}");
        }
        let errors = parse_errors(r#"["distance", {"type": "FeatureCollection", "features": []}]"#);
        assert_eq!(errors, [NO_SUPPORTED_GEOMETRY]);
    }

    /// A collection's distance is to its nearest supported geometry, wherever
    /// it lies in the collection.
    #[test]
    fn distance_to_a_collection_is_to_its_nearest_geometry() {
        let near = r#"{"type": "Point", "coordinates": [24.93, 60.17]}"#;
        let far = r#"{"type": "LineString", "coordinates": [[25.0, 60.0], [25.1, 60.0]]}"#;
        let skipped = r#"{"type": "GeometryCollection", "geometries": []}"#;
        let feature = tile_feature(FeatureType::Point, vec![vec![(10, 10)]]);
        let Ok(Value::Number(to_near)) = evaluate(&format!(r#"["distance", {near}]"#), &feature) else {
            panic!("distance to the near point");
        };
        let Ok(Value::Number(to_far)) = evaluate(&format!(r#"["distance", {far}]"#), &feature) else {
            panic!("distance to the far line");
        };
        assert!(to_near < to_far, "{to_near} >= {to_far}");
        let feature_of =
            |geometry: &str| format!(r#"{{"type": "Feature", "properties": {{}}, "geometry": {geometry}}}"#);
        for features in [[skipped, far, near], [near, skipped, far]] {
            let features = features.map(feature_of).join(", ");
            let expression = format!(r#"["distance", {{"type": "FeatureCollection", "features": [{features}]}}]"#);
            assert_eq!(evaluate(&expression, &feature), Ok(Value::Number(to_near)), "{expression}");
        }
    }

    /// Degenerate geometries on either side give an evaluation error, never a
    /// panic.
    #[test]
    fn degenerate_geometry_is_an_evaluation_error() {
        let point = r#"["distance", {"type": "Point", "coordinates": [24.93, 60.17]}]"#;
        let short_line = r#"["distance", {"type": "LineString", "coordinates": [[24.93, 60.17]]}]"#;
        // `geo_types` closes rings, so a ring needs a single position to stay
        // shorter than the three the algorithms need.
        let short_ring = r#"["distance", {"type": "Polygon", "coordinates": [[[24.93, 60.17]]]}]"#;
        let no_rings = r#"["distance", {"type": "Polygon", "coordinates": []}]"#;
        let empty_points = r#"["distance", {"type": "MultiPoint", "coordinates": []}]"#;
        let good_point = tile_feature(FeatureType::Point, vec![vec![(10, 10)]]);
        for expression in [short_line, short_ring, no_rings, empty_points] {
            let document: serde_json::Value = serde_json::from_str(expression).expect("test JSON");
            let mut ctx = ParsingContext::new(&Functions::with_builtins());
            match ctx.parse_expression(&Convertible::from(&document), None) {
                Some(parsed) => {
                    let params =
                        EvaluationContext::from_feature(Some(&good_point)).with_canonical_tile_id(Some(&CANONICAL));
                    assert!(parsed.evaluate(&params).is_err(), "{expression}");
                }
                None => assert!(ctx.has_errors(), "{expression}"),
            }
        }

        let features = [
            tile_feature(FeatureType::Point, vec![]),
            tile_feature(FeatureType::Point, vec![vec![]]),
            tile_feature(FeatureType::LineString, vec![vec![(10, 10)]]),
            tile_feature(FeatureType::LineString, vec![vec![(10, 10), (20, 20)], vec![]]),
            tile_feature(FeatureType::Unknown, vec![vec![(10, 10)]]),
        ];
        for feature in &features {
            assert!(evaluate(point, feature).is_err(), "{:?}", feature.geometry);
        }

        let expression = create_expression_from_str(point, &Functions::with_builtins()).expect("expression parses");
        assert!(expression.evaluate(&EvaluationContext::from_feature(Some(&good_point))).is_err());
        assert!(expression.evaluate(&EvaluationContext::default()).is_err());
    }

    #[test]
    fn serializes_its_geojson() {
        let expression = r#"["distance", {"type": "LineString", "coordinates": [[0, 0], [0, 5], [5, 5]]}]"#;
        let parsed = create_expression_from_str(expression, &Functions::with_builtins()).expect("expression parses");
        let FeatureValue::Array(serialized) = parsed.serialize() else {
            panic!("not an array");
        };
        assert_eq!(serialized[0], FeatureValue::String("distance".to_owned()));
        let FeatureValue::Object(geojson) = &serialized[1] else {
            panic!("not an object");
        };
        assert_eq!(geojson.get("type"), Some(&FeatureValue::String("LineString".to_owned())));
    }

    /// Pseudo-random points around Helsinki, deterministic.
    fn points(count: usize, seed: u64, x0: f64) -> Vec<Point<f64>> {
        let mut state = seed;
        let mut next = move || {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (state >> 11) as f64 / (1u64 << 53) as f64
        };
        (0..count).map(|_| Point::new(x0 + next() * 0.02, 60.16 + next() * 0.01)).collect()
    }

    #[test]
    fn invalid_distance_ranges_and_bounding_boxes_are_none() {
        let ruler = Ruler::new(60.16);
        let line = points(2, 7, 24.90);
        let polygon = vec![points(3, 8, 24.94)];
        let valid = (0, 1);
        let bbox = range_bbox(&line, &valid);
        assert_eq!(bbox_to_bbox_distance(&DEFAULT_DISTANCE_BBOX, &bbox, &ruler), None);
        assert_eq!(bbox_to_bbox_distance(&bbox, &DEFAULT_DISTANCE_BBOX, &ruler), None);
        assert_eq!(bbox_to_bbox_distance(&bbox, &bbox, &ruler), Some(0.0));
        for invalid in [(1, 0), (0, 2)] {
            assert_eq!(points_to_points_range_distance(&line, &invalid, &line, &valid, &ruler), None);
            assert_eq!(points_to_points_range_distance(&line, &valid, &line, &invalid, &ruler), None);
            assert_eq!(line_to_line_range_distance(&line, &invalid, &line, &valid, &ruler), None);
            assert_eq!(line_to_line_range_distance(&line, &valid, &line, &invalid, &ruler), None);
            assert_eq!(line_to_polygon_range_distance(&line, &invalid, &polygon, &ruler), None);
        }
    }

    #[test]
    fn invalid_geometries_are_none() {
        let point = points(1, 7, 24.90);
        let line = points(2, 8, 24.94);
        let polygon = vec![points(3, 9, 24.95)];
        for geometry in [
            Geometry::MultiPoint(vec![]),
            Geometry::LineString(point.clone()),
            Geometry::MultiLineString(vec![point.clone()]),
            Geometry::Polygon(vec![]),
            Geometry::Polygon(vec![point.clone()]),
            Geometry::MultiPolygon(vec![vec![point.clone()]]),
            Geometry::Collection,
        ] {
            assert_eq!(points_to_geometry_distance(&point, &geometry), None);
            assert_eq!(line_to_geometry_distance(&line, &geometry), None);
            assert_eq!(polygon_to_geometry_distance(&polygon, &geometry), None);
        }
        let geometry = Geometry::Point(point[0]);
        assert_eq!(points_to_geometry_distance(&vec![], &geometry), None);
        assert_eq!(line_to_geometry_distance(&point, &geometry), None);
        assert_eq!(polygon_to_geometry_distance(&vec![], &geometry), None);
        assert_eq!(points_to_geometry_distance(&point, &geometry), Some(0.0));
    }

    #[test]
    fn coincident_points_evaluate_to_zero() {
        let canonical = CanonicalTileID { z: 0, x: 0, y: 0 };
        let feature = tile_feature(FeatureType::Point, vec![vec![(4096, 4096)]]);
        let expression = create_expression_from_str(
            r#"["distance", {"type": "Point", "coordinates": [0, 0]}]"#,
            &Functions::with_builtins(),
        )
        .expect("expression parses");
        let params = EvaluationContext::from_feature(Some(&feature)).with_canonical_tile_id(Some(&canonical));
        assert_eq!(expression.evaluate(&params).expect("distance"), Value::Number(0.0));
    }

    /// A feature's tile coordinates are a place in the world square of its
    /// map's projection: in the identity's, where tile 0/0/0 spans -90 to 90
    /// on both axes, the point three quarters across and a quarter down is
    /// at 45 E, 45 N, which Web Mercator's formulas would put at 90 E,
    /// 66.5 N.
    #[test]
    fn distance_is_from_the_place_in_the_world_of_the_tile() {
        let canonical = CanonicalTileID::new(0, 0, 0);
        let feature = tile_feature(FeatureType::Point, vec![vec![(6144, 2048)]]);
        let expression = create_expression_from_str(
            r#"["distance", {"type": "Point", "coordinates": [45, 45]}]"#,
            &Functions::with_builtins(),
        )
        .expect("expression parses");
        let identity = WorldMapping::new(std::sync::Arc::new(crate::crs::Crs::identity()));
        let params = EvaluationContext::from_feature(Some(&feature)).with_canonical_tile_id(Some(&canonical));
        let distance = |params: &EvaluationContext<'_>| match expression.evaluate(params) {
            Ok(Value::Number(meters)) => meters,
            other => panic!("not a distance: {other:?}"),
        };
        assert_relative_eq!(distance(&params.with_world(Some(&identity))), 0.0);
        assert!(distance(&params) > 2_500_000.0, "{}", distance(&params));
    }

    /// The divide-and-conquer searches find the brute-force minimum.
    #[test]
    fn divide_and_conquer_matches_brute_force() {
        let ruler = Ruler::new(60.16);
        let polygon: Polygon<f64> = vec![vec![
            Point::new(24.95, 60.162),
            Point::new(24.96, 60.162),
            Point::new(24.96, 60.168),
            Point::new(24.95, 60.168),
            Point::new(24.95, 60.162),
        ]];
        for (size1, size2) in [(1, 1), (2, 3), (60, 2), (101, 51), (250, 130)] {
            let set1 = points(size1, size1 as u64, 24.90);
            let set2 = points(size2, 1000 + size2 as u64, 24.925);

            let brute =
                set1.iter().flat_map(|p| set2.iter().map(|q| ruler.distance(*p, *q))).fold(f64::INFINITY, f64::min);
            assert_relative_eq!(brute, points_to_points_distance(&set1, &set2, &ruler).unwrap(), max_relative = 1e-6);

            if size2 >= 2 {
                let brute = set1.iter().map(|p| point_to_line_distance(p, &set2, &ruler)).fold(f64::INFINITY, f64::min);
                assert_relative_eq!(
                    brute,
                    points_to_line_distance(&set1, &set2, &ruler, INFINITE_DISTANCE).unwrap(),
                    max_relative = 1e-6
                );
            }
            if size1 >= 2 && size2 >= 2 {
                let brute =
                    line_to_line_range_distance(&set1, &(0, size1 - 1), &set2, &(0, size2 - 1), &ruler).unwrap();
                assert_relative_eq!(
                    brute,
                    line_to_line_distance(&set1, &set2, &ruler, INFINITE_DISTANCE).unwrap(),
                    max_relative = 1e-6
                );
                let brute = line_to_polygon_range_distance(&set1, &(0, size1 - 1), &polygon, &ruler).unwrap();
                assert_relative_eq!(
                    brute,
                    line_to_polygon_distance(&set1, &polygon, &ruler, INFINITE_DISTANCE).unwrap(),
                    max_relative = 1e-6
                );
            }
            let brute =
                set1.iter().map(|p| point_to_polygon_distance(p, &polygon, &ruler)).fold(f64::INFINITY, f64::min);
            assert_relative_eq!(
                brute,
                points_to_polygon_distance(&set1, &polygon, &ruler, INFINITE_DISTANCE).unwrap(),
                max_relative = 1e-6
            );
        }
    }

    #[test]
    fn evaluates_large_geometries_from_tiles() {
        let line: Vec<Point<f64>> = points(300, 7, 24.90);
        let feature = Feature {
            type_: FeatureType::LineString,
            geometry: convert_geometry_to_tile(
                &geo_types::Geometry::LineString(line.into_iter().map(geo_types::Coord::from).collect()),
                &CANONICAL,
            ),
        };
        let coordinates: Vec<String> = points(200, 8, 24.94).iter().map(|p| format!("[{}, {}]", p.x, p.y)).collect();
        let expression =
            format!(r#"["distance", {{"type": "MultiPoint", "coordinates": [{}]}}]"#, coordinates.join(", "));
        let distance = evaluate(&expression, &feature).expect("distance");
        assert!(matches!(distance, Value::Number(d) if d.is_finite() && d >= 0.0), "{distance:?}");
    }

    /// GeoJSON as written, or the fixture of `geometry_data/` it names.
    fn geojson(source: &str) -> String {
        if source.ends_with(".geojson") {
            crate::tests::util::read_file(&format!("test/fixtures/geometry_data/{source}"))
        } else {
            source.to_owned()
        }
    }

    /// The distance in meters from each kind of geometry to each kind, and 0
    /// where one overlaps the other, within 1 cm; between the two multipoints,
    /// whose distance differs by centimeters across platforms, within 10 cm.
    #[test]
    fn distances_between_kinds_of_geometry() {
        let point = r#"{"type": "Point", "coordinates": [24.938492774963375, 60.16980226227959]}"#;
        let line = "[[24.93621826171875, 60.17131789507754], [24.941453933715817, 60.170229208170014], [24.941110610961914, 60.16850004304534]]";
        let square = r#"{"type": "Polygon", "coordinates": [[[24.937891960144043, 60.16730451765011], [24.94892120361328, 60.16730451765011], [24.94892120361328, 60.17010112498546], [24.937891960144043, 60.17010112498546], [24.937891960144043, 60.16730451765011]]]}"#;
        let multi_point = r#"{"type": "MultiPoint", "coordinates": [[24.931159615516663, 60.16733387258923], [24.936089515686035, 60.169033745694826]]}"#;
        let multi_line = format!(
            r#"{{"type": "MultiLineString", "coordinates": [{line}, [[24.937773942947388, 60.16940199546824], [24.933900833129883, 60.17007977773949]]]}}"#
        );
        let line = format!(r#"{{"type": "LineString", "coordinates": {line}}}"#);
        let polygon = |ring: &str| format!(r#"{{"type": "Polygon", "coordinates": [{ring}]}}"#);
        let inside_square = polygon(
            "[[24.941797256469727, 60.16850004304534], [24.94235515594482, 60.16850004304534], [24.94235515594482, 60.169439353910285], [24.941797256469727, 60.169439353910285], [24.941797256469727, 60.16850004304534]]",
        );
        let across_square = polygon(
            "[[24.943385124206543, 60.166066249059554], [24.94596004486084, 60.166066249059554], [24.94596004486084, 60.1714246271462], [24.943385124206543, 60.1714246271462], [24.943385124206543, 60.166066249059554]]",
        );
        let corner_in_square = polygon(
            "[[24.94797706604004, 60.1694607015724], [24.952354431152344, 60.1694607015724], [24.952354431152344, 60.17082692309542], [24.94797706604004, 60.17082692309542], [24.94797706604004, 60.1694607015724]]",
        );
        let near_multi_polygon = polygon(
            "[[24.94171142578125, 60.16777419352904], [24.948577880859375, 60.16777419352904], [24.948577880859375, 60.170122472217564], [24.94171142578125, 60.170122472217564], [24.94171142578125, 60.16777419352904]]",
        );
        let line_in_square = r#"{"type": "LineString", "coordinates": [[24.947097301483154, 60.16921520262075], [24.947311878204346, 60.1680197032483]]}"#;
        let line_across_square = r#"{"type": "LineString", "coordinates": [[24.93999481201172, 60.17116846959888], [24.940037727355957, 60.16542574699484]]}"#;
        let point_feature = r#"{"type": "Point", "coordinates": [24.931159615516663, 60.16733387258923]}"#;
        for (argument, feature, meters, within) in [
            (point, point_feature, 491.307, 0.01),
            (point, multi_point, 158.541, 0.01),
            (point, line.as_str(), 107.211, 0.01),
            (point, multi_line.as_str(), 59.845, 0.01),
            ("multi_point_1.geojson", "multi_point_2.geojson", 283.60, 0.1),
            ("multi_point_1.geojson", "line_string_2.geojson", 258.691, 0.01),
            ("line_string_2.geojson", "multi_point_1.geojson", 258.691, 0.01),
            ("line_string_1.geojson", "line_string_2.geojson", 180.408, 0.01),
            ("multi_point_2.geojson", "multi_line_string_1.geojson", 937.632, 0.01),
            ("line_string_1.geojson", "multi_line_string_2.geojson", 17.511, 0.01),
            ("multi_line_string_1.geojson", "multi_line_string_2.geojson", 384.109, 0.01),
            ("multi_polygon_1.geojson", "multi_point_3.geojson", 27.917, 0.01),
            ("multi_polygon_1.geojson", "multi_point_2.geojson", 0.0, 0.01),
            ("multi_polygon_1.geojson", "multi_line_string_1.geojson", 193.450, 0.01),
            ("multi_polygon_1.geojson", "multi_line_string_2.geojson", 0.0, 0.01),
            ("multi_polygon_1.geojson", near_multi_polygon.as_str(), 203.876, 0.01),
            ("multi_polygon_1.geojson", "multi_polygon_2.geojson", 21.446, 0.01),
            (square, inside_square.as_str(), 0.0, 0.01),
            (square, across_square.as_str(), 0.0, 0.01),
            (square, corner_in_square.as_str(), 0.0, 0.01),
            (square, line_in_square, 0.0, 0.01),
            (square, line_across_square, 0.0, 0.01),
        ] {
            let features =
                crate::feature::geojson::features(geojson(feature).parse().expect("GeoJSON")).expect("geometry");
            let geometry = features[0].geometry.as_ref().expect("a geometry");
            let type_ = match geometry {
                geo_types::Geometry::Point(_) | geo_types::Geometry::MultiPoint(_) => FeatureType::Point,
                geo_types::Geometry::LineString(_) | geo_types::Geometry::MultiLineString(_) => FeatureType::LineString,
                _ => FeatureType::Polygon,
            };
            let feature_tile = Feature { type_, geometry: convert_geometry_to_tile(geometry, &CANONICAL) };
            let expression = format!(r#"["distance", {}]"#, geojson(argument));
            let Ok(Value::Number(distance)) = evaluate(&expression, &feature_tile) else {
                panic!("{argument} to {feature}: no distance");
            };
            assert!((distance - meters).abs() < within, "{argument} to {feature}: {distance}, not {meters}");
        }
    }
}
