// Frames presented to a window's surface through a swapchain. The window
// stays with the host, which hands over its handles and reports framebuffer
// resizes through `resize`.
//
// - Without `cap_frame_rate`, the target takes the immediate present mode,
//   then mailbox, then FIFO (`present_mode`).
// - A resize rebuilds the swapchain before the next frame: a Wayland surface
//   has the size of its swapchain's images, so a late rebuild shows frames
//   of the old size scaled. An empty framebuffer keeps the swapchain as it
//   is.
// - No target is made on a surface whose extent is empty, as a minimized
//   window's is (`on_surface`). Once a target's surface has such an extent,
//   the frame whose acquire or present finds the swapchain out of date has
//   its rebuild fail and presents nothing, and the target takes no frame
//   until the surface has an extent again (`begin_frame`). On Windows the
//   extent is asked for before each frame too, since a WSI may go on
//   presenting to a minimized window, as Mesa's software one can; elsewhere
//   only when the swapchain is gone, since on X11 the query is a round trip
//   to the server.
// - `request_readback` copies a presented frame into an image, and
//   `set_overlay` draws over each frame before it is presented, such as an
//   app's controls over the map.

use std::sync::Arc;

use ash::vk;
use mln_gfx::frame::{FrameImage, FrameTarget, Handoff};
use mln_gfx::{Error, FramePixels, RendererBackend as _, Size, Window};

use crate::device::Device;
use crate::gpu::VulkanGpu;
use crate::renderer_backend::{RendererBackend, SurfaceProvider};
use crate::surface_resource::SurfaceResource;
use crate::window::WindowSurface;

/// The host's `VkSurfaceKHR`, which stays the host's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HostSurface(vk::SurfaceKHR);

impl HostSurface {
    /// # Safety
    ///
    /// `surface` is a live surface of the instance of the device that the
    /// targets on it render on, and it outlives them.
    #[must_use]
    pub unsafe fn from_raw(surface: u64) -> HostSurface {
        use ash::vk::Handle as _;
        HostSurface(vk::SurfaceKHR::from_raw(surface))
    }
}

/// What an overlay draws with ([`SurfaceTarget::set_overlay`]): a command
/// buffer of its own, inside a render pass over the frame's image that
/// keeps what the map drew, submitted after the frame's commands.
pub struct OverlayTarget<'a> {
    /// The backend's `Gpu`, for the overlay's buffers and textures. What
    /// the overlay writes to them now is written before its commands run,
    /// and what it destroys goes once they are done
    /// ([`VulkanGpu::destroy_later`] for its own objects).
    pub gpu: &'a mut VulkanGpu,
    pub device: &'a ash::Device,
    /// The overlay's command buffer, which it records its draws into.
    pub command_buffer: vk::CommandBuffer,
    /// The render pass the command buffer is in, for the overlay's
    /// pipelines: one color attachment of the surface's format, no depth or
    /// stencil. It is the same for every frame of a surface format.
    pub render_pass: vk::RenderPass,
    /// The size of the frame's image, in physical pixels.
    pub size: Size,
}

/// Draws over each frame of a [`SurfaceTarget`]
/// ([`set_overlay`](SurfaceTarget::set_overlay)).
pub trait Overlay {
    /// Records the overlay's draws over a frame.
    fn draw(&mut self, target: &mut OverlayTarget<'_>);

    /// Destroys what the overlay made on `gpu`, which no frame it records
    /// will use: it is replaced, or its target goes.
    fn destroy(&mut self, gpu: &mut VulkanGpu);
}

/// The frame rate capping mode: either capped to the display's refresh or uncapped.
#[derive(Clone, Copy)]
pub(crate) enum FrameRateMode {
    Capped,
    Uncapped,
}

/// The mode a surface that has the modes `available` presents in: without
/// tearing when the frame rate is capped, and otherwise without waiting for
/// the display, tearing (immediate) rather than not (mailbox). Every surface
/// has FIFO.
///
/// A capped surface prefers mailbox to FIFO, as the WebGPU backend does:
/// FIFO blocks acquiring and presenting on Wayland while the window isn't
/// visible, which stalls the thread that renders.
#[must_use]
pub(crate) fn present_mode(mode: FrameRateMode, available: &[vk::PresentModeKHR]) -> vk::PresentModeKHR {
    let preferred: &[vk::PresentModeKHR] = match mode {
        FrameRateMode::Capped => &[vk::PresentModeKHR::MAILBOX],
        FrameRateMode::Uncapped => &[vk::PresentModeKHR::IMMEDIATE, vk::PresentModeKHR::MAILBOX],
    };
    preferred.iter().copied().find(|mode| available.contains(mode)).unwrap_or(vk::PresentModeKHR::FIFO)
}

/// `GLFWVulkanBackend`'s swapchain without the window: frames presented to
/// a window's surface.
pub struct SurfaceTarget {
    resource: SurfaceResource,
    size: Size,
    /// Whether the swapchain is rebuilt before the next frame.
    rebuild: bool,
    /// Whether `take_readback` has a frame to wait for or to return.
    readback_requested: bool,
}

impl SurfaceTarget {
    /// A presenting backend on `device` and a target that presents to `window`
    /// through a swapchain of `framebuffer_size` physical pixels. With
    /// `cap_frame_rate` off, frames are presented without waiting for the
    /// display where the surface can (`present_mode`).
    ///
    /// Fails as [`RendererBackend::presenting`] and [`new`](Self::new) do.
    pub fn with_backend(
        device: &Device,
        window: Arc<dyn Window>,
        framebuffer_size: Size,
        cap_frame_rate: bool,
    ) -> Result<(RendererBackend, SurfaceTarget), Error> {
        let provider = Box::new(WindowSurface::new(window)?);
        let frame_rate_mode = if cap_frame_rate { FrameRateMode::Capped } else { FrameRateMode::Uncapped };
        Self::with_backend_from_provider(device, provider, framebuffer_size, frame_rate_mode)
    }

    /// [`with_backend`](Self::with_backend) for the surfaces `provider`
    /// makes, which may be of no window, such as `VK_EXT_headless_surface`'s.
    pub(crate) fn with_backend_from_provider(
        device: &Device,
        provider: Box<dyn SurfaceProvider>,
        framebuffer_size: Size,
        frame_rate_mode: FrameRateMode,
    ) -> Result<(RendererBackend, SurfaceTarget), Error> {
        let mut backend = RendererBackend::presenting(device)?;
        let target = Self::from_provider(&mut backend, provider, framebuffer_size, frame_rate_mode)?;
        Ok((backend, target))
    }

    /// A target on `backend`, a presenting backend, that presents to
    /// `window`.
    ///
    /// Fails with [`ErrorKind::Unsupported`](mln_gfx::ErrorKind) when the
    /// backend can't present to the window, or Vulkan has no surface for it,
    /// with [`ErrorKind::InvalidState`](mln_gfx::ErrorKind) when the
    /// window's surface has an empty extent, as a minimized window's has,
    /// and with [`ErrorKind::Failed`](mln_gfx::ErrorKind) when the window
    /// gets no surface or swapchain.
    pub fn new(
        backend: &mut RendererBackend,
        window: Arc<dyn Window>,
        framebuffer_size: Size,
        cap_frame_rate: bool,
    ) -> Result<SurfaceTarget, Error> {
        let provider = Box::new(WindowSurface::new(window)?);
        let frame_rate_mode = if cap_frame_rate { FrameRateMode::Capped } else { FrameRateMode::Uncapped };
        Self::from_provider(backend, provider, framebuffer_size, frame_rate_mode)
    }

    /// [`new`](Self::new) for the surfaces `provider` makes.
    pub(crate) fn from_provider(
        backend: &mut RendererBackend,
        provider: Box<dyn SurfaceProvider>,
        framebuffer_size: Size,
        frame_rate_mode: FrameRateMode,
    ) -> Result<SurfaceTarget, Error> {
        let shared = &backend.device().shared;
        let missing = provider.instance_extensions().into_iter().find(|name| !shared.has_instance_extension(name));
        if let Some(name) = missing {
            return Err(Error::unsupported(format!("The Vulkan instance lacks {}", name.to_string_lossy())));
        }
        let surface = provider.create_surface(shared.entry(), shared.instance())?;
        Self::on_surface(backend, surface, Some(provider), framebuffer_size, frame_rate_mode)
    }

    /// A target on `backend`, a presenting backend, that presents to the
    /// host's `surface`, which stays the host's: the target destroys the
    /// swapchain it makes, but not the surface, and can't make the surface
    /// again when it is lost.
    ///
    /// Fails with [`ErrorKind::Unsupported`](mln_gfx::ErrorKind) when the
    /// device's queue can't present to the surface, with
    /// [`ErrorKind::InvalidState`](mln_gfx::ErrorKind) when the surface has
    /// an empty extent, and with [`ErrorKind::Failed`](mln_gfx::ErrorKind)
    /// when the surface gets no swapchain.
    pub fn on_host_surface(
        backend: &mut RendererBackend,
        surface: HostSurface,
        framebuffer_size: Size,
        cap_frame_rate: bool,
    ) -> Result<SurfaceTarget, Error> {
        let frame_rate_mode = if cap_frame_rate { FrameRateMode::Capped } else { FrameRateMode::Uncapped };
        Self::on_surface(backend, surface.0, None, framebuffer_size, frame_rate_mode)
    }

    /// A target that presents to `surface`, which the target owns when
    /// `provider` made it, and which `provider` makes again when it is lost.
    /// A surface the queue can't present to fails with `Unsupported`, and
    /// one of an empty extent, such as a minimized window's, with
    /// `InvalidState`. Either is destroyed when the target would own it.
    fn on_surface(
        backend: &mut RendererBackend,
        surface: vk::SurfaceKHR,
        provider: Option<Box<dyn SurfaceProvider>>,
        framebuffer_size: Size,
        frame_rate_mode: FrameRateMode,
    ) -> Result<SurfaceTarget, Error> {
        let device = backend.device();
        let shared = &device.shared;
        let (Some(surface_loader), Some(_)) = (shared.surface(), shared.swapchain()) else {
            return Err(Error::unsupported("The Vulkan device presents to no windows"));
        };
        // SAFETY: the surface is the instance's, and the queue family the
        // physical device's.
        let supported = unsafe {
            surface_loader.get_physical_device_surface_support(
                shared.physical_device(),
                shared.queue_family_index(),
                surface,
            )
        };
        if supported != Ok(true) {
            if provider.is_some() {
                // SAFETY: nothing was made on the surface, which is the
                // target's.
                unsafe { surface_loader.destroy_surface(surface, None) };
            }
            return Err(Error::unsupported("The Vulkan device's queue can't present to the surface"));
        }
        if crate::surface_resource::surface_extent(device, surface).is_some_and(is_empty) {
            if provider.is_some() {
                // SAFETY: nothing was made on the surface, which is the
                // target's.
                unsafe { surface_loader.destroy_surface(surface, None) };
            }
            return Err(Error::invalid_state("The window is minimized or has no client area"));
        }
        // SAFETY: the surface is the instance's, and the device presents to
        // it.
        let present_modes = unsafe {
            surface_loader
                .get_physical_device_surface_present_modes(shared.physical_device(), surface)
                .unwrap_or_default()
        };
        let resource = SurfaceResource::new(
            backend.gpu(),
            framebuffer_size,
            surface,
            provider,
            present_mode(frame_rate_mode, &present_modes),
        );
        if !resource.has_platform_surface() {
            return Err(Error::failed("The window has no Vulkan surface"));
        }
        // A window without a size yet gets its swapchain with one.
        if resource.image_count() == 0 && framebuffer_size.width > 0 && framebuffer_size.height > 0 {
            return Err(Error::failed("Failed to create a swapchain for the window"));
        }
        Ok(SurfaceTarget { resource, size: framebuffer_size, rebuild: false, readback_requested: false })
    }

    /// The format of the swapchain's images.
    #[must_use]
    pub fn color_format(&self) -> vk::Format {
        self.resource.color_format()
    }

    /// The size of the frames, in physical pixels.
    #[must_use]
    pub fn size(&self) -> Size {
        self.size
    }

    /// Copies the frame being drawn, or else the next one, when it
    /// is presented (see `take_readback`).
    pub fn request_readback(&mut self) {
        self.resource.request_read();
        self.readback_requested = true;
    }

    /// The frame copied after `request_readback`, once
    /// presented, with what the overlay drew over it.
    pub fn take_readback(&mut self, gpu: &mut VulkanGpu) -> Option<FramePixels> {
        if !self.readback_requested || self.resource.is_read_requested() {
            return None;
        }
        self.readback_requested = false;
        self.resource.read_image(gpu)
    }

    /// Draws `overlay` over each frame from now on, after the map and
    /// before the frame is presented (and read back), or stops with `None`.
    /// The overlay it replaces destroys what it made on `gpu`
    /// ([`Overlay::destroy`]).
    pub fn set_overlay(&mut self, gpu: &mut VulkanGpu, overlay: Option<Box<dyn Overlay>>) {
        self.resource.set_overlay(gpu, overlay);
    }
}

/// Whether `extent` has no pixels.
fn is_empty(extent: vk::Extent2D) -> bool {
    extent.width == 0 || extent.height == 0
}

impl FrameTarget for SurfaceTarget {
    type Gpu = VulkanGpu;

    /// Sets the size of the window's framebuffer, in pixels. The next frame is
    /// drawn into a swapchain of that size, or of the size the surface has
    /// where the window system gives it one.
    fn resize(&mut self, _gpu: &mut VulkanGpu, size: Size) {
        self.size = size;
        if size.width == 0 || size.height == 0 {
            return;
        }
        let extent = self.resource.extent();
        let changed = extent.width != size.width || extent.height != size.height;
        if changed {
            self.resource.set_extent(size);
        }
        if changed || self.resource.image_count() == 0 {
            self.rebuild = true;
        }
    }

    /// Acquires the frame's image. No frame is drawn into an empty
    /// framebuffer, nor on Windows to a surface of an empty extent, such as
    /// a minimized window's. A swapchain that couldn't be made, as for such
    /// a surface, is made again before the frame, once the surface has an
    /// extent.
    fn begin_frame(&mut self, gpu: &mut VulkanGpu) -> Option<FrameImage> {
        let size = self.size;
        if size.width == 0 || size.height == 0 {
            return None;
        }
        let unbuilt = self.resource.image_count() == 0;
        if (unbuilt || cfg!(windows)) && self.resource.current_extent().is_some_and(is_empty) {
            return None;
        }
        if std::mem::take(&mut self.rebuild) || unbuilt {
            self.resource.request_surface_update(false);
        }
        self.resource.begin_frame(gpu)
    }

    /// Draws the overlay over the frame, reads it back if asked, and
    /// presents it.
    fn end_frame(&mut self, gpu: &mut VulkanGpu) -> Handoff {
        if self.resource.end_frame(gpu) { Handoff::Presented } else { Handoff::Dropped }
    }

    fn tear_down(&mut self, gpu: &mut VulkanGpu) {
        self.resource.tear_down(gpu);
    }
}
