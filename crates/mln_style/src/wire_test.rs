//! Layers cross to a tile worker and serialize to style JSON that converts
//! back. tools/render-test's `layer_round_trip` test sends every layer of the
//! render and query suites; these are the layers those suites lack.

use std::path::Path;

use super::*;
use crate::conversion::{Convertible, Error, value_to_json};
use crate::expression::{Functions, ParsingContext};
use crate::feature::Value;
use crate::layer::{Layer, convert_layer};
use crate::layers::FillExtrusion;
use crate::tests::util::{parse_json, style_of};

fn convert(json: &serde_json::Value) -> Layer {
    let mut error = Error::default();
    convert_layer(&StyleRegistry::with_builtins(), &Convertible::from(json), &mut error)
        .unwrap_or_else(|| panic!("{json}: {}", error.message))
}

#[derive(mln_wire::Wire)]
struct Crossing(#[wire(with = "shared::ByKey::<SharedLayer>")] Arc<dyn ErasedLayerStyle>);

/// The layer's serialized value, after checking that its style data crosses
/// to one that encodes the same, and that the value converts back to a layer
/// that serializes the same.
fn round_trip(layer: &Layer) -> Value {
    let serialized = layer.serialize();
    let encoded = mln_wire::to_vec(&Crossing(Arc::clone(layer.style()))).unwrap();
    let decoded: Crossing = mln_wire::from_slice_in(&encoded, &*StyleRegistry::with_builtins())
        .unwrap_or_else(|e| panic!("{serialized:?} doesn't cross: {e}"));
    assert_eq!(mln_wire::to_vec(&decoded).unwrap(), encoded, "{serialized:?}");
    let again = convert(&value_to_json(&serialized)).serialize();
    // NaN is no value in JSON, so a NaN serializes to null, which converts
    // back to no value.
    if !format!("{serialized:?}").contains("NaN") {
        assert_eq!(serialized, again, "{serialized:?}");
    }
    serialized
}

fn layer(kind: &str, section: &str, properties: &str) -> Layer {
    convert(&parse_json(&format!(
        r#"{{"id": "l", "type": "{kind}", "source": "s", "source-layer": "sl", "{section}": {properties}}}"#
    )))
}

fn property(serialized: &Value, section: &str, name: &str) -> serde_json::Value {
    let Value::Object(layer) = serialized else { panic!("not an object") };
    let Some(Value::Object(properties)) = layer.get(section) else { panic!("no {section}") };
    value_to_json(properties.get(name).unwrap_or_else(|| panic!("no {name}")))
}

/// Legacy functions, NaN and images serialize to the expressions they
/// convert to.
#[test]
fn edge_cases_serialize_to_what_they_convert_to() {
    for (kind, section, properties, name, expected) in [
        (
            "line",
            "paint",
            r#"{"line-width": {"property": "class", "type": "categorical", "stops": [["path", 1], ["service", 3]]}}"#,
            "line-width",
            r#"["match", ["get", "class"], "path", 1.0, "service", 3.0, ["error", "replaced with default"]]"#,
        ),
        (
            "circle",
            "paint",
            r#"{"circle-color": {"type": "interval", "property": "p", "stops": [[0, "blue"]]}}"#,
            "circle-color",
            r#"["step", ["number", ["get", "p"]], ["rgba", 0.0, 0.0, 255.0, 1.0], 0.0, ["rgba", 0.0, 0.0, 255.0, 1.0]]"#,
        ),
        // The first stop's output is the base output.
        (
            "symbol",
            "layout",
            r#"{"text-field": {"type": "categorical", "property": "foo",
                "stops": [[{"value": "bar", "zoom": 0}, "xxx"], [{"value": "bar", "zoom": 2}, "XXX"]]}}"#,
            "text-field",
            r#"["step", ["zoom"],
                ["match", ["get", "foo"], "bar", ["format", "xxx", {}], ["error", "replaced with default"]],
                2.0, ["match", ["get", "foo"], "bar", ["format", "XXX", {}], ["error", "replaced with default"]]]"#,
        ),
        // A literal image becomes its name.
        (
            "fill-extrusion",
            "paint",
            r#"{"fill-extrusion-pattern": {"stops": [[0, "a"], [19, "b"]]}}"#,
            "fill-extrusion-pattern",
            r#"["step", ["zoom"], "a", 19.0, "b"]"#,
        ),
        ("fill", "paint", r#"{"fill-pattern": ["get", "pattern"]}"#, "fill-pattern", r#"["get", "pattern"]"#),
        // JSON has no NaN.
        ("symbol", "layout", r#"{"text-size": ["sqrt", -1]}"#, "text-size", "null"),
    ] {
        let serialized = round_trip(&layer(kind, section, properties));
        assert_eq!(parse_json(expected), property(&serialized, section, name), "{properties}");
    }
}

/// An image that a zoom function names converts back to a runtime constant,
/// as the literal was.
#[test]
fn a_named_image_converts_back_to_a_runtime_constant() {
    let runtime_constant = |layer: &Layer| {
        let pattern = &style_of::<FillExtrusion>(layer).paint.fill_extrusion_pattern.value;
        pattern.as_expression().unwrap().is_runtime_constant()
    };
    let extrusion = layer("fill-extrusion", "paint", r#"{"fill-extrusion-pattern": {"stops": [[0, "a"], [19, "b"]]}}"#);
    assert!(runtime_constant(&extrusion));
    assert!(runtime_constant(&convert(&value_to_json(&round_trip(&extrusion)))));
}

/// A filter cleared to null crosses.
#[test]
fn a_cleared_filter_crosses() {
    let mut fill = layer("fill", "paint", "{}");
    let mut error = Error::default();
    let filter =
        crate::filter::convert_filter(&Convertible::from(&Value::Null), &Functions::with_builtins(), &mut error)
            .unwrap_or_else(|| panic!("{}", error.message));
    fill.set_filter(&filter);
    round_trip(&fill);
}

/// Every layer of the style parser's fixtures that converts crosses.
#[test]
fn the_style_parser_fixtures_layers_cross() {
    let dir = Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("testdata/style_parser");
    let mut count = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if !path.to_string_lossy().ends_with(".style.json") {
            continue;
        }
        let Ok(style) = serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&path).unwrap()) else {
            continue;
        };
        for json in style.get("layers").and_then(|layers| layers.as_array()).into_iter().flatten() {
            if let Some(layer) =
                convert_layer(&StyleRegistry::with_builtins(), &Convertible::from(json), &mut Error::default())
            {
                round_trip(&layer);
                count += 1;
            }
        }
    }
    assert!(count > 10, "only {count} layers");
}

/// Each kind of expression node crosses to the same expression, with the
/// same dependencies.
#[test]
fn expressions_cross_as_their_nodes() {
    let polygon = r#"{"type": "Polygon", "coordinates": [[[0, 0], [1, 0], [1, 1], [0, 0]]]}"#;
    let expressions = [
        r#"["get", "a"]"#.to_owned(),
        r#"["get", "a", ["literal", {"a": 1}]]"#.to_owned(),
        r#"["feature-state", "hover"]"#.to_owned(),
        r#"["interpolate", ["cubic-bezier", 0.1, 0, 0.9, 1], ["zoom"], 0, 1, 10, ["get", "a"]]"#.to_owned(),
        r#"["let", "x", ["get", "a"], ["*", ["var", "x"], 2]]"#.to_owned(),
        r#"["match", ["get", "k"], ["a", "b"], 1, "c", 2, 0]"#.to_owned(),
        r#"["==", ["get", "s"], "x", ["collator", {"case-sensitive": false}]]"#.to_owned(),
        r#"["format", ["get", "name"], {"font-scale": 1.2}]"#.to_owned(),
        r#"["number-format", ["get", "n"], {"locale": "de"}]"#.to_owned(),
        r#"["image", ["get", "icon"]]"#.to_owned(),
        format!(r#"["within", {polygon}]"#),
        format!(r#"["distance", {polygon}]"#),
    ];
    for json in expressions {
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        let mut context = ParsingContext::new(&Functions::with_builtins());
        let expression = context
            .parse_expression(&Convertible::from(&value), None)
            .unwrap_or_else(|| panic!("{json}: {}", context.combined_errors()));
        let encoded = mln_wire::to_vec(&expression).unwrap();
        let decoded: Expr = mln_wire::from_slice_in(&encoded, &*StyleRegistry::with_builtins())
            .unwrap_or_else(|e| panic!("{json} doesn't cross: {e}"));
        assert!(decoded == expression, "{json}");
        assert_eq!(decoded.dependencies(), expression.dependencies(), "{json}");
        assert_eq!(decoded.serialize(), expression.serialize(), "{json}");
    }
}
