// The controls' paint, which an overlay of the window's backend draws over
// each frame of the map (`DriverWork::set_overlay`): egui's own renderer on
// WebGPU, its own painter on OpenGL ES (gl_overlay.rs), and on Metal, Vulkan
// and D3D12 egui's meshes drawn in the frame's command buffer or list
// (metal_overlay.rs, vulkan_overlay.rs, d3d12_overlay.rs).

use std::rc::Rc;

/// Render-thread paint state shared between the UI loop and the overlay.
#[expect(clippy::disallowed_types, reason = "single-threaded render-thread paint state shared with the overlay")]
pub(crate) type SharedPaint = Rc<std::cell::RefCell<Paint>>;

/// The controls' last frame, which the overlay paints over each frame of the
/// map until the next.
#[derive(Default)]
pub(crate) struct Paint {
    pub(crate) primitives: Vec<egui::ClippedPrimitive>,
    /// The textures to update before painting, and to free after.
    pub(crate) textures: egui::TexturesDelta,
    pub(crate) pixels_per_point: f32,
    /// The GPU that the overlay draws on, where only the overlay can name
    /// it: OpenGL's renderer, which its context names.
    pub(crate) renderer: Option<String>,
}

impl Paint {
    /// Has egui send every texture again, whole, with its next pass, for an
    /// overlay that has none (egui sends a texture once): the font atlas,
    /// and the images, which egui loads again.
    pub(crate) fn resend_textures(&mut self, ui: &egui::Context) {
        self.textures.clear();
        #[expect(
            clippy::redundant_closure_for_method_calls,
            reason = "`FontsView::image` takes one lifetime of the view, the closure every one"
        )]
        let font_image = ui.fonts(|fonts| fonts.image());
        ui.tex_manager().write().set(
            egui::TextureId::default(),
            egui::epaint::ImageDelta::full(font_image, egui::epaint::TextureAtlas::texture_options()),
        );
        ui.forget_all_images();
    }
}

impl Drop for Paint {
    fn drop(&mut self) {
        // The window closes with these unpainted, which is fine.
        self.textures.clear();
    }
}

/// Initializes an overlay's painter on the first frame, latching failure so a
/// broken backend logs once and skips subsequent frames.
pub(crate) fn init_painter<'a, P, E: std::fmt::Display>(
    painter: &'a mut Option<P>,
    failed: &mut bool,
    make: impl FnOnce() -> Result<P, E>,
) -> Option<&'a mut P> {
    if *failed {
        return None;
    }
    if painter.is_none() {
        match make() {
            Ok(new) => *painter = Some(new),
            Err(error) => {
                tracing::error!(%error, "The controls can't be drawn");
                *failed = true;
                return None;
            }
        }
    }
    painter.as_mut()
}

/// Shared egui mesh/texture preparation for the Metal, Vulkan, and D3D12
/// overlays.
#[cfg(any(target_os = "macos", not(target_vendor = "apple")))]
pub(crate) mod mesh {
    /// The size of an `epaint::Vertex`: position and texture coordinates as f32
    /// pairs, then the color as four bytes.
    pub(crate) const VERTEX_STRIDE: usize = 20;

    /// One indexed mesh draw inside a [`PreparedFrame`]. `clip` is
    /// `[x0, y0, x1, y1]` in physical pixels, clamped to the target.
    #[derive(Clone, Copy)]
    pub(crate) struct MeshDraw {
        pub(crate) clip: [u32; 4],
        pub(crate) texture_id: egui::TextureId,
        pub(crate) first_vertex: u32,
        pub(crate) first_index: u32,
        pub(crate) index_count: u32,
    }

    pub(crate) struct PreparedFrame {
        pub(crate) vertices: Vec<u8>,
        pub(crate) indices: Vec<u8>,
        pub(crate) screen_size: [f32; 2],
        pub(crate) draws: Vec<MeshDraw>,
    }

    /// Extracts `[width, height]` and tightly-packed RGBA8 bytes from a
    /// non-empty egui texture delta.
    pub(crate) fn texture_pixels(delta: &egui::epaint::ImageDelta) -> Option<([u32; 2], Vec<u8>)> {
        let egui::ImageData::Color(image) = &delta.image;
        let [w, h] = image.size;
        (w > 0 && h > 0)
            .then(|| ([w as u32, h as u32], image.pixels.iter().flat_map(egui::Color32::to_array).collect()))
    }

    /// Packs visible egui meshes into contiguous vertex/index byte buffers and
    /// a draw list with pixel-clamped scissor rects.
    pub(crate) fn prepare_frame(
        primitives: &[egui::ClippedPrimitive],
        size: [u32; 2],
        pixels_per_point: f32,
        has_texture: impl Fn(egui::TextureId) -> bool,
    ) -> Option<PreparedFrame> {
        let (width, height) = (size[0] as f32, size[1] as f32);
        let (mut vertices, mut indices, mut draws) = (Vec::new(), Vec::new(), Vec::new());
        for primitive in primitives {
            let egui::epaint::Primitive::Mesh(mesh) = &primitive.primitive else { continue };
            if mesh.indices.is_empty() || !has_texture(mesh.texture_id) {
                continue;
            }
            let clip = primitive.clip_rect;
            let x0 = (clip.min.x * pixels_per_point).round().clamp(0.0, width) as u32;
            let y0 = (clip.min.y * pixels_per_point).round().clamp(0.0, height) as u32;
            let x1 = (clip.max.x * pixels_per_point).round().clamp(0.0, width) as u32;
            let y1 = (clip.max.y * pixels_per_point).round().clamp(0.0, height) as u32;
            if x1 <= x0 || y1 <= y0 {
                continue;
            }
            draws.push(MeshDraw {
                clip: [x0, y0, x1, y1],
                texture_id: mesh.texture_id,
                first_vertex: (vertices.len() / VERTEX_STRIDE) as u32,
                first_index: (indices.len() / size_of::<u32>()) as u32,
                index_count: mesh.indices.len() as u32,
            });
            for v in &mesh.vertices {
                for f in [v.pos.x, v.pos.y, v.uv.x, v.uv.y] {
                    vertices.extend_from_slice(&f.to_ne_bytes());
                }
                vertices.extend_from_slice(&v.color.to_array());
            }
            for index in &mesh.indices {
                indices.extend_from_slice(&index.to_ne_bytes());
            }
        }
        (!draws.is_empty()).then_some(PreparedFrame {
            vertices,
            indices,
            screen_size: [width / pixels_per_point, height / pixels_per_point],
            draws,
        })
    }

    #[cfg(not(any(target_vendor = "apple", target_family = "wasm")))]
    pub(crate) fn create_mesh_buffers<G: mln_gfx::gpu::Gpu>(
        gpu: &mut G,
        frame: &PreparedFrame,
    ) -> Result<(mln_gfx::gpu::BufferId, mln_gfx::gpu::BufferId), String> {
        use mln_gfx::gpu::{BufferDesc, BufferUsage, ResourceId, destroy_unused};
        let upload = |gpu: &mut G, usage, data: &[u8]| {
            let buf = gpu
                .create_buffer(&BufferDesc { label: "egui", usage, size: data.len() as u64 })
                .map_err(|e| e.to_string())?;
            if let Err(e) = gpu.write_buffer(buf, 0, data) {
                destroy_unused(gpu, [ResourceId::Buffer(buf)]);
                return Err(e.to_string());
            }
            Ok(buf)
        };
        let vertex = upload(gpu, BufferUsage::Vertex, &frame.vertices)?;
        match upload(gpu, BufferUsage::Index, &frame.indices) {
            Ok(index) => Ok((vertex, index)),
            Err(e) => {
                destroy_unused(gpu, [ResourceId::Buffer(vertex)]);
                Err(e)
            }
        }
    }

    #[cfg(not(any(target_vendor = "apple", target_family = "wasm")))]
    pub(crate) fn create_texture<G: mln_gfx::gpu::Gpu>(
        gpu: &mut G,
        size: mln_gfx::Size,
        pixels: &[u8],
    ) -> Result<mln_gfx::gpu::TextureId, mln_gfx::gpu::GpuError> {
        use mln_gfx::gpu::{ResourceId, TextureDesc, TextureFormat, TextureRegion, TextureUsage, destroy_unused};
        let tex = gpu.create_texture(&TextureDesc {
            label: "egui",
            size,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsage { sampled: true, ..TextureUsage::default() },
            mipmapped: false,
        })?;
        if let Err(e) = gpu.write_texture(tex, TextureRegion::whole(size), pixels) {
            destroy_unused(gpu, [ResourceId::Texture(tex)]);
            return Err(e);
        }
        Ok(tex)
    }
}

/// The overlay that paints the controls on WebGPU: egui's renderer on the
/// map's device, made with the first frame.
pub(crate) fn webgpu_overlay(paint: SharedPaint) -> mln_webgpu::Overlay {
    let mut renderer: Option<egui_wgpu::Renderer> = None;
    Box::new(move |target: &mln_webgpu::OverlayTarget<'_>| {
        let renderer = renderer.get_or_insert_with(|| {
            egui_wgpu::Renderer::new(target.device, target.format, egui_wgpu::RendererOptions::default())
        });
        let mut paint = paint.borrow_mut();
        let mut textures = std::mem::take(&mut paint.textures);
        for (id, deltas) in &textures.set {
            for delta in deltas {
                renderer.update_texture(target.device, target.queue, *id, delta);
            }
        }
        if !paint.primitives.is_empty() {
            let screen = egui_wgpu::ScreenDescriptor {
                size_in_pixels: [target.size.width, target.size.height],
                pixels_per_point: paint.pixels_per_point,
            };
            let mut encoder =
                target.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("controls") });
            let mut commands =
                renderer.update_buffers(target.device, target.queue, &mut encoder, &paint.primitives, &screen);
            {
                let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("controls"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: target.view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                });
                renderer.render(&mut pass.forget_lifetime(), &paint.primitives, &screen);
            }
            commands.push(encoder.finish());
            target.queue.submit(commands);
        }
        for id in &textures.free {
            renderer.free_texture(id);
        }
        textures.clear();
    })
}
