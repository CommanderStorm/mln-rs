//! The browser build of mln-rs: the libraries built for
//! wasm32-unknown-unknown (no atomics) and driven from JavaScript through
//! wasm-bindgen. The page loads one wasm module, and Web Workers instantiate
//! it, each instance with its own memory:
//!
//! - In the map's Web Worker, `WebMap` (map.rs): a runtime (`mln_runtime`)
//!   and its map, whose render session presents to the page's canvas, an
//!   `OffscreenCanvas`, with the browser's WebGPU, or its WebGL2 in the
//!   `webgl` build. The runtime's and the session's work runs in the slices
//!   of `mln_runtime::web::pump`, and the page's animation frames demand frames.
//! - In each tile worker's Web Worker, `mln_runtime::web`'s tile worker side
//!   (`serve_tile_worker`): a `TileWorkerHost`, which runs the tiles' jobs:
//!   layouts, and raster and raster-dem tiles' image decodes. The session's
//!   renderer sends them only bytes, over a `MessageChannel` between the two
//!   Web Workers. Both sides make their registry with `registry`.
//! - In the map's Web Worker again, once a style declares font faces: the
//!   shaper module (`crates/mln_web_shaper`), which shapes and rasterizes them
//!   (`mln_runtime::web::shaper`). Only the map's Web Worker loads it, and maps
//!   without font faces never do.
//!
//! The page's thread runs no wasm: it only starts the Web Workers and
//! forwards to the map's.
//!
//! An instance has no threads, so the instance's work runs in the slices of
//! its pump (`mln_runtime::web::pump`) when its Web Worker's event loop runs
//! them.
//!
//! web/main.ts, web/map-worker.ts and web/tile-worker.ts are the page's side.

#![cfg(target_arch = "wasm32")]

mod gpu_check;
mod map;

use std::sync::Arc;

pub use map::{WebMap, set_preloads};
use mln_runtime::registry::{Registry, RegistryBuilder, register_builtins};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record as SpanRecord};
use tracing::{Event, Level, Metadata, Subscriber};
use tracing_log::NormalizeEvent as _;
use wasm_bindgen::prelude::*;

/// Runs when an instance starts, in each Web Worker, before any map
/// exists.
#[wasm_bindgen(start)]
fn start() {
    // The Web Worker's script reads a panic's message from `mlnPanic`.
    mln_runtime::web::set_panic_hook();
    if tracing::subscriber::set_global_default(ConsoleLog).is_ok() {
        let _ = tracing_log::LogTracer::init_with_filter(tracing_log::log::LevelFilter::Info);
    }
}

/// The registrations of the map's runtime and of the tile workers, which
/// must agree: the built-ins, and EPSG:3413, which the catalog's Arctic style
/// draws in.
fn registry() -> Arc<Registry> {
    let mut builder = RegistryBuilder::new();
    register_builtins(&mut builder).expect("the built-ins register into no registrations");
    builder
        .add_projection(mln_example_projections::epsg3413())
        .expect("EPSG:3413 registers once, under a name with a colon");
    builder.build()
}

/// Runs tile workers for the map side at the other end of `port`, until it
/// disconnects. web/tile-worker.ts calls it for each port that a map's Web
/// Worker sends it.
#[wasm_bindgen(js_name = mlnWebServeTileWorker)]
pub fn serve_tile_worker(port: &web_sys::MessagePort) {
    mln_runtime::web::tile_worker::serve(port, registry());
}

/// Panics with `message`. Only check/check.mjs calls it (the page's `panic`
/// parameter), to test that a panic stops the page.
#[wasm_bindgen]
pub fn panic_for_check(message: &str) {
    panic!("{message}");
}

/// The library's events, and wgpu's `log` records, go to the console. A
/// hand-written subscriber keeps tracing-subscriber out of the Wasm.
struct ConsoleLog;

impl Subscriber for ConsoleLog {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        *metadata.level() <= Level::INFO
    }

    fn event(&self, event: &Event<'_>) {
        // A `log` record's metadata names `log` as its target.
        let normalized = event.normalized_metadata();
        let metadata = normalized.as_ref().unwrap_or_else(|| event.metadata());
        let mut message = Message(String::new());
        event.record(&mut message);
        let line = JsValue::from_str(&format!("[{}] {}", metadata.target(), message.0));
        match *metadata.level() {
            Level::ERROR => web_sys::console::error_1(&line),
            Level::WARN => web_sys::console::warn_1(&line),
            _ => web_sys::console::log_1(&line),
        }
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &SpanRecord<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

/// An event's message followed by each other field as ` name=value`. The
/// fields `tracing-log` adds to a `log` record, named `log.`, are its
/// metadata, and are left out.
struct Message(String);

impl Message {
    fn field(&mut self, field: &Field, value: impl std::fmt::Display) {
        use std::fmt::Write as _;
        if field.name() != "message" && !field.name().starts_with("log.") {
            let _ = write!(self.0, " {}={value}", field.name());
        }
    }
}

impl Visit for Message {
    fn record_i64(&mut self, field: &Field, value: i64) {
        self.field(field, value);
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.field(field, value);
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        self.field(field, value);
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.field(field, value);
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.0.insert_str(0, value);
        } else {
            self.field(field, value);
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0.insert_str(0, &format!("{value:?}"));
        } else {
            self.field(field, format_args!("{value:?}"));
        }
    }
}

fn js_error(message: impl std::fmt::Display) -> JsValue {
    js_sys::Error::new(&message.to_string()).into()
}
