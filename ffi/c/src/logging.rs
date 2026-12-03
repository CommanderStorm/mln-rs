//! `logging.h`: the process's log records, sent to a host's callback.
//!
//! The library logs through `tracing`. This module installs the process's
//! subscriber, [`Bridge`], which forwards events to the host's handler: on the
//! thread that logged them, or, for the severities of the async mask, on a log
//! thread of its own, in the order they were logged. An event that no handler
//! takes, or whose severity the handler's platform severities name, goes to
//! the platform's log. wgpu and naga log through `log`, whose records
//! `tracing-log` turns into events.
//!
//! A library crate names an event's kind in its target, as
//! `<crate>::<event>`: `mln_style::parse_style` is
//! `MLN_LOG_EVENT_PARSE_STYLE` (see [`EVENTS`]). Other targets are general,
//! but wgpu's and naga's, which are about the graphics API. An event's `code`
//! field, such as an SQLite result code, is its code. The message the host
//! receives is the event's message followed by each other field as
//! ` name=value`.

use core::cell::Cell;
use core::fmt;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Once, mpsc};

use parking_lot::{Mutex, RwLock};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record as SpanRecord};
use tracing::{Event, Level, Metadata, Subscriber};
use tracing_log::NormalizeEvent;

use crate::abi::{self, Fields};
use crate::buffer::LentText;
use crate::callback::Registration;
use crate::error::Error;
use crate::export::ForbidReentry;
use crate::generated::abi::KNOWN_LOG_SEVERITY_FLAGS;
use crate::generated::types::{
    MLN_LOG_EVENT_CRASH, MLN_LOG_EVENT_DATABASE, MLN_LOG_EVENT_GENERAL, MLN_LOG_EVENT_GLYPH,
    MLN_LOG_EVENT_GRAPHICS_BACKEND, MLN_LOG_EVENT_HTTP_REQUEST, MLN_LOG_EVENT_IMAGE, MLN_LOG_EVENT_PARSE_STYLE,
    MLN_LOG_EVENT_PARSE_TILE, MLN_LOG_EVENT_RENDER, MLN_LOG_EVENT_SETUP, MLN_LOG_EVENT_SPRITE, MLN_LOG_EVENT_STYLE,
    MLN_LOG_EVENT_TIMING, MLN_LOG_SEVERITY_ERROR, MLN_LOG_SEVERITY_FLAG_DEFAULT, MLN_LOG_SEVERITY_INFO,
    MLN_LOG_SEVERITY_WARNING, mln_buffer_view, mln_diagnostic, mln_log_event, mln_log_handler, mln_log_severity,
    mln_log_severity_flags, mln_status,
};

/// A log callback can't call the library: the record's thread may hold this
/// module's lock.
const REENTRY: &str = "the C API cannot be called from a log callback, wake, or release";

type Callback = unsafe extern "C" fn(*mut core::ffi::c_void, mln_log_severity, mln_log_event, i64, mln_buffer_view);

struct Handler {
    callback: Callback,
    registration: Registration,
    platform_severities: mln_log_severity_flags,
}

/// The host's handler. Calls hold it for reading, so a replacement waits for
/// the calls that are running and no call runs after it returns.
static HANDLER: RwLock<Option<Handler>> = RwLock::new(None);

/// The severities that go to the log thread.
static ASYNC_SEVERITIES: AtomicU32 = AtomicU32::new(MLN_LOG_SEVERITY_FLAG_DEFAULT);

thread_local! {
    /// Whether this thread is in a log callback, where a record that the
    /// host's code logs goes to the platform's log instead.
    static IN_CALLBACK: Cell<bool> = const { Cell::new(false) };
}

/// The events that the library's targets name: each target's name for it,
/// its value, and its name in the platform's log.
const EVENTS: [(&str, mln_log_event, &str); 14] = [
    ("general", MLN_LOG_EVENT_GENERAL, "General"),
    ("setup", MLN_LOG_EVENT_SETUP, "Setup"),
    ("parse_style", MLN_LOG_EVENT_PARSE_STYLE, "ParseStyle"),
    ("parse_tile", MLN_LOG_EVENT_PARSE_TILE, "ParseTile"),
    ("render", MLN_LOG_EVENT_RENDER, "Render"),
    ("style", MLN_LOG_EVENT_STYLE, "Style"),
    ("database", MLN_LOG_EVENT_DATABASE, "Database"),
    ("http_request", MLN_LOG_EVENT_HTTP_REQUEST, "HttpRequest"),
    ("sprite", MLN_LOG_EVENT_SPRITE, "Sprite"),
    ("image", MLN_LOG_EVENT_IMAGE, "Image"),
    ("graphics_backend", MLN_LOG_EVENT_GRAPHICS_BACKEND, "GraphicsBackend"),
    ("crash", MLN_LOG_EVENT_CRASH, "Crash"),
    ("glyph", MLN_LOG_EVENT_GLYPH, "Glyph"),
    ("timing", MLN_LOG_EVENT_TIMING, "Timing"),
];

/// One record, as the log thread carries it.
struct Record {
    severity: mln_log_severity,
    event: mln_log_event,
    code: i64,
    message: String,
}

/// The severity of an event of `level`; debug events have none, and go to
/// the platform's log only.
fn severity(level: Level) -> Option<mln_log_severity> {
    match level {
        Level::ERROR => Some(MLN_LOG_SEVERITY_ERROR),
        Level::WARN => Some(MLN_LOG_SEVERITY_WARNING),
        Level::INFO => Some(MLN_LOG_SEVERITY_INFO),
        Level::DEBUG | Level::TRACE => None,
    }
}

/// The severity's bit in a set of severities.
fn flag(severity: mln_log_severity) -> mln_log_severity_flags {
    1 << severity
}

/// Sends `record` to the host's handler, if there is one.
fn deliver(record: &Record) {
    let handler = HANDLER.read();
    let Some(handler) = &*handler else { return };
    let callback = handler.callback;
    let _forbid = ForbidReentry::enter(REENTRY);
    let previous = IN_CALLBACK.replace(true);
    let message = LentText::new(&record.message);
    let Record { severity, event, code, .. } = *record;
    // A record that the handler's released queue refuses is dropped.
    let _ = handler.registration.deliver(move |user_data| {
        // SAFETY: the host's callback, with its user data and a message that
        // lives until it returns.
        unsafe { callback(user_data.get(), severity, event, code, message.view()) };
    });
    IN_CALLBACK.set(previous);
}

/// The log thread's queue, once it has started.
static LOG_THREAD: Mutex<Option<mpsc::Sender<Record>>> = Mutex::new(None);

/// Sends `record` to the log thread, or returns it when the thread can't
/// start.
fn deliver_later(record: Record) -> Result<(), Record> {
    // The browser's instance has no other thread.
    if cfg!(target_family = "wasm") {
        return Err(record);
    }
    let mut thread = LOG_THREAD.lock();
    if thread.is_none() {
        let (sender, receiver) = mpsc::channel::<Record>();
        let started = mln_engine::exec::thread::builder("mln-log")
            .spawn(move || receiver.into_iter().for_each(|record| deliver(&record)));
        if started.is_err() {
            return Err(record);
        }
        *thread = Some(sender);
    }
    match &*thread {
        Some(sender) => sender.send(record).map_err(|mpsc::SendError(record)| record),
        None => Err(record),
    }
}

/// Hands a record to the host's handler, if there is one, now or on the log
/// thread. Returns whether the record stays out of the platform's log.
fn forward(severity: mln_log_severity, event: mln_log_event, code: i64, message: &str) -> bool {
    if IN_CALLBACK.get() {
        return false;
    }
    let platform = {
        let handler = HANDLER.read();
        match &*handler {
            Some(handler) => handler.platform_severities & flag(severity) != 0,
            None => return false,
        }
    };
    let record = Record { severity, event, code, message: message.to_owned() };
    if ASYNC_SEVERITIES.load(Ordering::Acquire) & flag(severity) != 0 {
        if let Err(record) = deliver_later(record) {
            deliver(&record);
        }
    } else {
        deliver(&record);
    }
    !platform
}

/// Writes a record to the platform's log, stderr.
#[cfg_attr(not(test), expect(clippy::print_stderr, reason = "the platform log fallback writes to stderr"))]
fn platform_record(level: Level, event: &str, code: i64, message: &str) {
    eprintln!("{}", platform_line(level, event, code, message));
}

/// A record's line in the platform's log.
fn platform_line(level: Level, event: &str, code: i64, message: &str) -> String {
    let severity = match level {
        Level::ERROR => "ERROR",
        Level::WARN => "WARNING",
        Level::INFO => "INFO",
        Level::DEBUG | Level::TRACE => "DEBUG",
    };
    let thread = std::thread::current();
    let thread = thread.name().unwrap_or_default();
    let code = if code >= 0 { format!("({code})") } else { String::new() };
    let separator = if message.is_empty() { "" } else { ": " };
    format!("[{severity}] {{{thread}}}[{event}]{code}{separator}{message}")
}

/// The process's subscriber: it hands events to the host's handler, or to
/// the platform's log. It has no spans.
///
/// It takes the library's own events at every severity but debug, which it
/// prints in debug builds only, and other crates' warnings and errors: what
/// wgpu and naga log below that is detail about the graphics API that C hosts
/// haven't asked for.
struct Bridge;

/// The most detailed level of the library's own events.
const LIBRARY_LEVEL: Level = if cfg!(debug_assertions) { Level::DEBUG } else { Level::INFO };

impl Subscriber for Bridge {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        let floor = if library_crate(metadata.target()).is_some() { LIBRARY_LEVEL } else { Level::WARN };
        *metadata.level() <= floor
    }

    fn max_level_hint(&self) -> Option<tracing::level_filters::LevelFilter> {
        Some(LIBRARY_LEVEL.into())
    }

    fn event(&self, event: &Event<'_>) {
        // A `log` record's metadata names `log` as its target; the normalized
        // metadata has the record's own.
        let normalized = event.normalized_metadata();
        let metadata = normalized.as_ref().unwrap_or_else(|| event.metadata());
        if !self.enabled(metadata) {
            return;
        }
        let (kind, name) = self::event(metadata.target());
        let mut fields = EventFields::default();
        event.record(&mut fields);
        let level = *metadata.level();
        let (code, message) = fields.text();
        if severity(level).is_some_and(|severity| forward(severity, kind, code, &message)) {
            return;
        }
        platform_record(level, name, code, &message);
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &SpanRecord<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

/// An event's message, which is the event's message and then each other field
/// as ` name=value`, and its `code` field.
///
/// The fields `tracing-log` adds to a `log` record's event, which are named
/// `log.`, are the record's metadata, and are left out.
struct EventFields {
    message: String,
    code: i64,
    /// The ` name=value` text of the fields other than the message and the
    /// code, in the order the event lists them.
    fields: String,
}

impl Default for EventFields {
    fn default() -> Self {
        EventFields { message: String::new(), code: -1, fields: String::new() }
    }
}

impl EventFields {
    /// The text that goes to the host's callback and the platform's log.
    fn text(mut self) -> (i64, String) {
        self.message.push_str(&self.fields);
        (self.code, self.message)
    }

    /// Adds `field` with `value`, as Display or Debug text.
    fn push(&mut self, field: &Field, value: impl fmt::Display) {
        use fmt::Write;
        let name = field.name();
        if name != "code" && !name.starts_with("log.") {
            let _ = write!(self.fields, " {name}={value}");
        }
    }
}

impl Visit for EventFields {
    fn record_i64(&mut self, field: &Field, value: i64) {
        if field.name() == "code" {
            self.code = value;
        } else {
            self.push(field, value);
        }
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        if field.name() == "code" {
            self.code = i64::try_from(value).unwrap_or(i64::MAX);
        } else {
            self.push(field, value);
        }
    }

    fn record_i128(&mut self, field: &Field, value: i128) {
        self.push(field, value);
    }

    fn record_u128(&mut self, field: &Field, value: u128) {
        self.push(field, value);
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        self.push(field, value);
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.push(field, value);
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            value.clone_into(&mut self.message);
        } else {
            self.push(field, value);
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            self.message = format!("{value:?}");
        } else {
            self.push(field, format_args!("{value:?}"));
        }
    }
}

/// The rest of `target` after its crate's name, if the crate is one of the
/// library's.
fn library_crate(target: &str) -> Option<&str> {
    let (krate, rest) = target.split_once("::").unwrap_or((target, ""));
    krate.starts_with("mln_").then_some(rest)
}

/// The event kind that `target` names, and its name in the platform's log.
fn event(target: &str) -> (mln_log_event, &'static str) {
    let name = match library_crate(target) {
        Some(event) => event,
        None if target.starts_with("wgpu") || target.starts_with("naga") => "graphics_backend",
        None => "general",
    };
    let (_, event, name) = EVENTS.iter().find(|(known, ..)| *known == name).unwrap_or(&EVENTS[0]);
    (*event, name)
}

/// Makes [`Bridge`] the process's subscriber, and `log`'s records its events,
/// once, before the library first logs: when an entry point first runs. A Rust
/// program that links the library and installed a subscriber of its own keeps
/// it, and reads the library's events there.
pub(crate) fn install_logger() {
    static LOGGER: Once = Once::new();
    LOGGER.call_once(|| {
        if tracing::subscriber::set_global_default(Bridge).is_ok() {
            // Only wgpu's and naga's warnings and errors reach the handler.
            let _ = tracing_log::LogTracer::init_with_filter(tracing_log::log::LevelFilter::Warn);
        }
    });
}

/// Replaces the handler, and releases the one it replaces as a log callback's
/// release runs: unable to call the library.
fn replace(handler: Option<Handler>) {
    let previous = core::mem::replace(&mut *HANDLER.write(), handler);
    let _forbid = ForbidReentry::enter(REENTRY);
    drop(previous);
}

/// `mln_log_set_callback()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_log_set_callback(
    handler: *const mln_log_handler,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        if handler.is_null() {
            return Err(Error::invalid_argument("log handler must not be null"));
        }
        // SAFETY: the caller's contract.
        let handler = unsafe { abi::read_sized(handler) }?;
        Fields::new(handler.platform_severities, KNOWN_LOG_SEVERITY_FLAGS, "log handler platform_severities")?;
        let Some(callback) = handler.callback else {
            return Err(Error::invalid_argument("log handler requires a callback"));
        };
        let registration =
            Registration::new("log handler", true, handler.user_data, handler.release_user_data, handler.queue)?;
        registration.accept();
        // Before the log thread can call the host.
        crate::process_exit::watch();
        replace(Some(Handler { callback, registration, platform_severities: handler.platform_severities }));
        Ok(())
    })
}

/// `mln_log_clear_callback()`.
///
/// # Safety
///
/// `out_diagnostic` is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_log_clear_callback(out_diagnostic: *mut mln_diagnostic) -> mln_status {
    export!(out_diagnostic, {
        replace(None);
        Ok(())
    })
}

/// `mln_log_set_async_severity_mask()`.
///
/// # Safety
///
/// `out_diagnostic` is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_log_set_async_severity_mask(
    mask: mln_log_severity_flags,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        Fields::new(mask, KNOWN_LOG_SEVERITY_FLAGS, "log async severity mask")?;
        ASYNC_SEVERITIES.store(mask, Ordering::Release);
        Ok(())
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use core::ffi::c_void;
    use std::sync::Arc;
    use std::thread::ThreadId;

    use parking_lot::MutexGuard;

    use super::*;
    use crate::generated::types::{MLN_LOG_SEVERITY_FLAG_ERROR, MLN_LOG_SEVERITY_FLAG_INFO, MLN_STATUS_OK};
    use crate::gpu_device::{mln_gpu_device_create, mln_gpu_device_release};

    const NULL_DIAGNOSTIC: *mut mln_diagnostic = core::ptr::null_mut();

    /// The log state is the process's, so its tests take turns, and each
    /// restores the defaults when it ends.
    pub(crate) struct LogState(#[expect(dead_code, reason = "held for its lifetime")] MutexGuard<'static, ()>);

    impl LogState {
        pub(crate) fn take() -> Self {
            static TURN: Mutex<()> = Mutex::new(());
            Self(TURN.lock())
        }
    }

    impl Drop for LogState {
        fn drop(&mut self) {
            // SAFETY: null diagnostics.
            unsafe {
                mln_log_clear_callback(NULL_DIAGNOSTIC);
                mln_log_set_async_severity_mask(MLN_LOG_SEVERITY_FLAG_DEFAULT, NULL_DIAGNOSTIC);
            }
        }
    }

    #[derive(Clone, Debug, PartialEq)]
    pub(crate) struct Seen {
        pub(crate) severity: mln_log_severity,
        pub(crate) event: mln_log_event,
        pub(crate) code: i64,
        pub(crate) message: String,
        pub(crate) thread: ThreadId,
    }

    /// What a handler saw: the records with this test's marker.
    #[derive(Default)]
    pub(crate) struct Probe {
        marker: String,
        records: Mutex<Vec<Seen>>,
    }

    impl Probe {
        pub(crate) fn new(marker: &str) -> Arc<Self> {
            Arc::new(Self { marker: marker.to_owned(), ..Self::default() })
        }

        pub(crate) fn records(&self) -> Vec<Seen> {
            self.records.lock().clone()
        }
    }

    unsafe extern "C" fn record(
        user_data: *mut c_void,
        severity: mln_log_severity,
        event: mln_log_event,
        code: i64,
        message: mln_buffer_view,
    ) {
        // SAFETY: every test's user data is a `Probe` from `handler`.
        let probe = unsafe { &*user_data.cast::<Probe>() };
        // SAFETY: the library's message lives until the callback returns.
        let bytes = unsafe { core::slice::from_raw_parts(message.data.cast::<u8>(), message.size) };
        let message = String::from_utf8_lossy(bytes).into_owned();
        if message.contains(&probe.marker) {
            let thread = std::thread::current().id();
            probe.records.lock().push(Seen { severity, event, code, message, thread });
        }
    }

    unsafe extern "C" fn release(user_data: *mut c_void) {
        // SAFETY: the `Arc` that `handler` leaked, released once.
        drop(unsafe { Arc::from_raw(user_data.cast_const().cast::<Probe>()) });
    }

    /// A handler that records into `probe` on the logging thread.
    pub(crate) fn handler(probe: &Arc<Probe>) -> mln_log_handler {
        mln_log_handler {
            size: size_of::<mln_log_handler>() as u32,
            callback: Some(record),
            user_data: Arc::into_raw(Arc::clone(probe)).cast_mut().cast(),
            release_user_data: Some(release),
            queue: 0,
            platform_severities: 0,
        }
    }

    pub(crate) fn set(handler: &mln_log_handler) -> mln_status {
        // SAFETY: a local handler and a null diagnostic.
        unsafe { mln_log_set_callback(handler, NULL_DIAGNOSTIC) }
    }

    pub(crate) fn set_async(mask: mln_log_severity_flags) -> mln_status {
        // SAFETY: a null diagnostic.
        unsafe { mln_log_set_async_severity_mask(mask, NULL_DIAGNOSTIC) }
    }

    fn clear() -> mln_status {
        // SAFETY: a null diagnostic.
        unsafe { mln_log_clear_callback(NULL_DIAGNOSTIC) }
    }

    #[test]
    fn the_platform_severities_go_to_the_platform_log_too() {
        let _state = LogState::take();
        assert_eq!(set_async(0), MLN_STATUS_OK);
        let probe = Probe::new("platform");
        let platform = MLN_LOG_SEVERITY_FLAG_ERROR | MLN_LOG_SEVERITY_FLAG_INFO;
        assert_eq!(set(&mln_log_handler { platform_severities: platform, ..handler(&probe) }), MLN_STATUS_OK);
        // The bridge prints the records that `forward` doesn't keep out.
        let kept_out = |severity| forward(severity, MLN_LOG_EVENT_GENERAL, -1, "platform");
        assert!(!kept_out(MLN_LOG_SEVERITY_INFO));
        assert!(kept_out(MLN_LOG_SEVERITY_WARNING));
        assert!(!kept_out(MLN_LOG_SEVERITY_ERROR));
        assert_eq!(probe.records().len(), 3);
        assert_eq!(clear(), MLN_STATUS_OK);
        assert!(!kept_out(MLN_LOG_SEVERITY_WARNING));
    }

    #[test]
    fn log_records_arrive_under_the_event_their_target_names() {
        let _state = LogState::take();
        assert_eq!(set_async(0), MLN_STATUS_OK);
        let probe = Probe::new("bridge");
        assert_eq!(set(&handler(&probe)), MLN_STATUS_OK);
        tracing::info!(target: "mln_gl::render", "bridge: render");
        tracing::error!(target: "mln_gl::graphics_backend", kind = "backend", "bridge");
        tracing::warn!(target: "mln_style::parse_style", "bridge: style");
        tracing::error!(target: "mln_engine::database", code = 11, "bridge: database");
        tracing::info!(target: "mln_gl::gpu", "bridge: general");
        tracing_log::log::warn!(target: "wgpu_hal::vulkan::instance", "bridge: wgpu");
        tracing_log::log::info!(target: "wgpu_core::device", "bridge: wgpu info");
        tracing::error!(target: "other", "bridge: other");
        let here = std::thread::current().id();
        let records: Vec<_> = probe
            .records()
            .into_iter()
            .filter(|seen| seen.thread == here)
            .map(|seen| (seen.severity, seen.event, seen.code, seen.message))
            .collect();
        assert_eq!(
            records,
            [
                (MLN_LOG_SEVERITY_INFO, MLN_LOG_EVENT_RENDER, -1, "bridge: render".to_owned()),
                (MLN_LOG_SEVERITY_ERROR, MLN_LOG_EVENT_GRAPHICS_BACKEND, -1, "bridge kind=backend".to_owned()),
                (MLN_LOG_SEVERITY_WARNING, MLN_LOG_EVENT_PARSE_STYLE, -1, "bridge: style".to_owned()),
                (MLN_LOG_SEVERITY_ERROR, MLN_LOG_EVENT_DATABASE, 11, "bridge: database".to_owned()),
                (MLN_LOG_SEVERITY_INFO, MLN_LOG_EVENT_GENERAL, -1, "bridge: general".to_owned()),
                (MLN_LOG_SEVERITY_WARNING, MLN_LOG_EVENT_GRAPHICS_BACKEND, -1, "bridge: wgpu".to_owned()),
                (MLN_LOG_SEVERITY_ERROR, MLN_LOG_EVENT_GENERAL, -1, "bridge: other".to_owned()),
            ]
        );
    }

    /// The code and text that the bridge would send for each event that `log`
    /// emits under a subscriber of this kind.
    struct Rendered(Arc<Mutex<Vec<(i64, String)>>>);

    impl Subscriber for Rendered {
        fn enabled(&self, _: &Metadata<'_>) -> bool {
            true
        }

        fn new_span(&self, _: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }

        fn record(&self, _: &Id, _: &SpanRecord<'_>) {}

        fn record_follows_from(&self, _: &Id, _: &Id) {}

        fn event(&self, event: &Event<'_>) {
            let mut fields = EventFields::default();
            event.record(&mut fields);
            self.0.lock().push(fields.text());
        }

        fn enter(&self, _: &Id) {}

        fn exit(&self, _: &Id) {}
    }

    /// What the bridge renders for the events that `emit` logs.
    fn rendered(emit: impl FnOnce()) -> Vec<(i64, String)> {
        let seen = Arc::new(Mutex::new(Vec::new()));
        tracing::subscriber::with_default(Rendered(Arc::clone(&seen)), emit);
        seen.lock().clone()
    }

    #[test]
    fn an_events_fields_follow_its_message() {
        struct Shown;
        impl fmt::Display for Shown {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("displayed")
            }
        }
        impl fmt::Debug for Shown {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("Debugged")
            }
        }
        let lines = rendered(|| {
            tracing::warn!("plain");
            tracing::warn!(shown = %Shown, "display");
            tracing::warn!(shown = ?Shown, "debug");
            tracing::warn!(name = "roads", "str");
            tracing::warn!(count = 3_i32, size = 7_u64, ratio = 0.5, ok = true, "numbers");
            tracing::warn!(a = 1, b = "two", c = %Shown, "order");
        });
        let texts: Vec<_> = lines.iter().map(|(_, text)| text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "plain",
                "display shown=displayed",
                "debug shown=Debugged",
                "str name=roads",
                "numbers count=3 size=7 ratio=0.5 ok=true",
                "order a=1 b=two c=displayed",
            ]
        );
    }

    #[test]
    fn the_code_field_is_the_code_and_not_in_the_text() {
        let lines = rendered(|| {
            tracing::error!(code = 11, path = "a.db", "open failed");
            tracing::error!(code = 5_u64, "busy");
            tracing::error!("no code");
        });
        assert_eq!(
            lines,
            [(11, "open failed path=a.db".to_owned()), (5, "busy".to_owned()), (-1, "no code".to_owned())]
        );
    }

    #[test]
    fn a_log_records_metadata_stays_out_of_its_message() {
        let lines = rendered(|| {
            let record = tracing_log::log::Record::builder()
                .args(format_args!("adapter lost"))
                .level(tracing_log::log::Level::Warn)
                .target("wgpu_hal::vulkan")
                .module_path(Some("wgpu_hal::vulkan"))
                .file(Some("vulkan.rs"))
                .line(Some(3))
                .build();
            tracing_log::format_trace(&record).unwrap();
        });
        assert_eq!(lines, [(-1, "adapter lost".to_owned())]);
    }

    #[test]
    fn the_platform_log_names_the_severity_thread_event_and_code() {
        let line = std::thread::Builder::new()
            .name("logger".to_owned())
            .spawn(|| {
                [
                    platform_line(Level::ERROR, "Database", 11, "Can't open"),
                    platform_line(Level::WARN, "General", -1, ""),
                ]
            })
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(line, ["[ERROR] {logger}[Database](11): Can't open", "[WARNING] {logger}[General]"]);
    }

    #[test]
    fn every_event_has_its_own_target() {
        for (name, value, platform) in EVENTS {
            assert_eq!(event(&format!("mln_engine::{name}")), (value, platform));
        }
        assert_eq!(event("mln_engine::transform"), (MLN_LOG_EVENT_GENERAL, "General"));
        assert_eq!(event("naga::front"), (MLN_LOG_EVENT_GRAPHICS_BACKEND, "GraphicsBackend"));
    }

    #[test]
    fn a_library_device_logs_the_gpu_it_is_on() {
        let _state = LogState::take();
        assert_eq!(set_async(0), MLN_STATUS_OK);
        let probe = Probe::new("graphics device uses ");
        assert_eq!(set(&handler(&probe)), MLN_STATUS_OK);
        let mut device = 0;
        // SAFETY: null options, a local handle and a null diagnostic.
        if unsafe { mln_gpu_device_create(core::ptr::null(), &raw mut device, NULL_DIAGNOSTIC) } != MLN_STATUS_OK {
            eprintln!("skipped: no GPU device");
            return;
        }
        mln_gpu_device_release(device);
        // Other tests' devices log on their own threads.
        let here = std::thread::current().id();
        let records: Vec<_> = probe.records().into_iter().filter(|seen| seen.thread == here).collect();
        assert_eq!(records.len(), 1, "{records:?}");
        assert_eq!(
            (records[0].severity, records[0].event, records[0].code),
            (MLN_LOG_SEVERITY_INFO, MLN_LOG_EVENT_RENDER, -1)
        );
    }
}
