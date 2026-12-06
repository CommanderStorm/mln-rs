use std::time::Duration;

use super::*;
use crate::feature::Value;
use crate::layers::{Background, Symbol};
use crate::property::evaluation::PropertyEvaluationParameters;
use crate::tests::util::{parse_json, style_of};
use crate::types::SymbolHeightAnchorType;

fn convert(json: &str) -> Result<Layer, String> {
    let mut error = Error::default();
    convert_layer(&StyleRegistry::with_builtins(), &Convertible::from(&parse_json(json)), &mut error)
        .ok_or(error.message)
}

/// `json`, a symbol layer on the source `s` with the layout members `layout`.
fn symbol(layout: &str) -> String {
    format!(r#"{{"id": "symbol", "type": "symbol", "source": "s", "layout": {{{layout}}}}}"#)
}

fn keys(value: &Value) -> Vec<&str> {
    let Value::Object(object) = value else { panic!("{value:?} isn't an object") };
    let mut keys: Vec<_> = object.keys().map(String::as_str).collect();
    keys.sort_unstable();
    keys
}

#[test]
fn a_layer_reads_its_root_members_and_transitions() {
    let layer = convert(
        r#"{"type": "symbol", "id": "symbol", "source": "composite", "source-layer": "landmarks",
            "filter": ["has", "monuments"], "minzoom": 12, "maxzoom": 18}"#,
    )
    .unwrap();
    assert_eq!(
        ("symbol", "composite", "landmarks", 12.0, 18.0),
        (layer.id(), layer.source_id(), layer.source_layer(), layer.min_zoom(), layer.max_zoom())
    );
    assert_eq!(crate::conversion::value_to_json(&layer.filter().serialize()), parse_json(r#"["has", "monuments"]"#));

    let background = convert(
        r#"{"type": "background", "id": "background",
            "paint": {"background-color-transition": {"duration": 400, "delay": 500}}}"#,
    )
    .unwrap();
    let options = style_of::<Background>(&background).paint.background_color.options;
    assert_eq!((Some(Duration::from_millis(400)), Some(Duration::from_millis(500))), (options.duration, options.delay));
}

/// A layer serializes the members it sets and no defaults, to JSON that
/// converts back to the same layer.
#[test]
fn a_layer_serializes_only_the_members_it_sets() {
    let background = convert(r#"{"type": "background", "id": "background"}"#).unwrap();
    assert_eq!(["id", "type"], *keys(&background.serialize()));

    let layer = convert(
        r#"{"type": "symbol", "id": "symbol", "source": "composite", "source-layer": "landmarks",
            "filter": ["has", "monuments"], "minzoom": 12, "maxzoom": 18,
            "layout": {
                "visibility": "none",
                "text-field": ["format", "Hello", ["image", ["get", "world"]], "Example",
                               {"text-color": "rgba(128, 255, 39, 1)"}],
                "icon-image": ["image", ["get", "landmark_image"]],
                "text-size": 24
            },
            "paint": {"text-color": "turquoise", "text-color-transition": {"duration": 300, "delay": 100}}}"#,
    )
    .unwrap();
    let serialized = layer.serialize();
    assert_eq!(
        ["filter", "id", "layout", "maxzoom", "minzoom", "paint", "source", "source-layer", "type"],
        *keys(&serialized)
    );
    let Value::Object(object) = &serialized else { unreachable!() };
    assert_eq!(["icon-image", "text-field", "text-size", "visibility"], *keys(&object["layout"]));
    assert_eq!(["text-color", "text-color-transition"], *keys(&object["paint"]));

    let again = convert(&crate::conversion::value_to_json(&serialized).to_string()).unwrap();
    assert_eq!(serialized, again.serialize());
}

#[test]
fn set_property_changes_the_root_members() {
    let mut layer = convert(r#"{"type": "symbol", "id": "symbol", "source": "composite"}"#).unwrap();
    for (name, json) in
        [("source", r#""composite_2""#), ("source-layer", r#""poi""#), ("minzoom", "1"), ("maxzoom", "22")]
    {
        assert!(layer.set_property(name, &Convertible::from(&parse_json(json)), None).is_none(), "{name}");
    }
    assert_eq!(
        ("composite_2", "poi", 1.0, 22.0),
        (layer.source_id(), layer.source_layer(), layer.min_zoom(), layer.max_zoom())
    );
}

#[test]
fn an_invalid_layer_is_refused_with_a_reason() {
    for (json, error) in [
        ("[]".to_owned(), "layer must be an object"),
        (r#"{"type": "background"}"#.to_owned(), "layer must have an id"),
        (r#"{"id": 1, "type": "background"}"#.to_owned(), "layer id must be a string"),
        (r#"{"id": "a"}"#.to_owned(), "layer must have a type"),
        (r#"{"id": "a", "type": "background", "layout": 1}"#.to_owned(), "layer 'a': layout must be an object"),
        (r#"{"id": "a", "type": "background", "paint": 1}"#.to_owned(), "layer 'a': paint must be an object"),
        // An array that isn't an expression, such as an array of sections.
        (symbol(r#""text-field": [["foo"]]"#), "value must be a string"),
        (symbol(r#""text-field": [["foo", {"font-scale": 2}], [["image", "bar"]]]"#), "value must be a string"),
        (symbol(r#""text-field": [1]"#), "value must be a string"),
        (symbol(r#""icon-image": [["foo"]]"#), "value must be a string"),
        // `viewport-glyph` is a value of `text-rotation-alignment` only.
        (symbol(r#""text-pitch-alignment": "viewport-glyph""#), "value must be a valid enumeration value"),
        (symbol(r#""icon-rotation-alignment": "viewport-glyph""#), "value must be a valid enumeration value"),
        (symbol(r#""icon-pitch-alignment": "viewport-glyph""#), "value must be a valid enumeration value"),
        (symbol(r#""symbol-height-anchor": "sky""#), "value must be a valid enumeration value"),
        // Properties placed in the wrong scope are rejected.
        (symbol(r#""text-color": "red""#), "layer 'symbol' doesn't support property 'text-color'"),
        (
            symbol(r#""text-color-transition": {"duration": 100}"#),
            "layer 'symbol' doesn't support property 'text-color-transition'",
        ),
        (symbol(r#""minzoom": 5"#), "layer 'symbol' doesn't support property 'minzoom'"),
        (
            r#"{"id": "symbol", "type": "symbol", "source": "s", "paint": {"text-size": 12}}"#.to_owned(),
            "layer 'symbol' doesn't support property 'text-size'",
        ),
        (
            r#"{"id": "symbol", "type": "symbol", "source": "s", "paint": {"visibility": "none"}}"#.to_owned(),
            "layer 'symbol' doesn't support property 'visibility'",
        ),
        (
            r#"{"id": "symbol", "type": "symbol", "source": "s", "paint": {"minzoom": 5}}"#.to_owned(),
            "layer 'symbol' doesn't support property 'minzoom'",
        ),
    ] {
        assert_eq!(Err(error.to_owned()), convert(&json).map(|_| ()), "{json}");
    }
    assert!(convert(&symbol(r#""text-rotation-alignment": "viewport-glyph""#)).is_ok());
}

/// `symbol-height-anchor` takes a constant or a zoom expression, and is
/// `ground` where a layer leaves it out.
#[test]
fn symbol_height_anchor_defaults_to_the_ground() {
    let evaluate = |layout: &str, zoom: f64| {
        let layer = convert(&symbol(layout)).unwrap();
        *style_of::<Symbol>(&layer)
            .layout
            .evaluate(&PropertyEvaluationParameters::new(zoom))
            .symbol_height_anchor
            .uniform()
    };
    let step = r#""symbol-height-anchor": ["step", ["zoom"], "ground", 12, "absolute"]"#;
    for (layout, zoom, expected) in [
        ("", 10.0, SymbolHeightAnchorType::Ground),
        (r#""symbol-height-anchor": "absolute""#, 10.0, SymbolHeightAnchorType::Absolute),
        (step, 10.0, SymbolHeightAnchorType::Ground),
        (step, 13.0, SymbolHeightAnchorType::Absolute),
    ] {
        assert_eq!(expected, evaluate(layout, zoom), "{layout} at {zoom}");
    }
}
