//! Custom planar CRS projection plugins for `mln-rs`, implemented solely
//! against [`mln_plugin`].
//!
//! Register any of these plugins either in-process via
//! `mln_engine::RegistryBuilder::add_projection_plugin` (native and Wasm) or
//! over the MapLibre Native C Plugin ABI via
//! `mln_plugin_c::RegistryBuilder::register_projection`.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(not(test), warn(clippy::unreachable, clippy::print_stdout, clippy::print_stderr))]
#![forbid(unsafe_code)]

mod epsg3413;
mod epsg4326;
mod planar;

pub use epsg3413::{EPSG_3413_NAME, Epsg3413Plugin};
pub use epsg4326::{EPSG_4326_NAME, Epsg4326Plugin};
pub use planar::{PLANAR_NAME, PlanarPlugin};
