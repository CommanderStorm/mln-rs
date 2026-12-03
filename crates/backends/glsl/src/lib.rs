//! The GLSL of the Vulkan and D3D12 backends, and naga's front end for it:
//! each backend writes the module naga parses as its own shading language.
//!
//! A program's GLSL ([`GlslSource`](mln_gfx::shaders::source::GlslSource))
//! is Vulkan GLSL, written for naga's GLSL front end
//! ([`Module::parse`]). Its clip space is y-up, as naga's IR is: a back end
//! for a y-down clip space flips Y. A program's declarations, what each stage
//! reads of its buffers, textures and attributes, come from the program
//! ([`compose`]), and each stage starts with the engine's prelude.
//!
//! The descriptor sets ([`layout`]) are the global uniform buffers, a layer's
//! buffers, a drawable's uniform buffers with the vertex buffers its shader
//! reads as storage buffers, and a drawable's textures. The renderer's buffer
//! ids are packed: a layer's uniform buffer can have the id of another layer's
//! storage buffer, so a buffer's binding follows from its id and from whether
//! it is a storage buffer.
//!
//! The crate is empty on Apple platforms other than macOS and in the browser
//! build.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(not(test), warn(clippy::unreachable, clippy::print_stdout, clippy::print_stderr))]
#![cfg_attr(
    any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"),
    expect(rustdoc::broken_intra_doc_links, reason = "the crate docs link to items that these targets compile out")
)]
#![cfg(not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm")))]

mod declarations;
mod front_end;
pub mod layout;
/// The engine's GLSL helpers.
#[rustfmt::skip]
mod prelude;
mod program;
#[cfg(any(test, feature = "variants"))]
pub mod variants;

pub use front_end::{Module, ResourceUse, naga_stage};
pub use mln_gfx::shaders::program::Stage;
pub use program::compose;

#[cfg(test)]
mod tests;
