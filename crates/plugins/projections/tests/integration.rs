//! Integration tests registering all `mln_projections` plugins against
//! `mln_engine::RegistryBuilder` and exercising world mapping, wrapping,
//! rectangular `valid_bounds`, `meters_per_unit`, and `DistanceMetric::Planar`.

use approx::assert_relative_eq;
use mln_engine::RegistryBuilder;
use mln_plugin::{CrsPoint, MEAN_EARTH_RADIUS_M, ProjectionPlugin};
use mln_projections::{EPSG_3413_NAME, EPSG_4326_NAME, Epsg3413Plugin, Epsg4326Plugin, PLANAR_NAME, PlanarPlugin};
use mln_style::crs::CrsLatLng;
use mln_style::geo::LatLng;

#[test]
fn all_plugins_register_and_validate() {
    let mut builder = RegistryBuilder::new();
    builder.add_projection_plugin(Epsg3413Plugin::new()).expect("EPSG:3413");
    builder.add_projection_plugin(Epsg4326Plugin::new()).expect("EPSG:4326");
    builder.add_projection_plugin(PlanarPlugin::new(200.0, 100.0)).expect("planar");
    let registry = builder.build();

    assert!(registry.style().projection(EPSG_3413_NAME).is_some());
    assert!(registry.style().projection(EPSG_4326_NAME).is_some());
    assert!(registry.style().projection(PLANAR_NAME).is_some());
}

#[test]
fn epsg4326_wraps_horizontally_and_uses_top_half_valid_bounds() {
    let mut builder = RegistryBuilder::new();
    builder.add_projection_plugin(Epsg4326Plugin::new()).expect("EPSG:4326");
    let registry = builder.build();
    let world = registry.style().projection(EPSG_4326_NAME).expect("registered");

    assert!(world.wraps());
    assert!(!world.is_mercator());

    // Valid world box covers full width [0, 1] and top half [0, 0.5].
    let valid = world.valid_world_box();
    assert_relative_eq!(valid.min.x, 0.0, epsilon = 1e-12);
    assert_relative_eq!(valid.max.x, 1.0, epsilon = 1e-12);
    assert_relative_eq!(valid.min.y, 0.0, epsilon = 1e-12);
    assert_relative_eq!(valid.max.y, 0.5, epsilon = 1e-12);

    // Wrapped longitude shifts by +1.0 in world X.
    let origin = LatLng::new(0.0, 0.0).expect("ll");
    let a = world.world_from_lat_lng(&origin);
    let b = world.world_from_lat_lng(&LatLng::new(0.0, 360.0).expect("ll"));
    assert_relative_eq!(a.x, 0.5, epsilon = 1e-12);
    assert_relative_eq!(a.y, 0.25, epsilon = 1e-12);
    assert_relative_eq!(b.x, 1.5, epsilon = 1e-12);
    assert_relative_eq!(b.y, 0.25, epsilon = 1e-12);

    // Height scale matches equatorial circumference.
    let expected_circ = std::f64::consts::TAU * MEAN_EARTH_RADIUS_M;
    assert_relative_eq!(world.height_meters_per_world_unit(&origin), expected_circ, max_relative = 1e-9);
}

#[test]
fn planar_plugin_uses_euclidean_distance_and_meters_per_unit() {
    // 200 ft x 100 ft floor plan.
    let feet_to_meters = 0.3048;
    let planar = PlanarPlugin::new(200.0, 100.0).name("acme:floor-plan").meters_per_unit(feet_to_meters);
    let corner_ll = planar.inverse(CrsPoint::new(200.0, 100.0)).expect("corner");
    let round_trip = planar.forward(corner_ll).expect("round-trip");
    assert_relative_eq!(round_trip.x, 200.0, epsilon = 1e-9);
    assert_relative_eq!(round_trip.y, 100.0, epsilon = 1e-9);

    let mut builder = RegistryBuilder::new();
    builder.add_projection_plugin(planar).expect("register planar");
    let registry = builder.build();
    let world = registry.style().projection("acme:floor-plan").expect("registered");

    assert!(!world.wraps());
    assert!(!world.is_mercator());

    // Valid box covers [0, 1] x [0, 0.5] (200x100 inside 200x200 zoom-0 tile).
    let valid = world.valid_world_box();
    assert_relative_eq!(valid.min.x, 0.0, epsilon = 1e-12);
    assert_relative_eq!(valid.max.x, 1.0, epsilon = 1e-12);
    assert_relative_eq!(valid.min.y, 0.0, epsilon = 1e-12);
    assert_relative_eq!(valid.max.y, 0.5, epsilon = 1e-12);

    // Ground and height meters per world unit both equal 200 * 0.3048 m everywhere.
    let expected_meters = 200.0 * feet_to_meters;
    let origin = LatLng::new(0.0, 0.0).expect("ll");
    assert_relative_eq!(world.height_meters_per_world_unit(&origin), expected_meters, epsilon = 1e-12);
    assert_relative_eq!(
        world.ground_meters_per_world_unit(CrsLatLng::new(0.0, 0.0), [1.0, 0.0]),
        expected_meters,
        epsilon = 1e-12
    );
    assert_relative_eq!(
        world.ground_meters_per_world_unit(CrsLatLng::new(20.0, 40.0), [0.0, 1.0]),
        expected_meters,
        epsilon = 1e-12
    );
}
