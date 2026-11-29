use std::fmt::{self, Write as _};
use std::sync::Arc;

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

#[test]
fn a_device_logs_its_gpu() {
    let (device, records) = capture("mln_vulkan", super::device);
    let Some(device) = device else {
        return;
    };

    let name = device.shared.properties().device_name_as_c_str().unwrap().to_string_lossy().into_owned();
    // The validation layer's warnings aside.
    let records: Vec<_> = records.into_iter().filter(|(level, ..)| *level == tracing::Level::INFO).collect();
    assert_eq!(
        records,
        [(
            tracing::Level::INFO,
            "mln_vulkan::render".to_owned(),
            format!("graphics device uses a Vulkan physical device device={name}")
        )]
    );
}
