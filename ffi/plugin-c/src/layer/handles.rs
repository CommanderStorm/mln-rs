//! Owned GPU, resource, and after-GPU handle wrappers over the memory-isolated
//! Plugin ABI.

use core::any::Any;
use std::sync::{Arc, OnceLock};

use mln_plugin::backend::{
    AfterGpuHandle, AfterGpuRefBackend, GroundHeightsHandle, HostBackend, IndexBufferHandle, LoadedResourceHandle,
    MeshHandle, PaintAttributesHandle, ResourceBuilderBackend, ResourceDecodeCxBackend, TargetHandle, TextureHandle,
    VertexBufferHandle, WeakResourceHandle,
};
use mln_plugin::{
    AfterGpu, DecodedImage, Error, GpuEnd, GroundHeights, ImageAlpha, IndexBuffer, Mesh, PaintAttributes, Program,
    ProgramDesc, ResourceId, Result, Target, Texture, VertexBuffer, WeakResource,
};
use mln_plugin_abi::HostOp;
use mln_plugin_abi::wire::{BoolReply, DecodedImageMeta, LoadedResourceMeta, TextureInfoReply, U32Reply, U32Req};

use crate::convert::{image_alpha_from_wire, image_alpha_to_wire};
use crate::program::{AbiProgram, create_program};
use crate::transport::HostClient;

// ---------------------------------------------------------------------------
// HostBackend
// ---------------------------------------------------------------------------

pub(crate) struct AbiHost {
    pub(crate) host: HostClient,
}

impl HostBackend for AbiHost {
    fn create_program(&self, desc: &ProgramDesc<'_>) -> Result<Program> {
        create_program(self.host, desc)
    }

    fn create_ground_heights(&self) -> Result<GroundHeights> {
        create_ground_heights(self.host)
    }
}

pub(crate) fn create_ground_heights(host: HostClient) -> Result<GroundHeights> {
    let handle = host.call_u64(HostOp::GroundHeightsCreate, 0, &[], &[])?;
    Ok(GroundHeights::from_handle(Box::new(AbiGroundHeights { host, handle })))
}

// ---------------------------------------------------------------------------
// Owned GPU resource handles
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub(crate) struct AbiVertexBuffer {
    pub(crate) host: HostClient,
    pub(crate) handle: u64,
}

impl Drop for AbiVertexBuffer {
    fn drop(&mut self) {
        self.host.release_handle(HostOp::VertexBufferRelease, self.handle);
    }
}

impl VertexBufferHandle for AbiVertexBuffer {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[derive(Debug)]
pub(crate) struct AbiIndexBuffer {
    pub(crate) host: HostClient,
    pub(crate) handle: u64,
}

impl Drop for AbiIndexBuffer {
    fn drop(&mut self) {
        self.host.release_handle(HostOp::IndexBufferRelease, self.handle);
    }
}

impl IndexBufferHandle for AbiIndexBuffer {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[derive(Debug)]
pub(crate) struct AbiTexture {
    pub(crate) host: HostClient,
    pub(crate) handle: u64,
    pub(crate) id: u64,
}

impl AbiTexture {
    #[must_use]
    pub(crate) fn from_info(host: HostClient, info: TextureInfoReply) -> Texture {
        Texture::from_handle(Box::new(Self { host, handle: info.handle, id: info.id }))
    }
}

impl Drop for AbiTexture {
    fn drop(&mut self) {
        self.host.release_handle(HostOp::TextureRelease, self.handle);
    }
}

impl TextureHandle for AbiTexture {
    fn id(&self) -> u64 {
        self.id
    }

    fn clone_handle(&self) -> Box<dyn TextureHandle> {
        let info = self
            .host
            .call_wire_no_req::<TextureInfoReply>(HostOp::TextureClone, self.handle)
            .map_or(TextureInfoReply { handle: 0, id: self.id }, |(info, _)| info);
        Box::new(Self { host: self.host, handle: info.handle, id: info.id })
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[derive(Debug)]
pub(crate) struct AbiTarget {
    pub(crate) host: HostClient,
    pub(crate) handle: u64,
}

impl Drop for AbiTarget {
    fn drop(&mut self) {
        self.host.release_handle(HostOp::TargetRelease, self.handle);
    }
}

impl TargetHandle for AbiTarget {
    fn texture(&self) -> Option<Texture> {
        let (info, _): (Option<TextureInfoReply>, _) =
            self.host.call_wire_no_req(HostOp::TargetTexture, self.handle).ok()?;
        info.map(|meta| AbiTexture::from_info(self.host, meta))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[derive(Debug)]
pub(crate) struct AbiPaintAttributes {
    pub(crate) host: HostClient,
    pub(crate) handle: u64,
}

impl Drop for AbiPaintAttributes {
    fn drop(&mut self) {
        self.host.release_handle(HostOp::PaintAttributesRelease, self.handle);
    }
}

impl PaintAttributesHandle for AbiPaintAttributes {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[derive(Debug)]
pub(crate) struct AbiMesh {
    pub(crate) host: HostClient,
    pub(crate) handle: u64,
    pub(crate) seq: i64,
}

impl Drop for AbiMesh {
    fn drop(&mut self) {
        self.host.release_handle(HostOp::MeshRelease, self.handle);
    }
}

impl MeshHandle for AbiMesh {
    fn seq(&self) -> i64 {
        self.seq
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[derive(Debug)]
pub(crate) struct AbiGroundHeights {
    pub(crate) host: HostClient,
    pub(crate) handle: u64,
}

impl Drop for AbiGroundHeights {
    fn drop(&mut self) {
        self.host.release_handle(HostOp::GroundHeightsRelease, self.handle);
    }
}

impl GroundHeightsHandle for AbiGroundHeights {
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

// ---------------------------------------------------------------------------
// AfterGpu handles
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub(crate) struct AbiAfterGpu {
    host: HostClient,
    handle: u64,
}

impl Drop for AbiAfterGpu {
    fn drop(&mut self) {
        self.host.release_handle(HostOp::AfterGpuRelease, self.handle);
    }
}

impl AfterGpuHandle for AbiAfterGpu {
    fn push(&self, callback: Box<dyn FnOnce(GpuEnd) + Send + 'static>) -> Result<()> {
        self.host.push_after_gpu(self.handle, callback)
    }

    fn clone_handle(&self) -> Result<Arc<dyn AfterGpuHandle>> {
        let cloned = self.host.call_u64(HostOp::AfterGpuClone, self.handle, &[], &[])?;
        Ok(Arc::new(Self { host: self.host, handle: cloned }))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub(crate) struct AbiAfterGpuRef {
    pub(crate) host: HostClient,
    pub(crate) handle: u64,
}

impl AfterGpuRefBackend for AbiAfterGpuRef {
    fn clone_handle(&self) -> Result<AfterGpu> {
        let cloned = self.host.call_u64(HostOp::AfterGpuClone, self.handle, &[], &[])?;
        Ok(AfterGpu::from_handle(Arc::new(AbiAfterGpu { host: self.host, handle: cloned })))
    }

    fn push(&self, callback: Box<dyn FnOnce(GpuEnd) + Send + 'static>) -> Result<()> {
        self.host.push_after_gpu(self.handle, callback)
    }
}

// ---------------------------------------------------------------------------
// Decoded resource handles & worker decode contexts
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct CachedDecodedImage {
    width: u32,
    height: u32,
    alpha: ImageAlpha,
    pixels: Box<[u8]>,
}

#[derive(Debug)]
pub(crate) struct AbiWeakResource {
    host: HostClient,
    handle: u64,
}

impl Drop for AbiWeakResource {
    fn drop(&mut self) {
        self.host.release_handle(HostOp::WeakResourceRelease, self.handle);
    }
}

impl WeakResourceHandle for AbiWeakResource {
    fn is_alive(&self) -> bool {
        self.host
            .call_wire_no_req::<BoolReply>(HostOp::WeakResourceIsAlive, self.handle)
            .is_ok_and(|(reply, _)| reply.value)
    }
}

#[derive(Debug)]
pub(crate) struct AbiLoadedResource {
    host: HostClient,
    handle: u64,
    id: ResourceId,
    buffers: Vec<OnceLock<Option<Box<[u8]>>>>,
    images: Vec<OnceLock<Option<CachedDecodedImage>>>,
}

impl AbiLoadedResource {
    #[must_use]
    pub(crate) fn from_meta(host: HostClient, meta: LoadedResourceMeta) -> mln_plugin::LoadedResource {
        let mut buffers = Vec::with_capacity(meta.buffer_count as usize);
        for _ in 0..meta.buffer_count {
            buffers.push(OnceLock::new());
        }
        let mut images = Vec::with_capacity(meta.image_count as usize);
        for _ in 0..meta.image_count {
            images.push(OnceLock::new());
        }
        mln_plugin::LoadedResource::from_handle(Box::new(Self {
            host,
            handle: meta.handle,
            id: ResourceId(meta.id),
            buffers,
            images,
        }))
    }
}

impl Drop for AbiLoadedResource {
    fn drop(&mut self) {
        self.host.release_handle(HostOp::LoadedResourceRelease, self.handle);
    }
}

impl LoadedResourceHandle for AbiLoadedResource {
    fn id(&self) -> ResourceId {
        self.id
    }

    fn buffer_count(&self) -> usize {
        self.buffers.len()
    }

    fn buffer(&self, index: usize) -> Option<&[u8]> {
        let slot = self.buffers.get(index)?;
        let cached = slot.get_or_init(|| {
            let idx = u32::try_from(index).ok()?;
            let (present, payload): (BoolReply, _) =
                self.host.call_wire(HostOp::LoadedResourceBuffer, self.handle, &U32Req { value: idx }, &[]).ok()?;
            present.value.then(|| payload.into_boxed_slice())
        });
        cached.as_deref()
    }

    fn image_count(&self) -> usize {
        self.images.len()
    }

    fn image(&self, index: usize) -> Option<DecodedImage<'_>> {
        let slot = self.images.get(index)?;
        let cached = slot.get_or_init(|| {
            let idx = u32::try_from(index).ok()?;
            let (meta_opt, payload): (Option<DecodedImageMeta>, _) =
                self.host.call_wire(HostOp::LoadedResourceImage, self.handle, &U32Req { value: idx }, &[]).ok()?;
            let meta = meta_opt?;
            Some(CachedDecodedImage {
                width: meta.width,
                height: meta.height,
                alpha: image_alpha_from_wire(meta.alpha),
                pixels: payload.into_boxed_slice(),
            })
        });
        let img = cached.as_ref()?;
        Some(DecodedImage { width: img.width, height: img.height, alpha: img.alpha, pixels: &img.pixels })
    }

    fn downgrade(&self) -> WeakResource {
        let weak_handle = self.host.call_u64(HostOp::LoadedResourceDowngrade, self.handle, &[], &[]).unwrap_or(0);
        WeakResource::from_handle(self.id, Arc::new(AbiWeakResource { host: self.host, handle: weak_handle }))
    }
}

pub(crate) struct AbiResourceDecodeCx<'a> {
    pub(crate) kind: u32,
    pub(crate) url: &'a str,
    pub(crate) bytes: &'a [u8],
}

impl ResourceDecodeCxBackend for AbiResourceDecodeCx<'_> {
    fn kind(&self) -> u32 {
        self.kind
    }

    fn url(&self) -> &str {
        self.url
    }

    fn bytes(&self) -> &[u8] {
        self.bytes
    }
}

pub(crate) struct AbiResourceBuilder {
    pub(crate) host: HostClient,
    pub(crate) handle: u64,
}

impl ResourceBuilderBackend for AbiResourceBuilder {
    fn set_layout(&mut self, bytes: &[u8]) -> Result<()> {
        let _ = self.host.call_raw(HostOp::ResourceBuilderSetLayout, self.handle, &[], bytes)?;
        Ok(())
    }

    fn add_buffer(&mut self, bytes: &[u8]) -> Result<usize> {
        let res = self.host.call_raw(HostOp::ResourceBuilderAddBuffer, self.handle, &[], bytes)?;
        let reply: U32Reply = mln_plugin_abi::decode_wire(&res.reply).map_err(crate::convert::abi_err)?;
        Ok(reply.value as usize)
    }

    fn add_encoded_image(&mut self, bytes: &[u8], alpha: ImageAlpha) -> Result<usize> {
        let wire_alpha = image_alpha_to_wire(alpha);
        let (reply, _): (U32Reply, _) =
            self.host.call_wire(HostOp::ResourceBuilderAddEncodedImage, self.handle, &wire_alpha, bytes)?;
        Ok(reply.value as usize)
    }
}

// ---------------------------------------------------------------------------
// Handle downcasting helpers
// ---------------------------------------------------------------------------

pub(crate) fn downcast_program(p: &Program) -> Result<u64> {
    p.handle()
        .as_any()
        .downcast_ref::<AbiProgram>()
        .map(AbiProgram::handle)
        .ok_or_else(|| Error::invalid_argument("program was not created by the Plugin ABI host"))
}

pub(crate) fn downcast_vertex_buffer(vb: &VertexBuffer) -> Result<u64> {
    vb.handle()
        .as_any()
        .downcast_ref::<AbiVertexBuffer>()
        .map(|b| b.handle)
        .ok_or_else(|| Error::invalid_argument("vertex buffer was not created by the Plugin ABI host"))
}

pub(crate) fn downcast_index_buffer(ib: &IndexBuffer) -> Result<u64> {
    ib.handle()
        .as_any()
        .downcast_ref::<AbiIndexBuffer>()
        .map(|b| b.handle)
        .ok_or_else(|| Error::invalid_argument("index buffer was not created by the Plugin ABI host"))
}

pub(crate) fn downcast_texture(tex: &Texture) -> Result<u64> {
    tex.handle()
        .as_any()
        .downcast_ref::<AbiTexture>()
        .map(|t| t.handle)
        .ok_or_else(|| Error::invalid_argument("texture was not created by the Plugin ABI host"))
}

pub(crate) fn downcast_target(target: &Target) -> Result<u64> {
    target
        .handle()
        .as_any()
        .downcast_ref::<AbiTarget>()
        .map(|t| t.handle)
        .ok_or_else(|| Error::invalid_argument("target was not created by the Plugin ABI host"))
}

pub(crate) fn downcast_paint_attributes(paint: &PaintAttributes) -> Result<u64> {
    paint
        .handle()
        .as_any()
        .downcast_ref::<AbiPaintAttributes>()
        .map(|p| p.handle)
        .ok_or_else(|| Error::invalid_argument("paint attributes were not created by the Plugin ABI host"))
}

pub(crate) fn downcast_mesh(mesh: &Mesh) -> Result<u64> {
    mesh.handle()
        .as_any()
        .downcast_ref::<AbiMesh>()
        .map(|m| m.handle)
        .ok_or_else(|| Error::invalid_argument("mesh was not created by the Plugin ABI host"))
}

pub(crate) fn downcast_ground_heights_mut(heights: &mut GroundHeights) -> Result<u64> {
    heights
        .handle_mut()
        .as_any_mut()
        .downcast_mut::<AbiGroundHeights>()
        .map(|h| h.handle)
        .ok_or_else(|| Error::invalid_argument("ground heights were not created by the Plugin ABI host"))
}
