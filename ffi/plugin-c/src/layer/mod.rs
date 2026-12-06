//! Memory-isolated Plugin ABI registration & callback dispatcher for
//! [`mln_plugin::LayerPlugin`] and [`mln_plugin::LayerInstance`].

mod context;
mod handles;
mod query;

#[expect(clippy::disallowed_types, reason = "mln-rs-plugin-c intentionally avoids mln-rs-style dependency")]
use std::collections::HashMap;
#[expect(clippy::disallowed_types, reason = "mln-rs-plugin-c intentionally avoids parking_lot dependency")]
use std::sync::{Arc, Mutex, RwLock};

use mln_plugin::{
    AfterGpuRef, Draws, Error, EvaluateCx, EvaluatedLayer, Frame, FrameQueryCx, Hit, HitCx, Host, LayerInstance,
    LayerPlugin, LendParameters, PrepareCx, ResourceBuilder, ResourceDecodeCx, Result, Tile, TileBuildCx, TileCx,
    TileGeometry, TileGeometryBuilder, UpdateCx,
};
use mln_plugin_abi::pod::{
    self, LayerBuildTileGeometryReqPod, LayerCreateInstanceReqPod, LayerCreateTileResourcesReqPod, LayerEvaluateReqPod,
    LayerHitFrameReqPod, LayerHitReqPod, LayerPrepareReqPod, LayerQueryRadiusReqPod, LayerUpdateReqPod,
    LendParametersPod,
};
use mln_plugin_abi::wire::{DecodeResourceReq, LayerHitReply};
use mln_plugin_abi::{GuestOp, HostOp};

use crate::convert::{
    abi_err, evaluation_to_pod, layer_desc_to_json, lend_at_from_pod, lend_frame_from_pod, lend_stage_from_pod,
    projection_variant_from_pod,
};
use crate::layer::context::{
    AbiDraws, AbiEvaluateCx, AbiEvaluatedLayer, AbiFrame, AbiPaintResources, AbiPrepareCxMut, AbiPrepareCxRead,
    AbiResources, AbiTile, AbiTileBuildCx, AbiTileGeometry, AbiTileGeometryBuilder, AbiUpdateCxMut, AbiUpdateCxRead,
};
use crate::layer::handles::{AbiAfterGpuRef, AbiHost, AbiResourceBuilder, AbiResourceDecodeCx};
use crate::layer::query::{AbiFrameQueryCxMut, AbiFrameQueryCxRead, AbiHitCx};
use crate::transport::{GuestRegistration, GuestReply, HostClient, next_guest_handle};

/// Wrapper allowing per-instance render-thread state (`LayerInstance` and its
/// `TileResources`, which are `!Send`) to be stored in a synchronized table.
///
/// # Safety invariant
///
/// The host guarantees that every callback on a given `LayerInstance` (and its
/// `TileResources`), including destruction, executes exclusively on the render
/// thread that created it.
struct RenderThreadBox<T>(T);

// SAFETY: Enforced by the host render-thread affinity contract documented above.
unsafe impl<T> Send for RenderThreadBox<T> {}

struct InstanceState<I: LayerInstance> {
    instance: I,
    #[expect(clippy::disallowed_types, reason = "mln-rs-plugin-c intentionally avoids mln-rs-style dependency")]
    tile_resources: HashMap<u64, I::TileResources>,
}

#[expect(clippy::disallowed_types, reason = "mln-rs-plugin-c intentionally avoids parking_lot dependency")]
type InstanceSlot<I> = Arc<Mutex<RenderThreadBox<InstanceState<I>>>>;

struct LayerReg<P: LayerPlugin> {
    plugin: P,
    #[expect(
        clippy::disallowed_types,
        reason = "mln-rs-plugin-c intentionally avoids parking_lot and mln-rs-style dependencies"
    )]
    instances: RwLock<HashMap<u64, InstanceSlot<P::Instance>>>,
    #[expect(
        clippy::disallowed_types,
        reason = "mln-rs-plugin-c intentionally avoids parking_lot and mln-rs-style dependencies"
    )]
    tile_resource_owners: Mutex<HashMap<u64, u64>>,
}

impl<P: LayerPlugin> LayerReg<P> {
    fn new(plugin: P) -> Self {
        Self { plugin, instances: RwLock::new(HashMap::new()), tile_resource_owners: Mutex::new(HashMap::new()) }
    }

    fn get_instance(&self, handle: u64) -> Result<InstanceSlot<P::Instance>> {
        self.instances
            .read()
            .map_err(|_| Error::invalid_state("layer instance table poisoned"))?
            .get(&handle)
            .cloned()
            .ok_or_else(|| Error::invalid_argument(format!("unknown layer instance handle {handle}")))
    }
}

impl<P: LayerPlugin> GuestRegistration for LayerReg<P> {
    fn invoke(&self, host: HostClient, op: GuestOp, handle: u64, request: &[u8], payload: &[u8]) -> Result<GuestReply> {
        match op {
            GuestOp::LayerCreateInstance => {
                let req = LayerCreateInstanceReqPod::from_bytes(request).map_err(abi_err)?;
                let evaluated_backend = AbiEvaluatedLayer::new(host, req.evaluated);
                let evaluated = EvaluatedLayer::from_backend(&evaluated_backend);
                let instance = self.plugin.create_instance(evaluated)?;
                let instance_handle = next_guest_handle();
                let slot =
                    Arc::new(Mutex::new(RenderThreadBox(InstanceState { instance, tile_resources: HashMap::new() })));
                self.instances
                    .write()
                    .map_err(|_| Error::invalid_state("layer instance table poisoned"))?
                    .insert(instance_handle, slot);
                Ok(GuestReply::inline(&pod::encode_u64(instance_handle)))
            }

            GuestOp::LayerDestroyInstance => {
                let removed = self
                    .instances
                    .write()
                    .map_err(|_| Error::invalid_state("layer instance table poisoned"))?
                    .remove(&handle);
                if let Ok(mut owners) = self.tile_resource_owners.lock() {
                    owners.retain(|_, inst| *inst != handle);
                }
                drop(removed);
                Ok(GuestReply::empty())
            }

            GuestOp::LayerEvaluate => {
                let req = LayerEvaluateReqPod::from_bytes(request).map_err(abi_err)?;
                let slot = self.get_instance(handle)?;
                let mut guard = slot.lock().map_err(|_| Error::invalid_state("layer instance poisoned"))?;
                let eval_cx_backend = AbiEvaluateCx::new(host, req.evaluate_cx, req.evaluated, req.time_point_ns);
                let eval_cx = EvaluateCx::from_backend(&eval_cx_backend);
                let eval = guard.0.instance.evaluate(eval_cx);
                let bytes = evaluation_to_pod(eval).to_bytes();
                Ok(GuestReply::inline(&bytes))
            }

            GuestOp::LayerTileFadeNs => {
                let evaluated_handle = pod::decode_u64(request).map_err(abi_err)?;
                let evaluated_backend = AbiEvaluatedLayer::new(host, evaluated_handle);
                let ns = self.plugin.tile_fade_ns(EvaluatedLayer::from_backend(&evaluated_backend));
                Ok(GuestReply::inline(&pod::encode_u64(ns)))
            }

            GuestOp::LayerUpdate => {
                let req = LayerUpdateReqPod::from_bytes(request).map_err(abi_err)?;
                let slot = self.get_instance(handle)?;
                let mut guard = slot.lock().map_err(|_| Error::invalid_state("layer instance poisoned"))?;
                let ro = AbiUpdateCxRead::new(host, req.update_cx, req.evaluated);
                let mut rw = AbiUpdateCxMut { host, handle: req.update_cx };
                let mut cx = UpdateCx::from_backends(&ro, &mut rw);
                guard.0.instance.update(&mut cx);
                Ok(GuestReply::empty())
            }

            GuestOp::LayerCreateTileResources => {
                let req = LayerCreateTileResourcesReqPod::from_bytes(request).map_err(abi_err)?;
                let slot = self.get_instance(handle)?;
                let mut guard = slot.lock().map_err(|_| Error::invalid_state("layer instance poisoned"))?;
                let state = &mut guard.0;
                let evaluated_backend = AbiEvaluatedLayer::new(host, req.evaluated);
                let frame_backend = AbiFrame::new(host, req.frame);
                let tile_backend = AbiTile::new(host, req.tile);
                let mut resources_backend = AbiResources { host, handle: req.resources };
                let paint_resources_backend = AbiPaintResources { host, handle: req.tile_cx };
                let mut tile_cx = TileCx::new(
                    EvaluatedLayer::from_backend(&evaluated_backend),
                    projection_variant_from_pod(req.projection_variant),
                    Frame::from_backend(&frame_backend),
                    Tile::from_backend(&tile_backend),
                    &mut resources_backend,
                    &paint_resources_backend,
                );
                let previous = if req.previous_tile_resources != 0 {
                    state.tile_resources.get_mut(&req.previous_tile_resources)
                } else {
                    None
                };
                let created = state.instance.create_tile_resources(&mut tile_cx, previous)?;
                let out_handle = if let Some(res) = created {
                    let res_handle = next_guest_handle();
                    state.tile_resources.insert(res_handle, res);
                    if let Ok(mut owners) = self.tile_resource_owners.lock() {
                        owners.insert(res_handle, handle);
                    }
                    res_handle
                } else {
                    0
                };
                Ok(GuestReply::inline(&pod::encode_u64(out_handle)))
            }

            GuestOp::LayerDestroyTileResources => {
                let owner = self
                    .tile_resource_owners
                    .lock()
                    .map_err(|_| Error::invalid_state("tile resource owner table poisoned"))?
                    .remove(&handle);
                if let Some(instance_handle) = owner
                    && let Ok(slot) = self.get_instance(instance_handle)
                    && let Ok(mut guard) = slot.lock()
                {
                    guard.0.tile_resources.remove(&handle);
                }
                Ok(GuestReply::empty())
            }

            GuestOp::LayerPrepare => {
                let req = LayerPrepareReqPod::from_bytes(request).map_err(abi_err)?;
                let slot = self.get_instance(handle)?;
                let mut guard = slot.lock().map_err(|_| Error::invalid_state("layer instance poisoned"))?;
                let state = &mut guard.0;
                let evaluated_backend = AbiEvaluatedLayer::new(host, req.evaluated);
                let frame_backend = AbiFrame::new(host, req.frame);
                let (ro, resources_handle) = AbiPrepareCxRead::new(host, req.prepare_cx);
                let mut rw = AbiPrepareCxMut::new(host, req.prepare_cx, resources_handle, &mut state.tile_resources);
                let mut cx = PrepareCx::new(
                    EvaluatedLayer::from_backend(&evaluated_backend),
                    Frame::from_backend(&frame_backend),
                    projection_variant_from_pod(req.projection_variant),
                    &ro,
                    &mut rw,
                );
                let mut draws_backend = AbiDraws::new(host, req.draws);
                let mut draws = Draws::from_backend(&mut draws_backend);
                state.instance.prepare(&mut cx, &mut draws);
                Ok(GuestReply::empty())
            }

            GuestOp::LayerBuildTileGeometry => {
                let req = LayerBuildTileGeometryReqPod::from_bytes(request).map_err(abi_err)?;
                let mut cx_backend = AbiTileBuildCx::new(host, req.build_cx);
                let mut builder_backend = AbiTileGeometryBuilder { host, handle: req.geometry_builder };
                let mut cx = TileBuildCx::from_backend(&mut cx_backend);
                let mut builder = TileGeometryBuilder::from_backend(&mut builder_backend);
                self.plugin.build_tile_geometry(&mut cx, &mut builder)?;
                Ok(GuestReply::empty())
            }

            GuestOp::LayerDecodeResource => {
                let req: DecodeResourceReq = mln_plugin_abi::decode_wire(request).map_err(abi_err)?;
                let cx_backend = AbiResourceDecodeCx { kind: req.kind, url: &req.url, bytes: payload };
                let mut builder_backend = AbiResourceBuilder { host, handle: req.builder_handle };
                let cx = ResourceDecodeCx::from_backend(&cx_backend);
                let mut builder = ResourceBuilder::from_backend(&mut builder_backend);
                self.plugin.decode_resource(&cx, &mut builder)?;
                Ok(GuestReply::empty())
            }

            GuestOp::LayerQueryRadius => {
                let req = LayerQueryRadiusReqPod::from_bytes(request).map_err(abi_err)?;
                let geom_backend = AbiTileGeometry::new(host, req.geometry);
                let eval_backend = AbiEvaluatedLayer::new(host, req.evaluated);
                let radius = self.plugin.query_radius(
                    TileGeometry::from_backend(&geom_backend),
                    EvaluatedLayer::from_backend(&eval_backend),
                );
                Ok(GuestReply::inline(&pod::encode_f32(radius)))
            }

            GuestOp::LayerHit => {
                let req = LayerHitReqPod::from_bytes(request).map_err(abi_err)?;
                let slot = self.get_instance(handle)?;
                let guard = slot.lock().map_err(|_| Error::invalid_state("layer instance poisoned"))?;
                let hit_backend = AbiHitCx::new(host, req.hit_cx);
                let hit = guard.0.instance.hit(HitCx::from_backend(&hit_backend));
                let wire_hit = match hit {
                    Hit::Miss => LayerHitReply::Miss,
                    Hit::InPlace => LayerHitReply::InPlace,
                    Hit::AtDistance(d) => LayerHitReply::AtDistance(d),
                };
                GuestReply::wire(&wire_hit)
            }

            GuestOp::LayerHitFrame => {
                let req = LayerHitFrameReqPod::from_bytes(request).map_err(abi_err)?;
                let slot = self.get_instance(handle)?;
                let guard = slot.lock().map_err(|_| Error::invalid_state("layer instance poisoned"))?;
                let ro = AbiFrameQueryCxRead::new(host, req.frame_query_cx);
                let mut rw = AbiFrameQueryCxMut { host, handle: req.frame_query_cx };
                let mut cx = FrameQueryCx::from_backends(&ro, &mut rw);
                guard.0.instance.hit_frame(&mut cx);
                Ok(GuestReply::empty())
            }

            GuestOp::LayerLend => {
                let pod_params = LendParametersPod::from_bytes(request).map_err(abi_err)?;
                let slot = self.get_instance(handle)?;
                let mut guard = slot.lock().map_err(|_| Error::invalid_state("layer instance poisoned"))?;
                let after_gpu_backend =
                    (pod_params.after_gpu != 0).then_some(AbiAfterGpuRef { host, handle: pod_params.after_gpu });
                let after_gpu = after_gpu_backend.as_ref().map(|b| AfterGpuRef::from_backend(b));
                let params = LendParameters::new(
                    lend_at_from_pod(pod_params.at()),
                    lend_frame_from_pod(&pod_params.frame),
                    lend_stage_from_pod(&pod_params),
                    after_gpu,
                );
                guard.0.instance.lend(&params);
                Ok(GuestReply::empty())
            }

            _ => Err(Error::unsupported("unsupported guest opcode for LayerPlugin")),
        }
    }
}

pub(crate) fn register_layer<P: LayerPlugin>(host: HostClient, mut plugin: P) -> Result<()> {
    let host_backend = AbiHost { host };
    plugin.init(&Host::from_backend(&host_backend))?;
    let desc_json = mln_plugin_abi::encode_json(&layer_desc_to_json(&plugin.desc())).map_err(abi_err)?;
    host.register(HostOp::RegisterLayer, &desc_json, Arc::new(LayerReg::new(plugin)))?;
    Ok(())
}
