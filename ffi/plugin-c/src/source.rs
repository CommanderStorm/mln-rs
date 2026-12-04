//! C ABI `SourcePlugin` registration, `TileRequestBackend`, and map invalidation
//! helpers over `plugin_source.h`.

use core::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};

use mln_plugin::backend::TileRequestBackend;
use mln_plugin::{
    CanonicalTileId, LatLngBounds, Result, SourcePlugin, TileCancelInfo, TileFetchInfo, TileRequest, TileResponse,
};

use crate::convert::{
    bounds_to_raw, buffer_view_to_str, canonical_tile_id_from_raw, canonical_tile_id_to_raw, check_diagnostic,
    crs_bounds_from_raw, new_diagnostic, source_type_options_to_raw, tile_necessity_from_raw, tile_response_to_raw,
};
use crate::sys;

#[derive(Debug)]
struct CTileRequest {
    raw: sys::mln_tile_request,
}

// `mln_tile_request` is explicitly thread-safe in `plugin_source.h`.
unsafe impl Send for CTileRequest {}

impl CTileRequest {
    fn new(raw: sys::mln_tile_request) -> Self {
        Self { raw }
    }
}

impl Drop for CTileRequest {
    fn drop(&mut self) {
        if self.raw != sys::MLN_HANDLE_NULL {
            // SAFETY: Exclusively owned handle not yet consumed by `deliver`.
            unsafe { sys::mln_tile_request_release(self.raw) };
        }
    }
}

impl TileRequestBackend for CTileRequest {
    fn deliver(mut self: Box<Self>, response: TileResponse<'_>) -> Result<()> {
        let raw_req = core::mem::replace(&mut self.raw, sys::MLN_HANDLE_NULL);
        let raw_resp = tile_response_to_raw(response);
        let mut diag = new_diagnostic();
        // SAFETY: `raw_req` is an owned request handle; `mln_tile_request_deliver` consumes it.
        let status = unsafe { sys::mln_tile_request_deliver(raw_req, &raw const raw_resp, &raw mut diag) };
        check_diagnostic(status, &diag)
    }
}

/// Registers a [`SourcePlugin`] with optional C delivery queue on `builder`.
pub fn register_source_type_with_queue<P: SourcePlugin>(
    builder: sys::mln_registry_builder,
    plugin: P,
    queue: sys::mln_delivery_queue,
) -> Result<()> {
    let plugin_box = Box::new(plugin);
    let raw_opts = source_type_options_to_raw(plugin_box.options());
    let user_data = Box::into_raw(plugin_box).cast::<c_void>();
    let handler = sys::mln_plugin_source_handler {
        size: size_of::<sys::mln_plugin_source_handler>() as u32,
        fetch_tile: Some(trampoline_fetch_tile::<P>),
        cancel_tile: Some(trampoline_cancel_tile::<P>),
        user_data,
        release_user_data: Some(trampoline_release_source::<P>),
        queue,
    };
    let mut diag = new_diagnostic();
    // SAFETY: `builder` is valid, `raw_opts` and `handler` live through the call;
    // on error, the host does not invoke `release_user_data` so we reclaim `user_data`.
    let status = unsafe {
        sys::mln_registry_builder_register_source_type(builder, &raw const raw_opts, &raw const handler, &raw mut diag)
    };
    if status != sys::MLN_STATUS_OK {
        // SAFETY: Registration failed so the host never took ownership of `user_data`.
        drop(unsafe { Box::from_raw(user_data.cast::<P>()) });
        return check_diagnostic(status, &diag);
    }
    Ok(())
}

pub(crate) fn register_source_type<P: SourcePlugin>(builder: sys::mln_registry_builder, plugin: P) -> Result<()> {
    register_source_type_with_queue(builder, plugin, sys::MLN_HANDLE_NULL)
}

unsafe extern "C" fn trampoline_fetch_tile<P: SourcePlugin>(
    user_data: *mut c_void,
    info: *const sys::mln_plugin_tile_fetch_info,
    request: sys::mln_tile_request,
) {
    if user_data.is_null() || info.is_null() {
        if request != sys::MLN_HANDLE_NULL {
            // SAFETY: Host transferred ownership of `request`.
            unsafe { sys::mln_tile_request_release(request) };
        }
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `user_data` points to `P` alive until `trampoline_release_source`.
        let plugin = unsafe { &*user_data.cast::<P>() };
        // SAFETY: `info` is valid for the duration of this callback.
        let raw_info = unsafe { &*info };
        let fetch_info = TileFetchInfo {
            source_id: buffer_view_to_str(raw_info.source_id),
            options_json: buffer_view_to_str(raw_info.options_json),
            tile_id: canonical_tile_id_from_raw(raw_info.tile_id),
            necessity: tile_necessity_from_raw(raw_info.necessity),
            projection_name: buffer_view_to_str(raw_info.projection_name),
            tile_bounds: crs_bounds_from_raw(raw_info.tile_bounds),
        };
        plugin.fetch_tile(fetch_info, TileRequest::from_backend(Box::new(CTileRequest::new(request))));
    }));
}

unsafe extern "C" fn trampoline_cancel_tile<P: SourcePlugin>(
    user_data: *mut c_void,
    info: *const sys::mln_plugin_tile_cancel_info,
) {
    if user_data.is_null() || info.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `user_data` points to `P` alive until `trampoline_release_source`.
        let plugin = unsafe { &*user_data.cast::<P>() };
        // SAFETY: `info` is valid for the duration of this callback.
        let raw_info = unsafe { &*info };
        let cancel_info = TileCancelInfo {
            source_id: buffer_view_to_str(raw_info.source_id),
            options_json: buffer_view_to_str(raw_info.options_json),
            tile_id: canonical_tile_id_from_raw(raw_info.tile_id),
        };
        plugin.cancel_tile(cancel_info);
    }));
}

unsafe extern "C" fn trampoline_release_source<P: SourcePlugin>(user_data: *mut c_void) {
    if user_data.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `user_data` was allocated by `Box::into_raw` in `register_source_type`.
        drop(unsafe { Box::from_raw(user_data.cast::<P>()) });
    }));
}

// ---------------------------------------------------------------------------
// Map source invalidation helpers
// ---------------------------------------------------------------------------

/// Invalidates one tile of a registered plugin source on `map`.
pub fn invalidate_source_tile(map: sys::mln_map, source_id: &str, tile_id: CanonicalTileId) -> Result<()> {
    // SAFETY: Caller passes a valid `mln_map` handle; completion is null.
    unsafe { invalidate_source_tile_with_completion(map, source_id, tile_id, None) }
}

/// Invalidates one tile of a registered plugin source on `map`, optionally
/// reporting completion through `completion`.
///
/// # Safety
///
/// If `completion` is `Some`, its callback pointers and `user_data` must
/// satisfy `mln_map_invalidate_source_tile`'s lifetime contract.
pub unsafe fn invalidate_source_tile_with_completion(
    map: sys::mln_map,
    source_id: &str,
    tile_id: CanonicalTileId,
    completion: Option<&sys::mln_completion>,
) -> Result<()> {
    let mut diag = new_diagnostic();
    let comp_ptr = completion.map_or(core::ptr::null(), core::ptr::from_ref);
    // SAFETY: Caller upholds handle and completion validity.
    let status = unsafe {
        sys::mln_map_invalidate_source_tile(
            map,
            sys::mln_buffer_view::from_str(source_id),
            canonical_tile_id_to_raw(tile_id),
            comp_ptr,
            &raw mut diag,
        )
    };
    check_diagnostic(status, &diag)
}

/// Invalidates all tiles overlapping `bounds` for a registered plugin source on `map`.
pub fn invalidate_source_region(map: sys::mln_map, source_id: &str, bounds: LatLngBounds) -> Result<()> {
    // SAFETY: Caller passes a valid `mln_map` handle; completion is null.
    unsafe { invalidate_source_region_with_completion(map, source_id, bounds, None) }
}

/// Invalidates all tiles overlapping `bounds` for a registered plugin source on
/// `map`, optionally reporting completion through `completion`.
///
/// # Safety
///
/// If `completion` is `Some`, its callback pointers and `user_data` must
/// satisfy `mln_map_invalidate_source_region`'s lifetime contract.
pub unsafe fn invalidate_source_region_with_completion(
    map: sys::mln_map,
    source_id: &str,
    bounds: LatLngBounds,
    completion: Option<&sys::mln_completion>,
) -> Result<()> {
    let mut diag = new_diagnostic();
    let comp_ptr = completion.map_or(core::ptr::null(), core::ptr::from_ref);
    // SAFETY: Caller upholds handle and completion validity.
    let status = unsafe {
        sys::mln_map_invalidate_source_region(
            map,
            sys::mln_buffer_view::from_str(source_id),
            bounds_to_raw(bounds),
            comp_ptr,
            &raw mut diag,
        )
    };
    check_diagnostic(status, &diag)
}

/// Clears all tiles for a registered plugin source on `map`.
pub fn clear_source_tiles(map: sys::mln_map, source_id: &str) -> Result<()> {
    // SAFETY: Caller passes a valid `mln_map` handle; completion is null.
    unsafe { clear_source_tiles_with_completion(map, source_id, None) }
}

/// Clears all tiles for a registered plugin source on `map`, optionally
/// reporting completion through `completion`.
///
/// # Safety
///
/// If `completion` is `Some`, its callback pointers and `user_data` must
/// satisfy `mln_map_clear_source_tiles`'s lifetime contract.
pub unsafe fn clear_source_tiles_with_completion(
    map: sys::mln_map,
    source_id: &str,
    completion: Option<&sys::mln_completion>,
) -> Result<()> {
    let mut diag = new_diagnostic();
    let comp_ptr = completion.map_or(core::ptr::null(), core::ptr::from_ref);
    // SAFETY: Caller upholds handle and completion validity.
    let status = unsafe {
        sys::mln_map_clear_source_tiles(map, sys::mln_buffer_view::from_str(source_id), comp_ptr, &raw mut diag)
    };
    check_diagnostic(status, &diag)
}
