// A wrapped browser WebGL2 context and a ring of the host's `WebGLTexture`s
// in that context.
//
// WebGL has no share groups: the backend draws directly in the host's
// `WebGL2RenderingContext`, so commands on both sides are ordered by the
// context's stream (`SyncKind::QueueOrder`). Because the host uses the same
// context between frames, every outermost entry resets both the GL state
// cached in `State` and the WebGL2 state that `State` doesn't track.

use std::convert::Infallible;

use mln_gfx::gpu::{GpuError, TargetFormats, TextureDesc, TextureId, TextureUsage};
use mln_gfx::ring::{self, RingBackend, RingTextures};
use mln_gfx::{ConsumerSync, DepthStencilFormat, DepthStencilFormats, Error, Size, SyncKind, SyncKinds};
use web_sys::{WebGl2RenderingContext, WebGlTexture};

use crate::frame_image::{COLOR, DEPTH_STENCIL};
use crate::gpu::GlGpu;
use crate::renderer_backend::{PlatformContext, RendererBackend};

/// The host's `WebGL2RenderingContext`, shared with a backend on the browser's
/// single thread.
#[derive(Clone, Debug)]
pub struct WebGlDevice {
    context: WebGl2RenderingContext,
}

#[cfg(not(target_feature = "atomics"))]
// SAFETY: wasm32-unknown-unknown without atomics has one thread, so the
// wrapped WebGL2 context never leaves the thread that created it.
unsafe impl Send for WebGlDevice {}
#[cfg(not(target_feature = "atomics"))]
// SAFETY: as above.
unsafe impl Sync for WebGlDevice {}

impl WebGlDevice {
    /// Wraps `context` as a WebGL2 device.
    #[must_use]
    pub fn new(context: WebGl2RenderingContext) -> WebGlDevice {
        WebGlDevice { context }
    }

    pub(crate) fn context(&self) -> &WebGl2RenderingContext {
        &self.context
    }

    /// Whether `canvas` is the canvas that backs the wrapped context.
    #[must_use]
    pub fn matches_canvas(&self, canvas: &wasm_bindgen::JsValue) -> bool {
        self.context.canvas().is_some_and(|own| AsRef::<wasm_bindgen::JsValue>::as_ref(&own) == canvas)
    }
}

/// A host-owned `WebGL2RenderingContext`, whose state the host mutates between
/// scopes.
pub(crate) struct HostWebGlContext {
    webgl2: WebGl2RenderingContext,
}

impl HostWebGlContext {
    pub(crate) fn new(webgl2: WebGl2RenderingContext) -> HostWebGlContext {
        HostWebGlContext { webgl2 }
    }
}

impl PlatformContext for HostWebGlContext {
    fn make_current(&mut self) {
        reset_untracked_webgl_state(&self.webgl2);
    }

    fn done_current(&mut self) {}

    fn take_state_lost(&mut self) -> bool {
        true
    }

    fn shared_with_host(&self) -> bool {
        true
    }
}

/// Resets WebGL2 state that [`State`](crate::state::State) doesn't cache and a
/// host sharing the context (such as Skiko/CanvasKit) may leave non-default.
fn reset_untracked_webgl_state(gl: &WebGl2RenderingContext) {
    gl.bind_buffer(WebGl2RenderingContext::PIXEL_UNPACK_BUFFER, None);
    gl.bind_buffer(WebGl2RenderingContext::PIXEL_PACK_BUFFER, None);
    gl.pixel_storei(WebGl2RenderingContext::UNPACK_ROW_LENGTH, 0);
    gl.pixel_storei(WebGl2RenderingContext::UNPACK_SKIP_PIXELS, 0);
    gl.pixel_storei(WebGl2RenderingContext::UNPACK_SKIP_ROWS, 0);
    gl.pixel_storei(WebGl2RenderingContext::UNPACK_IMAGE_HEIGHT, 0);
    gl.pixel_storei(WebGl2RenderingContext::UNPACK_SKIP_IMAGES, 0);
    gl.pixel_storei(WebGl2RenderingContext::UNPACK_FLIP_Y_WEBGL, 0);
    gl.pixel_storei(WebGl2RenderingContext::UNPACK_PREMULTIPLY_ALPHA_WEBGL, 0);
    gl.disable(WebGl2RenderingContext::POLYGON_OFFSET_FILL);
    gl.disable(WebGl2RenderingContext::RASTERIZER_DISCARD);
    gl.disable(WebGl2RenderingContext::SAMPLE_COVERAGE);
    gl.disable(WebGl2RenderingContext::SAMPLE_ALPHA_TO_COVERAGE);
}

/// A host `WebGLTexture` handle that stays on the browser's single thread.
#[derive(Clone, Debug, PartialEq)]
pub struct WebTexture(WebGlTexture);

// WebGL objects are JS object references, not floating-point values, so
// `JsValue`'s `Object.is` equality is reflexive, symmetric, and transitive.
impl Eq for WebTexture {}

#[cfg(not(target_feature = "atomics"))]
// SAFETY: wasm32-unknown-unknown without atomics has one thread, so the
// texture never leaves the thread that created it.
unsafe impl Send for WebTexture {}
#[cfg(not(target_feature = "atomics"))]
// SAFETY: as above.
unsafe impl Sync for WebTexture {}

impl WebTexture {
    /// Wraps a `WebGLTexture`.
    #[must_use]
    pub fn new(texture: WebGlTexture) -> WebTexture {
        WebTexture(texture)
    }

    /// The underlying `WebGLTexture`.
    #[must_use]
    pub fn raw(&self) -> &WebGlTexture {
        &self.0
    }
}

/// A ring of the host's `WebGLTexture`s, in the wrapped context of the device
/// that renders into them, all of `size` pixels with `RGBA8` storage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BorrowedTextures {
    pub textures: Vec<WebTexture>,
    pub size: Size,
    /// The host's `WebGLTexture`s that frames draw their depth and stencil
    /// into, one for each of `textures`, of their size and a depth and stencil
    /// format, or none for depth of the target's own.
    pub depth_textures: Vec<WebTexture>,
}

impl BorrowedTextures {
    /// The kinds of sync with which the host can wait for a frame (the
    /// producer's) and the target for the host's reads (the consumer's):
    /// command order in the shared WebGL2 context, or a finished frame.
    #[must_use]
    pub fn sync_kinds() -> (SyncKinds, SyncKinds) {
        let kinds = SyncKinds::of(&[SyncKind::QueueOrder, SyncKind::CpuComplete]);
        (kinds, kinds)
    }

    /// The formats of the depth textures that frames draw into, which WebGL2
    /// renders into.
    #[must_use]
    pub fn depth_stencil_formats() -> DepthStencilFormats {
        DepthStencilFormats::of(&DepthStencilFormat::BY_PREFERENCE)
    }

    /// Checks the textures against their ring.
    ///
    /// Fails with [`ErrorKind::InvalidArgument`](mln_gfx::ErrorKind) for an
    /// empty ring, duplicate textures, or depth textures that aren't one
    /// distinct texture for each color texture.
    pub(crate) fn check(&self) -> Result<(), Error> {
        if self.textures.is_empty() {
            return Err(Error::invalid_argument("a ring needs at least one texture"));
        }
        if !self.depth_textures.is_empty() && self.depth_textures.len() != self.textures.len() {
            return Err(Error::invalid_argument("a ring's depth textures must be one for each of its textures"));
        }
        let has_duplicate = |list: &[WebTexture]| {
            list.iter().enumerate().any(|(index, texture)| list[..index].iter().any(|earlier| earlier == texture))
        };
        if has_duplicate(&self.textures) {
            return Err(Error::invalid_argument("a ring must name distinct textures"));
        }
        if has_duplicate(&self.depth_textures) {
            return Err(Error::invalid_argument("a ring must name distinct depth textures"));
        }
        Ok(())
    }
}

impl RingTextures for BorrowedTextures {
    type Image = WebTexture;

    fn images(&self) -> &[WebTexture] {
        &self.textures
    }

    fn same_image(a: &WebTexture, b: &WebTexture) -> bool {
        a == b
    }

    fn size(&self) -> Size {
        self.size
    }

    fn has_depth(&self) -> bool {
        !self.depth_textures.is_empty()
    }
}

/// Unbinds the target's framebuffer without clearing the default framebuffer
/// (which belongs to the host's canvas).
fn unbind_framebuffer(gpu: &mut GlGpu) {
    let mut current = gpu.enter();
    let (gl, state) = current.context_mut().parts();
    state.bind_framebuffer(gl, None);
}

/// Frames drawn into the host's `WebGLTexture`s, each given back to the host.
pub type BorrowedTarget = ring::BorrowedTarget<WebGlRing>;

/// A [`BorrowedTarget`]'s part on WebGL2: both sides share the host's
/// `WebGL2RenderingContext`, so commands are ordered in its stream.
pub struct WebGlRing;

impl RingBackend for WebGlRing {
    type Gpu = GlGpu;
    type Renderer = RendererBackend;
    type Textures = BorrowedTextures;
    type Wait = Infallible;
    type Handed = Infallible;

    /// Fails with [`ErrorKind::Unsupported`](mln_gfx::ErrorKind) for a
    /// producer kind the target can't hand over, and as
    /// [`BorrowedTextures::check`] does.
    fn new(_backend: &mut RendererBackend, textures: &BorrowedTextures, producer: SyncKind) -> Result<Self, Error> {
        if !BorrowedTextures::sync_kinds().0.contains(producer) {
            return Err(Error::unsupported(format!("a WebGL target hands frames over with no {producer:?}")));
        }
        textures.check()?;
        Ok(WebGlRing)
    }

    /// Fails with [`ErrorKind::Unsupported`](mln_gfx::ErrorKind) for depth
    /// textures where the ring had none, or none where it had them, and as
    /// [`BorrowedTextures::check`] does.
    fn check_replacement(&self, current: &BorrowedTextures, next: &BorrowedTextures) -> Result<(), Error> {
        next.check()?;
        if next.depth_textures.is_empty() != current.depth_textures.is_empty() {
            return Err(Error::unsupported("a ring keeps its depth textures, or its lack of them"));
        }
        Ok(())
    }

    fn targets(_gpu: &GlGpu, _textures: &BorrowedTextures) -> Result<TargetFormats, Error> {
        Ok(TargetFormats { color: Some(COLOR), depth_stencil: Some(DEPTH_STENCIL) })
    }

    fn import(gpu: &mut GlGpu, textures: &BorrowedTextures, slot: usize, depth: bool) -> Result<TextureId, GpuError> {
        let list = if depth { &textures.depth_textures } else { &textures.textures };
        let texture = list.get(slot).ok_or_else(|| GpuError::Invalid(format!("the ring has no slot {slot}")))?;
        let desc = TextureDesc {
            label: if depth { "borrowed depth" } else { "borrowed texture" },
            size: textures.size,
            format: if depth { DEPTH_STENCIL } else { COLOR },
            usage: TextureUsage { render_target: true, ..TextureUsage::default() },
            mipmapped: false,
        };
        Ok(gpu.import_web_texture(texture.0.clone(), &desc))
    }

    fn wait_for(&mut self, _gpu: &mut GlGpu, consumer: ConsumerSync) -> Result<Option<Infallible>, Error> {
        match consumer.sync.kind {
            SyncKind::QueueOrder | SyncKind::CpuComplete => Ok(None),
            kind => Err(Error::unsupported(format!("the WebGL target waits for no {kind:?}"))),
        }
    }

    fn prepare_submit(&mut self, gpu: &mut GlGpu, _textures: &BorrowedTextures, _slot: Option<usize>) -> bool {
        unbind_framebuffer(gpu);
        true
    }

    fn tear_down(&mut self, gpu: &mut GlGpu) {
        unbind_framebuffer(gpu);
    }
}
