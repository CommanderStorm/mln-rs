//! End-to-end validation of unified asynchronous `SourcePlugin`, `TileRequest`,
//! map invalidation, and `mln_delivery_queue` built purely on the C Plugin ABI
//! (`mln_plugin` and `libmaplibre_native_c`).

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::{self, ThreadId};

use common::{CDeliveryQueue, CMapHost, RegistryBuilder};
use mln_plugin::{
    CanonicalTileId, LatLng, LatLngBounds, SourcePlugin, SourceTypeOptions, Status, TileCancelInfo, TileFetchInfo,
    TileRequest, TileResponse, TileTimes,
};
use mln_plugin_c::abi::raw::STATUS_NATIVE_ERROR as MLN_STATUS_NATIVE_ERROR;

const FULL_TILE_GEOJSON_TEMPLATE: &str = r#"{
  "type": "FeatureCollection",
  "features": [
    {
      "type": "Feature",
      "properties": { "tag": "__TAG__", "color": "__COLOR__" },
      "geometry": {
        "type": "Polygon",
        "coordinates": [[
          [-170.0, -80.0],
          [ 170.0, -80.0],
          [ 170.0,  80.0],
          [-170.0,  80.0],
          [-170.0, -80.0]
        ]]
      }
    }
  ]
}"#;

fn full_tile_geojson(tag: &str, color: &str) -> String {
    FULL_TILE_GEOJSON_TEMPLATE.replace("__TAG__", tag).replace("__COLOR__", color)
}

fn fill_style(source_type: &str, extra_source_fields: &str) -> String {
    format!(
        r##"{{
  "version": 8,
  "center": [0, 0],
  "zoom": 0,
  "sources": {{
    "dyn-src": {{
      "type": "{source_type}"{extra_source_fields}
    }}
  }},
  "layers": [
    {{
      "id": "bg",
      "type": "background",
      "paint": {{ "background-color": "#404040" }}
    }},
    {{
      "id": "dyn-fill",
      "type": "fill",
      "source": "dyn-src",
      "paint": {{
        "fill-color": ["get", "color"],
        "fill-opacity": 1.0
      }}
    }}
  ]
}}"##
    )
}

/// Signals its receiver when the plugin that owns it drops. The library
/// releases a plugin once its last owner lets go, on whichever thread that
/// is, so the release can land after the host's own release calls return: a
/// test waits on the receiver rather than reading a flag.
struct DropSignal(Sender<()>);

impl Drop for DropSignal {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

fn watch_drop() -> (DropSignal, Receiver<()>) {
    let (sender, receiver) = mpsc::channel();
    (DropSignal(sender), receiver)
}

// ---------------------------------------------------------------------------
// 1. Direct synchronous GeoJSON delivery + feature query + release_user_data
// ---------------------------------------------------------------------------

struct DirectGeoJsonSource {
    fetches: Arc<AtomicUsize>,
    saw_custom_option: Arc<AtomicBool>,
    _drop_signal: DropSignal,
}

impl SourcePlugin for DirectGeoJsonSource {
    fn options(&self) -> SourceTypeOptions<'_> {
        SourceTypeOptions::geometry("org.maplibre.test-direct-geojson")
            .min_zoom(0.0)
            .max_zoom(4.0)
            .tile_size(512)
            .attribution("Test Direct Source")
    }

    fn fetch_tile(&self, info: TileFetchInfo<'_>, request: TileRequest) {
        self.fetches.fetch_add(1, Ordering::AcqRel);
        if info.source_id == "dyn-src" && info.options_json.contains("\"customMarker\":\"hello\"") {
            self.saw_custom_option.store(true, Ordering::Release);
        }
        let json = full_tile_geojson("direct-v1", "#00ff00");
        let times = TileTimes { modified_unix_ms: Some(1_700_000_000_000), expires_unix_ms: None };
        request.deliver(TileResponse::GeoJson { json: &json, times }).expect("deliver geojson");
    }
}

#[test]
fn direct_geojson_source_renders_queries_and_drops_cleanly() {
    let fetches = Arc::new(AtomicUsize::new(0));
    let saw_custom_option = Arc::new(AtomicBool::new(false));
    let (drop_signal, dropped) = watch_drop();

    let mut builder = RegistryBuilder::new().expect("RegistryBuilder::new");
    builder.register_builtins().expect("register_builtins");
    builder
        .register_source(DirectGeoJsonSource {
            fetches: Arc::clone(&fetches),
            saw_custom_option: Arc::clone(&saw_custom_option),
            _drop_signal: drop_signal,
        })
        .expect("register_source");

    // Duplicate registration must fail with AlreadyExists and drop the rejected plugin immediately.
    let (dup_drop_signal, dup_dropped) = watch_drop();
    let dup_err = builder
        .register_source(DirectGeoJsonSource {
            fetches: Arc::new(AtomicUsize::new(0)),
            saw_custom_option: Arc::new(AtomicBool::new(false)),
            _drop_signal: dup_drop_signal,
        })
        .expect_err("duplicate registration should fail");
    assert_eq!(dup_err.status, Status::AlreadyExists);
    assert_eq!(dup_dropped.try_recv(), Ok(()), "rejected plugin must be dropped immediately");

    let registry = builder.build().expect("build registry");
    let host = CMapHost::new(&registry, 128, 128);
    host.set_style_json(&fill_style("org.maplibre.test-direct-geojson", r#", "customMarker": "hello""#));
    host.render_still();

    assert!(fetches.load(Ordering::Acquire) >= 1, "source must have served at least one tile");
    assert!(saw_custom_option.load(Ordering::Acquire), "options_json must preserve custom members");

    let img = host.read_image();
    let [r, g, b, a] = img.pixel(64, 64);
    assert!(g > 200 && r < 40 && b < 40 && a > 200, "expected green center pixel, got [{r}, {g}, {b}, {a}]");

    let hits = host.query_point(64.0, 64.0, None);
    assert!(
        hits.iter().any(|h| h.layer_id == "dyn-fill" && h.feature_json.contains("direct-v1")),
        "expected dyn-fill feature with tag 'direct-v1', got {hits:?}"
    );

    assert_eq!(dropped.try_recv(), Err(TryRecvError::Empty), "plugin must stay alive while registry and host exist");
    drop(host);
    drop(registry);
    dropped.recv().expect("release_user_data must drop plugin once all owners release");
}

// ---------------------------------------------------------------------------
// 2. Async worker-thread delivery + tile/region/clear invalidation
// ---------------------------------------------------------------------------

struct AsyncVersionedSource {
    version: Arc<AtomicUsize>,
    fetches: Arc<AtomicUsize>,
    _drop_signal: DropSignal,
}

impl SourcePlugin for AsyncVersionedSource {
    fn options(&self) -> SourceTypeOptions<'_> {
        SourceTypeOptions::geometry("org.maplibre.test-async-versioned").min_zoom(0.0).max_zoom(2.0).tile_size(512)
    }

    fn fetch_tile(&self, _info: TileFetchInfo<'_>, request: TileRequest) {
        self.fetches.fetch_add(1, Ordering::AcqRel);
        let version = self.version.load(Ordering::Acquire);
        thread::spawn(move || match version {
            1 => {
                let json = full_tile_geojson("ver-1", "#00ff00");
                request.deliver(TileResponse::geojson(&json)).expect("deliver v1");
            }
            2 => {
                let json = full_tile_geojson("ver-2", "#0000ff");
                request.deliver(TileResponse::geojson(&json)).expect("deliver v2");
            }
            3 => {
                let json = full_tile_geojson("ver-3", "#ff0000");
                request.deliver(TileResponse::geojson(&json)).expect("deliver v3");
            }
            _ => {
                request.deliver(TileResponse::empty()).expect("deliver empty");
            }
        });
    }
}

#[test]
fn async_worker_thread_source_delivers_and_invalidates() {
    let version = Arc::new(AtomicUsize::new(1));
    let fetches = Arc::new(AtomicUsize::new(0));
    let (drop_signal, dropped) = watch_drop();

    let mut builder = RegistryBuilder::new().expect("RegistryBuilder::new");
    builder.register_builtins().expect("register_builtins");
    builder
        .register_source(AsyncVersionedSource {
            version: Arc::clone(&version),
            fetches: Arc::clone(&fetches),
            _drop_signal: drop_signal,
        })
        .expect("register_source");
    let registry = builder.build().expect("build registry");

    let host = CMapHost::new(&registry, 128, 128);
    host.set_style_json(&fill_style("org.maplibre.test-async-versioned", ""));

    // Version 1: green fill delivered asynchronously on a worker thread.
    host.render_still();
    let [r, g, b, _] = host.read_image().pixel(64, 64);
    assert!(g > 200 && r < 40 && b < 40, "v1 expected green, got [{r}, {g}, {b}]");

    // Invalidate tile 0/0/0 -> version 2: blue fill.
    let fetches_before_tile = fetches.load(Ordering::Acquire);
    version.store(2, Ordering::Release);
    host.invalidate_source_tile("dyn-src", CanonicalTileId::new(0, 0, 0));
    host.render_still();
    assert!(fetches.load(Ordering::Acquire) > fetches_before_tile, "invalidate_source_tile must trigger refetch");
    let [r, g, b, _] = host.read_image().pixel(64, 64);
    assert!(b > 200 && r < 40 && g < 40, "v2 expected blue, got [{r}, {g}, {b}]");

    // Invalidate region -> version 3: red fill.
    let fetches_before_region = fetches.load(Ordering::Acquire);
    version.store(3, Ordering::Release);
    host.invalidate_source_region(
        "dyn-src",
        LatLngBounds { southwest: LatLng::new(-20.0, -20.0), northeast: LatLng::new(20.0, 20.0) },
    );
    host.render_still();
    assert!(fetches.load(Ordering::Acquire) > fetches_before_region, "invalidate_source_region must trigger refetch");
    let [r, g, b, _] = host.read_image().pixel(64, 64);
    assert!(r > 200 && g < 40 && b < 40, "v3 expected red, got [{r}, {g}, {b}]");

    // Clear all tiles -> version 4: empty tile reveals background gray (#404040).
    let fetches_before_clear = fetches.load(Ordering::Acquire);
    version.store(4, Ordering::Release);
    host.clear_source_tiles("dyn-src");
    host.render_still();
    assert!(fetches.load(Ordering::Acquire) > fetches_before_clear, "clear_source_tiles must trigger refetch");
    let [r, g, b, _] = host.read_image().pixel(64, 64);
    assert!(
        (40..=90).contains(&r) && (40..=90).contains(&g) && (40..=90).contains(&b),
        "v4 expected gray background after empty tile, got [{r}, {g}, {b}]"
    );

    // A delivering worker thread can still hold the source when the render
    // that its answer finished returns, and then drops the plugin last.
    drop(host);
    drop(registry);
    dropped.recv().expect("async plugin must drop cleanly once owners release");
}

// ---------------------------------------------------------------------------
// 3. Delivery queue integration (fetch_tile + release_user_data on caller thread)
// ---------------------------------------------------------------------------

struct QueuedSource {
    expected_thread: ThreadId,
    fetches_on_queue_thread: Arc<AtomicUsize>,
    cancels: Arc<AtomicUsize>,
    dropped_on_queue_thread: Arc<AtomicBool>,
    dropped: Arc<AtomicBool>,
}

impl Drop for QueuedSource {
    fn drop(&mut self) {
        if thread::current().id() == self.expected_thread {
            self.dropped_on_queue_thread.store(true, Ordering::Release);
        }
        self.dropped.store(true, Ordering::Release);
    }
}

impl SourcePlugin for QueuedSource {
    fn options(&self) -> SourceTypeOptions<'_> {
        SourceTypeOptions::geometry("org.maplibre.test-queued-source").min_zoom(0.0).max_zoom(2.0).tile_size(512)
    }

    fn fetch_tile(&self, _info: TileFetchInfo<'_>, request: TileRequest) {
        if thread::current().id() == self.expected_thread {
            self.fetches_on_queue_thread.fetch_add(1, Ordering::AcqRel);
        }
        let json = full_tile_geojson("queued-v1", "#00ff00");
        request.deliver(TileResponse::geojson(&json)).expect("queued deliver geojson");
    }

    fn cancel_tile(&self, _info: TileCancelInfo<'_>) {
        self.cancels.fetch_add(1, Ordering::AcqRel);
    }
}

#[test]
fn delivery_queue_source_runs_callbacks_and_release_on_queue_thread() {
    let queue = CDeliveryQueue::new();
    let expected_thread = thread::current().id();
    let fetches_on_queue_thread = Arc::new(AtomicUsize::new(0));
    let cancels = Arc::new(AtomicUsize::new(0));
    let dropped_on_queue_thread = Arc::new(AtomicBool::new(false));
    let dropped = Arc::new(AtomicBool::new(false));

    let mut builder = RegistryBuilder::new().expect("RegistryBuilder::new");
    builder.register_builtins().expect("register_builtins");
    builder
        .register_source_with_queue(
            QueuedSource {
                expected_thread,
                fetches_on_queue_thread: Arc::clone(&fetches_on_queue_thread),
                cancels: Arc::clone(&cancels),
                dropped_on_queue_thread: Arc::clone(&dropped_on_queue_thread),
                dropped: Arc::clone(&dropped),
            },
            queue.raw(),
        )
        .expect("register_source_with_queue");
    let registry = builder.build().expect("build registry");

    let host = CMapHost::new(&registry, 128, 128);
    host.set_style_json(&fill_style("org.maplibre.test-queued-source", ""));
    host.render_still_pumping(&queue);

    assert!(fetches_on_queue_thread.load(Ordering::Acquire) >= 1, "fetch_tile must run on the delivery queue thread");
    let [r, g, b, _] = host.read_image().pixel(64, 64);
    assert!(g > 200 && r < 40 && b < 40, "expected green center pixel, got [{r}, {g}, {b}]");

    drop(host);
    drop(registry);

    queue.wait_and_dispatch_until(|| dropped.load(Ordering::Acquire));
    assert!(
        dropped_on_queue_thread.load(Ordering::Acquire),
        "release_user_data must drop SourcePlugin on the delivery queue thread"
    );
}

// ---------------------------------------------------------------------------
// 4. Malformed style-JSON standard override is rejected cleanly
// ---------------------------------------------------------------------------

#[test]
fn invalid_style_option_override_rejects_source() {
    let fetches = Arc::new(AtomicUsize::new(0));
    let (drop_signal, dropped) = watch_drop();

    let mut builder = RegistryBuilder::new().expect("RegistryBuilder::new");
    builder.register_builtins().expect("register_builtins");
    builder
        .register_source(DirectGeoJsonSource {
            fetches: Arc::clone(&fetches),
            saw_custom_option: Arc::new(AtomicBool::new(false)),
            _drop_signal: drop_signal,
        })
        .expect("register_source");
    let registry = builder.build().expect("build registry");

    let host = CMapHost::new(&registry, 64, 64);
    // Negative `minzoom` violates style validation; source should be omitted without crashing.
    host.set_style_json(&fill_style("org.maplibre.test-direct-geojson", r#", "minzoom": -1"#));
    host.render_still();

    assert_eq!(fetches.load(Ordering::Acquire), 0, "rejected source must not fetch tiles");
    let [r, g, b, _] = host.read_image().pixel(32, 32);
    assert!(
        (40..=90).contains(&r) && (40..=90).contains(&g) && (40..=90).contains(&b),
        "expected background gray pixel when source is rejected, got [{r}, {g}, {b}]"
    );

    drop(host);
    drop(registry);
    dropped.recv().expect("rejected source's plugin must drop once owners release");
}

// ---------------------------------------------------------------------------
// 5. Missing, failed, and dropped-unanswered TileRequest handling
// ---------------------------------------------------------------------------

struct OutcomeSource {
    mode: Arc<AtomicUsize>,
    fetches: Arc<AtomicUsize>,
}

impl SourcePlugin for OutcomeSource {
    fn options(&self) -> SourceTypeOptions<'_> {
        SourceTypeOptions::geometry("org.maplibre.test-outcome-source").min_zoom(0.0).max_zoom(2.0).tile_size(512)
    }

    fn fetch_tile(&self, _info: TileFetchInfo<'_>, request: TileRequest) {
        self.fetches.fetch_add(1, Ordering::AcqRel);
        match self.mode.load(Ordering::Acquire) {
            0 => request.deliver(TileResponse::Missing).expect("deliver missing"),
            1 => request.deliver(TileResponse::error("synthetic failure", false)).expect("deliver error"),
            _ => drop(request),
        }
    }
}

#[test]
fn missing_failed_and_unanswered_tile_requests_complete_cleanly() {
    let mode = Arc::new(AtomicUsize::new(0));
    let fetches = Arc::new(AtomicUsize::new(0));

    let mut builder = RegistryBuilder::new().expect("RegistryBuilder::new");
    builder.register_builtins().expect("register_builtins");
    builder
        .register_source(OutcomeSource { mode: Arc::clone(&mode), fetches: Arc::clone(&fetches) })
        .expect("register_source");
    let registry = builder.build().expect("build registry");

    let host = CMapHost::new(&registry, 64, 64);
    host.set_style_json(&fill_style("org.maplibre.test-outcome-source", ""));

    // Mode 0: deliver_missing completes the still render with the background layer.
    host.render_still();
    let count_0 = fetches.load(Ordering::Acquire);
    assert!(count_0 >= 1);
    let [r, g, b, _] = host.read_image().pixel(32, 32);
    assert!(
        (40..=90).contains(&r) && (40..=90).contains(&g) && (40..=90).contains(&b),
        "expected background gray pixel after missing tile, got [{r}, {g}, {b}]"
    );

    // Mode 1: fail(retrying = false) propagates the failure message to still render.
    mode.store(1, Ordering::Release);
    host.clear_source_tiles("dyn-src");
    let (status_1, msg_1) = host.try_render_still();
    assert_eq!(status_1, MLN_STATUS_NATIVE_ERROR);
    assert!(msg_1.contains("synthetic failure"), "expected failure message, got {msg_1:?}");
    let count_1 = fetches.load(Ordering::Acquire);
    assert!(count_1 > count_0);

    // Mode 2: drop TileRequest unanswered (mln_tile_request_release) fails the tile load cleanly.
    mode.store(2, Ordering::Release);
    host.clear_source_tiles("dyn-src");
    let (status_2, _msg_2) = host.try_render_still();
    assert_eq!(status_2, MLN_STATUS_NATIVE_ERROR);
    assert!(fetches.load(Ordering::Acquire) > count_1);
}
