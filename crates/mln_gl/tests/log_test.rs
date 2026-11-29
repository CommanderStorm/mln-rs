#![cfg(not(target_arch = "wasm32"))]

// A library device logs the platform it is on, as maplibre-native-ffi's
// graphics devices do, and the process's first context logs the GPU, as C++'s
// does. A test binary of its own, since a context of any other test would
// have logged the GPU first.

use std::fmt::{self, Write as _};
use std::sync::Arc;

use mln_gfx::RendererBackend as _;
use mln_gfx::gpu::Gpu as _;
use mln_gl::{Device, DeviceOptions, RendererBackend};
use parking_lot::Mutex;
use tracing::field::{Field, Visit};
use tracing_subscriber::layer::{Context, SubscriberExt as _};
use tracing_subscriber::{Layer, registry};

/// A record that the test subscriber caught: its level, target and rendered line.
type Caught = (tracing::Level, String, String);

/// Collects the events of one crate.
struct Catcher {
    krate: &'static str,
    records: Arc<Mutex<Vec<Caught>>>,
}

impl<S: tracing::Subscriber> Layer<S> for Catcher {
    fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
        let metadata = event.metadata();
        if metadata.target().split("::").next() != Some(self.krate) {
            return;
        }
        let mut line = Line::default();
        event.record(&mut line);
        self.records.lock().push((*metadata.level(), metadata.target().to_owned(), line.message + &line.fields));
    }
}

/// An event's message, followed by its other fields as ` name=value`, as the
/// C API's log callback renders them.
#[derive(Default)]
struct Line {
    message: String,
    fields: String,
}

impl Visit for Line {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.record_debug(field, &format_args!("{value}"));
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            self.message = format!("{value:?}");
        } else {
            let _ = write!(self.fields, " {}={value:?}", field.name());
        }
    }
}

/// Runs `f` and returns its result with the events of `krate` that it
/// logged on this thread.
fn capture<T>(krate: &'static str, f: impl FnOnce() -> T) -> (T, Vec<Caught>) {
    let records = Arc::new(Mutex::new(Vec::new()));
    let guard = tracing::subscriber::set_default(registry().with(Catcher { krate, records: Arc::clone(&records) }));
    let result = f();
    drop(guard);
    let records = std::mem::take(&mut *records.lock());
    (result, records)
}

/// What a library device logs, by the platform it is on.
const PLATFORMS: [&str; 3] = [
    "graphics device uses an EGL platform platform=surfaceless",
    "graphics device uses an EGL platform platform=default",
    "graphics device uses WGL",
];

/// A library device, or none where there is no EGL or WGL to make one with,
/// as on macOS: the test is skipped there, unless `MLN_RENDER_BACKEND` asks
/// for OpenGL (`gl` or `gl-desktop`).
fn device(options: DeviceOptions) -> Option<Device> {
    match Device::with_options(options) {
        Ok(device) => Some(device),
        Err(error) if std::env::var("MLN_RENDER_BACKEND").is_ok_and(|backend| backend.starts_with("gl")) => {
            panic!("{error}")
        }
        Err(error) => {
            eprintln!("skipped: {error}");
            None
        }
    }
}

#[test]
fn each_device_logs_its_platform_and_the_first_context_its_gpu() {
    let (devices, records) = capture("mln_gl", || {
        let share_group = device(DeviceOptions::default())?;
        let mut devices = vec![share_group];
        // WGL makes no single context.
        if !cfg!(windows) {
            devices.push(
                Device::with_options(DeviceOptions { single_context: true, ..DeviceOptions::default() }).unwrap(),
            );
        }
        let mut renderer = String::new();
        for device in &devices {
            // A scope alone logs nothing; the first flush logs the GPU.
            let mut backend = RendererBackend::new(device).unwrap();
            drop(backend.gpu());
            backend.gpu().flush(true).unwrap();
            renderer = backend.renderer_name();
        }
        Some((devices.len(), renderer))
    });
    let Some((devices, renderer)) = devices else { return };

    let platform = records.first().map(|record| record.2.clone()).unwrap_or_default();
    assert!(PLATFORMS.contains(&platform.as_str()), "{records:?}");
    let mut expected = vec![(tracing::Level::INFO, "mln_gl::render".to_owned(), platform); devices];
    expected.push((tracing::Level::INFO, "mln_gl::general".to_owned(), format!("GPU identified renderer={renderer}")));
    assert_eq!(records, expected);
}
