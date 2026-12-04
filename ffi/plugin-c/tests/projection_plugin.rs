//! End-to-end validation of `mln_plugin::ProjectionPlugin` over the C Plugin
//! ABI (`mln_plugin_c::RegistryBuilder::register_projection`), including
//! lifecycle/drop, panic isolation, and `SourcePlugin` tile-fetch projection
//! metadata (`TileFetchInfo.projection_name` and `tile_bounds`).

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use approx::assert_relative_eq;
use mln_plugin::{
    CrsBounds, CrsPoint, GeometrySourceOptions, LatLng, ProjectionDesc, ProjectionPlugin, SourceKindOptions,
    SourcePlugin, SourceTypeOptions, Status, TileFetchInfo, TileMatrixSet, TileRequest, TileResponse, TileTimes,
};
use mln_plugin_c::RegistryBuilder;
use mln_projections::{EPSG_3413_NAME, EPSG_4326_NAME, Epsg3413Plugin, Epsg4326Plugin, PLANAR_NAME, PlanarPlugin};
use mln_style::crs::CrsLatLng;
use mln_style::geo::LatLng as StyleLatLng;
use parking_lot::Mutex;

struct TrackedIdentity {
    dropped: Arc<AtomicBool>,
}

impl Drop for TrackedIdentity {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

impl ProjectionPlugin for TrackedIdentity {
    fn desc(&self) -> ProjectionDesc<'_> {
        ProjectionDesc::new(
            "acme:tracked-identity",
            TileMatrixSet::new(CrsPoint::new(-90.0, 90.0), 180.0),
            [-90.0, 90.0],
        )
    }

    fn forward(&self, coord: LatLng) -> Option<CrsPoint> {
        Some(CrsPoint::new(coord.longitude, coord.latitude))
    }

    fn inverse(&self, point: CrsPoint) -> Option<LatLng> {
        Some(LatLng::new(point.y, point.x))
    }
}

struct PanicProjection;

impl ProjectionPlugin for PanicProjection {
    fn desc(&self) -> ProjectionDesc<'_> {
        ProjectionDesc::new("acme:panic", TileMatrixSet::new(CrsPoint::new(-90.0, 90.0), 180.0), [-90.0, 90.0])
    }

    fn forward(&self, _: LatLng) -> Option<CrsPoint> {
        panic!("boom in projection forward");
    }

    fn inverse(&self, _: CrsPoint) -> Option<LatLng> {
        panic!("boom in projection inverse");
    }
}

struct InvalidNameProjection;

impl ProjectionPlugin for InvalidNameProjection {
    fn desc(&self) -> ProjectionDesc<'_> {
        ProjectionDesc::new("not-namespaced", TileMatrixSet::new(CrsPoint::new(-90.0, 90.0), 180.0), [-90.0, 90.0])
    }

    fn forward(&self, coord: LatLng) -> Option<CrsPoint> {
        Some(CrsPoint::new(coord.longitude, coord.latitude))
    }

    fn inverse(&self, point: CrsPoint) -> Option<LatLng> {
        Some(LatLng::new(point.y, point.x))
    }
}

#[test]
fn projection_plugins_round_trip_panic_safely_and_drop_cleanly_over_c_plugin_abi() {
    let dropped = Arc::new(AtomicBool::new(false));

    let mut builder = RegistryBuilder::new().expect("builder");
    builder.register_builtins().expect("builtins");
    builder.register_projection(Epsg3413Plugin::new()).expect("EPSG:3413");
    builder.register_projection(Epsg4326Plugin::new()).expect("EPSG:4326");
    builder.register_projection(PlanarPlugin::new(200.0, 100.0).meters_per_unit(0.3048)).expect("planar");
    builder.register_projection(TrackedIdentity { dropped: Arc::clone(&dropped) }).expect("tracked");
    builder.register_projection(PanicProjection).expect("panic");

    // Duplicate registration fails with AlreadyExists.
    let dup = builder.register_projection(Epsg3413Plugin::new()).unwrap_err();
    assert_eq!(dup.status, Status::AlreadyExists);

    // Invalid (unnamespaced) name fails with InvalidArgument and drops the plugin immediately.
    let bad = builder.register_projection(InvalidNameProjection).unwrap_err();
    assert_eq!(bad.status, Status::InvalidArgument);

    let registry = builder.build().expect("build");
    let extracted = maplibre_native_c::extract_registry(registry.raw()).expect("extract");
    {
        let engine_reg = extracted.registry();
        let style_reg = engine_reg.style();

        // EPSG:3413 converts Nuuk as expected.
        let polar = style_reg.projection(EPSG_3413_NAME).expect("EPSG:3413");
        let nuuk = StyleLatLng::new(64.18, -51.72).expect("nuuk");
        let world_pt = polar.world_from_lat_lng(&nuuk);
        let back = polar.lat_lng_from_world(&world_pt).expect("inverse");
        assert_relative_eq!(back.latitude(), nuuk.latitude(), epsilon = 1e-6);
        assert_relative_eq!(back.longitude(), nuuk.longitude(), epsilon = 1e-6);

        // EPSG:4326 wraps horizontally with top-half valid_bounds.
        let wgs84 = style_reg.projection(EPSG_4326_NAME).expect("EPSG:4326");
        assert!(wgs84.wraps());
        assert!(!wgs84.is_mercator());
        assert_relative_eq!(wgs84.valid_world_box().max.y, 0.5, epsilon = 1e-12);

        // Planar uses DistanceMetric::Planar and meters_per_unit.
        let planar = style_reg.projection(PLANAR_NAME).expect("planar");
        let expected_m = 200.0 * 0.3048;
        assert_relative_eq!(
            planar.ground_meters_per_world_unit(CrsLatLng::new(0.0, 0.0), [1.0, 0.0]),
            expected_m,
            epsilon = 1e-12
        );

        // Tracked identity converts cleanly.
        let tracked = style_reg.projection("acme:tracked-identity").expect("tracked");
        let pt = tracked.world_from_lat_lng(&StyleLatLng::new(45.0, 45.0).expect("ll"));
        assert_relative_eq!(pt.x, 0.75, epsilon = 1e-12);
        assert_relative_eq!(pt.y, 0.25, epsilon = 1e-12);

        // Panicking projection does not unwind across FFI; batch forward writes NaN.
        let panicking = style_reg.projection("acme:panic").expect("panic");
        let mut out = [[0.0; 2]];
        panicking.world_from_lat_lngs(&[CrsLatLng::new(0.0, 0.0)], &mut out);
        assert!(out[0][0].is_nan() && out[0][1].is_nan());
    }

    assert!(!dropped.load(Ordering::SeqCst));
    drop(extracted);
    drop(registry);
    assert!(dropped.load(Ordering::SeqCst), "projection plugin user_data should drop once every owner drops");
}

struct RecordingSource {
    fetches: Arc<Mutex<Vec<(String, CrsBounds)>>>,
}

impl SourcePlugin for RecordingSource {
    fn options(&self) -> SourceTypeOptions<'_> {
        SourceTypeOptions::new("acme:recording-source", SourceKindOptions::Geometry(GeometrySourceOptions::default()))
            .min_zoom(0.0)
            .max_zoom(4.0)
    }

    fn fetch_tile(&self, info: TileFetchInfo<'_>, request: TileRequest) {
        self.fetches.lock().push((info.projection_name.to_owned(), info.tile_bounds));
        let _ = request.deliver(TileResponse::Empty { times: TileTimes::default() });
    }
}

#[test]
fn source_plugin_receives_registered_projection_name_and_tile_bounds() {
    let fetches = Arc::new(Mutex::new(Vec::new()));
    let dropped = Arc::new(AtomicBool::new(false));

    let mut builder = RegistryBuilder::new().expect("builder");
    builder.register_builtins().expect("builtins");
    builder.register_projection(TrackedIdentity { dropped }).expect("tracked");
    builder.register_source(RecordingSource { fetches: Arc::clone(&fetches) }).expect("source");
    let registry = builder.build().expect("build");

    let host = common::CMapHost::new(&registry, 256, 256);
    let style = r#"{
        "version": 8,
        "center": [0, 0],
        "zoom": 0,
        "projection": {"type": "acme:tracked-identity"},
        "sources": {"rec": {"type": "acme:recording-source"}},
        "layers": [{"id": "rec", "type": "circle", "source": "rec"}]
    }"#;
    host.set_style_json(style);
    host.render_still();

    let recorded = fetches.lock().clone();
    assert!(!recorded.is_empty(), "expected at least one tile fetch");
    for (proj_name, bounds) in &recorded {
        assert_eq!(proj_name, "acme:tracked-identity");
        assert_relative_eq!(bounds.min.x, -90.0, epsilon = 1e-9);
        assert_relative_eq!(bounds.min.y, -90.0, epsilon = 1e-9);
        assert_relative_eq!(bounds.max.x, 90.0, epsilon = 1e-9);
        assert_relative_eq!(bounds.max.y, 90.0, epsilon = 1e-9);
    }

    // Switching back to Mercator reports "mercator" and Web Mercator tile bounds.
    fetches.lock().clear();
    let mercator_style = r#"{
        "version": 8,
        "center": [0, 0],
        "zoom": 0,
        "projection": {"type": "mercator"},
        "sources": {"rec": {"type": "acme:recording-source"}},
        "layers": [{"id": "rec", "type": "circle", "source": "rec"}]
    }"#;
    host.set_style_json(mercator_style);
    host.render_still();

    let merc_recorded = fetches.lock().clone();
    assert!(!merc_recorded.is_empty(), "expected Mercator tile fetch");
    let half_world = 20_037_508.342_789_244;
    for (proj_name, bounds) in &merc_recorded {
        assert_eq!(proj_name, "mercator");
        assert_relative_eq!(bounds.min.x, -half_world, epsilon = 1e-3);
        assert_relative_eq!(bounds.min.y, -half_world, epsilon = 1e-3);
        assert_relative_eq!(bounds.max.x, half_world, epsilon = 1e-3);
        assert_relative_eq!(bounds.max.y, half_world, epsilon = 1e-3);
    }
}
