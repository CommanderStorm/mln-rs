//! Shared host-side C API harness for end-to-end Plugin ABI validation tests.
//!
//! Talks to `libmaplibre_native_c` strictly through its public C API headers
//! (`registry.h`, `plugin_source.h`, `map.h`, `runtime.h`, `render_session.h`)
//! and loads Rust plugins via `mln_registry_builder_load_plugin` using
//! `MLN_PLUGIN_MODULE_KIND_ENTRY_POINT` and
//! `MLN_PLUGIN_MODULE_KIND_LIBRARY_PATH`.

#![allow(dead_code, unreachable_pub, reason = "shared test module included by multiple integration test binaries")]
#![expect(unsafe_code, reason = "C ABI host harness for end-to-end validation")]

extern crate maplibre_native_c as _;

use core::ffi::c_void;
use core::mem::MaybeUninit;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc;

use mln_plugin::backend::TileRequestBackend;
use mln_plugin::{
    CanonicalTileId, CrsBounds, CrsPoint, Error, ExpressionPlugin, LatLngBounds, LayerPlugin, ProjectionPlugin,
    RasterEncoding, Result, SourceKindOptions, SourcePlugin, Status, StyleMember, TargetRouter, TileCancelInfo,
    TileFetchInfo, TileNecessity, TileRequest, TileResponse, TileScheme, TileTimes,
};
use mln_plugin_c::PluginRegistrar;
use mln_plugin_c::abi::raw::{
    BufferView, Diagnostic, PluginEntryFn, STATUS_ALREADY_EXISTS, STATUS_BUSY, STATUS_CANCELLED,
    STATUS_INVALID_ARGUMENT, STATUS_INVALID_STATE, STATUS_NOT_FOUND, STATUS_OK, STATUS_TARGET_LOST, STATUS_UNSUPPORTED,
    STATUS_WRONG_THREAD, Status as RawStatus,
};

// ---------------------------------------------------------------------------
// Minimal C API host bindings matching `ffi/c/include/maplibre_native_c/*.h`
// ---------------------------------------------------------------------------

#[expect(
    non_camel_case_types,
    unreachable_pub,
    reason = "matches MapLibre Native C headers inside private test helper module"
)]
mod c_abi {
    use super::*;

    pub type mln_runtime = u64;
    pub type mln_map = u64;
    pub type mln_render_session = u64;
    pub type mln_gpu_device = u64;
    pub type mln_delivery_queue = u64;
    pub type mln_registry_builder = u64;
    pub type mln_registry = u64;
    pub type mln_tile_request = u64;
    pub type mln_web_object = u32;
    pub type mln_map_mode = u32;

    pub const MLN_HANDLE_NULL: u64 = 0;
    pub const MLN_MAP_MODE_STATIC: u32 = 1;
    pub const MLN_RENDER_TARGET_KIND_OFFSCREEN: u32 = 1;
    pub const MLN_RENDER_DRIVER_CORE_WORKER: u32 = 1;
    pub const MLN_RENDERED_QUERY_GEOMETRY_TYPE_POINT: u32 = 1;

    pub const MLN_PLUGIN_MODULE_KIND_LIBRARY_PATH: u32 = 1;
    pub const MLN_PLUGIN_MODULE_KIND_ENTRY_POINT: u32 = 2;

    pub const MLN_PLUGIN_SOURCE_KIND_GEOMETRY: u32 = 1;
    pub const MLN_PLUGIN_SOURCE_KIND_RASTER: u32 = 2;
    pub const MLN_PLUGIN_SOURCE_KIND_RASTER_DEM: u32 = 3;

    pub const MLN_PLUGIN_TILE_SCHEME_XYZ: u32 = 0;
    pub const MLN_PLUGIN_TILE_SCHEME_TMS: u32 = 1;

    pub const MLN_PLUGIN_TILE_NECESSITY_REQUIRED: u32 = 0;

    pub const MLN_PLUGIN_TILE_TIMES_MODIFIED: u32 = 1 << 0;
    pub const MLN_PLUGIN_TILE_TIMES_EXPIRES: u32 = 1 << 1;

    pub const MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_BUFFER: u32 = 1 << 0;
    pub const MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_TOLERANCE: u32 = 1 << 1;
    pub const MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_CLIP: u32 = 1 << 2;
    pub const MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_WRAP: u32 = 1 << 3;

    pub const MLN_PLUGIN_RASTER_DEM_SOURCE_OPTION_ENCODING: u32 = 1 << 0;
    pub const MLN_STYLE_RASTER_DEM_ENCODING_MAPBOX: u32 = 0;
    pub const MLN_STYLE_RASTER_DEM_ENCODING_TERRARIUM: u32 = 1;

    pub const MLN_PLUGIN_SOURCE_TYPE_OPTION_MIN_ZOOM: u32 = 1 << 0;
    pub const MLN_PLUGIN_SOURCE_TYPE_OPTION_MAX_ZOOM: u32 = 1 << 1;
    pub const MLN_PLUGIN_SOURCE_TYPE_OPTION_TILE_SIZE: u32 = 1 << 2;
    pub const MLN_PLUGIN_SOURCE_TYPE_OPTION_SCHEME: u32 = 1 << 3;
    pub const MLN_PLUGIN_SOURCE_TYPE_OPTION_BOUNDS: u32 = 1 << 4;
    pub const MLN_PLUGIN_SOURCE_TYPE_OPTION_ATTRIBUTION: u32 = 1 << 5;
    pub const MLN_PLUGIN_SOURCE_TYPE_OPTION_FETCHES_OPTIONAL: u32 = 1 << 6;

    pub const MLN_PLUGIN_TILE_RESPONSE_GEOJSON: u32 = 1;
    pub const MLN_PLUGIN_TILE_RESPONSE_MVT: u32 = 2;
    pub const MLN_PLUGIN_TILE_RESPONSE_MLT: u32 = 3;
    pub const MLN_PLUGIN_TILE_RESPONSE_ENCODED_IMAGE: u32 = 4;
    pub const MLN_PLUGIN_TILE_RESPONSE_EMPTY: u32 = 5;
    pub const MLN_PLUGIN_TILE_RESPONSE_MISSING: u32 = 6;
    pub const MLN_PLUGIN_TILE_RESPONSE_ERROR: u32 = 7;

    pub const MLN_STYLE_IMAGE_OPTION_PIXEL_RATIO: u32 = 1 << 0;
    pub const MLN_STYLE_IMAGE_OPTION_SDF: u32 = 1 << 1;

    pub type mln_user_data_release = Option<unsafe extern "C" fn(user_data: *mut c_void)>;
    pub type mln_wake_callback = Option<unsafe extern "C" fn(user_data: *mut c_void)>;
    pub type mln_completion_callback =
        Option<unsafe extern "C" fn(user_data: *mut c_void, result: *const mln_completion_result)>;
    pub type mln_plugin_source_fetch_tile_callback = Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            info: *const mln_plugin_tile_fetch_info,
            request: mln_tile_request,
        ),
    >;
    pub type mln_plugin_source_cancel_tile_callback =
        Option<unsafe extern "C" fn(user_data: *mut c_void, info: *const mln_plugin_tile_cancel_info)>;

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_screen_point {
        pub x: f64,
        pub y: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_lat_lng {
        pub latitude: f64,
        pub longitude: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_lat_lng_bounds {
        pub southwest: mln_lat_lng,
        pub northeast: mln_lat_lng,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_crs_point {
        pub x: f64,
        pub y: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_crs_bounds {
        pub min: mln_crs_point,
        pub max: mln_crs_point,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_canonical_tile_id {
        pub z: u32,
        pub x: u32,
        pub y: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_completion_result {
        pub size: u32,
        pub status: RawStatus,
        pub value_size: u32,
        pub generation: u64,
        pub render_update_generation: u64,
        pub diagnostic: BufferView,
        pub value: *const c_void,
        pub value_count: usize,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_completion {
        pub size: u32,
        pub callback: mln_completion_callback,
        pub user_data: *mut c_void,
        pub release_user_data: mln_user_data_release,
        pub queue: mln_delivery_queue,
    }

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
    pub struct mln_plugin_library_path_module {
        pub path: BufferView,
        pub symbol: BufferView,
        pub config: BufferView,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_plugin_entry_point_module {
        pub entry: PluginEntryFn,
        pub user_data: *mut c_void,
        pub config: BufferView,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_plugin_web_module {
        pub module: mln_web_object,
        pub config: BufferView,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub union mln_plugin_module_data {
        pub library_path: mln_plugin_library_path_module,
        pub entry_point: mln_plugin_entry_point_module,
        pub web_module: mln_plugin_web_module,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_plugin_module {
        pub size: u32,
        pub kind: u32,
        pub data: mln_plugin_module_data,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_plugin_tile_times {
        pub fields: u32,
        pub modified_unix_ms: i64,
        pub expires_unix_ms: i64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_plugin_geometry_source_options {
        pub fields: u32,
        pub buffer: u32,
        pub tolerance: f64,
        pub clip: bool,
        pub wrap: bool,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_plugin_raster_dem_source_options {
        pub fields: u32,
        pub encoding: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub union mln_plugin_source_kind_options {
        pub geometry: mln_plugin_geometry_source_options,
        pub raster_dem: mln_plugin_raster_dem_source_options,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_plugin_source_type_options {
        pub size: u32,
        pub fields: u32,
        pub name: BufferView,
        pub kind: u32,
        pub kind_options: mln_plugin_source_kind_options,
        pub min_zoom: f64,
        pub max_zoom: f64,
        pub tile_size: u32,
        pub scheme: u32,
        pub bounds: mln_lat_lng_bounds,
        pub attribution: BufferView,
        pub fetches_optional: bool,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_plugin_tile_fetch_info {
        pub size: u32,
        pub source_id: BufferView,
        pub options_json: BufferView,
        pub tile_id: mln_canonical_tile_id,
        pub necessity: u32,
        pub projection_name: BufferView,
        pub tile_bounds: mln_crs_bounds,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_plugin_tile_cancel_info {
        pub size: u32,
        pub source_id: BufferView,
        pub options_json: BufferView,
        pub tile_id: mln_canonical_tile_id,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_plugin_source_handler {
        pub size: u32,
        pub fetch_tile: mln_plugin_source_fetch_tile_callback,
        pub cancel_tile: mln_plugin_source_cancel_tile_callback,
        pub user_data: *mut c_void,
        pub release_user_data: mln_user_data_release,
        pub queue: mln_delivery_queue,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_plugin_tile_json {
        pub json: BufferView,
        pub times: mln_plugin_tile_times,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_plugin_tile_bytes {
        pub bytes: BufferView,
        pub times: mln_plugin_tile_times,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_plugin_tile_error {
        pub message: BufferView,
        pub retrying: bool,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub union mln_plugin_tile_response_data {
        pub geojson: mln_plugin_tile_json,
        pub mvt: mln_plugin_tile_bytes,
        pub mlt: mln_plugin_tile_bytes,
        pub encoded_image: mln_plugin_tile_bytes,
        pub empty: mln_plugin_tile_times,
        pub error: mln_plugin_tile_error,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_plugin_tile_response {
        pub size: u32,
        pub kind: u32,
        pub data: mln_plugin_tile_response_data,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_runtime_options {
        pub size: u32,
        pub asset_path: BufferView,
        pub cache_path: BufferView,
        pub registry: mln_registry,
        pub user_agent: BufferView,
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
        pub event_mask: u64,
        pub tile_cache_enabled: bool,
        pub fallback_font_faces: BufferView,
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
        pub layer_ids: *const BufferView,
        pub layer_id_count: usize,
        pub filter: BufferView,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_rendered_feature {
        pub feature: BufferView,
        pub layer_id: BufferView,
        pub source_id: BufferView,
        pub source_layer_id: BufferView,
        pub state: BufferView,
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
        pub data: BufferView,
        pub info: mln_texture_image_info,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_premultiplied_rgba8_image {
        pub size: u32,
        pub width: u32,
        pub height: u32,
        pub stride: u32,
        pub pixels: *const u8,
        pub byte_length: usize,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_image_content {
        pub left: f32,
        pub top: f32,
        pub right: f32,
        pub bottom: f32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct mln_style_image_options {
        pub size: u32,
        pub fields: u32,
        pub stretch_x: *const c_void,
        pub stretch_x_count: usize,
        pub stretch_y: *const c_void,
        pub stretch_y_count: usize,
        pub content: mln_image_content,
        pub text_fit_width: u32,
        pub text_fit_height: u32,
        pub pixel_ratio: f32,
        pub sdf: bool,
        pub keep_unused: bool,
    }

    unsafe extern "C" {
        pub fn mln_registry_builder_create(
            out_builder: *mut mln_registry_builder,
            out_diagnostic: *mut Diagnostic,
        ) -> RawStatus;
        pub fn mln_registry_builder_release(builder: mln_registry_builder);
        pub fn mln_registry_builder_register_builtins(
            builder: mln_registry_builder,
            out_diagnostic: *mut Diagnostic,
        ) -> RawStatus;
        pub fn mln_registry_builder_load_plugin(
            builder: mln_registry_builder,
            plugin: *const mln_plugin_module,
            out_diagnostic: *mut Diagnostic,
        ) -> RawStatus;
        pub fn mln_registry_builder_register_source_type(
            builder: mln_registry_builder,
            options: *const mln_plugin_source_type_options,
            handler: *const mln_plugin_source_handler,
            out_diagnostic: *mut Diagnostic,
        ) -> RawStatus;
        pub fn mln_registry_builder_build(
            builder: mln_registry_builder,
            out_registry: *mut mln_registry,
            out_diagnostic: *mut Diagnostic,
        ) -> RawStatus;
        pub fn mln_registry_release(registry: mln_registry);

        pub fn mln_tile_request_deliver(
            request: mln_tile_request,
            response: *const mln_plugin_tile_response,
            out_diagnostic: *mut Diagnostic,
        ) -> RawStatus;
        pub fn mln_tile_request_release(request: mln_tile_request);

        pub fn mln_map_invalidate_source_tile(
            map: mln_map,
            source_id: BufferView,
            tile_id: mln_canonical_tile_id,
            completion: *const mln_completion,
            out_diagnostic: *mut Diagnostic,
        ) -> RawStatus;
        pub fn mln_map_invalidate_source_region(
            map: mln_map,
            source_id: BufferView,
            bounds: mln_lat_lng_bounds,
            completion: *const mln_completion,
            out_diagnostic: *mut Diagnostic,
        ) -> RawStatus;
        pub fn mln_map_clear_source_tiles(
            map: mln_map,
            source_id: BufferView,
            completion: *const mln_completion,
            out_diagnostic: *mut Diagnostic,
        ) -> RawStatus;
        pub fn mln_map_invalidate_expression_functions(
            map: mln_map,
            function_names: *const BufferView,
            function_count: usize,
            completion: *const mln_completion,
            out_diagnostic: *mut Diagnostic,
        ) -> RawStatus;

        pub fn mln_runtime_create(
            options: *const mln_runtime_options,
            out_runtime: *mut mln_runtime,
            out_diagnostic: *mut Diagnostic,
        ) -> RawStatus;
        pub fn mln_runtime_release(
            runtime: mln_runtime,
            completion: *const mln_completion,
            out_diagnostic: *mut Diagnostic,
        ) -> RawStatus;
        pub fn mln_runtime_create_map(
            runtime: mln_runtime,
            options: *const mln_map_options,
            out_map: *mut mln_map,
            completion: *const mln_completion,
            out_diagnostic: *mut Diagnostic,
        ) -> RawStatus;
        pub fn mln_map_set_style_json(
            map: mln_map,
            json: BufferView,
            completion: *const mln_completion,
            out_diagnostic: *mut Diagnostic,
        ) -> RawStatus;
        pub fn mln_map_request_still_image(
            map: mln_map,
            completion: *const mln_completion,
            out_diagnostic: *mut Diagnostic,
        ) -> RawStatus;
        pub fn mln_map_release(
            map: mln_map,
            completion: *const mln_completion,
            out_diagnostic: *mut Diagnostic,
        ) -> RawStatus;
        pub fn mln_map_attach(
            map: mln_map,
            target: *const mln_render_target_offscreen,
            device: mln_gpu_device,
            options: *const mln_render_session_attach_options_padded,
            out_session: *mut mln_render_session,
            completion: *const mln_completion,
            out_diagnostic: *mut Diagnostic,
        ) -> RawStatus;
        pub fn mln_render_session_read_texture(
            session: mln_render_session,
            completion: *const mln_completion,
            out_diagnostic: *mut Diagnostic,
        ) -> RawStatus;
        pub fn mln_render_session_query_rendered_features(
            session: mln_render_session,
            geometry: *const mln_rendered_query_geometry,
            options: *const mln_rendered_feature_query_options,
            completion: *const mln_completion,
            out_diagnostic: *mut Diagnostic,
        ) -> RawStatus;
        pub fn mln_delivery_queue_create(
            options: *const mln_delivery_queue_options,
            out_queue: *mut mln_delivery_queue,
            out_diagnostic: *mut Diagnostic,
        ) -> RawStatus;
        pub fn mln_delivery_queue_dispatch(queue: mln_delivery_queue, out_diagnostic: *mut Diagnostic) -> RawStatus;
        pub fn mln_delivery_queue_release(queue: mln_delivery_queue);
        pub fn mln_map_remove_style_layer(
            map: mln_map,
            layer_id: BufferView,
            completion: *const mln_completion,
            out_diagnostic: *mut Diagnostic,
        ) -> RawStatus;
        pub fn mln_map_set_style_image(
            map: mln_map,
            image_id: BufferView,
            image: *const mln_premultiplied_rgba8_image,
            options: *const mln_style_image_options,
            completion: *const mln_completion,
            out_diagnostic: *mut Diagnostic,
        ) -> RawStatus;
        pub fn mln_render_session_release(
            session: mln_render_session,
            completion: *const mln_completion,
            out_diagnostic: *mut Diagnostic,
        ) -> RawStatus;
    }
}

fn new_diag() -> Diagnostic {
    Diagnostic::new()
}

fn diag_str(diag: &Diagnostic) -> String {
    unsafe { core::ffi::CStr::from_ptr(diag.message.as_ptr()) }.to_string_lossy().into_owned()
}

fn view_from_str(s: &str) -> BufferView {
    BufferView::from_slice(s.as_bytes())
}

fn view_empty() -> BufferView {
    BufferView::EMPTY
}

fn status_from_raw(raw: RawStatus) -> Status {
    match raw {
        STATUS_INVALID_ARGUMENT => Status::InvalidArgument,
        STATUS_INVALID_STATE => Status::InvalidState,
        STATUS_WRONG_THREAD => Status::WrongThread,
        STATUS_UNSUPPORTED => Status::Unsupported,
        STATUS_CANCELLED => Status::Cancelled,
        STATUS_BUSY => Status::Busy,
        STATUS_TARGET_LOST => Status::TargetLost,
        STATUS_NOT_FOUND => Status::NotFound,
        STATUS_ALREADY_EXISTS => Status::AlreadyExists,
        _ => Status::NativeError,
    }
}

fn check_status(raw: RawStatus, diag: &Diagnostic) -> Result<()> {
    if raw == STATUS_OK { Ok(()) } else { Err(Error::new(status_from_raw(raw), diag_str(diag))) }
}

fn view_to_str<'a>(view: BufferView) -> &'a str {
    if view.data.is_null() || view.size == 0 {
        return "";
    }
    let bytes = unsafe { core::slice::from_raw_parts(view.data.cast::<u8>(), view.size) };
    core::str::from_utf8(bytes).unwrap_or("")
}

// ---------------------------------------------------------------------------
// Host-side RegistryBuilder & Registry RAII wrappers
// ---------------------------------------------------------------------------

/// RAII wrapper around `mln_registry_builder` for integration tests.
#[derive(Debug)]
pub struct RegistryBuilder {
    raw: c_abi::mln_registry_builder,
}

/// RAII wrapper around `mln_registry` for integration tests.
#[derive(Debug)]
pub struct Registry {
    raw: c_abi::mln_registry,
}

impl Registry {
    pub const fn raw(&self) -> c_abi::mln_registry {
        self.raw
    }
}

impl Drop for Registry {
    fn drop(&mut self) {
        if self.raw != c_abi::MLN_HANDLE_NULL {
            unsafe { c_abi::mln_registry_release(self.raw) };
        }
    }
}

impl RegistryBuilder {
    pub fn new() -> Result<Self> {
        let mut raw = c_abi::MLN_HANDLE_NULL;
        let mut diag = new_diag();
        let st = unsafe { c_abi::mln_registry_builder_create(&raw mut raw, &raw mut diag) };
        check_status(st, &diag)?;
        Ok(Self { raw })
    }

    pub const fn raw(&self) -> c_abi::mln_registry_builder {
        self.raw
    }

    pub fn register_builtins(&mut self) -> Result<&mut Self> {
        let mut diag = new_diag();
        let st = unsafe { c_abi::mln_registry_builder_register_builtins(self.raw, &raw mut diag) };
        check_status(st, &diag)?;
        Ok(self)
    }

    /// Loads an in-process Rust registration closure via
    /// `MLN_PLUGIN_MODULE_KIND_ENTRY_POINT`.
    pub fn load_plugin<F>(&mut self, register: F) -> Result<&mut Self>
    where
        F: FnOnce(&mut PluginRegistrar<'_>) -> Result<()>,
    {
        self.load_plugin_with_config(&[], register)
    }

    /// Loads an in-process Rust registration closure with opaque `config` bytes
    /// via `MLN_PLUGIN_MODULE_KIND_ENTRY_POINT`.
    pub fn load_plugin_with_config<F>(&mut self, config: &[u8], register: F) -> Result<&mut Self>
    where
        F: FnOnce(&mut PluginRegistrar<'_>) -> Result<()>,
    {
        let mut slot = Some(register);
        let module = c_abi::mln_plugin_module {
            size: size_of::<c_abi::mln_plugin_module>() as u32,
            kind: c_abi::MLN_PLUGIN_MODULE_KIND_ENTRY_POINT,
            data: c_abi::mln_plugin_module_data {
                entry_point: c_abi::mln_plugin_entry_point_module {
                    entry: Some(mln_plugin_c::__private::entry_point_closure_trampoline::<F>),
                    user_data: (&raw mut slot).cast::<c_void>(),
                    config: BufferView::from_slice(config),
                },
            },
        };
        let mut diag = new_diag();
        let st = unsafe { c_abi::mln_registry_builder_load_plugin(self.raw, &raw const module, &raw mut diag) };
        check_status(st, &diag)?;
        Ok(self)
    }

    /// Loads a native shared-library plugin from disk via
    /// `MLN_PLUGIN_MODULE_KIND_LIBRARY_PATH`.
    pub fn load_library_path(&mut self, path: &str, symbol: Option<&str>, config: &[u8]) -> Result<&mut Self> {
        let module = c_abi::mln_plugin_module {
            size: size_of::<c_abi::mln_plugin_module>() as u32,
            kind: c_abi::MLN_PLUGIN_MODULE_KIND_LIBRARY_PATH,
            data: c_abi::mln_plugin_module_data {
                library_path: c_abi::mln_plugin_library_path_module {
                    path: view_from_str(path),
                    symbol: symbol.map_or_else(view_empty, view_from_str),
                    config: BufferView::from_slice(config),
                },
            },
        };
        let mut diag = new_diag();
        let st = unsafe { c_abi::mln_registry_builder_load_plugin(self.raw, &raw const module, &raw mut diag) };
        check_status(st, &diag)?;
        Ok(self)
    }

    pub fn register_layer<P: LayerPlugin>(&mut self, plugin: P) -> Result<&mut Self> {
        self.load_plugin(move |reg| {
            reg.register_layer(plugin)?;
            Ok(())
        })
    }

    pub fn register_expression<P: ExpressionPlugin>(&mut self, plugin: P) -> Result<&mut Self> {
        self.load_plugin(move |reg| {
            reg.register_expression(plugin)?;
            Ok(())
        })
    }

    pub fn register_projection<P: ProjectionPlugin>(&mut self, plugin: P) -> Result<&mut Self> {
        self.load_plugin(move |reg| {
            reg.register_projection(plugin)?;
            Ok(())
        })
    }

    pub fn register_member<M: StyleMember>(&mut self, member: M) -> Result<&mut Self> {
        self.load_plugin(move |reg| {
            reg.register_member(member)?;
            Ok(())
        })
    }

    pub fn register_router<R: TargetRouter>(&mut self, router: R) -> Result<&mut Self> {
        self.load_plugin(move |reg| {
            reg.register_router(router)?;
            Ok(())
        })
    }

    pub fn register_source<S: SourcePlugin>(&mut self, plugin: S) -> Result<&mut Self> {
        self.register_source_with_queue(plugin, c_abi::MLN_HANDLE_NULL)
    }

    pub fn register_source_with_queue<S: SourcePlugin>(
        &mut self,
        plugin: S,
        queue: c_abi::mln_delivery_queue,
    ) -> Result<&mut Self> {
        let opts = plugin.options();
        let mut fields = 0u32;
        if opts.min_zoom.is_some() {
            fields |= c_abi::MLN_PLUGIN_SOURCE_TYPE_OPTION_MIN_ZOOM;
        }
        if opts.max_zoom.is_some() {
            fields |= c_abi::MLN_PLUGIN_SOURCE_TYPE_OPTION_MAX_ZOOM;
        }
        if opts.tile_size.is_some() {
            fields |= c_abi::MLN_PLUGIN_SOURCE_TYPE_OPTION_TILE_SIZE;
        }
        if opts.scheme.is_some() {
            fields |= c_abi::MLN_PLUGIN_SOURCE_TYPE_OPTION_SCHEME;
        }
        if opts.bounds.is_some() {
            fields |= c_abi::MLN_PLUGIN_SOURCE_TYPE_OPTION_BOUNDS;
        }
        if opts.attribution.is_some() {
            fields |= c_abi::MLN_PLUGIN_SOURCE_TYPE_OPTION_ATTRIBUTION;
        }
        if opts.fetches_optional.is_some() {
            fields |= c_abi::MLN_PLUGIN_SOURCE_TYPE_OPTION_FETCHES_OPTIONAL;
        }

        let (kind, kind_options) = match opts.kind {
            SourceKindOptions::Geometry(g) => {
                let mut g_fields = 0u32;
                if g.buffer.is_some() {
                    g_fields |= c_abi::MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_BUFFER;
                }
                if g.tolerance.is_some() {
                    g_fields |= c_abi::MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_TOLERANCE;
                }
                if g.clip.is_some() {
                    g_fields |= c_abi::MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_CLIP;
                }
                if g.wrap.is_some() {
                    g_fields |= c_abi::MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_WRAP;
                }
                (
                    c_abi::MLN_PLUGIN_SOURCE_KIND_GEOMETRY,
                    c_abi::mln_plugin_source_kind_options {
                        geometry: c_abi::mln_plugin_geometry_source_options {
                            fields: g_fields,
                            buffer: g.buffer.unwrap_or(0),
                            tolerance: g.tolerance.unwrap_or(0.0),
                            clip: g.clip.unwrap_or(false),
                            wrap: g.wrap.unwrap_or(false),
                        },
                    },
                )
            }
            SourceKindOptions::Raster => {
                (c_abi::MLN_PLUGIN_SOURCE_KIND_RASTER, unsafe { MaybeUninit::zeroed().assume_init() })
            }
            SourceKindOptions::RasterDem(d) => {
                let mut d_fields = 0u32;
                let encoding = match d.encoding {
                    Some(RasterEncoding::Mapbox) => {
                        d_fields |= c_abi::MLN_PLUGIN_RASTER_DEM_SOURCE_OPTION_ENCODING;
                        c_abi::MLN_STYLE_RASTER_DEM_ENCODING_MAPBOX
                    }
                    Some(RasterEncoding::Terrarium) => {
                        d_fields |= c_abi::MLN_PLUGIN_RASTER_DEM_SOURCE_OPTION_ENCODING;
                        c_abi::MLN_STYLE_RASTER_DEM_ENCODING_TERRARIUM
                    }
                    None => c_abi::MLN_STYLE_RASTER_DEM_ENCODING_MAPBOX,
                };
                (
                    c_abi::MLN_PLUGIN_SOURCE_KIND_RASTER_DEM,
                    c_abi::mln_plugin_source_kind_options {
                        raster_dem: c_abi::mln_plugin_raster_dem_source_options { fields: d_fields, encoding },
                    },
                )
            }
        };

        let bounds = opts.bounds.map_or(
            c_abi::mln_lat_lng_bounds {
                southwest: c_abi::mln_lat_lng { latitude: 0.0, longitude: 0.0 },
                northeast: c_abi::mln_lat_lng { latitude: 0.0, longitude: 0.0 },
            },
            |b| c_abi::mln_lat_lng_bounds {
                southwest: c_abi::mln_lat_lng { latitude: b.southwest.latitude, longitude: b.southwest.longitude },
                northeast: c_abi::mln_lat_lng { latitude: b.northeast.latitude, longitude: b.northeast.longitude },
            },
        );

        let raw_opts = c_abi::mln_plugin_source_type_options {
            size: size_of::<c_abi::mln_plugin_source_type_options>() as u32,
            fields,
            name: view_from_str(opts.name),
            kind,
            kind_options,
            min_zoom: opts.min_zoom.unwrap_or(0.0),
            max_zoom: opts.max_zoom.unwrap_or(22.0),
            tile_size: opts.tile_size.unwrap_or(512),
            scheme: match opts.scheme.unwrap_or(TileScheme::Xyz) {
                TileScheme::Xyz => c_abi::MLN_PLUGIN_TILE_SCHEME_XYZ,
                TileScheme::Tms => c_abi::MLN_PLUGIN_TILE_SCHEME_TMS,
            },
            bounds,
            attribution: opts.attribution.map_or_else(view_empty, view_from_str),
            fetches_optional: opts.fetches_optional.unwrap_or(false),
        };

        let user_data = Box::into_raw(Box::new(plugin)).cast::<c_void>();
        let handler = c_abi::mln_plugin_source_handler {
            size: size_of::<c_abi::mln_plugin_source_handler>() as u32,
            fetch_tile: Some(source_fetch_trampoline::<S>),
            cancel_tile: Some(source_cancel_trampoline::<S>),
            user_data,
            release_user_data: Some(source_release_trampoline::<S>),
            queue,
        };
        let mut diag = new_diag();
        let st = unsafe {
            c_abi::mln_registry_builder_register_source_type(
                self.raw,
                &raw const raw_opts,
                &raw const handler,
                &raw mut diag,
            )
        };
        if st != STATUS_OK {
            drop(unsafe { Box::from_raw(user_data.cast::<S>()) });
            return Err(Error::new(status_from_raw(st), diag_str(&diag)));
        }
        Ok(self)
    }

    pub fn build(self) -> Result<Registry> {
        let mut raw_reg = c_abi::MLN_HANDLE_NULL;
        let mut diag = new_diag();
        let st = unsafe { c_abi::mln_registry_builder_build(self.raw, &raw mut raw_reg, &raw mut diag) };
        check_status(st, &diag)?;
        Ok(Registry { raw: raw_reg })
    }
}

impl Drop for RegistryBuilder {
    fn drop(&mut self) {
        if self.raw != c_abi::MLN_HANDLE_NULL {
            unsafe { c_abi::mln_registry_builder_release(self.raw) };
        }
    }
}

// ---------------------------------------------------------------------------
// SourcePlugin C API trampolines (host-side `plugin_source.h`)
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct CTileRequestBackend {
    raw: c_abi::mln_tile_request,
}

impl CTileRequestBackend {
    fn to_raw_times(times: TileTimes) -> c_abi::mln_plugin_tile_times {
        let mut fields = 0u32;
        if times.modified_unix_ms.is_some() {
            fields |= c_abi::MLN_PLUGIN_TILE_TIMES_MODIFIED;
        }
        if times.expires_unix_ms.is_some() {
            fields |= c_abi::MLN_PLUGIN_TILE_TIMES_EXPIRES;
        }
        c_abi::mln_plugin_tile_times {
            fields,
            modified_unix_ms: times.modified_unix_ms.unwrap_or(0),
            expires_unix_ms: times.expires_unix_ms.unwrap_or(0),
        }
    }
}

impl TileRequestBackend for CTileRequestBackend {
    fn deliver(mut self: Box<Self>, response: TileResponse<'_>) -> Result<()> {
        let raw_req = core::mem::replace(&mut self.raw, c_abi::MLN_HANDLE_NULL);
        let (kind, data) = match response {
            TileResponse::GeoJson { json, times } => (
                c_abi::MLN_PLUGIN_TILE_RESPONSE_GEOJSON,
                c_abi::mln_plugin_tile_response_data {
                    geojson: c_abi::mln_plugin_tile_json {
                        json: view_from_str(json),
                        times: Self::to_raw_times(times),
                    },
                },
            ),
            TileResponse::Mvt { bytes, times } => (
                c_abi::MLN_PLUGIN_TILE_RESPONSE_MVT,
                c_abi::mln_plugin_tile_response_data {
                    mvt: c_abi::mln_plugin_tile_bytes {
                        bytes: BufferView::from_slice(bytes),
                        times: Self::to_raw_times(times),
                    },
                },
            ),
            TileResponse::Mlt { bytes, times } => (
                c_abi::MLN_PLUGIN_TILE_RESPONSE_MLT,
                c_abi::mln_plugin_tile_response_data {
                    mlt: c_abi::mln_plugin_tile_bytes {
                        bytes: BufferView::from_slice(bytes),
                        times: Self::to_raw_times(times),
                    },
                },
            ),
            TileResponse::EncodedImage { bytes, times } => (
                c_abi::MLN_PLUGIN_TILE_RESPONSE_ENCODED_IMAGE,
                c_abi::mln_plugin_tile_response_data {
                    encoded_image: c_abi::mln_plugin_tile_bytes {
                        bytes: BufferView::from_slice(bytes),
                        times: Self::to_raw_times(times),
                    },
                },
            ),
            TileResponse::Empty { times } => (
                c_abi::MLN_PLUGIN_TILE_RESPONSE_EMPTY,
                c_abi::mln_plugin_tile_response_data { empty: Self::to_raw_times(times) },
            ),
            TileResponse::Missing => {
                (c_abi::MLN_PLUGIN_TILE_RESPONSE_MISSING, unsafe { MaybeUninit::zeroed().assume_init() })
            }
            TileResponse::Error { message, retrying } => (
                c_abi::MLN_PLUGIN_TILE_RESPONSE_ERROR,
                c_abi::mln_plugin_tile_response_data {
                    error: c_abi::mln_plugin_tile_error { message: view_from_str(message), retrying },
                },
            ),
        };
        let raw_resp =
            c_abi::mln_plugin_tile_response { size: size_of::<c_abi::mln_plugin_tile_response>() as u32, kind, data };
        let mut diag = new_diag();
        let st = unsafe { c_abi::mln_tile_request_deliver(raw_req, &raw const raw_resp, &raw mut diag) };
        check_status(st, &diag)
    }
}

impl Drop for CTileRequestBackend {
    fn drop(&mut self) {
        if self.raw != c_abi::MLN_HANDLE_NULL {
            unsafe { c_abi::mln_tile_request_release(self.raw) };
        }
    }
}

unsafe extern "C" fn source_fetch_trampoline<S: SourcePlugin>(
    user_data: *mut c_void,
    info: *const c_abi::mln_plugin_tile_fetch_info,
    request: c_abi::mln_tile_request,
) {
    let req = TileRequest::from_backend(Box::new(CTileRequestBackend { raw: request }));
    if user_data.is_null() || info.is_null() {
        drop(req);
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let plugin = unsafe { &*user_data.cast::<S>() };
        let raw = unsafe { &*info };
        let fetch_info = TileFetchInfo {
            source_id: view_to_str(raw.source_id),
            options_json: view_to_str(raw.options_json),
            tile_id: CanonicalTileId::new(raw.tile_id.z, raw.tile_id.x, raw.tile_id.y),
            necessity: if raw.necessity == c_abi::MLN_PLUGIN_TILE_NECESSITY_REQUIRED {
                TileNecessity::Required
            } else {
                TileNecessity::Optional
            },
            projection_name: view_to_str(raw.projection_name),
            tile_bounds: CrsBounds::new(
                CrsPoint::new(raw.tile_bounds.min.x, raw.tile_bounds.min.y),
                CrsPoint::new(raw.tile_bounds.max.x, raw.tile_bounds.max.y),
            ),
        };
        plugin.fetch_tile(fetch_info, req);
    }));
}

unsafe extern "C" fn source_cancel_trampoline<S: SourcePlugin>(
    user_data: *mut c_void,
    info: *const c_abi::mln_plugin_tile_cancel_info,
) {
    if user_data.is_null() || info.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let plugin = unsafe { &*user_data.cast::<S>() };
        let raw = unsafe { &*info };
        let cancel_info = TileCancelInfo {
            source_id: view_to_str(raw.source_id),
            options_json: view_to_str(raw.options_json),
            tile_id: CanonicalTileId::new(raw.tile_id.z, raw.tile_id.x, raw.tile_id.y),
        };
        plugin.cancel_tile(cancel_info);
    }));
}

unsafe extern "C" fn source_release_trampoline<S: SourcePlugin>(user_data: *mut c_void) {
    if user_data.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        drop(unsafe { Box::from_raw(user_data.cast::<S>()) });
    }));
}

// ---------------------------------------------------------------------------
// Completion helpers, delivery queue, and offscreen CMapHost
// ---------------------------------------------------------------------------

unsafe extern "C" fn release_sender<T>(ptr: *mut c_void) {
    if !ptr.is_null() {
        drop(unsafe { Box::from_raw(ptr.cast::<mpsc::Sender<T>>()) });
    }
}

fn completion_channel<T: Send + 'static>(
    cb: unsafe extern "C" fn(*mut c_void, *const c_abi::mln_completion_result),
) -> (c_abi::mln_completion, mpsc::Receiver<T>) {
    let (tx, rx) = mpsc::channel::<T>();
    let comp = c_abi::mln_completion {
        size: size_of::<c_abi::mln_completion>() as u32,
        callback: Some(cb),
        user_data: Box::into_raw(Box::new(tx)).cast(),
        release_user_data: Some(release_sender::<T>),
        queue: c_abi::MLN_HANDLE_NULL,
    };
    (comp, rx)
}

unsafe extern "C" fn on_status_done(user_data: *mut c_void, result: *const c_abi::mln_completion_result) {
    let tx = unsafe { &*user_data.cast::<mpsc::Sender<(RawStatus, String)>>() };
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

unsafe extern "C" fn on_query_done(user_data: *mut c_void, result: *const c_abi::mln_completion_result) {
    let tx = unsafe { &*user_data.cast::<mpsc::Sender<(RawStatus, Vec<QueriedFeature>)>>() };
    let res = unsafe { &*result };
    let mut out = Vec::new();
    if res.status == STATUS_OK && !res.value.is_null() && res.value_count > 0 {
        let items =
            unsafe { core::slice::from_raw_parts(res.value.cast::<c_abi::mln_rendered_feature>(), res.value_count) };
        let to_string = |view: BufferView| -> String {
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

unsafe extern "C" fn on_readback_done(user_data: *mut c_void, result: *const c_abi::mln_completion_result) {
    let tx = unsafe { &*user_data.cast::<mpsc::Sender<(RawStatus, Option<ReadbackImage>)>>() };
    let res = unsafe { &*result };
    let image = if res.status == STATUS_OK && !res.value.is_null() {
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
    raw: c_abi::mln_delivery_queue,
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
                queue: c_abi::MLN_HANDLE_NULL,
            },
            release_abandoned_user_data: None,
        };
        let mut raw = c_abi::MLN_HANDLE_NULL;
        let mut diag = new_diag();
        let st = unsafe { c_abi::mln_delivery_queue_create(&raw const opts, &raw mut raw, &raw mut diag) };
        assert_eq!(st, STATUS_OK, "mln_delivery_queue_create failed: {}", diag_str(&diag));
        Self { raw, wake_rx }
    }

    pub const fn raw(&self) -> c_abi::mln_delivery_queue {
        self.raw
    }

    pub fn dispatch(&self) {
        let mut diag = new_diag();
        let st = unsafe { c_abi::mln_delivery_queue_dispatch(self.raw, &raw mut diag) };
        assert_eq!(st, STATUS_OK, "mln_delivery_queue_dispatch failed: {}", diag_str(&diag));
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
        if self.raw != c_abi::MLN_HANDLE_NULL {
            unsafe { c_abi::mln_delivery_queue_release(self.raw) };
        }
    }
}

/// Safe RAII wrapper driving a static offscreen map 100% through `libmaplibre_native_c`.
pub struct CMapHost {
    runtime: c_abi::mln_runtime,
    map: c_abi::mln_map,
    session: c_abi::mln_render_session,
}

impl CMapHost {
    pub fn new(registry: &Registry, width: u32, height: u32) -> Self {
        Self::with_asset_path(registry, width, height, "")
    }

    /// A host whose `asset://` URLs name the files under `asset_path`.
    pub fn with_asset_path(registry: &Registry, width: u32, height: u32, asset_path: &str) -> Self {
        let mut diag = new_diag();
        let rt_opts = c_abi::mln_runtime_options {
            size: size_of::<c_abi::mln_runtime_options>() as u32,
            asset_path: view_from_str(asset_path),
            cache_path: view_empty(),
            registry: registry.raw(),
            user_agent: view_empty(),
        };
        let mut runtime = c_abi::MLN_HANDLE_NULL;
        let st = unsafe { c_abi::mln_runtime_create(&raw const rt_opts, &raw mut runtime, &raw mut diag) };
        assert_eq!(st, STATUS_OK, "mln_runtime_create failed: {}", diag_str(&diag));

        let map_opts = c_abi::mln_map_options {
            size: size_of::<c_abi::mln_map_options>() as u32,
            fields: 0,
            initial_extent: c_abi::mln_logical_extent { width, height, scale_factor: 1.0 },
            map_mode: c_abi::MLN_MAP_MODE_STATIC,
            event_mask: 0,
            tile_cache_enabled: true,
            fallback_font_faces: view_empty(),
            system_fonts_enabled: true,
            local_ideographs_enabled: true,
            terrain_skirt_length: 0,
            terrain_drape_memory_limit: 0,
        };
        let (comp, rx) = completion_channel::<(RawStatus, String)>(on_status_done);
        let mut map = c_abi::MLN_HANDLE_NULL;
        let st = unsafe {
            c_abi::mln_runtime_create_map(runtime, &raw const map_opts, &raw mut map, &raw const comp, &raw mut diag)
        };
        assert_eq!(st, STATUS_OK, "mln_runtime_create_map failed: {}", diag_str(&diag));
        let (cst, cmsg) = rx.recv().expect("create_map completion");
        assert_eq!(cst, STATUS_OK, "create_map completed with error: {cmsg}");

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
        let (comp, rx) = completion_channel::<(RawStatus, String)>(on_status_done);
        let mut session = c_abi::MLN_HANDLE_NULL;
        let st = unsafe {
            c_abi::mln_map_attach(
                map,
                &raw const target,
                c_abi::MLN_HANDLE_NULL,
                &raw const attach_opts,
                &raw mut session,
                &raw const comp,
                &raw mut diag,
            )
        };
        assert_eq!(st, STATUS_OK, "mln_map_attach failed: {}", diag_str(&diag));
        let (cst, cmsg) = rx.recv().expect("attach completion");
        assert_eq!(cst, STATUS_OK, "attach completed with error: {cmsg}");

        Self { runtime, map, session }
    }

    pub const fn raw_map(&self) -> c_abi::mln_map {
        self.map
    }

    pub fn set_style_json(&self, style_json: &str) {
        let mut diag = new_diag();
        let (comp, rx) = completion_channel::<(RawStatus, String)>(on_status_done);
        let st = unsafe {
            c_abi::mln_map_set_style_json(self.map, view_from_str(style_json), &raw const comp, &raw mut diag)
        };
        assert_eq!(st, STATUS_OK, "mln_map_set_style_json failed: {}", diag_str(&diag));
        let (cst, cmsg) = rx.recv().expect("set_style_json completion");
        assert_eq!(cst, STATUS_OK, "set_style_json completed with error: {cmsg}");
    }

    pub fn set_style_image(&self, image_id: &str, width: u32, height: u32, pixels: &[u8], pixel_ratio: f32, sdf: bool) {
        let mut diag = new_diag();
        let image = c_abi::mln_premultiplied_rgba8_image {
            size: size_of::<c_abi::mln_premultiplied_rgba8_image>() as u32,
            width,
            height,
            stride: width * 4,
            pixels: pixels.as_ptr(),
            byte_length: pixels.len(),
        };
        let options = c_abi::mln_style_image_options {
            size: size_of::<c_abi::mln_style_image_options>() as u32,
            fields: c_abi::MLN_STYLE_IMAGE_OPTION_PIXEL_RATIO | c_abi::MLN_STYLE_IMAGE_OPTION_SDF,
            stretch_x: core::ptr::null(),
            stretch_x_count: 0,
            stretch_y: core::ptr::null(),
            stretch_y_count: 0,
            content: c_abi::mln_image_content { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 },
            text_fit_width: 0,
            text_fit_height: 0,
            pixel_ratio,
            sdf,
            keep_unused: false,
        };
        let (comp, rx) = completion_channel::<(RawStatus, String)>(on_status_done);
        let st = unsafe {
            c_abi::mln_map_set_style_image(
                self.map,
                view_from_str(image_id),
                &raw const image,
                &raw const options,
                &raw const comp,
                &raw mut diag,
            )
        };
        assert_eq!(st, STATUS_OK, "mln_map_set_style_image failed: {}", diag_str(&diag));
        let (cst, cmsg) = rx.recv().expect("set_style_image completion");
        assert_eq!(cst, STATUS_OK, "set_style_image completed with error: {cmsg}");
    }

    pub fn remove_style_layer(&self, layer_id: &str) {
        let mut diag = new_diag();
        let (comp, rx) = completion_channel::<(RawStatus, String)>(on_status_done);
        let st = unsafe {
            c_abi::mln_map_remove_style_layer(self.map, view_from_str(layer_id), &raw const comp, &raw mut diag)
        };
        assert_eq!(st, STATUS_OK, "mln_map_remove_style_layer failed: {}", diag_str(&diag));
        let (cst, cmsg) = rx.recv().expect("remove_style_layer completion");
        assert_eq!(cst, STATUS_OK, "remove_style_layer completed with error: {cmsg}");
    }

    pub fn try_render_still(&self) -> (RawStatus, String) {
        let mut diag = new_diag();
        let (comp, rx) = completion_channel::<(RawStatus, String)>(on_status_done);
        let st = unsafe { c_abi::mln_map_request_still_image(self.map, &raw const comp, &raw mut diag) };
        assert_eq!(st, STATUS_OK, "mln_map_request_still_image failed: {}", diag_str(&diag));
        rx.recv().expect("request_still_image completion")
    }

    pub fn render_still(&self) {
        let (cst, cmsg) = self.try_render_still();
        assert_eq!(cst, STATUS_OK, "request_still_image completed with error: {cmsg}");
    }

    /// Requests a still image while pumping `queue` whenever it wakes until
    /// rendering completes on `queue`.
    pub fn render_still_pumping(&self, queue: &CDeliveryQueue) {
        let mut diag = new_diag();
        let (mut comp, rx) = completion_channel::<(RawStatus, String)>(on_status_done);
        comp.queue = queue.raw();
        let st = unsafe { c_abi::mln_map_request_still_image(self.map, &raw const comp, &raw mut diag) };
        assert_eq!(st, STATUS_OK, "mln_map_request_still_image failed: {}", diag_str(&diag));
        let mut outcome: Option<(RawStatus, String)> = None;
        queue.wait_and_dispatch_until(|| {
            if let Ok(res) = rx.try_recv() {
                outcome = Some(res);
                true
            } else {
                false
            }
        });
        let (cst, cmsg) = outcome.expect("still image outcome");
        assert_eq!(cst, STATUS_OK, "request_still_image completed with error: {cmsg}");
    }

    pub fn invalidate_source_tile(&self, source_id: &str, tile_id: CanonicalTileId) {
        let mut diag = new_diag();
        let (comp, rx) = completion_channel::<(RawStatus, String)>(on_status_done);
        let raw_id = c_abi::mln_canonical_tile_id { z: tile_id.z, x: tile_id.x, y: tile_id.y };
        let st = unsafe {
            c_abi::mln_map_invalidate_source_tile(
                self.map,
                view_from_str(source_id),
                raw_id,
                &raw const comp,
                &raw mut diag,
            )
        };
        assert_eq!(st, STATUS_OK, "mln_map_invalidate_source_tile failed: {}", diag_str(&diag));
        let (cst, cmsg) = rx.recv().expect("invalidate_source_tile completion");
        assert_eq!(cst, STATUS_OK, "invalidate_source_tile completed with error: {cmsg}");
    }

    pub fn invalidate_source_region(&self, source_id: &str, bounds: LatLngBounds) {
        let mut diag = new_diag();
        let (comp, rx) = completion_channel::<(RawStatus, String)>(on_status_done);
        let raw_bounds = c_abi::mln_lat_lng_bounds {
            southwest: c_abi::mln_lat_lng {
                latitude: bounds.southwest.latitude,
                longitude: bounds.southwest.longitude,
            },
            northeast: c_abi::mln_lat_lng {
                latitude: bounds.northeast.latitude,
                longitude: bounds.northeast.longitude,
            },
        };
        let st = unsafe {
            c_abi::mln_map_invalidate_source_region(
                self.map,
                view_from_str(source_id),
                raw_bounds,
                &raw const comp,
                &raw mut diag,
            )
        };
        assert_eq!(st, STATUS_OK, "mln_map_invalidate_source_region failed: {}", diag_str(&diag));
        let (cst, cmsg) = rx.recv().expect("invalidate_source_region completion");
        assert_eq!(cst, STATUS_OK, "invalidate_source_region completed with error: {cmsg}");
    }

    pub fn clear_source_tiles(&self, source_id: &str) {
        let mut diag = new_diag();
        let (comp, rx) = completion_channel::<(RawStatus, String)>(on_status_done);
        let st = unsafe {
            c_abi::mln_map_clear_source_tiles(self.map, view_from_str(source_id), &raw const comp, &raw mut diag)
        };
        assert_eq!(st, STATUS_OK, "mln_map_clear_source_tiles failed: {}", diag_str(&diag));
        let (cst, cmsg) = rx.recv().expect("clear_source_tiles completion");
        assert_eq!(cst, STATUS_OK, "clear_source_tiles completed with error: {cmsg}");
    }

    pub fn invalidate_expression_functions(&self, names: &[&str]) {
        let mut diag = new_diag();
        let (comp, rx) = completion_channel::<(RawStatus, String)>(on_status_done);
        let views: Vec<BufferView> = names.iter().map(|n| view_from_str(n)).collect();
        let ptr = if views.is_empty() { core::ptr::null() } else { views.as_ptr() };
        let st = unsafe {
            c_abi::mln_map_invalidate_expression_functions(self.map, ptr, views.len(), &raw const comp, &raw mut diag)
        };
        assert_eq!(st, STATUS_OK, "mln_map_invalidate_expression_functions failed: {}", diag_str(&diag));
        let (cst, cmsg) = rx.recv().expect("invalidate_expression_functions completion");
        assert_eq!(cst, STATUS_OK, "invalidate_expression_functions completed with error: {cmsg}");
    }

    pub fn read_image(&self) -> ReadbackImage {
        let mut diag = new_diag();
        let (comp, rx) = completion_channel::<(RawStatus, Option<ReadbackImage>)>(on_readback_done);
        let st = unsafe { c_abi::mln_render_session_read_texture(self.session, &raw const comp, &raw mut diag) };
        assert_eq!(st, STATUS_OK, "mln_render_session_read_texture failed: {}", diag_str(&diag));
        let (cst, img) = rx.recv().expect("read_texture completion");
        assert_eq!(cst, STATUS_OK, "read_texture completed with error {cst}");
        img.expect("readback image")
    }

    pub fn query_point(&self, x: f64, y: f64, filter_json: Option<&str>) -> Vec<QueriedFeature> {
        let mut diag = new_diag();
        let geom = c_abi::mln_rendered_query_geometry {
            size: size_of::<c_abi::mln_rendered_query_geometry>() as u32,
            type_: c_abi::MLN_RENDERED_QUERY_GEOMETRY_TYPE_POINT,
            data: c_abi::mln_rendered_query_geometry_data { point: c_abi::mln_screen_point { x, y } },
        };
        let opts = c_abi::mln_rendered_feature_query_options {
            size: size_of::<c_abi::mln_rendered_feature_query_options>() as u32,
            fields: 0,
            layer_ids: core::ptr::null(),
            layer_id_count: 0,
            filter: filter_json.map_or_else(view_empty, view_from_str),
        };
        let (comp, rx) = completion_channel::<(RawStatus, Vec<QueriedFeature>)>(on_query_done);
        let st = unsafe {
            c_abi::mln_render_session_query_rendered_features(
                self.session,
                &raw const geom,
                &raw const opts,
                &raw const comp,
                &raw mut diag,
            )
        };
        assert_eq!(st, STATUS_OK, "query_rendered_features failed: {}", diag_str(&diag));
        let (cst, features) = rx.recv().expect("query completion");
        assert_eq!(cst, STATUS_OK, "query completed with error {cst}");
        features
    }
}

impl Drop for CMapHost {
    fn drop(&mut self) {
        let mut diag = new_diag();
        if self.session != c_abi::MLN_HANDLE_NULL {
            let (comp, rx) = completion_channel::<(RawStatus, String)>(on_status_done);
            if unsafe { c_abi::mln_render_session_release(self.session, &raw const comp, &raw mut diag) } == STATUS_OK {
                let _ = rx.recv();
            }
        }
        if self.map != c_abi::MLN_HANDLE_NULL {
            let (comp, rx) = completion_channel::<(RawStatus, String)>(on_status_done);
            if unsafe { c_abi::mln_map_release(self.map, &raw const comp, &raw mut diag) } == STATUS_OK {
                let _ = rx.recv();
            }
        }
        if self.runtime != c_abi::MLN_HANDLE_NULL {
            let (comp, rx) = completion_channel::<(RawStatus, String)>(on_status_done);
            if unsafe { c_abi::mln_runtime_release(self.runtime, &raw const comp, &raw mut diag) } == STATUS_OK {
                let _ = rx.recv();
            }
        }
    }
}
