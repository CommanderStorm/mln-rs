//! Memory-isolated Plugin ABI adapter for [`mln_plugin::ProjectionPlugin`].

use core::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use mln_plugin::{CrsPoint, Error, LatLng, ProjectionPlugin, Result};
use mln_plugin_abi::{AbiError, GuestOp, HostOp};

use crate::convert::{abi_err, projection_desc_to_json};
use crate::transport::{GuestRegistration, GuestReply, HostClient, ScratchBuf};

const MAX_RETAINED_POINTS: usize = 4096;

thread_local! {
    static LAT_LNG_SCRATCH: Cell<Vec<LatLng>> = const { Cell::new(Vec::new()) };
    static CRS_POINT_SCRATCH: Cell<Vec<CrsPoint>> = const { Cell::new(Vec::new()) };
}

struct ProjScratch<T: 'static> {
    vec: Vec<T>,
    slot: &'static std::thread::LocalKey<Cell<Vec<T>>>,
}

impl<T: 'static> ProjScratch<T> {
    fn take(slot: &'static std::thread::LocalKey<Cell<Vec<T>>>) -> Self {
        let mut vec = slot.with(Cell::take);
        vec.clear();
        Self { vec, slot }
    }
}

impl<T: 'static> Drop for ProjScratch<T> {
    fn drop(&mut self) {
        let mut vec = core::mem::take(&mut self.vec);
        if vec.capacity() == 0 || vec.capacity() > MAX_RETAINED_POINTS {
            return;
        }
        vec.clear();
        self.slot.with(|slot| {
            let prev = slot.take();
            if vec.capacity() >= prev.capacity() {
                slot.set(vec);
            } else {
                slot.set(prev);
            }
        });
    }
}

struct ProjReg<P: ProjectionPlugin> {
    plugin: P,
}

impl<P: ProjectionPlugin> GuestRegistration for ProjReg<P> {
    fn invoke(
        &self,
        _host: HostClient,
        op: GuestOp,
        _handle: u64,
        _request: &[u8],
        payload: &[u8],
    ) -> Result<GuestReply> {
        let (chunks, rem) = payload.as_chunks::<16>();
        if !rem.is_empty() {
            return Err(abi_err(AbiError::InvalidPayloadStride { stride: 16, actual: payload.len() }));
        }
        match op {
            GuestOp::ProjectionForward => {
                let mut coords = ProjScratch::take(&LAT_LNG_SCRATCH);
                coords.vec.reserve(chunks.len());
                for c in chunks {
                    let lat = f64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]);
                    let lng = f64::from_le_bytes([c[8], c[9], c[10], c[11], c[12], c[13], c[14], c[15]]);
                    coords.vec.push(LatLng::new(lat, lng));
                }
                let mut out = ProjScratch::take(&CRS_POINT_SCRATCH);
                out.vec.resize(coords.vec.len(), CrsPoint::INVALID);
                let outcome = catch_unwind(AssertUnwindSafe(|| {
                    self.plugin.forward_batch(&coords.vec, &mut out.vec);
                }));
                if outcome.is_err() {
                    out.vec.fill(CrsPoint::INVALID);
                }
                let mut out_bytes = ScratchBuf::take();
                let buf = out_bytes.vec_mut();
                buf.reserve(out.vec.len() * 16);
                for pt in &out.vec {
                    buf.extend_from_slice(&pt.x.to_le_bytes());
                    buf.extend_from_slice(&pt.y.to_le_bytes());
                }
                Ok(GuestReply::payload_scratch(out_bytes))
            }
            GuestOp::ProjectionInverse => {
                let mut points = ProjScratch::take(&CRS_POINT_SCRATCH);
                points.vec.reserve(chunks.len());
                for c in chunks {
                    let x = f64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]);
                    let y = f64::from_le_bytes([c[8], c[9], c[10], c[11], c[12], c[13], c[14], c[15]]);
                    points.vec.push(CrsPoint::new(x, y));
                }
                let mut out = ProjScratch::take(&LAT_LNG_SCRATCH);
                out.vec.resize(points.vec.len(), LatLng::INVALID);
                let outcome = catch_unwind(AssertUnwindSafe(|| {
                    self.plugin.inverse_batch(&points.vec, &mut out.vec);
                }));
                if outcome.is_err() {
                    out.vec.fill(LatLng::INVALID);
                }
                let mut out_bytes = ScratchBuf::take();
                let buf = out_bytes.vec_mut();
                buf.reserve(out.vec.len() * 16);
                for ll in &out.vec {
                    buf.extend_from_slice(&ll.latitude.to_le_bytes());
                    buf.extend_from_slice(&ll.longitude.to_le_bytes());
                }
                Ok(GuestReply::payload_scratch(out_bytes))
            }
            _ => Err(Error::unsupported("unsupported guest opcode for ProjectionPlugin")),
        }
    }
}

pub(crate) fn register_projection<P: ProjectionPlugin>(host: HostClient, plugin: P) -> Result<()> {
    let desc = projection_desc_to_json(&plugin.desc());
    let desc_json = mln_plugin_abi::encode_json(&desc).map_err(abi_err)?;
    host.register(HostOp::RegisterProjection, &desc_json, Arc::new(ProjReg { plugin }))?;
    Ok(())
}
