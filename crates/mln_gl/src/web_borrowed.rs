// A wrapped browser WebGL2 context and a ring of the host's `WebGLTexture`s
// in that context.
//
// WebGL has no share groups: the backend draws directly in the host's
// `WebGL2RenderingContext`, so commands on both sides are ordered by the
// context's stream (`SyncKind::QueueOrder`). Because the host uses the same
// context between frames, every outermost entry resets both the GL state
// cached in `State` and the WebGL2 state that `State` doesn't track.

use mln_gfx::frame::{FrameImage, FrameTarget, Handoff};
use mln_gfx::gpu::{Gpu as _, ResourceId, TargetFormats, TextureDesc, TextureId, TextureUsage, destroy_unused};
use mln_gfx::{ConsumerSync, DepthStencilFormat, DepthStencilFormats, Error, GpuSync, Size, SyncKind, SyncKinds};
use web_sys::{WebGl2RenderingContext, WebGlTexture};

use crate::frame_image::{COLOR, DEPTH_STENCIL};
use crate::gpu::GlGpu;
use crate::log_target;
use crate::renderer_backend::PlatformContext;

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
    /// Fails with [`ErrorKind::InvalidArgument`](mln_gfx::ErrorKind) for
    /// duplicate textures or depth textures that aren't one distinct texture
    /// for each color texture.
    pub(crate) fn check(&self) -> Result<(), Error> {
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

/// Frames drawn into the host's `WebGLTexture`s, each given back to the host.
pub struct BorrowedTarget {
    /// `None` once the target let go of them.
    textures: Option<BorrowedTextures>,
    /// Each slot's textures, imported into the backend's `GlGpu` at the first
    /// frame drawn into the slot, until the ring's textures are replaced or
    /// the target goes, so that the `GlGpu` keeps the slot's framebuffer.
    /// Whether the depth and stencil texture is imported too, rather than the
    /// target's own.
    imports: Vec<Option<(FrameImage, bool)>>,
    /// The slot of the frame begun, until it ends.
    begun: Option<usize>,
    /// The target's own depth and stencil texture, of the backend's `GlGpu`,
    /// where the host gave none.
    depth_stencil: Option<TextureId>,
    selected: usize,
    producer: SyncKind,
    /// How many textures the ring has.
    depth: usize,
}

impl BorrowedTarget {
    /// A target, on a backend of the host's wrapped `WebGL2RenderingContext`,
    /// that draws into `textures` and hands each frame to the host with sync
    /// of the kind `producer`, one of [`BorrowedTextures::sync_kinds`]'s.
    ///
    /// Fails with [`ErrorKind::Unsupported`](mln_gfx::ErrorKind) for a
    /// producer kind the target can't hand over.
    pub fn new(textures: BorrowedTextures, producer: SyncKind) -> Result<Self, Error> {
        if !BorrowedTextures::sync_kinds().0.contains(producer) {
            return Err(Error::unsupported(format!("a WebGL target hands frames over with no {producer:?}")));
        }
        textures.check()?;
        let depth = textures.textures.len();
        Ok(BorrowedTarget {
            textures: Some(textures),
            imports: vec![None; depth],
            begun: None,
            depth_stencil: None,
            selected: 0,
            producer,
            depth,
        })
    }

    /// How many textures the ring has.
    pub(crate) fn depth(&self) -> usize {
        self.depth
    }

    /// Has the next frame draw into the texture at `slot`.
    pub fn select(&mut self, slot: usize) {
        self.selected = slot;
    }

    /// Forgets the slots' imports, and destroys the target's own depth and
    /// stencil texture.
    fn forget_imports(&mut self, gpu: &mut GlGpu) {
        for (image, depth_imported) in self.imports.iter_mut().filter_map(Option::take) {
            let depth_stencil = image.depth_stencil.filter(|_| depth_imported);
            let textures = [Some(image.color), depth_stencil].into_iter().flatten();
            destroy_unused(gpu, textures.map(ResourceId::Texture));
        }
        if let Some(texture) = self.depth_stencil.take() {
            destroy_unused(gpu, [ResourceId::Texture(texture)]);
        }
    }

    /// Unbinds the target's framebuffer without clearing the default
    /// framebuffer (which belongs to the host's canvas).
    fn unbind_framebuffer(gpu: &mut GlGpu) {
        let mut current = gpu.enter();
        let (gl, state) = current.context_mut().parts();
        state.bind_framebuffer(gl, None);
    }

    /// The host gave the texture at `slot` back: commands on the shared
    /// WebGL2 context are ordered already.
    #[expect(
        clippy::needless_pass_by_value,
        clippy::unused_self,
        reason = "the release takes the ring and the host's sync, as every backend's does, and drops the sync"
    )]
    pub fn release(&mut self, _gpu: &mut GlGpu, _slot: usize, consumer: ConsumerSync) -> Result<(), Error> {
        match consumer.sync.kind {
            SyncKind::QueueOrder | SyncKind::CpuComplete => Ok(()),
            kind => Err(Error::unsupported(format!("the WebGL target waits for no {kind:?}"))),
        }
    }

    /// The host gave up the texture at `slot`, which is never drawn into
    /// again.
    #[expect(clippy::unused_self, reason = "the discard takes the ring, as every backend's does")]
    pub fn discard(&mut self, _gpu: &mut GlGpu, _slot: usize) {}

    /// Draws into `textures` from now on, which must be as many, with depth
    /// textures when the ring has them. Returns the sync after which the host
    /// may use the old textures, as [`release_textures`](Self::release_textures)
    /// does.
    pub fn replace(&mut self, gpu: &mut GlGpu, textures: BorrowedTextures) -> Result<GpuSync, Error> {
        let Some(current) = &self.textures else {
            return Err(Error::invalid_state("the ring let go of its textures"));
        };
        if textures.textures.len() != self.depth() {
            return Err(Error::invalid_argument("a ring keeps its depth"));
        }
        textures.check()?;
        if textures.depth_textures.is_empty() != current.depth_textures.is_empty() {
            return Err(Error::unsupported("a ring keeps its depth textures, or its lack of them"));
        }
        let sync = self.end_work(gpu)?;
        self.textures = Some(textures);
        Ok(sync)
    }

    /// Lets go of the textures, and returns the sync after which the host may
    /// use them, of the producer's kind.
    pub fn release_textures(&mut self, gpu: &mut GlGpu) -> Result<GpuSync, Error> {
        if self.textures.is_none() {
            return Err(Error::invalid_state("the ring let go of its textures"));
        }
        let sync = self.end_work(gpu)?;
        self.textures = None;
        Ok(sync)
    }

    fn end_work(&mut self, gpu: &mut GlGpu) -> Result<GpuSync, Error> {
        self.begun = None;
        self.forget_imports(gpu);
        Self::unbind_framebuffer(gpu);
        if self.producer == SyncKind::CpuComplete {
            gpu.flush(true).map_err(|error| Error::failed(format!("Finishing a ring's frames failed: {error}")))?;
        }
        Ok(GpuSync::of(self.producer))
    }

    /// The textures of `slot`, imported into `gpu` at its first frame.
    fn slot_image(&mut self, gpu: &mut GlGpu, slot: usize) -> Result<FrameImage, Error> {
        if let Some((image, _)) = self.imports.get(slot).copied().flatten() {
            return Ok(image);
        }
        let imported = self.import(gpu, slot)?;
        if let Some(entry) = self.imports.get_mut(slot) {
            *entry = Some(imported);
        }
        Ok(imported.0)
    }

    fn import(&mut self, gpu: &mut GlGpu, slot: usize) -> Result<(FrameImage, bool), Error> {
        let textures = self.textures.as_ref().ok_or_else(|| Error::invalid_state("the ring let go of its textures"))?;
        let size = textures.size;
        let desc = |label, format| TextureDesc {
            label,
            size,
            format,
            usage: TextureUsage { render_target: true, ..TextureUsage::default() },
            mipmapped: false,
        };
        let color = textures.textures.get(slot).ok_or_else(|| Error::invalid_argument("no such slot"))?.0.clone();
        let host_depth = textures.depth_textures.get(slot).map(|depth| depth.0.clone());
        if host_depth.is_none() && self.depth_stencil.is_none() {
            let depth = gpu.create_texture(&desc("borrowed ring depth and stencil", DEPTH_STENCIL));
            self.depth_stencil = Some(depth.map_err(|error| Error::failed(error.to_string()))?);
        }
        let color = gpu.import_web_texture(color, &desc("borrowed texture", COLOR));
        let (depth_stencil, imported) = match (host_depth, self.depth_stencil) {
            (Some(depth), _) => (gpu.import_web_texture(depth, &desc("borrowed depth", DEPTH_STENCIL)), true),
            (None, Some(depth)) => (depth, false),
            (None, None) => return Err(Error::failed("the ring has no depth and stencil texture")),
        };
        let targets = TargetFormats { color: Some(COLOR), depth_stencil: Some(DEPTH_STENCIL) };
        Ok((FrameImage { size, color, depth_stencil: Some(depth_stencil), targets }, imported))
    }
}

impl FrameTarget for BorrowedTarget {
    type Gpu = GlGpu;

    fn begin_frame(&mut self, gpu: &mut GlGpu) -> Option<FrameImage> {
        let slot = self.selected;
        self.begun = None;
        let image = self
            .slot_image(gpu, slot)
            .inspect_err(|error| tracing::error!(target: log_target::GRAPHICS_BACKEND, error = %error.message, "Beginning a borrowed frame failed"))
            .ok()?;
        self.begun = Some(slot);
        Some(image)
    }

    fn end_frame(&mut self, gpu: &mut GlGpu) -> Handoff {
        let Some(slot) = self.begun.take() else {
            return Handoff::Dropped;
        };
        Self::unbind_framebuffer(gpu);
        if self.producer == SyncKind::CpuComplete
            && let Err(error) = gpu.flush(true)
        {
            tracing::error!(target: log_target::GRAPHICS_BACKEND, error = %error, "Finishing a borrowed frame failed");
        }
        Handoff::GivenBack { slot, sync: GpuSync::of(self.producer) }
    }

    fn tear_down(&mut self, gpu: &mut GlGpu) {
        self.forget_imports(gpu);
        Self::unbind_framebuffer(gpu);
    }
}
