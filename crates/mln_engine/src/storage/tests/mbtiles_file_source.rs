use std::cell::RefCell;
use std::rc::Rc;

use mln_style::tileset::Scheme;

use super::{LocalRequests, TestLoop, cpp_path, req, temp_path};
use crate::storage::file_source::FileSource;
use crate::storage::mbtiles_file_source::MBTilesFileSource;
use crate::storage::resource::{Kind, LoadingMethod, Resource, TileFormat};
use crate::storage::response::{Reason, Response};

fn to_absolute_url(file_name: &str) -> String {
    let path = cpp_path("test/fixtures/storage/mbtiles").join(file_name);
    format!("mbtiles://{}", path.display())
}

fn mbtiles_file_source() -> MBTilesFileSource {
    MBTilesFileSource::new(super::pool())
}

/// Requests `resource`, runs the loop until the response and returns it.
fn request(fs: &MBTilesFileSource, resource: &Resource) -> Response {
    let run_loop = TestLoop::new();
    let local = run_loop.dispatcher();
    let req = req();
    let result = Rc::new(RefCell::new(None));
    let (r, out, stop) = (Rc::clone(&req), Rc::clone(&result), run_loop.clone());
    *req.borrow_mut() = Some(fs.request_local(
        &local,
        resource,
        Box::new(move |res: Response| {
            r.borrow_mut().take();
            *out.borrow_mut() = Some(res);
            stop.stop();
        }),
    ));
    run_loop.run();

    result.borrow_mut().take().expect("response")
}

// gtest: MBTilesFileSource.AcceptsURL
#[test]
fn accepts_url() {
    let mbtiles = mbtiles_file_source();
    assert!(mbtiles.can_request(&Resource::style("mbtiles:///test")));
    assert!(!mbtiles.can_request(&Resource::style("mbtile://test")));
    assert!(!mbtiles.can_request(&Resource::style("mbtiles:")));
    assert!(!mbtiles.can_request(&Resource::style("")));
}

// mbtiles paths must be absolute
// gtest: MBTilesFileSource.AbsolutePath
#[test]
fn absolute_path() {
    let mbtiles = mbtiles_file_source();
    let res = request(&mbtiles, &Resource::new(Kind::Unknown, "mbtiles://not_absolute"));
    let error = res.error.as_ref().expect("error");
    assert_eq!(Reason::Other, error.reason);
    assert!(error.message.contains("absolute"));
    assert!(res.data.is_none());
}

// An empty path is not absolute
// gtest: MBTilesFileSource.EmptyPath
#[test]
fn empty_path() {
    let mbtiles = mbtiles_file_source();
    let res = request(&mbtiles, &Resource::new(Kind::Unknown, "mbtiles://"));
    let error = res.error.as_ref().expect("error");
    assert_eq!(Reason::Other, error.reason);
    assert!(error.message.contains("absolute"));
}

// Nonexistent mbtiles file raises error
// gtest: MBTilesFileSource.NonExistentFile
#[test]
fn non_existent_file() {
    let mbtiles = mbtiles_file_source();
    let res = request(&mbtiles, &Resource::new(Kind::Unknown, to_absolute_url("does_not_exist")));
    let error = res.error.as_ref().expect("error");
    assert_eq!(Reason::NotFound, error.reason);
    assert!(error.message.contains("path not found"));
    assert!(res.data.is_none());
}

// A file that is not an mbtiles database raises error
// gtest: MBTilesFileSource.NotADatabase
#[test]
fn not_a_database() {
    let mbtiles = mbtiles_file_source();
    let path = cpp_path("test/fixtures/storage/pmtiles/geography-class-png.pmtiles");
    let res = request(&mbtiles, &Resource::new(Kind::Unknown, format!("mbtiles://{}", path.display())));
    let error = res.error.as_ref().expect("error");
    assert_eq!(Reason::Other, error.reason);
    assert!(res.data.is_none());
}

// Metadata zooms that don't parse give way to the tiles' zoom range.
#[test]
fn bad_metadata_zooms() {
    let path = temp_path("mbtiles_bad_metadata.mbtiles");
    rusqlite::Connection::open(&*path)
        .and_then(|db| {
            db.execute_batch(
                "CREATE TABLE metadata (name TEXT, value TEXT); INSERT INTO metadata VALUES ('minzoom', 'zero'), \
                 ('maxzoom', '7'), ('bounds', '1,2,3'); CREATE TABLE tiles (zoom_level INTEGER, tile_column \
                 INTEGER, tile_row INTEGER, tile_data BLOB); INSERT INTO tiles VALUES (2, 0, 0, x''), (5, 0, 0, x'');",
            )
        })
        .expect("create the database");

    let mbtiles = mbtiles_file_source();
    let res = request(&mbtiles, &Resource::new(Kind::Unknown, format!("mbtiles://{path}")));
    assert_eq!(None, res.error);
    let tilejson: serde_json::Value = serde_json::from_slice(&res.data.expect("data")).expect("JSON");
    assert_eq!(2, tilejson["minzoom"]);
    assert_eq!(7, tilejson["maxzoom"]);
    assert_eq!(None, tilejson.get("bounds"));
}

// A database without a metadata table raises error
#[test]
fn no_metadata() {
    let path = temp_path("mbtiles_no_metadata.mbtiles");
    rusqlite::Connection::open(&*path)
        .and_then(|db| db.execute_batch("CREATE TABLE tiles (zoom_level INTEGER);"))
        .expect("create the database");

    let mbtiles = mbtiles_file_source();
    let res = request(&mbtiles, &Resource::new(Kind::Unknown, format!("mbtiles://{path}")));
    let error = res.error.as_ref().expect("error");
    assert_eq!(Reason::Other, error.reason);
    assert!(res.data.is_none());
}

// Existing mbtiles file default request returns TileJSON
// gtest: MBTilesFileSource.TileJSON
#[test]
fn tile_json() {
    let mbtiles = mbtiles_file_source();
    let res = request(&mbtiles, &Resource::new(Kind::Unknown, to_absolute_url("geography-class-png.mbtiles")));
    assert_eq!(None, res.error);
    let tilejson: serde_json::Value = serde_json::from_slice(&res.data.expect("data")).expect("JSON");
    assert!(
        tilejson["tiles"][0].as_str().expect("tile URL").ends_with("geography-class-png.mbtiles?file={x}/{y}/{z}.png")
    );
    assert_eq!("xyz", tilejson["scheme"]);
    assert_eq!(0, tilejson["minzoom"]);
    assert_eq!(1, tilejson["maxzoom"]);
    assert_eq!(serde_json::json!([-180.0, -85.0511, 180.0, 85.0511]), tilejson["bounds"]);
    assert_eq!(serde_json::json!([0.0, 20.0, 0]), tilejson["center"]);
    assert_eq!("TileMill", tilejson["attribution"]);
}

// Existing tiles return tile data
// gtest: MBTilesFileSource.Tile
#[test]
fn tile() {
    let mbtiles = mbtiles_file_source();
    let res = request(
        &mbtiles,
        &Resource::tile(
            &to_absolute_url("geography-class-png.mbtiles?file={z}/{x}/{y}.png"),
            1.0,
            0,
            0,
            0,
            Scheme::XYZ,
            TileFormat::Image,
            LoadingMethod::ALL,
        ),
    );
    assert_eq!(None, res.error);
    assert!(res.data.is_some());
    assert!(!res.no_content);
}

// Nonexistent tiles do not raise errors, they simply return no content
// gtest: MBTilesFileSource.NonExistentTile
#[test]
fn non_existent_tile() {
    let mbtiles = mbtiles_file_source();
    let res = request(
        &mbtiles,
        &Resource::tile(
            &to_absolute_url("geography-class-png.mbtiles?file={z}/{x}/{y}.png"),
            1.0,
            0,
            0,
            4,
            Scheme::XYZ,
            TileFormat::Image,
            LoadingMethod::ALL,
        ),
    );
    assert_eq!(None, res.error);
    assert!(res.data.is_none());
    assert!(res.no_content);
}

// Tiles from a nonexistent mbtiles file raise errors
// gtest: MBTilesFileSource.NonExistentFileTile
#[test]
fn non_existent_file_tile() {
    let mbtiles = mbtiles_file_source();
    let res = request(
        &mbtiles,
        &Resource::tile(
            &to_absolute_url("does_not_exist?file={z}/{x}/{y}.png"),
            1.0,
            0,
            0,
            0,
            Scheme::XYZ,
            TileFormat::Image,
            LoadingMethod::ALL,
        ),
    );
    let error = res.error.as_ref().expect("error");
    assert_eq!(Reason::Other, error.reason);
    assert!(res.data.is_none());
}

fn geography_class_tile() -> Resource {
    Resource::tile(
        &to_absolute_url("geography-class-png.mbtiles?file={z}/{x}/{y}.png"),
        1.0,
        0,
        0,
        0,
        Scheme::XYZ,
        TileFormat::Image,
        LoadingMethod::ALL,
    )
}

// Tiles requested again with their etag are not modified
// gtest: MBTilesFileSource.TileNotModified
#[test]
fn tile_not_modified() {
    let mbtiles = mbtiles_file_source();
    let mut resource = geography_class_tile();
    let res = request(&mbtiles, &resource);
    assert!(res.data.is_some());
    assert!(res.etag.is_some());

    resource.prior_etag = res.etag;
    let again = request(&mbtiles, &resource);
    assert_eq!(None, again.error);
    assert!(again.not_modified);
    assert!(again.data.is_none());
}

// Tiles requested with a different etag return tile data
// gtest: MBTilesFileSource.TileOtherEtag
#[test]
fn tile_other_etag() {
    let mbtiles = mbtiles_file_source();
    let mut resource = geography_class_tile();
    resource.prior_etag = Some("another etag".to_owned());
    let res = request(&mbtiles, &resource);
    assert_eq!(None, res.error);
    assert!(!res.not_modified);
    assert!(res.data.is_some());
}
