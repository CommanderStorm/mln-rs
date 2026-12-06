//! Thread-safe handles over mln-rs's maps, which mirror
//! the C API (`mln-rs-c`) one to one.
//!
//! A [`Runtime`] owns a thread, and the file sources, cache and offline
//! regions of its maps. Each [`Map`] lives on its runtime's thread, and its
//! handle sends commands there: they run in the order sent, across the
//! runtime and all its maps, and report through a [`Completion`]. A map
//! publishes a [`MapSnapshot`] after each command, which any thread reads
//! without waiting, and the events of the runtime and its maps reach one
//! handler in batches. A [`RenderSession`] that [`Map::attach`] creates
//! draws a map's frames offscreen or onto a surface, on a thread of its own,
//! or on the host's graphics thread through its [`DriverWork`].
//!
//! The synchronous, single-thread core that these handles drive is
//! `mln_engine::map`'s; [`Map::with_core`] runs a closure on it.
//!
//! Sessions render with the backends of the crate's features: `metal`,
//! `vulkan`, `d3d12` and `gl`, on by default, and `webgpu`, each where its
//! platform has it. A session's [`Device`] picks its backend.
//!
//! In the browser (wasm32-unknown-unknown, without threads), a runtime's
//! thread and its sessions' are the one that made the runtime: their work
//! runs in short tasks on that thread's event loop (`web::pump`),
//! never inside the call that sent it, and nothing blocks. Sessions present
//! to a canvas (`Surface::web_canvas`) with the browser's WebGPU or WebGL2,
//! and put their tiles' workers in Web Workers.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(not(test), warn(clippy::unreachable, clippy::print_stdout, clippy::print_stderr))]

#[cfg(not(any(feature = "webgpu", has_metal, has_vulkan, has_d3d12, feature = "gl")))]
compile_error!(
    "mln_runtime renders with at least one backend: enable `webgpu`, `metal`, `vulkan`, `gl` or, on Windows, `d3d12`"
);

#[cfg(all(feature = "bench", not(target_family = "wasm")))]
#[doc(hidden)]
pub mod bench;
mod camera;
mod completion;
mod event;
mod feature_state;
pub mod frame_pacer;
mod gestures;
mod map;
#[cfg(has_cache_database)]
mod offline;
#[cfg(not(has_cache_database))]
#[path = "offline_none.rs"]
mod offline;
pub mod registry;
mod render;
mod resources;
mod runtime;
mod style;
#[cfg(all(feature = "testing", not(target_family = "wasm")))]
#[doc(hidden)]
pub mod testing;
#[cfg(target_family = "wasm")]
pub mod web;

/// The `tracing` targets of this crate's events. Each names the event that
/// `mln_c` reports it under (`mln_c::logging`).
mod log_target {
    pub(crate) const GENERAL: &str = "mln_runtime::general";
    pub(crate) const CRASH: &str = "mln_runtime::crash";
    pub(crate) const RENDER: &str = "mln_runtime::render";
    pub(crate) const HTTP_REQUEST: &str = "mln_runtime::http_request";
    #[cfg(target_family = "wasm")]
    pub(crate) const GLYPH: &str = "mln_runtime::glyph";
}

pub use camera::{CameraFitArea, CameraFitUpdate, TileOptions, ViewportOptions};
pub use completion::Completion;
pub use event::{EventHandler, EventMask, EventSource, EventType, RuntimeEvent, RuntimeEventKind};
pub use feature_state::{FeatureState, FeatureStateSelector};
pub use map::{Applied, CameraQuery, CommandGroup, Map, MapId, MapOptions};
pub use mln_engine::camera::{CameraFitOptions, ClipDepthRange, FrameProjection, LogicalExtent};
pub use mln_engine::map::MapSnapshot;
pub use mln_engine::query::{RenderedQueryOptions, SourceQueryOptions};
pub use mln_engine::storage::network_status::{
    NetworkController, NetworkGuard, NetworkMode, NetworkStatus, Status as NetworkReachability,
};
pub use mln_style::error::{Error, ErrorKind};

/// Returns the process-wide [`NetworkMode`] used by runtimes created without a
/// custom [`NetworkStatus`].
#[must_use]
pub fn network_mode() -> NetworkMode {
    NetworkController::global().mode()
}

/// Sets the process-wide [`NetworkMode`] used by runtimes created without a
/// custom [`NetworkStatus`].
pub fn set_network_mode(mode: NetworkMode) {
    NetworkController::global().set_mode(mode);
}

/// Returns the current effective reachability of the process-wide network
/// controller.
#[must_use]
pub fn network_status() -> NetworkReachability {
    NetworkController::global().effective_status()
}
pub use offline::Offline;
pub use render::{
    AcquiredFrame, Adapter, AttachOptions, BackendRef, BackendType, BorrowedRing, CanvasFormat, ConsumerSync,
    DemandMode, DepthStencilFormat, DepthStencilFormats, Device, DeviceOptions, DmaBufFormat, DmaBufPlane, Driver,
    DriverWork, ExportKind, ExportKinds, ExportedImage, ExportedRing, FrameDemand, FrameDepth, FrameDisposition,
    FrameResult, FrameTexture, FrameTextureKind, FrameView, GlApi, GpuSync, LocalTarget, NativeTexture,
    PowerPreference, RenderSession, RenderSessionCapabilities, RenderSessionSnapshot, RenderSessionState, RenderTarget,
    RenderedQueryGeometry, Surface, SurfaceOverlay, SurfaceType, SyncKind, SyncKinds, Wake,
};
pub use resources::{CacheDatabaseOperation, ResourceProvider, ResourceRequest, is_managed_http_header};
pub use runtime::{Runtime, RuntimeOptions};
pub use style::{GeoJsonSourceOptions, LayerInfo, SourceInfo, SourceTiles};
