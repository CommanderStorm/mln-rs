// Ported gtests: test/sprite/sprite_parser.test.cpp.

mod sprite_parser;

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

use parking_lot::Mutex;
use tracing::field::{Field, Visit};
use tracing::subscriber::DefaultGuard;
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::{Context, SubscriberExt as _};

/// A path of the C++ repository, in the copy of its files these tests read
/// (testdata/).
pub(crate) fn cpp_path(relative: &str) -> PathBuf {
    std::path::Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("testdata").join(relative)
}

pub(crate) fn read_file(relative: &str) -> Vec<u8> {
    let path = cpp_path(relative);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

type Records = Arc<Mutex<Vec<((Level, String, String), bool)>>>;

/// Renders an event as its message followed by each other field as
/// ` name=value`.
#[derive(Default)]
struct Message {
    message: String,
    fields: String,
}

impl Message {
    fn line(self) -> String {
        self.message + &self.fields
    }
}

impl Visit for Message {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.message = format!("{value:?}");
        } else {
            let _ = write!(self.fields, " {}={value:?}", field.name());
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = value.to_owned();
        } else {
            let _ = write!(self.fields, " {}={value}", field.name());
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
        let mut message = Message::default();
        event.record(&mut message);
        self.0.lock().push(((*meta.level(), meta.target().to_owned(), message.line()), false));
    }
}

/// Captures the log records of the calling thread while it lives.
pub(crate) struct FixtureLog {
    messages: Records,
    _guard: DefaultGuard,
}

impl FixtureLog {
    pub(crate) fn new() -> Self {
        let messages = Records::default();
        let subscriber = tracing_subscriber::registry().with(Catcher(Arc::clone(&messages)));
        FixtureLog { messages, _guard: tracing::subscriber::set_default(subscriber) }
    }

    pub(crate) fn count(&self, level: Level, target: &str, msg: &str) -> usize {
        let mut count = 0;
        for (m, checked) in self.messages.lock().iter_mut() {
            if !*checked && m.0 == level && m.1 == target && m.2 == msg {
                *checked = true;
                count += 1;
            }
        }
        count
    }

    pub(crate) fn unchecked_count(&self) -> usize {
        self.messages.lock().iter().filter(|(_, checked)| !checked).count()
    }
}
