use super::parse_expression;
use crate::expression::value::Value;
use crate::expression::{EvaluationContext, GlobalStateMap, evaluate_feature_with_context};
use crate::feature::{Feature, FeatureState, Value as FeatureValue};
use crate::font_face::{FontFace, FontFaces};
use crate::tile_id::CanonicalTileID;

#[test]
fn is_supported_script_accepts_scripts_that_font_faces_cover() {
    // The text comes from the global state, as it would from a feature: a
    // literal argument folds at parse time, without font faces.
    let expression =
        parse_expression(&serde_json::json!(["is-supported-script", ["to-string", ["global-state", "text"]]])).unwrap();
    let evaluate = |text: &str, font_faces: Option<&FontFaces>| {
        let state: GlobalStateMap = [("text".to_owned(), FeatureValue::String(text.to_owned()))].into_iter().collect();
        let context = EvaluationContext::default().with_font_faces(font_faces).with_global_state(Some(&state));
        expression.evaluate(&context) == Ok(Value::Bool(true))
    };
    let myanmar = vec![FontFace {
        name: "Noto Sans Regular".to_owned(),
        url: "myanmar.ttf".to_owned(),
        ranges: vec![(0x1000, 0x109F)],
    }];

    assert!(!evaluate("မြန်မာ", None));
    assert!(evaluate("မြန်မာ", Some(&myanmar)));
    assert!(!evaluate("देवनागरी", Some(&myanmar)));
    assert!(evaluate("Yangon", Some(&myanmar)));
}

#[test]
fn evaluate_feature_with_context_uses_every_input() {
    let mut feature = Feature::new(geo_types::Point::new(2.0, 2.0));
    feature.properties.insert("name".to_owned(), FeatureValue::String("a".to_owned()));
    let feature_state: FeatureState = [("hover".to_owned(), FeatureValue::Bool(true))].into_iter().collect();
    let global_state: GlobalStateMap =
        [("mode".to_owned(), FeatureValue::String("dark".to_owned()))].into_iter().collect();
    let canonical = CanonicalTileID::new(0, 0, 0);
    let params = EvaluationContext::new(3.0)
        .with_feature_state(Some(&feature_state))
        .with_global_state(Some(&global_state))
        .with_elevation(10.0);

    let all = parse_expression(&serde_json::json!([
        "all",
        ["==", ["get", "name"], "a"],
        ["==", ["feature-state", "hover"], true],
        ["==", ["global-state", "mode"], "dark"],
        ["==", ["zoom"], 3],
        ["==", ["elevation"], 10],
    ]))
    .unwrap();
    assert_eq!(evaluate_feature_with_context(&all, &feature, params), Ok(Value::Bool(true)));

    let polygon = serde_json::json!({
        "type": "Polygon",
        "coordinates": [[[0, 0], [5, 0], [5, 5], [0, 5], [0, 0]]],
    });
    let within = parse_expression(&serde_json::json!(["within", polygon])).unwrap();
    assert_eq!(
        evaluate_feature_with_context(&within, &feature, params.with_canonical_tile_id(Some(&canonical))),
        Ok(Value::Bool(true))
    );
    // Without a canonical tile, the feature has no tile geometry to test.
    assert_eq!(evaluate_feature_with_context(&within, &feature, params), Ok(Value::Bool(false)));
}

/// `upcase` and `downcase` map case with Unicode's full, locale-independent
/// mappings.
#[test]
fn upcase_and_downcase_use_full_case_mapping() {
    for (operator, text, expected) in [
        ("upcase", "weißkopfseeadler", "WEISSKOPFSEEADLER"),
        ("upcase", "bênção ǆ", "BÊNÇÃO Ǆ"),
        ("upcase", "Ὀδυσσεύς", "ὈΔΥΣΣΕΎΣ"),
        ("downcase", "STRASSE AZƏRBAYCAN", "strasse azərbaycan"),
        // A capital sigma lowercases to the final form only at the end of a
        // word.
        ("downcase", "ὈΔΥΣΣΕΎΣ", "ὀδυσσεύς"),
        ("downcase", "Σ", "σ"),
    ] {
        let expression = parse_expression(&serde_json::json!([operator, text])).unwrap();
        assert_eq!(
            expression.evaluate(&EvaluationContext::default()),
            Ok(Value::String(expected.to_owned())),
            "{text}"
        );
    }
}

#[test]
fn typed_fast_paths_match_value_evaluation_across_feature_and_state() {
    let mut feature = Feature::new(geo_types::Point::new(0.0, 0.0));
    feature.properties.insert("class".to_owned(), FeatureValue::String("motorway".to_owned()));
    feature.properties.insert("rank".to_owned(), FeatureValue::Int(2));
    feature.properties.insert("bad_num".to_owned(), FeatureValue::String("nope".to_owned()));
    feature.properties.insert("flag".to_owned(), FeatureValue::Bool(true));

    let feature_state: FeatureState = [
        ("hover".to_owned(), FeatureValue::Bool(true)),
        ("weight".to_owned(), FeatureValue::Double(3.5)),
        ("tint".to_owned(), FeatureValue::String("#ff0000".to_owned())),
    ]
    .into_iter()
    .collect();
    let global_state: GlobalStateMap =
        [("prefix".to_owned(), FeatureValue::String("road:".to_owned()))].into_iter().collect();

    let params =
        EvaluationContext::new(14.0).with_feature_state(Some(&feature_state)).with_global_state(Some(&global_state));

    let cases = [
        (serde_json::json!(["in", ["get", "class"], ["literal", ["motorway", "trunk"]]]), Value::Bool(true)),
        (serde_json::json!(["in", ["get", "missing"], ["literal", ["motorway", null]]]), Value::Bool(true)),
        (serde_json::json!(["in", ["get", "missing"], "motorway"]), Value::Bool(false)),
        (serde_json::json!(["in", ["get", "class"], "my motorway"]), Value::Bool(true)),
        (serde_json::json!(["in", ["feature-state", "hover"], ["literal", [true, false]]]), Value::Bool(true)),
        (serde_json::json!(["typeof", ["get", "rank"]]), Value::String("number".to_owned())),
        (serde_json::json!(["typeof", ["feature-state", "hover"]]), Value::String("boolean".to_owned())),
        (serde_json::json!(["typeof", ["get", "missing"]]), Value::String("null".to_owned())),
        (
            serde_json::json!(["concat", ["global-state", "prefix"], ["get", "class"], "-", ["get", "rank"]]),
            Value::String("road:motorway-2".to_owned()),
        ),
        (serde_json::json!(["coalesce", ["get", "missing"], ["feature-state", "weight"], 0]), Value::Number(3.5)),
        (serde_json::json!(["to-number", ["get", "bad_num"], ["feature-state", "weight"], 0]), Value::Number(3.5)),
        (
            serde_json::json!(["to-color", ["get", "bad_num"], ["feature-state", "tint"], "#000000"]),
            Value::Color(crate::color::Color::parse("#ff0000").unwrap()),
        ),
        (serde_json::json!(["match", ["get", "rank"], 1, "one", 2, "two", "other"]), Value::String("two".to_owned())),
        (serde_json::json!(["number", ["get", "bad_num"], ["get", "rank"]]), Value::Number(2.0)),
    ];

    for (json, expected) in cases {
        let expr = parse_expression(&json).unwrap();
        let value_result = evaluate_feature_with_context(&expr, &feature, params);
        assert_eq!(value_result, Ok(expected.clone()), "{json}");
        let typed_result = crate::expression::with_geojson_feature(&feature, params, |cx| expr.evaluate_typed(cx));
        assert_eq!(typed_result, Ok(expected), "typed mismatch for {json}");
    }
}
