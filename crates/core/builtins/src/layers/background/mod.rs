//! The backgrounds' programs, the blocks they read, and their text in each
//! language.

pub(crate) mod layer;
#[rustfmt::skip]
mod glsl;
#[rustfmt::skip]
mod msl;
pub(crate) mod pattern_atlas;
pub mod programs;
pub mod ubo;
mod wgsl;
