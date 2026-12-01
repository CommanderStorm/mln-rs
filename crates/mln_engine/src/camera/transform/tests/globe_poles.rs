//! The globe's pole: how far toward it the center goes at a zoom, and the
//! jumps, eases, flights and zooms that reach it.

use approx::assert_abs_diff_eq;
use mln_style::constants::LATITUDE_MAX;

use super::*;

// The center reaches the pole while the area past the Mercator range fits
// in the view, and comes back to the edge of the range as a zoom in grows
// that area past it.
#[test]
fn center_reaches_the_pole_at_low_zoom() {
    let mut transform = square_globe(ll(60.2, 0.0), 8.0);
    transform.jump_to(&CameraOptions { center: Some(ll(90.0, 0.0)), zoom: Some(0.0), ..Default::default() });
    assert_eq!(90.0, transform.view().center(WrapMode::Wrapped).latitude());
    assert_abs_diff_eq!(0.0, transform.view().zoom(), epsilon = 1e-9);

    transform = square_globe(ll(0.0, 0.0), 0.0);
    transform.jump_to(&CameraOptions { center: Some(ll(90.0, 0.0)), zoom: Some(2.0), ..Default::default() });
    assert_abs_diff_eq!(88.577_509_403_650_21, transform.view().center(WrapMode::Wrapped).latitude(), epsilon = 1e-6);

    for (zoom, latitude) in [
        (1.0, 90.0),
        (1.5, 90.0),
        (2.0, 88.577_509_403_650_21),
        (2.5, 87.061_492_910_903_57),
        (3.0, 85.989_507_368_491_77),
        (4.0, LATITUDE_MAX),
    ] {
        transform = square_globe(ll(90.0, 0.0), 0.5);
        transform.jump_to(&CameraOptions { zoom: Some(zoom), ..Default::default() });
        assert_abs_diff_eq!(latitude, transform.view().center(WrapMode::Wrapped).latitude(), epsilon = 1e-6);
        assert_abs_diff_eq!(zoom, transform.view().zoom(), epsilon = 1e-9);
    }
}

// A zoom anchored on the middle of the view, with the center on the pole,
// zooms around the pole, a location with no longitude of its own. The center
// keeps its meridian, however far from the prime meridian, and comes down it
// once the zoom in brings the pole's area past the view. A zoom around the
// pole from below it keeps the center, and the pole moves off the anchor.
#[test]
fn zoom_around_the_pole_keeps_the_centers_meridian() {
    let latitudes = [
        90.0,
        90.0,
        90.0,
        90.0,
        90.0,
        90.0,
        89.773_913_827_954_5,
        89.347_172_694_364_29,
        88.949_009_137_878_8,
        88.577_509_403_650_21,
        88.230_887_895_267_78,
        87.907_478_592_370_72,
        87.605_727_042_997_84,
        87.324_182_892_185_6,
        87.061_492_910_903_57,
        86.816_394_491_821_24,
        86.587_709_580_643_92,
        86.374_339_013_848_81,
        86.175_257_235_606_07,
    ];
    for longitude in [30.0, 120.0] {
        let mut transform = square_globe(ll(90.0, longitude), 1.0);
        let mut zoom = 1.0;
        for latitude in latitudes {
            zoom += 0.1;
            transform.jump_to(&CameraOptions {
                zoom: Some(zoom),
                anchor: Some(sc(256.0, 256.0)),
                ..Default::default()
            });
            assert_abs_diff_eq!(longitude, transform.view().center(WrapMode::Wrapped).longitude(), epsilon = 1e-9);
            assert_abs_diff_eq!(latitude, transform.view().center(WrapMode::Wrapped).latitude(), epsilon = 1e-6);
        }
    }

    let mut transform = square_globe(ll(88.0, 30.0), 1.5);
    let pole = transform.lat_lng_to_screen_coordinate(&ll(90.0, 0.0));
    transform.jump_to(&CameraOptions { zoom: Some(1.7), anchor: Some(pole), ..Default::default() });
    assert_abs_diff_eq!(88.0, transform.view().center(WrapMode::Wrapped).latitude(), epsilon = 1e-9);
    assert_abs_diff_eq!(30.0, transform.view().center(WrapMode::Wrapped).longitude(), epsilon = 1e-9);
    assert_abs_diff_eq!(
        149.153_336_599_914_16,
        transform.lat_lng_to_screen_coordinate(&ll(90.0, 0.0)).y,
        epsilon = 1e-4
    );
}

// Without a zoom, a jump bounds a center past the Mercator range by the zoom
// it lands on, and an ease or a flight by the zoom they start from.
#[test]
fn jump_bounds_the_pole_by_the_zoom_it_lands_on() {
    let landing_zoom = -0.512_965_868_530_333_8;
    let mut jump = square_globe(ll(10.0, 0.0), 3.0);
    jump.jump_to(&CameraOptions { center: Some(ll(89.0, 30.0)), ..Default::default() });
    assert_abs_diff_eq!(89.0, jump.view().center(WrapMode::Wrapped).latitude(), epsilon = 1e-9);
    assert_abs_diff_eq!(30.0, jump.view().center(WrapMode::Wrapped).longitude(), epsilon = 1e-9);
    assert_abs_diff_eq!(landing_zoom, jump.view().zoom(), epsilon = 1e-6);

    let mut ease = square_globe(ll(10.0, 0.0), 3.0);
    let start = start_clock(&mut ease);
    ease.ease_to(&CameraOptions { center: Some(ll(89.0, 30.0)), ..Default::default() }, &linear_second());
    run_to(&mut ease, start, 0.5);
    assert_abs_diff_eq!(47.994_753_684_245_89, ease.view().center(WrapMode::Wrapped).latitude(), epsilon = 1e-6);
    assert_abs_diff_eq!(7.785_022_180_215_378, ease.view().center(WrapMode::Wrapped).longitude(), epsilon = 1e-6);
    assert_abs_diff_eq!(2.442_592_415_258_865, ease.view().zoom(), epsilon = 1e-6);
    run_to(&mut ease, start, 1.0);
    assert_abs_diff_eq!(85.989_507_368_491_77, ease.view().center(WrapMode::Wrapped).latitude(), epsilon = 1e-6);
    assert_abs_diff_eq!(30.0, ease.view().center(WrapMode::Wrapped).longitude(), epsilon = 1e-9);
    assert_abs_diff_eq!(landing_zoom, ease.view().zoom(), epsilon = 1e-6);

    let mut fly = square_globe(ll(10.0, 0.0), 3.0);
    let start = start_clock(&mut fly);
    fly.fly_to(&CameraOptions { center: Some(ll(89.0, 30.0)), ..Default::default() }, &linear_second(), false);
    run_to(&mut fly, start, 1.0);
    assert_abs_diff_eq!(85.989_507_368_491_32, fly.view().center(WrapMode::Wrapped).latitude(), epsilon = 1e-6);
    assert_abs_diff_eq!(landing_zoom, fly.view().zoom(), epsilon = 1e-6);
}

// Eases onto, off, and at the pole, halfway and at the end: a zoom in at the
// pole eases the center back to the edge of the Mercator range.
#[test]
fn eases_onto_and_off_the_pole() {
    struct Frame {
        latitude: f64,
        longitude: f64,
        zoom: f64,
    }
    struct Ease {
        name: &'static str,
        start: LatLng,
        start_zoom: f64,
        camera: CameraOptions,
        halves: [Frame; 2],
    }
    for ease in [
        Ease {
            name: "onto the pole",
            start: ll(60.0, 20.0),
            start_zoom: 2.0,
            camera: CameraOptions { center: Some(ll(90.0, 20.0)), zoom: Some(0.0), ..Default::default() },
            halves: [
                Frame { latitude: 78.056_126_393_663_16, longitude: 20.0, zoom: 0.994_903_828_064_923_2 },
                Frame { latitude: 90.0, longitude: 20.0, zoom: 0.0 },
            ],
        },
        Ease {
            name: "onto the pole without a zoom",
            start: ll(60.0, 20.0),
            start_zoom: 1.0,
            camera: CameraOptions { center: Some(ll(89.5, 50.0)), ..Default::default() },
            halves: [
                Frame { latitude: 74.75, longitude: 29.139_640_453_666_175, zoom: 0.073_305_922_392_733_92 },
                Frame { latitude: 89.5, longitude: 50.0, zoom: -1.535_051_843_768_116_9 },
            ],
        },
        Ease {
            name: "off the pole",
            start: ll(90.0, 0.0),
            start_zoom: 0.0,
            camera: CameraOptions { center: Some(ll(30.0, 40.0)), zoom: Some(1.0), ..Default::default() },
            halves: [
                Frame {
                    latitude: 68.786_796_564_403_57,
                    longitude: 24.852_188_049_491_588,
                    zoom: 0.904_706_743_992_299_1,
                },
                Frame { latitude: 30.0, longitude: 40.0, zoom: 1.0 },
            ],
        },
        Ease {
            name: "zooming in at the pole",
            start: ll(90.0, 0.0),
            start_zoom: 0.5,
            camera: CameraOptions { zoom: Some(4.0), ..Default::default() },
            halves: [
                Frame { latitude: 86.500_619_756_682_55, longitude: 0.0, zoom: 2.25 },
                Frame { latitude: LATITUDE_MAX, longitude: 0.0, zoom: 4.0 },
            ],
        },
    ] {
        let mut transform = square_globe(ease.start, ease.start_zoom);
        let start = start_clock(&mut transform);
        transform.ease_to(&ease.camera, &linear_second());
        for half in 1..=2 {
            run_to(&mut transform, start, f64::from(half) / 2.0);
            let expected = &ease.halves[(half - 1) as usize];
            let latitude = center(&transform).latitude();
            assert!((expected.latitude - latitude).abs() < 1e-6, "{} at {half}/2: latitude {latitude}", ease.name);
            assert_abs_diff_eq!(
                expected.longitude,
                transform.view().center(WrapMode::Wrapped).longitude(),
                epsilon = 1e-6
            );
            assert_abs_diff_eq!(expected.zoom, transform.view().zoom(), epsilon = 1e-6);
        }
    }
}

// Flights land on the pole from zoom 8, and on a latitude next to it from
// zoom 2.
#[test]
fn flies_onto_the_pole() {
    let mut transform = square_globe(ll(60.2, 0.0), 8.0);
    let start = start_clock(&mut transform);
    transform.fly_to(
        &CameraOptions { center: Some(ll(90.0, 0.0)), zoom: Some(0.0), ..Default::default() },
        &linear_second(),
        false,
    );
    run_to(&mut transform, start, 1.0);
    assert_eq!(90.0, transform.view().center(WrapMode::Wrapped).latitude());
    assert_abs_diff_eq!(0.0, transform.view().zoom(), epsilon = 1e-9);

    transform = square_globe(ll(60.0, 20.0), 2.0);
    let start = start_clock(&mut transform);
    transform.fly_to(
        &CameraOptions { center: Some(ll(89.9, 20.0)), zoom: Some(0.0), ..Default::default() },
        &linear_second(),
        false,
    );
    for (k, latitude, zoom) in [(0.5, 77.690_906_278_984_27, 0.685_984_191_097_479_1), (1.0, 89.9, 0.0)] {
        run_to(&mut transform, start, k);
        assert_abs_diff_eq!(latitude, transform.view().center(WrapMode::Wrapped).latitude(), epsilon = 1e-6);
        assert_abs_diff_eq!(20.0, transform.view().center(WrapMode::Wrapped).longitude(), epsilon = 1e-9);
        assert_abs_diff_eq!(zoom, transform.view().zoom(), epsilon = 1e-6);
    }
}

// A zoom around a point near the pole on an 800 by 600 globe: the center goes
// past the Mercator range as far as the new zoom lets it.
#[test]
fn a_zoom_around_a_point_near_the_pole_passes_the_mercator_range() {
    struct Zoom {
        center: LatLng,
        zoom: f64,
        zoom_delta: f64,
        anchor: ScreenCoordinate,
        expected: LatLng,
    }
    for zoom in [
        Zoom {
            center: ll(89.0, 0.0),
            zoom: 1.0,
            zoom_delta: 1.0,
            anchor: sc(450.0, 200.0),
            expected: ll(88.224_798_015_387_9, 39.898_924_941_760_924),
        },
        Zoom {
            center: ll(90.0, 0.0),
            zoom: 0.5,
            zoom_delta: 2.0,
            anchor: sc(400.0, 300.0),
            expected: ll(87.690_553_275_798_45, 0.0),
        },
    ] {
        let mut transform = globe(zoom.center, zoom.zoom, 0.0, 0.0);
        transform.jump_to(&CameraOptions {
            zoom: Some(zoom.zoom + zoom.zoom_delta),
            anchor: Some(zoom.anchor),
            ..Default::default()
        });
        assert_abs_diff_eq!(
            zoom.expected.latitude(),
            transform.view().center(WrapMode::Wrapped).latitude(),
            epsilon = 1e-6
        );
        assert_abs_diff_eq!(
            zoom.expected.longitude(),
            transform.view().center(WrapMode::Wrapped).longitude(),
            epsilon = 1e-6
        );
        assert_abs_diff_eq!(zoom.zoom + zoom.zoom_delta, transform.view().zoom(), epsilon = 1e-9);
    }
}
