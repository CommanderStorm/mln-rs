use super::parse_expression;
use crate::conversion::Convertible;
use crate::expression::{Functions, is_expression};

#[test]
fn every_operator_of_the_style_spec_is_an_expression() {
    // The style spec copy that style-codegen generates from, which lies outside
    // this package, so the test carries it rather than reading it where it runs.
    let text = include_str!("../../../../../../tools/style-codegen/v8.json");
    let spec: serde_json::Value = serde_json::from_str(text).unwrap();
    let operators = spec["expression_name"]["values"].as_object().expect("expression_name.values");
    // The camera's pitch and bearing in symbol filters, which mln-rs doesn't
    // parse yet.
    let unsupported = ["pitch", "bearing"];
    for name in operators.keys().filter(|name| !unsupported.contains(&name.as_str())) {
        let document = serde_json::json!([name]);
        assert!(is_expression(&Convertible::from(&document), &Functions::with_builtins()), "{name}");
    }
}

/// Forms the style spec doesn't define are parse errors, and a global
/// state's name is a string literal, not an expression that makes one.
#[test]
fn forms_outside_the_spec_fail_to_parse() {
    for document in [
        serde_json::json!(["image", "a", "b"]),
        serde_json::json!(["array", "image", ["literal", []]]),
        serde_json::json!(["global-state", ["literal", "a"]]),
        serde_json::json!(["global-state", ["get", "key"]]),
    ] {
        assert!(parse_expression(&document).is_err(), "{document}");
    }
}

/// Parsing folds an expression to a literal when nothing it reads can change
/// between evaluations.
#[test]
fn constant_expressions_fold_to_literals() {
    for (document, folds) in [
        (serde_json::json!(["+", 1, ["*", 2, 3]]), true),
        (serde_json::json!(["semiliteral", [1, ["+", 2, 3]]]), true),
        (serde_json::json!(["global-state", "showLabels"]), false),
        (serde_json::json!(["resolved-locale", ["collator", {"locale": "de"}]]), false),
        (serde_json::json!(["image", "airport-11"]), false),
    ] {
        let expression = parse_expression(&document).unwrap();
        assert_eq!(expression.literal_value().is_some(), folds, "{document}");
    }
}
