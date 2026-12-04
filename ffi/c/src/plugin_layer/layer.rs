//! Layer type schema validation, registration, and C vtable bridge for
//! `DynamicLayerType`.

use core::ffi::c_void;
use std::any::Any;
use std::sync::Arc;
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
use mln_style::error::{Error as StyleError, ErrorKind};
use mln_style::feature::{FeatureState, GeometryCollection, GeometryTileFeature};
use mln_style::hash::HashSet;
use mln_style::layer::dynamic::{
    DynamicDefault, DynamicLayerDesc, DynamicPropertyDesc, DynamicStyleLayerType, MAX_DYNAMIC_DATA_DRIVEN_PAINT,
    MAX_DYNAMIC_PROPERTIES, ResourceSpec, ResourceUse,
};
use mln_style::layer::{LayerTypeInfo, PropertyScope, SourceKind};
use mln_style::types::{Rotation, TranslateAnchorType};

use crate::abi::{Fields, read_sized};
use crate::error::Error;
use crate::generated::abi::{KNOWN_PLUGIN_PROPERTY_FLAGS, KNOWN_PLUGIN_RESOURCE_USE_FLAGS};
use crate::generated::types::{
    MLN_PLUGIN_ALIGNMENT_MAP, MLN_PLUGIN_HIT_AT_DISTANCE, MLN_PLUGIN_HIT_IN_PLACE, MLN_PLUGIN_LEND_AT_BEFORE_PASSES,
    MLN_PLUGIN_LEND_AT_PASS, MLN_PLUGIN_OVERLAP_ALWAYS, MLN_PLUGIN_OVERLAP_COOPERATIVE, MLN_PLUGIN_OVERLAP_NEVER,
    MLN_PLUGIN_PROPERTY_FLAG_DATA_DRIVEN, MLN_PLUGIN_PROPERTY_FLAG_NO_TRANSITIONS,
    MLN_PLUGIN_PROPERTY_FLAG_PAINT_LAYS_OUT, MLN_PLUGIN_PROPERTY_SCOPE_LAYOUT, MLN_PLUGIN_PROPERTY_SCOPE_PAINT,
    MLN_PLUGIN_PROPERTY_TYPE_BOOL, MLN_PLUGIN_PROPERTY_TYPE_COLOR, MLN_PLUGIN_PROPERTY_TYPE_ENUM,
    MLN_PLUGIN_PROPERTY_TYPE_FLOAT, MLN_PLUGIN_PROPERTY_TYPE_LAT_LNG, MLN_PLUGIN_PROPERTY_TYPE_RESOURCE,
    MLN_PLUGIN_PROPERTY_TYPE_ROTATION, MLN_PLUGIN_PROPERTY_TYPE_STRING, MLN_PLUGIN_PROPERTY_TYPE_VEC2,
    MLN_PLUGIN_RENDER_PASS_OPAQUE, MLN_PLUGIN_RENDER_PASS_TRANSLUCENT, MLN_PLUGIN_RESOURCE_USE_DRAW,
    MLN_PLUGIN_RESOURCE_USE_LAYOUT, MLN_PLUGIN_TERRAIN_DRAPES, MLN_PLUGIN_TERRAIN_FLAT, MLN_PLUGIN_TERRAIN_STANDS,
    MLN_PLUGIN_TERRAIN_STANDS_HIDING_BEHIND_GROUND, MLN_PLUGIN_TILE_ORDER_BY_ID, MLN_PLUGIN_TILE_ORDER_BY_Y,
    MLN_STATUS_OK, mln_diagnostic, mln_plugin_after_gpu, mln_plugin_color, mln_plugin_draws, mln_plugin_evaluate_cx,
    mln_plugin_evaluated_layer, mln_plugin_evaluation_result, mln_plugin_frame_query_cx, mln_plugin_hit_cx,
    mln_plugin_layer_destroy_tile_resources_fn, mln_plugin_layer_type_desc, mln_plugin_layer_vtable,
    mln_plugin_lend_encoder_data, mln_plugin_lend_frame, mln_plugin_lend_parameters, mln_plugin_lend_pass_data,
    mln_plugin_placement_params, mln_plugin_prepare_cx, mln_plugin_resource_builder, mln_plugin_resource_decode_cx,
    mln_plugin_terrain_mode, mln_plugin_tile_build_cx, mln_plugin_tile_cx, mln_plugin_tile_geometry,
    mln_plugin_tile_geometry_builder, mln_plugin_tile_order, mln_plugin_update_cx, mln_plugin_vec2,
    mln_registry_builder, mln_render_backend, mln_status,
};
use crate::plugin_layer::context::{
    CBucket, CBucketBuilder, CBuildCx, CEvaluateCx, CEvaluatedLayer, CPrepareCx, CResourceBuilder, CResourceDecodeCx,
    CTileCx, CUpdateCx,
};
use crate::plugin_layer::query::{CFrameQueryCx, CHitCx};
use crate::plugin_layer::resources::{CAfterGpu, CDraws};
use crate::plugin_layer::{to_color, to_layer_input, to_translate_anchor};
use crate::{buffer, geo, log_target, projection, registry, render_session};

// ---------------------------------------------------------------------------
// Per-tile state wrapper (leak-proof Drop & reuse)
// ---------------------------------------------------------------------------

pub(crate) struct CTileState {
    pub(crate) ptr: *mut c_void,
    type_user_data: *mut c_void,
    destroy: mln_plugin_layer_destroy_tile_resources_fn,
}

impl Drop for CTileState {
    fn drop(&mut self) {
        if !self.ptr.is_null()
            && let Some(destroy) = self.destroy
        {
            // SAFETY: `self.ptr` was created by `create_tile` and has not been destroyed yet.
            unsafe { destroy(self.type_user_data, self.ptr) };
        }
    }
}

// ---------------------------------------------------------------------------
// C vtable bridge
// ---------------------------------------------------------------------------

struct CLayerHandler {
    name: &'static str,
    vtable: mln_plugin_layer_vtable,
    user_data: *mut c_void,
}

// SAFETY: The C plugin API specifies that `type_user_data` and vtable function
// pointers live for the process lifetime and `build_bucket` is thread-safe.
unsafe impl Send for CLayerHandler {}
// SAFETY: As above.
unsafe impl Sync for CLayerHandler {}

struct CLayerInstance {
    name: &'static str,
    vtable: mln_plugin_layer_vtable,
    type_user_data: *mut c_void,
    instance: *mut c_void,
    warned_unsupported_lend: bool,
}

impl Drop for CLayerInstance {
    fn drop(&mut self) {
        if let Some(destroy) = self.vtable.destroy_instance {
            // SAFETY: `self.instance` was created by `create_instance` on the render thread.
            unsafe { destroy(self.type_user_data, self.instance) };
        }
    }
}

/// Fallback instance returned if a C `create_instance` callback returns an error.
struct DisabledLayerInstance;

impl DynamicLayerInstance for DisabledLayerInstance {
    fn evaluate(&mut self, _cx: &mut DynamicEvaluateCx<'_>) -> Evaluation {
        Evaluation::NONE
    }
}

impl DynamicLayerHandler for CLayerHandler {
    fn create_instance(&self, values: &DynamicLayerValues) -> Box<dyn DynamicLayerInstance> {
        let Some(create_fn) = self.vtable.create_instance else {
            return Box::new(DisabledLayerInstance);
        };
        let eval_wrapper = CEvaluatedLayer { inner: &values.evaluated };
        let mut instance: *mut c_void = core::ptr::null_mut();
        // SAFETY: `eval_wrapper` lives across the synchronous call and `instance` is writable.
        let status = unsafe {
            create_fn(self.user_data, (&raw const eval_wrapper).cast::<mln_plugin_evaluated_layer>(), &raw mut instance)
        };
        if status != MLN_STATUS_OK {
            tracing::error!(
                target: log_target::GENERAL,
                layer_type = self.name,
                status,
                "plugin layer create_instance failed; disabling layer instance"
            );
            return Box::new(DisabledLayerInstance);
        }
        Box::new(CLayerInstance {
            name: self.name,
            vtable: self.vtable,
            type_user_data: self.user_data,
            instance,
            warned_unsupported_lend: false,
        })
    }

    fn tile_fade(&self, layer: &DynamicEvaluatedLayer) -> Duration {
        let Some(fade_fn) = self.vtable.tile_fade_ns else {
            return Duration::ZERO;
        };
        let eval_wrapper = CEvaluatedLayer { inner: layer };
        // SAFETY: `eval_wrapper` lives across the synchronous call.
        let ns = unsafe { fade_fn(self.user_data, (&raw const eval_wrapper).cast::<mln_plugin_evaluated_layer>()) };
        Duration::from_nanos(ns)
    }

    fn build_bucket(&self, cx: &mut DynamicBuildCx<'_>) -> Result<Option<DynamicBucket>, StyleError> {
        let Some(build_fn) = self.vtable.build_tile_geometry else {
            return Ok(None);
        };
        let mut c_cx = CBuildCx::new(cx)?;
        let mut c_builder = CBucketBuilder::new();
        // SAFETY: `c_cx` and `c_builder` live across the synchronous call.
        let status = unsafe {
            build_fn(
                self.user_data,
                (&raw mut c_cx).cast::<mln_plugin_tile_build_cx>(),
                (&raw mut c_builder).cast::<mln_plugin_tile_geometry_builder>(),
            )
        };
        c_builder.bucket.draw_resources = c_cx.take_draw_resources();
        // Drop `c_cx` (releasing borrow of `cx`) before taking binders.
        drop(c_cx);
        if status != MLN_STATUS_OK {
            return Err(StyleError::failed(format!(
                "plugin layer '{}' build_tile_geometry failed with status {status}",
                self.name
            )));
        }
        if c_builder.bucket.is_empty() {
            return Ok(None);
        }
        c_builder.bucket.binders = cx.take_binders();
        Ok(Some(c_builder.bucket))
    }

    fn decode_resource(
        &self,
        kind: u32,
        url: &str,
        bytes: &[u8],
        out: &mut ResourceDecodeBuilder,
    ) -> Result<(), StyleError> {
        let Some(decode_fn) = self.vtable.decode_resource else {
            return Err(StyleError::failed(format!("plugin layer '{}' has no decode_resource callback", self.name)));
        };
        let c_cx = CResourceDecodeCx { kind, url, bytes };
        let mut c_out = CResourceBuilder { out };
        // SAFETY: `c_cx` and `c_out` live across the synchronous call.
        let status = unsafe {
            decode_fn(
                self.user_data,
                (&raw const c_cx).cast::<mln_plugin_resource_decode_cx>(),
                (&raw mut c_out).cast::<mln_plugin_resource_builder>(),
            )
        };
        if status != MLN_STATUS_OK {
            return Err(StyleError::failed(format!(
                "plugin layer '{}' decode_resource failed with status {status}",
                self.name
            )));
        }
        Ok(())
    }

    fn query_radius(&self, bucket: &DynamicBucket, layer: &DynamicEvaluatedLayer) -> f32 {
        let Some(radius_fn) = self.vtable.query_radius else {
            return 0.0;
        };
        let c_bucket = CBucket::new(bucket);
        let c_eval = CEvaluatedLayer { inner: layer };
        // SAFETY: both wrappers live across the synchronous call.
        unsafe {
            radius_fn(
                self.user_data,
                (&raw const c_bucket).cast::<mln_plugin_tile_geometry>(),
                (&raw const c_eval).cast::<mln_plugin_evaluated_layer>(),
            )
        }
    }
}

impl DynamicLayerInstance for CLayerInstance {
    fn evaluate(&mut self, cx: &mut DynamicEvaluateCx<'_>) -> Evaluation {
        let Some(eval_fn) = self.vtable.evaluate else {
            return Evaluation::NONE;
        };
        let c_eval_layer = CEvaluatedLayer { inner: cx.evaluated };
        let time_point = cx.time_point();
        let c_cx = CEvaluateCx { evaluated: &c_eval_layer, parameters: cx.parameters, time_point };
        let mut out = mln_plugin_evaluation_result {
            size: size_of::<mln_plugin_evaluation_result>() as u32,
            passes: 0,
            has_solid_color: false,
            solid_color: mln_plugin_color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 },
            drapes_by_bearing: false,
            drapes_by_zoom: false,
            needs_repaint: false,
            has_repaint_after: false,
            repaint_after_ns: 0,
            reads_collision_shapes: false,
            reads_backdrop: false,
            blends: false,
            has_placement: false,
            placement: mln_plugin_placement_params {
                size: size_of::<mln_plugin_placement_params>() as u32,
                overlap: MLN_PLUGIN_OVERLAP_NEVER,
                ignore_placement: false,
                pitch_with_map: false,
                rotate_with_map: false,
                translate_px: mln_plugin_vec2 { x: 0.0, y: 0.0 },
                translate_anchor: MLN_PLUGIN_ALIGNMENT_MAP,
                box_scale: 1.0,
            },
        };
        // SAFETY: `c_cx` and `out` live across the synchronous call.
        unsafe {
            eval_fn(
                self.type_user_data,
                self.instance,
                (&raw const c_cx).cast::<mln_plugin_evaluate_cx>(),
                &raw mut out,
            );
        }
        let opaque = out.passes & MLN_PLUGIN_RENDER_PASS_OPAQUE != 0;
        let draws = opaque || (out.passes & MLN_PLUGIN_RENDER_PASS_TRANSLUCENT != 0);
        let solid = out.has_solid_color.then(|| to_color(out.solid_color));
        let repaint_at = if out.has_repaint_after {
            time_point.and_then(|t| t.checked_add(Duration::from_nanos(out.repaint_after_ns)))
        } else {
            None
        };
        let placement = out.has_placement.then(|| {
            let p = out.placement;
            let overlap = match p.overlap {
                MLN_PLUGIN_OVERLAP_ALWAYS => Overlap::Always,
                MLN_PLUGIN_OVERLAP_COOPERATIVE => Overlap::Cooperative,
                _ => Overlap::Never,
            };
            let translate_anchor = to_translate_anchor(p.translate_anchor).unwrap_or(TranslateAnchorType::Map);
            let box_scale = if p.box_scale > 0.0 && p.box_scale.is_finite() { p.box_scale } else { 1.0 };
            DynamicPlacementParams {
                overlap,
                ignore_placement: p.ignore_placement,
                pitch_with_map: p.pitch_with_map,
                rotate_with_map: p.rotate_with_map,
                translate_px: [p.translate_px.x, p.translate_px.y],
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
        let Some(update_fn) = self.vtable.update else {
            return;
        };
        let c_cx = CUpdateCx::new(cx, tiles);
        // SAFETY: `c_cx` lives across the synchronous call.
        unsafe {
            update_fn(self.type_user_data, self.instance, (&raw const c_cx).cast_mut().cast::<mln_plugin_update_cx>());
        };
    }

    fn tile(
        &mut self,
        cx: &mut DynamicTileCx<'_, '_>,
        tile: &DynamicFrameTile<'_>,
        previous: Option<Box<dyn Any>>,
    ) -> Option<Box<dyn Any>> {
        let create_fn = self.vtable.create_tile_resources?;
        let prev_state: Option<CTileState> = previous.and_then(|b| b.downcast::<CTileState>().ok()).map(|b| *b);
        let prev_ptr = prev_state.as_ref().map_or(core::ptr::null_mut(), |s| s.ptr);
        let c_cx = CTileCx::new(cx, tile);
        let mut out_ptr: *mut c_void = core::ptr::null_mut();
        // SAFETY: `c_cx` and `out_ptr` live across the synchronous call.
        let status = unsafe {
            create_fn(
                self.type_user_data,
                self.instance,
                (&raw const c_cx).cast_mut().cast::<mln_plugin_tile_cx>(),
                prev_ptr,
                &raw mut out_ptr,
            )
        };
        if status != MLN_STATUS_OK || out_ptr.is_null() {
            // `prev_state` drops here and calls `destroy_tile_resources` if non-null.
            return None;
        }
        if !prev_ptr.is_null() && out_ptr == prev_ptr {
            // Caller reused the previous resources pointer; transfer ownership back without destroying.
            return prev_state.map(|s| -> Box<dyn Any> { Box::new(s) });
        }
        // Destroy any un-reused previous resources before returning the new one.
        drop(prev_state);
        Some(Box::new(CTileState {
            ptr: out_ptr,
            type_user_data: self.type_user_data,
            destroy: self.vtable.destroy_tile_resources,
        }))
    }

    fn prepare(&mut self, cx: &mut DynamicPrepareCx<'_, '_>, tiles: &[DynamicFrameTile<'_>], out: &mut Draws) {
        let Some(prepare_fn) = self.vtable.prepare else {
            return;
        };
        let c_cx = CPrepareCx::new(cx, tiles);
        let mut c_draws = CDraws::new(out);
        // SAFETY: `c_cx` and `c_draws` live across the synchronous call.
        unsafe {
            prepare_fn(
                self.type_user_data,
                self.instance,
                (&raw const c_cx).cast_mut().cast::<mln_plugin_prepare_cx>(),
                (&raw mut c_draws).cast::<mln_plugin_draws>(),
            );
        }
    }

    fn lend(&mut self, at: LendAt, lent: Lent<'_>) {
        let Some(lend_fn) = self.vtable.lend.filter(|_| !crate::process_exit::exiting()) else {
            return;
        };
        let Lent { raw, frame, projection: frame_projection, layer_depth, after_gpu } = lent;
        let mut web_objects = native::WebObjectGuard::default();
        let (c_at, data) = match at {
            LendAt::BeforePasses => {
                let Some((backend, encoder)) = native::encoder(raw, &mut web_objects) else {
                    self.warn_unsupported_lend();
                    return;
                };
                (
                    MLN_PLUGIN_LEND_AT_BEFORE_PASSES,
                    crate::generated::types::mln_plugin_lend_data {
                        before_passes: crate::generated::types::mln_plugin_lend_before_passes { backend, encoder },
                    },
                )
            }
            LendAt::Pass => {
                let Some((backend, pass)) = native::pass(raw, &mut web_objects) else {
                    self.warn_unsupported_lend();
                    return;
                };
                (
                    MLN_PLUGIN_LEND_AT_PASS,
                    crate::generated::types::mln_plugin_lend_data {
                        pass: crate::generated::types::mln_plugin_lend_pass {
                            backend,
                            pass,
                            layer_depth: layer_depth.unwrap_or(0.0),
                        },
                    },
                )
            }
        };
        let view = frame.view().map_view(f64::from(frame.pixel_ratio()));
        let lend_frame = mln_plugin_lend_frame {
            view: projection::from_map_view(&view),
            frame_projection: render_session::frame_projection(frame_projection),
            width: frame.size().width,
            height: frame.size().height,
        };
        let c_after_gpu = CAfterGpu { inner: after_gpu.clone() };
        let parameters = mln_plugin_lend_parameters {
            size: size_of::<mln_plugin_lend_parameters>() as u32,
            at: c_at,
            frame: lend_frame,
            data,
            after_gpu: (&raw const c_after_gpu).cast::<mln_plugin_after_gpu>(),
        };
        // SAFETY: `parameters`, `c_after_gpu`, and `web_objects` stay valid until `lend_fn` returns.
        unsafe { lend_fn(self.type_user_data, self.instance, &raw const parameters) };
    }

    fn hit(
        &self,
        values: &DynamicLayerValues,
        region: &QueryRegion<'_>,
        feature: &dyn GeometryTileFeature,
        geometry: &GeometryCollection,
        feature_state: &FeatureState,
    ) -> Hit {
        let Some(hit_fn) = self.vtable.hit else {
            return Hit::Miss;
        };
        let c_cx = CHitCx::new(values, region, feature, geometry, feature_state);
        let mut distance = 0.0f64;
        // SAFETY: `c_cx` and `distance` live across the synchronous call.
        let res = unsafe {
            hit_fn(self.type_user_data, self.instance, (&raw const c_cx).cast::<mln_plugin_hit_cx>(), &raw mut distance)
        };
        match res {
            MLN_PLUGIN_HIT_IN_PLACE => Hit::InPlace,
            MLN_PLUGIN_HIT_AT_DISTANCE => Hit::At(distance),
            _ => Hit::Miss,
        }
    }

    fn hit_frame(&self, query: &DynamicFrameQuery<'_>, hits: &mut Vec<Feature>) {
        let Some(hit_frame_fn) = self.vtable.hit_frame else {
            return;
        };
        let mut c_cx = CFrameQueryCx::new(query, hits);
        // SAFETY: `c_cx` lives across the synchronous call.
        unsafe {
            hit_frame_fn(self.type_user_data, self.instance, (&raw mut c_cx).cast::<mln_plugin_frame_query_cx>());
        }
    }
}

impl CLayerInstance {
    fn warn_unsupported_lend(&mut self) {
        if !self.warned_unsupported_lend {
            self.warned_unsupported_lend = true;
            tracing::warn!(
                target: log_target::GENERAL,
                layer_type = self.name,
                "Draws::lend is not supported on the active render backend; WebGPU raw handle lending awaits maplibre/mln-rs#263"
            );
        }
    }
}

/// The header's variants of the backends' lent raw GPU commands. A backend
/// without one, such as WebGPU (maplibre/mln-rs#263), gives the plugin nothing
/// to draw with.
mod native {
    #[cfg(backend_vulkan)]
    use core::ffi::c_void;

    use super::{Any, mln_plugin_lend_encoder_data, mln_plugin_lend_pass_data, mln_render_backend};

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
        expect(unused_variables, unused_mut, reason = "the build has no backend with lent commands")
    )]
    #[cfg_attr(
        all(
            not(all(target_family = "wasm", feature = "gl")),
            any(backend_vulkan, backend_d3d12, backend_metal, backend_gl)
        ),
        expect(unused_variables, reason = "`web_objects` is only populated on WebGL2")
    )]
    pub(super) fn encoder(
        encoder: &mut dyn Any,
        web_objects: &mut WebObjectGuard,
    ) -> Option<(mln_render_backend, mln_plugin_lend_encoder_data)> {
        // SAFETY: zeros are a valid union of pointers and integers.
        let mut data: mln_plugin_lend_encoder_data = unsafe { core::mem::zeroed() };
        #[cfg(backend_vulkan)]
        if let Some(encoder) = encoder.downcast_ref::<mln_vulkan::CustomLayerEncoder>() {
            use mln_vulkan::ash::vk::Handle as _;
            data.vulkan = crate::generated::types::mln_plugin_vulkan_encoder {
                context: vulkan_context(&encoder.device),
                command_buffer: encoder.command_buffer.as_raw() as *mut c_void,
            };
            return Some((crate::generated::types::MLN_RENDER_BACKEND_VULKAN, data));
        }
        #[cfg(backend_d3d12)]
        if let Some(encoder) = encoder.downcast_ref::<mln_d3d12::CustomLayerEncoder>() {
            use mln_d3d12::windows::core::Interface as _;
            data.d3d12 = crate::generated::types::mln_plugin_d3d12_encoder {
                device: encoder.device.as_raw(),
                command_list: encoder.command_list.as_raw(),
            };
            return Some((crate::generated::types::MLN_RENDER_BACKEND_D3D12, data));
        }
        #[cfg(backend_metal)]
        if let Some(encoder) = encoder.downcast_ref::<mln_mtl::CustomLayerEncoder>() {
            data.metal = crate::generated::types::mln_plugin_metal_encoder {
                command_buffer: objc2::rc::Retained::as_ptr(&encoder.command_buffer).cast_mut().cast(),
            };
            return Some((crate::generated::types::MLN_RENDER_BACKEND_METAL, data));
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
            data.open_gl = crate::generated::types::mln_plugin_open_gl_encoder { web_context };
            return Some((crate::generated::types::MLN_RENDER_BACKEND_OPEN_GL, data));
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
        expect(unused_variables, unused_mut, reason = "the build has no backend with lent commands")
    )]
    #[cfg_attr(
        all(
            not(all(target_family = "wasm", feature = "gl")),
            any(backend_vulkan, backend_d3d12, backend_metal, backend_gl)
        ),
        expect(unused_variables, reason = "`web_objects` is only populated on WebGL2")
    )]
    pub(super) fn pass(
        pass: &mut dyn Any,
        web_objects: &mut WebObjectGuard,
    ) -> Option<(mln_render_backend, mln_plugin_lend_pass_data)> {
        // SAFETY: zeros are a valid union of pointers and integers.
        let mut data: mln_plugin_lend_pass_data = unsafe { core::mem::zeroed() };
        #[cfg(backend_vulkan)]
        if let Some(pass) = pass.downcast_ref::<mln_vulkan::CustomLayerPass>() {
            use mln_vulkan::ash::vk::Handle as _;
            data.vulkan = crate::generated::types::mln_plugin_vulkan_pass {
                context: vulkan_context(&pass.device),
                command_buffer: pass.command_buffer.as_raw() as *mut c_void,
                render_pass: pass.render_pass.as_raw(),
                subpass: pass.subpass,
                sample_count: pass.samples.as_raw(),
                color_format: pass.color_format.as_raw() as u32,
                depth_stencil_format: pass.depth_stencil_format.as_raw() as u32,
            };
            return Some((crate::generated::types::MLN_RENDER_BACKEND_VULKAN, data));
        }
        #[cfg(backend_d3d12)]
        if let Some(pass) = pass.downcast_ref::<mln_d3d12::CustomLayerPass>() {
            use mln_d3d12::windows::core::Interface as _;
            data.d3d12 = crate::generated::types::mln_plugin_d3d12_pass {
                device: pass.device.as_raw(),
                command_list: pass.command_list.as_raw(),
                render_target_view: pass.render_target.ptr as u64,
                color_format: pass.color_format.0 as u32,
                depth_stencil_view: pass.depth_stencil.map_or(0, |view| view.ptr as u64),
                depth_stencil_format: pass.depth_stencil_format.0 as u32,
            };
            return Some((crate::generated::types::MLN_RENDER_BACKEND_D3D12, data));
        }
        #[cfg(backend_metal)]
        if let Some(pass) = pass.downcast_ref::<mln_mtl::CustomLayerPass>() {
            use mln_mtl::objc2::rc::Retained;
            let format =
                |format: Option<mln_mtl::objc2_metal::MTLPixelFormat>| format.map_or(0, |format| format.0 as u64);
            data.metal = crate::generated::types::mln_plugin_metal_pass {
                encoder: Retained::as_ptr(&pass.encoder).cast_mut().cast(),
                command_buffer: Retained::as_ptr(&pass.command_buffer).cast_mut().cast(),
                color_format: pass.formats.color.0 as u64,
                depth_format: format(pass.formats.depth),
                stencil_format: format(pass.formats.stencil),
                sample_count: pass.sample_count as u32,
            };
            return Some((crate::generated::types::MLN_RENDER_BACKEND_METAL, data));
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
            data.open_gl =
                crate::generated::types::mln_plugin_open_gl_pass { framebuffer, web_context, web_framebuffer };
            return Some((crate::generated::types::MLN_RENDER_BACKEND_OPEN_GL, data));
        }
        None
    }

    /// The header's descriptor of a Vulkan device, as
    /// `mln_gpu_device_get_vulkan_context()` reports it.
    #[cfg(backend_vulkan)]
    fn vulkan_context(device: &mln_vulkan::RawDevice) -> crate::generated::types::mln_vulkan_context_descriptor {
        use mln_vulkan::ash::vk::Handle as _;
        crate::generated::types::mln_vulkan_context_descriptor {
            instance: device.instance.as_raw() as *mut c_void,
            physical_device: device.physical_device.as_raw() as *mut c_void,
            device: device.device.as_raw() as *mut c_void,
            graphics_queue: device.queue.as_raw() as *mut c_void,
            graphics_queue_family_index: device.queue_family_index,
            get_instance_proc_addr: device.get_instance_proc_addr as *mut c_void,
            get_device_proc_addr: device.get_device_proc_addr as *mut c_void,
        }
    }
}

// ---------------------------------------------------------------------------
// Validation & registration (validate everything before leaking anything!)
// ---------------------------------------------------------------------------

enum ValidatedDefault {
    Float(f32),
    Bool(bool),
    Color(mln_style::color::Color),
    Vec2([f32; 2]),
    LatLng(mln_style::geo::LatLng),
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

    fn default_transitions(&self) -> bool {
        matches!(self, Self::Float(_) | Self::Color(_) | Self::Vec2(_) | Self::LatLng(_) | Self::Rotation(_))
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
    vtable: mln_plugin_layer_vtable,
    user_data: *mut c_void,
}

fn to_tile_order(order: mln_plugin_tile_order) -> Result<TileOrder, Error> {
    match order {
        MLN_PLUGIN_TILE_ORDER_BY_ID => Ok(TileOrder::ById),
        MLN_PLUGIN_TILE_ORDER_BY_Y => Ok(TileOrder::ByY),
        _ => Err(Error::invalid_argument(format!("unknown mln_plugin_tile_order {order}"))),
    }
}

fn to_terrain_mode(mode: mln_plugin_terrain_mode) -> Result<OnTerrain, Error> {
    match mode {
        MLN_PLUGIN_TERRAIN_FLAT => Ok(OnTerrain::Flat),
        MLN_PLUGIN_TERRAIN_STANDS => Ok(OnTerrain::Stands { hides_behind_ground: false }),
        MLN_PLUGIN_TERRAIN_STANDS_HIDING_BEHIND_GROUND => Ok(OnTerrain::Stands { hides_behind_ground: true }),
        MLN_PLUGIN_TERRAIN_DRAPES => Ok(OnTerrain::Drapes),
        _ => Err(Error::invalid_argument(format!("unknown mln_plugin_terrain_mode {mode}"))),
    }
}

/// # Safety
///
/// `desc_ptr` points to a readable sized `mln_plugin_layer_type_desc`.
unsafe fn validate_layer_type(desc_ptr: *const mln_plugin_layer_type_desc) -> Result<ValidatedLayerType, Error> {
    // SAFETY: caller's contract.
    let desc = unsafe { read_sized(desc_ptr) }?;
    // SAFETY: caller's contract.
    let name = unsafe { buffer::text(desc.name, "layer.name") }?;
    if name.is_empty() {
        return Err(Error::invalid_argument("layer.name must not be empty"));
    }
    let (source_kind, picks_tiles) = to_layer_input(desc.input)?;
    let tile_order = to_tile_order(desc.tile_order)?;
    let terrain = to_terrain_mode(desc.terrain_mode)?;

    // SAFETY: caller's contract.
    let vtable = unsafe { read_sized(desc.vtable) }?;
    if vtable.create_instance.is_none()
        || vtable.destroy_instance.is_none()
        || vtable.evaluate.is_none()
        || vtable.prepare.is_none()
    {
        return Err(Error::invalid_argument(
            "layer.vtable requires create_instance, destroy_instance, evaluate, and prepare callbacks",
        ));
    }

    if desc.property_count > MAX_DYNAMIC_PROPERTIES {
        return Err(Error::invalid_argument(format!(
            "layer '{name}' declares {} properties, exceeding maximum ({MAX_DYNAMIC_PROPERTIES})",
            desc.property_count
        )));
    }
    if desc.property_count > 0 && desc.properties.is_null() {
        return Err(Error::invalid_argument("layer.properties is null with a nonzero property_count"));
    }
    // SAFETY: non-null when property_count > 0, and caller's contract.
    let raw_props = if desc.property_count == 0 {
        &[]
    } else {
        unsafe { core::slice::from_raw_parts(desc.properties, desc.property_count) }
    };

    let mut properties = Vec::with_capacity(raw_props.len());
    let mut names = HashSet::default();
    let mut paint_names = HashSet::default();
    let mut attributes = HashSet::default();
    let mut data_driven_paint = 0usize;

    for raw in raw_props {
        // SAFETY: slice element is readable.
        let p = unsafe { read_sized(core::ptr::from_ref(raw)) }?;
        // SAFETY: caller's contract.
        let p_name = unsafe { buffer::text(p.name, "property.name") }?;
        if p_name.is_empty() {
            return Err(Error::invalid_argument(format!("layer '{name}' has a property with an empty name")));
        }
        if !names.insert(p_name.to_owned()) {
            return Err(Error::invalid_argument(format!("layer '{name}' has duplicate property '{p_name}'")));
        }
        let scope = match p.scope {
            MLN_PLUGIN_PROPERTY_SCOPE_PAINT => PropertyScope::Paint,
            MLN_PLUGIN_PROPERTY_SCOPE_LAYOUT => PropertyScope::Layout,
            other => {
                return Err(Error::invalid_argument(format!("unknown mln_plugin_property_scope {other}")));
            }
        };
        let p_flags = Fields::new(p.flags, KNOWN_PLUGIN_PROPERTY_FLAGS, "property.flags")?;
        let data_driven = p_flags.has(MLN_PLUGIN_PROPERTY_FLAG_DATA_DRIVEN);
        let paint_lays_out = p_flags.has(MLN_PLUGIN_PROPERTY_FLAG_PAINT_LAYS_OUT);
        let no_transitions = p_flags.has(MLN_PLUGIN_PROPERTY_FLAG_NO_TRANSITIONS);

        if scope == PropertyScope::Paint {
            paint_names.insert(p_name.to_owned());
            if data_driven {
                data_driven_paint += 1;
            }
        }

        let mut resource = None;
        let default = match p.type_ {
            MLN_PLUGIN_PROPERTY_TYPE_RESOURCE => {
                // SAFETY: `p.type_` selects `resource_value`.
                let r = unsafe { p.default_value.resource_value };
                let use_flags =
                    Fields::new(r.use_, KNOWN_PLUGIN_RESOURCE_USE_FLAGS, "property.default_value.resource_value.use")?;
                let mut usage = ResourceUse::NONE;
                if use_flags.has(MLN_PLUGIN_RESOURCE_USE_DRAW) {
                    usage |= ResourceUse::DRAW;
                }
                if use_flags.has(MLN_PLUGIN_RESOURCE_USE_LAYOUT) {
                    usage |= ResourceUse::LAYOUT;
                }
                if usage.is_empty() {
                    return Err(Error::invalid_argument(format!(
                        "property '{p_name}': resource usage must not be empty"
                    )));
                }
                resource = Some(ResourceSpec { usage, kind: r.kind });
                // SAFETY: caller's contract.
                let url = unsafe { buffer::text(r.default_url, "property.default_value.resource_value.default_url") }?;
                ValidatedDefault::String(url.to_owned())
            }
            MLN_PLUGIN_PROPERTY_TYPE_FLOAT => {
                // SAFETY: `p.type_` selects `float_value`.
                let v = unsafe { p.default_value.float_value };
                if !v.is_finite() {
                    return Err(Error::invalid_argument(format!("property '{p_name}' default float must be finite")));
                }
                ValidatedDefault::Float(v)
            }
            MLN_PLUGIN_PROPERTY_TYPE_BOOL => {
                // SAFETY: `p.type_` selects `bool_value`.
                ValidatedDefault::Bool(unsafe { p.default_value.bool_value })
            }
            MLN_PLUGIN_PROPERTY_TYPE_COLOR => {
                // SAFETY: `p.type_` selects `color_value`.
                ValidatedDefault::Color(to_color(unsafe { p.default_value.color_value }))
            }
            MLN_PLUGIN_PROPERTY_TYPE_VEC2 => {
                // SAFETY: `p.type_` selects `vec2_value`.
                let v = unsafe { p.default_value.vec2_value };
                if !v.x.is_finite() || !v.y.is_finite() {
                    return Err(Error::invalid_argument(format!("property '{p_name}' default vec2 must be finite")));
                }
                ValidatedDefault::Vec2([v.x, v.y])
            }
            MLN_PLUGIN_PROPERTY_TYPE_LAT_LNG => {
                // SAFETY: `p.type_` selects `lat_lng_value`.
                ValidatedDefault::LatLng(geo::lat_lng(unsafe { p.default_value.lat_lng_value })?)
            }
            MLN_PLUGIN_PROPERTY_TYPE_ROTATION => {
                // SAFETY: `p.type_` selects `rotation_degrees`.
                let degrees = unsafe { p.default_value.rotation_degrees };
                if !degrees.is_finite() {
                    return Err(Error::invalid_argument(format!(
                        "property '{p_name}' default rotation_degrees must be finite"
                    )));
                }
                ValidatedDefault::Rotation(Rotation::new(f64::from(degrees)))
            }
            MLN_PLUGIN_PROPERTY_TYPE_STRING => {
                // SAFETY: `p.type_` selects `string_value` and caller's contract.
                let s = unsafe { buffer::text(p.default_value.string_value, "property.default_value.string_value") }?;
                ValidatedDefault::String(s.to_owned())
            }
            MLN_PLUGIN_PROPERTY_TYPE_ENUM => {
                // SAFETY: `p.type_` selects `enum_value`.
                let e = unsafe { p.default_value.enum_value };
                let count = e.variant_count;
                if count == 0 {
                    return Err(Error::invalid_argument(format!(
                        "enum property '{p_name}' must declare at least one variant"
                    )));
                }
                if e.variants.is_null() {
                    return Err(Error::invalid_argument(format!("enum property '{p_name}' variants must not be null")));
                }
                if (e.default_index as usize) >= count {
                    return Err(Error::invalid_argument(format!(
                        "enum property '{p_name}' default index {} is out of range for {count} variants",
                        e.default_index
                    )));
                }
                // SAFETY: non-null and caller's contract.
                let raw_variants = unsafe { core::slice::from_raw_parts(e.variants, count) };
                let mut variants = Vec::with_capacity(count);
                let mut seen_variants = HashSet::default();
                for &v in raw_variants {
                    // SAFETY: caller's contract.
                    let vs = unsafe { buffer::text(v, "property.default_value.enum_value.variants") }?;
                    if !seen_variants.insert(vs.to_owned()) {
                        return Err(Error::invalid_argument(format!(
                            "enum property '{p_name}' has duplicate variant '{vs}'"
                        )));
                    }
                    variants.push(vs.to_owned());
                }
                ValidatedDefault::Enum { variants, default: e.default_index }
            }
            other => {
                return Err(Error::invalid_argument(format!("unknown mln_plugin_property_type {other}")));
            }
        };

        // SAFETY: caller's contract.
        let attr_str = unsafe { buffer::text(p.attribute_name, "property.attribute_name") }?;
        let attribute = if attr_str.is_empty() {
            None
        } else {
            if scope != PropertyScope::Paint {
                return Err(Error::invalid_argument(format!(
                    "property '{p_name}': attribute_name is only supported on paint properties"
                )));
            }
            if !data_driven {
                return Err(Error::invalid_argument(format!(
                    "property '{p_name}': attribute_name requires DATA_DRIVEN"
                )));
            }
            if !default.supports_paint_binder() {
                return Err(Error::invalid_argument(format!(
                    "property '{p_name}': attribute_name is only supported on FLOAT, COLOR, VEC2, ROTATION, ENUM, and BOOL paint properties"
                )));
            }
            if !attributes.insert(attr_str.to_owned()) {
                return Err(Error::invalid_argument(format!("layer '{name}' has duplicate attribute '{attr_str}'")));
            }
            Some(attr_str.to_owned())
        };

        let transitions = scope == PropertyScope::Paint && !no_transitions && default.default_transitions();

        properties.push(ValidatedProperty {
            name: p_name.to_owned(),
            scope,
            data_driven,
            paint_lays_out,
            transitions,
            attribute,
            default,
            resource,
        });
    }

    if properties.iter().any(|p| p.resource.is_some()) && vtable.decode_resource.is_none() {
        return Err(Error::invalid_argument(format!(
            "layer '{name}' has a resource property, which requires a decode_resource callback"
        )));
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
        name: name.to_owned(),
        source_kind,
        picks_tiles,
        tile_order,
        terrain,
        volume: desc.is_volume,
        reports_content_elevation: desc.reports_content_elevation,
        reads_style_images: desc.reads_style_images,
        participates_in_placement: desc.participates_in_placement,
        properties,
        vtable,
        user_data: desc.user_data,
    })
}

fn leak_str(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

fn leak_layer_type(validated: ValidatedLayerType) -> Result<&'static DynamicLayerType, Error> {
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

    let handler = Arc::new(CLayerHandler { name, vtable: validated.vtable, user_data: validated.user_data });
    Ok(DynamicLayerType::leak(config, handler))
}

/// `mln_registry_builder_register_layer_type()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_registry_builder_register_layer_type(
    builder: mln_registry_builder,
    desc: *const mln_plugin_layer_type_desc,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // Validate descriptor completely before acquiring builder or leaking anything.
        // SAFETY: caller's contract.
        let validated = unsafe { validate_layer_type(desc) }?;
        registry::with_builder(builder, |inner| {
            if inner.has_layer_type(&validated.name) {
                return Err(Error::new(
                    ErrorKind::AlreadyExists,
                    format!("layer type '{}' is already registered", validated.name),
                ));
            }
            let layer_type = leak_layer_type(validated)?;
            inner.add_dynamic_layer_type(layer_type).map_err(|e| Error::invalid_argument(e.to_string()))
        })
    })
}
