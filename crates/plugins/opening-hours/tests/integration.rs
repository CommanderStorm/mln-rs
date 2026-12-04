use std::sync::Arc;

use mln_engine::RegistryBuilder;
use mln_opening_hours::{IS_OPEN_NOW_EXPRESSION, IsOpenNowPlugin, OpeningHoursClock};
use mln_style::StyleValue as _;
use mln_style::conversion::Convertible;
use mln_style::expression::functions::register_builtin_functions;
use mln_style::expression::{EvaluationContext, Expr, Functions, ParsingContext, Value};
use mln_style::property::table::PropertyInfo;
use mln_style::property::value::PropertyValue;

/// 2026-06-08T10:30:00 (Monday 10:30 local time).
const MONDAY_10_30: i64 = 1_780_914_600;
/// 2026-06-08T21:00:00 (Monday 21:00 local time).
const MONDAY_21_00: i64 = 1_780_952_400;
/// 2026-06-14T10:30:00 (Sunday 10:30 local time).
const SUNDAY_10_30: i64 = 1_781_433_000;

fn parse(functions: &Arc<Functions>, json: &serde_json::Value) -> Expr {
    let mut ctx = ParsingContext::new(functions);
    ctx.parse_expression(&Convertible::from(json), None)
        .unwrap_or_else(|| panic!("failed to parse {json}: {}", ctx.combined_errors()))
}

#[test]
fn is_open_now_tracks_host_clock_and_errors_on_invalid_syntax() {
    let clock = OpeningHoursClock::new(MONDAY_10_30);
    let mut builder = RegistryBuilder::new();
    register_builtin_functions(builder.functions_mut()).expect("builtins");
    builder.add_expression_plugin(IsOpenNowPlugin::new(clock.clone())).expect("is-open-now");
    let registry = builder.build();
    let functions = registry.functions();

    let open_expr = parse(functions, &serde_json::json!([IS_OPEN_NOW_EXPRESSION, "Mo-Fr 09:00-17:00"]));
    assert!(open_expr.literal_value().is_none(), "HOST expression must not constant-fold");
    assert_eq!(open_expr.evaluate(&EvaluationContext::default()).expect("mon 10:30"), Value::Bool(true));

    clock.set_unix_seconds(MONDAY_21_00);
    assert_eq!(open_expr.evaluate(&EvaluationContext::default()).expect("mon 21:00"), Value::Bool(false));

    clock.set_unix_seconds(SUNDAY_10_30);
    assert_eq!(open_expr.evaluate(&EvaluationContext::default()).expect("sun 10:30"), Value::Bool(false));

    let always_open = parse(functions, &serde_json::json!([IS_OPEN_NOW_EXPRESSION, "24/7"]));
    assert_eq!(always_open.evaluate(&EvaluationContext::default()).expect("24/7"), Value::Bool(true));

    // Invalid OSM opening_hours syntax returns an evaluation error rather than panicking.
    let bad_oh = parse(functions, &serde_json::json!([IS_OPEN_NOW_EXPRESSION, "not valid hours ???"]));
    let err = bad_oh.evaluate(&EvaluationContext::default()).unwrap_err();
    assert!(err.message().contains("invalid opening_hours"), "unexpected error: {}", err.message());

    // HOST expressions are allowed in paint and layout and record host_function_refs.
    let paint = PropertyInfo::paint("circle-opacity");
    let host_prop_json = serde_json::json!(["case", [IS_OPEN_NOW_EXPRESSION, "Mo-Fr 09:00-17:00"], 1.0, 0.3]);
    let host_prop = PropertyValue::<f32>::convert(&Convertible::from(&host_prop_json), &paint, functions).unwrap();
    assert!(host_prop.host_function_refs().is_some_and(|refs| refs.contains(IS_OPEN_NOW_EXPRESSION)));
}
