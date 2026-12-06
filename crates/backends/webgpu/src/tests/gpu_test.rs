use mln_builtins::conformance::programs::VERTEX_TEXEL;
use mln_builtins::conformance::{
    Check, assert_checks_pass, custom_layers, foreign_ids, imported_textures, mipmapped_targets, mipmapped_targets_of,
    mipmapped_writes, wall_quads,
};
use mln_gfx::color_mode::ColorMode;
use mln_gfx::cull_face_mode::CullFaceMode;
use mln_gfx::depth_mode::DepthMode;
use mln_gfx::gfx_types::{AttributeDataType, DrawModeType};
use mln_gfx::gpu::{
    BindGroupEntry, BindingsDesc, BufferDesc, BufferUsage, ColorAttachment, DepthState, Draw, DynamicState, FixedState,
    GeometryDesc, Gpu, LoadOp, PassDesc, PipelineDesc, Scissor, ShaderKey, StencilState, TargetFormats, TextureDesc,
    TextureFormat, TextureRegion, TextureUsage, VertexAttribute, VertexBufferLayout, VertexStep,
};
use mln_gfx::stencil_mode::StencilMode;
use mln_gfx::texture2d::SamplerState;
use mln_gfx::{Rgba, Size};

use crate::{CustomLayerEncoder, CustomLayerPass, Device, WebGpu};

/// The checks of WebGPU's own.
const CHECKS: [(&str, Check<WebGpu>); 2] = [
    ("wall_quads", wall_quads),
    ("mipmapped_targets of a format that shaders can't write, whose levels a pass draws", |gpu| {
        mipmapped_targets_of(gpu, TextureFormat::Bgra8Unorm)
    }),
];

/// Each check passes on a backend of its own.
#[test]
fn the_backend_passes_the_conformance_checks() {
    let Some(device) = super::device() else {
        return;
    };
    assert_checks_pass(&CHECKS, || Some(WebGpu::new(&device)));
}

/// Each round makes small buffers that fill more than a page, keeps one and
/// destroys the rest: the next rounds take the destroyed ones' bytes, so
/// the survivors don't each keep a page of their own.
#[test]
fn small_buffers_take_the_bytes_of_destroyed_ones() {
    let Some(device) = super::device() else {
        return;
    };
    for usage in [BufferUsage::Uniform, BufferUsage::Vertex, BufferUsage::Index] {
        let mut gpu = WebGpu::new(&device);
        for _ in 0..16 {
            let desc = BufferDesc { label: "small", usage, size: 256 };
            let buffers: Vec<_> = (0..100).map(|_| gpu.create_buffer(&desc).expect("a buffer")).collect();
            for buffer in &buffers[1..] {
                gpu.destroy((*buffer).into()).expect("destroyed");
            }
            gpu.flush(false).expect("flushed");
        }
        // 115 buffers live at most, of 256 bytes, which 2 pages hold.
        assert!(gpu.page_count() <= 2, "{usage:?}: {} pages", gpu.page_count());
    }
}

#[test]
fn a_backend_rejects_another_backends_ids() {
    let Some(device) = super::device() else {
        return;
    };
    foreign_ids(&mut WebGpu::new(&device), &mut WebGpu::new(&device)).expect("the valid calls");
}

/// The mips of a device without storage textures, where a compute pass
/// can't write them: a pass draws each level. The host's device keeps
/// wgpu's handler, which panics on a validation error.
#[test]
fn a_device_without_storage_textures_draws_each_mip_level() {
    let Some(host) = super::device() else {
        return;
    };
    let adapter = host.adapter().expect("the library's adapter");
    let limits = wgpu::Limits { max_storage_textures_per_shader_stage: 0, ..host.device().limits() };
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("host device"),
        required_limits: limits,
        ..Default::default()
    }))
    .expect("device");
    let device = Device::from_wgpu(host.instance().cloned(), device, queue, None);
    mipmapped_targets(&mut WebGpu::new(&device)).expect("the frames");
    mipmapped_writes(&mut WebGpu::new(&device)).expect("the written texture's frames");
}

// A frame read back each time copies into the buffer of the readback
// before, which holds what the last copy wrote.
#[test]
fn a_readback_copies_into_the_last_ones_buffer() {
    let Some(device) = super::device() else {
        return;
    };
    let mut gpu = WebGpu::new(&device);
    let size = Size { width: 4, height: 2 };
    let texture = gpu
        .create_texture(&TextureDesc {
            label: "read back",
            size,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsage { sampled: true, copy_src: true, ..TextureUsage::default() },
            mipmapped: false,
        })
        .expect("a texture");
    let whole = TextureRegion::whole(size);
    gpu.write_texture(texture, whole, &[1; 4 * 4 * 2]).expect("the first texels");
    let first = gpu.read_texture(texture, whole).expect("a readback");
    let buffer = gpu.readback_buffer(first).cloned();
    assert_eq!(gpu.take_readback(first, true).expect("the texels"), Some(vec![1; 4 * 4 * 2]));
    gpu.write_texture(texture, whole, &[2; 4 * 4 * 2]).expect("the second texels");
    let second = gpu.read_texture(texture, whole).expect("a readback");
    assert!(buffer.is_some() && gpu.readback_buffer(second) == buffer.as_ref(), "the first readback's buffer");
    assert_eq!(gpu.take_readback(second, true).expect("the texels"), Some(vec![2; 4 * 4 * 2]));
}

#[test]
fn custom_layers_get_the_backends_encoder_and_pass() {
    let Some(device) = super::device() else {
        return;
    };
    custom_layers(
        &mut WebGpu::new(&device),
        |lent| assert!(lent.is::<CustomLayerEncoder>()),
        |lent| {
            let lent = lent.downcast_mut::<CustomLayerPass>().expect("a WebGPU pass");
            assert_eq!(lent.color_format, wgpu::TextureFormat::Rgba8Unorm);
        },
    )
    .expect("the frames");
}

#[test]
fn imported_textures_draw_like_the_backends_own() {
    let Some(device) = super::device() else {
        return;
    };
    imported_textures(&mut WebGpu::new(&device), |gpu, texture| {
        let native = gpu.native_texture(texture).expect("a texture of the backend's").clone();
        Ok(gpu.import_texture(&native))
    })
    .expect("the frames");
}

#[test]
fn steady_state_draw_runs_cache_in_bundles_and_evict_on_destroy() {
    let Some(device) = super::device() else {
        return;
    };
    let mut gpu = WebGpu::new(&device);
    let size = Size { width: 4, height: 2 };
    let target = gpu
        .create_texture(&TextureDesc {
            label: "target",
            size,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsage { render_target: true, copy_src: true, ..TextureUsage::default() },
            mipmapped: false,
        })
        .expect("target");
    let palette = gpu
        .create_texture(&TextureDesc {
            label: "palette",
            size: Size { width: 2, height: 1 },
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsage { sampled: true, ..TextureUsage::default() },
            mipmapped: false,
        })
        .expect("palette");
    let (red, green) = ([255u8, 0, 0, 255], [0u8, 255, 0, 255]);
    gpu.write_texture(palette, TextureRegion::whole(Size { width: 2, height: 1 }), &[red, green].concat())
        .expect("palette write");
    let sampler = gpu.create_sampler(SamplerState::default()).expect("sampler");
    let shader = gpu.create_shader(&ShaderKey::new(&VERTEX_TEXEL, [])).expect("shader");
    let layouts = [VertexBufferLayout {
        stride: 8,
        step: VertexStep::Vertex,
        attributes: vec![VertexAttribute {
            location: VERTEX_TEXEL.location("pos_texel") as u32,
            format: AttributeDataType::Short4,
            offset: 0,
        }],
    }];
    let pipeline = gpu
        .create_pipeline(&PipelineDesc {
            shader,
            vertex_buffers: &layouts,
            state: FixedState {
                primitive: DrawModeType::Triangles,
                cull: CullFaceMode::disabled(),
                blend: ColorMode::unblended().blend_function,
                color_mask: ColorMode::unblended().mask,
                depth: DepthState::from(&DepthMode::disabled()),
                stencil: StencilState::from(&StencilMode::disabled()),
            },
            targets: TargetFormats { color: Some(TextureFormat::Rgba8Unorm), depth_stencil: None },
        })
        .expect("pipeline");
    let bindings = gpu
        .create_bindings(&BindingsDesc {
            label: "palette",
            shader,
            entries: &[BindGroupEntry::Texture {
                slot: VERTEX_TEXEL.texture_slot("image") as u32,
                texture: palette,
                sampler,
            }],
        })
        .expect("bindings");

    // Left half reads texel (0, 0) = red; right half reads texel (1, 0) = green.
    let vertices: [[i16; 4]; 8] = [
        [-1, -1, 0, 0],
        [0, -1, 0, 0],
        [-1, 1, 0, 0],
        [0, 1, 0, 0],
        [0, -1, 1, 0],
        [1, -1, 1, 0],
        [0, 1, 1, 0],
        [1, 1, 1, 0],
    ];
    let vertex_bytes: Vec<u8> = vertices.iter().flatten().flat_map(|v| v.to_ne_bytes()).collect();
    let index_bytes: Vec<u8> = [0u16, 1, 2, 1, 2, 3, 4, 5, 6, 5, 6, 7].iter().flat_map(|i| i.to_ne_bytes()).collect();
    let vertex_buffer = gpu
        .create_buffer(&BufferDesc { label: "v", usage: BufferUsage::Vertex, size: vertex_bytes.len() as u64 })
        .expect("vertex buffer");
    gpu.write_buffer(vertex_buffer, 0, &vertex_bytes).expect("vertex write");
    let index_buffer = gpu
        .create_buffer(&BufferDesc { label: "i", usage: BufferUsage::Index, size: index_bytes.len() as u64 })
        .expect("index buffer");
    gpu.write_buffer(index_buffer, 0, &index_bytes).expect("index write");
    let geometry = gpu
        .create_geometry(&GeometryDesc {
            shader,
            layouts: &layouts,
            vertex_buffers: &[(vertex_buffer, 0)],
            index_buffer,
        })
        .expect("geometry");

    let base_dynamic = DynamicState {
        depth_range: (0.0, 1.0),
        scissor: Scissor::whole(size),
        stencil_reference: 0,
        blend_constant: Rgba::new(0.0, 0.0, 0.0, 0.0),
        line_width: 1.0,
    };
    let make_draw = |first_index, dynamic| Draw {
        pipeline,
        bindings,
        geometry,
        first_index,
        index_count: 6,
        base_vertex: 0,
        first_instance: 0,
        instance_count: 1,
        global_index: 0,
        dynamic,
    };
    let left_draw = make_draw(0, base_dynamic);
    let right_draw = make_draw(6, base_dynamic);

    let pass_desc = PassDesc {
        label: "bundle test",
        color: Some(ColorAttachment { texture: target, load: LoadOp::Clear(Rgba::new(0.0, 0.0, 0.0, 1.0)) }),
        depth_stencil: None,
    };
    let assert_halves = |gpu: &mut WebGpu, label: &str| {
        let readback = gpu.read_texture(target, TextureRegion::whole(size)).expect("readback");
        let pixels = gpu.take_readback(readback, true).expect("take").expect("ready");
        assert_eq!(&pixels[0..4], &red, "{label}: left pixel");
        assert_eq!(&pixels[8..12], &green, "{label}: right pixel");
    };

    let draw_bundle_run = |gpu: &mut WebGpu, label: &str| {
        gpu.begin_pass(&pass_desc).expect(label);
        for i in 0..crate::bundles::MIN_BUNDLE_DRAWS {
            let draw = if i % 2 == 0 { &left_draw } else { &right_draw };
            gpu.draw(draw).expect(label);
        }
        gpu.end_pass().expect(label);
    };

    // Frame 1: first sight encodes directly (no bundle promoted yet).
    draw_bundle_run(&mut gpu, "frame 1");
    assert_eq!(gpu.bundle_stats(), (0, 0, 0));
    assert_halves(&mut gpu, "frame 1");

    // Frame 2: second sight promotes the run into a cached bundle.
    draw_bundle_run(&mut gpu, "frame 2");
    assert_eq!(gpu.bundle_stats(), (1, 1, 0));
    assert_halves(&mut gpu, "frame 2");

    // Frame 3: third sight hits the cached bundle.
    draw_bundle_run(&mut gpu, "frame 3");
    assert_eq!(gpu.bundle_stats(), (1, 1, 1));
    assert_halves(&mut gpu, "frame 3");

    // Frame 4: differing dynamic state still renders identically.
    let left_scissor = Scissor { x: 0, y: 0, width: 2, height: 2 };
    let right_scissor = Scissor { x: 2, y: 0, width: 2, height: 2 };
    gpu.begin_pass(&pass_desc).expect("pass 4");
    gpu.draw(&make_draw(0, DynamicState { scissor: left_scissor, ..base_dynamic })).expect("left 4");
    gpu.draw(&make_draw(6, DynamicState { scissor: right_scissor, ..base_dynamic })).expect("right 4");
    gpu.end_pass().expect("end 4");
    assert_halves(&mut gpu, "frame 4");

    // Frames 5-7: an 8-draw stencil-tested run with a nonzero reference at
    // pass start promotes, hits, and forwards its stencil reference across
    // `execute_bundles`.
    let depth_stencil = gpu
        .create_texture(&TextureDesc {
            label: "ds",
            size,
            format: TextureFormat::Depth24PlusStencil8,
            usage: TextureUsage { render_target: true, ..TextureUsage::default() },
            mipmapped: false,
        })
        .expect("depth_stencil");
    let stencil_pipeline = gpu
        .create_pipeline(&PipelineDesc {
            shader,
            vertex_buffers: &layouts,
            state: FixedState {
                primitive: DrawModeType::Triangles,
                cull: CullFaceMode::disabled(),
                blend: ColorMode::unblended().blend_function,
                color_mask: ColorMode::unblended().mask,
                depth: DepthState::from(&DepthMode::disabled()),
                stencil: StencilState {
                    test: mln_gfx::stencil_mode::Test::Equal { mask: 0xFF },
                    write_mask: 0,
                    fail: mln_gfx::types::StencilOpType::Keep,
                    depth_fail: mln_gfx::types::StencilOpType::Keep,
                    pass: mln_gfx::types::StencilOpType::Keep,
                },
            },
            targets: TargetFormats {
                color: Some(TextureFormat::Rgba8Unorm),
                depth_stencil: Some(TextureFormat::Depth24PlusStencil8),
            },
        })
        .expect("stencil pipeline");
    let zero_mask_stencil_pipeline = gpu
        .create_pipeline(&PipelineDesc {
            shader,
            vertex_buffers: &layouts,
            state: FixedState {
                primitive: DrawModeType::Triangles,
                cull: CullFaceMode::disabled(),
                blend: ColorMode::unblended().blend_function,
                color_mask: ColorMode::unblended().mask,
                depth: DepthState::from(&DepthMode::disabled()),
                stencil: StencilState {
                    test: mln_gfx::stencil_mode::Test::Equal { mask: 0 },
                    write_mask: 0,
                    fail: mln_gfx::types::StencilOpType::Keep,
                    depth_fail: mln_gfx::types::StencilOpType::Keep,
                    pass: mln_gfx::types::StencilOpType::Keep,
                },
            },
            targets: TargetFormats {
                color: Some(TextureFormat::Rgba8Unorm),
                depth_stencil: Some(TextureFormat::Depth24PlusStencil8),
            },
        })
        .expect("zero-mask stencil pipeline");
    let stencil_pass = PassDesc {
        label: "stencil bundle test",
        color: pass_desc.color,
        depth_stencil: Some(mln_gfx::gpu::DepthStencilAttachment {
            texture: depth_stencil,
            depth: LoadOp::Clear(1.0),
            depth_store: mln_gfx::gpu::StoreOp::Discard,
            stencil: LoadOp::Clear(5),
            stencil_store: mln_gfx::gpu::StoreOp::Discard,
        }),
    };
    let stencil_dynamic = DynamicState { stencil_reference: 5, ..base_dynamic };
    // Start the run with a zero-mask stencil pipeline (where wgpu treats
    // stencil as disabled and does not flag `STENCIL_REFERENCE`), followed by
    // a real `Equal { mask: 0xFF }` pipeline so bundle replay must select the
    // second pipeline to flush `set_stencil_reference`.
    let draw_stencil_run = |gpu: &mut WebGpu, label: &str| {
        gpu.begin_pass(&stencil_pass).expect(label);
        let zero_mask_draw = Draw { pipeline: zero_mask_stencil_pipeline, ..make_draw(0, stencil_dynamic) };
        gpu.draw(&zero_mask_draw).expect(label);
        for i in 0..crate::bundles::MIN_BUNDLE_DRAWS {
            let draw =
                Draw { pipeline: stencil_pipeline, ..make_draw(if i % 2 == 0 { 0 } else { 6 }, stencil_dynamic) };
            gpu.draw(&draw).expect(label);
        }
        gpu.end_pass().expect(label);
    };
    draw_stencil_run(&mut gpu, "stencil 1");
    assert_eq!(gpu.bundle_stats(), (1, 1, 1));
    assert_halves(&mut gpu, "stencil 1");
    draw_stencil_run(&mut gpu, "stencil 2");
    assert_eq!(gpu.bundle_stats(), (2, 2, 1));
    assert_halves(&mut gpu, "stencil 2");
    draw_stencil_run(&mut gpu, "stencil 3");
    assert_eq!(gpu.bundle_stats(), (2, 2, 2));
    assert_halves(&mut gpu, "stencil 3");

    // Final frame: mid-pass `destroy` flushes buffered draws before removing
    // resources and evicts every cached bundle referencing them.
    gpu.begin_pass(&pass_desc).expect("destroy pass");
    gpu.draw(&left_draw).expect("left destroy");
    gpu.draw(&right_draw).expect("right destroy");
    gpu.destroy(bindings.into()).expect("destroy bindings mid-pass");
    gpu.end_pass().expect("end destroy");
    assert_eq!(gpu.bundle_stats().0, 0, "destroying bindings evicts cached bundles");
    assert_halves(&mut gpu, "destroy frame");
}
