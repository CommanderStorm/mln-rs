//! Where a geographic position is in a view: its anchors, one in each world
//! copy that what draws around it can reach the view from, and where a
//! point around one shows on the screen.

use mln_plugin::{LatLng, ScreenPoint, TileId, View};

const EXTENT: f64 = 8192.0;
const TILE_SIZE: f64 = 512.0;

/// Where a geographic position is in a view, in one world copy: in the tile
/// at the view's integer zoom that holds it there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Anchor {
    /// The tile, in the world copy.
    pub(crate) tile: TileId,
    /// The position, in the tile's units from its top left corner.
    pub(crate) point: [f64; 2],
    /// The height of the ground under the position, in meters.
    pub(crate) height: f64,
    /// The tile units that a logical pixel spans at the position.
    pub(crate) pixels_to_tile_units: f64,
    /// The tile units that a meter on the ground spans at the position.
    pub(crate) tile_units_per_meter: f64,
    /// How far the position is from the camera, in pixels.
    pub(crate) distance: f64,
}

/// The anchors of `at` in `view`, standing on the ground whose height, in
/// meters, `height` gives at a point of a tile.
pub(crate) fn anchors(view: View<'_>, at: LatLng, height: impl Fn(TileId, [f64; 2]) -> f64) -> Vec<Anchor> {
    let info = view.info();
    let zoom = u32::from(info.integer_zoom);
    let tiles = f64::from(1u32 << zoom);
    let pixels_to_tile_units = EXTENT / (TILE_SIZE * 2f64.powf(info.zoom - f64::from(zoom)));

    let mut copies: Vec<(i32, (f64, f64))> = Vec::new();
    if info.is_globe {
        if let Ok(near) = view.lat_lng_near_center(at)
            && let Ok((wx, wy)) = view.world_from_lat_lng(near)
        {
            copies.push((wx.floor() as i32, (wx - wx.floor(), wy)));
        }
    } else if info.world_wraps {
        if let Ok(p) = view.world_from_lat_lng(at.wrapped())
            && let Ok(wraps) = view.world_copies()
            && let (Some(&first), Some(&last)) = (wraps.iter().min(), wraps.iter().max())
        {
            copies.extend((i32::from(first) - 1..=i32::from(last) + 1).map(|wrap| (wrap, p)));
        }
    } else if let Ok((wx, wy)) = view.world_from_lat_lng(at)
        && wx.is_finite()
        && wy.is_finite()
    {
        copies.push((0, (wx, wy)));
    }

    let tile_units_per_meter = tiles * EXTENT / view.ground_meters_per_world_unit_at(at);
    let last = tiles as u32 - 1;
    copies
        .into_iter()
        .filter_map(|(wrap, (px, py))| {
            let (x, y) = (px * tiles, py * tiles);
            let cx = (x as u32).min(last);
            let cy = (y.max(0.0) as u32).min(last);
            let tile = TileId::unwrapped(wrap, zoom, cx, cy);
            let point = [(x - f64::from(cx)) * EXTENT, (y - f64::from(cy)) * EXTENT];
            let h = height(tile, point);
            let drawn = view.project_tile_point(tile, point[0], point[1], h).ok()?;
            let distance = drawn.signed_distance_from_camera;
            (distance > 0.0 && !drawn.occluded).then(|| Anchor {
                tile,
                point,
                height: h,
                pixels_to_tile_units: pixels_to_tile_units * view.map_aligned_scale_at(tile, point[0], point[1]),
                tile_units_per_meter,
                distance,
            })
        })
        .collect()
}

/// `point`, in the units of `tile`, `height` meters up, where it draws on
/// `view`'s screen, in logical pixels from its top left; `None` where the
/// globe hides it or it is behind the camera.
pub(crate) fn to_screen(view: View<'_>, tile: TileId, point: [f64; 2], height: f64) -> Option<ScreenPoint> {
    let at = view.project_tile_point(tile, point[0], point[1], height).ok()?;
    if at.occluded || at.signed_distance_from_camera <= 0.0 {
        return None;
    }
    let info = view.info();
    Some(ScreenPoint {
        x: (at.clip_x + 1.0) * f64::from(info.width) * 0.5,
        y: (1.0 - at.clip_y) * f64::from(info.height) * 0.5,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use approx::{assert_abs_diff_eq, assert_relative_eq};
    use mln_engine::camera::constants::MAX_ZOOM;
    use mln_engine::camera::{CameraLimits, TransformState, View as EngineView};
    use mln_engine::geo::ScreenCoordinate;
    use mln_engine::geo::constants::{EARTH_RADIUS_M, M2PI};
    use mln_engine::plugin::with_view;
    use mln_style::crs::{Crs, WorldMapping};
    use mln_style::geo::LatLng as StyleLatLng;
    use mln_style::size::Size;
    use mln_style::types::{ProjectionDefinition, ProjectionType};

    use super::*;

    fn camera(latitude: f64, longitude: f64, zoom: f64, globe: bool) -> TransformState {
        let mut state = TransformState::default();
        state.set_size(Size::new(512, 256));
        if globe {
            state.set_projection(ProjectionDefinition::new(ProjectionType::Globe).into());
        }
        state.set_lat_lng_zoom(&StyleLatLng::new(latitude, longitude).unwrap(), zoom);
        state
    }

    fn identity_camera(latitude: f64, longitude: f64, zoom: f64) -> TransformState {
        let mut state = TransformState::default();
        state.set_size(Size::new(512, 256));
        state.set_projection(mln_engine::camera::ViewProjection::Registered(WorldMapping::new(Arc::new(
            Crs::identity(),
        ))));
        state.set_lat_lng_zoom(&StyleLatLng::new(latitude, longitude).unwrap(), zoom);
        state
    }

    fn flat(view: &EngineView, at: LatLng) -> Vec<Anchor> {
        with_view(view, |v| anchors(v, at, |_, _| 0.0))
    }

    fn screen(view: &EngineView, at: LatLng) -> ScreenCoordinate {
        let ll = StyleLatLng::new(at.latitude, at.longitude).unwrap();
        let point = view.lat_lng_to_screen_coordinate(&ll);
        ScreenCoordinate::new(point.x, f64::from(view.size().height) - point.y)
    }

    #[test]
    fn an_anchor_just_west_of_the_antimeridian_lies_in_a_tile_of_the_zoom() {
        let state = camera(0.0, 179.0, 3.0, false);
        for longitude in [180f64.next_down(), -540.0] {
            let at = LatLng::new(10.0, longitude);
            let anchors = flat(state.view(), at);
            assert!(!anchors.is_empty(), "{longitude}");
            for anchor in anchors {
                assert_eq!(7, anchor.tile.canonical_x, "{longitude}");
                assert_eq!(EXTENT, anchor.point[0], "{longitude}");
            }
        }
    }

    #[test]
    fn an_anchor_is_the_position_in_a_tile_of_the_views_integer_zoom() {
        let state = camera(10.0, 20.0, 3.5, false);
        let view = state.view();
        let anchors = flat(view, LatLng::new(12.0, 21.0));
        assert_eq!(vec![-1, 0, 1], anchors.iter().map(|anchor| anchor.tile.wrap).collect::<Vec<_>>());
        for anchor in &anchors {
            assert_eq!((3, 4, 3), (anchor.tile.canonical_z, anchor.tile.canonical_x, anchor.tile.canonical_y));
            assert!(anchor.point.iter().all(|v| (0.0..EXTENT).contains(v)), "{anchor:?}");
            let copy = LatLng::new(12.0, 21.0 + 360.0 * f64::from(anchor.tile.wrap));
            let expected = screen(view, copy);
            let actual = with_view(view, |v| to_screen(v, anchor.tile, anchor.point, 0.0)).unwrap();
            assert_abs_diff_eq!(expected.x, actual.x, epsilon = 1e-6);
            assert_abs_diff_eq!(expected.y, actual.y, epsilon = 1e-6);
        }
        let expected = 8.0 * EXTENT / (M2PI * EARTH_RADIUS_M * 12f64.to_radians().cos());
        assert_abs_diff_eq!(anchors[1].tile_units_per_meter, expected, epsilon = 1e-9);
        assert_abs_diff_eq!(anchors[1].distance, view.camera_to_center_distance(), epsilon = 1.0);
        let tile_units = f64::from(anchors[1].tile.pixels_to_tile_units(1.0, view.zoom() as f32));
        assert_abs_diff_eq!(anchors[1].pixels_to_tile_units, tile_units, epsilon = 1e-4);
    }

    #[test]
    fn the_copy_across_the_antimeridian_anchors_beside_the_center() {
        for globe in [false, true] {
            let state = camera(0.0, 179.0, 5.0, globe);
            let view = state.view();
            let beside = flat(view, LatLng::new(0.0, -179.0))
                .into_iter()
                .filter_map(|anchor| with_view(view, |v| to_screen(v, anchor.tile, anchor.point, 0.0)))
                .filter(|point| (point.x - 256.0).abs() < 256.0)
                .count();
            assert_eq!(1, beside, "globe: {globe}");
        }
    }

    #[test]
    fn the_globe_anchors_a_position_once_where_it_shows() {
        let state = camera(0.0, 0.0, 1.0, true);
        let view = state.view();
        let anchors = flat(view, LatLng::new(30.0, 40.0));
        assert_eq!(1, anchors.len());
        let expected = screen(view, LatLng::new(30.0, 40.0));
        let actual = with_view(view, |v| to_screen(v, anchors[0].tile, anchors[0].point, 0.0)).unwrap();
        assert_abs_diff_eq!(expected.x, actual.x, epsilon = 1e-6);
        assert_abs_diff_eq!(expected.y, actual.y, epsilon = 1e-6);
        assert_eq!(flat(view, LatLng::new(0.0, 180.0)), []);
    }

    #[test]
    fn on_the_globe_a_logical_pixel_at_an_anchor_spans_one_on_the_screen_at_any_latitude() {
        let state = camera(0.0, 0.0, 3.0, true);
        let view = state.view();
        for latitude in [0.0, 30.0, 50.0] {
            let anchors = flat(view, LatLng::new(latitude, 0.0));
            assert_eq!(1, anchors.len(), "{latitude}");
            let anchor = anchors[0];
            let pixels = 10.0 * anchor.distance / view.camera_to_center_distance();
            let east = [anchor.point[0] + pixels * anchor.pixels_to_tile_units, anchor.point[1]];
            let from = with_view(view, |v| to_screen(v, anchor.tile, anchor.point, 0.0)).unwrap();
            let to = with_view(view, |v| to_screen(v, anchor.tile, east, 0.0)).unwrap();
            let length = (to.x - from.x).hypot(to.y - from.y);
            assert_abs_diff_eq!(length, 10.0, epsilon = 0.1);
        }
    }

    #[test]
    fn in_a_registered_projection_a_position_anchors_once_where_the_projection_places_it() {
        let state = identity_camera(20.0, 10.0, 2.0);
        let view = state.view();
        let at = LatLng::new(22.5, 22.5);
        let anchors = flat(view, at);
        assert_eq!(1, anchors.len());
        assert_eq!(TileId::unwrapped(0, 2, 2, 1), anchors[0].tile);
        assert_eq!([4096.0, 4096.0], anchors[0].point);
        let expected = screen(view, at);
        let actual = with_view(view, |v| to_screen(v, anchors[0].tile, anchors[0].point, 0.0)).unwrap();
        assert_abs_diff_eq!(expected.x, actual.x, epsilon = 1e-6);
        assert_abs_diff_eq!(expected.y, actual.y, epsilon = 1e-6);

        let north = LatLng::new(88.0, 22.5);
        let anchors = flat(view, north);
        assert_eq!(1, anchors.len());
        let expected = screen(view, north);
        let actual = with_view(view, |v| to_screen(v, anchors[0].tile, anchors[0].point, 0.0)).unwrap();
        assert_abs_diff_eq!(expected.x, actual.x, epsilon = 1e-6);
        assert_abs_diff_eq!(expected.y, actual.y, epsilon = 1e-6);
    }

    #[test]
    fn in_a_registered_projection_a_meter_spans_what_the_maps_meters_per_pixel_make_it() {
        let state = identity_camera(20.0, 10.0, 2.0);
        let anchors = flat(state.view(), LatLng::new(20.0, 10.0));
        assert_eq!(1, anchors.len());
        let meters_per_pixel = 16.0 / anchors[0].tile_units_per_meter;
        assert_relative_eq!(meters_per_pixel, 9_182.565_332_549_524, max_relative = 1e-9);
    }

    #[test]
    fn in_a_registered_projection_a_meter_spans_finite_tile_units_at_the_highest_zoom() {
        let mut state = identity_camera(60.0, 10.0, 2.0);
        state.set_limits(CameraLimits { max_zoom: MAX_ZOOM, ..CameraLimits::default() }).unwrap();
        state.set_lat_lng_zoom(&StyleLatLng::new(60.0, 10.0).unwrap(), 25.0);
        let anchors = flat(state.view(), LatLng::new(60.0, 10.0));
        assert_eq!(1, anchors.len());
        let half_parallel = std::f64::consts::PI * 6_371_008.8 * 60f64.to_radians().cos();
        let expected = 2f64.powi(25) * EXTENT / half_parallel;
        assert_relative_eq!(anchors[0].tile_units_per_meter, expected, max_relative = 1e-6);
    }
}
