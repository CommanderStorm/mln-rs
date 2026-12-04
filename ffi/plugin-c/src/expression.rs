//! C ABI `ExpressionPlugin` registration and map invalidation helpers over
//! `plugin_expression.h`.

use core::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};

use mln_plugin::{
    CanonicalTileId, Color, Error, ExprArg, ExprCamera, ExprCapabilities, ExprEvalCx, ExprParams, ExprType, ExprValue,
    ExpressionPlugin, LatLng, Result,
};

use crate::convert::{buffer_view_to_str, check_diagnostic, new_diagnostic};
use crate::sys;

fn scalar_type_kind(ty: &ExprType) -> Result<sys::mln_plugin_expr_type_kind> {
    match ty {
        ExprType::Value => Ok(sys::MLN_PLUGIN_EXPR_TYPE_VALUE),
        ExprType::Null => Ok(sys::MLN_PLUGIN_EXPR_TYPE_NULL),
        ExprType::Boolean => Ok(sys::MLN_PLUGIN_EXPR_TYPE_BOOLEAN),
        ExprType::Number => Ok(sys::MLN_PLUGIN_EXPR_TYPE_NUMBER),
        ExprType::String => Ok(sys::MLN_PLUGIN_EXPR_TYPE_STRING),
        ExprType::Color => Ok(sys::MLN_PLUGIN_EXPR_TYPE_COLOR),
        ExprType::Object => Ok(sys::MLN_PLUGIN_EXPR_TYPE_OBJECT),
        ExprType::Array { .. } => {
            Err(Error::invalid_argument("nested array expression types are not supported over the C Plugin ABI"))
        }
    }
}

fn expr_type_to_raw(ty: &ExprType) -> Result<sys::mln_plugin_expr_type> {
    match ty {
        ExprType::Array { item, len } => {
            let item_kind = scalar_type_kind(item)?;
            let item_count = match len {
                None => 0,
                Some(0) => {
                    return Err(Error::invalid_argument(
                        "fixed zero-length array expression types are not supported over the C Plugin ABI",
                    ));
                }
                Some(n) => u32::try_from(*n)
                    .map_err(|_| Error::invalid_argument("array expression type length exceeds u32::MAX"))?,
            };
            Ok(sys::mln_plugin_expr_type { kind: sys::MLN_PLUGIN_EXPR_TYPE_ARRAY, item_kind, item_count })
        }
        other => Ok(sys::mln_plugin_expr_type {
            kind: scalar_type_kind(other)?,
            item_kind: sys::MLN_PLUGIN_EXPR_TYPE_VALUE,
            item_count: 0,
        }),
    }
}

fn capabilities_to_raw(caps: ExprCapabilities) -> Result<sys::mln_plugin_expr_capability_flags> {
    let unknown = caps.bits() & !ExprCapabilities::ALL.bits();
    if unknown != 0 {
        return Err(Error::invalid_argument(format!("unknown expression capability bits: {unknown:#x}")));
    }
    let mut raw = 0u32;
    if caps.contains(ExprCapabilities::CAMERA) {
        raw |= sys::MLN_PLUGIN_EXPR_CAPABILITY_CAMERA;
    }
    if caps.contains(ExprCapabilities::HOST) {
        raw |= sys::MLN_PLUGIN_EXPR_CAPABILITY_HOST;
    }
    if caps.contains(ExprCapabilities::TILE) {
        raw |= sys::MLN_PLUGIN_EXPR_CAPABILITY_TILE;
    }
    if caps.contains(ExprCapabilities::FEATURE) {
        raw |= sys::MLN_PLUGIN_EXPR_CAPABILITY_FEATURE;
    }
    Ok(raw)
}

/// Registers an [`ExpressionPlugin`] on `builder`.
pub(crate) fn register_expression_function<P: ExpressionPlugin>(
    builder: sys::mln_registry_builder,
    plugin: P,
) -> Result<()> {
    let name = plugin.name().to_owned();
    let descs = plugin.overloads();

    // Keep parameter type arrays alive across the registration call.
    let mut param_storage: Vec<Vec<sys::mln_plugin_expr_type>> = Vec::with_capacity(descs.len());
    let mut overload_meta = Vec::with_capacity(descs.len());
    for desc in &descs {
        let (params_vec, varargs) = match &desc.params {
            ExprParams::Fixed(types) => {
                let mut v = Vec::with_capacity(types.len());
                for ty in types {
                    v.push(expr_type_to_raw(ty)?);
                }
                (v, false)
            }
            ExprParams::Varargs(item) => (vec![expr_type_to_raw(item)?], true),
        };
        let result = expr_type_to_raw(&desc.result)?;
        let capabilities = capabilities_to_raw(desc.capabilities)?;
        param_storage.push(params_vec);
        overload_meta.push((varargs, result, capabilities));
    }

    let raw_overloads: Vec<sys::mln_plugin_expr_overload_desc> = param_storage
        .iter()
        .zip(overload_meta)
        .map(|(params, (varargs, result, capabilities))| sys::mln_plugin_expr_overload_desc {
            size: size_of::<sys::mln_plugin_expr_overload_desc>() as u32,
            params: if params.is_empty() { core::ptr::null() } else { params.as_ptr() },
            param_count: params.len(),
            varargs,
            result,
            capabilities,
        })
        .collect();

    let plugin_box = Box::new(plugin);
    let user_data = Box::into_raw(plugin_box).cast::<c_void>();
    let raw_desc = sys::mln_plugin_expr_function_desc {
        size: size_of::<sys::mln_plugin_expr_function_desc>() as u32,
        name: sys::mln_buffer_view::from_str(&name),
        overloads: if raw_overloads.is_empty() { core::ptr::null() } else { raw_overloads.as_ptr() },
        overload_count: raw_overloads.len(),
        evaluate: Some(trampoline_evaluate::<P>),
        user_data,
        release_user_data: Some(trampoline_release::<P>),
    };

    let mut diag = new_diagnostic();
    // SAFETY: `builder` is valid, `raw_desc`, `raw_overloads`, `param_storage`,
    // and `name` stay alive through the call. On failure, the host does not
    // invoke `release_user_data`, so we reclaim `user_data`.
    let status =
        unsafe { sys::mln_registry_builder_register_expression_function(builder, &raw const raw_desc, &raw mut diag) };
    if status != sys::MLN_STATUS_OK {
        // SAFETY: Registration failed so the host never took ownership of `user_data`.
        drop(unsafe { Box::from_raw(user_data.cast::<P>()) });
        return check_diagnostic(status, &diag);
    }
    Ok(())
}

unsafe fn arg_from_raw(raw: &sys::mln_plugin_expr_value) -> ExprArg<'_> {
    match raw.kind {
        // SAFETY: `raw.kind` selects the active union field per `plugin_expression.h`.
        sys::MLN_PLUGIN_EXPR_VALUE_BOOLEAN => ExprArg::Bool(unsafe { raw.data.boolean_value }),
        sys::MLN_PLUGIN_EXPR_VALUE_NUMBER => ExprArg::Number(unsafe { raw.data.number_value }),
        sys::MLN_PLUGIN_EXPR_VALUE_STRING => ExprArg::String(buffer_view_to_str(unsafe { raw.data.string_value })),
        sys::MLN_PLUGIN_EXPR_VALUE_COLOR => {
            let c = unsafe { raw.data.color_value };
            ExprArg::Color(Color::rgba(c.r, c.g, c.b, c.a))
        }
        sys::MLN_PLUGIN_EXPR_VALUE_ARRAY_JSON => ExprArg::ArrayJson(buffer_view_to_str(unsafe { raw.data.array_json })),
        sys::MLN_PLUGIN_EXPR_VALUE_OBJECT_JSON => {
            ExprArg::ObjectJson(buffer_view_to_str(unsafe { raw.data.object_json }))
        }
        _ => ExprArg::Null,
    }
}

unsafe extern "C" fn trampoline_evaluate<P: ExpressionPlugin>(
    user_data: *mut c_void,
    overload_index: usize,
    args: *const sys::mln_plugin_expr_value,
    arg_count: usize,
    cx: *const sys::mln_plugin_expr_eval_cx,
    out_result: *mut sys::mln_plugin_expr_result,
) {
    if user_data.is_null() || out_result.is_null() {
        return;
    }
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `user_data` points to `P` alive until `trampoline_release`.
        let plugin = unsafe { &*user_data.cast::<P>() };
        let raw_args = if arg_count == 0 || args.is_null() {
            &[]
        } else {
            // SAFETY: Host supplies `arg_count` valid elements for this call.
            unsafe { core::slice::from_raw_parts(args, arg_count) }
        };
        let mut plugin_args = Vec::with_capacity(raw_args.len());
        for raw in raw_args {
            // SAFETY: `raw` is a valid tagged union borrowed for this call.
            plugin_args.push(unsafe { arg_from_raw(raw) });
        }
        let camera = if cx.is_null() {
            None
        } else {
            // SAFETY: `cx` is valid for this call.
            let raw_cx = unsafe { &*cx };
            if raw_cx.camera.is_null() {
                None
            } else {
                // SAFETY: `raw_cx.camera` is valid for this call.
                let cam = unsafe { &*raw_cx.camera };
                Some(ExprCamera {
                    zoom: cam.zoom,
                    bearing: cam.bearing,
                    pitch: cam.pitch,
                    roll: cam.roll,
                    field_of_view: cam.field_of_view,
                    center: LatLng::new(cam.center.latitude, cam.center.longitude),
                    center_altitude: cam.center_altitude,
                    viewport_width: cam.viewport_width,
                    viewport_height: cam.viewport_height,
                    meters_per_pixel: cam.meters_per_pixel,
                    is_globe: cam.is_globe,
                })
            }
        };
        let tile = if cx.is_null() {
            None
        } else {
            // SAFETY: `cx` is valid for this call.
            let raw_cx = unsafe { &*cx };
            if raw_cx.canonical_tile_id.is_null() {
                None
            } else {
                // SAFETY: `raw_cx.canonical_tile_id` is valid for this call.
                let id = unsafe { *raw_cx.canonical_tile_id };
                Some(CanonicalTileId::new(id.z, id.x, id.y))
            }
        };
        let eval_cx = ExprEvalCx { camera: camera.as_ref(), tile };
        match plugin.evaluate(overload_index, &plugin_args, &eval_cx) {
            Ok(ExprValue::Null) => {
                // SAFETY: `out_result` is valid for this call.
                let _ = unsafe { sys::mln_plugin_expr_result_set_null(out_result) };
            }
            Ok(ExprValue::Bool(b)) => {
                let _ = unsafe { sys::mln_plugin_expr_result_set_bool(out_result, b) };
            }
            Ok(ExprValue::Number(n)) => {
                let _ = unsafe { sys::mln_plugin_expr_result_set_number(out_result, n) };
            }
            Ok(ExprValue::String(s)) => {
                let _ =
                    unsafe { sys::mln_plugin_expr_result_set_string(out_result, sys::mln_buffer_view::from_str(&s)) };
            }
            Ok(ExprValue::Color(c)) => {
                let raw_color = sys::mln_plugin_expr_color { r: c.r, g: c.g, b: c.b, a: c.a };
                let status = unsafe { sys::mln_plugin_expr_result_set_color(out_result, raw_color) };
                if status != sys::MLN_STATUS_OK {
                    let msg = "expression plugin returned invalid color";
                    let _ = unsafe {
                        sys::mln_plugin_expr_result_set_error(out_result, sys::mln_buffer_view::from_str(msg))
                    };
                }
            }
            Ok(ExprValue::Json(json)) => {
                let status =
                    unsafe { sys::mln_plugin_expr_result_set_json(out_result, sys::mln_buffer_view::from_str(&json)) };
                if status != sys::MLN_STATUS_OK {
                    let msg = "expression plugin returned invalid JSON";
                    let _ = unsafe {
                        sys::mln_plugin_expr_result_set_error(out_result, sys::mln_buffer_view::from_str(msg))
                    };
                }
            }
            Err(message) => {
                let _ = unsafe {
                    sys::mln_plugin_expr_result_set_error(out_result, sys::mln_buffer_view::from_str(&message))
                };
            }
        }
    }));
    if outcome.is_err() {
        let msg = "expression plugin panicked";
        // SAFETY: `out_result` is valid for this call.
        let _ = unsafe { sys::mln_plugin_expr_result_set_error(out_result, sys::mln_buffer_view::from_str(msg)) };
    }
}

unsafe extern "C" fn trampoline_release<P: ExpressionPlugin>(user_data: *mut c_void) {
    if !user_data.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: Host invokes `release_user_data` once after every owner drops.
            drop(unsafe { Box::from_raw(user_data.cast::<P>()) });
        }));
    }
}

/// Invalidates host-dependent expression functions on `map`.
///
/// Pass an empty slice to invalidate all host-dependent expression functions.
pub fn invalidate_expression_functions(map: sys::mln_map, function_names: &[&str]) -> Result<()> {
    // SAFETY: Caller passes a valid `mln_map` handle; completion is null.
    unsafe { invalidate_expression_functions_with_completion(map, function_names, None) }
}

/// Invalidates host-dependent expression functions on `map`, optionally
/// reporting completion through `completion`.
///
/// # Safety
///
/// If `completion` is `Some`, its callback pointers and `user_data` must
/// satisfy `mln_map_invalidate_expression_functions`'s lifetime contract.
pub unsafe fn invalidate_expression_functions_with_completion(
    map: sys::mln_map,
    function_names: &[&str],
    completion: Option<&sys::mln_completion>,
) -> Result<()> {
    let views: Vec<sys::mln_buffer_view> = function_names.iter().map(|s| sys::mln_buffer_view::from_str(s)).collect();
    let ptr = if views.is_empty() { core::ptr::null() } else { views.as_ptr() };
    let comp_ptr = completion.map_or(core::ptr::null(), core::ptr::from_ref);
    let mut diag = new_diagnostic();
    // SAFETY: Caller upholds handle and completion validity; `views` stays alive through the call.
    let status =
        unsafe { sys::mln_map_invalidate_expression_functions(map, ptr, views.len(), comp_ptr, &raw mut diag) };
    check_diagnostic(status, &diag)
}
