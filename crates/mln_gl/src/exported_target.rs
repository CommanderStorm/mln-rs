// A ring of images that the target allocates and renders into through
// EGLImages, for the host to import elsewhere: dmabufs on Linux and FreeBSD,
// such as for a compositor (dma_buf.rs), and Android hardware buffers on
// Android (hardware_buffer.rs).
//
// GL renders into memory that it imports rather than exports: the target
// allocates each buffer, makes an EGLImage of it, and draws into a texture
// over the image (GL_OES_EGL_image). Frames render into a generation's canvas
// texture and blit upside down into the slot's buffer at frame end: GL's rows
// start at the bottom of the image, and the readers of a dmabuf or hardware
// buffer take its first row as the top. The ring target (mln_gfx::ring) keeps
// the generations that a resize leaves to the frames the host holds.

use std::convert::Infallible;
use std::ffi::c_void;
use std::sync::Arc;

use glow::HasContext;
use khronos_egl as egl;
use mln_gfx::gpu::{GpuError, TargetFormats, TextureDesc, TextureId, TextureUsage};
use mln_gfx::ring::{self, RingBackend, RingTextures};
use mln_gfx::{
    ConsumerSync, Error, ExportKind, ExportKinds, ExportedFrame, ExportedRing, FrameDepth, GpuSync, NativeTexture,
    Size, SyncKind, SyncKinds,
};

use crate::borrowed_target::leave_host_depth;
use crate::device::Device;
use crate::frame_image::{COLOR, DEPTH_STENCIL};
use crate::gpu::GlGpu;
use crate::log_target;
use crate::renderer_backend::RendererBackend;
use crate::state::State;
use crate::types::{FramebufferID, Gl, TextureID};

#[cfg(not(target_os = "android"))]
mod dma_buf;
#[cfg(not(target_os = "android"))]
use dma_buf as platform;
#[cfg(target_os = "android")]
mod hardware_buffer;
#[cfg(target_os = "android")]
use hardware_buffer as platform;
use platform::{Layout, Memory, Source};

type CreateImage =
    unsafe extern "system" fn(*mut c_void, *mut c_void, egl::Enum, *mut c_void, *const egl::Int) -> *mut c_void;
type DestroyImage = unsafe extern "system" fn(*mut c_void, *mut c_void) -> egl::Boolean;
type ImageTargetTexture = unsafe extern "system" fn(u32, *mut c_void);

/// The display's `EGLImage`s (`EGL_KHR_image_base`), and the GL function that
/// makes a texture of one (`GL_OES_EGL_image`).
struct Images {
    display: *mut c_void,
    create_image: CreateImage,
    destroy_image: DestroyImage,
    image_target_texture: ImageTargetTexture,
}

impl Images {
    /// An image of `buffer`, of the kind `target`, without a context.
    ///
    /// # Safety
    ///
    /// `buffer` and `attributes`, which end with `EGL_NONE`, are valid for
    /// `target`.
    unsafe fn create(&self, target: egl::Enum, buffer: *mut c_void, attributes: &[egl::Int]) -> Option<*mut c_void> {
        // SAFETY: the caller's contract.
        let image =
            unsafe { (self.create_image)(self.display, std::ptr::null_mut(), target, buffer, attributes.as_ptr()) };
        (!image.is_null()).then_some(image)
    }

    /// Destroys `image`, which nothing uses but the textures over it, which
    /// keep its storage.
    fn destroy(&self, image: *mut c_void) {
        // SAFETY: the image is the display's, and the caller's.
        unsafe { (self.destroy_image)(self.display, image) };
    }
}

/// What renders into a display's shared images: the EGL and GL functions
/// that import them, what allocates them, and on Android the sync files that
/// hand them over.
pub(crate) struct Exporter {
    images: Images,
    source: Source,
    #[cfg(target_os = "android")]
    fences: Option<hardware_buffer::Fences>,
}

// SAFETY: the display, the source's allocator and the functions may be used
// from any thread; the target calls the GL function only with its context
// current.
unsafe impl Send for Exporter {}
// SAFETY: as above.
unsafe impl Sync for Exporter {}

impl Exporter {
    /// The exporter of `device`'s display, once an image of it imports, or
    /// `None` where the display or the system can't.
    pub(crate) fn probe(device: &Device) -> Option<Exporter> {
        let exporter = Self::load(device)?;
        let layout = exporter.source.probe_layout()?;
        match exporter.source.allocate(&exporter.images, Size::new(1, 1), &layout) {
            Ok((_memory, image)) => {
                exporter.images.destroy(image);
                Some(exporter)
            }
            Err(error) => {
                tracing::info!(
                    target: log_target::GRAPHICS_BACKEND,
                    kind = ?platform::KIND,
                    error = %error.message,
                    "The EGL display imports no memory of this kind"
                );
                None
            }
        }
    }

    fn load(device: &Device) -> Option<Exporter> {
        let (egl, display) = device.display();
        let extensions = egl.query_string(Some(display), egl::EXTENSIONS).ok()?.to_string_lossy().into_owned();
        let has = |name: &str| extensions.split(' ').any(|extension| extension == name);
        if !has("EGL_KHR_image_base") {
            return None;
        }
        let lookup = |name: &str| egl.get_proc_address(name).map(|function| function as *const c_void);
        // SAFETY: each function has its extension's type.
        let images = unsafe {
            Images {
                display: display.as_ptr(),
                create_image: std::mem::transmute::<*const c_void, CreateImage>(lookup("eglCreateImageKHR")?),
                destroy_image: std::mem::transmute::<*const c_void, DestroyImage>(lookup("eglDestroyImageKHR")?),
                image_target_texture: std::mem::transmute::<*const c_void, ImageTargetTexture>(lookup(
                    "glEGLImageTargetTexture2DOES",
                )?),
            }
        };
        let source = Source::load(egl, display, has)?;
        Some(Exporter {
            images,
            source,
            #[cfg(target_os = "android")]
            fences: hardware_buffer::Fences::load(egl, display, has),
        })
    }
}

/// The kinds of exported ring that sessions on `device` share their images
/// in: dmabufs on Linux and FreeBSD, and hardware buffers on Android, where
/// the display imports one that the target allocated.
#[must_use]
pub fn export_kinds(device: &Device) -> ExportKinds {
    if device.exporter().is_some() { ExportKinds::of(&[platform::KIND]) } else { ExportKinds::NONE }
}

/// The kind of `ring` that a session on `device` shares its images in.
///
/// Fails with [`ErrorKind::Unsupported`](mln_gfx::ErrorKind) when the
/// host takes no image of the kind the device exports, or for a dmabuf none
/// of its formats that the device renders, or for a hardware buffer none
/// that Android allocates with the host's usage.
pub fn plan(device: &Device, ring: &ExportedRing) -> Result<ExportKind, Error> {
    if !ring.kinds.contains(platform::KIND) {
        return Err(Error::unsupported(format!("an OpenGL device here exports only {:?}", platform::KIND)));
    }
    let exporter = device
        .exporter()
        .ok_or_else(|| Error::unsupported(format!("the EGL display can't render into {:?}", platform::KIND)))?;
    exporter.source.layout(ring).map(|_| platform::KIND).ok_or_else(|| {
        Error::unsupported(format!("the EGL display can render into no {:?} of the ring", platform::KIND))
    })
}

/// The kinds of sync with which the host waits for a frame (the
/// producer's), and the target for the host's reads (the consumer's): a
/// finished frame, since the host reads outside the share group, and on
/// Android a sync file, where the display has them.
#[must_use]
pub fn sync_kinds(device: &Device) -> (SyncKinds, SyncKinds) {
    let kinds = SyncKinds::of(&[SyncKind::CpuComplete]);
    #[cfg(target_os = "android")]
    let kinds = match device.exporter() {
        Some(exporter) if exporter.fences.is_some() => kinds.with(SyncKind::SyncFd),
        _ => kinds,
    };
    #[cfg(not(target_os = "android"))]
    let _ = device;
    (kinds, kinds)
}

/// A slot's buffer, its image, and the texture over it with the
/// framebuffer that a frame's blit draws into.
struct SlotTexture {
    memory: Memory,
    image: *mut c_void,
    texture: TextureID,
    framebuffer: FramebufferID,
    /// The texture that the blit copies the frame's depth and stencil into,
    /// when the ring keeps depth, which the framebuffer attaches.
    depth: Option<TextureID>,
}

/// A generation's GL objects and images, which its tear-down deletes. A
/// generation dropped without it destroys its images, and leaves its GL
/// objects to the context.
pub struct Objects {
    exporter: Arc<Exporter>,
    slots: Vec<SlotTexture>,
    /// The texture that frames render into, and the framebuffer that their
    /// blits read.
    canvas: Option<(TextureID, FramebufferID)>,
    /// The canvas's depth texture, when the ring keeps depth, which frames
    /// draw their depth into and blits read beside the canvas.
    canvas_depth: Option<TextureID>,
}

/// Deletes `texture`, of `gl`'s context, which is current, with the state
/// `state`. GL keeps it while the commands submitted so far use it.
fn delete_texture(gl: &Gl, state: &mut State, texture: TextureID) {
    state.forget_texture(texture);
    // SAFETY: the caller's contract, and the texture is alive.
    unsafe { gl.delete_texture(texture) };
}

/// Deletes `framebuffer`, of `gl`'s context, which is current, with the
/// state `state`.
fn delete_framebuffer(gl: &Gl, state: &mut State, framebuffer: FramebufferID) {
    state.forget_framebuffer(framebuffer);
    // SAFETY: the caller's contract, and the framebuffer is alive.
    unsafe { gl.delete_framebuffer(framebuffer) };
}

impl Objects {
    /// Deletes the GL objects, of `gl`'s context, which is current, with the
    /// state `state`, and destroys the images.
    fn delete(&mut self, gl: &Gl, state: &mut State) {
        if let Some((texture, framebuffer)) = self.canvas.take() {
            delete_framebuffer(gl, state, framebuffer);
            delete_texture(gl, state, texture);
        }
        if let Some(texture) = self.canvas_depth.take() {
            delete_texture(gl, state, texture);
        }
        for slot in self.slots.drain(..) {
            delete_framebuffer(gl, state, slot.framebuffer);
            delete_texture(gl, state, slot.texture);
            if let Some(depth) = slot.depth {
                delete_texture(gl, state, depth);
            }
            // The image is the generation's, of its display; a texture over
            // it keeps its storage.
            self.exporter.images.destroy(slot.image);
        }
    }
}

impl Drop for Objects {
    fn drop(&mut self) {
        for slot in self.slots.drain(..) {
            self.exporter.images.destroy(slot.image);
        }
    }
}

/// The framebuffer of `texture`, of `gl`'s context, which is current, with
/// the state `state`.
fn framebuffer_of(gl: &Gl, state: &mut State, texture: TextureID) -> Result<FramebufferID, Error> {
    // SAFETY: the context is current, and the framebuffer is new; the
    // state's cache sees each binding.
    unsafe {
        let framebuffer = gl.create_framebuffer().map_err(Error::failed)?;
        state.bind_framebuffer(gl, Some(framebuffer));
        gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(texture), 0);
        let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
        state.bind_framebuffer(gl, None);
        if status != glow::FRAMEBUFFER_COMPLETE {
            delete_framebuffer(gl, state, framebuffer);
            return Err(Error::failed(format!(
                "a {:?} makes no complete framebuffer: status {status:#x}",
                platform::KIND
            )));
        }
        Ok(framebuffer)
    }
}

impl Objects {
    /// Makes `depth` slots of buffers of `size` pixels of `layout`, the
    /// textures and framebuffers over them, and the canvas, with depth
    /// textures where the ring keeps depth, on `gl`'s context, which is
    /// current, with the state `state`. What fails leaves what was made, for
    /// [`delete`](Self::delete).
    fn make(
        &mut self,
        gl: &Gl,
        state: &mut State,
        layout: &Layout,
        depth: usize,
        size: Size,
        keep_depth: bool,
    ) -> Result<(), Error> {
        let images = &self.exporter.images;
        for _ in 0..depth {
            let (memory, image) = self.exporter.source.allocate(images, size, layout)?;
            // SAFETY: the context is current, and the image is of the
            // context's display.
            let texture = match unsafe { gl.create_texture() } {
                Ok(texture) => texture,
                Err(error) => {
                    images.destroy(image);
                    return Err(Error::failed(error));
                }
            };
            state.bind_texture(gl, 0, Some(texture));
            // SAFETY: as above, with the texture bound.
            unsafe {
                (images.image_target_texture)(glow::TEXTURE_2D, image);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::NEAREST as i32);
            }
            state.bind_texture(gl, 0, None);
            let framebuffer = match framebuffer_of(gl, state, texture) {
                Ok(framebuffer) => framebuffer,
                Err(error) => {
                    delete_texture(gl, state, texture);
                    images.destroy(image);
                    return Err(error);
                }
            };
            // Pushed first, so that the slot's objects go with the generation
            // when its depth texture fails.
            self.slots.push(SlotTexture { memory, image, texture, framebuffer, depth: None });
            if keep_depth {
                let depth = depth_texture(gl, state, framebuffer, size)?;
                if let Some(slot) = self.slots.last_mut() {
                    slot.depth = Some(depth);
                }
            }
        }
        // SAFETY: as above.
        let canvas = unsafe { gl.create_texture() }.map_err(Error::failed)?;
        state.bind_texture(gl, 0, Some(canvas));
        // SAFETY: as above, with the canvas bound.
        unsafe {
            gl.tex_storage_2d(glow::TEXTURE_2D, 1, glow::RGBA8, size.width as i32, size.height as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::NEAREST as i32);
        }
        state.bind_texture(gl, 0, None);
        let read = match framebuffer_of(gl, state, canvas) {
            Ok(read) => read,
            Err(error) => {
                delete_texture(gl, state, canvas);
                return Err(error);
            }
        };
        self.canvas = Some((canvas, read));
        if keep_depth {
            self.canvas_depth = Some(depth_texture(gl, state, read, size)?);
        }
        Ok(())
    }
}

/// The GL handles of one slot's exported buffer, for blitting frames into it.
pub struct ExportedSlot {
    texture: TextureID,
    framebuffer: FramebufferID,
    has_depth: bool,
}

/// A generation's canvas and slot framebuffers, which [`ExportedGlRing`] draws
/// into and blits upside down into the selected slot's buffer.
pub struct ExportedGlTextures {
    slots: Vec<ExportedSlot>,
    canvas: TextureID,
    read_framebuffer: FramebufferID,
    canvas_depth: Option<TextureID>,
    size: Size,
}

impl ExportedGlTextures {
    /// Copies the canvas into the buffer of `slot`, upside down, with its
    /// depth and stencil when the slot keeps them, on `gl`'s context, which
    /// is current, with the state `state`.
    fn blit(&self, gl: &Gl, state: &mut State, slot: usize) -> bool {
        let Some(slot) = self.slots.get(slot) else { return false };
        let (width, height) = (self.size.width as i32, self.size.height as i32);
        state.bind_framebuffer(gl, Some(slot.framebuffer));
        state.set_scissor(gl, None);
        // SAFETY: the context is current, and both framebuffers are the
        // generation's, of its size. The read binding goes back to the one
        // that the state's cache holds.
        unsafe {
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(self.read_framebuffer));
            let mask = if slot.has_depth {
                glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT | glow::STENCIL_BUFFER_BIT
            } else {
                glow::COLOR_BUFFER_BIT
            };
            gl.blit_framebuffer(0, 0, width, height, 0, height, width, 0, mask, glow::NEAREST);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(slot.framebuffer));
        }
        true
    }
}

impl RingTextures for ExportedGlTextures {
    type Image = ExportedSlot;

    fn images(&self) -> &[ExportedSlot] {
        &self.slots
    }

    fn same_image(a: &ExportedSlot, b: &ExportedSlot) -> bool {
        a.texture == b.texture
    }

    fn size(&self) -> Size {
        self.size
    }

    fn has_depth(&self) -> bool {
        self.canvas_depth.is_some()
    }
}

/// What a slot's last frame handed the host: on Android, the sync file that
/// the host waits on until it gives the slot back.
#[cfg(target_os = "android")]
type Handed = std::os::fd::OwnedFd;
#[cfg(not(target_os = "android"))]
type Handed = Infallible;

/// The ring backend of an [`ExportedTarget`] on OpenGL: it renders into the
/// generation's canvas, blits upside down into the slot's exported buffer at
/// frame end, and hands frames over with a finished frame or (on Android) a
/// sync file.
pub struct ExportedGlRing {
    #[cfg(target_os = "android")]
    exporter: Arc<Exporter>,
    #[cfg(target_os = "android")]
    producer: SyncKind,
    consumers: SyncKinds,
}

impl RingBackend for ExportedGlRing {
    type Gpu = GlGpu;
    type Renderer = RendererBackend;
    type Textures = ExportedGlTextures;
    type Wait = Infallible;
    type Handed = Handed;

    fn new(backend: &mut RendererBackend, _textures: &ExportedGlTextures, producer: SyncKind) -> Result<Self, Error> {
        let device = backend.device().ok_or_else(|| Error::unsupported("an exported ring needs an OpenGL device"))?;
        let (producers, consumers) = sync_kinds(device);
        if !producers.contains(producer) {
            return Err(Error::unsupported(format!(
                "an exported {:?} hands no frame over with {producer:?}",
                platform::KIND
            )));
        }
        #[cfg(target_os = "android")]
        let exporter = device
            .exporter()
            .ok_or_else(|| Error::unsupported(format!("the EGL display can't render into {:?}", platform::KIND)))?;
        Ok(ExportedGlRing {
            #[cfg(target_os = "android")]
            exporter,
            #[cfg(target_os = "android")]
            producer,
            consumers,
        })
    }

    fn check_replacement(&self, _current: &ExportedGlTextures, _next: &ExportedGlTextures) -> Result<(), Error> {
        Err(Error::unsupported("an exported ring's textures are resized, not replaced"))
    }

    fn targets(_gpu: &GlGpu, _textures: &ExportedGlTextures) -> Result<TargetFormats, Error> {
        Ok(TargetFormats { color: Some(COLOR), depth_stencil: Some(DEPTH_STENCIL) })
    }

    fn import(
        gpu: &mut GlGpu,
        textures: &ExportedGlTextures,
        _slot: usize,
        depth: bool,
    ) -> Result<TextureId, GpuError> {
        let (texture, label, format) = if depth {
            let depth =
                textures.canvas_depth.ok_or_else(|| GpuError::Invalid("the ring has no depth texture".to_owned()))?;
            (depth, "exported canvas depth", DEPTH_STENCIL)
        } else {
            (textures.canvas, "exported canvas", COLOR)
        };
        let desc = TextureDesc {
            label,
            size: textures.size,
            format,
            usage: TextureUsage { render_target: true, ..TextureUsage::default() },
            mipmapped: false,
        };
        Ok(gpu.import_texture(texture, &desc))
    }

    fn wait_for(&mut self, gpu: &mut GlGpu, consumer: ConsumerSync) -> Result<Option<Infallible>, Error> {
        let kind = consumer.sync.kind;
        if !self.consumers.contains(kind) {
            return Err(Error::unsupported(format!("an exported ring waits for no {kind:?}")));
        }
        #[cfg(target_os = "android")]
        if kind == SyncKind::SyncFd
            && let Some(file) = consumer.sync_file
            && let Some(fences) = &self.exporter.fences
        {
            let _current = gpu.enter();
            fences.wait(file)?;
        }
        #[cfg(not(target_os = "android"))]
        let _ = gpu;
        Ok(None)
    }

    fn prepare_submit(&mut self, gpu: &mut GlGpu, textures: &ExportedGlTextures, slot: Option<usize>) -> bool {
        let Some(slot) = slot else {
            return true;
        };
        let ok = {
            let mut current = gpu.enter();
            let (gl, state) = current.context_mut().parts();
            textures.blit(gl, state, slot)
        };
        if ok && textures.has_depth() {
            leave_host_depth(gpu);
        }
        ok
    }

    fn producer_sync(&mut self, gpu: &mut GlGpu) -> Option<(GpuSync, Option<Handed>)> {
        #[cfg(target_os = "android")]
        if self.producer == SyncKind::SyncFd {
            use std::os::fd::AsRawFd as _;
            let fences = self.exporter.fences.as_ref()?;
            let mut current = gpu.enter();
            return match fences.signal(current.context_mut().gl()) {
                Ok(file) => {
                    let handle = file.as_raw_fd() as u64;
                    Some((GpuSync { kind: SyncKind::SyncFd, handle, value: 0 }, Some(file)))
                }
                Err(error) => {
                    tracing::error!(target: log_target::RENDER, error = %error.message, "Handing an exported frame over failed");
                    None
                }
            };
        }
        #[cfg(not(target_os = "android"))]
        let _ = gpu;
        None
    }
}

/// Frames drawn into buffers of the target's own, and queued for the host to
/// acquire.
///
/// The target's tear-down deletes its GL objects. A target dropped without
/// it destroys its buffers, and leaves its GL objects to the backend's
/// context.
pub type ExportedTarget = ring::ExportedTarget<GlExporter>;

/// An [`ExportedTarget`]'s part on OpenGL: it allocates each generation's
/// exported buffers, their `EGLImage`s, textures, framebuffers, and canvas.
pub struct GlExporter {
    exporter: Arc<Exporter>,
    layout: Layout,
    depth: usize,
    keep_depth: bool,
}

impl ring::Exporter for GlExporter {
    type Ring = ExportedGlRing;
    type Images = Objects;

    /// Fails with [`ErrorKind::Unsupported`](mln_gfx::ErrorKind) when the
    /// device can't export `kind`, a ring's layout or `producer`.
    fn new(
        backend: &mut RendererBackend,
        ring: &ExportedRing,
        kind: ExportKind,
        producer: SyncKind,
    ) -> Result<GlExporter, Error> {
        if kind != platform::KIND {
            return Err(Error::unsupported(format!("an OpenGL device here exports no {kind:?}")));
        }
        let device = backend.device().ok_or_else(|| Error::unsupported("an exported ring needs an OpenGL device"))?;
        if !sync_kinds(device).0.contains(producer) {
            return Err(Error::unsupported(format!("an exported {kind:?} hands no frame over with {producer:?}")));
        }
        let exporter = device
            .exporter()
            .ok_or_else(|| Error::unsupported(format!("the EGL display can't render into {kind:?}")))?;
        let layout = exporter
            .source
            .layout(ring)
            .ok_or_else(|| Error::unsupported(format!("the EGL display can render into no {kind:?} of the ring")))?;
        Ok(GlExporter { exporter, layout, depth: ring.depth, keep_depth: ring.keep_depth })
    }

    /// Fails with [`ErrorKind::Failed`](mln_gfx::ErrorKind) when a buffer or
    /// its GL objects can't be made.
    fn allocate(&self, backend: &mut RendererBackend, size: Size) -> Result<(Objects, ExportedGlTextures), Error> {
        let mut objects =
            Objects { exporter: Arc::clone(&self.exporter), slots: Vec::new(), canvas: None, canvas_depth: None };
        let mut gpu = mln_gfx::RendererBackend::gpu(backend);
        let mut current = gpu.enter();
        let (gl, state) = current.context_mut().parts();
        if let Err(error) = objects.make(gl, state, &self.layout, self.depth, size, self.keep_depth) {
            objects.delete(gl, state);
            return Err(error);
        }
        let Some((canvas, read_framebuffer)) = objects.canvas else {
            objects.delete(gl, state);
            return Err(Error::failed("the exported ring has no canvas"));
        };
        let slots = objects
            .slots
            .iter()
            .map(|slot| ExportedSlot {
                texture: slot.texture,
                framebuffer: slot.framebuffer,
                has_depth: slot.depth.is_some(),
            })
            .collect();
        let textures = ExportedGlTextures { slots, canvas, read_framebuffer, canvas_depth: objects.canvas_depth, size };
        Ok((objects, textures))
    }

    fn release_images(gpu: &mut GlGpu, mut objects: Objects) {
        let mut current = gpu.enter();
        let (gl, state) = current.context_mut().parts();
        objects.delete(gl, state);
    }

    /// The buffer of the frame at `slot`, its texture over it, and its depth
    /// texture when the ring keeps depth: upside down from OpenGL's rows, as
    /// the buffer's readers take them. The depth stays on the device: a
    /// dmabuf or a hardware buffer holds no depth format.
    fn frame(&self, objects: &Objects, textures: &ExportedGlTextures, slot: usize) -> Option<ExportedFrame> {
        objects.slots.get(slot).map(|texture| ExportedFrame {
            size: textures.size,
            image: texture.memory.exported(&self.layout),
            texture: NativeTexture::OpenGl {
                texture: texture.texture.0.get(),
                target: glow::TEXTURE_2D,
                internal_format: 0,
            },
            depth: texture.depth.map(|depth| FrameDepth {
                texture: NativeTexture::OpenGl {
                    texture: depth.0.get(),
                    target: glow::TEXTURE_2D,
                    internal_format: glow::DEPTH24_STENCIL8,
                },
                export: None,
            }),
        })
    }
}

/// A `GL_DEPTH24_STENCIL8` texture of `size`, attached to `framebuffer`: a
/// canvas's, which frames draw into and blits read, or a slot's, which blits
/// copy into, on `gl`'s context, which is current, with the state `state`.
fn depth_texture(gl: &Gl, state: &mut State, framebuffer: FramebufferID, size: Size) -> Result<TextureID, Error> {
    // SAFETY: the context is current (the caller's), and the texture is new;
    // the state's cache sees each binding.
    unsafe {
        let texture = gl.create_texture().map_err(Error::failed)?;
        state.bind_texture(gl, 0, Some(texture));
        gl.tex_storage_2d(glow::TEXTURE_2D, 1, glow::DEPTH24_STENCIL8, size.width as i32, size.height as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::NEAREST as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::NEAREST as i32);
        state.bind_texture(gl, 0, None);
        state.bind_framebuffer(gl, Some(framebuffer));
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::DEPTH_STENCIL_ATTACHMENT,
            glow::TEXTURE_2D,
            Some(texture),
            0,
        );
        let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
        state.bind_framebuffer(gl, None);
        if status != glow::FRAMEBUFFER_COMPLETE {
            delete_texture(gl, state, texture);
            return Err(Error::failed(format!("a depth texture makes no complete framebuffer: status {status:#x}")));
        }
        Ok(texture)
    }
}
