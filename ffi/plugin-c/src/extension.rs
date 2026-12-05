//! C ABI adapter for [`mln_plugin::StyleMember`], [`mln_plugin::CompiledExpr`],
//! and [`mln_plugin::TargetRouter`].

use core::ffi::c_void;
use core::slice;
use std::any::Any;
#[expect(clippy::disallowed_types, reason = "mln-rs-plugin-c intentionally avoids mln-rs-style dependency")]
use std::collections::HashSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
#[expect(clippy::disallowed_types, reason = "mln-rs-plugin-c intentionally avoids parking_lot dependency")]
use std::sync::{LazyLock, RwLock};

use mln_plugin::backend::{CompiledExprHandle, ExprCompileCxBackend, RoutesBackend, StyleViewBackend};
use mln_plugin::{
    Color, CompiledExpr, ExprCompileCx, MemberPlace, Result, Routes, StyleMember, StyleView, TargetRouter,
    TextureChannelType, Vec2,
};

use crate::convert::{check_diagnostic, check_status, new_diagnostic, status_to_raw, texture_channel_type_to_raw};
use crate::sys;

/// Tracks live `Box<dyn Any + Send + Sync>` addresses allocated by
/// `trampoline_member_parse`, so we never dereference pointers produced by
/// unrelated non-Rust C plugins.
#[expect(
    clippy::disallowed_types,
    reason = "mln-rs-plugin-c intentionally avoids parking_lot and mln-rs-style dependencies"
)]
static LIVE_SDK_MEMBERS: LazyLock<RwLock<HashSet<usize>>> = LazyLock::new(|| RwLock::new(HashSet::new()));

/// Safely borrows a `Box<dyn Any + Send + Sync>` previously returned by
/// `trampoline_member_parse`, returning `None` for null or foreign pointers.
pub(crate) unsafe fn borrow_sdk_member<'a>(ptr: *const c_void) -> Option<&'a (dyn Any + Send + Sync)> {
    if ptr.is_null() {
        return None;
    }
    let is_live = LIVE_SDK_MEMBERS.read().is_ok_and(|set| set.contains(&(ptr as usize)));
    if !is_live {
        return None;
    }
    // SAFETY: `ptr` is registered in `LIVE_SDK_MEMBERS`, so it points to a live
    // `Box<Box<dyn Any + Send + Sync>>` owned by the host style for at least `'a`.
    let boxed = unsafe { &*ptr.cast::<Box<dyn Any + Send + Sync>>() };
    Some(&**boxed)
}

// ---------------------------------------------------------------------------
// Compiled expressions
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub(crate) struct CCompiledExpr {
    raw: *mut sys::mln_plugin_compiled_expr,
}

// SAFETY: `mln_plugin_compiled_expr` is immutable after creation and safe to
// evaluate and release from any thread per `plugin_layer.h`.
unsafe impl Send for CCompiledExpr {}
// SAFETY: as for `Send`.
unsafe impl Sync for CCompiledExpr {}

impl Drop for CCompiledExpr {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: Exclusively owned handle returned by host.
            unsafe { sys::mln_plugin_compiled_expr_release(self.raw) };
        }
    }
}

impl CompiledExprHandle for CCompiledExpr {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub(crate) fn downcast_compiled_expr<T>(expr: &CompiledExpr<T>) -> *const sys::mln_plugin_compiled_expr {
    let Some(handle) = expr.handle() else {
        return core::ptr::null();
    };
    handle.as_any().downcast_ref::<CCompiledExpr>().map_or(core::ptr::null(), |c| c.raw.cast_const())
}

struct CExprCompileCx {
    ptr: *mut sys::mln_plugin_expr_compile_cx,
}

impl ExprCompileCxBackend for CExprCompileCx {
    fn compile_f32(&mut self, json: &str) -> Result<CompiledExpr<f32>> {
        let mut out: *mut sys::mln_plugin_compiled_expr = core::ptr::null_mut();
        let mut diag = new_diagnostic();
        // SAFETY: `self.ptr`, `out`, and `diag` are valid.
        let status = unsafe {
            sys::mln_plugin_expr_compile_cx_compile_f32(
                self.ptr,
                sys::mln_buffer_view::from_str(json),
                &raw mut out,
                &raw mut diag,
            )
        };
        check_diagnostic(status, &diag)?;
        Ok(CompiledExpr::from_handle(Box::new(CCompiledExpr { raw: out })))
    }

    fn compile_color(&mut self, json: &str) -> Result<CompiledExpr<Color>> {
        let mut out: *mut sys::mln_plugin_compiled_expr = core::ptr::null_mut();
        let mut diag = new_diagnostic();
        // SAFETY: `self.ptr`, `out`, and `diag` are valid.
        let status = unsafe {
            sys::mln_plugin_expr_compile_cx_compile_color(
                self.ptr,
                sys::mln_buffer_view::from_str(json),
                &raw mut out,
                &raw mut diag,
            )
        };
        check_diagnostic(status, &diag)?;
        Ok(CompiledExpr::from_handle(Box::new(CCompiledExpr { raw: out })))
    }

    fn compile_vec2(&mut self, json: &str) -> Result<CompiledExpr<Vec2>> {
        let mut out: *mut sys::mln_plugin_compiled_expr = core::ptr::null_mut();
        let mut diag = new_diagnostic();
        // SAFETY: `self.ptr`, `out`, and `diag` are valid.
        let status = unsafe {
            sys::mln_plugin_expr_compile_cx_compile_vec2(
                self.ptr,
                sys::mln_buffer_view::from_str(json),
                &raw mut out,
                &raw mut diag,
            )
        };
        check_diagnostic(status, &diag)?;
        Ok(CompiledExpr::from_handle(Box::new(CCompiledExpr { raw: out })))
    }
}

// ---------------------------------------------------------------------------
// Style extension members
// ---------------------------------------------------------------------------

fn write_diagnostic(out: *mut sys::mln_diagnostic, message: &str) {
    if out.is_null() {
        return;
    }
    // SAFETY: `out` points to a host-allocated `mln_diagnostic`.
    let diag = unsafe { &mut *out };
    let cap = diag.message.len().saturating_sub(1);
    let bytes = message.as_bytes();
    let len = bytes.len().min(cap);
    // SAFETY: `diag.message` is a `[c_char; N]` buffer and `len < N`.
    unsafe {
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), diag.message.as_mut_ptr().cast::<u8>(), len);
    }
    diag.message[len] = 0;
}

unsafe extern "C" fn trampoline_member_parse<M: StyleMember>(
    user_data: *mut c_void,
    json: sys::mln_buffer_view,
    cx: *mut sys::mln_plugin_expr_compile_cx,
    out_value: *mut *mut c_void,
    out_diagnostic: *mut sys::mln_diagnostic,
) -> sys::mln_status {
    if user_data.is_null() || cx.is_null() || out_value.is_null() {
        return sys::MLN_STATUS_INVALID_ARGUMENT;
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `user_data` points to `M` alive until `trampoline_release_member`.
        let member = unsafe { &*user_data.cast::<M>() };
        let json_str = if json.data.is_null() || json.size == 0 {
            ""
        } else {
            // SAFETY: Host guarantees valid UTF-8 for the callback lifetime.
            let bytes = unsafe { slice::from_raw_parts(json.data.cast::<u8>(), json.size) };
            match core::str::from_utf8(bytes) {
                Ok(s) => s,
                Err(_) => return Err(mln_plugin::Error::invalid_argument("member JSON is not valid UTF-8")),
            }
        };
        let mut backend = CExprCompileCx { ptr: cx };
        let mut compile_cx = ExprCompileCx::from_backend(&mut backend);
        member.parse(json_str, &mut compile_cx)
    }));
    match result {
        Ok(Ok(boxed)) => {
            let raw = Box::into_raw(Box::new(boxed)).cast::<c_void>();
            if let Ok(mut set) = LIVE_SDK_MEMBERS.write() {
                set.insert(raw as usize);
            }
            // SAFETY: `out_value` is valid per C ABI contract.
            unsafe { *out_value = raw };
            sys::MLN_STATUS_OK
        }
        Ok(Err(err)) => {
            write_diagnostic(out_diagnostic, &err.message);
            status_to_raw(err.status)
        }
        Err(_) => {
            write_diagnostic(out_diagnostic, "panic in StyleMember::parse");
            sys::MLN_STATUS_NATIVE_ERROR
        }
    }
}

unsafe extern "C" fn trampoline_member_destroy(_user_data: *mut c_void, value: *mut c_void) {
    if value.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Ok(mut set) = LIVE_SDK_MEMBERS.write() {
            set.remove(&(value as usize));
        }
        // SAFETY: `value` was allocated in `trampoline_member_parse`.
        drop(unsafe { Box::from_raw(value.cast::<Box<dyn Any + Send + Sync>>()) });
    }));
}

unsafe extern "C" fn trampoline_release_box<T>(user_data: *mut c_void) {
    if user_data.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `user_data` was allocated by `Box::into_raw(Box::new(value))`.
        drop(unsafe { Box::from_raw(user_data.cast::<T>()) });
    }));
}

pub(crate) fn register_member<M: StyleMember>(builder: sys::mln_registry_builder, member: M) -> Result<()> {
    let name = member.name().to_owned();
    let place = match member.place() {
        MemberPlace::Root => sys::MLN_PLUGIN_MEMBER_PLACE_ROOT,
        MemberPlace::Layer => sys::MLN_PLUGIN_MEMBER_PLACE_LAYER,
    };
    let user_data = Box::into_raw(Box::new(member)).cast::<c_void>();
    let registration = sys::mln_plugin_member_registration {
        size: size_of::<sys::mln_plugin_member_registration>() as u32,
        name: sys::mln_buffer_view::from_str(&name),
        place,
        user_data,
        release_user_data: Some(trampoline_release_box::<M>),
        parse: Some(trampoline_member_parse::<M>),
        destroy_value: Some(trampoline_member_destroy),
    };
    let mut diag = new_diagnostic();
    // SAFETY: `builder`, `registration`, and `diag` are valid.
    let status = unsafe { sys::mln_registry_builder_register_member(builder, &raw const registration, &raw mut diag) };
    if status != sys::MLN_STATUS_OK {
        // Host did not take ownership of `user_data` on error.
        // SAFETY: `user_data` was allocated above and not released by the host.
        drop(unsafe { Box::from_raw(user_data.cast::<M>()) });
    }
    check_diagnostic(status, &diag)
}

// ---------------------------------------------------------------------------
// Shared-target routers
// ---------------------------------------------------------------------------

struct CStyleView {
    ptr: *const sys::mln_plugin_style_view,
}

impl StyleViewBackend for CStyleView {
    fn root_member_any(&self, name: &str) -> Option<&(dyn Any + Send + Sync)> {
        // SAFETY: `self.ptr` is valid for the router callback lifetime.
        let raw = unsafe { sys::mln_plugin_style_view_root_member(self.ptr, sys::mln_buffer_view::from_str(name)) };
        // SAFETY: `raw` is null or a parsed value pointer alive for the callback.
        unsafe { borrow_sdk_member(raw) }
    }

    fn layer_count(&self) -> usize {
        // SAFETY: `self.ptr` is valid.
        unsafe { sys::mln_plugin_style_view_layer_count(self.ptr) }
    }

    fn layer_id(&self, index: usize) -> Option<&str> {
        // SAFETY: `self.ptr` is valid.
        let view = unsafe { sys::mln_plugin_style_view_layer_id(self.ptr, index) };
        if view.data.is_null() {
            return None;
        }
        // SAFETY: Host guarantees valid UTF-8 for the callback lifetime.
        let bytes = unsafe { slice::from_raw_parts(view.data.cast::<u8>(), view.size) };
        core::str::from_utf8(bytes).ok()
    }

    fn layer_member_any(&self, index: usize, name: &str) -> Option<&(dyn Any + Send + Sync)> {
        // SAFETY: `self.ptr` is valid.
        let raw =
            unsafe { sys::mln_plugin_style_view_layer_member(self.ptr, index, sys::mln_buffer_view::from_str(name)) };
        // SAFETY: `raw` is null or a parsed value pointer alive for the callback.
        unsafe { borrow_sdk_member(raw) }
    }
}

struct CRoutes {
    ptr: *mut sys::mln_plugin_routes,
}

impl RoutesBackend for CRoutes {
    fn target(&mut self, name: &str, channel_type: TextureChannelType) -> Result<()> {
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_routes_declare_target(
                self.ptr,
                sys::mln_buffer_view::from_str(name),
                texture_channel_type_to_raw(channel_type),
            )
        })
    }

    fn target_with_max_scale(
        &mut self,
        name: &str,
        channel_type: TextureChannelType,
        max_scale: Option<f32>,
    ) -> Result<()> {
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_routes_declare_target_with_max_scale(
                self.ptr,
                sys::mln_buffer_view::from_str(name),
                texture_channel_type_to_raw(channel_type),
                max_scale.unwrap_or(0.0),
            )
        })
    }

    fn route(&mut self, layer_id: &str, target_name: &str) -> Result<()> {
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_routes_route_layer(
                self.ptr,
                sys::mln_buffer_view::from_str(layer_id),
                sys::mln_buffer_view::from_str(target_name),
            )
        })
    }
}

unsafe extern "C" fn trampoline_router_route<R: TargetRouter>(
    user_data: *mut c_void,
    style: *const sys::mln_plugin_style_view,
    routes: *mut sys::mln_plugin_routes,
) {
    if user_data.is_null() || style.is_null() || routes.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `user_data` points to `R` alive until `trampoline_release_box`.
        let router = unsafe { &*user_data.cast::<R>() };
        let style_backend = CStyleView { ptr: style };
        let style_view = StyleView::from_backend(&style_backend);
        let mut routes_backend = CRoutes { ptr: routes };
        let mut plugin_routes = Routes::from_backend(&mut routes_backend);
        router.route(&style_view, &mut plugin_routes);
    }));
}

pub(crate) fn register_router<R: TargetRouter>(builder: sys::mln_registry_builder, router: R) -> Result<()> {
    let user_data = Box::into_raw(Box::new(router)).cast::<c_void>();
    let registration = sys::mln_plugin_router_registration {
        size: size_of::<sys::mln_plugin_router_registration>() as u32,
        user_data,
        release_user_data: Some(trampoline_release_box::<R>),
        route: Some(trampoline_router_route::<R>),
    };
    let mut diag = new_diagnostic();
    // SAFETY: `builder`, `registration`, and `diag` are valid.
    let status = unsafe { sys::mln_registry_builder_register_router(builder, &raw const registration, &raw mut diag) };
    if status != sys::MLN_STATUS_OK {
        // SAFETY: Host did not take ownership of `user_data` on error.
        drop(unsafe { Box::from_raw(user_data.cast::<R>()) });
    }
    check_diagnostic(status, &diag)
}
