use std::fmt;
use std::sync::Arc;

use parking_lot::Mutex;
use tracing::field::{Field, Visit};
use tracing_subscriber::layer::{Context, SubscriberExt as _};
use tracing_subscriber::{Layer, registry};

/// A record that the test subscriber caught: its level, target and message.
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
        let mut message = Message(String::new());
        event.record(&mut message);
        self.records.lock().push((*metadata.level(), metadata.target().to_owned(), message.0));
    }
}

/// An event's `message` field.
struct Message(String);

impl Visit for Message {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}");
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
            format!("graphics device uses Vulkan physical device {name}")
        )]
    );
}
