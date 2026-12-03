//! A host of one map: a runtime whose resource provider is the test's
//! [`Network`], a map of `SIZE` with an offscreen session, and the map's
//! tile events.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use mln_engine::RenderMode;
use mln_engine::camera::{CameraOptions, CameraUpdate, FrameClock};
use mln_engine::map::{MapEvent, MapMode};
use mln_engine::source::TileOperation;
use mln_engine::storage::{Resource, Response};
use mln_engine::tile::OverscaledTileID;
use mln_runtime::{
    Applied, AttachOptions, Completion, Error, EventMask, FrameDisposition, FrameResult, Map, MapOptions, RenderTarget,
    ResourceRequest, Runtime, RuntimeEvent, RuntimeEventKind, RuntimeOptions, SourceQueryOptions, TileOptions,
};
use mln_style::geo::LatLng;
use mln_style::size::Size;
use parking_lot::{Condvar, Mutex};

use crate::support::still::{FRAME, test_device};
use crate::support::{EventLog, Session, result_of, wait};

const SIZE: Size = Size { width: 64, height: 64 };

/// A request the provider saw.
struct Seen {
    resource: Resource,
    /// The request, until the test answers it.
    request: Option<ResourceRequest>,
}

/// What a [`Network`] answers each request with at once; `None` holds it
/// for the test.
type Answer = Box<dyn Fn(&Resource) -> Option<Response> + Send>;

/// The map's network: a resource provider that records every request, and
/// answers it as [`Network::answer_with`] says or holds it until the test
/// answers it.
#[derive(Default)]
pub(crate) struct Network {
    seen: Mutex<(Vec<Seen>, Option<Answer>)>,
    changed: Condvar,
}

impl Network {
    fn serve(&self, request: ResourceRequest) {
        let mut seen = self.seen.lock();
        let response = seen.1.as_ref().and_then(|answer| answer(request.resource()));
        let resource = request.resource().clone();
        let request = match response {
            Some(response) => {
                request.respond(response).unwrap();
                None
            }
            None => Some(request),
        };
        seen.0.push(Seen { resource, request });
        self.changed.notify_all();
    }

    /// Answers each request from now on with what `answer` gives it, or
    /// holds it when that's `None`.
    pub(crate) fn answer_with(&self, answer: impl Fn(&Resource) -> Option<Response> + Send + 'static) {
        self.seen.lock().1 = Some(Box::new(answer));
    }

    /// Holds each request from now on until the test answers it.
    pub(crate) fn hold(&self) {
        self.seen.lock().1 = None;
    }

    /// The requests for `url` so far, oldest first, each with whether the
    /// map cancelled it while it waited for an answer.
    pub(crate) fn requests(&self, url: &str) -> Vec<(Resource, bool)> {
        let seen = self.seen.lock();
        let of_url = seen.0.iter().filter(|seen| seen.resource.url == url);
        of_url
            .map(|seen| (seen.resource.clone(), seen.request.as_ref().is_some_and(ResourceRequest::is_cancelled)))
            .collect()
    }

    /// Waits until `ready` gives a value for the requests so far.
    fn wait_until<T>(&self, mut ready: impl FnMut(&mut Vec<Seen>) -> Option<T>) -> T {
        let mut seen = self.seen.lock();
        loop {
            if let Some(value) = ready(&mut seen.0) {
                return value;
            }
            self.changed.wait(&mut seen);
        }
    }

    /// Waits until the map has requested `url` `count` times.
    pub(crate) fn wait_for(&self, url: &str, count: usize) {
        self.wait_until(|seen| (seen.iter().filter(|seen| seen.resource.url == url).count() >= count).then_some(()));
    }

    /// Answers the oldest held request for `url` with `response`, once the
    /// map has made one. Returns what it asked for.
    pub(crate) fn answer(&self, url: &str, response: Response) -> Resource {
        let (resource, request) = self.wait_until(|seen| {
            let seen = seen.iter_mut().find(|seen| seen.resource.url == url && seen.request.is_some())?;
            Some((seen.resource.clone(), seen.request.take()?))
        });
        request.respond(response).unwrap();
        resource
    }
}

/// The map's events among `events`.
fn map_events(events: &[RuntimeEvent]) -> impl Iterator<Item = &MapEvent> {
    events.iter().filter_map(|event| match &event.kind {
        RuntimeEventKind::Map(event) => Some(event),
        _ => None,
    })
}

/// A host's map, its session and its network.
pub(crate) struct Host {
    pub(crate) map: Map,
    pub(crate) session: Session,
    pub(crate) network: Arc<Network>,
    runtime: Runtime,
    events: EventLog,
    /// How many of the events the test has read.
    read: Mutex<usize>,
    /// The map's held frame clock, for continuous maps.
    clock: Option<FrameClock>,
    /// The map update that shows the test's last command.
    update: AtomicU64,
}

impl Host {
    /// A map in `mode` over a runtime of the built-ins, whose style is
    /// `style`.
    pub(crate) fn new(mode: MapMode, style: &str) -> Host {
        let runtime = Runtime::new(&RuntimeOptions::default()).unwrap();
        let network = Arc::new(Network::default());
        let provider = Arc::clone(&network);
        wait(runtime.set_resource_provider(move |request| provider.serve(request)));
        let events = EventLog::install(&runtime);
        let map = mln_engine::map::MapOptions {
            map_mode: mode,
            size: SIZE,
            fade_duration: Some(Duration::ZERO),
            ..Default::default()
        };
        let options = MapOptions { map, event_mask: EventMask::ALL_MAP_EVENTS, ..Default::default() };
        let (map, created) = runtime.create_map(options).unwrap();
        result_of(created).unwrap();
        let clock = (mode == MapMode::Continuous).then(|| {
            let clock = wait(map.with_core(|core| core.frame_clock()));
            clock.hold(Some(Instant::now()));
            clock
        });
        let update = AtomicU64::new(wait(map.set_style_json(style)).render_update_generation);
        let target = RenderTarget::Offscreen { size: SIZE, device: test_device() };
        let (session, attached) = Session::attach(&map, target, AttachOptions::default()).unwrap();
        result_of(attached).unwrap();
        Host { map, session, network, runtime, events, read: Mutex::new(0), clock, update }
    }

    /// Waits for a command to the map, whose change the next frame shows.
    pub(crate) fn command(&self, completion: Result<Completion<Applied>, Error>) {
        self.update.fetch_max(wait(completion).render_update_generation, Ordering::SeqCst);
    }

    /// Renders frames of a continuous map, as [`Session::frames_until`]
    /// does, until `done` takes one that shows the test's commands, once the
    /// map has reported every event up to that frame's end.
    fn frames_until<T>(&self, mut done: impl FnMut(&FrameResult) -> Option<T>) -> T {
        self.session.frames_until(|frame| {
            assert_eq!(FrameDisposition::Rendered, frame.disposition);
            // A frame can come before the update of a command that returned.
            if frame.map_update_generation < self.update.load(Ordering::SeqCst) {
                return None;
            }
            // Only the test's demands render, and each reports its end last.
            self.events.wait_until(|events| {
                let ends = map_events(events).filter(|event| matches!(event, MapEvent::RenderFrameFinished(_))).count();
                ends as u64 >= frame.frame_generation
            });
            done(&frame)
        })
    }

    /// Renders a frame of a continuous map that shows the test's commands,
    /// once the map has reported every event up to the frame's end.
    pub(crate) fn frame(&self) -> FrameResult {
        self.frames_until(|frame| Some(frame.clone()))
    }

    /// Renders a continuous map until a frame shows everything it needs
    /// loaded, advancing a held clock by [`FRAME`] after each animating frame.
    pub(crate) fn settle(&self) {
        self.frames_until(|frame| {
            if frame.mode == RenderMode::Full && !frame.needs_repaint {
                return Some(());
            }
            if frame.needs_repaint
                && let Some(clock) = &self.clock
                && let Some(now) = clock.held()
            {
                clock.hold(Some(now + FRAME));
                self.command(self.map.request_repaint());
            }
            None
        });
    }

    /// Sets how the map picks its tiles, which the next frame shows.
    pub(crate) fn set_tile_options(&self, options: TileOptions) {
        self.command(self.map.set_tile_options(options));
    }

    /// Moves the map's center to `longitude` on the equator, at `zoom`.
    pub(crate) fn move_to(&self, longitude: f64, zoom: f64) {
        let camera = CameraOptions { center: LatLng::new(0.0, longitude).ok(), zoom: Some(zoom), ..Default::default() };
        self.command(self.map.update_camera(CameraUpdate { camera, ..Default::default() }));
    }

    /// What tile `id`'s loads went through, as the map reported since the
    /// last call.
    pub(crate) fn actions(&self, id: OverscaledTileID) -> Vec<TileOperation> {
        let events = self.events.events();
        let mut read = self.read.lock();
        let actions = map_events(&events[*read..]).filter_map(|event| match event {
            MapEvent::TileAction { op, id: tile, .. } if *tile == id => Some(*op),
            _ => None,
        });
        let actions = actions.collect();
        *read = events.len();
        actions
    }

    /// Waits until the map's style has the data of its source `id`. The map
    /// reports no event when the data of a source of its style arrives, so
    /// this asks the map until it has it.
    pub(crate) fn wait_for_data(&self, id: &str) {
        loop {
            let source_id = id.to_owned();
            let described = wait(self.map.with_core(move |map| {
                map.style().source(&source_id).is_some_and(|source| source.data().description().is_some())
            }));
            if described {
                return;
            }
        }
    }

    /// The RGBA pixel at `x`, `y` of the last frame.
    pub(crate) fn pixel(&self, x: usize, y: usize) -> [u8; 4] {
        let image = wait(self.session.read_texture());
        let start = (y * image.size.width as usize + x) * 4;
        image.data[start..start + 4].try_into().unwrap()
    }

    /// How many features of `source`, or of its source layer `layer`, the
    /// map loaded.
    pub(crate) fn features(&self, source: &str, layer: Option<&str>) -> usize {
        let options = SourceQueryOptions::new(layer.map(|layer| vec![layer.to_owned()]), None);
        wait(self.session.query_source_features(source, options)).len()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        wait(self.session.release());
        wait(self.map.release());
        if let Ok(released) = self.runtime.release() {
            let _ = released.wait();
        }
    }
}

/// One MVT tile with a layer "points" of one point feature at the tile's
/// center.
const POINT_TILE: &[u8] = &[
    0x1a, 0x1a, 0x78, 0x02, 0x0a, 0x06, b'p', b'o', b'i', b'n', b't', b's', 0x12, 0x0b, 0x08, 0x01, 0x18, 0x01, 0x22,
    0x05, 0x09, 0x80, 0x20, 0x80, 0x20, 0x28, 0x80, 0x20,
];

/// A response with [`POINT_TILE`], whose `ETag` is "a".
pub(crate) fn point_tile() -> Response {
    let mut response = Response::new();
    response.data = Some(Arc::new(POINT_TILE.to_vec()));
    response.etag = Some("a".to_owned());
    response
}
