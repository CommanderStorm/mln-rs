// Each shader's GLSL reads what the program's GL ES declarations name
// (`declarations`). A uniform block binds at the id of the program's buffer
// of its block, or of the engine's (`uniform_block`). Every block a stage
// declares binds there, the projection block too: WebGL2 rejects a draw
// whose program has a block without a buffer, whether or not the shader
// reads it. A program without a projection declares no projection block.

use mln_gfx::shaders::block::UniformBlock;
use mln_gfx::shaders::layer_ubo::ProjectionUBO;
use mln_gfx::shaders::program::{BufferKind, PROJECTION, Program, Projection};
use mln_gfx::shaders::source::GlslEsSource;

use super::declarations::{self, Stage};
use super::prelude::{PRELUDE_FRAGMENT, PRELUDE_VERTEX};

/// The bytes of a uniform block that holds a window of a storage buffer's
/// elements: the most that OpenGL ES 3.0 and WebGL2 let every context's
/// blocks hold (`GL_MAX_UNIFORM_BLOCK_SIZE`).
const WINDOW_SIZE: usize = 16384;

/// How a uniform block holds a window of a storage buffer's elements, which
/// the GL buffer holds `stride` bytes apart: `len` of them, from an element
/// whose offset GL binds at.
///
/// A draw binds the window from the last multiple of `step` elements at or
/// before its element, whose offset is a multiple of the alignment GL binds
/// at, so a window binds for every `step` elements.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ElementArray {
    /// The bytes between elements, a multiple of 16, at least the element's
    /// size: the element's size, unless no window of elements that close
    /// starts at a multiple of the alignment, and then a multiple of it.
    pub(crate) stride: usize,
    /// The elements a window holds.
    pub(crate) len: usize,
    /// The elements between the windows that draws bind, at most `len`.
    pub(crate) step: usize,
}

impl ElementArray {
    /// The windows of elements of `element_size` bytes, a multiple of 16,
    /// that GL binds at multiples of `alignment` bytes. Fails for an element
    /// of another size, or one larger than a window.
    pub(crate) fn new(element_size: usize, alignment: usize) -> Result<ElementArray, String> {
        if element_size == 0 || !element_size.is_multiple_of(16) {
            return Err(format!("a storage buffer of elements of {element_size} bytes, which std140 doesn't lay out"));
        }
        let alignment = alignment.max(1);
        let spaced = element_size.next_multiple_of(alignment / gcd(alignment, 16) * 16);
        for stride in [element_size, spaced] {
            let len = WINDOW_SIZE / stride;
            // The elements between offsets that are multiples of both the
            // stride and the alignment.
            let period = alignment / gcd(alignment, stride);
            let step = len / period * period;
            if step > 0 {
                return Ok(ElementArray { stride, len, step });
            }
        }
        Err(format!("a storage buffer of elements of {element_size} bytes, larger than a uniform block"))
    }

    /// A single-element uniform block layout: each element starts at a
    /// multiple of `alignment`, and draws bind one element at a time without
    /// array indexing or index uniforms.
    pub(crate) fn single(element_size: usize, alignment: usize) -> Result<ElementArray, String> {
        if element_size == 0 || !element_size.is_multiple_of(16) {
            return Err(format!("a storage buffer of elements of {element_size} bytes, which std140 doesn't lay out"));
        }
        let alignment = alignment.max(1);
        let stride = element_size
            .checked_next_multiple_of(alignment)
            .ok_or_else(|| format!("a storage buffer of elements of {element_size} bytes overflows alignment"))?;
        Ok(ElementArray { stride, len: 1, step: 1 })
    }

    /// Packed 16 KiB windows when `packed` is true (WebGL2), or one element
    /// per uniform block when false (native OpenGL / OpenGL ES, where
    /// per-draw `glBindBufferRange` is cheap and dynamic UBO array indexing
    /// inhibits shader constant-register promotion).
    pub(crate) fn for_context(element_size: usize, alignment: usize, packed: bool) -> Result<ElementArray, String> {
        if packed { Self::new(element_size, alignment) } else { Self::single(element_size, alignment) }
    }

    /// Whether draws bind a multi-element array window indexed by uniforms,
    /// rather than a single element per uniform block.
    pub(crate) fn is_window(self) -> bool {
        self.len > 1
    }

    /// The window of the element `element`: its first element.
    pub(crate) fn window(self, element: u64) -> u64 {
        element / self.step as u64 * self.step as u64
    }

    /// The bytes of a GL buffer that holds `count` elements, which the
    /// window of each of them fits in; `None` where they overflow a
    /// `usize`.
    pub(crate) fn buffer_size(self, count: usize) -> Option<usize> {
        let last = count.saturating_sub(1) as u64;
        let elements = usize::try_from(self.window(last)).ok()?.checked_add(self.len)?;
        elements.checked_mul(self.stride)
    }
}

/// The greatest common divisor of `a` and `b`.
fn gcd(mut a: usize, mut b: usize) -> usize {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// The source of `stage` of `program`, whose GLSL ES `source` is, after
/// `header`, the `#version` and the defines: the engine's declarations, the
/// stage's prelude, the declarations of what the stage reads of the
/// program, and the stage. GL binds windows of storage buffers at multiples
/// of `alignment` bytes. Fails where the program has what GL ES can't
/// declare ([`declarations::program`]).
pub(crate) fn compose(
    source: &GlslEsSource,
    program: &Program,
    stage: Stage,
    header: &str,
    alignment: usize,
    packed: bool,
) -> Result<String, String> {
    let (prelude, text) = match stage {
        Stage::Vertex => (PRELUDE_VERTEX, source.vertex),
        Stage::Fragment => (PRELUDE_FRAGMENT, source.fragment),
    };
    let engine = declarations::engine(program, stage, alignment, packed)?;
    let declarations = declarations::program(program, source.declarations, stage, alignment, packed)?;
    Ok([header, &engine, prelude, &declarations, text].concat())
}

/// Where a uniform block of a program's GLSL binds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct UniformBlockInfo {
    /// The binding point: the id of the buffer the block reads.
    pub(crate) id: usize,
    /// The name of the buffer the block reads.
    pub(crate) buffer: &'static str,
    /// The size of the block.
    pub(crate) size: usize,
    /// Where the block holds a window of a storage buffer's elements: the
    /// size of an element of the buffer, and the windows.
    pub(crate) elements: Option<(usize, ElementArray)>,
}

/// Where `program`'s uniform block `name` binds, where GL binds windows of
/// storage buffers at multiples of `alignment` bytes: at its buffer's id, of
/// the program's buffers or the paint parameters, or, for the projection
/// block, at the projection's id, where a draw binds a window of a storage
/// buffer of them or, for a projection of the draw's own, a uniform buffer
/// of one. `None` for a block of no buffer, or of elements that no window
/// holds.
pub(crate) fn uniform_block(program: &Program, name: &str, alignment: usize, packed: bool) -> Option<UniformBlockInfo> {
    let (buffer, block, element_size) = if name == ProjectionUBO::BLOCK.name {
        let block = ProjectionUBO::BLOCK;
        let element_size = (program.projection == Projection::PerDraw).then_some(block.size);
        (&PROJECTION, block, element_size)
    } else {
        let (buffer, _) =
            declarations::blocks(program).find(|(buffer, _)| buffer.block().is_some_and(|block| block.name == name))?;
        let element_size = match buffer.kind {
            BufferKind::Storage { stride, .. } => Some(stride),
            _ => None,
        };
        (buffer, buffer.block()?, element_size)
    };
    let (id, name) = (buffer.id, buffer.name);
    let Some(element_size) = element_size else {
        return Some(UniformBlockInfo { id, buffer: name, size: block.size, elements: None });
    };
    let elements = ElementArray::for_context(element_size, alignment, packed).ok()?;
    let size = if elements.is_window() { elements.len * elements.stride } else { block.size };
    Some(UniformBlockInfo { id, buffer: name, size, elements: Some((element_size, elements)) })
}
