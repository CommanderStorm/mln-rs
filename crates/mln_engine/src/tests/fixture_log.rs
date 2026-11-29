//! `test/src/mln/test/fixture_log_observer.hpp`'s `FixtureLog`, over the
//! `tracing` crate and for the calling thread.

use std::sync::Arc;

use parking_lot::Mutex;
use tracing::field::{Field, Visit};
use tracing::subscriber::DefaultGuard;
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::{Context, SubscriberExt as _};

/// A caught record: its level, target and message, and whether a `count`
/// matched it.
type Records = Arc<Mutex<Vec<((Level, String, String), bool)>>>;

/// Keeps an event's `message` field.
struct Message(String);

impl Visit for Message {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}");
        }
    }
}

/// Keeps the library's records of Info and above.
struct Catcher(Records);

impl<S: Subscriber> Layer<S> for Catcher {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let meta = event.metadata();
        if !meta.target().starts_with("mln_") || *meta.level() > Level::INFO {
            return;
        }
        let mut message = Message(String::new());
        event.record(&mut message);
        self.0.lock().push(((*meta.level(), meta.target().to_owned(), message.0), false));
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
        let subscriber = tracing_subscriber::registry().with(Catcher(Arc::clone(&records)));
        FixtureLog { records, _guard: tracing::subscriber::set_default(subscriber) }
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

    /// The number of records no `count` matched.
    pub(crate) fn unchecked_count(&self) -> usize {
        self.records.lock().iter().filter(|(_, checked)| !checked).count()
    }
}
