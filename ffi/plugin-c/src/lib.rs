//! MapLibre Native C Plugin ABI host bindings for [`mln_plugin`].
//!
//! Register any [`mln_plugin::LayerPlugin`], [`mln_plugin::SourcePlugin`],
//! [`mln_plugin::ExpressionPlugin`], or [`mln_plugin::ProjectionPlugin`]
//! against `libmaplibre_native_c` through [`RegistryBuilder`]. This crate has
//! zero normal dependencies on `mln_engine`, `mln_style`, `mln_gfx`, or
//! `mln_c`.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(not(test), warn(clippy::unreachable, clippy::print_stdout, clippy::print_stderr))]
#![expect(unsafe_code, reason = "FFI wrappers over the MapLibre Native C Plugin ABI")]

mod convert;
pub mod expression;
mod extension;
mod layer;
mod program;
mod projection;
pub mod registry;
pub mod source;
pub mod sys;

pub use expression::{invalidate_expression_functions, invalidate_expression_functions_with_completion};
pub use mln_plugin;
pub use registry::{Registry, RegistryBuilder};
pub use source::{
    clear_source_tiles, clear_source_tiles_with_completion, invalidate_source_region,
    invalidate_source_region_with_completion, invalidate_source_tile, invalidate_source_tile_with_completion,
    register_source_type_with_queue,
};

/// Returns the current monotonic clock timestamp in nanoseconds on the same
/// epoch as plugin [`mln_plugin::FrameInfo::time_point_ns`].
#[must_use]
pub fn clock_now_ns() -> i64 {
    // SAFETY: `mln_plugin_get_time_point_ns` has no preconditions.
    unsafe { sys::mln_plugin_get_time_point_ns() }
}
