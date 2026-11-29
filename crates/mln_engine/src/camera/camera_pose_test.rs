use std::f64::consts::SQRT_2;

use approx::{assert_abs_diff_eq, assert_ulps_eq};
use glam::dvec3;
use mln_style::constants::LATITUDE_MAX;

use super::*;
use crate::geo::constants::EARTH_RADIUS_M;

const ABS_DOUBLE_ERROR: f64 = 1e-7;

fn ll(lat: f64, lon: f64) -> LatLng {
    LatLng::new(lat, lon).unwrap()
}

fn rotated_frame(q: DQuat) -> (DVec3, DVec3, DVec3) {
    (q * DVec3::X, q * DVec3::NEG_Y, q * DVec3::NEG_Z)
}

// gtest: FreeCameraOptions.SetLocation
#[test]
fn set_location() {
    let mut options = FreeCameraOptions::default();

    options.set_location(&LatLngAltitude { location: ll(0.0, 0.0), altitude: EARTH_RADIUS_M * PI });
    assert!(options.position.is_some());
    assert_abs_diff_eq!(options.position.unwrap(), dvec3(0.5, 0.5, 0.5), epsilon = ABS_DOUBLE_ERROR);

    options.set_location(&LatLngAltitude { location: ll(25.0, -180.0), altitude: 1000.0 });
    assert!(options.position.is_some());
    assert_abs_diff_eq!(
        options.position.unwrap(),
        dvec3(0.0, 0.428_240_962_5, 0.000_027_532_812_465),
        epsilon = ABS_DOUBLE_ERROR
    );

    options.set_location(&LatLngAltitude {
        location: ll(LATITUDE_MAX, 0.0),
        altitude: EARTH_RADIUS_M * PI * mln_style::math::deg2rad(LATITUDE_MAX).cos(),
    });
    assert!(options.position.is_some());
    assert_abs_diff_eq!(options.position.unwrap(), dvec3(0.5, 0.0, 0.5), epsilon = ABS_DOUBLE_ERROR);

    options.set_location(&LatLngAltitude {
        location: ll(-LATITUDE_MAX, 0.0),
        altitude: EARTH_RADIUS_M * PI * mln_style::math::deg2rad(-LATITUDE_MAX).cos(),
    });
    assert!(options.position.is_some());
    assert_abs_diff_eq!(options.position.unwrap(), dvec3(0.5, 1.0, 0.5), epsilon = ABS_DOUBLE_ERROR);
}

// gtest: FreeCameraOptions.SetLocationNegativeAltitude
#[test]
fn set_location_negative_altitude() {
    let mut options = FreeCameraOptions::default();
    options.set_location(&LatLngAltitude { location: ll(0.0, 0.0), altitude: -100.0 });
    assert!(options.position.is_some());
    assert_ulps_eq!(options.position.unwrap().z, -100.0 / M2PI / EARTH_RADIUS_M);
}

// gtest: FreeCameraOptions.SetLocationUnwrappedLocation
#[test]
fn set_location_unwrapped_location() {
    let mut options = FreeCameraOptions::default();

    options.set_location(&LatLngAltitude { location: ll(0.0, -540.0), altitude: 0.0 });
    assert!(options.position.is_some());
    assert_abs_diff_eq!(options.position.unwrap(), dvec3(-1.0, 0.5, 0.0), epsilon = ABS_DOUBLE_ERROR);
}

// gtest: FreeCameraOptions.GetLocation
#[test]
fn location() {
    let mut options = FreeCameraOptions { position: Some(dvec3(0.5, 0.5, 0.5)), ..FreeCameraOptions::default() };
    assert!(options.location().is_some());
    let lat_lng_altitude = options.location().unwrap();
    assert_ulps_eq!(lat_lng_altitude.location.latitude(), 0.0);
    assert_ulps_eq!(lat_lng_altitude.location.longitude(), 0.0);
    assert_ulps_eq!(lat_lng_altitude.altitude, 20_037_508.342_789_244);

    options.position = Some(dvec3(0.0, 0.428_240_962_5, 0.000_027_532_812_465));
    assert!(options.location().is_some());
    let lat_lng_altitude = options.location().unwrap();
    assert_abs_diff_eq!(lat_lng_altitude.location.latitude(), 25.0, epsilon = 1e-7);
    assert_abs_diff_eq!(lat_lng_altitude.location.longitude(), -180.0, epsilon = 1e-7);
    assert_abs_diff_eq!(lat_lng_altitude.altitude, 1000.0, epsilon = 1e-7);

    options.position = Some(dvec3(0.5, 0.0, 0.5));
    assert!(options.location().is_some());
    let lat_lng_altitude = options.location().unwrap();
    assert_abs_diff_eq!(lat_lng_altitude.location.latitude(), LATITUDE_MAX, epsilon = 1e-7);
    assert_abs_diff_eq!(lat_lng_altitude.location.longitude(), 0.0, epsilon = 1e-7);
    assert_abs_diff_eq!(lat_lng_altitude.altitude, 1_728_570.489_074, epsilon = 1e-6);
}

// gtest: FreeCameraOptions.GetLocationInvalidPosition
#[test]
fn get_location_invalid_position() {
    let mut options = FreeCameraOptions::default();
    // Mercator position not set. Should return nothing
    assert!(options.location().is_none());

    // Invalid latitude
    options.position = Some(dvec3(0.0, -0.1, 0.0));
    assert!(options.location().is_none());
    options.position = Some(dvec3(0.0, 2.0, 0.0));
    assert!(options.location().is_none());
}

// gtest: FreeCameraOptions.GetLocationNegativeAltitude
#[test]
fn get_location_negative_altitude() {
    let options = FreeCameraOptions { position: Some(dvec3(0.5, 0.5, -0.25)), ..FreeCameraOptions::default() };
    let lat_lng_altitude = options.location();
    assert!(lat_lng_altitude.is_some());

    assert_ulps_eq!(lat_lng_altitude.unwrap().altitude, -0.5 * EARTH_RADIUS_M * PI);
}

// gtest: FreeCameraOptions.GetLocationUnwrappedPosition
#[test]
fn get_location_unwrapped_position() {
    let options = FreeCameraOptions { position: Some(dvec3(1.25, 0.5, 0.0)), ..FreeCameraOptions::default() };
    let lat_lng_altitude = options.location();
    assert!(lat_lng_altitude.is_some());
    let lat_lng_altitude = lat_lng_altitude.unwrap();
    assert_ulps_eq!(lat_lng_altitude.location.longitude(), 270.0);
    assert_ulps_eq!(lat_lng_altitude.location.latitude(), 0.0);
    assert_ulps_eq!(lat_lng_altitude.altitude, 0.0);
}

// gtest: FreeCameraOptions.LookAtPoint
#[test]
fn look_at_point() {
    let mut options = FreeCameraOptions::default();
    let cos_pi4 = 1.0 / SQRT_2;

    // Pitch: 45, bearing: 0
    options.position = Some(dvec3(0.5, 0.5, 0.5));
    options.look_at_point(&ll(LATITUDE_MAX, 0.0), None);
    assert!(options.orientation.is_some());
    let (right, up, forward) = rotated_frame(options.orientation.unwrap());

    assert_abs_diff_eq!(right, dvec3(1.0, 0.0, 0.0), epsilon = ABS_DOUBLE_ERROR);
    assert_abs_diff_eq!(up, dvec3(0.0, -cos_pi4, cos_pi4), epsilon = ABS_DOUBLE_ERROR);
    assert_abs_diff_eq!(forward, dvec3(0.0, -cos_pi4, -cos_pi4), epsilon = ABS_DOUBLE_ERROR);

    // Look directly to east
    options.position = Some(dvec3(0.5, 0.5, 0.0));
    options.look_at_point(&ll(0.0, 30.0), None);
    assert!(options.orientation.is_some());
    let (right, up, forward) = rotated_frame(options.orientation.unwrap());

    assert_abs_diff_eq!(right, dvec3(0.0, 1.0, 0.0), epsilon = ABS_DOUBLE_ERROR);
    assert_abs_diff_eq!(up, dvec3(0.0, 0.0, 1.0), epsilon = ABS_DOUBLE_ERROR);
    assert_abs_diff_eq!(forward, dvec3(1.0, 0.0, 0.0), epsilon = ABS_DOUBLE_ERROR);

    // Pitch: 0, bearing: 0
    options.set_location(&LatLngAltitude { location: ll(60.1699, 24.9384), altitude: 100.0 });
    options.look_at_point(&ll(60.1699, 24.9384), Some(dvec3(0.0, -1.0, 0.0)));
    assert!(options.orientation.is_some());
    let (right, up, forward) = rotated_frame(options.orientation.unwrap());

    assert_abs_diff_eq!(right, dvec3(1.0, 0.0, 0.0), epsilon = ABS_DOUBLE_ERROR);
    assert_abs_diff_eq!(up, dvec3(0.0, -1.0, 0.0), epsilon = ABS_DOUBLE_ERROR);
    assert_abs_diff_eq!(forward, dvec3(0.0, 0.0, -1.0), epsilon = ABS_DOUBLE_ERROR);

    // Pitch: 0, bearing: 45
    options.set_location(&LatLngAltitude { location: ll(60.1699, 24.9384), altitude: 100.0 });
    options.look_at_point(&ll(60.1699, 24.9384), Some(dvec3(-1.0, -1.0, 0.0)));
    assert!(options.orientation.is_some());
    let (right, up, forward) = rotated_frame(options.orientation.unwrap());

    assert_abs_diff_eq!(right, dvec3(cos_pi4, -cos_pi4, 0.0), epsilon = ABS_DOUBLE_ERROR);
    assert_abs_diff_eq!(up, dvec3(-cos_pi4, -cos_pi4, 0.0), epsilon = ABS_DOUBLE_ERROR);
    assert_abs_diff_eq!(forward, dvec3(0.0, 0.0, -1.0), epsilon = ABS_DOUBLE_ERROR);

    // Looking south, up vector almost same as forward vector
    options.set_location(&LatLngAltitude { location: ll(37.7749, 122.4194), altitude: 0.0 });
    options.look_at_point(&ll(37.5, 122.4194), Some(dvec3(0.0, 1.0, 0.00001)));
    assert!(options.orientation.is_some());
    let (right, up, forward) = rotated_frame(options.orientation.unwrap());

    assert_abs_diff_eq!(right, dvec3(-1.0, 0.0, 0.0), epsilon = ABS_DOUBLE_ERROR);
    assert_abs_diff_eq!(up, dvec3(0.0, 0.0, 1.0), epsilon = ABS_DOUBLE_ERROR);
    assert_abs_diff_eq!(forward, dvec3(0.0, 1.0, 0.0), epsilon = ABS_DOUBLE_ERROR);

    // Orientation with roll-component
    options.set_location(&LatLngAltitude { location: ll(-33.8688, 151.2093), altitude: 0.0 });
    options.look_at_point(&ll(-33.8688, 160.0), Some(dvec3(0.0, -1.0, 0.1)));
    assert!(options.orientation.is_some());
    let (right, up, forward) = rotated_frame(options.orientation.unwrap());

    assert_abs_diff_eq!(
        right,
        dvec3(0.0, 0.971_456_864_419_582_9, 0.237_216_273_834_811_7),
        epsilon = ABS_DOUBLE_ERROR
    );
    assert_abs_diff_eq!(up, dvec3(0.0, -0.237_216_273_834_811_67, 0.971_456_864_419_583), epsilon = ABS_DOUBLE_ERROR);
    assert_abs_diff_eq!(forward, dvec3(1.0, 0.0, 0.0), epsilon = ABS_DOUBLE_ERROR);

    // Up vector pointing downwards
    options.position = Some(dvec3(0.5, 0.5, 0.5));
    options.look_at_point(&ll(LATITUDE_MAX, 0.0), Some(dvec3(0.0, 0.0, -0.5)));
    assert!(options.orientation.is_some());
    let (right, up, forward) = rotated_frame(options.orientation.unwrap());

    assert_abs_diff_eq!(right, dvec3(1.0, 0.0, 0.0), epsilon = ABS_DOUBLE_ERROR);
    assert_abs_diff_eq!(up, dvec3(0.0, -cos_pi4, cos_pi4), epsilon = ABS_DOUBLE_ERROR);
    assert_abs_diff_eq!(forward, dvec3(0.0, -cos_pi4, -cos_pi4), epsilon = ABS_DOUBLE_ERROR);
}

// gtest: FreeCameraOptions.LookAtPointInvalidInput
#[test]
fn look_at_point_invalid_input() {
    // Position not set
    let mut options =
        FreeCameraOptions { orientation: Some(DQuat::from_xyzw(0.0, 0.0, 0.0, 0.0)), ..FreeCameraOptions::default() };
    options.look_at_point(&ll(0.0, 0.0), None);
    assert!(options.orientation.is_none());

    // Target same as position
    options.orientation = Some(DQuat::from_xyzw(0.0, 0.0, 0.0, 0.0));
    options.position = Some(dvec3(0.5, 0.5, 0.0));
    options.look_at_point(&ll(0.0, 0.0), None);
    assert!(options.orientation.is_none());

    // Camera looking directly down without an explicit up vector
    options.orientation = Some(DQuat::from_xyzw(0.0, 0.0, 0.0, 0.0));
    options.position = Some(dvec3(0.5, 0.5, 0.5));
    options.look_at_point(&ll(0.0, 0.0), None);
    assert!(options.orientation.is_none());

    // Zero up vector
    options.orientation = Some(DQuat::from_xyzw(0.0, 0.0, 0.0, 0.0));
    options.look_at_point(&ll(0.0, 0.0), Some(dvec3(0.0, 0.0, 0.0)));
    assert!(options.orientation.is_none());

    // Up vector same as direction
    options.orientation = Some(DQuat::from_xyzw(0.0, 0.0, 0.0, 0.0));
    options.look_at_point(&ll(0.0, 0.0), Some(dvec3(0.0, 0.0, -1.0)));
    assert!(options.orientation.is_none());
}

// gtest: FreeCameraOptions.SetRollPitchBearing
#[test]
fn set_roll_pitch_bearing() {
    let mut options = FreeCameraOptions::default();

    options.set_roll_pitch_bearing(0.0, 0.0, 0.0);
    assert!(options.orientation.is_some());
    let (right, up, forward) = rotated_frame(options.orientation.unwrap());
    assert_abs_diff_eq!(right, dvec3(1.0, 0.0, 0.0), epsilon = ABS_DOUBLE_ERROR);
    assert_abs_diff_eq!(up, dvec3(0.0, -1.0, 0.0), epsilon = ABS_DOUBLE_ERROR);
    assert_abs_diff_eq!(forward, dvec3(0.0, 0.0, -1.0), epsilon = ABS_DOUBLE_ERROR);

    options.set_roll_pitch_bearing(0.0, 0.0, 180.0);
    assert!(options.orientation.is_some());
    let (right, up, forward) = rotated_frame(options.orientation.unwrap());
    assert_abs_diff_eq!(right, dvec3(-1.0, 0.0, 0.0), epsilon = ABS_DOUBLE_ERROR);
    assert_abs_diff_eq!(up, dvec3(0.0, 1.0, 0.0), epsilon = ABS_DOUBLE_ERROR);
    assert_abs_diff_eq!(forward, dvec3(0.0, 0.0, -1.0), epsilon = ABS_DOUBLE_ERROR);

    let cos60 = mln_style::math::deg2rad(60.0).cos();
    let sin60 = mln_style::math::deg2rad(60.0).sin();

    options.set_roll_pitch_bearing(0.0, 60.0, 0.0);
    assert!(options.orientation.is_some());
    let (right, up, forward) = rotated_frame(options.orientation.unwrap());
    assert_abs_diff_eq!(right, dvec3(1.0, 0.0, 0.0), epsilon = ABS_DOUBLE_ERROR);
    assert_abs_diff_eq!(up, dvec3(0.0, -cos60, sin60), epsilon = ABS_DOUBLE_ERROR);
    assert_abs_diff_eq!(forward, dvec3(0.0, -sin60, -cos60), epsilon = ABS_DOUBLE_ERROR);

    options.set_roll_pitch_bearing(0.0, 60.0, -450.0);
    assert!(options.orientation.is_some());
    let (right, up, forward) = rotated_frame(options.orientation.unwrap());
    assert_abs_diff_eq!(right, dvec3(0.0, 1.0, 0.0), epsilon = ABS_DOUBLE_ERROR);
    assert_abs_diff_eq!(up, dvec3(cos60, 0.0, sin60), epsilon = ABS_DOUBLE_ERROR);
    assert_abs_diff_eq!(forward, dvec3(sin60, 0.0, -cos60), epsilon = ABS_DOUBLE_ERROR);
}

#[test]
fn orientation_angles_round_trip() {
    let pose = CameraPose::from_angles(DVec3::ZERO, 0.0, 0.34, 0.22);
    let (roll, pitch, bearing) = pose.orientation_angles();
    assert_abs_diff_eq!(bearing, 0.22, epsilon = 1.0e-9);
    assert_abs_diff_eq!(pitch, 0.34, epsilon = 1.0e-9);
    assert_abs_diff_eq!(roll, 0.0, epsilon = 1.0e-9);
}

#[test]
fn orientation_angles_round_trip_with_roll() {
    let pose = CameraPose::from_angles(DVec3::ZERO, 0.45, 0.34, 0.22);
    let (roll, pitch, bearing) = pose.orientation_angles();
    assert_abs_diff_eq!(bearing, 0.22, epsilon = 1.0e-9);
    assert_abs_diff_eq!(pitch, 0.34, epsilon = 1.0e-9);
    assert_abs_diff_eq!(roll, 0.45, epsilon = 1.0e-9);
}

#[test]
fn looking_straight_down_turns_roll_into_bearing() {
    let pose = CameraPose::from_angles(DVec3::ZERO, 0.45, 0.0, 0.22);
    let (roll, pitch, bearing) = pose.orientation_angles();
    assert_abs_diff_eq!(bearing, 0.22 - 0.45, epsilon = 1.0e-9);
    assert_abs_diff_eq!(pitch, 0.0, epsilon = 1.0e-9);
    assert_abs_diff_eq!(roll, 0.0, epsilon = 1.0e-9);
}
