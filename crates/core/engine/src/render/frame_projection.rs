//! Where a frame drew the map, for a host that draws into the frame
//! depth-tested against it.
//!
//! The renderer draws with OpenGL's projection matrices, whose clip z runs
//! from -w to w. Metal, Vulkan, D3D12 and WebGPU clip z below 0, so their 3D
//! layers write `depth_range_size * z / w` and drop what is nearer than the
//! plane where z is 0. OpenGL's 3D layers draw through [`zero_to_one_clip_z`](crate::draw::projection::zero_to_one_clip_z)
//! to write the same depth, so the depth of a frame means one thing on every
//! backend.

use glam::{DMat4, DVec3};

use crate::camera::{ClipDepthRange, FrameProjection};
use crate::geo::projection::Projection;
use crate::render::paint_parameters::TransformParameters;

/// The projection of a frame that drew with `transform`, its 3D layers into
/// the depth range from 0 to `depth_range_size`, on a backend whose API's
/// clip depth is `clip_depth_range`: the projection that writes the frame's
/// depth. Over `terrain`, that's the 3D projection, which the surface and
/// the layers standing on it draw with, and the near-clipped one elsewhere.
#[must_use]
pub(crate) fn compute(
    transform: &TransformParameters,
    depth_range_size: f32,
    clip_depth_range: ClipDepthRange,
    terrain: bool,
) -> FrameProjection {
    let state = &transform.view;
    let world_size = Projection::world_size(state.scale());
    let (proj_matrix, near) = if terrain {
        (transform.proj_matrix, state.near_z())
    } else {
        (transform.near_clipped_proj_matrix, transform.near_clipped_near_z)
    };
    let mut world_to_clip = proj_matrix * DMat4::from_scale(DVec3::new(world_size, world_size, 1.0));
    let far_depth = f64::from(depth_range_size);
    // Clip z over w from 0 to 1 is the 3D layers' depth over `far_depth`:
    // scale it to the depth, and on OpenGL map it to -1 to 1 again.
    let (z, w) = (world_to_clip.row(2), world_to_clip.row(3));
    world_to_clip.set_row(
        2,
        match clip_depth_range {
            ClipDepthRange::ZeroToOne => far_depth * z,
            ClipDepthRange::NegativeOneToOne => 2.0 * far_depth * z - w,
        },
    );
    let far = state.far_z();
    FrameProjection {
        matrix: world_to_clip,
        clip_depth_range,
        // Where OpenGL's clip z, from -w at `near` to w at `far`, is 0.
        near_distance: 2.0 * near * far / (far + near),
        far_distance: far,
        far_depth,
        globe: state.is_globe(),
    }
}

#[cfg(test)]
mod tests {
    use approx::assert_abs_diff_eq;
    use mln_style::geo::LatLng;
    use mln_style::size::Size;
    use mln_style::types::ProjectionDefinition;

    use super::*;
    use crate::camera::{Camera, LogicalExtent, MapView, ProjectionMode, Viewport};
    use crate::draw::projection::zero_to_one_clip_z;
    use crate::geo::EdgeInsets;

    const SIZE: Size = Size { width: 300, height: 200 };

    /// A view with padding, roll, pitch, bearing and a center altitude.
    fn transform() -> TransformParameters {
        let view = MapView {
            camera: Camera {
                center: LatLng::new(40.7, -74.0).unwrap(),
                center_altitude: 30.0,
                padding: EdgeInsets::new(40.0, 60.0, 10.0, 0.0),
                zoom: 15.5,
                bearing: 25.0,
                pitch: 55.0,
                roll: 12.0,
                fov: 40.0,
            },
            extent: LogicalExtent::new(SIZE, 1.0),
            projection_mode: ProjectionMode::default(),
            viewport: Viewport::default(),
            projection: ProjectionDefinition::default().into(),
        };
        TransformParameters::new(&view.to_view().unwrap())
    }

    /// `point`, of x and y in Web Mercator's 0 to 1 and z in meters, through
    /// `matrix`: its pixel from the top left, and its clip z over w.
    fn project(matrix: &DMat4, point: [f64; 3]) -> (f64, f64, f64) {
        let DVec3 { x, y, z } = matrix.project_point3(DVec3::from_array(point));
        (f64::midpoint(x, 1.0) * f64::from(SIZE.width), (1.0 - y) / 2.0 * f64::from(SIZE.height), z)
    }

    fn mercator(lat_lng: &LatLng) -> [f64; 3] {
        let point = Projection::project(lat_lng, 1.0);
        let world = Projection::world_size(1.0);
        [point.x / world, point.y / world, 0.0]
    }

    #[test]
    fn the_matrix_puts_points_where_the_map_draws_them() {
        let transform = transform();
        let projection = compute(&transform, 0.9, ClipDepthRange::ZeroToOne, false);
        for (lat, lng) in [(40.7, -74.0), (40.703, -73.996), (40.698, -74.004), (40.705, -74.001)] {
            let lat_lng = LatLng::new(lat, lng).unwrap();
            // The state counts its screen points from the bottom.
            let mut expected = transform.view.lat_lng_to_screen_coordinate(&lat_lng);
            expected.y = f64::from(SIZE.height) - expected.y;
            let (x, y, _) = project(&projection.matrix, mercator(&lat_lng));
            assert_abs_diff_eq!(x, expected.x, epsilon = 1e-6);
            assert_abs_diff_eq!(y, expected.y, epsilon = 1e-6);
        }
        // The padding moves the center, at its altitude, off the middle of the
        // view. The map scales meters at the camera's latitude, a little off
        // the center's.
        let [x, y, _] = mercator(&LatLng::new(40.7, -74.0).unwrap());
        let (x, y, _) = project(&projection.matrix, [x, y, 30.0]);
        assert_abs_diff_eq!(x, 180.0, epsilon = 1e-2);
        assert_abs_diff_eq!(y, 115.0, epsilon = 1e-2);
    }

    #[test]
    fn both_conventions_give_the_depth_of_the_3d_layers() {
        let transform = transform();
        let far_depth = 0.99;
        let zero_to_one = compute(&transform, far_depth as f32, ClipDepthRange::ZeroToOne, false);
        let negative_one_to_one = compute(&transform, far_depth as f32, ClipDepthRange::NegativeOneToOne, false);
        assert_eq!(ClipDepthRange::ZeroToOne, zero_to_one.clip_depth_range);
        assert_eq!(ClipDepthRange::NegativeOneToOne, negative_one_to_one.clip_depth_range);
        let far_depth = zero_to_one.far_depth;
        // A 3D layer's OpenGL matrix, as Metal, Vulkan, D3D12 and WebGPU draw
        // it, and as OpenGL does through `zero_to_one_clip_z`.
        let world_size = Projection::world_size(transform.view.scale());
        let layer = transform.near_clipped_proj_matrix * DMat4::from_scale(DVec3::new(world_size, world_size, 1.0));
        let mut gl_layer = layer;
        zero_to_one_clip_z(&mut gl_layer);
        let center = mercator(&LatLng::new(40.7, -74.0).unwrap());
        for z in [0.0, 20.0, 150.0] {
            let point = [center[0], center[1], z];
            let (_, _, layer_z) = project(&layer, point);
            let (_, _, gl_z) = project(&gl_layer, point);
            let (_, _, zero_to_one_z) = project(&zero_to_one.matrix, point);
            let (_, _, negative_z) = project(&negative_one_to_one.matrix, point);
            let written = far_depth * layer_z;
            assert!((0.0..far_depth).contains(&written), "{written}");
            assert_abs_diff_eq!(far_depth * (gl_z + 1.0) / 2.0, written, epsilon = 1e-9);
            assert_abs_diff_eq!(zero_to_one_z, written, epsilon = 1e-9);
            assert_abs_diff_eq!(f64::midpoint(negative_z, 1.0), written, epsilon = 1e-9);
        }
        // Higher points are nearer the camera, which looks down on them.
        let depth = |z| project(&zero_to_one.matrix, [center[0], center[1], z]).2;
        assert!(depth(150.0) < depth(20.0) && depth(20.0) < depth(0.0));
        assert!(zero_to_one.near_distance > 0.0 && zero_to_one.near_distance < zero_to_one.far_distance);
        assert!(!zero_to_one.globe);
    }

    /// At high pitch the far plane, and the depth range with it, ends at the
    /// horizon, where the map does, below the top of the view.
    #[test]
    fn the_depth_range_ends_at_the_horizon() {
        let view = MapView {
            camera: Camera {
                center: LatLng::new(0.0, -60.0).unwrap(),
                zoom: 5.0,
                pitch: 85.0,
                fov: 40.0,
                ..Camera::default()
            },
            extent: LogicalExtent::new(SIZE, 1.0),
            projection_mode: ProjectionMode::default(),
            viewport: Viewport::default(),
            projection: ProjectionDefinition::default().into(),
        };
        let transform = TransformParameters::new(&view.to_view().unwrap());
        let projection = compute(&transform, 1.0, ClipDepthRange::ZeroToOne, false);
        assert_eq!(transform.view.far_z(), projection.far_distance);
        // The ground north of the center: what is drawn below the horizon
        // is nearer than the far depth, and what is drawn above it is past.
        let horizon_row = f64::from(SIZE.height) / 2.0 - transform.view.mercator_horizon();
        let mut past = 0;
        for step in 0..8500 {
            let (_, row, depth) =
                project(&projection.matrix, mercator(&LatLng::new(f64::from(step) / 100.0, -60.0).unwrap()));
            if row > horizon_row {
                assert!(depth < 1.0, "{row}: {depth}");
            } else if row < horizon_row - 1.0 {
                assert!(row > 0.0 && depth > 1.0, "{row}: {depth}");
                past += 1;
            }
        }
        assert!(past > 0);
    }

    #[test]
    fn a_steep_view_keeps_the_roofs_nearest_it() {
        let view = MapView {
            camera: Camera {
                center: LatLng::new(0.0, 0.0).unwrap(),
                center_altitude: 0.0,
                padding: EdgeInsets::default(),
                zoom: 14.0,
                bearing: 0.0,
                pitch: 80.0,
                roll: 0.0,
                fov: 36.87,
            },
            extent: LogicalExtent::new(Size::new(512, 512), 1.0),
            projection_mode: ProjectionMode::default(),
            viewport: Viewport::default(),
            projection: ProjectionDefinition::default().into(),
        };
        let transform = TransformParameters::new(&view.to_view().unwrap());
        let eye = transform.view.eye_position();
        assert!(eye.z > 600.0, "{eye}");
        // The roof of a 500 m building 300 m north of the eye, which the
        // bottom of the view looks down on.
        let meters_per_world = Projection::meters_per_pixel_at_latitude(0.0, 0.0) * Projection::world_size(1.0);
        let roof = [eye.x, eye.y - 300.0 / meters_per_world, 500.0];
        let world_size = Projection::world_size(transform.view.scale());
        let layer = transform.near_clipped_proj_matrix * DMat4::from_scale(DVec3::new(world_size, world_size, 1.0));
        // In the lower half of the view, and past the plane where clip z is
        // 0, nearer than which the 3D layers drop what they draw.
        let clip = layer.project_point3(DVec3::from_array(roof));
        assert!((-1.0..0.0).contains(&clip.y), "{clip}");
        assert!((0.0..1.0).contains(&clip.z), "{clip}");
    }
}
