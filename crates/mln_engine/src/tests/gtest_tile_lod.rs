use approx::{assert_abs_diff_eq, assert_ulps_eq};
use mln_style::math::deg2rad;

use crate::tile_store::tile_lod::{self, TileZoomFunction};

// A view's default field of view, in degrees.
const FOV: f64 = 36.869_897_645_844_02;

/// A tile zoom function for `camera_vertical_fov_degrees`, with the default
/// other arguments.
fn tile_zoom_function(camera_vertical_fov_degrees: f64) -> TileZoomFunction {
    TileZoomFunction::new(
        camera_vertical_fov_degrees,
        TileZoomFunction::DEFAULT_MAX_ZOOM_LEVELS_ON_SCREEN,
        TileZoomFunction::DEFAULT_TILE_COUNT_MAX_MIN_RATIO,
    )
}

// Oracle: GL JS `createCalculateTileZoomFunction(9.314, 3.0)` on the same inputs.
// gtest: TileLod.TileZoomMatchesGLJS
#[test]
fn tile_zoom_matches_gljs() {
    let tile_zoom = tile_zoom_function(FOV);
    // Straight down: the center tile loads at the requested zoom plus the field-of-view term.
    assert_abs_diff_eq!(tile_zoom.zoom_for(10.0, 0.0, 1.0, 1.0), 10.076_001_546_722_525, epsilon = 1e-9);
    // A tile two camera heights away loads coarser.
    assert_abs_diff_eq!(tile_zoom.zoom_for(10.0, 2.0, 1.0, 1.0), 8.334_757_721_499_315, epsilon = 1e-9);
    // Pitched 60 degrees: the center tile, a nearer one and a farther one.
    assert_abs_diff_eq!(
        tile_zoom.zoom_for(12.0, 3.0f64.sqrt() / 2.0, 0.5, 1.0),
        11.576_175_751_895_164,
        epsilon = 1e-9
    );
    assert_abs_diff_eq!(tile_zoom.zoom_for(12.0, 0.2, 0.5, 1.0), 12.915_426_593_532_23, epsilon = 1e-9);
    assert_abs_diff_eq!(tile_zoom.zoom_for(12.0, 4.0, 0.5, 1.0), 8.559_750_250_763_466, epsilon = 1e-9);
    // Toward the horizon.
    assert_abs_diff_eq!(
        tile_zoom.zoom_for(14.0, 20.0, deg2rad(80.0).cos(), 1.0),
        6.331_340_340_282_265,
        epsilon = 1e-9
    );
}

// Oracle: GL JS `createCalculateTileZoomFunction(1.0, 10.0)` and `(10.0, 1.0)`, the pairs its own tests use.
// gtest: TileLod.TileZoomParameters
#[test]
fn tile_zoom_parameters() {
    assert_abs_diff_eq!(
        TileZoomFunction::new(FOV, 1.0, 10.0).zoom_for(12.0, 4.0, 0.5, 1.0),
        12.662_254_753_200_273,
        epsilon = 1e-9
    );
    assert_abs_diff_eq!(
        TileZoomFunction::new(FOV, 10.0, 1.0).zoom_for(12.0, 4.0, 0.5, 1.0),
        8.187_107_913_858_497,
        epsilon = 1e-9
    );
}

// Oracle: GL JS `getElevationForTileCulling` on the same inputs.
// gtest: TileLod.ElevationForTileCulling
#[test]
fn elevation_for_tile_culling() {
    // C++ defaults centerElevation and maxContentElevation to 0.
    assert_ulps_eq!(tile_lod::elevation_for_tile_culling(0.0, FOV, 0.0, 0.0), 0.0);
    assert_abs_diff_eq!(
        tile_lod::elevation_for_tile_culling(60.0, FOV, 0.0, 0.0),
        139.498_294_097_400_33,
        epsilon = 1e-9
    );
    assert_abs_diff_eq!(
        tile_lod::elevation_for_tile_culling(70.0, FOV, 0.0, 0.0),
        472.831_627_430_733_65,
        epsilon = 1e-9
    );
    assert_ulps_eq!(tile_lod::elevation_for_tile_culling(85.0, FOV, 0.0, 0.0), 500.0);
    // Terrain lifts the allowance by the center elevation; taller content raises the assumed feature height.
    assert_abs_diff_eq!(
        tile_lod::elevation_for_tile_culling(70.0, FOV, 1200.0, 800.0),
        1_956.530_603_889_173_8,
        epsilon = 1e-9
    );
    assert_abs_diff_eq!(
        tile_lod::elevation_for_tile_culling(70.0, FOV, 0.0, 900.0),
        851.096_929_375_320_5,
        epsilon = 1e-9
    );
}
