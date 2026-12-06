//! The side of a Web Worker that runs tile workers: its own wasm instance,
//! with its own memory, and a `TileWorkerHost` for each map side that
//! connected a port to it ([`tile_workers`](super::tile_workers) describes
//! the messages). A host runs a tile's job as its message arrives, one job
//! per message, so the browser's event loop runs between jobs; raster and
//! raster-dem tiles' images decode in the browser's decoder, whose answer
//! the job replies with later. A raster tile's reply carries the decoded
//! `ImageBitmap` itself, transferred.
//!
//! The JavaScript that runs the Web Worker sends `{fatal: message}` over
//! each port instead when the instance panics, which it sees as an `error`
//! event: nothing may call into the instance after that.

use std::rc::Rc;
use std::sync::Arc;

use mln_engine::Registry;
use mln_engine::worker::worker_codec::{Encoded, TileWorkerHost};
use parking_lot::Mutex;
use wasm_bindgen::prelude::*;

use super::{frames, pump};
use crate::log_target;

/// The tile workers of one port.
struct Connection {
    port: web_sys::MessagePort,
    /// Dropped before the replies it sends to.
    host: TileWorkerHost,
    /// Keeps any plugin registrations and Wasm instances backing `host`'s
    /// registry alive until this port disconnects.
    _keep_alive: Option<Arc<dyn std::any::Any + Send + Sync>>,
    replies: Arc<Mutex<Vec<Encoded>>>,
    _listener: Closure<dyn FnMut(web_sys::MessageEvent)>,
    _step: pump::Step,
}

thread_local! {
    #[expect(clippy::disallowed_types, reason = "thread-local !Send worker connections on single-threaded wasm32")]
    static CONNECTIONS: std::cell::RefCell<Vec<Rc<Connection>>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Runs tile workers for the map side at the other end of `port`, until it
/// disconnects, laying out with `registry`, which must be filled by the
/// same calls as the map side's: a job that names a registration it lacks
/// fails. Call it on the
/// instance of a Web Worker, once for each port that a map side sends it.
/// The app's module exports it as `mlnWebServeTileWorker`, which the Web
/// Worker's script calls after the module's `init`.
pub fn serve(port: &web_sys::MessagePort, registry: Arc<Registry>) {
    serve_with_keep_alive(port, registry, None);
}

/// Runs tile workers as [`serve`] does while holding `keep_alive` until the
/// port disconnects.
pub fn serve_with_keep_alive(
    port: &web_sys::MessagePort,
    registry: Arc<Registry>,
    keep_alive: Option<Arc<dyn std::any::Any + Send + Sync>>,
) {
    serve_with_cache_bytes(port, registry, keep_alive, None);
}

/// Runs tile workers as [`serve_with_keep_alive`] does with an optional
/// per-connection data cache budget in bytes. Defaults to 32 MiB.
pub fn serve_with_cache_bytes(
    port: &web_sys::MessagePort,
    registry: Arc<Registry>,
    keep_alive: Option<Arc<dyn std::any::Any + Send + Sync>>,
    data_cache_bytes: Option<u32>,
) {
    // The Web Worker's script reports a panic's message from `mlnPanic`.
    super::set_panic_hook();
    let replies = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&replies);
    // A raster tile's reply comes once the browser decoded its image,
    // outside a slice.
    let send = move |reply| {
        sink.lock().push(reply);
        pump::wake();
    };
    let host = match data_cache_bytes {
        Some(bytes) => TileWorkerHost::with_cache_bytes(registry, bytes as usize, send),
        None => TileWorkerHost::new(registry, send),
    };
    let connection = Rc::new_cyclic(|weak: &std::rc::Weak<Connection>| {
        let connection = std::rc::Weak::clone(weak);
        let listener = Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |event: web_sys::MessageEvent| {
            let Some(connection) = connection.upgrade() else { return };
            let data = event.data();
            if data.is_null() {
                connection.disconnect();
            } else {
                // A malformed request gets the reply of a frame without a
                // header: the map side then takes this instance as lost.
                let request = frames::read(&data, false).and_then(|mut frames| frames.pop());
                connection.host.handle(request.unwrap_or_default());
                pump::wake();
            }
        });
        port.set_onmessage(Some(listener.as_ref().unchecked_ref()));
        let connection = std::rc::Weak::clone(weak);
        let step = pump::add(move || {
            if let Some(connection) = connection.upgrade() {
                connection.send_replies();
            }
            true
        });
        Connection { port: port.clone(), host, _keep_alive: keep_alive, replies, _listener: listener, _step: step }
    });
    CONNECTIONS.with(|connections| connections.borrow_mut().push(connection));
}

impl Connection {
    /// Sends the replies since the last batch, their payloads transferred.
    fn send_replies(&self) {
        let replies = std::mem::take(&mut *self.replies.lock());
        if replies.is_empty() {
            return;
        }
        let transfer = js_sys::Array::new();
        let batch: js_sys::Array = replies.into_iter().map(|reply| frames::write(reply, &transfer)).collect();
        if let Err(error) = frames::post(&self.port, &batch, &transfer) {
            tracing::error!(target: log_target::GENERAL, error = ?error, "Posting tile worker replies failed");
            // The replies' jobs are lost: the map side gives them to another
            // instance once it reads that this one is.
            let _ = self.port.post_message(&js_sys::Array::of1(&frames::lost()));
        }
    }

    fn disconnect(self: Rc<Self>) {
        self.port.set_onmessage(None);
        self.port.close();
        CONNECTIONS.with(|connections| connections.borrow_mut().retain(|other| !Rc::ptr_eq(other, &self)));
    }
}
