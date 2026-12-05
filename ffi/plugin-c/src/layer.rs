//! C ABI host backend implementations and `LayerPlugin` FFI trampolines over
//! `plugin_layer.h`.

use core::any::Any;
use core::ffi::{c_char, c_void};
use core::slice;
use std::borrow::Cow;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use mln_plugin::backend::{
    AfterGpuHandle, AfterGpuRefBackend, DrawGroupBackend, DrawsBackend, EvaluateCxBackend, EvaluatedLayerBackend,
    FrameBackend, FrameQueryCxMutBackend, FrameQueryCxReadBackend, GroundHeightsHandle, HitCxBackend, HostBackend,
    IndexBufferHandle, LoadedResourceHandle, MeshHandle, PaintAttributesHandle, PaintResourcesBackend,
    PrepareCxMutBackend, PrepareCxReadBackend, ResourceBuilderBackend, ResourceDecodeCxBackend, ResourcesBackend,
    TargetHandle, TextureHandle, TileBackend, TileBuildCxBackend, TileGeometryBackend, TileGeometryBuilderBackend,
    UpdateCxMutBackend, UpdateCxReadBackend, VertexBufferHandle, ViewBackend, WeakResourceHandle,
};
use mln_plugin::{
    AfterGpu, AfterGpuRef, Alignment, CollisionItem, CollisionShape, CollisionShapeKind, Color, Composite,
    DecodedImage, DrawGroup, DrawOptions, DrawRange, Draws, Error, EvaluateCx, EvaluatedLayer, Evaluation, FeatureId,
    Frame, FrameInfo, FrameQueryCx, GpuEnd, GroundHeights, Hit, HitCx, HitInfo, Host, ImageAlpha, IndexBuffer, LatLng,
    LayerInstance, LayerPlugin, LayoutResource, LendAt, LendParameters, LightInfo, LoadedFeatureInfo, LoadedResource,
    MapMode, Mesh, MeshDesc, PaintAttributes, PlacementItemState, PlacementParams, PointI16, PrepareCx, Program,
    ProgramDesc, ProjectedPoint, ProjectionUbo, PropertyDefault, PropertyScope, RasterTileInfo, RenderPasses,
    ResourceBuilder, ResourceDecodeCx, ResourceId, Resources, Result, SamplerState, ScreenPoint, SharedTargetInfo,
    StyleImageInfo, Target, Texture, TextureChannelType, TextureFormat, Tile, TileBuildCx, TileChanges, TileCx,
    TileGeometry, TileGeometryBuilder, TileId, TileTransform, UpdateCx, Vec2, VertexBinding, VertexBuffer, View,
    ViewInfo, WeakResource,
};

use crate::convert::{
    alignment_to_raw, attribute_format_to_raw, buffer_view_to_str, check_diagnostic, check_status,
    collision_item_to_raw, color_from_raw, color_mode_to_raw, color_to_raw, composite_to_raw, cull_face_mode_to_raw,
    draw_mode_to_raw, draw_options_to_raw, draw_range_to_raw, feature_type_from_raw, frame_info_from_raw,
    gpu_end_from_raw, lat_lng_from_raw, lat_lng_to_raw, layer_input_to_raw, lend_at_to_raw, lend_frame_from_raw,
    lend_stage_from_raw, light_info_from_raw, map_mode_from_raw, new_diagnostic, placement_params_to_raw,
    projected_point_from_raw, projection_ubo_from_raw, projection_ubo_to_raw, projection_variant_from_raw,
    projection_variant_to_raw, property_scope_to_raw, sampler_state_to_raw, status_to_raw, terrain_mode_to_raw,
    texture_channel_type_from_raw, texture_channel_type_to_raw, texture_format_to_raw, tile_id_from_raw,
    tile_id_to_raw, tile_order_to_raw, tile_transform_to_raw, vec2_from_raw, vec2_to_raw, view_info_from_raw,
};
use crate::program::{CProgram, create_program};
use crate::sys;

fn buffer_view_to_bytes<'a>(view: sys::mln_buffer_view) -> &'a [u8] {
    if view.data.is_null() || view.size == 0 {
        &[]
    } else {
        // SAFETY: Host guarantees `view` points to `view.size` valid bytes for `'a`.
        unsafe { slice::from_raw_parts(view.data.cast::<u8>(), view.size) }
    }
}

#[derive(Debug)]
struct CWeakResource {
    raw: *mut sys::mln_plugin_weak_resource,
}

// SAFETY: The C ABI specifies `mln_plugin_weak_resource` is thread-safe.
unsafe impl Send for CWeakResource {}
// SAFETY: As above.
unsafe impl Sync for CWeakResource {}

impl Drop for CWeakResource {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: Exclusively owned handle returned by host.
            unsafe { sys::mln_plugin_weak_resource_release(self.raw) };
        }
    }
}

impl WeakResourceHandle for CWeakResource {
    fn is_alive(&self) -> bool {
        // SAFETY: `self.raw` is valid while `self` is alive.
        unsafe { sys::mln_plugin_weak_resource_is_alive(self.raw) }
    }
}

#[derive(Debug)]
struct CLoadedResource {
    raw: *mut sys::mln_plugin_loaded_resource,
}

// SAFETY: The C ABI specifies `mln_plugin_loaded_resource` is thread-safe.
unsafe impl Send for CLoadedResource {}
// SAFETY: As above.
unsafe impl Sync for CLoadedResource {}

impl Drop for CLoadedResource {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: Exclusively owned handle returned by host.
            unsafe { sys::mln_plugin_loaded_resource_release(self.raw) };
        }
    }
}

impl LoadedResourceHandle for CLoadedResource {
    fn id(&self) -> ResourceId {
        // SAFETY: `self.raw` is valid while `self` is alive.
        ResourceId(unsafe { sys::mln_plugin_loaded_resource_id(self.raw) })
    }

    fn buffer_count(&self) -> usize {
        // SAFETY: `self.raw` is valid while `self` is alive.
        unsafe { sys::mln_plugin_loaded_resource_buffer_count(self.raw) }
    }

    fn buffer(&self, index: usize) -> Option<&[u8]> {
        let mut view = sys::mln_buffer_view::empty();
        // SAFETY: `self.raw` is valid while `self` is alive.
        let status = unsafe { sys::mln_plugin_loaded_resource_buffer(self.raw, index, &raw mut view) };
        if status != sys::MLN_STATUS_OK {
            return None;
        }
        Some(buffer_view_to_bytes(view))
    }

    fn image_count(&self) -> usize {
        // SAFETY: `self.raw` is valid while `self` is alive.
        unsafe { sys::mln_plugin_loaded_resource_image_count(self.raw) }
    }

    fn image(&self, index: usize) -> Option<DecodedImage<'_>> {
        let mut raw = sys::mln_plugin_decoded_image {
            size: size_of::<sys::mln_plugin_decoded_image>() as u32,
            width: 0,
            height: 0,
            alpha: sys::MLN_PLUGIN_IMAGE_ALPHA_PREMULTIPLIED,
            pixels: sys::mln_buffer_view::empty(),
        };
        // SAFETY: `self.raw` is valid while `self` is alive.
        let status = unsafe { sys::mln_plugin_loaded_resource_image(self.raw, index, &raw mut raw) };
        if status != sys::MLN_STATUS_OK {
            return None;
        }
        let alpha = if raw.alpha == sys::MLN_PLUGIN_IMAGE_ALPHA_STRAIGHT {
            ImageAlpha::Straight
        } else {
            ImageAlpha::Premultiplied
        };
        Some(DecodedImage { width: raw.width, height: raw.height, alpha, pixels: buffer_view_to_bytes(raw.pixels) })
    }

    fn downgrade(&self) -> WeakResource {
        let id = self.id();
        // SAFETY: `self.raw` is valid while `self` is alive.
        let weak = unsafe { sys::mln_plugin_loaded_resource_downgrade(self.raw) };
        WeakResource::from_handle(id, Arc::new(CWeakResource { raw: weak }))
    }
}

struct CResourceDecodeCx {
    ptr: *const sys::mln_plugin_resource_decode_cx,
}

impl ResourceDecodeCxBackend for CResourceDecodeCx {
    fn kind(&self) -> u32 {
        // SAFETY: `self.ptr` is valid for the decode callback.
        unsafe { sys::mln_plugin_resource_decode_cx_kind(self.ptr) }
    }

    fn url(&self) -> &str {
        // SAFETY: `self.ptr` is valid for the decode callback.
        buffer_view_to_str(unsafe { sys::mln_plugin_resource_decode_cx_url(self.ptr) })
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: `self.ptr` is valid for the decode callback.
        buffer_view_to_bytes(unsafe { sys::mln_plugin_resource_decode_cx_bytes(self.ptr) })
    }
}

struct CResourceBuilder {
    ptr: *mut sys::mln_plugin_resource_builder,
}

impl ResourceBuilderBackend for CResourceBuilder {
    fn set_layout(&mut self, bytes: &[u8]) -> Result<()> {
        // SAFETY: `self.ptr` is valid for the decode callback.
        check_status(unsafe {
            sys::mln_plugin_resource_builder_set_layout(self.ptr, sys::mln_buffer_view::from_bytes(bytes))
        })
    }

    fn add_buffer(&mut self, bytes: &[u8]) -> Result<usize> {
        let mut index = 0usize;
        // SAFETY: `self.ptr` is valid for the decode callback.
        check_status(unsafe {
            sys::mln_plugin_resource_builder_add_buffer(
                self.ptr,
                sys::mln_buffer_view::from_bytes(bytes),
                &raw mut index,
            )
        })?;
        Ok(index)
    }

    fn add_encoded_image(&mut self, bytes: &[u8], alpha: ImageAlpha) -> Result<usize> {
        let mut index = 0usize;
        let raw_alpha = match alpha {
            ImageAlpha::Premultiplied => sys::MLN_PLUGIN_IMAGE_ALPHA_PREMULTIPLIED,
            ImageAlpha::Straight => sys::MLN_PLUGIN_IMAGE_ALPHA_STRAIGHT,
        };
        // SAFETY: `self.ptr` is valid for the decode callback.
        check_status(unsafe {
            sys::mln_plugin_resource_builder_add_encoded_image(
                self.ptr,
                sys::mln_buffer_view::from_bytes(bytes),
                raw_alpha,
                &raw mut index,
            )
        })?;
        Ok(index)
    }
}

// ---------------------------------------------------------------------------
// Host backend & RAII handle wrappers
// ---------------------------------------------------------------------------

struct CHost;

impl HostBackend for CHost {
    fn create_program(&self, desc: &ProgramDesc<'_>) -> Result<Program> {
        create_program(desc)
    }

    fn create_ground_heights(&self) -> Result<GroundHeights> {
        // SAFETY: Host allocates a fresh `mln_plugin_ground_heights`.
        let raw = unsafe { sys::mln_plugin_ground_heights_create() };
        if raw.is_null() {
            return Err(Error::native("mln_plugin_ground_heights_create returned null"));
        }
        Ok(GroundHeights::from_handle(Box::new(CGroundHeights { raw })))
    }
}

#[derive(Debug)]
struct CVertexBuffer {
    raw: *mut sys::mln_plugin_vertex_buffer,
}

impl Drop for CVertexBuffer {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: Exclusively owned handle returned by host.
            unsafe { sys::mln_plugin_vertex_buffer_release(self.raw) };
        }
    }
}

impl VertexBufferHandle for CVertexBuffer {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[derive(Debug)]
struct CIndexBuffer {
    raw: *mut sys::mln_plugin_index_buffer,
}

impl Drop for CIndexBuffer {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: Exclusively owned handle returned by host.
            unsafe { sys::mln_plugin_index_buffer_release(self.raw) };
        }
    }
}

impl IndexBufferHandle for CIndexBuffer {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[derive(Debug)]
struct CTexture {
    raw: *mut sys::mln_plugin_texture,
}

impl Drop for CTexture {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: Exclusively owned handle returned by host.
            unsafe { sys::mln_plugin_texture_release(self.raw) };
        }
    }
}

impl TextureHandle for CTexture {
    fn id(&self) -> u64 {
        // SAFETY: `self.raw` is a valid texture handle.
        unsafe { sys::mln_plugin_texture_id(self.raw) }
    }

    fn clone_handle(&self) -> Box<dyn TextureHandle> {
        // SAFETY: `self.raw` is a valid texture handle.
        let raw = unsafe { sys::mln_plugin_texture_clone(self.raw) };
        Box::new(CTexture { raw })
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[derive(Debug)]
struct CTarget {
    raw: *mut sys::mln_plugin_target,
}

impl Drop for CTarget {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: Exclusively owned handle returned by host.
            unsafe { sys::mln_plugin_target_release(self.raw) };
        }
    }
}

impl TargetHandle for CTarget {
    fn texture(&self) -> Option<Texture> {
        // SAFETY: `self.raw` is a valid target handle.
        let ptr = unsafe { sys::mln_plugin_target_texture(self.raw) };
        if ptr.is_null() { None } else { Some(Texture::from_handle(Box::new(CTexture { raw: ptr }))) }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[derive(Debug)]
struct CPaintAttributes {
    raw: *mut sys::mln_plugin_paint_attributes,
}

impl Drop for CPaintAttributes {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: Exclusively owned handle returned by host.
            unsafe { sys::mln_plugin_paint_attributes_release(self.raw) };
        }
    }
}

impl PaintAttributesHandle for CPaintAttributes {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[derive(Debug)]
struct CMesh {
    raw: *mut sys::mln_plugin_mesh,
}

impl Drop for CMesh {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: Exclusively owned handle returned by host.
            unsafe { sys::mln_plugin_mesh_release(self.raw) };
        }
    }
}

impl MeshHandle for CMesh {
    fn seq(&self) -> i64 {
        // SAFETY: `self.raw` is a valid mesh handle.
        unsafe { sys::mln_plugin_mesh_seq(self.raw) }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[derive(Debug)]
struct CGroundHeights {
    raw: *mut sys::mln_plugin_ground_heights,
}

impl Drop for CGroundHeights {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: Exclusively owned handle returned by host.
            unsafe { sys::mln_plugin_ground_heights_release(self.raw) };
        }
    }
}

impl GroundHeightsHandle for CGroundHeights {
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[derive(Debug)]
struct CAfterGpu {
    raw: *mut sys::mln_plugin_after_gpu,
}

// `mln_plugin_after_gpu` is explicitly thread-safe in `plugin_layer.h`.
unsafe impl Send for CAfterGpu {}
unsafe impl Sync for CAfterGpu {}

impl Drop for CAfterGpu {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: Exclusively owned handle returned by `mln_plugin_after_gpu_clone`.
            unsafe { sys::mln_plugin_after_gpu_release(self.raw) };
        }
    }
}

impl AfterGpuHandle for CAfterGpu {
    fn push(&self, callback: Box<dyn FnOnce(GpuEnd) + Send + 'static>) -> Result<()> {
        push_after_gpu(self.raw, callback)
    }

    fn clone_handle(&self) -> Result<Arc<dyn AfterGpuHandle>> {
        // SAFETY: `self.raw` is a live `mln_plugin_after_gpu` handle.
        let cloned = unsafe { sys::mln_plugin_after_gpu_clone(self.raw) };
        if cloned.is_null() {
            return Err(Error::native("mln_plugin_after_gpu_clone returned null"));
        }
        Ok(Arc::new(CAfterGpu { raw: cloned }))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

struct CAfterGpuRef {
    ptr: *const sys::mln_plugin_after_gpu,
}

impl AfterGpuRefBackend for CAfterGpuRef {
    fn clone_handle(&self) -> Result<AfterGpu> {
        // SAFETY: `self.ptr` is valid during `lend`.
        let cloned = unsafe { sys::mln_plugin_after_gpu_clone(self.ptr) };
        if cloned.is_null() {
            return Err(Error::native("mln_plugin_after_gpu_clone returned null"));
        }
        Ok(AfterGpu::from_handle(Arc::new(CAfterGpu { raw: cloned })))
    }

    fn push(&self, callback: Box<dyn FnOnce(GpuEnd) + Send + 'static>) -> Result<()> {
        push_after_gpu(self.ptr, callback)
    }
}

type AfterGpuCallback = Box<dyn FnOnce(GpuEnd) + Send + 'static>;

fn push_after_gpu(ptr: *const sys::mln_plugin_after_gpu, callback: AfterGpuCallback) -> Result<()> {
    let boxed: Box<Option<AfterGpuCallback>> = Box::new(Some(callback));
    let user_data = Box::into_raw(boxed).cast::<c_void>();
    let handler = sys::mln_plugin_gpu_end_handler {
        size: size_of::<sys::mln_plugin_gpu_end_handler>() as u32,
        callback: Some(trampoline_gpu_end),
        user_data,
        release_user_data: Some(trampoline_gpu_end_release),
    };
    // SAFETY: `ptr` is valid; on error, the host does not take ownership of `user_data`.
    let status = unsafe { sys::mln_plugin_after_gpu_push(ptr, &raw const handler) };
    if status != sys::MLN_STATUS_OK {
        // SAFETY: Push failed so we still own `user_data`.
        drop(unsafe { Box::from_raw(user_data.cast::<Option<AfterGpuCallback>>()) });
        return check_status(status);
    }
    Ok(())
}

unsafe extern "C" fn trampoline_gpu_end(user_data: *mut c_void, end: sys::mln_plugin_gpu_end) {
    if user_data.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `user_data` points to `Option<AfterGpuCallback>` alive until release.
        let slot = unsafe { &mut *user_data.cast::<Option<AfterGpuCallback>>() };
        if let Some(cb) = slot.take() {
            cb(gpu_end_from_raw(end));
        }
    }));
}

unsafe extern "C" fn trampoline_gpu_end_release(user_data: *mut c_void) {
    if user_data.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `user_data` was created by `Box::into_raw` in `push_after_gpu`.
        drop(unsafe { Box::from_raw(user_data.cast::<Option<AfterGpuCallback>>()) });
    }));
}

// ---------------------------------------------------------------------------
// Handle downcasting helpers
// ---------------------------------------------------------------------------

fn downcast_program(p: &Program) -> Result<sys::mln_plugin_program> {
    p.handle()
        .as_any()
        .downcast_ref::<CProgram>()
        .map(CProgram::raw)
        .ok_or_else(|| Error::invalid_argument("program was not created by the C ABI host"))
}

fn downcast_vertex_buffer(vb: &VertexBuffer) -> Result<*const sys::mln_plugin_vertex_buffer> {
    vb.handle()
        .as_any()
        .downcast_ref::<CVertexBuffer>()
        .map(|b| b.raw.cast_const())
        .ok_or_else(|| Error::invalid_argument("vertex buffer was not created by the C ABI host"))
}

fn downcast_index_buffer(ib: &IndexBuffer) -> Result<*const sys::mln_plugin_index_buffer> {
    ib.handle()
        .as_any()
        .downcast_ref::<CIndexBuffer>()
        .map(|b| b.raw.cast_const())
        .ok_or_else(|| Error::invalid_argument("index buffer was not created by the C ABI host"))
}

fn downcast_texture(tex: &Texture) -> Result<*const sys::mln_plugin_texture> {
    tex.handle()
        .as_any()
        .downcast_ref::<CTexture>()
        .map(|t| t.raw.cast_const())
        .ok_or_else(|| Error::invalid_argument("texture was not created by the C ABI host"))
}

fn downcast_target(target: &Target) -> Result<*const sys::mln_plugin_target> {
    target
        .handle()
        .as_any()
        .downcast_ref::<CTarget>()
        .map(|t| t.raw.cast_const())
        .ok_or_else(|| Error::invalid_argument("target was not created by the C ABI host"))
}

fn downcast_paint_attributes(paint: &PaintAttributes) -> Result<*const sys::mln_plugin_paint_attributes> {
    paint
        .handle()
        .as_any()
        .downcast_ref::<CPaintAttributes>()
        .map(|p| p.raw.cast_const())
        .ok_or_else(|| Error::invalid_argument("paint attributes were not created by the C ABI host"))
}

fn downcast_mesh(mesh: &Mesh) -> Result<*const sys::mln_plugin_mesh> {
    mesh.handle()
        .as_any()
        .downcast_ref::<CMesh>()
        .map(|m| m.raw.cast_const())
        .ok_or_else(|| Error::invalid_argument("mesh was not created by the C ABI host"))
}

fn downcast_resources(res: &mut Resources<'_>) -> Result<*mut sys::mln_plugin_resources> {
    res.backend_mut()
        .as_any_mut()
        .and_then(<dyn Any>::downcast_mut::<CResources>)
        .map(|r| r.ptr)
        .ok_or_else(|| Error::invalid_argument("resources handle does not belong to the C ABI host"))
}

fn downcast_evaluated(layer: EvaluatedLayer<'_>) -> Result<*const sys::mln_plugin_evaluated_layer> {
    layer
        .backend()
        .as_any()
        .and_then(<dyn Any>::downcast_ref::<CEvaluatedLayer>)
        .map(|e| e.ptr)
        .ok_or_else(|| Error::invalid_argument("evaluated layer handle does not belong to the C ABI host"))
}

fn downcast_frame(frame: Frame<'_>) -> Result<*const sys::mln_plugin_frame> {
    frame
        .backend()
        .as_any()
        .and_then(<dyn Any>::downcast_ref::<CFrame>)
        .map(|f| f.ptr)
        .ok_or_else(|| Error::invalid_argument("frame handle does not belong to the C ABI host"))
}

fn downcast_ground_heights_mut(heights: &mut GroundHeights) -> Result<*mut sys::mln_plugin_ground_heights> {
    heights
        .handle_mut()
        .as_any_mut()
        .downcast_mut::<CGroundHeights>()
        .map(|h| h.raw)
        .ok_or_else(|| Error::invalid_argument("ground heights were not created by the C ABI host"))
}

// ---------------------------------------------------------------------------
// Borrowed context backends
// ---------------------------------------------------------------------------

struct CEvaluatedLayer {
    ptr: *const sys::mln_plugin_evaluated_layer,
}

impl EvaluatedLayerBackend for CEvaluatedLayer {
    fn id(&self) -> &str {
        let mut view = sys::mln_buffer_view::empty();
        // SAFETY: `self.ptr` is valid for the enclosing callback.
        let status = unsafe { sys::mln_plugin_evaluated_layer_id(self.ptr, &raw mut view) };
        if status == sys::MLN_STATUS_OK { buffer_view_to_str(view) } else { "" }
    }

    fn paint_is_constant(&self, slot: u32) -> bool {
        // SAFETY: `self.ptr` is valid.
        unsafe { sys::mln_plugin_evaluated_layer_paint_is_constant(self.ptr, slot) }
    }

    fn paint_f32(&self, slot: u32) -> Result<f32> {
        let mut out = 0.0f32;
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_evaluated_layer_paint_f32(self.ptr, slot, &raw mut out) })?;
        Ok(out)
    }

    fn paint_f32_constant_or(&self, slot: u32, fallback: f32) -> Result<f32> {
        let mut out = fallback;
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_evaluated_layer_paint_f32_constant_or(self.ptr, slot, fallback, &raw mut out)
        })?;
        Ok(out)
    }

    fn paint_bool(&self, slot: u32) -> Result<bool> {
        let mut out = false;
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_evaluated_layer_paint_bool(self.ptr, slot, &raw mut out) })?;
        Ok(out)
    }

    fn paint_color(&self, slot: u32) -> Result<Color> {
        let mut out = sys::mln_plugin_color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_evaluated_layer_paint_color(self.ptr, slot, &raw mut out) })?;
        Ok(color_from_raw(out))
    }

    fn paint_color_constant_or(&self, slot: u32, fallback: Color) -> Result<Color> {
        let mut out = color_to_raw(fallback);
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_evaluated_layer_paint_color_constant_or(
                self.ptr,
                slot,
                color_to_raw(fallback),
                &raw mut out,
            )
        })?;
        Ok(color_from_raw(out))
    }

    fn paint_vec2(&self, slot: u32) -> Result<Vec2> {
        let mut out = sys::mln_plugin_vec2 { x: 0.0, y: 0.0 };
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_evaluated_layer_paint_vec2(self.ptr, slot, &raw mut out) })?;
        Ok(vec2_from_raw(out))
    }

    fn paint_lat_lng(&self, slot: u32) -> Result<LatLng> {
        let mut out = sys::mln_lat_lng { latitude: 0.0, longitude: 0.0 };
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_evaluated_layer_paint_lat_lng(self.ptr, slot, &raw mut out) })?;
        Ok(lat_lng_from_raw(out))
    }

    fn paint_rotation_degrees(&self, slot: u32) -> Result<f32> {
        let mut out = 0.0f32;
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_evaluated_layer_paint_rotation(self.ptr, slot, &raw mut out) })?;
        Ok(out)
    }

    fn paint_str(&self, slot: u32) -> Result<&str> {
        let mut view = sys::mln_buffer_view::empty();
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_evaluated_layer_paint_string(self.ptr, slot, &raw mut view) })?;
        if view.data.is_null() || view.size == 0 {
            return Ok("");
        }
        // SAFETY: Host guarantees valid UTF-8 for the enclosing callback lifetime.
        let bytes = unsafe { slice::from_raw_parts(view.data.cast::<u8>(), view.size) };
        core::str::from_utf8(bytes).map_err(|_| Error::native("non-UTF-8 paint string"))
    }

    fn paint_enum(&self, slot: u32) -> Result<u32> {
        let mut out = 0u32;
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_evaluated_layer_paint_enum(self.ptr, slot, &raw mut out) })?;
        Ok(out)
    }

    fn member_any(&self, name: &str) -> Option<&(dyn Any + Send + Sync)> {
        // SAFETY: `self.ptr` is valid for the enclosing callback lifetime.
        let raw = unsafe { sys::mln_plugin_evaluated_layer_member(self.ptr, sys::mln_buffer_view::from_str(name)) };
        // SAFETY: `raw` is null or a parsed value pointer alive for the callback.
        unsafe { crate::extension::borrow_sdk_member(raw) }
    }

    fn as_any(&self) -> Option<&dyn Any> {
        Some(self)
    }
}

struct CEvaluateCx {
    ptr: *const sys::mln_plugin_evaluate_cx,
    evaluated: CEvaluatedLayer,
}

impl CEvaluateCx {
    unsafe fn new(ptr: *const sys::mln_plugin_evaluate_cx) -> Self {
        // SAFETY: Caller guarantees `ptr` is valid for the callback.
        let eval_ptr = unsafe { sys::mln_plugin_evaluate_cx_evaluated(ptr) };
        Self { ptr, evaluated: CEvaluatedLayer { ptr: eval_ptr } }
    }
}

impl EvaluateCxBackend for CEvaluateCx {
    fn evaluated(&self) -> EvaluatedLayer<'_> {
        EvaluatedLayer::from_backend(&self.evaluated)
    }

    fn time_point_ns(&self) -> Option<i64> {
        let mut has = false;
        let mut ns = 0i64;
        // SAFETY: `self.ptr` is valid.
        let status = unsafe { sys::mln_plugin_evaluate_cx_time_point_ns(self.ptr, &raw mut has, &raw mut ns) };
        if status == sys::MLN_STATUS_OK && has { Some(ns) } else { None }
    }

    fn eval_expr_f32(&self, expr: &mln_plugin::CompiledExpr<f32>, fallback: f32) -> f32 {
        let raw = crate::extension::downcast_compiled_expr(expr);
        // SAFETY: `self.ptr` is valid; `raw` is null or valid.
        unsafe { sys::mln_plugin_evaluate_cx_eval_expr_f32(self.ptr, raw, fallback) }
    }

    fn eval_expr_color(&self, expr: &mln_plugin::CompiledExpr<Color>, fallback: Color) -> Color {
        let raw = crate::extension::downcast_compiled_expr(expr);
        // SAFETY: `self.ptr` is valid; `raw` is null or valid.
        color_from_raw(unsafe { sys::mln_plugin_evaluate_cx_eval_expr_color(self.ptr, raw, color_to_raw(fallback)) })
    }

    fn eval_expr_vec2(&self, expr: &mln_plugin::CompiledExpr<Vec2>, fallback: Vec2) -> Vec2 {
        let raw = crate::extension::downcast_compiled_expr(expr);
        // SAFETY: `self.ptr` is valid; `raw` is null or valid.
        vec2_from_raw(unsafe { sys::mln_plugin_evaluate_cx_eval_expr_vec2(self.ptr, raw, vec2_to_raw(fallback)) })
    }
}

struct CView {
    ptr: *const sys::mln_plugin_view,
}

impl ViewBackend for CView {
    fn info(&self) -> ViewInfo {
        let mut raw = sys::mln_plugin_view_info {
            size: size_of::<sys::mln_plugin_view_info>() as u32,
            width: 0,
            height: 0,
            zoom: 0.0,
            integer_zoom: 0,
            angle_rad: 0.0,
            pitch_rad: 0.0,
            camera_to_center_distance: 0.0,
            is_globe: false,
            world_wraps: false,
            center: sys::mln_lat_lng { latitude: 0.0, longitude: 0.0 },
            roll_rad: 0.0,
            fov_rad: 0.0,
        };
        // SAFETY: `self.ptr` is valid.
        let _ = unsafe { sys::mln_plugin_view_info_get(self.ptr, &raw mut raw) };
        view_info_from_raw(raw)
    }

    fn eye_world(&self) -> [f64; 3] {
        let mut out = [0.0f64; 3];
        // SAFETY: `self.ptr` is valid.
        let _ = unsafe { sys::mln_plugin_view_eye_world(self.ptr, out.as_mut_ptr()) };
        out
    }

    fn world_from_lat_lng(&self, lat_lng: LatLng) -> Result<(f64, f64)> {
        let mut x = 0.0f64;
        let mut y = 0.0f64;
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_view_world_from_lat_lng(self.ptr, lat_lng_to_raw(lat_lng), &raw mut x, &raw mut y)
        })?;
        Ok((x, y))
    }

    fn lat_lng_near_center(&self, lat_lng: LatLng) -> Result<LatLng> {
        let mut out = sys::mln_lat_lng { latitude: 0.0, longitude: 0.0 };
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_view_lat_lng_near_center(self.ptr, lat_lng_to_raw(lat_lng), &raw mut out)
        })?;
        Ok(lat_lng_from_raw(out))
    }

    fn ground_meters_per_world_unit_at(&self, lat_lng: LatLng) -> f64 {
        // SAFETY: `self.ptr` is valid.
        unsafe { sys::mln_plugin_view_ground_meters_per_world_unit_at(self.ptr, lat_lng_to_raw(lat_lng)) }
    }

    fn world_copies(&self) -> Result<Vec<i16>> {
        let mut stack = [0i16; 16];
        let mut count = 0usize;
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_view_world_copies(self.ptr, stack.as_mut_ptr(), stack.len(), &raw mut count)
        })?;
        if count <= stack.len() {
            return Ok(stack[..count].to_vec());
        }
        let mut buf = vec![0i16; count];
        // SAFETY: `self.ptr` is valid and `buf` has `count` slots.
        check_status(unsafe {
            sys::mln_plugin_view_world_copies(self.ptr, buf.as_mut_ptr(), buf.len(), &raw mut count)
        })?;
        buf.truncate(count);
        Ok(buf)
    }

    fn project_tile_point(&self, tile_id: TileId, x: f64, y: f64, elevation_m: f64) -> Result<ProjectedPoint> {
        let mut out = sys::mln_plugin_projected_point {
            clip_x: 0.0,
            clip_y: 0.0,
            signed_distance_from_camera: 0.0,
            occluded: false,
        };
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_view_project_tile_point(self.ptr, tile_id_to_raw(tile_id), x, y, elevation_m, &raw mut out)
        })?;
        Ok(projected_point_from_raw(out))
    }

    fn map_aligned_scale_at(&self, tile_id: TileId, x: f64, y: f64) -> f64 {
        // SAFETY: `self.ptr` is valid.
        unsafe { sys::mln_plugin_view_map_aligned_scale_at(self.ptr, tile_id_to_raw(tile_id), x, y) }
    }

    fn globe_extrude_scale(&self, tile_id: TileId) -> f32 {
        // SAFETY: `self.ptr` is valid.
        unsafe { sys::mln_plugin_view_globe_extrude_scale(self.ptr, tile_id_to_raw(tile_id)) }
    }

    fn tile_unit_translation(&self, tile_id: TileId, translate: Vec2, anchor: Alignment) -> Result<Vec2> {
        let mut x = 0.0f32;
        let mut y = 0.0f32;
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_view_tile_unit_translation(
                self.ptr,
                tile_id_to_raw(tile_id),
                translate.x,
                translate.y,
                alignment_to_raw(anchor),
                &raw mut x,
                &raw mut y,
            )
        })?;
        Ok(Vec2::new(x, y))
    }
}

struct CFrame {
    ptr: *const sys::mln_plugin_frame,
    view: CView,
}

impl CFrame {
    unsafe fn new(ptr: *const sys::mln_plugin_frame) -> Self {
        // SAFETY: Caller guarantees `ptr` is valid.
        let view_ptr = unsafe { sys::mln_plugin_frame_view(ptr) };
        Self { ptr, view: CView { ptr: view_ptr } }
    }
}

impl FrameBackend for CFrame {
    fn info(&self) -> FrameInfo {
        let mut raw = sys::mln_plugin_frame_info {
            size: size_of::<sys::mln_plugin_frame_info>() as u32,
            width: 0,
            height: 0,
            pixel_ratio: 1.0,
            pixel_scale: 1.0,
            pixels_to_gl_units: [0.0; 2],
            camera_moving: false,
            terrain: false,
            composites_with_frame_depth: false,
            drape_lit: false,
            has_ground: false,
            has_time_point: false,
            time_point_ns: 0,
            placement_fade: 1.0,
        };
        // SAFETY: `self.ptr` is valid.
        let _ = unsafe { sys::mln_plugin_frame_info_get(self.ptr, &raw mut raw) };
        frame_info_from_raw(raw)
    }

    fn view(&self) -> View<'_> {
        View::from_backend(&self.view)
    }

    fn light(&self) -> LightInfo {
        let mut raw = sys::mln_plugin_light_info {
            size: size_of::<sys::mln_plugin_light_info>() as u32,
            anchor: sys::MLN_PLUGIN_LIGHT_ANCHOR_VIEWPORT,
            position: [0.0; 3],
            color: sys::mln_plugin_color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 },
            intensity: 0.5,
        };
        // SAFETY: `self.ptr` is valid.
        let _ = unsafe { sys::mln_plugin_frame_light(self.ptr, &raw mut raw) };
        light_info_from_raw(raw)
    }

    fn tile_projection(&self, tile_id: TileId, transform: TileTransform) -> Result<ProjectionUbo> {
        let raw_tf = tile_transform_to_raw(transform);
        let mut ubo = sys::mln_plugin_projection_ubo {
            matrix: [0.0; 16],
            fallback_matrix: [0.0; 16],
            tile_mercator_coords: [0.0; 4],
            clipping_plane: [0.0; 4],
            projection_transition: 0.0,
            depth_offset: 0.0,
            translate: [0.0; 2],
            anchor: [0.0; 4],
            anchor_angles: [0.0; 4],
        };
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_frame_tile_projection(self.ptr, tile_id_to_raw(tile_id), &raw const raw_tf, &raw mut ubo)
        })?;
        Ok(projection_ubo_from_raw(ubo))
    }

    fn camera_relative_projection(&self, origin_world: [f64; 3], volume_depth: bool) -> [f32; 16] {
        let mut out = [0.0f32; 16];
        // SAFETY: `self.ptr` is valid; `origin_world` has 3 doubles and `out` has 16 floats.
        let _ = unsafe {
            sys::mln_plugin_frame_camera_relative_projection(
                self.ptr,
                origin_world.as_ptr(),
                volume_depth,
                out.as_mut_ptr(),
            )
        };
        out
    }

    fn ground_height(&self, tile_id: TileId, x: f32, y: f32) -> f32 {
        // SAFETY: `self.ptr` is valid.
        unsafe { sys::mln_plugin_frame_ground_height(self.ptr, tile_id_to_raw(tile_id), x, y) }
    }

    fn ground_depth_texture(&self) -> Option<Texture> {
        // SAFETY: `self.ptr` is valid.
        let ptr = unsafe { sys::mln_plugin_frame_ground_depth_texture(self.ptr) };
        if ptr.is_null() { None } else { Some(Texture::from_handle(Box::new(CTexture { raw: ptr }))) }
    }

    fn collision_shape_count(&self) -> usize {
        // SAFETY: `self.ptr` is valid.
        unsafe { sys::mln_plugin_frame_get_collision_shape_count(self.ptr) }
    }

    fn collision_shape(&self, index: usize) -> Option<CollisionShape> {
        let mut raw = sys::mln_plugin_collision_shape {
            size: size_of::<sys::mln_plugin_collision_shape>() as u32,
            kind: sys::MLN_PLUGIN_COLLISION_SHAPE_BOX,
            min: [0.0; 2],
            max: [0.0; 2],
            placed: false,
        };
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_frame_get_collision_shape(self.ptr, index, &raw mut raw) }).ok()?;
        collision_shape_from_raw(raw)
    }

    fn as_any(&self) -> Option<&dyn Any> {
        Some(self)
    }
}

/// `raw`, unless its kind is one this adapter doesn't know.
fn collision_shape_from_raw(raw: sys::mln_plugin_collision_shape) -> Option<CollisionShape> {
    let [min, max] = [raw.min, raw.max].map(|[x, y]| Vec2::new(x, y));
    let kind = match raw.kind {
        sys::MLN_PLUGIN_COLLISION_SHAPE_BOX => CollisionShapeKind::Box { min, max },
        sys::MLN_PLUGIN_COLLISION_SHAPE_CIRCLE => CollisionShapeKind::Circle {
            center: Vec2::new(f32::midpoint(min.x, max.x), f32::midpoint(min.y, max.y)),
            radius: (max.x - min.x) / 2.0,
        },
        _ => return None,
    };
    Some(CollisionShape { kind, placed: raw.placed })
}

struct CTileGeometry {
    ptr: *const sys::mln_plugin_tile_geometry,
}

impl TileGeometryBackend for CTileGeometry {
    fn vertex_stream_count(&self) -> usize {
        // SAFETY: `self.ptr` is valid.
        unsafe { sys::mln_plugin_tile_geometry_vertex_stream_count(self.ptr) }
    }

    fn vertex_count(&self, stream_index: usize) -> usize {
        // SAFETY: `self.ptr` is valid.
        unsafe { sys::mln_plugin_tile_geometry_vertex_count(self.ptr, stream_index) }
    }

    fn vertex_stride(&self, stream_index: usize) -> u32 {
        // SAFETY: `self.ptr` is valid.
        unsafe { sys::mln_plugin_tile_geometry_vertex_stride(self.ptr, stream_index) }
    }

    fn index_stream_count(&self) -> usize {
        // SAFETY: `self.ptr` is valid.
        unsafe { sys::mln_plugin_tile_geometry_index_stream_count(self.ptr) }
    }

    fn index_count(&self, stream_index: usize) -> usize {
        // SAFETY: `self.ptr` is valid.
        unsafe { sys::mln_plugin_tile_geometry_index_count(self.ptr, stream_index) }
    }

    fn draw_ranges(&self) -> Cow<'_, [DrawRange]> {
        let mut ptr: *const sys::mln_plugin_draw_range = core::ptr::null();
        let mut count = 0usize;
        // SAFETY: `self.ptr` is valid; `DrawRange` is `#[repr(C)]` matching `mln_plugin_draw_range`.
        let status = unsafe { sys::mln_plugin_tile_geometry_draw_ranges(self.ptr, &raw mut ptr, &raw mut count) };
        if status != sys::MLN_STATUS_OK || ptr.is_null() || count == 0 {
            return Cow::Borrowed(&[]);
        }
        Cow::Borrowed(unsafe { slice::from_raw_parts(ptr.cast::<DrawRange>(), count) })
    }

    fn metadata(&self) -> &[u8] {
        let mut view = sys::mln_buffer_view::empty();
        // SAFETY: `self.ptr` is valid.
        let status = unsafe { sys::mln_plugin_tile_geometry_metadata(self.ptr, &raw mut view) };
        if status != sys::MLN_STATUS_OK || view.data.is_null() || view.size == 0 {
            return &[];
        }
        unsafe { slice::from_raw_parts(view.data.cast::<u8>(), view.size) }
    }

    fn max_elevation(&self) -> f32 {
        // SAFETY: `self.ptr` is valid.
        unsafe { sys::mln_plugin_tile_geometry_max_elevation(self.ptr) }
    }

    fn binder_interpolation_factor(&self, layer_id: &str, paint_slot: u32, zoom: f32) -> f32 {
        // SAFETY: `self.ptr` is valid.
        unsafe {
            sys::mln_plugin_tile_geometry_binder_interpolation_factor(
                self.ptr,
                sys::mln_buffer_view::from_str(layer_id),
                paint_slot,
                zoom,
            )
        }
    }

    fn binder_statistics_max_f32(&self, layer_id: &str, paint_slot: u32) -> Option<f32> {
        let mut has = false;
        let mut max = 0.0f32;
        // SAFETY: `self.ptr` is valid.
        let status = unsafe {
            sys::mln_plugin_tile_geometry_binder_statistics_max_f32(
                self.ptr,
                sys::mln_buffer_view::from_str(layer_id),
                paint_slot,
                &raw mut has,
                &raw mut max,
            )
        };
        if status == sys::MLN_STATUS_OK && has { Some(max) } else { None }
    }
}

struct CTile {
    ptr: *const sys::mln_plugin_tile,
    geometry: Option<CTileGeometry>,
}

impl CTile {
    unsafe fn new(ptr: *const sys::mln_plugin_tile) -> Self {
        // SAFETY: Caller guarantees `ptr` is valid.
        let geom_ptr = unsafe { sys::mln_plugin_tile_geometry_data(ptr) };
        let geometry = (!geom_ptr.is_null()).then_some(CTileGeometry { ptr: geom_ptr });
        Self { ptr, geometry }
    }
}

impl TileBackend for CTile {
    fn id(&self) -> TileId {
        let mut raw = sys::mln_tile_id { overscaled_z: 0, wrap: 0, canonical_z: 0, canonical_x: 0, canonical_y: 0 };
        // SAFETY: `self.ptr` is valid.
        let _ = unsafe { sys::mln_plugin_tile_id(self.ptr, &raw mut raw) };
        tile_id_from_raw(raw)
    }

    fn draw_id(&self) -> TileId {
        let mut raw = sys::mln_tile_id { overscaled_z: 0, wrap: 0, canonical_z: 0, canonical_x: 0, canonical_y: 0 };
        // SAFETY: `self.ptr` is valid.
        let _ = unsafe { sys::mln_plugin_tile_draw_id(self.ptr, &raw mut raw) };
        tile_id_from_raw(raw)
    }

    fn render_passes(&self) -> RenderPasses {
        // SAFETY: `self.ptr` is valid.
        RenderPasses::from_bits(unsafe { sys::mln_plugin_tile_render_passes(self.ptr) })
    }

    fn has_data_for_pass(&self, pass: RenderPasses) -> bool {
        // SAFETY: `self.ptr` is valid.
        unsafe { sys::mln_plugin_tile_has_data_for_pass(self.ptr, pass.bits()) }
    }

    fn geometry(&self) -> Option<TileGeometry<'_>> {
        self.geometry.as_ref().map(|g| TileGeometry::from_backend(g))
    }

    fn geometry_vertices(&self, stream_index: usize) -> Option<VertexBuffer> {
        // SAFETY: `self.ptr` is valid.
        let ptr = unsafe { sys::mln_plugin_tile_geometry_vertices(self.ptr, stream_index) };
        if ptr.is_null() { None } else { Some(VertexBuffer::from_handle(Box::new(CVertexBuffer { raw: ptr }))) }
    }

    fn geometry_indexes(&self, stream_index: usize) -> Option<IndexBuffer> {
        // SAFETY: `self.ptr` is valid.
        let ptr = unsafe { sys::mln_plugin_tile_geometry_indexes(self.ptr, stream_index) };
        if ptr.is_null() { None } else { Some(IndexBuffer::from_handle(Box::new(CIndexBuffer { raw: ptr }))) }
    }

    fn paint_attributes(&self, res: &mut Resources<'_>, evaluated: EvaluatedLayer<'_>) -> Option<PaintAttributes> {
        let res_ptr = downcast_resources(res).ok()?;
        let eval_ptr = downcast_evaluated(evaluated).ok()?;
        // SAFETY: All pointers are valid for the call.
        let ptr = unsafe { sys::mln_plugin_tile_paint_attributes(self.ptr, res_ptr, eval_ptr) };
        if ptr.is_null() { None } else { Some(PaintAttributes::from_handle(Box::new(CPaintAttributes { raw: ptr }))) }
    }

    fn placement_version(&self) -> u64 {
        // SAFETY: `self.ptr` is valid.
        unsafe { sys::mln_plugin_tile_placement_version(self.ptr) }
    }

    fn placement_states(&self) -> Cow<'_, [PlacementItemState]> {
        const {
            assert!(size_of::<PlacementItemState>() == size_of::<sys::mln_plugin_placement_item_state>());
            assert!(align_of::<PlacementItemState>() == align_of::<sys::mln_plugin_placement_item_state>());
            assert!(
                core::mem::offset_of!(PlacementItemState, opacity)
                    == core::mem::offset_of!(sys::mln_plugin_placement_item_state, opacity)
            );
            assert!(
                core::mem::offset_of!(PlacementItemState, placed)
                    == core::mem::offset_of!(sys::mln_plugin_placement_item_state, placed)
            );
        }
        let mut ptr: *const sys::mln_plugin_placement_item_state = core::ptr::null();
        let mut count = 0usize;
        // SAFETY: `self.ptr` is valid and layout matches `PlacementItemState` (checked above).
        let status = unsafe { sys::mln_plugin_tile_placement_states(self.ptr, &raw mut ptr, &raw mut count) };
        if status != sys::MLN_STATUS_OK || ptr.is_null() || count == 0 {
            return Cow::Borrowed(&[]);
        }
        // SAFETY: Host keeps placement states alive for the callback.
        Cow::Borrowed(unsafe { slice::from_raw_parts(ptr.cast::<PlacementItemState>(), count) })
    }

    fn raster_info(&self) -> Option<RasterTileInfo<'_>> {
        let mut raw = sys::mln_plugin_raster_tile_info {
            size: size_of::<sys::mln_plugin_raster_tile_info>() as u32,
            image_id: 0,
            width: 0,
            height: 0,
            pixels: sys::mln_buffer_view::empty(),
        };
        // SAFETY: `self.ptr` is valid.
        let status = unsafe { sys::mln_plugin_tile_raster_info(self.ptr, &raw mut raw) };
        if status != sys::MLN_STATUS_OK {
            return None;
        }
        let pixels = if raw.pixels.data.is_null() || raw.pixels.size == 0 {
            &[]
        } else {
            // SAFETY: Host keeps raster pixels alive for the callback.
            unsafe { slice::from_raw_parts(raw.pixels.data.cast::<u8>(), raw.pixels.size) }
        };
        Some(RasterTileInfo { image_id: raw.image_id, width: raw.width, height: raw.height, pixels })
    }

    fn resource(&self, index: usize) -> Option<LoadedResource> {
        // SAFETY: `self.ptr` is valid.
        let raw = unsafe { sys::mln_plugin_tile_get_resource(self.ptr, index) };
        if raw.is_null() {
            return None;
        }
        Some(LoadedResource::from_handle(Box::new(CLoadedResource { raw })))
    }
}

struct CUpdateCxRo {
    ptr: *const sys::mln_plugin_update_cx,
    evaluated: CEvaluatedLayer,
    tiles: Vec<CTile>,
}

impl CUpdateCxRo {
    unsafe fn new(ptr: *const sys::mln_plugin_update_cx) -> Self {
        // SAFETY: Caller guarantees `ptr` is valid for the callback.
        let eval_ptr = unsafe { sys::mln_plugin_update_cx_evaluated(ptr) };
        let count = unsafe { sys::mln_plugin_update_cx_tile_count(ptr) };
        let mut tiles = Vec::with_capacity(count);
        for i in 0..count {
            let t_ptr = unsafe { sys::mln_plugin_update_cx_tile(ptr, i) };
            if !t_ptr.is_null() {
                tiles.push(unsafe { CTile::new(t_ptr) });
            }
        }
        Self { ptr, evaluated: CEvaluatedLayer { ptr: eval_ptr }, tiles }
    }
}

impl UpdateCxReadBackend for CUpdateCxRo {
    fn evaluated(&self) -> EvaluatedLayer<'_> {
        EvaluatedLayer::from_backend(&self.evaluated)
    }

    fn source_max_zoom(&self) -> Option<u8> {
        let mut has = false;
        let mut z = 0u8;
        // SAFETY: `self.ptr` is valid.
        let status = unsafe { sys::mln_plugin_update_cx_source_max_zoom(self.ptr, &raw mut has, &raw mut z) };
        if status == sys::MLN_STATUS_OK && has { Some(z) } else { None }
    }

    fn tile_count(&self) -> usize {
        self.tiles.len()
    }

    fn tile(&self, index: usize) -> Option<Tile<'_>> {
        self.tiles.get(index).map(|t| Tile::from_backend(t))
    }
}

struct CUpdateCxRw {
    ptr: *mut sys::mln_plugin_update_cx,
}

impl UpdateCxMutBackend for CUpdateCxRw {
    fn pick_tiles(&mut self, tiles: &[TileId]) -> Result<()> {
        let raw: Vec<sys::mln_tile_id> = tiles.iter().copied().map(tile_id_to_raw).collect();
        let ptr = if raw.is_empty() { core::ptr::null() } else { raw.as_ptr() };
        // SAFETY: `self.ptr` is valid and `raw` lives through this call.
        check_status(unsafe { sys::mln_plugin_update_cx_pick_tiles(self.ptr, ptr, raw.len()) })
    }
}

struct CResources {
    ptr: *mut sys::mln_plugin_resources,
}

impl ResourcesBackend for CResources {
    fn create_program(&mut self, desc: &ProgramDesc<'_>) -> Result<Program> {
        create_program(desc)
    }

    fn create_ground_heights(&mut self) -> Result<GroundHeights> {
        CHost.create_ground_heights()
    }

    fn create_vertices(&mut self, bytes: &[u8], vertex_count: usize, stride: u32) -> Result<VertexBuffer> {
        let mut out: *mut sys::mln_plugin_vertex_buffer = core::ptr::null_mut();
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_resources_create_vertices(
                self.ptr,
                sys::mln_buffer_view::from_bytes(bytes),
                vertex_count,
                stride,
                &raw mut out,
            )
        })?;
        Ok(VertexBuffer::from_handle(Box::new(CVertexBuffer { raw: out })))
    }

    fn create_dynamic_vertices(&mut self, bytes: &[u8], vertex_count: usize, stride: u32) -> Result<VertexBuffer> {
        let mut out: *mut sys::mln_plugin_vertex_buffer = core::ptr::null_mut();
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_resources_create_dynamic_vertices(
                self.ptr,
                sys::mln_buffer_view::from_bytes(bytes),
                vertex_count,
                stride,
                &raw mut out,
            )
        })?;
        Ok(VertexBuffer::from_handle(Box::new(CVertexBuffer { raw: out })))
    }

    fn update_vertices(&mut self, buffer: &VertexBuffer, bytes: &[u8]) -> bool {
        let Ok(vb_ptr) = downcast_vertex_buffer(buffer) else {
            return false;
        };
        // SAFETY: `self.ptr` and `vb_ptr` are valid.
        unsafe { sys::mln_plugin_resources_update_vertices(self.ptr, vb_ptr, sys::mln_buffer_view::from_bytes(bytes)) }
    }

    fn create_indexes(&mut self, indexes: &[u16]) -> Result<IndexBuffer> {
        let mut out: *mut sys::mln_plugin_index_buffer = core::ptr::null_mut();
        let ptr = if indexes.is_empty() { core::ptr::null() } else { indexes.as_ptr() };
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_resources_create_indexes(self.ptr, ptr, indexes.len(), &raw mut out) })?;
        Ok(IndexBuffer::from_handle(Box::new(CIndexBuffer { raw: out })))
    }

    fn quad_indexes(&mut self) -> Result<IndexBuffer> {
        let mut out: *mut sys::mln_plugin_index_buffer = core::ptr::null_mut();
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_resources_quad_indexes(self.ptr, &raw mut out) })?;
        Ok(IndexBuffer::from_handle(Box::new(CIndexBuffer { raw: out })))
    }

    fn create_texture(&mut self, format: TextureFormat, sampler: SamplerState) -> Result<Texture> {
        let mut out: *mut sys::mln_plugin_texture = core::ptr::null_mut();
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_resources_create_texture(
                self.ptr,
                texture_format_to_raw(format),
                sampler_state_to_raw(sampler),
                &raw mut out,
            )
        })?;
        Ok(Texture::from_handle(Box::new(CTexture { raw: out })))
    }

    fn write_texture(&mut self, texture: &Texture, data: &[u8], width: u32, height: u32) -> Result<()> {
        let tex_ptr = downcast_texture(texture)?;
        // SAFETY: `self.ptr` and `tex_ptr` are valid.
        check_status(unsafe {
            sys::mln_plugin_resources_write_texture(
                self.ptr,
                tex_ptr,
                sys::mln_buffer_view::from_bytes(data),
                width,
                height,
            )
        })
    }

    fn write_texture_region(
        &mut self,
        texture: &Texture,
        data: &[u8],
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let tex_ptr = downcast_texture(texture)?;
        // SAFETY: `self.ptr` and `tex_ptr` are valid.
        check_status(unsafe {
            sys::mln_plugin_resources_write_texture_region(
                self.ptr,
                tex_ptr,
                sys::mln_buffer_view::from_bytes(data),
                x,
                y,
                width,
                height,
            )
        })
    }

    fn create_target(
        &mut self,
        width: u32,
        height: u32,
        channel_type: TextureChannelType,
        clear_color: Color,
    ) -> Result<Target> {
        let mut out: *mut sys::mln_plugin_target = core::ptr::null_mut();
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_resources_create_target(
                self.ptr,
                width,
                height,
                texture_channel_type_to_raw(channel_type),
                color_to_raw(clear_color),
                &raw mut out,
            )
        })?;
        Ok(Target::from_handle(Box::new(CTarget { raw: out })))
    }

    fn target_set_size(&mut self, target: &Target, width: u32, height: u32) -> Result<()> {
        let target_ptr = downcast_target(target)?;
        // SAFETY: `target_ptr` and `self.ptr` are valid.
        check_status(unsafe { sys::mln_plugin_target_set_size(target_ptr, self.ptr, width, height) })
    }

    fn target_holds(&self, target: &Target) -> bool {
        let Ok(target_ptr) = downcast_target(target) else {
            return false;
        };
        // SAFETY: `target_ptr` and `self.ptr` are valid.
        unsafe { sys::mln_plugin_target_holds(target_ptr, self.ptr) }
    }

    fn create_mesh(&mut self, desc: &MeshDesc<'_>) -> Result<Mesh> {
        let program_raw = downcast_program(desc.program)?;
        let indexes_raw = downcast_index_buffer(desc.indexes)?;
        let paint_raw = match desc.paint_attributes {
            Some(p) => downcast_paint_attributes(p)?,
            None => core::ptr::null(),
        };

        let mut vb_attrs: Vec<Vec<sys::mln_plugin_vertex_attribute>> = Vec::with_capacity(desc.vertex_bindings.len());
        let mut raw_vb: Vec<sys::mln_plugin_vertex_binding> = Vec::with_capacity(desc.vertex_bindings.len());
        for b in desc.vertex_bindings {
            let attrs: Vec<sys::mln_plugin_vertex_attribute> = b
                .attributes
                .iter()
                .map(|a| sys::mln_plugin_vertex_attribute {
                    name: sys::mln_buffer_view::from_str(a.name),
                    format: attribute_format_to_raw(a.format),
                    offset: a.offset,
                })
                .collect();
            vb_attrs.push(attrs);
        }
        for (b, attrs) in desc.vertex_bindings.iter().zip(vb_attrs.iter()) {
            raw_vb.push(sys::mln_plugin_vertex_binding {
                buffer: downcast_vertex_buffer(b.buffer)?,
                stride: b.stride,
                first_vertex: b.first_vertex,
                attributes: if attrs.is_empty() { core::ptr::null() } else { attrs.as_ptr() },
                attribute_count: attrs.len(),
            });
        }

        let mut ib_attrs: Vec<Vec<sys::mln_plugin_vertex_attribute>> = Vec::with_capacity(desc.instance_bindings.len());
        let mut raw_ib: Vec<sys::mln_plugin_vertex_binding> = Vec::with_capacity(desc.instance_bindings.len());
        for b in desc.instance_bindings {
            let attrs: Vec<sys::mln_plugin_vertex_attribute> = b
                .attributes
                .iter()
                .map(|a| sys::mln_plugin_vertex_attribute {
                    name: sys::mln_buffer_view::from_str(a.name),
                    format: attribute_format_to_raw(a.format),
                    offset: a.offset,
                })
                .collect();
            ib_attrs.push(attrs);
        }
        for (b, attrs) in desc.instance_bindings.iter().zip(ib_attrs.iter()) {
            raw_ib.push(sys::mln_plugin_vertex_binding {
                buffer: downcast_vertex_buffer(b.buffer)?,
                stride: b.stride,
                first_vertex: b.first_vertex,
                attributes: if attrs.is_empty() { core::ptr::null() } else { attrs.as_ptr() },
                attribute_count: attrs.len(),
            });
        }

        let raw_defines: Vec<sys::mln_buffer_view> =
            desc.extra_defines.iter().map(|s| sys::mln_buffer_view::from_str(s)).collect();
        let raw_ranges: Vec<sys::mln_plugin_draw_range> = desc.ranges.iter().copied().map(draw_range_to_raw).collect();
        let mut raw_textures: Vec<*const sys::mln_plugin_texture> = Vec::with_capacity(desc.textures.len());
        for t in desc.textures {
            raw_textures.push(match t {
                Some(tex) => downcast_texture(tex)?,
                None => core::ptr::null(),
            });
        }

        let (draw_mode_type, draw_mode_size) = draw_mode_to_raw(desc.draw_mode);
        let raw_desc = sys::mln_plugin_mesh_desc {
            size: size_of::<sys::mln_plugin_mesh_desc>() as u32,
            program: program_raw,
            projection_variant: projection_variant_to_raw(desc.projection_variant),
            extra_defines: if raw_defines.is_empty() { core::ptr::null() } else { raw_defines.as_ptr() },
            extra_define_count: raw_defines.len(),
            paint_attributes: paint_raw,
            color_mode: color_mode_to_raw(desc.color_mode),
            cull_face_mode: cull_face_mode_to_raw(desc.cull_face_mode),
            draw_mode_type,
            draw_mode_size,
            vertex_bindings: if raw_vb.is_empty() { core::ptr::null() } else { raw_vb.as_ptr() },
            vertex_binding_count: raw_vb.len(),
            vertex_count: desc.vertex_count,
            instance_bindings: if raw_ib.is_empty() { core::ptr::null() } else { raw_ib.as_ptr() },
            instance_binding_count: raw_ib.len(),
            indexes: indexes_raw,
            ranges: if raw_ranges.is_empty() { core::ptr::null() } else { raw_ranges.as_ptr() },
            range_count: raw_ranges.len(),
            textures: if raw_textures.is_empty() { core::ptr::null() } else { raw_textures.as_ptr() },
            texture_count: raw_textures.len(),
        };

        let mut out: *mut sys::mln_plugin_mesh = core::ptr::null_mut();
        // SAFETY: All local arrays live across this synchronous call.
        check_status(unsafe { sys::mln_plugin_resources_create_mesh(self.ptr, &raw const raw_desc, &raw mut out) })?;
        Ok(Mesh::from_handle(Box::new(CMesh { raw: out })))
    }

    fn mesh_set_texture(&mut self, mesh: &Mesh, slot: u32, texture: Option<&Texture>) -> Result<()> {
        let mesh_ptr = downcast_mesh(mesh)?;
        let tex_ptr = match texture {
            Some(t) => downcast_texture(t)?,
            None => core::ptr::null(),
        };
        // SAFETY: All handles are live for this call.
        check_status(unsafe { sys::mln_plugin_mesh_set_texture(mesh_ptr, self.ptr, slot, tex_ptr) })
    }

    fn mesh_set_sampler(&mut self, mesh: &Mesh, slot: u32, sampler: SamplerState) -> Result<()> {
        let mesh_ptr = downcast_mesh(mesh)?;
        let raw_s = sampler_state_to_raw(sampler);
        // SAFETY: All handles are live for this call.
        check_status(unsafe { sys::mln_plugin_mesh_set_sampler(mesh_ptr, self.ptr, slot, &raw const raw_s) })
    }

    fn mesh_set_paint(&mut self, mesh: &Mesh, paint: &PaintAttributes) -> Result<()> {
        let mesh_ptr = downcast_mesh(mesh)?;
        let paint_ptr = downcast_paint_attributes(paint)?;
        // SAFETY: All handles are live for this call.
        check_status(unsafe { sys::mln_plugin_mesh_set_paint(mesh_ptr, self.ptr, paint_ptr) })
    }

    fn mesh_bind_vertices(&mut self, mesh: &Mesh, binding: &VertexBinding<'_>) -> Result<()> {
        let mesh_ptr = downcast_mesh(mesh)?;
        let vb_ptr = downcast_vertex_buffer(binding.buffer)?;
        let attrs: Vec<sys::mln_plugin_vertex_attribute> = binding
            .attributes
            .iter()
            .map(|a| sys::mln_plugin_vertex_attribute {
                name: sys::mln_buffer_view::from_str(a.name),
                format: attribute_format_to_raw(a.format),
                offset: a.offset,
            })
            .collect();
        let raw_binding = sys::mln_plugin_vertex_binding {
            buffer: vb_ptr,
            stride: binding.stride,
            first_vertex: binding.first_vertex,
            attributes: if attrs.is_empty() { core::ptr::null() } else { attrs.as_ptr() },
            attribute_count: attrs.len(),
        };
        // SAFETY: All handles and `attrs` are live for this call.
        check_status(unsafe { sys::mln_plugin_mesh_bind_vertices(mesh_ptr, self.ptr, &raw const raw_binding) })
    }

    fn apply_ground_heights(
        &mut self,
        heights: &mut GroundHeights,
        mesh: &Mesh,
        frame: Frame<'_>,
        tile_id: TileId,
        attribute_name: &str,
        centers: &[PointI16],
    ) -> Result<()> {
        let heights_ptr = downcast_ground_heights_mut(heights)?;
        let mesh_ptr = downcast_mesh(mesh)?;
        let frame_ptr = downcast_frame(frame)?;
        let ptr =
            if centers.is_empty() { core::ptr::null() } else { centers.as_ptr().cast::<sys::mln_plugin_point_i16>() };
        // SAFETY: All handles are live and `PointI16` matches `mln_plugin_point_i16`.
        check_status(unsafe {
            sys::mln_plugin_ground_heights_apply(
                heights_ptr,
                mesh_ptr,
                self.ptr,
                frame_ptr,
                tile_id_to_raw(tile_id),
                sys::mln_buffer_view::from_str(attribute_name),
                ptr,
                centers.len(),
            )
        })
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn Any> {
        Some(self)
    }
}

struct CDrawGroup {
    ptr: *mut sys::mln_plugin_draw_group,
}

impl DrawGroupBackend for CDrawGroup {
    fn push(&mut self, mesh: &Mesh, options: DrawOptions, blocks: &[&[u8]]) -> Result<()> {
        let mesh_ptr = downcast_mesh(mesh)?;
        let raw_opts = draw_options_to_raw(options);
        let raw_blocks: Vec<sys::mln_buffer_view> =
            blocks.iter().map(|b| sys::mln_buffer_view::from_bytes(b)).collect();
        let b_ptr = if raw_blocks.is_empty() { core::ptr::null() } else { raw_blocks.as_ptr() };
        // SAFETY: All handles and slices live across this call.
        check_status(unsafe {
            sys::mln_plugin_draw_group_push(self.ptr, mesh_ptr, &raw const raw_opts, b_ptr, raw_blocks.len())
        })
    }

    fn push_at(
        &mut self,
        mesh: &Mesh,
        tile_id: TileId,
        projection: &ProjectionUbo,
        options: DrawOptions,
        blocks: &[&[u8]],
    ) -> Result<()> {
        let mesh_ptr = downcast_mesh(mesh)?;
        let raw_proj = projection_ubo_to_raw(projection);
        let raw_opts = draw_options_to_raw(options);
        let raw_blocks: Vec<sys::mln_buffer_view> =
            blocks.iter().map(|b| sys::mln_buffer_view::from_bytes(b)).collect();
        let b_ptr = if raw_blocks.is_empty() { core::ptr::null() } else { raw_blocks.as_ptr() };
        // SAFETY: All handles and slices live across this call.
        check_status(unsafe {
            sys::mln_plugin_draw_group_push_at(
                self.ptr,
                mesh_ptr,
                tile_id_to_raw(tile_id),
                &raw const raw_proj,
                &raw const raw_opts,
                b_ptr,
                raw_blocks.len(),
            )
        })
    }

    fn set_block(&mut self, program: &Program, buffer_name: &str, bytes: &[u8]) -> Result<()> {
        let prog_raw = downcast_program(program)?;
        // SAFETY: All handles and slices live across this call.
        check_status(unsafe {
            sys::mln_plugin_draw_group_set_block(
                self.ptr,
                prog_raw,
                sys::mln_buffer_view::from_str(buffer_name),
                sys::mln_buffer_view::from_bytes(bytes),
            )
        })
    }

    fn set_composite(&mut self, composite: Composite) -> Result<()> {
        let raw = composite_to_raw(composite);
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_draw_group_set_composite(self.ptr, &raw const raw) })
    }
}

struct CDraws {
    ptr: *mut sys::mln_plugin_draws,
    group: CDrawGroup,
}

impl CDraws {
    fn new(ptr: *mut sys::mln_plugin_draws) -> Self {
        Self { ptr, group: CDrawGroup { ptr: core::ptr::null_mut() } }
    }
}

impl DrawsBackend for CDraws {
    fn main(&mut self) -> DrawGroup<'_> {
        // SAFETY: `self.ptr` is valid for `prepare`.
        self.group.ptr = unsafe { sys::mln_plugin_draws_main(self.ptr) };
        DrawGroup::from_backend(&mut self.group)
    }

    fn target(&mut self, target: &Target) -> DrawGroup<'_> {
        let target_ptr = downcast_target(target).unwrap_or(core::ptr::null());
        // SAFETY: `self.ptr` and `target_ptr` are valid for `prepare`.
        self.group.ptr = unsafe { sys::mln_plugin_draws_target(self.ptr, target_ptr) };
        DrawGroup::from_backend(&mut self.group)
    }

    fn lend(&mut self, at: LendAt) -> Result<()> {
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_draws_lend(self.ptr, lend_at_to_raw(at)) })
    }
}

struct CTilePaintResources {
    ptr: *const sys::mln_plugin_tile_cx,
}

impl PaintResourcesBackend for CTilePaintResources {
    fn paint_resource(&self, paint_slot: u32) -> Option<LoadedResource> {
        // SAFETY: `self.ptr` is valid for `create_tile_resources`.
        let raw = unsafe { sys::mln_plugin_tile_cx_get_paint_resource(self.ptr, paint_slot) };
        if raw.is_null() {
            return None;
        }
        Some(LoadedResource::from_handle(Box::new(CLoadedResource { raw })))
    }
}

struct CPrepareCxRo {
    ptr: *const sys::mln_plugin_prepare_cx,
    tiles: Vec<CTile>,
}

impl PaintResourcesBackend for CPrepareCxRo {
    fn paint_resource(&self, paint_slot: u32) -> Option<LoadedResource> {
        // SAFETY: `self.ptr` is valid for `prepare`.
        let raw = unsafe { sys::mln_plugin_prepare_cx_get_paint_resource(self.ptr, paint_slot) };
        if raw.is_null() {
            return None;
        }
        Some(LoadedResource::from_handle(Box::new(CLoadedResource { raw })))
    }
}

impl CPrepareCxRo {
    unsafe fn new(ptr: *const sys::mln_plugin_prepare_cx) -> Self {
        // SAFETY: Caller guarantees `ptr` is valid for `prepare`.
        let count = unsafe { sys::mln_plugin_prepare_cx_tile_count(ptr) };
        let mut tiles = Vec::with_capacity(count);
        for i in 0..count {
            let t_ptr = unsafe { sys::mln_plugin_prepare_cx_tile(ptr, i) };
            if !t_ptr.is_null() {
                tiles.push(unsafe { CTile::new(t_ptr) });
            }
        }
        Self { ptr, tiles }
    }
}

impl PrepareCxReadBackend for CPrepareCxRo {
    fn tile_count(&self) -> usize {
        self.tiles.len()
    }

    fn tile(&self, index: usize) -> Option<Tile<'_>> {
        self.tiles.get(index).map(|t| Tile::from_backend(t))
    }

    fn picked_tiles(&self) -> Vec<TileId> {
        // SAFETY: `self.ptr` is valid.
        let count = unsafe { sys::mln_plugin_prepare_cx_picked_tile_count(self.ptr) };
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let mut raw = sys::mln_tile_id { overscaled_z: 0, wrap: 0, canonical_z: 0, canonical_x: 0, canonical_y: 0 };
            // SAFETY: `self.ptr` is valid.
            if unsafe { sys::mln_plugin_prepare_cx_picked_tile(self.ptr, i, &raw mut raw) } == sys::MLN_STATUS_OK {
                out.push(tile_id_from_raw(raw));
            }
        }
        out
    }

    fn destination_size(&self) -> (u32, u32) {
        let mut width = 0u32;
        let mut height = 0u32;
        // SAFETY: `self.ptr` is valid.
        let _ = unsafe { sys::mln_plugin_prepare_cx_destination_size(self.ptr, &raw mut width, &raw mut height) };
        (width, height)
    }

    fn style_image_version(&self) -> u64 {
        // SAFETY: `self.ptr` is valid.
        unsafe { sys::mln_plugin_prepare_cx_style_image_version(self.ptr) }
    }

    fn style_image_info(&self, name: &str) -> Option<StyleImageInfo> {
        let mut raw = sys::mln_plugin_style_image_info {
            size: size_of::<sys::mln_plugin_style_image_info>() as u32,
            width: 0,
            height: 0,
            pixel_ratio: 1.0,
            sdf: false,
        };
        // SAFETY: `self.ptr` is valid.
        let status = unsafe {
            sys::mln_plugin_prepare_cx_style_image_info(self.ptr, sys::mln_buffer_view::from_str(name), &raw mut raw)
        };
        if status != sys::MLN_STATUS_OK {
            return None;
        }
        Some(StyleImageInfo { width: raw.width, height: raw.height, pixel_ratio: raw.pixel_ratio, sdf: raw.sdf })
    }

    fn style_image_pixels(&self, name: &str) -> Option<&[u8]> {
        let mut view = sys::mln_buffer_view { data: core::ptr::null(), size: 0 };
        // SAFETY: `self.ptr` is valid and pixel bytes are borrowed for `prepare()`.
        let status = unsafe {
            sys::mln_plugin_prepare_cx_style_image_pixels(self.ptr, sys::mln_buffer_view::from_str(name), &raw mut view)
        };
        if status != sys::MLN_STATUS_OK {
            return None;
        }
        if view.data.is_null() || view.size == 0 {
            return Some(&[]);
        }
        // SAFETY: Host borrows style image pixel buffer for the duration of `prepare()`.
        Some(unsafe { slice::from_raw_parts(view.data.cast::<u8>(), view.size) })
    }
}

struct AnyTileResources(Box<dyn Any>);

struct CPrepareCxRw {
    ptr: *mut sys::mln_plugin_prepare_cx,
    res: CResources,
}

impl CPrepareCxRw {
    unsafe fn new(ptr: *mut sys::mln_plugin_prepare_cx) -> Self {
        // SAFETY: Caller guarantees `ptr` is valid for `prepare`.
        let res_ptr = unsafe { sys::mln_plugin_prepare_cx_resources(ptr) };
        Self { ptr, res: CResources { ptr: res_ptr } }
    }
}

impl PrepareCxMutBackend for CPrepareCxRw {
    fn resources(&mut self) -> Resources<'_> {
        Resources::from_backend(&mut self.res)
    }

    fn tile_resources_mut(&mut self, tile_id: TileId) -> Option<&mut dyn Any> {
        // SAFETY: `self.ptr` is valid; non-null pointer was created by `trampoline_create_tile_resources`.
        let res_ptr = unsafe { sys::mln_plugin_prepare_cx_tile_resources(self.ptr, tile_id_to_raw(tile_id)) };
        if res_ptr.is_null() { None } else { Some(&mut *unsafe { &mut *res_ptr.cast::<AnyTileResources>() }.0) }
    }

    fn tile_resources_and_allocator(&mut self, tile_id: TileId) -> (Option<&mut dyn Any>, Resources<'_>) {
        // SAFETY: `tile_resources` points to a disjoint `AnyTileResources` allocation owned by the tile slot.
        let res_ptr = unsafe { sys::mln_plugin_prepare_cx_tile_resources(self.ptr, tile_id_to_raw(tile_id)) };
        let slot =
            if res_ptr.is_null() { None } else { Some(&mut *unsafe { &mut *res_ptr.cast::<AnyTileResources>() }.0) };
        (slot, Resources::from_backend(&mut self.res))
    }

    fn take_tile_changes(&mut self, tile_id: TileId) -> TileChanges {
        // SAFETY: `self.ptr` is valid.
        TileChanges::from_bits(unsafe {
            sys::mln_plugin_prepare_cx_take_tile_changes(self.ptr, tile_id_to_raw(tile_id))
        })
    }

    fn read_shared_target(&mut self, name: &str) -> Option<Texture> {
        // SAFETY: `self.ptr` is valid.
        let ptr =
            unsafe { sys::mln_plugin_prepare_cx_read_shared_target(self.ptr, sys::mln_buffer_view::from_str(name)) };
        if ptr.is_null() { None } else { Some(Texture::from_handle(Box::new(CTexture { raw: ptr }))) }
    }

    fn shared_target_info(&self, name: &str) -> Option<SharedTargetInfo> {
        let mut raw = sys::mln_plugin_shared_target_info {
            size: size_of::<sys::mln_plugin_shared_target_info>() as u32,
            width: 0,
            height: 0,
            channel_type: sys::MLN_PLUGIN_TEXTURE_CHANNEL_UNSIGNED_BYTE,
        };
        // SAFETY: `self.ptr` is valid.
        let status = unsafe {
            sys::mln_plugin_prepare_cx_shared_target_info(
                self.ptr.cast_const(),
                sys::mln_buffer_view::from_str(name),
                &raw mut raw,
            )
        };
        if status != sys::MLN_STATUS_OK {
            return None;
        }
        Some(SharedTargetInfo {
            width: raw.width,
            height: raw.height,
            channel_type: texture_channel_type_from_raw(raw.channel_type),
        })
    }

    fn request_repaint(&mut self) {
        // SAFETY: `self.ptr` is valid.
        let _ = unsafe { sys::mln_plugin_prepare_cx_request_repaint(self.ptr) };
    }

    fn request_repaint_after_ns(&mut self, delay_ns: u64) {
        // SAFETY: `self.ptr` is valid.
        let _ = unsafe { sys::mln_plugin_prepare_cx_request_repaint_after_ns(self.ptr, delay_ns) };
    }
}

struct CTileBuildCx {
    ptr: *mut sys::mln_plugin_tile_build_cx,
    layers: Vec<CEvaluatedLayer>,
}

impl CTileBuildCx {
    unsafe fn new(ptr: *mut sys::mln_plugin_tile_build_cx) -> Self {
        // SAFETY: Caller guarantees `ptr` is valid.
        let count = unsafe { sys::mln_plugin_tile_build_cx_layer_count(ptr) };
        let mut layers = Vec::with_capacity(count);
        for i in 0..count {
            let l_ptr = unsafe { sys::mln_plugin_tile_build_cx_layer(ptr, i) };
            layers.push(CEvaluatedLayer { ptr: l_ptr });
        }
        Self { ptr, layers }
    }
}

impl TileBuildCxBackend for CTileBuildCx {
    fn tile_id(&self) -> TileId {
        let mut raw = sys::mln_tile_id { overscaled_z: 0, wrap: 0, canonical_z: 0, canonical_x: 0, canonical_y: 0 };
        // SAFETY: `self.ptr` is valid.
        let _ = unsafe { sys::mln_plugin_tile_build_cx_tile_id(self.ptr, &raw mut raw) };
        tile_id_from_raw(raw)
    }

    fn zoom(&self) -> f64 {
        // SAFETY: `self.ptr` is valid.
        unsafe { sys::mln_plugin_tile_build_cx_zoom(self.ptr) }
    }

    fn mode(&self) -> MapMode {
        // SAFETY: `self.ptr` is valid.
        map_mode_from_raw(unsafe { sys::mln_plugin_tile_build_cx_mode(self.ptr) })
    }

    fn pixel_ratio(&self) -> f32 {
        // SAFETY: `self.ptr` is valid.
        unsafe { sys::mln_plugin_tile_build_cx_pixel_ratio(self.ptr) }
    }

    fn first_load(&self) -> bool {
        // SAFETY: `self.ptr` is valid.
        unsafe { sys::mln_plugin_tile_build_cx_first_load(self.ptr) }
    }

    fn layer_count(&self) -> usize {
        self.layers.len()
    }

    fn layer(&self, index: usize) -> Option<EvaluatedLayer<'_>> {
        self.layers.get(index).filter(|l| !l.ptr.is_null()).map(|l| EvaluatedLayer::from_backend(l))
    }

    fn eval_layout_f32(&self, layer_index: usize, layout_slot: u32, for_current_feature: bool) -> Result<f32> {
        let mut out = 0.0f32;
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_tile_build_cx_eval_layout_f32(
                self.ptr,
                layer_index,
                layout_slot,
                for_current_feature,
                &raw mut out,
            )
        })?;
        Ok(out)
    }

    fn eval_layout_bool(&self, layer_index: usize, layout_slot: u32, for_current_feature: bool) -> Result<bool> {
        let mut out = false;
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_tile_build_cx_eval_layout_bool(
                self.ptr,
                layer_index,
                layout_slot,
                for_current_feature,
                &raw mut out,
            )
        })?;
        Ok(out)
    }

    fn eval_layout_color(&self, layer_index: usize, layout_slot: u32, for_current_feature: bool) -> Result<Color> {
        let mut out = sys::mln_plugin_color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_tile_build_cx_eval_layout_color(
                self.ptr,
                layer_index,
                layout_slot,
                for_current_feature,
                &raw mut out,
            )
        })?;
        Ok(color_from_raw(out))
    }

    fn eval_layout_vec2(&self, layer_index: usize, layout_slot: u32, for_current_feature: bool) -> Result<Vec2> {
        let mut out = sys::mln_plugin_vec2 { x: 0.0, y: 0.0 };
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_tile_build_cx_eval_layout_vec2(
                self.ptr,
                layer_index,
                layout_slot,
                for_current_feature,
                &raw mut out,
            )
        })?;
        Ok(vec2_from_raw(out))
    }

    fn eval_layout_lat_lng(&self, layer_index: usize, layout_slot: u32, for_current_feature: bool) -> Result<LatLng> {
        let mut out = sys::mln_lat_lng { latitude: 0.0, longitude: 0.0 };
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_tile_build_cx_eval_layout_lat_lng(
                self.ptr,
                layer_index,
                layout_slot,
                for_current_feature,
                &raw mut out,
            )
        })?;
        Ok(lat_lng_from_raw(out))
    }

    fn eval_layout_rotation_degrees(
        &self,
        layer_index: usize,
        layout_slot: u32,
        for_current_feature: bool,
    ) -> Result<f32> {
        let mut out = 0.0f32;
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_tile_build_cx_eval_layout_rotation(
                self.ptr,
                layer_index,
                layout_slot,
                for_current_feature,
                &raw mut out,
            )
        })?;
        Ok(out)
    }

    fn eval_layout_str(&mut self, layer_index: usize, layout_slot: u32, for_current_feature: bool) -> Result<&str> {
        let mut view = sys::mln_buffer_view::empty();
        // SAFETY: Exclusive `&mut self` borrow prevents aliasing the host scratch buffer.
        check_status(unsafe {
            sys::mln_plugin_tile_build_cx_eval_layout_string(
                self.ptr,
                layer_index,
                layout_slot,
                for_current_feature,
                &raw mut view,
            )
        })?;
        if view.data.is_null() || view.size == 0 {
            return Ok("");
        }
        // SAFETY: Host guarantees valid UTF-8 until next `eval_layout_str` call.
        let bytes = unsafe { slice::from_raw_parts(view.data.cast::<u8>(), view.size) };
        core::str::from_utf8(bytes).map_err(|_| Error::native("non-UTF-8 layout string"))
    }

    fn eval_draw_resource(
        &mut self,
        layer_index: usize,
        layout_slot: u32,
        for_current_feature: bool,
    ) -> Result<Option<u32>> {
        let (mut has_resource, mut index) = (false, 0u32);
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_tile_build_cx_eval_draw_resource(
                self.ptr,
                layer_index,
                layout_slot,
                for_current_feature,
                &raw mut has_resource,
                &raw mut index,
            )
        })?;
        Ok(has_resource.then_some(index))
    }

    fn eval_layout_resource(
        &mut self,
        layer_index: usize,
        layout_slot: u32,
        for_current_feature: bool,
    ) -> Result<Option<LayoutResource<'_>>> {
        let mut raw = sys::mln_plugin_layout_resource {
            size: size_of::<sys::mln_plugin_layout_resource>() as u32,
            id: 0,
            bytes: sys::mln_buffer_view::empty(),
        };
        // SAFETY: `self.ptr` is valid.
        let status = unsafe {
            sys::mln_plugin_tile_build_cx_eval_layout_resource(
                self.ptr,
                layer_index,
                layout_slot,
                for_current_feature,
                &raw mut raw,
            )
        };
        if status == sys::MLN_STATUS_NOT_FOUND {
            return Ok(None);
        }
        check_status(status)?;
        Ok(Some(LayoutResource { id: ResourceId(raw.id), bytes: buffer_view_to_bytes(raw.bytes) }))
    }

    fn eval_layout_enum(&self, layer_index: usize, layout_slot: u32, for_current_feature: bool) -> Result<u32> {
        let mut out = 0u32;
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_tile_build_cx_eval_layout_enum(
                self.ptr,
                layer_index,
                layout_slot,
                for_current_feature,
                &raw mut out,
            )
        })?;
        Ok(out)
    }

    fn feature_count(&self) -> usize {
        // SAFETY: `self.ptr` is valid.
        unsafe { sys::mln_plugin_tile_build_cx_feature_count(self.ptr) }
    }

    fn load_feature(&mut self, selected_index: usize) -> Result<LoadedFeatureInfo> {
        let mut feature_index = 0usize;
        let mut feature_type = sys::MLN_PLUGIN_FEATURE_TYPE_UNKNOWN;
        let mut ring_count = 0usize;
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_tile_build_cx_load_feature(
                self.ptr,
                selected_index,
                &raw mut feature_index,
                &raw mut feature_type,
                &raw mut ring_count,
            )
        })?;
        let mut raw_id = sys::mln_plugin_feature_id {
            size: size_of::<sys::mln_plugin_feature_id>() as u32,
            kind: sys::MLN_PLUGIN_FEATURE_ID_NONE,
            u64_value: 0,
            i64_value: 0,
            string_value: sys::mln_buffer_view { data: core::ptr::null(), size: 0 },
        };
        // SAFETY: `self.ptr` is valid and a feature was just loaded.
        check_status(unsafe { sys::mln_plugin_tile_build_cx_feature_id(self.ptr, &raw mut raw_id) })?;
        let id = match raw_id.kind {
            sys::MLN_PLUGIN_FEATURE_ID_U64 => Some(FeatureId::U64(raw_id.u64_value)),
            sys::MLN_PLUGIN_FEATURE_ID_I64 => Some(FeatureId::I64(raw_id.i64_value)),
            sys::MLN_PLUGIN_FEATURE_ID_STRING => {
                let text = buffer_view_to_str(raw_id.string_value);
                Some(FeatureId::String(text.to_owned()))
            }
            _ => None,
        };
        Ok(LoadedFeatureInfo { feature_index, feature_type: feature_type_from_raw(feature_type), ring_count, id })
    }

    fn feature_ring(&self, ring_index: usize) -> Option<Cow<'_, [PointI16]>> {
        let mut ptr: *const sys::mln_plugin_point_i16 = core::ptr::null();
        let mut count = 0usize;
        // SAFETY: `self.ptr` is valid and `PointI16` matches `mln_plugin_point_i16`.
        let status =
            unsafe { sys::mln_plugin_tile_build_cx_feature_ring(self.ptr, ring_index, &raw mut ptr, &raw mut count) };
        if status != sys::MLN_STATUS_OK {
            return None;
        }
        if ptr.is_null() || count == 0 {
            return Some(Cow::Borrowed(&[]));
        }
        Some(Cow::Borrowed(unsafe { slice::from_raw_parts(ptr.cast::<PointI16>(), count) }))
    }

    fn populate_binders(&mut self, vertex_count: usize) -> Result<()> {
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_tile_build_cx_populate_binders(self.ptr, vertex_count) })
    }

    fn index_current_feature(&mut self) -> Result<()> {
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_tile_build_cx_index_current_feature(self.ptr) })
    }

    fn depend_on_image(&mut self, name: &str) -> Result<()> {
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_tile_build_cx_depend_on_image(self.ptr, sys::mln_buffer_view::from_str(name))
        })
    }
}

struct CTileGeometryBuilder {
    ptr: *mut sys::mln_plugin_tile_geometry_builder,
}

impl TileGeometryBuilderBackend for CTileGeometryBuilder {
    fn add_vertices(&mut self, bytes: &[u8], vertex_count: usize, stride: u32) -> Result<usize> {
        let mut stream_index = 0usize;
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_tile_geometry_builder_add_vertices(
                self.ptr,
                sys::mln_buffer_view::from_bytes(bytes),
                vertex_count,
                stride,
                &raw mut stream_index,
            )
        })?;
        Ok(stream_index)
    }

    fn add_indexes(&mut self, indexes: &[u16]) -> Result<usize> {
        let mut stream_index = 0usize;
        let ptr = if indexes.is_empty() { core::ptr::null() } else { indexes.as_ptr() };
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_tile_geometry_builder_add_indexes(self.ptr, ptr, indexes.len(), &raw mut stream_index)
        })?;
        Ok(stream_index)
    }

    fn add_draw_range(&mut self, range: DrawRange) -> Result<()> {
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_tile_geometry_builder_add_draw_range(self.ptr, draw_range_to_raw(range))
        })
    }

    fn set_metadata(&mut self, bytes: &[u8]) -> Result<()> {
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_tile_geometry_builder_set_metadata(self.ptr, sys::mln_buffer_view::from_bytes(bytes))
        })
    }

    fn set_max_elevation(&mut self, max_elevation: f32) -> Result<()> {
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_tile_geometry_builder_set_max_elevation(self.ptr, max_elevation) })
    }

    fn add_collision_item(&mut self, item: CollisionItem) -> Result<()> {
        let raw = collision_item_to_raw(item);
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_tile_geometry_builder_add_collision_item(self.ptr, &raw const raw, core::ptr::null_mut())
        })
    }
}

struct CHitCx {
    ptr: *const sys::mln_plugin_hit_cx,
    evaluated: CEvaluatedLayer,
    view: CView,
}

impl CHitCx {
    unsafe fn new(ptr: *const sys::mln_plugin_hit_cx) -> Self {
        // SAFETY: Caller guarantees `ptr` is valid for `hit`.
        let eval_ptr = unsafe { sys::mln_plugin_hit_cx_evaluated(ptr) };
        let view_ptr = unsafe { sys::mln_plugin_hit_cx_view(ptr) };
        Self { ptr, evaluated: CEvaluatedLayer { ptr: eval_ptr }, view: CView { ptr: view_ptr } }
    }
}

impl HitCxBackend for CHitCx {
    fn info(&self) -> HitInfo<'_> {
        let mut raw = sys::mln_plugin_hit_info {
            size: size_of::<sys::mln_plugin_hit_info>() as u32,
            tile_id: sys::mln_tile_id { overscaled_z: 0, wrap: 0, canonical_z: 0, canonical_x: 0, canonical_y: 0 },
            pixels_to_tile_units: 1.0,
            has_ground: false,
            query_geometry: core::ptr::null(),
            query_geometry_count: 0,
            screen_geometry: core::ptr::null(),
            screen_geometry_count: 0,
            feature_ring_count: 0,
        };
        // SAFETY: `self.ptr` is valid.
        let _ = unsafe { sys::mln_plugin_hit_cx_info(self.ptr, &raw mut raw) };
        let query_geometry = if raw.query_geometry.is_null() || raw.query_geometry_count == 0 {
            Cow::Borrowed(&[][..])
        } else {
            // SAFETY: Host keeps query geometry alive for `hit`; `PointI16` matches `mln_plugin_point_i16`.
            Cow::Borrowed(unsafe {
                slice::from_raw_parts(raw.query_geometry.cast::<PointI16>(), raw.query_geometry_count)
            })
        };
        let screen_geometry = if raw.screen_geometry.is_null() || raw.screen_geometry_count == 0 {
            Cow::Borrowed(&[][..])
        } else {
            // SAFETY: Host keeps screen geometry alive for `hit`; `ScreenPoint` matches `mln_screen_point`.
            Cow::Borrowed(unsafe {
                slice::from_raw_parts(raw.screen_geometry.cast::<ScreenPoint>(), raw.screen_geometry_count)
            })
        };
        HitInfo {
            tile_id: tile_id_from_raw(raw.tile_id),
            pixels_to_tile_units: raw.pixels_to_tile_units,
            has_ground: raw.has_ground,
            query_geometry,
            screen_geometry,
            feature_ring_count: raw.feature_ring_count,
        }
    }

    fn evaluated(&self) -> EvaluatedLayer<'_> {
        EvaluatedLayer::from_backend(&self.evaluated)
    }

    fn view(&self) -> View<'_> {
        View::from_backend(&self.view)
    }

    fn feature_ring(&self, index: usize) -> Option<Cow<'_, [PointI16]>> {
        let mut ptr: *const sys::mln_plugin_point_i16 = core::ptr::null();
        let mut count = 0usize;
        // SAFETY: `self.ptr` is valid and `PointI16` matches `mln_plugin_point_i16`.
        let status = unsafe { sys::mln_plugin_hit_cx_feature_ring(self.ptr, index, &raw mut ptr, &raw mut count) };
        if status != sys::MLN_STATUS_OK {
            return None;
        }
        if ptr.is_null() || count == 0 {
            return Some(Cow::Borrowed(&[]));
        }
        Some(Cow::Borrowed(unsafe { slice::from_raw_parts(ptr.cast::<PointI16>(), count) }))
    }

    fn eval_paint_f32(&self, slot: u32) -> Result<f32> {
        let mut out = 0.0f32;
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_hit_cx_eval_paint_f32(self.ptr, slot, &raw mut out) })?;
        Ok(out)
    }

    fn eval_paint_bool(&self, slot: u32) -> Result<bool> {
        let mut out = false;
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_hit_cx_eval_paint_bool(self.ptr, slot, &raw mut out) })?;
        Ok(out)
    }

    fn eval_paint_color(&self, slot: u32) -> Result<Color> {
        let mut out = sys::mln_plugin_color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_hit_cx_eval_paint_color(self.ptr, slot, &raw mut out) })?;
        Ok(color_from_raw(out))
    }

    fn eval_paint_vec2(&self, slot: u32) -> Result<Vec2> {
        let mut out = sys::mln_plugin_vec2 { x: 0.0, y: 0.0 };
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_hit_cx_eval_paint_vec2(self.ptr, slot, &raw mut out) })?;
        Ok(vec2_from_raw(out))
    }

    fn eval_paint_enum(&self, slot: u32) -> Result<u32> {
        let mut out = 0u32;
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_hit_cx_eval_paint_enum(self.ptr, slot, &raw mut out) })?;
        Ok(out)
    }

    fn eval_paint_rotation_degrees(&self, slot: u32) -> Result<f32> {
        let mut out = 0.0f32;
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_hit_cx_eval_paint_rotation(self.ptr, slot, &raw mut out) })?;
        Ok(out)
    }

    fn eval_paint_string(&self, slot: u32) -> Result<String> {
        let mut len = 0usize;
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_hit_cx_eval_paint_string(self.ptr, slot, core::ptr::null_mut(), 0, &raw mut len)
        })?;
        if len == 0 {
            return Ok(String::new());
        }
        // `write_text` writes a trailing NUL byte and requires `capacity > len`.
        let mut buf = vec![0u8; len + 1];
        // SAFETY: `buf` has `len + 1` writable bytes.
        check_status(unsafe {
            sys::mln_plugin_hit_cx_eval_paint_string(
                self.ptr,
                slot,
                buf.as_mut_ptr().cast::<c_char>(),
                buf.len(),
                &raw mut len,
            )
        })?;
        buf.truncate(len);
        String::from_utf8(buf).map_err(|_| Error::native("non-UTF-8 hit paint string"))
    }

    fn eval_layout_f32(&self, slot: u32) -> Result<f32> {
        let mut out = 0.0f32;
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_hit_cx_eval_layout_f32(self.ptr, slot, &raw mut out) })?;
        Ok(out)
    }

    fn eval_layout_bool(&self, slot: u32) -> Result<bool> {
        let mut out = false;
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_hit_cx_eval_layout_bool(self.ptr, slot, &raw mut out) })?;
        Ok(out)
    }

    fn eval_layout_color(&self, slot: u32) -> Result<Color> {
        let mut out = sys::mln_plugin_color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_hit_cx_eval_layout_color(self.ptr, slot, &raw mut out) })?;
        Ok(color_from_raw(out))
    }

    fn eval_layout_vec2(&self, slot: u32) -> Result<Vec2> {
        let mut out = sys::mln_plugin_vec2 { x: 0.0, y: 0.0 };
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_hit_cx_eval_layout_vec2(self.ptr, slot, &raw mut out) })?;
        Ok(vec2_from_raw(out))
    }

    fn eval_layout_rotation_degrees(&self, slot: u32) -> Result<f32> {
        let mut out = 0.0f32;
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_hit_cx_eval_layout_rotation(self.ptr, slot, &raw mut out) })?;
        Ok(out)
    }

    fn eval_layout_enum(&self, slot: u32) -> Result<u32> {
        let mut out = 0u32;
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_hit_cx_eval_layout_enum(self.ptr, slot, &raw mut out) })?;
        Ok(out)
    }

    fn eval_layout_string(&self, slot: u32) -> Result<String> {
        let mut len = 0usize;
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_hit_cx_eval_layout_string(self.ptr, slot, core::ptr::null_mut(), 0, &raw mut len)
        })?;
        if len == 0 {
            return Ok(String::new());
        }
        // `write_text` writes a trailing NUL byte and requires `capacity > len`.
        let mut buf = vec![0u8; len + 1];
        // SAFETY: `buf` has `len + 1` writable bytes.
        check_status(unsafe {
            sys::mln_plugin_hit_cx_eval_layout_string(
                self.ptr,
                slot,
                buf.as_mut_ptr().cast::<c_char>(),
                buf.len(),
                &raw mut len,
            )
        })?;
        buf.truncate(len);
        String::from_utf8(buf).map_err(|_| Error::native("non-UTF-8 hit layout string"))
    }

    fn ground_height(&self, point: PointI16) -> f64 {
        // SAFETY: `self.ptr` is valid.
        unsafe { sys::mln_plugin_hit_cx_ground_height(self.ptr, sys::mln_plugin_point_i16 { x: point.x, y: point.y }) }
    }

    fn translated_query_geometry(&self, translate: Vec2, anchor: Alignment) -> Result<Vec<PointI16>> {
        let mut stack = [PointI16::default(); 16];
        let mut count = 0usize;
        // SAFETY: `self.ptr` is valid and `PointI16` matches `mln_plugin_point_i16`.
        check_status(unsafe {
            sys::mln_plugin_hit_cx_translated_query_geometry(
                self.ptr,
                translate.x,
                translate.y,
                alignment_to_raw(anchor),
                stack.as_mut_ptr().cast::<sys::mln_plugin_point_i16>(),
                stack.len(),
                &raw mut count,
            )
        })?;
        if count <= stack.len() {
            return Ok(stack[..count].to_vec());
        }
        let mut buf = vec![PointI16::default(); count];
        check_status(unsafe {
            sys::mln_plugin_hit_cx_translated_query_geometry(
                self.ptr,
                translate.x,
                translate.y,
                alignment_to_raw(anchor),
                buf.as_mut_ptr().cast::<sys::mln_plugin_point_i16>(),
                buf.len(),
                &raw mut count,
            )
        })?;
        buf.truncate(count);
        Ok(buf)
    }

    fn plane_geometry(&self, elevation_m: f64, translate: Vec2, anchor: Alignment) -> Result<Vec<PointI16>> {
        let mut stack = [PointI16::default(); 16];
        let mut count = 0usize;
        // SAFETY: `self.ptr` is valid and `PointI16` matches `mln_plugin_point_i16`.
        check_status(unsafe {
            sys::mln_plugin_hit_cx_plane_geometry(
                self.ptr,
                elevation_m,
                translate.x,
                translate.y,
                alignment_to_raw(anchor),
                stack.as_mut_ptr().cast::<sys::mln_plugin_point_i16>(),
                stack.len(),
                &raw mut count,
            )
        })?;
        if count <= stack.len() {
            return Ok(stack[..count].to_vec());
        }
        let mut buf = vec![PointI16::default(); count];
        check_status(unsafe {
            sys::mln_plugin_hit_cx_plane_geometry(
                self.ptr,
                elevation_m,
                translate.x,
                translate.y,
                alignment_to_raw(anchor),
                buf.as_mut_ptr().cast::<sys::mln_plugin_point_i16>(),
                buf.len(),
                &raw mut count,
            )
        })?;
        buf.truncate(count);
        Ok(buf)
    }

    fn viewport_point(&self, x: f64, y: f64, elevation_m: f64) -> Option<Vec2> {
        let mut out_x = 0.0f32;
        let mut out_y = 0.0f32;
        // SAFETY: `self.ptr` is valid.
        let status = unsafe {
            sys::mln_plugin_hit_cx_viewport_point(self.ptr, x, y, elevation_m, &raw mut out_x, &raw mut out_y)
        };
        if status == sys::MLN_STATUS_OK { Some(Vec2::new(out_x, out_y)) } else { None }
    }

    fn map_aligned_scale_at(&self, x: f64, y: f64) -> f64 {
        // SAFETY: `self.ptr` is valid.
        unsafe { sys::mln_plugin_hit_cx_map_aligned_scale_at(self.ptr, x, y) }
    }

    fn pitch_scaled_size(
        &self,
        size: f32,
        point: PointI16,
        elevation_m: f64,
        pitch_scale: Alignment,
        pitch_alignment: Alignment,
    ) -> f32 {
        // SAFETY: `self.ptr` is valid.
        unsafe {
            sys::mln_plugin_hit_cx_pitch_scaled_size(
                self.ptr,
                size,
                sys::mln_plugin_point_i16 { x: point.x, y: point.y },
                elevation_m,
                alignment_to_raw(pitch_scale),
                alignment_to_raw(pitch_alignment),
            )
        }
    }

    fn shows(&self, x: f64, y: f64, elevation_m: f64) -> bool {
        // SAFETY: `self.ptr` is valid.
        unsafe { sys::mln_plugin_hit_cx_shows(self.ptr, x, y, elevation_m) }
    }
}

struct CFrameQueryCxRo {
    ptr: *const sys::mln_plugin_frame_query_cx,
    evaluated: CEvaluatedLayer,
    view: CView,
}

impl CFrameQueryCxRo {
    unsafe fn new(ptr: *const sys::mln_plugin_frame_query_cx) -> Self {
        // SAFETY: Caller guarantees `ptr` is valid for `hit_frame`.
        let eval_ptr = unsafe { sys::mln_plugin_frame_query_cx_evaluated(ptr) };
        let view_ptr = unsafe { sys::mln_plugin_frame_query_cx_view(ptr) };
        Self { ptr, evaluated: CEvaluatedLayer { ptr: eval_ptr }, view: CView { ptr: view_ptr } }
    }
}

impl FrameQueryCxReadBackend for CFrameQueryCxRo {
    fn evaluated(&self) -> EvaluatedLayer<'_> {
        EvaluatedLayer::from_backend(&self.evaluated)
    }

    fn view(&self) -> View<'_> {
        View::from_backend(&self.view)
    }

    fn geometry(&self) -> Cow<'_, [ScreenPoint]> {
        let mut ptr: *const sys::mln_screen_point = core::ptr::null();
        let mut count = 0usize;
        // SAFETY: `self.ptr` is valid and `ScreenPoint` matches `mln_screen_point`.
        let status = unsafe { sys::mln_plugin_frame_query_cx_geometry(self.ptr, &raw mut ptr, &raw mut count) };
        if status != sys::MLN_STATUS_OK || ptr.is_null() || count == 0 {
            return Cow::Borrowed(&[]);
        }
        Cow::Borrowed(unsafe { slice::from_raw_parts(ptr.cast::<ScreenPoint>(), count) })
    }

    fn has_ground(&self) -> bool {
        // SAFETY: `self.ptr` is valid.
        unsafe { sys::mln_plugin_frame_query_cx_has_ground(self.ptr) }
    }

    fn ground_height(&self, tile_id: TileId, x: f32, y: f32) -> f32 {
        // SAFETY: `self.ptr` is valid.
        unsafe { sys::mln_plugin_frame_query_cx_ground_height(self.ptr, tile_id_to_raw(tile_id), x, y) }
    }

    fn ground_visibility(&self, tile_id: TileId, x: f64, y: f64, elevation_m: f64) -> f64 {
        // SAFETY: `self.ptr` is valid.
        unsafe {
            sys::mln_plugin_frame_query_cx_ground_visibility(self.ptr, tile_id_to_raw(tile_id), x, y, elevation_m)
        }
    }
}

struct CFrameQueryCxRw {
    ptr: *mut sys::mln_plugin_frame_query_cx,
}

impl FrameQueryCxMutBackend for CFrameQueryCxRw {
    fn push_feature_json(&mut self, geojson_feature: &str) -> Result<()> {
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe {
            sys::mln_plugin_frame_query_cx_push_feature_json(self.ptr, sys::mln_buffer_view::from_str(geojson_feature))
        })
    }

    fn push_point_feature(&mut self, position: LatLng) -> Result<()> {
        // SAFETY: `self.ptr` is valid.
        check_status(unsafe { sys::mln_plugin_frame_query_cx_push_point_feature(self.ptr, lat_lng_to_raw(position)) })
    }
}

// ---------------------------------------------------------------------------
// Registration & FFI trampolines
// ---------------------------------------------------------------------------

pub(crate) fn register_layer_type<P: LayerPlugin>(builder: sys::mln_registry_builder, mut plugin: P) -> Result<()> {
    plugin.init(&Host::from_backend(&CHost))?;

    let plugin_box = Box::new(plugin);
    let desc = plugin_box.desc();

    let mut enum_views: Vec<Vec<sys::mln_buffer_view>> = Vec::new();
    let mut prop_descs: Vec<sys::mln_plugin_property_desc> = Vec::with_capacity(desc.properties.len());

    // First pass: collect enum variant arrays so their pointers stay stable.
    for prop in desc.properties {
        if let PropertyDefault::Enum { variants, .. } = prop.default {
            enum_views.push(variants.iter().map(|s| sys::mln_buffer_view::from_str(s)).collect());
        }
    }

    let mut enum_idx = 0usize;
    for prop in desc.properties {
        let mut flags = 0u32;
        if prop.data_driven {
            flags |= sys::MLN_PLUGIN_PROPERTY_FLAG_DATA_DRIVEN;
        }
        if prop.paint_lays_out {
            flags |= sys::MLN_PLUGIN_PROPERTY_FLAG_PAINT_LAYS_OUT;
        }
        if prop.scope == PropertyScope::Paint && !prop.transitions {
            flags |= sys::MLN_PLUGIN_PROPERTY_FLAG_NO_TRANSITIONS;
        }
        let (type_, default_value) = match prop.default {
            PropertyDefault::Float(v) => {
                (sys::MLN_PLUGIN_PROPERTY_TYPE_FLOAT, sys::mln_plugin_property_default { float_value: v })
            }
            PropertyDefault::Bool(v) => {
                (sys::MLN_PLUGIN_PROPERTY_TYPE_BOOL, sys::mln_plugin_property_default { bool_value: v })
            }
            PropertyDefault::Color(v) => {
                (sys::MLN_PLUGIN_PROPERTY_TYPE_COLOR, sys::mln_plugin_property_default { color_value: color_to_raw(v) })
            }
            PropertyDefault::Vec2(v) => {
                (sys::MLN_PLUGIN_PROPERTY_TYPE_VEC2, sys::mln_plugin_property_default { vec2_value: vec2_to_raw(v) })
            }
            PropertyDefault::LatLng(v) => (
                sys::MLN_PLUGIN_PROPERTY_TYPE_LAT_LNG,
                sys::mln_plugin_property_default { lat_lng_value: lat_lng_to_raw(v) },
            ),
            PropertyDefault::RotationDegrees(v) => {
                (sys::MLN_PLUGIN_PROPERTY_TYPE_ROTATION, sys::mln_plugin_property_default { rotation_degrees: v })
            }
            PropertyDefault::String(v) => (
                sys::MLN_PLUGIN_PROPERTY_TYPE_STRING,
                sys::mln_plugin_property_default { string_value: sys::mln_buffer_view::from_str(v) },
            ),
            PropertyDefault::Resource { default_url, usage, kind } => (
                sys::MLN_PLUGIN_PROPERTY_TYPE_RESOURCE,
                sys::mln_plugin_property_default {
                    resource_value: sys::mln_plugin_resource_default {
                        default_url: sys::mln_buffer_view::from_str(default_url),
                        use_: usage.bits(),
                        kind,
                    },
                },
            ),
            PropertyDefault::Enum { default_index, .. } => {
                let slice = &enum_views[enum_idx];
                enum_idx += 1;
                (
                    sys::MLN_PLUGIN_PROPERTY_TYPE_ENUM,
                    sys::mln_plugin_property_default {
                        enum_value: sys::mln_plugin_enum_default {
                            variants: if slice.is_empty() { core::ptr::null() } else { slice.as_ptr() },
                            variant_count: slice.len(),
                            default_index,
                        },
                    },
                )
            }
        };
        prop_descs.push(sys::mln_plugin_property_desc {
            size: size_of::<sys::mln_plugin_property_desc>() as u32,
            name: sys::mln_buffer_view::from_str(prop.name),
            scope: property_scope_to_raw(prop.scope),
            type_,
            flags,
            attribute_name: sys::mln_buffer_view::from_str(prop.attribute_name),
            default_value,
        });
    }

    let vtable = sys::mln_plugin_layer_vtable {
        size: size_of::<sys::mln_plugin_layer_vtable>() as u32,
        create_instance: Some(trampoline_create_instance::<P>),
        destroy_instance: Some(trampoline_destroy_instance::<P>),
        evaluate: Some(trampoline_evaluate::<P>),
        update: Some(trampoline_update::<P>),
        create_tile_resources: Some(trampoline_create_tile_resources::<P>),
        destroy_tile_resources: Some(trampoline_destroy_tile_resources),
        prepare: Some(trampoline_prepare::<P>),
        build_tile_geometry: Some(trampoline_build_tile_geometry::<P>),
        query_radius: Some(trampoline_query_radius::<P>),
        hit: Some(trampoline_hit::<P>),
        hit_frame: Some(trampoline_hit_frame::<P>),
        tile_fade_ns: Some(trampoline_tile_fade_ns::<P>),
        lend: Some(trampoline_lend::<P>),
        decode_resource: Some(trampoline_decode_resource::<P>),
    };

    let raw_name = sys::mln_buffer_view::from_str(desc.name);
    let raw_input = layer_input_to_raw(desc.input);
    let raw_tile_order = tile_order_to_raw(desc.tile_order);
    let raw_terrain_mode = terrain_mode_to_raw(desc.terrain_mode);
    let is_volume = desc.is_volume;
    let reports_content_elevation = desc.reports_content_elevation;
    let reads_style_images = desc.reads_style_images;
    let participates_in_placement = desc.participates_in_placement;

    let user_data = Box::into_raw(plugin_box).cast::<c_void>();
    let raw_desc = sys::mln_plugin_layer_type_desc {
        size: size_of::<sys::mln_plugin_layer_type_desc>() as u32,
        name: raw_name,
        input: raw_input,
        is_volume,
        tile_order: raw_tile_order,
        terrain_mode: raw_terrain_mode,
        properties: if prop_descs.is_empty() { core::ptr::null() } else { prop_descs.as_ptr() },
        property_count: prop_descs.len(),
        vtable: &raw const vtable,
        user_data,
        reports_content_elevation,
        reads_style_images,
        participates_in_placement,
    };

    let mut diag = new_diagnostic();
    // SAFETY: `raw_desc` and its referenced arrays live across this synchronous call;
    // on error, the host does not invoke `release_user_data`, so we reclaim `user_data`.
    let status = unsafe { sys::mln_registry_builder_register_layer_type(builder, &raw const raw_desc, &raw mut diag) };
    if status != sys::MLN_STATUS_OK {
        // SAFETY: Registration failed so the host never took ownership of `user_data`.
        drop(unsafe { Box::from_raw(user_data.cast::<P>()) });
        return check_diagnostic(status, &diag);
    }
    Ok(())
}

const fn evaluation_to_raw(ev: Evaluation) -> sys::mln_plugin_evaluation_result {
    sys::mln_plugin_evaluation_result {
        size: size_of::<sys::mln_plugin_evaluation_result>() as u32,
        passes: ev.passes.bits(),
        has_solid_color: ev.solid_color.is_some(),
        solid_color: match ev.solid_color {
            Some(c) => color_to_raw(c),
            None => color_to_raw(Color::TRANSPARENT),
        },
        drapes_by_bearing: ev.drapes_by_bearing,
        drapes_by_zoom: ev.drapes_by_zoom,
        needs_repaint: ev.needs_repaint,
        has_repaint_after: ev.repaint_after_ns.is_some(),
        repaint_after_ns: match ev.repaint_after_ns {
            Some(ns) => ns,
            None => 0,
        },
        reads_collision_shapes: ev.reads_collision_shapes,
        reads_backdrop: ev.reads_backdrop,
        blends: ev.blends,
        has_placement: ev.placement.is_some(),
        placement: match ev.placement {
            Some(p) => placement_params_to_raw(p),
            None => placement_params_to_raw(PlacementParams::DEFAULT),
        },
    }
}

unsafe extern "C" fn trampoline_create_instance<P: LayerPlugin>(
    user_data: *mut c_void,
    evaluated: *const sys::mln_plugin_evaluated_layer,
    out_instance: *mut *mut c_void,
) -> sys::mln_status {
    if user_data.is_null() || evaluated.is_null() || out_instance.is_null() {
        return sys::MLN_STATUS_INVALID_ARGUMENT;
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `user_data` points to `P` alive until `trampoline_release_plugin`.
        let plugin = unsafe { &*user_data.cast::<P>() };
        let eval = CEvaluatedLayer { ptr: evaluated };
        plugin.create_instance(EvaluatedLayer::from_backend(&eval))
    }));
    match result {
        Ok(Ok(inst)) => {
            // SAFETY: `out_instance` is writable per C ABI contract.
            unsafe { *out_instance = Box::into_raw(Box::new(inst)).cast::<c_void>() };
            sys::MLN_STATUS_OK
        }
        Ok(Err(err)) => status_to_raw(err.status),
        Err(_) => sys::MLN_STATUS_NATIVE_ERROR,
    }
}

unsafe extern "C" fn trampoline_destroy_instance<P: LayerPlugin>(_user_data: *mut c_void, instance: *mut c_void) {
    if instance.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `instance` was created by `Box::into_raw` in `trampoline_create_instance`.
        drop(unsafe { Box::from_raw(instance.cast::<P::Instance>()) });
    }));
}

unsafe extern "C" fn trampoline_evaluate<P: LayerPlugin>(
    _user_data: *mut c_void,
    instance: *mut c_void,
    cx: *const sys::mln_plugin_evaluate_cx,
    out_result: *mut sys::mln_plugin_evaluation_result,
) {
    if instance.is_null() || cx.is_null() || out_result.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `instance` is valid on the render thread and `cx` is valid for this call.
        let inst = unsafe { &mut *instance.cast::<P::Instance>() };
        let cx_backend = unsafe { CEvaluateCx::new(cx) };
        let eval = inst.evaluate(EvaluateCx::from_backend(&cx_backend));
        // SAFETY: `out_result` is writable.
        unsafe { *out_result = evaluation_to_raw(eval) };
    }));
}

unsafe extern "C" fn trampoline_update<P: LayerPlugin>(
    _user_data: *mut c_void,
    instance: *mut c_void,
    cx: *mut sys::mln_plugin_update_cx,
) {
    if instance.is_null() || cx.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `instance` and `cx` are valid for this call.
        let inst = unsafe { &mut *instance.cast::<P::Instance>() };
        let ro = unsafe { CUpdateCxRo::new(cx) };
        let mut rw = CUpdateCxRw { ptr: cx };
        let mut update_cx = UpdateCx::from_backends(&ro, &mut rw);
        inst.update(&mut update_cx);
    }));
}

unsafe extern "C" fn trampoline_create_tile_resources<P: LayerPlugin>(
    _user_data: *mut c_void,
    instance: *mut c_void,
    cx: *mut sys::mln_plugin_tile_cx,
    previous_tile_resources: *mut c_void,
    out_tile_resources: *mut *mut c_void,
) -> sys::mln_status {
    if instance.is_null() || cx.is_null() || out_tile_resources.is_null() {
        return sys::MLN_STATUS_INVALID_ARGUMENT;
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `instance`, `cx`, and optional `previous_tile_resources` are valid.
        let inst = unsafe { &mut *instance.cast::<P::Instance>() };
        let eval = CEvaluatedLayer { ptr: unsafe { sys::mln_plugin_tile_cx_evaluated(cx) } };
        let variant = projection_variant_from_raw(unsafe { sys::mln_plugin_tile_cx_projection_variant(cx) });
        let frame = unsafe { CFrame::new(sys::mln_plugin_tile_cx_frame(cx)) };
        let tile = unsafe { CTile::new(sys::mln_plugin_tile_cx_tile(cx)) };
        let mut res = CResources { ptr: unsafe { sys::mln_plugin_tile_cx_resources(cx) } };
        let paint_resources = CTilePaintResources { ptr: cx };
        let mut tile_cx = TileCx::new(
            EvaluatedLayer::from_backend(&eval),
            variant,
            Frame::from_backend(&frame),
            Tile::from_backend(&tile),
            &mut res,
            &paint_resources,
        );
        let prev = if previous_tile_resources.is_null() {
            None
        } else {
            let slot = unsafe { &mut *previous_tile_resources.cast::<AnyTileResources>() };
            slot.0.downcast_mut::<<P::Instance as LayerInstance>::TileResources>()
        };
        inst.create_tile_resources(&mut tile_cx, prev)
    }));
    match result {
        Ok(Ok(Some(res))) => {
            let boxed = Box::new(AnyTileResources(Box::new(res)));
            // SAFETY: `out_tile_resources` is writable.
            unsafe { *out_tile_resources = Box::into_raw(boxed).cast::<c_void>() };
            sys::MLN_STATUS_OK
        }
        Ok(Ok(None)) => {
            // SAFETY: `out_tile_resources` is writable.
            unsafe { *out_tile_resources = core::ptr::null_mut() };
            sys::MLN_STATUS_OK
        }
        Ok(Err(err)) => status_to_raw(err.status),
        Err(_) => sys::MLN_STATUS_NATIVE_ERROR,
    }
}

unsafe extern "C" fn trampoline_destroy_tile_resources(_user_data: *mut c_void, tile_resources: *mut c_void) {
    if tile_resources.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `tile_resources` was created by `Box::into_raw` in `trampoline_create_tile_resources`.
        drop(unsafe { Box::from_raw(tile_resources.cast::<AnyTileResources>()) });
    }));
}

unsafe extern "C" fn trampoline_prepare<P: LayerPlugin>(
    _user_data: *mut c_void,
    instance: *mut c_void,
    cx: *mut sys::mln_plugin_prepare_cx,
    draws: *mut sys::mln_plugin_draws,
) {
    if instance.is_null() || cx.is_null() || draws.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `instance`, `cx`, and `draws` are valid for `prepare`.
        let inst = unsafe { &mut *instance.cast::<P::Instance>() };
        let eval = CEvaluatedLayer { ptr: unsafe { sys::mln_plugin_prepare_cx_evaluated(cx) } };
        let frame = unsafe { CFrame::new(sys::mln_plugin_prepare_cx_frame(cx)) };
        let variant = projection_variant_from_raw(unsafe { sys::mln_plugin_prepare_cx_projection_variant(cx) });
        let ro = unsafe { CPrepareCxRo::new(cx) };
        let mut rw = unsafe { CPrepareCxRw::new(cx) };
        let mut prep_cx = PrepareCx::<<P::Instance as LayerInstance>::TileResources>::new(
            EvaluatedLayer::from_backend(&eval),
            Frame::from_backend(&frame),
            variant,
            &ro,
            &mut rw,
        );
        let mut draws_backend = CDraws::new(draws);
        let mut draws_cx = Draws::from_backend(&mut draws_backend);
        inst.prepare(&mut prep_cx, &mut draws_cx);
    }));
}

unsafe extern "C" fn trampoline_build_tile_geometry<P: LayerPlugin>(
    user_data: *mut c_void,
    cx: *mut sys::mln_plugin_tile_build_cx,
    out_geometry: *mut sys::mln_plugin_tile_geometry_builder,
) -> sys::mln_status {
    if user_data.is_null() || cx.is_null() || out_geometry.is_null() {
        return sys::MLN_STATUS_INVALID_ARGUMENT;
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `user_data` points to `P` (Sync); `cx` and `out_geometry` are valid for this call.
        let plugin = unsafe { &*user_data.cast::<P>() };
        let mut cx_backend = unsafe { CTileBuildCx::new(cx) };
        let mut out_backend = CTileGeometryBuilder { ptr: out_geometry };
        let mut build_cx = TileBuildCx::from_backend(&mut cx_backend);
        let mut builder = TileGeometryBuilder::from_backend(&mut out_backend);
        plugin.build_tile_geometry(&mut build_cx, &mut builder)
    }));
    match result {
        Ok(Ok(())) => sys::MLN_STATUS_OK,
        Ok(Err(err)) => status_to_raw(err.status),
        Err(_) => sys::MLN_STATUS_NATIVE_ERROR,
    }
}

unsafe extern "C" fn trampoline_decode_resource<P: LayerPlugin>(
    user_data: *mut c_void,
    cx: *const sys::mln_plugin_resource_decode_cx,
    out: *mut sys::mln_plugin_resource_builder,
) -> sys::mln_status {
    if user_data.is_null() || cx.is_null() || out.is_null() {
        return sys::MLN_STATUS_INVALID_ARGUMENT;
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `user_data` points to `P` (Sync); `cx` and `out` are valid for this call.
        let plugin = unsafe { &*user_data.cast::<P>() };
        let cx_backend = CResourceDecodeCx { ptr: cx };
        let mut out_backend = CResourceBuilder { ptr: out };
        let api_cx = ResourceDecodeCx::from_backend(&cx_backend);
        let mut api_out = ResourceBuilder::from_backend(&mut out_backend);
        plugin.decode_resource(&api_cx, &mut api_out)
    }));
    match result {
        Ok(Ok(())) => sys::MLN_STATUS_OK,
        Ok(Err(err)) => status_to_raw(err.status),
        Err(_) => sys::MLN_STATUS_NATIVE_ERROR,
    }
}

unsafe extern "C" fn trampoline_query_radius<P: LayerPlugin>(
    user_data: *mut c_void,
    geometry: *const sys::mln_plugin_tile_geometry,
    evaluated: *const sys::mln_plugin_evaluated_layer,
) -> f32 {
    if user_data.is_null() || geometry.is_null() || evaluated.is_null() {
        return 0.0;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `user_data` points to `P`; `geometry` and `evaluated` are valid.
        let plugin = unsafe { &*user_data.cast::<P>() };
        let geom = CTileGeometry { ptr: geometry };
        let eval = CEvaluatedLayer { ptr: evaluated };
        plugin.query_radius(TileGeometry::from_backend(&geom), EvaluatedLayer::from_backend(&eval))
    }))
    .unwrap_or(0.0)
}

unsafe extern "C" fn trampoline_hit<P: LayerPlugin>(
    _user_data: *mut c_void,
    instance: *mut c_void,
    cx: *const sys::mln_plugin_hit_cx,
    out_distance: *mut f64,
) -> sys::mln_plugin_hit {
    if instance.is_null() || cx.is_null() {
        return sys::MLN_PLUGIN_HIT_MISS;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `instance` and `cx` are valid for `hit`.
        let inst = unsafe { &*instance.cast::<P::Instance>() };
        let cx_backend = unsafe { CHitCx::new(cx) };
        match inst.hit(HitCx::from_backend(&cx_backend)) {
            Hit::Miss => sys::MLN_PLUGIN_HIT_MISS,
            Hit::InPlace => sys::MLN_PLUGIN_HIT_IN_PLACE,
            Hit::AtDistance(d) => {
                if !out_distance.is_null() {
                    // SAFETY: `out_distance` is writable.
                    unsafe { *out_distance = d };
                }
                sys::MLN_PLUGIN_HIT_AT_DISTANCE
            }
        }
    }))
    .unwrap_or(sys::MLN_PLUGIN_HIT_MISS)
}

unsafe extern "C" fn trampoline_hit_frame<P: LayerPlugin>(
    _user_data: *mut c_void,
    instance: *mut c_void,
    cx: *mut sys::mln_plugin_frame_query_cx,
) {
    if instance.is_null() || cx.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `instance` and `cx` are valid for `hit_frame`.
        let inst = unsafe { &*instance.cast::<P::Instance>() };
        let ro = unsafe { CFrameQueryCxRo::new(cx) };
        let mut rw = CFrameQueryCxRw { ptr: cx };
        let mut fq_cx = FrameQueryCx::from_backends(&ro, &mut rw);
        inst.hit_frame(&mut fq_cx);
    }));
}

unsafe extern "C" fn trampoline_tile_fade_ns<P: LayerPlugin>(
    user_data: *mut c_void,
    evaluated: *const sys::mln_plugin_evaluated_layer,
) -> u64 {
    if user_data.is_null() || evaluated.is_null() {
        return 0;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `user_data` points to `P`; `evaluated` is valid.
        let plugin = unsafe { &*user_data.cast::<P>() };
        let eval = CEvaluatedLayer { ptr: evaluated };
        plugin.tile_fade_ns(EvaluatedLayer::from_backend(&eval))
    }))
    .unwrap_or(0)
}

unsafe extern "C" fn trampoline_lend<P: LayerPlugin>(
    _user_data: *mut c_void,
    instance: *mut c_void,
    params: *const sys::mln_plugin_lend_parameters,
) {
    if instance.is_null() || params.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `instance` and `params` are valid for `lend`.
        let inst = unsafe { &mut *instance.cast::<P::Instance>() };
        let raw = unsafe { &*params };
        let Ok((at, stage)) = lend_stage_from_raw(raw) else {
            return;
        };
        let frame = lend_frame_from_raw(&raw.frame);
        let after_gpu_backend = (!raw.after_gpu.is_null()).then_some(CAfterGpuRef { ptr: raw.after_gpu });
        let after_gpu = after_gpu_backend.as_ref().map(|b| AfterGpuRef::from_backend(b));
        let lend_params = LendParameters::new(at, frame, stage, after_gpu);
        inst.lend(&lend_params);
    }));
}
