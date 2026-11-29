//! `test/src/mln/test/fixture_log_observer.hpp`'s `FixtureLog`, over
//! `tracing` and for the calling thread.

use std::fmt;
use std::sync::Arc;

use parking_lot::Mutex;
use tracing::Level;
use tracing::subscriber::DefaultGuard;
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::{Layer, Registry};

/// A caught record: its level, target and message, and whether a `count`
/// matched it.
type Records = Arc<Mutex<Vec<((Level, String, String), bool)>>>;

/// Keeps the `message` field of an event.
#[derive(Default)]
struct Message(String);

impl tracing::field::Visit for Message {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}");
        }
    }
}

/// Collects the library's events.
struct Catcher(Records);

impl<S: tracing::Subscriber + for<'a> LookupSpan<'a>> Layer<S> for Catcher {
    fn on_event(&self, event: &tracing::Event<'_>, _cx: Context<'_, S>) {
        let metadata = event.metadata();
        if !metadata.target().starts_with("mln_") || *metadata.level() > Level::INFO {
            return;
        }
        let mut message = Message::default();
        event.record(&mut message);
        self.0.lock().push(((*metadata.level(), metadata.target().to_owned(), message.0), false));
    }
}

/// Captures the calling thread's log records while it lives.
pub(crate) struct FixtureLog {
    records: Records,
    _guard: DefaultGuard,
}

impl FixtureLog {
    pub(crate) fn new() -> Self {
        let records = Records::default();
        let guard = tracing::subscriber::set_default(Registry::default().with(Catcher(Arc::clone(&records))));
        FixtureLog { records, _guard: guard }
    }

    /// Counts the matching records, and marks them checked.
    pub(crate) fn count(&self, level: Level, target: &str, msg: &str) -> usize {
        let mut count = 0;
        for ((l, t, m), checked) in self.records.lock().iter_mut() {
            if *l == level && t == target && m == msg {
                *checked = true;
                count += 1;
            }
        }
        count
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.records.lock().is_empty()
    }
}
