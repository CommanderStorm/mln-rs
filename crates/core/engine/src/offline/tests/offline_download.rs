// The offline downloads: what a download fetches and counts, how it reports
// progress and errors, and how it refreshes an invalidated region. The
// database and the downloads run on the test's thread, as on a database's
// worker, over a stub network.

#![expect(clippy::disallowed_types, reason = "single-threaded test harness")]

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};

use mln_style::geo::{LatLng, LatLngBounds};
use mln_style::tileset::Scheme;
use parking_lot::{Mutex, MutexGuard};

use crate::exec::queue::Queue;
use crate::offline::offline_download::{Downloads, OfflineDownload, Post};
use crate::storage::chrono::{Timestamp, now};
use crate::storage::compression::compress;
use crate::storage::offline::{
    OfflineGeometryRegionDefinition, OfflineRegion, OfflineRegionDefinition, OfflineRegionDownloadState,
    OfflineRegionMetadata, OfflineRegionObserver, OfflineRegionStatus, OfflineTilePyramidRegionDefinition,
};
use crate::storage::offline_database::{DatabaseError, OfflineDatabase};
use crate::storage::resource::{Priority, Usage};
use crate::storage::response::{Caching, Reason, ResourceError};
use crate::storage::stub_file_source::{ResponseType, StubFileSource};
use crate::storage::tests::fixture;
use crate::storage::{FileSource, Kind, LoadingMethod, Resource, Responder, Response, TileFormat};
use crate::text::glyph::NON_IDEOGRAPH_GLYPH_RANGES_PER_FONT_STACK;

/// The database and its downloads, which the test's thread owns as a
/// database's worker does.
struct Host {
    db: OfflineDatabase,
    downloads: Downloads,
}

/// Forwards to an observer that a test keeps.
struct Shared(Rc<dyn OfflineRegionObserver>);

impl OfflineRegionObserver for Shared {
    fn status_changed(&self, status: OfflineRegionStatus) {
        self.0.status_changed(status);
    }

    fn response_error(&self, error: ResourceError) {
        self.0.response_error(error);
    }
}

/// A download in the test's host.
#[derive(Clone)]
struct TestDownload {
    host: Rc<RefCell<Host>>,
    post: Post,
    id: i64,
}

impl TestDownload {
    fn with<R>(&self, f: impl FnOnce(&mut OfflineDownload, &mut OfflineDatabase) -> R) -> R {
        let mut host = self.host.borrow_mut();
        let Host { db, downloads } = &mut *host;
        f(downloads.get_mut(self.id).expect("the download"), db)
    }

    fn set_observer(&self, observer: Option<Rc<dyn OfflineRegionObserver>>) {
        self.with(|download, _| {
            download.set_observer(
                observer.map(|observer| -> Box<dyn OfflineRegionObserver> { Box::new(Shared(observer)) }),
            );
        });
    }

    fn set_state(&self, state: OfflineRegionDownloadState) {
        self.with(|download, _| download.set_state(state));
    }

    fn status(&self) -> OfflineRegionStatus {
        self.with(|download, db| download.status(db))
    }

    fn set_maximum_concurrent_requests(&self, maximum: u32) {
        self.with(|download, _| download.set_maximum_concurrent_requests(maximum));
    }

    /// A handle for the download's observer, which reaches the download in a
    /// task of the test's loop, after the download's work in progress.
    fn downgrade(&self) -> LaterDownload {
        LaterDownload { post: Arc::clone(&self.post), id: self.id }
    }
}

/// What an observer does to its download, in a task.
#[derive(Clone)]
struct LaterDownload {
    post: Post,
    id: i64,
}

impl LaterDownload {
    fn set_state(&self, state: OfflineRegionDownloadState) {
        let id = self.id;
        (self.post)(Box::new(move |_, downloads| {
            if let Some(download) = downloads.get_mut(id) {
                download.set_state(state);
            }
        }));
    }
}

/// An observer that runs the closures a test gives it.
#[derive(Default)]
struct Observer {
    status_changed_fn: Option<Box<dyn Fn(OfflineRegionStatus)>>,
    response_error_fn: Option<Box<dyn Fn(ResourceError)>>,
}

impl OfflineRegionObserver for Observer {
    fn status_changed(&self, status: OfflineRegionStatus) {
        if let Some(f) = &self.status_changed_fn {
            f(status);
        }
    }

    fn response_error(&self, error: ResourceError) {
        if let Some(f) = &self.response_error_fn {
            f(error);
        }
    }
}

/// A response of the fixture at `path`, adding its stored size to `size`.
fn fixture_response(size: &AtomicU64, path: &str) -> Response {
    let mut result = Response::new();
    let data = read_fixture(path);
    let uncompressed = data.len() as u64;
    let compressed = compress(&data).unwrap().len() as u64;
    size.fetch_add(uncompressed.min(compressed), Ordering::SeqCst);
    result.data = Some(Arc::new(data));
    result
}

/// The test thread's loop: a queue whose tasks run with the test's host,
/// and the closures that [`schedule`](Self::schedule) defers. Clones share
/// the loop.
#[derive(Clone)]
struct TestLoop {
    queue: Queue<Local>,
    local: Local,
}

/// A closure that [`TestLoop::schedule`] defers.
type Later = Box<dyn FnOnce()>;

/// What the loop's tasks run with, on the test's thread.
#[derive(Clone)]
struct Local {
    host: Rc<RefCell<Host>>,
    later: Rc<RefCell<VecDeque<Later>>>,
}

impl TestLoop {
    fn run(&self) {
        self.queue.run(&mut self.local.clone());
    }

    fn run_once(&self) -> bool {
        self.queue.run_once(&mut self.local.clone())
    }

    fn stop(&self) {
        self.queue.stop();
    }

    /// Runs `f` in a later turn of the loop.
    fn schedule(&self, f: impl FnOnce() + 'static) {
        self.local.later.borrow_mut().push_back(Box::new(f));
        self.queue.post(|local| {
            let f = local.later.borrow_mut().pop_front();
            if let Some(f) = f {
                f();
            }
        });
    }
}

struct OfflineTest {
    run_loop: TestLoop,
    file_source: Arc<StubFileSource>,
    host: Rc<RefCell<Host>>,
    post: Post,
    size: Arc<AtomicU64>,
}

impl OfflineTest {
    fn new() -> Self {
        Self::with_path(":memory:")
    }

    fn with_path(path: &str) -> Self {
        let queue = Queue::new();
        let file_source = StubFileSource::on_queue(&queue, ResponseType::Asynchronous);
        // The downloads' tasks run on the test's loop, with the host.
        let handle = queue.downgrade();
        let post: Post = Arc::new(move |task| {
            if let Some(queue) = handle.upgrade() {
                queue.post(move |local: &mut Local| {
                    let mut host = local.host.borrow_mut();
                    let Host { db, downloads } = &mut *host;
                    task(db, downloads);
                });
            }
        });
        let network: Arc<dyn FileSource> = Arc::<StubFileSource>::clone(&file_source);
        let host = Rc::new(RefCell::new(Host {
            db: OfflineDatabase::new(path),
            downloads: Downloads::new(Some(network), Arc::clone(&post), crate::tests::registry()),
        }));
        let run_loop = TestLoop { queue, local: Local { host: Rc::clone(&host), later: Rc::default() } };
        OfflineTest { run_loop, file_source, host, post, size: Arc::default() }
    }

    fn db(&self) -> std::cell::RefMut<'_, OfflineDatabase> {
        std::cell::RefMut::map(self.host.borrow_mut(), |host| &mut host.db)
    }

    /// Adds the download of `region_id` over `file_source` to the host.
    fn add_download(
        &self,
        region_id: i64,
        definition: OfflineRegionDefinition,
        file_source: Arc<dyn FileSource>,
    ) -> TestDownload {
        let download =
            OfflineDownload::new(region_id, definition, file_source, Arc::clone(&self.post), crate::tests::registry());
        self.host.borrow_mut().downloads.insert(download);
        TestDownload { host: Rc::clone(&self.host), post: Arc::clone(&self.post), id: region_id }
    }

    fn create_region(&self) -> Result<OfflineRegion, DatabaseError> {
        let definition = OfflineTilePyramidRegionDefinition::new(
            "",
            LatLngBounds::hull(LatLng::new(1.0, 2.0).unwrap(), LatLng::new(3.0, 4.0).unwrap()),
            5.0,
            6.0,
            1.0,
            true,
        )
        .unwrap();
        let metadata = OfflineRegionMetadata::new();
        self.db().create_region(&definition.into(), &metadata)
    }

    fn response(&self, path: &str) -> Response {
        fixture_response(&self.size, path)
    }

    fn respond(&self, kind: Kind, f: impl Fn(&Resource) -> Response + Send + Sync + 'static) {
        self.file_source.set_response(kind, move |resource| Some(f(resource)));
    }

    /// A responder that returns the fixture at `path`.
    fn respond_with(&self, kind: Kind, path: &'static str, check: impl Fn(&Resource) + Send + Sync + 'static) {
        let size = Arc::clone(&self.size);
        self.respond(kind, move |resource| {
            check(resource);
            fixture_response(&size, path)
        });
    }

    fn download(&self, region_id: i64, style_url: &str, include_ideographs: bool) -> TestDownload {
        self.download_with_zoom(
            region_id,
            style_url,
            0.0,
            0.0,
            include_ideographs,
            Arc::<StubFileSource>::clone(&self.file_source),
        )
    }

    fn download_with_zoom(
        &self,
        region_id: i64,
        style_url: &str,
        min_zoom: f64,
        max_zoom: f64,
        include_ideographs: bool,
        file_source: Arc<dyn FileSource>,
    ) -> TestDownload {
        self.add_download(
            region_id,
            OfflineTilePyramidRegionDefinition::new(
                style_url,
                LatLngBounds::world(),
                min_zoom,
                max_zoom,
                1.0,
                include_ideographs,
            )
            .unwrap()
            .into(),
            file_source,
        )
    }
}

const STYLE_URL: &str = "http://127.0.0.1:3000/style.json";
const TILES: &str = "http://127.0.0.1:3000/{z}-{x}-{y}.vector.pbf";

fn read_fixture(path: &str) -> Vec<u8> {
    let path = fixture(&format!("offline_download/{path}"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("Cannot read file {}: {e}", path.display()))
}

/// Every request of an offline download has low priority and offline
/// usage.
fn assert_offline(resource: &Resource) {
    assert_eq!((Priority::Low, Usage::Offline), (resource.priority, resource.usage), "{}", resource.url);
}

/// Answers style.json, and every resource it or the other fixture styles
/// name, with the fixtures, and checks that each request is one of theirs.
fn respond_to_full_style(test: &OfflineTest) {
    let one_of = |urls: &'static [&'static str]| {
        move |resource: &Resource| {
            assert_offline(resource);
            assert!(urls.iter().any(|url| format!("http://127.0.0.1:3000/{url}") == resource.url), "{}", resource.url);
        }
    };
    test.respond_with(Kind::Style, "style.json", |resource| {
        assert_offline(resource);
        assert_eq!(STYLE_URL, resource.url);
    });
    test.respond_with(Kind::SpriteImage, "sprite.png", one_of(&["sprite.png", "sprite@2x.png"]));
    test.respond_with(Kind::SpriteJSON, "sprite.json", one_of(&["sprite.json", "sprite@2x.json"]));
    test.respond_with(Kind::Image, "radar.gif", one_of(&["radar.gif"]));
    test.respond_with(Kind::Glyphs, "glyph.pbf", assert_offline);
    let size = Arc::clone(&test.size);
    test.respond(Kind::Source, move |resource| {
        assert_offline(resource);
        match resource.url.as_str() {
            "http://127.0.0.1:3000/streets.json" => fixture_response(&size, "streets.json"),
            "http://127.0.0.1:3000/geojson.json" => fixture_response(&size, "geojson.json"),
            url => panic!("{url}"),
        }
    });
    test.respond_with(Kind::Tile, "0-0-0.vector.pbf", |resource| {
        assert_offline(resource);
        assert_eq!(TILES, resource.tile_data.as_ref().expect("tile data").url_template);
    });
}

/// Puts a tile of [`TILES`] in the ambient cache.
fn put_tile(test: &OfflineTest, x: i32, y: i32, z: i8) {
    let response = test.response("0-0-0.vector.pbf");
    test.db().put(&xyz_tile(TILES, x, y, z), &response);
}

/// A download fetches the style and everything it names: sprites, glyphs,
/// images, sources and tiles, and counts each once, the tiles already
/// stored too.
#[test]
fn a_download_fetches_what_its_style_names() {
    struct Case {
        style: &'static str,
        include_ideographs: bool,
        zoom: f64,
        stored_tiles: &'static [(i32, i32, i8)],
        resources: u64,
        tiles: u64,
    }
    let case = |style, include_ideographs, resources, tiles| Case {
        style,
        include_ideographs,
        zoom: 0.0,
        stored_tiles: &[],
        resources,
        tiles,
    };
    let glyph_ranges = u64::from(NON_IDEOGRAPH_GLYPH_RANGES_PER_FONT_STACK);
    let cases = [
        case("empty.style.json", false, 1, 0),
        case("inline_source.style.json", true, 2, 1),
        case("geojson_source.style.json", false, 2, 0),
        // 256 glyph ranges, 2 sprite images, 2 sprite JSONs, a tile, the
        // style, a source and an image.
        case("style.json", true, 256 + 8, 1),
        case("style.json", false, glyph_ranges + 8, 1),
        Case { stored_tiles: &[(0, 0, 0)], ..case("inline_source.style.json", false, 2, 1) },
        // More resources stored than requests may be in flight.
        Case {
            zoom: 1.0,
            stored_tiles: &[(0, 0, 1), (0, 1, 1), (1, 0, 1), (1, 1, 1)],
            ..case("inline_source.style.json", true, 5, 4)
        },
    ];
    for case in cases {
        let test = OfflineTest::new();
        let region = test.create_region().expect("region");
        respond_to_full_style(&test);
        test.respond_with(Kind::Style, case.style, |resource| assert_eq!(STYLE_URL, resource.url));
        for &(x, y, z) in case.stored_tiles {
            put_tile(&test, x, y, z);
        }
        let definition = OfflineTilePyramidRegionDefinition::new(
            STYLE_URL,
            LatLngBounds::world(),
            case.zoom,
            case.zoom,
            1.0,
            case.include_ideographs,
        )
        .unwrap();
        let download = test.add_download(region.id, definition.into(), Arc::<StubFileSource>::clone(&test.file_source));
        download.set_maximum_concurrent_requests(2);

        let status = run_until_inactive(&test, &download, None);
        let label = (case.style, case.include_ideographs, case.stored_tiles);
        assert!(status.complete() && status.required_resource_count_is_precise, "{label:?}");
        assert_eq!(
            (case.resources, case.tiles),
            (status.completed_resource_count, status.completed_tile_count),
            "{label:?}"
        );
        assert_eq!(status.required_tile_count, status.completed_tile_count, "{label:?}");
        assert_eq!(test.size.load(Ordering::SeqCst), status.completed_resource_size, "{label:?}");
        // Inactive, the database reports the same.
        let stored = download.status();
        assert_eq!(OfflineRegionDownloadState::Inactive, stored.download_state, "{label:?}");
        assert_eq!(
            OfflineRegionStatus { download_state: OfflineRegionDownloadState::Active, ..stored },
            status,
            "{label:?}"
        );
    }
}

/// The URL template of the tiles of [`identity_style`]'s source.
const IDENTITY_TILES: &str = TILES;

/// A style drawn in the identity projection, whose one source has tiles up
/// to zoom `max_zoom` at the URL template `tiles`.
fn identity_style(tiles: &str, max_zoom: u8) -> Response {
    with_data(format!(
        r#"{{"version": 8, "projection": {{"type": "identity"}},
            "sources": {{"inline": {{"type": "vector", "minzoom": 0, "maxzoom": {max_zoom}, "tiles": ["{tiles}"]}}}},
            "layers": [{{"id": "fill", "type": "fill", "source": "inline", "source-layer": "water"}}]}}"#
    ))
}

/// The tile resources that a download of `definition` with the identity
/// style, its tiles at `tiles` up to zoom 15, fetches, which are as many as
/// its status requires.
fn downloaded_tile_resources(test: &OfflineTest, definition: OfflineRegionDefinition, tiles: &str) -> Vec<Resource> {
    let region = test.create_region().expect("region");
    let download = test.add_download(region.id, definition, Arc::<StubFileSource>::clone(&test.file_source));
    let style = identity_style(tiles, 15);
    test.respond(Kind::Style, move |_| style.clone());
    let tiles = Arc::new(Mutex::new(Vec::new()));
    let (fetched, size) = (Arc::clone(&tiles), Arc::clone(&test.size));
    test.respond(Kind::Tile, move |resource| {
        fetched.lock().push(resource.clone());
        fixture_response(&size, "0-0-0.vector.pbf")
    });
    run_until_inactive(test, &download, None);

    let tiles = tiles.lock().clone();
    assert_eq!(tiles.len() as u64, download.status().required_tile_count);
    tiles
}

/// A region covers the tiles of its style's projection's grid, not
/// Mercator's.
#[test]
fn a_download_covers_the_grid_of_a_registered_projection() {
    // From 60 to 80 N and 0 to 30 E is inside tile 2/2/0 of the identity
    // grid; in Mercator it reaches into 2/2/1.
    let bounds = LatLngBounds::hull(LatLng::new(60.0, 0.0).unwrap(), LatLng::new(80.0, 30.0).unwrap());
    let pyramid = OfflineTilePyramidRegionDefinition::new(STYLE_URL, bounds, 2.0, 2.0, 1.0, false).unwrap();
    // 10 E, 50 N is in tile 2/2/0 of the identity grid and in 2/2/1 of
    // Mercator's.
    let point = geo_types::Geometry::Point(geo_types::Point::new(10.0, 50.0));
    let geometry = OfflineGeometryRegionDefinition::new(STYLE_URL, point, 2.0, 2.0, 1.0, false).unwrap();

    for definition in [OfflineRegionDefinition::from(pyramid), geometry.into()] {
        let test = OfflineTest::new();
        let tiles: Vec<_> = downloaded_tile_resources(&test, definition.clone(), IDENTITY_TILES)
            .iter()
            .map(|resource| {
                let tile = resource.tile_data.as_ref().expect("tile data");
                (tile.z, tile.x, tile.y)
            })
            .collect();
        assert_eq!(vec![(2, 2, 0)], tiles, "{definition:?}");
    }
}

#[test]
fn a_tiles_bbox_is_in_the_registered_projections_units() {
    let test = OfflineTest::new();
    let bounds = LatLngBounds::hull(LatLng::new(60.0, 0.0).unwrap(), LatLng::new(80.0, 30.0).unwrap());
    let definition = OfflineTilePyramidRegionDefinition::new(STYLE_URL, bounds, 2.0, 2.0, 1.0, false).unwrap();

    // Tile 2/2/0 of the identity spans 0 to 45 E and 45 to 90 N, in degrees
    // as the identity's units; in EPSG:3857 meters it would be the box of
    // Mercator's tile 2/2/0.
    let resources = downloaded_tile_resources(&test, definition.into(), "http://127.0.0.1:3000/tile?bbox={bbox}");
    let urls: Vec<&str> = resources.iter().map(|resource| resource.url.as_str()).collect();
    assert_eq!(vec!["http://127.0.0.1:3000/tile?bbox=0,45,45,90"], urls);
}

/// The status counts the tiles that the region's zooms and bounds take of
/// its style's sources, in their projection's grid, before the download
/// runs.
#[test]
fn the_required_tile_count_follows_the_zooms_and_the_grid() {
    type Case = (&'static str, OfflineRegionDefinition, Vec<(Resource, Response)>, u64);
    let hull = |south_west: (f64, f64), north_east: (f64, f64)| {
        LatLngBounds::hull(
            LatLng::new(south_west.0, south_west.1).unwrap(),
            LatLng::new(north_east.0, north_east.1).unwrap(),
        )
    };
    let pyramid = |bounds, min_zoom, max_zoom| {
        OfflineTilePyramidRegionDefinition::new(STYLE_URL, bounds, min_zoom, max_zoom, 1.0, true).unwrap().into()
    };
    let test = OfflineTest::new();
    let cases: [Case; 3] = [
        // One tile at z14, and one at the source's max zoom, z15.
        (
            "a speck to an infinite max zoom",
            pyramid(hull((0.5, 0.5), (0.5001, 0.5001)), 14.0, f64::INFINITY),
            vec![
                (Resource::style(STYLE_URL), test.response("style.json")),
                (Resource::source("http://127.0.0.1:3000/streets.json"), test.response("streets.json")),
            ],
            2,
        ),
        // The identity grid has 4^z tiles at zoom z.
        (
            "the world in the identity grid",
            pyramid(LatLngBounds::world(), 0.0, 15.0),
            vec![(Resource::style(STYLE_URL), identity_style(IDENTITY_TILES, 15))],
            (0..=15).map(|z| 1u64 << (2 * z)).sum(),
        ),
        // A line along 10 N across the identity's square lies in one row
        // of tiles at every zoom: 2^z tiles at zoom z, 2^32 at zoom 32.
        (
            "a row in the identity grid past zoom 31",
            pyramid(hull((10.0, -90.0), (10.0, 90.0)), 0.0, 32.0),
            vec![(Resource::style(STYLE_URL), identity_style(IDENTITY_TILES, 32))],
            (1u64 << 33) - 1,
        ),
    ];
    for (case, definition, stored, tiles) in cases {
        let region = test.create_region().expect("region");
        let download = test.add_download(region.id, definition, Arc::<StubFileSource>::clone(&test.file_source));
        for (resource, response) in &stored {
            test.db().put_region_resource(region.id, resource, response);
        }
        assert_eq!(tiles, download.status().required_tile_count, "{case}");
    }
}

/// Before a download runs, its status counts what the region stores, and
/// what the stored style and sources require: precisely once it has every
/// source.
#[test]
fn an_inactive_downloads_status_counts_what_is_stored() {
    let style = || (Resource::style(STYLE_URL), "style.json");
    let source = || (Resource::source("http://127.0.0.1:3000/streets.json"), "streets.json");
    // What the region stores, and the counts: completed and required
    // resources, required tiles, and whether the count is precise.
    let cases =
        [(vec![], (0, 1, 0, false)), (vec![style()], (1, 263, 0, false)), (vec![style(), source()], (2, 264, 1, true))];
    for (stored, counts) in cases {
        let test = OfflineTest::new();
        let region = test.create_region().expect("region");
        let download = test.download(region.id, STYLE_URL, true);
        for (resource, path) in &stored {
            let response = test.response(path);
            test.db().put_region_resource(region.id, resource, &response);
        }

        let status = download.status();
        assert_eq!(OfflineRegionDownloadState::Inactive, status.download_state);
        assert_eq!(
            counts,
            (
                status.completed_resource_count,
                status.required_resource_count,
                status.required_tile_count,
                status.required_resource_count_is_precise
            ),
            "{stored:?}"
        );
        assert_eq!(test.size.load(Ordering::SeqCst), status.completed_resource_size, "{stored:?}");
        assert_eq!(0, status.completed_tile_count);
        assert!(!status.complete());
    }
}

/// A download keeps at most its maximum of requests in flight.
#[test]
fn a_download_does_not_flood_the_file_source_with_requests() {
    let test = OfflineTest::new();
    let file_source = Arc::new(HeldRequests::default());
    let region = test.create_region().expect("region");
    let download =
        test.download_with_zoom(region.id, STYLE_URL, 0.0, 0.0, true, Arc::<HeldRequests>::clone(&file_source));

    download.set_observer(Some(Rc::new(Observer::default())));
    download.set_state(OfflineRegionDownloadState::Active);
    test.run_loop.run_once();
    assert_eq!(1, file_source.requests().len());

    file_source.respond(Kind::Style, &test.response("style.json"));
    test.run_loop.run_once();
    assert_eq!(crate::storage::constants::DEFAULT_MAXIMUM_CONCURRENT_REQUESTS as usize, file_source.requests().len());
}

/// Keeps the requests it gets for the test to answer.
#[derive(Default)]
struct HeldRequests {
    requests: Mutex<Vec<(Resource, Responder)>>,
}

impl HeldRequests {
    /// The requests that weren't cancelled.
    fn requests(&self) -> MutexGuard<'_, Vec<(Resource, Responder)>> {
        let mut requests = self.requests.lock();
        requests.retain(|(_, responder)| !responder.is_cancelled());
        requests
    }

    /// Answers the first request of `kind` with `response`.
    fn respond(&self, kind: Kind, response: &Response) {
        let responder = self.requests().iter().find(|(resource, _)| resource.kind == kind).map(|(_, r)| r.clone());
        responder.expect("a request of the kind").send(response.clone());
    }
}

impl FileSource for HeldRequests {
    fn load(&self, resource: &Resource, responder: Responder) {
        self.requests().push((resource.clone(), responder));
    }

    fn can_request(&self, _resource: &Resource) -> bool {
        true
    }
}

fn connection_error() -> Response {
    let mut response = Response::new();
    response.error = Some(Box::new(ResourceError::new(Reason::Connection, "connection error")));
    response
}

#[test]
fn a_download_reports_a_failed_request_and_retries_it() {
    let test = OfflineTest::new();
    let region = test.create_region().expect("region");
    let download = test.download(region.id, STYLE_URL, true);
    // The style fails once, then loads.
    let (file_source, size) = (Arc::downgrade(&test.file_source), Arc::clone(&test.size));
    test.respond(Kind::Style, move |_| {
        let size = Arc::clone(&size);
        if let Some(file_source) = file_source.upgrade() {
            file_source.set_response(Kind::Style, move |_| Some(fixture_response(&size, "empty.style.json")));
        }
        connection_error()
    });

    let errors = collect_errors();
    let status = run_until_inactive(&test, &download, Some(Rc::clone(&errors)));
    let errors = errors.borrow();
    assert_eq!(1, errors.len());
    assert_eq!((Reason::Connection, "connection error"), (errors[0].reason, errors[0].message.as_str()));
    assert!(status.complete());
    assert_eq!(1, status.completed_resource_count);
}

/// A download made again of a completed region reports its progress anew:
/// first the style, whose count of what it requires is imprecise until it
/// is read.
#[test]
fn a_completed_region_downloads_again_from_its_stored_style() {
    let test = OfflineTest::new();
    let region = test.create_region().expect("region");
    test.respond_with(Kind::Style, "inline_source.style.json", |resource| assert_eq!(STYLE_URL, resource.url));
    put_tile(&test, 0, 0, 0);
    run_until_inactive(&test, &test.download(region.id, STYLE_URL, true), None);

    let redownload = test.download(region.id, STYLE_URL, false);
    let statuses: Rc<RefCell<Vec<OfflineRegionStatus>>> = Rc::default();
    let (seen, stop) = (Rc::clone(&statuses), test.run_loop.clone());
    redownload.set_observer(Some(Rc::new(Observer {
        status_changed_fn: Some(Box::new(move |status: OfflineRegionStatus| {
            seen.borrow_mut().push(status);
            if status.complete() {
                stop.stop();
            }
        })),
        ..Default::default()
    })));
    redownload.set_state(OfflineRegionDownloadState::Active);
    test.run_loop.run();

    let progress: Vec<_> = statuses
        .borrow()
        .iter()
        .take(3)
        .map(|status| {
            assert_eq!(OfflineRegionDownloadState::Active, status.download_state);
            (status.required_resource_count_is_precise, status.required_resource_count, status.completed_resource_count)
        })
        .collect();
    assert_eq!(vec![(false, 1, 0), (true, 2, 1), (true, 2, 2)], progress);
}

/// A download deactivated from its observer stops; deactivating it again
/// changes nothing.
#[test]
fn a_download_deactivated_by_its_observer_stops() {
    let test = OfflineTest::new();
    let region = test.create_region().expect("region");
    let download = test.download(region.id, STYLE_URL, false);
    // A source whose tiles no file source loads, so that only the
    // deactivation ends the download.
    test.respond(Kind::Style, |_| {
        with_data(r#"{"version":8,"sources":{"inline":{"type":"vector","tiles":["maptiler://{z}-{x}-{y}.pbf"]}},"layers":[]}"#)
    });

    let statuses = Rc::new(Cell::new(0));
    let (stop, later, seen) = (test.run_loop.clone(), download.downgrade(), Rc::clone(&statuses));
    download.set_observer(Some(Rc::new(Observer {
        status_changed_fn: Some(Box::new(move |status: OfflineRegionStatus| {
            seen.set(seen.get() + 1);
            if status.download_state == OfflineRegionDownloadState::Inactive {
                stop.stop();
            } else {
                later.set_state(OfflineRegionDownloadState::Inactive);
            }
        })),
        ..Default::default()
    })));
    download.set_state(OfflineRegionDownloadState::Active);
    test.run_loop.run();

    let reported = statuses.get();
    download.set_state(OfflineRegionDownloadState::Inactive);
    while test.run_loop.run_once() {}
    assert_eq!(reported, statuses.get());
    assert_eq!(OfflineRegionDownloadState::Inactive, download.status().download_state);
}

/// A download interrupted and resumed counts each resource once.
#[test]
fn an_interrupted_download_resumes_and_counts_each_resource_once() {
    let test = OfflineTest::new();
    let region = test.create_region().expect("region");
    let download = test.download(region.id, STYLE_URL, true);
    respond_to_full_style(&test);

    let interrupted = Cell::new(false);
    let (run_loop, later) = (test.run_loop.clone(), download.downgrade());
    download.set_observer(Some(Rc::new(Observer {
        status_changed_fn: Some(Box::new(move |status: OfflineRegionStatus| {
            if !interrupted.get() && status.completed_resource_count > 0 {
                interrupted.set(true);
                assert!(!status.complete());
                let (stop, later) = (run_loop.clone(), later.clone());
                run_loop.schedule(move || {
                    later.set_state(OfflineRegionDownloadState::Inactive);
                    stop.stop();
                });
            }
        })),
        ..Default::default()
    })));
    download.set_state(OfflineRegionDownloadState::Active);
    test.run_loop.run();

    let status = run_until_inactive(&test, &download, None);
    assert!(status.complete());
    assert_eq!(status.completed_tile_count, status.required_tile_count);
    assert_eq!(256 + 8, status.completed_resource_count);
}

#[test]
fn a_resource_that_is_not_found_is_reported_and_the_download_completes() {
    let test = OfflineTest::new();
    let region = test.create_region().expect("region");
    let download = test.download(region.id, STYLE_URL, true);
    respond_to_full_style(&test);
    test.respond(Kind::SpriteJSON, |_| not_found());

    let errors = collect_errors();
    let status = run_until_inactive(&test, &download, Some(Rc::clone(&errors)));
    assert!(status.complete());
    assert!(!errors.borrow().is_empty());
    assert!(errors.borrow().iter().all(|error| error.reason == Reason::NotFound));
}

/// The size the database stores `data` in.
fn stored_size(data: &[u8]) -> u64 {
    (data.len() as u64).min(compress(data).unwrap().len() as u64)
}

fn with_data(data: impl Into<Vec<u8>>) -> Response {
    let mut response = Response::new();
    response.data = Some(Arc::new(data.into()));
    response
}

fn no_content() -> Response {
    let mut response = Response::new();
    response.no_content = true;
    response
}

fn not_found() -> Response {
    let mut response = Response::new();
    response.error = Some(Box::new(ResourceError::new(Reason::NotFound, "")));
    response
}

fn hours_from_now(hours: i64) -> Timestamp {
    Timestamp::from_secs(now().secs_since_epoch() + hours * 3600)
}

fn xyz_tile(url_template: &str, x: i32, y: i32, z: i8) -> Resource {
    Resource::tile(url_template, 1.0, x, y, z, Scheme::Xyz, TileFormat::Mvt, LoadingMethod::ALL)
}

fn world_at_zoom(max_zoom: f64) -> OfflineRegionDefinition {
    OfflineTilePyramidRegionDefinition::new(STYLE_URL, LatLngBounds::world(), 0.0, max_zoom, 1.0, false).unwrap().into()
}

/// Runs `download` until it goes inactive, and returns its last active
/// status. Collects the errors the download reports in `errors`, and fails
/// on any if it's `None`.
fn run_until_inactive(
    test: &OfflineTest,
    download: &TestDownload,
    errors: Option<Rc<RefCell<Vec<ResourceError>>>>,
) -> OfflineRegionStatus {
    let completed = Rc::new(Cell::new(OfflineRegionStatus::default()));
    let (last, stop) = (Rc::clone(&completed), test.run_loop.clone());
    let observer = Observer {
        response_error_fn: Some(Box::new(move |error: ResourceError| match &errors {
            Some(errors) => errors.borrow_mut().push(error),
            None => panic!("unexpected error: {}", error.message),
        })),
        status_changed_fn: Some(Box::new(move |status: OfflineRegionStatus| {
            if status.download_state == OfflineRegionDownloadState::Active {
                last.set(status);
            } else {
                stop.stop();
            }
        })),
    };
    download.set_observer(Some(Rc::new(observer)));
    download.set_state(OfflineRegionDownloadState::Active);
    test.run_loop.run();
    completed.get()
}

/// Runs a download of `region_id` until it goes inactive, and returns its
/// last active status. The completed counts and sizes that the database
/// reports afterwards must match it.
fn download_until_inactive(
    test: &OfflineTest,
    region_id: i64,
    definition: &OfflineRegionDefinition,
    errors: Option<Rc<RefCell<Vec<ResourceError>>>>,
) -> OfflineRegionStatus {
    let download = test.add_download(region_id, definition.clone(), Arc::<StubFileSource>::clone(&test.file_source));
    let completed = run_until_inactive(test, &download, errors);
    assert!(completed.complete());
    let stored = download.status();
    assert_eq!(completed.completed_resource_count, stored.completed_resource_count);
    assert_eq!(completed.completed_resource_size, stored.completed_resource_size);
    assert_eq!(completed.completed_tile_count, stored.completed_tile_count);
    assert_eq!(completed.completed_tile_size, stored.completed_tile_size);
    completed
}

fn invalidate_region(test: &OfflineTest, region_id: i64) {
    test.db().invalidate_region(region_id).unwrap();
}

/// A download of an invalidated region revalidates each resource with its
/// validators, and keeps the copy the server says is not modified or takes
/// the new one.
#[test]
fn a_download_refreshes_an_invalidated_region() {
    for (style_not_modified, tile_not_modified) in [(true, false), (false, true)] {
        let test = OfflineTest::new();
        let region = test.create_region().expect("region");
        let definition = world_at_zoom(0.0);
        let modified = hours_from_now(-1);
        let expires = hours_from_now(1);

        let old_style = read_fixture("inline_source.style.json");
        let new_style = [old_style.as_slice(), b"\n"].concat();
        let old_tile = read_fixture("0-0-0.vector.pbf");
        let new_tile = b"new tile".to_vec();

        let response = move |data: &[u8], etag: &str| {
            let mut response = with_data(data);
            response.etag = Some(etag.to_owned());
            response.modified = Some(modified);
            response
        };

        let (style, tile) = (old_style.clone(), old_tile.clone());
        test.respond(Kind::Style, move |_| response(&style, "style-1"));
        test.respond(Kind::Tile, move |_| response(&tile, "tile-1"));
        download_until_inactive(&test, region.id, &definition, None);

        invalidate_region(&test, region.id);

        let revalidate = move |resource: &Resource, prior_etag: &str, not_modified: bool, data: &[u8], etag: &str| {
            assert_eq!((Some(prior_etag), Some(modified)), (resource.prior_etag.as_deref(), resource.prior_modified));
            let mut result = if not_modified {
                let mut result = Response::new();
                result.not_modified = true;
                result
            } else {
                response(data, etag)
            };
            result.caching.expires = Some(expires);
            result
        };
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (requested, style) = (Arc::clone(&requests), new_style.clone());
        test.respond(Kind::Style, move |resource| {
            requested.lock().push(Kind::Style);
            revalidate(resource, "style-1", style_not_modified, &style, "style-2")
        });
        let (requested, tile) = (Arc::clone(&requests), new_tile.clone());
        test.respond(Kind::Tile, move |resource| {
            requested.lock().push(Kind::Tile);
            revalidate(resource, "tile-1", tile_not_modified, &tile, "tile-2")
        });
        let status = download_until_inactive(&test, region.id, &definition, None);
        assert_eq!(vec![Kind::Style, Kind::Tile], *requests.lock());

        let style = if style_not_modified { &old_style } else { &new_style };
        let tile = if tile_not_modified { &old_tile } else { &new_tile };
        assert_eq!((2, 1), (status.completed_resource_count, status.completed_tile_count));
        assert_eq!(stored_size(style) + stored_size(tile), status.completed_resource_size);
        assert_eq!(stored_size(tile), status.completed_tile_size);

        let check_stored = |resource: &Resource, data: &[u8], etag: &str| {
            let stored = test.db().get(resource).expect("stored");
            assert_eq!(Caching { expires: Some(expires), must_revalidate: false }, stored.caching);
            assert_eq!((data, Some(etag)), (stored.data.expect("data").as_slice(), stored.etag.as_deref()));
        };
        check_stored(&Resource::style(STYLE_URL), style, if style_not_modified { "style-1" } else { "style-2" });
        check_stored(&xyz_tile(TILES, 0, 0, 0), tile, if tile_not_modified { "tile-1" } else { "tile-2" });
    }
}

/// A download keeps the fresh resources that the region holds, and
/// revalidates the stale ones.
#[test]
fn a_download_revalidates_only_stale_stored_resources() {
    let test = OfflineTest::new();
    let region = test.create_region().expect("region");
    let definition = world_at_zoom(1.0);
    let past = hours_from_now(-1);
    let future = hours_from_now(1);

    // The style and the z0 tile have expired; the z1 tiles are fresh.
    let mut style = test.response("inline_source.style.json");
    style.etag = Some("style-1".to_owned());
    style.caching = Caching { expires: Some(past), must_revalidate: true };
    test.db().put(&Resource::style(STYLE_URL), &style);
    let mut expired_tile = test.response("0-0-0.vector.pbf");
    expired_tile.etag = Some("tile-1".to_owned());
    expired_tile.caching.expires = Some(past);
    test.db().put(&xyz_tile(TILES, 0, 0, 0), &expired_tile);
    for (x, y) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        let mut fresh_tile = test.response("0-0-0.vector.pbf");
        fresh_tile.caching = Caching { expires: Some(future), must_revalidate: true };
        test.db().put(&xyz_tile(TILES, x, y, 1), &fresh_tile);
    }

    let requests = Arc::new(Mutex::new(Vec::new()));
    for kind in [Kind::Style, Kind::Tile] {
        let requests = Arc::clone(&requests);
        test.respond(kind, move |resource| {
            requests.lock().push((resource.url.clone(), resource.prior_etag.clone()));
            let mut response = Response::new();
            response.not_modified = true;
            response.caching.expires = Some(future);
            response
        });
    }

    let status = download_until_inactive(&test, region.id, &definition, None);

    let etag = |etag: &str| Some(etag.to_owned());
    let expected = vec![
        (STYLE_URL.to_owned(), etag("style-1")),
        ("http://127.0.0.1:3000/0-0-0.vector.pbf".to_owned(), etag("tile-1")),
    ];
    assert_eq!(expected, *requests.lock());
    assert_eq!((6, 5), (status.completed_resource_count, status.completed_tile_count));
    assert_eq!(test.size.load(Ordering::SeqCst), status.completed_resource_size);
    let refreshed = test.db().get(&xyz_tile(TILES, 0, 0, 0)).expect("tile");
    assert_eq!((Some(future), Some("tile-1")), (refreshed.caching.expires, refreshed.etag.as_deref()));
}

fn inline_source_style(tile_url: &str) -> String {
    format!(r#"{{"version":8,"sources":{{"inline":{{"type":"vector","tiles":["{tile_url}"]}}}},"layers":[]}}"#)
}

const TILE_JSON_SOURCE_STYLE: &str =
    r#"{"version":8,"sources":{"remote":{"type":"vector","url":"http://127.0.0.1:3000/tiles.json"}},"layers":[]}"#;

fn tile_json(tile_url: &str) -> String {
    format!(r#"{{"tilejson":"2.1.0","tiles":["{tile_url}"]}}"#)
}

/// The status of the region `region_id` as the database reports it while no
/// download runs.
fn stored_status(test: &OfflineTest, region_id: i64) -> OfflineRegionStatus {
    test.add_download(region_id, world_at_zoom(0.0), Arc::<StubFileSource>::clone(&test.file_source)).status()
}

fn collect_errors() -> Rc<RefCell<Vec<ResourceError>>> {
    Rc::new(RefCell::new(Vec::new()))
}

/// A refresh whose style moved a tile counts the current style's tiles
/// while it runs, and keeps the earlier tile, stale, in the region.
#[test]
fn a_refresh_keeps_tiles_that_only_an_earlier_style_listed() {
    let test = OfflineTest::new();
    let region = test.create_region().expect("region");
    let v1 = "http://127.0.0.1:3000/v1/{z}-{x}-{y}.pbf";
    let v2 = "http://127.0.0.1:3000/v2/{z}-{x}-{y}.pbf";
    let tile_url = Arc::new(Mutex::new(v1));
    let current_url = Arc::clone(&tile_url);
    test.respond(Kind::Style, move |_| with_data(inline_source_style(&current_url.lock())));
    test.respond(Kind::Tile, |resource| {
        with_data(format!("tile {}", resource.tile_data.as_ref().unwrap().url_template))
    });
    download_until_inactive(&test, region.id, &world_at_zoom(0.0), None);

    *tile_url.lock() = v2;
    invalidate_region(&test, region.id);
    let download = test.add_download(region.id, world_at_zoom(0.0), Arc::<StubFileSource>::clone(&test.file_source));
    let active = run_until_inactive(&test, &download, None);

    assert!(active.complete());
    assert_eq!((2, 1), (active.completed_resource_count, active.completed_tile_count));
    assert_eq!(stored_size(format!("tile {v2}").as_bytes()), active.completed_tile_size);

    // Once it stops, the status counts the earlier tile as well.
    let stored = download.status();
    assert!(stored.complete());
    assert_eq!((2, 1), (stored.required_resource_count, stored.required_tile_count));
    assert_eq!((3, 2), (stored.completed_resource_count, stored.completed_tile_count));
    assert_eq!(
        stored_size(format!("tile {v1}").as_bytes()) + stored_size(format!("tile {v2}").as_bytes()),
        stored.completed_tile_size
    );

    let earlier = test.db().get(&xyz_tile(v1, 0, 0, 0)).expect("earlier tile");
    assert!(!earlier.caching.is_fresh(now()) && earlier.caching.is_usable(now()));
    let current = test.db().get(&xyz_tile(v2, 0, 0, 0)).expect("current tile");
    assert_eq!(format!("tile {v2}").as_bytes(), current.data.expect("data").as_slice());
}

/// A style or TileJSON that names no tiles, or that can't be read, leaves a
/// region of what loaded, reports the failure, and says whether the count
/// of required resources is precise.
#[test]
fn a_style_without_tiles_or_unreadable_leaves_what_loaded() {
    struct Case {
        case: &'static str,
        style: Response,
        source: Option<Response>,
        errors: &'static [Reason],
        resources: u64,
        precise: bool,
        /// Whether the database, with no download running, finds the
        /// region complete and its count precise: it can't, without the
        /// TileJSON.
        stored_complete: bool,
    }
    let cases = [
        Case {
            case: "an inline source without tile URLs",
            style: with_data(r#"{"version":8,"sources":{"inline":{"type":"vector","tiles":[]}},"layers":[]}"#),
            source: None,
            errors: &[],
            resources: 1,
            precise: true,
            stored_complete: true,
        },
        Case {
            case: "a TileJSON without tile URLs",
            style: with_data(TILE_JSON_SOURCE_STYLE),
            source: Some(with_data(r#"{"tilejson":"2.1.0","tiles":[]}"#)),
            errors: &[Reason::Other],
            resources: 2,
            precise: false,
            stored_complete: true,
        },
        Case {
            case: "a TileJSON that isn't found",
            style: with_data(TILE_JSON_SOURCE_STYLE),
            source: Some(not_found()),
            errors: &[Reason::NotFound],
            resources: 1,
            precise: true,
            stored_complete: false,
        },
        Case {
            case: "a style without content",
            style: no_content(),
            source: None,
            errors: &[Reason::Other],
            resources: 1,
            precise: false,
            stored_complete: true,
        },
    ];
    for Case { case, style, source, errors: expected, resources, precise, stored_complete } in cases {
        let test = OfflineTest::new();
        let region = test.create_region().expect("region");
        test.respond(Kind::Style, move |_| style.clone());
        if let Some(source) = source {
            test.respond(Kind::Source, move |_| source.clone());
        }
        let errors = collect_errors();
        let status = download_until_inactive(&test, region.id, &world_at_zoom(0.0), Some(Rc::clone(&errors)));
        let reasons: Vec<Reason> = errors.borrow().iter().map(|error| error.reason).collect();
        assert_eq!(expected, reasons, "{case}");
        let counts = (
            status.required_resource_count,
            status.completed_resource_count,
            status.required_tile_count,
            status.required_resource_count_is_precise,
        );
        assert_eq!((resources, resources, 0, precise), counts, "{case}");

        let stored = stored_status(&test, region.id);
        assert_eq!(stored_complete, stored.complete(), "{case}");
        if stored_complete {
            let counts =
                (stored.required_resource_count, stored.required_tile_count, stored.required_resource_count_is_precise);
            assert_eq!((resources, 0, precise), counts, "{case}");
        } else {
            assert!(!stored.required_resource_count_is_precise, "{case}");
        }
    }
}

/// Downloads a region of a style, a TileJSON, and one tile, then invalidates
/// it. The style and the TileJSON have the bodies the case sets.
struct RefreshedRegion {
    test: OfflineTest,
    region: OfflineRegion,
    style: Arc<Mutex<Response>>,
    source: Arc<Mutex<Response>>,
    tile_requests: Arc<AtomicI32>,
    downloaded: OfflineRegionStatus,
}

const REFRESHED_TILE_URL: &str = "http://127.0.0.1:3000/{z}-{x}-{y}.pbf";

impl RefreshedRegion {
    fn new() -> Self {
        let test = OfflineTest::new();
        let region = test.create_region().expect("region");
        let style = Arc::new(Mutex::new(with_data(TILE_JSON_SOURCE_STYLE)));
        let source = Arc::new(Mutex::new(with_data(tile_json(REFRESHED_TILE_URL))));
        let tile_requests = Arc::new(AtomicI32::new(0));
        let body = Arc::clone(&style);
        test.respond(Kind::Style, move |_| body.lock().clone());
        let body = Arc::clone(&source);
        test.respond(Kind::Source, move |_| body.lock().clone());
        let requests = Arc::clone(&tile_requests);
        test.respond(Kind::Tile, move |_| {
            requests.fetch_add(1, Ordering::SeqCst);
            with_data("tile")
        });
        let downloaded = download_until_inactive(&test, region.id, &world_at_zoom(0.0), None);
        invalidate_region(&test, region.id);
        RefreshedRegion { test, region, style, source, tile_requests, downloaded }
    }
}

/// A refresh whose new style or TileJSON fails goes on from the stored
/// copy: it reports the failure, keeps every resource, and refreshes the
/// tiles.
#[test]
fn a_refresh_goes_on_from_the_stored_style_or_tilejson() {
    type Case = (&'static str, bool, fn() -> Response, Reason);
    let no_tiles = || with_data(r#"{"tilejson":"2.1.0","tiles":[]}"#);
    let cases: [Case; 7] = [
        ("a style that isn't found", true, not_found, Reason::NotFound),
        ("a TileJSON that isn't found", false, not_found, Reason::NotFound),
        ("an invalid style", true, || with_data("not JSON"), Reason::Other),
        ("an invalid TileJSON", false, || with_data("not JSON"), Reason::Other),
        ("a style without content", true, no_content, Reason::Other),
        ("a TileJSON without content", false, no_content, Reason::Other),
        ("a TileJSON without tile URLs", false, no_tiles, Reason::Other),
    ];
    for (case, of_style, response, reason) in cases {
        let refreshed = RefreshedRegion::new();
        *(if of_style { &refreshed.style } else { &refreshed.source }).lock() = response();

        let errors = collect_errors();
        let test = &refreshed.test;
        let status = download_until_inactive(test, refreshed.region.id, &world_at_zoom(0.0), Some(Rc::clone(&errors)));
        let reasons: Vec<Reason> = errors.borrow().iter().map(|error| error.reason).collect();
        assert_eq!(vec![reason], reasons, "{case}");
        assert!(status.required_resource_count_is_precise, "{case}");
        let counts = |status: &OfflineRegionStatus| {
            (status.completed_resource_count, status.completed_resource_size, status.completed_tile_count)
        };
        assert_eq!(counts(&refreshed.downloaded), counts(&status), "{case}");
        assert_eq!(2, refreshed.tile_requests.load(Ordering::SeqCst), "{case}");
        let tile = test.db().get(&xyz_tile(REFRESHED_TILE_URL, 0, 0, 0)).expect("tile");
        assert!(!tile.caching.must_revalidate, "{case}");
        let style = test.db().get(&Resource::style(STYLE_URL)).expect("style");
        assert_eq!(TILE_JSON_SOURCE_STYLE.as_bytes(), style.data.expect("data").as_slice(), "{case}");
    }
}

#[test]
fn pausing_from_an_error_stops_the_refresh() {
    let refreshed = RefreshedRegion::new();
    let test = &refreshed.test;
    *refreshed.style.lock() = with_data("not JSON");

    // The observer pauses the download when it reports the invalid style.
    // One request at a time, so that work the pause failed to stop would
    // still be queued when the download resumes.
    let download =
        test.add_download(refreshed.region.id, world_at_zoom(0.0), Arc::<StubFileSource>::clone(&test.file_source));
    download.set_maximum_concurrent_requests(1);
    let (later, stop) = (download.downgrade(), test.run_loop.clone());
    download.set_observer(Some(Rc::new(Observer {
        response_error_fn: Some(Box::new(move |_| {
            later.set_state(OfflineRegionDownloadState::Inactive);
            stop.stop();
        })),
        ..Default::default()
    })));
    download.set_state(OfflineRegionDownloadState::Active);
    test.run_loop.run();
    assert_eq!(1, refreshed.tile_requests.load(Ordering::SeqCst));

    // Resumed with a valid style, the refresh counts each resource once.
    *refreshed.style.lock() = with_data(TILE_JSON_SOURCE_STYLE);
    let completed = run_until_inactive(test, &download, None);
    let stored = download.status();
    assert_eq!((3, 1), (completed.completed_resource_count, completed.completed_tile_count));
    assert_eq!(completed.completed_resource_count, stored.completed_resource_count);
    assert_eq!(completed.completed_resource_size, stored.completed_resource_size);
    assert_eq!(2, refreshed.tile_requests.load(Ordering::SeqCst));
}

/// A download fetches the files that plugin layers' resource properties name
/// in the style alone: their constants and their expressions' literal
/// outputs, other than local files, inline `data:` URIs, and URLs from tile
/// data.
#[test]
fn a_download_fetches_the_files_plugin_layers_name_in_the_style() {
    use mln_style::layer::dynamic::{
        DynamicDefault, DynamicLayerDesc, DynamicPropertyDesc, DynamicStyleLayerType, ResourceSpec, ResourceUse,
    };
    use mln_style::layer::{LayerTypeInfo, PropertyScope, SourceKind};

    use crate::layer::dynamic::{
        DynamicLayerConfig, DynamicLayerHandler, DynamicLayerInstance, DynamicLayerType, DynamicLayerValues,
    };

    struct NoInstance;
    impl DynamicLayerInstance for NoInstance {}
    struct Models;
    impl DynamicLayerHandler for Models {
        fn create_instance(&self, _values: &DynamicLayerValues) -> Box<dyn DynamicLayerInstance> {
            Box::new(NoInstance)
        }
    }

    let resource = |name, scope, data_driven, default| DynamicPropertyDesc {
        name,
        scope,
        data_driven,
        default: DynamicDefault::String(default),
        attribute: None,
        paint_lays_out: false,
        resource: Some(ResourceSpec { usage: ResourceUse::DRAW, kind: 0 }),
        transitions: false,
    };
    let style_type = DynamicStyleLayerType::leak(DynamicLayerDesc {
        info: LayerTypeInfo { name: "test:offline-models", source: SourceKind::Geometry, from_json: true },
        properties: vec![
            resource("model", PropertyScope::Layout, true, "https://example.com/fallback.glb"),
            resource("icon", PropertyScope::Paint, false, ""),
        ],
        reports_content_elevation: false,
    })
    .unwrap();
    let layer_type = DynamicLayerType::leak(DynamicLayerConfig::new(style_type), Arc::new(Models));
    let mut builder = crate::tests::registry_builder();
    builder.add_dynamic_layer_type(layer_type).unwrap();
    let registry = builder.build();

    let test = OfflineTest::new();
    let region = test.create_region().expect("region");
    let style = with_data(
        r#"{"version": 8, "sources": {},
            "layers": [
                {"id": "kinds", "type": "test:offline-models", "source": "s", "source-layer": "cars",
                 "layout": {"model": ["match", ["get", "kind"],
                     "car", "https://example.com/car.glb",
                     "truck", "asset://truck.glb",
                     "local", "FILE:///tmp/local.glb",
                     "inline", "data:application/octet-stream;base64,AA==",
                     ""]},
                 "paint": {"icon": "https://example.com/icon.glb"}},
                {"id": "per-feature", "type": "test:offline-models", "source": "s", "source-layer": "cars",
                 "layout": {"model": ["get", "model"]}},
                {"id": "case-boolean", "type": "test:offline-models", "source": "s", "source-layer": "cars",
                 "layout": {"model": ["case", ["boolean", ["get", "alternate"]],
                     "https://example.com/alt.glb",
                     "https://example.com/car.glb"]}}
            ]}"#
        .to_owned(),
    );
    test.respond(Kind::Style, move |_| style.clone());
    let files = Arc::new(Mutex::new(Vec::new()));
    let (fetched, size) = (Arc::clone(&files), Arc::clone(&test.size));
    test.respond(Kind::Plugin, move |resource| {
        assert_offline(resource);
        fetched.lock().push(resource.url.clone());
        fixture_response(&size, "radar.gif")
    });
    let definition =
        OfflineTilePyramidRegionDefinition::new(STYLE_URL, LatLngBounds::world(), 0.0, 0.0, 1.0, false).unwrap();
    let download = OfflineDownload::new(
        region.id,
        definition.into(),
        Arc::<StubFileSource>::clone(&test.file_source),
        Arc::clone(&test.post),
        registry,
    );
    test.host.borrow_mut().downloads.insert(download);
    let download = TestDownload { host: Rc::clone(&test.host), post: Arc::clone(&test.post), id: region.id };

    let status = run_until_inactive(&test, &download, None);
    let mut fetched = files.lock().clone();
    fetched.sort();
    assert_eq!(
        fetched,
        [
            "https://example.com/alt.glb",
            "https://example.com/car.glb",
            "https://example.com/fallback.glb",
            "https://example.com/icon.glb",
        ]
    );
    assert!(status.complete() && status.required_resource_count_is_precise);
    // The style and the four files (including the default URL for expression fallbacks).
    assert_eq!(status.completed_resource_count, 5);
}
