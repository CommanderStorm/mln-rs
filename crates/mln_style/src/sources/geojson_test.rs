use super::*;
use crate::conversion::Convertible;
use crate::source::convert_source;
use crate::tests::util::parse_json;
use crate::{Style, StyleRegistry};

fn synchronous(source: &Source) -> bool {
    SourceData::<GeoJsonSourceType>::recover(source).expect("a GeoJSON source").options.synchronous_update
}

/// The override replaces the `synchronousUpdate` option in later versions of
/// the source only, and setting the mode the source has changes nothing.
#[test]
fn the_synchronous_override_replaces_the_option() {
    let mut style = Style::new(StyleRegistry::with_builtins());
    let options = GeoJSONOptions { synchronous_update: true, ..GeoJSONOptions::default() };
    style.apply(Edit::AddSource(geojson_source("source", Arc::new(options)))).unwrap();
    assert!(synchronous(style.source("source").unwrap()));

    let published = style.source("source").unwrap().clone();
    style.apply(GeoJsonSourceType::set_synchronous("source", false)).unwrap();
    assert!(!synchronous(style.source("source").unwrap()));
    assert!(synchronous(&published));

    let before = style.clone();
    style.apply(GeoJsonSourceType::set_synchronous("source", false)).unwrap();
    assert!(before.is_same_version(&style));

    style.apply(GeoJsonSourceType::set_synchronous("source", true)).unwrap();
    assert!(synchronous(style.source("source").unwrap()));
}

/// GeoJSON that the style gives converts with the style, and whatever it
/// holds fails only the source, as it loads.
#[test]
fn inline_data_that_isnt_geojson_fails_only_the_source() {
    let inline = |json: &str| {
        let mut error = crate::conversion::Error::default();
        let value = parse_json(json);
        let source = convert_source(&Convertible::from(&value), &mut error, "source", &StyleRegistry::with_builtins())
            .unwrap_or_else(|| panic!("{json}: {}", error.message));
        let options = &SourceData::<GeoJsonSourceType>::recover(&source).unwrap().options;
        assert_eq!(None, options.url, "{json}");
        options.inline.clone().expect("inline data")
    };
    assert!(inline(r#"{"type": "geojson", "data": {"type": "Point", "coordinates": [1, 2]}}"#).is_ok());
    assert!(inline(r#"{"type": "geojson", "data": {"type": "Nothing"}}"#).is_err());
    // A clustered line is GeoJSON, which fails to cluster as it loads.
    let clustered_line = inline(
        r#"{"type": "geojson", "cluster": true, "data": {"type": "Feature", "properties": {},
            "geometry": {"type": "LineString", "coordinates": [[0, 0], [1, 1]]}}}"#,
    );
    assert!(clustered_line.is_ok());
}
