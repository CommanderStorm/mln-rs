//! The map side of tile workers in other Web Workers: `mln_engine`'s
//! `WorkerInstances` over a `MessagePort` to each, whose other end a Web
//! Worker serves with [`tile_worker::serve`](super::tile_worker::serve).
//!
//! A request goes as its bytes, transferred. A batch of replies comes back
//! as an array, each reply an array of `Uint8Array`s: its bytes, then its
//! payloads (pixels, vertices, indices), which the map takes as they are
//! (`mln_wire::host_bytes`). A Web Worker whose instance panicked sends
//! `{fatal: message}` instead: its jobs are lost, and a new Web Worker takes
//! its place if the map side can start one.

use std::rc::Rc;
use std::sync::Arc;

use mln_engine::Registry;
use mln_engine::worker::worker_codec::{Encoded, RemoteWorkers, ReplySink, WorkerInstances};
use mln_wire::host_bytes::HostBytes;
use mln_wire::payload::Payload;
use parking_lot::Mutex;
use wasm_bindgen::prelude::*;

type PortWithHandle = (web_sys::MessagePort, Option<Rc<WorkerHandle>>);
type RespawnFn = Box<dyn Fn(usize) -> Option<PortWithHandle>>;

/// Tile workers in the Web Workers at the other end of `ports` (at least
/// one), which listen to their ports once a renderer takes the workers.
/// Their jobs name `registry`'s registrations, so each Web Worker must serve
/// with a registry filled by the same calls. `on_fatal(instance, message)`
/// is called when an instance panicked. `respawn(instance)` gives a port to
/// a new Web Worker in place of a lost one, if it can.
pub fn workers(
    ports: Vec<web_sys::MessagePort>,
    registry: Arc<Registry>,
    on_fatal: impl Fn(usize, JsValue) + 'static,
    respawn: impl Fn(usize) -> Option<web_sys::MessagePort> + 'static,
) -> RemoteWorkers {
    workers_with_handles(ports.into_iter().map(|port| (port, None)).collect(), registry, on_fatal, move |instance| {
        respawn(instance).map(|port| (port, None))
    })
}

fn workers_with_handles(
    ports: Vec<PortWithHandle>,
    registry: Arc<Registry>,
    on_fatal: impl Fn(usize, JsValue) + 'static,
    respawn: impl Fn(usize) -> Option<PortWithHandle> + 'static,
) -> RemoteWorkers {
    RemoteWorkers::new(registry, move |sink| {
        let handlers = Rc::new(Handlers { sink, on_fatal: Box::new(on_fatal) });
        Box::new(PortInstances::new(ports, handlers, Box::new(respawn)))
    })
}

/// What a map side sends a port to disconnect it: the Web Worker drops the
/// port's tile workers.
const DISCONNECT: JsValue = JsValue::NULL;

/// What the ports' messages go to.
struct Handlers {
    sink: ReplySink,
    on_fatal: Box<dyn Fn(usize, JsValue)>,
}

/// Tile worker instances behind `MessagePort`s, instance `i` behind port `i`.
/// Dropping it disconnects them.
struct PortInstances {
    ports: Vec<Port>,
    handlers: Rc<Handlers>,
    respawn: RespawnFn,
}

/// A port, the listener that takes its messages, and an optional handle to the
/// pool worker serving it so retired workers terminate once their ports drop.
struct Port {
    port: web_sys::MessagePort,
    _listener: Closure<dyn FnMut(web_sys::MessageEvent)>,
    _worker: Option<Rc<WorkerHandle>>,
}

impl Port {
    /// Listens to `port`, as instance `instance`.
    fn new(
        instance: usize,
        port: web_sys::MessagePort,
        worker: Option<Rc<WorkerHandle>>,
        handlers: &Rc<Handlers>,
    ) -> Port {
        let handlers = Rc::clone(handlers);
        let listener = Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |event: web_sys::MessageEvent| {
            let data = event.data();
            match data.dyn_into::<js_sys::Array>() {
                Ok(batch) => {
                    for reply in batch.iter() {
                        handlers.sink.send(instance, decode(&reply.unchecked_into()));
                    }
                }
                Err(data) => {
                    let message = js_sys::Reflect::get(&data, &JsValue::from_str("fatal")).unwrap_or(data);
                    (handlers.on_fatal)(instance, message);
                    handlers.sink.lost(instance);
                }
            }
        });
        port.set_onmessage(Some(listener.as_ref().unchecked_ref()));
        Port { port, _listener: listener, _worker: worker }
    }

    fn disconnect(&self) {
        self.port.set_onmessage(None);
        let _ = self.port.post_message(&DISCONNECT);
        self.port.close();
    }
}

impl PortInstances {
    fn new(ports: Vec<PortWithHandle>, handlers: Rc<Handlers>, respawn: RespawnFn) -> PortInstances {
        let ports = ports
            .into_iter()
            .enumerate()
            .map(|(instance, (port, worker))| Port::new(instance, port, worker, &handlers))
            .collect();
        PortInstances { ports, handlers, respawn }
    }
}

/// A reply as a Web Worker sends it.
fn decode(reply: &js_sys::Array) -> Encoded {
    let mut parts = reply.iter().map(js_sys::Uint8Array::from);
    let bytes = parts.next().map(|bytes| bytes.to_vec()).unwrap_or_default();
    let payloads = parts.map(|part| Payload::Host(HostBytes::new(part))).collect();
    Encoded { bytes, payloads }
}

impl WorkerInstances for PortInstances {
    fn count(&self) -> usize {
        self.ports.len()
    }

    fn post(&mut self, instance: usize, request: Vec<u8>) {
        let bytes = js_sys::Uint8Array::from(&request[..]);
        let transfer = js_sys::Array::of1(&bytes.buffer());
        if let Err(error) = self.ports[instance].port.post_message_with_transferable(&bytes, &transfer) {
            web_sys::console::error_2(&JsValue::from_str("posting to a tile worker failed:"), &error);
        }
    }

    fn replace(&mut self, instance: usize) -> bool {
        let Some((port, worker)) = (self.respawn)(instance) else {
            return false;
        };
        self.ports[instance].disconnect();
        self.ports[instance] = Port::new(instance, port, worker, &self.handlers);
        true
    }
}

impl Drop for PortInstances {
    fn drop(&mut self) {
        for port in &self.ports {
            port.disconnect();
        }
    }
}

/// A Web Worker (or message target) owned by a pool generation. Calls
/// `terminate()` when the last pool and map port referencing it drop.
struct WorkerHandle(JsValue);

impl Drop for WorkerHandle {
    fn drop(&mut self) {
        if let Ok(terminate) = js_sys::Reflect::get(&self.0, &JsValue::from_str("terminate"))
            && let Ok(terminate) = terminate.dyn_into::<js_sys::Function>()
        {
            let _ = terminate.call0(&self.0);
        }
    }
}

/// One generation of the pool's Web Workers, with the `spawn` function that
/// started them. Reconfiguring drops the pool's reference; connected maps keep
/// the group alive until they disconnect, then its workers terminate.
struct WorkerGroup {
    spawn: js_sys::Function,
    workers: Mutex<Vec<Rc<WorkerHandle>>>,
}

impl WorkerGroup {
    fn respawn(&self, instance: usize) -> Result<(web_sys::MessagePort, Rc<WorkerHandle>), String> {
        let worker = Rc::new(WorkerHandle(start_one(&self.spawn)?));
        let port = port_to(&worker.0)?;
        let old = {
            let mut workers = self.workers.lock();
            workers.get_mut(instance).map(|slot| std::mem::replace(slot, Rc::clone(&worker)))
        };
        drop(old);
        Ok((port, worker))
    }
}

/// How this instance starts its tile workers' Web Workers.
#[derive(Default)]
struct Pool {
    /// How many to start; by default one fewer than the browser's logical
    /// processors, from one to four.
    count: Option<usize>,
    /// `spawn()` returns a new Web Worker (or what posts to one).
    spawn: Option<js_sys::Function>,
    /// The active generation of Web Workers, once a map side connected.
    workers: Option<Rc<WorkerGroup>>,
}

thread_local! {
    #[expect(clippy::disallowed_types, reason = "thread-local !Send Web Worker pool on single-threaded wasm32")]
    static POOL: std::cell::RefCell<Pool> = std::cell::RefCell::new(Pool::default());
}

/// Sets how this instance starts its tile workers' Web Workers: `count` of
/// them (by default one fewer than the browser's logical processors, from one
/// to four), each from `spawn()`, which returns a Web Worker. Without a
/// `spawn`, none start, and each map side loads its tiles on the instance's
/// thread. Reconfiguring retires any active pool; its workers keep serving
/// already-connected maps and terminate once those maps disconnect. Each Web
/// Worker gets a message `{module, port}` for each map side that connects:
/// `module` the instance's `WebAssembly.Module`, which it instantiates with
/// the first, and `port` to serve with the module's `mlnWebServeTileWorker`
/// export, which calls [`tile_worker::serve`](super::tile_worker::serve).
#[wasm_bindgen::prelude::wasm_bindgen(js_name = mlnWebConfigureTileWorkers)]
pub fn configure(count: Option<u32>, spawn: Option<js_sys::Function>) {
    let retired = with_pool(|pool| {
        pool.count = count.map(|count| count as usize);
        pool.spawn = spawn;
        pool.workers.take()
    });
    drop(retired);
}

fn with_pool<R>(f: impl FnOnce(&mut Pool) -> R) -> R {
    POOL.with(|pool| f(&mut pool.borrow_mut()))
}

fn default_count() -> usize {
    let navigator = js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("navigator")).ok();
    let processors = navigator
        .and_then(|navigator| js_sys::Reflect::get(&navigator, &JsValue::from_str("hardwareConcurrency")).ok())
        .and_then(|count| count.as_f64())
        .unwrap_or(2.0) as usize;
    processors.saturating_sub(1).clamp(1, 4)
}

fn start(count: Option<usize>, spawn: Option<js_sys::Function>) -> Result<WorkerGroup, String> {
    let count = count.unwrap_or_else(default_count);
    if count == 0 {
        return Err("the instance was configured with no tile workers".to_owned());
    }
    let Some(spawn) = spawn else {
        return Err("no tile worker spawn was set (`mlnWebConfigureTileWorkers`)".to_owned());
    };
    let workers =
        (0..count).map(|_| Ok(Rc::new(WorkerHandle(start_one(&spawn)?)))).collect::<Result<Vec<_>, String>>()?;
    Ok(WorkerGroup { spawn, workers: Mutex::new(workers) })
}

fn start_one(spawn: &js_sys::Function) -> Result<JsValue, String> {
    spawn.call0(&JsValue::NULL).map_err(|error| format!("spawn() threw {error:?}"))
}

/// A port to `worker` for a new map side.
fn port_to(worker: &JsValue) -> Result<web_sys::MessagePort, String> {
    let channel = web_sys::MessageChannel::new().map_err(|error| format!("{error:?}"))?;
    let message = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&message, &JsValue::from_str("module"), &wasm_bindgen::module());
    let _ = js_sys::Reflect::set(&message, &JsValue::from_str("port"), &channel.port2());
    let post: js_sys::Function = js_sys::Reflect::get(worker, &JsValue::from_str("postMessage"))
        .map_err(|error| format!("{error:?}"))?
        .unchecked_into();
    post.call2(worker, &message, &js_sys::Array::of1(&channel.port2()))
        .map_err(|error| format!("posting to a tile worker failed: {error:?}"))?;
    Ok(channel.port1())
}

/// Connects a new map side to the configured Web Worker pool, starting a pool
/// generation on the first connection after [`configure`].
pub(crate) fn connect_workers(
    registry: Arc<Registry>,
    on_fatal: impl Fn(usize, JsValue) + 'static,
    on_respawn_error: impl Fn(usize, String) + 'static,
) -> Result<RemoteWorkers, String> {
    let (existing, count, spawn) =
        with_pool(|pool| (pool.workers.as_ref().map(Rc::clone), pool.count, pool.spawn.clone()));
    let (group, created) = match existing {
        Some(group) => (group, false),
        None => (Rc::new(start(count, spawn)?), true),
    };
    let workers = group.workers.lock().clone();
    let ports = workers
        .into_iter()
        .map(|worker| Ok((port_to(&worker.0)?, Some(worker))))
        .collect::<Result<Vec<_>, String>>()?;
    if created {
        let replaced = with_pool(|pool| pool.workers.replace(Rc::clone(&group)));
        drop(replaced);
    }
    let respawn = move |instance: usize| match group.respawn(instance) {
        Ok((port, worker)) => Some((port, Some(worker))),
        Err(error) => {
            on_respawn_error(instance, error);
            None
        }
    };
    Ok(workers_with_handles(ports, registry, on_fatal, respawn))
}
