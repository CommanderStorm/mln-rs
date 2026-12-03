//! An offline region downloaded into a database on disk, its style,
//! sprite, glyphs and tiles from a server over the simulated network
//! (`support::network`).

use std::cell::Cell;
use std::rc::Rc;

use mln_engine::bench::RegionWorker;
use mln_engine::storage::offline::{
    OfflineRegionDownloadState, OfflineRegionObserver, OfflineRegionStatus, OfflineTilePyramidRegionDefinition,
};
use mln_style::geo::{LatLng, LatLngBounds};

use crate::scenario::{Bench, Kind, Scenario};
use crate::support::fixtures::{Fixtures, Tiles};
use crate::support::network::{Counts, LOCAL, Network, Serve, Server};

pub(crate) const SCENARIOS: &[Scenario] = &[Scenario {
    name: "macro/download/bay-area",
    kind: Kind::Macro,
    question: "What does downloading an offline region of a city and its surroundings, from zoom 0 to 14, cost per tile?",
    run: bay_area,
}];

/// How many frames the download may take: a minute.
const FRAME_LIMIT: u64 = 3_600;

/// The download's last status, as its observer hears it.
#[derive(Clone, Default)]
struct Progress(Rc<Cell<OfflineRegionStatus>>);

impl OfflineRegionObserver for Progress {
    fn status_changed(&self, status: OfflineRegionStatus) {
        self.0.set(status);
    }
}

/// The question: what does downloading the San Francisco Bay Area for
/// offline use cost, Liberty's style and its tiles of zooms 0 to 14, per
/// tile: queuing the 5,969 tiles that the region covers, requesting each,
/// and storing what comes in a database on disk? The server holds central
/// San Francisco's 250 tiles and answers each other tile with a 404, as a
/// tile server does a tile it lacks, which the download stores as a tile
/// with no content: the fixtures hold too few tiles for a region of
/// thousands. Every tile goes through the same queue, request and insert;
/// only those with content are compressed and stored with their data. Over `local`, each answer comes the frame after its request,
/// since the question is the device's work, not the wait. Each frame is a
/// part, from creating the region until it has every resource; the
/// network's work between frames is left out. The heap counts are Rust's:
/// SQLite's own allocations, its page cache included, aren't counted.
fn bay_area(bench: &mut Bench) {
    let fixtures = Fixtures::open(bench);
    let server = Server::new(&fixtures, &fixtures.style(Tiles::Street), Serve::Tiles);
    let mut network = Network::new(server, LOCAL);
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().join("offline.db");
    let path = path.to_str().expect("a UTF-8 path");
    let mut database = RegionWorker::new(path, network.online(), mln_builtins::registry());
    let point = |lat: f64, lng: f64| LatLng::new(lat, lng).expect("a point");
    let bounds = LatLngBounds::hull(point(37.2, -123.0), point(38.3, -121.5));
    let definition = OfflineTilePyramidRegionDefinition::new(Server::style_url(), bounds, 0.0, 14.0, 1.0, false)
        .expect("a region")
        .into();

    let progress = Progress::default();
    bench.measure(|| database.download(&definition, Box::new(progress.clone())).expect("the download starts"));
    for frame in 1.. {
        bench.measure(|| while network.pump() | database.run() {});
        network.advance();
        if progress.0.get().download_state == OfflineRegionDownloadState::Inactive && network.is_idle() {
            break;
        }
        assert!(frame < FRAME_LIMIT, "the download isn't done after {FRAME_LIMIT} frames");
    }
    let status = progress.0.get();
    assert!(status.complete(), "the download has every resource");
    bench.per("tile", status.required_tile_count);
    bench.count("tiles_stored", status.completed_tile_count);
    bench.bytes("bytes_stored", status.completed_resource_size);
    network.counts().declare(bench, Counts::default());
}
