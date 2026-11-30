// The offline region API of DatabaseFileSource. C++ has no gtests for it;
// these follow the region lifecycle that the C ABI suite drives through it
// (tools/c-abi-test/testdata/tests/native/abi/resources/offline.c).

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use httpmock::MockServer;
use mln_style::geo::{LatLng, LatLngBounds};

use super::TempDir;
use crate::offline::database_file_source::{DatabaseFileSourceExt, RegionDatabase, region_database};
use crate::storage::file_source::FileSource;
use crate::storage::offline::{
    OfflineRegion, OfflineRegionDefinition, OfflineRegionDownloadState, OfflineRegionObserver, OfflineRegionStatus,
    OfflineTilePyramidRegionDefinition,
};
use crate::storage::offline_database::{DatabaseError, OfflineDatabase};
use crate::storage::{OnlineFileSource, Resource, Responder, Response};

/// A style without subresources.
const STYLE: &str = r#"{"version":8,"sources":{},"layers":[]}"#;

/// Calls `operation` with a callback and waits for its result.
fn wait<T: Send + 'static>(operation: impl FnOnce(Box<dyn FnOnce(T) + Send>)) -> T {
    let (tx, rx) = channel();
    operation(Box::new(move |result| tx.send(result).unwrap()));
    rx.recv().expect("callback")
}

/// A database file source with its database in `dir`.
fn database_file_source(dir: &TempDir) -> RegionDatabase {
    region_database(
        &dir.path("cache.db"),
        Some(Arc::new(OnlineFileSource::new(Arc::default()))),
        crate::tests::registry(),
    )
}

fn definition(style_url: &str) -> OfflineRegionDefinition {
    let bounds = LatLngBounds::hull(LatLng::new(1.0, 2.0).unwrap(), LatLng::new(3.0, 4.0).unwrap());
    OfflineTilePyramidRegionDefinition::new(style_url, bounds, 0.0, 0.0, 1.0, false).unwrap().into()
}

/// A server with a style that has no subresources.
fn style_server() -> MockServer {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method("GET").path("/style.json");
        then.status(200).body(STYLE);
    });
    server
}

/// A network that hands each request it gets to the test to answer.
struct HeldNetwork(Sender<Responder>);

impl FileSource for HeldNetwork {
    fn load(&self, _resource: &Resource, responder: Responder) {
        let _ = self.0.send(responder);
    }

    fn can_request(&self, _resource: &Resource) -> bool {
        true
    }
}

/// Sends every status the region reports.
struct StatusObserver(Sender<OfflineRegionStatus>);

impl OfflineRegionObserver for StatusObserver {
    fn status_changed(&self, status: OfflineRegionStatus) {
        let _ = self.0.send(status);
    }
}

fn observe(source: &RegionDatabase, region: &OfflineRegion) -> Receiver<OfflineRegionStatus> {
    let (tx, rx) = channel();
    wait(|done| source.set_offline_region_observer(region.id, Some(Box::new(StatusObserver(tx))), done)).unwrap();
    rx
}

/// Waits for the download to finish.
fn wait_until_complete(statuses: &Receiver<OfflineRegionStatus>) -> OfflineRegionStatus {
    loop {
        let status = statuses.recv().expect("status");
        if status.complete() && status.download_state == OfflineRegionDownloadState::Inactive {
            return status;
        }
    }
}

#[test]
fn a_region_lives_from_creation_to_deletion() {
    let dir = TempDir::new();
    let source = database_file_source(&dir);
    let server = style_server();
    let style_url = server.url("/style.json");

    let region = wait(|done| source.create_offline_region(&definition(&style_url), &b"one".to_vec(), done)).unwrap();
    assert_eq!(b"one", region.metadata.as_slice());
    assert_eq!(vec![region.clone()], wait(|done| source.list_offline_regions(done)).unwrap());
    assert_eq!(Some(region.clone()), wait(|done| source.get_offline_region(region.id, done)).unwrap());
    assert_eq!(None, wait(|done| source.get_offline_region(region.id + 1, done)).unwrap());

    let updated = wait(|done| source.update_offline_metadata(region.id, &b"two".to_vec(), done)).unwrap();
    assert_eq!(b"two", updated.metadata.as_slice());
    assert_eq!(Some(updated), wait(|done| source.get_offline_region(region.id, done)).unwrap());

    let status = wait(|done| source.get_offline_region_status(region.id, done)).unwrap();
    assert_eq!(OfflineRegionDownloadState::Inactive, status.download_state);
    assert_eq!(0, status.completed_resource_count);

    let statuses = observe(&source, &region);
    wait(|done| source.set_offline_region_download_state(region.id, OfflineRegionDownloadState::Active, done)).unwrap();
    let status = wait_until_complete(&statuses);
    assert_eq!(1, status.completed_resource_count);
    let status = wait(|done| source.get_offline_region_status(region.id, done)).unwrap();
    assert_eq!(1, status.completed_resource_count);
    assert!(status.complete());

    wait(|done| source.invalidate_offline_region(region.id, done)).unwrap();
    wait(|done| source.delete_offline_region(region.id, done)).unwrap();
    assert_eq!(wait(|done| source.list_offline_regions(done)).unwrap(), Vec::<OfflineRegion>::new());
    let id = region.id;
    let not_found =
        |result: Result<(), DatabaseError>| matches!(result, Err(DatabaseError::RegionNotFound(i)) if i == id);
    assert!(not_found(wait(|done| source.get_offline_region_status(id, done)).map(|_| ())));
    assert!(not_found(wait(|done| source.set_offline_region_download_state(
        id,
        OfflineRegionDownloadState::Active,
        done
    ))));
    assert!(not_found(wait(|done| source.set_offline_region_observer(id, None, done))));
    assert!(not_found(wait(|done| source.invalidate_offline_region(id, done))));
    assert!(not_found(wait(|done| source.delete_offline_region(id, done))));
    assert!(not_found(wait(|done| source.update_offline_metadata(id, &Vec::new(), done)).map(|_| ())));
}

#[test]
fn a_deleted_region_stops_downloading() {
    let dir = TempDir::new();
    let (network, requests) = channel();
    let source = region_database(&dir.path("cache.db"), Some(Arc::new(HeldNetwork(network))), crate::tests::registry());
    let region =
        wait(|done| source.create_offline_region(&definition("http://example.com/style.json"), &Vec::new(), done))
            .unwrap();
    let statuses = observe(&source, &region);
    wait(|done| source.set_offline_region_download_state(region.id, OfflineRegionDownloadState::Active, done)).unwrap();
    let style = requests.recv().unwrap();
    wait(|done| source.delete_offline_region(region.id, done)).unwrap();
    assert!(statuses.try_iter().all(|status| !status.complete()));

    // The style answers after the deletion; the download it belonged to is
    // gone, so the observer hears nothing more, once what the answer sent
    // to the database's thread has run.
    let mut response = Response::new();
    response.data = Some(Arc::new(STYLE.as_bytes().to_vec()));
    style.send(response);
    wait(|done| source.list_offline_regions(done)).unwrap();
    assert!(statuses.try_recv().is_err());
    assert!(requests.try_recv().is_err());
}

// The C ABI suite's a_download_refreshes_an_invalidated_region:
// a download after invalidating the region revalidates the style with the
// server, and a 304 keeps it.
#[test]
fn a_download_refreshes_an_invalidated_region() {
    let dir = TempDir::new();
    let source = database_file_source(&dir);
    let server = MockServer::start();
    let revalidated = server.mock(|when, then| {
        when.method("GET").path("/style.json").header("If-None-Match", "\"style-1\"");
        then.status(304).header("Cache-Control", "max-age=3600");
    });
    let fetched = server.mock(|when, then| {
        when.method("GET").path("/style.json");
        then.status(200).header("ETag", "\"style-1\"").body(STYLE);
    });

    let region =
        wait(|done| source.create_offline_region(&definition(&server.url("/style.json")), &Vec::new(), done)).unwrap();
    let statuses = observe(&source, &region);
    wait(|done| source.set_offline_region_download_state(region.id, OfflineRegionDownloadState::Active, done)).unwrap();
    let downloaded = wait_until_complete(&statuses);
    assert_eq!((1, 0), (fetched.calls(), revalidated.calls()));

    wait(|done| source.invalidate_offline_region(region.id, done)).unwrap();
    wait(|done| source.set_offline_region_download_state(region.id, OfflineRegionDownloadState::Active, done)).unwrap();
    let refreshed = wait_until_complete(&statuses);
    assert_eq!((1, 1), (fetched.calls(), revalidated.calls()));
    assert_eq!(downloaded.completed_resource_count, refreshed.completed_resource_count);
    assert_eq!(downloaded.completed_resource_size, refreshed.completed_resource_size);
}

#[test]
fn merging_copies_the_regions_of_another_database() {
    let dir = TempDir::new();
    let side_path = dir.path("side.db");
    let side_region = OfflineDatabase::new(&side_path)
        .create_region(&definition("http://example.com/style.json"), &b"side".to_vec())
        .unwrap();
    let source = database_file_source(&dir);

    let merged = wait(|done| source.merge_offline_regions(&side_path, done)).unwrap();
    assert_eq!(1, merged.len());
    assert_eq!(side_region.definition, merged[0].definition);
    assert_eq!(b"side", merged[0].metadata.as_slice());
    assert_eq!(merged, wait(|done| source.list_offline_regions(done)).unwrap());

    let missing = wait(|done| source.merge_offline_regions(&dir.path("missing.db"), done));
    assert!(matches!(&missing, Err(DatabaseError::Failed(message)) if message.contains("user_version")), "{missing:?}");
}
