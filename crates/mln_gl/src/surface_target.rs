// The target of a native window: frames presented to an EGL window surface
// on a Wayland surface, an X11 window, an Android `ANativeWindow` or an
// OpenHarmony window, from an OpenGL ES 3.0 context of the window's display.
//
// As on the other window backends, an overlay can draw over each frame
// before it is presented (an app's controls), and a presented frame can be
// copied.

use std::ffi::{c_int, c_ulong, c_void};
use std::sync::Arc;

use khronos_egl as egl;
use mln_gfx::frame::{FrameImage, FrameTarget, Handoff};
use mln_gfx::gpu::{TextureRegion, read_texels};
use mln_gfx::window::raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use mln_gfx::{Error, FramePixels, Size, Window};
use parking_lot::Mutex;

use crate::egl::{Egl, library};
use crate::frame_image::{FrameImports, default_framebuffer};
use crate::gpu::GlGpu;
pub use crate::overlay::{Overlay, OverlayTarget};
use crate::renderer_backend::{PlatformContext, RendererBackend};
use crate::{log_target, overlay};

/// The window to present to, as its windowing system names it.
#[derive(Clone, Copy)]
enum WindowHandle {
    /// A `wl_display` and a `wl_surface` of it.
    Wayland { display: *mut c_void, surface: *mut c_void },
    /// An Xlib `Display` and a window of it, with the ID of the window's
    /// visual, or 0 for one that isn't known.
    Xlib { display: *mut c_void, window: c_ulong, visual_id: c_ulong },
    /// An `ANativeWindow`, on Android's one display.
    #[cfg(target_os = "android")]
    Android { window: *mut c_void },
    /// An `OpenHarmony` `OHNativeWindow`, which EGL's default display draws.
    Ohos { window: *mut c_void },
}

impl WindowHandle {
    fn of(window: &dyn Window) -> Result<WindowHandle, String> {
        let display = window.display_handle().map_err(|e| format!("The window has no display: {e}"))?;
        let handle = window.window_handle().map_err(|e| format!("The window has no handle: {e}"))?;
        match (display.as_raw(), handle.as_raw()) {
            (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(window)) => {
                Ok(WindowHandle::Wayland { display: display.display.as_ptr(), surface: window.surface.as_ptr() })
            }
            (RawDisplayHandle::Xlib(display), RawWindowHandle::Xlib(window)) => Ok(WindowHandle::Xlib {
                display: display
                    .display
                    .ok_or("The window's X11 display is the default one, which EGL can't share.")?
                    .as_ptr(),
                window: window.window,
                visual_id: window.visual_id,
            }),
            #[cfg(target_os = "android")]
            (RawDisplayHandle::Android(_), RawWindowHandle::AndroidNdk(window)) => {
                Ok(WindowHandle::Android { window: window.a_native_window.as_ptr() })
            }
            (RawDisplayHandle::Ohos(_), RawWindowHandle::OhosNdk(window)) => {
                Ok(WindowHandle::Ohos { window: window.native_window.as_ptr() })
            }
            _ => Err("The window is no Wayland surface, Xlib window, Android window or OpenHarmony window.".to_owned()),
        }
    }
}

/// `EGL_PLATFORM_X11_KHR` and `EGL_PLATFORM_WAYLAND_KHR`.
const PLATFORM_X11_KHR: egl::Enum = 0x31D5;
const PLATFORM_WAYLAND_KHR: egl::Enum = 0x31D8;

type WlEglWindowCreate = unsafe extern "C" fn(*mut c_void, c_int, c_int) -> *mut c_void;
type WlEglWindowResize = unsafe extern "C" fn(*mut c_void, c_int, c_int, c_int, c_int);
type WlEglWindowDestroy = unsafe extern "C" fn(*mut c_void);

#[cfg(target_os = "android")]
#[link(name = "android")]
unsafe extern "C" {
    fn ANativeWindow_getFormat(window: *mut c_void) -> i32;
}

#[cfg(target_env = "ohos")]
#[link(name = "native_window")]
unsafe extern "C" {
    fn OH_NativeWindow_NativeWindowHandleOpt(window: *mut c_void, code: c_int, ...) -> i32;
}

/// Gives an `OpenHarmony` window's buffers `size`, which EGL draws the window's
/// surface at. A window's own geometry is its consumer's default size, which
/// may differ from the frames' or be none, and EGL makes no surface of a
/// window without one.
#[cfg(target_env = "ohos")]
fn set_ohos_buffer_geometry(window: *mut c_void, size: Size) {
    /// `SET_BUFFER_GEOMETRY`, of `NativeWindowOperation`.
    const SET_BUFFER_GEOMETRY: c_int = 0;
    let dimension = |pixels: u32| c_int::try_from(pixels.max(1)).unwrap_or(c_int::MAX);
    // SAFETY: the live window, and the operation's two `int32_t` arguments.
    let status = unsafe {
        OH_NativeWindow_NativeWindowHandleOpt(
            window,
            SET_BUFFER_GEOMETRY,
            dimension(size.width),
            dimension(size.height),
        )
    };
    if status != 0 {
        tracing::error!(target: log_target::GRAPHICS_BACKEND, error = %status, "Setting the window's buffer geometry failed");
    }
}

/// An EGL display that the library initialized for windows of a native
/// display, and how many windows use it.
struct SharedDisplay {
    native: usize,
    display: usize,
    users: usize,
}

/// The displays of the windows that present now, by native display. The
/// last window of one terminates it: EGL hands out the same display for
/// another native display at the same address, which a host's new Wayland
/// or X11 connection may have once the old one closed, and that display
/// would still hold the old connection's objects.
static SHARED_DISPLAYS: Mutex<Vec<SharedDisplay>> = Mutex::new(Vec::new());

/// A window's use of its EGL display, which it gives up when dropped: it
/// terminates a display that the library initialized for the windows of a
/// native display, after their last one.
struct DisplayUse {
    egl: &'static Egl,
    display: egl::Display,
    /// The native display, for a display of the windows' own.
    native: Option<usize>,
}

impl DisplayUse {
    /// The initialized EGL display of `native_display`, on `platform` where
    /// EGL has platform displays. The windows of a native display share the
    /// display that the library initialized for the first of them; a display
    /// that someone else initialized stays theirs.
    ///
    /// # Safety
    ///
    /// `native_display` is a live display of `platform`, or EGL's default
    /// one.
    unsafe fn acquire(
        egl: &'static Egl,
        platform: Option<egl::Enum>,
        native_display: *mut c_void,
    ) -> Result<DisplayUse, String> {
        let mut shared = SHARED_DISPLAYS.lock();
        let native = native_display as usize;
        if let Some(entry) = shared.iter_mut().find(|entry| entry.native == native) {
            entry.users += 1;
            // SAFETY: the display that EGL gave for the native display.
            let display = unsafe { egl::Display::from_ptr(entry.display as egl::EGLDisplay) };
            return Ok(DisplayUse { egl, display, native: Some(native) });
        }
        // SAFETY: the caller's contract.
        let display = unsafe {
            egl.upcast::<egl::EGL1_5>()
                .zip(platform)
                .and_then(|(egl15, platform)| {
                    egl15.get_platform_display(platform, native_display, &[egl::ATTRIB_NONE]).ok()
                })
                .or_else(|| egl.get_display(native_display))
        }
        .ok_or("Failed to obtain an EGL display for the window.")?;
        // EGL answers a query only on an initialized display. The default
        // display is the process's, which the library never terminates.
        let initialized_here = egl.query_string(Some(display), egl::VENDOR).is_err();
        egl.initialize(display).map_err(|e| format!("eglInitialize() failed: {e}"))?;
        let native = (initialized_here && native_display != egl::DEFAULT_DISPLAY).then_some(native);
        if let Some(native) = native {
            shared.push(SharedDisplay { native, display: display.as_ptr() as usize, users: 1 });
        }
        Ok(DisplayUse { egl, display, native })
    }
}

impl Drop for DisplayUse {
    fn drop(&mut self) {
        let Some(native) = self.native else { return };
        let mut shared = SHARED_DISPLAYS.lock();
        let Some(index) = shared.iter().position(|entry| entry.native == native) else { return };
        shared[index].users -= 1;
        if shared[index].users == 0 {
            shared.remove(index);
            if let Err(e) = self.egl.terminate(self.display) {
                tracing::error!(target: log_target::GRAPHICS_BACKEND, error = %e, "eglTerminate() failed");
            }
        }
    }
}

/// Where the context is current.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ContextState {
    /// Without a surface, between frames: EGL may pick the surface's next
    /// buffer, at the window's size then, as soon as the context is made
    /// current on it, so a resize has to reach the window before that.
    Idle,
    /// Presenting, but not on the window's surface: EGL can make no surface
    /// of the window, or the window went away under the surface, as an
    /// `OpenHarmony` window does with its consumer.
    PresentingOffSurface,
    /// Presenting on the window's surface: from a frame's beginning until it
    /// is presented, or always where EGL makes no context current without a
    /// surface.
    PresentingOnSurface,
}

impl ContextState {
    fn is_presenting(self) -> bool {
        self != ContextState::Idle
    }

    fn is_on_surface(self) -> bool {
        self == ContextState::PresentingOnSurface
    }
}

/// The context, and the window surface it is current on, which the
/// backend's platform context owns.
pub(crate) struct EglWindow {
    egl: &'static Egl,
    display: egl::Display,
    config: egl::Config,
    context: egl::Context,
    handle: WindowHandle,
    /// libwayland-egl, which makes the `wl_egl_window` EGL draws a Wayland
    /// surface through.
    wayland_egl: Option<libloading::Library>,
    /// The size of the window's surface.
    size: Size,
    swap_interval: egl::Int,
    /// Whether EGL makes the context current without a surface
    /// (`EGL_KHR_surfaceless_context`).
    surfaceless: bool,
    /// Made when the context is first made current to present.
    surface: Option<egl::Surface>,
    context_state: ContextState,
    wl_egl_window: *mut c_void,
    /// The display's use, given up after the context is gone.
    _display_use: DisplayUse,
    /// What `handle` names, which stays open until the context and the
    /// display are gone.
    _window: Arc<dyn Window>,
}

impl EglWindow {
    fn new(window: Arc<dyn Window>, size: Size, cap_frame_rate: bool) -> Result<Self, String> {
        let handle = WindowHandle::of(&*window)?;
        let egl = library()?;
        let (platform, native_display, wayland) = match handle {
            WindowHandle::Wayland { display, .. } => (Some(PLATFORM_WAYLAND_KHR), display, true),
            WindowHandle::Xlib { display, .. } => (Some(PLATFORM_X11_KHR), display, false),
            #[cfg(target_os = "android")]
            WindowHandle::Android { .. } => (None, egl::DEFAULT_DISPLAY, false),
            // OpenHarmony's windows are all of EGL's default display.
            WindowHandle::Ohos { .. } => (None, egl::DEFAULT_DISPLAY, false),
        };
        // SAFETY: the native display is the live one of `window`, or EGL's
        // default one.
        let display_use = unsafe { DisplayUse::acquire(egl, platform, native_display) }?;
        let display = display_use.display;
        egl.bind_api(egl::OPENGL_ES_API).map_err(|e| format!("Error setting the EGL rendering API: {e}"))?;
        let attributes = [
            egl::RENDERABLE_TYPE,
            egl::OPENGL_ES3_BIT,
            egl::SURFACE_TYPE,
            egl::WINDOW_BIT,
            egl::RED_SIZE,
            8,
            egl::GREEN_SIZE,
            8,
            egl::BLUE_SIZE,
            8,
            egl::DEPTH_SIZE,
            24,
            egl::STENCIL_SIZE,
            8,
            egl::NONE,
        ];
        let count = egl
            .matching_config_count(display, &attributes)
            .map_err(|e| format!("Failed to choose an EGL config: {e}"))?;
        let mut configs = Vec::with_capacity(count);
        egl.choose_config(display, &attributes, &mut configs)
            .map_err(|e| format!("Failed to choose an EGL config: {e}"))?;
        let attribute = |config, attribute| egl.get_config_attrib(display, config, attribute).ok();
        // An X11 window takes the surfaces of its visual only, and an
        // Android window keeps the format that its host gave it, which is
        // its config's native visual. Elsewhere, a config without alpha: the
        // window is opaque, as the map's frames are, and a compositor would
        // blend what alpha they have left.
        let visual_id = match handle {
            WindowHandle::Xlib { visual_id, .. } => egl::Int::try_from(visual_id).ok(),
            // SAFETY: the window is the live one of `window`.
            #[cfg(target_os = "android")]
            WindowHandle::Android { window } => Some(unsafe { ANativeWindow_getFormat(window) }),
            WindowHandle::Wayland { .. } | WindowHandle::Ohos { .. } => None,
        };
        let of_visual = visual_id.filter(|visual_id| *visual_id > 0).and_then(|visual_id| {
            configs.iter().find(|&&config| attribute(config, egl::NATIVE_VISUAL_ID) == Some(visual_id))
        });
        let opaque = || configs.iter().find(|&&config| attribute(config, egl::ALPHA_SIZE) == Some(0));
        let config = *of_visual
            .or_else(opaque)
            .or(configs.first())
            .ok_or("No EGL config for a window with a depth and a stencil buffer.")?;
        let context = egl
            .create_context(display, config, None, &[egl::CONTEXT_CLIENT_VERSION, 3, egl::NONE])
            .map_err(|e| format!("Error creating the EGL context object: {e}"))?;
        let wayland_egl = if wayland {
            // SAFETY: libwayland-egl has no initializers with requirements.
            match unsafe { libloading::Library::new("libwayland-egl.so.1") } {
                Ok(library) => Some(library),
                Err(e) => {
                    let _ = egl.destroy_context(display, context);
                    return Err(format!("Failed to load libwayland-egl: {e}"));
                }
            }
        } else {
            None
        };
        Ok(EglWindow {
            egl,
            display,
            config,
            context,
            handle,
            wayland_egl,
            size,
            // A Wayland compositor shows whole frames whenever they come,
            // and a swap that waits for it would wait forever on a hidden
            // window. OpenHarmony's compositor queues them as Android's does,
            // and the host paces its frames to the display.
            swap_interval: egl::Int::from(cap_frame_rate && matches!(handle, WindowHandle::Xlib { .. })),
            surfaceless: true,
            surface: None,
            context_state: ContextState::Idle,
            wl_egl_window: std::ptr::null_mut(),
            _display_use: display_use,
            _window: window,
        })
    }

    /// The window surface, made on first use.
    fn surface(&mut self) -> Option<egl::Surface> {
        if let Some(surface) = self.surface {
            return Some(surface);
        }
        let size = self.size;
        let native_window = match self.handle {
            WindowHandle::Wayland { surface, .. } => {
                let library = self.wayland_egl.as_ref()?;
                // SAFETY: the symbol has this signature, and the surface is
                // the live one of `_window`.
                let window = unsafe {
                    let create = library.get::<WlEglWindowCreate>(b"wl_egl_window_create\0").ok()?;
                    create(surface, size.width.max(1) as c_int, size.height.max(1) as c_int)
                };
                self.wl_egl_window = window;
                window
            }
            WindowHandle::Xlib { window, .. } => window as *mut c_void,
            #[cfg(target_os = "android")]
            WindowHandle::Android { window } => window,
            WindowHandle::Ohos { window } => {
                #[cfg(target_env = "ohos")]
                set_ohos_buffer_geometry(window, size);
                window
            }
        };
        // SAFETY: the native window is the live one of `_window`, or the
        // `wl_egl_window` just made of it.
        match unsafe { self.egl.create_window_surface(self.display, self.config, native_window, None) } {
            Ok(surface) => {
                self.surface = Some(surface);
                Some(surface)
            }
            Err(e) => {
                tracing::error!(target: log_target::GRAPHICS_BACKEND, error = %e, "Could not create a window surface");
                None
            }
        }
    }

    /// Makes the context current: on the window's surface while the window
    /// is the context's to present to, and without a surface while it isn't
    /// (which needs `EGL_KHR_surfaceless_context`).
    fn make_current(&mut self) -> Result<(), egl::Error> {
        if !self.context_state.is_presenting() {
            return self.egl.make_current(self.display, None, None, Some(self.context));
        }
        self.context_state = ContextState::PresentingOffSurface;
        let first = self.surface.is_none();
        let surface = self.surface();
        self.egl.make_current(self.display, surface, surface, Some(self.context))?;
        self.context_state = match surface {
            Some(_) => ContextState::PresentingOnSurface,
            None => ContextState::PresentingOffSurface,
        };
        if first && surface.is_some() {
            let _ = self.egl.swap_interval(self.display, self.swap_interval);
        }
        Ok(())
    }

    fn resize(&mut self, size: Size) {
        self.size = size;
        // The surface takes the new geometry with its next buffer. A surface
        // not made yet sets it when it is.
        #[cfg(target_env = "ohos")]
        if let (WindowHandle::Ohos { window }, Some(_)) = (self.handle, self.surface) {
            set_ohos_buffer_geometry(window, size);
        }
        let window = self.wl_egl_window;
        if !window.is_null()
            && let Some(library) = &self.wayland_egl
        {
            // SAFETY: the symbol has this signature, and the window is live.
            unsafe {
                if let Ok(resize) = library.get::<WlEglWindowResize>(b"wl_egl_window_resize\0") {
                    resize(window, size.width.max(1) as c_int, size.height.max(1) as c_int, 0, 0);
                }
            }
        }
    }

    /// Presents the frame, and returns whether the window took it: not when
    /// the window went away, which leaves its surface invalid.
    fn swap(&self) -> bool {
        let Some(surface) = self.surface else { return false };
        match self.egl.swap_buffers(self.display, surface) {
            Ok(()) => true,
            Err(e) => {
                tracing::error!(target: log_target::GRAPHICS_BACKEND, error = %e, "eglSwapBuffers() failed");
                false
            }
        }
    }

    /// Makes no context current on this thread.
    fn clear_current(&mut self) -> Result<(), egl::Error> {
        // A presenting context stays presenting, so it is made current on the
        // window's surface again, which is the only way where EGL makes no
        // context current without a surface.
        if self.context_state.is_on_surface() {
            self.context_state = ContextState::PresentingOffSurface;
        }
        self.egl.make_current(self.display, None, None, None)
    }

    /// Stops presenting to the window: destroys the surface, which the
    /// context leaves first, staying current without a surface where it is
    /// `current`.
    fn release_surface(&mut self, current: bool) {
        self.context_state = ContextState::Idle;
        let left = if current { self.make_current() } else { self.clear_current() };
        if let Err(e) = left {
            tracing::error!(target: log_target::GRAPHICS_BACKEND, error = %e, "Leaving the window's surface failed");
        }
        if let Some(surface) = self.surface.take() {
            let _ = self.egl.destroy_surface(self.display, surface);
        }
        let window = std::mem::replace(&mut self.wl_egl_window, std::ptr::null_mut());
        if !window.is_null()
            && let Some(library) = &self.wayland_egl
        {
            // SAFETY: the symbol has this signature, and nothing uses the
            // window any more.
            unsafe {
                if let Ok(destroy) = library.get::<WlEglWindowDestroy>(b"wl_egl_window_destroy\0") {
                    destroy(window);
                }
            }
        }
    }
}

impl Drop for EglWindow {
    fn drop(&mut self) {
        self.release_surface(false);
        let _ = self.egl.destroy_context(self.display, self.context);
    }
}

/// The backend's platform context: the window's context, and its surface.
struct WindowContext(EglWindow);

impl PlatformContext for WindowContext {
    fn make_current(&mut self) {
        if let Err(e) = self.0.make_current() {
            tracing::error!(target: log_target::GRAPHICS_BACKEND, error = %e, "Switching OpenGL context failed");
        }
    }

    fn done_current(&mut self) {
        if let Err(e) = self.0.clear_current() {
            tracing::error!(target: log_target::GRAPHICS_BACKEND, error = %e, "Removing OpenGL context failed");
        }
    }

    fn window(&mut self) -> Option<&mut EglWindow> {
        Some(&mut self.0)
    }
}

/// Frames presented to a window, from a GL context of the window's own,
/// which the backend's `GlGpu` owns with the window's surface.
///
/// The target's tear-down stops presenting to the window and drops the
/// overlay with the context current. A target dropped without it leaves the
/// window's surface to the backend, which destroys it when it drops.
pub struct SurfaceTarget {
    overlay: Option<Overlay>,
    readback_requested: bool,
    readback: Option<FramePixels>,
    size: Size,
    /// The frame's default framebuffer, imported into the backend's `GlGpu`.
    image: FrameImports,
    /// Whether a frame began and hasn't ended. Until it ends, each
    /// `begin_frame` returns its image, as [`FrameTarget`] asks, even when
    /// the window went away in between.
    in_frame: bool,
}

impl SurfaceTarget {
    /// A backend on a context of `window`'s display, and a target that
    /// presents frames of `framebuffer_size` pixels to `window`, a Wayland
    /// surface, an Xlib window, an Android window or an `OpenHarmony`
    /// window, which it keeps. It takes the window over with its first frame,
    /// not before: until then another target may present to it. With
    /// `cap_frame_rate`, presenting to an X11 or Android window waits for the
    /// display.
    ///
    /// Fails with [`ErrorKind::Failed`](mln_gfx::ErrorKind) when EGL has no
    /// OpenGL ES 3.0 context for the window.
    pub fn with_backend(
        window: Arc<dyn Window>,
        framebuffer_size: Size,
        cap_frame_rate: bool,
    ) -> Result<(RendererBackend, SurfaceTarget), Error> {
        let mut window = EglWindow::new(window, framebuffer_size, cap_frame_rate).map_err(Error::failed)?;
        // glow asks the context what it is, so it has to be current: without
        // a surface where EGL can, which leaves the window alone.
        if window.make_current().is_err() {
            window.surfaceless = false;
            window.context_state = ContextState::PresentingOffSurface;
            window.make_current().map_err(|e| Error::failed(format!("Switching OpenGL context failed: {e}")))?;
        }
        // SAFETY: the context is current, and EGL gives the functions of its
        // API.
        let gl = unsafe {
            glow::Context::from_loader_function(|name| {
                window.egl.get_proc_address(name).map_or(std::ptr::null(), |function| function as *const c_void)
            })
        };
        let _ = window.clear_current();
        let backend = RendererBackend::from_parts(gl, Box::new(WindowContext(window)));
        let target = SurfaceTarget {
            overlay: None,
            readback_requested: false,
            readback: None,
            size: framebuffer_size,
            image: FrameImports::default(),
            in_frame: false,
        };
        Ok((backend, target))
    }

    /// The size of the frames, in physical pixels.
    #[must_use]
    pub fn size(&self) -> Size {
        self.size
    }

    /// Draws `overlay` over each frame from now on, or nothing. The overlay
    /// it had goes with the context of `gpu`, the backend's, current.
    pub fn set_overlay(&mut self, gpu: &mut GlGpu, overlay: Option<Overlay>) {
        let _current = gpu.enter();
        self.overlay = overlay;
    }

    /// Copies the next frame presented (see `take_readback`).
    pub fn request_readback(&mut self) {
        self.readback_requested = true;
    }

    /// The frame copied after `request_readback`, once presented.
    pub fn take_readback(&mut self) -> Option<FramePixels> {
        self.readback.take()
    }
}

impl FrameTarget for SurfaceTarget {
    type Gpu = GlGpu;

    /// The window has `size` pixels from now on, which the next frame
    /// draws.
    fn resize(&mut self, _gpu: &mut GlGpu, size: Size) {
        self.size = size;
    }

    /// Takes the window over. A frame begins while the context is current
    /// on the window's surface, and not when EGL makes no surface of the
    /// window or the window went away.
    fn begin_frame(&mut self, gpu: &mut GlGpu) -> Option<FrameImage> {
        let size = self.size;
        let on_surface = {
            let mut current = gpu.enter();
            let window = current.context_mut().platform().window()?;
            if window.size != size {
                window.resize(size);
            }
            if !window.context_state.is_presenting() {
                // The context is current without a surface: make it current
                // on the window's.
                window.context_state = ContextState::PresentingOnSurface;
                if let Err(e) = window.make_current() {
                    tracing::error!(target: log_target::GRAPHICS_BACKEND, error = %e, "Switching OpenGL context failed");
                }
            }
            window.context_state.is_on_surface()
        };
        if !self.in_frame && !on_surface {
            return None;
        }
        let image = self.image.get_or_import(|| default_framebuffer(gpu, size))?;
        self.in_frame = true;
        Some(image)
    }

    /// Presents the frame, with the overlay over it. A frame that the window
    /// doesn't take, having gone away, is dropped.
    fn end_frame(&mut self, gpu: &mut GlGpu) -> Handoff {
        self.in_frame = false;
        let Some(image) = self.image.get() else {
            return Handoff::Dropped;
        };
        let mut current = gpu.enter();
        let gpu = &mut *current;
        if let Some(overlay) = self.overlay.as_mut() {
            overlay::draw(overlay, gpu.context_mut(), self.size);
        }
        if std::mem::take(&mut self.readback_requested) {
            match read_texels(gpu, image.color, TextureRegion::whole(image.size)) {
                Ok(texels) => self.readback = Some(FramePixels { size: image.size, data: texels }),
                Err(error) => {
                    tracing::error!(target: log_target::RENDER, error = %error, "Reading a window's frame back failed");
                }
            }
        }
        self.image.release(gpu);
        let Some(window) = gpu.context_mut().platform().window() else {
            return Handoff::Dropped;
        };
        let swapped = window.swap();
        if window.surfaceless {
            window.context_state = ContextState::Idle;
        }
        if swapped { Handoff::Presented } else { Handoff::Dropped }
    }

    /// Stops presenting to the window: the overlay goes with the context
    /// current, which then leaves the window's surface, and destroys it.
    fn tear_down(&mut self, gpu: &mut GlGpu) {
        self.in_frame = false;
        self.image.release(gpu);
        let mut current = gpu.enter();
        self.overlay = None;
        if let Some(window) = current.context_mut().platform().window() {
            window.release_surface(true);
        }
    }
}
