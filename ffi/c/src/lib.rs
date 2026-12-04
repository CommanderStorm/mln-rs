//! The MapLibre Native C API, as a C library (`libmaplibre_native_c`, shared
//! and static). The README says who uses it and how to change it.
//!
//! The headers in `include/` define the API. `src/generated` comes
//! from them (`mise run generate:c-abi`): their types, and a stub for each
//! function this crate doesn't define, which fails with
//! `MLN_STATUS_UNSUPPORTED`. To implement a function, define it outside
//! `generated/` as `#[unsafe(no_mangle)] pub unsafe extern "C" fn` with the
//! header's signature and regenerate; the generated code then checks that
//! signature. Tests of the API go in this crate, and maplibre-native-ffi's
//! ABI suite also runs against the library (`mise run test:c-abi`).
//!
//! Each header's functions live in the module of its name. The modules the
//! headers share hold the C-only rules: `export!` bodies, `handles`, struct
//! versioning (`abi`), `buffer`s, `callback` registrations, `delivery` queues
//! and `completion`s, the event batches that handlers receive (`events`), the
//! headers' geometry values (`geo`), and the `parse_thread` that parses for
//! callers that wait.
//!
//! In the browser, the library is a wasm-bindgen package per backend (`mise
//! run c-web:build webgpu` or `gl`): its instance's exports are the raw
//! functions and its memory, and `web` holds what a JavaScript host needs beside them, such
//! as the object handles of `web.h` and the callback trampolines that
//! tools/c-abi-gen generates. Everything runs on the thread that loaded the
//! module, and nothing waits.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(not(test), warn(clippy::unreachable, clippy::print_stdout, clippy::print_stderr))]
#![expect(unsafe_code, reason = "every export takes raw pointers from C callers")]
// Whether a cast between C's types is trivial depends on the target, so
// no `expect` holds on every one.
#![allow(
    trivial_numeric_casts,
    reason = "a cast between C's types can be to the same type on one platform only: `c_char` is signed on some and unsigned on others, `c_ulong` 32 or 64 bits"
)]

#[macro_use]
mod export;

mod abi;
mod acquired_frame;
mod android;
mod base;
mod binding_support;
mod buffer;
mod callback;
mod camera;
mod completion;
#[cfg(test)]
#[cfg(backend_d3d12)]
mod d3d12_tests;
mod delivery;
mod diagnostic;
mod error;
mod events;
mod geo;
mod gesture;
mod gpu_device;
mod handles;
mod logging;
mod map;
mod offline;
mod parse_thread;
mod plugin_expression;
mod plugin_layer;
mod plugin_projection;
mod plugin_source;
#[cfg(test)]
mod plugin_tests;
mod process_exit;
mod projection;
mod query;
mod registry;
mod render_session;
mod render_target;
mod resources;
mod runtime;
mod style;
mod style_expression;
mod texture;
mod transforms;
mod url_rules;
mod web;
#[cfg(test)]
#[cfg(windows)]
mod wgl_tests;

/// Extracted engine [`mln_engine::Registry`] paired with the C registry
/// entry's keep-alive ownership (such as registered plugin source callbacks).
///
/// Keep this guard alive for as long as maps may instantiate plugin sources
/// from the registry.
#[doc(hidden)]
pub struct ExtractedRegistry(std::sync::Arc<registry::RegistryEntry>);

impl ExtractedRegistry {
    /// Returns a cloned [`std::sync::Arc`] to the engine registry.
    #[must_use]
    pub fn registry(&self) -> std::sync::Arc<mln_engine::Registry> {
        std::sync::Arc::clone(&self.0.registry)
    }
}

/// Resolves an `mln_registry` handle to its underlying engine [`mln_engine::Registry`],
/// retaining plugin source callbacks for as long as the returned guard lives.
///
/// Exposed for in-repo validation suites (`ffi/plugin-c`) that construct
/// a registry through the C plugin ABI and feed it to `tools/render-test`.
#[doc(hidden)]
#[must_use]
pub fn extract_registry(handle: u64) -> Option<ExtractedRegistry> {
    registry::resolve(handle).ok().map(ExtractedRegistry)
}

/// Registers only the MapLibre Style Spec built-ins (`mln_builtins`) on an
/// `mln_registry_builder` handle, omitting `libmaplibre_native_c`'s bundled
/// layer plugins (`org.maplibre.location-puck`).
///
/// Exposed for in-repo validation suites (`ffi/plugin-c`) that test
/// registering a bundled plugin through the C Plugin ABI (`plugin_layer.h`).
#[doc(hidden)]
pub fn register_style_spec_builtins(builder: u64) -> Result<(), String> {
    registry::register_style_spec_builtins(builder).map_err(|err| err.to_string())
}

/// The `tracing` targets of this crate's events. Each names the event that
/// `mln_c` reports it under (`mln_c::logging`).
mod log_target {
    pub(crate) const GENERAL: &str = "mln_c::general";
    pub(crate) const CRASH: &str = "mln_c::crash";
}

#[rustfmt::skip]
mod generated {
    // An allow, not an expect: which lints the generated code trips changes
    // with the headers and the build's target.
    #![allow(
        dead_code,
        non_camel_case_types,
        non_snake_case,
        non_upper_case_globals,
        unreachable_pub,
        unused_variables,
        clippy::all,
        clippy::pedantic,
        reason = "tools/c-abi-gen declares every item of the C headers, with C's names"
    )]
    pub(crate) mod abi;
    pub(crate) mod types;
    mod stubs;
    mod signatures;
    #[cfg(target_family = "wasm")]
    pub(crate) mod trampolines;
}
