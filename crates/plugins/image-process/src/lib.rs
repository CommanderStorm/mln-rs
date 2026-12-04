//! The `org.maplibre.image-process` layer plugin, and the style members that
//! route other layers' draws into shared targets for it to read
//! ([README](https://github.com/maplibre/mln-rs/tree/main/crates/plugins/image-process)).
//! [`register`] adds them to a registry (either in-process
//! `mln_engine::RegistryBuilder` or C ABI `mln_plugin_c::RegistryBuilder`).
//!
//! The members, the values they parse to, and the router that turns them
//! into the frames' shared targets and routes are in `members.rs`. An
//! image-process layer plans its operations into passes (`plan.rs`) and
//! draws each pass but the last into a scratch target of its own
//! (`layer.rs`), with its program (`program.rs`, with its text in each
//! shading language).

#![forbid(unsafe_code)]
#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(not(test), warn(clippy::unreachable, clippy::print_stdout, clippy::print_stderr))]

#[rustfmt::skip]
mod glsl;
mod layer;
mod members;
#[rustfmt::skip]
mod msl;
mod plan;
mod program;
#[rustfmt::skip]
mod wgsl;

use mln_plugin::{PluginRegistrar, Result};

pub use crate::layer::{ImageProcessInstance, ImageProcessPlugin, LAYER_TYPE};
use crate::members::{DestinationMember, ImageProcessRouter, OperationsMember, SourceMember, TargetsMember};

/// Adds to `registrar` the `org.maplibre.image-process` layer type, the style
/// members `org.maplibre:targets`, `org.maplibre:destination-target`,
/// `org.maplibre:source-target` and `org.maplibre:operations`, and the
/// router of the first two. Fails if the registrar already has a layer type or
/// a member of one of those names.
pub fn register<R: PluginRegistrar>(registrar: &mut R) -> Result<()> {
    registrar.add_member_plugin(TargetsMember)?;
    registrar.add_member_plugin(DestinationMember)?;
    registrar.add_member_plugin(SourceMember)?;
    registrar.add_member_plugin(OperationsMember)?;
    registrar.add_layer_plugin(ImageProcessPlugin::new())?;
    registrar.add_router_plugin(ImageProcessRouter)?;
    Ok(())
}
