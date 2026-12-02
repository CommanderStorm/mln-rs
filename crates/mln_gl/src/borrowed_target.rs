// A ring of the host's textures, in its share group, that frames are drawn
// into and given back to the host with what the host waits for before it
// reads them; and the host's own surface, which frames are presented to.

use std::convert::Infallible;

use glow::HasContext;
use mln_gfx::frame::{FrameImage, FrameTarget, Handoff};
use mln_gfx::gpu::{GpuError, TargetFormats, TextureDesc, TextureId, TextureUsage};
use mln_gfx::ring::{self, RingBackend, RingTextures};
use mln_gfx::{ConsumerSync, DepthStencilFormat, DepthStencilFormats, Error, GpuSync, Size, SyncKind, SyncKinds};

use crate::device::SurfaceSwap;
use crate::frame_image::{COLOR, DEPTH_STENCIL, FrameImports, default_framebuffer};
use crate::gpu::GlGpu;
use crate::log_target;
use crate::renderer_backend::RendererBackend;

/// A ring of the host's `GL_TEXTURE_2D` textures, in the share group of the
/// device that renders into them, all of `size` pixels with RGBA8 storage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BorrowedTextures {
    pub textures: Vec<u32>,
    pub size: Size,
    /// The host's `GL_TEXTURE_2D` textures that frames draw their depth and
    /// stencil into, one for each of `textures`, of their size and a depth
    /// and stencil format, or none for depth of the target's own.
    pub depth_textures: Vec<u32>,
}

impl BorrowedTextures {
    /// The kinds of sync with which the host can wait for a frame (the
    /// producer's) and the target for the host's reads (the consumer's): a
    /// fence in the share group, or a finished frame.
    #[must_use]
    pub fn sync_kinds() -> (SyncKinds, SyncKinds) {
        let kinds = SyncKinds::of(&[SyncKind::CpuComplete, SyncKind::OpenGlFence]);
        (kinds, kinds)
    }

    /// The formats of the depth textures that frames draw into, which
    /// OpenGL ES 3.0 renders into.
    #[must_use]
    pub fn depth_stencil_formats() -> DepthStencilFormats {
        DepthStencilFormats::of(&DepthStencilFormat::BY_PREFERENCE)
    }

    /// Checks the textures against their ring.
    ///
    /// Fails with [`ErrorKind::InvalidArgument`](mln_gfx::ErrorKind) for an
    /// empty ring, a zero texture name, or depth textures that aren't one for
    /// each texture.
    pub(crate) fn check(&self) -> Result<(), Error> {
        if self.textures.is_empty() {
            return Err(Error::invalid_argument("a ring needs at least one texture"));
        }
        if !self.depth_textures.is_empty() && self.depth_textures.len() != self.textures.len() {
            return Err(Error::invalid_argument("a ring's depth textures must be one for each of its textures"));
        }
        if self.textures.iter().chain(&self.depth_textures).any(|&name| name == 0) {
            return Err(Error::invalid_argument("a texture name is zero"));
        }
        Ok(())
    }
}

impl RingTextures for BorrowedTextures {
    type Image = u32;

    fn images(&self) -> &[u32] {
        &self.textures
    }

    fn same_image(a: &u32, b: &u32) -> bool {
        a == b
    }

    fn size(&self) -> Size {
        self.size
    }

    fn has_depth(&self) -> bool {
        !self.depth_textures.is_empty()
    }
}

/// Has the context leave the host's depth texture that a frame drew into,
/// before a fence that hands it over. Mesa marks a depth texture that a
/// framebuffer rendered into as compressed, for another context that samples
/// it to decompress it first, only once the context applies a change of
/// framebuffer, which it does at its next draw or clear. Without that,
/// radeonsi hands the host's context the compressed data of its depth
/// texture.
pub(crate) fn leave_host_depth(gpu: &mut GlGpu) {
    let mut current = gpu.enter();
    let (gl, state) = current.context_mut().parts();
    state.bind_framebuffer(gl, None);
    // SAFETY: the context is current, on its own surface, whose color nothing
    // reads.
    unsafe { gl.clear(glow::COLOR_BUFFER_BIT) };
}

/// Frames drawn into the host's textures, each given back to the host.
pub type BorrowedTarget = ring::BorrowedTarget<GlRing>;

/// A [`BorrowedTarget`]'s part on OpenGL: the fences in the share group that
/// its frames signal, and the host's fences that it waits on.
pub struct GlRing {
    producer: SyncKind,
}

impl RingBackend for GlRing {
    type Gpu = GlGpu;
    type Renderer = RendererBackend;
    type Textures = BorrowedTextures;
    type Wait = Infallible;
    /// The fence of a slot's last frame, or of the last release or replacement
    /// of the textures, deleted with the context current.
    type Handed = glow::NativeFence;

    /// Fails with [`ErrorKind::Unsupported`](mln_gfx::ErrorKind) for a
    /// producer kind the target can't hand over, and when `textures` fails
    /// validation.
    fn new(_backend: &mut RendererBackend, textures: &BorrowedTextures, producer: SyncKind) -> Result<Self, Error> {
        if !BorrowedTextures::sync_kinds().0.contains(producer) {
            return Err(Error::unsupported(format!("an OpenGL target hands frames over with no {producer:?}")));
        }
        textures.check()?;
        Ok(GlRing { producer })
    }

    /// Fails with [`ErrorKind::Unsupported`](mln_gfx::ErrorKind) for depth
    /// textures where the ring had none, or none where it had them, and when
    /// `next` fails validation.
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
        let &name = list.get(slot).ok_or_else(|| GpuError::Invalid(format!("the ring has no slot {slot}")))?;
        let texture = std::num::NonZeroU32::new(name)
            .map(glow::NativeTexture)
            .ok_or_else(|| GpuError::Invalid("a texture name is zero".to_owned()))?;
        let desc = TextureDesc {
            label: if depth { "borrowed depth" } else { "borrowed texture" },
            size: textures.size,
            format: if depth { DEPTH_STENCIL } else { COLOR },
            usage: TextureUsage { render_target: true, ..TextureUsage::default() },
            mipmapped: false,
        };
        Ok(gpu.import_texture(texture, &desc))
    }

    fn wait_for(&mut self, gpu: &mut GlGpu, consumer: ConsumerSync) -> Result<Option<Infallible>, Error> {
        let sync = consumer.sync;
        match sync.kind {
            SyncKind::CpuComplete => Ok(None),
            SyncKind::OpenGlFence => {
                if sync.handle == 0 {
                    return Err(Error::invalid_argument("an OpenGL fence release names no fence"));
                }
                // The host's fence, in the context's share group, which the
                // release hands over.
                gpu.wait_sync(glow::NativeFence(std::ptr::with_exposed_provenance_mut(sync.handle as usize)));
                Ok(None)
            }
            kind => Err(Error::unsupported(format!("the OpenGL target waits for no {kind:?}"))),
        }
    }

    fn prepare_submit(&mut self, gpu: &mut GlGpu, textures: &BorrowedTextures, _slot: Option<usize>) -> bool {
        if !textures.depth_textures.is_empty() {
            leave_host_depth(gpu);
        }
        true
    }

    fn producer_sync(&mut self, gpu: &mut GlGpu) -> Option<(GpuSync, Option<glow::NativeFence>)> {
        if self.producer != SyncKind::OpenGlFence {
            return None;
        }
        match gpu.fence_sync() {
            Ok(fence) => {
                Some((GpuSync { kind: SyncKind::OpenGlFence, handle: fence.0 as usize as u64, value: 0 }, Some(fence)))
            }
            Err(error) => {
                tracing::error!(target: log_target::GRAPHICS_BACKEND, error = %error, "Making a ring's fence failed");
                None
            }
        }
    }

    fn release_handed(gpu: &mut GlGpu, fence: glow::NativeFence) {
        gpu.delete_sync(fence);
    }
}

/// Frames presented to the host's EGL surface, through a context in the
/// host's share group current on it.
pub struct HostSurfaceTarget {
    swap: SurfaceSwap,
    size: Size,
    /// The frame's default framebuffer, imported into the backend's `GlGpu`.
    image: FrameImports,
}

impl HostSurfaceTarget {
    /// A backend of a context in `device`'s share group, the host's, current
    /// on the host's `surface`, and a target that presents to it at `size`
    /// pixels.
    ///
    /// Fails with [`ErrorKind::Unsupported`](mln_gfx::ErrorKind) on a
    /// device of the library's, and with
    /// [`ErrorKind::Failed`](mln_gfx::ErrorKind) when EGL makes no context.
    pub fn with_backend(
        device: &crate::device::Device,
        surface: HostSurface,
        size: Size,
    ) -> Result<(RendererBackend, HostSurfaceTarget), Error> {
        let (gl, platform, swap) = device.create_surface_context(surface.0)?;
        let backend = RendererBackend::from_parts(gl, platform);
        Ok((backend, HostSurfaceTarget { swap, size, image: FrameImports::default() }))
    }
}

impl FrameTarget for HostSurfaceTarget {
    type Gpu = GlGpu;

    /// Draws the next frame at `size` pixels, which the host's surface has.
    fn resize(&mut self, _gpu: &mut GlGpu, size: Size) {
        self.size = size;
    }

    fn begin_frame(&mut self, gpu: &mut GlGpu) -> Option<FrameImage> {
        let size = self.size;
        self.image.get_or_import(|| default_framebuffer(gpu, size))
    }

    fn end_frame(&mut self, gpu: &mut GlGpu) -> Handoff {
        if !self.image.release(gpu) {
            return Handoff::Dropped;
        }
        let _current = gpu.enter();
        if self.swap.swap() { Handoff::Presented } else { Handoff::Dropped }
    }

    fn tear_down(&mut self, gpu: &mut GlGpu) {
        self.image.release(gpu);
    }
}

/// The host's `EGLSurface`, on the display of a device that wraps the host's
/// EGL context, with that context's config, or on Windows the host's `HDC`,
/// of the pixel format of the WGL context that the device wraps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostSurface(pub(crate) SurfaceHandle);

/// What names a host's surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SurfaceHandle {
    Egl(khronos_egl::Surface),
    #[cfg(windows)]
    Wgl(windows_sys::Win32::Graphics::Gdi::HDC),
}

// SAFETY: an EGL handle or a device context, which the target's context uses
// on one thread.
unsafe impl Send for HostSurface {}
// SAFETY: as above.
unsafe impl Sync for HostSurface {}

impl HostSurface {
    /// # Safety
    ///
    /// `surface` is a live `EGLSurface` of the display of the device whose
    /// targets present to it, which outlives them.
    #[must_use]
    pub unsafe fn from_raw(surface: std::ptr::NonNull<std::ffi::c_void>) -> HostSurface {
        // SAFETY: the caller's contract.
        HostSurface(SurfaceHandle::Egl(unsafe { khronos_egl::Surface::from_ptr(surface.as_ptr()) }))
    }

    /// # Safety
    ///
    /// `dc` is a live `HDC` with the pixel format of the WGL context that
    /// the device whose targets present to it wraps, and it outlives them.
    #[cfg(windows)]
    #[must_use]
    pub unsafe fn from_hdc(dc: std::ptr::NonNull<std::ffi::c_void>) -> HostSurface {
        HostSurface(SurfaceHandle::Wgl(dc.as_ptr()))
    }
}
