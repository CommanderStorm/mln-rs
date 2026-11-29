//! Feature queries on a map in the identity projection give the locations
//! the identity gives the features' tile coordinates.

use std::sync::Arc;

use approx::assert_abs_diff_eq;
use mln_engine::storage::{Resource, Response};
use mln_engine::tile::feature::Feature;
use mln_runtime::{RenderedQueryOptions, SourceQueryOptions};
use mln_style::geo::LatLng;
use mln_style::size::Size;

use crate::support::still::{StillMap, StillOptions, serve};

const SIDE: u32 = 512;

/// `value` as a protocol buffer varint.
fn varint(mut value: u64, out: &mut Vec<u8>) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// The field `field` of `bytes`, length-delimited.
fn message(field: u64, bytes: &[u8], out: &mut Vec<u8>) {
    varint(field << 3 | 2, out);
    varint(bytes.len() as u64, out);
    out.extend_from_slice(bytes);
}

/// A vector tile of extent 4096 whose layer `points` has one point, with the
/// id 7, at `x` and `y`.
fn point_tile(x: i32, y: i32) -> Vec<u8> {
    let zigzag = |n: i32| u64::from(((n << 1) ^ (n >> 31)) as u32);
    let mut geometry = Vec::new();
    // MoveTo, once.
    varint(1 | 1 << 3, &mut geometry);
    varint(zigzag(x), &mut geometry);
    varint(zigzag(y), &mut geometry);
    let mut feature = vec![0x08, 7, 0x18, 1];
    message(4, &geometry, &mut feature);
    let mut layer = vec![0x78, 2];
    message(1, b"points", &mut layer);
    message(2, &feature, &mut layer);
    layer.push(0x28);
    varint(4096, &mut layer);
    let mut tile = Vec::new();
    message(3, &layer, &mut tile);
    tile
}

/// A style of the vector source `points`, whose circles have a radius of 10
/// pixels, in the identity projection, centered on 45° E, 45° N at zoom 1,
/// where tile 1/1/0, of lng 0..90 and lat 0..90, fills the view.
const STYLE: &str = r#"{
    "version": 8,
    "center": [45, 45],
    "zoom": 1,
    "projection": {"type": "identity"},
    "sources": {"points": {"type": "vector", "tiles": ["points/{z}/{x}/{y}.pbf"], "maxzoom": 1}},
    "layers": [{"id": "circles", "type": "circle", "source": "points", "source-layer": "points",
        "paint": {"circle-radius": 10}}]
}"#;

/// A still map of [`STYLE`], drawn once, whose tile 1/1/0 has one point a
/// quarter of the way across it and three quarters of the way down.
fn drawn() -> StillMap {
    let map = StillMap::new(StillOptions { size: Size::new(SIDE, SIDE), ..StillOptions::default() });
    serve(&map.runtime, |resource: &Resource| {
        let mut response = Response::new();
        if resource.url == "points/1/1/0.pbf" {
            response.data = Some(Arc::new(point_tile(1024, 3072)));
        } else {
            response.no_content = true;
        }
        response
    });
    map.load_json(STYLE);
    map.render();
    map
}

#[track_caller]
fn assert_at(feature: &Feature, lng: f64, lat: f64) {
    let Some(geo_types::Geometry::Point(point)) = feature.geometry else {
        panic!("a point: {feature:?}");
    };
    assert_abs_diff_eq!(point.x(), lng, epsilon = 1e-9);
    assert_abs_diff_eq!(point.y(), lat, epsilon = 1e-9);
}

/// The point is a quarter of the way across tile 1/1/0 and three quarters
/// of the way down, at 22.5° E, 22.5° N in the identity, where Web Mercator
/// would put it at 45° E, 41° N: the queries find it where the map draws it,
/// and give it the identity's location.
#[test]
fn queries_in_the_identity_give_the_identitys_locations() {
    let map = drawn();
    let location = LatLng::new(22.5, 22.5).unwrap();
    let pixel = map.map.projection(None).unwrap().pixel_for_lat_lng(&location);
    assert_abs_diff_eq!(pixel.x, 128.0, epsilon = 1e-5);
    assert_abs_diff_eq!(pixel.y, 384.0, epsilon = 1e-5);

    let rendered = map.query_point(pixel.x, pixel.y, RenderedQueryOptions::default());
    assert_eq!(1, rendered.len(), "{rendered:?}");
    assert_eq!("circles", rendered[0].layer);
    assert_at(&rendered[0], 22.5, 22.5);

    let options = SourceQueryOptions::new(Some(vec!["points".to_owned()]), None);
    let sourced = map.query_source("points", options);
    assert_eq!(1, sourced.len(), "{sourced:?}");
    assert_at(&sourced[0], 22.5, 22.5);

    // Past the circle's radius, nothing.
    let beside = map.query_point(pixel.x + 12.0, pixel.y, RenderedQueryOptions::default());
    assert_eq!(Vec::<Feature>::new(), beside);
}
