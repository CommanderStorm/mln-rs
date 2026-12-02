use mln_gfx::frame::{FrameTarget as _, Handoff};
use mln_gfx::gpu::{ColorAttachment, Gpu as _, LoadOp, PassDesc, TextureRegion};
use mln_gfx::{RendererBackend as _, Rgba, Size, SyncKind};

use crate::{BorrowedTarget, BorrowedTextures, Device, RendererBackend};

/// A ring of two host textures of `size`.
fn textures(device: &Device, size: Size) -> BorrowedTextures {
    let texture = || {
        device.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("host texture"),
            size: wgpu::Extent3d { width: size.width, height: size.height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
    };
    BorrowedTextures { textures: vec![texture(), texture()], size, depth_textures: Vec::new() }
}

// A target torn down with a frame begun forgets the frame's imports.
#[test]
fn a_target_torn_down_in_a_frame_forgets_its_imports() {
    let Some(device) = super::device() else {
        return;
    };
    let mut backend = RendererBackend::new(&device);
    let size = Size::new(4, 4);
    let before = backend.gpu().texture_count();
    let mut target = BorrowedTarget::new(&mut backend, textures(&device, size), SyncKind::CpuComplete).expect("a ring");
    let gpu = backend.gpu();
    target.begin_frame(gpu).expect("a frame");
    assert!(gpu.texture_count() > before, "the frame imports its textures");
    target.tear_down(gpu);
    assert_eq!(gpu.texture_count(), before);
}

// Ending a QueueOrder frame submits its recorded pass without the caller
// flushing separately.
#[test]
fn ending_a_queue_order_frame_flushes_recorded_work() {
    let Some(device) = super::device() else {
        return;
    };
    let mut backend = RendererBackend::new(&device);
    let size = Size::new(4, 4);
    let host_texture = device.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("host texture"),
        size: wgpu::Extent3d { width: size.width, height: size.height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let ring = BorrowedTextures { textures: vec![host_texture.clone()], size, depth_textures: Vec::new() };
    let mut target = BorrowedTarget::new(&mut backend, ring, SyncKind::QueueOrder).expect("a ring");
    let gpu = backend.gpu();
    let frame = target.begin_frame(gpu).expect("a frame");
    gpu.begin_pass(&PassDesc {
        label: "clear",
        color: Some(ColorAttachment { texture: frame.color, load: LoadOp::Clear(Rgba::new(1.0, 0.0, 0.0, 1.0)) }),
        depth_stencil: None,
    })
    .expect("pass");
    gpu.end_pass().expect("end pass");
    assert!(matches!(target.end_frame(gpu), Handoff::GivenBack { slot: 0, .. }));

    // A separate backend reads the texture without flushing the first.
    let mut reader = RendererBackend::new(&device);
    let imported = reader.gpu().import_texture(&host_texture);
    let readback = reader.gpu().read_texture(imported, TextureRegion::whole(size)).expect("readback");
    let pixels = reader.gpu().take_readback(readback, true).expect("take").expect("pixels");
    assert_eq!(&pixels[..4], &[255, 0, 0, 255]);
    target.tear_down(backend.gpu());
}
