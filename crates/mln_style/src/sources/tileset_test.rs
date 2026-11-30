use super::*;
use crate::StyleRegistry;
use crate::source::convert_source;
use crate::tests::util::parse_json;
use crate::tileset::{RasterEncoding, VectorEncoding};

/// The options of the tileset source that the style JSON `json` converts to.
fn options(json: &str) -> Result<TilesetSourceOptions, String> {
    let mut error = Error::default();
    let value = parse_json(json);
    let source = convert_source(&Convertible::from(&value), &mut error, "source", &StyleRegistry::with_builtins())
        .ok_or(error.message)?;
    let options = SourceData::<VectorSourceType>::recover(&source)
        .map(|data| data.options.clone())
        .or_else(|| SourceData::<RasterSourceType>::recover(&source).map(|data| data.options.clone()))
        .or_else(|| SourceData::<RasterDemSourceType>::recover(&source).map(|data| data.options.clone()));
    Ok(options.expect("a tileset source"))
}

#[test]
fn a_source_takes_a_url_tiles_or_both() {
    let url = Some("mbtiles://tiles".to_owned());
    let tiles = Some(vec!["tiles".to_owned()]);
    let terrarium = PartialTileset {
        raster_encoding: Some(RasterEncoding::Terrarium),
        max_zoom: Some(16),
        ..PartialTileset::default()
    };
    for (json, expected) in [
        (
            r#"{"type": "raster-dem", "url": "mbtiles://tiles", "encoding": "terrarium", "maxzoom": 16}"#,
            TilesetSourceOptions { url: url.clone(), tileset: terrarium, tile_size: 512, promote_id: None },
        ),
        (
            r#"{"type": "raster", "url": "mbtiles://tiles", "tileSize": 256, "minzoom": 2}"#,
            TilesetSourceOptions {
                url: url.clone(),
                tileset: PartialTileset { min_zoom: Some(2), ..PartialTileset::default() },
                tile_size: 256,
                promote_id: None,
            },
        ),
        // A vector source's tiles are always the default size.
        (
            r#"{"type": "vector", "tiles": ["tiles"], "tileSize": 256, "sparse": true}"#,
            TilesetSourceOptions {
                url: None,
                tileset: PartialTileset { tiles: tiles.clone(), sparse: Some(true), ..PartialTileset::default() },
                tile_size: 512,
                promote_id: None,
            },
        ),
        // Only a vector source reads promoteId.
        (
            r#"{"type": "raster", "url": "mbtiles://tiles", "promoteId": 1}"#,
            TilesetSourceOptions { url, tileset: PartialTileset::default(), tile_size: 512, promote_id: None },
        ),
    ] {
        let options = options(json);
        assert_eq!(Ok(&expected), options.as_ref(), "{json}");
        // Only a source without a URL has its tileset before a TileJSON loads.
        let inline = options.unwrap().inline_tileset();
        assert_eq!(expected.url.is_none(), inline.is_some_and(|tileset| tileset.tiles == ["tiles"]), "{json}");
    }
}

#[test]
fn an_invalid_member_fails_the_source() {
    for (json, error) in [
        (r#"{"type": "raster-dem", "url": "u", "encoding": "terrarium", "maxzoom": "16"}"#, "invalid maxzoom"),
        (r#"{"type": "raster-dem", "url": "u", "encoding": "terarium"}"#, "invalid encoding"),
        (r#"{"type": "raster", "url": "u", "minzoom": "low"}"#, "invalid minzoom"),
        (r#"{"type": "raster", "url": "u", "tileSize": -1}"#, "invalid tileSize"),
        (r#"{"type": "vector", "url": "u", "sparse": "yes"}"#, "invalid sparse"),
        (r#"{"type": "vector", "url": "u", "promoteId": 1}"#, "invalid promoteId"),
        (r#"{"type": "vector", "url": "u", "promoteId": {"roads": 1}}"#, "invalid promoteId"),
        (r#"{"type": "vector", "url": 1}"#, "invalid url"),
        (r#"{"type": "vector"}"#, "source must have a url or tiles"),
    ] {
        let converted = options(json).expect_err(json);
        assert!(converted.starts_with(error), "{json}: {converted}");
    }
}

/// A vector source's promoteId names one property for every source layer, or
/// one for each source layer it names.
#[test]
fn promote_id_names_a_property_per_source_layer() {
    let promote_id = |json: &str| options(json).unwrap().promote_id.expect("a promoteId");
    let every_layer = promote_id(r#"{"type": "vector", "url": "u", "promoteId": "osm_id"}"#);
    assert_eq!((Some("osm_id"), Some("osm_id")), (every_layer.property("roads"), every_layer.property("water")));
    let by_layer = promote_id(r#"{"type": "vector", "url": "u", "promoteId": {"roads": "osm_id"}}"#);
    assert_eq!((Some("osm_id"), None), (by_layer.property("roads"), by_layer.property("water")));
}

/// The style's members win over those of the TileJSON
/// `{"tiles": ["tiles"], "minzoom": 4, "maxzoom": 12}`: zooms, encodings and
/// sparseness.
#[test]
fn the_styles_members_win_over_the_tilejsons() {
    let tilejson = br#"{"tilejson": "2.1.0", "tiles": ["tiles"], "minzoom": 4, "maxzoom": 12}"#;
    let terrarium = Some(RasterEncoding::Terrarium);
    for (json, kind, expected) in [
        (r#"{"type": "raster-dem", "url": "u"}"#, SourceKind::RasterDem, (4, 12, None, None, false)),
        (
            r#"{"type": "raster-dem", "url": "u", "encoding": "terrarium", "maxzoom": 15}"#,
            SourceKind::RasterDem,
            (4, 15, terrarium, None, false),
        ),
        (r#"{"type": "raster", "url": "u", "maxzoom": 16}"#, SourceKind::Raster, (4, 16, None, None, false)),
        (r#"{"type": "vector", "url": "u", "sparse": true}"#, SourceKind::Geometry, (4, 12, None, None, true)),
        (
            r#"{"type": "vector", "url": "u", "encoding": "mlt"}"#,
            SourceKind::Geometry,
            (4, 12, None, Some(VectorEncoding::MLT), false),
        ),
    ] {
        let tileset = options(json).unwrap().tileset_with_tilejson(tilejson, kind).unwrap();
        let actual = (
            tileset.zoom_range.min,
            tileset.zoom_range.max,
            tileset.raster_encoding,
            tileset.vector_encoding,
            tileset.sparse,
        );
        assert_eq!(expected, actual, "{json}");
    }
}

#[test]
fn a_tilejson_that_isnt_one_gives_no_tileset() {
    let options = options(r#"{"type": "vector", "url": "u"}"#).unwrap();
    for (tilejson, error) in [
        (&b"CORRUPTED"[..], "expected value at line 1 column 1"),
        (br#"{"minzoom": 4}"#, "source must have tiles"),
        (br#"{"tiles": "tiles"}"#, "invalid tiles"),
    ] {
        assert_eq!(Err(error.to_owned()), options.tileset_with_tilejson(tilejson, SourceKind::Geometry).map(|_| ()));
    }
}
