// The fixture drives a store as the tile store does: tiles hold resources,
// the inbox brings the stub file source's answers and `Job::Resource` replies
// from `Jobs`, and the store takes them in.

use std::sync::Arc;

use mln_style::error::Error;
use mln_style::layer::dynamic::{
    DynamicDefault, DynamicLayerDesc, DynamicPropertyDesc, DynamicStyleLayerType, ResourceSpec, ResourceUse,
};
use mln_style::layer::{LayerTypeInfo, PropertyScope, SourceKind};
use parking_lot::Mutex;

use super::{LayerResourceStore, LoadCx};
use crate::exec::pool::Pool;
use crate::layer::dynamic::{
    DynamicLayerConfig, DynamicLayerHandler, DynamicLayerInstance, DynamicLayerType, DynamicLayerValues,
};
use crate::layer::layer_resource::{
    DecodedResource, DrawResourceRef, HeldResources, ResourceDecodeBuilder, ResourceState,
};
use crate::storage::response::{Reason, ResourceError};
use crate::storage::stub_file_source::{ResponseType, StubFileSource};
use crate::storage::{FileSource, Kind, Resource, Response};
use crate::tile_store::inbox::{Inbox, InboxSender, TileEvent};
use crate::worker::job::JobId;
use crate::worker::tile_workers::{InlineWorkers, Jobs, Lane};

/// A layer type that decodes a UTF-8 file into layout + draw buffers,
/// supporting `kind` recorded alongside `url` and `img:<premul|straight>` to
/// queue an embedded PNG for host decoding.
struct TextLayer {
    decoded: Mutex<Vec<(u32, String)>>,
    png_bytes: Vec<u8>,
}

struct NoInstance;

impl DynamicLayerInstance for NoInstance {}

impl DynamicLayerHandler for TextLayer {
    fn create_instance(&self, _values: &DynamicLayerValues) -> Box<dyn DynamicLayerInstance> {
        Box::new(NoInstance)
    }

    fn decode_resource(
        &self,
        kind: u32,
        url: &str,
        bytes: &[u8],
        out: &mut ResourceDecodeBuilder,
    ) -> Result<(), Error> {
        self.decoded.lock().push((kind, url.to_owned()));
        let text = std::str::from_utf8(bytes).map_err(|_| Error::failed("not UTF-8"))?;
        if let Some(alpha) = text.strip_prefix("img:") {
            out.add_buffer(alpha.as_bytes());
            out.add_encoded_image(&self.png_bytes, alpha == "premul");
            return Ok(());
        }
        out.set_layout(format!("layout:{kind}:{text}").as_bytes());
        out.add_buffer(format!("{kind}:{text}").as_bytes());
        out.add_buffer(bytes);
        Ok(())
    }
}

/// Encodes a 1x1 RGBA8 PNG with pixel `(200, 100, 50, 128)` so premultiplied vs
/// straight alpha decoding is visibly distinguishable.
fn sample_png() -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, 1, 1);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&[200, 100, 50, 128]).unwrap();
    drop(writer);
    out
}

fn layer_type(name: &'static str) -> (&'static DynamicLayerType, Arc<TextLayer>) {
    let style = DynamicStyleLayerType::leak(DynamicLayerDesc {
        info: LayerTypeInfo { name, source: SourceKind::Geometry, from_json: true },
        properties: vec![DynamicPropertyDesc {
            name: "model",
            scope: PropertyScope::Layout,
            data_driven: true,
            default: DynamicDefault::String(""),
            attribute: None,
            paint_lays_out: false,
            resource: Some(ResourceSpec { usage: ResourceUse::DRAW, kind: 0 }),
            transitions: false,
        }],
        reports_content_elevation: false,
    })
    .unwrap();
    let handler = Arc::new(TextLayer { decoded: Mutex::default(), png_bytes: sample_png() });
    let shared: Arc<dyn DynamicLayerHandler> = Arc::<TextLayer>::clone(&handler);
    (DynamicLayerType::leak(DynamicLayerConfig::new(style), shared), handler)
}

fn data(bytes: &[u8]) -> Response {
    let mut response = Response::new();
    response.data = Some(Arc::new(bytes.to_vec()));
    response
}

fn failure(reason: Reason) -> Response {
    let mut response = Response::new();
    response.error = Some(Box::new(ResourceError::new(reason, "failed")));
    response
}

fn resource_ref(kind: u32, url: &str, from_tile_data: bool) -> DrawResourceRef {
    DrawResourceRef { kind, url: url.to_owned(), from_tile_data }
}

fn url(url: &str, from_tile_data: bool) -> DrawResourceRef {
    resource_ref(0, url, from_tile_data)
}

fn decoded(resources: &HeldResources, index: usize) -> Option<Arc<DecodedResource>> {
    resources.get(index)?.loaded().map(|(_, value)| value)
}

fn metadata_text(resources: &HeldResources, index: usize) -> Option<String> {
    let value = decoded(resources, index)?;
    String::from_utf8(value.buffers.first()?.bytes.clone()).ok()
}

struct Fixture {
    store: LayerResourceStore,
    inbox: Inbox,
    file_source: Arc<StubFileSource>,
    pool: Pool,
    jobs: Jobs,
    /// The URLs the file source was asked for, in order.
    requests: Arc<Mutex<Vec<String>>>,
}

impl Fixture {
    /// A store whose file source answers each URL with its body, or with
    /// the error `reason` for one whose body is `None`, once the test asks.
    fn new(answer: impl Fn(&str) -> Result<&'static str, Reason> + Send + Sync + 'static) -> Self {
        let file_source = Arc::new(StubFileSource::new(ResponseType::Manual));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        file_source.set_response(Kind::Plugin, move |resource: &Resource| {
            recorded.lock().push(resource.url.clone());
            Some(match answer(&resource.url) {
                Ok(body) => data(body.as_bytes()),
                Err(reason) => failure(reason),
            })
        });
        let pool = Pool::local();
        let inbox = Inbox::new(Arc::new(|| {}));
        let jobs = Jobs::new(Box::new(InlineWorkers), inbox.sender());
        Fixture { store: LayerResourceStore::default(), inbox, file_source, pool, jobs, requests }
    }

    fn hold(&mut self, layer_type: &'static DynamicLayerType, refs: &[DrawResourceRef]) -> HeldResources {
        let file_source: Arc<dyn FileSource> = Arc::<StubFileSource>::clone(&self.file_source);
        let inbox: InboxSender = self.inbox.sender().clone();
        self.store.hold(layer_type, refs, &LoadCx { file_source: Some(&file_source), inbox: &inbox })
    }

    /// Answers waiting loads, drives `Job::Resource` workers, and takes in replies
    /// until no more work is pending.
    fn settle(&mut self) {
        for _ in 0..16 {
            self.file_source.respond_to_all();
            self.pool.run_all();
            let mut progressed = false;
            while let Some(event) = self.inbox.next() {
                progressed = true;
                match event {
                    TileEvent::LayerResource { url, id, result } => {
                        self.store.take_response(&url, id, result);
                    }
                    TileEvent::Reply { lane, id: JobId::Resource(job_id), body, .. } => {
                        if let Some(result) = self.jobs.decode(lane, body) {
                            self.store.take_decoded(job_id, result);
                        }
                    }
                    TileEvent::LaneLost(lane) => {
                        self.store.lane_lost(lane);
                    }
                    _ => {}
                }
            }
            let sender = self.inbox.sender().clone();
            self.store.drive(&mut self.jobs, &sender);
            self.pool.run_all();
            if !progressed && self.store.queued_decodes.is_empty() && self.store.in_flight_jobs.is_empty() {
                break;
            }
        }
        self.store.sweep();
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().clone()
    }
}

#[test]
fn tiles_share_one_load_and_one_decode_per_layer_type_and_kind() {
    let (models, models_handler) = layer_type("test:share-models");
    let (labels, labels_handler) = layer_type("test:share-labels");
    let mut fixture = Fixture::new(|_| Ok("car"));
    let car_0 = resource_ref(0, "https://example.com/car.glb", false);
    let car_1 = resource_ref(1, "https://example.com/car.glb", false);

    let tile_a = fixture.hold(models, std::slice::from_ref(&car_0));
    let tile_b = fixture.hold(models, std::slice::from_ref(&car_0));
    let tile_kind_1 = fixture.hold(models, std::slice::from_ref(&car_1));
    let tile_c = fixture.hold(labels, std::slice::from_ref(&car_0));
    assert!(Arc::ptr_eq(tile_a.get(0).unwrap(), tile_b.get(0).unwrap()), "one resource per layer type, kind, and URL");
    assert!(!Arc::ptr_eq(tile_a.get(0).unwrap(), tile_kind_1.get(0).unwrap()), "distinct kinds decode separately");
    assert!(!tile_a.are_settled());
    fixture.settle();

    assert_eq!(fixture.requests(), ["https://example.com/car.glb"], "one network load per URL");
    assert_eq!(
        *models_handler.decoded.lock(),
        [(0, "https://example.com/car.glb".to_owned()), (1, "https://example.com/car.glb".to_owned())]
    );
    assert_eq!(*labels_handler.decoded.lock(), [(0, "https://example.com/car.glb".to_owned())]);
    assert_eq!(metadata_text(&tile_a, 0).as_deref(), Some("0:car"));
    assert_eq!(metadata_text(&tile_b, 0).as_deref(), Some("0:car"));
    assert_eq!(metadata_text(&tile_kind_1, 0).as_deref(), Some("1:car"));
    assert_eq!(metadata_text(&tile_c, 0).as_deref(), Some("0:car"));
}

#[test]
fn a_failed_file_settles_and_loads_again_only_when_a_retry_may_work() {
    let (layer_type, handler) = layer_type("test:failures");
    let mut fixture = Fixture::new(|url| match url {
        "https://example.com/down.glb" => Err(Reason::Connection),
        "https://example.com/missing.glb" => Err(Reason::NotFound),
        _ => Ok("model"),
    });
    let cases = [("https://example.com/down.glb", true), ("https://example.com/missing.glb", false)];
    let urls: Vec<_> = cases.iter().map(|(url_, _)| url(url_, false)).collect();
    let held = fixture.hold(layer_type, &urls);
    fixture.settle();
    assert!(held.are_settled(), "a failure settles the tile");
    for (index, (url, retry)) in cases.iter().enumerate() {
        assert!(
            matches!(held.get(index).unwrap().state(), ResourceState::Failed { retry: r, .. } if r == *retry),
            "{url}"
        );
    }
    assert!(handler.decoded.lock().is_empty(), "nothing to decode");

    // A tile that asks for the files later loads only the one a retry may fix.
    let _later = fixture.hold(layer_type, &urls);
    fixture.settle();
    assert_eq!(
        fixture.requests(),
        ["https://example.com/down.glb", "https://example.com/missing.glb", "https://example.com/down.glb"]
    );
    drop(held);
}

#[test]
fn a_file_that_fails_to_decode_settles_without_a_value() {
    let (layer_type, handler) = layer_type("test:decode-failure");
    let mut fixture = Fixture::new(|_| Ok("model"));
    // Not UTF-8, which the layer type fails to decode.
    fixture.file_source.set_response(Kind::Plugin, |_| Some(data(&[0xff, 0xfe])));
    let held = fixture.hold(layer_type, &[url("https://example.com/bad.glb", false)]);
    fixture.settle();
    assert_eq!(*handler.decoded.lock(), [(0, "https://example.com/bad.glb".to_owned())]);
    assert!(matches!(held.get(0).unwrap().state(), ResourceState::Failed { retry: false, .. }));
    assert_eq!(metadata_text(&held, 0), None);
}

#[test]
fn a_url_from_tile_data_cant_name_a_local_file() {
    let (layer_type, _) = layer_type("test:local-files");
    let mut fixture = Fixture::new(|_| Ok("model"));
    let cases = [
        (url("file:///etc/passwd", true), false),
        (url("MBTILES:///data/tiles.mbtiles", true), false),
        (url("pmtiles:///data/tiles.pmtiles", true), false),
        (url("asset://car.glb", true), false),
        (url("asset://car.glb", false), true),
        // The style may name a local file, even one that tile data names too.
        (url("file:///style/car.glb", true), false),
        (url("file:///style/car.glb", false), true),
    ];
    let urls: Vec<_> = cases.iter().map(|(url, _)| url.clone()).collect();
    let held = fixture.hold(layer_type, &urls);
    fixture.settle();
    let requested = fixture.requests();
    for (index, (url, loads)) in cases.iter().enumerate() {
        assert_eq!(metadata_text(&held, index).is_some(), *loads, "{url:?}");
    }
    assert_eq!(requested, ["asset://car.glb", "file:///style/car.glb"]);
}

#[test]
fn a_load_that_no_tile_waits_for_anymore_is_cancelled() {
    let (layer_type, handler) = layer_type("test:cancel");
    let mut fixture = Fixture::new(|_| Ok("model"));
    let held = fixture.hold(layer_type, &[url("https://example.com/car.glb", false)]);
    drop(held);
    fixture.store.sweep();
    fixture.settle();
    assert!(fixture.requests().is_empty(), "the file source answers no cancelled request");
    assert!(handler.decoded.lock().is_empty());
}

#[test]
fn host_image_decoding_supports_premultiplied_and_straight_alpha() {
    let (layer_type, _) = layer_type("test:images");
    let mut fixture = Fixture::new(|url| match url {
        "https://example.com/color" => Ok("img:premul"),
        "https://example.com/normal" => Ok("img:straight"),
        _ => Err(Reason::NotFound),
    });

    let held =
        fixture.hold(layer_type, &[url("https://example.com/color", false), url("https://example.com/normal", false)]);
    fixture.settle();

    let premul = decoded(&held, 0).unwrap();
    assert_eq!(premul.images.len(), 1);
    assert_eq!((premul.images[0].width, premul.images[0].height, premul.images[0].premultiplied), (1, 1, true));
    // Alpha 128/255 roughly halves (200, 100, 50) -> (100, 50, 25).
    assert_eq!(premul.images[0].pixels, vec![100, 50, 25, 128]);

    let straight = decoded(&held, 1).unwrap();
    assert_eq!(straight.images.len(), 1);
    assert_eq!((straight.images[0].width, straight.images[0].height, straight.images[0].premultiplied), (1, 1, false));
    assert_eq!(straight.images[0].pixels, vec![200, 100, 50, 128]);
}

#[test]
fn lane_lost_requeues_in_flight_resource_decode() {
    let (layer_type, handler) = layer_type("test:lane-lost");
    let mut fixture = Fixture::new(|_| Ok("mesh"));
    let held = fixture.hold(layer_type, &[url("https://example.com/car.glb", false)]);
    // Deliver network response and submit job without running the pool yet.
    fixture.file_source.respond_to_all();
    let sender = fixture.inbox.sender().clone();
    while let Some(event) = fixture.inbox.next() {
        if let TileEvent::LayerResource { url, id, result } = event {
            fixture.store.take_response(&url, id, result);
        }
    }
    fixture.store.drive(&mut fixture.jobs, &sender);
    // Simulate the worker lane dying before answering.
    fixture.store.lane_lost(Lane(0));
    fixture.settle();
    assert_eq!(metadata_text(&held, 0).as_deref(), Some("0:mesh"));
    assert!(!handler.decoded.lock().is_empty());
}

#[test]
fn style_authored_and_tile_derived_remote_resources_share_one_decode() {
    let (layer_type, handler) = layer_type("test:shared-remote");
    let mut fixture = Fixture::new(|url| match url {
        "https://example.com/models/shared.glb" => Ok("verts"),
        _ => Err(Reason::NotFound),
    });

    let style_ok = fixture.hold(layer_type, &[url("https://example.com/models/shared.glb", false)]);
    let tile_ok = fixture.hold(layer_type, &[url("https://example.com/models/shared.glb", true)]);
    fixture.settle();

    assert!(Arc::ptr_eq(style_ok.get(0).unwrap(), tile_ok.get(0).unwrap()));
    assert_eq!(metadata_text(&style_ok, 0).as_deref(), Some("0:verts"));
    assert_eq!(metadata_text(&tile_ok, 0).as_deref(), Some("0:verts"));
    assert_eq!(fixture.requests().len(), 1);
    assert_eq!(handler.decoded.lock().len(), 1);
}

#[test]
fn retry_held_restarts_live_transient_failures() {
    let (layer_type, _) = layer_type("test:retry-held");
    let fail_transient = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let flag = Arc::clone(&fail_transient);
    let mut fixture = Fixture::new(move |url| match url {
        "https://example.com/down.glb" if flag.load(std::sync::atomic::Ordering::SeqCst) => Err(Reason::Connection),
        "https://example.com/down.glb" => Ok("recovered"),
        _ => Err(Reason::NotFound),
    });

    let held = fixture.hold(layer_type, &[url("https://example.com/down.glb", false)]);
    fixture.settle();
    assert!(held.are_settled());
    assert!(matches!(held.get(0).unwrap().state(), ResourceState::Failed { retry: true, .. }));

    // Transient failure clears; retry_held restarts the held resource in place.
    fail_transient.store(false, std::sync::atomic::Ordering::SeqCst);
    let file_source: Arc<dyn FileSource> = Arc::<StubFileSource>::clone(&fixture.file_source);
    let inbox = fixture.inbox.sender().clone();
    fixture.store.retry_held(&held, &LoadCx { file_source: Some(&file_source), inbox: &inbox });
    assert!(!held.are_settled());
    fixture.settle();
    assert_eq!(metadata_text(&held, 0).as_deref(), Some("0:recovered"));
}

#[test]
fn resolve_delivers_layout_bytes_and_reports_recovery_after_failure() {
    use std::sync::atomic::{AtomicBool, Ordering};

    use mln_style::collections::VecSet;

    use super::LayerResourceWait;
    use crate::RegistryBuilder;
    use crate::layer::layer_resource::LayoutResourceKey;

    let (layer_type, _) = layer_type("test:layout-resolve");
    let mut builder = RegistryBuilder::new();
    builder.add_dynamic_layer_type(layer_type).unwrap();
    let registry = builder.build();

    let fail_first = Arc::new(AtomicBool::new(true));
    let fail_flag = Arc::clone(&fail_first);
    let mut fixture =
        Fixture::new(move |_| if fail_flag.load(Ordering::Relaxed) { Err(Reason::Connection) } else { Ok("bbox") });

    let key = LayoutResourceKey::new("test:layout-resolve", 0, "https://example.com/a.glb", false);
    let wants = VecSet::from([key.clone()]);
    let file_source: Arc<dyn FileSource> = Arc::<StubFileSource>::clone(&fixture.file_source);
    let inbox = fixture.inbox.sender().clone();

    // First wait fails with a retryable Connection error.
    let mut wait = LayerResourceWait::default();
    assert!(
        fixture
            .store
            .resolve(&wants, &mut wait, &registry, &LoadCx { file_source: Some(&file_source), inbox: &inbox })
            .is_none()
    );
    fixture.settle();
    let failed = fixture
        .store
        .resolve(&wants, &mut wait, &registry, &LoadCx { file_source: Some(&file_source), inbox: &inbox })
        .expect("settled after failure");
    assert!(failed.failed.contains(&key));
    assert!(failed.resources.get(&key).unwrap().is_none());

    // Now the server recovers; a new wait retries and marks `key` recovered.
    fail_first.store(false, Ordering::Relaxed);
    let mut wait2 = LayerResourceWait::default();
    assert!(
        fixture
            .store
            .resolve(&wants, &mut wait2, &registry, &LoadCx { file_source: Some(&file_source), inbox: &inbox })
            .is_none()
    );
    fixture.settle();
    let recovered = fixture.store.take_recovered();
    assert!(
        recovered.contains(&(key.layer_type.clone(), key.kind, key.url.clone())),
        "previously failed layout resource reported as recovered"
    );
    let ok = fixture
        .store
        .resolve(&wants, &mut wait2, &registry, &LoadCx { file_source: Some(&file_source), inbox: &inbox })
        .expect("resolved after recovery");
    assert!(ok.failed.is_empty());
    let layout = ok.resources.get(&key).unwrap().as_ref().expect("layout resource");
    assert_eq!(layout.bytes, b"layout:0:bbox");
    // `wait2` still holds the resource alive if sibling deps (glyphs/images) aren't ready yet.
    assert!(wait2.held.contains_key(&key), "wait retains strong ref until StoreContext takes it");
    fixture.store.sweep();
    let req_count = fixture.requests().len();
    let ok_again = fixture
        .store
        .resolve(&wants, &mut wait2, &registry, &LoadCx { file_source: Some(&file_source), inbox: &inbox })
        .expect("stays resolved across sibling waits");
    assert!(ok_again.resources.get(&key).unwrap().is_some());
    assert_eq!(fixture.requests().len(), req_count, "no re-fetch while wait holds the resource");

    // In-place wait retry: when a wait holds a transiently failed resource
    // alongside a settled sibling (e.g. while waiting on glyphs/images),
    // `wait.retry()` restarts only the failed resource on the next `resolve()`.
    let fail_once = Arc::new(AtomicBool::new(true));
    let fail_once_flag = Arc::clone(&fail_once);
    let mut fixture2 = Fixture::new(move |url| match url {
        "https://example.com/flaky.glb" if fail_once_flag.load(Ordering::Relaxed) => Err(Reason::Connection),
        "https://example.com/flaky.glb" => Ok("fixed"),
        "https://example.com/slow.glb" => Ok("slow"),
        _ => Err(Reason::NotFound),
    });
    let flaky = LayoutResourceKey::new("test:layout-resolve", 0, "https://example.com/flaky.glb", false);
    let slow = LayoutResourceKey::new("test:layout-resolve", 0, "https://example.com/slow.glb", false);
    let both = VecSet::from([flaky.clone(), slow.clone()]);
    let file_source2: Arc<dyn FileSource> = Arc::<StubFileSource>::clone(&fixture2.file_source);
    let inbox2 = fixture2.inbox.sender().clone();
    let cx2 = LoadCx { file_source: Some(&file_source2), inbox: &inbox2 };
    let mut wait3 = LayerResourceWait::default();
    assert!(fixture2.store.resolve(&both, &mut wait3, &registry, &cx2).is_none());
    fixture2.settle();
    let failed_both = fixture2.store.resolve(&both, &mut wait3, &registry, &cx2).expect("settled");
    assert!(failed_both.failed.contains(&flaky));
    assert!(failed_both.resources.get(&slow).unwrap().is_some());
    fail_once.store(false, Ordering::Relaxed);
    wait3.retry();
    assert!(
        fixture2.store.resolve(&both, &mut wait3, &registry, &cx2).is_none(),
        "wait.retry() restarts the transiently failed resource in place"
    );
    fixture2.settle();
    let recovered_both = fixture2.store.resolve(&both, &mut wait3, &registry, &cx2).expect("recovered");
    assert!(recovered_both.failed.is_empty());
    assert_eq!(recovered_both.resources.get(&flaky).unwrap().as_ref().unwrap().bytes, b"layout:0:fixed");
    assert_eq!(recovered_both.resources.get(&slow).unwrap().as_ref().unwrap().bytes, b"layout:0:slow");
    assert_eq!(
        fixture2.requests().iter().filter(|u| *u == "https://example.com/slow.glb").count(),
        1,
        "loaded sibling is not re-fetched"
    );
}

#[test]
fn sweep_evicts_failed_layouts_once_holders_drop() {
    use mln_style::collections::VecSet;

    use super::LayerResourceWait;
    use crate::RegistryBuilder;
    use crate::layer::layer_resource::LayoutResourceKey;

    let (layer_type, _) = layer_type("test:evict-failed-layout");
    let mut builder = RegistryBuilder::new();
    builder.add_dynamic_layer_type(layer_type).unwrap();
    let registry = builder.build();

    let mut fixture = Fixture::new(|_| Err(Reason::NotFound));
    let key = LayoutResourceKey::new("test:evict-failed-layout", 0, "https://example.com/missing.glb", false);
    let wants = VecSet::from([key.clone()]);
    let file_source: Arc<dyn FileSource> = Arc::<StubFileSource>::clone(&fixture.file_source);
    let inbox = fixture.inbox.sender().clone();
    let cx = LoadCx { file_source: Some(&file_source), inbox: &inbox };

    let mut wait = LayerResourceWait::default();
    assert!(fixture.store.resolve(&wants, &mut wait, &registry, &cx).is_none());
    fixture.settle();
    let failed = fixture.store.resolve(&wants, &mut wait, &registry, &cx).expect("settled");
    assert!(failed.failed.contains(&key));
    assert_eq!(fixture.store.failed_layouts.len(), 1);

    // Sweeping while the holder is still alive keeps the failure bookkeeping.
    fixture.store.sweep();
    assert_eq!(fixture.store.failed_layouts.len(), 1);

    // Dropping the last holder lets sweep() evict it.
    drop(wait);
    fixture.store.sweep();
    assert!(fixture.store.failed_layouts.is_empty());
}

#[test]
fn permanent_failures_are_reported_again_on_new_still_requests() {
    use crate::render::events::RendererEvent;

    let (layer_type, _) = layer_type("test:still-permanent-failure");
    let mut fixture = Fixture::new(|_| Err(Reason::NotFound));
    let file_source: Arc<dyn FileSource> = Arc::<StubFileSource>::clone(&fixture.file_source);
    let inbox = fixture.inbox.sender().clone();
    let cx = LoadCx { file_source: Some(&file_source), inbox: &inbox };

    // Still request #1 fails with NotFound (retry = false) and emits one ResourceError.
    fixture.store.set_still_mode(true, true);
    let held = fixture.hold(layer_type, &[url("https://example.com/404.glb", false)]);
    fixture.settle();
    let events_1 = fixture.store.take_events();
    assert_eq!(events_1.len(), 1);
    assert!(matches!(events_1[0], RendererEvent::ResourceError(_)));
    assert_eq!(fixture.requests().len(), 1);

    // Same still request (new_request = false) does not duplicate the error.
    fixture.store.set_still_mode(true, false);
    fixture.store.retry_held(&held, &cx);
    assert!(fixture.store.take_events().is_empty());

    // Continuous mode does not re-emit cached permanent errors.
    fixture.store.set_still_mode(false, false);
    let _again = fixture.hold(layer_type, &[url("https://example.com/404.glb", false)]);
    assert!(fixture.store.take_events().is_empty());

    // Still request #2 reports the cached permanent failure once (without re-fetching).
    fixture.store.set_still_mode(true, true);
    fixture.store.retry_held(&held, &cx);
    let _other_tile = fixture.hold(layer_type, &[url("https://example.com/404.glb", false)]);
    let events_2 = fixture.store.take_events();
    assert_eq!(events_2.len(), 1);
    assert!(matches!(events_2[0], RendererEvent::ResourceError(_)));
    assert_eq!(fixture.requests().len(), 1, "cached permanent failure is not re-fetched");
}
