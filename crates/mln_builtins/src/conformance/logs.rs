//! The events that a backend logs through `tracing`, for its tests of what
//! it logs.

use std::fmt::{self, Write as _};
use std::sync::Arc;

use parking_lot::Mutex;
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, SubscriberExt as _};
use tracing_subscriber::{Layer, registry};

/// An event that [`capture`] caught: its level, its target, and its
/// message followed by each other field as ` name=value`.
pub type Caught = (Level, String, String);

/// Collects the events of one crate.
struct Catcher {
    krate: &'static str,
    caught: Arc<Mutex<Vec<Caught>>>,
}

impl<S: Subscriber> Layer<S> for Catcher {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let metadata = event.metadata();
        if metadata.target().split("::").next() != Some(self.krate) {
            return;
        }
        let mut line = Line::default();
        event.record(&mut line);
        self.caught.lock().push((
            *metadata.level(),
            metadata.target().to_owned(),
            format!("{}{}", line.message, line.fields),
        ));
    }
}

/// An event's message, and its other fields as ` name=value`.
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

/// Runs `f` and returns its result with the events that it logged on this
/// thread under the targets of the crate `krate`, such as `"mln_mtl"`.
pub fn capture<T>(krate: &'static str, f: impl FnOnce() -> T) -> (T, Vec<Caught>) {
    let caught = Arc::new(Mutex::new(Vec::new()));
    let guard = tracing::subscriber::set_default(registry().with(Catcher { krate, caught: Arc::clone(&caught) }));
    let result = f();
    drop(guard);
    let caught = std::mem::take(&mut *caught.lock());
    (result, caught)
}
