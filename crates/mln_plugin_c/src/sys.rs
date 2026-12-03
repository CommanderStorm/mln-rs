//! Raw C ABI declarations for `registry.h`, `plugin_layer.h`, and
//! `plugin_source.h`.
//!
//! Every layout and function signature here matches the headers in
//! `crates/mln_c/include/maplibre_native_c/`.

#![allow(
    non_camel_case_types,
    non_snake_case,
    dead_code,
    reason = "raw C ABI bindings match the C header names and include the full header surface"
)]

use core::ffi::{c_char, c_void};

pub type mln_status = i32;
pub type mln_map_mode = u32;
pub type mln_render_backend = u32;
pub type mln_map = u64;
pub type mln_delivery_queue = u64;
pub type mln_registry_builder = u64;
pub type mln_registry = u64;
pub type mln_tile_request = u64;
pub type mln_plugin_program = u64;
pub type mln_web_object = u32;
pub type mln_vulkan_non_dispatchable_handle = u64;

pub const MLN_HANDLE_NULL: u64 = 0;

pub const MLN_RENDER_BACKEND_METAL: mln_render_backend = 1;
pub const MLN_RENDER_BACKEND_VULKAN: mln_render_backend = 2;
pub const MLN_RENDER_BACKEND_OPEN_GL: mln_render_backend = 3;
pub const MLN_RENDER_BACKEND_WEB_GPU: mln_render_backend = 4;
pub const MLN_RENDER_BACKEND_D3D12: mln_render_backend = 5;

pub const MLN_STATUS_OK: mln_status = 0;
pub const MLN_STATUS_INVALID_ARGUMENT: mln_status = -1;
pub const MLN_STATUS_INVALID_STATE: mln_status = -2;
pub const MLN_STATUS_WRONG_THREAD: mln_status = -3;
pub const MLN_STATUS_UNSUPPORTED: mln_status = -4;
pub const MLN_STATUS_NATIVE_ERROR: mln_status = -5;
pub const MLN_STATUS_CANCELLED: mln_status = -6;
pub const MLN_STATUS_BUSY: mln_status = -7;
pub const MLN_STATUS_TARGET_LOST: mln_status = -8;
pub const MLN_STATUS_NOT_FOUND: mln_status = -10;
pub const MLN_STATUS_ALREADY_EXISTS: mln_status = -11;

pub const MLN_MAP_MODE_CONTINUOUS: mln_map_mode = 0;
pub const MLN_MAP_MODE_STATIC: mln_map_mode = 1;
pub const MLN_MAP_MODE_TILE: mln_map_mode = 2;

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_diagnostic {
    pub size: u32,
    pub message: [c_char; 4096],
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_buffer_view {
    pub data: *const c_void,
    pub size: usize,
}

impl mln_buffer_view {
    #[inline]
    #[must_use]
    pub const fn empty() -> Self {
        Self { data: core::ptr::null(), size: 0 }
    }

    #[inline]
    #[must_use]
    pub const fn from_bytes(bytes: &[u8]) -> Self {
        Self { data: bytes.as_ptr().cast(), size: bytes.len() }
    }

    #[inline]
    #[must_use]
    pub const fn from_str(text: &str) -> Self {
        Self::from_bytes(text.as_bytes())
    }
}

pub type mln_user_data_release = Option<unsafe extern "C" fn(user_data: *mut c_void)>;

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_completion_result {
    pub size: u32,
    pub status: mln_status,
    pub value_size: u32,
    pub generation: u64,
    pub render_update_generation: u64,
    pub diagnostic: mln_buffer_view,
    pub value: *const c_void,
    pub value_count: usize,
}

pub type mln_completion_callback =
    Option<unsafe extern "C" fn(user_data: *mut c_void, result: *const mln_completion_result)>;

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_completion {
    pub size: u32,
    pub callback: mln_completion_callback,
    pub user_data: *mut c_void,
    pub release_user_data: mln_user_data_release,
    pub queue: mln_delivery_queue,
}

#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct mln_canonical_tile_id {
    pub z: u32,
    pub x: u32,
    pub y: u32,
}

#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct mln_tile_id {
    pub overscaled_z: u32,
    pub wrap: i32,
    pub canonical_z: u32,
    pub canonical_x: u32,
    pub canonical_y: u32,
}

#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct mln_screen_point {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct mln_edge_insets {
    pub top: f64,
    pub left: f64,
    pub bottom: f64,
    pub right: f64,
}

#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct mln_lat_lng {
    pub latitude: f64,
    pub longitude: f64,
}

#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct mln_lat_lng_bounds {
    pub southwest: mln_lat_lng,
    pub northeast: mln_lat_lng,
}

#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct mln_logical_extent {
    pub width: u32,
    pub height: u32,
    pub scale_factor: f64,
}

#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct mln_camera {
    pub center: mln_lat_lng,
    pub center_altitude: f64,
    pub padding: mln_edge_insets,
    pub zoom: f64,
    pub bearing: f64,
    pub pitch: f64,
    pub roll: f64,
    pub field_of_view: f64,
}

#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct mln_projection_mode {
    pub axonometric: bool,
    pub x_skew: f64,
    pub y_skew: f64,
}

pub type mln_north_orientation = u32;
pub const MLN_NORTH_ORIENTATION_UP: mln_north_orientation = 0;
pub const MLN_NORTH_ORIENTATION_RIGHT: mln_north_orientation = 1;
pub const MLN_NORTH_ORIENTATION_DOWN: mln_north_orientation = 2;
pub const MLN_NORTH_ORIENTATION_LEFT: mln_north_orientation = 3;

pub type mln_constrain_mode = u32;
pub const MLN_CONSTRAIN_MODE_NONE: mln_constrain_mode = 0;
pub const MLN_CONSTRAIN_MODE_HEIGHT_ONLY: mln_constrain_mode = 1;
pub const MLN_CONSTRAIN_MODE_WIDTH_AND_HEIGHT: mln_constrain_mode = 2;
pub const MLN_CONSTRAIN_MODE_SCREEN: mln_constrain_mode = 3;

#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct mln_map_viewport {
    pub north_orientation: mln_north_orientation,
    pub constrain_mode: mln_constrain_mode,
    pub frustum_offset: mln_edge_insets,
    pub center_clamped_to_ground: bool,
    pub globe_free_bearing: bool,
}

pub type mln_projection_type = u32;
pub const MLN_PROJECTION_TYPE_MERCATOR: mln_projection_type = 0;
pub const MLN_PROJECTION_TYPE_VERTICAL_PERSPECTIVE: mln_projection_type = 1;
pub const MLN_PROJECTION_TYPE_GLOBE: mln_projection_type = 2;

#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct mln_projection_definition {
    pub from: mln_projection_type,
    pub to: mln_projection_type,
    pub transition: f64,
}

#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct mln_map_view {
    pub size: u32,
    pub camera: mln_camera,
    pub extent: mln_logical_extent,
    pub projection_mode: mln_projection_mode,
    pub viewport: mln_map_viewport,
    pub projection: mln_projection_definition,
}

#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct mln_vec4 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub w: f64,
}

#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct mln_mat4 {
    pub x: mln_vec4,
    pub y: mln_vec4,
    pub z: mln_vec4,
    pub w: mln_vec4,
}

pub type mln_clip_depth_range = u32;
pub const MLN_CLIP_DEPTH_RANGE_ZERO_TO_ONE: mln_clip_depth_range = 1;
pub const MLN_CLIP_DEPTH_RANGE_NEGATIVE_ONE_TO_ONE: mln_clip_depth_range = 2;

#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct mln_frame_projection {
    pub matrix: mln_mat4,
    pub clip_depth_range: mln_clip_depth_range,
    pub near_distance: f64,
    pub far_distance: f64,
    pub far_depth: f64,
    pub globe: bool,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_vulkan_context_descriptor {
    pub instance: *mut c_void,
    pub physical_device: *mut c_void,
    pub device: *mut c_void,
    pub graphics_queue: *mut c_void,
    pub graphics_queue_family_index: u32,
    pub get_instance_proc_addr: *mut c_void,
    pub get_device_proc_addr: *mut c_void,
}

// ---------------------------------------------------------------------------
// Opaque handles (plugin_layer.h & plugin_source.h)
// ---------------------------------------------------------------------------

macro_rules! opaque_struct {
    ($($name:ident),* $(,)?) => {
        $(
            #[repr(C)]
            #[derive(Debug)]
            pub struct $name {
                _unused: [u8; 0],
            }
        )*
    };
}

opaque_struct!(
    mln_plugin_evaluated_layer,
    mln_plugin_evaluate_cx,
    mln_plugin_update_cx,
    mln_plugin_tile_cx,
    mln_plugin_prepare_cx,
    mln_plugin_tile,
    mln_plugin_tile_geometry,
    mln_plugin_tile_build_cx,
    mln_plugin_tile_geometry_builder,
    mln_plugin_resources,
    mln_plugin_frame,
    mln_plugin_view,
    mln_plugin_draws,
    mln_plugin_draw_group,
    mln_plugin_after_gpu,
    mln_plugin_hit_cx,
    mln_plugin_frame_query_cx,
    mln_plugin_mesh,
    mln_plugin_vertex_buffer,
    mln_plugin_index_buffer,
    mln_plugin_texture,
    mln_plugin_target,
    mln_plugin_paint_attributes,
    mln_plugin_ground_heights,
);

// ---------------------------------------------------------------------------
// Value types & enums (plugin_layer.h)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct mln_plugin_color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct mln_plugin_vec2 {
    pub x: f32,
    pub y: f32,
}

#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct mln_plugin_point_i16 {
    pub x: i16,
    pub y: i16,
}

#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct mln_plugin_draw_range {
    pub first_index: u32,
    pub index_count: u32,
    pub base_vertex: i32,
    pub first_instance: u32,
    pub instance_count: u32,
}

#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct mln_plugin_projection_ubo {
    pub matrix: [f32; 16],
    pub fallback_matrix: [f32; 16],
    pub tile_mercator_coords: [f32; 4],
    pub clipping_plane: [f32; 4],
    pub projection_transition: f32,
    pub depth_offset: f32,
    pub translate: [f32; 2],
    pub anchor: [f32; 4],
    pub anchor_angles: [f32; 4],
}

pub type mln_plugin_layer_input = u32;
pub const MLN_PLUGIN_LAYER_INPUT_FRAME: mln_plugin_layer_input = 0;
pub const MLN_PLUGIN_LAYER_INPUT_VIEWPORT_TILES: mln_plugin_layer_input = 1;
pub const MLN_PLUGIN_LAYER_INPUT_GEOMETRY_TILES: mln_plugin_layer_input = 2;
pub const MLN_PLUGIN_LAYER_INPUT_RASTER_TILES: mln_plugin_layer_input = 3;
pub const MLN_PLUGIN_LAYER_INPUT_RASTER_DEM_TILES: mln_plugin_layer_input = 4;

pub type mln_plugin_render_pass_flag = u32;
pub type mln_plugin_render_pass_flags = u32;
pub const MLN_PLUGIN_RENDER_PASS_OPAQUE: mln_plugin_render_pass_flag = 1;
pub const MLN_PLUGIN_RENDER_PASS_TRANSLUCENT: mln_plugin_render_pass_flag = 2;

pub type mln_plugin_projection_variant = u32;
pub const MLN_PLUGIN_PROJECTION_VARIANT_MERCATOR: mln_plugin_projection_variant = 0;
pub const MLN_PLUGIN_PROJECTION_VARIANT_GLOBE: mln_plugin_projection_variant = 1;
pub const MLN_PLUGIN_PROJECTION_VARIANT_MERCATOR_STANDING: mln_plugin_projection_variant = 2;
pub const MLN_PLUGIN_PROJECTION_VARIANT_GLOBE_STANDING: mln_plugin_projection_variant = 3;

pub type mln_plugin_tile_change_flag = u32;
pub type mln_plugin_tile_change_flags = u32;
pub const MLN_PLUGIN_TILE_CHANGE_PAINT: mln_plugin_tile_change_flag = 1;
pub const MLN_PLUGIN_TILE_CHANGE_OPACITY: mln_plugin_tile_change_flag = 2;
pub const MLN_PLUGIN_TILE_CHANGE_DYNAMIC: mln_plugin_tile_change_flag = 4;
pub const MLN_PLUGIN_TILE_CHANGE_SORT: mln_plugin_tile_change_flag = 8;

pub type mln_plugin_alignment = u32;
pub const MLN_PLUGIN_ALIGNMENT_MAP: mln_plugin_alignment = 0;
pub const MLN_PLUGIN_ALIGNMENT_VIEWPORT: mln_plugin_alignment = 1;

pub type mln_plugin_feature_type = u32;
pub const MLN_PLUGIN_FEATURE_TYPE_UNKNOWN: mln_plugin_feature_type = 0;
pub const MLN_PLUGIN_FEATURE_TYPE_POINT: mln_plugin_feature_type = 1;
pub const MLN_PLUGIN_FEATURE_TYPE_LINE_STRING: mln_plugin_feature_type = 2;
pub const MLN_PLUGIN_FEATURE_TYPE_POLYGON: mln_plugin_feature_type = 3;

pub type mln_plugin_hit = u32;
pub const MLN_PLUGIN_HIT_MISS: mln_plugin_hit = 0;
pub const MLN_PLUGIN_HIT_IN_PLACE: mln_plugin_hit = 1;
pub const MLN_PLUGIN_HIT_AT_DISTANCE: mln_plugin_hit = 2;

pub type mln_plugin_shader_stages = u32;
pub const MLN_PLUGIN_SHADER_STAGES_VERTEX: mln_plugin_shader_stages = 1;
pub const MLN_PLUGIN_SHADER_STAGES_FRAGMENT: mln_plugin_shader_stages = 2;
pub const MLN_PLUGIN_SHADER_STAGES_BOTH: mln_plugin_shader_stages = 3;

pub type mln_plugin_projection_mode = u32;
pub const MLN_PLUGIN_PROJECTION_MODE_NONE: mln_plugin_projection_mode = 0;
pub const MLN_PLUGIN_PROJECTION_MODE_PER_DRAW: mln_plugin_projection_mode = 1;
pub const MLN_PLUGIN_PROJECTION_MODE_OWN: mln_plugin_projection_mode = 2;

pub type mln_plugin_block_member_type = u32;
pub const MLN_PLUGIN_BLOCK_MEMBER_FLOAT: mln_plugin_block_member_type = 0;
pub const MLN_PLUGIN_BLOCK_MEMBER_INT: mln_plugin_block_member_type = 1;
pub const MLN_PLUGIN_BLOCK_MEMBER_UINT: mln_plugin_block_member_type = 2;
pub const MLN_PLUGIN_BLOCK_MEMBER_VEC2: mln_plugin_block_member_type = 3;
pub const MLN_PLUGIN_BLOCK_MEMBER_VEC3: mln_plugin_block_member_type = 4;
pub const MLN_PLUGIN_BLOCK_MEMBER_VEC4: mln_plugin_block_member_type = 5;
pub const MLN_PLUGIN_BLOCK_MEMBER_MAT4: mln_plugin_block_member_type = 6;
pub const MLN_PLUGIN_BLOCK_MEMBER_VEC4_ARRAY: mln_plugin_block_member_type = 7;

pub type mln_plugin_buffer_kind = u32;
pub const MLN_PLUGIN_BUFFER_KIND_UNIFORM: mln_plugin_buffer_kind = 0;
pub const MLN_PLUGIN_BUFFER_KIND_DRAW_UNIFORM: mln_plugin_buffer_kind = 1;
pub const MLN_PLUGIN_BUFFER_KIND_STORAGE: mln_plugin_buffer_kind = 2;
pub const MLN_PLUGIN_BUFFER_KIND_VERTICES_UINT: mln_plugin_buffer_kind = 3;
pub const MLN_PLUGIN_BUFFER_KIND_VERTICES_FLOAT: mln_plugin_buffer_kind = 4;

pub type mln_plugin_variants_kind = u32;
pub const MLN_PLUGIN_VARIANTS_ALL: mln_plugin_variants_kind = 0;
pub const MLN_PLUGIN_VARIANTS_STANDING: mln_plugin_variants_kind = 1;
pub const MLN_PLUGIN_VARIANTS_PER_VERTEX: mln_plugin_variants_kind = 2;
pub const MLN_PLUGIN_VARIANTS_DEFINED: mln_plugin_variants_kind = 3;

pub type mln_plugin_attribute_format = u32;
pub const MLN_PLUGIN_ATTRIBUTE_BYTE: mln_plugin_attribute_format = 0;
pub const MLN_PLUGIN_ATTRIBUTE_BYTE2: mln_plugin_attribute_format = 1;
pub const MLN_PLUGIN_ATTRIBUTE_BYTE3: mln_plugin_attribute_format = 2;
pub const MLN_PLUGIN_ATTRIBUTE_BYTE4: mln_plugin_attribute_format = 3;
pub const MLN_PLUGIN_ATTRIBUTE_UBYTE: mln_plugin_attribute_format = 4;
pub const MLN_PLUGIN_ATTRIBUTE_UBYTE2: mln_plugin_attribute_format = 5;
pub const MLN_PLUGIN_ATTRIBUTE_UBYTE3: mln_plugin_attribute_format = 6;
pub const MLN_PLUGIN_ATTRIBUTE_UBYTE4: mln_plugin_attribute_format = 7;
pub const MLN_PLUGIN_ATTRIBUTE_SHORT: mln_plugin_attribute_format = 8;
pub const MLN_PLUGIN_ATTRIBUTE_SHORT2: mln_plugin_attribute_format = 9;
pub const MLN_PLUGIN_ATTRIBUTE_SHORT3: mln_plugin_attribute_format = 10;
pub const MLN_PLUGIN_ATTRIBUTE_SHORT4: mln_plugin_attribute_format = 11;
pub const MLN_PLUGIN_ATTRIBUTE_USHORT: mln_plugin_attribute_format = 12;
pub const MLN_PLUGIN_ATTRIBUTE_USHORT2: mln_plugin_attribute_format = 13;
pub const MLN_PLUGIN_ATTRIBUTE_USHORT3: mln_plugin_attribute_format = 14;
pub const MLN_PLUGIN_ATTRIBUTE_USHORT4: mln_plugin_attribute_format = 15;
pub const MLN_PLUGIN_ATTRIBUTE_INT: mln_plugin_attribute_format = 16;
pub const MLN_PLUGIN_ATTRIBUTE_INT2: mln_plugin_attribute_format = 17;
pub const MLN_PLUGIN_ATTRIBUTE_INT3: mln_plugin_attribute_format = 18;
pub const MLN_PLUGIN_ATTRIBUTE_INT4: mln_plugin_attribute_format = 19;
pub const MLN_PLUGIN_ATTRIBUTE_UINT: mln_plugin_attribute_format = 20;
pub const MLN_PLUGIN_ATTRIBUTE_UINT2: mln_plugin_attribute_format = 21;
pub const MLN_PLUGIN_ATTRIBUTE_UINT3: mln_plugin_attribute_format = 22;
pub const MLN_PLUGIN_ATTRIBUTE_UINT4: mln_plugin_attribute_format = 23;
pub const MLN_PLUGIN_ATTRIBUTE_FLOAT: mln_plugin_attribute_format = 24;
pub const MLN_PLUGIN_ATTRIBUTE_FLOAT2: mln_plugin_attribute_format = 25;
pub const MLN_PLUGIN_ATTRIBUTE_FLOAT3: mln_plugin_attribute_format = 26;
pub const MLN_PLUGIN_ATTRIBUTE_FLOAT4: mln_plugin_attribute_format = 27;
pub const MLN_PLUGIN_ATTRIBUTE_UBYTE4_NORMALIZED: mln_plugin_attribute_format = 28;

pub type mln_plugin_texture_read = u32;
pub const MLN_PLUGIN_TEXTURE_READ_FILTERED: mln_plugin_texture_read = 0;
pub const MLN_PLUGIN_TEXTURE_READ_UNFILTERED: mln_plugin_texture_read = 1;
pub const MLN_PLUGIN_TEXTURE_READ_TEXELS: mln_plugin_texture_read = 2;

pub type mln_plugin_glsl_precision = u32;
pub const MLN_PLUGIN_GLSL_PRECISION_LOW: mln_plugin_glsl_precision = 0;
pub const MLN_PLUGIN_GLSL_PRECISION_MEDIUM: mln_plugin_glsl_precision = 1;
pub const MLN_PLUGIN_GLSL_PRECISION_HIGH: mln_plugin_glsl_precision = 2;

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_block_member {
    pub name: mln_buffer_view,
    pub type_: mln_plugin_block_member_type,
    pub array_length: u32,
    pub offset: u32,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_block_desc {
    pub size: u32,
    pub name: mln_buffer_view,
    pub byte_size: u32,
    pub members: *const mln_plugin_block_member,
    pub member_count: usize,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_buffer_desc {
    pub size: u32,
    pub name: mln_buffer_view,
    pub kind: mln_plugin_buffer_kind,
    pub slot: u32,
    pub stages: mln_plugin_shader_stages,
    pub variants: mln_plugin_variants_kind,
    pub variant_define: mln_buffer_view,
    pub block: *const mln_plugin_block_desc,
    pub storage_stride: u32,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_attribute_desc {
    pub size: u32,
    pub name: mln_buffer_view,
    pub format: mln_plugin_attribute_format,
    pub variants: mln_plugin_variants_kind,
    pub variant_define: mln_buffer_view,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_texture_desc {
    pub size: u32,
    pub name: mln_buffer_view,
    pub read: mln_plugin_texture_read,
    pub stages: mln_plugin_shader_stages,
    pub variants: mln_plugin_variants_kind,
    pub variant_define: mln_buffer_view,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_wgsl_source {
    pub size: u32,
    pub vertex: mln_buffer_view,
    pub fragment: mln_buffer_view,
    pub prelude: mln_buffer_view,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_msl_source {
    pub size: u32,
    pub vertex_main_function: mln_buffer_view,
    pub fragment_main_function: mln_buffer_view,
    pub source: mln_buffer_view,
    pub fast_math: bool,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_glsl_source {
    pub size: u32,
    pub vertex: mln_buffer_view,
    pub fragment: mln_buffer_view,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_glsl_es_member_precision {
    pub block_name: mln_buffer_view,
    pub precision: mln_plugin_glsl_precision,
    pub member_names: *const mln_buffer_view,
    pub member_count: usize,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_glsl_es_attribute_precision {
    pub precision: mln_plugin_glsl_precision,
    pub attribute_names: *const mln_buffer_view,
    pub attribute_count: usize,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_glsl_es_source {
    pub size: u32,
    pub vertex: mln_buffer_view,
    pub fragment: mln_buffer_view,
    pub member_precisions: *const mln_plugin_glsl_es_member_precision,
    pub member_precision_count: usize,
    pub attribute_precisions: *const mln_plugin_glsl_es_attribute_precision,
    pub attribute_precision_count: usize,
    pub highp_samplers: *const mln_buffer_view,
    pub highp_sampler_count: usize,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_program_desc {
    pub size: u32,
    pub name: mln_buffer_view,
    pub buffers: *const mln_plugin_buffer_desc,
    pub buffer_count: usize,
    pub has_paint_params: bool,
    pub paint_params_stages: mln_plugin_shader_stages,
    pub projection: mln_plugin_projection_mode,
    pub attributes: *const mln_plugin_attribute_desc,
    pub attribute_count: usize,
    pub instance_attributes: *const mln_plugin_attribute_desc,
    pub instance_attribute_count: usize,
    pub textures: *const mln_plugin_texture_desc,
    pub texture_count: usize,
    pub properties: *const mln_buffer_view,
    pub property_count: usize,
    pub wgsl: *const mln_plugin_wgsl_source,
    pub msl: *const mln_plugin_msl_source,
    pub glsl: *const mln_plugin_glsl_source,
    pub glsl_es: *const mln_plugin_glsl_es_source,
}

pub type mln_plugin_property_scope = u32;
pub const MLN_PLUGIN_PROPERTY_SCOPE_PAINT: mln_plugin_property_scope = 0;
pub const MLN_PLUGIN_PROPERTY_SCOPE_LAYOUT: mln_plugin_property_scope = 1;

pub type mln_plugin_property_type = u32;
pub const MLN_PLUGIN_PROPERTY_TYPE_FLOAT: mln_plugin_property_type = 0;
pub const MLN_PLUGIN_PROPERTY_TYPE_BOOL: mln_plugin_property_type = 1;
pub const MLN_PLUGIN_PROPERTY_TYPE_COLOR: mln_plugin_property_type = 2;
pub const MLN_PLUGIN_PROPERTY_TYPE_VEC2: mln_plugin_property_type = 3;
pub const MLN_PLUGIN_PROPERTY_TYPE_LAT_LNG: mln_plugin_property_type = 4;
pub const MLN_PLUGIN_PROPERTY_TYPE_ROTATION: mln_plugin_property_type = 5;
pub const MLN_PLUGIN_PROPERTY_TYPE_STRING: mln_plugin_property_type = 6;
pub const MLN_PLUGIN_PROPERTY_TYPE_ENUM: mln_plugin_property_type = 7;

pub type mln_plugin_property_flag = u32;
pub type mln_plugin_property_flags = u32;
pub const MLN_PLUGIN_PROPERTY_FLAG_DATA_DRIVEN: mln_plugin_property_flag = 1;
pub const MLN_PLUGIN_PROPERTY_FLAG_PAINT_LAYS_OUT: mln_plugin_property_flag = 2;

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_enum_default {
    pub variants: *const mln_buffer_view,
    pub variant_count: usize,
    pub default_index: u32,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub union mln_plugin_property_default {
    pub float_value: f32,
    pub bool_value: bool,
    pub color_value: mln_plugin_color,
    pub vec2_value: mln_plugin_vec2,
    pub lat_lng_value: mln_lat_lng,
    pub rotation_degrees: f32,
    pub string_value: mln_buffer_view,
    pub enum_value: mln_plugin_enum_default,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct mln_plugin_property_desc {
    pub size: u32,
    pub name: mln_buffer_view,
    pub scope: mln_plugin_property_scope,
    pub type_: mln_plugin_property_type,
    pub flags: mln_plugin_property_flags,
    pub attribute_name: mln_buffer_view,
    pub default_value: mln_plugin_property_default,
}

pub type mln_plugin_tile_order = u32;
pub const MLN_PLUGIN_TILE_ORDER_BY_ID: mln_plugin_tile_order = 0;
pub const MLN_PLUGIN_TILE_ORDER_BY_Y: mln_plugin_tile_order = 1;

pub type mln_plugin_terrain_mode = u32;
pub const MLN_PLUGIN_TERRAIN_FLAT: mln_plugin_terrain_mode = 0;
pub const MLN_PLUGIN_TERRAIN_STANDS: mln_plugin_terrain_mode = 1;
pub const MLN_PLUGIN_TERRAIN_STANDS_HIDING_BEHIND_GROUND: mln_plugin_terrain_mode = 2;
pub const MLN_PLUGIN_TERRAIN_DRAPES: mln_plugin_terrain_mode = 3;

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_evaluation_result {
    pub size: u32,
    pub passes: mln_plugin_render_pass_flags,
    pub has_solid_color: bool,
    pub solid_color: mln_plugin_color,
    pub drapes_by_bearing: bool,
    pub drapes_by_zoom: bool,
    pub needs_repaint: bool,
    pub has_repaint_after: bool,
    pub repaint_after_ns: u64,
}

pub type mln_plugin_layer_create_instance_fn = Option<
    unsafe extern "C" fn(
        type_user_data: *mut c_void,
        evaluated: *const mln_plugin_evaluated_layer,
        out_instance: *mut *mut c_void,
    ) -> mln_status,
>;
pub type mln_plugin_layer_destroy_instance_fn =
    Option<unsafe extern "C" fn(type_user_data: *mut c_void, instance: *mut c_void)>;
pub type mln_plugin_layer_evaluate_fn = Option<
    unsafe extern "C" fn(
        type_user_data: *mut c_void,
        instance: *mut c_void,
        cx: *const mln_plugin_evaluate_cx,
        out_eval: *mut mln_plugin_evaluation_result,
    ),
>;
pub type mln_plugin_layer_tile_fade_ns_fn =
    Option<unsafe extern "C" fn(type_user_data: *mut c_void, evaluated: *const mln_plugin_evaluated_layer) -> u64>;
pub type mln_plugin_layer_update_fn =
    Option<unsafe extern "C" fn(type_user_data: *mut c_void, instance: *mut c_void, cx: *mut mln_plugin_update_cx)>;
pub type mln_plugin_layer_create_tile_resources_fn = Option<
    unsafe extern "C" fn(
        type_user_data: *mut c_void,
        instance: *mut c_void,
        cx: *mut mln_plugin_tile_cx,
        previous_tile_resources: *mut c_void,
        out_tile_resources: *mut *mut c_void,
    ) -> mln_status,
>;
pub type mln_plugin_layer_destroy_tile_resources_fn =
    Option<unsafe extern "C" fn(type_user_data: *mut c_void, tile_resources: *mut c_void)>;
pub type mln_plugin_layer_prepare_fn = Option<
    unsafe extern "C" fn(
        type_user_data: *mut c_void,
        instance: *mut c_void,
        cx: *mut mln_plugin_prepare_cx,
        out_draws: *mut mln_plugin_draws,
    ),
>;
pub type mln_plugin_layer_build_tile_geometry_fn = Option<
    unsafe extern "C" fn(
        type_user_data: *mut c_void,
        cx: *mut mln_plugin_tile_build_cx,
        out_geometry: *mut mln_plugin_tile_geometry_builder,
    ) -> mln_status,
>;
pub type mln_plugin_layer_query_radius_fn = Option<
    unsafe extern "C" fn(
        type_user_data: *mut c_void,
        geometry: *const mln_plugin_tile_geometry,
        evaluated: *const mln_plugin_evaluated_layer,
    ) -> f32,
>;
pub type mln_plugin_layer_hit_fn = Option<
    unsafe extern "C" fn(
        type_user_data: *mut c_void,
        instance: *mut c_void,
        cx: *const mln_plugin_hit_cx,
        out_distance: *mut f64,
    ) -> mln_plugin_hit,
>;
pub type mln_plugin_layer_hit_frame_fn = Option<
    unsafe extern "C" fn(type_user_data: *mut c_void, instance: *mut c_void, cx: *mut mln_plugin_frame_query_cx),
>;

pub type mln_plugin_lend_at = u32;
pub const MLN_PLUGIN_LEND_AT_BEFORE_PASSES: mln_plugin_lend_at = 1;
pub const MLN_PLUGIN_LEND_AT_PASS: mln_plugin_lend_at = 2;

pub type mln_plugin_gpu_end = u32;
pub const MLN_PLUGIN_GPU_END_COMPLETED: mln_plugin_gpu_end = 1;
pub const MLN_PLUGIN_GPU_END_CONTEXT_LOST: mln_plugin_gpu_end = 2;

pub type mln_plugin_gpu_end_callback = Option<unsafe extern "C" fn(user_data: *mut c_void, end: mln_plugin_gpu_end)>;

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_gpu_end_handler {
    pub size: u32,
    pub callback: mln_plugin_gpu_end_callback,
    pub user_data: *mut c_void,
    pub release_user_data: mln_user_data_release,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_lend_frame {
    pub view: mln_map_view,
    pub frame_projection: mln_frame_projection,
    pub width: u32,
    pub height: u32,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_metal_encoder {
    pub command_buffer: *mut c_void,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_vulkan_encoder {
    pub context: mln_vulkan_context_descriptor,
    pub command_buffer: *mut c_void,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_d3d12_encoder {
    pub device: *mut c_void,
    pub command_list: *mut c_void,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_open_gl_encoder {
    pub web_context: mln_web_object,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_web_gpu_encoder {
    pub device: mln_web_object,
    pub encoder: mln_web_object,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub union mln_plugin_lend_encoder_data {
    pub metal: mln_plugin_metal_encoder,
    pub vulkan: mln_plugin_vulkan_encoder,
    pub open_gl: mln_plugin_open_gl_encoder,
    pub web_gpu: mln_plugin_web_gpu_encoder,
    pub d3d12: mln_plugin_d3d12_encoder,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_metal_pass {
    pub encoder: *mut c_void,
    pub command_buffer: *mut c_void,
    pub color_format: u64,
    pub depth_format: u64,
    pub stencil_format: u64,
    pub sample_count: u32,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_vulkan_pass {
    pub context: mln_vulkan_context_descriptor,
    pub command_buffer: *mut c_void,
    pub render_pass: mln_vulkan_non_dispatchable_handle,
    pub subpass: u32,
    pub sample_count: u32,
    pub color_format: u32,
    pub depth_stencil_format: u32,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_d3d12_pass {
    pub device: *mut c_void,
    pub command_list: *mut c_void,
    pub render_target_view: u64,
    pub color_format: u32,
    pub depth_stencil_view: u64,
    pub depth_stencil_format: u32,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_open_gl_pass {
    pub framebuffer: u32,
    pub web_context: mln_web_object,
    pub web_framebuffer: mln_web_object,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_web_gpu_pass {
    pub device: mln_web_object,
    pub encoder: mln_web_object,
    pub color_format: mln_buffer_view,
    pub depth_stencil_format: mln_buffer_view,
    pub sample_count: u32,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub union mln_plugin_lend_pass_data {
    pub metal: mln_plugin_metal_pass,
    pub vulkan: mln_plugin_vulkan_pass,
    pub open_gl: mln_plugin_open_gl_pass,
    pub web_gpu: mln_plugin_web_gpu_pass,
    pub d3d12: mln_plugin_d3d12_pass,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct mln_plugin_lend_before_passes {
    pub backend: mln_render_backend,
    pub encoder: mln_plugin_lend_encoder_data,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct mln_plugin_lend_pass {
    pub backend: mln_render_backend,
    pub pass: mln_plugin_lend_pass_data,
    pub layer_depth: f64,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub union mln_plugin_lend_data {
    pub before_passes: mln_plugin_lend_before_passes,
    pub pass: mln_plugin_lend_pass,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct mln_plugin_lend_parameters {
    pub size: u32,
    pub at: mln_plugin_lend_at,
    pub frame: mln_plugin_lend_frame,
    pub data: mln_plugin_lend_data,
    pub after_gpu: *const mln_plugin_after_gpu,
}

pub type mln_plugin_layer_lend_fn = Option<
    unsafe extern "C" fn(
        type_user_data: *mut c_void,
        instance: *mut c_void,
        parameters: *const mln_plugin_lend_parameters,
    ),
>;

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_layer_vtable {
    pub size: u32,
    pub create_instance: mln_plugin_layer_create_instance_fn,
    pub destroy_instance: mln_plugin_layer_destroy_instance_fn,
    pub evaluate: mln_plugin_layer_evaluate_fn,
    pub tile_fade_ns: mln_plugin_layer_tile_fade_ns_fn,
    pub update: mln_plugin_layer_update_fn,
    pub create_tile_resources: mln_plugin_layer_create_tile_resources_fn,
    pub destroy_tile_resources: mln_plugin_layer_destroy_tile_resources_fn,
    pub prepare: mln_plugin_layer_prepare_fn,
    pub build_tile_geometry: mln_plugin_layer_build_tile_geometry_fn,
    pub query_radius: mln_plugin_layer_query_radius_fn,
    pub hit: mln_plugin_layer_hit_fn,
    pub hit_frame: mln_plugin_layer_hit_frame_fn,
    pub lend: mln_plugin_layer_lend_fn,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_layer_type_desc {
    pub size: u32,
    pub name: mln_buffer_view,
    pub input: mln_plugin_layer_input,
    pub tile_order: mln_plugin_tile_order,
    pub terrain_mode: mln_plugin_terrain_mode,
    pub is_volume: bool,
    pub properties: *const mln_plugin_property_desc,
    pub property_count: usize,
    pub vtable: *const mln_plugin_layer_vtable,
    pub user_data: *mut c_void,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_raster_tile_info {
    pub size: u32,
    pub image_id: u64,
    pub width: u32,
    pub height: u32,
    pub pixels: mln_buffer_view,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_frame_info {
    pub size: u32,
    pub width: u32,
    pub height: u32,
    pub pixel_ratio: f32,
    pub pixel_scale: f64,
    pub pixels_to_gl_units: [f32; 2],
    pub camera_moving: bool,
    pub terrain: bool,
    pub composites_with_frame_depth: bool,
    pub drape_lit: bool,
    pub has_ground: bool,
    pub has_time_point: bool,
    pub time_point_ns: i64,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_view_info {
    pub size: u32,
    pub width: u32,
    pub height: u32,
    pub zoom: f64,
    pub integer_zoom: u8,
    pub angle_rad: f64,
    pub pitch_rad: f64,
    pub camera_to_center_distance: f64,
    pub is_globe: bool,
    pub world_wraps: bool,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_tile_transform {
    pub size: u32,
    pub translate: [f32; 2],
    pub translate_anchor: mln_plugin_alignment,
    pub near_clipped: bool,
    pub pixel_aligned: bool,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_projected_point {
    pub clip_x: f64,
    pub clip_y: f64,
    pub signed_distance_from_camera: f64,
    pub occluded: bool,
}

pub type mln_plugin_color_mode_kind = u32;
pub const MLN_PLUGIN_COLOR_MODE_ALPHA_BLENDED: mln_plugin_color_mode_kind = 0;
pub const MLN_PLUGIN_COLOR_MODE_UNBLENDED: mln_plugin_color_mode_kind = 1;
pub const MLN_PLUGIN_COLOR_MODE_ADDITIVE: mln_plugin_color_mode_kind = 2;
pub const MLN_PLUGIN_COLOR_MODE_DISABLED: mln_plugin_color_mode_kind = 3;
pub const MLN_PLUGIN_COLOR_MODE_CUSTOM: mln_plugin_color_mode_kind = 4;

pub type mln_plugin_blend_equation = u32;
pub const MLN_PLUGIN_BLEND_EQUATION_REPLACE: mln_plugin_blend_equation = 0;
pub const MLN_PLUGIN_BLEND_EQUATION_ADD: mln_plugin_blend_equation = 1;
pub const MLN_PLUGIN_BLEND_EQUATION_SUBTRACT: mln_plugin_blend_equation = 2;
pub const MLN_PLUGIN_BLEND_EQUATION_REVERSE_SUBTRACT: mln_plugin_blend_equation = 3;

pub type mln_plugin_blend_factor = u32;
pub const MLN_PLUGIN_BLEND_FACTOR_ZERO: mln_plugin_blend_factor = 0;
pub const MLN_PLUGIN_BLEND_FACTOR_ONE: mln_plugin_blend_factor = 1;
pub const MLN_PLUGIN_BLEND_FACTOR_SRC_COLOR: mln_plugin_blend_factor = 2;
pub const MLN_PLUGIN_BLEND_FACTOR_ONE_MINUS_SRC_COLOR: mln_plugin_blend_factor = 3;
pub const MLN_PLUGIN_BLEND_FACTOR_SRC_ALPHA: mln_plugin_blend_factor = 4;
pub const MLN_PLUGIN_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA: mln_plugin_blend_factor = 5;
pub const MLN_PLUGIN_BLEND_FACTOR_DST_ALPHA: mln_plugin_blend_factor = 6;
pub const MLN_PLUGIN_BLEND_FACTOR_ONE_MINUS_DST_ALPHA: mln_plugin_blend_factor = 7;
pub const MLN_PLUGIN_BLEND_FACTOR_DST_COLOR: mln_plugin_blend_factor = 8;
pub const MLN_PLUGIN_BLEND_FACTOR_ONE_MINUS_DST_COLOR: mln_plugin_blend_factor = 9;
pub const MLN_PLUGIN_BLEND_FACTOR_SRC_ALPHA_SATURATE: mln_plugin_blend_factor = 10;
pub const MLN_PLUGIN_BLEND_FACTOR_CONSTANT_COLOR: mln_plugin_blend_factor = 11;
pub const MLN_PLUGIN_BLEND_FACTOR_ONE_MINUS_CONSTANT_COLOR: mln_plugin_blend_factor = 12;
pub const MLN_PLUGIN_BLEND_FACTOR_CONSTANT_ALPHA: mln_plugin_blend_factor = 13;
pub const MLN_PLUGIN_BLEND_FACTOR_ONE_MINUS_CONSTANT_ALPHA: mln_plugin_blend_factor = 14;

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_color_mode {
    pub kind: mln_plugin_color_mode_kind,
    pub equation: mln_plugin_blend_equation,
    pub src_factor: mln_plugin_blend_factor,
    pub dst_factor: mln_plugin_blend_factor,
    pub blend_color: mln_plugin_color,
    pub mask_r: bool,
    pub mask_g: bool,
    pub mask_b: bool,
    pub mask_a: bool,
}

pub type mln_plugin_cull_face_side = u32;
pub const MLN_PLUGIN_CULL_FACE_BACK: mln_plugin_cull_face_side = 0;
pub const MLN_PLUGIN_CULL_FACE_FRONT: mln_plugin_cull_face_side = 1;
pub const MLN_PLUGIN_CULL_FACE_FRONT_AND_BACK: mln_plugin_cull_face_side = 2;

pub type mln_plugin_cull_face_winding = u32;
pub const MLN_PLUGIN_CULL_FACE_WINDING_CCW: mln_plugin_cull_face_winding = 0;
pub const MLN_PLUGIN_CULL_FACE_WINDING_CW: mln_plugin_cull_face_winding = 1;

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_cull_face_mode {
    pub enabled: bool,
    pub side: mln_plugin_cull_face_side,
    pub winding: mln_plugin_cull_face_winding,
}

pub type mln_plugin_draw_mode_type = u32;
pub const MLN_PLUGIN_DRAW_MODE_TRIANGLES: mln_plugin_draw_mode_type = 0;
pub const MLN_PLUGIN_DRAW_MODE_TRIANGLE_STRIP: mln_plugin_draw_mode_type = 1;
pub const MLN_PLUGIN_DRAW_MODE_TRIANGLE_FAN: mln_plugin_draw_mode_type = 2;
pub const MLN_PLUGIN_DRAW_MODE_LINES: mln_plugin_draw_mode_type = 3;
pub const MLN_PLUGIN_DRAW_MODE_LINE_LOOP: mln_plugin_draw_mode_type = 4;
pub const MLN_PLUGIN_DRAW_MODE_LINE_STRIP: mln_plugin_draw_mode_type = 5;
pub const MLN_PLUGIN_DRAW_MODE_POINTS: mln_plugin_draw_mode_type = 6;

pub type mln_plugin_texture_format = u32;
pub const MLN_PLUGIN_TEXTURE_FORMAT_RGBA8_UNORM: mln_plugin_texture_format = 0;
pub const MLN_PLUGIN_TEXTURE_FORMAT_R8_UNORM: mln_plugin_texture_format = 1;
pub const MLN_PLUGIN_TEXTURE_FORMAT_A8_UNORM: mln_plugin_texture_format = 2;
pub const MLN_PLUGIN_TEXTURE_FORMAT_R16_FLOAT: mln_plugin_texture_format = 3;
pub const MLN_PLUGIN_TEXTURE_FORMAT_R32_FLOAT: mln_plugin_texture_format = 4;
pub const MLN_PLUGIN_TEXTURE_FORMAT_RGBA16_FLOAT: mln_plugin_texture_format = 5;
pub const MLN_PLUGIN_TEXTURE_FORMAT_RGBA32_FLOAT: mln_plugin_texture_format = 6;

pub type mln_plugin_texture_channel_type = u32;
pub const MLN_PLUGIN_TEXTURE_CHANNEL_UNSIGNED_BYTE: mln_plugin_texture_channel_type = 0;
pub const MLN_PLUGIN_TEXTURE_CHANNEL_HALF_FLOAT: mln_plugin_texture_channel_type = 1;
pub const MLN_PLUGIN_TEXTURE_CHANNEL_FLOAT: mln_plugin_texture_channel_type = 2;

pub type mln_plugin_texture_filter = u32;
pub const MLN_PLUGIN_TEXTURE_FILTER_NEAREST: mln_plugin_texture_filter = 0;
pub const MLN_PLUGIN_TEXTURE_FILTER_LINEAR: mln_plugin_texture_filter = 1;

pub type mln_plugin_texture_wrap = u32;
pub const MLN_PLUGIN_TEXTURE_WRAP_CLAMP: mln_plugin_texture_wrap = 0;
pub const MLN_PLUGIN_TEXTURE_WRAP_REPEAT: mln_plugin_texture_wrap = 1;

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_sampler_state {
    pub filter: mln_plugin_texture_filter,
    pub wrap_u: mln_plugin_texture_wrap,
    pub wrap_v: mln_plugin_texture_wrap,
    pub max_anisotropy: u8,
    pub mipmapped: bool,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_vertex_attribute {
    pub name: mln_buffer_view,
    pub format: mln_plugin_attribute_format,
    pub offset: u32,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_vertex_binding {
    pub buffer: *const mln_plugin_vertex_buffer,
    pub stride: u32,
    pub first_vertex: u32,
    pub attributes: *const mln_plugin_vertex_attribute,
    pub attribute_count: usize,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_mesh_desc {
    pub size: u32,
    pub program: mln_plugin_program,
    pub projection_variant: mln_plugin_projection_variant,
    pub extra_defines: *const mln_buffer_view,
    pub extra_define_count: usize,
    pub paint_attributes: *const mln_plugin_paint_attributes,
    pub color_mode: mln_plugin_color_mode,
    pub cull_face_mode: mln_plugin_cull_face_mode,
    pub draw_mode_type: mln_plugin_draw_mode_type,
    pub draw_mode_size: f32,
    pub vertex_bindings: *const mln_plugin_vertex_binding,
    pub vertex_binding_count: usize,
    pub vertex_count: usize,
    pub instance_bindings: *const mln_plugin_vertex_binding,
    pub instance_binding_count: usize,
    pub indexes: *const mln_plugin_index_buffer,
    pub ranges: *const mln_plugin_draw_range,
    pub range_count: usize,
    pub textures: *const *const mln_plugin_texture,
    pub texture_count: usize,
}

pub type mln_plugin_depth_mode = u32;
pub const MLN_PLUGIN_DEPTH_MODE_LAYER: mln_plugin_depth_mode = 0;
pub const MLN_PLUGIN_DEPTH_MODE_OFF: mln_plugin_depth_mode = 1;
pub const MLN_PLUGIN_DEPTH_MODE_VOLUME: mln_plugin_depth_mode = 2;

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_draw_options {
    pub size: u32,
    pub order: i64,
    pub opaque: bool,
    pub depth_mode: mln_plugin_depth_mode,
    pub sub_layer: u8,
    pub depth_write: bool,
    pub clip: bool,
}

pub type mln_plugin_layer_blend = u32;
pub const MLN_PLUGIN_LAYER_BLEND_NORMAL: mln_plugin_layer_blend = 0;
pub const MLN_PLUGIN_LAYER_BLEND_MULTIPLY: mln_plugin_layer_blend = 1;
pub const MLN_PLUGIN_LAYER_BLEND_SCREEN: mln_plugin_layer_blend = 2;
pub const MLN_PLUGIN_LAYER_BLEND_OVERLAY: mln_plugin_layer_blend = 3;
pub const MLN_PLUGIN_LAYER_BLEND_DARKEN: mln_plugin_layer_blend = 4;
pub const MLN_PLUGIN_LAYER_BLEND_LIGHTEN: mln_plugin_layer_blend = 5;
pub const MLN_PLUGIN_LAYER_BLEND_COLOR_DODGE: mln_plugin_layer_blend = 6;
pub const MLN_PLUGIN_LAYER_BLEND_COLOR_BURN: mln_plugin_layer_blend = 7;
pub const MLN_PLUGIN_LAYER_BLEND_HARD_LIGHT: mln_plugin_layer_blend = 8;
pub const MLN_PLUGIN_LAYER_BLEND_SOFT_LIGHT: mln_plugin_layer_blend = 9;
pub const MLN_PLUGIN_LAYER_BLEND_DIFFERENCE: mln_plugin_layer_blend = 10;
pub const MLN_PLUGIN_LAYER_BLEND_EXCLUSION: mln_plugin_layer_blend = 11;
pub const MLN_PLUGIN_LAYER_BLEND_HUE: mln_plugin_layer_blend = 12;
pub const MLN_PLUGIN_LAYER_BLEND_SATURATION: mln_plugin_layer_blend = 13;
pub const MLN_PLUGIN_LAYER_BLEND_COLOR: mln_plugin_layer_blend = 14;
pub const MLN_PLUGIN_LAYER_BLEND_LUMINOSITY: mln_plugin_layer_blend = 15;
pub const MLN_PLUGIN_LAYER_BLEND_PLUS_LIGHTER: mln_plugin_layer_blend = 16;

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_composite {
    pub size: u32,
    pub opacity: f32,
    pub blend: mln_plugin_layer_blend,
    pub frame_depth: bool,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_hit_info {
    pub size: u32,
    pub tile_id: mln_tile_id,
    pub pixels_to_tile_units: f32,
    pub has_ground: bool,
    pub query_geometry: *const mln_plugin_point_i16,
    pub query_geometry_count: usize,
    pub screen_geometry: *const mln_screen_point,
    pub screen_geometry_count: usize,
    pub feature_ring_count: usize,
}

// ---------------------------------------------------------------------------
// Source types & callbacks (plugin_source.h)
// ---------------------------------------------------------------------------

pub type mln_plugin_source_kind = u32;
pub const MLN_PLUGIN_SOURCE_KIND_GEOMETRY: mln_plugin_source_kind = 1;
pub const MLN_PLUGIN_SOURCE_KIND_RASTER: mln_plugin_source_kind = 2;
pub const MLN_PLUGIN_SOURCE_KIND_RASTER_DEM: mln_plugin_source_kind = 3;

pub type mln_plugin_tile_scheme = u32;
pub const MLN_PLUGIN_TILE_SCHEME_XYZ: mln_plugin_tile_scheme = 0;
pub const MLN_PLUGIN_TILE_SCHEME_TMS: mln_plugin_tile_scheme = 1;

pub type mln_plugin_tile_necessity = u32;
pub const MLN_PLUGIN_TILE_NECESSITY_REQUIRED: mln_plugin_tile_necessity = 0;
pub const MLN_PLUGIN_TILE_NECESSITY_OPTIONAL: mln_plugin_tile_necessity = 1;

pub type mln_style_raster_dem_encoding = u32;
pub const MLN_STYLE_RASTER_DEM_ENCODING_MAPBOX: mln_style_raster_dem_encoding = 0;
pub const MLN_STYLE_RASTER_DEM_ENCODING_TERRARIUM: mln_style_raster_dem_encoding = 1;

pub type mln_plugin_tile_times_field = u32;
pub type mln_plugin_tile_times_fields = u32;
pub const MLN_PLUGIN_TILE_TIMES_MODIFIED: mln_plugin_tile_times_field = 1 << 0;
pub const MLN_PLUGIN_TILE_TIMES_EXPIRES: mln_plugin_tile_times_field = 1 << 1;

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_tile_times {
    pub fields: mln_plugin_tile_times_fields,
    pub modified_unix_ms: i64,
    pub expires_unix_ms: i64,
}

pub type mln_plugin_geometry_source_option_field = u32;
pub type mln_plugin_geometry_source_option_fields = u32;
pub const MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_BUFFER: mln_plugin_geometry_source_option_field = 1 << 0;
pub const MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_TOLERANCE: mln_plugin_geometry_source_option_field = 1 << 1;
pub const MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_CLIP: mln_plugin_geometry_source_option_field = 1 << 2;
pub const MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_WRAP: mln_plugin_geometry_source_option_field = 1 << 3;

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_geometry_source_options {
    pub fields: mln_plugin_geometry_source_option_fields,
    pub buffer: u32,
    pub tolerance: f64,
    pub clip: bool,
    pub wrap: bool,
}

pub type mln_plugin_raster_dem_source_option_field = u32;
pub type mln_plugin_raster_dem_source_option_fields = u32;
pub const MLN_PLUGIN_RASTER_DEM_SOURCE_OPTION_ENCODING: mln_plugin_raster_dem_source_option_field = 1 << 0;

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_raster_dem_source_options {
    pub fields: mln_plugin_raster_dem_source_option_fields,
    pub encoding: mln_style_raster_dem_encoding,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub union mln_plugin_source_kind_options {
    pub geometry: mln_plugin_geometry_source_options,
    pub raster_dem: mln_plugin_raster_dem_source_options,
}

pub type mln_plugin_source_type_option_field = u32;
pub type mln_plugin_source_type_option_fields = u32;
pub const MLN_PLUGIN_SOURCE_TYPE_OPTION_MIN_ZOOM: mln_plugin_source_type_option_field = 1 << 0;
pub const MLN_PLUGIN_SOURCE_TYPE_OPTION_MAX_ZOOM: mln_plugin_source_type_option_field = 1 << 1;
pub const MLN_PLUGIN_SOURCE_TYPE_OPTION_TILE_SIZE: mln_plugin_source_type_option_field = 1 << 2;
pub const MLN_PLUGIN_SOURCE_TYPE_OPTION_SCHEME: mln_plugin_source_type_option_field = 1 << 3;
pub const MLN_PLUGIN_SOURCE_TYPE_OPTION_BOUNDS: mln_plugin_source_type_option_field = 1 << 4;
pub const MLN_PLUGIN_SOURCE_TYPE_OPTION_ATTRIBUTION: mln_plugin_source_type_option_field = 1 << 5;
pub const MLN_PLUGIN_SOURCE_TYPE_OPTION_FETCHES_OPTIONAL: mln_plugin_source_type_option_field = 1 << 6;

#[repr(C)]
#[derive(Copy, Clone)]
pub struct mln_plugin_source_type_options {
    pub size: u32,
    pub fields: mln_plugin_source_type_option_fields,
    pub name: mln_buffer_view,
    pub kind: mln_plugin_source_kind,
    pub kind_options: mln_plugin_source_kind_options,
    pub min_zoom: f64,
    pub max_zoom: f64,
    pub tile_size: u32,
    pub scheme: mln_plugin_tile_scheme,
    pub bounds: mln_lat_lng_bounds,
    pub attribution: mln_buffer_view,
    pub fetches_optional: bool,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_tile_fetch_info {
    pub size: u32,
    pub source_id: mln_buffer_view,
    pub options_json: mln_buffer_view,
    pub tile_id: mln_canonical_tile_id,
    pub necessity: mln_plugin_tile_necessity,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_tile_cancel_info {
    pub size: u32,
    pub source_id: mln_buffer_view,
    pub options_json: mln_buffer_view,
    pub tile_id: mln_canonical_tile_id,
}

pub type mln_plugin_source_fetch_tile_callback = Option<
    unsafe extern "C" fn(user_data: *mut c_void, info: *const mln_plugin_tile_fetch_info, request: mln_tile_request),
>;

pub type mln_plugin_source_cancel_tile_callback =
    Option<unsafe extern "C" fn(user_data: *mut c_void, info: *const mln_plugin_tile_cancel_info)>;

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_source_handler {
    pub size: u32,
    pub fetch_tile: mln_plugin_source_fetch_tile_callback,
    pub cancel_tile: mln_plugin_source_cancel_tile_callback,
    pub user_data: *mut c_void,
    pub release_user_data: mln_user_data_release,
    pub queue: mln_delivery_queue,
}

pub type mln_plugin_tile_response_kind = u32;
pub const MLN_PLUGIN_TILE_RESPONSE_GEOJSON: mln_plugin_tile_response_kind = 1;
pub const MLN_PLUGIN_TILE_RESPONSE_MVT: mln_plugin_tile_response_kind = 2;
pub const MLN_PLUGIN_TILE_RESPONSE_MLT: mln_plugin_tile_response_kind = 3;
pub const MLN_PLUGIN_TILE_RESPONSE_ENCODED_IMAGE: mln_plugin_tile_response_kind = 4;
pub const MLN_PLUGIN_TILE_RESPONSE_EMPTY: mln_plugin_tile_response_kind = 5;
pub const MLN_PLUGIN_TILE_RESPONSE_MISSING: mln_plugin_tile_response_kind = 6;
pub const MLN_PLUGIN_TILE_RESPONSE_ERROR: mln_plugin_tile_response_kind = 7;

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_tile_json {
    pub json: mln_buffer_view,
    pub times: mln_plugin_tile_times,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_tile_bytes {
    pub bytes: mln_buffer_view,
    pub times: mln_plugin_tile_times,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct mln_plugin_tile_error {
    pub message: mln_buffer_view,
    pub retrying: bool,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub union mln_plugin_tile_response_data {
    pub geojson: mln_plugin_tile_json,
    pub mvt: mln_plugin_tile_bytes,
    pub mlt: mln_plugin_tile_bytes,
    pub encoded_image: mln_plugin_tile_bytes,
    pub empty: mln_plugin_tile_times,
    pub error: mln_plugin_tile_error,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct mln_plugin_tile_response {
    pub size: u32,
    pub kind: mln_plugin_tile_response_kind,
    pub data: mln_plugin_tile_response_data,
}

// ---------------------------------------------------------------------------
// Extern C functions
// ---------------------------------------------------------------------------

unsafe extern "C" {
    // registry.h
    pub fn mln_registry_builder_create(
        out_builder: *mut mln_registry_builder,
        out_diagnostic: *mut mln_diagnostic,
    ) -> mln_status;
    pub fn mln_registry_builder_release(builder: mln_registry_builder);
    pub fn mln_registry_builder_register_builtins(
        builder: mln_registry_builder,
        out_diagnostic: *mut mln_diagnostic,
    ) -> mln_status;
    pub fn mln_registry_builder_build(
        builder: mln_registry_builder,
        out_registry: *mut mln_registry,
        out_diagnostic: *mut mln_diagnostic,
    ) -> mln_status;
    pub fn mln_registry_release(registry: mln_registry);

    // plugin_layer.h: color & program
    pub fn mln_plugin_color_to_premultiplied(color: mln_plugin_color, out_rgba: *mut f32);
    pub fn mln_plugin_program_create(
        desc: *const mln_plugin_program_desc,
        out_program: *mut mln_plugin_program,
        out_diagnostic: *mut mln_diagnostic,
    ) -> mln_status;
    pub fn mln_plugin_program_release(program: mln_plugin_program);
    pub fn mln_plugin_program_texture_slot(
        program: mln_plugin_program,
        name: mln_buffer_view,
        out_slot: *mut u32,
    ) -> mln_status;
    pub fn mln_plugin_program_buffer_id(
        program: mln_plugin_program,
        name: mln_buffer_view,
        out_id: *mut u32,
    ) -> mln_status;

    // plugin_layer.h: registration
    pub fn mln_registry_builder_register_layer_type(
        builder: mln_registry_builder,
        desc: *const mln_plugin_layer_type_desc,
        out_diagnostic: *mut mln_diagnostic,
    ) -> mln_status;

    // plugin_layer.h: evaluated layer
    pub fn mln_plugin_evaluated_layer_id(
        layer: *const mln_plugin_evaluated_layer,
        out_id: *mut mln_buffer_view,
    ) -> mln_status;
    pub fn mln_plugin_evaluated_layer_paint_is_constant(
        layer: *const mln_plugin_evaluated_layer,
        paint_slot: u32,
    ) -> bool;
    pub fn mln_plugin_evaluated_layer_paint_f32(
        layer: *const mln_plugin_evaluated_layer,
        paint_slot: u32,
        out_value: *mut f32,
    ) -> mln_status;
    pub fn mln_plugin_evaluated_layer_paint_f32_constant_or(
        layer: *const mln_plugin_evaluated_layer,
        paint_slot: u32,
        fallback: f32,
        out_value: *mut f32,
    ) -> mln_status;
    pub fn mln_plugin_evaluated_layer_paint_bool(
        layer: *const mln_plugin_evaluated_layer,
        paint_slot: u32,
        out_value: *mut bool,
    ) -> mln_status;
    pub fn mln_plugin_evaluated_layer_paint_color(
        layer: *const mln_plugin_evaluated_layer,
        paint_slot: u32,
        out_value: *mut mln_plugin_color,
    ) -> mln_status;
    pub fn mln_plugin_evaluated_layer_paint_color_constant_or(
        layer: *const mln_plugin_evaluated_layer,
        paint_slot: u32,
        fallback: mln_plugin_color,
        out_value: *mut mln_plugin_color,
    ) -> mln_status;
    pub fn mln_plugin_evaluated_layer_paint_vec2(
        layer: *const mln_plugin_evaluated_layer,
        paint_slot: u32,
        out_value: *mut mln_plugin_vec2,
    ) -> mln_status;
    pub fn mln_plugin_evaluated_layer_paint_lat_lng(
        layer: *const mln_plugin_evaluated_layer,
        paint_slot: u32,
        out_value: *mut mln_lat_lng,
    ) -> mln_status;
    pub fn mln_plugin_evaluated_layer_paint_rotation(
        layer: *const mln_plugin_evaluated_layer,
        paint_slot: u32,
        out_degrees: *mut f32,
    ) -> mln_status;
    pub fn mln_plugin_evaluated_layer_paint_string(
        layer: *const mln_plugin_evaluated_layer,
        paint_slot: u32,
        out_value: *mut mln_buffer_view,
    ) -> mln_status;
    pub fn mln_plugin_evaluated_layer_paint_enum(
        layer: *const mln_plugin_evaluated_layer,
        paint_slot: u32,
        out_index: *mut u32,
    ) -> mln_status;

    // plugin_layer.h: evaluate/update/tile/prepare contexts
    pub fn mln_plugin_evaluate_cx_evaluated(cx: *const mln_plugin_evaluate_cx) -> *const mln_plugin_evaluated_layer;
    pub fn mln_plugin_evaluate_cx_time_point_ns(
        cx: *const mln_plugin_evaluate_cx,
        out_has_time: *mut bool,
        out_time_ns: *mut i64,
    ) -> mln_status;
    pub fn mln_plugin_update_cx_evaluated(cx: *const mln_plugin_update_cx) -> *const mln_plugin_evaluated_layer;
    pub fn mln_plugin_update_cx_source_max_zoom(
        cx: *const mln_plugin_update_cx,
        out_has_max_zoom: *mut bool,
        out_max_zoom: *mut u8,
    ) -> mln_status;
    pub fn mln_plugin_update_cx_tile_count(cx: *const mln_plugin_update_cx) -> usize;
    pub fn mln_plugin_update_cx_tile(cx: *const mln_plugin_update_cx, index: usize) -> *const mln_plugin_tile;
    pub fn mln_plugin_update_cx_pick_tiles(
        cx: *mut mln_plugin_update_cx,
        tiles: *const mln_tile_id,
        tile_count: usize,
    ) -> mln_status;
    pub fn mln_plugin_tile_cx_evaluated(cx: *const mln_plugin_tile_cx) -> *const mln_plugin_evaluated_layer;
    pub fn mln_plugin_tile_cx_resources(cx: *mut mln_plugin_tile_cx) -> *mut mln_plugin_resources;
    pub fn mln_plugin_tile_cx_projection_variant(cx: *const mln_plugin_tile_cx) -> mln_plugin_projection_variant;
    pub fn mln_plugin_tile_cx_frame(cx: *const mln_plugin_tile_cx) -> *const mln_plugin_frame;
    pub fn mln_plugin_tile_cx_tile(cx: *const mln_plugin_tile_cx) -> *const mln_plugin_tile;
    pub fn mln_plugin_prepare_cx_evaluated(cx: *const mln_plugin_prepare_cx) -> *const mln_plugin_evaluated_layer;
    pub fn mln_plugin_prepare_cx_frame(cx: *const mln_plugin_prepare_cx) -> *const mln_plugin_frame;
    pub fn mln_plugin_prepare_cx_resources(cx: *mut mln_plugin_prepare_cx) -> *mut mln_plugin_resources;
    pub fn mln_plugin_prepare_cx_projection_variant(cx: *const mln_plugin_prepare_cx) -> mln_plugin_projection_variant;
    pub fn mln_plugin_prepare_cx_tile_count(cx: *const mln_plugin_prepare_cx) -> usize;
    pub fn mln_plugin_prepare_cx_tile(cx: *const mln_plugin_prepare_cx, index: usize) -> *const mln_plugin_tile;
    pub fn mln_plugin_prepare_cx_tile_resources(cx: *const mln_plugin_prepare_cx, tile_id: mln_tile_id) -> *mut c_void;
    pub fn mln_plugin_prepare_cx_take_tile_changes(
        cx: *mut mln_plugin_prepare_cx,
        tile_id: mln_tile_id,
    ) -> mln_plugin_tile_change_flags;
    pub fn mln_plugin_prepare_cx_picked_tile_count(cx: *const mln_plugin_prepare_cx) -> usize;
    pub fn mln_plugin_prepare_cx_picked_tile(
        cx: *const mln_plugin_prepare_cx,
        index: usize,
        out_tile_id: *mut mln_tile_id,
    ) -> mln_status;
    pub fn mln_plugin_prepare_cx_read_shared_target(
        cx: *mut mln_plugin_prepare_cx,
        name: mln_buffer_view,
    ) -> *mut mln_plugin_texture;

    // plugin_layer.h: tile & tile geometry
    pub fn mln_plugin_tile_id(tile: *const mln_plugin_tile, out_tile_id: *mut mln_tile_id) -> mln_status;
    pub fn mln_plugin_tile_draw_id(tile: *const mln_plugin_tile, out_tile_id: *mut mln_tile_id) -> mln_status;
    pub fn mln_plugin_tile_render_passes(tile: *const mln_plugin_tile) -> mln_plugin_render_pass_flags;
    pub fn mln_plugin_tile_has_data_for_pass(tile: *const mln_plugin_tile, pass: mln_plugin_render_pass_flag) -> bool;
    pub fn mln_plugin_tile_geometry_data(tile: *const mln_plugin_tile) -> *const mln_plugin_tile_geometry;
    pub fn mln_plugin_tile_geometry_vertices(
        tile: *const mln_plugin_tile,
        stream_index: usize,
    ) -> *mut mln_plugin_vertex_buffer;
    pub fn mln_plugin_tile_geometry_indexes(
        tile: *const mln_plugin_tile,
        stream_index: usize,
    ) -> *mut mln_plugin_index_buffer;
    pub fn mln_plugin_tile_paint_attributes(
        tile: *const mln_plugin_tile,
        res: *mut mln_plugin_resources,
        evaluated: *const mln_plugin_evaluated_layer,
    ) -> *mut mln_plugin_paint_attributes;
    pub fn mln_plugin_tile_raster_info(
        tile: *const mln_plugin_tile,
        out_info: *mut mln_plugin_raster_tile_info,
    ) -> mln_status;
    pub fn mln_plugin_tile_pixels_to_tile_units(tile_id: mln_tile_id, pixel_value: f32, zoom: f32) -> f32;
    pub fn mln_plugin_tile_geometry_vertex_stream_count(geometry: *const mln_plugin_tile_geometry) -> usize;
    pub fn mln_plugin_tile_geometry_vertex_count(
        geometry: *const mln_plugin_tile_geometry,
        stream_index: usize,
    ) -> usize;
    pub fn mln_plugin_tile_geometry_vertex_stride(
        geometry: *const mln_plugin_tile_geometry,
        stream_index: usize,
    ) -> u32;
    pub fn mln_plugin_tile_geometry_index_stream_count(geometry: *const mln_plugin_tile_geometry) -> usize;
    pub fn mln_plugin_tile_geometry_index_count(
        geometry: *const mln_plugin_tile_geometry,
        stream_index: usize,
    ) -> usize;
    pub fn mln_plugin_tile_geometry_draw_ranges(
        geometry: *const mln_plugin_tile_geometry,
        out_ranges: *mut *const mln_plugin_draw_range,
        out_count: *mut usize,
    ) -> mln_status;
    pub fn mln_plugin_tile_geometry_metadata(
        geometry: *const mln_plugin_tile_geometry,
        out_bytes: *mut mln_buffer_view,
    ) -> mln_status;
    pub fn mln_plugin_tile_geometry_max_elevation(geometry: *const mln_plugin_tile_geometry) -> f32;
    pub fn mln_plugin_tile_geometry_binder_interpolation_factor(
        geometry: *const mln_plugin_tile_geometry,
        layer_id: mln_buffer_view,
        paint_slot: u32,
        zoom: f32,
    ) -> f32;
    pub fn mln_plugin_tile_geometry_binder_statistics_max_f32(
        geometry: *const mln_plugin_tile_geometry,
        layer_id: mln_buffer_view,
        paint_slot: u32,
        out_has_max: *mut bool,
        out_max: *mut f32,
    ) -> mln_status;

    // plugin_layer.h: tile-worker tile_build_cx & tile_geometry_builder
    pub fn mln_plugin_tile_build_cx_tile_id(
        cx: *const mln_plugin_tile_build_cx,
        out_tile_id: *mut mln_tile_id,
    ) -> mln_status;
    pub fn mln_plugin_tile_build_cx_zoom(cx: *const mln_plugin_tile_build_cx) -> f64;
    pub fn mln_plugin_tile_build_cx_mode(cx: *const mln_plugin_tile_build_cx) -> mln_map_mode;
    pub fn mln_plugin_tile_build_cx_pixel_ratio(cx: *const mln_plugin_tile_build_cx) -> f32;
    pub fn mln_plugin_tile_build_cx_first_load(cx: *const mln_plugin_tile_build_cx) -> bool;
    pub fn mln_plugin_tile_build_cx_layer_count(cx: *const mln_plugin_tile_build_cx) -> usize;
    pub fn mln_plugin_tile_build_cx_layer(
        cx: *const mln_plugin_tile_build_cx,
        index: usize,
    ) -> *const mln_plugin_evaluated_layer;
    pub fn mln_plugin_tile_build_cx_eval_layout_f32(
        cx: *const mln_plugin_tile_build_cx,
        layer_index: usize,
        layout_slot: u32,
        for_current_feature: bool,
        out_value: *mut f32,
    ) -> mln_status;
    pub fn mln_plugin_tile_build_cx_eval_layout_bool(
        cx: *const mln_plugin_tile_build_cx,
        layer_index: usize,
        layout_slot: u32,
        for_current_feature: bool,
        out_value: *mut bool,
    ) -> mln_status;
    pub fn mln_plugin_tile_build_cx_eval_layout_color(
        cx: *const mln_plugin_tile_build_cx,
        layer_index: usize,
        layout_slot: u32,
        for_current_feature: bool,
        out_value: *mut mln_plugin_color,
    ) -> mln_status;
    pub fn mln_plugin_tile_build_cx_eval_layout_vec2(
        cx: *const mln_plugin_tile_build_cx,
        layer_index: usize,
        layout_slot: u32,
        for_current_feature: bool,
        out_value: *mut mln_plugin_vec2,
    ) -> mln_status;
    pub fn mln_plugin_tile_build_cx_eval_layout_lat_lng(
        cx: *const mln_plugin_tile_build_cx,
        layer_index: usize,
        layout_slot: u32,
        for_current_feature: bool,
        out_value: *mut mln_lat_lng,
    ) -> mln_status;
    pub fn mln_plugin_tile_build_cx_eval_layout_rotation(
        cx: *const mln_plugin_tile_build_cx,
        layer_index: usize,
        layout_slot: u32,
        for_current_feature: bool,
        out_degrees: *mut f32,
    ) -> mln_status;
    pub fn mln_plugin_tile_build_cx_eval_layout_string(
        cx: *mut mln_plugin_tile_build_cx,
        layer_index: usize,
        layout_slot: u32,
        for_current_feature: bool,
        out_value: *mut mln_buffer_view,
    ) -> mln_status;
    pub fn mln_plugin_tile_build_cx_eval_layout_enum(
        cx: *const mln_plugin_tile_build_cx,
        layer_index: usize,
        layout_slot: u32,
        for_current_feature: bool,
        out_index: *mut u32,
    ) -> mln_status;
    pub fn mln_plugin_tile_build_cx_feature_count(cx: *const mln_plugin_tile_build_cx) -> usize;
    pub fn mln_plugin_tile_build_cx_load_feature(
        cx: *mut mln_plugin_tile_build_cx,
        selected_index: usize,
        out_feature_index: *mut usize,
        out_type: *mut mln_plugin_feature_type,
        out_ring_count: *mut usize,
    ) -> mln_status;
    pub fn mln_plugin_tile_build_cx_feature_ring(
        cx: *const mln_plugin_tile_build_cx,
        ring_index: usize,
        out_points: *mut *const mln_plugin_point_i16,
        out_point_count: *mut usize,
    ) -> mln_status;
    pub fn mln_plugin_tile_build_cx_populate_binders(
        cx: *mut mln_plugin_tile_build_cx,
        vertex_count: usize,
    ) -> mln_status;
    pub fn mln_plugin_tile_build_cx_index_current_feature(cx: *mut mln_plugin_tile_build_cx) -> mln_status;
    pub fn mln_plugin_tile_geometry_builder_add_vertices(
        builder: *mut mln_plugin_tile_geometry_builder,
        bytes: mln_buffer_view,
        vertex_count: usize,
        stride: u32,
        out_stream_index: *mut usize,
    ) -> mln_status;
    pub fn mln_plugin_tile_geometry_builder_add_indexes(
        builder: *mut mln_plugin_tile_geometry_builder,
        indexes: *const u16,
        index_count: usize,
        out_stream_index: *mut usize,
    ) -> mln_status;
    pub fn mln_plugin_tile_geometry_builder_add_draw_range(
        builder: *mut mln_plugin_tile_geometry_builder,
        range: mln_plugin_draw_range,
    ) -> mln_status;
    pub fn mln_plugin_tile_geometry_builder_set_metadata(
        builder: *mut mln_plugin_tile_geometry_builder,
        bytes: mln_buffer_view,
    ) -> mln_status;
    pub fn mln_plugin_tile_geometry_builder_set_max_elevation(
        builder: *mut mln_plugin_tile_geometry_builder,
        max_elevation: f32,
    ) -> mln_status;

    // plugin_layer.h: frame & view
    pub fn mln_plugin_frame_info_get(
        frame: *const mln_plugin_frame,
        out_info: *mut mln_plugin_frame_info,
    ) -> mln_status;
    pub fn mln_plugin_frame_view(frame: *const mln_plugin_frame) -> *const mln_plugin_view;
    pub fn mln_plugin_frame_tile_projection(
        frame: *const mln_plugin_frame,
        tile_id: mln_tile_id,
        transform: *const mln_plugin_tile_transform,
        out_ubo: *mut mln_plugin_projection_ubo,
    ) -> mln_status;
    pub fn mln_plugin_frame_ground_height(frame: *const mln_plugin_frame, tile_id: mln_tile_id, x: f32, y: f32) -> f32;
    pub fn mln_plugin_frame_ground_depth_texture(frame: *const mln_plugin_frame) -> *mut mln_plugin_texture;
    pub fn mln_plugin_view_info_get(view: *const mln_plugin_view, out_info: *mut mln_plugin_view_info) -> mln_status;
    pub fn mln_plugin_view_world_from_lat_lng(
        view: *const mln_plugin_view,
        lat_lng: mln_lat_lng,
        out_x: *mut f64,
        out_y: *mut f64,
    ) -> mln_status;
    pub fn mln_plugin_view_lat_lng_near_center(
        view: *const mln_plugin_view,
        lat_lng: mln_lat_lng,
        out_lat_lng: *mut mln_lat_lng,
    ) -> mln_status;
    pub fn mln_plugin_view_ground_meters_per_world_unit_at(view: *const mln_plugin_view, lat_lng: mln_lat_lng) -> f64;
    pub fn mln_plugin_view_world_copies(
        view: *const mln_plugin_view,
        out_wraps: *mut i16,
        capacity: usize,
        out_count: *mut usize,
    ) -> mln_status;
    pub fn mln_plugin_view_project_tile_point(
        view: *const mln_plugin_view,
        tile_id: mln_tile_id,
        x: f64,
        y: f64,
        elevation_m: f64,
        out_point: *mut mln_plugin_projected_point,
    ) -> mln_status;
    pub fn mln_plugin_view_map_aligned_scale_at(
        view: *const mln_plugin_view,
        tile_id: mln_tile_id,
        x: f64,
        y: f64,
    ) -> f64;
    pub fn mln_plugin_view_globe_extrude_scale(view: *const mln_plugin_view, tile_id: mln_tile_id) -> f32;
    pub fn mln_plugin_view_tile_unit_translation(
        view: *const mln_plugin_view,
        tile_id: mln_tile_id,
        translate_x: f32,
        translate_y: f32,
        anchor: mln_plugin_alignment,
        out_x: *mut f32,
        out_y: *mut f32,
    ) -> mln_status;

    // plugin_layer.h: resources, meshes, ground heights, draws
    pub fn mln_plugin_resources_create_vertices(
        res: *mut mln_plugin_resources,
        bytes: mln_buffer_view,
        vertex_count: usize,
        stride: u32,
        out_buffer: *mut *mut mln_plugin_vertex_buffer,
    ) -> mln_status;
    pub fn mln_plugin_resources_create_dynamic_vertices(
        res: *mut mln_plugin_resources,
        bytes: mln_buffer_view,
        vertex_count: usize,
        stride: u32,
        out_buffer: *mut *mut mln_plugin_vertex_buffer,
    ) -> mln_status;
    pub fn mln_plugin_resources_update_vertices(
        res: *mut mln_plugin_resources,
        buffer: *const mln_plugin_vertex_buffer,
        bytes: mln_buffer_view,
    ) -> bool;
    pub fn mln_plugin_resources_create_indexes(
        res: *mut mln_plugin_resources,
        indexes: *const u16,
        index_count: usize,
        out_buffer: *mut *mut mln_plugin_index_buffer,
    ) -> mln_status;
    pub fn mln_plugin_resources_quad_indexes(
        res: *mut mln_plugin_resources,
        out_buffer: *mut *mut mln_plugin_index_buffer,
    ) -> mln_status;
    pub fn mln_plugin_resources_create_texture(
        res: *mut mln_plugin_resources,
        format: mln_plugin_texture_format,
        sampler: mln_plugin_sampler_state,
        out_texture: *mut *mut mln_plugin_texture,
    ) -> mln_status;
    pub fn mln_plugin_resources_write_texture(
        res: *mut mln_plugin_resources,
        texture: *const mln_plugin_texture,
        data: mln_buffer_view,
        width: u32,
        height: u32,
    ) -> mln_status;
    pub fn mln_plugin_resources_create_target(
        res: *mut mln_plugin_resources,
        width: u32,
        height: u32,
        channel_type: mln_plugin_texture_channel_type,
        clear_color: mln_plugin_color,
        out_target: *mut *mut mln_plugin_target,
    ) -> mln_status;
    pub fn mln_plugin_target_texture(target: *const mln_plugin_target) -> *mut mln_plugin_texture;
    pub fn mln_plugin_resources_create_mesh(
        res: *mut mln_plugin_resources,
        desc: *const mln_plugin_mesh_desc,
        out_mesh: *mut *mut mln_plugin_mesh,
    ) -> mln_status;
    pub fn mln_plugin_mesh_seq(mesh: *const mln_plugin_mesh) -> i64;
    pub fn mln_plugin_mesh_set_texture(
        mesh: *const mln_plugin_mesh,
        res: *mut mln_plugin_resources,
        slot: u32,
        texture: *const mln_plugin_texture,
    ) -> mln_status;
    pub fn mln_plugin_mesh_set_sampler(
        mesh: *const mln_plugin_mesh,
        res: *mut mln_plugin_resources,
        slot: u32,
        sampler: *const mln_plugin_sampler_state,
    ) -> mln_status;
    pub fn mln_plugin_mesh_set_paint(
        mesh: *const mln_plugin_mesh,
        res: *mut mln_plugin_resources,
        paint: *const mln_plugin_paint_attributes,
    ) -> mln_status;
    pub fn mln_plugin_mesh_bind_vertices(
        mesh: *const mln_plugin_mesh,
        res: *mut mln_plugin_resources,
        binding: *const mln_plugin_vertex_binding,
    ) -> mln_status;
    pub fn mln_plugin_mesh_release(mesh: *mut mln_plugin_mesh);
    pub fn mln_plugin_vertex_buffer_release(buffer: *mut mln_plugin_vertex_buffer);
    pub fn mln_plugin_index_buffer_release(buffer: *mut mln_plugin_index_buffer);
    pub fn mln_plugin_texture_release(texture: *mut mln_plugin_texture);
    pub fn mln_plugin_target_release(target: *mut mln_plugin_target);
    pub fn mln_plugin_paint_attributes_release(paint: *mut mln_plugin_paint_attributes);
    pub fn mln_plugin_ground_heights_create() -> *mut mln_plugin_ground_heights;
    pub fn mln_plugin_ground_heights_release(heights: *mut mln_plugin_ground_heights);
    pub fn mln_plugin_ground_heights_apply(
        heights: *mut mln_plugin_ground_heights,
        mesh: *const mln_plugin_mesh,
        res: *mut mln_plugin_resources,
        frame: *const mln_plugin_frame,
        tile_id: mln_tile_id,
        attribute_name: mln_buffer_view,
        centers: *const mln_plugin_point_i16,
        center_count: usize,
    ) -> mln_status;
    pub fn mln_plugin_draws_main(draws: *mut mln_plugin_draws) -> *mut mln_plugin_draw_group;
    pub fn mln_plugin_draws_target(
        draws: *mut mln_plugin_draws,
        target: *const mln_plugin_target,
    ) -> *mut mln_plugin_draw_group;
    pub fn mln_plugin_draw_group_push(
        group: *mut mln_plugin_draw_group,
        mesh: *const mln_plugin_mesh,
        options: *const mln_plugin_draw_options,
        blocks: *const mln_buffer_view,
        block_count: usize,
    ) -> mln_status;
    pub fn mln_plugin_draw_group_push_at(
        group: *mut mln_plugin_draw_group,
        mesh: *const mln_plugin_mesh,
        tile_id: mln_tile_id,
        projection: *const mln_plugin_projection_ubo,
        options: *const mln_plugin_draw_options,
        blocks: *const mln_buffer_view,
        block_count: usize,
    ) -> mln_status;
    pub fn mln_plugin_draw_group_set_block(
        group: *mut mln_plugin_draw_group,
        program: mln_plugin_program,
        buffer_name: mln_buffer_view,
        bytes: mln_buffer_view,
    ) -> mln_status;
    pub fn mln_plugin_draw_group_set_composite(
        group: *mut mln_plugin_draw_group,
        composite: *const mln_plugin_composite,
    ) -> mln_status;
    pub fn mln_plugin_draws_lend(draws: *mut mln_plugin_draws, at: mln_plugin_lend_at) -> mln_status;
    pub fn mln_plugin_after_gpu_clone(after_gpu: *const mln_plugin_after_gpu) -> *mut mln_plugin_after_gpu;
    pub fn mln_plugin_after_gpu_release(after_gpu: *mut mln_plugin_after_gpu);
    pub fn mln_plugin_after_gpu_push(
        after_gpu: *const mln_plugin_after_gpu,
        handler: *const mln_plugin_gpu_end_handler,
    ) -> mln_status;

    // plugin_layer.h: queries
    pub fn mln_plugin_hit_cx_info(cx: *const mln_plugin_hit_cx, out_info: *mut mln_plugin_hit_info) -> mln_status;
    pub fn mln_plugin_hit_cx_evaluated(cx: *const mln_plugin_hit_cx) -> *const mln_plugin_evaluated_layer;
    pub fn mln_plugin_hit_cx_view(cx: *const mln_plugin_hit_cx) -> *const mln_plugin_view;
    pub fn mln_plugin_hit_cx_feature_ring(
        cx: *const mln_plugin_hit_cx,
        ring_index: usize,
        out_points: *mut *const mln_plugin_point_i16,
        out_point_count: *mut usize,
    ) -> mln_status;
    pub fn mln_plugin_hit_cx_eval_paint_f32(
        cx: *const mln_plugin_hit_cx,
        paint_slot: u32,
        out_value: *mut f32,
    ) -> mln_status;
    pub fn mln_plugin_hit_cx_eval_paint_bool(
        cx: *const mln_plugin_hit_cx,
        paint_slot: u32,
        out_value: *mut bool,
    ) -> mln_status;
    pub fn mln_plugin_hit_cx_eval_paint_color(
        cx: *const mln_plugin_hit_cx,
        paint_slot: u32,
        out_value: *mut mln_plugin_color,
    ) -> mln_status;
    pub fn mln_plugin_hit_cx_eval_paint_vec2(
        cx: *const mln_plugin_hit_cx,
        paint_slot: u32,
        out_value: *mut mln_plugin_vec2,
    ) -> mln_status;
    pub fn mln_plugin_hit_cx_eval_paint_enum(
        cx: *const mln_plugin_hit_cx,
        paint_slot: u32,
        out_index: *mut u32,
    ) -> mln_status;
    pub fn mln_plugin_hit_cx_eval_paint_string(
        cx: *const mln_plugin_hit_cx,
        paint_slot: u32,
        out_text: *mut c_char,
        capacity: usize,
        out_length: *mut usize,
    ) -> mln_status;
    pub fn mln_plugin_hit_cx_ground_height(cx: *const mln_plugin_hit_cx, point: mln_plugin_point_i16) -> f64;
    pub fn mln_plugin_hit_cx_translated_query_geometry(
        cx: *const mln_plugin_hit_cx,
        translate_x: f32,
        translate_y: f32,
        anchor: mln_plugin_alignment,
        out_points: *mut mln_plugin_point_i16,
        capacity: usize,
        out_count: *mut usize,
    ) -> mln_status;
    pub fn mln_plugin_hit_cx_plane_geometry(
        cx: *const mln_plugin_hit_cx,
        elevation_m: f64,
        translate_x: f32,
        translate_y: f32,
        anchor: mln_plugin_alignment,
        out_points: *mut mln_plugin_point_i16,
        capacity: usize,
        out_count: *mut usize,
    ) -> mln_status;
    pub fn mln_plugin_hit_cx_viewport_point(
        cx: *const mln_plugin_hit_cx,
        x: f64,
        y: f64,
        elevation_m: f64,
        out_x: *mut f32,
        out_y: *mut f32,
    ) -> mln_status;
    pub fn mln_plugin_hit_cx_map_aligned_scale_at(cx: *const mln_plugin_hit_cx, x: f64, y: f64) -> f64;
    pub fn mln_plugin_hit_cx_pitch_scaled_size(
        cx: *const mln_plugin_hit_cx,
        size: f32,
        point: mln_plugin_point_i16,
        elevation_m: f64,
        pitch_scale: mln_plugin_alignment,
        pitch_alignment: mln_plugin_alignment,
    ) -> f32;
    pub fn mln_plugin_hit_cx_shows(cx: *const mln_plugin_hit_cx, x: f64, y: f64, elevation_m: f64) -> bool;
    pub fn mln_plugin_frame_query_cx_evaluated(
        cx: *const mln_plugin_frame_query_cx,
    ) -> *const mln_plugin_evaluated_layer;
    pub fn mln_plugin_frame_query_cx_view(cx: *const mln_plugin_frame_query_cx) -> *const mln_plugin_view;
    pub fn mln_plugin_frame_query_cx_geometry(
        cx: *const mln_plugin_frame_query_cx,
        out_points: *mut *const mln_screen_point,
        out_count: *mut usize,
    ) -> mln_status;
    pub fn mln_plugin_frame_query_cx_has_ground(cx: *const mln_plugin_frame_query_cx) -> bool;
    pub fn mln_plugin_frame_query_cx_ground_height(
        cx: *const mln_plugin_frame_query_cx,
        tile_id: mln_tile_id,
        x: f32,
        y: f32,
    ) -> f32;
    pub fn mln_plugin_frame_query_cx_ground_visibility(
        cx: *const mln_plugin_frame_query_cx,
        tile_id: mln_tile_id,
        x: f64,
        y: f64,
        elevation_m: f64,
    ) -> f64;
    pub fn mln_plugin_frame_query_cx_push_feature_json(
        cx: *mut mln_plugin_frame_query_cx,
        geojson_feature: mln_buffer_view,
    ) -> mln_status;
    pub fn mln_plugin_frame_query_cx_push_point_feature(
        cx: *mut mln_plugin_frame_query_cx,
        position: mln_lat_lng,
    ) -> mln_status;

    // plugin_source.h
    pub fn mln_registry_builder_register_source_type(
        builder: mln_registry_builder,
        options: *const mln_plugin_source_type_options,
        handler: *const mln_plugin_source_handler,
        out_diagnostic: *mut mln_diagnostic,
    ) -> mln_status;
    pub fn mln_tile_request_deliver(
        request: mln_tile_request,
        response: *const mln_plugin_tile_response,
        out_diagnostic: *mut mln_diagnostic,
    ) -> mln_status;
    pub fn mln_tile_request_release(request: mln_tile_request);
    pub fn mln_map_invalidate_source_tile(
        map: mln_map,
        source_id: mln_buffer_view,
        tile_id: mln_canonical_tile_id,
        completion: *const mln_completion,
        out_diagnostic: *mut mln_diagnostic,
    ) -> mln_status;
    pub fn mln_map_invalidate_source_region(
        map: mln_map,
        source_id: mln_buffer_view,
        bounds: mln_lat_lng_bounds,
        completion: *const mln_completion,
        out_diagnostic: *mut mln_diagnostic,
    ) -> mln_status;
    pub fn mln_map_clear_source_tiles(
        map: mln_map,
        source_id: mln_buffer_view,
        completion: *const mln_completion,
        out_diagnostic: *mut mln_diagnostic,
    ) -> mln_status;
}
