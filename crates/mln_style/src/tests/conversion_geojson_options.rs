use super::util::parse_json;
use crate::conversion::{Convertible, Error, convert_geojson_options};
use crate::expression::Functions;
use crate::sources::geojson::GeoJSONOptions;

fn convert_json(json: &str, error: &mut Error) -> Option<GeoJSONOptions> {
    let value = parse_json(json);
    convert_geojson_options(&Convertible::from(&value), &Functions::with_builtins(), error)
}

// gtest: GeoJSONOptions.Basic
#[test]
fn basic() {
    let mut error = Error::default();
    let converted = convert_json("{}", &mut error);
    assert!(converted.is_some());
}

// gtest: GeoJSONOptions.ErrorHandling
#[test]
fn error_handling() {
    let mut error = Error::default();
    let converted = convert_json(
        r#"{
        "maxzoom": "should not be a string"
    }"#,
        &mut error,
    );
    assert!(converted.is_none());
}

// gtest: GeoJSONOptions.RetainsDefaults
#[test]
fn retains_defaults() {
    let mut error = Error::default();
    let converted = convert_json("{}", &mut error).unwrap();
    let defaults = GeoJSONOptions::default();

    // GeoJSON-VT
    assert_eq!(converted.minzoom, defaults.minzoom);
    assert_eq!(converted.maxzoom, defaults.maxzoom);
    assert_eq!(converted.buffer, defaults.buffer);
    assert_eq!(converted.tolerance, defaults.tolerance);
    assert_eq!(converted.line_metrics, defaults.line_metrics);

    // Supercluster
    assert_eq!(converted.cluster, defaults.cluster);
    assert_eq!(converted.cluster_radius, defaults.cluster_radius);
    assert_eq!(converted.cluster_max_zoom, defaults.cluster_max_zoom);
    assert_eq!(converted.cluster_min_points, defaults.cluster_min_points);
    assert!(converted.cluster_properties.is_empty());
}

// gtest: GeoJSONOptions.FullConversion
#[test]
fn full_conversion() {
    let mut error = Error::default();
    let converted = convert_json(
        r#"{
        "maxzoom": 1,
        "buffer": 2,
        "tolerance": 3,
        "cluster": true,
        "clusterRadius": 4,
        "clusterMaxZoom": 5,
        "clusterMinPoints": 6,
        "lineMetrics": true,
        "clusterProperties": {
            "max": ["max", ["get", "scalerank"]],
            "sum": [["+", ["accumulated"], ["get", "sum"]], ["get", "scalerank"]],
            "has_island": ["any", ["==", ["get", "featureclass"], "island"]]
        }
    }"#,
        &mut error,
    )
    .unwrap_or_else(|| panic!("{}", error.message));

    // GeoJSON-VT
    assert_eq!(converted.minzoom, 0);
    assert_eq!(converted.maxzoom, 1);
    assert_eq!(converted.buffer, 2);
    assert_eq!(converted.tolerance, 3.0);
    assert!(converted.line_metrics);

    // Supercluster
    assert!(converted.cluster);
    assert_eq!(converted.cluster_radius, 4);
    assert_eq!(converted.cluster_max_zoom, 5);
    assert_eq!(converted.cluster_min_points, 6);
    assert_eq!(converted.cluster_properties.len(), 3);
    assert!(converted.cluster_properties.contains_key("max"));
    assert!(converted.cluster_properties.contains_key("sum"));
    assert!(converted.cluster_properties.contains_key("has_island"));
}

/// A cluster property's key is a property name, whatever its characters.
#[test]
fn cluster_property_reduces_its_key() {
    let mut error = Error::default();
    let converted = convert_json(r#"{"clusterProperties": {"a\"b": ["+", ["get", "n"]]}}"#, &mut error)
        .unwrap_or_else(|| panic!("{}", error.message));
    let (_, reduce) = &converted.cluster_properties[r#"a"b"#];
    assert_eq!(
        super::util::value_to_json(&reduce.serialize()),
        serde_json::json!(["+", ["number", ["accumulated"]], ["number", ["get", r#"a"b"#]]])
    );
}

/// `promoteId` names a property, or an object of one source layer's, whose
/// key the source's one unnamed layer doesn't read.
#[test]
fn promote_id_names_a_property() {
    for json in [r#"{"promoteId": "foo"}"#, r#"{"promoteId": {"any layer": "foo"}}"#] {
        let mut error = Error::default();
        let converted = convert_json(json, &mut error).unwrap_or_else(|| panic!("{json}: {}", error.message));
        assert_eq!(Some("foo"), converted.promote_id.as_deref(), "{json}");
    }
    for json in [
        r#"{"promoteId": 1}"#,
        r#"{"promoteId": {}}"#,
        r#"{"promoteId": {"a": "foo", "b": "bar"}}"#,
        r#"{"promoteId": {"a": 1}}"#,
    ] {
        assert!(convert_json(json, &mut Error::default()).is_none(), "{json}");
    }
    assert!(convert_json(r#"{"generateId": true}"#, &mut Error::default()).unwrap().generate_id);
    assert!(convert_json(r#"{"generateId": "yes"}"#, &mut Error::default()).is_none());
}

/// `filter` is a filter, an expression or a legacy one, and fails the
/// options when it isn't one.
#[test]
fn filter_is_a_filter() {
    for json in [r#"{"filter": ["==", ["get", "a"], 1]}"#, r#"{"filter": ["==", "a", 1]}"#, r#"{"filter": true}"#] {
        let mut error = Error::default();
        let converted = convert_json(json, &mut error).unwrap_or_else(|| panic!("{json}: {}", error.message));
        assert!(converted.filter.is_some_and(|filter| filter.expression.is_some()), "{json}");
    }
    assert!(convert_json("{}", &mut Error::default()).unwrap().filter.is_none());
    for json in [r#"{"filter": ["+", 1, 2]}"#, r#"{"filter": ["nope"]}"#, r#"{"filter": 1}"#] {
        let mut error = Error::default();
        assert!(convert_json(json, &mut error).is_none(), "{json}");
        assert!(error.message.starts_with("GeoJSON source filter"), "{json}: {}", error.message);
    }
}
