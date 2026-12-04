use std::sync::Arc;

use mln_engine::RegistryBuilder;
use mln_regex::{REGEX_MATCH_EXPRESSION, REGEX_REPLACE_EXPRESSION, RegexCache, RegexMatchPlugin, RegexReplacePlugin};
use mln_style::conversion::Convertible;
use mln_style::expression::functions::register_builtin_functions;
use mln_style::expression::{EvaluationContext, Expr, Functions, ParsingContext, Value};

fn parse(functions: &Arc<Functions>, json: &serde_json::Value) -> Expr {
    let mut ctx = ParsingContext::new(functions);
    ctx.parse_expression(&Convertible::from(json), None)
        .unwrap_or_else(|| panic!("failed to parse {json}: {}", ctx.combined_errors()))
}

#[test]
fn regex_match_and_replace() {
    let mut builder = RegistryBuilder::new();
    register_builtin_functions(builder.functions_mut()).expect("builtins");
    let cache = RegexCache::new();
    builder.add_expression_plugin(RegexMatchPlugin::with_cache(cache.clone())).expect("regex-match");
    builder.add_expression_plugin(RegexReplacePlugin::with_cache(cache)).expect("regex-replace");
    let registry = builder.build();
    let functions = registry.functions();

    let matched = parse(functions, &serde_json::json!([REGEX_MATCH_EXPRESSION, "I-95 North", "^I-\\d+"]));
    assert!(matched.literal_value().is_some(), "pure expression should constant-fold");
    assert_eq!(matched.evaluate(&EvaluationContext::default()).expect("regex-match"), Value::Bool(true));

    let replaced =
        parse(functions, &serde_json::json!([REGEX_REPLACE_EXPRESSION, "Route 66 West", "Route (\\d+)", "US-$1"]));
    assert_eq!(
        replaced.evaluate(&EvaluationContext::default()).expect("regex-replace"),
        Value::String("US-66 West".into())
    );

    // Invalid regex surfaces as an evaluation error rather than panicking.
    let bad_re = parse(functions, &serde_json::json!([REGEX_MATCH_EXPRESSION, ["to-string", ["zoom"]], "[unclosed"]));
    let err = bad_re.evaluate(&EvaluationContext::new(10.0)).unwrap_err();
    assert!(err.message().contains("invalid regex"), "unexpected error: {}", err.message());
}
