//! What a render session renders into, and how it attaches.

// The matches over the backends' enums list a variant per backend that the
// build's features and target have, so whether their `_` arm is unreachable,
// or matches a single variant, and whether a `let` of one variant is
// irrefutable, depends on the build.
#![allow(
    unreachable_patterns,
    irrefutable_let_patterns,
    clippy::match_wildcard_for_single_variants,
    reason = "the backends' variants depend on the build's features and target"
)]

use std::sync::Arc;

use mln_gfx::Window;
pub use mln_gfx::backend::Type as BackendType;
pub use mln_gfx::{
    ConsumerSync, DepthStencilFormat, DepthStencilFormats, DmaBufFormat, DmaBufPlane, ExportKind, ExportKinds,
    ExportedImage, ExportedRing, FrameDepth, GpuSync, NativeTexture, SyncKind, SyncKinds,
};
use mln_style::error::Error;
use mln_style::size::Size;

// The browser's one device of a backend crate is WebGPU's, which
// `request_web_gpu` makes.
#[cfg(not(target_family = "wasm"))]
use super::gfx_error;

/// A callback that tells the host about something it should act on, such as
/// frame results to drain. It runs on a library thread and must not block.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// The thread that runs a render session's graphics work.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Driver {
    /// A thread of the session's own.
    #[default]
    CoreWorker,
    /// The host's graphics thread, which runs the work through the session's
    /// [`DriverWork`](crate::DriverWork).
    CallerThread,
}

/// How a session attaches to its map.
#[derive(Clone, Default)]
pub struct AttachOptions {
    pub driver: Driver,
    /// Runs when frame results wait for
    /// [`drain_frame_results`](crate::RenderSession::drain_frame_results),
    /// and not again until a drain takes them.
    pub frame_wake: Option<Wake>,
    /// Runs when the map has something new to draw, and not again until the
    /// host demands a frame, or while the session has no target. A session
    /// without one can have a frame pacer demand its frames instead
    /// ([`RenderSession::set_frame_pacer`](crate::RenderSession::set_frame_pacer)).
    pub redraw_wake: Option<Wake>,
    /// Runs when a [`Driver::CallerThread`] session has work for
    /// [`DriverWork::service`](crate::DriverWork::service), and not again
    /// until a service starts.
    pub driver_work_wake: Option<Wake>,
    /// The kinds of sync that the host can wait for before it reads a
    /// borrowed ring's frame. The session picks the one of them that its
    /// target supports and that waits least: see [`SyncKinds::pick`].
    pub producer_sync_kinds: SyncKinds,
}

impl std::fmt::Debug for AttachOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AttachOptions")
            .field("driver", &self.driver)
            .field("frame_wake", &self.frame_wake.is_some())
            .field("redraw_wake", &self.redraw_wake.is_some())
            .field("driver_work_wake", &self.driver_work_wake.is_some())
            .field("producer_sync_kinds", &self.producer_sync_kinds)
            .finish()
    }
}

/// What a render session renders into. The session builds it into the
/// backend's objects on the thread that renders, on `device`, or on a device
/// that [`Device::new`] makes when that is `None`. The device's backend is
/// the session's.
#[derive(Debug)]
pub enum RenderTarget {
    /// An image of `size` logical pixels, rendered at the map's pixel ratio,
    /// whose pixels [`read_texture`](crate::RenderSession::read_texture)
    /// reads.
    Offscreen { size: Size, device: Option<Device> },
    /// A surface of `size` logical pixels, rendered at the map's pixel ratio,
    /// that shows each frame that the session renders. Without a device, a
    /// window renders on the platform's native backend where that takes
    /// windows, and on WebGPU otherwise (on Apple's platforms, whose Metal
    /// takes a layer); a Metal layer renders on Metal.
    ///
    /// A frame finishes as
    /// [`TargetNotReady`](crate::FrameDisposition::TargetNotReady) while the
    /// surface can't show it: while a window is minimized or has no client
    /// area, or the surface has an empty extent or gives no image for it.
    ///
    /// [`release_target`](crate::RenderSession::release_target) lets go of
    /// the surface, and [`set_surface`](crate::RenderSession::set_surface)
    /// gives the session another one.
    Surface { size: Size, surface: Surface, device: Option<Device> },
    /// A ring of the host's textures of `size` logical pixels, on `device`,
    /// whose backend is the ring's. Each frame goes to the host, which
    /// takes it with [`acquire_frame`](crate::RenderSession::acquire_frame)
    /// and gives it back once it has read it. The ring's textures set the
    /// size in pixels, and [`set_ring`](crate::RenderSession::set_ring)
    /// gives the session new ones.
    Borrowed { size: Size, ring: BorrowedRing, device: Device },
    /// A ring of images of `size` logical pixels, rendered at the map's
    /// pixel ratio, that the session allocates on `device` and shares with
    /// the host in a kind of `ring.kinds`: the first, by
    /// [`ExportKind::BY_PREFERENCE`], that the device exports. Without a
    /// device, the session renders on the first of [`Device::new`]'s
    /// backends whose device exports one. Each frame goes to the host, which
    /// takes it with [`acquire_frame`](crate::RenderSession::acquire_frame)
    /// and gives it back once it has read it.
    /// [`resize`](crate::RenderSession::resize) gives the ring images of a
    /// new size, and the frames that the host holds keep theirs.
    Exported { size: Size, ring: ExportedRing, device: Option<Device> },
}

/// A ring of the host's textures, of one backend.
#[derive(Clone, Debug, PartialEq)]
pub struct BorrowedRing {
    pub(crate) kind: RingKind,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RingKind {
    #[cfg(all(
        feature = "vulkan",
        not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
    ))]
    Vulkan(mln_vulkan::BorrowedImages),
    #[cfg(all(feature = "metal", target_vendor = "apple"))]
    Metal(mln_mtl::BorrowedTextures),
    #[cfg(feature = "gl")]
    Gl(mln_gl::BorrowedTextures),
    #[cfg(all(feature = "webgpu", not(target_family = "wasm")))]
    WebGpu(mln_webgpu::BorrowedTextures),
    #[cfg(all(feature = "d3d12", windows))]
    D3d12(mln_d3d12::BorrowedTextures),
}

/// The host's texture that an acquired frame was rendered into, of `size`
/// pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameTexture {
    pub size: mln_gfx::Size,
    pub kind: FrameTextureKind,
    /// An exported ring's image as the API of the session's device names it,
    /// for a host on the device, or `None` for a borrowed ring's texture.
    pub native: Option<FrameTextureKind>,
    /// The texture that holds the frame's depth and stencil: a borrowed
    /// ring's depth texture, or an exported ring's that keeps depth.
    pub depth: Option<FrameDepth>,
}

impl FrameTexture {
    /// The frame's texture as the API of the session's device names it: a
    /// borrowed ring's, or an exported ring's on its device.
    #[must_use]
    pub fn native_kind(&self) -> Option<&FrameTextureKind> {
        match &self.kind {
            FrameTextureKind::Exported(_) => self.native.as_ref(),
            kind => Some(kind),
        }
    }

    /// An exported ring's frame, of the session's `device`.
    pub(crate) fn exported(frame: mln_gfx::ExportedFrame, device: &Device) -> FrameTexture {
        FrameTexture {
            size: frame.size,
            kind: FrameTextureKind::Exported(frame.image),
            native: native_kind(frame.texture, device),
            depth: frame.depth,
        }
    }
}

/// `texture`, which `device` drew into, with the device.
fn native_kind(texture: NativeTexture, device: &Device) -> Option<FrameTextureKind> {
    match (texture, device) {
        #[cfg(all(
            feature = "vulkan",
            not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
        ))]
        (NativeTexture::Vulkan { image, view, format, layout }, Device::Vulkan(device)) => {
            use mln_vulkan::ash::vk::Handle as _;
            Some(FrameTextureKind::Vulkan { image, view, device: device.raw().device.as_raw(), format, layout })
        }
        #[cfg(all(feature = "metal", target_vendor = "apple"))]
        (NativeTexture::Metal { texture, pixel_format }, Device::Metal(device)) => Some(FrameTextureKind::Metal {
            texture,
            device: objc2::rc::Retained::as_ptr(device.device()) as usize as u64,
            pixel_format,
        }),
        (NativeTexture::OpenGl { texture, target, .. }, _) => Some(FrameTextureKind::OpenGl { texture, target }),
        #[cfg(all(feature = "d3d12", windows))]
        (NativeTexture::D3d12 { resource, format, state }, Device::D3d12(device)) => {
            use mln_d3d12::windows::core::Interface as _;
            Some(FrameTextureKind::D3d12 { resource, device: device.device().as_raw() as usize as u64, format, state })
        }
        _ => None,
    }
}

/// A [`FrameTexture`]'s backend objects.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FrameTextureKind {
    /// A `VkImage` and its `VkImageView` of a `VkDevice`, in a `VkFormat`,
    /// left in a `VkImageLayout`.
    Vulkan { image: u64, view: u64, device: u64, format: i32, layout: i32 },
    /// An `id<MTLTexture>` of an `id<MTLDevice>`, in an `MTLPixelFormat`.
    Metal { texture: u64, device: u64, pixel_format: u64 },
    /// An OpenGL texture name, of a texture target.
    OpenGl { texture: u32, target: u32 },
    /// A WebGL2 `WebGLTexture`, of a texture target, with an optional depth
    /// and stencil texture.
    #[cfg(all(feature = "gl", target_family = "wasm"))]
    WebGl { texture: mln_gl::WebTexture, target: u32, depth: Option<mln_gl::WebTexture> },
    /// A WebGPU texture: the host's at the frame's slot of its ring.
    WebGpu,
    /// An `ID3D12Resource*` of an `ID3D12Device*`, in a `DXGI_FORMAT`, left
    /// in a `D3D12_RESOURCE_STATES`.
    D3d12 { resource: u64, device: u64, format: u32, state: u32 },
    /// An image of an exported ring, and its shared memory.
    Exported(ExportedImage),
}

impl BorrowedRing {
    /// A ring of the host's Vulkan images.
    #[cfg(all(
        feature = "vulkan",
        not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
    ))]
    #[must_use]
    pub fn vulkan(images: mln_vulkan::BorrowedImages) -> BorrowedRing {
        BorrowedRing { kind: RingKind::Vulkan(images) }
    }

    /// A ring of the host's Metal textures.
    #[cfg(all(feature = "metal", target_vendor = "apple"))]
    #[must_use]
    pub fn metal(textures: mln_mtl::BorrowedTextures) -> BorrowedRing {
        BorrowedRing { kind: RingKind::Metal(textures) }
    }

    /// A ring of the host's OpenGL or WebGL2 textures, on a device that wraps
    /// the host's context.
    #[cfg(feature = "gl")]
    #[must_use]
    pub fn gl(textures: mln_gl::BorrowedTextures) -> BorrowedRing {
        BorrowedRing { kind: RingKind::Gl(textures) }
    }

    /// A ring of the host's WebGPU textures, of the WebGPU device that
    /// renders into them.
    #[cfg(all(feature = "webgpu", not(target_family = "wasm")))]
    #[must_use]
    pub fn webgpu(textures: mln_webgpu::BorrowedTextures) -> BorrowedRing {
        BorrowedRing { kind: RingKind::WebGpu(textures) }
    }

    /// A ring of the host's D3D12 textures, of the D3D12 device that renders
    /// into them.
    #[cfg(all(feature = "d3d12", windows))]
    #[must_use]
    pub fn d3d12(textures: mln_d3d12::BorrowedTextures) -> BorrowedRing {
        BorrowedRing { kind: RingKind::D3d12(textures) }
    }

    /// The backend whose device renders into the ring.
    #[must_use]
    pub fn backend(&self) -> BackendType {
        match self.kind {
            #[cfg(all(
                feature = "vulkan",
                not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
            ))]
            RingKind::Vulkan(_) => BackendType::Vulkan,
            #[cfg(all(feature = "metal", target_vendor = "apple"))]
            RingKind::Metal(_) => BackendType::Metal,
            #[cfg(feature = "gl")]
            RingKind::Gl(_) => BackendType::OpenGL,
            #[cfg(all(feature = "webgpu", not(target_family = "wasm")))]
            RingKind::WebGpu(_) => BackendType::WebGPU,
            #[cfg(all(feature = "d3d12", windows))]
            RingKind::D3d12(_) => BackendType::D3D12,
            // The browser WebGPU build renders into no ring yet.
            _ => BackendType::WebGPU,
        }
    }

    /// How many textures the ring has.
    #[must_use]
    pub fn depth(&self) -> usize {
        match &self.kind {
            #[cfg(all(
                feature = "vulkan",
                not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
            ))]
            RingKind::Vulkan(images) => images.images.len(),
            #[cfg(all(feature = "metal", target_vendor = "apple"))]
            RingKind::Metal(textures) => textures.textures.len(),
            #[cfg(feature = "gl")]
            RingKind::Gl(textures) => textures.textures.len(),
            #[cfg(all(feature = "webgpu", not(target_family = "wasm")))]
            RingKind::WebGpu(textures) => textures.textures.len(),
            #[cfg(all(feature = "d3d12", windows))]
            RingKind::D3d12(textures) => textures.textures.len(),
            _ => 0,
        }
    }

    /// The textures' size in pixels.
    #[must_use]
    pub fn physical_size(&self) -> mln_gfx::Size {
        match &self.kind {
            #[cfg(all(
                feature = "vulkan",
                not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
            ))]
            RingKind::Vulkan(images) => images.size,
            #[cfg(all(feature = "metal", target_vendor = "apple"))]
            RingKind::Metal(textures) => textures.size,
            #[cfg(feature = "gl")]
            RingKind::Gl(textures) => textures.size,
            #[cfg(all(feature = "webgpu", not(target_family = "wasm")))]
            RingKind::WebGpu(textures) => textures.size,
            #[cfg(all(feature = "d3d12", windows))]
            RingKind::D3d12(textures) => textures.size,
            _ => mln_gfx::Size::default(),
        }
    }

    /// Whether `device` draws into the ring's depth textures: true for a ring
    /// without them, or of OpenGL textures, whose names say no format, and
    /// otherwise whether their format is one of the device's
    /// [`depth_stencil_formats`](Device::depth_stencil_formats).
    #[must_use]
    pub fn takes_depth_on(&self, device: &Device) -> bool {
        // Irrefutable in a build with OpenGL alone, and refutable in one
        // with other backends.
        #[cfg(feature = "gl")]
        if let RingKind::Gl(_) = self.kind {
            return true;
        }
        !self.has_depth()
            || self.depth_stencil_format().is_some_and(|format| device.depth_stencil_formats().contains(format))
    }

    /// The format of the ring's depth textures, when it has them and their
    /// format is a depth and stencil one that an API names.
    #[must_use]
    pub fn depth_stencil_format(&self) -> Option<DepthStencilFormat> {
        match &self.kind {
            #[cfg(all(
                feature = "vulkan",
                not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
            ))]
            RingKind::Vulkan(images) => {
                let depth = images.depth.as_ref()?;
                mln_vulkan::device::depth_stencil_format(depth.format)
            }
            #[cfg(all(feature = "metal", target_vendor = "apple"))]
            RingKind::Metal(textures) => (textures.depth_pixel_format()
                == Some(mln_mtl::objc2_metal::MTLPixelFormat::Depth32Float_Stencil8))
            .then_some(DepthStencilFormat::Depth32FloatStencil8),
            #[cfg(all(feature = "webgpu", not(target_family = "wasm")))]
            RingKind::WebGpu(textures) => {
                let texture = textures.depth_textures.first()?;
                mln_webgpu::depth_stencil_format(texture.format())
            }
            #[cfg(all(feature = "d3d12", windows))]
            RingKind::D3d12(textures) => textures.depth_format().and_then(mln_d3d12::depth_stencil_format),
            _ => None,
        }
    }

    /// Whether the ring has depth textures.
    #[must_use]
    pub fn has_depth(&self) -> bool {
        match &self.kind {
            #[cfg(all(
                feature = "vulkan",
                not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
            ))]
            RingKind::Vulkan(images) => images.depth.is_some(),
            #[cfg(all(feature = "metal", target_vendor = "apple"))]
            RingKind::Metal(textures) => !textures.depth_textures.is_empty(),
            #[cfg(feature = "gl")]
            RingKind::Gl(textures) => !textures.depth_textures.is_empty(),
            #[cfg(all(feature = "webgpu", not(target_family = "wasm")))]
            RingKind::WebGpu(textures) => !textures.depth_textures.is_empty(),
            #[cfg(all(feature = "d3d12", windows))]
            RingKind::D3d12(textures) => !textures.depth_textures.is_empty(),
            _ => false,
        }
    }

    /// Whether the texture at `slot` is the one at `other`'s `other_slot`.
    #[cfg_attr(
        all(target_family = "wasm", not(feature = "gl")),
        expect(unused_variables, reason = "the browser WebGPU build borrows no ring")
    )]
    pub(crate) fn same_texture(&self, slot: usize, other: &BorrowedRing, other_slot: usize) -> bool {
        match (&self.kind, &other.kind) {
            #[cfg(all(
                feature = "vulkan",
                not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
            ))]
            (RingKind::Vulkan(images), RingKind::Vulkan(others)) => images
                .images
                .get(slot)
                .zip(others.images.get(other_slot))
                .is_some_and(|(image, other)| image.image == other.image),
            #[cfg(all(feature = "metal", target_vendor = "apple"))]
            (RingKind::Metal(textures), RingKind::Metal(others)) => {
                textures.textures.get(slot).zip(others.textures.get(other_slot)).is_some_and(|(texture, other)| {
                    std::ptr::eq(objc2::rc::Retained::as_ptr(texture), objc2::rc::Retained::as_ptr(other))
                })
            }
            #[cfg(feature = "gl")]
            (RingKind::Gl(textures), RingKind::Gl(others)) => {
                textures.textures.get(slot).is_some_and(|texture| others.textures.get(other_slot) == Some(texture))
            }
            #[cfg(all(feature = "webgpu", not(target_family = "wasm")))]
            (RingKind::WebGpu(textures), RingKind::WebGpu(others)) => {
                textures.textures.get(slot).is_some_and(|texture| others.textures.get(other_slot) == Some(texture))
            }
            #[cfg(all(feature = "d3d12", windows))]
            (RingKind::D3d12(textures), RingKind::D3d12(others)) => {
                textures.textures.get(slot).is_some_and(|texture| others.textures.get(other_slot) == Some(texture))
            }
            _ => false,
        }
    }

    /// The texture at `slot`, which sessions on `device` render into.
    #[cfg_attr(
        all(target_family = "wasm", not(feature = "gl")),
        expect(unused_variables, reason = "the browser WebGPU build borrows no ring")
    )]
    #[must_use]
    pub fn texture(&self, slot: usize, device: &Device) -> Option<FrameTexture> {
        match (&self.kind, device) {
            #[cfg(all(
                feature = "vulkan",
                not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
            ))]
            (RingKind::Vulkan(images), Device::Vulkan(device)) => {
                use mln_vulkan::ash::vk::Handle as _;
                let depth = images.depth.as_ref().and_then(|depth| {
                    depth.images.get(slot).map(|image| FrameDepth {
                        texture: NativeTexture::Vulkan {
                            image: image.image.as_raw(),
                            view: image.view.as_raw(),
                            format: depth.format.as_raw(),
                            layout: depth.final_layout.as_raw(),
                        },
                        export: None,
                    })
                });
                images.images.get(slot).map(|image| FrameTexture {
                    size: images.size,
                    kind: FrameTextureKind::Vulkan {
                        image: image.image.as_raw(),
                        view: image.view.as_raw(),
                        device: device.raw().device.as_raw(),
                        format: images.format.as_raw(),
                        layout: images.final_layout.as_raw(),
                    },
                    native: None,
                    depth,
                })
            }
            #[cfg(all(feature = "metal", target_vendor = "apple"))]
            (RingKind::Metal(textures), Device::Metal(device)) => {
                use mln_mtl::objc2::rc::Retained;
                textures.textures.get(slot).map(|texture| FrameTexture {
                    size: textures.size,
                    kind: FrameTextureKind::Metal {
                        texture: Retained::as_ptr(texture) as usize as u64,
                        device: Retained::as_ptr(device.device()) as usize as u64,
                        pixel_format: textures.pixel_format().0 as u64,
                    },
                    native: None,
                    depth: textures.depth_textures.get(slot).zip(textures.depth_pixel_format()).map(
                        |(depth, pixel_format)| FrameDepth {
                            texture: NativeTexture::Metal {
                                texture: Retained::as_ptr(depth) as usize as u64,
                                pixel_format: pixel_format.0 as u64,
                            },
                            export: None,
                        },
                    ),
                })
            }
            #[cfg(all(feature = "gl", not(target_family = "wasm")))]
            // GL_TEXTURE_2D.
            (RingKind::Gl(textures), Device::Gl(_)) => textures.textures.get(slot).map(|&texture| FrameTexture {
                size: textures.size,
                kind: FrameTextureKind::OpenGl { texture, target: 0x0DE1 },
                native: None,
                depth: textures.depth_textures.get(slot).map(|&depth| FrameDepth {
                    texture: NativeTexture::OpenGl { texture: depth, target: 0x0DE1, internal_format: 0 },
                    export: None,
                }),
            }),
            #[cfg(all(feature = "gl", target_family = "wasm"))]
            // GL_TEXTURE_2D.
            (RingKind::Gl(textures), Device::WebGl(Some(_))) => {
                textures.textures.get(slot).map(|texture| FrameTexture {
                    size: textures.size,
                    kind: FrameTextureKind::WebGl {
                        texture: texture.clone(),
                        target: 0x0DE1,
                        depth: textures.depth_textures.get(slot).cloned(),
                    },
                    native: None,
                    depth: None,
                })
            }
            #[cfg(all(feature = "webgpu", not(target_family = "wasm")))]
            (RingKind::WebGpu(textures), Device::WebGpu(_)) => textures.textures.get(slot).map(|_| FrameTexture {
                size: textures.size,
                kind: FrameTextureKind::WebGpu,
                native: None,
                depth: (!textures.depth_textures.is_empty())
                    .then_some(FrameDepth { texture: NativeTexture::WebGpu, export: None }),
            }),
            #[cfg(all(feature = "d3d12", windows))]
            (RingKind::D3d12(textures), Device::D3d12(device)) => {
                use mln_d3d12::windows::core::Interface as _;
                let depth =
                    textures.depth_textures.get(slot).zip(textures.depth_format()).map(|(depth, format)| FrameDepth {
                        texture: NativeTexture::D3d12 {
                            resource: depth.as_raw() as usize as u64,
                            format: format.0 as u32,
                            state: textures.depth_state.0 as u32,
                        },
                        export: None,
                    });
                textures.textures.get(slot).map(|texture| FrameTexture {
                    size: textures.size,
                    kind: FrameTextureKind::D3d12 {
                        resource: texture.as_raw() as usize as u64,
                        device: device.device().as_raw() as usize as u64,
                        format: textures.format().0 as u32,
                        state: textures.state.0 as u32,
                    },
                    native: None,
                    depth,
                })
            }
            _ => None,
        }
    }
}

/// What a surface session presents to.
///
/// In the browser, a canvas's surface stays on the instance's thread, as
/// its canvas does.
pub struct Surface {
    pub(crate) kind: SurfaceKind,
    /// Whether presenting waits for the display: see
    /// [`without_frame_rate_cap`](Self::without_frame_rate_cap).
    pub(crate) cap_frame_rate: bool,
}

/// What a host draws over each frame that a surface session presents, after
/// the map and before the frame is presented (and read back): the overlay
/// of the backend that the session presents with
/// ([`DriverWork::set_overlay`](crate::DriverWork::set_overlay)).
pub enum SurfaceOverlay {
    #[cfg(feature = "webgpu")]
    WebGpu(mln_webgpu::Overlay),
    #[cfg(all(feature = "metal", target_vendor = "apple"))]
    Metal(mln_mtl::surface_target::Overlay),
    #[cfg(all(
        feature = "vulkan",
        not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
    ))]
    Vulkan(Box<dyn mln_vulkan::Overlay>),
    #[cfg(all(feature = "d3d12", windows))]
    D3d12(Box<dyn mln_d3d12::Overlay>),
    #[cfg(all(feature = "gl", any(windows, all(unix, not(target_vendor = "apple")))))]
    Gl(mln_gl::Overlay),
}

pub(crate) enum SurfaceKind {
    Window(Arc<dyn Window>),
    #[cfg(all(feature = "metal", target_vendor = "apple"))]
    MetalLayer(mln_mtl::Layer),
    #[cfg(all(feature = "webgpu", not(target_family = "wasm")))]
    Wgpu(wgpu::Surface<'static>),
    /// The host's `VkSurfaceKHR`, of the instance of the session's device.
    #[cfg(all(
        feature = "vulkan",
        not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
    ))]
    Vulkan(mln_vulkan::HostSurface),
    /// The host's `EGLSurface`, of the display of the session's device.
    #[cfg(all(feature = "gl", not(target_family = "wasm")))]
    Gl(mln_gl::HostSurface),
    /// What shows a D3D12 composition swap chain: a `DirectComposition`
    /// visual or a XAML `SwapChainPanel`, and the thread that made the
    /// surface, which a `SwapChainPanel` takes its swap chain on.
    #[cfg(all(feature = "d3d12", windows))]
    D3d12Composition {
        composition: mln_d3d12::Composition,
        thread: std::thread::ThreadId,
    },
    /// In the browser, an `OffscreenCanvas` or an `HTMLCanvasElement`, on
    /// the instance's one thread.
    #[cfg(target_family = "wasm")]
    WebCanvas {
        canvas: wasm_bindgen::JsValue,
        format: Option<CanvasFormat>,
    },
}

/// A `GPUTextureFormat` that a WebGPU canvas takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CanvasFormat {
    /// `bgra8unorm`.
    Bgra8Unorm,
    /// `rgba8unorm`.
    Rgba8Unorm,
    /// `rgba16float`.
    Rgba16Float,
}

impl CanvasFormat {
    /// The format by its `GPUTextureFormat` name, if a canvas takes it.
    #[must_use]
    pub fn from_name(name: &str) -> Option<CanvasFormat> {
        match name {
            "bgra8unorm" => Some(CanvasFormat::Bgra8Unorm),
            "rgba8unorm" => Some(CanvasFormat::Rgba8Unorm),
            "rgba16float" => Some(CanvasFormat::Rgba16Float),
            _ => None,
        }
    }
}

impl Surface {
    fn of(kind: SurfaceKind) -> Surface {
        Surface { kind, cap_frame_rate: true }
    }

    /// The surface, presenting frames as they finish instead of one per
    /// refresh of the display, where the backend and the surface can: a
    /// benchmark's way to measure frame times. Metal on macOS, Vulkan,
    /// WebGPU outside the browser and OpenGL on a window take it; the
    /// others keep the display's pace.
    #[must_use]
    pub fn without_frame_rate_cap(self) -> Surface {
        Surface { cap_frame_rate: false, ..self }
    }

    /// A window, which the session makes its surface on. The window must
    /// outlive the session's use of it: until a
    /// [`set_surface`](crate::RenderSession::set_surface) or
    /// [`release_target`](crate::RenderSession::release_target) replaces it,
    /// or the session detaches or is abandoned.
    ///
    /// On Apple platforms, the session presents to a `CAMetalLayer` that it
    /// puts in the window's view, which only the main thread may do: attach
    /// the window with [`Driver::CallerThread`], serviced there, or make the
    /// layer yourself and attach `Surface::metal_layer`.
    pub fn window(window: impl Window + 'static) -> Surface {
        Surface::of(SurfaceKind::Window(Arc::new(window)))
    }

    /// In the browser, a canvas that the session presents to with its
    /// device's backend: an `OffscreenCanvas`, such as one that the page
    /// transferred to the instance's Web Worker, or an `HTMLCanvasElement`
    /// when the instance runs on the page's thread. The session makes the
    /// canvas's "webgpu" or "webgl2" context, and sizes the canvas to the
    /// target's size at the map's scale factor. Without a device, it renders
    /// with the browser's WebGPU where the build has it, and with WebGL2
    /// otherwise.
    ///
    /// Fails with [`ErrorKind::InvalidArgument`](mln_style::error::ErrorKind) for
    /// anything else.
    ///
    /// A WebGPU session configures the canvas with `format`, or else with a
    /// format that its device's adapter prefers. Other backends ignore it.
    ///
    /// When the browser loses a WebGPU session's device, the session fails
    /// with [`ErrorKind::TargetLost`](mln_style::error::ErrorKind), and once it is
    /// released, a new session can attach to the canvas. After Chromium's GPU
    /// process restarts, though, an `OffscreenCanvas` in a Web Worker shows no
    /// new frames, and the worker gets no more animation frames: the page has
    /// to load again.
    #[cfg(target_family = "wasm")]
    pub fn web_canvas(canvas: wasm_bindgen::JsValue, format: Option<CanvasFormat>) -> Result<Surface, Error> {
        use wasm_bindgen::JsCast as _;
        if !canvas.is_instance_of::<web_sys::OffscreenCanvas>()
            && !canvas.is_instance_of::<web_sys::HtmlCanvasElement>()
        {
            return Err(Error::invalid_argument("a web canvas is an OffscreenCanvas or an HTMLCanvasElement"));
        }
        Ok(Surface::of(SurfaceKind::WebCanvas { canvas, format }))
    }

    /// A `CAMetalLayer`, which a session on Metal presents to. It must
    /// outlive the session's use of it, as a window must.
    #[cfg(all(feature = "metal", target_vendor = "apple"))]
    #[must_use]
    pub fn metal_layer(layer: mln_mtl::Layer) -> Surface {
        Surface::of(SurfaceKind::MetalLayer(layer))
    }

    /// A surface that the host made with the instance of the WebGPU
    /// [`Device`] that the session renders on.
    #[cfg(all(feature = "webgpu", not(target_family = "wasm")))]
    pub fn wgpu(surface: wgpu::Surface<'static>) -> Surface {
        Surface::of(SurfaceKind::Wgpu(surface))
    }

    /// The host's `VkSurfaceKHR`, which a session on the Vulkan device
    /// whose instance made it presents to. The surface stays the host's.
    #[cfg(all(
        feature = "vulkan",
        not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
    ))]
    #[must_use]
    pub fn vulkan(surface: mln_vulkan::HostSurface) -> Surface {
        Surface::of(SurfaceKind::Vulkan(surface))
    }

    /// The host's `EGLSurface`, which a session on the OpenGL device that
    /// wraps the host's context presents to. The surface stays the host's.
    #[cfg(all(feature = "gl", not(target_family = "wasm")))]
    #[must_use]
    pub fn gl(surface: mln_gl::HostSurface) -> Surface {
        Surface::of(SurfaceKind::Gl(surface))
    }

    /// A composition swap chain that a session on D3D12 makes and presents
    /// to, which `composition` shows: a `DirectComposition` visual shows it
    /// once the host commits its device after the attach, and a XAML
    /// `SwapChainPanel` at once. The composition must outlive the session's
    /// use of it, as a window must. The swap chain has the target's size in
    /// pixels, with premultiplied alpha; the host scales its visual for the
    /// display's scale factor.
    ///
    /// A `SwapChainPanel` takes its swap chain only on its UI thread: make
    /// the surface there, and attach it with [`Driver::CallerThread`],
    /// serviced on that thread. A session that makes its swap chain on
    /// another thread fails with
    /// [`ErrorKind::Unsupported`](mln_style::error::ErrorKind).
    #[cfg(all(feature = "d3d12", windows))]
    #[must_use]
    pub fn d3d12_composition(composition: mln_d3d12::Composition) -> Surface {
        Surface::of(SurfaceKind::D3d12Composition { composition, thread: std::thread::current().id() })
    }

    /// The backend of the device whose instance or share group a host's
    /// surface is of, or `None` for a window or layer.
    #[must_use]
    pub fn host_backend(&self) -> Option<BackendType> {
        match self.kind {
            #[cfg(all(
                feature = "vulkan",
                not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
            ))]
            SurfaceKind::Vulkan(_) => Some(BackendType::Vulkan),
            #[cfg(all(feature = "gl", not(target_family = "wasm")))]
            SurfaceKind::Gl(_) => Some(BackendType::OpenGL),
            _ => None,
        }
    }

    /// The surface again, if it is a window, or a surface that a new
    /// backend presents to.
    pub(crate) fn clone_window(&self) -> Option<Surface> {
        let kind = match &self.kind {
            SurfaceKind::Window(window) => SurfaceKind::Window(Arc::clone(window)),
            #[cfg(all(feature = "gl", not(target_family = "wasm")))]
            SurfaceKind::Gl(surface) => SurfaceKind::Gl(*surface),
            _ => return None,
        };
        Some(Surface { kind, cap_frame_rate: self.cap_frame_rate })
    }

    /// Fails with [`ErrorKind::InvalidState`](mln_style::error::ErrorKind) for a
    /// window that has no area to present to: a minimized Win32 window, or
    /// one whose client area is empty ([`mln_gfx::window::has_area`]).
    pub(crate) fn check_area(&self) -> Result<(), Error> {
        if let SurfaceKind::Window(window) = &self.kind
            && !mln_gfx::window::has_area(&**window)
        {
            return Err(Error::invalid_state("the window is minimized or has no client area"));
        }
        Ok(())
    }

    /// Fails with [`ErrorKind::InvalidArgument`](mln_style::error::ErrorKind) for a
    /// Win32 window whose pixel format isn't the library's when OpenGL
    /// presents to it: on `device`, or without a device, in a build whose
    /// first backend is OpenGL. Windows doesn't let a pixel format change.
    /// A session that falls back to OpenGL because Vulkan and D3D12 are
    /// missing finds out as it starts.
    #[cfg_attr(
        not(all(feature = "gl", windows)),
        expect(clippy::unnecessary_wraps, reason = "only OpenGL on Windows checks the window's pixel format")
    )]
    pub(crate) fn check_pixel_format(&self, device: Option<&Device>) -> Result<(), Error> {
        #[cfg(all(feature = "gl", windows))]
        if let SurfaceKind::Window(window) = &self.kind
            && device.map_or(cfg!(not(any(feature = "vulkan", feature = "d3d12"))), |device| {
                device.backend() == BackendType::OpenGL
            })
        {
            mln_gl::SurfaceTarget::check_window(&**window).map_err(gfx_error)?;
        }
        #[cfg(not(all(feature = "gl", windows)))]
        let _ = (self, device);
        Ok(())
    }

    /// The window, for a surface of one.
    pub(crate) fn host_window(&self) -> Option<Arc<dyn Window>> {
        match &self.kind {
            SurfaceKind::Window(window) => Some(Arc::clone(window)),
            _ => None,
        }
    }

    /// Whether the session can make the surface without the host's device.
    pub(crate) fn needs_no_device(&self) -> bool {
        match self.kind {
            SurfaceKind::Window(_) => true,
            #[cfg(all(feature = "metal", target_vendor = "apple"))]
            SurfaceKind::MetalLayer(_) => true,
            #[cfg(all(feature = "webgpu", not(target_family = "wasm")))]
            SurfaceKind::Wgpu(_) => false,
            #[cfg(all(
                feature = "vulkan",
                not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
            ))]
            SurfaceKind::Vulkan(_) => false,
            #[cfg(all(feature = "gl", not(target_family = "wasm")))]
            SurfaceKind::Gl(_) => false,
            #[cfg(all(feature = "d3d12", windows))]
            SurfaceKind::D3d12Composition { .. } => true,
            #[cfg(target_family = "wasm")]
            SurfaceKind::WebCanvas { .. } => true,
        }
    }
}

/// A surface on its way to the worker of a session, which takes it on the
/// session's thread.
///
/// In the browser, a canvas waits on the instance's thread, in the
/// session's side there (`crate::web`), and the surface carries its key.
#[cfg(not(target_family = "wasm"))]
pub(crate) struct SentSurface(Surface);

/// A surface on its way to the worker of a session, which takes it on the
/// session's thread.
///
/// In the browser, a canvas waits on the instance's thread, in the
/// session's side there (`crate::web`), and the surface carries its key.
#[cfg(target_family = "wasm")]
pub(crate) enum SentSurface {
    Window(Arc<dyn Window>),
    WebCanvas { canvas: crate::web::HandedCanvas, format: Option<CanvasFormat> },
}

impl SentSurface {
    /// `surface`, on its way to the worker of session `session`.
    pub(crate) fn new(surface: Surface, session: super::SessionId) -> SentSurface {
        #[cfg(not(target_family = "wasm"))]
        {
            let _ = session;
            SentSurface(surface)
        }
        #[cfg(target_family = "wasm")]
        match surface.kind {
            SurfaceKind::Window(window) => SentSurface::Window(window),
            SurfaceKind::WebCanvas { canvas, format } => {
                SentSurface::WebCanvas { canvas: crate::web::hand_canvas(session, canvas), format }
            }
        }
    }

    /// The surface, on the session's thread. In the browser, fails with
    /// [`ErrorKind::InvalidState`](mln_style::error::ErrorKind) when its canvas no
    /// longer waits there.
    #[cfg_attr(
        not(target_family = "wasm"),
        expect(clippy::unnecessary_wraps, reason = "only the browser's canvases wait for their session's thread")
    )]
    pub(crate) fn receive(self) -> Result<Surface, Error> {
        #[cfg(not(target_family = "wasm"))]
        {
            Ok(self.0)
        }
        #[cfg(target_family = "wasm")]
        match self {
            SentSurface::Window(window) => Ok(Surface::of(SurfaceKind::Window(window))),
            SentSurface::WebCanvas { canvas, format } => {
                let canvas = canvas.take().ok_or_else(|| Error::invalid_state("the surface's canvas is gone"))?;
                Ok(Surface::of(SurfaceKind::WebCanvas { canvas, format }))
            }
        }
    }

    /// In the browser, whether a session without a device presents to the
    /// surface with WebGPU.
    #[cfg(target_family = "wasm")]
    pub(crate) fn presents_with_web_gpu(&self) -> bool {
        matches!(self, SentSurface::WebCanvas { .. }) && cfg!(feature = "webgpu")
    }
}

impl std::fmt::Debug for Surface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Surface").finish_non_exhaustive()
    }
}

/// A GPU that sessions on many maps and threads share: one backend's
/// device. Sessions on it keep working after the last handle drops, until
/// they detach.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum Device {
    /// A WebGPU device: the library's, through wgpu, or the host's
    /// (`Device::webgpu`). In the browser, the browser's
    /// (`Device::request_web_gpu`).
    #[cfg(feature = "webgpu")]
    WebGpu(mln_webgpu::Device),
    /// A Metal device and command queue.
    #[cfg(all(feature = "metal", target_vendor = "apple"))]
    Metal(mln_mtl::Device),
    /// A Vulkan GPU.
    #[cfg(all(
        feature = "vulkan",
        not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
    ))]
    Vulkan(mln_vulkan::Device),
    /// A D3D12 device and its direct queue.
    #[cfg(all(feature = "d3d12", windows))]
    D3d12(mln_d3d12::Device),
    /// An OpenGL share group, or the one context that its sessions take
    /// turns in.
    #[cfg(all(feature = "gl", not(target_family = "wasm")))]
    Gl(mln_gl::Device),
    /// In the browser, WebGL2: each session renders with the context of its
    /// canvas, or with the host's wrapped `WebGL2RenderingContext`
    /// ([`Device::web_gl`]).
    #[cfg(all(feature = "gl", target_family = "wasm"))]
    WebGl(Option<mln_gl::WebGlDevice>),
}

/// How to create a [`Device`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct DeviceOptions {
    /// The GPU to use. `None` picks the default one.
    pub adapter: Option<Adapter>,
    /// The API that an OpenGL device renders with. Only Linux's and
    /// FreeBSD's EGL renders desktop OpenGL, and Windows' WGL renders it
    /// only. Other backends ignore it.
    pub gl_api: GlApi,
    /// Whether the sessions of an OpenGL device take turns in one context
    /// instead of having one each. Other backends ignore it.
    pub gl_single_context: bool,
}

/// The OpenGL API that an OpenGL device renders with. By default the
/// platform's: desktop OpenGL on Windows, and OpenGL ES elsewhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GlApi {
    /// OpenGL ES 3.0 or later.
    Gles,
    /// Desktop OpenGL 3.3 or later.
    Gl,
}

impl Default for GlApi {
    fn default() -> GlApi {
        if cfg!(windows) { GlApi::Gl } else { GlApi::Gles }
    }
}

/// A GPU, by what names it to a backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Adapter {
    /// An index into the backend's list of GPUs.
    Index(usize),
    /// The GPU's 16-byte UUID, as Vulkan's
    /// `VkPhysicalDeviceIDProperties.deviceUUID` reports it.
    Uuid([u8; 16]),
    /// The GPU's 8-byte LUID, as Vulkan's
    /// `VkPhysicalDeviceIDProperties.deviceLUID` reports it: on Windows, its
    /// DXGI adapter's.
    Luid([u8; 8]),
}

/// A kind of window or layer that a session presents to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SurfaceType {
    /// A `CAMetalLayer`.
    MetalLayer,
    /// A Win32 window.
    Win32,
    /// An X11 window, through Xlib.
    Xlib,
    /// An X11 window, through XCB.
    Xcb,
    /// A Wayland surface.
    Wayland,
    /// An Android `ANativeWindow`.
    AndroidNdk,
    /// An `OpenHarmony` `OHNativeWindow`.
    OhosNdk,
}

impl SurfaceType {
    /// Whether a device of `backend` presents to the surfaces of this type
    /// on this platform, in this build.
    #[must_use]
    pub fn presents_with(self, backend: BackendType) -> bool {
        let windowing = match self {
            SurfaceType::MetalLayer => false,
            SurfaceType::Win32 => cfg!(windows),
            SurfaceType::Xlib | SurfaceType::Xcb | SurfaceType::Wayland => {
                cfg!(all(unix, not(target_vendor = "apple"), not(target_os = "android"), not(target_env = "ohos")))
            }
            SurfaceType::AndroidNdk => cfg!(target_os = "android"),
            SurfaceType::OhosNdk => cfg!(target_env = "ohos"),
        };
        match backend {
            BackendType::Metal => {
                cfg!(all(feature = "metal", target_vendor = "apple")) && self == SurfaceType::MetalLayer
            }
            BackendType::Vulkan => {
                cfg!(all(
                    feature = "vulkan",
                    not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
                )) && windowing
            }
            // EGL presents to these windows, and on Windows WGL to Win32
            // windows.
            BackendType::OpenGL => {
                cfg!(all(feature = "gl", any(windows, all(unix, not(target_vendor = "apple")))))
                    && windowing
                    && matches!(
                        self,
                        SurfaceType::Win32
                            | SurfaceType::Xlib
                            | SurfaceType::Wayland
                            | SurfaceType::AndroidNdk
                            | SurfaceType::OhosNdk
                    )
            }
            // wgpu's Vulkan backend makes no OpenHarmony surface, and this
            // build has no wgpu GLES backend.
            BackendType::WebGPU => {
                cfg!(all(feature = "webgpu", not(target_family = "wasm"))) && windowing && self != SurfaceType::OhosNdk
            }
            BackendType::D3D12 => cfg!(all(feature = "d3d12", windows)) && self == SurfaceType::Win32,
        }
    }

    /// The Vulkan instance extension that makes the surfaces of this type.
    #[cfg(all(
        feature = "vulkan",
        not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
    ))]
    fn vulkan_extension(self) -> Option<&'static std::ffi::CStr> {
        use mln_vulkan::ash::khr;
        match self {
            SurfaceType::MetalLayer => None,
            SurfaceType::Win32 => Some(khr::win32_surface::NAME),
            SurfaceType::Xlib => Some(khr::xlib_surface::NAME),
            SurfaceType::Xcb => Some(khr::xcb_surface::NAME),
            SurfaceType::Wayland => Some(khr::wayland_surface::NAME),
            SurfaceType::AndroidNdk => Some(khr::android_surface::NAME),
            SurfaceType::OhosNdk => Some(mln_vulkan::device::OHOS_SURFACE),
        }
    }

    /// Whether a device of any backend of this build presents to the
    /// surfaces of this type.
    #[must_use]
    pub fn presents_with_any(self) -> bool {
        [BackendType::Metal, BackendType::Vulkan, BackendType::D3D12, BackendType::OpenGL, BackendType::WebGPU]
            .into_iter()
            .any(|backend| self.presents_with(backend))
    }

    /// Whether a session of this build presents to the surfaces of this
    /// type without the host's device: on the device that a surface session
    /// makes when it gets none.
    #[must_use]
    pub fn presents_without_device(self) -> bool {
        match self {
            SurfaceType::MetalLayer => self.presents_with(BackendType::Metal),
            _ => [BackendType::Vulkan, BackendType::D3D12, BackendType::OpenGL, BackendType::WebGPU]
                .into_iter()
                .any(|backend| self.presents_with(backend)),
        }
    }
}

/// Whether a backend that failed with `error` is missing, so the next one
/// may take its place.
#[cfg(not(target_family = "wasm"))]
fn missing(error: &Error) -> bool {
    error.kind == mln_style::error::ErrorKind::Unsupported
}

/// A session's hold on what its [`Device`] shares with the host: a Vulkan
/// device's hold on the host's queue lock. [`DeviceLease::revoke`] ends it.
#[derive(Debug, Default)]
pub(crate) struct DeviceLease {
    #[cfg(all(
        feature = "vulkan",
        not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
    ))]
    queue: Option<mln_vulkan::QueueLease>,
}

impl DeviceLease {
    /// Ends the hold: the leased device calls the host's queue lock no more,
    /// and lets go of it.
    #[cfg_attr(
        not(all(
            feature = "vulkan",
            not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
        )),
        expect(clippy::unused_self, reason = "only a Vulkan device holds the host's queue lock")
    )]
    pub(crate) fn revoke(&self) {
        #[cfg(all(
            feature = "vulkan",
            not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
        ))]
        if let Some(queue) = &self.queue {
            queue.revoke();
        }
    }
}

impl Device {
    /// The device for one session, and the session's lease on it, which
    /// ends the session's hold on what the device shares with the host when
    /// the session lets go of the device without dropping it: an abandon
    /// that keeps its graphics objects.
    pub(crate) fn lease(self) -> (Device, DeviceLease) {
        match self {
            #[cfg(all(
                feature = "vulkan",
                not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
            ))]
            Device::Vulkan(device) => {
                let (device, queue) = device.lease();
                (Device::Vulkan(device), DeviceLease { queue: Some(queue) })
            }
            device => (device, DeviceLease::default()),
        }
    }

    /// Why the device was lost, once the library's WebGPU device is: the
    /// failure of the sessions that render on it.
    pub(crate) fn lost(&self) -> Option<Error> {
        match *self {
            #[cfg(feature = "webgpu")]
            Device::WebGpu(ref device) => device.lost().map(|message| Error::target_lost(message.to_owned())),
            _ => None,
        }
    }

    /// Whether an abandon keeps a session's graphics objects on the device
    /// until the process exits, which only a detach frees: OpenGL's and
    /// WebGPU's, as the C API promises, since only the session's own thread
    /// may destroy them, and the host's graphics objects behind them may be
    /// going away.
    pub(crate) fn abandon_keeps_graphics(&self) -> bool {
        match *self {
            #[cfg(feature = "webgpu")]
            Device::WebGpu(_) => true,
            #[cfg(all(feature = "metal", target_vendor = "apple"))]
            Device::Metal(_) => false,
            #[cfg(all(
                feature = "vulkan",
                not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
            ))]
            Device::Vulkan(_) => false,
            #[cfg(all(feature = "d3d12", windows))]
            Device::D3d12(_) => false,
            #[cfg(all(feature = "gl", not(target_family = "wasm")))]
            Device::Gl(_) => true,
            #[cfg(all(feature = "gl", target_family = "wasm"))]
            Device::WebGl(_) => true,
        }
    }

    /// The library's device, on the platform's native backend: Metal on
    /// Apple's platforms, and Vulkan elsewhere, then D3D12 on Windows, or
    /// OpenGL where there is neither, and last WebGPU (wgpu) in a build with
    /// the `webgpu` feature. A backend that can't name the GPU that
    /// `options` names is skipped: only Vulkan names one by UUID, and only
    /// Vulkan and D3D12 by LUID. OpenGL lists one GPU, the one its
    /// display renders on, at index 0.
    /// So is OpenGL where it can't render with `options.gl_api`.
    ///
    /// Fails with [`ErrorKind::NotFound`](mln_style::error::ErrorKind) when
    /// the options name no GPU, with
    /// [`ErrorKind::Unsupported`](mln_style::error::ErrorKind) when no backend has a
    /// GPU or in the browser, where a session renders on the page's device,
    /// and with [`ErrorKind::Failed`](mln_style::error::ErrorKind) when the GPU
    /// can't create the device.
    pub fn new(options: DeviceOptions) -> Result<Device, Error> {
        #[cfg(target_family = "wasm")]
        {
            let _ = options;
            Err(Error::unsupported("the browser has no library devices"))
        }
        #[cfg(not(target_family = "wasm"))]
        {
            let mut error = Error::unsupported("this build has no backend");
            for backend in Self::native_order() {
                match Self::with_backend(*backend, options) {
                    Ok(device) => return Ok(device),
                    Err(e) if missing(&e) => error = e,
                    Err(e) => return Err(e),
                }
            }
            Err(error)
        }
    }

    /// The library's device on `backend`.
    ///
    /// Fails as [`new`](Self::new) does, and with
    /// [`ErrorKind::Unsupported`](mln_style::error::ErrorKind) for a backend that
    /// isn't in this build or on this platform.
    ///
    /// In the browser, only OpenGL's: `Device::WebGl`. The browser makes
    /// a WebGPU device asynchronously (`Device::request_web_gpu`).
    pub fn with_backend(backend: BackendType, options: DeviceOptions) -> Result<Device, Error> {
        let DeviceOptions { adapter, gl_api, gl_single_context } = options;
        // Only Vulkan names its GPUs by ID here, and D3D12 by LUID.
        let index = |adapter: Option<Adapter>| match adapter {
            None => Ok(None),
            Some(Adapter::Index(index)) => Ok(Some(index)),
            Some(_) => Err(Error::unsupported(format!("{backend:?} names no GPU by UUID or LUID"))),
        };
        match backend {
            #[cfg(all(feature = "webgpu", not(target_family = "wasm")))]
            BackendType::WebGPU => mln_webgpu::Device::new(index(adapter)?).map(Device::WebGpu).map_err(gfx_error),
            #[cfg(all(feature = "metal", target_vendor = "apple"))]
            BackendType::Metal => mln_mtl::Device::new(index(adapter)?).map(Device::Metal).map_err(gfx_error),
            #[cfg(all(
                feature = "vulkan",
                not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
            ))]
            BackendType::Vulkan => match adapter {
                Some(Adapter::Uuid(uuid)) => mln_vulkan::Device::with_adapter_id(mln_vulkan::AdapterId::Uuid(uuid)),
                Some(Adapter::Luid(luid)) => mln_vulkan::Device::with_adapter_id(mln_vulkan::AdapterId::Luid(luid)),
                _ => mln_vulkan::Device::new(index(adapter)?),
            }
            .map(Device::Vulkan)
            .map_err(gfx_error),
            #[cfg(all(feature = "d3d12", windows))]
            BackendType::D3D12 => match adapter {
                Some(Adapter::Luid(luid)) => mln_d3d12::Device::with_luid(luid),
                Some(Adapter::Uuid(_)) => Err(mln_gfx::Error::unsupported("D3D12 names no GPU by UUID")),
                _ => mln_d3d12::Device::new(index(adapter)?),
            }
            .map(Device::D3d12)
            .map_err(gfx_error),
            #[cfg(all(
                feature = "gl",
                not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
            ))]
            BackendType::OpenGL => {
                // An OpenGL device renders on the one GPU of its display, so
                // its list of GPUs holds that one.
                match index(adapter)? {
                    None | Some(0) => {}
                    Some(index) => {
                        return Err(Error::not_found(format!("adapter_index {index} is past OpenGL's one GPU")));
                    }
                }
                let api = match gl_api {
                    GlApi::Gles => mln_gl::Api::Gles,
                    GlApi::Gl => mln_gl::Api::Gl,
                };
                let options = mln_gl::DeviceOptions { api, single_context: gl_single_context };
                mln_gl::Device::with_options(options).map(Device::Gl).map_err(gfx_error)
            }
            #[cfg(all(feature = "gl", target_family = "wasm"))]
            BackendType::OpenGL if adapter.is_none() => Ok(Device::WebGl(None)),
            _ => {
                let _ = (index, adapter, gl_api, gl_single_context);
                Err(Error::unsupported(format!("this build has no {backend:?} backend")))
            }
        }
    }

    /// The kinds of sync with which the host can wait for a frame of `ring`
    /// on the device (the producer's), and with which a session waits for
    /// the host's reads (the consumer's).
    ///
    /// Fails with [`ErrorKind::Unsupported`](mln_style::error::ErrorKind) when the
    /// device can't render into the ring: one of another backend, or one the
    /// device lacks a feature for.
    pub fn borrowed_sync_kinds(&self, ring: &BorrowedRing) -> Result<(SyncKinds, SyncKinds), Error> {
        match (self, &ring.kind) {
            #[cfg(all(
                feature = "vulkan",
                not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
            ))]
            (Device::Vulkan(device), RingKind::Vulkan(images)) => {
                images.check(device).map_err(gfx_error)?;
                Ok(device.sync_kinds())
            }
            #[cfg(all(feature = "metal", target_vendor = "apple"))]
            (Device::Metal(device), RingKind::Metal(textures)) => {
                textures.check(device).map_err(gfx_error)?;
                Ok(mln_mtl::BorrowedTextures::sync_kinds(device))
            }
            #[cfg(all(feature = "gl", not(target_family = "wasm")))]
            (Device::Gl(device), RingKind::Gl(_)) => {
                if !device.is_host() {
                    return Err(Error::unsupported(
                        "an OpenGL ring renders on a device in the share group of the host's context",
                    ));
                }
                Ok(mln_gl::BorrowedTextures::sync_kinds())
            }
            #[cfg(all(feature = "gl", target_family = "wasm"))]
            (Device::WebGl(device), RingKind::Gl(_)) => {
                if device.is_none() {
                    return Err(Error::unsupported("a WebGL ring renders on a device that wraps your WebGL2 context"));
                }
                Ok(mln_gl::BorrowedTextures::sync_kinds())
            }
            #[cfg(all(feature = "webgpu", not(target_family = "wasm")))]
            (Device::WebGpu(_), RingKind::WebGpu(textures)) => {
                textures.check().map_err(gfx_error)?;
                Ok(mln_webgpu::BorrowedTextures::sync_kinds())
            }
            #[cfg(all(feature = "d3d12", windows))]
            (Device::D3d12(device), RingKind::D3d12(textures)) => {
                textures.check(device).map_err(gfx_error)?;
                Ok(mln_d3d12::BorrowedTextures::sync_kinds())
            }
            _ => Err(Error::unsupported(format!(
                "a {:?} device renders into no ring of {:?} textures",
                self.backend(),
                ring.backend()
            ))),
        }
    }

    /// The formats of the depth textures that a borrowed ring takes on the
    /// device.
    #[must_use]
    pub fn depth_stencil_formats(&self) -> DepthStencilFormats {
        match *self {
            #[cfg(all(
                feature = "vulkan",
                not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
            ))]
            Device::Vulkan(ref device) => device.depth_stencil_formats(),
            #[cfg(all(feature = "d3d12", windows))]
            Device::D3d12(_) => mln_d3d12::BorrowedTextures::depth_stencil_formats(),
            #[cfg(all(feature = "metal", target_vendor = "apple"))]
            Device::Metal(_) => mln_mtl::BorrowedTextures::depth_stencil_formats(),
            #[cfg(all(feature = "gl", not(target_family = "wasm")))]
            Device::Gl(_) => mln_gl::BorrowedTextures::depth_stencil_formats(),
            #[cfg(all(feature = "gl", target_family = "wasm"))]
            Device::WebGl(Some(_)) => mln_gl::BorrowedTextures::depth_stencil_formats(),
            #[cfg(all(feature = "webgpu", not(target_family = "wasm")))]
            Device::WebGpu(ref device) => mln_webgpu::BorrowedTextures::depth_stencil_formats(device.device()),
            #[cfg(target_family = "wasm")]
            _ => DepthStencilFormats::NONE,
        }
    }

    /// The kinds of [`export_kinds`](Self::export_kinds) whose rings also
    /// share each frame's depth texture, when they keep depth: only
    /// [`ExportKind::OpaqueFd`], since an `IOSurface`, a dmabuf or an Android
    /// hardware buffer holds no depth format. A ring of those keeps its depth
    /// on the device.
    #[must_use]
    pub fn depth_export_kinds(&self) -> ExportKinds {
        match self {
            #[cfg(all(
                feature = "vulkan",
                not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
            ))]
            Device::Vulkan(device) => device.depth_export_kinds(),
            _ => ExportKinds::NONE,
        }
    }

    /// The kinds of exported ring that sessions on the device share their
    /// images in: those that the device has exported an image of.
    #[must_use]
    pub fn export_kinds(&self) -> ExportKinds {
        match self {
            #[cfg(all(
                feature = "vulkan",
                not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
            ))]
            Device::Vulkan(device) => device.export_kinds(),
            #[cfg(all(feature = "metal", target_vendor = "apple"))]
            Device::Metal(device) => mln_mtl::exported_target::export_kinds(device),
            #[cfg(all(feature = "gl", unix, not(target_vendor = "apple")))]
            Device::Gl(device) => mln_gl::exported_target::export_kinds(device),
            #[cfg(all(feature = "d3d12", windows))]
            Device::D3d12(device) => device.export_kinds(),
            _ => ExportKinds::NONE,
        }
    }

    /// The kind that a session on the device shares `ring`'s images in, and
    /// the kinds of sync with which the host can wait for a frame (the
    /// producer's) and a session for the host's reads (the consumer's).
    ///
    /// Fails with [`ErrorKind::Unsupported`](mln_style::error::ErrorKind) when the
    /// device exports none of the ring's kinds.
    pub fn export_plan(&self, ring: &ExportedRing) -> Result<(ExportKind, SyncKinds, SyncKinds), Error> {
        match self {
            #[cfg(all(
                feature = "vulkan",
                not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
            ))]
            Device::Vulkan(device) => {
                let kind = mln_vulkan::exported_target::plan(device, ring).map_err(gfx_error)?;
                let (producer, consumer) = mln_vulkan::exported_target::sync_kinds(device);
                Ok((kind, producer, consumer))
            }
            #[cfg(all(feature = "metal", target_vendor = "apple"))]
            Device::Metal(device) => {
                let kind = mln_mtl::exported_target::plan(device, ring).map_err(gfx_error)?;
                let (producer, consumer) = mln_mtl::exported_target::sync_kinds(device);
                Ok((kind, producer, consumer))
            }
            #[cfg(all(feature = "gl", unix, not(target_vendor = "apple")))]
            Device::Gl(device) => {
                let kind = mln_gl::exported_target::plan(device, ring).map_err(gfx_error)?;
                let (producer, consumer) = mln_gl::exported_target::sync_kinds(device);
                Ok((kind, producer, consumer))
            }
            #[cfg(all(feature = "d3d12", windows))]
            Device::D3d12(device) => {
                let kind = mln_d3d12::exported_target::plan(device, ring).map_err(gfx_error)?;
                let (producer, consumer) = mln_d3d12::exported_target::sync_kinds();
                Ok((kind, producer, consumer))
            }
            _ => {
                let _ = ring;
                Err(Error::unsupported(format!("a {:?} device exports no ring", self.backend())))
            }
        }
    }

    /// The kinds of sync with which the host can wait for an exported
    /// ring's frame (the producer's) and a session for the host's reads (the
    /// consumer's), on a device that exports a ring.
    #[must_use]
    pub fn export_sync_kinds(&self) -> (SyncKinds, SyncKinds) {
        if self.export_kinds().is_empty() {
            return (SyncKinds::NONE, SyncKinds::NONE);
        }
        match self {
            #[cfg(all(
                feature = "vulkan",
                not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
            ))]
            Device::Vulkan(device) => mln_vulkan::exported_target::sync_kinds(device),
            #[cfg(all(feature = "metal", target_vendor = "apple"))]
            Device::Metal(device) => mln_mtl::exported_target::sync_kinds(device),
            #[cfg(all(feature = "gl", unix, not(target_vendor = "apple")))]
            Device::Gl(device) => mln_gl::exported_target::sync_kinds(device),
            #[cfg(all(feature = "d3d12", windows))]
            Device::D3d12(_) => mln_d3d12::exported_target::sync_kinds(),
            _ => (SyncKinds::NONE, SyncKinds::NONE),
        }
    }

    /// The library's device for `ring`: on the first of [`new`](Self::new)'s
    /// backends whose device exports one of the ring's kinds.
    ///
    /// Fails with [`ErrorKind::Unsupported`](mln_style::error::ErrorKind) when no
    /// backend's device does, and as [`new`](Self::new) does.
    pub fn for_exported_ring(ring: &ExportedRing) -> Result<Device, Error> {
        #[cfg(target_family = "wasm")]
        {
            let _ = ring;
            Err(Error::unsupported("the browser has no library devices"))
        }
        #[cfg(not(target_family = "wasm"))]
        {
            let mut error = Error::unsupported("no backend of this build exports the ring's kinds of image");
            for backend in Self::native_order() {
                match Self::with_backend(*backend, DeviceOptions::default()) {
                    Ok(device) => match device.export_plan(ring) {
                        Ok(_) => return Ok(device),
                        Err(e) => error = e,
                    },
                    Err(e) if missing(&e) => {}
                    Err(e) => return Err(e),
                }
            }
            Err(error)
        }
    }

    /// Whether sessions on the device present to the host's own surfaces:
    /// a Vulkan device's `VkSurfaceKHR`s, or the `EGLSurface`s of an OpenGL
    /// device that wraps the host's context.
    #[must_use]
    pub fn presents_to_host_surfaces(&self) -> bool {
        match self {
            #[cfg(all(
                feature = "vulkan",
                not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
            ))]
            Device::Vulkan(device) => device.presents(),
            #[cfg(all(feature = "gl", not(target_family = "wasm")))]
            Device::Gl(device) => device.is_host(),
            _ => false,
        }
    }

    /// Whether sessions on the device present to the surfaces of
    /// `surface`'s type: a Vulkan device's instance needs the type's surface
    /// extension, which the loader may lack.
    #[must_use]
    pub fn presents_to(&self, surface: SurfaceType) -> bool {
        if !surface.presents_with(self.backend()) {
            return false;
        }
        match self {
            #[cfg(all(
                feature = "vulkan",
                not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
            ))]
            Device::Vulkan(device) => surface.vulkan_extension().is_some_and(|name| device.presents_through(name)),
            _ => true,
        }
    }

    /// The backends [`new`](Self::new) tries, in order. Vulkan comes before
    /// D3D12 on Windows, as it renders frames faster on the GPUs measured.
    #[cfg(not(target_family = "wasm"))]
    fn native_order() -> &'static [BackendType] {
        if cfg!(target_os = "macos") {
            &[BackendType::Metal, BackendType::Vulkan, BackendType::OpenGL, BackendType::WebGPU]
        } else if cfg!(target_vendor = "apple") {
            &[BackendType::Metal, BackendType::WebGPU]
        } else if cfg!(windows) {
            &[BackendType::Vulkan, BackendType::D3D12, BackendType::OpenGL, BackendType::WebGPU]
        } else {
            &[BackendType::Vulkan, BackendType::OpenGL, BackendType::WebGPU]
        }
    }

    /// The host's WebGPU device and queue, which `instance` made. The
    /// session configures its surfaces with `format`, which each surface
    /// must support.
    #[cfg(all(feature = "webgpu", not(target_family = "wasm")))]
    #[must_use]
    pub fn webgpu(
        instance: wgpu::Instance,
        device: wgpu::Device,
        queue: wgpu::Queue,
        format: wgpu::TextureFormat,
    ) -> Device {
        Device::WebGpu(mln_webgpu::Device::from_wgpu(Some(instance), device, queue, Some(format)))
    }

    /// The backend the device is of.
    #[must_use]
    pub fn backend(&self) -> BackendType {
        match *self {
            #[cfg(feature = "webgpu")]
            Device::WebGpu(_) => BackendType::WebGPU,
            #[cfg(all(feature = "metal", target_vendor = "apple"))]
            Device::Metal(_) => BackendType::Metal,
            #[cfg(all(
                feature = "vulkan",
                not(any(all(target_vendor = "apple", not(target_os = "macos")), target_family = "wasm"))
            ))]
            Device::Vulkan(_) => BackendType::Vulkan,
            #[cfg(all(feature = "d3d12", windows))]
            Device::D3d12(_) => BackendType::D3D12,
            #[cfg(all(feature = "gl", not(target_family = "wasm")))]
            Device::Gl(_) => BackendType::OpenGL,
            #[cfg(all(feature = "gl", target_family = "wasm"))]
            Device::WebGl(_) => BackendType::OpenGL,
        }
    }

    /// Whether this device wraps a host `WebGL2RenderingContext`.
    #[cfg(all(feature = "gl", target_family = "wasm"))]
    #[must_use]
    pub fn is_wrapped_web_gl(&self) -> bool {
        matches!(self, Device::WebGl(Some(_)))
    }

    /// In the browser, a WebGL device for the host's
    /// `WebGL2RenderingContext`. Its sessions render into borrowed
    /// `WebGLTexture` rings in that context, or present to the context's own
    /// canvas ([`Surface::web_canvas`]).
    ///
    /// Fails with [`ErrorKind::InvalidArgument`](mln_style::error::ErrorKind) when
    /// `context` isn't a `WebGL2RenderingContext`.
    #[cfg(all(feature = "gl", target_family = "wasm"))]
    pub fn web_gl(context: &wasm_bindgen::JsValue) -> Result<Device, Error> {
        let context = wasm_bindgen::JsCast::dyn_ref::<web_sys::WebGl2RenderingContext>(context)
            .ok_or_else(|| Error::invalid_argument("a WebGL device wraps a WebGL2RenderingContext"))?;
        Ok(Device::WebGl(Some(mln_gl::WebGlDevice::new(context.clone()))))
    }

    /// In the browser, the library's device on the browser's WebGPU, which
    /// arrives asynchronously. A surface session on a canvas without a
    /// device asks for one itself, and attaches once it has it.
    ///
    /// Fails as [`mln_webgpu::Device::request`] does.
    #[cfg(all(feature = "webgpu", target_family = "wasm"))]
    pub async fn request_web_gpu() -> Result<Device, Error> {
        mln_webgpu::Device::request().await.map(Device::WebGpu).map_err(super::gfx_error)
    }
}
