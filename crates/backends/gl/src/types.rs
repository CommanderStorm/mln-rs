// glow names GL objects by a type per kind of object: an integer natively,
// and a key to the browser's object on WebGL2.

use glow::HasContext;

/// The GL functions of one context.
pub(crate) type Gl = glow::Context;

pub(crate) type ProgramID = <Gl as HasContext>::Program;
pub(crate) type ShaderID = <Gl as HasContext>::Shader;
pub(crate) type BufferID = <Gl as HasContext>::Buffer;
pub(crate) type TextureID = <Gl as HasContext>::Texture;
pub(crate) type SamplerID = <Gl as HasContext>::Sampler;
pub(crate) type VertexArrayID = <Gl as HasContext>::VertexArray;
pub(crate) type FramebufferID = <Gl as HasContext>::Framebuffer;
pub(crate) type UniformLocationID = <Gl as HasContext>::UniformLocation;
#[cfg(not(target_family = "wasm"))]
pub(crate) type FenceID = <Gl as HasContext>::Fence;
