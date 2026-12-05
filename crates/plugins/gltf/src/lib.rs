#![forbid(unsafe_code)]
//! The `org.maplibre.gltf` layer plugin for `mln-rs`.
//!
//! Renders binary glTF 2.0 (`.glb`) 3D models at point features of a geometry
//! source using `mln_plugin`'s draw resource decoding, GPU instancing, style
//! directional lighting, 3D depth volume rendering, terrain standing, and globe
//! projection.

mod glb;
mod glsl;
mod layer;
mod msl;
mod program;
mod wgsl;
mod wire;

pub use layer::{GltfInstance, GltfPlugin, GltfTileResources, LAYER_TYPE};
