//! `plugin_expression.h`: native C ABI for registering custom MapLibre style
//! expression functions and map-level invalidation of host-dependent functions.

use core::ffi::c_void;
use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use mln_style::color::Color;
use mln_style::error::ErrorKind;
use mln_style::expression::functions::{DynamicEvaluator, DynamicOverload, Params, RegisterError};
use mln_style::expression::{
    CameraContext, Dependency, EvaluationContext, EvaluationError, EvaluationResult, Expr, Type, Value, value,
};

use crate::abi::{Fields, read_sized};
use crate::callback::UserData;
use crate::error::Error;
use crate::generated::abi::KNOWN_PLUGIN_EXPR_CAPABILITY_FLAGS;
use crate::generated::types::{
    MLN_PLUGIN_EXPR_CAPABILITY_CAMERA, MLN_PLUGIN_EXPR_CAPABILITY_FEATURE, MLN_PLUGIN_EXPR_CAPABILITY_HOST,
    MLN_PLUGIN_EXPR_CAPABILITY_TILE, MLN_PLUGIN_EXPR_TYPE_ARRAY, MLN_PLUGIN_EXPR_TYPE_BOOLEAN,
    MLN_PLUGIN_EXPR_TYPE_COLOR, MLN_PLUGIN_EXPR_TYPE_NULL, MLN_PLUGIN_EXPR_TYPE_NUMBER, MLN_PLUGIN_EXPR_TYPE_OBJECT,
    MLN_PLUGIN_EXPR_TYPE_STRING, MLN_PLUGIN_EXPR_TYPE_VALUE, MLN_PLUGIN_EXPR_VALUE_ARRAY_JSON,
    MLN_PLUGIN_EXPR_VALUE_BOOLEAN, MLN_PLUGIN_EXPR_VALUE_COLOR, MLN_PLUGIN_EXPR_VALUE_NULL,
    MLN_PLUGIN_EXPR_VALUE_NUMBER, MLN_PLUGIN_EXPR_VALUE_OBJECT_JSON, MLN_PLUGIN_EXPR_VALUE_STRING,
    MLN_STATUS_INVALID_ARGUMENT, MLN_STATUS_OK, mln_buffer_view, mln_canonical_tile_id, mln_completion, mln_diagnostic,
    mln_lat_lng, mln_map, mln_plugin_expr_camera, mln_plugin_expr_color, mln_plugin_expr_eval_cx,
    mln_plugin_expr_eval_fn, mln_plugin_expr_function_desc, mln_plugin_expr_result, mln_plugin_expr_type,
    mln_plugin_expr_type_kind, mln_plugin_expr_value, mln_plugin_expr_value_data, mln_registry_builder, mln_status,
    mln_user_data_release,
};
use crate::{buffer, map, process_exit, registry};

const MAX_OVERLOADS: usize = 256;

/// Stack-allocated output slot exposed to `mln_plugin_expr_eval_fn` as
/// `*mut mln_plugin_expr_result`.
struct ResultSlot {
    result_type: Type,
    value: Option<EvaluationResult>,
}

/// Runs a result-writer setter behind a panic boundary, converting null/errors
/// to `mln_status`.
fn with_result_slot(
    result: *mut mln_plugin_expr_result,
    f: impl FnOnce(&mut ResultSlot) -> Result<(), Error>,
) -> mln_status {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if result.is_null() {
            return Err(Error::invalid_argument("result must not be null"));
        }
        // SAFETY: `result` points to the stack-allocated `ResultSlot` for the
        // duration of the synchronous `evaluate` callback.
        let slot = unsafe { &mut *result.cast::<ResultSlot>() };
        f(slot)
    }));
    match outcome {
        Ok(Ok(())) => MLN_STATUS_OK,
        Ok(Err(error)) => error.status(),
        Err(_) => MLN_STATUS_INVALID_ARGUMENT,
    }
}

fn json_to_value(json: &serde_json::Value) -> Result<Value, Error> {
    match json {
        serde_json::Value::Null => Ok(Value::Null),
        serde_json::Value::Bool(b) => Ok(Value::Bool(*b)),
        serde_json::Value::Number(n) => n
            .as_f64()
            .map(Value::Number)
            .ok_or_else(|| Error::invalid_argument("JSON number is not representable as f64")),
        serde_json::Value::String(s) => Ok(Value::String(s.clone())),
        serde_json::Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(json_to_value(item)?);
            }
            Ok(Value::Array(out))
        }
        serde_json::Value::Object(map) => {
            let mut out = mln_style::collections::VecMap::new();
            for (k, v) in map {
                out.insert(k.clone(), json_to_value(v)?);
            }
            Ok(Value::Object(out))
        }
    }
}

fn json_to_color(json: &serde_json::Value) -> Result<Color, Error> {
    match json {
        serde_json::Value::String(s) => {
            Color::parse(s).ok_or_else(|| Error::invalid_argument(format!("invalid color string in json: '{s}'")))
        }
        serde_json::Value::Array(items) => match items.as_slice() {
            [serde_json::Value::String(op), r, g, b, a] if op == "rgba" => {
                let (Some(r), Some(g), Some(b), Some(a)) = (r.as_f64(), g.as_f64(), b.as_f64(), a.as_f64()) else {
                    return Err(Error::invalid_argument("invalid rgba components in json color"));
                };
                if !r.is_finite() || !g.is_finite() || !b.is_finite() || !a.is_finite() {
                    return Err(Error::invalid_argument("non-finite rgba component in json color"));
                }
                Ok(Color::rgba((r / 255.0) as f32, (g / 255.0) as f32, (b / 255.0) as f32, a.clamp(0.0, 1.0) as f32))
            }
            [serde_json::Value::String(op), serde_json::Value::String(css)] if op == "to-color" => Color::parse(css)
                .ok_or_else(|| Error::invalid_argument(format!("invalid to-color string in json: '{css}'"))),
            _ => Err(Error::invalid_argument("expected CSS color string or serialized color array in json")),
        },
        _ => Err(Error::invalid_argument("expected color value in json")),
    }
}

fn json_to_value_for_type(json: &serde_json::Value, expected: &Type) -> Result<Value, Error> {
    match expected {
        Type::Color => Ok(Value::Color(json_to_color(json)?)),
        Type::Array(arr) => {
            let serde_json::Value::Array(items) = json else {
                return json_to_value(json);
            };
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(json_to_value_for_type(item, &arr.item_type)?);
            }
            Ok(Value::Array(out))
        }
        _ => json_to_value(json),
    }
}

/// `mln_plugin_expr_result_set_null()`.
///
/// # Safety
///
/// `result` is null or the pointer passed to `mln_plugin_expr_eval_fn`.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_expr_result_set_null(result: *mut mln_plugin_expr_result) -> mln_status {
    with_result_slot(result, |slot| {
        slot.value = Some(Ok(Value::Null));
        Ok(())
    })
}

/// `mln_plugin_expr_result_set_bool()`.
///
/// # Safety
///
/// `result` is null or the pointer passed to `mln_plugin_expr_eval_fn`.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_expr_result_set_bool(
    result: *mut mln_plugin_expr_result,
    value: bool,
) -> mln_status {
    with_result_slot(result, |slot| {
        slot.value = Some(Ok(Value::Bool(value)));
        Ok(())
    })
}

/// `mln_plugin_expr_result_set_number()`.
///
/// # Safety
///
/// `result` is null or the pointer passed to `mln_plugin_expr_eval_fn`.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_expr_result_set_number(
    result: *mut mln_plugin_expr_result,
    value: f64,
) -> mln_status {
    with_result_slot(result, |slot| {
        slot.value = Some(Ok(Value::Number(value)));
        Ok(())
    })
}

/// `mln_plugin_expr_result_set_string()`.
///
/// # Safety
///
/// `result` and `value` are valid for the header's use of them.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_expr_result_set_string(
    result: *mut mln_plugin_expr_result,
    value: mln_buffer_view,
) -> mln_status {
    with_result_slot(result, |slot| {
        // SAFETY: caller's contract.
        let text = unsafe { buffer::text(value, "value") }?;
        slot.value = Some(Ok(Value::String(text.to_owned())));
        Ok(())
    })
}

/// `mln_plugin_expr_result_set_color()`.
///
/// # Safety
///
/// `result` is null or the pointer passed to `mln_plugin_expr_eval_fn`.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_expr_result_set_color(
    result: *mut mln_plugin_expr_result,
    value: mln_plugin_expr_color,
) -> mln_status {
    with_result_slot(result, |slot| {
        if !value.r.is_finite() || !value.g.is_finite() || !value.b.is_finite() || !value.a.is_finite() {
            return Err(Error::invalid_argument("color components must be finite"));
        }
        slot.value = Some(Ok(Value::Color(Color::rgba(value.r, value.g, value.b, value.a.clamp(0.0, 1.0)))));
        Ok(())
    })
}

/// `mln_plugin_expr_result_set_json()`.
///
/// # Safety
///
/// `result` and `json` are valid for the header's use of them.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_expr_result_set_json(
    result: *mut mln_plugin_expr_result,
    json: mln_buffer_view,
) -> mln_status {
    with_result_slot(result, |slot| {
        // SAFETY: caller's contract.
        let text = unsafe { buffer::text(json, "json") }?;
        let parsed: serde_json::Value =
            serde_json::from_str(text).map_err(|err| Error::invalid_argument(format!("json is invalid: {err}")))?;
        slot.value = Some(Ok(json_to_value_for_type(&parsed, &slot.result_type)?));
        Ok(())
    })
}

/// `mln_plugin_expr_result_set_error()`.
///
/// # Safety
///
/// `result` and `message` are valid for the header's use of them.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_plugin_expr_result_set_error(
    result: *mut mln_plugin_expr_result,
    message: mln_buffer_view,
) -> mln_status {
    with_result_slot(result, |slot| {
        // SAFETY: caller's contract.
        let text = unsafe { buffer::text(message, "message") }?;
        slot.value = Some(Err(EvaluationError::new(text.to_owned())));
        Ok(())
    })
}

/// Owns the C callback and `user_data` for a registered expression function.
/// Invokes `release_user_data` at most once when dropped after acceptance.
struct FunctionRegistration {
    evaluate: unsafe extern "C" fn(
        *mut c_void,
        usize,
        *const mln_plugin_expr_value,
        usize,
        *const mln_plugin_expr_eval_cx,
        *mut mln_plugin_expr_result,
    ),
    user_data: UserData,
    release: mln_user_data_release,
    accepted: AtomicBool,
}

impl FunctionRegistration {
    fn new(
        evaluate: mln_plugin_expr_eval_fn,
        user_data: *mut c_void,
        release: mln_user_data_release,
    ) -> Result<Self, Error> {
        let Some(evaluate) = evaluate else {
            return Err(Error::invalid_argument("expression function requires an evaluate callback"));
        };
        Ok(Self { evaluate, user_data: UserData::new(user_data), release, accepted: AtomicBool::new(false) })
    }

    fn accept(&self) {
        self.accepted.store(true, Ordering::Release);
    }
}

impl Drop for FunctionRegistration {
    fn drop(&mut self) {
        if *self.accepted.get_mut()
            && !process_exit::exiting()
            && let Some(release) = self.release
        {
            // SAFETY: host's destructor called once after every owner drops.
            unsafe { release(self.user_data.get()) };
        }
    }
}

struct CEvaluator {
    registration: Arc<FunctionRegistration>,
    overload_index: usize,
    result_type: Type,
    dependencies: Dependency,
}

impl std::fmt::Debug for CEvaluator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CEvaluator").field("overload_index", &self.overload_index).finish_non_exhaustive()
    }
}

enum EvaluatedArg<'a> {
    Null,
    Bool(bool),
    Number(f64),
    String(Cow<'a, str>),
    Color(mln_plugin_expr_color),
    ArrayJson(String),
    ObjectJson(String),
}

impl EvaluatedArg<'_> {
    fn to_raw(&self) -> mln_plugin_expr_value {
        match self {
            Self::Null => mln_plugin_expr_value {
                kind: MLN_PLUGIN_EXPR_VALUE_NULL,
                data: mln_plugin_expr_value_data { boolean_value: false },
            },
            Self::Bool(b) => mln_plugin_expr_value {
                kind: MLN_PLUGIN_EXPR_VALUE_BOOLEAN,
                data: mln_plugin_expr_value_data { boolean_value: *b },
            },
            Self::Number(n) => mln_plugin_expr_value {
                kind: MLN_PLUGIN_EXPR_VALUE_NUMBER,
                data: mln_plugin_expr_value_data { number_value: *n },
            },
            Self::String(s) => mln_plugin_expr_value {
                kind: MLN_PLUGIN_EXPR_VALUE_STRING,
                data: mln_plugin_expr_value_data {
                    string_value: mln_buffer_view { data: s.as_ptr().cast(), size: s.len() },
                },
            },
            Self::Color(c) => mln_plugin_expr_value {
                kind: MLN_PLUGIN_EXPR_VALUE_COLOR,
                data: mln_plugin_expr_value_data { color_value: *c },
            },
            Self::ArrayJson(json) => mln_plugin_expr_value {
                kind: MLN_PLUGIN_EXPR_VALUE_ARRAY_JSON,
                data: mln_plugin_expr_value_data {
                    array_json: mln_buffer_view { data: json.as_ptr().cast(), size: json.len() },
                },
            },
            Self::ObjectJson(json) => mln_plugin_expr_value {
                kind: MLN_PLUGIN_EXPR_VALUE_OBJECT_JSON,
                data: mln_plugin_expr_value_data {
                    object_json: mln_buffer_view { data: json.as_ptr().cast(), size: json.len() },
                },
            },
        }
    }
}

fn from_color(c: Color) -> mln_plugin_expr_color {
    let [r, g, b, a] = c.straight_rgba();
    mln_plugin_expr_color { r, g, b, a }
}

fn eval_arg<'a>(expr: &'a Expr, cx: &EvaluationContext<'_>) -> Result<EvaluatedArg<'a>, EvaluationError> {
    match expr.ty() {
        Type::Number => Ok(EvaluatedArg::Number(expr.eval_num(cx)?)),
        Type::Boolean => Ok(EvaluatedArg::Bool(expr.eval_bool(cx)?)),
        Type::String => Ok(EvaluatedArg::String(expr.eval_str(cx)?)),
        Type::Color => Ok(EvaluatedArg::Color(from_color(expr.eval_color(cx)?))),
        _ => Ok(value_to_arg(expr.evaluate(cx)?)),
    }
}

fn serialize_arg_json(val: &Value) -> String {
    serde_json::to_string(&mln_style::conversion::value_to_json(&value::to_feature_value(val))).unwrap_or_default()
}

fn value_to_arg(val: Value) -> EvaluatedArg<'static> {
    match val {
        Value::Null | Value::Collator(_) => EvaluatedArg::Null,
        Value::Bool(b) => EvaluatedArg::Bool(b),
        Value::Number(n) => EvaluatedArg::Number(n),
        Value::String(s) => EvaluatedArg::String(Cow::Owned(s)),
        Value::Color(c) => EvaluatedArg::Color(from_color(c)),
        Value::Array(_) | Value::NumberArray(_) | Value::ColorArray(_) => {
            EvaluatedArg::ArrayJson(serialize_arg_json(&val))
        }
        Value::Object(_) => EvaluatedArg::ObjectJson(serialize_arg_json(&val)),
        other => {
            let json = serialize_arg_json(&other);
            if json.starts_with('[') {
                EvaluatedArg::ArrayJson(json)
            } else if json.starts_with('{') {
                EvaluatedArg::ObjectJson(json)
            } else {
                EvaluatedArg::Null
            }
        }
    }
}

fn from_camera(camera: CameraContext) -> mln_plugin_expr_camera {
    mln_plugin_expr_camera {
        size: size_of::<mln_plugin_expr_camera>() as u32,
        zoom: camera.zoom,
        bearing: camera.bearing,
        pitch: camera.pitch,
        roll: camera.roll,
        field_of_view: camera.field_of_view,
        center: mln_lat_lng { latitude: camera.center.latitude(), longitude: camera.center.longitude() },
        center_altitude: camera.center_altitude,
        viewport_width: camera.viewport_width,
        viewport_height: camera.viewport_height,
        meters_per_pixel: camera.meters_per_pixel,
        is_globe: camera.is_globe,
    }
}

impl DynamicEvaluator for CEvaluator {
    fn evaluate(&self, args: &[Expr], cx: &EvaluationContext<'_>) -> EvaluationResult {
        if process_exit::exiting() {
            return Err(EvaluationError::new("process is exiting"));
        }
        let mut evaluated = Vec::with_capacity(args.len());
        for expr in args {
            evaluated.push(eval_arg(expr, cx)?);
        }
        let mut stack_args = [mln_plugin_expr_value {
            kind: MLN_PLUGIN_EXPR_VALUE_NULL,
            data: mln_plugin_expr_value_data { boolean_value: false },
        }; 8];
        let heap_args;
        let raw_slice: &[mln_plugin_expr_value] = if evaluated.len() <= stack_args.len() {
            for (slot, arg) in stack_args.iter_mut().zip(&evaluated) {
                *slot = arg.to_raw();
            }
            &stack_args[..evaluated.len()]
        } else {
            heap_args = evaluated.iter().map(EvaluatedArg::to_raw).collect::<Vec<_>>();
            &heap_args
        };

        let raw_camera =
            self.dependencies.intersects(Dependency::CAMERA).then_some(cx.camera).flatten().map(from_camera);
        let raw_tile = self
            .dependencies
            .intersects(Dependency::TILE)
            .then_some(cx.canonical)
            .flatten()
            .map(|id| mln_canonical_tile_id { z: u32::from(id.z), x: id.x, y: id.y });
        let raw_cx = mln_plugin_expr_eval_cx {
            size: size_of::<mln_plugin_expr_eval_cx>() as u32,
            camera: raw_camera.as_ref().map_or(core::ptr::null(), core::ptr::from_ref),
            canonical_tile_id: raw_tile.as_ref().map_or(core::ptr::null(), core::ptr::from_ref),
        };
        let mut slot = ResultSlot { result_type: self.result_type.clone(), value: None };
        let args_ptr = if raw_slice.is_empty() { core::ptr::null() } else { raw_slice.as_ptr() };
        // SAFETY: `raw_slice`, `raw_cx`, and `slot` outlive this synchronous
        // callback, and `registration` keeps `user_data` alive.
        unsafe {
            (self.registration.evaluate)(
                self.registration.user_data.get(),
                self.overload_index,
                args_ptr,
                raw_slice.len(),
                &raw const raw_cx,
                (&raw mut slot).cast::<mln_plugin_expr_result>(),
            );
        }
        slot.value.unwrap_or(Ok(Value::Null))
    }
}

fn scalar_type_kind(kind: mln_plugin_expr_type_kind) -> Option<Type> {
    Some(match kind {
        MLN_PLUGIN_EXPR_TYPE_VALUE => Type::Value,
        MLN_PLUGIN_EXPR_TYPE_NULL => Type::Null,
        MLN_PLUGIN_EXPR_TYPE_BOOLEAN => Type::Boolean,
        MLN_PLUGIN_EXPR_TYPE_NUMBER => Type::Number,
        MLN_PLUGIN_EXPR_TYPE_STRING => Type::String,
        MLN_PLUGIN_EXPR_TYPE_COLOR => Type::Color,
        MLN_PLUGIN_EXPR_TYPE_OBJECT => Type::Object,
        _ => return None,
    })
}

fn convert_type(ty: mln_plugin_expr_type, field: &str) -> Result<Type, Error> {
    if ty.kind != MLN_PLUGIN_EXPR_TYPE_ARRAY {
        return scalar_type_kind(ty.kind).ok_or_else(|| Error::invalid_argument(format!("{field}.kind is unknown")));
    }
    if ty.item_kind == MLN_PLUGIN_EXPR_TYPE_ARRAY {
        return Err(Error::invalid_argument(format!("{field}.item_kind must not be an array")));
    }
    let item = scalar_type_kind(ty.item_kind)
        .ok_or_else(|| Error::invalid_argument(format!("{field}.item_kind is unknown")))?;
    Ok(match ty.item_count {
        0 => Type::array(item),
        count => Type::array_n(item, count as usize),
    })
}

fn convert_capabilities(raw: u32) -> Result<Dependency, Error> {
    let fields = Fields::new(raw, KNOWN_PLUGIN_EXPR_CAPABILITY_FLAGS, "mln_plugin_expr_overload_desc.capabilities")?;
    let mut deps = Dependency::NONE;
    if fields.has(MLN_PLUGIN_EXPR_CAPABILITY_CAMERA) {
        deps |= Dependency::CAMERA;
    }
    if fields.has(MLN_PLUGIN_EXPR_CAPABILITY_HOST) {
        deps |= Dependency::HOST;
    }
    if fields.has(MLN_PLUGIN_EXPR_CAPABILITY_TILE) {
        deps |= Dependency::TILE;
    }
    if fields.has(MLN_PLUGIN_EXPR_CAPABILITY_FEATURE) {
        deps |= Dependency::FEATURE;
    }
    Ok(deps)
}

fn map_register_error(err: RegisterError) -> Error {
    match err {
        RegisterError::Duplicate(name) => {
            Error::new(ErrorKind::AlreadyExists, format!("expression function '{name}' is already registered"))
        }
        other => Error::invalid_argument(other.to_string()),
    }
}

/// `mln_registry_builder_register_expression_function()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_registry_builder_register_expression_function(
    builder: mln_registry_builder,
    desc: *const mln_plugin_expr_function_desc,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, non_null(desc), {
        // SAFETY: non-null, and caller's contract.
        let desc = unsafe { read_sized(desc) }?;
        // SAFETY: caller's contract.
        let name = unsafe { buffer::text(desc.name, "desc.name") }?;
        if name.is_empty() {
            return Err(Error::invalid_argument("expression function name must not be empty"));
        }
        if desc.overload_count == 0 || desc.overload_count > MAX_OVERLOADS {
            return Err(Error::invalid_argument(format!(
                "expression function '{name}' must declare between 1 and {MAX_OVERLOADS} overloads"
            )));
        }
        if desc.overloads.is_null() {
            return Err(Error::invalid_argument("desc.overloads must not be null when overload_count is nonzero"));
        }
        let registration = Arc::new(FunctionRegistration::new(desc.evaluate, desc.user_data, desc.release_user_data)?);

        // SAFETY: non-null with `overload_count > 0`, and caller's contract.
        let raw_overloads = unsafe { core::slice::from_raw_parts(desc.overloads, desc.overload_count) };
        let mut overloads = Vec::with_capacity(raw_overloads.len());
        for (index, raw) in raw_overloads.iter().enumerate() {
            // SAFETY: element is readable.
            let overload = unsafe { read_sized(core::ptr::from_ref(raw)) }?;
            let result = convert_type(overload.result, "overload.result")?;
            let dependencies = convert_capabilities(overload.capabilities)?;
            let params = if overload.varargs {
                if overload.param_count != 1 || overload.params.is_null() {
                    return Err(Error::invalid_argument(
                        "varargs overload must supply exactly one parameter element type",
                    ));
                }
                // SAFETY: `param_count == 1` and non-null.
                let elem = unsafe { *overload.params };
                Params::Varargs(convert_type(elem, "overload.params[0]")?)
            } else if overload.param_count == 0 {
                Params::Fixed(Vec::new())
            } else {
                if overload.params.is_null() {
                    return Err(Error::invalid_argument(
                        "overload.params must not be null when param_count is nonzero",
                    ));
                }
                // SAFETY: non-null with `param_count > 0`, and caller's contract.
                let raw_params = unsafe { core::slice::from_raw_parts(overload.params, overload.param_count) };
                let mut fixed = Vec::with_capacity(raw_params.len());
                for param in raw_params {
                    fixed.push(convert_type(*param, "overload.params")?);
                }
                Params::Fixed(fixed)
            };
            overloads.push(DynamicOverload {
                result: result.clone(),
                params,
                dependencies,
                eval: Arc::new(CEvaluator {
                    registration: Arc::clone(&registration),
                    overload_index: index,
                    result_type: result,
                    dependencies,
                }),
            });
        }

        registry::with_builder_and_keep_alive(builder, |builder, keep_alive| {
            builder.functions_mut().add_dynamic(name, overloads).map_err(map_register_error)?;
            registration.accept();
            keep_alive.push(registration);
            Ok(())
        })
    })
}

/// `mln_map_invalidate_expression_functions()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_map_invalidate_expression_functions(
    map_handle: mln_map,
    function_names: *const mln_buffer_view,
    function_count: usize,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        let names = if function_count == 0 {
            Vec::new()
        } else if function_names.is_null() {
            return Err(Error::invalid_argument("function_names must not be null when function_count is nonzero"));
        } else {
            // SAFETY: non-null with `function_count > 0`, and caller's contract.
            let views = unsafe { core::slice::from_raw_parts(function_names, function_count) };
            let mut names = Vec::with_capacity(views.len());
            for view in views {
                // SAFETY: caller's contract.
                let name = unsafe { buffer::text(*view, "function_names") }?;
                if name.is_empty() {
                    return Err(Error::invalid_argument("function_names must not contain an empty name"));
                }
                names.push(name.to_owned());
            }
            names
        };
        // SAFETY: caller's contract.
        unsafe { map::command(map_handle, completion, move |m| m.invalidate_expression_functions(names)) }
    })
}

#[cfg(test)]
mod tests {
    use core::ffi::c_char;
    use std::sync::atomic::AtomicUsize;

    use super::*;
    use crate::generated::types::{
        MLN_STATUS_ALREADY_EXISTS, MLN_STATUS_INVALID_STATE, MLN_STYLE_EXPRESSION_INPUT_CAMERA,
        MLN_STYLE_EXPRESSION_INPUT_CANONICAL_TILE_ID, MLN_STYLE_EXPRESSION_OPTION_REGISTRY, mln_completion_result,
        mln_plugin_expr_overload_desc, mln_style_expression_camera, mln_style_expression_inputs,
        mln_style_expression_options,
    };
    use crate::handles;
    use crate::map::tests::{create_map, options as map_options, release_map};
    use crate::registry::{
        mln_registry_builder_build, mln_registry_builder_create, mln_registry_builder_register_builtins,
        mln_registry_builder_release, mln_registry_release,
    };
    use crate::runtime::{mln_runtime_create, mln_runtime_release};
    use crate::style_expression::{
        mln_style_expression_create, mln_style_expression_evaluate, mln_style_expression_release,
    };

    fn view(text: &str) -> mln_buffer_view {
        mln_buffer_view { data: text.as_ptr().cast(), size: text.len() }
    }

    fn type_scalar(kind: mln_plugin_expr_type_kind) -> mln_plugin_expr_type {
        mln_plugin_expr_type { kind, item_kind: MLN_PLUGIN_EXPR_TYPE_VALUE, item_count: 0 }
    }

    struct TestState {
        releases: Arc<AtomicUsize>,
    }

    unsafe extern "C" fn release_test_state(user_data: *mut c_void) {
        let state = unsafe { Box::from_raw(user_data.cast::<TestState>()) };
        state.releases.fetch_add(1, Ordering::SeqCst);
    }

    unsafe extern "C" fn eval_camera_plus_arg(
        _user_data: *mut c_void,
        overload_index: usize,
        args: *const mln_plugin_expr_value,
        arg_count: usize,
        cx: *const mln_plugin_expr_eval_cx,
        out_result: *mut mln_plugin_expr_result,
    ) {
        let raw_cx = unsafe { &*cx };
        let pitch = if raw_cx.camera.is_null() { 0.0 } else { unsafe { (*raw_cx.camera).pitch } };
        let tile_z =
            if raw_cx.canonical_tile_id.is_null() { 0.0 } else { f64::from(unsafe { (*raw_cx.canonical_tile_id).z }) };
        match overload_index {
            0 => {
                let _ = unsafe { mln_plugin_expr_result_set_number(out_result, pitch + tile_z) };
            }
            1 if arg_count == 1 => {
                let arg = unsafe { &*args };
                let n = unsafe { arg.data.number_value };
                let _ = unsafe { mln_plugin_expr_result_set_number(out_result, pitch + tile_z + n) };
            }
            _ => {
                let _ = unsafe { mln_plugin_expr_result_set_error(out_result, view("bad overload")) };
            }
        }
    }

    #[test]
    fn custom_expression_registration_evaluation_and_user_data_lifetime() {
        let releases = Arc::new(AtomicUsize::new(0));
        let mut builder = handles::NULL;
        assert_eq!(unsafe { mln_registry_builder_create(&raw mut builder, core::ptr::null_mut()) }, MLN_STATUS_OK);
        assert_eq!(unsafe { mln_registry_builder_register_builtins(builder, core::ptr::null_mut()) }, MLN_STATUS_OK);

        let one_num = [type_scalar(MLN_PLUGIN_EXPR_TYPE_NUMBER)];
        let overloads = [
            mln_plugin_expr_overload_desc {
                size: size_of::<mln_plugin_expr_overload_desc>() as u32,
                params: core::ptr::null(),
                param_count: 0,
                varargs: false,
                result: type_scalar(MLN_PLUGIN_EXPR_TYPE_NUMBER),
                capabilities: MLN_PLUGIN_EXPR_CAPABILITY_CAMERA | MLN_PLUGIN_EXPR_CAPABILITY_TILE,
            },
            mln_plugin_expr_overload_desc {
                size: size_of::<mln_plugin_expr_overload_desc>() as u32,
                params: one_num.as_ptr(),
                param_count: 1,
                varargs: false,
                result: type_scalar(MLN_PLUGIN_EXPR_TYPE_NUMBER),
                capabilities: MLN_PLUGIN_EXPR_CAPABILITY_CAMERA | MLN_PLUGIN_EXPR_CAPABILITY_TILE,
            },
        ];

        // Duplicate registration of a built-in fails and does not invoke release_user_data.
        let failed_releases = Arc::new(AtomicUsize::new(0));
        let failed_state = Box::into_raw(Box::new(TestState { releases: Arc::clone(&failed_releases) })).cast();
        let dup_desc = mln_plugin_expr_function_desc {
            size: size_of::<mln_plugin_expr_function_desc>() as u32,
            name: view("+"),
            overloads: overloads.as_ptr(),
            overload_count: overloads.len(),
            evaluate: Some(eval_camera_plus_arg),
            user_data: failed_state,
            release_user_data: Some(release_test_state),
        };
        assert_eq!(
            unsafe {
                mln_registry_builder_register_expression_function(builder, &raw const dup_desc, core::ptr::null_mut())
            },
            MLN_STATUS_ALREADY_EXISTS
        );
        assert_eq!(failed_releases.load(Ordering::SeqCst), 0);
        // Caller reclaims user_data on error.
        drop(unsafe { Box::from_raw(failed_state.cast::<TestState>()) });

        let state_ptr = Box::into_raw(Box::new(TestState { releases: Arc::clone(&releases) })).cast();
        let desc = mln_plugin_expr_function_desc {
            size: size_of::<mln_plugin_expr_function_desc>() as u32,
            name: view("acme:pitch-z"),
            overloads: overloads.as_ptr(),
            overload_count: overloads.len(),
            evaluate: Some(eval_camera_plus_arg),
            user_data: state_ptr,
            release_user_data: Some(release_test_state),
        };
        assert_eq!(
            unsafe {
                mln_registry_builder_register_expression_function(builder, &raw const desc, core::ptr::null_mut())
            },
            MLN_STATUS_OK
        );

        let mut registry = handles::NULL;
        assert_eq!(
            unsafe { mln_registry_builder_build(builder, &raw mut registry, core::ptr::null_mut()) },
            MLN_STATUS_OK
        );
        // Mutating a built builder fails with INVALID_STATE.
        assert_eq!(
            unsafe {
                mln_registry_builder_register_expression_function(builder, &raw const desc, core::ptr::null_mut())
            },
            MLN_STATUS_INVALID_STATE
        );
        unsafe { mln_registry_builder_release(builder) };

        let expr_opts = mln_style_expression_options {
            size: size_of::<mln_style_expression_options>() as u32,
            fields: MLN_STYLE_EXPRESSION_OPTION_REGISTRY,
            expected_type: crate::generated::types::mln_style_expression_type {
                kind: crate::generated::types::MLN_STYLE_EXPRESSION_TYPE_VALUE,
                item_kind: crate::generated::types::MLN_STYLE_EXPRESSION_TYPE_VALUE,
                item_count: 0,
            },
            registry,
        };
        let mut expr = handles::NULL;
        assert_eq!(
            unsafe {
                mln_style_expression_create(
                    view(r#"["acme:pitch-z", 5]"#),
                    &raw const expr_opts,
                    &raw mut expr,
                    core::ptr::null_mut(),
                )
            },
            MLN_STATUS_OK
        );

        // Releasing the registry while the parsed expression is still alive
        // must keep user_data alive.
        unsafe { mln_registry_release(registry) };
        assert_eq!(releases.load(Ordering::SeqCst), 0);

        let inputs = mln_style_expression_inputs {
            size: size_of::<mln_style_expression_inputs>() as u32,
            fields: MLN_STYLE_EXPRESSION_INPUT_CAMERA | MLN_STYLE_EXPRESSION_INPUT_CANONICAL_TILE_ID,
            zoom: 0.0,
            color_ramp_parameter: 0.0,
            feature: mln_buffer_view { data: core::ptr::null(), size: 0 },
            feature_state: mln_buffer_view { data: core::ptr::null(), size: 0 },
            global_state: mln_buffer_view { data: core::ptr::null(), size: 0 },
            canonical_tile_id: mln_canonical_tile_id { z: 10, x: 1, y: 2 },
            available_images: core::ptr::null(),
            available_image_count: 0,
            camera: mln_style_expression_camera {
                zoom: 10.0,
                bearing: 0.0,
                pitch: 25.0,
                roll: 0.0,
                field_of_view: 36.87,
                center: mln_lat_lng { latitude: 0.0, longitude: 0.0 },
                center_altitude: 0.0,
                viewport_width: 512.0,
                viewport_height: 512.0,
                meters_per_pixel: 1.0,
                is_globe: false,
            },
        };
        let mut out = [0 as c_char; 64];
        let mut out_len = 0;
        assert_eq!(
            unsafe {
                mln_style_expression_evaluate(
                    expr,
                    &raw const inputs,
                    out.as_mut_ptr(),
                    out.len(),
                    &raw mut out_len,
                    core::ptr::null_mut(),
                )
            },
            MLN_STATUS_OK
        );
        let result = String::from_utf8(out[..out_len].iter().map(|b| b.to_ne_bytes()[0]).collect()).unwrap();
        assert_eq!(result, "40.0");

        mln_style_expression_release(expr);
        assert_eq!(releases.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn register_builtins_precheck_leaves_builder_unchanged_on_function_collision() {
        let mut builder = handles::NULL;
        assert_eq!(unsafe { mln_registry_builder_create(&raw mut builder, core::ptr::null_mut()) }, MLN_STATUS_OK);
        let overloads = [mln_plugin_expr_overload_desc {
            size: size_of::<mln_plugin_expr_overload_desc>() as u32,
            params: core::ptr::null(),
            param_count: 0,
            varargs: false,
            result: type_scalar(MLN_PLUGIN_EXPR_TYPE_NUMBER),
            capabilities: 0,
        }];
        let desc = mln_plugin_expr_function_desc {
            size: size_of::<mln_plugin_expr_function_desc>() as u32,
            name: view("sin"),
            overloads: overloads.as_ptr(),
            overload_count: 1,
            evaluate: Some(eval_camera_plus_arg),
            user_data: core::ptr::null_mut(),
            release_user_data: None,
        };
        assert_eq!(
            unsafe {
                mln_registry_builder_register_expression_function(builder, &raw const desc, core::ptr::null_mut())
            },
            MLN_STATUS_OK
        );
        assert_eq!(
            unsafe { mln_registry_builder_register_builtins(builder, core::ptr::null_mut()) },
            MLN_STATUS_ALREADY_EXISTS
        );
        // Builder still builds cleanly with only the registered custom function (no half-registered builtins).
        let mut registry = handles::NULL;
        assert_eq!(
            unsafe { mln_registry_builder_build(builder, &raw mut registry, core::ptr::null_mut()) },
            MLN_STATUS_OK
        );
        let entry = registry::resolve(registry).unwrap();
        assert!(entry.registry.functions().contains("sin"));
        assert!(!entry.registry.functions().contains("cos"));
        unsafe {
            mln_registry_release(registry);
            mln_registry_builder_release(builder);
        }
    }

    #[test]
    fn map_invalidate_expression_functions_validates_and_completes() {
        unsafe extern "C" fn on_complete(user_data: *mut c_void, result: *const mln_completion_result) {
            let status = unsafe { (*result).status };
            let tx = unsafe { Box::from_raw(user_data.cast::<std::sync::mpsc::Sender<mln_status>>()) };
            let _ = tx.send(status);
        }

        let mut runtime = handles::NULL;
        assert_eq!(
            unsafe { mln_runtime_create(core::ptr::null(), &raw mut runtime, core::ptr::null_mut()) },
            MLN_STATUS_OK
        );
        let map = create_map(runtime, &map_options(1.0));

        // Null pointer with nonzero count is rejected.
        assert_eq!(
            unsafe {
                mln_map_invalidate_expression_functions(
                    map,
                    core::ptr::null(),
                    1,
                    core::ptr::null(),
                    core::ptr::null_mut(),
                )
            },
            MLN_STATUS_INVALID_ARGUMENT
        );

        // Empty name is rejected.
        let empty = [view("")];
        assert_eq!(
            unsafe {
                mln_map_invalidate_expression_functions(
                    map,
                    empty.as_ptr(),
                    1,
                    core::ptr::null(),
                    core::ptr::null_mut(),
                )
            },
            MLN_STATUS_INVALID_ARGUMENT
        );

        // Targeted invalidation completes with OK.
        let (tx, rx) = std::sync::mpsc::channel::<mln_status>();
        let completion = mln_completion {
            size: size_of::<mln_completion>() as u32,
            callback: Some(on_complete),
            user_data: Box::into_raw(Box::new(tx)).cast(),
            release_user_data: None,
            queue: handles::NULL,
        };
        let names = [view("acme:font-scale")];
        assert_eq!(
            unsafe {
                mln_map_invalidate_expression_functions(
                    map,
                    names.as_ptr(),
                    names.len(),
                    &raw const completion,
                    core::ptr::null_mut(),
                )
            },
            MLN_STATUS_OK
        );
        assert_eq!(rx.recv().unwrap(), MLN_STATUS_OK);

        // Wildcard invalidation (function_count == 0, null pointer) completes with OK.
        let (tx, rx) = std::sync::mpsc::channel::<mln_status>();
        let completion = mln_completion {
            size: size_of::<mln_completion>() as u32,
            callback: Some(on_complete),
            user_data: Box::into_raw(Box::new(tx)).cast(),
            release_user_data: None,
            queue: handles::NULL,
        };
        assert_eq!(
            unsafe {
                mln_map_invalidate_expression_functions(
                    map,
                    core::ptr::null(),
                    0,
                    &raw const completion,
                    core::ptr::null_mut(),
                )
            },
            MLN_STATUS_OK
        );
        assert_eq!(rx.recv().unwrap(), MLN_STATUS_OK);

        release_map(map);
        unsafe { mln_runtime_release(runtime, core::ptr::null(), core::ptr::null_mut()) };
    }

    unsafe extern "C" fn eval_host_wrap_requiring_no_cam_or_tile(
        _user_data: *mut c_void,
        _overload_index: usize,
        args: *const mln_plugin_expr_value,
        arg_count: usize,
        cx: *const mln_plugin_expr_eval_cx,
        out_result: *mut mln_plugin_expr_result,
    ) {
        let raw_cx = unsafe { &*cx };
        if !raw_cx.camera.is_null() || !raw_cx.canonical_tile_id.is_null() {
            let _ = unsafe { mln_plugin_expr_result_set_error(out_result, view("undeclared context leaked")) };
            return;
        }
        if arg_count != 1 {
            let _ = unsafe { mln_plugin_expr_result_set_error(out_result, view("expected 1 arg")) };
            return;
        }
        let n = unsafe { (*args).data.number_value };
        let _ = unsafe { mln_plugin_expr_result_set_number(out_result, n + 1.0) };
    }

    unsafe extern "C" fn eval_camera_only_requiring_no_tile(
        _user_data: *mut c_void,
        _overload_index: usize,
        _args: *const mln_plugin_expr_value,
        _arg_count: usize,
        cx: *const mln_plugin_expr_eval_cx,
        out_result: *mut mln_plugin_expr_result,
    ) {
        let raw_cx = unsafe { &*cx };
        if raw_cx.camera.is_null() {
            let _ = unsafe { mln_plugin_expr_result_set_error(out_result, view("missing camera")) };
            return;
        }
        if !raw_cx.canonical_tile_id.is_null() {
            let _ = unsafe { mln_plugin_expr_result_set_error(out_result, view("undeclared tile leaked")) };
            return;
        }
        let pitch = unsafe { (*raw_cx.camera).pitch };
        let _ = unsafe { mln_plugin_expr_result_set_number(out_result, pitch) };
    }

    #[test]
    fn c_callback_context_is_gated_by_overload_capabilities() {
        let mut builder = handles::NULL;
        assert_eq!(unsafe { mln_registry_builder_create(&raw mut builder, core::ptr::null_mut()) }, MLN_STATUS_OK);
        assert_eq!(unsafe { mln_registry_builder_register_builtins(builder, core::ptr::null_mut()) }, MLN_STATUS_OK);

        let one_num = [type_scalar(MLN_PLUGIN_EXPR_TYPE_NUMBER)];
        let host_overloads = [mln_plugin_expr_overload_desc {
            size: size_of::<mln_plugin_expr_overload_desc>() as u32,
            params: one_num.as_ptr(),
            param_count: 1,
            varargs: false,
            result: type_scalar(MLN_PLUGIN_EXPR_TYPE_NUMBER),
            capabilities: MLN_PLUGIN_EXPR_CAPABILITY_HOST,
        }];
        let host_desc = mln_plugin_expr_function_desc {
            size: size_of::<mln_plugin_expr_function_desc>() as u32,
            name: view("acme:host-wrap"),
            overloads: host_overloads.as_ptr(),
            overload_count: 1,
            evaluate: Some(eval_host_wrap_requiring_no_cam_or_tile),
            user_data: core::ptr::null_mut(),
            release_user_data: None,
        };
        assert_eq!(
            unsafe {
                mln_registry_builder_register_expression_function(builder, &raw const host_desc, core::ptr::null_mut())
            },
            MLN_STATUS_OK
        );

        let cam_overloads = [mln_plugin_expr_overload_desc {
            size: size_of::<mln_plugin_expr_overload_desc>() as u32,
            params: core::ptr::null(),
            param_count: 0,
            varargs: false,
            result: type_scalar(MLN_PLUGIN_EXPR_TYPE_NUMBER),
            capabilities: MLN_PLUGIN_EXPR_CAPABILITY_CAMERA,
        }];
        let cam_desc = mln_plugin_expr_function_desc {
            size: size_of::<mln_plugin_expr_function_desc>() as u32,
            name: view("acme:cam-only"),
            overloads: cam_overloads.as_ptr(),
            overload_count: 1,
            evaluate: Some(eval_camera_only_requiring_no_tile),
            user_data: core::ptr::null_mut(),
            release_user_data: None,
        };
        assert_eq!(
            unsafe {
                mln_registry_builder_register_expression_function(builder, &raw const cam_desc, core::ptr::null_mut())
            },
            MLN_STATUS_OK
        );

        let mut reg = handles::NULL;
        assert_eq!(unsafe { mln_registry_builder_build(builder, &raw mut reg, core::ptr::null_mut()) }, MLN_STATUS_OK);

        let options = mln_style_expression_options {
            size: size_of::<mln_style_expression_options>() as u32,
            fields: MLN_STYLE_EXPRESSION_OPTION_REGISTRY,
            expected_type: crate::generated::types::mln_style_expression_type { kind: 0, item_kind: 0, item_count: 0 },
            registry: reg,
        };
        let mut expr = handles::NULL;
        assert_eq!(
            unsafe {
                mln_style_expression_create(
                    view(r#"["acme:host-wrap", ["acme:cam-only"]]"#),
                    &raw const options,
                    &raw mut expr,
                    core::ptr::null_mut(),
                )
            },
            MLN_STATUS_OK
        );

        let inputs = mln_style_expression_inputs {
            size: size_of::<mln_style_expression_inputs>() as u32,
            fields: MLN_STYLE_EXPRESSION_INPUT_CAMERA | MLN_STYLE_EXPRESSION_INPUT_CANONICAL_TILE_ID,
            zoom: 0.0,
            color_ramp_parameter: 0.0,
            feature: mln_buffer_view { data: core::ptr::null(), size: 0 },
            feature_state: mln_buffer_view { data: core::ptr::null(), size: 0 },
            global_state: mln_buffer_view { data: core::ptr::null(), size: 0 },
            canonical_tile_id: mln_canonical_tile_id { z: 8, x: 4, y: 2 },
            available_images: core::ptr::null(),
            available_image_count: 0,
            camera: mln_style_expression_camera {
                zoom: 8.0,
                bearing: 0.0,
                pitch: 25.0,
                roll: 0.0,
                field_of_view: 36.87,
                center: mln_lat_lng { latitude: 0.0, longitude: 0.0 },
                center_altitude: 0.0,
                viewport_width: 512.0,
                viewport_height: 512.0,
                meters_per_pixel: 1.0,
                is_globe: false,
            },
        };
        let mut buf = [0u8; 64];
        let mut len = 0usize;
        assert_eq!(
            unsafe {
                mln_style_expression_evaluate(
                    expr,
                    &raw const inputs,
                    buf.as_mut_ptr().cast(),
                    buf.len(),
                    &raw mut len,
                    core::ptr::null_mut(),
                )
            },
            MLN_STATUS_OK
        );
        assert_eq!(core::str::from_utf8(&buf[..len]).unwrap(), "26.0");

        unsafe {
            mln_style_expression_release(expr);
            mln_registry_release(reg);
        }
    }
}
