use super::*;
use crate::tests::util::parse_json;

fn convert(json: &str, tiles: SourceKind) -> Result<PartialTileset, String> {
    convert_tileset(&Convertible::from(&parse_json(json)), tiles)
}

fn hull(south: f64, west: f64, north: f64, east: f64) -> LatLngBounds {
    LatLngBounds::hull(LatLng::new(south, west).unwrap(), LatLng::new(north, east).unwrap())
}

#[test]
fn a_tileset_reads_the_members_it_has() {
    let converted = convert(
        r#"{"tiles": ["http://mytiles"], "scheme": "tms", "minzoom": 1, "maxzoom": 2, "attribution": "mapbox",
            "bounds": [-180, -73, -120, 73], "sparse": true}"#,
        SourceKind::Geometry,
    );
    let expected = PartialTileset {
        tiles: Some(vec!["http://mytiles".to_owned()]),
        scheme: Some(Scheme::TMS),
        min_zoom: Some(1),
        max_zoom: Some(2),
        attribution: Some("mapbox".to_owned()),
        bounds: Some(hull(-73.0, -180.0, 73.0, -120.0)),
        sparse: Some(true),
        ..PartialTileset::default()
    };
    assert_eq!(Ok(expected), converted);
    // Every member is optional.
    assert_eq!(Ok(PartialTileset::default()), convert("{}", SourceKind::Geometry));
}

#[test]
fn bounds_are_clamped_to_the_world() {
    for (json, expected) in [
        ("[-180, -90, 180, 90]", hull(-90.0, -180.0, 90.0, 180.0)),
        ("[0, 0, 0, 0]", hull(0.0, 0.0, 0.0, 0.0)),
        ("[-181.0000005, -90.000000006, 180.00000000000006, 91]", hull(-90.0, -180.0, 90.0, 180.0)),
    ] {
        let converted = convert(&format!(r#"{{"bounds": {json}}}"#), SourceKind::Geometry);
        assert_eq!(Ok(Some(expected)), converted.map(|tileset| tileset.bounds), "{json}");
    }
}

/// Each source kind has its own encodings, and a custom raster-dem encoding
/// takes its factors, with the spec's defaults.
#[test]
fn the_encoding_depends_on_the_source_kind() {
    use RasterEncoding::{Custom, Mapbox, Terrarium};
    let raster = |encoding| PartialTileset { raster_encoding: Some(encoding), ..PartialTileset::default() };
    let vector = |encoding| PartialTileset { vector_encoding: Some(encoding), ..PartialTileset::default() };
    let custom = |red_factor, green_factor, blue_factor, base_shift| {
        raster(Custom { red_factor, green_factor, blue_factor, base_shift })
    };
    for (json, kind, expected) in [
        (r#"{"encoding": "terrarium"}"#, SourceKind::RasterDem, raster(Terrarium)),
        (r#"{"encoding": "mapbox"}"#, SourceKind::RasterDem, raster(Mapbox)),
        (r#"{"encoding": "custom"}"#, SourceKind::RasterDem, custom(1.0, 1.0, 1.0, 0.0)),
        (
            r#"{"encoding": "custom", "redFactor": 0, "greenFactor": 25.6, "blueFactor": 0.1, "baseShift": 3446.4}"#,
            SourceKind::RasterDem,
            custom(0.0, 25.6, 0.1, 3446.4),
        ),
        // The factors belong to a custom encoding only.
        (r#"{"encoding": "terrarium", "redFactor": 2}"#, SourceKind::RasterDem, raster(Terrarium)),
        (r#"{"encoding": "mvt"}"#, SourceKind::Geometry, vector(VectorEncoding::Mapbox)),
        (r#"{"encoding": "mlt"}"#, SourceKind::Geometry, vector(VectorEncoding::MLT)),
        // A raster source has no encoding to read.
        (r#"{"encoding": "mlt"}"#, SourceKind::Raster, PartialTileset::default()),
    ] {
        assert_eq!(Ok(expected), convert(json, kind), "{json} for {kind:?}");
    }
}

#[test]
fn an_invalid_member_names_itself() {
    for (json, kind, error) in [
        (r#"{"tiles": "should not be a string"}"#, SourceKind::Geometry, "invalid tiles"),
        (r#"{"bounds": [73, -180, -73, -120]}"#, SourceKind::Geometry, "invalid bounds"),
        (r#"{"bounds": [-120]}"#, SourceKind::Geometry, "invalid bounds"),
        (r#"{"bounds": "should not be a string"}"#, SourceKind::Geometry, "invalid bounds"),
        (r#"{"maxzoom": "high"}"#, SourceKind::RasterDem, "invalid maxzoom"),
        (r#"{"minzoom": -1}"#, SourceKind::RasterDem, "invalid minzoom"),
        (r#"{"maxzoom": 300}"#, SourceKind::RasterDem, "invalid maxzoom"),
        (r#"{"encoding": "custom", "baseShift": "1"}"#, SourceKind::RasterDem, "invalid baseShift"),
        (r#"{"encoding": "this isn't a valid encoding"}"#, SourceKind::RasterDem, "invalid encoding"),
        (r#"{"encoding": "mlt"}"#, SourceKind::RasterDem, "invalid encoding"),
        (r#"{"encoding": "terrarium"}"#, SourceKind::Geometry, "invalid encoding"),
    ] {
        let converted = convert(json, kind).expect_err(json);
        assert!(converted.starts_with(error), "{json}: {converted}");
    }
}
