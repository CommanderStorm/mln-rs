use mln_style::tileset::Scheme;

use super::{answer, fixture, temp_path};
use crate::storage::file_source::FileSource;
use crate::storage::mbtiles_file_source::MBTilesFileSource;
use crate::storage::resource::{Kind, LoadingMethod, Resource, TileFormat};
use crate::storage::response::{Reason, Response};

/// The `mbtiles://` URL of the fixture `file_name`.
fn fixture_url(file_name: &str) -> String {
    format!("mbtiles://{}", fixture("storage/mbtiles").join(file_name).display())
}

fn mbtiles_file_source() -> MBTilesFileSource {
    MBTilesFileSource::new(super::pool())
}

fn tile(file_name: &str, z: i8) -> Resource {
    let url = fixture_url(&format!("{file_name}?file={{z}}/{{x}}/{{y}}.png"));
    Resource::tile(&url, 1.0, 0, 0, z, Scheme::XYZ, TileFormat::Image, LoadingMethod::ALL)
}

fn tilejson(res: &Response) -> serde_json::Value {
    assert_eq!(None, res.error);
    serde_json::from_slice(res.data.as_ref().expect("data")).expect("JSON")
}

/// A database at a fresh path, made by `sql`.
fn database(sql: &str) -> (super::TempPath, String) {
    let path = temp_path("fixture.mbtiles");
    rusqlite::Connection::open(&*path).and_then(|db| db.execute_batch(sql)).expect("create the database");
    let url = format!("mbtiles://{path}");
    (path, url)
}

#[test]
fn it_loads_mbtiles_urls() {
    let fs = mbtiles_file_source();
    assert!(fs.can_request(&Resource::style("mbtiles:///test")));
    for url in ["mbtile://test", "mbtiles:", ""] {
        assert!(!fs.can_request(&Resource::style(url)), "{url}");
    }
}

#[test]
fn an_archive_it_cannot_read_is_an_error() {
    let (_no_metadata, no_metadata) = database("CREATE TABLE tiles (zoom_level INTEGER);");
    let not_a_database = format!("mbtiles://{}", fixture("storage/pmtiles/geography-class-png.pmtiles").display());
    let cases = [
        ("mbtiles://not_absolute".to_owned(), Reason::Other, "absolute"),
        ("mbtiles://".to_owned(), Reason::Other, "absolute"),
        (fixture_url("does_not_exist"), Reason::NotFound, "path not found"),
        (not_a_database, Reason::Other, ""),
        (no_metadata, Reason::Other, ""),
    ];
    let fs = mbtiles_file_source();
    for (url, reason, message) in cases {
        let res = answer(&fs, &Resource::new(Kind::Unknown, url.clone()));
        let error = res.error.as_ref().unwrap_or_else(|| panic!("{url}: {res:?}"));
        assert_eq!(reason, error.reason, "{url}");
        assert!(error.message.contains(message), "{url}: {}", error.message);
        assert!(res.data.is_none(), "{url}");
    }
    let res = answer(&fs, &tile("does_not_exist", 0));
    assert_eq!(Reason::Other, res.error.expect("an error").reason);
}

#[test]
fn an_archive_answers_with_its_tilejson() {
    let res = answer(&mbtiles_file_source(), &Resource::new(Kind::Unknown, fixture_url("geography-class-png.mbtiles")));
    let tilejson = tilejson(&res);
    let tiles = tilejson["tiles"][0].as_str().expect("tile URL");
    assert!(tiles.ends_with("geography-class-png.mbtiles?file={x}/{y}/{z}.png"), "{tiles}");
    assert_eq!("xyz", tilejson["scheme"]);
    assert_eq!((0, 1), (tilejson["minzoom"].as_i64().unwrap(), tilejson["maxzoom"].as_i64().unwrap()));
    assert_eq!(serde_json::json!([-180.0, -85.0511, 180.0, 85.0511]), tilejson["bounds"]);
    assert_eq!(serde_json::json!([0.0, 20.0, 0]), tilejson["center"]);
    assert_eq!("TileMill", tilejson["attribution"]);
}

/// Metadata zooms that don't parse give way to the tiles' zoom range, and
/// bounds that don't parse are left out.
#[test]
fn bad_metadata_gives_way_to_the_tiles() {
    let (_path, url) = database(
        "CREATE TABLE metadata (name TEXT, value TEXT); INSERT INTO metadata VALUES ('minzoom', 'zero'), \
         ('maxzoom', '7'), ('bounds', '1,2,3'); CREATE TABLE tiles (zoom_level INTEGER, tile_column \
         INTEGER, tile_row INTEGER, tile_data BLOB); INSERT INTO tiles VALUES (2, 0, 0, x''), (5, 0, 0, x'');",
    );
    let tilejson = tilejson(&answer(&mbtiles_file_source(), &Resource::new(Kind::Unknown, url)));
    assert_eq!((2, 7), (tilejson["minzoom"].as_i64().unwrap(), tilejson["maxzoom"].as_i64().unwrap()));
    assert_eq!(None, tilejson.get("bounds"));
}

#[test]
fn a_tile_answers_with_its_data_or_no_content() {
    let fs = mbtiles_file_source();
    let res = answer(&fs, &tile("geography-class-png.mbtiles", 0));
    assert!(res.error.is_none() && res.data.is_some() && !res.no_content);
    // Past the archive's zooms.
    let res = answer(&fs, &tile("geography-class-png.mbtiles", 4));
    assert!(res.error.is_none() && res.data.is_none() && res.no_content);
}

#[test]
fn a_tile_requested_with_its_etag_is_not_modified() {
    let fs = mbtiles_file_source();
    let mut resource = tile("geography-class-png.mbtiles", 0);
    let res = answer(&fs, &resource);
    let etag = res.etag.expect("an etag");

    for (prior, not_modified) in [(etag, true), ("another etag".to_owned(), false)] {
        resource.prior_etag = Some(prior);
        let res = answer(&fs, &resource);
        assert_eq!(None, res.error);
        assert_eq!((not_modified, !not_modified), (res.not_modified, res.data.is_some()));
    }
}
