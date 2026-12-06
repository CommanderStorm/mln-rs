use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Once};

use mln_engine::map::MapMode;
use mln_engine::storage::Response;
use mln_runtime::{
    AttachOptions, BackendType, Completion, DemandMode, Device, DeviceOptions, Error, ErrorKind, FrameDemand,
    FrameResult, Map, MapOptions, RenderSession, RenderTarget, ResourceRequest, Runtime, RuntimeEvent, RuntimeOptions,
    Wake,
};
use mln_style::size::Size;
use parking_lot::{Condvar, Mutex};

pub(crate) mod lends;
pub(crate) mod still;

pub(crate) const EMPTY_STYLE: &str = r#"{"version":8,"sources":{},"layers":[]}"#;

pub(crate) fn online_options() -> RuntimeOptions {
    RuntimeOptions { network_status: Some(Arc::new(mln_runtime::NetworkStatus::new())), ..RuntimeOptions::default() }
}

pub(crate) fn runtime() -> TestRuntime {
    TestRuntime(Runtime::new(&online_options()).unwrap())
}

/// A runtime that shuts down fully when the test ends: once every map, and
/// every render session that holds one, has let go, which a dropped handle
/// only starts. A session still freeing its GPU objects when the test binary
/// exits can call into a Vulkan layer or driver that the exit unloaded.
pub(crate) struct TestRuntime(pub(crate) Runtime);

impl std::ops::Deref for TestRuntime {
    type Target = Runtime;

    fn deref(&self) -> &Runtime {
        &self.0
    }
}

impl Drop for TestRuntime {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        loop {
            match self.0.release() {
                Ok(released) => {
                    released.wait().expect("the runtime shuts down");
                    return;
                }
                // Refused while a map, or a session holding one, hasn't
                // let go yet, which nothing reports: a test that leaks one
                // hangs here.
                Err(error) if error.message.contains("maps first") => std::thread::yield_now(),
                // Released by the test already.
                Err(_) => return,
            }
        }
    }
}

pub(crate) fn map_options() -> MapOptions {
    MapOptions {
        map: mln_engine::map::MapOptions { size: Size::new(256, 256), ..Default::default() },
        ..Default::default()
    }
}

/// A map that the runtime has built.
pub(crate) fn map(runtime: &Runtime) -> Map {
    let (map, created) = runtime.create_map(map_options()).unwrap();
    created.wait().unwrap();
    map
}

/// A style of one background of `color`, whose changes don't transition.
pub(crate) fn solid_style(color: &str) -> String {
    format!(
        r#"{{"version":8,"transition":{{"duration":0,"delay":0}},"sources":{{}},"layers":[{{"id":"bg","type":"background","paint":{{"background-color":"{color}"}}}}]}}"#
    )
}

/// A 256 by 256 map of `mode` that draws [`solid_style`]'s `color`. A
/// session that attaches sizes it to its target.
pub(crate) fn solid_map(runtime: &Runtime, mode: MapMode, color: &str) -> Map {
    let options = MapOptions {
        map: mln_engine::map::MapOptions { size: Size::new(256, 256), map_mode: mode, ..Default::default() },
        ..Default::default()
    };
    let (map, created) = runtime.create_map(options).unwrap();
    result_of(created).unwrap();
    wait(map.set_style_json(solid_style(color)));
    map
}

/// A device of `backend`, or `None` where this build or machine has none.
pub(crate) fn device_of(backend: BackendType) -> Option<Device> {
    device_with(backend, DeviceOptions::default())
}

/// A device of `backend` made with `options`, or `None` where this build or
/// machine has none.
pub(crate) fn device_with(backend: BackendType, options: DeviceOptions) -> Option<Device> {
    match Device::with_backend(backend, options) {
        Ok(device) => Some(device),
        Err(error) if error.kind == ErrorKind::Unsupported => {
            eprintln!("skipped: no {backend:?} device with {options:?}: {error}");
            None
        }
        Err(error) => panic!("a {backend:?} device with {options:?}: {error}"),
    }
}

/// The premultiplied RGBA of the center pixel of the frame that `session`
/// rendered last.
#[track_caller]
pub(crate) fn drawn_center(session: &RenderSession) -> [u8; 4] {
    still::center_pixel(&wait(session.read_texture()))
}

/// A style centered on 10° N, 20° E at zoom 12 and pitch 60, over the
/// terrain of [`serve_level_dem`]'s tiles.
pub(crate) const LEVEL_TERRAIN_STYLE: &str = r##"{"version":8,"center":[20,10],"zoom":12,"pitch":60,"terrain":{"source":"dem"},"sources":{"dem":{"type":"raster-dem","tiles":["custom://dem/{z}/{x}/{y}.png"],"maxzoom":0}},"layers":[{"id":"bg","type":"background","paint":{"background-color":"#ff0000"}}]}"##;

/// Answers every resource request of `runtime` with a DEM tile of ground
/// 1000 m high everywhere, in the Mapbox encoding:
/// (1 · 65536 + 173 · 256 + 176) · 0.1 − 10000.
pub(crate) fn serve_level_dem(runtime: &Runtime) {
    let mut dem = mln_style::bitmap::PremultipliedImage::new(Size::new(4, 4));
    for pixel in dem.data.as_chunks_mut::<4>().0 {
        pixel.copy_from_slice(&[1, 173, 176, 255]);
    }
    let dem = Arc::new(mln_engine::image::encode_png(&dem));
    wait(runtime.set_resource_provider(move |request: ResourceRequest| {
        let _ = request.respond(Response { data: Some(Arc::clone(&dem)), ..Response::default() });
    }));
}

/// A 256 by 256 still map of [`LEVEL_TERRAIN_STYLE`] on `runtime`, which
/// [`serve_level_dem`] serves, whose center the terrain doesn't clamp, so
/// it stays at sea level, and the offscreen session that draws its stills.
/// It has drawn none yet.
pub(crate) fn level_terrain_map(runtime: &Runtime) -> (Map, RenderSession) {
    let options = MapOptions {
        map: mln_engine::map::MapOptions {
            size: Size::new(256, 256),
            map_mode: MapMode::Static,
            center_clamped_to_ground: false,
            ..Default::default()
        },
        ..Default::default()
    };
    let (map, created) = runtime.create_map(options).unwrap();
    result_of(created).unwrap();
    wait(map.set_style_json(LEVEL_TERRAIN_STYLE));
    let target = RenderTarget::Offscreen { size: Size::new(256, 256), device: None };
    let (session, attached) = map.attach(target, AttachOptions::default()).unwrap();
    result_of(attached).unwrap();
    (map, session)
}

/// Waits for the result of `completion`, on any thread but the one that
/// resolves it.
#[track_caller]
pub(crate) fn result_of<T: Send + 'static>(completion: Completion<T>) -> Result<T, Error> {
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    completion.on_complete(move |result| {
        let _ = sender.send(result);
    });
    receiver.recv().expect("the completion completes")
}

/// The result of a command that was sent.
#[track_caller]
pub(crate) fn wait<T: Send + 'static>(completion: Result<Completion<T>, Error>) -> T {
    result_of(completion.unwrap()).unwrap()
}

/// The error a command that was sent completes with.
#[track_caller]
pub(crate) fn wait_err<T: Send + 'static + std::fmt::Debug>(completion: Result<Completion<T>, Error>) -> Error {
    result_of(completion.unwrap()).unwrap_err()
}

/// Waits until `done` holds, polling it between other threads' turns, for a
/// state that no event reports. It has no deadline: nextest ends a test that
/// hangs.
pub(crate) fn eventually(mut done: impl FnMut() -> bool) {
    while !done() {
        std::thread::yield_now();
    }
}

/// A count that callbacks add to and tests wait on, such as the calls of a
/// wake.
#[derive(Clone, Default)]
pub(crate) struct Count(Arc<(Mutex<usize>, Condvar)>);

impl Count {
    pub(crate) fn add(&self) {
        let (count, changed) = &*self.0;
        *count.lock() += 1;
        changed.notify_all();
    }

    pub(crate) fn get(&self) -> usize {
        *self.0.0.lock()
    }

    /// Waits until the count reaches `count`.
    pub(crate) fn wait_for(&self, count: usize) {
        let (counted, changed) = &*self.0;
        let mut counted = counted.lock();
        while *counted < count {
            changed.wait(&mut counted);
        }
    }

    /// A wake that adds to the count, after it calls `inner`.
    pub(crate) fn wake_after(&self, inner: Option<Wake>) -> Wake {
        let count = self.clone();
        Arc::new(move || {
            if let Some(inner) = &inner {
                inner();
            }
            count.add();
        })
    }

    /// A wake that adds to the count.
    pub(crate) fn wake(&self) -> Wake {
        self.wake_after(None)
    }
}

/// Waits until `done` holds, checking it again each time `count` grows: for
/// a state that only the events that `count` counts change.
pub(crate) fn until(count: &Count, mut done: impl FnMut() -> bool) {
    loop {
        let seen = count.get();
        if done() {
            return;
        }
        count.wait_for(seen + 1);
    }
}

/// A render session whose frame wake counts its calls, so that a test can
/// wait for its frame results.
pub(crate) struct Session {
    pub(crate) session: RenderSession,
    /// The calls of the frame wake.
    pub(crate) frame_wakes: Count,
    /// The token of the next frame that [`next_frame`](Self::next_frame)
    /// demands, above those that tests pick.
    next_token: AtomicU64,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session").field("session", &self.session).finish_non_exhaustive()
    }
}

impl std::ops::Deref for Session {
    type Target = RenderSession;

    fn deref(&self) -> &RenderSession {
        &self.session
    }
}

impl Session {
    /// Attaches a session to `map` as [`Map::attach`] does, whose frame wake
    /// counts its calls after it calls the one of `options`.
    pub(crate) fn attach(
        map: &Map,
        target: RenderTarget,
        mut options: AttachOptions,
    ) -> Result<(Session, Completion<()>), Error> {
        let frame_wakes = Count::default();
        options.frame_wake = Some(frame_wakes.wake_after(options.frame_wake.take()));
        let (session, attached) = map.attach(target, options)?;
        Ok((Session { session, frame_wakes, next_token: AtomicU64::new(1 << 32) }, attached))
    }

    /// Waits until the session has `count` frame results, and takes them,
    /// and any that came with them.
    #[track_caller]
    pub(crate) fn take_results(&self, count: usize) -> Vec<FrameResult> {
        let mut results = Vec::new();
        until(&self.frame_wakes, || {
            results.extend(self.drain_frame_results().unwrap());
            results.len() >= count
        });
        results
    }

    /// Waits for the session's next frame result, and takes it, which must
    /// be the only one.
    #[track_caller]
    pub(crate) fn take_one(&self) -> FrameResult {
        let mut results = self.take_results(1);
        assert_eq!(1, results.len(), "{results:?}");
        results.swap_remove(0)
    }

    /// Demands a frame in `mode` with `token`, and waits for its result,
    /// taking the results before it.
    #[track_caller]
    pub(crate) fn frame(&self, mode: DemandMode, token: u64) -> FrameResult {
        self.demand_frame(FrameDemand::new(mode, token)).unwrap();
        let mut results = Vec::new();
        until(&self.frame_wakes, || {
            results.extend(self.drain_frame_results().unwrap());
            results.iter().any(|result| result.token == Some(token))
        });
        results.into_iter().find(|result| result.token == Some(token)).unwrap()
    }

    /// Demands a frame in `mode`, with a token of the session's own, and
    /// waits for its result.
    #[track_caller]
    pub(crate) fn next_frame(&self, mode: DemandMode) -> FrameResult {
        self.frame(mode, self.next_token.fetch_add(1, Ordering::Relaxed))
    }

    /// Demands frames until `done` takes the result of one: the first in
    /// `mode`, then one for each update of the map.
    #[track_caller]
    pub(crate) fn frames_from<T>(&self, mut mode: DemandMode, mut done: impl FnMut(FrameResult) -> Option<T>) -> T {
        loop {
            if let Some(value) = done(self.next_frame(mode)) {
                return value;
            }
            mode = DemandMode::WaitForUpdate;
        }
    }

    /// [`frames_from`](Self::frames_from), starting with a frame drawn even
    /// if nothing changed: for a map whose last frame may have shown
    /// everything already.
    #[track_caller]
    pub(crate) fn frames_until<T>(&self, done: impl FnMut(FrameResult) -> Option<T>) -> T {
        self.frames_from(DemandMode::Force, done)
    }

    /// Draws frames, as [`frames_until`](Self::frames_until) does, until one
    /// shows everything loaded with nothing left to animate. Returns that
    /// frame's result.
    #[track_caller]
    pub(crate) fn settle(&self) -> FrameResult {
        self.settle_from(DemandMode::Force)
    }

    /// [`settle`](Self::settle), starting with a frame in `mode`.
    #[track_caller]
    pub(crate) fn settle_from(&self, mode: DemandMode) -> FrameResult {
        self.frames_from(mode, |result| {
            (result.mode == mln_engine::RenderMode::Full && !result.needs_repaint).then_some(result)
        })
    }
}

/// The warnings logged so far in the test's process, from any thread, each
/// its message followed by ` name=value` for each of its fields; the first
/// call makes the test binary's subscriber record them. Tests that share a
/// process, as `cargo test` runs them, see each other's.
pub(crate) fn warnings() -> Vec<String> {
    static WARNINGS: Mutex<Vec<String>> = Mutex::new(Vec::new());
    /// An event's message and fields, as one line.
    #[derive(Default)]
    struct Line {
        message: String,
        fields: String,
    }
    impl tracing::field::Visit for Line {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            if field.name() == "message" {
                self.message = format!("{value:?}");
            } else {
                let _ = write!(self.fields, " {}={value:?}", field.name());
            }
        }

        fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
            if field.name() == "message" {
                value.clone_into(&mut self.message);
            } else {
                let _ = write!(self.fields, " {}={value}", field.name());
            }
        }
    }
    struct Warnings;
    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Warnings {
        fn on_event(&self, event: &tracing::Event<'_>, _cx: tracing_subscriber::layer::Context<'_, S>) {
            if *event.metadata().level() <= tracing::Level::WARN {
                let mut line = Line::default();
                event.record(&mut line);
                WARNINGS.lock().push(format!("{}{}", line.message, line.fields));
            }
        }
    }
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        use tracing_subscriber::layer::SubscriberExt;
        tracing::subscriber::set_global_default(tracing_subscriber::registry().with(Warnings))
            .expect("the test has no other subscriber");
    });
    WARNINGS.lock().clone()
}

/// The events that a runtime's handler received.
#[derive(Clone, Default)]
pub(crate) struct EventLog {
    shared: Arc<(Mutex<Vec<RuntimeEvent>>, Condvar)>,
}

impl EventLog {
    /// Sets the runtime's handler to one that records into the log.
    pub(crate) fn install(runtime: &Runtime) -> EventLog {
        let log = EventLog::default();
        let recorder = log.clone();
        wait(runtime.set_event_handler(move |events| recorder.push(events)));
        log
    }

    pub(crate) fn push(&self, events: &[RuntimeEvent]) {
        let (events_so_far, changed) = &*self.shared;
        events_so_far.lock().extend_from_slice(events);
        changed.notify_all();
    }

    pub(crate) fn events(&self) -> Vec<RuntimeEvent> {
        self.shared.0.lock().clone()
    }

    /// Waits until the events hold an event that `wanted` accepts, and
    /// returns it.
    pub(crate) fn wait_for(&self, mut wanted: impl FnMut(&RuntimeEvent) -> bool) -> RuntimeEvent {
        let mut found = None;
        self.wait_until(|events| {
            found = events.iter().find(|event| wanted(event)).cloned();
            found.is_some()
        });
        found.unwrap()
    }

    /// Waits until `done` holds for the events so far.
    pub(crate) fn wait_until(&self, mut done: impl FnMut(&[RuntimeEvent]) -> bool) {
        let (events, changed) = &*self.shared;
        let mut events = events.lock();
        while !done(&events) {
            changed.wait(&mut events);
        }
    }
}

/// A directory that is deleted when it drops.
pub(crate) struct TempDir(PathBuf);

impl TempDir {
    pub(crate) fn new() -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("mln-runtime-test-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    pub(crate) fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Loads the system's EGL library, or `MLN_EGL_LIBRARY` / `libEGL.dylib` on
/// macOS.
#[cfg(all(has_gl_device, unix))]
#[expect(unsafe_code, reason = "loading EGL through khronos-egl is FFI")]
pub(crate) fn load_egl() -> Option<khronos_egl::DynamicInstance<khronos_egl::EGL1_4>> {
    type Egl = khronos_egl::DynamicInstance<khronos_egl::EGL1_4>;
    #[cfg(target_os = "macos")]
    {
        if let Some(path) = std::env::var_os("MLN_EGL_LIBRARY").filter(|path| !path.is_empty()) {
            // SAFETY: loading the caller-named EGL library.
            return unsafe { Egl::load_required_from_filename(&path) }.ok();
        }
        // SAFETY: loading ANGLE's `libEGL.dylib`.
        unsafe { Egl::load_required_from_filename("libEGL.dylib") }.ok()
    }
    #[cfg(not(target_os = "macos"))]
    {
        // SAFETY: loading the system's EGL.
        unsafe { Egl::load_required() }.ok()
    }
}

/// Opens the test host's EGL display: ANGLE Metal on macOS, Mesa's
/// surfaceless platform elsewhere, falling back to the default display.
#[cfg(all(feature = "gl", any(target_os = "linux", target_os = "macos")))]
#[expect(unsafe_code, reason = "opening an EGL platform display is FFI")]
pub(crate) fn open_egl_display(
    egl: &khronos_egl::DynamicInstance<khronos_egl::EGL1_4>,
) -> Option<khronos_egl::Display> {
    use khronos_egl as egl;

    // SAFETY: the default native display is valid on every platform.
    unsafe {
        let platform_display = match egl.upcast::<egl::EGL1_5>() {
            #[cfg(target_os = "macos")]
            Some(egl15) => {
                const PLATFORM_ANGLE_ANGLE: egl::Enum = 0x3202;
                const PLATFORM_ANGLE_TYPE_ANGLE: egl::Attrib = 0x3203;
                const PLATFORM_ANGLE_TYPE_METAL_ANGLE: egl::Attrib = 0x3489;
                const PLATFORM_ANGLE_DEVICE_TYPE_ANGLE: egl::Attrib = 0x3209;
                const PLATFORM_ANGLE_DEVICE_TYPE_HARDWARE_ANGLE: egl::Attrib = 0x320A;
                egl15
                    .get_platform_display(
                        PLATFORM_ANGLE_ANGLE,
                        egl::DEFAULT_DISPLAY,
                        &[
                            PLATFORM_ANGLE_TYPE_ANGLE,
                            PLATFORM_ANGLE_TYPE_METAL_ANGLE,
                            PLATFORM_ANGLE_DEVICE_TYPE_ANGLE,
                            PLATFORM_ANGLE_DEVICE_TYPE_HARDWARE_ANGLE,
                            egl::ATTRIB_NONE,
                        ],
                    )
                    .ok()
            }
            #[cfg(not(target_os = "macos"))]
            Some(egl15) => {
                const PLATFORM_SURFACELESS_MESA: egl::Enum = 0x31DD;
                egl15.get_platform_display(PLATFORM_SURFACELESS_MESA, egl::DEFAULT_DISPLAY, &[egl::ATTRIB_NONE]).ok()
            }
            None => None,
        };
        platform_display.or_else(|| egl.get_display(egl::DEFAULT_DISPLAY))
    }
}
