//! `plugin_projection.h`: native C ABI for registering custom planar CRS
//! projections on an `mln_registry_builder`.

use core::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use mln_style::crs::{Crs, CrsBounds, CrsConverter, CrsLatLng, CrsPoint, DistanceMetric, TileMatrixSet};
use mln_style::error::ErrorKind;
use mln_style::expression::functions::RegisterError;

use crate::abi::{Fields, read_sized};
use crate::callback::UserData;
use crate::error::Error;
use crate::generated::abi::KNOWN_PLUGIN_PROJECTION_OPTION_FIELDS;
use crate::generated::types::{
    MLN_PLUGIN_DISTANCE_METRIC_PLANAR, MLN_PLUGIN_DISTANCE_METRIC_SPHERICAL,
    MLN_PLUGIN_PROJECTION_OPTION_DISTANCE_METRIC, MLN_PLUGIN_PROJECTION_OPTION_METERS_PER_UNIT,
    MLN_PLUGIN_PROJECTION_OPTION_VALID_BOUNDS, MLN_PLUGIN_PROJECTION_OPTION_WRAPS, mln_crs_point, mln_diagnostic,
    mln_lat_lng, mln_plugin_projection_desc, mln_plugin_projection_forward_fn, mln_plugin_projection_inverse_fn,
    mln_registry_builder, mln_status, mln_user_data_release,
};
use crate::{buffer, process_exit, registry};

type ForwardFn = unsafe extern "C" fn(*mut c_void, *const mln_lat_lng, *mut mln_crs_point, usize);
type InverseFn = unsafe extern "C" fn(*mut c_void, *const mln_crs_point, *mut mln_lat_lng, usize);

/// Shared ownership of a C projection registration's `user_data` and
/// `release_user_data`. `release_user_data` runs once on drop iff `accept()`
/// was called (i.e. registration succeeded).
struct ProjectionRegistration {
    forward: ForwardFn,
    inverse: InverseFn,
    user_data: UserData,
    release_user_data: mln_user_data_release,
    accepted: AtomicBool,
}

impl ProjectionRegistration {
    fn new(
        forward: mln_plugin_projection_forward_fn,
        inverse: mln_plugin_projection_inverse_fn,
        user_data: *mut c_void,
        release_user_data: mln_user_data_release,
    ) -> Result<Self, Error> {
        let forward = forward.ok_or_else(|| Error::invalid_argument("desc.forward must not be null"))?;
        let inverse = inverse.ok_or_else(|| Error::invalid_argument("desc.inverse must not be null"))?;
        Ok(Self {
            forward,
            inverse,
            user_data: UserData::new(user_data),
            release_user_data,
            accepted: AtomicBool::new(false),
        })
    }

    fn accept(&self) {
        self.accepted.store(true, Ordering::Release);
    }
}

impl Drop for ProjectionRegistration {
    fn drop(&mut self) {
        if !self.accepted.load(Ordering::Acquire) || process_exit::exiting() {
            return;
        }
        if let Some(release) = self.release_user_data {
            // SAFETY: caller's contract; runs once after all Arc owners drop.
            unsafe { release(self.user_data.get()) };
        }
    }
}

struct CProjectionConverter {
    registration: Arc<ProjectionRegistration>,
}

const BATCH_CHUNK: usize = 64;

impl CrsConverter for CProjectionConverter {
    fn forward(&self, coords: &[CrsLatLng], out: &mut [CrsPoint]) {
        let len = coords.len().min(out.len());
        if len == 0 {
            return;
        }
        if process_exit::exiting() {
            out[..len].fill(CrsPoint::INVALID);
            return;
        }
        let mut raw_in = [mln_lat_lng { latitude: 0.0, longitude: 0.0 }; BATCH_CHUNK];
        let mut raw_out = [mln_crs_point { x: f64::NAN, y: f64::NAN }; BATCH_CHUNK];
        for (src_chunk, dst_chunk) in coords[..len].chunks(BATCH_CHUNK).zip(out[..len].chunks_mut(BATCH_CHUNK)) {
            let n = src_chunk.len();
            for (dst, src) in raw_in[..n].iter_mut().zip(src_chunk) {
                *dst = mln_lat_lng { latitude: src.latitude, longitude: src.longitude };
            }
            raw_out[..n].fill(mln_crs_point { x: f64::NAN, y: f64::NAN });
            // SAFETY: `raw_in` and `raw_out` have length `n` and live across this
            // synchronous callback; `registration` keeps `user_data` alive.
            unsafe {
                (self.registration.forward)(
                    self.registration.user_data.get(),
                    raw_in.as_ptr(),
                    raw_out.as_mut_ptr(),
                    n,
                );
            }
            for (dst, src) in dst_chunk.iter_mut().zip(&raw_out[..n]) {
                *dst = CrsPoint::new(src.x, src.y);
            }
        }
    }

    fn inverse(&self, points: &[CrsPoint], out: &mut [CrsLatLng]) {
        let len = points.len().min(out.len());
        if len == 0 {
            return;
        }
        if process_exit::exiting() {
            out[..len].fill(CrsLatLng::INVALID);
            return;
        }
        let mut raw_in = [mln_crs_point { x: 0.0, y: 0.0 }; BATCH_CHUNK];
        let mut raw_out = [mln_lat_lng { latitude: f64::NAN, longitude: f64::NAN }; BATCH_CHUNK];
        for (src_chunk, dst_chunk) in points[..len].chunks(BATCH_CHUNK).zip(out[..len].chunks_mut(BATCH_CHUNK)) {
            let n = src_chunk.len();
            for (dst, src) in raw_in[..n].iter_mut().zip(src_chunk) {
                *dst = mln_crs_point { x: src.x, y: src.y };
            }
            raw_out[..n].fill(mln_lat_lng { latitude: f64::NAN, longitude: f64::NAN });
            // SAFETY: `raw_in` and `raw_out` have length `n` and live across this
            // synchronous callback; `registration` keeps `user_data` alive.
            unsafe {
                (self.registration.inverse)(
                    self.registration.user_data.get(),
                    raw_in.as_ptr(),
                    raw_out.as_mut_ptr(),
                    n,
                );
            }
            for (dst, src) in dst_chunk.iter_mut().zip(&raw_out[..n]) {
                *dst = CrsLatLng::new(src.latitude, src.longitude);
            }
        }
    }
}

fn map_register_error(err: RegisterError) -> Error {
    match err {
        RegisterError::Duplicate(name) => {
            Error::new(ErrorKind::AlreadyExists, format!("projection '{name}' is already registered"))
        }
        other => Error::invalid_argument(other.to_string()),
    }
}

/// `mln_registry_builder_register_projection()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_registry_builder_register_projection(
    builder: mln_registry_builder,
    desc: *const mln_plugin_projection_desc,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, non_null(desc), {
        // SAFETY: non-null, and caller's contract.
        let desc = unsafe { read_sized(desc) }?;
        // SAFETY: caller's contract.
        let name = unsafe { buffer::text(desc.name, "desc.name") }?;
        let fields = Fields::new(desc.fields, KNOWN_PLUGIN_PROJECTION_OPTION_FIELDS, "desc.fields")?;
        let registration =
            Arc::new(ProjectionRegistration::new(desc.forward, desc.inverse, desc.user_data, desc.release_user_data)?);

        let tile_matrix_set = TileMatrixSet::new(
            CrsPoint::new(desc.tile_matrix_set.origin.x, desc.tile_matrix_set.origin.y),
            desc.tile_matrix_set.extent_at_zoom0,
        );
        let valid_bounds = if fields.has(MLN_PLUGIN_PROJECTION_OPTION_VALID_BOUNDS) {
            CrsBounds::new(
                CrsPoint::new(desc.valid_bounds.min.x, desc.valid_bounds.min.y),
                CrsPoint::new(desc.valid_bounds.max.x, desc.valid_bounds.max.y),
            )
        } else {
            tile_matrix_set.full_bounds()
        };
        let meters_per_unit =
            if fields.has(MLN_PLUGIN_PROJECTION_OPTION_METERS_PER_UNIT) { desc.meters_per_unit } else { 1.0 };
        let wraps = fields.has(MLN_PLUGIN_PROJECTION_OPTION_WRAPS) && desc.wraps;
        let distance_metric = if fields.has(MLN_PLUGIN_PROJECTION_OPTION_DISTANCE_METRIC) {
            match desc.distance_metric.kind {
                MLN_PLUGIN_DISTANCE_METRIC_SPHERICAL => {
                    DistanceMetric::Spherical { radius_m: desc.distance_metric.radius_m }
                }
                MLN_PLUGIN_DISTANCE_METRIC_PLANAR => DistanceMetric::Planar,
                other => {
                    return Err(Error::invalid_argument(format!("desc.distance_metric.kind ({other}) is unknown")));
                }
            }
        } else {
            DistanceMetric::EARTH
        };

        let crs = Crs {
            name: name.to_owned(),
            converter: Box::new(CProjectionConverter { registration: Arc::clone(&registration) }),
            tile_matrix_set,
            valid_bounds,
            latitude_range: [desc.south_latitude, desc.north_latitude],
            meters_per_unit,
            wraps,
            distance_metric,
        };

        registry::with_builder_and_keep_alive(builder, |builder, keep_alive| {
            builder.add_projection(crs).map_err(map_register_error)?;
            registration.accept();
            keep_alive.push(registration);
            Ok(())
        })
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;
    use crate::generated::types::{
        MLN_STATUS_ALREADY_EXISTS, MLN_STATUS_INVALID_ARGUMENT, MLN_STATUS_INVALID_STATE, MLN_STATUS_OK,
        mln_buffer_view, mln_crs_bounds, mln_plugin_distance_metric, mln_plugin_tile_matrix_set, mln_registry,
    };
    use crate::registry::{
        mln_registry_builder_build, mln_registry_builder_create, mln_registry_builder_release, mln_registry_release,
    };

    const NO_DIAG: *mut mln_diagnostic = core::ptr::null_mut();

    unsafe extern "C" fn identity_forward(
        _user_data: *mut c_void,
        coords: *const mln_lat_lng,
        out_points: *mut mln_crs_point,
        count: usize,
    ) {
        // SAFETY: `coords` and `out_points` each have `count` elements.
        let coords = unsafe { core::slice::from_raw_parts(coords, count) };
        // SAFETY: writable output slice of `count` elements.
        let out = unsafe { core::slice::from_raw_parts_mut(out_points, count) };
        for (dst, src) in out.iter_mut().zip(coords) {
            *dst = mln_crs_point { x: src.longitude, y: src.latitude };
        }
    }

    unsafe extern "C" fn identity_inverse(
        _user_data: *mut c_void,
        points: *const mln_crs_point,
        out_coords: *mut mln_lat_lng,
        count: usize,
    ) {
        // SAFETY: `points` and `out_coords` each have `count` elements.
        let points = unsafe { core::slice::from_raw_parts(points, count) };
        // SAFETY: writable output slice of `count` elements.
        let out = unsafe { core::slice::from_raw_parts_mut(out_coords, count) };
        for (dst, src) in out.iter_mut().zip(points) {
            *dst = mln_lat_lng { latitude: src.y, longitude: src.x };
        }
    }

    unsafe extern "C" fn count_release(user_data: *mut c_void) {
        // SAFETY: `user_data` is an `Arc::into_raw` of `AtomicUsize`.
        let counter = unsafe { Arc::from_raw(user_data.cast::<AtomicUsize>()) };
        counter.fetch_add(1, Ordering::SeqCst);
    }

    fn base_desc(name: &str, user_data: *mut c_void, release: mln_user_data_release) -> mln_plugin_projection_desc {
        mln_plugin_projection_desc {
            size: size_of::<mln_plugin_projection_desc>() as u32,
            name: mln_buffer_view { data: name.as_ptr().cast(), size: name.len() },
            tile_matrix_set: mln_plugin_tile_matrix_set {
                origin: mln_crs_point { x: -90.0, y: 90.0 },
                extent_at_zoom0: 180.0,
            },
            south_latitude: -90.0,
            north_latitude: 90.0,
            fields: 0,
            valid_bounds: mln_crs_bounds {
                min: mln_crs_point { x: 0.0, y: 0.0 },
                max: mln_crs_point { x: 0.0, y: 0.0 },
            },
            meters_per_unit: 0.0,
            wraps: false,
            distance_metric: mln_plugin_distance_metric { kind: MLN_PLUGIN_DISTANCE_METRIC_SPHERICAL, radius_m: 0.0 },
            forward: Some(identity_forward),
            inverse: Some(identity_inverse),
            user_data,
            release_user_data: release,
        }
    }

    #[test]
    fn registers_converts_validates_and_releases_user_data() {
        let mut builder = crate::handles::NULL;
        // SAFETY: valid out pointer.
        assert_eq!(unsafe { mln_registry_builder_create(&raw mut builder, NO_DIAG) }, MLN_STATUS_OK);

        // Failed registration must not invoke `release_user_data`.
        let failed_drops = Arc::new(AtomicUsize::new(0));
        let failed_ptr = Arc::into_raw(Arc::clone(&failed_drops)).cast_mut().cast::<c_void>();
        let bad = base_desc("mercator", failed_ptr, Some(count_release));
        // SAFETY: valid builder and desc.
        assert_eq!(
            unsafe { mln_registry_builder_register_projection(builder, &raw const bad, NO_DIAG) },
            MLN_STATUS_INVALID_ARGUMENT
        );
        assert_eq!(failed_drops.load(Ordering::SeqCst), 0);
        // Reclaim ownership since registration failed.
        // SAFETY: matches `Arc::into_raw` above.
        drop(unsafe { Arc::from_raw(failed_ptr.cast::<AtomicUsize>()) });

        // Successful registration with optional fields.
        let drops = Arc::new(AtomicUsize::new(0));
        let ptr = Arc::into_raw(Arc::clone(&drops)).cast_mut().cast::<c_void>();
        let mut desc = base_desc("org.maplibre.test-planar", ptr, Some(count_release));
        desc.fields = MLN_PLUGIN_PROJECTION_OPTION_METERS_PER_UNIT | MLN_PLUGIN_PROJECTION_OPTION_DISTANCE_METRIC;
        desc.meters_per_unit = 0.3048;
        desc.distance_metric = mln_plugin_distance_metric { kind: MLN_PLUGIN_DISTANCE_METRIC_PLANAR, radius_m: 0.0 };
        // SAFETY: valid builder and desc.
        assert_eq!(
            unsafe { mln_registry_builder_register_projection(builder, &raw const desc, NO_DIAG) },
            MLN_STATUS_OK
        );

        // Duplicate name rejected without calling release.
        let dup = base_desc("org.maplibre.test-planar", core::ptr::null_mut(), None);
        // SAFETY: valid builder and desc.
        assert_eq!(
            unsafe { mln_registry_builder_register_projection(builder, &raw const dup, NO_DIAG) },
            MLN_STATUS_ALREADY_EXISTS
        );

        let mut reg: mln_registry = crate::handles::NULL;
        // SAFETY: valid builder and out handle.
        assert_eq!(unsafe { mln_registry_builder_build(builder, &raw mut reg, NO_DIAG) }, MLN_STATUS_OK);
        // Registering on built builder returns INVALID_STATE.
        let after = base_desc("org.maplibre.other", core::ptr::null_mut(), None);
        // SAFETY: valid built builder.
        assert_eq!(
            unsafe { mln_registry_builder_register_projection(builder, &raw const after, NO_DIAG) },
            MLN_STATUS_INVALID_STATE
        );

        // Verify conversion through built registry.
        {
            let entry = registry::resolve(reg).unwrap();
            let world = entry.registry.style().projection("org.maplibre.test-planar").expect("registered");
            assert_eq!(world.meters_per_unit(), 0.3048);
            assert_eq!(world.distance_metric(), DistanceMetric::Planar);
            let p = world.world_from_lat_lng(&mln_style::geo::LatLng::new(45.0, 45.0).unwrap());
            assert_eq!((p.x, p.y), (0.75, 0.25));
            let back = world.lat_lng_from_world(&p).unwrap();
            assert_eq!((back.latitude(), back.longitude()), (45.0, 45.0));
        }

        // SAFETY: valid handles.
        unsafe {
            mln_registry_builder_release(builder);
            assert_eq!(drops.load(Ordering::SeqCst), 0);
            mln_registry_release(reg);
        }
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }
}
