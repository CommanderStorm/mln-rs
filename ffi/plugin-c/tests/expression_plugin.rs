//! End-to-end validation of `mln_plugin::ExpressionPlugin` over the C Plugin
//! ABI (`mln_plugin_c::RegistryBuilder::register_expression`).

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use mln_plugin::{
    Color, ExprArg, ExprCapabilities, ExprEvalCx, ExprOverloadDesc, ExprParams, ExprType, ExprValue, ExpressionPlugin,
    Status,
};
use mln_plugin_c::RegistryBuilder;
use mln_style::conversion::Convertible;
use mln_style::expression::{CameraContext, EvaluationContext, ParsingContext, Value};
use mln_style::tile_id::CanonicalTileID;

struct ScalePlugin {
    calls: Arc<AtomicUsize>,
    dropped: Arc<AtomicBool>,
}

impl Drop for ScalePlugin {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

impl ExpressionPlugin for ScalePlugin {
    fn name(&self) -> &'static str {
        "acme:scale"
    }

    fn overloads(&self) -> Vec<ExprOverloadDesc> {
        vec![
            ExprOverloadDesc::new(ExprParams::Fixed(vec![ExprType::Number]), ExprType::Number),
            ExprOverloadDesc::new(ExprParams::Fixed(vec![ExprType::Number, ExprType::Number]), ExprType::Number),
        ]
    }

    fn evaluate(&self, overload_index: usize, args: &[ExprArg<'_>], _cx: &ExprEvalCx<'_>) -> Result<ExprValue, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        match (overload_index, args) {
            (0, [ExprArg::Number(x)]) => Ok(ExprValue::Number(x * 3.0)),
            (1, [ExprArg::Number(x), ExprArg::Number(factor)]) => Ok(ExprValue::Number(x * factor)),
            _ => Err("unexpected arguments".into()),
        }
    }
}

struct CameraTileJsonPlugin;

impl ExpressionPlugin for CameraTileJsonPlugin {
    fn name(&self) -> &'static str {
        "acme:inspect"
    }

    fn overloads(&self) -> Vec<ExprOverloadDesc> {
        vec![
            ExprOverloadDesc::new(
                ExprParams::Fixed(vec![ExprType::array(ExprType::Number), ExprType::Color]),
                ExprType::Object,
            )
            .with_capabilities(ExprCapabilities::CAMERA | ExprCapabilities::TILE),
        ]
    }

    fn evaluate(&self, _overload_index: usize, args: &[ExprArg<'_>], cx: &ExprEvalCx<'_>) -> Result<ExprValue, String> {
        let [ExprArg::ArrayJson(arr), ExprArg::Color(color)] = args else {
            return Err("unexpected args".into());
        };
        let pitch = cx.camera.ok_or("missing camera")?.pitch;
        let z = cx.tile.ok_or("missing tile")?.z;
        Ok(ExprValue::Json(format!(r#"{{"arr":{arr},"r":{:.1},"pitch":{pitch:.1},"z":{z}}}"#, color.r)))
    }
}

struct PanicPlugin;

impl ExpressionPlugin for PanicPlugin {
    fn name(&self) -> &'static str {
        "acme:panic"
    }

    fn overloads(&self) -> Vec<ExprOverloadDesc> {
        vec![
            ExprOverloadDesc::new(ExprParams::Fixed(vec![]), ExprType::Number)
                .with_capabilities(ExprCapabilities::HOST),
        ]
    }

    fn evaluate(&self, _: usize, _: &[ExprArg<'_>], _: &ExprEvalCx<'_>) -> Result<ExprValue, String> {
        panic!("boom across ffi");
    }
}

struct ColorEchoPlugin;

impl ExpressionPlugin for ColorEchoPlugin {
    fn name(&self) -> &'static str {
        "acme:tint"
    }

    fn overloads(&self) -> Vec<ExprOverloadDesc> {
        vec![ExprOverloadDesc::new(ExprParams::Fixed(vec![ExprType::Color]), ExprType::Color)]
    }

    fn evaluate(&self, _: usize, args: &[ExprArg<'_>], _: &ExprEvalCx<'_>) -> Result<ExprValue, String> {
        let [ExprArg::Color(c)] = args else {
            return Err("expected color".into());
        };
        Ok(ExprValue::Color(Color::rgba(c.r, c.g, c.b, c.a * 0.25)))
    }
}

struct EmptyFixedArray;

impl ExpressionPlugin for EmptyFixedArray {
    fn name(&self) -> &'static str {
        "acme:empty-fixed-array"
    }

    fn overloads(&self) -> Vec<ExprOverloadDesc> {
        vec![ExprOverloadDesc::new(ExprParams::Fixed(vec![ExprType::array_n(ExprType::Number, 0)]), ExprType::Number)]
    }

    fn evaluate(&self, _: usize, _: &[ExprArg<'_>], _: &ExprEvalCx<'_>) -> Result<ExprValue, String> {
        Ok(ExprValue::Number(0.0))
    }
}

#[test]
fn expression_plugins_round_trip_and_drop_cleanly_over_c_plugin_abi() {
    let calls = Arc::new(AtomicUsize::new(0));
    let dropped = Arc::new(AtomicBool::new(false));

    let mut builder = RegistryBuilder::new().expect("builder");
    builder.register_builtins().expect("builtins");
    builder
        .register_expression(ScalePlugin { calls: Arc::clone(&calls), dropped: Arc::clone(&dropped) })
        .expect("scale");
    builder.register_expression(CameraTileJsonPlugin).expect("inspect");
    builder.register_expression(PanicPlugin).expect("panic");
    builder.register_expression(ColorEchoPlugin).expect("tint");

    // Duplicate registration fails with AlreadyExists.
    let dup = builder.register_expression(ColorEchoPlugin).unwrap_err();
    assert_eq!(dup.status, Status::AlreadyExists);

    // Fixed zero-length array signature is rejected rather than silently widened.
    let bad_empty = builder.register_expression(EmptyFixedArray).unwrap_err();
    assert_eq!(bad_empty.status, Status::InvalidArgument);

    let registry = builder.build().expect("build");
    let extracted = maplibre_native_c::extract_registry(registry.raw()).expect("extract");
    {
        let engine_registry = extracted.registry();
        let functions = engine_registry.functions();

        // Pure function constant-folds once during parsing.
        let json = serde_json::json!(["acme:scale", 14]);
        let mut ctx = ParsingContext::new(functions);
        let expr = ctx.parse_expression(&Convertible::from(&json), None).expect("parse scale");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(expr.evaluate(&EvaluationContext::default()).expect("eval"), Value::Number(42.0));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Two-arg overload dispatch.
        let json = serde_json::json!(["acme:scale", 6, 7]);
        let mut ctx = ParsingContext::new(functions);
        let expr = ctx.parse_expression(&Convertible::from(&json), None).expect("parse scale 2");
        assert_eq!(expr.evaluate(&EvaluationContext::default()).expect("eval"), Value::Number(42.0));

        // Camera + tile + array JSON + color + object JSON result.
        let json = serde_json::json!(["acme:inspect", ["literal", [1, 2]], ["rgba", 255, 0, 0, 1]]);
        let mut ctx = ParsingContext::new(functions);
        let expr = ctx.parse_expression(&Convertible::from(&json), None).expect("parse inspect");
        let camera = CameraContext { pitch: 45.0, ..CameraContext::default() };
        let tile = CanonicalTileID::new(9, 10, 11);
        let out = expr
            .evaluate(&EvaluationContext::default().with_camera(Some(camera)).with_canonical_tile_id(Some(&tile)))
            .expect("eval inspect");
        assert_eq!(mln_style::expression::value::stringify(&out), r#"{"arr":[1,2],"pitch":45,"r":1,"z":9}"#);

        // Color return value.
        let json = serde_json::json!(["acme:tint", ["rgba", 0, 255, 0, 1]]);
        let mut ctx = ParsingContext::new(functions);
        let expr = ctx.parse_expression(&Convertible::from(&json), None).expect("parse tint");
        let Value::Color(c) = expr.evaluate(&EvaluationContext::default()).expect("eval tint") else {
            panic!("expected color");
        };
        assert!((c.straight_rgba()[1] - 1.0).abs() < 1e-5);
        assert!((c.straight_rgba()[3] - 0.25).abs() < 1e-5);

        // Panics inside the Rust plugin are caught at the FFI boundary and turned into evaluation errors.
        let json = serde_json::json!(["acme:panic"]);
        let mut ctx = ParsingContext::new(functions);
        let expr = ctx.parse_expression(&Convertible::from(&json), None).expect("parse panic");
        let err = expr.evaluate(&EvaluationContext::default()).unwrap_err();
        assert!(err.message().contains("panicked"), "unexpected error: {}", err.message());
    }

    assert!(!dropped.load(Ordering::SeqCst));
    drop(extracted);
    drop(registry);
    assert!(dropped.load(Ordering::SeqCst), "plugin user_data should drop once every owner drops");
}
