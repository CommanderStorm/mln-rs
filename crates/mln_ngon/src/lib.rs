//! The `org.maplibre.ngon` layer plugin: a layer of a geometry source that
//! draws a regular polygon, of 3 to 360 corners, at each of its points.
//!
//! Built solely on [`mln_plugin`], [`NgonPlugin`] registers identically on an
//! in-process `mln_engine::RegistryBuilder` (`add_layer_plugin`) and on a C
//! Plugin ABI host (`mln_plugin_c::RegistryBuilder::register_layer`).

#![forbid(unsafe_code)]

mod glsl;
mod layer;
mod msl;
mod program;
mod wgsl;

pub use layer::{LAYER_TYPE, NgonInstance, NgonPlugin, NgonTileResources};
