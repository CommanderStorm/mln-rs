use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::PropertyEvaluationParameters;
use crate::collections::VecSet;
use crate::conversion::{Convertible, Error};
use crate::expression::functions::{
    DynamicEvaluator, DynamicOverload, Eval, Functions, OverloadSpec, Params, RegisterError, Role,
    register_builtin_functions,
};
use crate::expression::parse::ParsingContext;
use crate::expression::type_::Type;
use crate::expression::value::Value;
use crate::expression::{
    CameraContext, Dependency, EvalResult, EvaluationContext, EvaluationResult, Expr, collect_host_function_refs,
    feature_property_keys,
};
use crate::filter::convert_filter;
use crate::property::evaluated::Evaluated;
use crate::property::table::PropertyInfo;
use crate::property::value::{PropertyValue, StyleValue};

fn twice(args: &[Expr], cx: &EvaluationContext<'_>) -> EvalResult<f64> {
    Ok(2.0 * args[0].eval_num(cx)?)
}

fn spec(params: Params, role: Role) -> OverloadSpec {
    OverloadSpec { result: Type::Number, params, dependencies: Dependency::NONE, role, eval: Eval::Number(twice) }
}

fn parse(functions: &Arc<Functions>, json: &str) -> Result<Expr, String> {
    let document: serde_json::Value = serde_json::from_str(json).unwrap();
    let mut ctx = ParsingContext::new(functions);
    ctx.parse_expression(&Convertible::from(&document), None).ok_or_else(|| ctx.combined_errors())
}

#[test]
fn a_registered_function_parses_and_evaluates() {
    let mut functions = Functions::new();
    functions.add("twice", vec![spec(Params::Fixed(vec![Type::Number]), Role::Plain)]).unwrap();
    let functions = Arc::new(functions);

    let expression = parse(&functions, r#"["twice", ["get", "x"]]"#);
    assert!(expression.is_err(), "\"get\" isn't registered");

    let expression = parse(&functions, r#"["twice", ["number", 3]]"#).unwrap();
    assert_eq!(expression.literal_value(), Some(&Value::Number(6.0)), "constant calls fold");
}

#[test]
fn names_resolve_against_the_context_s_functions() {
    let functions = Arc::new(Functions::new());
    let error = parse(&functions, r#"["zoom"]"#).unwrap_err();
    assert!(error.contains(r#"Unknown expression "zoom""#), "{error}");
    assert!(parse(&Functions::with_builtins(), r#"["+", 1, ["zoom"]]"#).is_ok());
}

#[test]
fn add_refuses_what_parsing_couldn_t_resolve() {
    let fixed = || spec(Params::Fixed(vec![Type::Number]), Role::Plain);
    let mut functions = Functions::new();
    functions.add("twice", vec![fixed()]).unwrap();
    assert_eq!(functions.add("twice", vec![fixed()]), Err(RegisterError::Duplicate("twice".into())));
    assert_eq!(functions.add("let", vec![fixed()]), Err(RegisterError::SpecialForm("let".into())));
    assert_eq!(functions.add("none", vec![]), Err(RegisterError::OverloadCount("none".into())));
    let varargs = spec(Params::Varargs(Type::Number), Role::Plain);
    assert_eq!(functions.add("two", vec![fixed(), varargs]), Err(RegisterError::AmbiguousArity("two".into())));
    let mismatch = OverloadSpec { result: Type::String, ..fixed() };
    assert_eq!(functions.add("mismatch", vec![mismatch]), Err(RegisterError::EvalMismatch("mismatch".into())));
    functions.add("level", vec![spec(Params::Fixed(vec![]), Role::Zoom)]).unwrap();
    let zoom = spec(Params::Fixed(vec![]), Role::Zoom);
    assert_eq!(functions.add("zoom", vec![zoom]), Err(RegisterError::RoleTaken("zoom".into())));
}

#[test]
fn the_builtins_register_once() {
    let mut functions = Functions::new();
    assert_eq!(register_builtin_functions(&mut functions), Ok(()));
    assert!(matches!(register_builtin_functions(&mut functions), Err(RegisterError::Duplicate(_))));
    let overloads = functions.get("-").unwrap().overloads();
    assert_eq!(overloads.len(), 2, "binary minus, then negation");
}

#[test]
fn a_compound_expression_crosses_by_name() {
    let functions = Functions::with_builtins();
    let expression = parse(&functions, r#"["-", ["get", "x"]]"#).unwrap();
    let encoded = mln_wire::to_vec(&expression).unwrap();

    let decoded: Expr = mln_wire::from_slice_in(&encoded, &*functions).unwrap();
    assert_eq!(decoded, expression);
    assert_eq!(decoded.dependencies(), expression.dependencies());

    assert!(mln_wire::from_slice::<Expr>(&encoded).is_err(), "no functions to resolve against");
    assert!(mln_wire::from_slice_in::<Expr>(&encoded, &Functions::new()).is_err());
}

#[derive(Debug)]
struct ScaleBy(Arc<AtomicU64>);

impl DynamicEvaluator for ScaleBy {
    fn evaluate(&self, args: &[Expr], cx: &EvaluationContext<'_>) -> EvaluationResult {
        let factor = f64::from_bits(self.0.load(Ordering::Relaxed));
        Ok(Value::Number(args[0].eval_num(cx)? * factor))
    }
}

#[derive(Debug)]
struct ReadPitch;

impl DynamicEvaluator for ReadPitch {
    fn evaluate(&self, _args: &[Expr], cx: &EvaluationContext<'_>) -> EvaluationResult {
        let pitch = cx.camera.map_or(0.0, |c| c.pitch);
        Ok(Value::Number(pitch))
    }
}

#[derive(Debug)]
struct ReadTileZ;

impl DynamicEvaluator for ReadTileZ {
    fn evaluate(&self, _args: &[Expr], cx: &EvaluationContext<'_>) -> EvaluationResult {
        let z = cx.canonical.map_or(-1.0, |t| f64::from(t.z));
        Ok(Value::Number(z))
    }
}

#[derive(Debug)]
struct WrongReturnType;

impl DynamicEvaluator for WrongReturnType {
    fn evaluate(&self, _args: &[Expr], _cx: &EvaluationContext<'_>) -> EvaluationResult {
        Ok(Value::String("not a number".to_owned()))
    }
}

fn functions_with_dynamic_extensions(scale_bits: Arc<AtomicU64>) -> Arc<Functions> {
    let mut functions = Functions::new();
    register_builtin_functions(&mut functions).unwrap();
    functions
        .add_dynamic(
            "test:pure-scale",
            vec![DynamicOverload {
                result: Type::Number,
                params: Params::Fixed(vec![Type::Number]),
                dependencies: Dependency::NONE,
                eval: Arc::new(ScaleBy(Arc::new(AtomicU64::new(3.0_f64.to_bits())))),
            }],
        )
        .unwrap();
    functions
        .add_dynamic(
            "test:host-scale",
            vec![DynamicOverload {
                result: Type::Number,
                params: Params::Fixed(vec![Type::Number]),
                dependencies: Dependency::HOST,
                eval: Arc::new(ScaleBy(scale_bits)),
            }],
        )
        .unwrap();
    functions
        .add_dynamic(
            "test:pitch",
            vec![DynamicOverload {
                result: Type::Number,
                params: Params::Fixed(vec![]),
                dependencies: Dependency::CAMERA,
                eval: Arc::new(ReadPitch),
            }],
        )
        .unwrap();
    functions
        .add_dynamic(
            "test:tile-z",
            vec![DynamicOverload {
                result: Type::Number,
                params: Params::Fixed(vec![]),
                dependencies: Dependency::TILE,
                eval: Arc::new(ReadTileZ),
            }],
        )
        .unwrap();
    functions
        .add_dynamic(
            "test:bad-return",
            vec![DynamicOverload {
                result: Type::Number,
                params: Params::Fixed(vec![]),
                dependencies: Dependency::HOST,
                eval: Arc::new(WrongReturnType),
            }],
        )
        .unwrap();
    Arc::new(functions)
}

#[test]
fn add_dynamic_validates_name_and_dependencies() {
    let mut functions = Functions::new();
    let eval: Arc<dyn DynamicEvaluator> = Arc::new(ReadPitch);
    let make = |deps: Dependency| {
        vec![DynamicOverload {
            result: Type::Number,
            params: Params::Fixed(vec![]),
            dependencies: deps,
            eval: Arc::clone(&eval),
        }]
    };
    assert_eq!(functions.add_dynamic("", make(Dependency::NONE)), Err(RegisterError::EmptyFunctionName));
    assert_eq!(
        functions.add_dynamic("test:bad-dep", make(Dependency::ZOOM)),
        Err(RegisterError::InvalidDependencies("test:bad-dep".into(), Dependency::ZOOM))
    );
    assert_eq!(
        functions.add_dynamic("test:bad-dep2", make(Dependency::GLOBAL_STATE)),
        Err(RegisterError::InvalidDependencies("test:bad-dep2".into(), Dependency::GLOBAL_STATE))
    );
    assert_eq!(functions.add_dynamic("test:ok", make(Dependency::CAMERA | Dependency::HOST)), Ok(()));
    assert!(functions.contains("test:ok"));
}

#[test]
fn dynamic_functions_fold_evaluate_validate_return_type_and_preserve_filter_groups() {
    let scale = Arc::new(AtomicU64::new(2.0_f64.to_bits()));
    let functions = functions_with_dynamic_extensions(Arc::clone(&scale));

    // Pure dynamic function folds when arguments are constant.
    let folded = parse(&functions, r#"["test:pure-scale", 4]"#).unwrap();
    assert_eq!(folded.literal_value(), Some(&Value::Number(12.0)));

    // Pure dynamic function over feature property preserves feature_property_keys grouping.
    let grouped = parse(&functions, r#"["==", ["test:pure-scale", ["get", "rank"]], 12]"#).unwrap();
    assert_eq!(feature_property_keys(&grouped), Some(vec!["rank".to_owned()]));

    // HOST dynamic function does NOT constant-fold, tracks refs, and sees updated host state.
    let host_expr = parse(&functions, r#"["test:host-scale", 5]"#).unwrap();
    assert!(host_expr.literal_value().is_none());
    assert!(host_expr.has(Dependency::HOST));
    let mut host_refs = VecSet::new();
    collect_host_function_refs(&host_expr, &mut host_refs);
    assert_eq!(host_refs.iter().map(String::as_str).collect::<Vec<_>>(), ["test:host-scale"]);
    assert_eq!(host_expr.eval_num(&EvaluationContext::default()), Ok(10.0));
    scale.store(3.5_f64.to_bits(), Ordering::Relaxed);
    assert_eq!(host_expr.eval_num(&EvaluationContext::default()), Ok(17.5));

    // Wire round-trip resolves dynamic function by name and overload index.
    let encoded = mln_wire::to_vec(&host_expr).unwrap();
    let decoded: Expr = mln_wire::from_slice_in(&encoded, &*functions).unwrap();
    assert_eq!(decoded.eval_num(&EvaluationContext::default()), Ok(17.5));

    // CAMERA dynamic function reads CameraContext.
    let cam_expr = parse(&functions, r#"["test:pitch"]"#).unwrap();
    assert!(cam_expr.literal_value().is_none());
    let cx = EvaluationContext::default().with_camera(Some(CameraContext { pitch: 42.5, ..CameraContext::default() }));
    assert_eq!(cam_expr.eval_num(&cx), Ok(42.5));

    // Runtime return type mismatch is caught as an EvaluationError.
    let bad_expr = parse(&functions, r#"["test:bad-return"]"#).unwrap();
    let err = bad_expr.eval_num(&EvaluationContext::default()).unwrap_err();
    assert!(err.message().contains("Expected value to be of type number"), "{}", err.message());
}

#[test]
fn camera_and_tile_dependencies_enforce_property_and_filter_placement_rules() {
    let functions = functions_with_dynamic_extensions(Arc::new(AtomicU64::new(1.0_f64.to_bits())));
    let pitch_json: serde_json::Value = serde_json::from_str(r#"["test:pitch"]"#).unwrap();
    let pitch_data_json: serde_json::Value = serde_json::from_str(r#"["+", ["test:pitch"], ["get", "x"]]"#).unwrap();
    let host_json: serde_json::Value = serde_json::from_str(r#"["test:host-scale", 2]"#).unwrap();
    let tile_json: serde_json::Value = serde_json::from_str(r#"["test:tile-z"]"#).unwrap();

    let paint = PropertyInfo::paint("fill-opacity");
    let paint_dd = PropertyInfo::paint("circle-radius").data_driven();
    let paint_cf = PropertyInfo::paint("line-dasharray").cross_faded();
    let layout = PropertyInfo::layout("text-size").data_driven();

    // CAMERA allowed in non-data-driven, non-cross-faded paint properties.
    assert!(PropertyValue::<f32>::convert(&Convertible::from(&pitch_json), &paint, &functions).is_ok());
    assert!(PropertyValue::<f32>::convert(&Convertible::from(&pitch_json), &paint_dd, &functions).is_ok());
    // CAMERA rejected when combined with feature data, in layout, in cross-faded paint, and in filters.
    assert!(PropertyValue::<f32>::convert(&Convertible::from(&pitch_data_json), &paint_dd, &functions).is_err());
    assert!(PropertyValue::<f32>::convert(&Convertible::from(&pitch_json), &layout, &functions).is_err());
    assert!(PropertyValue::<f32>::convert(&Convertible::from(&pitch_json), &paint_cf, &functions).is_err());
    let filter_pitch: serde_json::Value = serde_json::from_str(r#"[">", ["test:pitch"], 30]"#).unwrap();
    let mut err = Error::default();
    assert!(convert_filter(&Convertible::from(&filter_pitch), &functions, &mut err).is_none());

    // HOST allowed everywhere (paint, layout, filters).
    assert!(PropertyValue::<f32>::convert(&Convertible::from(&host_json), &paint, &functions).is_ok());
    assert!(PropertyValue::<f32>::convert(&Convertible::from(&host_json), &layout, &functions).is_ok());
    let filter_host: serde_json::Value = serde_json::from_str(r#"[">", ["test:host-scale", 1], 0]"#).unwrap();
    assert!(convert_filter(&Convertible::from(&filter_host), &functions, &mut err).is_some());

    // TILE allowed in layout and data-driven paint, rejected in non-data-driven paint.
    let tile_layout = PropertyValue::<f32>::convert(&Convertible::from(&tile_json), &layout, &functions).unwrap();
    let mut tile_params = PropertyEvaluationParameters::new(5.0);
    tile_params.canonical = Some(crate::tile_id::CanonicalTileID::new(7, 1, 2));
    let evaluated_layout = Evaluated::plain(&tile_layout, &tile_params, 0.0);
    assert_eq!(evaluated_layout.constant(), Some(7.0));
    assert!(matches!(
        Evaluated::plain(&tile_layout, &PropertyEvaluationParameters::new(5.0), 0.0),
        Evaluated::PerFeature { .. }
    ));
    let tile_paint = PropertyValue::<f32>::convert(&Convertible::from(&tile_json), &paint_dd, &functions).unwrap();
    assert!(tile_paint.is_data_driven(), "TILE paint expressions must be classified as data-driven");
    let evaluated_cf = Evaluated::cross_faded_or_per_feature(&tile_paint, &PropertyEvaluationParameters::new(5.0), 0.0);
    assert!(
        matches!(evaluated_cf, Evaluated::PerFeature { .. }),
        "TILE expressions in cross-faded data-driven properties must defer to PerFeature"
    );
    assert!(PropertyValue::<f32>::convert(&Convertible::from(&tile_json), &paint, &functions).is_err());

    // CAMERA combined with deferred dependencies (TILE or ELEVATION) must be rejected.
    let cam_tile_json: serde_json::Value = serde_json::from_str(r#"["+", ["test:pitch"], ["test:tile-z"]]"#).unwrap();
    assert!(PropertyValue::<f32>::convert(&Convertible::from(&cam_tile_json), &paint_dd, &functions).is_err());
    let paint_elev = PropertyInfo::paint("fill-extrusion-height").data_driven().elevation();
    let cam_elev_json: serde_json::Value = serde_json::from_str(r#"["+", ["test:pitch"], ["elevation"]]"#).unwrap();
    assert!(PropertyValue::<f32>::convert(&Convertible::from(&cam_elev_json), &paint_elev, &functions).is_err());
}

#[test]
fn builtin_pitch_and_bearing_read_camera_context_and_respect_camera_placement() {
    let functions = Functions::with_builtins();
    let pitch = parse(&functions, r#"["pitch"]"#).unwrap();
    let bearing = parse(&functions, r#"["bearing"]"#).unwrap();

    assert_eq!(pitch.dependencies(), Dependency::CAMERA);
    assert_eq!(bearing.dependencies(), Dependency::CAMERA);
    assert!(pitch.literal_value().is_none());
    assert!(bearing.literal_value().is_none());

    // Without camera context, both default to 0.0 per the style spec.
    assert_eq!(pitch.eval_num(&EvaluationContext::default()), Ok(0.0));
    assert_eq!(bearing.eval_num(&EvaluationContext::default()), Ok(0.0));

    let cam = CameraContext { pitch: 45.0, bearing: -135.0, ..CameraContext::default() };
    let cx = EvaluationContext::default().with_camera(Some(cam));
    assert_eq!(pitch.eval_num(&cx), Ok(45.0));
    assert_eq!(bearing.eval_num(&cx), Ok(-135.0));

    // Allowed in feature-constant paint (including interpolate curves over pitch/bearing),
    // rejected in layout and layer filters.
    let paint = PropertyInfo::paint("fill-opacity");
    let layout = PropertyInfo::layout("text-size");
    let interp = serde_json::json!(["interpolate", ["linear"], ["pitch"], 0, 1, 60, 0]);
    assert!(PropertyValue::<f32>::convert(&Convertible::from(&interp), &paint, &functions).is_ok());
    assert!(PropertyValue::<f32>::convert(&Convertible::from(&interp), &layout, &functions).is_err());
    let mut err = Error::default();
    let filter_bearing = serde_json::json!(["<", ["abs", ["bearing"]], 90]);
    assert!(convert_filter(&Convertible::from(&filter_bearing), &functions, &mut err).is_none());
}
