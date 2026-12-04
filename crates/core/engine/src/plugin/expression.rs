//! Direct in-process [`mln_plugin::ExpressionPlugin`] host adapter.

use std::borrow::Cow;
use std::sync::Arc;

use mln_plugin::{
    CanonicalTileId, Color as PluginColor, Error as PluginError, ExprArg, ExprCamera, ExprCapabilities, ExprEvalCx,
    ExprParams, ExprType, ExprValue, ExpressionPlugin, LatLng as PluginLatLng, Result as PluginResult,
};
use mln_style::color::Color;
use mln_style::expression::functions::{DynamicEvaluator, DynamicOverload, Functions, Params, RegisterError};
use mln_style::expression::{
    CameraContext, Dependency, EvaluationContext, EvaluationError, EvaluationResult, Expr, Type, Value, value,
};
use smallvec::SmallVec;

/// Registers `plugin` directly into `functions`.
pub(crate) fn register_expression_plugin<P: ExpressionPlugin>(
    functions: &mut Functions,
    plugin: P,
) -> PluginResult<()> {
    let name = plugin.name().to_owned();
    let descs = plugin.overloads();
    let plugin = Arc::new(plugin);

    let mut overloads = Vec::with_capacity(descs.len());
    for (index, desc) in descs.into_iter().enumerate() {
        let params = match desc.params {
            ExprParams::Fixed(types) => Params::Fixed(types.iter().map(convert_type).collect()),
            ExprParams::Varargs(item) => Params::Varargs(convert_type(&item)),
        };
        let result = convert_type(&desc.result);
        let dependencies = convert_capabilities(desc.capabilities)?;
        let eval = Arc::new(PluginEvaluator {
            plugin: Arc::clone(&plugin),
            overload_index: index,
            result_type: result.clone(),
            capabilities: desc.capabilities,
        });
        overloads.push(DynamicOverload { result, params, dependencies, eval });
    }

    functions.add_dynamic(&name, overloads).map_err(map_register_error)
}

fn convert_type(ty: &ExprType) -> Type {
    match ty {
        ExprType::Null => Type::Null,
        ExprType::Boolean => Type::Boolean,
        ExprType::Number => Type::Number,
        ExprType::String => Type::String,
        ExprType::Color => Type::Color,
        ExprType::Object => Type::Object,
        ExprType::Value => Type::Value,
        ExprType::Array { item, len: None } => Type::array(convert_type(item)),
        ExprType::Array { item, len: Some(n) } => Type::array_n(convert_type(item), *n),
    }
}

fn convert_capabilities(caps: ExprCapabilities) -> PluginResult<Dependency> {
    let unknown = caps.bits() & !ExprCapabilities::ALL.bits();
    if unknown != 0 {
        return Err(PluginError::invalid_argument(format!("unknown expression capability bits: {unknown:#x}")));
    }
    let mut deps = Dependency::NONE;
    if caps.contains(ExprCapabilities::CAMERA) {
        deps |= Dependency::CAMERA;
    }
    if caps.contains(ExprCapabilities::HOST) {
        deps |= Dependency::HOST;
    }
    if caps.contains(ExprCapabilities::TILE) {
        deps |= Dependency::TILE;
    }
    if caps.contains(ExprCapabilities::FEATURE) {
        deps |= Dependency::FEATURE;
    }
    Ok(deps)
}

fn map_register_error(err: RegisterError) -> PluginError {
    match err {
        RegisterError::Duplicate(name) => {
            PluginError::already_exists(format!("expression function '{name}' is already registered"))
        }
        other => PluginError::invalid_argument(other.to_string()),
    }
}

struct PluginEvaluator<P> {
    plugin: Arc<P>,
    overload_index: usize,
    result_type: Type,
    capabilities: ExprCapabilities,
}

impl<P> std::fmt::Debug for PluginEvaluator<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginEvaluator").field("overload_index", &self.overload_index).finish_non_exhaustive()
    }
}

enum EvaluatedArg<'a> {
    Null,
    Bool(bool),
    Number(f64),
    String(Cow<'a, str>),
    Color(PluginColor),
    ArrayJson(String),
    ObjectJson(String),
}

impl EvaluatedArg<'_> {
    fn as_expr_arg(&self) -> ExprArg<'_> {
        match self {
            Self::Null => ExprArg::Null,
            Self::Bool(b) => ExprArg::Bool(*b),
            Self::Number(n) => ExprArg::Number(*n),
            Self::String(s) => ExprArg::String(s),
            Self::Color(c) => ExprArg::Color(*c),
            Self::ArrayJson(json) => ExprArg::ArrayJson(json),
            Self::ObjectJson(json) => ExprArg::ObjectJson(json),
        }
    }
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

fn from_color(c: Color) -> PluginColor {
    let [r, g, b, a] = c.straight_rgba();
    PluginColor::rgba(r, g, b, a)
}

fn to_color(c: PluginColor) -> Result<Color, EvaluationError> {
    if !c.r.is_finite() || !c.g.is_finite() || !c.b.is_finite() || !c.a.is_finite() {
        return Err(EvaluationError::new("expression plugin returned non-finite color component"));
    }
    Ok(Color::rgba(c.r, c.g, c.b, c.a.clamp(0.0, 1.0)))
}

fn from_camera(camera: CameraContext) -> ExprCamera {
    ExprCamera {
        zoom: camera.zoom,
        bearing: camera.bearing,
        pitch: camera.pitch,
        roll: camera.roll,
        field_of_view: camera.field_of_view,
        center: PluginLatLng::new(camera.center.latitude(), camera.center.longitude()),
        center_altitude: camera.center_altitude,
        viewport_width: camera.viewport_width,
        viewport_height: camera.viewport_height,
        meters_per_pixel: camera.meters_per_pixel,
        is_globe: camera.is_globe,
    }
}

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
            Color::parse(s).ok_or_else(|| EvaluationError::new(format!("invalid color string in JSON result: '{s}'")))
        }
        serde_json::Value::Array(items) => match items.as_slice() {
            [serde_json::Value::String(op), r, g, b, a] if op == "rgba" => {
                let (Some(r), Some(g), Some(b), Some(a)) = (r.as_f64(), g.as_f64(), b.as_f64(), a.as_f64()) else {
                    return Err(EvaluationError::new("invalid rgba components in JSON color result"));
                };
                if !r.is_finite() || !g.is_finite() || !b.is_finite() || !a.is_finite() {
                    return Err(EvaluationError::new("non-finite rgba component in JSON color result"));
                }
                Ok(Color::rgba((r / 255.0) as f32, (g / 255.0) as f32, (b / 255.0) as f32, a.clamp(0.0, 1.0) as f32))
            }
            [serde_json::Value::String(op), serde_json::Value::String(css)] if op == "to-color" => Color::parse(css)
                .ok_or_else(|| EvaluationError::new(format!("invalid to-color string in JSON result: '{css}'"))),
            _ => Err(EvaluationError::new("expected CSS color string or serialized color array in JSON result")),
        },
        _ => Err(EvaluationError::new("expected color value in JSON result")),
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

fn convert_result(value: ExprValue, expected: &Type) -> EvaluationResult {
    match value {
        ExprValue::Null => Ok(Value::Null),
        ExprValue::Bool(b) => Ok(Value::Bool(b)),
        ExprValue::Number(n) => Ok(Value::Number(n)),
        ExprValue::String(s) => Ok(Value::String(s)),
        ExprValue::Color(c) => Ok(Value::Color(to_color(c)?)),
        ExprValue::Json(json) => {
            let parsed: serde_json::Value = serde_json::from_str(&json)
                .map_err(|err| EvaluationError::new(format!("invalid JSON expression result: {err}")))?;
            json_to_value_for_type(&parsed, expected)
        }
    }
}

impl<P: ExpressionPlugin> DynamicEvaluator for PluginEvaluator<P> {
    fn evaluate(&self, args: &[Expr], cx: &EvaluationContext<'_>) -> EvaluationResult {
        let mut evaluated: SmallVec<[EvaluatedArg<'_>; 8]> = SmallVec::with_capacity(args.len());
        for expr in args {
            evaluated.push(eval_arg(expr, cx)?);
        }
        let plugin_args: SmallVec<[ExprArg<'_>; 8]> = evaluated.iter().map(EvaluatedArg::as_expr_arg).collect();
        let camera =
            self.capabilities.contains(ExprCapabilities::CAMERA).then_some(cx.camera).flatten().map(from_camera);
        let tile = self
            .capabilities
            .contains(ExprCapabilities::TILE)
            .then_some(cx.canonical)
            .flatten()
            .map(|id| CanonicalTileId::new(u32::from(id.z), id.x, id.y));
        let eval_cx = ExprEvalCx { camera: camera.as_ref(), tile };
        let value = self.plugin.evaluate(self.overload_index, &plugin_args, &eval_cx).map_err(EvaluationError::new)?;
        convert_result(value, &self.result_type)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use mln_plugin::{
        Color as PluginColor, ExprArg, ExprCapabilities, ExprEvalCx, ExprOverloadDesc, ExprParams, ExprType, ExprValue,
        ExpressionPlugin, Status,
    };
    use mln_style::conversion::Convertible;
    use mln_style::expression::{CameraContext, EvaluationContext, ParsingContext, Value};
    use mln_style::tile_id::CanonicalTileID;

    use crate::RegistryBuilder;

    struct MathPlugin {
        calls: Arc<AtomicUsize>,
    }

    impl ExpressionPlugin for MathPlugin {
        fn name(&self) -> &'static str {
            "acme:sum-or-double"
        }

        fn overloads(&self) -> Vec<ExprOverloadDesc> {
            vec![
                ExprOverloadDesc::new(ExprParams::Fixed(vec![ExprType::Number]), ExprType::Number),
                ExprOverloadDesc::new(ExprParams::Fixed(vec![ExprType::Number, ExprType::Number]), ExprType::Number),
            ]
        }

        fn evaluate(
            &self,
            overload_index: usize,
            args: &[ExprArg<'_>],
            _cx: &ExprEvalCx<'_>,
        ) -> Result<ExprValue, String> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            match (overload_index, args) {
                (0, [ExprArg::Number(x)]) => Ok(ExprValue::Number(x * 2.0)),
                (1, [ExprArg::Number(a), ExprArg::Number(b)]) => Ok(ExprValue::Number(a + b)),
                _ => Err("unexpected arguments".into()),
            }
        }
    }

    struct SumPlugin;

    impl ExpressionPlugin for SumPlugin {
        fn name(&self) -> &'static str {
            "acme:sum"
        }

        fn overloads(&self) -> Vec<ExprOverloadDesc> {
            vec![ExprOverloadDesc::new(ExprParams::Varargs(ExprType::Number), ExprType::Number)]
        }

        fn evaluate(
            &self,
            _overload_index: usize,
            args: &[ExprArg<'_>],
            _cx: &ExprEvalCx<'_>,
        ) -> Result<ExprValue, String> {
            let mut sum = 0.0;
            for arg in args {
                match arg {
                    ExprArg::Number(n) => sum += n,
                    _ => return Err("expected numbers".into()),
                }
            }
            Ok(ExprValue::Number(sum))
        }
    }

    struct ContextPlugin;

    impl ExpressionPlugin for ContextPlugin {
        fn name(&self) -> &'static str {
            "acme:pitch-plus-z"
        }

        fn overloads(&self) -> Vec<ExprOverloadDesc> {
            vec![
                ExprOverloadDesc::new(ExprParams::Fixed(vec![]), ExprType::Number)
                    .with_capabilities(ExprCapabilities::CAMERA | ExprCapabilities::TILE),
            ]
        }

        fn evaluate(
            &self,
            _overload_index: usize,
            _args: &[ExprArg<'_>],
            cx: &ExprEvalCx<'_>,
        ) -> Result<ExprValue, String> {
            let pitch = cx.camera.ok_or("camera missing")?.pitch;
            let z = f64::from(cx.tile.ok_or("tile missing")?.z);
            Ok(ExprValue::Number(pitch + z))
        }
    }

    struct JsonAndColorPlugin;

    impl ExpressionPlugin for JsonAndColorPlugin {
        fn name(&self) -> &'static str {
            "acme:wrap"
        }

        fn overloads(&self) -> Vec<ExprOverloadDesc> {
            vec![
                ExprOverloadDesc::new(ExprParams::Fixed(vec![ExprType::array(ExprType::Number)]), ExprType::Object),
                ExprOverloadDesc::new(ExprParams::Fixed(vec![ExprType::Color, ExprType::Number]), ExprType::Color),
            ]
        }

        fn evaluate(
            &self,
            overload_index: usize,
            args: &[ExprArg<'_>],
            _cx: &ExprEvalCx<'_>,
        ) -> Result<ExprValue, String> {
            match (overload_index, args) {
                (0, [ExprArg::ArrayJson(json)]) => Ok(ExprValue::Json(format!(r#"{{"items":{json}}}"#))),
                (1, [ExprArg::Color(c), ExprArg::Number(scale)]) => {
                    Ok(ExprValue::Color(PluginColor::rgba(c.r, c.g, c.b, c.a * (*scale as f32))))
                }
                _ => Err("unexpected args".into()),
            }
        }
    }

    #[test]
    fn pure_expression_plugin_folds_constants_and_dispatches_overloads() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut builder = RegistryBuilder::new();
        mln_style::expression::functions::register_builtin_functions(builder.functions_mut()).unwrap();
        builder.add_expression_plugin(MathPlugin { calls: Arc::clone(&calls) }).unwrap();
        builder.add_expression_plugin(SumPlugin).unwrap();
        let registry = builder.build();

        let json = serde_json::json!(["acme:sum-or-double", 21]);
        let mut ctx = ParsingContext::new(registry.functions());
        let expr = ctx.parse_expression(&Convertible::from(&json), None).unwrap();
        // Constant folding ran once during parse.
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(expr.evaluate(&EvaluationContext::default()).unwrap(), Value::Number(42.0));
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        let two_arg_json = serde_json::json!(["acme:sum-or-double", 19, 23]);
        let mut ctx = ParsingContext::new(registry.functions());
        let expr = ctx.parse_expression(&Convertible::from(&two_arg_json), None).unwrap();
        assert_eq!(expr.evaluate(&EvaluationContext::default()).unwrap(), Value::Number(42.0));

        let varargs_json = serde_json::json!(["acme:sum", 1, 2, 3, 4]);
        let mut ctx = ParsingContext::new(registry.functions());
        let expr = ctx.parse_expression(&Convertible::from(&varargs_json), None).unwrap();
        assert_eq!(expr.evaluate(&EvaluationContext::default()).unwrap(), Value::Number(10.0));
    }

    #[test]
    fn camera_and_tile_context_flow_to_expression_plugin() {
        let mut builder = RegistryBuilder::new();
        builder.add_expression_plugin(ContextPlugin).unwrap();
        let registry = builder.build();

        let json = serde_json::json!(["acme:pitch-plus-z"]);
        let mut ctx = ParsingContext::new(registry.functions());
        let expr = ctx.parse_expression(&Convertible::from(&json), None).unwrap();

        let camera = CameraContext { pitch: 35.0, ..CameraContext::default() };
        let tile = CanonicalTileID::new(12, 1, 2);
        let eval_cx = EvaluationContext::default().with_camera(Some(camera)).with_canonical_tile_id(Some(&tile));
        assert_eq!(expr.evaluate(&eval_cx).unwrap(), Value::Number(47.0));
    }

    #[test]
    fn array_json_object_json_and_color_round_trip() {
        let mut builder = RegistryBuilder::new();
        mln_style::expression::functions::register_builtin_functions(builder.functions_mut()).unwrap();
        builder.add_expression_plugin(JsonAndColorPlugin).unwrap();
        let registry = builder.build();

        let arr_json = serde_json::json!(["acme:wrap", ["literal", [1, 2, 3]]]);
        let mut ctx = ParsingContext::new(registry.functions());
        let expr = ctx.parse_expression(&Convertible::from(&arr_json), None).unwrap();
        let out = expr.evaluate(&EvaluationContext::default()).unwrap();
        assert_eq!(mln_style::expression::value::stringify(&out), r#"{"items":[1,2,3]}"#);

        let color_json = serde_json::json!(["acme:wrap", ["rgba", 255, 0, 0, 1], 0.5]);
        let mut ctx = ParsingContext::new(registry.functions());
        let expr = ctx.parse_expression(&Convertible::from(&color_json), None).unwrap();
        let Value::Color(color) = expr.evaluate(&EvaluationContext::default()).unwrap() else {
            panic!("expected color");
        };
        assert!((color.straight_rgba()[0] - 1.0).abs() < 1e-5);
        assert!((color.straight_rgba()[3] - 0.5).abs() < 1e-5);
    }

    struct BadCaps;
    impl ExpressionPlugin for BadCaps {
        fn name(&self) -> &'static str {
            "acme:bad-caps"
        }
        fn overloads(&self) -> Vec<ExprOverloadDesc> {
            vec![
                ExprOverloadDesc::new(ExprParams::Fixed(vec![]), ExprType::Number)
                    .with_capabilities(ExprCapabilities::from_bits(1 << 31)),
            ]
        }
        fn evaluate(&self, _: usize, _: &[ExprArg<'_>], _: &ExprEvalCx<'_>) -> Result<ExprValue, String> {
            Ok(ExprValue::Number(0.0))
        }
    }

    #[test]
    fn duplicate_and_invalid_expression_plugins_return_typed_errors() {
        let mut builder = RegistryBuilder::new();
        builder.add_expression_plugin(ContextPlugin).unwrap();
        let dup = builder.add_expression_plugin(ContextPlugin).unwrap_err();
        assert_eq!(dup.status, Status::AlreadyExists);

        let err = builder.add_expression_plugin(BadCaps).unwrap_err();
        assert_eq!(err.status, Status::InvalidArgument);
    }

    struct NanColorPlugin;
    impl ExpressionPlugin for NanColorPlugin {
        fn name(&self) -> &'static str {
            "acme:nan-color"
        }
        fn overloads(&self) -> Vec<ExprOverloadDesc> {
            vec![
                ExprOverloadDesc::new(ExprParams::Fixed(vec![]), ExprType::Color)
                    .with_capabilities(ExprCapabilities::HOST),
            ]
        }
        fn evaluate(&self, _: usize, _: &[ExprArg<'_>], _: &ExprEvalCx<'_>) -> Result<ExprValue, String> {
            Ok(ExprValue::Color(PluginColor::rgba(1.0, 0.0, 0.0, f32::NAN)))
        }
    }

    struct ColorArrayIdentityPlugin;
    impl ExpressionPlugin for ColorArrayIdentityPlugin {
        fn name(&self) -> &'static str {
            "acme:color-array"
        }
        fn overloads(&self) -> Vec<ExprOverloadDesc> {
            vec![ExprOverloadDesc::new(
                ExprParams::Fixed(vec![ExprType::array(ExprType::Color)]),
                ExprType::array(ExprType::Color),
            )]
        }
        fn evaluate(&self, _: usize, args: &[ExprArg<'_>], _: &ExprEvalCx<'_>) -> Result<ExprValue, String> {
            match args {
                [ExprArg::ArrayJson(json)] => Ok(ExprValue::Json((*json).to_owned())),
                _ => Err("expected array json".into()),
            }
        }
    }

    #[test]
    fn non_finite_color_returns_error_and_color_array_round_trips() {
        let mut builder = RegistryBuilder::new();
        mln_style::expression::functions::register_builtin_functions(builder.functions_mut()).unwrap();
        builder.add_expression_plugin(NanColorPlugin).unwrap();
        builder.add_expression_plugin(ColorArrayIdentityPlugin).unwrap();
        let registry = builder.build();

        let nan_json = serde_json::json!(["acme:nan-color"]);
        let mut ctx = ParsingContext::new(registry.functions());
        let expr = ctx.parse_expression(&Convertible::from(&nan_json), None).unwrap();
        let err = expr.evaluate(&EvaluationContext::default()).unwrap_err();
        assert!(err.message().contains("non-finite color"), "{}", err.message());

        let arr_json = serde_json::json!(["acme:color-array", ["literal", []]]);
        let mut ctx = ParsingContext::new(registry.functions());
        let expr = ctx.parse_expression(&Convertible::from(&arr_json), None).unwrap();
        assert_eq!(expr.evaluate(&EvaluationContext::default()).unwrap(), Value::Array(vec![]));

        let colors_json = serde_json::json!([
            "acme:color-array",
            ["semiliteral", [["rgba", 127.5, 64.25, 0, 0.75], ["to-color", "color(display-p3 1 0 0)"]]]
        ]);
        let mut ctx = ParsingContext::new(registry.functions());
        let expr = ctx
            .parse_expression(&Convertible::from(&colors_json), None)
            .unwrap_or_else(|| panic!("parse failed: {}", ctx.combined_errors()));
        let Value::Array(colors) = expr.evaluate(&EvaluationContext::default()).unwrap() else {
            panic!("expected color array");
        };
        assert_eq!(colors.len(), 2);
        let [Value::Color(fractional), Value::Color(p3_red)] = colors.as_slice() else {
            panic!("expected two Color values: {colors:?}");
        };
        let [r, g, b, a] = fractional.straight_rgba();
        assert!((r - 127.5 / 255.0).abs() < 1e-4, "fractional r lost precision: {r}");
        assert!((g - 64.25 / 255.0).abs() < 1e-4, "fractional g lost precision: {g}");
        assert!((b - 0.0).abs() < 1e-4);
        assert!((a - 0.75).abs() < 1e-4);
        let expected_p3 = mln_style::color::Color::parse("color(display-p3 1 0 0)").unwrap();
        assert!(p3_red.straight_rgba()[0] > 1.0, "wide-gamut display-p3 red was clipped to sRGB: {p3_red:?}");
        assert!((p3_red.straight_rgba()[0] - expected_p3.straight_rgba()[0]).abs() < 1e-4);
    }

    struct UndelaredContextProbe;
    impl ExpressionPlugin for UndelaredContextProbe {
        fn name(&self) -> &'static str {
            "acme:context-probe"
        }
        fn overloads(&self) -> Vec<ExprOverloadDesc> {
            vec![
                ExprOverloadDesc::new(ExprParams::Fixed(vec![ExprType::Number]), ExprType::Number)
                    .with_capabilities(ExprCapabilities::HOST),
            ]
        }
        fn evaluate(&self, _: usize, args: &[ExprArg<'_>], cx: &ExprEvalCx<'_>) -> Result<ExprValue, String> {
            if cx.camera.is_some() || cx.tile.is_some() {
                return Err("received undeclared camera or tile context".into());
            }
            match args {
                [ExprArg::Number(x)] => Ok(ExprValue::Number(x + 1.0)),
                _ => Err("expected number".into()),
            }
        }
    }

    struct CameraZoomPlugin;
    impl ExpressionPlugin for CameraZoomPlugin {
        fn name(&self) -> &'static str {
            "acme:cam-zoom"
        }
        fn overloads(&self) -> Vec<ExprOverloadDesc> {
            vec![
                ExprOverloadDesc::new(ExprParams::Fixed(vec![]), ExprType::Number)
                    .with_capabilities(ExprCapabilities::CAMERA),
            ]
        }
        fn evaluate(&self, _: usize, _: &[ExprArg<'_>], cx: &ExprEvalCx<'_>) -> Result<ExprValue, String> {
            let camera = cx.camera.ok_or("missing camera")?;
            if cx.tile.is_some() {
                return Err("received undeclared tile context".into());
            }
            Ok(ExprValue::Number(camera.zoom))
        }
    }

    #[test]
    fn callback_context_is_gated_by_overload_capabilities() {
        let mut builder = RegistryBuilder::new();
        builder.add_expression_plugin(UndelaredContextProbe).unwrap();
        builder.add_expression_plugin(CameraZoomPlugin).unwrap();
        let registry = builder.build();

        let json = serde_json::json!(["acme:context-probe", ["acme:cam-zoom"]]);
        let mut ctx = ParsingContext::new(registry.functions());
        let expr = ctx.parse_expression(&Convertible::from(&json), None).unwrap();

        let camera = CameraContext { zoom: 11.5, ..CameraContext::default() };
        let tile = CanonicalTileID::new(5, 3, 2);
        let eval_cx = EvaluationContext::default().with_camera(Some(camera)).with_canonical_tile_id(Some(&tile));
        assert_eq!(expr.evaluate(&eval_cx).unwrap(), Value::Number(12.5));
    }
}
