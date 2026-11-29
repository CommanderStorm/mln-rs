//! Web Mercator as geojson-vt and supercluster put lng/lat in the unit
//! square, with y down, which their tests' expectations were cut from.

use std::f64::consts::PI;

use geo_types::{
    Coord, Geometry, GeometryCollection, Line, LineString, MultiLineString, MultiPoint, MultiPolygon, Point, Polygon,
    Rect, Triangle,
};
use mln_style::feature::Feature;

/// The position of longitude `x`, latitude `y` (in degrees). Latitudes past
/// Web Mercator's limit (about ±85.05°) land on the square's top or bottom
/// edge.
#[must_use]
pub(crate) fn project(lng_lat: Coord) -> Coord {
    let sin = (lng_lat.y * PI / 180.0).sin();
    let y = 0.5 - 0.25 * ((1.0 + sin) / (1.0 - sin)).ln() / PI;
    Coord { x: lng_lat.x / 360.0 + 0.5, y: y.clamp(0.0, 1.0) }
}

/// `features`, in lng/lat, with every position in the unit square as
/// [`project`] puts it.
#[must_use]
pub(crate) fn project_features(features: Vec<Feature<f64>>) -> Vec<Feature<f64>> {
    features
        .into_iter()
        .map(|feature| Feature { geometry: feature.geometry.map(project_geometry), ..feature })
        .collect()
}

fn project_line(line: LineString) -> LineString {
    LineString(line.0.into_iter().map(project).collect())
}

fn project_polygon(polygon: Polygon) -> Polygon {
    let (exterior, interiors) = polygon.into_inner();
    Polygon::new(project_line(exterior), interiors.into_iter().map(project_line).collect())
}

fn project_geometry(geometry: Geometry) -> Geometry {
    match geometry {
        Geometry::Point(point) => Geometry::Point(Point(project(point.0))),
        Geometry::Line(line) => Geometry::Line(Line::new(project(line.start), project(line.end))),
        Geometry::LineString(line) => Geometry::LineString(project_line(line)),
        Geometry::Polygon(polygon) => Geometry::Polygon(project_polygon(polygon)),
        Geometry::MultiPoint(points) => {
            Geometry::MultiPoint(MultiPoint(points.0.into_iter().map(|point| Point(project(point.0))).collect()))
        }
        Geometry::MultiLineString(lines) => {
            Geometry::MultiLineString(MultiLineString(lines.0.into_iter().map(project_line).collect()))
        }
        Geometry::MultiPolygon(polygons) => {
            Geometry::MultiPolygon(MultiPolygon(polygons.0.into_iter().map(project_polygon).collect()))
        }
        Geometry::GeometryCollection(geometries) => {
            Geometry::GeometryCollection(GeometryCollection(geometries.0.into_iter().map(project_geometry).collect()))
        }
        Geometry::Rect(rect) => Geometry::Rect(Rect::new(project(rect.min()), project(rect.max()))),
        Geometry::Triangle(triangle) => {
            let [a, b, c] = triangle.to_array();
            Geometry::Triangle(Triangle::new(project(a), project(b), project(c)))
        }
    }
}

#[test]
fn projects_the_world_onto_the_unit_square() {
    assert_eq!(project(Coord { x: 0.0, y: 0.0 }), Coord { x: 0.5, y: 0.5 });
    assert_eq!(project(Coord { x: -180.0, y: 90.0 }), Coord { x: 0.0, y: 0.0 });
    assert_eq!(project(Coord { x: 180.0, y: -90.0 }), Coord { x: 1.0, y: 1.0 });
}
