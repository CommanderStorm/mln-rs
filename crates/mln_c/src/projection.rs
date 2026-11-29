//! `projection.h`: conversions between coordinates, screen points and
//! projected meters, for one view of a map or for none.

use std::sync::Arc;

use ::mln_engine::camera::MapProjection;
use mln_engine::camera::{
    AxonometricMode, Camera, ConstrainMode, LogicalExtent, MapView, ProjectionMode, ViewProjection, Viewport,
};
use mln_engine::geo::NorthOrientation;
use mln_engine::geo::projection::{ProjectedMeters, Projection};
use mln_style::geo::WrapMode;
use mln_style::size::Size;
use mln_style::types::{ProjectionDefinition, ProjectionType};
use parking_lot::Mutex;

use crate::error::Error;
use crate::generated::types::{
    MLN_CONSTRAIN_MODE_HEIGHT_ONLY, MLN_CONSTRAIN_MODE_NONE, MLN_CONSTRAIN_MODE_SCREEN,
    MLN_CONSTRAIN_MODE_WIDTH_AND_HEIGHT, MLN_NORTH_ORIENTATION_DOWN, MLN_NORTH_ORIENTATION_LEFT,
    MLN_NORTH_ORIENTATION_RIGHT, MLN_NORTH_ORIENTATION_UP, MLN_PROJECTION_TYPE_GLOBE, MLN_PROJECTION_TYPE_MERCATOR,
    MLN_PROJECTION_TYPE_VERTICAL_PERSPECTIVE, mln_camera, mln_camera_options, mln_diagnostic, mln_lat_lng,
    mln_logical_extent, mln_map, mln_map_projection, mln_map_projection_camera_result,
    mln_map_projection_terrain_elevation_result, mln_map_view, mln_map_viewport, mln_projected_meters,
    mln_projection_definition, mln_projection_mode, mln_screen_point, mln_status,
};
use crate::handles::{self, HandleKind, HandleTable};
use crate::{abi, camera, geo};

abi::versioned!(mln_map_projection_camera_result, mln_map_projection_terrain_elevation_result, mln_map_view);

/// A projection's calls run one at a time, on whichever thread makes them.
static PROJECTIONS: HandleTable<Mutex<MapProjection>> = HandleTable::new(HandleKind::MapProjection);

/// Runs `call` on the live projection that `projection` names.
fn with_projection<R>(projection: mln_map_projection, call: impl FnOnce(&mut MapProjection) -> R) -> Result<R, Error> {
    let projection = PROJECTIONS.get(projection)?;
    let mut projection = projection.lock();
    Ok(call(&mut projection))
}

fn north_orientation(value: u32) -> Result<NorthOrientation, Error> {
    Ok(match value {
        MLN_NORTH_ORIENTATION_UP => NorthOrientation::Upwards,
        MLN_NORTH_ORIENTATION_RIGHT => NorthOrientation::Rightwards,
        MLN_NORTH_ORIENTATION_DOWN => NorthOrientation::Downwards,
        MLN_NORTH_ORIENTATION_LEFT => NorthOrientation::Leftwards,
        _ => return Err(Error::invalid_argument(format!("north_orientation {value} is invalid"))),
    })
}

fn constrain_mode(value: u32) -> Result<ConstrainMode, Error> {
    Ok(match value {
        MLN_CONSTRAIN_MODE_NONE => ConstrainMode::None,
        MLN_CONSTRAIN_MODE_HEIGHT_ONLY => ConstrainMode::HeightOnly,
        MLN_CONSTRAIN_MODE_WIDTH_AND_HEIGHT => ConstrainMode::WidthAndHeight,
        MLN_CONSTRAIN_MODE_SCREEN => ConstrainMode::Screen,
        _ => return Err(Error::invalid_argument(format!("constrain_mode {value} is invalid"))),
    })
}

/// The view that a caller's `mln_map_view` describes, in the built-in
/// projection that it records. [`MapView::to_state`] checks the ranges that
/// only a whole view decides.
fn map_view(view: &mln_map_view) -> Result<MapView, Error> {
    let camera: &mln_camera = &view.camera;
    let viewport = &view.viewport;
    Ok(MapView {
        camera: Camera {
            center: geo::lat_lng(camera.center)?,
            center_altitude: camera.center_altitude,
            padding: geo::edge_insets(camera.padding, "view padding")?,
            zoom: camera.zoom,
            bearing: camera.bearing,
            pitch: camera.pitch,
            roll: camera.roll,
            fov: camera.field_of_view,
        },
        extent: LogicalExtent {
            size: Size { width: view.extent.width, height: view.extent.height },
            scale_factor: view.extent.scale_factor,
        },
        projection_mode: ProjectionMode {
            axonometric: Some(AxonometricMode::from(view.projection_mode.axonometric)),
            x_skew: Some(view.projection_mode.x_skew),
            y_skew: Some(view.projection_mode.y_skew),
        },
        viewport: Viewport {
            north_orientation: north_orientation(viewport.north_orientation)?,
            constrain_mode: constrain_mode(viewport.constrain_mode)?,
            frustum_offset: geo::edge_insets(viewport.frustum_offset, "view frustum offset")?,
            center_clamped_to_ground: viewport.center_clamped_to_ground,
            globe_free_bearing: viewport.globe_free_bearing,
        },
        projection: ViewProjection::BuiltIn(projection_definition(&view.projection)?),
    })
}

/// `view`, a caller's, in the registered projection that `map` draws in,
/// if it draws in one: a C view records only a built-in projection. Fails
/// as `mln_map_snapshot()` does.
fn in_map_projection(view: MapView, map: &mln_runtime::Map) -> Result<MapView, Error> {
    Ok(match map.snapshot()?.view.projection {
        registered @ ViewProjection::Registered(_) => MapView { projection: registered, ..view },
        ViewProjection::BuiltIn(_) => view,
    })
}

fn projection_type(value: u32) -> Result<ProjectionType, Error> {
    Ok(match value {
        MLN_PROJECTION_TYPE_MERCATOR => ProjectionType::Mercator,
        MLN_PROJECTION_TYPE_VERTICAL_PERSPECTIVE => ProjectionType::VerticalPerspective,
        MLN_PROJECTION_TYPE_GLOBE => ProjectionType::Globe,
        _ => return Err(Error::invalid_argument("view projection types must be known")),
    })
}

fn from_projection_type(value: ProjectionType) -> u32 {
    match value {
        ProjectionType::Mercator => MLN_PROJECTION_TYPE_MERCATOR,
        ProjectionType::VerticalPerspective => MLN_PROJECTION_TYPE_VERTICAL_PERSPECTIVE,
        ProjectionType::Globe => MLN_PROJECTION_TYPE_GLOBE,
    }
}

/// A caller's projection definition. A zeroed one is Mercator, whose
/// transition then counts for nothing. [`MapView::to_state`] checks that
/// the transition is finite.
fn projection_definition(definition: &mln_projection_definition) -> Result<ProjectionDefinition, Error> {
    Ok(ProjectionDefinition::between(
        projection_type(definition.from)?,
        projection_type(definition.to)?,
        definition.transition,
    ))
}

/// The `mln_map_view` of a map's view. A registered projection draws flat,
/// which the C view records as Mercator.
pub(crate) fn from_map_view(view: &MapView) -> mln_map_view {
    let viewport = &view.viewport;
    let mode = &view.projection_mode;
    let projection = match &view.projection {
        ViewProjection::BuiltIn(definition) => *definition,
        ViewProjection::Registered(_) => ProjectionDefinition::default(),
    };
    mln_map_view {
        size: size_of::<mln_map_view>() as u32,
        camera: camera::from_camera(view.camera),
        extent: mln_logical_extent {
            width: view.extent.size.width,
            height: view.extent.size.height,
            scale_factor: view.extent.scale_factor,
        },
        projection_mode: mln_projection_mode {
            axonometric: mode.axonometric.unwrap_or_default().as_bool(),
            x_skew: mode.x_skew.unwrap_or_default(),
            y_skew: mode.y_skew.unwrap_or_default(),
        },
        viewport: mln_map_viewport {
            north_orientation: match viewport.north_orientation {
                NorthOrientation::Upwards => MLN_NORTH_ORIENTATION_UP,
                NorthOrientation::Rightwards => MLN_NORTH_ORIENTATION_RIGHT,
                NorthOrientation::Downwards => MLN_NORTH_ORIENTATION_DOWN,
                NorthOrientation::Leftwards => MLN_NORTH_ORIENTATION_LEFT,
            },
            constrain_mode: match viewport.constrain_mode {
                ConstrainMode::None => MLN_CONSTRAIN_MODE_NONE,
                ConstrainMode::HeightOnly => MLN_CONSTRAIN_MODE_HEIGHT_ONLY,
                ConstrainMode::WidthAndHeight => MLN_CONSTRAIN_MODE_WIDTH_AND_HEIGHT,
                ConstrainMode::Screen => MLN_CONSTRAIN_MODE_SCREEN,
            },
            frustum_offset: geo::from_edge_insets(viewport.frustum_offset),
            center_clamped_to_ground: viewport.center_clamped_to_ground,
            globe_free_bearing: viewport.globe_free_bearing,
        },
        projection: mln_projection_definition {
            from: from_projection_type(projection.from),
            to: from_projection_type(projection.to),
            transition: projection.transition,
        },
    }
}

/// `mln_map_projection_create()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_projection_create(
    map: mln_map,
    view: *const mln_map_view,
    out_projection: *mut mln_map_projection,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        let view = if view.is_null() {
            None
        } else {
            // SAFETY: non-null, and the caller's contract.
            Some(map_view(&unsafe { abi::read_sized(view) }?)?)
        };
        // SAFETY: the caller's contract.
        let out_projection = unsafe { handles::out_handle(out_projection, "out_projection") }?;
        let map = crate::map::resolve(map)?;
        let view = view.map(|view| in_map_projection(view, &map.map)).transpose()?;
        let projection = map.map.projection(view.as_ref())?;
        *out_projection = PROJECTIONS.insert(Arc::new(Mutex::new(projection)))?;
        Ok(())
    })
}

/// `mln_map_projection_release()`.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn mln_map_projection_release(projection: mln_map_projection) {
    crate::export::catch_and_log(|| drop(release(projection)));
}

/// Releases `projection`, as `mln_map_projection_release()` does.
pub(crate) fn release(projection: mln_map_projection) -> Result<(), Error> {
    // A call that is running finishes with its own reference.
    PROJECTIONS.remove(projection).map(drop)
}

/// `mln_map_projection_get_camera()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_projection_get_camera(
    projection: mln_map_projection,
    out_result: *mut mln_map_projection_camera_result,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, non_null(out_result), {
        let camera = with_projection(projection, |projection| camera::from_camera(projection.camera()))?;
        let result = mln_map_projection_camera_result { size: 0, camera };
        // SAFETY: the caller's contract.
        unsafe { abi::write_sized(out_result, &result) }
    })
}

/// `mln_map_projection_set_camera()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_projection_set_camera(
    projection: mln_map_projection,
    camera: *const mln_camera_options,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let camera = unsafe { camera::read_camera_options(camera) }?;
        with_projection(projection, |projection| projection.set_camera(&camera))
    })
}

/// `mln_map_projection_pixel_for_lat_lng()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_projection_pixel_for_lat_lng(
    projection: mln_map_projection,
    coordinate: mln_lat_lng,
    out_point: *mut mln_screen_point,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, non_null(out_point), {
        let coordinate = geo::lat_lng(coordinate)?;
        let point = with_projection(projection, |projection| projection.pixel_for_lat_lng(&coordinate))?;
        // SAFETY: non-null, and the caller's contract.
        unsafe { out_point.write(geo::from_screen_point(point)) };
        Ok(())
    })
}

/// `mln_map_projection_is_location_occluded()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_projection_is_location_occluded(
    projection: mln_map_projection,
    coordinate: mln_lat_lng,
    out_occluded: *mut bool,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, non_null(out_occluded), {
        let coordinate = geo::lat_lng(coordinate)?;
        let occluded = with_projection(projection, |projection| projection.is_location_occluded(&coordinate))?;
        // SAFETY: non-null, and the caller's contract.
        unsafe { out_occluded.write(occluded) };
        Ok(())
    })
}

/// `mln_map_projection_get_terrain_elevation()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_projection_get_terrain_elevation(
    projection: mln_map_projection,
    coordinate: mln_lat_lng,
    out_result: *mut mln_map_projection_terrain_elevation_result,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, non_null(out_result), {
        let coordinate = geo::lat_lng(coordinate)?;
        let elevation = with_projection(projection, |projection| projection.elevation(&coordinate))?;
        let result = mln_map_projection_terrain_elevation_result {
            size: 0,
            has_elevation: elevation.is_some(),
            elevation_meters: elevation.unwrap_or(0.0),
        };
        // SAFETY: the caller's contract.
        unsafe { abi::write_sized(out_result, &result) }
    })
}

/// The coordinate at `point`, for the single conversions.
///
/// # Safety
///
/// `out_coordinate` is null or points to a writable coordinate.
unsafe fn lat_lng_for_pixel(
    projection: mln_map_projection,
    point: mln_screen_point,
    out_coordinate: *mut mln_lat_lng,
    wrap_mode: WrapMode,
) -> Result<(), Error> {
    if out_coordinate.is_null() {
        return Err(Error::invalid_argument("out_coordinate must not be null"));
    }
    let point = geo::screen_point(point)?;
    let coordinate = with_projection(projection, |projection| projection.lat_lng_for_pixel(&point, wrap_mode))??;
    // SAFETY: non-null, and the caller's contract.
    unsafe { out_coordinate.write(geo::from_lat_lng(coordinate)) };
    Ok(())
}

/// `mln_map_projection_lat_lng_for_pixel()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_projection_lat_lng_for_pixel(
    projection: mln_map_projection,
    point: mln_screen_point,
    out_coordinate: *mut mln_lat_lng,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        unsafe { lat_lng_for_pixel(projection, point, out_coordinate, WrapMode::Wrapped) }
    })
}

/// `mln_map_projection_lat_lng_for_pixel_unwrapped()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_projection_lat_lng_for_pixel_unwrapped(
    projection: mln_map_projection,
    point: mln_screen_point,
    out_coordinate: *mut mln_lat_lng,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        unsafe { lat_lng_for_pixel(projection, point, out_coordinate, WrapMode::Unwrapped) }
    })
}

/// Writes `items` to a caller's array of `items.len()`, which may be null only
/// when it is empty. A batch converts every item before it writes any, so a
/// failure leaves the array as it was.
///
/// # Safety
///
/// `out` is null or points to `items.len()` writable items.
unsafe fn write_all<T: Copy>(items: &[T], out: *mut T) {
    if !items.is_empty() {
        // SAFETY: the caller's contract, and `items` is ours, so they don't
        // overlap.
        unsafe { core::ptr::copy_nonoverlapping(items.as_ptr(), out, items.len()) };
    }
}

/// `mln_map_projection_pixels_for_lat_lngs()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_projection_pixels_for_lat_lngs(
    projection: mln_map_projection,
    coordinates: *const mln_lat_lng,
    coordinate_count: usize,
    out_points: *mut mln_screen_point,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        if coordinate_count != 0 && out_points.is_null() {
            return Err(Error::invalid_argument("out_points must not be null when coordinate_count is nonzero"));
        }
        // SAFETY: the caller's contract.
        let coordinates = unsafe { geo::lat_lngs(coordinates, coordinate_count) }?;
        let points: Vec<mln_screen_point> = with_projection(projection, |projection| {
            coordinates
                .iter()
                .map(|coordinate| geo::from_screen_point(projection.pixel_for_lat_lng(coordinate)))
                .collect()
        })?;
        // SAFETY: the caller's contract: `out_points` has room for as many
        // points as there are coordinates.
        unsafe { write_all(&points, out_points) };
        Ok(())
    })
}

/// The coordinates at `points`, for the batch conversions.
///
/// # Safety
///
/// `points` is null or points to `point_count` readable points, and
/// `out_coordinates` is null or has room for as many coordinates.
unsafe fn lat_lngs_for_pixels(
    projection: mln_map_projection,
    points: *const mln_screen_point,
    point_count: usize,
    out_coordinates: *mut mln_lat_lng,
    wrap_mode: WrapMode,
) -> Result<(), Error> {
    if point_count != 0 && out_coordinates.is_null() {
        return Err(Error::invalid_argument("out_coordinates must not be null when point_count is nonzero"));
    }
    // SAFETY: the caller's contract.
    let points = unsafe { geo::screen_points(points, point_count) }?;
    let coordinates = with_projection(projection, |projection| {
        points
            .iter()
            .map(|point| projection.lat_lng_for_pixel(point, wrap_mode).map(geo::from_lat_lng))
            .collect::<Result<Vec<_>, _>>()
    })??;
    // SAFETY: the caller's contract.
    unsafe { write_all(&coordinates, out_coordinates) };
    Ok(())
}

/// `mln_map_projection_lat_lngs_for_pixels()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_projection_lat_lngs_for_pixels(
    projection: mln_map_projection,
    points: *const mln_screen_point,
    point_count: usize,
    out_coordinates: *mut mln_lat_lng,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        unsafe { lat_lngs_for_pixels(projection, points, point_count, out_coordinates, WrapMode::Wrapped) }
    })
}

/// `mln_map_projection_lat_lngs_for_pixels_unwrapped()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_projection_lat_lngs_for_pixels_unwrapped(
    projection: mln_map_projection,
    points: *const mln_screen_point,
    point_count: usize,
    out_coordinates: *mut mln_lat_lng,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        unsafe { lat_lngs_for_pixels(projection, points, point_count, out_coordinates, WrapMode::Unwrapped) }
    })
}

/// `mln_map_projection_meters_per_pixel_at_latitude()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_projection_meters_per_pixel_at_latitude(
    projection: mln_map_projection,
    latitude: f64,
    out_meters_per_pixel: *mut f64,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, non_null(out_meters_per_pixel), {
        if !(-90.0..=90.0).contains(&latitude) {
            return Err(Error::invalid_argument("latitude must be finite and within [-90, 90]"));
        }
        let meters = with_projection(projection, |projection| projection.meters_per_pixel_at_latitude(latitude))?;
        // SAFETY: non-null, and the caller's contract.
        unsafe { out_meters_per_pixel.write(meters) };
        Ok(())
    })
}

/// `mln_projected_meters_for_lat_lng()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_projected_meters_for_lat_lng(
    coordinate: mln_lat_lng,
    out_meters: *mut mln_projected_meters,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, non_null(out_meters), {
        let meters = Projection::projected_meters_for_lat_lng(&geo::lat_lng(coordinate)?);
        let meters = mln_projected_meters { northing: meters.northing(), easting: meters.easting() };
        // SAFETY: non-null, and the caller's contract.
        unsafe { out_meters.write(meters) };
        Ok(())
    })
}

/// `mln_lat_lng_for_projected_meters()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_lat_lng_for_projected_meters(
    meters: mln_projected_meters,
    out_coordinate: *mut mln_lat_lng,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, non_null(out_coordinate), {
        if !meters.northing.is_finite() || !meters.easting.is_finite() {
            return Err(Error::invalid_argument("projected meter values must be finite"));
        }
        let meters = ProjectedMeters::new(meters.northing, meters.easting)?;
        let coordinate = Projection::lat_lng_for_projected_meters(&meters);
        // SAFETY: non-null, and the caller's contract.
        unsafe { out_coordinate.write(geo::from_lat_lng(coordinate)) };
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use approx::{assert_abs_diff_eq, assert_relative_eq};

    use super::*;
    use crate::diagnostic::tests::{diagnostic, message};
    use crate::generated::types::{
        MLN_CAMERA_OPTION_CENTER, MLN_CAMERA_OPTION_PITCH, MLN_CAMERA_OPTION_ZOOM, MLN_STATUS_INVALID_ARGUMENT,
        MLN_STATUS_INVALID_STATE, MLN_STATUS_OK, mln_edge_insets, mln_logical_extent, mln_map_viewport,
        mln_projection_mode,
    };

    const NULL_DIAGNOSTIC: *mut mln_diagnostic = core::ptr::null_mut();
    const NO_INSETS: mln_edge_insets = mln_edge_insets { top: 0.0, left: 0.0, bottom: 0.0, right: 0.0 };

    /// The view of a 200 by 100 map centered on 0, 0 at zoom 2.
    fn view() -> mln_map_view {
        mln_map_view {
            size: size_of::<mln_map_view>() as u32,
            camera: mln_camera {
                center: mln_lat_lng { latitude: 0.0, longitude: 0.0 },
                center_altitude: 0.0,
                padding: NO_INSETS,
                zoom: 2.0,
                bearing: 0.0,
                pitch: 0.0,
                roll: 0.0,
                field_of_view: 36.87,
            },
            extent: mln_logical_extent { width: 200, height: 100, scale_factor: 1.0 },
            projection_mode: mln_projection_mode { axonometric: false, x_skew: 0.0, y_skew: 1.0 },
            viewport: mln_map_viewport {
                north_orientation: MLN_NORTH_ORIENTATION_UP,
                constrain_mode: MLN_CONSTRAIN_MODE_HEIGHT_ONLY,
                frustum_offset: NO_INSETS,
                center_clamped_to_ground: true,
                globe_free_bearing: false,
            },
            projection: mln_projection_definition { from: 0, to: 0, transition: 0.0 },
        }
    }

    /// A map for the projections of views, which lives as long as the
    /// tests' process.
    fn map() -> mln_map {
        static MAP: std::sync::OnceLock<mln_map> = std::sync::OnceLock::new();
        *MAP.get_or_init(|| {
            crate::map::tests::create_map(crate::runtime::tests::create(), &crate::map::tests::options(1.0))
        })
    }

    fn create(view: &mln_map_view) -> mln_map_projection {
        let mut projection = handles::NULL;
        // SAFETY: locals, and a null diagnostic.
        let status = unsafe { mln_map_projection_create(map(), view, &raw mut projection, NULL_DIAGNOSTIC) };
        assert_eq!(status, MLN_STATUS_OK);
        projection
    }

    fn pixel(projection: mln_map_projection, latitude: f64, longitude: f64) -> mln_screen_point {
        let mut point = mln_screen_point { x: -1.0, y: -1.0 };
        let coordinate = mln_lat_lng { latitude, longitude };
        // SAFETY: a local output and a null diagnostic.
        let status =
            unsafe { mln_map_projection_pixel_for_lat_lng(projection, coordinate, &raw mut point, NULL_DIAGNOSTIC) };
        assert_eq!(status, MLN_STATUS_OK);
        point
    }

    fn camera(projection: mln_map_projection) -> Result<mln_camera, mln_status> {
        let mut result = mln_map_projection_camera_result {
            size: size_of::<mln_map_projection_camera_result>() as u32,
            camera: view().camera,
        };
        // SAFETY: a local output and a null diagnostic.
        match unsafe { mln_map_projection_get_camera(projection, &raw mut result, NULL_DIAGNOSTIC) } {
            MLN_STATUS_OK => Ok(result.camera),
            status => Err(status),
        }
    }

    fn camera_options(fields: u32) -> mln_camera_options {
        mln_camera_options {
            size: size_of::<mln_camera_options>() as u32,
            fields,
            center: mln_lat_lng { latitude: 20.0, longitude: 40.0 },
            center_altitude: 0.0,
            padding: NO_INSETS,
            anchor: mln_screen_point { x: 0.0, y: 0.0 },
            zoom: 24.0,
            bearing: 0.0,
            pitch: 70.0,
            roll: 0.0,
            field_of_view: 0.0,
        }
    }

    #[test]
    fn conversions_agree_singly_and_in_batches_and_invert() {
        let projection = create(&view());
        let center = pixel(projection, 0.0, 0.0);
        assert_abs_diff_eq!(center.x, 100.0, epsilon = 1e-6);
        assert_abs_diff_eq!(center.y, 50.0, epsilon = 1e-6);
        let north_east = pixel(projection, 10.0, 20.0);
        assert!(north_east.x > center.x && north_east.y < center.y);

        let coordinates =
            [mln_lat_lng { latitude: 0.0, longitude: 0.0 }, mln_lat_lng { latitude: 10.0, longitude: 20.0 }];
        let mut points = [mln_screen_point { x: 0.0, y: 0.0 }; 2];
        let mut back = [mln_lat_lng { latitude: 0.0, longitude: 0.0 }; 2];
        // SAFETY: local arrays of the counts passed, and null diagnostics.
        unsafe {
            let status = mln_map_projection_pixels_for_lat_lngs(
                projection,
                coordinates.as_ptr(),
                2,
                points.as_mut_ptr(),
                NULL_DIAGNOSTIC,
            );
            assert_eq!(status, MLN_STATUS_OK);
            let status = mln_map_projection_lat_lngs_for_pixels(
                projection,
                points.as_ptr(),
                2,
                back.as_mut_ptr(),
                NULL_DIAGNOSTIC,
            );
            assert_eq!(status, MLN_STATUS_OK);
        }
        assert_eq!((points[1].x, points[1].y), (north_east.x, north_east.y));
        assert_abs_diff_eq!(back[1].latitude, 10.0, epsilon = 1e-9);
        assert_abs_diff_eq!(back[1].longitude, 20.0, epsilon = 1e-9);

        // Empty batches take null arrays.
        // SAFETY: null arrays with a zero count.
        unsafe {
            let status = mln_map_projection_pixels_for_lat_lngs(
                projection,
                core::ptr::null(),
                0,
                core::ptr::null_mut(),
                NULL_DIAGNOSTIC,
            );
            assert_eq!(status, MLN_STATUS_OK);
            let status = mln_map_projection_lat_lngs_for_pixels_unwrapped(
                projection,
                core::ptr::null(),
                0,
                core::ptr::null_mut(),
                NULL_DIAGNOSTIC,
            );
            assert_eq!(status, MLN_STATUS_OK);
        }
        mln_map_projection_release(projection);
    }

    #[test]
    fn unwrapped_conversion_keeps_the_world_copy() {
        let mut far_east = view();
        far_east.camera.center.longitude = 540.0;
        let projection = create(&far_east);
        let mut wrapped = mln_lat_lng { latitude: 0.0, longitude: 0.0 };
        let mut unwrapped = wrapped;
        let center = mln_screen_point { x: 100.0, y: 50.0 };
        // SAFETY: local outputs and null diagnostics.
        unsafe {
            let status = mln_map_projection_lat_lng_for_pixel(projection, center, &raw mut wrapped, NULL_DIAGNOSTIC);
            assert_eq!(status, MLN_STATUS_OK);
            let status =
                mln_map_projection_lat_lng_for_pixel_unwrapped(projection, center, &raw mut unwrapped, NULL_DIAGNOSTIC);
            assert_eq!(status, MLN_STATUS_OK);
        }
        assert_abs_diff_eq!(wrapped.longitude.abs(), 180.0, epsilon = 1e-6);
        assert_abs_diff_eq!(unwrapped.longitude, 540.0, epsilon = 1e-6);
        assert_abs_diff_eq!(camera(projection).unwrap().center.longitude, 540.0, epsilon = 1e-6);
        mln_map_projection_release(projection);
    }

    #[test]
    fn creation_rejects_invalid_views() {
        /// A case's name, how it breaks a valid view, and what the
        /// diagnostic then says.
        type InvalidView = (&'static str, fn(&mut mln_map_view), &'static str);
        let cases: [InvalidView; 12] = [
            ("undersized", |view| view.size -= 1, "size"),
            ("past the pole", |view| view.camera.center.latitude = 90.5, "within [-90, 90]"),
            ("negative padding", |view| view.camera.padding.left = -1.0, "padding"),
            ("NaN bearing", |view| view.camera.bearing = f64::NAN, "finite"),
            ("zoom past the limit", |view| view.camera.zoom = 26.0, "limits"),
            ("zero width", |view| view.extent.width = 0, "extent"),
            ("zero scale factor", |view| view.extent.scale_factor = 0.0, "extent"),
            ("infinite skew", |view| view.projection_mode.x_skew = f64::INFINITY, "skews"),
            ("negative frustum offset", |view| view.viewport.frustum_offset.top = -1.0, "frustum offset"),
            ("unknown orientation", |view| view.viewport.north_orientation = 9, "north_orientation"),
            ("unknown projection type", |view| view.projection.to = 9, "projection types"),
            (
                "NaN projection transition",
                |view| {
                    view.projection.to = MLN_PROJECTION_TYPE_VERTICAL_PERSPECTIVE;
                    view.projection.transition = f64::NAN;
                },
                "projection transition",
            ),
        ];
        for (name, change, expected) in cases {
            let mut view = view();
            change(&mut view);
            let mut out = diagnostic();
            let mut projection = handles::NULL;
            // SAFETY: locals.
            let status =
                unsafe { mln_map_projection_create(map(), &raw const view, &raw mut projection, &raw mut *out) };
            assert_eq!(status, MLN_STATUS_INVALID_ARGUMENT, "{name}");
            assert!(message(&out).contains(expected), "{name}: {}", message(&out));
            assert_eq!(projection, handles::NULL);
        }
        let mut occupied = 1;
        // SAFETY: locals, and null pointers.
        unsafe {
            assert_eq!(
                mln_map_projection_create(map(), &view(), &raw mut occupied, NULL_DIAGNOSTIC),
                MLN_STATUS_INVALID_ARGUMENT
            );
            assert_eq!(occupied, 1);
            let mut unmade = handles::NULL;
            let status = mln_map_projection_create(handles::NULL, &view(), &raw mut unmade, NULL_DIAGNOSTIC);
            assert_eq!(status, MLN_STATUS_INVALID_ARGUMENT);
            assert_eq!(unmade, handles::NULL);
        }
    }

    fn occluded(projection: mln_map_projection, latitude: f64, longitude: f64) -> bool {
        let mut occluded = false;
        let coordinate = mln_lat_lng { latitude, longitude };
        // SAFETY: a local output and a null diagnostic.
        let status = unsafe {
            mln_map_projection_is_location_occluded(projection, coordinate, &raw mut occluded, NULL_DIAGNOSTIC)
        };
        assert_eq!(status, MLN_STATUS_OK);
        occluded
    }

    #[test]
    fn a_globe_view_hides_the_far_side() {
        let mercator = create(&view());
        let mut globe = view();
        globe.projection = mln_projection_definition {
            from: MLN_PROJECTION_TYPE_GLOBE,
            to: MLN_PROJECTION_TYPE_GLOBE,
            transition: 1.0,
        };
        let globe = create(&globe);
        assert!(!occluded(mercator, 0.0, 180.0));
        assert!(occluded(globe, 0.0, 180.0));
        assert!(!occluded(globe, 10.0, 20.0));
        // The globe curves away from the center, so a point off the center
        // lands nearer to it than on Mercator.
        let (flat, round) = (pixel(mercator, 0.0, 60.0), pixel(globe, 0.0, 60.0));
        assert!(round.x < flat.x, "{flat:?} {round:?}");
        assert_abs_diff_eq!(round.y, flat.y, epsilon = 1e-6);

        // Halfway to the globe draws part of it, and a transition past either
        // end holds there.
        let mut halfway = view();
        halfway.projection = mln_projection_definition {
            from: MLN_PROJECTION_TYPE_MERCATOR,
            to: MLN_PROJECTION_TYPE_VERTICAL_PERSPECTIVE,
            transition: 0.5,
        };
        let halfway_projection = create(&halfway);
        assert!(occluded(halfway_projection, 0.0, 180.0));
        halfway.projection.transition = -2.0;
        let held = create(&halfway);
        assert!(!occluded(held, 0.0, 180.0));

        let mut unchanged = true;
        let past_the_pole = mln_lat_lng { latitude: 91.0, longitude: 0.0 };
        // SAFETY: locals, nulls and null diagnostics.
        unsafe {
            let status =
                mln_map_projection_is_location_occluded(globe, past_the_pole, &raw mut unchanged, NULL_DIAGNOSTIC);
            assert_eq!(status, MLN_STATUS_INVALID_ARGUMENT);
            let origin = mln_lat_lng { latitude: 0.0, longitude: 0.0 };
            let status = mln_map_projection_is_location_occluded(globe, origin, core::ptr::null_mut(), NULL_DIAGNOSTIC);
            assert_eq!(status, MLN_STATUS_INVALID_ARGUMENT);
            let status =
                mln_map_projection_is_location_occluded(handles::NULL, origin, &raw mut unchanged, NULL_DIAGNOSTIC);
            assert_eq!(status, MLN_STATUS_INVALID_ARGUMENT);
        }
        assert!(unchanged);
        for projection in [mercator, globe, halfway_projection, held] {
            mln_map_projection_release(projection);
        }
    }

    #[test]
    fn the_camera_moves_without_the_maps_constraints() {
        let projection = create(&view());
        let options = camera_options(MLN_CAMERA_OPTION_CENTER | MLN_CAMERA_OPTION_ZOOM | MLN_CAMERA_OPTION_PITCH);
        // SAFETY: a local camera and a null diagnostic.
        assert_eq!(
            unsafe { mln_map_projection_set_camera(projection, &raw const options, NULL_DIAGNOSTIC) },
            MLN_STATUS_OK
        );
        let moved = camera(projection).unwrap();
        assert_abs_diff_eq!(moved.zoom, 24.0, epsilon = 1e-9);
        assert_abs_diff_eq!(moved.pitch, 70.0, epsilon = 1e-9);
        assert_abs_diff_eq!(moved.center.latitude, 20.0, epsilon = 1e-7);
        assert_abs_diff_eq!(moved.center.longitude, 40.0, epsilon = 1e-7);

        let mut meters = -1.0;
        // SAFETY: a local output and a null diagnostic.
        unsafe {
            let status =
                mln_map_projection_meters_per_pixel_at_latitude(projection, 0.0, &raw mut meters, NULL_DIAGNOSTIC);
            assert_eq!(status, MLN_STATUS_OK);
            assert_abs_diff_eq!(meters, Projection::meters_per_pixel_at_latitude(0.0, 24.0), epsilon = 1e-12);
            let status =
                mln_map_projection_meters_per_pixel_at_latitude(projection, f64::NAN, &raw mut meters, NULL_DIAGNOSTIC);
            assert_eq!(status, MLN_STATUS_INVALID_ARGUMENT);
        }

        let invalid = mln_camera_options { zoom: f64::NAN, ..camera_options(MLN_CAMERA_OPTION_ZOOM) };
        // SAFETY: a local camera and a null diagnostic.
        assert_eq!(
            unsafe { mln_map_projection_set_camera(projection, &raw const invalid, NULL_DIAGNOSTIC) },
            MLN_STATUS_INVALID_ARGUMENT
        );
        assert_eq!(camera(projection).unwrap().zoom, moved.zoom);
        let small = mln_camera_options { size: options.size - 1, ..options };
        // SAFETY: as above.
        assert_eq!(
            unsafe { mln_map_projection_set_camera(projection, &raw const small, NULL_DIAGNOSTIC) },
            MLN_STATUS_INVALID_ARGUMENT
        );
        mln_map_projection_release(projection);
    }

    #[test]
    fn invalid_inputs_leave_the_outputs_alone() {
        let projection = create(&view());
        let mut point = mln_screen_point { x: -1.0, y: -2.0 };
        let mut coordinate = mln_lat_lng { latitude: -1.0, longitude: -2.0 };
        let coordinates =
            [mln_lat_lng { latitude: 0.0, longitude: 0.0 }, mln_lat_lng { latitude: 91.0, longitude: 0.0 }];
        let mut points = [mln_screen_point { x: -1.0, y: -2.0 }; 2];
        // SAFETY: locals, nulls and null diagnostics.
        unsafe {
            let status =
                mln_map_projection_pixel_for_lat_lng(projection, coordinates[1], &raw mut point, NULL_DIAGNOSTIC);
            assert_eq!(status, MLN_STATUS_INVALID_ARGUMENT);
            let nan = mln_screen_point { x: 0.0, y: f64::NAN };
            let status = mln_map_projection_lat_lng_for_pixel(projection, nan, &raw mut coordinate, NULL_DIAGNOSTIC);
            assert_eq!(status, MLN_STATUS_INVALID_ARGUMENT);
            let status =
                mln_map_projection_lat_lng_for_pixel(projection, point, core::ptr::null_mut(), NULL_DIAGNOSTIC);
            assert_eq!(status, MLN_STATUS_INVALID_ARGUMENT);
            let status = mln_map_projection_pixels_for_lat_lngs(
                projection,
                coordinates.as_ptr(),
                2,
                points.as_mut_ptr(),
                NULL_DIAGNOSTIC,
            );
            assert_eq!(status, MLN_STATUS_INVALID_ARGUMENT);
            let status = mln_map_projection_pixels_for_lat_lngs(
                handles::NULL,
                coordinates.as_ptr(),
                1,
                points.as_mut_ptr(),
                NULL_DIAGNOSTIC,
            );
            assert_eq!(status, MLN_STATUS_INVALID_ARGUMENT);
        }
        assert_eq!((point.x, point.y), (-1.0, -2.0));
        assert_eq!((coordinate.latitude, coordinate.longitude), (-1.0, -2.0));
        assert!(points.iter().all(|point| (point.x, point.y) == (-1.0, -2.0)));
        mln_map_projection_release(projection);
    }

    fn terrain_elevation(
        projection: mln_map_projection,
        coordinate: mln_lat_lng,
        result: &mut mln_map_projection_terrain_elevation_result,
    ) -> mln_status {
        // SAFETY: a local output and a null diagnostic.
        unsafe { mln_map_projection_get_terrain_elevation(projection, coordinate, result, NULL_DIAGNOSTIC) }
    }

    fn elevation_result() -> mln_map_projection_terrain_elevation_result {
        mln_map_projection_terrain_elevation_result {
            size: size_of::<mln_map_projection_terrain_elevation_result>() as u32,
            has_elevation: true,
            elevation_meters: -1.0,
        }
    }

    /// A projection without a view converts for the map's current view, as
    /// one of its snapshot's view does; without terrain it has no ground to
    /// read. It outlives the map, which it needs to be created.
    #[test]
    fn a_projection_without_a_view_converts_for_the_maps_view() {
        use crate::map::tests::{create_map, options, release_map};
        use crate::runtime::tests::{create as create_runtime, release as release_runtime};

        let runtime = create_runtime();
        let map = create_map(runtime, &options(1.0));
        let mut from_map = handles::NULL;
        // SAFETY: a local output and a null diagnostic.
        let status = unsafe { mln_map_projection_create(map, core::ptr::null(), &raw mut from_map, NULL_DIAGNOSTIC) };
        assert_eq!(status, MLN_STATUS_OK);
        // SAFETY: zeros are a valid snapshot to overwrite.
        let mut snapshot: crate::generated::types::mln_map_snapshot = unsafe { core::mem::zeroed() };
        snapshot.size = size_of_val(&snapshot) as u32;
        // SAFETY: a local snapshot.
        let status = unsafe { crate::map::mln_map_get_snapshot(map, &raw mut snapshot, NULL_DIAGNOSTIC) };
        assert_eq!(status, MLN_STATUS_OK);
        let mut from_view = handles::NULL;
        // SAFETY: locals, and a null diagnostic.
        let status =
            unsafe { mln_map_projection_create(map, &raw const snapshot.view, &raw mut from_view, NULL_DIAGNOSTIC) };
        assert_eq!(status, MLN_STATUS_OK);
        for (latitude, longitude) in [(0.0, 0.0), (10.0, 20.0), (-30.0, -100.0)] {
            let (expected, actual) = (pixel(from_view, latitude, longitude), pixel(from_map, latitude, longitude));
            assert_abs_diff_eq!(expected.x, actual.x, epsilon = 1e-9);
            assert_abs_diff_eq!(expected.y, actual.y, epsilon = 1e-9);
        }
        let mut result = elevation_result();
        let origin = mln_lat_lng { latitude: 0.0, longitude: 0.0 };
        assert_eq!(terrain_elevation(from_map, origin, &mut result), MLN_STATUS_OK);
        assert!(!result.has_elevation);
        assert_eq!(result.elevation_meters, 0.0);

        release_map(map);
        release_runtime(runtime);
        assert_eq!(camera(from_map).map(|camera| camera.zoom), Ok(snapshot.view.camera.zoom));
        let mut after = handles::NULL;
        for view in [core::ptr::null(), &raw const snapshot.view] {
            // SAFETY: locals, and a null diagnostic.
            let status = unsafe { mln_map_projection_create(map, view, &raw mut after, NULL_DIAGNOSTIC) };
            assert_eq!(status, MLN_STATUS_INVALID_STATE);
        }
        assert_eq!(after, handles::NULL);
        mln_map_projection_release(from_map);
        mln_map_projection_release(from_view);
    }

    #[test]
    fn a_terrain_elevation_checks_its_inputs() {
        let projection = create(&view());
        let origin = mln_lat_lng { latitude: 0.0, longitude: 0.0 };
        let mut short = elevation_result();
        short.size -= 1;
        assert_eq!(terrain_elevation(projection, origin, &mut short), MLN_STATUS_INVALID_ARGUMENT);
        let past_the_pole = mln_lat_lng { latitude: 91.0, longitude: 0.0 };
        let mut kept = elevation_result();
        assert_eq!(terrain_elevation(projection, past_the_pole, &mut kept), MLN_STATUS_INVALID_ARGUMENT);
        // SAFETY: a null output and a null diagnostic.
        let status = unsafe {
            mln_map_projection_get_terrain_elevation(projection, origin, core::ptr::null_mut(), NULL_DIAGNOSTIC)
        };
        assert_eq!(status, MLN_STATUS_INVALID_ARGUMENT);
        assert!(kept.has_elevation && kept.elevation_meters == -1.0);
        mln_map_projection_release(projection);
        assert_eq!(terrain_elevation(projection, origin, &mut kept), MLN_STATUS_INVALID_STATE);
    }

    #[test]
    fn a_projection_works_and_releases_on_another_thread() {
        let projection = create(&view());
        let zoom = std::thread::spawn(move || {
            let zoom = camera(projection).map(|camera| camera.zoom);
            mln_map_projection_release(projection);
            zoom
        })
        .join()
        .unwrap();
        assert_eq!(zoom, Ok(2.0));
        assert_eq!(camera(projection).err(), Some(MLN_STATUS_INVALID_STATE));
        mln_map_projection_release(projection);
        mln_map_projection_release(handles::NULL);
    }

    #[test]
    fn projected_meters_round_trip_and_check_their_inputs() {
        let coordinate = mln_lat_lng { latitude: 37.7749, longitude: -122.4194 };
        let mut meters = mln_projected_meters { northing: -1.0, easting: -1.0 };
        let mut back = mln_lat_lng { latitude: -1.0, longitude: 0.0 };
        // SAFETY: locals, nulls and null diagnostics.
        unsafe {
            assert_eq!(mln_projected_meters_for_lat_lng(coordinate, &raw mut meters, NULL_DIAGNOSTIC), MLN_STATUS_OK);
            assert!(meters.northing > 0.0 && meters.easting < 0.0);
            assert_eq!(mln_lat_lng_for_projected_meters(meters, &raw mut back, NULL_DIAGNOSTIC), MLN_STATUS_OK);
            assert_abs_diff_eq!(back.latitude, coordinate.latitude, epsilon = 1e-9);
            assert_abs_diff_eq!(back.longitude, coordinate.longitude, epsilon = 1e-9);

            let north = mln_lat_lng { latitude: 90.5, longitude: 0.0 };
            let before = meters;
            let status = mln_projected_meters_for_lat_lng(north, &raw mut meters, NULL_DIAGNOSTIC);
            assert_eq!(status, MLN_STATUS_INVALID_ARGUMENT);
            assert_eq!(meters.northing, before.northing);
            let nan = mln_projected_meters { northing: f64::NAN, easting: 0.0 };
            assert_eq!(
                mln_lat_lng_for_projected_meters(nan, &raw mut back, NULL_DIAGNOSTIC),
                MLN_STATUS_INVALID_ARGUMENT
            );
            let status = mln_lat_lng_for_projected_meters(meters, core::ptr::null_mut(), NULL_DIAGNOSTIC);
            assert_eq!(status, MLN_STATUS_INVALID_ARGUMENT);
        }
    }

    /// On a map in a registered projection, a pixel spans the ground
    /// distance across 100 pixels over 100, as MapLibre GL JS's
    /// [scale control](https://github.com/maplibre/maplibre-gl-js/blob/8a0091c64a25265a5c3883aeedcea96687c00d52/src/ui/control/scale_control.ts#L109-L138)
    /// measures it: these numbers are its
    /// [`LngLat.distanceTo`](https://github.com/maplibre/maplibre-gl-js/blob/8a0091c64a25265a5c3883aeedcea96687c00d52/src/geo/lng_lat.ts#L133-L140)'s,
    /// where at zoom 2 the identity's 180 degrees are 2048 pixels.
    #[test]
    fn meters_per_pixel_follow_a_registered_projection() {
        use crate::map::mln_map_set_style_json;
        use crate::map::tests::{create_map, options, release_map, view};
        use crate::runtime::tests::{Waiter, create as create_runtime, release as release_runtime};

        let runtime = create_runtime();
        let map = create_map(runtime, &options(1.0));
        let styled = Waiter::new();
        let style =
            r#"{"version":8,"projection":{"type":"identity"},"center":[10,20],"zoom":2,"sources":{},"layers":[]}"#;
        // SAFETY: local arguments.
        unsafe { mln_map_set_style_json(map, view(style), &raw const styled.descriptor, NULL_DIAGNOSTIC) };
        assert_eq!(styled.status(), MLN_STATUS_OK);
        let mut projection = handles::NULL;
        // SAFETY: a local output and a null diagnostic.
        let status = unsafe { mln_map_projection_create(map, core::ptr::null(), &raw mut projection, NULL_DIAGNOSTIC) };
        assert_eq!(status, MLN_STATUS_OK);

        for (latitude, expected) in
            [(20.0, 9_182.565_332_549_524), (60.0, 4_882.907_974_674_727_5), (-85.0, 850.944_961_679_508_7)]
        {
            let mut meters = -1.0;
            // SAFETY: a local output and a null diagnostic.
            let status = unsafe {
                mln_map_projection_meters_per_pixel_at_latitude(projection, latitude, &raw mut meters, NULL_DIAGNOSTIC)
            };
            assert_eq!(status, MLN_STATUS_OK);
            assert_relative_eq!(meters, expected, max_relative = 1e-9);
        }

        mln_map_projection_release(projection);
        release_map(map);
        release_runtime(runtime);
    }

    /// A view that a map drew on the globe, kept until after the map's style
    /// switched to a registered projection, converts flat in that
    /// projection, as the header promises of any view: a degree of latitude
    /// at 20 N spans 2048 / 180 pixels at zoom 2, where the identity's 180
    /// degrees are 2048 pixels, about twice what it spans on the globe.
    #[test]
    fn a_globe_view_converts_flat_in_the_registered_projection_the_map_switched_to() {
        use crate::map::mln_map_set_style_json;
        use crate::map::tests::{create_map, options, release_map, view};
        use crate::runtime::tests::{Waiter, create as create_runtime, release as release_runtime};

        let runtime = create_runtime();
        let map = create_map(runtime, &options(1.0));
        let set_style = |projection: &str| {
            let styled = Waiter::new();
            let style = format!(
                r#"{{"version":8,"projection":{{"type":"{projection}"}},"center":[10,20],"zoom":2,"sources":{{}},"layers":[]}}"#
            );
            // SAFETY: local arguments.
            unsafe { mln_map_set_style_json(map, view(&style), &raw const styled.descriptor, NULL_DIAGNOSTIC) };
            assert_eq!(styled.status(), MLN_STATUS_OK);
        };
        let degree_of_latitude = |projection| pixel(projection, 21.0, 10.0).y - pixel(projection, 20.0, 10.0).y;
        set_style("globe");
        // SAFETY: zeros are a valid snapshot to overwrite.
        let mut snapshot: crate::generated::types::mln_map_snapshot = unsafe { core::mem::zeroed() };
        snapshot.size = size_of_val(&snapshot) as u32;
        // SAFETY: a local snapshot.
        let status = unsafe { crate::map::mln_map_get_snapshot(map, &raw mut snapshot, NULL_DIAGNOSTIC) };
        assert_eq!(status, MLN_STATUS_OK);
        assert_eq!(snapshot.view.projection.to, MLN_PROJECTION_TYPE_VERTICAL_PERSPECTIVE);
        let mut on_the_globe = handles::NULL;
        // SAFETY: locals, and a null diagnostic.
        let status =
            unsafe { mln_map_projection_create(map, &raw const snapshot.view, &raw mut on_the_globe, NULL_DIAGNOSTIC) };
        assert_eq!(status, MLN_STATUS_OK);
        assert!(degree_of_latitude(on_the_globe).abs() < 7.0);

        set_style("identity");
        let mut flat = handles::NULL;
        // SAFETY: locals, and a null diagnostic.
        let status =
            unsafe { mln_map_projection_create(map, &raw const snapshot.view, &raw mut flat, NULL_DIAGNOSTIC) };
        assert_eq!(status, MLN_STATUS_OK);
        assert_relative_eq!(degree_of_latitude(flat).abs(), 2048.0 / 180.0, max_relative = 1e-6);

        mln_map_projection_release(on_the_globe);
        mln_map_projection_release(flat);
        release_map(map);
        release_runtime(runtime);
    }
}
