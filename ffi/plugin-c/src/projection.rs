//! C ABI `ProjectionPlugin` registration over `plugin_projection.h`.

use core::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};

use mln_plugin::{CrsBounds, CrsPoint, DistanceMetric, LatLng, ProjectionPlugin, Result, TileMatrixSet};

use crate::convert::{
    check_diagnostic, crs_bounds_to_raw, crs_point_from_raw, crs_point_to_raw, lat_lng_from_raw, lat_lng_to_raw,
    new_diagnostic,
};
use crate::sys;

struct OwnedDesc {
    name: String,
    tile_matrix_set: TileMatrixSet,
    valid_bounds: CrsBounds,
    latitude_range: [f64; 2],
    meters_per_unit: f64,
    wraps: bool,
    distance_metric: DistanceMetric,
}

/// Registers a [`ProjectionPlugin`] on `builder`.
pub(crate) fn register_projection<P: ProjectionPlugin>(builder: sys::mln_registry_builder, plugin: P) -> Result<()> {
    let owned = {
        let desc = plugin.desc();
        OwnedDesc {
            name: desc.name.to_owned(),
            tile_matrix_set: desc.tile_matrix_set,
            valid_bounds: desc.valid_bounds,
            latitude_range: desc.latitude_range,
            meters_per_unit: desc.meters_per_unit,
            wraps: desc.wraps,
            distance_metric: desc.distance_metric,
        }
    };

    let raw_metric = match owned.distance_metric {
        DistanceMetric::Spherical { radius_m } => {
            sys::mln_plugin_distance_metric { kind: sys::MLN_PLUGIN_DISTANCE_METRIC_SPHERICAL, radius_m }
        }
        DistanceMetric::Planar => {
            sys::mln_plugin_distance_metric { kind: sys::MLN_PLUGIN_DISTANCE_METRIC_PLANAR, radius_m: 0.0 }
        }
    };

    let plugin_box = Box::new(plugin);
    let user_data = Box::into_raw(plugin_box).cast::<c_void>();
    let raw_desc = sys::mln_plugin_projection_desc {
        size: size_of::<sys::mln_plugin_projection_desc>() as u32,
        fields: sys::MLN_PLUGIN_PROJECTION_OPTION_VALID_BOUNDS
            | sys::MLN_PLUGIN_PROJECTION_OPTION_METERS_PER_UNIT
            | sys::MLN_PLUGIN_PROJECTION_OPTION_WRAPS
            | sys::MLN_PLUGIN_PROJECTION_OPTION_DISTANCE_METRIC,
        name: sys::mln_buffer_view::from_str(&owned.name),
        tile_matrix_set: sys::mln_plugin_tile_matrix_set {
            origin: crs_point_to_raw(owned.tile_matrix_set.origin),
            extent_at_zoom0: owned.tile_matrix_set.extent_at_zoom0,
        },
        south_latitude: owned.latitude_range[0],
        north_latitude: owned.latitude_range[1],
        valid_bounds: crs_bounds_to_raw(owned.valid_bounds),
        meters_per_unit: owned.meters_per_unit,
        wraps: owned.wraps,
        distance_metric: raw_metric,
        forward: Some(trampoline_forward::<P>),
        inverse: Some(trampoline_inverse::<P>),
        user_data,
        release_user_data: Some(trampoline_release::<P>),
    };

    let mut diag = new_diagnostic();
    // SAFETY: `builder` is valid, and `raw_desc` and `name` stay alive through
    // the call. On failure, the host does not invoke `release_user_data`, so we
    // reclaim `user_data`.
    let status = unsafe { sys::mln_registry_builder_register_projection(builder, &raw const raw_desc, &raw mut diag) };
    if status != sys::MLN_STATUS_OK {
        // SAFETY: Registration failed so the host never took ownership of `user_data`.
        drop(unsafe { Box::from_raw(user_data.cast::<P>()) });
        return check_diagnostic(status, &diag);
    }
    Ok(())
}

const BATCH_CHUNK: usize = 64;

unsafe extern "C" fn trampoline_forward<P: ProjectionPlugin>(
    user_data: *mut c_void,
    coords: *const sys::mln_lat_lng,
    out_points: *mut sys::mln_crs_point,
    count: usize,
) {
    if count == 0 || out_points.is_null() {
        return;
    }
    // SAFETY: Host provides `count` writable elements for this call.
    let out_raw = unsafe { core::slice::from_raw_parts_mut(out_points, count) };
    let invalid = sys::mln_crs_point { x: f64::NAN, y: f64::NAN };
    if user_data.is_null() || coords.is_null() {
        out_raw.fill(invalid);
        return;
    }
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `user_data` points to `P` alive until `trampoline_release`.
        let plugin = unsafe { &*user_data.cast::<P>() };
        // SAFETY: Host provides `count` readable elements for this call.
        let in_raw = unsafe { core::slice::from_raw_parts(coords, count) };
        let mut in_buf = [LatLng::INVALID; BATCH_CHUNK];
        let mut out_buf = [CrsPoint::INVALID; BATCH_CHUNK];
        for (src_chunk, dst_chunk) in in_raw.chunks(BATCH_CHUNK).zip(out_raw.chunks_mut(BATCH_CHUNK)) {
            let n = src_chunk.len();
            for (dst, &src) in in_buf[..n].iter_mut().zip(src_chunk) {
                *dst = lat_lng_from_raw(src);
            }
            out_buf[..n].fill(CrsPoint::INVALID);
            plugin.forward_batch(&in_buf[..n], &mut out_buf[..n]);
            for (dst, &src) in dst_chunk.iter_mut().zip(&out_buf[..n]) {
                *dst = crs_point_to_raw(src);
            }
        }
    }));
    if outcome.is_err() {
        out_raw.fill(invalid);
    }
}

unsafe extern "C" fn trampoline_inverse<P: ProjectionPlugin>(
    user_data: *mut c_void,
    points: *const sys::mln_crs_point,
    out_coords: *mut sys::mln_lat_lng,
    count: usize,
) {
    if count == 0 || out_coords.is_null() {
        return;
    }
    // SAFETY: Host provides `count` writable elements for this call.
    let out_raw = unsafe { core::slice::from_raw_parts_mut(out_coords, count) };
    let invalid = sys::mln_lat_lng { latitude: f64::NAN, longitude: f64::NAN };
    if user_data.is_null() || points.is_null() {
        out_raw.fill(invalid);
        return;
    }
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `user_data` points to `P` alive until `trampoline_release`.
        let plugin = unsafe { &*user_data.cast::<P>() };
        // SAFETY: Host provides `count` readable elements for this call.
        let in_raw = unsafe { core::slice::from_raw_parts(points, count) };
        let mut in_buf = [CrsPoint::INVALID; BATCH_CHUNK];
        let mut out_buf = [LatLng::INVALID; BATCH_CHUNK];
        for (src_chunk, dst_chunk) in in_raw.chunks(BATCH_CHUNK).zip(out_raw.chunks_mut(BATCH_CHUNK)) {
            let n = src_chunk.len();
            for (dst, &src) in in_buf[..n].iter_mut().zip(src_chunk) {
                *dst = crs_point_from_raw(src);
            }
            out_buf[..n].fill(LatLng::INVALID);
            plugin.inverse_batch(&in_buf[..n], &mut out_buf[..n]);
            for (dst, &src) in dst_chunk.iter_mut().zip(&out_buf[..n]) {
                *dst = lat_lng_to_raw(src);
            }
        }
    }));
    if outcome.is_err() {
        out_raw.fill(invalid);
    }
}

unsafe extern "C" fn trampoline_release<P: ProjectionPlugin>(user_data: *mut c_void) {
    if !user_data.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: Host invokes `release_user_data` once after every owner drops.
            drop(unsafe { Box::from_raw(user_data.cast::<P>()) });
        }));
    }
}
