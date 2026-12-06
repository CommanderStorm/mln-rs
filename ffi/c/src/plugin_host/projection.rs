//! Custom planar CRS projection registration and coordinate conversion
//! (`HOST_OP_REGISTER_PROJECTION`, `GUEST_OP_PROJECTION_FORWARD`,
//! `GUEST_OP_PROJECTION_INVERSE`).

use std::sync::Arc;

use mln_plugin_abi::json::{DistanceMetricJson, ProjectionDescJson};
use mln_plugin_abi::{GuestOp, decode_json, pod};
use mln_style::crs::{Crs, CrsBounds, CrsConverter, CrsLatLng, CrsPoint, DistanceMetric, TileMatrixSet};
use mln_style::error::ErrorKind;
use mln_style::expression::functions::RegisterError;

use crate::error::Error;
use crate::plugin_host::{
    GuestTarget, HandleOwner, HostReply, ScratchBuf, abi_error, next_handle, parse_registration_target,
    with_registration,
};
use crate::process_exit;

struct PluginProjectionConverter {
    registration_id: u64,
    target: Arc<GuestTarget>,
}

impl CrsConverter for PluginProjectionConverter {
    fn forward(&self, coords: &[CrsLatLng], out: &mut [CrsPoint]) {
        let len = coords.len().min(out.len());
        if len == 0 {
            return;
        }
        if process_exit::exiting() {
            out[..len].fill(CrsPoint::INVALID);
            return;
        }
        let mut payload = ScratchBuf::take();
        let buf = payload.vec_mut();
        buf.reserve(len * 16);
        for c in &coords[..len] {
            buf.extend_from_slice(&c.latitude.to_le_bytes());
            buf.extend_from_slice(&c.longitude.to_le_bytes());
        }
        let outcome = self.target.invoke_isolated_with(
            GuestOp::ProjectionForward,
            self.registration_id,
            &[],
            &payload,
            |_, reply_payload| {
                let (chunks, rem) = reply_payload.as_chunks::<16>();
                if !rem.is_empty() {
                    return Err(Error::invalid_argument("invalid projection forward payload stride"));
                }
                for (i, dst) in out[..len].iter_mut().enumerate() {
                    *dst = match chunks.get(i) {
                        Some(c) => {
                            let x = f64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]);
                            let y = f64::from_le_bytes([c[8], c[9], c[10], c[11], c[12], c[13], c[14], c[15]]);
                            CrsPoint::new(x, y)
                        }
                        None => CrsPoint::INVALID,
                    };
                }
                Ok(())
            },
        );
        if outcome.is_err() {
            out[..len].fill(CrsPoint::INVALID);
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
        let mut payload = ScratchBuf::take();
        let buf = payload.vec_mut();
        buf.reserve(len * 16);
        for p in &points[..len] {
            buf.extend_from_slice(&p.x.to_le_bytes());
            buf.extend_from_slice(&p.y.to_le_bytes());
        }
        let outcome = self.target.invoke_isolated_with(
            GuestOp::ProjectionInverse,
            self.registration_id,
            &[],
            &payload,
            |_, reply_payload| {
                let (chunks, rem) = reply_payload.as_chunks::<16>();
                if !rem.is_empty() {
                    return Err(Error::invalid_argument("invalid projection inverse payload stride"));
                }
                for (i, dst) in out[..len].iter_mut().enumerate() {
                    *dst = match chunks.get(i) {
                        Some(c) => {
                            let lat = f64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]);
                            let lng = f64::from_le_bytes([c[8], c[9], c[10], c[11], c[12], c[13], c[14], c[15]]);
                            CrsLatLng::new(lat, lng)
                        }
                        None => CrsLatLng::INVALID,
                    };
                }
                Ok(())
            },
        );
        if outcome.is_err() {
            out[..len].fill(CrsLatLng::INVALID);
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

pub(crate) fn register_projection(owner: HandleOwner, req: &[u8], payload: &[u8]) -> Result<HostReply, Error> {
    let desc: ProjectionDescJson = decode_json(req).map_err(abi_error)?;
    let registration_id = next_handle();
    let target = parse_registration_target(owner, payload, registration_id, true)?;

    let tile_matrix_set = TileMatrixSet::new(
        CrsPoint::new(desc.tile_matrix_set.origin.x, desc.tile_matrix_set.origin.y),
        desc.tile_matrix_set.extent_at_zoom0,
    );
    let valid_bounds = match desc.valid_bounds {
        Some(b) => CrsBounds::new(CrsPoint::new(b.min.x, b.min.y), CrsPoint::new(b.max.x, b.max.y)),
        None => tile_matrix_set.full_bounds(),
    };
    let distance_metric = match desc.distance_metric {
        DistanceMetricJson::Spherical { radius_m } => DistanceMetric::Spherical { radius_m },
        DistanceMetricJson::Planar => DistanceMetric::Planar,
    };

    let crs = Crs {
        name: desc.name,
        converter: Box::new(PluginProjectionConverter { registration_id, target: Arc::clone(&target) }),
        tile_matrix_set,
        valid_bounds,
        latitude_range: desc.latitude_range,
        meters_per_unit: desc.meters_per_unit,
        wraps: desc.wraps,
        distance_metric,
    };
    crs.validate().map_err(map_register_error)?;

    with_registration(|builder, staged| {
        if builder.has_projection(&crs.name) || staged.has_projection(&crs.name) {
            return Err(Error::new(
                ErrorKind::AlreadyExists,
                format!("projection '{}' is already registered", crs.name),
            ));
        }
        Ok(())
    })?;

    Ok(HostReply::reply(pod::encode_u64(registration_id).to_vec()).with_on_commit(move || {
        with_registration(|builder, staged| {
            if builder.has_projection(&crs.name) || staged.has_projection(&crs.name) {
                return Err(Error::new(
                    ErrorKind::AlreadyExists,
                    format!("projection '{}' is already registered", crs.name),
                ));
            }
            target.accept();
            staged.stage_projection(crs, target);
            Ok(())
        })
    }))
}
