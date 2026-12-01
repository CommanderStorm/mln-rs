use super::*;
use crate::conversion::value_to_json;
use crate::tests::util::parse_json;

fn convert(json: &str) -> Result<GeoJSONOptions, String> {
    let mut error = Error::default();
    convert_geojson_options(&Convertible::from(&parse_json(json)), &Functions::with_builtins(), &mut error)
        .ok_or(error.message)
}

#[test]
fn options_read_the_members_they_have() {
    let converted = convert(
        r#"{"maxzoom": 1, "buffer": 2, "tolerance": 3, "cluster": true, "clusterRadius": 4, "clusterMaxZoom": 5,
            "clusterMinPoints": 6, "lineMetrics": true, "generateId": true,
            "clusterProperties": {
                "max": ["max", ["get", "scalerank"]],
                "sum": [["+", ["accumulated"], ["get", "sum"]], ["get", "scalerank"]]
            }}"#,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    let defaults = GeoJSONOptions::default();
    assert_eq!(defaults.minzoom, converted.minzoom);
    assert_eq!(
        (1, 2, 3.0, true, true, 4, 5, 6, true),
        (
            converted.maxzoom,
            converted.buffer,
            converted.tolerance,
            converted.line_metrics,
            converted.cluster,
            converted.cluster_radius,
            converted.cluster_max_zoom,
            converted.cluster_min_points,
            converted.generate_id
        )
    );
    assert_eq!(["max", "sum"], *converted.cluster_properties.keys().map(String::as_str).collect::<Vec<_>>());

    let empty = convert("{}").unwrap();
    assert_eq!(
        (defaults.maxzoom, defaults.buffer, defaults.tolerance, defaults.cluster, defaults.cluster_radius),
        (empty.maxzoom, empty.buffer, empty.tolerance, empty.cluster, empty.cluster_radius)
    );
    assert!(empty.cluster_properties.is_empty() && empty.filter.is_none() && empty.promote_id.is_none());
}

/// A cluster property's operator reduces the property its key names,
/// whatever the key's characters.
#[test]
fn a_cluster_operator_reduces_the_property_its_key_names() {
    let converted = convert(r#"{"clusterProperties": {"a\"b": ["+", ["get", "n"]]}}"#).unwrap();
    let (_, reduce) = &converted.cluster_properties[r#"a"b"#];
    assert_eq!(
        value_to_json(&reduce.serialize()),
        serde_json::json!(["+", ["number", ["accumulated"]], ["number", ["get", r#"a"b"#]]])
    );
}

/// `promoteId` names a property, or an object of one source layer's, whose
/// key the source's one unnamed layer doesn't read.
#[test]
fn promote_id_names_one_property() {
    for json in [r#"{"promoteId": "foo"}"#, r#"{"promoteId": {"any layer": "foo"}}"#] {
        assert_eq!(Ok(Some("foo".to_owned())), convert(json).map(|options| options.promote_id), "{json}");
    }
}

/// `filter` is an expression or a legacy filter.
#[test]
fn filter_takes_either_filter_syntax() {
    for json in [r#"{"filter": ["==", ["get", "a"], 1]}"#, r#"{"filter": ["==", "a", 1]}"#, r#"{"filter": true}"#] {
        let converted = convert(json).unwrap_or_else(|error| panic!("{json}: {error}"));
        assert!(converted.filter.is_some_and(|filter| filter.expression.is_some()), "{json}");
    }
}

#[test]
fn an_invalid_option_fails_the_options_and_names_itself() {
    for (json, error) in [
        (r#"{"maxzoom": "should not be a string"}"#, "GeoJSON source maxzoom"),
        (r#"{"generateId": "yes"}"#, "GeoJSON source generateId"),
        (r#"{"promoteId": 1}"#, "GeoJSON source promoteId"),
        (r#"{"promoteId": {}}"#, "GeoJSON source promoteId"),
        (r#"{"promoteId": {"a": "foo", "b": "bar"}}"#, "GeoJSON source promoteId"),
        (r#"{"promoteId": {"a": 1}}"#, "GeoJSON source promoteId"),
        (r#"{"filter": ["+", 1, 2]}"#, "GeoJSON source filter"),
        (r#"{"filter": ["nope"]}"#, "GeoJSON source filter"),
        (r#"{"filter": 1}"#, "GeoJSON source filter"),
        (r#"{"clusterProperties": {"a": ["+"]}}"#, "GeoJSON source clusterProperties"),
    ] {
        let converted = convert(json).err().unwrap_or_else(|| panic!("{json} converts"));
        assert!(converted.starts_with(error), "{json}: {converted}");
    }
}
