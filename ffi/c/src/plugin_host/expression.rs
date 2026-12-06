//! Expression function plugin registration and evaluation (`HOST_OP_REGISTER_EXPRESSION`,
//! `GUEST_OP_EXPR_EVAL`).

use std::sync::Arc;

use mln_plugin_abi::json::{ExprCapabilityJson, ExprFunctionDescJson, ExprParamsJson, ExprTypeJson};
use mln_plugin_abi::wire::{
    ExprEvalReply, WireCanonicalTileId, WireExprArgRef, WireExprCamera, WireExprValue, WireLatLng,
    encode_expr_eval_req_into,
};
use mln_plugin_abi::{GuestOp, decode_json, decode_wire, pod};
use mln_style::color::Color;
use mln_style::error::ErrorKind;
use mln_style::expression::functions::{DynamicEvaluator, DynamicOverload, Params, RegisterError};
use mln_style::expression::{
    CameraContext, Dependency, EvaluationContext, EvaluationError, EvaluationResult, Expr, Type, Value, value,
};

use crate::error::Error;
use crate::plugin_host::{
    GuestTarget, HandleOwner, HostReply, ScratchBuf, abi_error, from_color, next_handle, parse_registration_target,
    with_registration,
};
use crate::process_exit;

const MAX_OVERLOADS: usize = 256;

fn json_to_value(json: &serde_json::Value) -> Result<Value, EvaluationError> {
    match json {
        serde_json::Value::Null => Ok(Value::Null),
        serde_json::Value::Bool(b) => Ok(Value::Bool(*b)),
        serde_json::Value::Number(n) => {
            n.as_f64().map(Value::Number).ok_or_else(|| EvaluationError::new("JSON number is not representable as f64"))
        }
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

fn json_to_color(json: &serde_json::Value) -> Result<Color, EvaluationError> {
    match json {
        serde_json::Value::String(s) => {
            Color::parse(s).ok_or_else(|| EvaluationError::new(format!("invalid color string in json: '{s}'")))
        }
        serde_json::Value::Array(items) => match items.as_slice() {
            [serde_json::Value::String(op), r, g, b, a] if op == "rgba" => {
                let (Some(r), Some(g), Some(b), Some(a)) = (r.as_f64(), g.as_f64(), b.as_f64(), a.as_f64()) else {
                    return Err(EvaluationError::new("invalid rgba components in json color"));
                };
                let (rf, gf, bf, af) =
                    ((r / 255.0) as f32, (g / 255.0) as f32, (b / 255.0) as f32, a.clamp(0.0, 1.0) as f32);
                if !rf.is_finite() || !gf.is_finite() || !bf.is_finite() || !af.is_finite() {
                    return Err(EvaluationError::new("non-finite rgba component in json color"));
                }
                Ok(Color::rgba(rf, gf, bf, af))
            }
            [serde_json::Value::String(op), serde_json::Value::String(css)] if op == "to-color" => Color::parse(css)
                .ok_or_else(|| EvaluationError::new(format!("invalid to-color string in json: '{css}'"))),
            _ => Err(EvaluationError::new("expected CSS color string or serialized color array in json")),
        },
        _ => Err(EvaluationError::new("expected color value in json")),
    }
}

fn json_to_value_for_type(json: &serde_json::Value, expected: &Type) -> Result<Value, EvaluationError> {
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

fn serialize_arg_json(val: &Value) -> String {
    serde_json::to_string(&mln_style::conversion::value_to_json(&value::to_feature_value(val))).unwrap_or_default()
}

fn write_value_as_wire_arg(val: &Value, w: &mut mln_wire::Writer<'_>) {
    match val {
        Value::Null | Value::Collator(_) => WireExprArgRef::Null.write(w),
        Value::Bool(b) => WireExprArgRef::Bool(*b).write(w),
        Value::Number(n) => WireExprArgRef::Number(*n).write(w),
        Value::String(s) => WireExprArgRef::String(s.as_str()).write(w),
        Value::Color(c) => WireExprArgRef::Color(from_color(*c)).write(w),
        Value::Array(_) | Value::NumberArray(_) | Value::ColorArray(_) => {
            let json = serialize_arg_json(val);
            WireExprArgRef::ArrayJson(json.as_str()).write(w);
        }
        Value::Object(_) => {
            let json = serialize_arg_json(val);
            WireExprArgRef::ObjectJson(json.as_str()).write(w);
        }
        other => {
            let json = serialize_arg_json(other);
            if json.starts_with('[') {
                WireExprArgRef::ArrayJson(json.as_str()).write(w);
            } else if json.starts_with('{') {
                WireExprArgRef::ObjectJson(json.as_str()).write(w);
            } else {
                WireExprArgRef::Null.write(w);
            }
        }
    }
}

fn eval_and_write_arg(
    expr: &Expr,
    cx: &EvaluationContext<'_>,
    w: &mut mln_wire::Writer<'_>,
) -> Result<(), EvaluationError> {
    match expr.ty() {
        Type::Number => WireExprArgRef::Number(expr.eval_num(cx)?).write(w),
        Type::Boolean => WireExprArgRef::Bool(expr.eval_bool(cx)?).write(w),
        Type::String => {
            let s = expr.eval_str(cx)?;
            WireExprArgRef::String(s.as_ref()).write(w);
        }
        Type::Color => WireExprArgRef::Color(from_color(expr.eval_color(cx)?)).write(w),
        _ => {
            let val = expr.evaluate(cx)?;
            write_value_as_wire_arg(&val, w);
        }
    }
    Ok(())
}

fn from_camera(camera: CameraContext) -> WireExprCamera {
    WireExprCamera {
        zoom: camera.zoom,
        bearing: camera.bearing,
        pitch: camera.pitch,
        roll: camera.roll,
        field_of_view: camera.field_of_view,
        center: WireLatLng { latitude: camera.center.latitude(), longitude: camera.center.longitude() },
        center_altitude: camera.center_altitude,
        viewport_width: camera.viewport_width,
        viewport_height: camera.viewport_height,
        meters_per_pixel: camera.meters_per_pixel,
        is_globe: camera.is_globe,
    }
}

fn convert_type(ty: &ExprTypeJson, field: &str) -> Result<Type, Error> {
    Ok(match ty {
        ExprTypeJson::Null => Type::Null,
        ExprTypeJson::Boolean => Type::Boolean,
        ExprTypeJson::Number => Type::Number,
        ExprTypeJson::String => Type::String,
        ExprTypeJson::Color => Type::Color,
        ExprTypeJson::Object => Type::Object,
        ExprTypeJson::Value => Type::Value,
        ExprTypeJson::Array { item, len } => {
            if matches!(item.as_ref(), ExprTypeJson::Array { .. }) {
                return Err(Error::invalid_argument(format!("{field}: nested arrays are not supported")));
            }
            let item_ty = convert_type(item, field)?;
            match len {
                None | Some(0) => Type::array(item_ty),
                Some(count) => Type::array_n(item_ty, *count as usize),
            }
        }
    })
}

fn convert_capabilities(caps: &[ExprCapabilityJson]) -> Dependency {
    let mut deps = Dependency::NONE;
    for cap in caps {
        match cap {
            ExprCapabilityJson::Camera => deps |= Dependency::CAMERA,
            ExprCapabilityJson::Host => deps |= Dependency::HOST,
            ExprCapabilityJson::Tile => deps |= Dependency::TILE,
            ExprCapabilityJson::Feature => deps |= Dependency::FEATURE,
        }
    }
    deps
}

fn map_register_error(err: RegisterError) -> Error {
    match err {
        RegisterError::Duplicate(name) => {
            Error::new(ErrorKind::AlreadyExists, format!("expression function '{name}' is already registered"))
        }
        other => Error::invalid_argument(other.to_string()),
    }
}

struct PluginEvaluator {
    registration_id: u64,
    target: Arc<GuestTarget>,
    overload_index: u32,
    result_type: Type,
    dependencies: Dependency,
}

impl std::fmt::Debug for PluginEvaluator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginEvaluator")
            .field("registration_id", &self.registration_id)
            .field("overload_index", &self.overload_index)
            .finish_non_exhaustive()
    }
}

impl DynamicEvaluator for PluginEvaluator {
    fn evaluate(&self, args: &[Expr], cx: &EvaluationContext<'_>) -> EvaluationResult {
        if process_exit::exiting() {
            return Err(EvaluationError::new("process is exiting"));
        }
        let camera = self.dependencies.intersects(Dependency::CAMERA).then_some(cx.camera).flatten().map(from_camera);
        let tile = self
            .dependencies
            .intersects(Dependency::TILE)
            .then_some(cx.canonical)
            .flatten()
            .map(|id| WireCanonicalTileId { z: u32::from(id.z), x: id.x, y: id.y });
        let mut req_buf = ScratchBuf::take();
        encode_expr_eval_req_into(
            req_buf.vec_mut(),
            self.overload_index,
            args.len(),
            |w| {
                for expr in args {
                    eval_and_write_arg(expr, cx, w)?;
                }
                Ok(())
            },
            camera,
            tile,
        )
        .map_err(|err| EvaluationError::new(err.to_string()))??;
        let eval_outcome: EvaluationResult = self
            .target
            .invoke_isolated_with(GuestOp::ExprEval, self.registration_id, &req_buf, &[], |reply, _| {
                if reply.is_empty() {
                    return Ok(Ok(Value::Null));
                }
                let decoded: ExprEvalReply = match decode_wire(reply) {
                    Ok(v) => v,
                    Err(err) => return Ok(Err(EvaluationError::new(err.to_string()))),
                };
                let outcome = match decoded {
                    ExprEvalReply::Err(message) => Err(EvaluationError::new(message)),
                    ExprEvalReply::Ok(val) => match val {
                        WireExprValue::Null => Ok(Value::Null),
                        WireExprValue::Bool(b) => Ok(Value::Bool(b)),
                        WireExprValue::Number(n) => Ok(Value::Number(n)),
                        WireExprValue::String(s) => Ok(Value::String(s)),
                        WireExprValue::Color(c) => {
                            if !c.r.is_finite() || !c.g.is_finite() || !c.b.is_finite() || !c.a.is_finite() {
                                Err(EvaluationError::new("color components must be finite"))
                            } else {
                                Ok(Value::Color(Color::rgba(c.r, c.g, c.b, c.a.clamp(0.0, 1.0))))
                            }
                        }
                        WireExprValue::Json(text) => match serde_json::from_str::<serde_json::Value>(&text) {
                            Ok(parsed) => json_to_value_for_type(&parsed, &self.result_type),
                            Err(err) => Err(EvaluationError::new(format!("invalid JSON expression result: {err}"))),
                        },
                    },
                };
                Ok(outcome)
            })
            .map_err(|err| EvaluationError::new(err.message().to_owned()))?;
        eval_outcome
    }
}

pub(crate) fn register_expression(owner: HandleOwner, req: &[u8], payload: &[u8]) -> Result<HostReply, Error> {
    let desc: ExprFunctionDescJson = decode_json(req).map_err(abi_error)?;
    if desc.name.is_empty() {
        return Err(Error::invalid_argument("expression function name must not be empty"));
    }
    if desc.overloads.is_empty() || desc.overloads.len() > MAX_OVERLOADS {
        return Err(Error::invalid_argument(format!(
            "expression function '{}' must declare between 1 and {MAX_OVERLOADS} overloads",
            desc.name
        )));
    }

    let registration_id = next_handle();
    let target = parse_registration_target(owner, payload, registration_id, true)?;

    let mut overloads = Vec::with_capacity(desc.overloads.len());
    for (index, raw) in desc.overloads.iter().enumerate() {
        let result = convert_type(&raw.result, "overload.result")?;
        let dependencies = convert_capabilities(&raw.capabilities);
        let params = match &raw.params {
            ExprParamsJson::Fixed(items) => {
                let mut fixed = Vec::with_capacity(items.len());
                for item in items {
                    fixed.push(convert_type(item, "overload.params")?);
                }
                Params::Fixed(fixed)
            }
            ExprParamsJson::Varargs(item) => Params::Varargs(convert_type(item, "overload.params")?),
        };
        overloads.push(DynamicOverload {
            result: result.clone(),
            params,
            dependencies,
            eval: Arc::new(PluginEvaluator {
                registration_id,
                target: Arc::clone(&target),
                overload_index: index as u32,
                result_type: result,
                dependencies,
            }),
        });
    }

    let name = desc.name;
    with_registration(|builder, staged| {
        if staged.has_function(&name) {
            return Err(Error::new(
                ErrorKind::AlreadyExists,
                format!("expression function '{name}' is already registered"),
            ));
        }
        builder.functions().validate_dynamic(&name, &overloads).map_err(map_register_error)
    })?;

    Ok(HostReply::reply(pod::encode_u64(registration_id).to_vec()).with_on_commit(move || {
        with_registration(|builder, staged| {
            if staged.has_function(&name) {
                return Err(Error::new(
                    ErrorKind::AlreadyExists,
                    format!("expression function '{name}' is already registered"),
                ));
            }
            builder.functions().validate_dynamic(&name, &overloads).map_err(map_register_error)?;
            target.accept();
            staged.stage_expression(name, overloads, target);
            Ok(())
        })
    }))
}
