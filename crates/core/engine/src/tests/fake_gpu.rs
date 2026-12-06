//! A [`Gpu`] that draws nothing: it keeps what it makes and checks each call
//! as a backend does, so that the engine's tests see the lifecycle of what
//! the engine makes, without a device.
//!
//! A call that names a resource it doesn't have fails with
//! [`GpuError::UnknownId`], destroying a resource that live pipelines,
//! bindings or geometry were made of fails with [`GpuError::InUse`] (in
//! debug builds, as every backend's), and a pass, a draw or a flush out of
//! order fails with [`GpuError::Invalid`], as does a pass that loads a depth
//! or stencil that the last pass into its texture discarded, whose draws
//! would test undefined values. A readback reads zeros. Buffers keep what
//! is written to them, for the tests to read ([`FakeGpu::buffer_bytes`]).

use std::any::Any;

use mln_gfx::gpu::validation::{self, BufferInfo, Dependents, TextureInfo};
use mln_gfx::gpu::{
    BindGroupEntry, BindingsDesc, BindingsId, BufferDesc, BufferId, Caps, ClipDepthRange, DepthStencilAttachment, Draw,
    GeometryDesc, GeometryId, Gpu, GpuError, LoadOp, PassDesc, PipelineDesc, PipelineId, ReadbackId, ResourceId,
    SamplerId, ShaderId, ShaderKey, SlotMap, StencilClearMethod, StoreOp, TextureDesc, TextureFormat, TextureId,
    TextureRegion,
};
use mln_gfx::texture2d::SamplerState;
use mln_gfx::util_hash::HashMap;

/// The fake's capabilities: a WebGPU device's, which draws into render
/// targets with a depth attachment and clears the stencil by drawing.
const CAPS: Caps = Caps {
    buffer_offset_alignment: 256,
    max_texture_size: 8192,
    half_float_render_targets: true,
    clip_depth: ClipDepthRange::ZeroToOne,
    render_target_depth: Some(TextureFormat::Depth32Float),
    stencil_clear: StencilClearMethod::Draw,
    cpu_rasterizer: false,
    max_line_width: 1.0,
    binds_vertex_buffers: false,
    shader_tile_clip: false,
};

#[derive(Default)]
pub(crate) struct FakeGpu {
    buffers: SlotMap<BufferId, BufferInfo>,
    /// The bytes written to each buffer, zeros where nothing was.
    buffer_bytes: HashMap<BufferId, Vec<u8>>,
    textures: SlotMap<TextureId, TextureInfo>,
    /// How many times the mips of each texture with mips were generated.
    mip_generations: HashMap<TextureId, usize>,
    samplers: SlotMap<SamplerId, ()>,
    shaders: SlotMap<ShaderId, ()>,
    pipelines: SlotMap<PipelineId, ()>,
    bindings: SlotMap<BindingsId, ()>,
    geometry: SlotMap<GeometryId, ()>,
    readbacks: SlotMap<ReadbackId, usize>,
    dependents: Dependents,
    in_pass: bool,
    /// The depth and stencil attachment of the open pass.
    open_depth_stencil: Option<DepthStencilAttachment>,
    /// Whether the last pass into each depth texture discarded its depth,
    /// and its stencil.
    discarded: HashMap<TextureId, (bool, bool)>,
}

impl FakeGpu {
    /// How many resources are live: made and not destroyed, readbacks
    /// included.
    pub(crate) fn live(&self) -> usize {
        self.buffers.len()
            + self.textures.len()
            + self.samplers.len()
            + self.shaders.len()
            + self.pipelines.len()
            + self.bindings.len()
            + self.geometry.len()
            + self.readbacks.len()
    }

    /// The bytes of `buffer`, as its writes left them.
    pub(crate) fn buffer_bytes(&self, buffer: BufferId) -> Option<&[u8]> {
        self.buffer_bytes.get(&buffer).map(Vec::as_slice)
    }

    /// How many times the mips of `texture` were generated, `None` for a
    /// texture without mips.
    pub(crate) fn mip_generations(&self, texture: TextureId) -> Option<usize> {
        self.mip_generations.get(&texture).copied()
    }

    fn buffer(&self, buffer: BufferId) -> Result<BufferInfo, GpuError> {
        self.buffers.require(buffer).copied()
    }

    fn texture(&self, texture: TextureId) -> Result<TextureInfo, GpuError> {
        self.textures.require(texture).copied()
    }

    fn shader(&self, shader: ShaderId) -> Result<(), GpuError> {
        self.shaders.check(shader)
    }

    fn outside_pass(&self, call: &str) -> Result<(), GpuError> {
        if self.in_pass {
            return Err(validation::open_pass(call));
        }
        Ok(())
    }
}

impl Gpu for FakeGpu {
    fn caps(&self) -> &Caps {
        &CAPS
    }

    fn create_buffer(&mut self, desc: &BufferDesc<'_>) -> Result<BufferId, GpuError> {
        let size = desc.size.next_multiple_of(4);
        let buffer = self.buffers.insert(BufferInfo { usage: desc.usage, size });
        self.buffer_bytes.insert(buffer, vec![0; size as usize]);
        Ok(buffer)
    }

    fn write_buffer(&mut self, buffer: BufferId, offset: u64, data: &[u8]) -> Result<(), GpuError> {
        validation::check_write(offset, data.len(), self.buffer(buffer)?.size)?;
        if let Some(bytes) = self.buffer_bytes.get_mut(&buffer) {
            let offset = offset as usize;
            bytes[offset..offset + data.len()].copy_from_slice(data);
        }
        Ok(())
    }

    fn create_texture(&mut self, desc: &TextureDesc<'_>) -> Result<TextureId, GpuError> {
        validation::check_mips(desc)?;
        let texture =
            self.textures.insert(TextureInfo { format: Some(desc.format), size: desc.size, usage: desc.usage });
        if desc.mipmapped {
            self.mip_generations.insert(texture, 0);
        }
        Ok(texture)
    }

    fn write_texture(&mut self, texture: TextureId, region: TextureRegion, data: &[u8]) -> Result<(), GpuError> {
        let info = self.texture(texture)?;
        let format = info.format.expect("a texture of a format");
        let expected = region.bytes_per_row(info.size, format)? * region.size.height as usize;
        if data.len() != expected {
            return Err(GpuError::Invalid(format!("{} bytes for a region of {expected}", data.len())));
        }
        Ok(())
    }

    fn generate_mipmaps(&mut self, texture: TextureId) -> Result<(), GpuError> {
        self.outside_pass("generate_mipmaps")?;
        self.texture(texture)?;
        let generations = self
            .mip_generations
            .get_mut(&texture)
            .ok_or_else(|| GpuError::Invalid("generating the mips of a texture without them".to_owned()))?;
        *generations += 1;
        Ok(())
    }

    fn create_sampler(&mut self, _state: SamplerState) -> Result<SamplerId, GpuError> {
        Ok(self.samplers.insert(()))
    }

    fn create_shader(&mut self, _key: &ShaderKey) -> Result<ShaderId, GpuError> {
        Ok(self.shaders.insert(()))
    }

    fn create_pipeline(&mut self, desc: &PipelineDesc<'_>) -> Result<PipelineId, GpuError> {
        self.shader(desc.shader)?;
        Ok(self.dependents.insert_pipeline(&mut self.pipelines, desc.shader, ()))
    }

    fn create_bindings(&mut self, desc: &BindingsDesc<'_>) -> Result<BindingsId, GpuError> {
        self.shader(desc.shader)?;
        for entry in desc.entries {
            match *entry {
                BindGroupEntry::Buffer { buffer, .. } => drop(self.buffer(buffer)?),
                BindGroupEntry::Texture { texture, sampler, .. } => {
                    self.texture(texture)?;
                    self.samplers.check(sampler)?;
                }
            }
        }
        Ok(self.dependents.insert_bindings(&mut self.bindings, desc, ()))
    }

    fn create_geometry(&mut self, desc: &GeometryDesc<'_>) -> Result<GeometryId, GpuError> {
        self.shader(desc.shader)?;
        for &(buffer, _) in desc.vertex_buffers {
            self.buffer(buffer)?;
        }
        self.buffer(desc.index_buffer)?;
        Ok(self.dependents.insert_geometry(&mut self.geometry, desc, ()))
    }

    fn destroy(&mut self, resource: ResourceId) -> Result<(), GpuError> {
        self.dependents.destroy(resource)?;
        match resource {
            ResourceId::Buffer(id) => {
                self.buffers.remove(id);
                self.buffer_bytes.remove(&id);
            }
            ResourceId::Texture(id) => {
                self.textures.remove(id);
                self.mip_generations.remove(&id);
                self.discarded.remove(&id);
            }
            ResourceId::Sampler(id) => drop(self.samplers.remove(id)),
            ResourceId::Shader(id) => drop(self.shaders.remove(id)),
            ResourceId::Pipeline(id) => drop(self.pipelines.remove(id)),
            ResourceId::Bindings(id) => drop(self.bindings.remove(id)),
            ResourceId::Geometry(id) => drop(self.geometry.remove(id)),
            ResourceId::Readback(id) => drop(self.readbacks.remove(id)),
        }
        Ok(())
    }

    fn begin_pass(&mut self, desc: &PassDesc<'_>) -> Result<(), GpuError> {
        self.outside_pass("begin_pass")?;
        let color = desc.color.map(|color| self.texture(color.texture)).transpose()?;
        let depth = desc.depth_stencil.map(|depth| self.texture(depth.texture)).transpose()?;
        if color.is_none() && depth.is_none() {
            return Err(GpuError::Invalid("a pass without attachments".to_owned()));
        }
        if let (Some(attachment), Some(info)) = (desc.depth_stencil, depth) {
            let (depth, stencil) = self.discarded.get(&attachment.texture).copied().unwrap_or_default();
            let has_stencil = info.format.is_some_and(TextureFormat::has_stencil);
            if depth && attachment.depth == LoadOp::Load || has_stencil && stencil && attachment.stencil == LoadOp::Load
            {
                return Err(GpuError::Invalid(format!(
                    "{}: loads a depth or stencil that the last pass discarded",
                    desc.label
                )));
            }
        }
        self.in_pass = true;
        self.open_depth_stencil = desc.depth_stencil;
        Ok(())
    }

    fn draw(&mut self, draw: &Draw) -> Result<(), GpuError> {
        if !self.in_pass {
            return Err(validation::no_pass("a draw"));
        }
        self.pipelines.check(draw.pipeline)?;
        self.bindings.check(draw.bindings)?;
        self.geometry.check(draw.geometry)?;
        Ok(())
    }

    fn lend(&mut self, f: &mut dyn FnMut(&mut dyn Any)) -> Result<(), GpuError> {
        f(&mut ());
        Ok(())
    }

    fn end_pass(&mut self) -> Result<(), GpuError> {
        if !self.in_pass {
            return Err(validation::no_pass("end_pass"));
        }
        self.in_pass = false;
        if let Some(attachment) = self.open_depth_stencil.take() {
            let discarded = (attachment.depth_store == StoreOp::Discard, attachment.stencil_store == StoreOp::Discard);
            self.discarded.insert(attachment.texture, discarded);
        }
        Ok(())
    }

    fn flush(&mut self, _wait: bool) -> Result<(), GpuError> {
        self.outside_pass("flush")
    }

    fn read_texture(&mut self, texture: TextureId, region: TextureRegion) -> Result<ReadbackId, GpuError> {
        self.outside_pass("read_texture")?;
        let readback = validation::check_readback(self.textures.get(texture).copied(), region)?;
        Ok(self.readbacks.insert(readback.len()))
    }

    fn take_readback(&mut self, readback: ReadbackId, _wait: bool) -> Result<Option<Vec<u8>>, GpuError> {
        let len = self.readbacks.take(readback)?;
        Ok(Some(vec![0; len]))
    }
}
