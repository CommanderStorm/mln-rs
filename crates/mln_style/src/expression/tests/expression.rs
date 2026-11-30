use std::path::PathBuf;

use crate::conversion::Convertible;
use crate::expression::parse::ParsingContext;
use crate::expression::value::Value;
use crate::expression::{
    EvaluationContext, Expr, Functions, GlobalStateMap, dsl, evaluate_feature_with_context, is_expression,
};
use crate::feature::FeatureState;
use crate::font_face::{FontFace, FontFaces};
use crate::tile_id::CanonicalTileID;

/// A path relative to the C++ repository, in the copy of the files these
/// tests read (testdata/).
fn cpp_path(relative: &str) -> PathBuf {
    std::path::Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("testdata").join(relative)
}

fn read_file(relative: &str) -> String {
    let path = cpp_path(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

// gtest: Expression.IsExpression
#[test]
fn is_expression_() {
    // The style spec copy that style-codegen generates from, which lies outside
    // this package, so the test carries it rather than reading it where it runs.
    let text = include_str!("../../../../../tools/style-codegen/v8.json");
    let spec: serde_json::Value = serde_json::from_str(text).unwrap();
    let all_expressions = spec["expression_name"]["values"].as_object().expect("expression_name.values");
    // The camera's pitch and bearing in symbol filters, which mln-rs doesn't
    // parse yet.
    let unsupported = ["pitch", "bearing"];

    for name in all_expressions.keys().filter(|name| !unsupported.contains(&name.as_str())) {
        let document = serde_json::json!([name]);
        assert!(is_expression(&Convertible::from(&document), &Functions::with_builtins()), "{name}");
    }
}

/// `parse(filename, error)` of `ExpressionEquality`.
fn parse(filename: &str) -> Result<Expr, String> {
    let document: serde_json::Value = serde_json::from_str(&read_file(filename)).unwrap();
    let mut ctx = ParsingContext::new(&Functions::with_builtins());
    let parsed = ctx.parse_expression(&Convertible::from(&document), None);
    parsed.ok_or_else(|| {
        let errors = ctx.errors();
        if errors.is_empty() { "failed to parse".to_owned() } else { errors[0].message.clone() }
    })
}

/// The name of every `<name>.a.json` in the fixture directory.
fn populate_names() -> Vec<String> {
    let ending = ".a.json";
    let mut names: Vec<String> = std::fs::read_dir(cpp_path("test/fixtures/expression_equality"))
        .unwrap()
        .filter_map(|entry| {
            let name = entry.unwrap().file_name().into_string().unwrap();
            name.strip_suffix(ending).map(str::to_owned)
        })
        .collect();
    names.sort();
    names
}

/// One `ExpressionEqualityTest.ExpressionEquality` instance.
fn expression_equality_case(param: &str) -> Result<(), String> {
    let base = format!("test/fixtures/expression_equality/{param}");

    let expression_a1 = parse(&format!("{base}.a.json")).map_err(|e| format!("{param}: {e}"))?;
    let expression_a2 = parse(&format!("{base}.a.json")).map_err(|e| format!("{param}: {e}"))?;
    let expression_b = parse(&format!("{base}.b.json")).map_err(|e| format!("{param}: {e}"))?;

    if !(expression_a1 == expression_a2) {
        return Err(format!("{param}: a1 != a2"));
    }
    if expression_a1 == expression_b {
        return Err(format!("{param}: a1 == b"));
    }

    // Exercise the type-not-equal branches
    let other = if expression_b.literal_value().is_some() { dsl::id() } else { dsl::literal(Value::Number(0.0)) };
    if expression_b == other {
        return Err(format!("{param}: b == {}", other.operator()));
    }
    Ok(())
}

/// Runs the expression equality check over every fixture.
// gtest: ExpressionEqualityTest.ExpressionEquality
#[test]
fn expression_equality() {
    let names = populate_names();
    assert_ne!(names, Vec::<String>::new());
    let failures: Vec<String> = names.iter().filter_map(|name| expression_equality_case(name).err()).collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// gtest: Expression.IsSupportedScriptAcceptsScriptsThatFontFacesCover
#[test]
fn is_supported_script_accepts_scripts_that_font_faces_cover() {
    // Port-only: the text comes from the global state, as it would from a
    // feature, because a literal argument folds without font faces (see
    // REQUIRED_PROPS).
    let evaluate = |text: &str, font_faces: Option<&FontFaces>| {
        let document = serde_json::json!(["is-supported-script", ["to-string", ["global-state", "text"]]]);
        let mut ctx = ParsingContext::new(&Functions::with_builtins());
        let parsed = ctx.parse_expression(&Convertible::from(&document), None).expect("parsed");
        let state: GlobalStateMap =
            [("text".to_owned(), crate::feature::Value::String(text.to_owned()))].into_iter().collect();
        let context = EvaluationContext::default().with_font_faces(font_faces).with_global_state(Some(&state));
        parsed.evaluate(&context) == Ok(Value::Bool(true))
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

// Port-only: ffi patch 0050 adds `Expression::evaluate(feature, params)`
// without a gtest.
#[test]
fn evaluate_feature_with_context_uses_every_input() {
    let parse = |document: serde_json::Value| {
        let mut ctx = ParsingContext::new(&Functions::with_builtins());
        ctx.parse_expression(&Convertible::from(&document), None).expect("parsed")
    };
    let mut feature = crate::feature::Feature::new(geo_types::Point::new(2.0, 2.0));
    feature.properties.insert("name".to_owned(), crate::feature::Value::String("a".to_owned()));
    let feature_state: FeatureState = [("hover".to_owned(), crate::feature::Value::Bool(true))].into_iter().collect();
    let global_state: GlobalStateMap =
        [("mode".to_owned(), crate::feature::Value::String("dark".to_owned()))].into_iter().collect();
    let canonical = CanonicalTileID::new(0, 0, 0);
    let params = EvaluationContext::new(3.0)
        .with_feature_state(Some(&feature_state))
        .with_global_state(Some(&global_state))
        .with_elevation(10.0);

    let all = parse(serde_json::json!([
        "all",
        ["==", ["get", "name"], "a"],
        ["==", ["feature-state", "hover"], true],
        ["==", ["global-state", "mode"], "dark"],
        ["==", ["zoom"], 3],
        ["==", ["elevation"], 10],
    ]));
    assert_eq!(evaluate_feature_with_context(&all, &feature, params), Ok(Value::Bool(true)));

    let polygon = serde_json::json!({
        "type": "Polygon",
        "coordinates": [[[0, 0], [5, 0], [5, 5], [0, 5], [0, 0]]],
    });
    let within = parse(serde_json::json!(["within", polygon]));
    assert_eq!(
        evaluate_feature_with_context(&within, &feature, params.with_canonical_tile_id(Some(&canonical))),
        Ok(Value::Bool(true))
    );
    // Without a canonical tile, the feature has no tile geometry to test.
    assert_eq!(evaluate_feature_with_context(&within, &feature, params), Ok(Value::Bool(false)));
}

// `upcase` and `downcase` map case as JS's `toUpperCase` and `toLowerCase`
// do: Unicode's full, locale-independent mappings.
#[test]
fn upcase_and_downcase_use_full_case_mapping() {
    let evaluate = |op: &str, text: &str| {
        let document = serde_json::json!([op, text]);
        let mut ctx = ParsingContext::new(&Functions::with_builtins());
        let parsed = ctx.parse_expression(&Convertible::from(&document), None).expect("parsed");
        parsed.evaluate(&EvaluationContext::default())
    };
    let string = |s: &str| Ok(Value::String(s.to_owned()));

    assert_eq!(evaluate("upcase", "weißkopfseeadler"), string("WEISSKOPFSEEADLER"));
    assert_eq!(evaluate("upcase", "bênção ǆ"), string("BÊNÇÃO Ǆ"));
    assert_eq!(evaluate("upcase", "Ὀδυσσεύς"), string("ὈΔΥΣΣΕΎΣ"));
    assert_eq!(evaluate("downcase", "STRASSE AZƏRBAYCAN"), string("strasse azərbaycan"));
    // A capital sigma lowercases to the final form only at the end of a word.
    assert_eq!(evaluate("downcase", "ὈΔΥΣΣΕΎΣ"), string("ὀδυσσεύς"));
    assert_eq!(evaluate("downcase", "Σ"), string("σ"));
}

/// Forms the style spec doesn't define are parse errors.
#[test]
fn non_spec_forms_fail_to_parse() {
    for json in [r#"["image", "a", "b"]"#, r#"["array", "image", ["literal", []]]"#] {
        let document: serde_json::Value = serde_json::from_str(json).unwrap();
        assert!(
            ParsingContext::new(&Functions::with_builtins())
                .parse_expression(&Convertible::from(&document), None)
                .is_none(),
            "{json}"
        );
    }
}

#[test]
fn dsl_interpolate_rejects_a_non_number_input() {
    let stops = vec![(0.0, dsl::literal(Value::Number(1.0)))];
    assert!(dsl::interpolate(dsl::linear(), dsl::literal_str("x"), stops).is_none());
}
