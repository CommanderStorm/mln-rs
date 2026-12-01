//! The runner's maps: `mln_runtime` maps, each drawn by an offscreen render
//! session, which the tests drive through the runtime's public API.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use mln_engine::camera::{AnimationOptions, BoundOptions, CameraUpdate, CameraUpdateMode, ProjectionMode};
use mln_engine::exec::pool::Pool;
use mln_engine::storage::{FileSource, Request};
use mln_engine::tile::feature::Feature;
use mln_engine::{Registry, RenderMode};
use mln_runtime::{
    AttachOptions, BackendType, Completion, DemandMode, Device, DeviceOptions, Driver, DriverWork, Error, ErrorKind,
    FeatureStateSelector, FrameDemand, FrameDisposition, GlApi, LogicalExtent, Map, MapOptions, RenderSession,
    RenderSessionState, RenderTarget, RenderedQueryGeometry, RenderedQueryOptions, ResourceProvider, ResourceRequest,
    Runtime, RuntimeOptions, TileOptions, ViewportOptions,
};
use mln_style::bitmap::PremultipliedImage;
use mln_style::conversion::{Convertible, convert};
use mln_style::feature::Identifier;
use mln_style::geo::LatLng;

use crate::file_source::{AssetFileSource, asset_path};
use crate::operations::{Camera, FeatureSelector, Operation, StyleSource, TileLod};
use crate::options::{MapMode, Query, TerrainSkirtLength, TestOptions};
use crate::padding::Padding;
use crate::test_map::{MapConfig, MapError, MapFactory, TestMap, TileId};
use crate::watchdog;

/// The device that the runner, the benchmarks and the tests of the crates
/// that run render tests render on: the backend that `MLN_RENDER_BACKEND`
/// names, or WebGPU. `gl` names OpenGL ES, and `gl-desktop` desktop OpenGL.
///
/// # Errors
///
/// For a name that `MLN_RENDER_BACKEND` doesn't know, and as
/// [`Device::with_backend`] fails.
pub fn harness_device() -> Result<Device, Error> {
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
        Ok("webgpu") | Err(_) => BackendType::WebGPU,
        Ok(other) => return Err(Error::invalid_argument(format!("MLN_RENDER_BACKEND names no backend: {other}"))),
    };
    Device::with_backend(backend, options)
}

/// The maps of `registry`'s layer and source types, on [`harness_device`].
pub fn factory(registry: Arc<Registry>) -> MapFactory {
    // The asset file source reads the tests' files on these threads.
    let pool = Pool::new(4);
    Box::new(move |config: &MapConfig| {
        watchdog::doing(Some("while creating the graphics device"));
        let device = harness_device();
        watchdog::check_deadline();
        let device = device.map_err(|e| e.message)?;
        Ok(Box::new(RuntimeMap::new(&registry, config, &pool, &device)?))
    })
}

/// How many frames in a row a continuous map draws with nothing loading
/// between them, short of showing its view loaded, before it fails.
const STALLED_FRAMES: u32 = 3;

/// How long the drop of a map waits for its session, map and runtime to
/// let go of their graphics objects and threads.
const RELEASE_TIMEOUT: Duration = Duration::from_secs(10);

/// Waits for `completion`, no longer than the test's deadline.
fn wait<T: Send + 'static>(completion: Result<Completion<T>, Error>) -> Result<T, Error> {
    let (sender, receiver) = mpsc::channel();
    completion?.on_complete(move |result| {
        let _ = sender.send(result);
    });
    watchdog::recv(&receiver).unwrap_or_else(|| Err(Error::cancelled("the completion was dropped")))
}

/// Waits for `completion` for up to [`RELEASE_TIMEOUT`], outside the test's
/// deadline.
fn wait_to_release<T: Send + 'static>(completion: Result<Completion<T>, Error>) {
    let Ok(completion) = completion else { return };
    let (sender, receiver) = mpsc::channel();
    completion.on_complete(move |result| {
        let _ = sender.send(result.map(drop));
    });
    let _ = receiver.recv_timeout(RELEASE_TIMEOUT);
}

/// A render session's graphics work, which runs on the runner's thread
/// ([`Driver::CallerThread`]) while it waits, so that no two maps' frames
/// render at once, and a continuous map's background work.
struct Driven {
    work: DriverWork,
    /// Whether the session has work for this thread.
    woken: Arc<AtomicBool>,
    /// How many times this thread ran the session's work.
    serviced: AtomicU64,
    /// Wakes the thread when the session or the pool has work, or a
    /// completion it waits for comes.
    signal: Arc<(parking_lot::Mutex<bool>, parking_lot::Condvar)>,
    /// A continuous map's pool without threads, which runs its background
    /// work on this thread, and how many times work arrived on it.
    pool: Option<(Pool, Arc<AtomicU64>)>,
}

impl Driven {
    /// Runs the session's work, if it has any, and the pool's.
    fn service(&self) {
        if self.woken.swap(false, Ordering::SeqCst) {
            // A session that failed reports it through its operations.
            let _ = self.work.service();
            self.serviced.fetch_add(1, Ordering::SeqCst);
        }
        if let Some((pool, _)) = &self.pool {
            pool.run_all();
        }
    }

    /// Runs the pool's work, what it sends to `map`, and what that sends
    /// back to the session, until none is left: the next frame then has
    /// everything the frames before it asked for, and the map loads in the
    /// same steps on every run.
    fn settle(&self, map: &Map) -> Result<(), Error> {
        if self.pool.is_none() {
            return Ok(());
        }
        let work = || (self.arrivals(), self.serviced.load(Ordering::SeqCst));
        loop {
            let ran = work();
            self.service();
            // The runtime's thread handles what came before the query.
            self.wait(map.camera())?;
            self.service();
            if work() == ran {
                return Ok(());
            }
        }
    }

    /// How many times work arrived on the pool, as the map's loading does.
    fn arrivals(&self) -> u64 {
        self.pool.as_ref().map_or(0, |(_, arrivals)| arrivals.load(Ordering::SeqCst))
    }

    fn park(&self, limit: Duration) {
        let (woken, changed) = &*self.signal;
        let mut woken = woken.lock();
        if !*woken {
            changed.wait_for(&mut woken, limit);
        }
        *woken = false;
    }

    /// The result of `completion`, with the session's work running
    /// meanwhile, no later than the test's deadline.
    fn wait<T: Send + 'static>(&self, completion: Result<Completion<T>, Error>) -> Result<T, Error> {
        let slot = self.on_complete(completion?);
        self.poll(|| slot.lock().take())
    }

    /// The first value of `poll`, with the session's work running between
    /// its calls, no later than the test's deadline.
    fn poll<T>(&self, mut poll: impl FnMut() -> Option<T>) -> T {
        loop {
            if let Some(value) = poll() {
                return value;
            }
            self.service();
            if let Some(value) = poll() {
                return value;
            }
            self.park(watchdog::remaining().unwrap_or(Duration::MAX).min(Duration::from_millis(50)));
            watchdog::check_deadline();
        }
    }

    /// Waits for `completion` for up to [`RELEASE_TIMEOUT`], outside the
    /// test's deadline, with the session's work running meanwhile.
    fn wait_to_release<T: Send + 'static>(&self, completion: Result<Completion<T>, Error>) {
        let Ok(completion) = completion else { return };
        let slot = self.on_complete(completion);
        let deadline = Instant::now() + RELEASE_TIMEOUT;
        while slot.lock().is_none() && !self.work.is_finished() && Instant::now() < deadline {
            self.service();
            self.park(Duration::from_millis(10));
        }
    }

    /// A slot that `completion` fills, waking the thread.
    fn on_complete<T: Send + 'static>(
        &self,
        completion: Completion<T>,
    ) -> Arc<parking_lot::Mutex<Option<Result<T, Error>>>> {
        let slot = Arc::new(parking_lot::Mutex::new(None));
        let (filled, signal) = (Arc::clone(&slot), Arc::clone(&self.signal));
        completion.on_complete(move |result| {
            *filled.lock() = Some(result);
            *signal.0.lock() = true;
            signal.1.notify_all();
        });
        slot
    }
}

/// Whether `error` says that the runtime or the session stopped after a
/// panic in the library, which leaves the map unusable.
fn stopped(error: &Error) -> bool {
    error.kind == ErrorKind::Failed && error.message.contains("stopped after a panic")
}

/// The test's view of a runtime error. A runtime that stopped panics, so
/// that the runner drops the map.
fn map_error(error: Error) -> MapError {
    if stopped(&error) {
        panic!("{}", error.message);
    }
    match error.kind {
        ErrorKind::InvalidArgument => MapError::Invalid(error.message),
        ErrorKind::Unsupported => MapError::Unsupported(error.message),
        _ => MapError::Failed(error.message),
    }
}

/// Serves the runtime's requests from the test's assets.
struct Provider {
    file_source: Arc<dyn FileSource>,
}

impl ResourceProvider for Provider {
    fn request(&self, request: ResourceRequest) {
        let resource = request.resource().clone();
        // The file source's first answer answers the runtime's request.
        let answering = Arc::new(parking_lot::Mutex::new(None::<ResourceRequest>));
        let answer = Arc::clone(&answering);
        let (handle, responder) = Request::once(move |response| {
            let request = answer.lock().take();
            if let Some(request) = request {
                let _ = request.respond(response);
            }
        });
        // The runtime's cancellation cancels the file source's request.
        if request.on_cancel(move || drop(handle)).is_err() {
            return;
        }
        *answering.lock() = Some(request);
        self.file_source.load(&resource, responder);
    }
}

/// A runtime, and a map on it that an offscreen session draws.
struct RuntimeMap {
    session: RenderSession,
    driven: Driven,
    map: Map,
    runtime: Runtime,
    /// The directories of the test's assets, which images load from.
    assets: Vec<std::path::PathBuf>,
    pixel_ratio: f32,
    /// Why the last style failed to load, which the next render reports: the
    /// map keeps the style before.
    style_error: Option<String>,
    /// The time a continuous map's frame clock holds, which only the test's
    /// timed waits move.
    clock: Option<Instant>,
    /// The token of the next frame demand.
    next_frame: u64,
}

impl RuntimeMap {
    fn new(registry: &Arc<Registry>, config: &MapConfig, pool: &Pool, device: &Device) -> Result<Self, String> {
        let signal: Arc<(parking_lot::Mutex<bool>, parking_lot::Condvar)> = Arc::default();
        let continuous = config.map_mode == MapMode::Continuous;
        // A continuous map's background work runs on this thread, between
        // its frames, so that what each frame shows doesn't depend on how
        // the work's threads ran.
        let local = continuous.then(|| {
            let (local, arrivals) = (Pool::local(), Arc::new(AtomicU64::new(0)));
            let (counter, wake) = (Arc::clone(&arrivals), Arc::clone(&signal));
            local.set_waker(Some(Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
                *wake.0.lock() = true;
                wake.1.notify_all();
            })));
            (local, arrivals)
        });
        let runtime = match &local {
            Some((local, _)) => {
                let file_source = Arc::new(AssetFileSource::new(config.assets.clone(), local.clone()));
                mln_runtime::testing::runtime(Arc::clone(registry), local.clone(), file_source)
            }
            None => Runtime::with_registry(&RuntimeOptions::default(), Arc::clone(registry)),
        }
        .map_err(|e| format!("a runtime: {}", e.message))?;
        // The codec's worker instances run on threads of their own, so a
        // continuous map's tile workers stay on its pool.
        let codec = if continuous { 0 } else { config.tile_worker_codec };
        mln_runtime::testing::set_tile_worker_codec(&runtime, codec);
        if local.is_none() {
            let file_source: Arc<dyn FileSource> = Arc::new(AssetFileSource::new(config.assets.clone(), pool.clone()));
            watchdog::doing(Some("while setting the runtime's resource provider"));
            wait(runtime.set_resource_provider(Provider { file_source })).map_err(|e| e.message)?;
        }
        let options = MapOptions {
            map: mln_engine::map::MapOptions {
                map_mode: match config.map_mode {
                    MapMode::Continuous => mln_engine::map::MapMode::Continuous,
                    MapMode::Static => mln_engine::map::MapMode::Static,
                    MapMode::Tile => mln_engine::map::MapMode::Tile,
                },
                size: config.size,
                pixel_ratio: config.pixel_ratio,
                cross_source_collisions: config.cross_source_collisions,
                fast_pfor_enabled: true,
                fade_duration: Some(config.fade_duration),
                terrain: mln_engine::map::TerrainOptions {
                    skirt_length: match config.terrain_skirt_length {
                        TerrainSkirtLength::Auto => mln_engine::map::TerrainSkirtLength::Auto,
                        TerrainSkirtLength::None => mln_engine::map::TerrainSkirtLength::None,
                    },
                    ..Default::default()
                },
                ..Default::default()
            },
            // The expected images draw every glyph from the styles' glyph
            // PBFs.
            system_fonts: false,
            local_ideographs: false,
            ..MapOptions::default()
        };
        watchdog::doing(Some("while creating the map"));
        let (map, created) = runtime.create_map(options).map_err(|e| e.message)?;
        wait(Ok(created)).map_err(|e| format!("a map: {}", e.message))?;
        let target = RenderTarget::Offscreen { size: config.size, device: Some(device.clone()) };
        let woken = Arc::new(AtomicBool::new(false));
        let (wake, wake_signal) = (Arc::clone(&woken), Arc::clone(&signal));
        let attach = AttachOptions {
            driver: Driver::CallerThread,
            driver_work_wake: Some(Arc::new(move || {
                wake.store(true, Ordering::SeqCst);
                *wake_signal.0.lock() = true;
                wake_signal.1.notify_all();
            })),
            ..AttachOptions::default()
        };
        let (session, attached) = map.attach(target, attach).map_err(|e| e.message)?;
        let work = session.take_driver_work().map_err(|e| e.message)?;
        let driven = Driven { work, woken, serviced: AtomicU64::new(0), signal, pool: local };
        watchdog::doing(Some("while attaching the map's render session"));
        driven.wait(Ok(attached)).map_err(|e| format!("a render session: {}", e.message))?;
        if config.max_pitch.is_some() || config.max_zoom.is_some() {
            watchdog::doing(Some("while setting the map's bounds"));
            let bounds = BoundOptions { max_pitch: config.max_pitch, max_zoom: config.max_zoom, ..Default::default() };
            driven.wait(map.set_bounds(bounds)).map_err(|e| e.message)?;
        }
        watchdog::doing(None);
        let clock = continuous.then(Instant::now);
        if let Some(clock) = clock {
            mln_runtime::testing::hold_frame_clock(&map, clock);
        }
        Ok(RuntimeMap {
            session,
            driven,
            map,
            runtime,
            assets: config.assets.clone(),
            pixel_ratio: config.pixel_ratio,
            style_error: None,
            clock,
            next_frame: 0,
        })
    }

    /// Draws frames of the continuous map at its clock's time until one
    /// shows the view loaded. Fails once the view stops loading short of
    /// that, as when a resource it needs failed.
    fn draw_loaded_frame(&mut self) -> Result<(), Error> {
        // An update at the clock's time, though nothing else changed.
        self.driven.wait(self.map.request_repaint())?;
        let (mut loaded, mut idle_frames) = (self.driven.arrivals(), 0);
        loop {
            watchdog::check_deadline();
            self.driven.settle(&self.map)?;
            // Work that arrived while the last frame drew counts too.
            if self.driven.arrivals() != loaded {
                (loaded, idle_frames) = (self.driven.arrivals(), 0);
            } else if idle_frames == STALLED_FRAMES {
                return Err(Error::invalid_state("The view stopped loading before all of it showed"));
            } else {
                idle_frames += 1;
            }
            let token = self.next_frame;
            self.next_frame += 1;
            self.session.demand_frame(FrameDemand::new(DemandMode::Force, token))?;
            let frame = self.driven.poll(|| match self.session.drain_frame_results() {
                Ok(results) => results.into_iter().find(|result| result.token == Some(token)).map(Ok),
                Err(error) => Some(Err(error)),
            })?;
            if frame.disposition != FrameDisposition::Rendered {
                return Err(Error::invalid_state(format!("The frame wasn't drawn: {:?}", frame.disposition)));
            }
            if frame.mode == RenderMode::Full {
                return Ok(());
            }
        }
    }

    /// The result of `completion`, with its value dropped.
    fn done<T: Send + 'static>(&self, completion: Result<Completion<T>, Error>) -> Result<(), MapError> {
        self.driven.wait(completion).map(drop).map_err(map_error)
    }

    /// Records whether the style load of `loaded` failed.
    fn style_loaded<T>(&mut self, loaded: Result<T, Error>) {
        self.style_error = match loaded {
            Ok(_) => None,
            Err(error) if stopped(&error) => panic!("{}", error.message),
            Err(error) => Some(error.message),
        };
    }

    fn set_tile(&self, options: TileOptions) -> Result<(), MapError> {
        self.done(self.map.set_tile_options(options))
    }

    fn set_layer_property(&self, layer: &str, name: &str, value: String) -> Result<(), MapError> {
        self.done(self.map.set_style_layer_property(layer, name, value))
    }

    fn add_image(&self, name: &str, path: &str, pixel_ratio: f32, sdf: bool) -> Result<(), MapError> {
        let file = asset_path(&self.assets, &format!("local://{path}"))
            .ok_or_else(|| MapError::Failed(format!("No asset of the test has {path}")))?;
        let png = std::fs::read(&file).map_err(|e| MapError::Failed(format!("{}: {e}", file.display())))?;
        let image = mln_engine::image::decode_image(&png).map_err(|e| MapError::Failed(format!("{path}: {e}")))?;
        let image = mln_style::image::StyleImage::new(
            name.to_owned(),
            image,
            pixel_ratio,
            sdf,
            Vec::new(),
            Vec::new(),
            None,
            None,
            None,
        )
        .map_err(|e| MapError::Invalid(e.to_string()))?;
        self.done(self.map.set_style_image(image))
    }

    /// The feature state operations need the source loaded, so they render
    /// first.
    fn feature_state(&mut self, operation: &Operation) -> Result<(), MapError> {
        self.render()?;
        match operation {
            Operation::SetFeatureState { feature, state } => {
                let state = state.iter().map(|(key, value)| (key.clone(), value.clone())).collect();
                self.done(self.map.set_feature_state(&selector(feature, None), state))
            }
            Operation::GetFeatureState(feature) => self.done(self.map.feature_state(&selector(feature, None))),
            Operation::RemoveFeatureState { feature, key } => {
                self.done(self.map.remove_feature_state(&selector(feature, key.clone())))
            }
            _ => unreachable!("not a feature state operation"),
        }
    }
}

impl Drop for RuntimeMap {
    /// Lets go of the session, the map and the runtime, and waits for them,
    /// so that nothing of them is left running when the runner exits.
    fn drop(&mut self) {
        self.driven.wait_to_release(self.session.release());
        while !self.driven.work.is_finished() && self.driven.work.service().is_ok() {}
        wait_to_release(self.map.release());
        wait_to_release(self.runtime.release());
    }
}

fn engine_camera(camera: &Camera) -> mln_engine::camera::CameraOptions {
    mln_engine::camera::CameraOptions {
        center: camera.center,
        center_altitude: camera.center_altitude,
        zoom: camera.zoom,
        bearing: camera.bearing,
        pitch: camera.pitch,
        roll: camera.roll,
        fov: camera.fov,
        padding: camera.padding.map(|padding| mln_engine::geo::EdgeInsets {
            top: padding.top,
            left: padding.left,
            bottom: padding.bottom,
            right: padding.right,
        }),
        ..Default::default()
    }
}

fn selector(feature: &FeatureSelector, state_key: Option<String>) -> FeatureStateSelector {
    FeatureStateSelector {
        source_id: feature.source.clone(),
        source_layer_id: feature.source_layer.clone(),
        feature_id: feature.id.clone().map(Identifier::String),
        state_key,
    }
}

impl TestMap for RuntimeMap {
    fn reset(&mut self, options: &TestOptions, style: &str) -> Result<(), MapError> {
        watchdog::doing(Some("while resetting the map for the test"));
        self.done(self.session.clear_data())?;
        let extent = LogicalExtent { size: options.size, scale_factor: f64::from(self.pixel_ratio) };
        self.done(self.session.resize(extent))?;
        let mode = ProjectionMode::default()
            .with_axonometric(options.axonometric)
            .with_x_skew(options.x_skew)
            .with_y_skew(options.y_skew);
        self.done(self.map.set_projection_mode(mode))?;
        // A test that unclamps the center leaves the map to the next one.
        self.done(
            self.map
                .set_viewport_options(ViewportOptions { center_clamped_to_ground: Some(true), ..Default::default() }),
        )?;
        watchdog::doing(Some("while loading the test's style"));
        let loaded = self.driven.wait(self.map.set_style_json(style));
        watchdog::doing(None);
        self.style_loaded(loaded);
        Ok(())
    }

    fn default_camera(&mut self) -> Result<Camera, MapError> {
        let root = |name: &str| -> Result<Option<serde_json::Value>, MapError> {
            let json = self.driven.wait(self.map.style_root_property(name)).map_err(map_error)?;
            Ok(json.and_then(|json| serde_json::from_str(&json).ok()))
        };
        // A missing or invalid member is its default, as the style parser
        // reads it.
        let center = root("center")?
            .and_then(|value| {
                let mut error = mln_style::conversion::Error::default();
                convert::<LatLng>(&Convertible::from(&value), &mut error)
            })
            .unwrap_or_default();
        let number = |name: &str| -> Result<f64, MapError> {
            Ok(root(name)?.as_ref().and_then(serde_json::Value::as_f64).unwrap_or_default())
        };
        Ok(Camera {
            center: Some(center),
            center_altitude: Some(number("centerAltitude")?),
            zoom: Some(number("zoom")?),
            bearing: Some(number("bearing")?),
            pitch: Some(number("pitch")?),
            roll: Some(number("roll")?),
            fov: None,
            padding: None,
        })
    }

    fn apply(&mut self, operation: &Operation) -> Result<(), MapError> {
        match operation {
            Operation::Wait(duration) => {
                if let (Some(clock), Some(duration)) = (self.clock, duration) {
                    // What changed before the wait shows from now, and the
                    // wait runs on from there, as GL JS's map keeps drawing
                    // while it waits.
                    self.render()?;
                    self.clock = Some(clock + *duration);
                    mln_runtime::testing::hold_frame_clock(&self.map, clock + *duration);
                }
                self.render().map(drop)
            }
            Operation::Idle => self.render().map(drop),
            Operation::Sleep(duration) => {
                watchdog::sleep(*duration);
                Ok(())
            }
            Operation::AddImage { name, path, pixel_ratio, sdf } => self.add_image(name, path, *pixel_ratio, *sdf),
            Operation::RemoveImage(name) => match self.driven.wait(self.map.remove_style_image(name)) {
                Err(error) if error.kind != ErrorKind::NotFound => Err(map_error(error)),
                _ => Ok(()),
            },
            Operation::SetStyle(source) => {
                watchdog::doing(Some("while loading the style of a setStyle operation"));
                let loaded = match source {
                    StyleSource::Url(url) => self.driven.wait(self.map.set_style_url(url)),
                    StyleSource::Json(json) => self.driven.wait(self.map.set_style_json(json)),
                };
                watchdog::doing(None);
                self.style_loaded(loaded);
                Ok(())
            }
            Operation::Camera(camera) => {
                let update = CameraUpdate {
                    mode: CameraUpdateMode::Jump,
                    camera: engine_camera(camera),
                    ..CameraUpdate::default()
                };
                self.done(self.map.update_camera(update))
            }
            Operation::EaseTo { camera, duration } => {
                let update = CameraUpdate {
                    mode: CameraUpdateMode::Ease,
                    camera: engine_camera(camera),
                    // GL JS's easeTo eases with this curve by default.
                    animation: AnimationOptions {
                        duration: Some(*duration),
                        easing: Some(mln_style::unitbezier::UnitBezier::new(0.25, 0.1, 0.25, 1.0)),
                        ..AnimationOptions::default()
                    },
                    ..CameraUpdate::default()
                };
                self.done(self.map.update_camera(update))
            }
            Operation::SetCenterClampedToGround(clamped) => self.done(self.map.set_viewport_options(ViewportOptions {
                center_clamped_to_ground: Some(*clamped),
                ..Default::default()
            })),
            Operation::SetFilter { layer, filter } => self.set_layer_property(layer, "filter", filter.to_string()),
            Operation::SetLayerZoomRange { layer, min, max } => {
                self.set_layer_property(layer, "minzoom", min.to_string())?;
                self.set_layer_property(layer, "maxzoom", max.to_string())
            }
            Operation::SetLayerProperty { layer, name, value } => {
                self.set_layer_property(layer, name, value.to_string())
            }
            Operation::SetLight(light) => self.done(self.map.set_style_root_property("light", light.to_string())),
            Operation::SetTerrain(terrain) => {
                self.done(self.map.set_style_root_property("terrain", terrain.to_string()))
            }
            Operation::AddLayer { layer, before } => {
                self.done(self.map.add_style_layer_json(layer.to_string(), before.clone()))
            }
            Operation::RemoveLayer(id) => self.done(self.map.remove_style_layer(id)),
            Operation::AddSource { id, source } => self.done(self.map.add_style_source_json(id, source.to_string())),
            Operation::RemoveSource(id) => self.done(self.map.remove_style_source(id)),
            Operation::SetGlobalStateProperty { name, value } => {
                self.done(self.map.set_global_state_property(name, value.to_string()))
            }
            Operation::SetFeatureState { .. }
            | Operation::GetFeatureState(_)
            | Operation::RemoveFeatureState { .. } => self.feature_state(operation),
            Operation::SetTileLod(lod) => self.set_tile(match *lod {
                TileLod::MinRadius(radius) => TileOptions { lod_min_radius: Some(radius), ..Default::default() },
                TileLod::Scale(scale) => TileOptions { lod_scale: Some(scale), ..Default::default() },
                TileLod::PitchThreshold(radians) => {
                    TileOptions { lod_pitch_threshold: Some(radians.to_degrees()), ..Default::default() }
                }
                TileLod::ZoomShift(shift) => TileOptions { lod_zoom_shift: Some(shift), ..Default::default() },
                TileLod::DistanceMode(distance) => TileOptions {
                    lod_mode: Some(if distance {
                        mln_engine::tile_store::TileLodMode::Distance
                    } else {
                        mln_engine::tile_store::TileLodMode::Default
                    }),
                    ..Default::default()
                },
            }),
        }
    }

    fn render(&mut self) -> Result<PremultipliedImage, MapError> {
        if let Some(error) = &self.style_error {
            return Err(MapError::Failed(error.clone()));
        }
        let drawn = if self.clock.is_some() {
            watchdog::doing(Some("while drawing frames until the view loaded"));
            self.draw_loaded_frame()
        } else {
            watchdog::doing(Some("while drawing the still image"));
            self.driven.wait(self.map.request_still_image())
        };
        let image = drawn.and_then(|()| {
            watchdog::doing(Some("while reading back the drawn image"));
            self.driven.wait(self.session.read_texture())
        });
        watchdog::doing(None);
        image.map_err(|error| {
            let failed =
                matches!(self.session.snapshot(), Ok(snapshot) if snapshot.state == RenderSessionState::Failed);
            if stopped(&error) || failed {
                // The runner drops a map whose test panicked.
                panic!("{}", error.message);
            }
            MapError::Failed(error.message)
        })
    }

    fn tile_cover(&mut self, camera: &Camera, zoom: u8) -> Result<Vec<TileId>, MapError> {
        let bounds = self.driven.wait(self.map.lat_lng_bounds_for_camera(engine_camera(camera))).map_err(map_error)?;
        Ok(mln_engine::tile_store::tile_cover::tile_cover_bounds(&bounds, zoom)
            .into_iter()
            .map(|id| TileId { z: id.canonical.z, x: id.canonical.x, y: id.canonical.y })
            .collect())
    }

    fn padding(&mut self) -> Result<Padding, MapError> {
        let padding = self.driven.wait(self.map.camera()).map_err(map_error)?.camera.padding;
        Ok(Padding { top: padding.top, left: padding.left, bottom: padding.bottom, right: padding.right })
    }

    fn query(&mut self, query: &Query) -> Result<Vec<Feature>, MapError> {
        let filter = match &query.filter {
            Some(json) => {
                let mut error = mln_style::conversion::Error::default();
                let functions = self.map.registry().functions();
                let filter = mln_style::filter::convert_filter(&Convertible::from(json), functions, &mut error);
                Some(filter.ok_or(MapError::Invalid(error.message))?)
            }
            None => None,
        };
        let options = RenderedQueryOptions::new(query.layers.clone(), filter);
        let geometry = match query.geometry.points() {
            (point, None) => RenderedQueryGeometry::Point(point),
            (min, Some(max)) => RenderedQueryGeometry::Box { min, max },
        };
        self.driven.wait(self.session.query_rendered_features(geometry, options)).map_err(map_error)
    }

    fn dump_debug_logs(&mut self) {
        self.driven.wait_to_release(self.map.dump_debug_logs());
        self.driven.wait_to_release(self.session.dump_debug_logs());
    }
}
