//! Layer type validation, registration, and `DynamicLayerHandler` /
//! `DynamicLayerInstance` RPC bridge over `mln_plugin_abi`.

use std::any::Any;
use std::sync::{Arc, Weak};
use std::time::Duration;

use mln_engine::draw::{Draws, LendAt, Lent};
use mln_engine::layer::dynamic::{
    DynamicBucket, DynamicBuildCx, DynamicEvaluateCx, DynamicEvaluatedLayer, DynamicFrameQuery, DynamicFrameTile,
    DynamicLayerConfig, DynamicLayerHandler, DynamicLayerInstance, DynamicLayerType, DynamicLayerValues,
    DynamicPrepareCx, DynamicTileCx, DynamicUpdateCx,
};
use mln_engine::layer::layer_resource::ResourceDecodeBuilder;
use mln_engine::layer::{DynamicPlacementParams, Evaluation, Hit, OnTerrain, QueryRegion, TileOrder};
use mln_engine::placement::Overlap;
use mln_engine::tile::feature::Feature;
use mln_gfx::gpu::ClipDepthRange;
use mln_plugin_abi::json::{
    LayerDescJson, PropertyDefaultJson, PropertyScopeJson, ResourceUseFlagJson, TerrainModeJson, TileOrderJson,
};
use mln_plugin_abi::pod::{
    EvaluationResultPod, LayerBuildTileGeometryReqPod, LayerCreateInstanceReqPod, LayerCreateTileResourcesReqPod,
    LayerEvaluateReqPod, LayerHitFrameReqPod, LayerHitReqPod, LayerPrepareReqPod, LayerQueryRadiusReqPod,
    LayerUpdateReqPod, LendEncoderPod, LendFramePod, LendParametersPod, LendPassPod, LendStagePod, OverlapModePod,
    RENDER_PASS_OPAQUE, RENDER_PASS_TRANSLUCENT,
};
use mln_plugin_abi::wire::{DecodeResourceReq, LayerHitReply};
use mln_plugin_abi::{GuestOp, decode_json, decode_wire, encode_wire, pod};
use mln_style::color::Color;
use mln_style::error::{Error as StyleError, ErrorKind};
use mln_style::feature::{FeatureState, GeometryCollection, GeometryTileFeature};
use mln_style::geo::LatLng;
use mln_style::hash::HashSet;
use mln_style::layer::dynamic::{
    DynamicDefault, DynamicLayerDesc, DynamicPropertyDesc, DynamicStyleLayerType, MAX_DYNAMIC_DATA_DRIVEN_PAINT,
    MAX_DYNAMIC_PROPERTIES, ResourceSpec, ResourceUse,
};
use mln_style::layer::{LayerTypeInfo, PropertyScope, SourceKind};
use mln_style::types::Rotation;

use crate::error::Error;
use crate::generated::types::MLN_STATUS_UNSUPPORTED;
use crate::log_target;
use crate::plugin_host::context::{HostBuildCx, HostEvaluateCx, HostPrepareCx, HostTileCx, HostUpdateCx};
use crate::plugin_host::query::{HostFrameQueryCx, HostHitCx};
use crate::plugin_host::resources::HostDraws;
use crate::plugin_host::{
    BorrowedEntry, CallScope, GuestTarget, HandleOwner, HostReply, abi_error, from_projection_variant_pod,
    instant_to_ns, next_handle, parse_registration_target, to_layer_input, to_translate_anchor_pod, validate_color,
    with_registration,
};

// ---------------------------------------------------------------------------
// Per-tile state wrapper (leak-proof Drop & reuse)
// ---------------------------------------------------------------------------

pub(crate) struct PluginTileState {
    pub(crate) handle: u64,
    target: Arc<GuestTarget>,
}

impl Drop for PluginTileState {
    fn drop(&mut self) {
        if self.handle != 0 && !crate::process_exit::exiting() {
            crate::export::catch_and_log(|| {
                let _ = self.target.invoke_isolated(GuestOp::LayerDestroyTileResources, self.handle, &[], &[]);
            });
        }
    }
}

// ---------------------------------------------------------------------------
// DynamicLayerHandler / DynamicLayerInstance bridge
// ---------------------------------------------------------------------------

struct PluginLayerHandler {
    name: &'static str,
    registration_id: u64,
    target: Weak<GuestTarget>,
}

impl PluginLayerHandler {
    fn snapshot_binding(&self) -> Option<(u64, Arc<GuestTarget>)> {
        Some((self.registration_id, self.target.upgrade()?))
    }
}

struct PluginLayerInstance {
    name: &'static str,
    instance_handle: u64,
    target: Arc<GuestTarget>,
    warned_unsupported_lend: bool,
}

impl Drop for PluginLayerInstance {
    fn drop(&mut self) {
        if !crate::process_exit::exiting() {
            crate::export::catch_and_log(|| {
                let _ = self.target.invoke_isolated(GuestOp::LayerDestroyInstance, self.instance_handle, &[], &[]);
            });
        }
    }
}

/// Fallback instance returned if a plugin's `LayerCreateInstance` fails.
struct DisabledLayerInstance;

impl DynamicLayerInstance for DisabledLayerInstance {
    fn evaluate(&mut self, _cx: &mut DynamicEvaluateCx<'_>) -> Evaluation {
        Evaluation::NONE
    }
}

impl DynamicLayerHandler for PluginLayerHandler {
    fn create_instance(&self, values: &DynamicLayerValues) -> Box<dyn DynamicLayerInstance> {
        let Some((registration_id, target)) = self.snapshot_binding() else {
            return Box::new(DisabledLayerInstance);
        };
        let scope = CallScope::enter();
        let evaluated = scope.register(BorrowedEntry::EvaluatedLayer(core::ptr::from_ref(values.evaluated.as_ref())));
        let req = LayerCreateInstanceReqPod { evaluated }.to_bytes();
        let reply = match target.invoke_scoped(&scope, GuestOp::LayerCreateInstance, registration_id, &req, &[]) {
            Ok(reply) => reply,
            Err(err) => {
                tracing::error!(
                    target: log_target::GENERAL,
                    layer_type = self.name,
                    status = err.status(),
                    error = err.message(),
                    "plugin layer create_instance failed; disabling layer instance"
                );
                return Box::new(DisabledLayerInstance);
            }
        };
        drop(scope);
        let instance_handle = if reply.reply.is_empty() {
            0
        } else {
            match pod::decode_u64(&reply.reply) {
                Ok(h) => h,
                Err(err) => {
                    tracing::error!(
                        target: log_target::GENERAL,
                        layer_type = self.name,
                        error = %err,
                        "plugin layer create_instance returned invalid handle; disabling layer instance"
                    );
                    return Box::new(DisabledLayerInstance);
                }
            }
        };
        Box::new(PluginLayerInstance { name: self.name, instance_handle, target, warned_unsupported_lend: false })
    }

    fn tile_fade(&self, layer: &DynamicEvaluatedLayer) -> Duration {
        let Some((registration_id, target)) = self.snapshot_binding() else {
            return Duration::ZERO;
        };
        let scope = CallScope::enter();
        let evaluated = scope.register(BorrowedEntry::EvaluatedLayer(core::ptr::from_ref(layer)));
        let req = pod::encode_u64(evaluated);
        let Ok(reply) = target.invoke_scoped(&scope, GuestOp::LayerTileFadeNs, registration_id, &req, &[]) else {
            return Duration::ZERO;
        };
        drop(scope);
        let ns = if reply.reply.is_empty() { 0 } else { pod::decode_u64(&reply.reply).unwrap_or(0) };
        Duration::from_nanos(ns)
    }

    fn build_bucket(&self, cx: &mut DynamicBuildCx<'_>) -> Result<Option<DynamicBucket>, StyleError> {
        let Some((registration_id, target)) = self.snapshot_binding() else {
            return Err(StyleError::failed(format!("plugin layer '{}' owner has been released", self.name)));
        };
        let mut host_cx = HostBuildCx::new(cx)?;
        let mut bucket = DynamicBucket::default();
        let scope = CallScope::enter();
        let build_cx = scope.register(BorrowedEntry::TileBuildCx(core::ptr::from_mut(&mut host_cx).cast()));
        let geometry_builder = scope.register(BorrowedEntry::TileGeometryBuilder(core::ptr::from_mut(&mut bucket)));
        let req = LayerBuildTileGeometryReqPod { build_cx, geometry_builder }.to_bytes();
        let outcome =
            target
                .invoke_scoped_with(&scope, GuestOp::LayerBuildTileGeometry, registration_id, &req, &[], |_, _| Ok(()));
        drop(scope);
        bucket.draw_resources = host_cx.take_draw_resources();
        drop(host_cx);
        match outcome {
            Ok(()) => {}
            Err(err) if err.status() == MLN_STATUS_UNSUPPORTED => return Ok(None),
            Err(err) => {
                return Err(StyleError::failed(format!(
                    "plugin layer '{}' build_tile_geometry failed: {}",
                    self.name,
                    err.message()
                )));
            }
        }
        if bucket.is_empty() {
            return Ok(None);
        }
        bucket.binders = cx.take_binders();
        Ok(Some(bucket))
    }

    fn decode_resource(
        &self,
        kind: u32,
        url: &str,
        bytes: &[u8],
        out: &mut ResourceDecodeBuilder,
    ) -> Result<(), StyleError> {
        let Some((registration_id, target)) = self.snapshot_binding() else {
            return Err(StyleError::failed(format!("plugin layer '{}' owner has been released", self.name)));
        };
        let scope = CallScope::enter();
        let builder_handle = scope.register(BorrowedEntry::ResourceBuilder(core::ptr::from_mut(out)));
        let req = DecodeResourceReq { kind, url: url.to_owned(), builder_handle };
        let req_bytes = encode_wire(&req).map_err(|err| StyleError::failed(err.to_string()))?;
        let outcome = target.invoke_scoped(&scope, GuestOp::LayerDecodeResource, registration_id, &req_bytes, bytes);
        drop(scope);
        match outcome {
            Ok(_) => Ok(()),
            Err(err) => Err(StyleError::failed(format!(
                "plugin layer '{}' decode_resource failed: {}",
                self.name,
                err.message()
            ))),
        }
    }

    fn query_radius(&self, bucket: &DynamicBucket, layer: &DynamicEvaluatedLayer) -> f32 {
        let Some((registration_id, target)) = self.snapshot_binding() else {
            return 0.0;
        };
        let scope = CallScope::enter();
        let geometry = scope.register(BorrowedEntry::TileGeometry(core::ptr::from_ref(bucket)));
        let evaluated = scope.register(BorrowedEntry::EvaluatedLayer(core::ptr::from_ref(layer)));
        let req = LayerQueryRadiusReqPod { geometry, evaluated }.to_bytes();
        let Ok(radius) =
            target.invoke_scoped_with(&scope, GuestOp::LayerQueryRadius, registration_id, &req, &[], |reply, _| {
                Ok(if reply.is_empty() { 0.0 } else { pod::decode_f32(reply).unwrap_or(0.0) })
            })
        else {
            return 0.0;
        };
        drop(scope);
        radius
    }
}

impl DynamicLayerInstance for PluginLayerInstance {
    fn evaluate(&mut self, cx: &mut DynamicEvaluateCx<'_>) -> Evaluation {
        let time_point = cx.time_point();
        let host_cx = HostEvaluateCx { evaluated: cx.evaluated, parameters: cx.parameters, time_point };
        let scope = CallScope::enter();
        let evaluate_cx = scope.register(BorrowedEntry::EvaluateCx(core::ptr::from_ref(&host_cx).cast()));
        let evaluated = scope.register(BorrowedEntry::EvaluatedLayer(core::ptr::from_ref(cx.evaluated)));
        let req =
            LayerEvaluateReqPod { evaluate_cx, evaluated, time_point_ns: time_point.map(instant_to_ns) }.to_bytes();
        let Ok(out) = self.target.invoke_scoped_with(
            &scope,
            GuestOp::LayerEvaluate,
            self.instance_handle,
            &req,
            &[],
            |reply, _| EvaluationResultPod::from_bytes(reply).map_err(abi_error),
        ) else {
            return Evaluation::NONE;
        };
        drop(scope);
        let opaque = out.passes & RENDER_PASS_OPAQUE != 0;
        let draws = opaque || (out.passes & RENDER_PASS_TRANSLUCENT != 0);
        let solid = match out.solid_color {
            Some([r, g, b, a]) => match validate_color(r, g, b, a, "evaluation.solid_color") {
                Ok(color) => Some(color),
                Err(err) => {
                    tracing::error!(
                        target: log_target::GENERAL,
                        layer_type = self.name,
                        error = err.message(),
                        "plugin layer evaluate returned invalid solid_color"
                    );
                    return Evaluation::NONE;
                }
            },
            None => None,
        };
        let repaint_at = out.repaint_after_ns.and_then(|ns| time_point?.checked_add(Duration::from_nanos(ns)));
        let placement = out.placement.map(|p| {
            let overlap = match p.overlap {
                OverlapModePod::Always => Overlap::Always,
                OverlapModePod::Cooperative => Overlap::Cooperative,
                OverlapModePod::Never => Overlap::Never,
            };
            let translate_anchor = to_translate_anchor_pod(p.translate_anchor);
            let box_scale = if p.box_scale > 0.0 && p.box_scale.is_finite() { p.box_scale } else { 1.0 };
            DynamicPlacementParams {
                overlap,
                ignore_placement: p.ignore_placement,
                pitch_with_map: p.pitch_with_map,
                rotate_with_map: p.rotate_with_map,
                translate_px: [p.translate_x, p.translate_y],
                translate_anchor,
                box_scale,
            }
        });
        Evaluation {
            draws,
            opaque,
            solid,
            drapes_by_bearing: out.drapes_by_bearing,
            drapes_by_zoom: out.drapes_by_zoom,
            needs_repaint: out.needs_repaint,
            repaint_at,
            reads_collision_shapes: out.reads_collision_shapes,
            reads_backdrop: out.reads_backdrop,
            blends: out.blends,
            placement,
        }
    }

    fn update(&mut self, cx: &mut DynamicUpdateCx<'_, '_>, tiles: &[DynamicFrameTile<'_>]) {
        let mut host_cx = HostUpdateCx::new(cx, tiles);
        let scope = CallScope::enter();
        let evaluated = scope.register(BorrowedEntry::EvaluatedLayer(core::ptr::from_ref(host_cx.evaluated)));
        let update_cx = scope.register(BorrowedEntry::UpdateCx(core::ptr::from_mut(&mut host_cx).cast()));
        let req = LayerUpdateReqPod { update_cx, evaluated }.to_bytes();
        let _ = self.target.invoke_scoped_with(
            &scope,
            GuestOp::LayerUpdate,
            self.instance_handle,
            &req,
            &[],
            |_, _| Ok(()),
        );
        drop(scope);
    }

    fn tile(
        &mut self,
        cx: &mut DynamicTileCx<'_, '_>,
        tile: &DynamicFrameTile<'_>,
        previous: Option<Box<dyn Any>>,
    ) -> Option<Box<dyn Any>> {
        let prev_state: Option<PluginTileState> =
            previous.and_then(|b| b.downcast::<PluginTileState>().ok()).map(|b| *b);
        let prev_handle = prev_state.as_ref().map_or(0, |s| s.handle);
        let projection_variant = from_projection_variant_pod(cx.projection_variant());
        let mut host_cx = HostTileCx::new(cx, tile);
        let scope = CallScope::enter();
        let evaluated = scope.register(BorrowedEntry::EvaluatedLayer(core::ptr::from_ref(host_cx.evaluated)));
        let frame = scope.register(BorrowedEntry::Frame(core::ptr::from_ref(&host_cx.frame).cast()));
        let tile_handle = scope.register(BorrowedEntry::Tile(core::ptr::from_ref(&host_cx.tile).cast()));
        let resources = scope.register(BorrowedEntry::Resources(core::ptr::from_ref(&host_cx.res)));
        let tile_cx = scope.register(BorrowedEntry::TileCx(core::ptr::from_mut(&mut host_cx).cast()));
        let req = LayerCreateTileResourcesReqPod {
            tile_cx,
            evaluated,
            frame,
            tile: tile_handle,
            resources,
            previous_tile_resources: prev_handle,
            projection_variant,
        }
        .to_bytes();
        let Ok(out_handle) = self.target.invoke_scoped_with(
            &scope,
            GuestOp::LayerCreateTileResources,
            self.instance_handle,
            &req,
            &[],
            |reply, _| Ok(if reply.is_empty() { 0 } else { pod::decode_u64(reply).unwrap_or(0) }),
        ) else {
            return None;
        };
        drop(scope);
        if out_handle == 0 {
            return None;
        }
        if prev_handle != 0 && out_handle == prev_handle {
            return prev_state.map(|s| -> Box<dyn Any> { Box::new(s) });
        }
        drop(prev_state);
        Some(Box::new(PluginTileState { handle: out_handle, target: Arc::clone(&self.target) }))
    }

    fn prepare(&mut self, cx: &mut DynamicPrepareCx<'_, '_>, tiles: &[DynamicFrameTile<'_>], out: &mut Draws) {
        let projection_variant = from_projection_variant_pod(cx.projection_variant());
        let mut host_cx = HostPrepareCx::new(cx, tiles);
        let mut host_draws = HostDraws::new(out);
        let scope = CallScope::enter();
        let evaluated = scope.register(BorrowedEntry::EvaluatedLayer(core::ptr::from_ref(host_cx.evaluated)));
        let frame = scope.register(BorrowedEntry::Frame(core::ptr::from_ref(&host_cx.frame).cast()));
        let prepare_cx = scope.register(BorrowedEntry::PrepareCx(core::ptr::from_mut(&mut host_cx).cast()));
        let draws = scope.register(BorrowedEntry::Draws(core::ptr::from_mut(&mut host_draws).cast()));
        let req = LayerPrepareReqPod { prepare_cx, evaluated, frame, draws, projection_variant }.to_bytes();
        let _ =
            self.target
                .invoke_scoped_with(&scope, GuestOp::LayerPrepare, self.instance_handle, &req, &[], |_, _| Ok(()));
        drop(scope);
    }

    fn lend(&mut self, at: LendAt, lent: Lent<'_>) {
        if crate::process_exit::exiting() {
            return;
        }
        #[cfg(target_family = "wasm")]
        if matches!(self.target.as_ref(), GuestTarget::Wasm { .. }) {
            // Standalone Wasm plugins only import `mln_plugin_host.host_call`
            // and cannot resolve host `mln_web_object` WebGL2 handles.
            self.warn_unsupported_lend();
            return;
        }
        let Lent { raw, frame, projection: frame_projection, layer_depth, after_gpu } = lent;
        let mut web_objects = native::WebObjectGuard::default();
        let stage = match at {
            LendAt::BeforePasses => {
                let Some(encoder) = native::encoder(raw, &mut web_objects) else {
                    self.warn_unsupported_lend();
                    return;
                };
                LendStagePod::BeforePasses(encoder)
            }
            LendAt::Pass => {
                let Some(pass) = native::pass(raw, &mut web_objects) else {
                    self.warn_unsupported_lend();
                    return;
                };
                LendStagePod::Pass { pass, layer_depth: layer_depth.unwrap_or(0.0) }
            }
        };
        let view = frame.view().map_view(f64::from(frame.pixel_ratio()));
        let projection_matrix = [
            frame_projection.matrix.col(0).to_array(),
            frame_projection.matrix.col(1).to_array(),
            frame_projection.matrix.col(2).to_array(),
            frame_projection.matrix.col(3).to_array(),
        ];
        let lend_frame = LendFramePod {
            center_latitude: view.camera.center.latitude(),
            center_longitude: view.camera.center.longitude(),
            zoom: view.camera.zoom,
            bearing_deg: view.camera.bearing,
            pitch_deg: view.camera.pitch,
            projection_matrix,
            near_distance: frame_projection.near_distance,
            far_distance: frame_projection.far_distance,
            far_depth: frame_projection.far_depth,
            width: frame.size().width,
            height: frame.size().height,
            clip_depth_zero_to_one: matches!(frame_projection.clip_depth_range, ClipDepthRange::ZeroToOne),
            globe: frame_projection.globe,
        };
        let scope = CallScope::enter();
        let after_gpu_handle = scope.register(BorrowedEntry::AfterGpu(core::ptr::from_ref(after_gpu)));
        let params = LendParametersPod { after_gpu: after_gpu_handle, frame: lend_frame, stage };
        if let Ok(req_bytes) = params.to_bytes() {
            let _ = self.target.invoke_scoped(&scope, GuestOp::LayerLend, self.instance_handle, &req_bytes, &[]);
        }
        drop(scope);
        let _ = web_objects;
    }

    fn hit(
        &self,
        values: &DynamicLayerValues,
        region: &QueryRegion<'_>,
        feature: &dyn GeometryTileFeature,
        geometry: &GeometryCollection,
        feature_state: &FeatureState,
    ) -> Hit {
        let host_cx = HostHitCx::new(values, region, feature, geometry, feature_state);
        let scope = CallScope::enter();
        let hit_cx = scope.register(BorrowedEntry::HitCx(core::ptr::from_ref(&host_cx).cast()));
        let req = LayerHitReqPod { hit_cx }.to_bytes();
        let Ok(reply) = self.target.invoke_scoped(&scope, GuestOp::LayerHit, self.instance_handle, &req, &[]) else {
            return Hit::Miss;
        };
        drop(scope);
        if reply.reply.is_empty() {
            return Hit::Miss;
        }
        match decode_wire::<LayerHitReply>(&reply.reply) {
            Ok(LayerHitReply::InPlace) => Hit::InPlace,
            Ok(LayerHitReply::AtDistance(d)) => Hit::At(d),
            Ok(LayerHitReply::Miss) | Err(_) => Hit::Miss,
        }
    }

    fn hit_frame(&self, query: &DynamicFrameQuery<'_>, hits: &mut Vec<Feature>) {
        let mut host_cx = HostFrameQueryCx::new(query, hits);
        let scope = CallScope::enter();
        let frame_query_cx = scope.register(BorrowedEntry::FrameQueryCx(core::ptr::from_mut(&mut host_cx).cast()));
        let req = LayerHitFrameReqPod { frame_query_cx }.to_bytes();
        let _ = self.target.invoke_scoped(&scope, GuestOp::LayerHitFrame, self.instance_handle, &req, &[]);
        drop(scope);
    }
}

impl PluginLayerInstance {
    fn warn_unsupported_lend(&mut self) {
        if !self.warned_unsupported_lend {
            self.warned_unsupported_lend = true;
            tracing::warn!(
                target: log_target::GENERAL,
                layer_type = self.name,
                "Draws::lend is not supported on the active render backend or standalone WebAssembly plugin; WebGPU raw handle lending awaits maplibre/mln-rs#263"
            );
        }
    }
}

/// Converts the active render backend's lent raw GPU commands into
/// pointer-free `LendEncoderPod` / `LendPassPod`.
mod native {
    use super::{Any, LendEncoderPod, LendPassPod};

    /// Releases temporary `mln_web_object` handles lent to a `lend` callback
    /// once the callback returns.
    #[derive(Default)]
    pub(super) struct WebObjectGuard {
        #[cfg(all(target_family = "wasm", feature = "gl"))]
        handles: [crate::generated::types::mln_web_object; 2],
        #[cfg(all(target_family = "wasm", feature = "gl"))]
        len: usize,
    }

    impl WebObjectGuard {
        #[cfg(all(target_family = "wasm", feature = "gl"))]
        fn insert(&mut self, value: wasm_bindgen::JsValue) -> crate::generated::types::mln_web_object {
            let handle = crate::web::insert(value);
            self.handles[self.len] = handle;
            self.len += 1;
            handle
        }
    }

    #[cfg(all(target_family = "wasm", feature = "gl"))]
    impl Drop for WebObjectGuard {
        fn drop(&mut self) {
            for &handle in &self.handles[..self.len] {
                crate::web::release(handle);
            }
        }
    }

    #[cfg_attr(
        not(any(
            backend_vulkan,
            backend_d3d12,
            backend_metal,
            backend_gl,
            all(target_family = "wasm", feature = "gl")
        )),
        expect(unused_variables, reason = "the build has no backend with lent commands")
    )]
    #[cfg_attr(
        all(
            not(all(target_family = "wasm", feature = "gl")),
            any(backend_vulkan, backend_d3d12, backend_metal, backend_gl)
        ),
        expect(unused_variables, reason = "`web_objects` is only populated on WebGL2")
    )]
    pub(super) fn encoder(encoder: &mut dyn Any, web_objects: &mut WebObjectGuard) -> Option<LendEncoderPod> {
        #[cfg(backend_vulkan)]
        if let Some(encoder) = encoder.downcast_ref::<mln_vulkan::CustomLayerEncoder>() {
            use mln_vulkan::ash::vk::Handle as _;
            return Some(LendEncoderPod::Vulkan(mln_plugin_abi::pod::VulkanEncoderPod {
                context: vulkan_context(&encoder.device),
                command_buffer: encoder.command_buffer.as_raw(),
            }));
        }
        #[cfg(backend_d3d12)]
        if let Some(encoder) = encoder.downcast_ref::<mln_d3d12::CustomLayerEncoder>() {
            use mln_d3d12::windows::core::Interface as _;
            return Some(LendEncoderPod::D3d12(mln_plugin_abi::pod::D3d12EncoderPod {
                device: encoder.device.as_raw().addr() as u64,
                command_list: encoder.command_list.as_raw().addr() as u64,
            }));
        }
        #[cfg(backend_metal)]
        if let Some(encoder) = encoder.downcast_ref::<mln_mtl::CustomLayerEncoder>() {
            return Some(LendEncoderPod::Metal(mln_plugin_abi::pod::MetalEncoderPod {
                command_buffer: objc2::rc::Retained::as_ptr(&encoder.command_buffer).addr() as u64,
            }));
        }
        #[cfg(any(backend_gl, all(target_family = "wasm", feature = "gl")))]
        if let Some(encoder) = encoder.downcast_ref::<mln_gl::CustomLayerEncoder>() {
            #[cfg(all(target_family = "wasm", feature = "gl"))]
            let web_context = web_objects.insert(encoder.webgl2().clone().into());
            #[cfg(not(all(target_family = "wasm", feature = "gl")))]
            let web_context = {
                let _ = encoder;
                0
            };
            return Some(LendEncoderPod::OpenGl(mln_plugin_abi::pod::OpenGlEncoderPod { web_context }));
        }
        None
    }

    #[cfg_attr(
        not(any(
            backend_vulkan,
            backend_d3d12,
            backend_metal,
            backend_gl,
            all(target_family = "wasm", feature = "gl")
        )),
        expect(unused_variables, reason = "the build has no backend with lent commands")
    )]
    #[cfg_attr(
        all(
            not(all(target_family = "wasm", feature = "gl")),
            any(backend_vulkan, backend_d3d12, backend_metal, backend_gl)
        ),
        expect(unused_variables, reason = "`web_objects` is only populated on WebGL2")
    )]
    pub(super) fn pass(pass: &mut dyn Any, web_objects: &mut WebObjectGuard) -> Option<LendPassPod> {
        #[cfg(backend_vulkan)]
        if let Some(pass) = pass.downcast_ref::<mln_vulkan::CustomLayerPass>() {
            use mln_vulkan::ash::vk::Handle as _;
            return Some(LendPassPod::Vulkan(mln_plugin_abi::pod::VulkanPassPod {
                context: vulkan_context(&pass.device),
                command_buffer: pass.command_buffer.as_raw(),
                render_pass: pass.render_pass.as_raw(),
                subpass: pass.subpass,
                sample_count: pass.samples.as_raw(),
                color_format: pass.color_format.as_raw() as u32,
                depth_stencil_format: pass.depth_stencil_format.as_raw() as u32,
            }));
        }
        #[cfg(backend_d3d12)]
        if let Some(pass) = pass.downcast_ref::<mln_d3d12::CustomLayerPass>() {
            use mln_d3d12::windows::core::Interface as _;
            return Some(LendPassPod::D3d12(mln_plugin_abi::pod::D3d12PassPod {
                device: pass.device.as_raw().addr() as u64,
                command_list: pass.command_list.as_raw().addr() as u64,
                render_target_view: pass.render_target.ptr as u64,
                depth_stencil_view: pass.depth_stencil.map_or(0, |view| view.ptr as u64),
                color_format: pass.color_format.0 as u32,
                depth_stencil_format: pass.depth_stencil_format.0 as u32,
            }));
        }
        #[cfg(backend_metal)]
        if let Some(pass) = pass.downcast_ref::<mln_mtl::CustomLayerPass>() {
            use mln_mtl::objc2::rc::Retained;
            let format =
                |format: Option<mln_mtl::objc2_metal::MTLPixelFormat>| format.map_or(0, |format| format.0 as u64);
            return Some(LendPassPod::Metal(mln_plugin_abi::pod::MetalPassPod {
                encoder: Retained::as_ptr(&pass.encoder).addr() as u64,
                command_buffer: Retained::as_ptr(&pass.command_buffer).addr() as u64,
                color_format: pass.formats.color.0 as u64,
                depth_format: format(pass.formats.depth),
                stencil_format: format(pass.formats.stencil),
                sample_count: pass.sample_count as u32,
            }));
        }
        #[cfg(any(backend_gl, all(target_family = "wasm", feature = "gl")))]
        if let Some(pass) = pass.downcast_ref::<mln_gl::CustomLayerPass>() {
            #[cfg(not(target_family = "wasm"))]
            let (framebuffer, web_context, web_framebuffer) =
                (pass.framebuffer.map_or(0, |framebuffer| framebuffer.0.get()), 0, 0);
            #[cfg(all(target_family = "wasm", feature = "gl"))]
            let (framebuffer, web_context, web_framebuffer) = (
                0,
                web_objects.insert(pass.webgl2().clone().into()),
                pass.web_framebuffer().map_or(0, |fb| web_objects.insert(fb.clone().into())),
            );
            return Some(LendPassPod::OpenGl(mln_plugin_abi::pod::OpenGlPassPod {
                framebuffer,
                web_context,
                web_framebuffer,
            }));
        }
        None
    }

    #[cfg(backend_vulkan)]
    fn vulkan_context(device: &mln_vulkan::RawDevice) -> mln_plugin_abi::pod::VulkanContextPod {
        use mln_vulkan::ash::vk::Handle as _;
        mln_plugin_abi::pod::VulkanContextPod {
            instance: device.instance.as_raw(),
            physical_device: device.physical_device.as_raw(),
            device: device.device.as_raw(),
            graphics_queue: device.queue.as_raw(),
            get_instance_proc_addr: device.get_instance_proc_addr as usize as u64,
            get_device_proc_addr: device.get_device_proc_addr as usize as u64,
            graphics_queue_family_index: device.queue_family_index,
        }
    }
}

// ---------------------------------------------------------------------------
// Layer descriptor validation & registration (validate everything before leaking)
// ---------------------------------------------------------------------------

enum ValidatedDefault {
    Float(f32),
    Bool(bool),
    Color(Color),
    Vec2([f32; 2]),
    LatLng(LatLng),
    Rotation(Rotation),
    String(String),
    Enum { variants: Vec<String>, default: u32 },
}

impl ValidatedDefault {
    fn supports_paint_binder(&self) -> bool {
        matches!(
            self,
            Self::Float(_) | Self::Color(_) | Self::Vec2(_) | Self::Rotation(_) | Self::Enum { .. } | Self::Bool(_)
        )
    }
}

struct ValidatedProperty {
    name: String,
    scope: PropertyScope,
    data_driven: bool,
    paint_lays_out: bool,
    transitions: bool,
    attribute: Option<String>,
    default: ValidatedDefault,
    resource: Option<ResourceSpec>,
}

struct ValidatedLayerType {
    name: String,
    source_kind: SourceKind,
    picks_tiles: bool,
    tile_order: TileOrder,
    terrain: OnTerrain,
    volume: bool,
    reports_content_elevation: bool,
    reads_style_images: bool,
    participates_in_placement: bool,
    properties: Vec<ValidatedProperty>,
}

fn validate_layer_type(desc: LayerDescJson) -> Result<ValidatedLayerType, Error> {
    if desc.name.is_empty() {
        return Err(Error::invalid_argument("layer.name must not be empty"));
    }
    let name = desc.name;
    let (source_kind, picks_tiles) = to_layer_input(desc.input);
    let tile_order = match desc.tile_order {
        TileOrderJson::ById => TileOrder::ById,
        TileOrderJson::ByY => TileOrder::ByY,
    };
    let terrain = match desc.terrain_mode {
        TerrainModeJson::Flat => OnTerrain::Flat,
        TerrainModeJson::Stands => OnTerrain::Stands { hides_behind_ground: false },
        TerrainModeJson::StandsHidingBehindGround => OnTerrain::Stands { hides_behind_ground: true },
        TerrainModeJson::Drapes => OnTerrain::Drapes,
    };

    if desc.properties.len() > MAX_DYNAMIC_PROPERTIES {
        return Err(Error::invalid_argument(format!(
            "layer '{name}' declares {} properties, exceeding maximum ({MAX_DYNAMIC_PROPERTIES})",
            desc.properties.len()
        )));
    }

    let mut properties = Vec::with_capacity(desc.properties.len());
    let mut names = HashSet::default();
    let mut paint_names = HashSet::default();
    let mut attributes = HashSet::default();
    let mut data_driven_paint = 0usize;

    for p in desc.properties {
        if p.name.is_empty() {
            return Err(Error::invalid_argument(format!("layer '{name}' has a property with an empty name")));
        }
        if !names.insert(p.name.clone()) {
            return Err(Error::invalid_argument(format!("layer '{name}' has duplicate property '{}'", p.name)));
        }
        let scope = match p.scope {
            PropertyScopeJson::Paint => PropertyScope::Paint,
            PropertyScopeJson::Layout => PropertyScope::Layout,
        };
        if scope == PropertyScope::Paint {
            paint_names.insert(p.name.clone());
            if p.data_driven {
                data_driven_paint += 1;
            }
        }
        let transitions = scope == PropertyScope::Paint && p.effective_transitions();

        let mut resource = None;
        let default = match p.default {
            PropertyDefaultJson::Resource { default_url, usage: raw_usage, kind } => {
                let mut usage = ResourceUse::NONE;
                for flag in raw_usage {
                    match flag {
                        ResourceUseFlagJson::Draw => usage |= ResourceUse::DRAW,
                        ResourceUseFlagJson::Layout => usage |= ResourceUse::LAYOUT,
                    }
                }
                if usage.is_empty() {
                    return Err(Error::invalid_argument(format!(
                        "property '{}': resource usage must not be empty",
                        p.name
                    )));
                }
                resource = Some(ResourceSpec { usage, kind });
                ValidatedDefault::String(default_url)
            }
            PropertyDefaultJson::Float { value } => {
                if !value.is_finite() {
                    return Err(Error::invalid_argument(format!("property '{}' default float must be finite", p.name)));
                }
                ValidatedDefault::Float(value)
            }
            PropertyDefaultJson::Bool { value } => ValidatedDefault::Bool(value),
            PropertyDefaultJson::Color { r, g, b, a } => {
                let color = validate_color(r, g, b, a, &format!("property '{}' default color", p.name))?;
                ValidatedDefault::Color(color)
            }
            PropertyDefaultJson::Vec2 { x, y } => {
                if !x.is_finite() || !y.is_finite() {
                    return Err(Error::invalid_argument(format!("property '{}' default vec2 must be finite", p.name)));
                }
                ValidatedDefault::Vec2([x, y])
            }
            PropertyDefaultJson::LatLng { latitude, longitude } => {
                let ll = LatLng::new(latitude, longitude).map_err(|err| {
                    Error::invalid_argument(format!("property '{}' invalid default lat_lng: {err}", p.name))
                })?;
                ValidatedDefault::LatLng(ll)
            }
            PropertyDefaultJson::RotationDegrees { value } => {
                if !value.is_finite() {
                    return Err(Error::invalid_argument(format!(
                        "property '{}' default rotation_degrees must be finite",
                        p.name
                    )));
                }
                ValidatedDefault::Rotation(Rotation::new(f64::from(value)))
            }
            PropertyDefaultJson::String { value } => ValidatedDefault::String(value),
            PropertyDefaultJson::Enum { variants, default_index } => {
                if variants.is_empty() {
                    return Err(Error::invalid_argument(format!(
                        "enum property '{}' must declare at least one variant",
                        p.name
                    )));
                }
                if (default_index as usize) >= variants.len() {
                    return Err(Error::invalid_argument(format!(
                        "enum property '{}' default index {default_index} is out of range for {} variants",
                        p.name,
                        variants.len()
                    )));
                }
                let mut seen_variants = HashSet::default();
                for v in &variants {
                    if !seen_variants.insert(v.clone()) {
                        return Err(Error::invalid_argument(format!(
                            "enum property '{}' has duplicate variant '{v}'",
                            p.name
                        )));
                    }
                }
                ValidatedDefault::Enum { variants, default: default_index }
            }
        };

        let attribute = if p.attribute_name.is_empty() {
            None
        } else {
            if scope != PropertyScope::Paint {
                return Err(Error::invalid_argument(format!(
                    "property '{}': attribute_name is only supported on paint properties",
                    p.name
                )));
            }
            if !p.data_driven {
                return Err(Error::invalid_argument(format!(
                    "property '{}': attribute_name requires data_driven",
                    p.name
                )));
            }
            if !default.supports_paint_binder() {
                return Err(Error::invalid_argument(format!(
                    "property '{}': attribute_name is only supported on float, color, vec2, rotation, enum, and bool paint properties",
                    p.name
                )));
            }
            if !attributes.insert(p.attribute_name.clone()) {
                return Err(Error::invalid_argument(format!(
                    "layer '{name}' has duplicate attribute '{}'",
                    p.attribute_name
                )));
            }
            Some(p.attribute_name)
        };

        if let Some(spec) = resource {
            let paint = scope == PropertyScope::Paint;
            if paint && spec.usage != ResourceUse::DRAW {
                return Err(Error::invalid_argument(format!(
                    "property '{}': only drawing reads a paint resource property",
                    p.name
                )));
            }
            if paint && p.data_driven {
                return Err(Error::invalid_argument(format!(
                    "property '{}': paint resource properties name one file for the layer",
                    p.name
                )));
            }
            if !paint && source_kind != SourceKind::Geometry {
                return Err(Error::invalid_argument(format!(
                    "property '{}': layout resource properties need a geometry layer",
                    p.name
                )));
            }
            if attribute.is_some() || p.paint_lays_out {
                return Err(Error::invalid_argument(format!(
                    "property '{}': resource properties take no attribute and don't lay out paint",
                    p.name
                )));
            }
            if transitions {
                return Err(Error::invalid_argument(format!(
                    "property '{}': resource properties do not support transitions",
                    p.name
                )));
            }
        }

        properties.push(ValidatedProperty {
            name: p.name,
            scope,
            data_driven: p.data_driven,
            paint_lays_out: p.paint_lays_out,
            transitions,
            attribute,
            default,
            resource,
        });
    }

    if data_driven_paint > MAX_DYNAMIC_DATA_DRIVEN_PAINT {
        return Err(Error::invalid_argument(format!(
            "layer '{name}' has {data_driven_paint} data-driven paint properties, exceeding maximum ({MAX_DYNAMIC_DATA_DRIVEN_PAINT})"
        )));
    }

    for prop in &properties {
        if let Some(base) = prop.name.strip_suffix("-transition")
            && paint_names.contains(base)
        {
            return Err(Error::invalid_argument(format!(
                "property '{}' collides with paint transition property for '{base}'",
                prop.name
            )));
        }
    }

    Ok(ValidatedLayerType {
        name,
        source_kind,
        picks_tiles,
        tile_order,
        terrain,
        volume: desc.is_volume,
        reports_content_elevation: desc.reports_content_elevation,
        reads_style_images: desc.reads_style_images,
        participates_in_placement: desc.participates_in_placement,
        properties,
    })
}

fn leak_str(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

pub(crate) struct StagedLayer {
    validated: ValidatedLayerType,
    registration_id: u64,
    target: Weak<GuestTarget>,
}

impl StagedLayer {
    pub(crate) fn name(&self) -> &str {
        &self.validated.name
    }

    pub(crate) fn leak(self) -> Result<&'static DynamicLayerType, Error> {
        leak_layer_type(self.validated, self.registration_id, self.target)
    }
}

fn leak_layer_type(
    validated: ValidatedLayerType,
    registration_id: u64,
    target: Weak<GuestTarget>,
) -> Result<&'static DynamicLayerType, Error> {
    let name = leak_str(validated.name);
    let properties: Vec<DynamicPropertyDesc> = validated
        .properties
        .into_iter()
        .map(|p| {
            let default = match p.default {
                ValidatedDefault::Float(v) => DynamicDefault::Float(v),
                ValidatedDefault::Bool(v) => DynamicDefault::Bool(v),
                ValidatedDefault::Color(v) => DynamicDefault::Color(v),
                ValidatedDefault::Vec2(v) => DynamicDefault::Vec2(v),
                ValidatedDefault::LatLng(v) => DynamicDefault::LatLng(v),
                ValidatedDefault::Rotation(v) => DynamicDefault::Rotation(v),
                ValidatedDefault::String(v) => DynamicDefault::String(leak_str(v)),
                ValidatedDefault::Enum { variants, default } => {
                    let leaked_variants: Vec<&'static str> = variants.into_iter().map(leak_str).collect();
                    DynamicDefault::Enum { variants: Box::leak(leaked_variants.into_boxed_slice()), default }
                }
            };
            DynamicPropertyDesc {
                name: leak_str(p.name),
                scope: p.scope,
                data_driven: p.data_driven,
                default,
                attribute: p.attribute.map(leak_str),
                paint_lays_out: p.paint_lays_out,
                resource: p.resource,
                transitions: p.transitions,
            }
        })
        .collect();

    let style_type = DynamicStyleLayerType::leak(DynamicLayerDesc {
        info: LayerTypeInfo { name, source: validated.source_kind, from_json: true },
        properties,
        reports_content_elevation: validated.reports_content_elevation,
    })
    .map_err(|e| Error::invalid_argument(e.to_string()))?;

    let config = DynamicLayerConfig {
        style: style_type,
        tile_order: validated.tile_order,
        terrain: validated.terrain,
        volume: validated.volume,
        picks_tiles: validated.picks_tiles,
        reads_style_images: validated.reads_style_images,
        participates_in_placement: validated.participates_in_placement,
    };
    let handler: Arc<dyn DynamicLayerHandler> = Arc::new(PluginLayerHandler { name, registration_id, target });
    Ok(DynamicLayerType::leak(config, handler))
}

pub(crate) fn register_layer(owner: HandleOwner, req: &[u8], payload: &[u8]) -> Result<HostReply, Error> {
    let desc: LayerDescJson = decode_json(req).map_err(abi_error)?;
    let validated = validate_layer_type(desc)?;
    let registration_id = next_handle();
    let target = parse_registration_target(owner, payload, registration_id, true)?;

    with_registration(|builder, staged| {
        if builder.has_layer_type(&validated.name) || staged.has_layer_type(&validated.name) {
            return Err(Error::new(
                ErrorKind::AlreadyExists,
                format!("layer type '{}' is already registered", validated.name),
            ));
        }
        Ok(())
    })?;

    Ok(HostReply::reply(pod::encode_u64(registration_id).to_vec()).with_on_commit(move || {
        with_registration(|builder, staged| {
            if builder.has_layer_type(&validated.name) || staged.has_layer_type(&validated.name) {
                return Err(Error::new(
                    ErrorKind::AlreadyExists,
                    format!("layer type '{}' is already registered", validated.name),
                ));
            }
            target.accept();
            let weak = Arc::downgrade(&target);
            staged.stage_layer(StagedLayer { validated, registration_id, target: weak }, target);
            Ok(())
        })
    }))
}
