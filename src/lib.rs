//! A MapLibre map renderer written in Rust.
//!
//! The root holds the thread-safe handles of `mln_runtime`: a [`Runtime`]
//! and its [`Map`]s, whose commands run on the runtime's thread and report
//! through a [`Completion`], and the [`RenderSession`]s that draw them.
//!
//! The library crates of <https://github.com/maplibre/mln-rs> are re-exported
//! here under their crate names: `mln_rs::mln_engine`, `mln_rs::mln_style`,
//! `mln_rs::mln_builtins`, and so on. They are published as the `mln-rs-*`
//! packages, which only exist for this crate. The tile worker codec's
//! encoding (`mln_wire`) is internal to mln-rs: [`layer`] re-exports only
//! what a layer type's buckets implement, the `Wire` trait and its derive,
//! with its `Reader` and `Writer`.
//!
//! The library logs through `tracing` and installs no subscriber: install
//! one, such as `tracing-subscriber`'s, to read its events. An event's target
//! is `<crate>::<event>`, where the event says what logged it, as the C API's
//! log events do: `mln_style::parse_style`, `mln_engine::database`,
//! `mln_vulkan::render`. The offline database's errors carry their SQLite or
//! I/O error code in a `code` field. An event is a static message plus named
//! fields, such as `source_id` or `error`, for a subscriber to filter and
//! format. wgpu and naga log through `log`; a
//! subscriber reads their records with `tracing-log`'s `LogTracer`.
//!
//! A crate that adds a custom layer writes a [`mln_plugin::LayerPlugin`] and
//! registers it in the [`RegistryBuilder`](mln_engine::RegistryBuilder) of the
//! map's [`Registry`](mln_engine::Registry) via
//! [`RegistryBuilder::add_layer_plugin`](mln_engine::RegistryBuilder::add_layer_plugin)
//! ([`Runtime::with_registry`]). Lower-level engine-internal layer and source
//! contracts live in [`layer`] and [`source`].
//!
//! GeoJSON is the `geojson` crate's and feature geometry is `geo_types`'.
//! Both crates are re-exported.
//!
//! Each backend is a feature, which re-exports its crate: `metal`
//! (`mln_mtl`), `vulkan` (`mln_vulkan`), `d3d12` (`mln_d3d12`), `gl`
//! (`mln_gl`) and `webgpu` (`mln_webgpu`). All but `webgpu` are on by
//! default; natively, wgpu renders through the same APIs as the others, so
//! turn it on to share a wgpu device or surface with the map.
//!
//! The Vulkan and D3D12 backends keep what they compile, pipelines and DXIL,
//! in a cache directory of the user's, so that the next process doesn't
//! compile it again. [`mln_gfx::disk_cache::set_directory`] moves the
//! directory or turns the cache off; Android and `OpenHarmony` have none
//! until the app sets one.
//!
//! The `sqlite-cache` feature, on by default, gives a native runtime its cache
//! database: the ambient cache, offline regions and `mbtiles://` sources.
//! An app links one `sqlite3`, so with this feature the app's own `rusqlite`,
//! if it has one, must accept a version that mln-rs accepts too. An app that
//! doesn't need the cache database can turn the feature off and keep the
//! backends it uses:
//!
//! ```sh
//! cargo add mln-rs --no-default-features --features metal,vulkan,d3d12,gl
//! ```
//!
//! Without it, [`RuntimeOptions::cache_path`] and [`Runtime::offline`] fail
//! with `ErrorKind::Unsupported`, as in the browser build, which leaves
//! caching to the browser. Add the `memory-cache` feature to keep an ambient
//! cache in memory instead: [`Runtime::set_maximum_ambient_cache_size`] and
//! [`Runtime::run_cache_database_operation`] then work on it. Without either
//! feature they fail with `ErrorKind::Unsupported` too. With both features,
//! SQLite is used and `memory-cache` has no effect.
//!
//! ```sh
//! cargo add mln-rs --no-default-features \
//!     --features metal,vulkan,d3d12,gl,memory-cache
//! ```

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(not(test), warn(clippy::unreachable, clippy::print_stdout, clippy::print_stderr))]

pub use geo_types;
pub use geojson;
pub use glam;
pub mod layer;
pub use mln_builtins;
/// Empty except on Windows.
#[cfg(feature = "d3d12")]
pub use mln_d3d12;
pub use mln_engine;
pub use mln_gfx;
#[cfg(feature = "gl")]
pub use mln_gl;
/// Empty except on Apple platforms.
#[cfg(feature = "metal")]
pub use mln_mtl;
pub use mln_plugin;
// Every runtime type is at the root, so the root can't miss one that a
// root type's methods take or return.
pub use mln_runtime::{self, *};
pub use mln_style;
/// Empty on Apple platforms and in the browser build.
#[cfg(feature = "vulkan")]
pub use mln_vulkan;
#[cfg(feature = "webgpu")]
pub use mln_webgpu;
pub mod source;
