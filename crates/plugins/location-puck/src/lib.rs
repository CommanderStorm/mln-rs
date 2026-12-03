//! The `org.maplibre.location-puck` layer plugin: a layer without a source that
//! draws a device's location at one geographic position, with a puck, its
//! heading arrow and sector, its accuracy circle and a shadow.
//!
//! Built solely on [`mln_plugin`], [`LocationPuckPlugin`] registers identically
//! on an in-process `mln_engine::RegistryBuilder` (`add_layer_plugin`) and on a
//! C Plugin ABI host (`mln_plugin_c::RegistryBuilder::register_layer`).

#![forbid(unsafe_code)]
#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(not(test), warn(clippy::unreachable, clippy::print_stdout, clippy::print_stderr))]

mod anchor;
mod glsl;
mod layer;
mod msl;
mod parts;
mod program;
mod wgsl;

pub use layer::{LAYER_TYPE, LocationPuckInstance, LocationPuckPlugin};
