// Resource providers, URL and header transforms, the cache database and
// offline regions.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::channel;

use httpmock::MockServer;
use mln_engine::storage::offline::{OfflineRegionDownloadState, OfflineTilePyramidRegionDefinition};
use mln_engine::storage::resource::Kind;
use mln_engine::storage::response::Caching;
use mln_engine::storage::{ResourceError, Response};
use mln_runtime::{
    CacheDatabaseOperation, ErrorKind, EventMask, EventSource, ResourceProvider, ResourceRequest, Runtime,
    RuntimeEventKind, RuntimeOptions,
};
use mln_style::geo::{LatLng, LatLngBounds};

use crate::support::{EMPTY_STYLE, EventLog, TempDir, eventually, map, result_of, runtime, wait, wait_err};

fn style_response() -> Response {
    Response { data: Some(Arc::new(EMPTY_STYLE.as_bytes().to_vec())), ..Response::default() }
}

#[test]
fn a_provider_serves_a_scheme_the_library_cant_load() {
    let runtime = runtime();
    let seen = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let record = Arc::clone(&seen);
    wait(runtime.set_resource_provider(move |request: ResourceRequest| {
        record.lock().push((request.resource().kind, request.resource().url.clone()));
        assert!(!request.is_cancelled());
        request.respond(style_response()).unwrap();
    }));
    let map = map(&runtime);
    wait(map.set_style_url("custom://styles/empty"));
    assert_eq!(vec![(Kind::Style, "custom://styles/empty".to_owned())], *seen.lock());
    assert_eq!(EMPTY_STYLE, wait(map.loaded_style_json()));
}

#[test]
fn a_provider_answers_later_from_another_thread() {
    let runtime = runtime();
    let (requests, received) = channel();
    wait(runtime.set_resource_provider(move |request: ResourceRequest| requests.send(request).unwrap()));
    let map = map(&runtime);
    let style = map.set_style_url("custom://late");
    received.recv().unwrap().respond(style_response()).unwrap();
    wait(style);
}

/// Hands each request to the test, then stays in the call until the test
/// opens its gate, as a provider thread that the system preempts there
/// does.
struct Lingering {
    requests: std::sync::mpsc::Sender<ResourceRequest>,
    gate: parking_lot::Mutex<std::sync::mpsc::Receiver<()>>,
    dropped: Arc<AtomicBool>,
}

impl ResourceProvider for Lingering {
    fn request(&self, request: ResourceRequest) {
        self.requests.send(request).unwrap();
        let _ = self.gate.lock().recv();
    }
}

impl Drop for Lingering {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

#[test]
fn a_replacement_completes_after_the_call_to_the_provider_it_replaces() {
    let runtime = runtime();
    let (requests, received) = channel();
    let (open, gate) = channel();
    let dropped = Arc::new(AtomicBool::new(false));
    let provider = Lingering { requests, gate: parking_lot::Mutex::new(gate), dropped: Arc::clone(&dropped) };
    wait(runtime.set_resource_provider(provider));
    let map = map(&runtime);
    let style = map.set_style_url("custom://lingering");
    let request = received.recv().unwrap();

    // A host frees a provider's state on its release, so once the provider is
    // replaced, nothing may still be calling it. The call returns once the
    // replacement is on its way.
    let cleared = runtime.clear_resource_provider().unwrap();
    // While the call stays in the provider, the replacement neither drops it
    // nor completes.
    assert!(!cleared.is_complete());
    assert!(!dropped.load(Ordering::SeqCst));
    drop(open);
    result_of(cleared).unwrap();
    assert!(dropped.load(Ordering::SeqCst));
    request.respond(style_response()).unwrap();
    wait(style);
}

/// Serves only the URLs under a prefix.
struct Routed {
    prefix: &'static str,
    served: Arc<AtomicUsize>,
}

impl ResourceProvider for Routed {
    fn serves(&self, _kind: Kind, url: &str) -> bool {
        url.starts_with(self.prefix)
    }

    fn request(&self, request: ResourceRequest) {
        self.served.fetch_add(1, Ordering::SeqCst);
        request.respond(style_response()).unwrap();
    }
}

#[test]
fn a_provider_passes_through_or_leaves_what_it_doesnt_serve() {
    let server = MockServer::start();
    let style = server.mock(|when, then| {
        when.method("GET").path("/style.json");
        then.status(200).body(EMPTY_STYLE);
    });
    let runtime = runtime();
    let served = Arc::new(AtomicUsize::new(0));
    wait(runtime.set_resource_provider(Routed { prefix: "custom://", served: Arc::clone(&served) }));
    let map = map(&runtime);
    wait(map.set_style_url(server.url("/style.json")));
    assert_eq!((0, 1), (served.load(Ordering::SeqCst), style.calls()));

    wait(runtime.set_resource_provider(|request: ResourceRequest| request.pass_through().unwrap()));
    wait(runtime.run_cache_database_operation(CacheDatabaseOperation::Clear));
    wait(map.set_style_url(server.url("/style.json?again")));
    assert_eq!(2, style.calls());

    wait(runtime.clear_resource_provider());
    assert_eq!(ErrorKind::Failed, wait_err(map.set_style_url("custom://styles/empty")).kind);
}

#[test]
fn a_request_dropped_unanswered_fails() {
    let runtime = runtime();
    wait(runtime.set_resource_provider(drop::<ResourceRequest>));
    let map = map(&runtime);
    let error = wait_err(map.set_style_url("custom://dropped"));
    assert_eq!(ErrorKind::Failed, error.kind);
    assert!(error.message.contains("without a response"), "{}", error.message);
}

#[test]
fn a_scheme_that_nothing_loads_fails_and_says_why() {
    let runtime = runtime();
    let map = map(&runtime);
    let error = wait_err(map.set_style_url("jar://user:password@archive/style.json?access_token=secret#token"));
    assert!(error.message.contains(r#"unsupported URL scheme "jar""#), "{}", error.message);
    assert!(error.message.contains(r#""jar://archive/style.json""#), "{}", error.message);
    assert!(error.message.contains("register a resource provider"), "{}", error.message);
    for secret in ["user", "password", "access_token", "secret"] {
        assert!(!error.message.contains(secret), "{}", error.message);
    }

    wait(runtime.set_resource_provider(|request: ResourceRequest| request.pass_through().unwrap()));
    let error = wait_err(map.set_style_url("jar:file:/packaged/style.json"));
    assert!(error.message.contains("the registered resource provider declined"), "{}", error.message);
}

#[test]
fn a_not_modified_answer_delivers_the_cached_copy() {
    let dir = TempDir::new();
    let options = RuntimeOptions { cache_path: Some(dir.path("cache.db")), ..RuntimeOptions::default() };
    let runtime = Runtime::new(&options).unwrap();
    let revalidations = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&revalidations);
    wait(runtime.set_resource_provider(move |request: ResourceRequest| {
        if request.resource().prior_data.is_some() {
            counted.fetch_add(1, Ordering::SeqCst);
            assert_eq!(Some("\"v1\""), request.resource().prior_etag.as_deref());
            request.respond(Response { not_modified: true, ..Response::default() }).unwrap();
        } else {
            // A copy that the cache keeps, but must check before each use.
            let caching =
                Caching { expires: Some(mln_engine::storage::chrono::Timestamp::from_secs(1)), must_revalidate: true };
            let response = Response { etag: Some("\"v1\"".to_owned()), caching, ..style_response() };
            request.respond(response).unwrap();
        }
    }));
    let first = map(&runtime);
    wait(first.set_style_url("custom://cached"));
    let second = map(&runtime);
    wait(second.set_style_url("custom://cached"));
    assert_eq!(EMPTY_STYLE, wait(second.loaded_style_json()));
    assert_eq!(1, revalidations.load(Ordering::SeqCst));
}

#[test]
fn a_cancelled_request_calls_back_and_takes_no_answer() {
    let runtime = runtime();
    let (requests, held) = channel();
    wait(runtime.set_resource_provider(move |request: ResourceRequest| requests.send(request).unwrap()));
    let map = map(&runtime);
    let load = map.set_style_url("custom://never").unwrap();
    let request = held.recv().unwrap();
    let (cancelled, on_cancel) = channel();
    request.on_cancel(move || cancelled.send(()).unwrap()).unwrap();
    assert_eq!(ErrorKind::InvalidState, request.on_cancel(|| {}).unwrap_err().kind);

    // A new style load drops the first one's request.
    wait(map.set_style_json(EMPTY_STYLE));
    assert_eq!(ErrorKind::Cancelled, load.wait().unwrap_err().kind);
    on_cancel.recv().unwrap();
    assert!(request.is_cancelled());
    assert_eq!(ErrorKind::Cancelled, request.on_cancel(|| {}).unwrap_err().kind);
    assert_eq!(ErrorKind::InvalidState, request.respond(style_response()).unwrap_err().kind);
}

#[test]
fn a_resource_transform_rewrites_or_fails_requests() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method("GET").path("/style.json");
        then.status(200).body(EMPTY_STYLE);
    });
    let runtime = runtime();
    let base = server.base_url();
    wait(runtime.set_resource_transform(move |kind, url, done| {
        if url.contains("blocked") {
            done(Err(ResourceError::new(mln_engine::storage::response::Reason::Other, "blocked by the transform")));
        } else {
            assert_eq!(Kind::Style, kind);
            done(Ok(url.replace("http://nowhere.invalid", &base)));
        }
    }));
    let map = map(&runtime);
    wait(map.set_style_url("http://nowhere.invalid/style.json"));
    let error = wait_err(map.set_style_url("http://nowhere.invalid/blocked.json"));
    assert!(error.message.contains("blocked by the transform"), "{}", error.message);

    wait(runtime.clear_resource_transform());
    assert_eq!(ErrorKind::Failed, wait_err(map.set_style_url("http://nowhere.invalid/style.json?2")).kind);
}

#[test]
fn a_header_transform_adds_headers() {
    let server = MockServer::start();
    let style = server.mock(|when, then| {
        when.method("GET").path("/style.json").header("x-token", "secret").header("user-agent", "CustomApp/1.0");
        then.status(200).body(EMPTY_STYLE);
    });
    let runtime = runtime();
    wait(runtime.set_http_header_transform(|kind, _url| {
        assert_eq!(Kind::Style, kind);
        vec![
            ("X-Token".to_owned(), "secret".to_owned()),
            ("User-Agent".to_owned(), "CustomApp/1.0".to_owned()),
            ("Range".to_owned(), "bytes=0-1".to_owned()),
        ]
    }));
    let map = map(&runtime);
    wait(map.set_style_url(server.url("/style.json")));
    assert_eq!(1, style.calls());

    wait(runtime.clear_http_header_transform());
    assert_eq!(ErrorKind::Failed, wait_err(map.set_style_url(server.url("/style.json?2"))).kind);
}

#[test]
fn runtime_user_agent_is_validated_and_sent() {
    for bad in ["", "   ", "bad\r\nagent", "café/1.0"] {
        let error = Runtime::new(&RuntimeOptions { user_agent: Some(bad.to_owned()), ..RuntimeOptions::default() })
            .unwrap_err();
        assert_eq!(ErrorKind::InvalidArgument, error.kind, "{bad:?}");
    }

    let server = MockServer::start();
    let default_req = server.mock(|when, then| {
        when.method("GET").path("/default.json").header("user-agent", "io.openbeta");
        then.status(200).body(EMPTY_STYLE);
    });
    let override_req = server.mock(|when, then| {
        when.method("GET").path("/override.json").header("user-agent", "PerHost/2.0");
        then.status(200).body(EMPTY_STYLE);
    });
    let runtime = crate::support::TestRuntime(
        Runtime::new(&RuntimeOptions { user_agent: Some("io.openbeta".to_owned()), ..RuntimeOptions::default() })
            .unwrap(),
    );
    let map = map(&runtime);
    wait(map.set_style_url(server.url("/default.json")));
    assert_eq!(1, default_req.calls());

    wait(runtime.set_http_header_transform(|_, _| vec![("User-Agent".to_owned(), "PerHost/2.0".to_owned())]));
    wait(map.set_style_url(server.url("/override.json")));
    assert_eq!(1, override_req.calls());
}

#[test]
fn cache_operations_change_what_the_ambient_cache_serves() {
    let server = MockServer::start();
    let fresh = server.mock(|when, then| {
        when.method("GET").path("/style.json").header_missing("if-none-match");
        then.status(200).header("Cache-Control", "max-age=3600").header("ETag", "\"v1\"").body(EMPTY_STYLE);
    });
    let revalidated = server.mock(|when, then| {
        when.method("GET").path("/style.json").header("if-none-match", "\"v1\"");
        then.status(304).header("Cache-Control", "max-age=3600").header("ETag", "\"v1\"");
    });
    let dir = TempDir::new();
    let options = RuntimeOptions { cache_path: Some(dir.path("cache.db")), ..RuntimeOptions::default() };
    let runtime = Runtime::new(&options).unwrap();
    let bounds = LatLngBounds::hull(LatLng::new(1.0, 2.0).unwrap(), LatLng::new(3.0, 4.0).unwrap());
    let definition =
        OfflineTilePyramidRegionDefinition::new("custom://style.json", bounds, 0.0, 0.0, 1.0, false).unwrap().into();
    wait(runtime.offline().create_region(definition, b"kept".to_vec()));
    let regions = || wait(runtime.offline().regions()).len();
    let map = map(&runtime);
    let load = || wait(map.set_style_url(server.url("/style.json")));
    let calls = || (fresh.calls(), revalidated.calls());

    load();
    assert_eq!((1, 0), calls());
    // The cache serves a fresh style without the network.
    load();
    assert_eq!((1, 0), calls());
    // An invalidated style shows at once, and revalidates.
    wait(runtime.run_cache_database_operation(CacheDatabaseOperation::Invalidate));
    load();
    // Nothing reports the revalidation, which goes on after the load.
    eventually(|| calls() == (1, 1));
    // A cleared cache loads it again, and keeps the offline regions.
    wait(runtime.run_cache_database_operation(CacheDatabaseOperation::Clear));
    load();
    assert_eq!((2, 1), calls());
    assert_eq!(1, regions());
    wait(runtime.run_cache_database_operation(CacheDatabaseOperation::Pack));
    load();
    assert_eq!((2, 1), calls());
    // A reset database is empty.
    wait(runtime.run_cache_database_operation(CacheDatabaseOperation::Reset));
    assert_eq!(0, regions());
    load();
    assert_eq!((3, 1), calls());

    wait(runtime.set_maximum_ambient_cache_size(1 << 20));
    wait(map.release());
    wait(runtime.release());
}

/// With `memory-cache` and without `sqlite-cache`, the same operations act on
/// the in-memory cache.
#[cfg(has_memory_cache)]
#[test]
fn cache_operations_change_what_the_memory_cache_serves() {
    let server = MockServer::start();
    let fresh = server.mock(|when, then| {
        when.method("GET").path("/style.json").header_missing("if-none-match");
        then.status(200).header("Cache-Control", "max-age=3600").header("ETag", "\"v1\"").body(EMPTY_STYLE);
    });
    let revalidated = server.mock(|when, then| {
        when.method("GET").path("/style.json").header("if-none-match", "\"v1\"");
        then.status(304).header("Cache-Control", "max-age=3600").header("ETag", "\"v1\"");
    });
    let runtime = Runtime::new(&RuntimeOptions::default()).unwrap();
    let map = map(&runtime);
    let load = || wait(map.set_style_url(server.url("/style.json")));
    let calls = || (fresh.calls(), revalidated.calls());

    load();
    assert_eq!((1, 0), calls());
    // The cache serves a fresh style without the network.
    load();
    assert_eq!((1, 0), calls());
    // An invalidated style shows at once, and revalidates.
    wait(runtime.run_cache_database_operation(CacheDatabaseOperation::Invalidate));
    load();
    eventually(|| calls() == (1, 1));
    // A cleared cache loads it again.
    wait(runtime.run_cache_database_operation(CacheDatabaseOperation::Clear));
    load();
    assert_eq!((2, 1), calls());
    // Packing has nothing to do.
    wait(runtime.run_cache_database_operation(CacheDatabaseOperation::Pack));
    load();
    assert_eq!((2, 1), calls());
    // Resetting empties it too.
    wait(runtime.run_cache_database_operation(CacheDatabaseOperation::Reset));
    load();
    assert_eq!((3, 1), calls());
    // A cache of no size keeps nothing.
    wait(runtime.set_maximum_ambient_cache_size(0));
    load();
    load();
    assert_eq!((5, 1), calls());

    wait(map.release());
    wait(runtime.release());
}

#[test]
fn cache_settings_sent_before_the_first_map_reach_its_requests() {
    let server = MockServer::start();
    let style = server.mock(|when, then| {
        when.method("GET").path("/style.json");
        then.status(200).header("Cache-Control", "max-age=3600").body(EMPTY_STYLE);
    });
    let dir = TempDir::new();
    let options = RuntimeOptions { cache_path: Some(dir.path("cache.db")), ..RuntimeOptions::default() };
    let runtime = Runtime::new(&options).unwrap();
    // A cache of no size keeps nothing while the database has no regions.
    wait(runtime.set_maximum_ambient_cache_size(0));
    assert_eq!(0, wait(runtime.offline().regions()).len());
    let map = map(&runtime);
    wait(map.set_style_url(server.url("/style.json")));
    wait(map.set_style_url(server.url("/style.json")));
    assert_eq!(2, style.calls());
    wait(map.release());
    wait(runtime.release());
}

#[test]
fn a_runtime_without_maps_runs_cache_and_offline_calls_and_releases() {
    let untouched = runtime();
    wait(untouched.release());

    let runtime = runtime();
    assert_eq!(0, wait(runtime.offline().regions()).len());
    wait(runtime.set_maximum_ambient_cache_size(1 << 20));
    wait(runtime.run_cache_database_operation(CacheDatabaseOperation::Clear));
    wait(runtime.release());
}

/// A provider that holds the thread that drops it, the runtime's, until its
/// gate opens.
struct Gate {
    entered: std::sync::mpsc::Sender<()>,
    gate: parking_lot::Mutex<std::sync::mpsc::Receiver<()>>,
}

impl ResourceProvider for Gate {
    fn request(&self, _request: ResourceRequest) {}
}

impl Drop for Gate {
    fn drop(&mut self) {
        let _ = self.entered.send(());
        let _ = self.gate.lock().recv();
    }
}

#[test]
fn an_offline_operation_sent_before_a_release_completes_first() {
    let dir = TempDir::new();
    let cache = dir.path("release.db");
    let bounds = LatLngBounds::hull(LatLng::new(1.0, 2.0).unwrap(), LatLng::new(3.0, 4.0).unwrap());
    let definition =
        OfflineTilePyramidRegionDefinition::new("custom://style.json", bounds, 0.0, 0.0, 1.0, false).unwrap().into();
    let runtime =
        Runtime::new(&RuntimeOptions { cache_path: Some(cache.clone()), ..RuntimeOptions::default() }).unwrap();
    // The gate holds the runtime's thread until the release is sent, so the
    // release reaches the thread before the database's answer: a replaced
    // provider is dropped there.
    let (open, gate) = channel::<()>();
    let (entered, parked) = channel::<()>();
    wait(runtime.set_resource_provider(Gate { entered, gate: parking_lot::Mutex::new(gate) }));
    let cleared = runtime.clear_resource_provider();
    parked.recv().unwrap();
    let (record, order) = channel();
    let record_created = record.clone();
    let created = runtime.offline().create_region(definition, b"raced".to_vec()).unwrap();
    created.on_complete(move |result| drop(record_created.send(result.map(|_| "created").map_err(|e| e.message))));
    let released = runtime.release().unwrap();
    released.on_complete(move |result| drop(record.send(result.map(|()| "released").map_err(|e| e.message))));
    drop(open);
    wait(cleared);
    let next = || order.recv().unwrap();
    assert_eq!([Ok("created"), Ok("released")], [next(), next()]);

    let reopened = Runtime::new(&RuntimeOptions { cache_path: Some(cache), ..RuntimeOptions::default() }).unwrap();
    assert_eq!(1, wait(reopened.offline().regions()).len());
    wait(reopened.release());
}

#[test]
fn a_merge_takes_only_a_readable_database_file() {
    let dir = TempDir::new();
    let side = dir.path("side.db");
    let missing = dir.path("missing.db");
    let bounds = LatLngBounds::hull(LatLng::new(1.0, 2.0).unwrap(), LatLng::new(3.0, 4.0).unwrap());
    let definition =
        OfflineTilePyramidRegionDefinition::new("custom://style.json", bounds, 0.0, 0.0, 1.0, false).unwrap().into();
    let writer = Runtime::new(&RuntimeOptions { cache_path: Some(side.clone()), ..RuntimeOptions::default() }).unwrap();
    wait(writer.offline().create_region(definition, b"side".to_vec()));
    wait(writer.release());

    let runtime = runtime();
    let offline = runtime.offline();
    for path in [missing.to_str().unwrap(), "", ":memory:", "file::memory:"] {
        let error = offline.merge_regions(path).unwrap_err();
        assert_eq!(ErrorKind::InvalidArgument, error.kind, "{path}");
        assert!(error.message.contains("readable database file"), "{}", error.message);
    }
    assert!(!missing.exists());
    let merged = wait(offline.merge_regions(side.to_str().unwrap()));
    assert_eq!(vec![b"side".to_vec()], merged.iter().map(|region| region.metadata.clone()).collect::<Vec<_>>());
    assert_eq!(merged, wait(offline.regions()));
}

#[test]
fn an_offline_region_downloads_and_reports_its_progress() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method("GET").path("/style.json");
        then.status(200).body(EMPTY_STYLE);
    });
    let dir = TempDir::new();
    let options = RuntimeOptions { cache_path: Some(dir.path("cache.db")), ..RuntimeOptions::default() };
    let runtime = Runtime::new(&options).unwrap();
    let log = EventLog::install(&runtime);
    let offline = runtime.offline();

    let bounds = LatLngBounds::hull(LatLng::new(1.0, 2.0).unwrap(), LatLng::new(3.0, 4.0).unwrap());
    let definition = OfflineTilePyramidRegionDefinition::new(server.url("/style.json"), bounds, 0.0, 0.0, 1.0, false)
        .unwrap()
        .into();
    let region = wait(offline.create_region(definition, b"one".to_vec()));
    let id = region.id;
    assert_eq!(vec![region.clone()], wait(offline.regions()));
    assert_eq!(Some(region), wait(offline.region(id)));
    assert_eq!(None, wait(offline.region(id + 1)));
    assert_eq!(b"two", wait(offline.update_region_metadata(id, b"two".to_vec())).metadata.as_slice());

    assert_eq!(ErrorKind::InvalidArgument, offline.set_region_observed(id, EventMask::ALL).unwrap_err().kind);
    wait(offline.set_region_observed(id, EventMask::ALL_RUNTIME_EVENTS));
    wait(offline.set_region_download_state(id, OfflineRegionDownloadState::Active));
    let done = log.wait_for(|event| {
        matches!(&event.kind, RuntimeEventKind::OfflineRegionStatusChanged { region_id, status }
            if *region_id == id && status.complete() && status.download_state == OfflineRegionDownloadState::Inactive)
    });
    assert_eq!(EventSource::Runtime, done.source);
    assert!(wait(offline.region_status(id)).complete());

    // The style came without caching headers, so it was stale on arrival,
    // and stays usable.
    let expiry = wait(offline.region_expiry(id));
    assert!(expiry.stale_after.is_some());
    assert_eq!(None, expiry.usable_offline_until);
    assert_eq!((1, 0), (expiry.stale_resource_count, expiry.unusable_resource_count));

    wait(offline.invalidate_region(id));
    wait(offline.delete_region(id));
    assert_eq!(wait(offline.regions()), Vec::<mln_engine::storage::offline::OfflineRegion>::new());
    assert_eq!(ErrorKind::NotFound, wait_err(offline.region_status(id)).kind);
    assert_eq!(ErrorKind::NotFound, wait_err(offline.region_expiry(id)).kind);
    assert_eq!(ErrorKind::NotFound, wait_err(offline.delete_region(id)).kind);
    assert_eq!(ErrorKind::NotFound, wait_err(offline.set_region_observed(id, EventMask::NONE)).kind);
    wait(runtime.release());
}
