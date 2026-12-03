//! Shared helpers for end-to-end C Plugin ABI validation tests.
//!
//! Zero dependencies on `mln_engine`, `mln_style`, or `mln_gfx`: everything here
//! talks to the renderer solely through `mln_plugin` and `libmaplibre_native_c`'s
//! C ABI.

#![allow(dead_code, unreachable_pub, reason = "shared test module included by multiple integration test binaries")]
#![expect(unsafe_code, reason = "C ABI host harness for end-to-end validation")]

extern crate maplibre_native_c as _;

use core::ffi::c_void;
use std::sync::mpsc;

use mln_plugin::sys::{
    MLN_HANDLE_NULL, MLN_MAP_MODE_STATIC, MLN_STATUS_OK, mln_buffer_view, mln_completion, mln_completion_result,
    mln_delivery_queue, mln_diagnostic, mln_map, mln_map_mode, mln_registry, mln_screen_point, mln_status,
    mln_user_data_release,
};
use mln_plugin::{CanonicalTileId, LatLngBounds, Registry, Vec2};

// ---------------------------------------------------------------------------
// 2D polygon intersection (matches mln_engine's intersection_tests.rs)
// ---------------------------------------------------------------------------

pub fn polygons_intersect(a: &[Vec2], b: &[Vec2]) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    a.iter().any(|&p| ring_contains(b, p)) || b.iter().any(|&p| ring_contains(a, p)) || rings_cross(a, b)
}

fn ring_contains(ring: &[Vec2], p: Vec2) -> bool {
    let mut inside = false;
    let mut j = ring.len().saturating_sub(1);
    for (i, &pi) in ring.iter().enumerate() {
        let pj = ring[j];
        if ((pi.y > p.y) != (pj.y > p.y)) && (p.x < (pj.x - pi.x) * (p.y - pi.y) / (pj.y - pi.y) + pi.x) {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn ring_segments(r: &[Vec2]) -> impl Iterator<Item = (Vec2, Vec2)> + '_ {
    (0..r.len()).map(move |i| (r[i], r[(i + 1) % r.len()]))
}

fn rings_cross(a: &[Vec2], b: &[Vec2]) -> bool {
    for (a0, a1) in ring_segments(a) {
        for (b0, b1) in ring_segments(b) {
            if segments_intersect(a0, a1, b0, b1) {
                return true;
            }
        }
    }
    false
}

fn segments_intersect(a0: Vec2, a1: Vec2, b0: Vec2, b1: Vec2) -> bool {
    let perp = |u: Vec2, v: Vec2| u.x * v.y - u.y * v.x;
    let sub = |u: Vec2, v: Vec2| Vec2::new(u.x - v.x, u.y - v.y);
    let r = sub(a1, a0);
    let s = sub(b1, b0);
    let denom = perp(r, s);
    if denom == 0.0 {
        return false;
    }
    let qp = sub(b0, a0);
    let t = perp(qp, s) / denom;
    let u = perp(qp, r) / denom;
    (0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u)
}

// ---------------------------------------------------------------------------
// Ground visibility shader snippets (for terrain standing layers)
// ---------------------------------------------------------------------------

pub const GROUND_VISIBILITY_WGSL: &str = r"
#ifdef TERRAIN
fn ground_depth_opacity(ndc: vec2<f32>, w: f32, depth_factor: f32) -> f32 {
    if (any(abs(ndc) > vec2<f32>(1.0))) {
        return 1.0;
    }
    let size = vec2<i32>(textureDimensions(ground_depth));
    let pos = (vec2<f32>(ndc.x, -ndc.y) * 0.5 + 0.5) * vec2<f32>(size);
    let texel = clamp(vec2<i32>(floor(pos)), vec2<i32>(0), size - 1);
    let bytes = vec4<u32>(round(textureLoad(ground_depth, texel, 0) * 255.0));
    let ground = bitcast<f32>(bytes.x | (bytes.y << 8u) | (bytes.z << 16u) | (bytes.w << 24u));
    if (!(ground > 0.0)) {
        return 1.0;
    }
    let d = depth_factor * (1.0 / w - 1.0 / ground) + 0.0001;
    return 1.0 - clamp(-500.0 * d, 0.0, 1.0);
}

fn ground_visibility(clip: vec4<f32>, view_height: f32) -> f32 {
    if (clip.w <= 0.0) {
        return 1.0;
    }
    let ndc = clip.xy / clip.w;
    let depth_factor = view_height / 25.0;
    let visibility = ground_depth_opacity(ndc, clip.w, depth_factor);
    if (visibility > 0.95) {
        return 1.0;
    }
    return (visibility + ground_depth_opacity(ndc + vec2<f32>(0.0, 0.01), clip.w, depth_factor)) / 2.0;
}
#endif
";

pub const GROUND_VISIBILITY_MSL: &str = r"
#if defined(TERRAIN)
static float ground_depth_opacity(float2 ndc, float w, float depth_factor, texture2d<float, access::read> depth) {
    if (any(abs(ndc) > float2(1.0))) {
        return 1.0;
    }
    const int2 size = int2(int(depth.get_width()), int(depth.get_height()));
    const float2 pos = (float2(ndc.x, -ndc.y) * 0.5 + 0.5) * float2(size);
    const int2 texel = clamp(int2(floor(pos)), int2(0), size - 1);
    const uint4 bytes = uint4(round(depth.read(uint2(texel)) * 255.0));
    const float ground = as_type<float>(bytes.x | (bytes.y << 8) | (bytes.z << 16) | (bytes.w << 24));
    if (!(ground > 0.0)) {
        return 1.0;
    }
    const float d = depth_factor * (1.0 / w - 1.0 / ground) + 0.0001;
    return 1.0 - clamp(-500.0 * d, 0.0, 1.0);
}

static float ground_visibility(float4 clip, float view_height, texture2d<float, access::read> depth) {
    if (clip.w <= 0.0) {
        return 1.0;
    }
    const float2 ndc = clip.xy / clip.w;
    const float depth_factor = view_height / 25.0;
    const float visibility = ground_depth_opacity(ndc, clip.w, depth_factor, depth);
    if (visibility > 0.95) {
        return 1.0;
    }
    return (visibility + ground_depth_opacity(ndc + float2(0.0, 0.01), clip.w, depth_factor, depth)) / 2.0;
}
#endif
";

pub const GROUND_VISIBILITY_GLSL: &str = r"
#ifdef TERRAIN
highp float ground_depth_opacity(highp vec2 ndc, highp float w, highp float depth_factor) {
    if (any(greaterThan(abs(ndc), vec2(1.0)))) {
        return 1.0;
    }
    ivec2 size = textureSize(u_ground_depth, 0);
#ifdef MLN_GL
    highp vec2 pos = (ndc * 0.5 + 0.5) * vec2(size);
#else
    highp vec2 pos = (vec2(ndc.x, -ndc.y) * 0.5 + 0.5) * vec2(size);
#endif
    ivec2 texel = clamp(ivec2(floor(pos)), ivec2(0), size - 1);
    highp uvec4 bytes = uvec4(round(texelFetch(u_ground_depth, texel, 0) * 255.0));
    highp float ground = uintBitsToFloat(bytes.x | (bytes.y << 8u) | (bytes.z << 16u) | (bytes.w << 24u));
    if (!(ground > 0.0)) {
        return 1.0;
    }
    highp float d = depth_factor * (1.0 / w - 1.0 / ground) + 0.0001;
    return 1.0 - clamp(-500.0 * d, 0.0, 1.0);
}

highp float ground_visibility(highp vec4 clip, highp float view_height) {
    if (clip.w <= 0.0) {
        return 1.0;
    }
    highp vec2 ndc = clip.xy / clip.w;
    highp float depth_factor = view_height / 25.0;
    highp float visibility = ground_depth_opacity(ndc, clip.w, depth_factor);
    if (visibility > 0.95) {
        return 1.0;
    }
    return (visibility + ground_depth_opacity(ndc + vec2(0.0, 0.01), clip.w, depth_factor)) / 2.0;
}
#endif
";

// ---------------------------------------------------------------------------
// Minimal C API host harness (runtime, map, offscreen render session, query)
// ---------------------------------------------------------------------------

#[expect(
    non_camel_case_types,
    unreachable_pub,
    reason = "matches MapLibre Native C headers inside private test helper module"
)]
mod c_abi {
    use super::*;

    pub type mln_runtime = u64;
    pub type mln_render_session = u64;
    pub type mln_gpu_device = u64;

    pub const MLN_RENDER_TARGET_KIND_OFFSCREEN: u32 = 1;
    pub const MLN_RENDER_DRIVER_CORE_WORKER: u32 = 1;
    pub const MLN_RENDERED_QUERY_GEOMETRY_TYPE_POINT: u32 = 1;

    pub type mln_wake_callback = Option<unsafe extern "C" fn(user_data: *mut c_void)>;

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_wake {
        pub callback: mln_wake_callback,
        pub user_data: *mut c_void,
        pub release_user_data: mln_user_data_release,
        pub queue: mln_delivery_queue,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_delivery_queue_options {
        pub size: u32,
        pub wake: mln_wake,
        pub release_abandoned_user_data: mln_user_data_release,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_runtime_options {
        pub size: u32,
        pub asset_path: mln_buffer_view,
        pub cache_path: mln_buffer_view,
        pub registry: mln_registry,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_logical_extent {
        pub width: u32,
        pub height: u32,
        pub scale_factor: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_logical_size {
        pub width: u32,
        pub height: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_map_options {
        pub size: u32,
        pub fields: u32,
        pub initial_extent: mln_logical_extent,
        pub map_mode: mln_map_mode,
        pub fast_pfor_enabled: bool,
        pub event_mask: u64,
        pub tile_cache_enabled: bool,
        pub fallback_font_faces: mln_buffer_view,
        pub system_fonts_enabled: bool,
        pub local_ideographs_enabled: bool,
        pub terrain_skirt_length: u32,
        pub terrain_drape_memory_limit: u64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_render_target_offscreen {
        pub size: u32,
        pub kind: u32,
        pub logical_size: mln_logical_size,
        pub _pad: [u64; 32],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_render_session_attach_options_padded {
        pub size: u32,
        pub driver: u32,
        pub _pad: [u64; 32],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_screen_box {
        pub min: mln_screen_point,
        pub max: mln_screen_point,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_screen_line_string {
        pub points: *const mln_screen_point,
        pub point_count: usize,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub union mln_rendered_query_geometry_data {
        pub point: mln_screen_point,
        pub box_: mln_screen_box,
        pub line_string: mln_screen_line_string,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_rendered_query_geometry {
        pub size: u32,
        pub type_: u32,
        pub data: mln_rendered_query_geometry_data,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_rendered_feature_query_options {
        pub size: u32,
        pub fields: u32,
        pub layer_ids: *const mln_buffer_view,
        pub layer_id_count: usize,
        pub filter: mln_buffer_view,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_rendered_feature {
        pub feature: mln_buffer_view,
        pub layer_id: mln_buffer_view,
        pub source_id: mln_buffer_view,
        pub source_layer_id: mln_buffer_view,
        pub state: mln_buffer_view,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_texture_image_info {
        pub width: u32,
        pub height: u32,
        pub stride: u32,
        pub byte_length: usize,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_texture_readback_result {
        pub data: mln_buffer_view,
        pub info: mln_texture_image_info,
    }

    unsafe extern "C" {
        pub fn mln_runtime_create(
            options: *const mln_runtime_options,
            out_runtime: *mut mln_runtime,
            out_diagnostic: *mut mln_diagnostic,
        ) -> mln_status;
        pub fn mln_runtime_release(
            runtime: mln_runtime,
            completion: *const mln_completion,
            out_diagnostic: *mut mln_diagnostic,
        ) -> mln_status;
        pub fn mln_runtime_create_map(
            runtime: mln_runtime,
            options: *const mln_map_options,
            out_map: *mut mln_map,
            completion: *const mln_completion,
            out_diagnostic: *mut mln_diagnostic,
        ) -> mln_status;
        pub fn mln_map_set_style_json(
            map: mln_map,
            json: mln_buffer_view,
            completion: *const mln_completion,
            out_diagnostic: *mut mln_diagnostic,
        ) -> mln_status;
        pub fn mln_map_request_still_image(
            map: mln_map,
            completion: *const mln_completion,
            out_diagnostic: *mut mln_diagnostic,
        ) -> mln_status;
        pub fn mln_map_release(
            map: mln_map,
            completion: *const mln_completion,
            out_diagnostic: *mut mln_diagnostic,
        ) -> mln_status;
        pub fn mln_map_attach(
            map: mln_map,
            target: *const mln_render_target_offscreen,
            device: mln_gpu_device,
            options: *const mln_render_session_attach_options_padded,
            out_session: *mut mln_render_session,
            completion: *const mln_completion,
            out_diagnostic: *mut mln_diagnostic,
        ) -> mln_status;
        pub fn mln_render_session_read_texture(
            session: mln_render_session,
            completion: *const mln_completion,
            out_diagnostic: *mut mln_diagnostic,
        ) -> mln_status;
        pub fn mln_render_session_query_rendered_features(
            session: mln_render_session,
            geometry: *const mln_rendered_query_geometry,
            options: *const mln_rendered_feature_query_options,
            completion: *const mln_completion,
            out_diagnostic: *mut mln_diagnostic,
        ) -> mln_status;
        pub fn mln_delivery_queue_create(
            options: *const mln_delivery_queue_options,
            out_queue: *mut mln_delivery_queue,
            out_diagnostic: *mut mln_diagnostic,
        ) -> mln_status;
        pub fn mln_delivery_queue_dispatch(
            queue: mln_delivery_queue,
            out_diagnostic: *mut mln_diagnostic,
        ) -> mln_status;
        pub fn mln_delivery_queue_release(queue: mln_delivery_queue);
        pub fn mln_map_remove_style_layer(
            map: mln_map,
            layer_id: mln_buffer_view,
            completion: *const mln_completion,
            out_diagnostic: *mut mln_diagnostic,
        ) -> mln_status;
        pub fn mln_render_session_release(
            session: mln_render_session,
            completion: *const mln_completion,
            out_diagnostic: *mut mln_diagnostic,
        ) -> mln_status;
    }
}

fn new_diag() -> mln_diagnostic {
    mln_diagnostic { size: size_of::<mln_diagnostic>() as u32, message: [0; 4096] }
}

fn diag_str(diag: &mln_diagnostic) -> String {
    unsafe { core::ffi::CStr::from_ptr(diag.message.as_ptr()) }.to_string_lossy().into_owned()
}

unsafe extern "C" fn release_sender<T>(ptr: *mut c_void) {
    if !ptr.is_null() {
        drop(unsafe { Box::from_raw(ptr.cast::<mpsc::Sender<T>>()) });
    }
}

fn completion_channel<T: Send + 'static>(
    cb: unsafe extern "C" fn(*mut c_void, *const mln_completion_result),
) -> (mln_completion, mpsc::Receiver<T>) {
    let (tx, rx) = mpsc::channel::<T>();
    let comp = mln_completion {
        size: size_of::<mln_completion>() as u32,
        callback: Some(cb),
        user_data: Box::into_raw(Box::new(tx)).cast(),
        release_user_data: Some(release_sender::<T>),
        queue: MLN_HANDLE_NULL,
    };
    (comp, rx)
}

unsafe extern "C" fn on_status_done(user_data: *mut c_void, result: *const mln_completion_result) {
    let tx = unsafe { &*user_data.cast::<mpsc::Sender<(mln_status, String)>>() };
    let res = unsafe { &*result };
    let msg = if !res.diagnostic.data.is_null() && res.diagnostic.size > 0 {
        let bytes = unsafe { core::slice::from_raw_parts(res.diagnostic.data.cast::<u8>(), res.diagnostic.size) };
        String::from_utf8_lossy(bytes).into_owned()
    } else {
        String::new()
    };
    let _ = tx.send((res.status, msg));
}

#[derive(Debug)]
pub struct QueriedFeature {
    pub layer_id: String,
    pub source_id: String,
    pub feature_json: String,
}

unsafe extern "C" fn on_query_done(user_data: *mut c_void, result: *const mln_completion_result) {
    let tx = unsafe { &*user_data.cast::<mpsc::Sender<(mln_status, Vec<QueriedFeature>)>>() };
    let res = unsafe { &*result };
    let mut out = Vec::new();
    if res.status == MLN_STATUS_OK && !res.value.is_null() && res.value_count > 0 {
        let items =
            unsafe { core::slice::from_raw_parts(res.value.cast::<c_abi::mln_rendered_feature>(), res.value_count) };
        let to_string = |view: mln_buffer_view| -> String {
            if view.data.is_null() || view.size == 0 {
                return String::new();
            }
            let bytes = unsafe { core::slice::from_raw_parts(view.data.cast::<u8>(), view.size) };
            String::from_utf8_lossy(bytes).into_owned()
        };
        for item in items {
            out.push(QueriedFeature {
                layer_id: to_string(item.layer_id),
                source_id: to_string(item.source_id),
                feature_json: to_string(item.feature),
            });
        }
    }
    let _ = tx.send((res.status, out));
}

#[derive(Debug)]
pub struct ReadbackImage {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub rgba: Vec<u8>,
}

impl ReadbackImage {
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let offset = (y * self.stride + x * 4) as usize;
        [self.rgba[offset], self.rgba[offset + 1], self.rgba[offset + 2], self.rgba[offset + 3]]
    }
}

unsafe extern "C" fn on_readback_done(user_data: *mut c_void, result: *const mln_completion_result) {
    let tx = unsafe { &*user_data.cast::<mpsc::Sender<(mln_status, Option<ReadbackImage>)>>() };
    let res = unsafe { &*result };
    let image = if res.status == MLN_STATUS_OK && !res.value.is_null() {
        let rb = unsafe { &*res.value.cast::<c_abi::mln_texture_readback_result>() };
        let rgba = if rb.data.data.is_null() || rb.data.size == 0 {
            Vec::new()
        } else {
            unsafe { core::slice::from_raw_parts(rb.data.data.cast::<u8>(), rb.data.size) }.to_vec()
        };
        Some(ReadbackImage { width: rb.info.width, height: rb.info.height, stride: rb.info.stride, rgba })
    } else {
        None
    };
    let _ = tx.send((res.status, image));
}

/// Event-driven RAII delivery queue wrapper for deterministic tests (no sleeps).
pub struct CDeliveryQueue {
    raw: mln_delivery_queue,
    wake_rx: mpsc::Receiver<()>,
}

unsafe extern "C" fn on_queue_wake(user_data: *mut c_void) {
    let tx = unsafe { &*user_data.cast::<mpsc::Sender<()>>() };
    let _ = tx.send(());
}

impl CDeliveryQueue {
    pub fn new() -> Self {
        let (wake_tx, wake_rx) = mpsc::channel::<()>();
        let opts = c_abi::mln_delivery_queue_options {
            size: size_of::<c_abi::mln_delivery_queue_options>() as u32,
            wake: c_abi::mln_wake {
                callback: Some(on_queue_wake),
                user_data: Box::into_raw(Box::new(wake_tx)).cast(),
                release_user_data: Some(release_sender::<()>),
                queue: MLN_HANDLE_NULL,
            },
            release_abandoned_user_data: None,
        };
        let mut raw = MLN_HANDLE_NULL;
        let mut diag = new_diag();
        let st = unsafe { c_abi::mln_delivery_queue_create(&raw const opts, &raw mut raw, &raw mut diag) };
        assert_eq!(st, MLN_STATUS_OK, "mln_delivery_queue_create failed: {}", diag_str(&diag));
        Self { raw, wake_rx }
    }

    pub const fn raw(&self) -> mln_delivery_queue {
        self.raw
    }

    pub fn dispatch(&self) {
        let mut diag = new_diag();
        let st = unsafe { c_abi::mln_delivery_queue_dispatch(self.raw, &raw mut diag) };
        assert_eq!(st, MLN_STATUS_OK, "mln_delivery_queue_dispatch failed: {}", diag_str(&diag));
    }

    pub fn wait_and_dispatch_until(&self, mut done: impl FnMut() -> bool) {
        loop {
            self.dispatch();
            if done() {
                return;
            }
            self.wake_rx.recv().expect("delivery queue wake");
        }
    }
}

impl Drop for CDeliveryQueue {
    fn drop(&mut self) {
        if self.raw != MLN_HANDLE_NULL {
            unsafe { c_abi::mln_delivery_queue_release(self.raw) };
        }
    }
}

/// Safe RAII wrapper driving a static offscreen map 100% through `libmaplibre_native_c`.
pub struct CMapHost {
    runtime: c_abi::mln_runtime,
    map: mln_map,
    session: c_abi::mln_render_session,
}

impl CMapHost {
    pub fn new(registry: &Registry, width: u32, height: u32) -> Self {
        let mut diag = new_diag();
        let rt_opts = c_abi::mln_runtime_options {
            size: size_of::<c_abi::mln_runtime_options>() as u32,
            asset_path: mln_buffer_view::empty(),
            cache_path: mln_buffer_view::empty(),
            registry: registry.raw(),
        };
        let mut runtime = MLN_HANDLE_NULL;
        let st = unsafe { c_abi::mln_runtime_create(&raw const rt_opts, &raw mut runtime, &raw mut diag) };
        assert_eq!(st, MLN_STATUS_OK, "mln_runtime_create failed: {}", diag_str(&diag));

        let map_opts = c_abi::mln_map_options {
            size: size_of::<c_abi::mln_map_options>() as u32,
            fields: 0,
            initial_extent: c_abi::mln_logical_extent { width, height, scale_factor: 1.0 },
            map_mode: MLN_MAP_MODE_STATIC,
            fast_pfor_enabled: false,
            event_mask: 0,
            tile_cache_enabled: true,
            fallback_font_faces: mln_buffer_view::empty(),
            system_fonts_enabled: true,
            local_ideographs_enabled: true,
            terrain_skirt_length: 0,
            terrain_drape_memory_limit: 0,
        };
        let (comp, rx) = completion_channel::<(mln_status, String)>(on_status_done);
        let mut map = MLN_HANDLE_NULL;
        let st = unsafe {
            c_abi::mln_runtime_create_map(runtime, &raw const map_opts, &raw mut map, &raw const comp, &raw mut diag)
        };
        assert_eq!(st, MLN_STATUS_OK, "mln_runtime_create_map failed: {}", diag_str(&diag));
        let (cst, cmsg) = rx.recv().expect("create_map completion");
        assert_eq!(cst, MLN_STATUS_OK, "create_map completed with error: {cmsg}");

        let target = c_abi::mln_render_target_offscreen {
            size: size_of::<c_abi::mln_render_target_offscreen>() as u32,
            kind: c_abi::MLN_RENDER_TARGET_KIND_OFFSCREEN,
            logical_size: c_abi::mln_logical_size { width, height },
            _pad: [0; 32],
        };
        let attach_opts = c_abi::mln_render_session_attach_options_padded {
            size: size_of::<c_abi::mln_render_session_attach_options_padded>() as u32,
            driver: c_abi::MLN_RENDER_DRIVER_CORE_WORKER,
            _pad: [0; 32],
        };
        let (comp, rx) = completion_channel::<(mln_status, String)>(on_status_done);
        let mut session = MLN_HANDLE_NULL;
        let st = unsafe {
            c_abi::mln_map_attach(
                map,
                &raw const target,
                MLN_HANDLE_NULL,
                &raw const attach_opts,
                &raw mut session,
                &raw const comp,
                &raw mut diag,
            )
        };
        assert_eq!(st, MLN_STATUS_OK, "mln_map_attach failed: {}", diag_str(&diag));
        let (cst, cmsg) = rx.recv().expect("attach completion");
        assert_eq!(cst, MLN_STATUS_OK, "attach completed with error: {cmsg}");

        Self { runtime, map, session }
    }

    pub const fn raw_map(&self) -> mln_map {
        self.map
    }

    pub fn set_style_json(&self, style_json: &str) {
        let mut diag = new_diag();
        let (comp, rx) = completion_channel::<(mln_status, String)>(on_status_done);
        let st = unsafe {
            c_abi::mln_map_set_style_json(
                self.map,
                mln_buffer_view::from_str(style_json),
                &raw const comp,
                &raw mut diag,
            )
        };
        assert_eq!(st, MLN_STATUS_OK, "mln_map_set_style_json failed: {}", diag_str(&diag));
        let (cst, cmsg) = rx.recv().expect("set_style_json completion");
        assert_eq!(cst, MLN_STATUS_OK, "set_style_json completed with error: {cmsg}");
    }

    pub fn remove_style_layer(&self, layer_id: &str) {
        let mut diag = new_diag();
        let (comp, rx) = completion_channel::<(mln_status, String)>(on_status_done);
        let st = unsafe {
            c_abi::mln_map_remove_style_layer(
                self.map,
                mln_buffer_view::from_str(layer_id),
                &raw const comp,
                &raw mut diag,
            )
        };
        assert_eq!(st, MLN_STATUS_OK, "mln_map_remove_style_layer failed: {}", diag_str(&diag));
        let (cst, cmsg) = rx.recv().expect("remove_style_layer completion");
        assert_eq!(cst, MLN_STATUS_OK, "remove_style_layer completed with error: {cmsg}");
    }

    pub fn try_render_still(&self) -> (mln_status, String) {
        let mut diag = new_diag();
        let (comp, rx) = completion_channel::<(mln_status, String)>(on_status_done);
        let st = unsafe { c_abi::mln_map_request_still_image(self.map, &raw const comp, &raw mut diag) };
        assert_eq!(st, MLN_STATUS_OK, "mln_map_request_still_image failed: {}", diag_str(&diag));
        rx.recv().expect("request_still_image completion")
    }

    pub fn render_still(&self) {
        let (cst, cmsg) = self.try_render_still();
        assert_eq!(cst, MLN_STATUS_OK, "request_still_image completed with error: {cmsg}");
    }

    /// Requests a still image while pumping `queue` whenever it wakes until
    /// rendering completes on `queue`.
    pub fn render_still_pumping(&self, queue: &CDeliveryQueue) {
        let mut diag = new_diag();
        let (mut comp, rx) = completion_channel::<(mln_status, String)>(on_status_done);
        comp.queue = queue.raw();
        let st = unsafe { c_abi::mln_map_request_still_image(self.map, &raw const comp, &raw mut diag) };
        assert_eq!(st, MLN_STATUS_OK, "mln_map_request_still_image failed: {}", diag_str(&diag));
        let mut outcome: Option<(mln_status, String)> = None;
        queue.wait_and_dispatch_until(|| {
            if let Ok(res) = rx.try_recv() {
                outcome = Some(res);
                true
            } else {
                false
            }
        });
        let (cst, cmsg) = outcome.expect("still image outcome");
        assert_eq!(cst, MLN_STATUS_OK, "request_still_image completed with error: {cmsg}");
    }

    pub fn invalidate_source_tile(&self, source_id: &str, tile_id: CanonicalTileId) {
        let (comp, rx) = completion_channel::<(mln_status, String)>(on_status_done);
        unsafe { mln_plugin::invalidate_source_tile_with_completion(self.map, source_id, tile_id, Some(&comp)) }
            .expect("invalidate_source_tile");
        let (cst, cmsg) = rx.recv().expect("invalidate_source_tile completion");
        assert_eq!(cst, MLN_STATUS_OK, "invalidate_source_tile completed with error: {cmsg}");
    }

    pub fn invalidate_source_region(&self, source_id: &str, bounds: LatLngBounds) {
        let (comp, rx) = completion_channel::<(mln_status, String)>(on_status_done);
        unsafe { mln_plugin::invalidate_source_region_with_completion(self.map, source_id, bounds, Some(&comp)) }
            .expect("invalidate_source_region");
        let (cst, cmsg) = rx.recv().expect("invalidate_source_region completion");
        assert_eq!(cst, MLN_STATUS_OK, "invalidate_source_region completed with error: {cmsg}");
    }

    pub fn clear_source_tiles(&self, source_id: &str) {
        let (comp, rx) = completion_channel::<(mln_status, String)>(on_status_done);
        unsafe { mln_plugin::clear_source_tiles_with_completion(self.map, source_id, Some(&comp)) }
            .expect("clear_source_tiles");
        let (cst, cmsg) = rx.recv().expect("clear_source_tiles completion");
        assert_eq!(cst, MLN_STATUS_OK, "clear_source_tiles completed with error: {cmsg}");
    }

    pub fn read_image(&self) -> ReadbackImage {
        let mut diag = new_diag();
        let (comp, rx) = completion_channel::<(mln_status, Option<ReadbackImage>)>(on_readback_done);
        let st = unsafe { c_abi::mln_render_session_read_texture(self.session, &raw const comp, &raw mut diag) };
        assert_eq!(st, MLN_STATUS_OK, "mln_render_session_read_texture failed: {}", diag_str(&diag));
        let (cst, img) = rx.recv().expect("read_texture completion");
        assert_eq!(cst, MLN_STATUS_OK, "read_texture completed with error {cst}");
        img.expect("readback image")
    }

    pub fn query_point(&self, x: f64, y: f64, filter_json: Option<&str>) -> Vec<QueriedFeature> {
        let mut diag = new_diag();
        let geom = c_abi::mln_rendered_query_geometry {
            size: size_of::<c_abi::mln_rendered_query_geometry>() as u32,
            type_: c_abi::MLN_RENDERED_QUERY_GEOMETRY_TYPE_POINT,
            data: c_abi::mln_rendered_query_geometry_data { point: mln_screen_point { x, y } },
        };
        let opts = c_abi::mln_rendered_feature_query_options {
            size: size_of::<c_abi::mln_rendered_feature_query_options>() as u32,
            fields: 0,
            layer_ids: core::ptr::null(),
            layer_id_count: 0,
            filter: filter_json.map_or_else(mln_buffer_view::empty, mln_buffer_view::from_str),
        };
        let (comp, rx) = completion_channel::<(mln_status, Vec<QueriedFeature>)>(on_query_done);
        let st = unsafe {
            c_abi::mln_render_session_query_rendered_features(
                self.session,
                &raw const geom,
                &raw const opts,
                &raw const comp,
                &raw mut diag,
            )
        };
        assert_eq!(st, MLN_STATUS_OK, "query_rendered_features failed: {}", diag_str(&diag));
        let (cst, features) = rx.recv().expect("query completion");
        assert_eq!(cst, MLN_STATUS_OK, "query completed with error {cst}");
        features
    }
}

impl Drop for CMapHost {
    fn drop(&mut self) {
        let mut diag = new_diag();
        if self.session != MLN_HANDLE_NULL {
            let (comp, rx) = completion_channel::<(mln_status, String)>(on_status_done);
            if unsafe { c_abi::mln_render_session_release(self.session, &raw const comp, &raw mut diag) }
                == MLN_STATUS_OK
            {
                let _ = rx.recv();
            }
        }
        if self.map != MLN_HANDLE_NULL {
            let (comp, rx) = completion_channel::<(mln_status, String)>(on_status_done);
            if unsafe { c_abi::mln_map_release(self.map, &raw const comp, &raw mut diag) } == MLN_STATUS_OK {
                let _ = rx.recv();
            }
        }
        if self.runtime != MLN_HANDLE_NULL {
            let (comp, rx) = completion_channel::<(mln_status, String)>(on_status_done);
            if unsafe { c_abi::mln_runtime_release(self.runtime, &raw const comp, &raw mut diag) } == MLN_STATUS_OK {
                let _ = rx.recv();
            }
        }
    }
}
