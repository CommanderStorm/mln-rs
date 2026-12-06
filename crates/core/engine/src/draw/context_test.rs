use crate::draw::indexes::DrawIndexes;
use crate::draw::range::DrawRange;
use crate::draw::vertices::Vertices;
use crate::layer::RasterLayoutVertex;
use crate::tests::with_context;

// Stored vertices free their CPU copy once they are in a buffer.
#[test]
fn stored_vertices_free_their_data_once_they_have_a_buffer() {
    with_context(|gpu, context| {
        let vertices = context.add_vertices(vec![[1i16, 2], [3, 4]]);
        assert!(context.vertices(&vertices).is_some_and(|stored| stored.needs_upload() && stored.bytes().len() == 8));

        context.upload_vertices(gpu, &vertices).expect("uploads").expect("a buffer");
        assert!(context.vertices(&vertices).is_some_and(|stored| !stored.needs_upload() && stored.bytes().is_empty()));
        assert_eq!(vertices.count(), 2);
    });
}

// Dynamic vertices take updates of as many vertices of their type, which
// the next upload writes over their buffer, counted as a buffer update, and
// which the draws that bind them bind again.
#[test]
fn dynamic_vertices_take_updates_of_as_many_vertices() {
    with_context(|gpu, context| {
        let typed = context.add_dynamic_vertices(&[[1i16, 2], [3, 4]]);
        let vertices = typed.clone();
        let buffer = context.upload_vertices(gpu, &vertices).expect("uploads").expect("a buffer");
        assert!(context.vertices(&vertices).is_some_and(|stored| !stored.needs_upload()));

        assert!(!context.update_vertices(&typed, &[[5i16, 6]]), "another count");
        assert!(context.update_vertices(&typed, &[[5i16, 6], [7, 8]]));
        assert!(context.vertices(&vertices).is_some_and(|stored| stored.bytes()
            == bytemuck::cast_slice::<i16, u8>(&[5, 6, 7, 8])
            && stored.needs_upload()));
        let before = context.rendering_stats().clone();
        let rewritten = context.upload_vertices(gpu, &vertices).expect("uploads").expect("a buffer");
        assert_eq!(buffer, rewritten);
        let after = context.rendering_stats().clone();
        assert_eq!(after.vertex_update_bytes, before.vertex_update_bytes + 8);
        assert_eq!(after.buffer_updates, before.buffer_updates + 1);
        assert_eq!(after.num_vertex_buffers, before.num_vertex_buffers);
        assert!(context.vertices(&vertices).is_some_and(|stored| !stored.needs_upload()));

        // An upload without an update writes nothing.
        context.upload_vertices(gpu, &vertices).expect("uploads");
        assert_eq!(context.rendering_stats().buffer_updates, after.buffer_updates);
        assert_eq!(vertices.count(), 2);
    });
}

// An upload after updates of dynamic vertices leaves their buffer holding the
// last update, writing only the bounding span of bytes that changed since it
// last wrote them in a single write; an update that changes none needs no upload.
#[test]
fn dynamic_vertices_write_only_what_changed() {
    use mln_gfx::gpu::Gpu as _;

    let mut gpu = crate::tests::fake_gpu::FakeGpu::default();
    let mut context = crate::draw::context::Context::new(*gpu.caps(), 1.0);
    let mut vertices = vec![[0u32; 4]; 2048];
    let typed = context.add_dynamic_vertices(&vertices);
    let buffer = context.upload_vertices(&mut gpu, &typed).expect("uploads").expect("a buffer");
    let size = size_of_val(vertices.as_slice());

    // The vertices each update changes, whether an upload follows it, and
    // the writes that upload makes: two updates combined into one span before
    // upload, a small middle span, and an unchanged update.
    let updates: [(&[usize], bool, usize); 4] =
        [(&[100, 1000], false, 0), (&[100, 107, 300], true, 1), (&[500, 505], true, 1), (&[], true, 0)];
    for (changed, upload, writes) in updates {
        for &index in changed {
            vertices[index][index % 4] += 1;
        }
        assert!(context.update_vertices(&typed, &vertices));
        if !upload {
            continue;
        }
        assert_eq!(context.vertices(&typed).is_some_and(Vertices::needs_upload), !changed.is_empty());
        let before = context.rendering_stats().clone();
        context.upload_vertices(&mut gpu, &typed).expect("uploads");
        let after = context.rendering_stats();
        let written = after.vertex_update_bytes - before.vertex_update_bytes;
        assert!(written < size, "{written} bytes written of {size} for {changed:?}");
        assert_eq!(after.buffer_updates - before.buffer_updates, writes, "{changed:?}");
        assert_eq!(gpu.buffer_bytes(buffer), Some(bytemuck::cast_slice(&vertices)), "{changed:?}");
    }

    // The last byte of vertices whose bytes end inside a 4-byte word.
    let mut odd = vec![[0u8; 3]; 101];
    let typed = context.add_dynamic_vertices(&odd);
    let buffer = context.upload_vertices(&mut gpu, &typed).expect("uploads").expect("a buffer");
    odd[100][2] = 1;
    assert!(context.update_vertices(&typed, &odd));
    context.upload_vertices(&mut gpu, &typed).expect("uploads");
    let bytes: &[u8] = bytemuck::cast_slice(&odd);
    assert_eq!(gpu.buffer_bytes(buffer).map(|written| &written[..bytes.len()]), Some(bytes));

    context.tear_down(&mut gpu);
}

// After a submission that failed, which may have dropped the writes before
// it, the next upload of dynamic vertices writes all of them, though their
// update changes none.
#[test]
fn dynamic_vertices_write_all_again_after_a_failed_submission() {
    with_context(|gpu, context| {
        let vertices = [[1u32; 4]; 8];
        let typed = context.add_dynamic_vertices(&vertices);
        context.upload_vertices(gpu, &typed).expect("uploads");
        context.write_dynamic_vertices_again();
        assert!(context.update_vertices(&typed, &vertices));
        let before = context.rendering_stats().vertex_update_bytes;
        context.upload_vertices(gpu, &typed).expect("uploads");
        assert_eq!(context.rendering_stats().vertex_update_bytes - before, size_of_val(&vertices));
    });
}

// A draw that binds vertices writes their update in its next upload, however
// soon after its last upload the update comes.
#[test]
fn a_draw_writes_an_update_of_the_vertices_it_binds() {
    use mln_gfx::{AttributeDataType, ColorMode, CullFaceMode, DrawMode};

    use crate::draw::objects::{DrawGeometry, Mesh};
    use crate::draw::vertex_attribute::{SharedAttribute, Uniforms, VertexAttributeArray};

    with_context(|gpu, context| {
        let variant = mln_gfx::projection_variant::ProjectionVariant::Mercator;
        let shader = context.shader_key(&crate::shaders::programs::CLIPPING_MASK, Uniforms::default(), variant);
        let vertex = |x: i16| RasterLayoutVertex { a1: [x, x], a2: [0, 0] };
        let typed = context.add_dynamic_vertices(&[vertex(0), vertex(1), vertex(2)]);
        let stride = size_of::<RasterLayoutVertex>() as u32;
        let mut attrs = VertexAttributeArray::new();
        attrs.set_shared("pos", SharedAttribute::new(typed.clone(), AttributeDataType::Short2, 0, stride));
        let geometry = DrawGeometry {
            vertices: attrs,
            vertex_count: 3,
            mode: DrawMode::Triangles(),
            indexes: DrawIndexes::new(vec![0, 1, 2]),
            ranges: vec![DrawRange::indexes(0)],
            instances: None,
        };
        let mesh = Mesh::new(
            context,
            shader,
            ColorMode::alpha_blended(),
            CullFaceMode::disabled(),
            geometry,
            Default::default(),
        );
        mesh.upload(gpu, context);
        let uploaded = context.rendering_stats().buffer_updates;

        for x in 3..6 {
            assert!(context.update_vertices(&typed, &[vertex(x), vertex(x), vertex(x)]));
            mesh.upload(gpu, context);
            assert!(context.vertices(&typed).is_some_and(|stored| !stored.needs_upload()), "{x}");
            assert_eq!(context.rendering_stats().buffer_updates, uploaded + x as usize - 2, "{x}");
        }
        // Without an update, an upload writes nothing.
        mesh.upload(gpu, context);
        assert_eq!(context.rendering_stats().buffer_updates, uploaded + 3);
    });
}

// What draws share stays in the context's stores while a handle to it lasts,
// and goes once the last one drops and the context destroys what the
// renderer released.
#[test]
fn store_entries_last_as_long_as_their_handles() {
    with_context(|gpu, context| {
        let vertices = context.add_vertices(vec![[1i16, 2]]);
        let held = vertices.clone();
        let texture = context.add_texture_with(|_| {});
        let draw_texture = texture.clone();
        drop(vertices);
        drop(texture);
        context.destroy_released(gpu);
        assert!(context.vertices(&held).is_some());
        assert!(context.texture(&draw_texture).is_some());

        let key = held.key();
        drop(held);
        drop(draw_texture);
        context.destroy_released(gpu);
        assert!(!context.has_vertices(key));
    });
}

// A storage buffer outgrown one block at a time doubles each time it is
// replaced, so 64 blocks replace it 6 times, not 63.
#[test]
fn an_outgrown_storage_buffer_at_least_doubles() {
    with_context(|gpu, context| {
        let block = 64;
        let mut slot = None;
        let replaced = (1..=64)
            .filter(|&blocks| context.device().write_uniforms(gpu, &mut slot, &vec![0; blocks * block], true))
            .count();
        assert_eq!(replaced, 6);
        assert_eq!(slot.as_ref().map(super::super::buffer::Buffer::size), Some(64 * block));
    });
}
