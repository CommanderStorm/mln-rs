//! Maps that tests render and query through the runtime's public API: a
//! runtime, a map and its offscreen render session, the fixtures in
//! `testdata/`, resource providers that serve them, and the pixels of the
//! images the session renders.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use mln_engine::RenderMode;
use mln_engine::camera::{CameraOptions, CameraUpdate, CameraUpdateMode, FrameClock};
use mln_engine::map::{MapEvent, MapMode, RenderFrameStatus};
use mln_engine::storage::{Kind, Resource, Response};
use mln_engine::tile::feature::Feature;
use mln_runtime::{
    Applied, AttachOptions, BackendType, DemandMode, Device, DeviceOptions, Error, FrameResult, GlApi, Map, MapOptions,
    RenderTarget, RenderedQueryGeometry, RenderedQueryOptions, ResourceRequest, Runtime, RuntimeEventKind,
    RuntimeOptions, SourceQueryOptions,
};
use mln_style::bitmap::PremultipliedImage;
use mln_style::size::Size;
use parking_lot::Mutex;

use super::{Count, EventLog, Session, TestRuntime, result_of, wait};

// MARK: - Fixtures

/// `testdata/`, the fixtures that these tests read, such as
/// "test/fixtures/api/empty.json".
pub(crate) fn fixtures_root() -> PathBuf {
    PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR")).join("testdata")
}

/// The bytes of the fixture at `path`, relative to [`fixtures_root`].
pub(crate) fn read_bytes(path: &str) -> Vec<u8> {
    let full = fixtures_root().join(path);
    std::fs::read(&full).unwrap_or_else(|e| panic!("{}: {e}", full.display()))
}

pub(crate) fn read_file(path: &str) -> String {
    String::from_utf8(read_bytes(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

pub(crate) fn decode_image(path: &str) -> PremultipliedImage {
    mln_engine::image::decode_image(&read_bytes(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// A response holding the fixture's bytes.
pub(crate) fn file_response(path: &str) -> Response {
    Response { data: Some(Arc::new(read_bytes(path))), ..Response::default() }
}

/// A response that the resource doesn't exist.
pub(crate) fn not_found() -> Response {
    let mut response = Response::new();
    response.error = Some(Box::new(mln_engine::storage::ResourceError::new(
        mln_engine::storage::response::Reason::NotFound,
        "not found",
    )));
    response
}

// MARK: - Images

/// How many pixels of `a` differ from those of `b`, an image of the same
/// size, by more than a small threshold, which antialiasing stays within.
pub(crate) fn differing(a: &PremultipliedImage, b: &PremultipliedImage) -> u64 {
    image_diff::differing_pixels(&a.data, &b.data, a.size.width, a.size.height, 0.1285, None)
}

/// Asserts that `actual` has the size and every pixel of `expected`.
#[track_caller]
pub(crate) fn assert_same(actual: &PremultipliedImage, expected: &PremultipliedImage) {
    assert_eq!(actual.size, expected.size);
    let differing = actual.data.chunks(4).zip(expected.data.chunks(4)).filter(|(a, b)| a != b).count();
    assert_eq!(differing, 0, "{differing} pixels differ");
}

/// The pixel at `x`, `y`.
pub(crate) fn pixel(image: &PremultipliedImage, x: u32, y: u32) -> [u8; 4] {
    let offset = y as usize * image.stride() + x as usize * 4;
    image.data[offset..offset + 4].try_into().expect("four channels")
}

/// The pixel in the image's center.
pub(crate) fn center_pixel(image: &PremultipliedImage) -> [u8; 4] {
    pixel(image, image.size.width / 2, image.size.height / 2)
}

/// A latitude and longitude that are valid.
pub(crate) fn ll(lat: f64, lon: f64) -> mln_style::geo::LatLng {
    mln_style::geo::LatLng::new(lat, lon).expect("a valid latitude and longitude")
}

// MARK: - Devices

/// The device the tests render on: the backend that `MLN_RENDER_BACKEND`
/// names (`webgpu`, `metal`, `vulkan`, `d3d12`, `gl` or `gl-desktop`), or
/// without it the platform's default.
pub(crate) fn test_device() -> Option<Device> {
    let mut options = DeviceOptions::default();
    let backend = match std::env::var("MLN_RENDER_BACKEND").map(|backend| backend.to_ascii_lowercase()).as_deref() {
        Ok("metal") => BackendType::Metal,
        Ok("vulkan") => BackendType::Vulkan,
        Ok("d3d12") => BackendType::D3D12,
        Ok("gl") => BackendType::OpenGL,
        Ok("gl-desktop") => {
            options.gl_api = GlApi::Gl;
            BackendType::OpenGL
        }
        Ok("webgpu") => BackendType::WebGPU,
        Ok(other) => panic!("MLN_RENDER_BACKEND names no backend: {other}"),
        Err(_) => return None,
    };
    Some(Device::with_backend(backend, options).expect("a device of MLN_RENDER_BACKEND's backend"))
}

// MARK: - Resource providers

/// The requests that a provider served: each resource's kind and URL.
#[derive(Clone, Default)]
pub(crate) struct Requests(Arc<Mutex<Vec<(Kind, String)>>>);

impl Requests {
    pub(crate) fn push(&self, resource: &Resource) {
        self.0.lock().push((resource.kind, resource.url.clone()));
    }

    pub(crate) fn all(&self) -> Vec<(Kind, String)> {
        self.0.lock().clone()
    }

    /// The URLs of the requests of `kind`.
    pub(crate) fn urls(&self, kind: Kind) -> Vec<String> {
        self.0.lock().iter().filter(|(k, _)| *k == kind).map(|(_, url)| url.clone()).collect()
    }

    pub(crate) fn count(&self, kind: Kind) -> usize {
        self.0.lock().iter().filter(|(k, _)| *k == kind).count()
    }

    pub(crate) fn len(&self) -> usize {
        self.0.lock().len()
    }

    pub(crate) fn clear(&self) {
        self.0.lock().clear();
    }
}

/// Serves every request of `runtime` with what `answer` makes of its
/// resource, and records it.
pub(crate) fn serve(runtime: &Runtime, answer: impl Fn(&Resource) -> Response + Send + Sync + 'static) -> Requests {
    let requests = Requests::default();
    let log = requests.clone();
    wait(runtime.set_resource_provider(move |request: ResourceRequest| {
        log.push(request.resource());
        let response = answer(request.resource());
        let _ = request.respond(response);
    }));
    requests
}

// MARK: - Maps

/// How far a continuous test map's held frame clock moves on after a frame
/// that animates.
pub(crate) const FRAME: Duration = Duration::from_millis(16);

/// How [`StillMap::new`] makes its map.
pub(crate) struct StillOptions {
    pub(crate) size: Size,
    pub(crate) pixel_ratio: f32,
    pub(crate) mode: MapMode,
    pub(crate) registry: Option<Arc<mln_engine::Registry>>,
    pub(crate) runtime_options: RuntimeOptions,
    /// Edits the map's options before it is made.
    pub(crate) map: MapOptions,
}

impl Default for StillOptions {
    fn default() -> Self {
        StillOptions {
            size: Size::new(256, 256),
            pixel_ratio: 1.0,
            mode: MapMode::Static,
            registry: None,
            runtime_options: RuntimeOptions::default(),
            // The fonts of the machine would make the images differ between
            // machines: the fixtures' glyphs have every label's.
            map: MapOptions { system_fonts: false, local_ideographs: false, ..MapOptions::default() },
        }
    }
}

/// A runtime, a map on it, and an offscreen render session that draws the
/// map, with the runtime's events recorded. Continuous maps hold their frame
/// clock so fades and transitions step deterministically instead of spinning
/// on the wall clock.
pub(crate) struct StillMap {
    // The session before the map, and the map before the runtime.
    pub(crate) session: Session,
    pub(crate) map: Map,
    pub(crate) events: EventLog,
    pub(crate) runtime: TestRuntime,
    /// The calls of the session's redraw wake.
    pub(crate) redraws: Count,
    /// Grows after each call of the session's redraw wake and each batch of
    /// the runtime's events.
    pub(crate) signals: Count,
    /// The map's held frame clock, for continuous maps.
    clock: Option<FrameClock>,
    /// The map update that shows the test's last command through `StillMap`.
    update: AtomicU64,
}

/// Sets the runtime's event handler to one that records the events, and
/// adds to the returned count after each batch.
fn record_events(runtime: &Runtime) -> (EventLog, Count) {
    let (events, signals) = (EventLog::default(), Count::default());
    let (recorder, signal) = (events.clone(), signals.clone());
    wait(runtime.set_event_handler(move |batch| {
        recorder.push(batch);
        signal.add();
    }));
    (events, signals)
}

impl StillMap {
    /// A static 256 by 256 map at pixel ratio 1.
    pub(crate) fn still() -> StillMap {
        StillMap::new(StillOptions::default())
    }

    /// A continuous 256 by 256 map at pixel ratio 1.
    pub(crate) fn continuous() -> StillMap {
        StillMap::new(StillOptions { mode: MapMode::Continuous, ..StillOptions::default() })
    }

    pub(crate) fn new(options: StillOptions) -> StillMap {
        let runtime = TestRuntime(
            match &options.registry {
                Some(registry) => Runtime::with_registry(&options.runtime_options, Arc::clone(registry)),
                None => Runtime::new(&options.runtime_options),
            }
            .expect("a runtime"),
        );
        StillMap::on(runtime, options)
    }

    /// A map as [`new`](Self::new) makes, on `runtime`, which may serve its
    /// resources already.
    pub(crate) fn on(runtime: TestRuntime, options: StillOptions) -> StillMap {
        let (events, signals) = record_events(&runtime);
        let mut map_options = options.map;
        map_options.map.size = options.size;
        map_options.map.pixel_ratio = options.pixel_ratio;
        map_options.map.map_mode = options.mode;
        let (map, created) = runtime.create_map(map_options).expect("a map");
        result_of(created).expect("the map");
        let target = RenderTarget::Offscreen { size: options.size, device: test_device() };
        StillMap::attached(runtime, map, target, events, signals, options.mode == MapMode::Continuous)
    }

    /// `map`, a continuous map of `runtime`, drawn into `target`, with the
    /// runtime's events from now on recorded.
    #[cfg(all(feature = "webgpu", not(target_family = "wasm")))]
    pub(crate) fn of(runtime: TestRuntime, map: Map, target: RenderTarget) -> StillMap {
        let (events, signals) = record_events(&runtime);
        StillMap::attached(runtime, map, target, events, signals, true)
    }

    fn attached(
        runtime: TestRuntime,
        map: Map,
        target: RenderTarget,
        events: EventLog,
        signals: Count,
        continuous: bool,
    ) -> StillMap {
        let clock = continuous.then(|| {
            let clock = wait(map.with_core(|core| core.frame_clock()));
            clock.hold(Some(Instant::now()));
            clock
        });
        let redraws = Count::default();
        let attach = AttachOptions {
            // The redraw count grows before the signal that wakes a wait.
            redraw_wake: Some(signals.wake_after(Some(redraws.wake()))),
            ..AttachOptions::default()
        };
        let (session, attached) = Session::attach(&map, target, attach).expect("a render session");
        result_of(attached).expect("the session attaches");
        StillMap { session, map, events, runtime, redraws, signals, clock, update: AtomicU64::new(0) }
    }

    fn record(&self, applied: Applied) {
        self.update.fetch_max(applied.render_update_generation, Ordering::SeqCst);
    }

    /// Moves a continuous map's held frame clock on by `duration`, and has
    /// the map show itself at the new time.
    pub(crate) fn advance(&self, duration: Duration) {
        let clock = self.clock.as_ref().expect("a continuous map holds its clock");
        clock.hold(Some(clock.held().expect("a held clock") + duration));
        self.record(wait(self.map.request_repaint()));
    }

    /// Lets go of a continuous map's held frame clock: frame demands set it
    /// from then on, and the runtime schedules what the last frame waits for
    /// on the system's clock.
    pub(crate) fn release_clock(&self) {
        // A command, so that the runtime schedules the map's repaint then.
        wait(self.map.with_core(|core| core.frame_clock().hold(None)));
    }

    /// Loads the style from JSON text, and waits until it has parsed.
    #[track_caller]
    pub(crate) fn load_json(&self, json: &str) {
        self.record(wait(self.map.set_style_json(json)));
    }

    /// Loads the style from `url`, and waits until it has parsed.
    #[track_caller]
    pub(crate) fn load_url(&self, url: &str) {
        self.record(wait(self.map.set_style_url(url)));
    }

    /// Jumps the camera to `camera`.
    #[track_caller]
    pub(crate) fn jump(&self, camera: CameraOptions) {
        let update = CameraUpdate { mode: CameraUpdateMode::Jump, camera, ..CameraUpdate::default() };
        self.record(wait(self.map.update_camera(update)));
    }

    /// A still image of the static or tile map, once it has loaded what it
    /// needs, or why it failed.
    pub(crate) fn try_render(&self) -> Result<PremultipliedImage, Error> {
        result_of(self.map.request_still_image()?)?;
        result_of(self.session.read_texture()?)
    }

    /// A still image of the static or tile map.
    #[track_caller]
    pub(crate) fn render(&self) -> PremultipliedImage {
        self.try_render().unwrap_or_else(|error| panic!("a still image: {error}"))
    }

    /// The pixels of the frame the session rendered last.
    #[track_caller]
    pub(crate) fn image(&self) -> PremultipliedImage {
        wait(self.session.read_texture())
    }

    /// Demands a frame of a continuous map in `mode`, and waits for its
    /// result.
    #[track_caller]
    pub(crate) fn frame_with(&self, mode: DemandMode) -> FrameResult {
        self.session.next_frame(mode)
    }

    /// The status that the map reported for the frame of `result`, which
    /// rendered, once it reached the map's events: the renderer counts the
    /// session's frames as the session does.
    #[track_caller]
    pub(crate) fn frame_status(&self, result: &FrameResult) -> RenderFrameStatus {
        let drawn = result.frame_generation;
        assert!(drawn > 0, "the frame didn't render");
        let event = self.events.wait_for(|event| {
            matches!(&event.kind, RuntimeEventKind::Map(MapEvent::RenderFrameFinished(status))
                if u64::try_from(status.rendering_stats.num_frames) == Ok(drawn))
        });
        let RuntimeEventKind::Map(MapEvent::RenderFrameFinished(status)) = event.kind else {
            unreachable!("the event is the frame's status");
        };
        status
    }

    /// A frame of a continuous map, drawn even if nothing changed.
    #[track_caller]
    pub(crate) fn frame(&self) -> FrameResult {
        self.frame_with(DemandMode::Force)
    }

    /// Draws frames of a continuous map until one shows the test's last
    /// command and everything loaded with nothing left to animate, advancing
    /// a held clock by [`FRAME`] after each animating frame. Starts with the
    /// first update that the last frame didn't draw.
    #[track_caller]
    pub(crate) fn settle(&self) -> FrameResult {
        self.settle_from(DemandMode::WaitForUpdate)
    }

    /// [`settle`](Self::settle), starting with a frame drawn even if nothing
    /// changed: for a map whose last frame may have settled it, which then
    /// has no update left to wait for.
    #[track_caller]
    pub(crate) fn settle_forced(&self) -> FrameResult {
        self.settle_from(DemandMode::Force)
    }

    #[track_caller]
    fn settle_from(&self, mode: DemandMode) -> FrameResult {
        self.session.frames_from(mode, |result| {
            if result.map_update_generation < self.update.load(Ordering::SeqCst) {
                return None;
            }
            if result.mode == RenderMode::Full && !result.needs_repaint {
                return Some(result);
            }
            if result.needs_repaint
                && let Some(clock) = &self.clock
                && clock.held().is_some()
            {
                self.advance(FRAME);
            }
            None
        })
    }

    /// The features drawn in `geometry` in the last frame.
    #[track_caller]
    pub(crate) fn query(&self, geometry: RenderedQueryGeometry, options: RenderedQueryOptions) -> Vec<Feature> {
        wait(self.session.query_rendered_features(geometry, options))
    }

    /// The features drawn at `x`, `y` in the last frame.
    #[track_caller]
    pub(crate) fn query_point(&self, x: f64, y: f64, options: RenderedQueryOptions) -> Vec<Feature> {
        self.query(RenderedQueryGeometry::Point(mln_engine::geo::ScreenCoordinate::new(x, y)), options)
    }

    /// The features of the source `source_id` in its loaded tiles.
    #[track_caller]
    pub(crate) fn query_source(&self, source_id: &str, options: SourceQueryOptions) -> Vec<Feature> {
        wait(self.session.query_source_features(source_id, options))
    }

    /// A filter parsed from JSON against the map's registry.
    pub(crate) fn filter(&self, json: &str) -> mln_style::filter::Filter {
        let value: serde_json::Value = serde_json::from_str(json).expect("filter JSON");
        let mut error = mln_style::conversion::Error::default();
        mln_style::filter::convert_filter(
            &mln_style::conversion::Convertible::from(&value),
            self.map.registry().functions(),
            &mut error,
        )
        .unwrap_or_else(|| panic!("filter: {}", error.message))
    }
}

/// Waits for the next value from `receiver`.
#[track_caller]
pub(crate) fn recv<T>(receiver: &mpsc::Receiver<T>) -> T {
    receiver.recv().expect("a sender sends")
}
