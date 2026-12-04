// Ring classification and the conversions between tile coordinates and
// longitude/latitude, which expressions and the tile decoders share.

use std::f64::consts::PI;

use geo_types::{Coord, CoordNum, Geometry, LineString, MultiLineString, MultiPolygon, Polygon};

use super::GeometryCollection;
use crate::constants::EXTENT;
use crate::crs::WorldMapping;
use crate::geometry::{FeatureType, Point};
use crate::tile_id::CanonicalTileID;

/// An index past the end of a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("index {index} is out of range for {len} elements")]
pub struct OutOfRange {
    pub index: usize,
    pub len: usize,
}

/// Twice the signed area of `ring`, positive for a ring that is clockwise
/// with y down.
#[must_use]
pub fn signed_area(ring: &[Point<i16>]) -> f64 {
    let Some(&last) = ring.last() else {
        return 0.0;
    };
    let mut prev = last;
    let mut sum = 0i64;
    for &p in ring {
        sum += (i64::from(prev.x) - i64::from(p.x)) * (i64::from(p.y) + i64::from(prev.y));
        prev = p;
    }
    sum as f64
}

/// Classifies an array of rings into polygons with outer rings and holes.
#[must_use]
pub fn classify_rings(rings: &GeometryCollection) -> Vec<GeometryCollection> {
    let mut polygons: Vec<GeometryCollection> = Vec::new();

    let len = rings.len();

    if len <= 1 {
        polygons.push(rings.clone());
        return polygons;
    }

    let mut polygon = GeometryCollection::new();
    let mut ccw: i8 = 0;

    for ring in rings.iter() {
        let area = signed_area(ring);
        if area == 0.0 {
            continue;
        }

        if ccw == 0 {
            ccw = if area < 0.0 { -1 } else { 1 };
        }

        if ccw == (if area < 0.0 { -1 } else { 1 }) && !polygon.is_empty() {
            polygons.push(std::mem::take(&mut polygon));
        }

        polygon.push(ring.clone());
    }

    if !polygon.is_empty() {
        polygons.push(polygon);
    }

    polygons
}

/// Converts `geometries`, the geometry of a feature of type `feature_type`
/// in `tile_id`, from tile coordinates to the world square, which tile
/// 0/0/0 covers from 0 to 1 on both axes, y down: the place of a map in a
/// map, whose world mapping takes it to longitude/latitude. Fails with
/// [`OutOfRange`] for a point feature without rings. A feature of
/// `FeatureType::Unknown` fails a debug assertion and otherwise converts to
/// `Point(NaN, NaN)`.
pub fn convert_geometry_to_world(
    feature_type: FeatureType,
    geometries: &GeometryCollection,
    tile_id: &CanonicalTileID,
) -> Result<Geometry<f64>, OutOfRange> {
    let size = f64::from(EXTENT) * 2f64.powi(i32::from(tile_id.z));
    let x0 = f64::from(EXTENT) * f64::from(tile_id.x);
    let y0 = f64::from(EXTENT) * f64::from(tile_id.y);
    tile_geometry(feature_type, geometries, |p: &Point<i16>| Coord {
        x: (f64::from(p.x) + x0) / size,
        y: (f64::from(p.y) + y0) / size,
    })
}

/// Converts `geometries`, the geometry of a feature of type `feature_type`
/// in `tile_id`, a tile of the world square of `world`, from tile
/// coordinates to longitude/latitude, every point in one batch: NaN where
/// `world` has none. Fails as [`convert_geometry_to_world`] does.
pub fn convert_geometry(
    feature_type: FeatureType,
    geometries: &GeometryCollection,
    tile_id: &CanonicalTileID,
    world: &WorldMapping,
) -> Result<Geometry<f64>, OutOfRange> {
    let mut geometry = convert_geometry_to_world(feature_type, geometries, tile_id)?;
    let mut places = Vec::new();
    for_each_coord_mut(&mut geometry, &mut |coord| places.push([coord.x, coord.y]));
    let mut coords = vec![crate::crs::CrsLatLng::INVALID; places.len()];
    world.lat_lngs_from_world(&places, &mut coords);
    let mut coords = coords.into_iter();
    for_each_coord_mut(&mut geometry, &mut |coord| {
        if let Some(ll) = coords.next() {
            *coord = Coord { x: ll.longitude, y: ll.latitude };
        }
    });
    Ok(geometry)
}

/// Calls `f` with every point of `geometry`, of the kinds that
/// [`tile_geometry`] makes, in order.
fn for_each_coord_mut(geometry: &mut Geometry<f64>, f: &mut impl FnMut(&mut Coord<f64>)) {
    match geometry {
        Geometry::Point(point) => f(&mut point.0),
        Geometry::MultiPoint(points) => points.iter_mut().for_each(|point| f(&mut point.0)),
        Geometry::LineString(line) => line.0.iter_mut().for_each(f),
        Geometry::MultiLineString(lines) => lines.iter_mut().for_each(|line| line.0.iter_mut().for_each(&mut *f)),
        Geometry::Polygon(polygon) => polygon_coords_mut(polygon, f),
        Geometry::MultiPolygon(polygons) => polygons.iter_mut().for_each(|polygon| polygon_coords_mut(polygon, f)),
        // The conversion makes none of these.
        Geometry::Line(_) | Geometry::GeometryCollection(_) | Geometry::Rect(_) | Geometry::Triangle(_) => {}
    }
}

/// Calls `f` with every point of `polygon`'s exterior, then of its
/// interiors.
fn polygon_coords_mut(polygon: &mut Polygon<f64>, f: &mut impl FnMut(&mut Coord<f64>)) {
    polygon.exterior_mut(|exterior| exterior.0.iter_mut().for_each(&mut *f));
    polygon.interiors_mut(|interiors| interiors.iter_mut().for_each(|ring| ring.0.iter_mut().for_each(&mut *f)));
}

/// `geometries`, the geometry of a feature of type `feature_type`, as a
/// geometry of `point`'s coordinates of its tile coordinates. Fails as
/// [`convert_geometry_to_world`] does.
fn tile_geometry(
    feature_type: FeatureType,
    geometries: &GeometryCollection,
    point: impl Fn(&Point<i16>) -> Coord<f64>,
) -> Result<Geometry<f64>, OutOfRange> {
    let line_string = |points: &[Point<i16>]| LineString(points.iter().map(&point).collect());

    match feature_type {
        FeatureType::Unknown => {
            debug_assert!(false, "convert_geometry_to_world of a feature of unknown type");
            Ok(Geometry::Point(geo_types::Point::new(f64::NAN, f64::NAN)))
        }

        FeatureType::Point => {
            let first = geometries.first().ok_or(OutOfRange { index: 0, len: geometries.len() })?;
            if let [p] = first.as_slice() {
                Ok(Geometry::Point(point(p).into()))
            } else {
                Ok(Geometry::MultiPoint(first.iter().map(|p| geo_types::Point(point(p))).collect()))
            }
        }

        FeatureType::LineString => {
            if let [g] = geometries.as_slice() {
                Ok(Geometry::LineString(line_string(g)))
            } else {
                Ok(Geometry::MultiLineString(MultiLineString(geometries.iter().map(|g| line_string(g)).collect())))
            }
        }

        FeatureType::Polygon => {
            let mut multi_polygon: Vec<Polygon<f64>> = classify_rings(geometries)
                .iter()
                .map(|pg| {
                    let mut rings = pg.iter().map(|r| line_string(r));
                    let exterior = rings.next().unwrap_or_else(|| LineString(Vec::new()));
                    Polygon::new(exterior, rings.collect())
                })
                .collect();
            if multi_polygon.len() == 1 {
                Ok(Geometry::Polygon(multi_polygon.swap_remove(0)))
            } else {
                Ok(Geometry::MultiPolygon(MultiPolygon(multi_polygon)))
            }
        }
    }
}

/// Converts `geometry` from longitude/latitude to the coordinates of
/// `tile_id`, truncated toward zero and clamped to the `i16` range.
#[must_use]
pub fn convert_geometry_to_tile(geometry: &Geometry<f64>, tile_id: &CanonicalTileID) -> GeometryCollection {
    let size = f64::from(EXTENT) * 2f64.powi(i32::from(tile_id.z));
    let x0 = f64::from(EXTENT) * f64::from(tile_id.x);
    let y0 = f64::from(EXTENT) * f64::from(tile_id.y);

    let lat_lon_to_tile_coodinates = |c: Coord<f64>| {
        let x = (c.x + 180.0) * size / 360.0 - x0;
        let px = x as i16;

        let y = (180.0 - (((c.y + 90.0) * PI / 360.0).tan().ln() * 180.0 / PI)) * size / 360.0 - y0;
        let py = y as i16;

        Point::new(px, py)
    };

    GeometryCollection::from(geometry_rings(geometry, lat_lon_to_tile_coodinates))
}

/// The points of `geometry` as lines or rings: one for a point, its line
/// for a line string, one per line, and a polygon's exterior then its
/// interiors. A geometry collection has none.
fn geometry_rings<T: CoordNum, U>(geometry: &Geometry<T>, point: impl Fn(Coord<T>) -> U) -> Vec<Vec<U>> {
    let line = |coords: &[Coord<T>]| coords.iter().map(|&c| point(c)).collect::<Vec<_>>();
    let polygon_rings = |polygon: &Polygon<T>| {
        // A polygon of no rings has an empty exterior.
        let exterior =
            (!polygon.exterior().0.is_empty() || !polygon.interiors().is_empty()).then(|| polygon.exterior());
        exterior.into_iter().chain(polygon.interiors()).map(|ring| line(&ring.0)).collect::<Vec<_>>()
    };
    match geometry {
        Geometry::Point(p) => vec![vec![point(p.0)]],
        Geometry::MultiPoint(points) => vec![points.iter().map(|p| point(p.0)).collect()],
        Geometry::Line(l) => vec![vec![point(l.start), point(l.end)]],
        Geometry::LineString(l) => vec![line(&l.0)],
        Geometry::MultiLineString(lines) => lines.iter().map(|l| line(&l.0)).collect(),
        Geometry::Polygon(p) => polygon_rings(p),
        Geometry::MultiPolygon(polygons) => polygons.iter().flat_map(polygon_rings).collect(),
        Geometry::Rect(r) => polygon_rings(&r.to_polygon()),
        Geometry::Triangle(t) => polygon_rings(&t.to_polygon()),
        Geometry::GeometryCollection(_) => Vec::new(),
    }
}

/// The lines or rings of a tile feature's geometry; a null geometry has
/// none.
#[must_use]
pub fn to_geometry_collection(geom: Option<&Geometry<i16>>) -> GeometryCollection {
    geom.map_or_else(GeometryCollection::new, |geom| GeometryCollection::from(geometry_rings(geom, Point::from)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collection(rings: &[&[(i16, i16)]]) -> GeometryCollection {
        GeometryCollection::from(
            rings.iter().map(|r| r.iter().map(|&(x, y)| Point::new(x, y)).collect()).collect::<Vec<_>>(),
        )
    }

    /// A ring of the first ring's winding starts a polygon; rings of the
    /// other winding are its holes; rings without area are dropped.
    #[test]
    fn classify_rings_groups_holes_under_their_exterior() {
        type Ring = &'static [(i16, i16)];
        let exterior: Ring = &[(0, 0), (0, 40), (40, 40), (40, 0), (0, 0)];
        let hole: Ring = &[(10, 10), (20, 10), (20, 20), (10, 10)];
        let flat: Ring = &[(0, 0), (10, 0), (0, 0)];
        // (rings, the rings of each polygon)
        let cases: [(&[Ring], &[usize]); 5] = [
            (&[exterior], &[1]),
            (&[exterior, hole], &[2]),
            (&[exterior, hole, exterior, hole, hole], &[2, 3]),
            (&[exterior, flat, hole], &[2]),
            (&[hole, exterior], &[2]),
        ];
        for (rings, expected) in cases {
            let polygons = classify_rings(&collection(rings));
            assert_eq!(polygons.iter().map(|p| p.len()).collect::<Vec<_>>(), expected, "{rings:?}");
        }
    }
}
