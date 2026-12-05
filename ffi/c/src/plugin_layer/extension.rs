//! Style extension members, compiled camera/zoom expressions, and shared-target
//! routing host calls for `plugin_layer.h`.

use core::ffi::{CStr, c_void};
use std::any::Any;
use std::sync::Arc;

use mln_engine::layer::{Router, Routes};
use mln_style::color::Color;
use mln_style::conversion::{Convertible, Error as ConversionError, value_to_json};
use mln_style::error::ErrorKind;
use mln_style::expression::{Dependency, EvaluationContext, Functions, ValueConverter};
use mln_style::layer::ErasedLayerStyle;
use mln_style::member::{ErasedMember, Place, is_extension_member};
use mln_style::property::convert::convert_property_value;
use mln_style::property::value::PropertyValue;
use mln_style::{PropertyEvaluationParameters, Style};

use crate::abi::read_sized;
use crate::callback::UserData;
use crate::error::Error;
use crate::generated::types::{
    MLN_PLUGIN_MEMBER_PLACE_LAYER, MLN_PLUGIN_MEMBER_PLACE_ROOT, MLN_STATUS_OK, mln_buffer_view, mln_diagnostic,
    mln_plugin_color, mln_plugin_compiled_expr, mln_plugin_evaluate_cx, mln_plugin_evaluated_layer,
    mln_plugin_expr_compile_cx, mln_plugin_member_destroy_value_fn, mln_plugin_member_registration,
    mln_plugin_router_registration, mln_plugin_routes, mln_plugin_style_view, mln_plugin_texture_channel_type,
    mln_plugin_vec2, mln_registry_builder, mln_status, mln_user_data_release,
};
use crate::plugin_layer::context::{CEvaluateCx, CEvaluatedLayer};
use crate::plugin_layer::resources::to_channel_type;
use crate::plugin_layer::{arg_mut, out, status_call, value_call};
use crate::{buffer, process_exit, registry};

// ---------------------------------------------------------------------------
// Owned user_data with release-on-drop
// ---------------------------------------------------------------------------

struct OwnedUserData {
    ptr: UserData,
    release: mln_user_data_release,
}

impl OwnedUserData {
    fn new(ptr: *mut c_void, release: mln_user_data_release) -> Arc<Self> {
        Arc::new(Self { ptr: UserData::new(ptr), release })
    }

    fn get(&self) -> *mut c_void {
        self.ptr.get()
    }
}

impl Drop for OwnedUserData {
    fn drop(&mut self) {
        if process_exit::exiting() {
            return;
        }
        if let Some(release) = self.release {
            // SAFETY: caller's contract: called once after all callbacks complete.
            unsafe { release(self.ptr.get()) };
        }
    }
}

// ---------------------------------------------------------------------------
// Compiled expressions
// ---------------------------------------------------------------------------

pub(crate) enum CCompiledExpr {
    F32(PropertyValue<f32>),
    Color(PropertyValue<Color>),
    Vec2(PropertyValue<[f32; 2]>),
}

pub(crate) struct CExprCompileCx<'a> {
    functions: &'a Arc<Functions>,
    dependencies: Dependency,
}

fn compile_prop<T>(json: &str, functions: &Arc<Functions>) -> Result<(PropertyValue<T>, Dependency), Error>
where
    T: mln_style::conversion::Converter + ValueConverter + Clone,
{
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|err| Error::invalid_argument(format!("invalid JSON: {err}")))?;
    let convertible = Convertible::from(&value);
    let mut error = ConversionError::default();
    let Some(prop) = convert_property_value::<T>(&convertible, &mut error, false, false, T::INTERPOLATED, functions)
    else {
        return Err(Error::invalid_argument(error.message));
    };
    let deps = match &prop {
        PropertyValue::Expression(expr) => expr.dependencies(),
        PropertyValue::Undefined | PropertyValue::Constant(_) => Dependency::NONE,
    };
    Ok((prop, deps))
}

fn eval_prop<T: Clone + ValueConverter>(
    prop: &PropertyValue<T>,
    parameters: &PropertyEvaluationParameters,
    fallback: T,
) -> T {
    match prop {
        PropertyValue::Undefined => fallback,
        PropertyValue::Constant(value) => value.clone(),
        PropertyValue::Expression(expr) => {
            let context = EvaluationContext::new(parameters.zoom())
                .with_global_state(parameters.global_state.as_deref())
                .with_camera(parameters.camera)
                .with_canonical_tile_id(parameters.canonical.as_ref());
            expr.evaluate(&context, fallback)
        }
    }
}

/// `mln_plugin_expr_compile_cx_compile_f32()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_expr_compile_cx_compile_f32(
    cx: *mut mln_plugin_expr_compile_cx,
    json: mln_buffer_view,
    out_expr: *mut *mut mln_plugin_compiled_expr,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: caller's contract.
        let cx = unsafe { arg_mut::<CExprCompileCx<'_>>(cx, "cx must not be null") }?;
        // SAFETY: caller's contract.
        let out_expr = unsafe { out(out_expr, "out_expr must not be null") }?;
        // SAFETY: caller's contract.
        let json_str = unsafe { buffer::text(json, "json") }?;
        let (prop, deps) = compile_prop::<f32>(json_str, cx.functions)?;
        cx.dependencies |= deps;
        out_expr.write(Box::into_raw(Box::new(CCompiledExpr::F32(prop))).cast());
        Ok(())
    })
}

/// `mln_plugin_expr_compile_cx_compile_color()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_expr_compile_cx_compile_color(
    cx: *mut mln_plugin_expr_compile_cx,
    json: mln_buffer_view,
    out_expr: *mut *mut mln_plugin_compiled_expr,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: caller's contract.
        let cx = unsafe { arg_mut::<CExprCompileCx<'_>>(cx, "cx must not be null") }?;
        // SAFETY: caller's contract.
        let out_expr = unsafe { out(out_expr, "out_expr must not be null") }?;
        // SAFETY: caller's contract.
        let json_str = unsafe { buffer::text(json, "json") }?;
        let (prop, deps) = compile_prop::<Color>(json_str, cx.functions)?;
        cx.dependencies |= deps;
        out_expr.write(Box::into_raw(Box::new(CCompiledExpr::Color(prop))).cast());
        Ok(())
    })
}

/// `mln_plugin_expr_compile_cx_compile_vec2()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_expr_compile_cx_compile_vec2(
    cx: *mut mln_plugin_expr_compile_cx,
    json: mln_buffer_view,
    out_expr: *mut *mut mln_plugin_compiled_expr,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: caller's contract.
        let cx = unsafe { arg_mut::<CExprCompileCx<'_>>(cx, "cx must not be null") }?;
        // SAFETY: caller's contract.
        let out_expr = unsafe { out(out_expr, "out_expr must not be null") }?;
        // SAFETY: caller's contract.
        let json_str = unsafe { buffer::text(json, "json") }?;
        let (prop, deps) = compile_prop::<[f32; 2]>(json_str, cx.functions)?;
        cx.dependencies |= deps;
        out_expr.write(Box::into_raw(Box::new(CCompiledExpr::Vec2(prop))).cast());
        Ok(())
    })
}

/// `mln_plugin_compiled_expr_release()`.
///
/// # Safety
///
/// `expr` is null or a live pointer returned by a compile function.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_compiled_expr_release(expr: *mut mln_plugin_compiled_expr) {
    crate::export::catch_and_log(|| {
        if !expr.is_null() {
            // SAFETY: caller's contract.
            drop(unsafe { Box::from_raw(expr.cast::<CCompiledExpr>()) });
        }
    });
}

/// `mln_plugin_evaluate_cx_eval_expr_f32()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_evaluate_cx_eval_expr_f32(
    cx: *const mln_plugin_evaluate_cx,
    expr: *const mln_plugin_compiled_expr,
    fallback: f32,
) -> f32 {
    value_call(fallback, || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CEvaluateCx<'_>>().as_ref() }) else {
            return fallback;
        };
        // SAFETY: caller's contract.
        let Some(expr) = (unsafe { expr.cast::<CCompiledExpr>().as_ref() }) else {
            return fallback;
        };
        let CCompiledExpr::F32(prop) = expr else {
            return fallback;
        };
        eval_prop(prop, cx.parameters, fallback)
    })
}

/// `mln_plugin_evaluate_cx_eval_expr_color()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_evaluate_cx_eval_expr_color(
    cx: *const mln_plugin_evaluate_cx,
    expr: *const mln_plugin_compiled_expr,
    fallback: mln_plugin_color,
) -> mln_plugin_color {
    value_call(fallback, || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CEvaluateCx<'_>>().as_ref() }) else {
            return fallback;
        };
        // SAFETY: caller's contract.
        let Some(expr) = (unsafe { expr.cast::<CCompiledExpr>().as_ref() }) else {
            return fallback;
        };
        let CCompiledExpr::Color(prop) = expr else {
            return fallback;
        };
        let c = eval_prop(prop, cx.parameters, crate::plugin_layer::to_color(fallback));
        crate::plugin_layer::from_color(c)
    })
}

/// `mln_plugin_evaluate_cx_eval_expr_vec2()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_evaluate_cx_eval_expr_vec2(
    cx: *const mln_plugin_evaluate_cx,
    expr: *const mln_plugin_compiled_expr,
    fallback: mln_plugin_vec2,
) -> mln_plugin_vec2 {
    value_call(fallback, || {
        // SAFETY: caller's contract.
        let Some(cx) = (unsafe { cx.cast::<CEvaluateCx<'_>>().as_ref() }) else {
            return fallback;
        };
        // SAFETY: caller's contract.
        let Some(expr) = (unsafe { expr.cast::<CCompiledExpr>().as_ref() }) else {
            return fallback;
        };
        let CCompiledExpr::Vec2(prop) = expr else {
            return fallback;
        };
        let [x, y] = eval_prop(prop, cx.parameters, [fallback.x, fallback.y]);
        mln_plugin_vec2 { x, y }
    })
}

// ---------------------------------------------------------------------------
// Style extension members
// ---------------------------------------------------------------------------

struct CMemberValue {
    ptr: *mut c_void,
    destroy_value: mln_plugin_member_destroy_value_fn,
    user_data: Arc<OwnedUserData>,
}

// SAFETY: C plugin parsed values are immutable once returned from `parse` and
// read from style snapshots across threads per the plugin ABI contract.
unsafe impl Send for CMemberValue {}
// SAFETY: as for `Send`.
unsafe impl Sync for CMemberValue {}

impl Drop for CMemberValue {
    fn drop(&mut self) {
        if process_exit::exiting() {
            return;
        }
        if let Some(destroy) = self.destroy_value {
            crate::export::catch_and_log(|| {
                // SAFETY: caller's contract: called once with the value returned by `parse`.
                unsafe { destroy(self.user_data.get(), self.ptr) };
            });
        }
    }
}

struct CStyleMember {
    name: Box<str>,
    place: Place,
    parse: unsafe extern "C" fn(
        *mut c_void,
        mln_buffer_view,
        *mut mln_plugin_expr_compile_cx,
        *mut *mut c_void,
        *mut mln_diagnostic,
    ) -> mln_status,
    destroy_value: mln_plugin_member_destroy_value_fn,
    user_data: Arc<OwnedUserData>,
}

impl ErasedMember for CStyleMember {
    fn name(&self) -> &str {
        &self.name
    }

    fn place(&self) -> Place {
        self.place
    }

    fn parse(
        &self,
        value: &Convertible<'_>,
        functions: &Arc<Functions>,
    ) -> Result<Arc<dyn Any + Send + Sync>, ConversionError> {
        self.parse_with_dependencies(value, functions).map(|(parsed, _)| parsed)
    }

    fn parse_with_dependencies(
        &self,
        value: &Convertible<'_>,
        functions: &Arc<Functions>,
    ) -> Result<(Arc<dyn Any + Send + Sync>, Dependency), ConversionError> {
        let style_val = mln_style::member::to_value(value);
        let json = serde_json::to_string(&value_to_json(&style_val))
            .map_err(|err| ConversionError::new(format!("failed to serialize member JSON: {err}")))?;
        let mut cx = CExprCompileCx { functions, dependencies: Dependency::NONE };
        let mut out_ptr: *mut c_void = core::ptr::null_mut();
        let mut diag = mln_diagnostic { size: size_of::<mln_diagnostic>() as u32, message: [0; 4096] };
        let json_view = mln_buffer_view { data: json.as_ptr().cast(), size: json.len() };
        // SAFETY: `json_view`, `cx`, `out_ptr`, and `diag` stay valid across the synchronous call.
        let status = unsafe {
            (self.parse)(
                self.user_data.get(),
                json_view,
                (&raw mut cx).cast::<mln_plugin_expr_compile_cx>(),
                &raw mut out_ptr,
                &raw mut diag,
            )
        };
        if status != MLN_STATUS_OK {
            // SAFETY: `diag.message` is zero-initialized and NUL-terminated.
            let msg = unsafe { CStr::from_ptr(diag.message.as_ptr()) }.to_string_lossy();
            let message =
                if msg.is_empty() { format!("member parse failed (status {status})") } else { msg.into_owned() };
            return Err(ConversionError::new(message));
        }
        let parsed: Arc<dyn Any + Send + Sync> = Arc::new(CMemberValue {
            ptr: out_ptr,
            destroy_value: self.destroy_value,
            user_data: Arc::clone(&self.user_data),
        });
        Ok((parsed, cx.dependencies))
    }
}

/// `mln_registry_builder_register_member()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_registry_builder_register_member(
    builder: mln_registry_builder,
    registration: *const mln_plugin_member_registration,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: caller's contract.
        let reg = unsafe { read_sized(registration) }?;
        // SAFETY: caller's contract.
        let name = unsafe { buffer::text(reg.name, "registration.name") }?;
        if !is_extension_member(name) {
            return Err(Error::invalid_argument(format!(
                "extension member name '{name}' must have the form `<namespace>:<name>`"
            )));
        }
        let place = match reg.place {
            MLN_PLUGIN_MEMBER_PLACE_ROOT => Place::Root,
            MLN_PLUGIN_MEMBER_PLACE_LAYER => Place::Layer,
            other => return Err(Error::invalid_argument(format!("unknown member place {other}"))),
        };
        let Some(parse) = reg.parse else {
            return Err(Error::invalid_argument("registration.parse must not be null"));
        };
        let name_box: Box<str> = Box::from(name);
        registry::with_builder(builder, |inner| {
            if inner.has_member(place, &name_box) {
                let place_str = match place {
                    Place::Root => "root",
                    Place::Layer => "layer",
                };
                return Err(Error::new(
                    ErrorKind::AlreadyExists,
                    format!("{place_str} member {name_box} is already registered"),
                ));
            }
            let user_data = OwnedUserData::new(reg.user_data, reg.release_user_data);
            let member =
                Arc::new(CStyleMember { name: name_box, place, parse, destroy_value: reg.destroy_value, user_data });
            inner.add_erased_member(member).map_err(|err| Error::new(ErrorKind::AlreadyExists, err.to_string()))
        })
    })
}

/// `mln_plugin_evaluated_layer_member()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_evaluated_layer_member(
    layer: *const mln_plugin_evaluated_layer,
    name: mln_buffer_view,
) -> *const c_void {
    value_call(core::ptr::null(), || {
        // SAFETY: caller's contract.
        let Some(layer) = (unsafe { layer.cast::<CEvaluatedLayer<'_>>().as_ref() }) else {
            return core::ptr::null();
        };
        // SAFETY: caller's contract.
        let Ok(name) = (unsafe { buffer::text(name, "name") }) else {
            return core::ptr::null();
        };
        layer
            .inner
            .style
            .base()
            .members()
            .get_by_name::<CMemberValue>(name)
            .map_or(core::ptr::null(), |value| value.ptr.cast_const())
    })
}

// ---------------------------------------------------------------------------
// Shared-target routers
// ---------------------------------------------------------------------------

struct CStyleView<'a> {
    style: &'a Style,
}

struct CRoutes<'a> {
    routes: &'a mut Routes,
}

struct CTargetRouter {
    route: unsafe extern "C" fn(*mut c_void, *const mln_plugin_style_view, *mut mln_plugin_routes),
    user_data: Arc<OwnedUserData>,
}

impl Router for CTargetRouter {
    fn route(&self, style: &Style, routes: &mut Routes) {
        let style_view = CStyleView { style };
        let mut c_routes = CRoutes { routes };
        // SAFETY: `style_view` and `c_routes` live across the synchronous callback.
        unsafe {
            (self.route)(
                self.user_data.get(),
                (&raw const style_view).cast::<mln_plugin_style_view>(),
                (&raw mut c_routes).cast::<mln_plugin_routes>(),
            );
        }
    }
}

/// `mln_registry_builder_register_router()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_registry_builder_register_router(
    builder: mln_registry_builder,
    registration: *const mln_plugin_router_registration,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: caller's contract.
        let reg = unsafe { read_sized(registration) }?;
        let Some(route) = reg.route else {
            return Err(Error::invalid_argument("registration.route must not be null"));
        };
        registry::with_builder(builder, |inner| {
            let user_data = OwnedUserData::new(reg.user_data, reg.release_user_data);
            inner.add_arc_router(Arc::new(CTargetRouter { route, user_data }));
            Ok(())
        })
    })
}

/// `mln_plugin_style_view_root_member()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_style_view_root_member(
    style: *const mln_plugin_style_view,
    name: mln_buffer_view,
) -> *const c_void {
    value_call(core::ptr::null(), || {
        // SAFETY: caller's contract.
        let Some(view) = (unsafe { style.cast::<CStyleView<'_>>().as_ref() }) else {
            return core::ptr::null();
        };
        // SAFETY: caller's contract.
        let Ok(name) = (unsafe { buffer::text(name, "name") }) else {
            return core::ptr::null();
        };
        view.style.members().get_by_name::<CMemberValue>(name).map_or(core::ptr::null(), |value| value.ptr.cast_const())
    })
}

/// `mln_plugin_style_view_layer_count()`.
///
/// # Safety
///
/// `style` is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_style_view_layer_count(style: *const mln_plugin_style_view) -> usize {
    value_call(0, || {
        // SAFETY: caller's contract.
        let Some(view) = (unsafe { style.cast::<CStyleView<'_>>().as_ref() }) else {
            return 0;
        };
        view.style.layers().len()
    })
}

/// `mln_plugin_style_view_layer_id()`.
///
/// # Safety
///
/// `style` is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_style_view_layer_id(
    style: *const mln_plugin_style_view,
    index: usize,
) -> mln_buffer_view {
    let empty = mln_buffer_view { data: core::ptr::null(), size: 0 };
    value_call(empty, || {
        // SAFETY: caller's contract.
        let Some(view) = (unsafe { style.cast::<CStyleView<'_>>().as_ref() }) else {
            return empty;
        };
        let Some(layer) = view.style.layers().nth(index) else {
            return empty;
        };
        let id = layer.id();
        mln_buffer_view { data: id.as_ptr().cast(), size: id.len() }
    })
}

/// `mln_plugin_style_view_layer_member()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_style_view_layer_member(
    style: *const mln_plugin_style_view,
    index: usize,
    name: mln_buffer_view,
) -> *const c_void {
    value_call(core::ptr::null(), || {
        // SAFETY: caller's contract.
        let Some(view) = (unsafe { style.cast::<CStyleView<'_>>().as_ref() }) else {
            return core::ptr::null();
        };
        let Some(layer) = view.style.layers().nth(index) else {
            return core::ptr::null();
        };
        // SAFETY: caller's contract.
        let Ok(name) = (unsafe { buffer::text(name, "name") }) else {
            return core::ptr::null();
        };
        layer.members().get_by_name::<CMemberValue>(name).map_or(core::ptr::null(), |value| value.ptr.cast_const())
    })
}

/// `mln_plugin_routes_declare_target()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_routes_declare_target(
    routes: *mut mln_plugin_routes,
    name: mln_buffer_view,
    channel_type: mln_plugin_texture_channel_type,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let routes = unsafe { arg_mut::<CRoutes<'_>>(routes, "routes must not be null") }?;
        // SAFETY: caller's contract.
        let name = unsafe { buffer::text(name, "name") }?;
        let kind = to_channel_type(channel_type)?;
        routes.routes.target(name, kind);
        Ok(())
    })
}

/// `mln_plugin_routes_declare_target_with_max_scale()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_routes_declare_target_with_max_scale(
    routes: *mut mln_plugin_routes,
    name: mln_buffer_view,
    channel_type: mln_plugin_texture_channel_type,
    max_scale: f32,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let routes = unsafe { arg_mut::<CRoutes<'_>>(routes, "routes must not be null") }?;
        // SAFETY: caller's contract.
        let name = unsafe { buffer::text(name, "name") }?;
        let kind = to_channel_type(channel_type)?;
        if !max_scale.is_finite() {
            return Err(Error::invalid_argument("max_scale must be finite"));
        }
        let max_scale = if max_scale <= 0.0 { None } else { Some(max_scale) };
        routes.routes.target_with_max_scale(name, kind, max_scale);
        Ok(())
    })
}

/// `mln_plugin_routes_route_layer()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_routes_route_layer(
    routes: *mut mln_plugin_routes,
    layer_id: mln_buffer_view,
    target_name: mln_buffer_view,
) -> mln_status {
    status_call(|| {
        // SAFETY: caller's contract.
        let routes = unsafe { arg_mut::<CRoutes<'_>>(routes, "routes must not be null") }?;
        // SAFETY: caller's contract.
        let layer_id = unsafe { buffer::text(layer_id, "layer_id") }?;
        // SAFETY: caller's contract.
        let target_name = unsafe { buffer::text(target_name, "target_name") }?;
        routes.routes.route(layer_id, target_name);
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generated::types::{MLN_PLUGIN_TEXTURE_CHANNEL_UNSIGNED_BYTE, MLN_STATUS_INVALID_ARGUMENT};

    #[test]
    fn declare_target_with_max_scale_accepts_non_positive_and_positive_and_rejects_non_finite() {
        let mut routes = Routes::default();
        let mut c_routes = CRoutes { routes: &mut routes };
        let ptr = (&raw mut c_routes).cast::<mln_plugin_routes>();
        let view = |s: &str| mln_buffer_view { data: s.as_ptr().cast(), size: s.len() };

        // SAFETY: `ptr` and byte views stay valid for each call.
        unsafe {
            assert_eq!(
                mln_plugin_routes_declare_target_with_max_scale(
                    ptr,
                    view("device-zero"),
                    MLN_PLUGIN_TEXTURE_CHANNEL_UNSIGNED_BYTE,
                    0.0,
                ),
                MLN_STATUS_OK,
            );
            assert_eq!(
                mln_plugin_routes_declare_target_with_max_scale(
                    ptr,
                    view("device-neg"),
                    MLN_PLUGIN_TEXTURE_CHANNEL_UNSIGNED_BYTE,
                    -1.0,
                ),
                MLN_STATUS_OK,
            );
            assert_eq!(
                mln_plugin_routes_declare_target_with_max_scale(
                    ptr,
                    view("half"),
                    MLN_PLUGIN_TEXTURE_CHANNEL_UNSIGNED_BYTE,
                    0.5,
                ),
                MLN_STATUS_OK,
            );
            assert_eq!(
                mln_plugin_routes_declare_target_with_max_scale(
                    ptr,
                    view("nan"),
                    MLN_PLUGIN_TEXTURE_CHANNEL_UNSIGNED_BYTE,
                    f32::NAN,
                ),
                MLN_STATUS_INVALID_ARGUMENT,
            );
            assert_eq!(
                mln_plugin_routes_declare_target_with_max_scale(
                    ptr,
                    view("inf"),
                    MLN_PLUGIN_TEXTURE_CHANNEL_UNSIGNED_BYTE,
                    f32::INFINITY,
                ),
                MLN_STATUS_INVALID_ARGUMENT,
            );
        }
    }
}
