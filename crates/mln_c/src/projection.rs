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
    use approx::assert_relative_eq;

    use super::*;
    use crate::generated::types::MLN_STATUS_OK;
    use crate::map::mln_map_set_style_json;
    use crate::map::tests::{create_map, options, release_map, view};
    use crate::runtime::tests::{Waiter, create, release};

    const NULL_DIAGNOSTIC: *mut mln_diagnostic = core::ptr::null_mut();

    fn pixel(projection: mln_map_projection, latitude: f64, longitude: f64) -> mln_screen_point {
        let mut point = mln_screen_point { x: -1.0, y: -1.0 };
        let coordinate = mln_lat_lng { latitude, longitude };
        // SAFETY: a local output and a null diagnostic.
        let status =
            unsafe { mln_map_projection_pixel_for_lat_lng(projection, coordinate, &raw mut point, NULL_DIAGNOSTIC) };
        assert_eq!(status, MLN_STATUS_OK);
        point
    }

    /// A view that a map drew on the globe, kept until after the map's style
    /// switched to a registered projection, converts flat in that
    /// projection, as the header promises of any view: a degree of latitude
    /// at 20 N spans 2048 / 180 pixels at zoom 2, where the identity's 180
    /// degrees are 2048 pixels, about twice what it spans on the globe.
    #[test]
    fn a_globe_view_converts_flat_in_the_registered_projection_the_map_switched_to() {
        let runtime = create();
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
        release(runtime);
    }
}
