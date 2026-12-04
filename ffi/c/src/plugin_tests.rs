//! Tests for the native C plugin ABI (`plugin_layer.h` and `plugin_source.h`).

use core::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;

use parking_lot::{Condvar, Mutex};

use crate::delivery::{mln_delivery_queue_create, mln_delivery_queue_dispatch, mln_delivery_queue_release};
use crate::generated::types::{
    MLN_FRAME_DEMAND_FORCE, MLN_FRAME_DEMAND_WAIT_FOR_UPDATE, MLN_PLUGIN_ATTRIBUTE_FLOAT2, MLN_PLUGIN_ATTRIBUTE_FLOAT4,
    MLN_PLUGIN_ATTRIBUTE_SHORT2, MLN_PLUGIN_BLOCK_MEMBER_FLOAT, MLN_PLUGIN_BLOCK_MEMBER_MAT4,
    MLN_PLUGIN_BLOCK_MEMBER_VEC2, MLN_PLUGIN_BLOCK_MEMBER_VEC4, MLN_PLUGIN_BLOCK_MEMBER_VEC4_ARRAY,
    MLN_PLUGIN_BUFFER_KIND_DRAW_UNIFORM, MLN_PLUGIN_BUFFER_KIND_STORAGE, MLN_PLUGIN_BUFFER_KIND_UNIFORM,
    MLN_PLUGIN_BUFFER_KIND_VERTICES_FLOAT, MLN_PLUGIN_COLOR_MODE_UNBLENDED, MLN_PLUGIN_DEPTH_MODE_OFF,
    MLN_PLUGIN_DRAW_MODE_TRIANGLES, MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_BUFFER,
    MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_TOLERANCE, MLN_PLUGIN_GLSL_PRECISION_HIGH, MLN_PLUGIN_GPU_END_COMPLETED,
    MLN_PLUGIN_GPU_END_CONTEXT_LOST, MLN_PLUGIN_HIT_IN_PLACE, MLN_PLUGIN_LAYER_INPUT_FRAME,
    MLN_PLUGIN_LAYER_INPUT_GEOMETRY_TILES, MLN_PLUGIN_LEND_AT_BEFORE_PASSES, MLN_PLUGIN_LEND_AT_PASS,
    MLN_PLUGIN_PROJECTION_MODE_NONE, MLN_PLUGIN_PROJECTION_MODE_PER_DRAW, MLN_PLUGIN_PROJECTION_VARIANT_MERCATOR,
    MLN_PLUGIN_PROPERTY_FLAG_DATA_DRIVEN, MLN_PLUGIN_PROPERTY_SCOPE_LAYOUT, MLN_PLUGIN_PROPERTY_SCOPE_PAINT,
    MLN_PLUGIN_PROPERTY_TYPE_BOOL, MLN_PLUGIN_PROPERTY_TYPE_COLOR, MLN_PLUGIN_PROPERTY_TYPE_ENUM,
    MLN_PLUGIN_PROPERTY_TYPE_FLOAT, MLN_PLUGIN_PROPERTY_TYPE_LAT_LNG, MLN_PLUGIN_PROPERTY_TYPE_RESOURCE,
    MLN_PLUGIN_PROPERTY_TYPE_ROTATION, MLN_PLUGIN_PROPERTY_TYPE_STRING, MLN_PLUGIN_PROPERTY_TYPE_VEC2,
    MLN_PLUGIN_RENDER_PASS_OPAQUE, MLN_PLUGIN_RENDER_PASS_TRANSLUCENT, MLN_PLUGIN_RESOURCE_USE_DRAW,
    MLN_PLUGIN_RESOURCE_USE_LAYOUT, MLN_PLUGIN_SHADER_STAGES_BOTH, MLN_PLUGIN_SHADER_STAGES_FRAGMENT,
    MLN_PLUGIN_SHADER_STAGES_VERTEX, MLN_PLUGIN_SOURCE_KIND_GEOMETRY, MLN_PLUGIN_SOURCE_KIND_RASTER,
    MLN_PLUGIN_SOURCE_TYPE_OPTION_BOUNDS, MLN_PLUGIN_SOURCE_TYPE_OPTION_MAX_ZOOM,
    MLN_PLUGIN_SOURCE_TYPE_OPTION_MIN_ZOOM, MLN_PLUGIN_SOURCE_TYPE_OPTION_SCHEME,
    MLN_PLUGIN_SOURCE_TYPE_OPTION_TILE_SIZE, MLN_PLUGIN_TERRAIN_FLAT, MLN_PLUGIN_TEXTURE_CHANNEL_UNSIGNED_BYTE,
    MLN_PLUGIN_TEXTURE_READ_FILTERED, MLN_PLUGIN_TILE_ORDER_BY_ID, MLN_PLUGIN_TILE_RESPONSE_EMPTY,
    MLN_PLUGIN_TILE_RESPONSE_ENCODED_IMAGE, MLN_PLUGIN_TILE_RESPONSE_ERROR, MLN_PLUGIN_TILE_RESPONSE_GEOJSON,
    MLN_PLUGIN_TILE_RESPONSE_MISSING, MLN_PLUGIN_TILE_RESPONSE_MLT, MLN_PLUGIN_TILE_RESPONSE_MVT,
    MLN_PLUGIN_TILE_TIMES_EXPIRES, MLN_PLUGIN_TILE_TIMES_MODIFIED, MLN_PLUGIN_VARIANTS_ALL, MLN_RENDER_RESULT_RENDERED,
    MLN_RENDERED_QUERY_GEOMETRY_TYPE_POINT, MLN_STATUS_ALREADY_EXISTS, MLN_STATUS_INVALID_ARGUMENT,
    MLN_STATUS_INVALID_STATE, MLN_STATUS_NOT_FOUND, MLN_STATUS_OK, mln_buffer_view, mln_canonical_tile_id,
    mln_completion_result, mln_delivery_queue_options, mln_diagnostic, mln_lat_lng, mln_lat_lng_bounds, mln_map,
    mln_plugin_after_gpu, mln_plugin_attribute_desc, mln_plugin_block_desc, mln_plugin_block_member,
    mln_plugin_buffer_desc, mln_plugin_color, mln_plugin_color_mode, mln_plugin_cull_face_mode, mln_plugin_draw_group,
    mln_plugin_draw_options, mln_plugin_draw_range, mln_plugin_draws, mln_plugin_enum_default, mln_plugin_evaluate_cx,
    mln_plugin_evaluated_layer, mln_plugin_evaluation_result, mln_plugin_frame_query_cx,
    mln_plugin_geometry_source_options, mln_plugin_glsl_es_attribute_precision, mln_plugin_glsl_es_member_precision,
    mln_plugin_glsl_es_source, mln_plugin_glsl_source, mln_plugin_gpu_end, mln_plugin_gpu_end_handler, mln_plugin_hit,
    mln_plugin_hit_cx, mln_plugin_hit_info, mln_plugin_index_buffer, mln_plugin_layer_type_desc,
    mln_plugin_layer_vtable, mln_plugin_lend_parameters, mln_plugin_mesh, mln_plugin_mesh_desc, mln_plugin_msl_source,
    mln_plugin_paint_attributes, mln_plugin_prepare_cx, mln_plugin_program, mln_plugin_program_desc,
    mln_plugin_projection_ubo, mln_plugin_property_default, mln_plugin_property_desc, mln_plugin_resource_builder,
    mln_plugin_resource_decode_cx, mln_plugin_resource_default, mln_plugin_source_handler,
    mln_plugin_source_kind_options, mln_plugin_source_type_options, mln_plugin_target, mln_plugin_texture_desc,
    mln_plugin_tile_build_cx, mln_plugin_tile_bytes, mln_plugin_tile_cancel_info, mln_plugin_tile_cx,
    mln_plugin_tile_error, mln_plugin_tile_fetch_info, mln_plugin_tile_geometry, mln_plugin_tile_geometry_builder,
    mln_plugin_tile_json, mln_plugin_tile_response, mln_plugin_tile_response_data, mln_plugin_tile_times,
    mln_plugin_vec2, mln_plugin_vertex_attribute, mln_plugin_vertex_binding, mln_plugin_vertex_buffer,
    mln_plugin_wgsl_source, mln_registry, mln_registry_builder, mln_render_abandon_result, mln_render_session,
    mln_rendered_feature, mln_rendered_feature_query_options, mln_rendered_query_geometry,
    mln_rendered_query_geometry_data, mln_runtime, mln_runtime_options, mln_screen_point, mln_status, mln_tile_id,
    mln_tile_request,
};
use crate::handles;
use crate::map::mln_map_set_style_json;
use crate::map::tests::{create_map, options as map_options, release_map};
use crate::plugin_layer::context::{
    mln_plugin_evaluate_cx_evaluated, mln_plugin_evaluate_cx_time_point_ns, mln_plugin_evaluated_layer_paint_bool,
    mln_plugin_evaluated_layer_paint_color, mln_plugin_evaluated_layer_paint_enum,
    mln_plugin_evaluated_layer_paint_f32, mln_plugin_evaluated_layer_paint_lat_lng,
    mln_plugin_evaluated_layer_paint_rotation, mln_plugin_evaluated_layer_paint_string,
    mln_plugin_evaluated_layer_paint_vec2, mln_plugin_frame_tile_projection, mln_plugin_prepare_cx_evaluated,
    mln_plugin_prepare_cx_frame, mln_plugin_prepare_cx_projection_variant, mln_plugin_prepare_cx_resources,
    mln_plugin_prepare_cx_tile, mln_plugin_prepare_cx_tile_count, mln_plugin_prepare_cx_tile_resources,
    mln_plugin_tile_build_cx_eval_layout_enum, mln_plugin_tile_build_cx_eval_layout_f32,
    mln_plugin_tile_build_cx_eval_layout_string, mln_plugin_tile_build_cx_feature_count,
    mln_plugin_tile_build_cx_feature_ring, mln_plugin_tile_build_cx_index_current_feature,
    mln_plugin_tile_build_cx_load_feature, mln_plugin_tile_build_cx_populate_binders, mln_plugin_tile_build_cx_zoom,
    mln_plugin_tile_cx_evaluated, mln_plugin_tile_cx_projection_variant, mln_plugin_tile_cx_resources,
    mln_plugin_tile_cx_tile, mln_plugin_tile_geometry_builder_add_draw_range,
    mln_plugin_tile_geometry_builder_add_indexes, mln_plugin_tile_geometry_builder_add_vertices,
    mln_plugin_tile_geometry_builder_set_metadata, mln_plugin_tile_geometry_data, mln_plugin_tile_geometry_draw_ranges,
    mln_plugin_tile_geometry_indexes, mln_plugin_tile_geometry_metadata, mln_plugin_tile_geometry_vertex_count,
    mln_plugin_tile_geometry_vertices, mln_plugin_tile_id, mln_plugin_tile_paint_attributes,
};
use crate::plugin_layer::layer::mln_registry_builder_register_layer_type;
use crate::plugin_layer::program::{
    mln_plugin_program_buffer_id, mln_plugin_program_create, mln_plugin_program_release,
    mln_plugin_program_texture_slot,
};
use crate::plugin_layer::query::{
    mln_plugin_frame_query_cx_evaluated, mln_plugin_frame_query_cx_geometry,
    mln_plugin_frame_query_cx_push_feature_json, mln_plugin_hit_cx_eval_paint_color, mln_plugin_hit_cx_info,
};
use crate::plugin_layer::resources::{
    mln_plugin_after_gpu_clone, mln_plugin_after_gpu_push, mln_plugin_after_gpu_release, mln_plugin_draw_group_push,
    mln_plugin_draw_group_push_at, mln_plugin_draw_group_set_block, mln_plugin_draws_lend, mln_plugin_draws_main,
    mln_plugin_draws_target, mln_plugin_index_buffer_release, mln_plugin_mesh_release,
    mln_plugin_paint_attributes_release, mln_plugin_resources_create_indexes, mln_plugin_resources_create_mesh,
    mln_plugin_resources_create_target, mln_plugin_resources_create_vertices, mln_plugin_target_release,
    mln_plugin_vertex_buffer_release,
};
use crate::plugin_source::{
    mln_map_clear_source_tiles, mln_map_invalidate_source_region, mln_map_invalidate_source_tile,
    mln_registry_builder_register_source_type, mln_tile_request_deliver, mln_tile_request_release,
};
use crate::query::mln_render_session_query_rendered_features;
use crate::registry::{
    mln_registry_builder_build, mln_registry_builder_create, mln_registry_builder_register_builtins,
    mln_registry_builder_release, mln_registry_release,
};
use crate::render_session::mln_render_session_abandon;
use crate::render_session::tests::{
    attach_options, demand, offscreen_target, read_pixel, release_session, wait_for_result,
};
use crate::render_target::mln_map_attach;
use crate::runtime::mln_runtime_create;
use crate::runtime::tests::{Waiter, channel_completion, release as release_runtime};
use crate::style::mln_map_remove_style_layer;

const NO_DIAG: *mut mln_diagnostic = core::ptr::null_mut();

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn bv(s: &str) -> mln_buffer_view {
    mln_buffer_view { data: s.as_ptr().cast(), size: s.len() }
}

fn bytes_view<T>(slice: &[T]) -> mln_buffer_view {
    mln_buffer_view { data: slice.as_ptr().cast(), size: size_of_val(slice) }
}

fn zeroed<T>() -> T {
    // SAFETY: all plugin C descriptor structs are plain-old-data.
    unsafe { core::mem::zeroed() }
}

unsafe fn deliver_response(request: mln_tile_request, response: mln_plugin_tile_response) -> mln_status {
    // SAFETY: caller upholds handle validity.
    unsafe { mln_tile_request_deliver(request, &raw const response, NO_DIAG) }
}

fn tile_response_geojson(json: &str, times: mln_plugin_tile_times) -> mln_plugin_tile_response {
    mln_plugin_tile_response {
        size: size_of::<mln_plugin_tile_response>() as u32,
        kind: MLN_PLUGIN_TILE_RESPONSE_GEOJSON,
        data: mln_plugin_tile_response_data { geojson: mln_plugin_tile_json { json: bv(json), times } },
    }
}

fn tile_response_mvt(bytes: &[u8], times: mln_plugin_tile_times) -> mln_plugin_tile_response {
    mln_plugin_tile_response {
        size: size_of::<mln_plugin_tile_response>() as u32,
        kind: MLN_PLUGIN_TILE_RESPONSE_MVT,
        data: mln_plugin_tile_response_data { mvt: mln_plugin_tile_bytes { bytes: bytes_view(bytes), times } },
    }
}

fn tile_response_mlt(bytes: &[u8], times: mln_plugin_tile_times) -> mln_plugin_tile_response {
    mln_plugin_tile_response {
        size: size_of::<mln_plugin_tile_response>() as u32,
        kind: MLN_PLUGIN_TILE_RESPONSE_MLT,
        data: mln_plugin_tile_response_data { mlt: mln_plugin_tile_bytes { bytes: bytes_view(bytes), times } },
    }
}

fn tile_response_encoded_image(bytes: &[u8], times: mln_plugin_tile_times) -> mln_plugin_tile_response {
    mln_plugin_tile_response {
        size: size_of::<mln_plugin_tile_response>() as u32,
        kind: MLN_PLUGIN_TILE_RESPONSE_ENCODED_IMAGE,
        data: mln_plugin_tile_response_data {
            encoded_image: mln_plugin_tile_bytes { bytes: bytes_view(bytes), times },
        },
    }
}

fn tile_response_empty(times: mln_plugin_tile_times) -> mln_plugin_tile_response {
    mln_plugin_tile_response {
        size: size_of::<mln_plugin_tile_response>() as u32,
        kind: MLN_PLUGIN_TILE_RESPONSE_EMPTY,
        data: mln_plugin_tile_response_data { empty: times },
    }
}

fn tile_response_missing() -> mln_plugin_tile_response {
    mln_plugin_tile_response {
        size: size_of::<mln_plugin_tile_response>() as u32,
        kind: MLN_PLUGIN_TILE_RESPONSE_MISSING,
        data: zeroed(),
    }
}

fn tile_response_error(message: &str, retrying: bool) -> mln_plugin_tile_response {
    mln_plugin_tile_response {
        size: size_of::<mln_plugin_tile_response>() as u32,
        kind: MLN_PLUGIN_TILE_RESPONSE_ERROR,
        data: mln_plugin_tile_response_data { error: mln_plugin_tile_error { message: bv(message), retrying } },
    }
}

/// Renders the map's updates until the first pixel of the session's
/// `size`-pixel-wide texture is `color`, however many frames that takes: while
/// a style's transitions run, each frame is an update of its own, whether or
/// not a tile's answer has arrived.
fn render_until_pixel(session: mln_render_session, token: &mut u64, size: u32, color: [u8; 4]) {
    while read_pixel(session) != (MLN_STATUS_OK, Some((size, size, color))) {
        *token += 1;
        assert_eq!(demand(session, MLN_FRAME_DEMAND_WAIT_FOR_UPDATE, *token), MLN_STATUS_OK);
        let _ = wait_for_result(session);
    }
}

/// Counts a source type's `release_user_data` calls. Without a delivery
/// queue, a library thread makes the call once the last work of the type's
/// sources ends, which can be after the call that released the type's last
/// owner returns, so a test waits for it.
#[derive(Default)]
struct Releases {
    count: Mutex<usize>,
    changed: Condvar,
}

impl Releases {
    fn add(&self) {
        *self.count.lock() += 1;
        self.changed.notify_all();
    }

    /// Waits for the first release and returns how many there were.
    fn wait(&self) -> usize {
        let mut count = self.count.lock();
        self.changed.wait_while(&mut count, |count| *count == 0);
        *count
    }
}

fn unblended_color_mode() -> mln_plugin_color_mode {
    mln_plugin_color_mode {
        kind: MLN_PLUGIN_COLOR_MODE_UNBLENDED,
        mask_r: true,
        mask_g: true,
        mask_b: true,
        mask_a: true,
        ..zeroed()
    }
}

fn create_runtime_with_registry(registry: mln_registry) -> mln_runtime {
    let opts = mln_runtime_options { size: size_of::<mln_runtime_options>() as u32, registry, ..zeroed() };
    let mut runtime = handles::NULL;
    // SAFETY: local options and out-handle.
    assert_eq!(unsafe { mln_runtime_create(&raw const opts, &raw mut runtime, NO_DIAG) }, MLN_STATUS_OK);
    runtime
}

fn attach_offscreen(map: mln_map, width: u32, height: u32) -> mln_render_session {
    let target = offscreen_target(width, height);
    let opts = attach_options();
    let mut session = handles::NULL;
    let attached = Waiter::new();
    // SAFETY: local arguments.
    let status = unsafe {
        mln_map_attach(
            map,
            &raw const target,
            0,
            &raw const opts,
            &raw mut session,
            &raw const attached.descriptor,
            NO_DIAG,
        )
    };
    assert_eq!((status, attached.status()), (MLN_STATUS_OK, MLN_STATUS_OK));
    session
}

unsafe extern "C" fn collect_queried_features(user_data: *mut c_void, result: *const mln_completion_result) {
    // SAFETY: sender boxed by `channel_completion`, and library result.
    unsafe {
        let sender = &*user_data.cast::<mpsc::Sender<(mln_status, Vec<String>)>>();
        let result = &*result;
        let mut features = Vec::new();
        if result.status == MLN_STATUS_OK && !result.value.is_null() && result.value_count > 0 {
            let slice = core::slice::from_raw_parts(result.value.cast::<mln_rendered_feature>(), result.value_count);
            for item in slice {
                if !item.feature.data.is_null() && item.feature.size > 0 {
                    let bytes = core::slice::from_raw_parts(item.feature.data.cast::<u8>(), item.feature.size);
                    features.push(String::from_utf8_lossy(bytes).into_owned());
                }
            }
        }
        let _ = sender.send((result.status, features));
    }
}

fn query_point(session: mln_render_session, x: f64, y: f64) -> Vec<String> {
    let geom = mln_rendered_query_geometry {
        size: size_of::<mln_rendered_query_geometry>() as u32,
        type_: MLN_RENDERED_QUERY_GEOMETRY_TYPE_POINT,
        data: mln_rendered_query_geometry_data { point: mln_screen_point { x, y } },
    };
    let opts =
        mln_rendered_feature_query_options { size: size_of::<mln_rendered_feature_query_options>() as u32, ..zeroed() };
    let (completion, rx) = channel_completion::<(mln_status, Vec<String>)>(collect_queried_features);
    // SAFETY: local structs and completion.
    assert_eq!(
        unsafe {
            mln_render_session_query_rendered_features(
                session,
                &raw const geom,
                &raw const opts,
                &raw const completion,
                NO_DIAG,
            )
        },
        MLN_STATUS_OK
    );
    let (status, features) = rx.recv().unwrap();
    assert_eq!(status, MLN_STATUS_OK);
    features
}

// ---------------------------------------------------------------------------
// 1. Program validation & handle lifecycle
// ---------------------------------------------------------------------------

#[test]
fn program_validation_rejects_bad_descriptors_and_resolves_slots() {
    let color_member =
        mln_plugin_block_member { name: bv("color"), type_: MLN_PLUGIN_BLOCK_MEMBER_VEC4, offset: 0, array_length: 0 };
    let valid_block = mln_plugin_block_desc {
        size: size_of::<mln_plugin_block_desc>() as u32,
        name: bv("SolidPropsUBO"),
        byte_size: 16,
        members: &raw const color_member,
        member_count: 1,
    };
    let valid_buf = mln_plugin_buffer_desc {
        size: size_of::<mln_plugin_buffer_desc>() as u32,
        name: bv("props"),
        kind: MLN_PLUGIN_BUFFER_KIND_UNIFORM,
        slot: 0,
        stages: MLN_PLUGIN_SHADER_STAGES_FRAGMENT,
        variants: MLN_PLUGIN_VARIANTS_ALL,
        variant_define: bv(""),
        block: &raw const valid_block,
        storage_stride: 0,
    };
    let valid_attr = mln_plugin_attribute_desc {
        size: size_of::<mln_plugin_attribute_desc>() as u32,
        name: bv("pos"),
        format: MLN_PLUGIN_ATTRIBUTE_FLOAT2,
        variants: MLN_PLUGIN_VARIANTS_ALL,
        variant_define: bv(""),
    };
    let textures = [
        mln_plugin_texture_desc {
            size: size_of::<mln_plugin_texture_desc>() as u32,
            name: bv(""),
            read: MLN_PLUGIN_TEXTURE_READ_FILTERED,
            stages: MLN_PLUGIN_SHADER_STAGES_FRAGMENT,
            variants: MLN_PLUGIN_VARIANTS_ALL,
            variant_define: bv(""),
        },
        mln_plugin_texture_desc {
            size: size_of::<mln_plugin_texture_desc>() as u32,
            name: bv("sprite"),
            read: MLN_PLUGIN_TEXTURE_READ_FILTERED,
            stages: MLN_PLUGIN_SHADER_STAGES_FRAGMENT,
            variants: MLN_PLUGIN_VARIANTS_ALL,
            variant_define: bv(""),
        },
    ];
    let base_desc = mln_plugin_program_desc {
        size: size_of::<mln_plugin_program_desc>() as u32,
        name: bv("ValidationProg"),
        buffers: &raw const valid_buf,
        buffer_count: 1,
        has_paint_params: false,
        paint_params_stages: 0,
        projection: MLN_PLUGIN_PROJECTION_MODE_NONE,
        attributes: &raw const valid_attr,
        attribute_count: 1,
        instance_attributes: core::ptr::null(),
        instance_attribute_count: 0,
        textures: textures.as_ptr(),
        texture_count: textures.len(),
        properties: core::ptr::null(),
        property_count: 0,
        wgsl: core::ptr::null(),
        msl: core::ptr::null(),
        glsl: core::ptr::null(),
        glsl_es: core::ptr::null(),
    };

    let mut handle = handles::NULL;
    // SAFETY: validation tests with local descriptors.
    unsafe {
        assert_eq!(
            mln_plugin_program_create(&raw const base_desc, core::ptr::null_mut(), NO_DIAG),
            MLN_STATUS_INVALID_ARGUMENT
        );
        let bad_name = mln_plugin_program_desc { name: bv(""), ..base_desc };
        assert_eq!(
            mln_plugin_program_create(&raw const bad_name, &raw mut handle, NO_DIAG),
            MLN_STATUS_INVALID_ARGUMENT
        );

        // Non-multiple-of-16 block byte_size rejected.
        let bad_block = mln_plugin_block_desc { byte_size: 12, ..valid_block };
        let bad_block_buf = mln_plugin_buffer_desc { block: &raw const bad_block, ..valid_buf };
        let bad_block_desc = mln_plugin_program_desc { buffers: &raw const bad_block_buf, ..base_desc };
        assert_eq!(
            mln_plugin_program_create(&raw const bad_block_desc, &raw mut handle, NO_DIAG),
            MLN_STATUS_INVALID_ARGUMENT
        );

        // Zero-length VEC4_ARRAY rejected.
        let bad_arr_member = mln_plugin_block_member {
            name: bv("arr"),
            type_: MLN_PLUGIN_BLOCK_MEMBER_VEC4_ARRAY,
            offset: 0,
            array_length: 0,
        };
        let bad_arr_block = mln_plugin_block_desc { members: &raw const bad_arr_member, ..valid_block };
        let bad_arr_buf = mln_plugin_buffer_desc { block: &raw const bad_arr_block, ..valid_buf };
        let bad_arr_desc = mln_plugin_program_desc { buffers: &raw const bad_arr_buf, ..base_desc };
        assert_eq!(
            mln_plugin_program_create(&raw const bad_arr_desc, &raw mut handle, NO_DIAG),
            MLN_STATUS_INVALID_ARGUMENT
        );

        // Misaligned / gapped member offset rejected.
        let gap_members = [
            mln_plugin_block_member { name: bv("a"), type_: MLN_PLUGIN_BLOCK_MEMBER_FLOAT, offset: 0, array_length: 0 },
            mln_plugin_block_member { name: bv("b"), type_: MLN_PLUGIN_BLOCK_MEMBER_VEC2, offset: 8, array_length: 0 },
        ];
        let gap_block =
            mln_plugin_block_desc { members: gap_members.as_ptr(), member_count: gap_members.len(), ..valid_block };
        let gap_buf = mln_plugin_buffer_desc { block: &raw const gap_block, ..valid_buf };
        let gap_desc = mln_plugin_program_desc { buffers: &raw const gap_buf, ..base_desc };
        assert_eq!(
            mln_plugin_program_create(&raw const gap_desc, &raw mut handle, NO_DIAG),
            MLN_STATUS_INVALID_ARGUMENT
        );

        // Binding ID collision: DrawUniform(Stages::Both) has id 4 == FIRST_UNIFORM_ID + 0.
        let colliding_buffers = [
            valid_buf,
            mln_plugin_buffer_desc {
                name: bv("draw_both"),
                kind: MLN_PLUGIN_BUFFER_KIND_DRAW_UNIFORM,
                stages: MLN_PLUGIN_SHADER_STAGES_BOTH,
                ..valid_buf
            },
        ];
        let collide_desc = mln_plugin_program_desc {
            buffers: colliding_buffers.as_ptr(),
            buffer_count: colliding_buffers.len(),
            ..base_desc
        };
        assert_eq!(
            mln_plugin_program_create(&raw const collide_desc, &raw mut handle, NO_DIAG),
            MLN_STATUS_INVALID_ARGUMENT
        );

        // Out-of-range uniform slot (slot >= 2) and bad vertex storage stage rejected.
        let bad_slot_buf = mln_plugin_buffer_desc { slot: 2, ..valid_buf };
        let bad_slot_desc = mln_plugin_program_desc { buffers: &raw const bad_slot_buf, ..base_desc };
        assert_eq!(
            mln_plugin_program_create(&raw const bad_slot_desc, &raw mut handle, NO_DIAG),
            MLN_STATUS_INVALID_ARGUMENT
        );

        let bad_vert_buf = mln_plugin_buffer_desc {
            name: bv("verts"),
            kind: MLN_PLUGIN_BUFFER_KIND_VERTICES_FLOAT,
            slot: 0,
            stages: MLN_PLUGIN_SHADER_STAGES_FRAGMENT,
            block: core::ptr::null(),
            ..valid_buf
        };
        let bad_vert_desc = mln_plugin_program_desc { buffers: &raw const bad_vert_buf, ..base_desc };
        assert_eq!(
            mln_plugin_program_create(&raw const bad_vert_desc, &raw mut handle, NO_DIAG),
            MLN_STATUS_INVALID_ARGUMENT
        );

        // Storage buffer with non-16-byte stride rejected.
        let bad_stride_buf = mln_plugin_buffer_desc {
            name: bv("storage"),
            kind: MLN_PLUGIN_BUFFER_KIND_STORAGE,
            stages: MLN_PLUGIN_SHADER_STAGES_VERTEX,
            storage_stride: 24,
            ..valid_buf
        };
        let bad_stride_desc = mln_plugin_program_desc { buffers: &raw const bad_stride_buf, ..base_desc };
        assert_eq!(
            mln_plugin_program_create(&raw const bad_stride_desc, &raw mut handle, NO_DIAG),
            MLN_STATUS_INVALID_ARGUMENT
        );

        // GLSL ES unknown block / member / attribute / sampler rejected.
        let bad_mp_name = bv("missing_member");
        let bad_mp = mln_plugin_glsl_es_member_precision {
            block_name: bv("SolidPropsUBO"),
            precision: MLN_PLUGIN_GLSL_PRECISION_HIGH,
            member_names: &raw const bad_mp_name,
            member_count: 1,
        };
        let bad_es = mln_plugin_glsl_es_source {
            size: size_of::<mln_plugin_glsl_es_source>() as u32,
            vertex: bv("void main(){}"),
            fragment: bv("void main(){}"),
            member_precisions: &raw const bad_mp,
            member_precision_count: 1,
            attribute_precisions: core::ptr::null(),
            attribute_precision_count: 0,
            highp_samplers: core::ptr::null(),
            highp_sampler_count: 0,
        };
        let bad_es_desc = mln_plugin_program_desc { glsl_es: &raw const bad_es, ..base_desc };
        assert_eq!(
            mln_plugin_program_create(&raw const bad_es_desc, &raw mut handle, NO_DIAG),
            MLN_STATUS_INVALID_ARGUMENT
        );

        let bad_ap_name = bv("no_such_attr");
        let bad_ap = mln_plugin_glsl_es_attribute_precision {
            precision: MLN_PLUGIN_GLSL_PRECISION_HIGH,
            attribute_names: &raw const bad_ap_name,
            attribute_count: 1,
        };
        let bad_es2 = mln_plugin_glsl_es_source {
            member_precisions: core::ptr::null(),
            member_precision_count: 0,
            attribute_precisions: &raw const bad_ap,
            attribute_precision_count: 1,
            ..bad_es
        };
        let bad_es2_desc = mln_plugin_program_desc { glsl_es: &raw const bad_es2, ..base_desc };
        assert_eq!(
            mln_plugin_program_create(&raw const bad_es2_desc, &raw mut handle, NO_DIAG),
            MLN_STATUS_INVALID_ARGUMENT
        );

        let bad_hp = bv("no_such_tex");
        let bad_es3 = mln_plugin_glsl_es_source {
            member_precisions: core::ptr::null(),
            member_precision_count: 0,
            highp_samplers: &raw const bad_hp,
            highp_sampler_count: 1,
            ..bad_es
        };
        let bad_es3_desc = mln_plugin_program_desc { glsl_es: &raw const bad_es3, ..base_desc };
        assert_eq!(
            mln_plugin_program_create(&raw const bad_es3_desc, &raw mut handle, NO_DIAG),
            MLN_STATUS_INVALID_ARGUMENT
        );

        // Valid creation succeeds and resolves slots & buffer IDs.
        assert_eq!(mln_plugin_program_create(&raw const base_desc, &raw mut handle, NO_DIAG), MLN_STATUS_OK);
        assert_ne!(handle, handles::NULL);

        let mut slot = u32::MAX;
        assert_eq!(mln_plugin_program_texture_slot(handle, bv("sprite"), &raw mut slot), MLN_STATUS_OK);
        assert_eq!(slot, 1);
        assert_eq!(mln_plugin_program_texture_slot(handle, bv("missing"), &raw mut slot), MLN_STATUS_NOT_FOUND);

        let mut id = u32::MAX;
        assert_eq!(mln_plugin_program_buffer_id(handle, bv("props"), &raw mut id), MLN_STATUS_OK);
        assert_eq!(id, 5);
        assert_eq!(mln_plugin_program_buffer_id(handle, bv("missing"), &raw mut id), MLN_STATUS_NOT_FOUND);

        mln_plugin_program_release(handle);
        assert_eq!(mln_plugin_program_buffer_id(handle, bv("props"), &raw mut id), MLN_STATUS_INVALID_STATE);
    }
}

// ---------------------------------------------------------------------------
// 2. Layer & source registration validation & error atomicity
// ---------------------------------------------------------------------------

unsafe extern "C" fn dummy_create_instance(
    _ud: *mut c_void,
    _layer: *const mln_plugin_evaluated_layer,
    out: *mut *mut c_void,
) -> mln_status {
    // SAFETY: caller provides writable out pointer.
    unsafe { out.write(core::ptr::null_mut()) };
    MLN_STATUS_OK
}
unsafe extern "C" fn dummy_destroy_instance(_ud: *mut c_void, _inst: *mut c_void) {}
unsafe extern "C" fn dummy_evaluate(
    _ud: *mut c_void,
    _inst: *mut c_void,
    _cx: *const mln_plugin_evaluate_cx,
    _out: *mut mln_plugin_evaluation_result,
) {
}
unsafe extern "C" fn dummy_prepare(
    _ud: *mut c_void,
    _inst: *mut c_void,
    _cx: *mut mln_plugin_prepare_cx,
    _draws: *mut mln_plugin_draws,
) {
}

unsafe extern "C" fn dummy_decode_resource(
    _ud: *mut c_void,
    _cx: *const mln_plugin_resource_decode_cx,
    _out: *mut mln_plugin_resource_builder,
) -> mln_status {
    MLN_STATUS_OK
}

unsafe extern "C" fn dummy_source_fetch(
    _ud: *mut c_void,
    _info: *const mln_plugin_tile_fetch_info,
    request: mln_tile_request,
) {
    mln_tile_request_release(request);
}

unsafe extern "C" fn count_release_user_data(ud: *mut c_void) {
    // SAFETY: caller passes `&AtomicUsize`.
    unsafe {
        (*ud.cast::<AtomicUsize>()).fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn layer_and_source_registration_validates_and_preserves_builder_on_error() {
    let mut builder: mln_registry_builder = handles::NULL;
    let source_releases = AtomicUsize::new(0);
    // SAFETY: local handles and descriptors.
    unsafe {
        assert_eq!(mln_registry_builder_create(&raw mut builder, NO_DIAG), MLN_STATUS_OK);

        let valid_vtable = mln_plugin_layer_vtable {
            size: size_of::<mln_plugin_layer_vtable>() as u32,
            create_instance: Some(dummy_create_instance),
            destroy_instance: Some(dummy_destroy_instance),
            evaluate: Some(dummy_evaluate),
            prepare: Some(dummy_prepare),
            ..zeroed()
        };
        let valid_layer = mln_plugin_layer_type_desc {
            size: size_of::<mln_plugin_layer_type_desc>() as u32,
            name: bv("test.valid-layer"),
            input: MLN_PLUGIN_LAYER_INPUT_FRAME,
            is_volume: false,
            tile_order: MLN_PLUGIN_TILE_ORDER_BY_ID,
            terrain_mode: MLN_PLUGIN_TERRAIN_FLAT,
            properties: core::ptr::null(),
            property_count: 0,
            vtable: &raw const valid_vtable,
            user_data: core::ptr::null_mut(),
            reports_content_elevation: false,
            reads_style_images: false,
            participates_in_placement: false,
        };

        // Null vtable rejected.
        let null_vtable = mln_plugin_layer_type_desc { vtable: core::ptr::null(), ..valid_layer };
        assert_eq!(
            mln_registry_builder_register_layer_type(builder, &raw const null_vtable, NO_DIAG),
            MLN_STATUS_INVALID_ARGUMENT
        );

        // Missing required callback rejected.
        let missing_vtable = mln_plugin_layer_vtable { prepare: None, ..valid_vtable };
        let missing_cb = mln_plugin_layer_type_desc { vtable: &raw const missing_vtable, ..valid_layer };
        assert_eq!(
            mln_registry_builder_register_layer_type(builder, &raw const missing_cb, NO_DIAG),
            MLN_STATUS_INVALID_ARGUMENT
        );

        // Non-data-driven attribute_name rejected.
        let bad_attr_prop = mln_plugin_property_desc {
            size: size_of::<mln_plugin_property_desc>() as u32,
            name: bv("alpha"),
            scope: MLN_PLUGIN_PROPERTY_SCOPE_PAINT,
            type_: MLN_PLUGIN_PROPERTY_TYPE_FLOAT,
            flags: 0,
            attribute_name: bv("a_alpha"),
            default_value: mln_plugin_property_default { float_value: 1.0 },
        };
        let bad_prop_layer =
            mln_plugin_layer_type_desc { properties: &raw const bad_attr_prop, property_count: 1, ..valid_layer };
        assert_eq!(
            mln_registry_builder_register_layer_type(builder, &raw const bad_prop_layer, NO_DIAG),
            MLN_STATUS_INVALID_ARGUMENT
        );

        // Layout property with attribute_name rejected.
        let bad_layout_attr = mln_plugin_property_desc {
            scope: MLN_PLUGIN_PROPERTY_SCOPE_LAYOUT,
            flags: MLN_PLUGIN_PROPERTY_FLAG_DATA_DRIVEN,
            ..bad_attr_prop
        };
        let bad_layout_layer =
            mln_plugin_layer_type_desc { properties: &raw const bad_layout_attr, property_count: 1, ..valid_layer };
        assert_eq!(
            mln_registry_builder_register_layer_type(builder, &raw const bad_layout_layer, NO_DIAG),
            MLN_STATUS_INVALID_ARGUMENT
        );

        // Out-of-range enum default rejected.
        let variants = [bv("a"), bv("b")];
        let bad_enum_prop = mln_plugin_property_desc {
            size: size_of::<mln_plugin_property_desc>() as u32,
            name: bv("mode"),
            scope: MLN_PLUGIN_PROPERTY_SCOPE_PAINT,
            type_: MLN_PLUGIN_PROPERTY_TYPE_ENUM,
            flags: 0,
            attribute_name: bv(""),
            default_value: mln_plugin_property_default {
                enum_value: mln_plugin_enum_default {
                    variants: variants.as_ptr(),
                    variant_count: variants.len(),
                    default_index: 2,
                },
            },
        };
        let bad_enum_layer =
            mln_plugin_layer_type_desc { properties: &raw const bad_enum_prop, property_count: 1, ..valid_layer };
        assert_eq!(
            mln_registry_builder_register_layer_type(builder, &raw const bad_enum_layer, NO_DIAG),
            MLN_STATUS_INVALID_ARGUMENT
        );

        // `-transition` name collision with paint property rejected.
        let colliding_props = [
            mln_plugin_property_desc {
                size: size_of::<mln_plugin_property_desc>() as u32,
                name: bv("opacity"),
                scope: MLN_PLUGIN_PROPERTY_SCOPE_PAINT,
                type_: MLN_PLUGIN_PROPERTY_TYPE_FLOAT,
                flags: 0,
                attribute_name: bv(""),
                default_value: mln_plugin_property_default { float_value: 1.0 },
            },
            mln_plugin_property_desc {
                size: size_of::<mln_plugin_property_desc>() as u32,
                name: bv("opacity-transition"),
                scope: MLN_PLUGIN_PROPERTY_SCOPE_PAINT,
                type_: MLN_PLUGIN_PROPERTY_TYPE_FLOAT,
                flags: 0,
                attribute_name: bv(""),
                default_value: mln_plugin_property_default { float_value: 0.0 },
            },
        ];
        let colliding_layer = mln_plugin_layer_type_desc {
            properties: colliding_props.as_ptr(),
            property_count: colliding_props.len(),
            ..valid_layer
        };
        assert_eq!(
            mln_registry_builder_register_layer_type(builder, &raw const colliding_layer, NO_DIAG),
            MLN_STATUS_INVALID_ARGUMENT
        );

        // A resource property needs a geometry layer, a non-empty known use,
        // and the decode_resource callback.
        let resource_prop = |use_| mln_plugin_property_desc {
            size: size_of::<mln_plugin_property_desc>() as u32,
            name: bv("model"),
            scope: MLN_PLUGIN_PROPERTY_SCOPE_LAYOUT,
            type_: MLN_PLUGIN_PROPERTY_TYPE_RESOURCE,
            flags: MLN_PLUGIN_PROPERTY_FLAG_DATA_DRIVEN,
            attribute_name: bv(""),
            default_value: mln_plugin_property_default {
                resource_value: mln_plugin_resource_default { default_url: bv(""), use_, kind: 0 },
            },
        };
        let draw_resource = resource_prop(MLN_PLUGIN_RESOURCE_USE_DRAW);
        let empty_use = resource_prop(0);
        let unknown_use = resource_prop(99);
        let resource_vtable = mln_plugin_layer_vtable { decode_resource: Some(dummy_decode_resource), ..valid_vtable };
        let resource_layer = mln_plugin_layer_type_desc {
            name: bv("test.resource-layer"),
            input: MLN_PLUGIN_LAYER_INPUT_GEOMETRY_TILES,
            properties: &raw const draw_resource,
            property_count: 1,
            vtable: &raw const resource_vtable,
            ..valid_layer
        };
        let rejected = [
            (
                "without decode_resource",
                mln_plugin_layer_type_desc { vtable: &raw const valid_vtable, ..resource_layer },
            ),
            ("of an empty use", mln_plugin_layer_type_desc { properties: &raw const empty_use, ..resource_layer }),
            ("of an unknown use", mln_plugin_layer_type_desc { properties: &raw const unknown_use, ..resource_layer }),
            (
                "on a layer without geometry",
                mln_plugin_layer_type_desc { input: MLN_PLUGIN_LAYER_INPUT_FRAME, ..resource_layer },
            ),
        ];
        for (case, desc) in rejected {
            assert_eq!(
                mln_registry_builder_register_layer_type(builder, &raw const desc, NO_DIAG),
                MLN_STATUS_INVALID_ARGUMENT,
                "a resource property {case}"
            );
        }
        assert_eq!(
            mln_registry_builder_register_layer_type(builder, &raw const resource_layer, NO_DIAG),
            MLN_STATUS_OK
        );
        let layout_resource = resource_prop(MLN_PLUGIN_RESOURCE_USE_LAYOUT);
        let layout_resource_layer = mln_plugin_layer_type_desc {
            name: bv("test.layout-resource-layer"),
            properties: &raw const layout_resource,
            ..resource_layer
        };
        assert_eq!(
            mln_registry_builder_register_layer_type(builder, &raw const layout_resource_layer, NO_DIAG),
            MLN_STATUS_OK
        );
        let both_resource = resource_prop(MLN_PLUGIN_RESOURCE_USE_DRAW | MLN_PLUGIN_RESOURCE_USE_LAYOUT);
        let both_resource_layer = mln_plugin_layer_type_desc {
            name: bv("test.both-resource-layer"),
            properties: &raw const both_resource,
            ..resource_layer
        };
        assert_eq!(
            mln_registry_builder_register_layer_type(builder, &raw const both_resource_layer, NO_DIAG),
            MLN_STATUS_OK
        );
        let paint_resource =
            mln_plugin_property_desc { scope: MLN_PLUGIN_PROPERTY_SCOPE_PAINT, flags: 0, ..draw_resource };
        let paint_resource_layer = mln_plugin_layer_type_desc {
            name: bv("test.paint-resource-layer"),
            input: MLN_PLUGIN_LAYER_INPUT_FRAME,
            properties: &raw const paint_resource,
            ..resource_layer
        };
        assert_eq!(
            mln_registry_builder_register_layer_type(builder, &raw const paint_resource_layer, NO_DIAG),
            MLN_STATUS_OK
        );
        let bad_dd_paint = mln_plugin_property_desc { flags: MLN_PLUGIN_PROPERTY_FLAG_DATA_DRIVEN, ..paint_resource };
        let bad_dd_paint_layer = mln_plugin_layer_type_desc {
            name: bv("test.bad-dd-paint-resource"),
            properties: &raw const bad_dd_paint,
            ..paint_resource_layer
        };
        assert_eq!(
            mln_registry_builder_register_layer_type(builder, &raw const bad_dd_paint_layer, NO_DIAG),
            MLN_STATUS_INVALID_ARGUMENT
        );

        // Valid layer registers; duplicate returns ALREADY_EXISTS.
        assert_eq!(mln_registry_builder_register_layer_type(builder, &raw const valid_layer, NO_DIAG), MLN_STATUS_OK);
        assert_eq!(
            mln_registry_builder_register_layer_type(builder, &raw const valid_layer, NO_DIAG),
            MLN_STATUS_ALREADY_EXISTS
        );

        // Source validation: rejected calls must not invoke `release_user_data`.
        let valid_handler = mln_plugin_source_handler {
            size: size_of::<mln_plugin_source_handler>() as u32,
            fetch_tile: Some(dummy_source_fetch),
            cancel_tile: None,
            user_data: (&raw const source_releases).cast_mut().cast(),
            release_user_data: Some(count_release_user_data),
            queue: handles::NULL,
        };
        let valid_src = mln_plugin_source_type_options {
            size: size_of::<mln_plugin_source_type_options>() as u32,
            name: bv("test.valid-source"),
            kind: MLN_PLUGIN_SOURCE_KIND_GEOMETRY,
            ..zeroed()
        };

        assert_eq!(
            mln_registry_builder_register_source_type(builder, core::ptr::null(), &raw const valid_handler, NO_DIAG),
            MLN_STATUS_INVALID_ARGUMENT
        );
        assert_eq!(
            mln_registry_builder_register_source_type(builder, &raw const valid_src, core::ptr::null(), NO_DIAG),
            MLN_STATUS_INVALID_ARGUMENT
        );
        let no_fetch = mln_plugin_source_handler { fetch_tile: None, ..valid_handler };
        assert_eq!(
            mln_registry_builder_register_source_type(builder, &raw const valid_src, &raw const no_fetch, NO_DIAG),
            MLN_STATUS_INVALID_ARGUMENT
        );
        let bad_kind = mln_plugin_source_type_options { kind: 0, ..valid_src };
        assert_eq!(
            mln_registry_builder_register_source_type(builder, &raw const bad_kind, &raw const valid_handler, NO_DIAG),
            MLN_STATUS_INVALID_ARGUMENT
        );
        let bad_min_zoom = mln_plugin_source_type_options {
            fields: MLN_PLUGIN_SOURCE_TYPE_OPTION_MIN_ZOOM,
            min_zoom: -1.0,
            ..valid_src
        };
        assert_eq!(
            mln_registry_builder_register_source_type(
                builder,
                &raw const bad_min_zoom,
                &raw const valid_handler,
                NO_DIAG
            ),
            MLN_STATUS_INVALID_ARGUMENT
        );
        let bad_zoom_order = mln_plugin_source_type_options {
            fields: MLN_PLUGIN_SOURCE_TYPE_OPTION_MIN_ZOOM | MLN_PLUGIN_SOURCE_TYPE_OPTION_MAX_ZOOM,
            min_zoom: 10.0,
            max_zoom: 5.0,
            ..valid_src
        };
        assert_eq!(
            mln_registry_builder_register_source_type(
                builder,
                &raw const bad_zoom_order,
                &raw const valid_handler,
                NO_DIAG
            ),
            MLN_STATUS_INVALID_ARGUMENT
        );
        let bad_tile_size = mln_plugin_source_type_options {
            fields: MLN_PLUGIN_SOURCE_TYPE_OPTION_TILE_SIZE,
            tile_size: 0,
            ..valid_src
        };
        assert_eq!(
            mln_registry_builder_register_source_type(
                builder,
                &raw const bad_tile_size,
                &raw const valid_handler,
                NO_DIAG
            ),
            MLN_STATUS_INVALID_ARGUMENT
        );
        let bad_scheme =
            mln_plugin_source_type_options { fields: MLN_PLUGIN_SOURCE_TYPE_OPTION_SCHEME, scheme: 99, ..valid_src };
        assert_eq!(
            mln_registry_builder_register_source_type(
                builder,
                &raw const bad_scheme,
                &raw const valid_handler,
                NO_DIAG
            ),
            MLN_STATUS_INVALID_ARGUMENT
        );
        let bad_bounds = mln_plugin_source_type_options {
            fields: MLN_PLUGIN_SOURCE_TYPE_OPTION_BOUNDS,
            bounds: mln_lat_lng_bounds {
                southwest: mln_lat_lng { latitude: 20.0, longitude: 10.0 },
                northeast: mln_lat_lng { latitude: 10.0, longitude: 20.0 },
            },
            ..valid_src
        };
        assert_eq!(
            mln_registry_builder_register_source_type(
                builder,
                &raw const bad_bounds,
                &raw const valid_handler,
                NO_DIAG
            ),
            MLN_STATUS_INVALID_ARGUMENT
        );
        let bad_buffer = mln_plugin_source_type_options {
            kind_options: mln_plugin_source_kind_options {
                geometry: mln_plugin_geometry_source_options {
                    fields: MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_BUFFER,
                    buffer: 10000,
                    ..zeroed()
                },
            },
            ..valid_src
        };
        assert_eq!(
            mln_registry_builder_register_source_type(
                builder,
                &raw const bad_buffer,
                &raw const valid_handler,
                NO_DIAG
            ),
            MLN_STATUS_INVALID_ARGUMENT
        );
        let bad_tolerance = mln_plugin_source_type_options {
            kind_options: mln_plugin_source_kind_options {
                geometry: mln_plugin_geometry_source_options {
                    fields: MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_TOLERANCE,
                    tolerance: -1.0,
                    ..zeroed()
                },
            },
            ..valid_src
        };
        assert_eq!(
            mln_registry_builder_register_source_type(
                builder,
                &raw const bad_tolerance,
                &raw const valid_handler,
                NO_DIAG
            ),
            MLN_STATUS_INVALID_ARGUMENT
        );
        assert_eq!(source_releases.load(Ordering::SeqCst), 0);

        assert_eq!(
            mln_registry_builder_register_source_type(builder, &raw const valid_src, &raw const valid_handler, NO_DIAG),
            MLN_STATUS_OK
        );
        assert_eq!(
            mln_registry_builder_register_source_type(builder, &raw const valid_src, &raw const valid_handler, NO_DIAG),
            MLN_STATUS_ALREADY_EXISTS
        );
        assert_eq!(source_releases.load(Ordering::SeqCst), 0);

        // Build and verify further registrations fail with INVALID_STATE.
        let mut reg = handles::NULL;
        assert_eq!(mln_registry_builder_build(builder, &raw mut reg, NO_DIAG), MLN_STATUS_OK);
        let another_layer = mln_plugin_layer_type_desc { name: bv("test.late-layer"), ..valid_layer };
        assert_eq!(
            mln_registry_builder_register_layer_type(builder, &raw const another_layer, NO_DIAG),
            MLN_STATUS_INVALID_STATE
        );
        let another_src = mln_plugin_source_type_options { name: bv("test.late-source"), ..valid_src };
        assert_eq!(
            mln_registry_builder_register_source_type(
                builder,
                &raw const another_src,
                &raw const valid_handler,
                NO_DIAG
            ),
            MLN_STATUS_INVALID_STATE
        );

        mln_registry_builder_release(builder);
        assert_eq!(source_releases.load(Ordering::SeqCst), 0, "registry still holds the source callbacks");
        mln_registry_release(reg);
        assert_eq!(source_releases.load(Ordering::SeqCst), 1, "releasing registry drops the source callbacks once");

        // Releasing an unbuilt builder also runs `release_user_data` once.
        let unbuilt_releases = AtomicUsize::new(0);
        let unbuilt_handler =
            mln_plugin_source_handler { user_data: (&raw const unbuilt_releases).cast_mut().cast(), ..valid_handler };
        let mut unbuilt = handles::NULL;
        assert_eq!(mln_registry_builder_create(&raw mut unbuilt, NO_DIAG), MLN_STATUS_OK);
        assert_eq!(
            mln_registry_builder_register_source_type(
                unbuilt,
                &raw const valid_src,
                &raw const unbuilt_handler,
                NO_DIAG
            ),
            MLN_STATUS_OK
        );
        mln_registry_builder_release(unbuilt);
        assert_eq!(unbuilt_releases.load(Ordering::SeqCst), 1);
    }
}

// ---------------------------------------------------------------------------
// 3. No-source plugin layer: all 8 property types, shader draw, frame query
// ---------------------------------------------------------------------------

struct SolidOverlayType {
    program: mln_plugin_program,
    evaluated_ok: AtomicBool,
    destroyed_instances: AtomicUsize,
}

struct SolidOverlayInstance {
    color: [f32; 4],
    mesh: *mut mln_plugin_mesh,
    vb: *mut mln_plugin_vertex_buffer,
    ib: *mut mln_plugin_index_buffer,
}

#[repr(C)]
struct SolidOverlayUbo {
    color: [f32; 4],
}

fn create_solid_overlay_program() -> mln_plugin_program {
    let member =
        mln_plugin_block_member { name: bv("color"), type_: MLN_PLUGIN_BLOCK_MEMBER_VEC4, offset: 0, array_length: 0 };
    let block = mln_plugin_block_desc {
        size: size_of::<mln_plugin_block_desc>() as u32,
        name: bv("SolidOverlayPropsUBO"),
        byte_size: 16,
        members: &raw const member,
        member_count: 1,
    };
    let buf = mln_plugin_buffer_desc {
        size: size_of::<mln_plugin_buffer_desc>() as u32,
        name: bv("props"),
        kind: MLN_PLUGIN_BUFFER_KIND_UNIFORM,
        slot: 0,
        stages: MLN_PLUGIN_SHADER_STAGES_FRAGMENT,
        variants: MLN_PLUGIN_VARIANTS_ALL,
        variant_define: bv(""),
        block: &raw const block,
        storage_stride: 0,
    };
    let attr = mln_plugin_attribute_desc {
        size: size_of::<mln_plugin_attribute_desc>() as u32,
        name: bv("pos"),
        format: MLN_PLUGIN_ATTRIBUTE_FLOAT2,
        variants: MLN_PLUGIN_VARIANTS_ALL,
        variant_define: bv(""),
    };
    let wgsl = mln_plugin_wgsl_source {
        size: size_of::<mln_plugin_wgsl_source>() as u32,
        vertex: bv("struct VertexOutput { @builtin(position) position: vec4<f32>, };
@vertex fn main(in: VertexInput) -> VertexOutput {
    var out: VertexOutput;
    out.position = vec4<f32>(in.pos, 0.0, 1.0);
    return out;
}"),
        fragment: bv("@fragment fn main() -> @location(0) vec4<f32> { return props.color; }"),
        prelude: bv(""),
    };
    let msl = mln_plugin_msl_source {
        size: size_of::<mln_plugin_msl_source>() as u32,
        vertex_main_function: bv("vertexMain"),
        fragment_main_function: bv("fragmentMain"),
        source: bv("struct FragmentStage { float4 position [[position, invariant]]; };
FragmentStage vertex vertexMain(VertexStage in [[stage_in]] MLN_VERTEX_BINDINGS) {
    return { .position = float4(in.pos, 0.0, 1.0) };
}
half4 fragment fragmentMain(FragmentStage in [[stage_in]] MLN_FRAGMENT_BINDINGS) {
    return half4(props.color);
}"),
        fast_math: true,
    };
    let glsl = mln_plugin_glsl_source {
        size: size_of::<mln_plugin_glsl_source>() as u32,
        vertex: bv("void main() { gl_Position = vec4(a_pos, 0.0, 1.0); }"),
        fragment: bv("void main() { fragColor = props.color; }"),
    };
    let glsl_es = mln_plugin_glsl_es_source {
        size: size_of::<mln_plugin_glsl_es_source>() as u32,
        vertex: glsl.vertex,
        fragment: glsl.fragment,
        member_precisions: core::ptr::null(),
        member_precision_count: 0,
        attribute_precisions: core::ptr::null(),
        attribute_precision_count: 0,
        highp_samplers: core::ptr::null(),
        highp_sampler_count: 0,
    };
    let desc = mln_plugin_program_desc {
        size: size_of::<mln_plugin_program_desc>() as u32,
        name: bv("TestSolidOverlayShader"),
        buffers: &raw const buf,
        buffer_count: 1,
        has_paint_params: false,
        paint_params_stages: 0,
        projection: MLN_PLUGIN_PROJECTION_MODE_NONE,
        attributes: &raw const attr,
        attribute_count: 1,
        instance_attributes: core::ptr::null(),
        instance_attribute_count: 0,
        textures: core::ptr::null(),
        texture_count: 0,
        properties: core::ptr::null(),
        property_count: 0,
        wgsl: &raw const wgsl,
        msl: &raw const msl,
        glsl: &raw const glsl,
        glsl_es: &raw const glsl_es,
    };
    let mut program = handles::NULL;
    // SAFETY: local descriptor and out-handle.
    assert_eq!(unsafe { mln_plugin_program_create(&raw const desc, &raw mut program, NO_DIAG) }, MLN_STATUS_OK);
    program
}

unsafe extern "C" fn overlay_create_instance(
    _ud: *mut c_void,
    _layer: *const mln_plugin_evaluated_layer,
    out: *mut *mut c_void,
) -> mln_status {
    let inst = Box::new(SolidOverlayInstance {
        color: [0.0, 0.0, 0.0, 1.0],
        mesh: core::ptr::null_mut(),
        vb: core::ptr::null_mut(),
        ib: core::ptr::null_mut(),
    });
    // SAFETY: caller provides writable out pointer.
    unsafe { out.write(Box::into_raw(inst).cast()) };
    MLN_STATUS_OK
}

unsafe extern "C" fn overlay_destroy_instance(ud: *mut c_void, inst: *mut c_void) {
    // SAFETY: `ud` is `&SolidOverlayType`, `inst` is owned `Box<SolidOverlayInstance>`.
    unsafe {
        let ty = &*ud.cast::<SolidOverlayType>();
        let inst = Box::from_raw(inst.cast::<SolidOverlayInstance>());
        if !inst.mesh.is_null() {
            mln_plugin_mesh_release(inst.mesh);
        }
        if !inst.vb.is_null() {
            mln_plugin_vertex_buffer_release(inst.vb);
        }
        if !inst.ib.is_null() {
            mln_plugin_index_buffer_release(inst.ib);
        }
        ty.destroyed_instances.fetch_add(1, Ordering::SeqCst);
    }
}

unsafe extern "C" fn overlay_evaluate(
    ud: *mut c_void,
    inst: *mut c_void,
    cx: *const mln_plugin_evaluate_cx,
    out: *mut mln_plugin_evaluation_result,
) {
    // SAFETY: host-provided pointers valid for this call.
    unsafe {
        let ty = &*ud.cast::<SolidOverlayType>();
        let inst = &mut *inst.cast::<SolidOverlayInstance>();
        let layer = mln_plugin_evaluate_cx_evaluated(cx);

        let mut f_val = 0.0f32;
        let mut b_val = false;
        let mut c_val = mln_plugin_color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
        let mut v2_val = mln_plugin_vec2 { x: 0.0, y: 0.0 };
        let mut ll_val = mln_lat_lng { latitude: 0.0, longitude: 0.0 };
        let mut rot_val = 0.0f32;
        let mut str_val = mln_buffer_view { data: core::ptr::null(), size: 0 };
        let mut enum_val = 0u32;

        assert_eq!(mln_plugin_evaluated_layer_paint_f32(layer, 0, &raw mut f_val), MLN_STATUS_OK);
        assert_eq!(mln_plugin_evaluated_layer_paint_bool(layer, 1, &raw mut b_val), MLN_STATUS_OK);
        assert_eq!(mln_plugin_evaluated_layer_paint_color(layer, 2, &raw mut c_val), MLN_STATUS_OK);
        assert_eq!(mln_plugin_evaluated_layer_paint_vec2(layer, 3, &raw mut v2_val), MLN_STATUS_OK);
        assert_eq!(mln_plugin_evaluated_layer_paint_lat_lng(layer, 4, &raw mut ll_val), MLN_STATUS_OK);
        assert_eq!(mln_plugin_evaluated_layer_paint_rotation(layer, 5, &raw mut rot_val), MLN_STATUS_OK);
        assert_eq!(mln_plugin_evaluated_layer_paint_string(layer, 6, &raw mut str_val), MLN_STATUS_OK);
        assert_eq!(mln_plugin_evaluated_layer_paint_enum(layer, 7, &raw mut enum_val), MLN_STATUS_OK);

        let s = core::str::from_utf8(core::slice::from_raw_parts(str_val.data.cast::<u8>(), str_val.size)).unwrap();
        let mut has_time = false;
        let mut time_ns = 0i64;
        assert_eq!(mln_plugin_evaluate_cx_time_point_ns(cx, &raw mut has_time, &raw mut time_ns), MLN_STATUS_OK);

        if (f_val - 2.5).abs() < 1e-4
            && b_val
            && (v2_val.x - 3.0).abs() < 1e-4
            && (v2_val.y - 4.0).abs() < 1e-4
            && (ll_val.latitude - 37.5).abs() < 1e-4
            && (ll_val.longitude - (-122.25)).abs() < 1e-4
            && (rot_val - 90.0).abs() < 1e-4
            && s == "hello-plugin"
            && enum_val == 1
        {
            ty.evaluated_ok.store(true, Ordering::SeqCst);
        }

        inst.color = [c_val.r, c_val.g, c_val.b, c_val.a];
        (*out).passes = MLN_PLUGIN_RENDER_PASS_OPAQUE;
        (*out).needs_repaint = false;
    }
}

unsafe extern "C" fn overlay_prepare(
    ud: *mut c_void,
    inst: *mut c_void,
    cx: *mut mln_plugin_prepare_cx,
    draws: *mut mln_plugin_draws,
) {
    // SAFETY: host-provided pointers valid for this call.
    unsafe {
        let ty = &*ud.cast::<SolidOverlayType>();
        let inst = &mut *inst.cast::<SolidOverlayInstance>();
        let res = mln_plugin_prepare_cx_resources(cx);

        if inst.mesh.is_null() {
            // Full-screen triangle covering clip-space [-1, 1] x [-1, 1].
            let verts: [[f32; 2]; 3] = [[-1.0, -1.0], [3.0, -1.0], [-1.0, 3.0]];
            let indices: [u16; 3] = [0, 1, 2];
            assert_eq!(
                mln_plugin_resources_create_vertices(res, bytes_view(&verts), 3, 8, &raw mut inst.vb),
                MLN_STATUS_OK
            );
            assert_eq!(
                mln_plugin_resources_create_indexes(res, indices.as_ptr(), indices.len(), &raw mut inst.ib),
                MLN_STATUS_OK
            );
            let attr = mln_plugin_vertex_attribute { name: bv("pos"), format: MLN_PLUGIN_ATTRIBUTE_FLOAT2, offset: 0 };
            let binding = mln_plugin_vertex_binding {
                buffer: inst.vb,
                stride: 8,
                first_vertex: 0,
                attributes: &raw const attr,
                attribute_count: 1,
            };
            let range = mln_plugin_draw_range {
                first_index: 0,
                index_count: 3,
                base_vertex: 0,
                first_instance: 0,
                instance_count: 1,
            };
            let mesh_desc = mln_plugin_mesh_desc {
                size: size_of::<mln_plugin_mesh_desc>() as u32,
                program: ty.program,
                projection_variant: MLN_PLUGIN_PROJECTION_VARIANT_MERCATOR,
                extra_defines: core::ptr::null(),
                extra_define_count: 0,
                paint_attributes: core::ptr::null(),
                color_mode: unblended_color_mode(),
                cull_face_mode: mln_plugin_cull_face_mode { enabled: false, ..zeroed() },
                draw_mode_type: MLN_PLUGIN_DRAW_MODE_TRIANGLES,
                draw_mode_size: 0.0,
                vertex_bindings: &raw const binding,
                vertex_binding_count: 1,
                vertex_count: 3,
                instance_bindings: core::ptr::null(),
                instance_binding_count: 0,
                indexes: inst.ib,
                ranges: &raw const range,
                range_count: 1,
                textures: core::ptr::null(),
                texture_count: 0,
            };
            assert_eq!(mln_plugin_resources_create_mesh(res, &raw const mesh_desc, &raw mut inst.mesh), MLN_STATUS_OK);
        }

        let group = mln_plugin_draws_main(draws);
        let ubo = SolidOverlayUbo { color: inst.color };
        assert_eq!(
            mln_plugin_draw_group_set_block(
                group,
                ty.program,
                bv("props"),
                mln_buffer_view { data: (&raw const ubo).cast(), size: size_of::<SolidOverlayUbo>() },
            ),
            MLN_STATUS_OK
        );

        let draw_opts = mln_plugin_draw_options {
            size: size_of::<mln_plugin_draw_options>() as u32,
            order: 0,
            opaque: true,
            depth_mode: MLN_PLUGIN_DEPTH_MODE_OFF,
            sub_layer: 0,
            depth_write: false,
            clip: false,
        };
        assert_eq!(
            mln_plugin_draw_group_push(group, inst.mesh, &raw const draw_opts, core::ptr::null(), 0),
            MLN_STATUS_OK
        );
    }
}

unsafe extern "C" fn overlay_hit_frame(_ud: *mut c_void, _inst: *mut c_void, cx: *mut mln_plugin_frame_query_cx) {
    // SAFETY: host-provided context valid for this call.
    unsafe {
        let layer = mln_plugin_frame_query_cx_evaluated(cx);
        let mut enabled = false;
        assert_eq!(mln_plugin_evaluated_layer_paint_bool(layer, 1, &raw mut enabled), MLN_STATUS_OK);
        let mut coords: *const mln_screen_point = core::ptr::null();
        let mut count = 0usize;
        assert_eq!(mln_plugin_frame_query_cx_geometry(cx, &raw mut coords, &raw mut count), MLN_STATUS_OK);
        if enabled && count > 0 {
            let feature = r#"{"type":"Feature","geometry":{"type":"Point","coordinates":[0,0]},"properties":{"tag":"overlay-hit"}}"#;
            assert_eq!(mln_plugin_frame_query_cx_push_feature_json(cx, bv(feature)), MLN_STATUS_OK);
        }
    }
}

#[test]
fn no_source_plugin_layer_renders_evaluates_properties_and_handles_frame_query() {
    let program = create_solid_overlay_program();
    let type_state: &'static SolidOverlayType = Box::leak(Box::new(SolidOverlayType {
        program,
        evaluated_ok: AtomicBool::new(false),
        destroyed_instances: AtomicUsize::new(0),
    }));

    let enum_variants = [bv("alpha"), bv("beta")];
    let props = [
        mln_plugin_property_desc {
            size: size_of::<mln_plugin_property_desc>() as u32,
            name: bv("test-float"),
            scope: MLN_PLUGIN_PROPERTY_SCOPE_PAINT,
            type_: MLN_PLUGIN_PROPERTY_TYPE_FLOAT,
            flags: 0,
            attribute_name: bv(""),
            default_value: mln_plugin_property_default { float_value: 1.0 },
        },
        mln_plugin_property_desc {
            size: size_of::<mln_plugin_property_desc>() as u32,
            name: bv("test-bool"),
            scope: MLN_PLUGIN_PROPERTY_SCOPE_PAINT,
            type_: MLN_PLUGIN_PROPERTY_TYPE_BOOL,
            flags: 0,
            attribute_name: bv(""),
            default_value: mln_plugin_property_default { bool_value: false },
        },
        mln_plugin_property_desc {
            size: size_of::<mln_plugin_property_desc>() as u32,
            name: bv("test-color"),
            scope: MLN_PLUGIN_PROPERTY_SCOPE_PAINT,
            type_: MLN_PLUGIN_PROPERTY_TYPE_COLOR,
            flags: 0,
            attribute_name: bv(""),
            default_value: mln_plugin_property_default {
                color_value: mln_plugin_color { r: 1.0, g: 0.0, b: 0.0, a: 1.0 },
            },
        },
        mln_plugin_property_desc {
            size: size_of::<mln_plugin_property_desc>() as u32,
            name: bv("test-vec2"),
            scope: MLN_PLUGIN_PROPERTY_SCOPE_PAINT,
            type_: MLN_PLUGIN_PROPERTY_TYPE_VEC2,
            flags: 0,
            attribute_name: bv(""),
            default_value: mln_plugin_property_default { vec2_value: mln_plugin_vec2 { x: 0.0, y: 0.0 } },
        },
        mln_plugin_property_desc {
            size: size_of::<mln_plugin_property_desc>() as u32,
            name: bv("test-lat-lng"),
            scope: MLN_PLUGIN_PROPERTY_SCOPE_PAINT,
            type_: MLN_PLUGIN_PROPERTY_TYPE_LAT_LNG,
            flags: 0,
            attribute_name: bv(""),
            default_value: mln_plugin_property_default { lat_lng_value: mln_lat_lng { latitude: 0.0, longitude: 0.0 } },
        },
        mln_plugin_property_desc {
            size: size_of::<mln_plugin_property_desc>() as u32,
            name: bv("test-rotation"),
            scope: MLN_PLUGIN_PROPERTY_SCOPE_PAINT,
            type_: MLN_PLUGIN_PROPERTY_TYPE_ROTATION,
            flags: 0,
            attribute_name: bv(""),
            default_value: mln_plugin_property_default { rotation_degrees: 0.0 },
        },
        mln_plugin_property_desc {
            size: size_of::<mln_plugin_property_desc>() as u32,
            name: bv("test-string"),
            scope: MLN_PLUGIN_PROPERTY_SCOPE_PAINT,
            type_: MLN_PLUGIN_PROPERTY_TYPE_STRING,
            flags: 0,
            attribute_name: bv(""),
            default_value: mln_plugin_property_default { string_value: bv("default") },
        },
        mln_plugin_property_desc {
            size: size_of::<mln_plugin_property_desc>() as u32,
            name: bv("test-enum"),
            scope: MLN_PLUGIN_PROPERTY_SCOPE_PAINT,
            type_: MLN_PLUGIN_PROPERTY_TYPE_ENUM,
            flags: 0,
            attribute_name: bv(""),
            default_value: mln_plugin_property_default {
                enum_value: mln_plugin_enum_default {
                    variants: enum_variants.as_ptr(),
                    variant_count: enum_variants.len(),
                    default_index: 0,
                },
            },
        },
    ];

    let layer_vtable = mln_plugin_layer_vtable {
        size: size_of::<mln_plugin_layer_vtable>() as u32,
        create_instance: Some(overlay_create_instance),
        destroy_instance: Some(overlay_destroy_instance),
        evaluate: Some(overlay_evaluate),
        prepare: Some(overlay_prepare),
        hit_frame: Some(overlay_hit_frame),
        ..zeroed()
    };
    let layer_desc = mln_plugin_layer_type_desc {
        size: size_of::<mln_plugin_layer_type_desc>() as u32,
        name: bv("test.solid-overlay"),
        input: MLN_PLUGIN_LAYER_INPUT_FRAME,
        is_volume: false,
        tile_order: MLN_PLUGIN_TILE_ORDER_BY_ID,
        terrain_mode: MLN_PLUGIN_TERRAIN_FLAT,
        properties: props.as_ptr(),
        property_count: props.len(),
        vtable: &raw const layer_vtable,
        user_data: core::ptr::from_ref(type_state).cast_mut().cast(),
        reports_content_elevation: false,
        reads_style_images: false,
        participates_in_placement: false,
    };

    let mut builder = handles::NULL;
    let mut reg = handles::NULL;
    // SAFETY: local handles and descriptors.
    unsafe {
        assert_eq!(mln_registry_builder_create(&raw mut builder, NO_DIAG), MLN_STATUS_OK);
        assert_eq!(mln_registry_builder_register_builtins(builder, NO_DIAG), MLN_STATUS_OK);
        assert_eq!(mln_registry_builder_register_layer_type(builder, &raw const layer_desc, NO_DIAG), MLN_STATUS_OK);
        assert_eq!(mln_registry_builder_build(builder, &raw mut reg, NO_DIAG), MLN_STATUS_OK);
        mln_registry_builder_release(builder);
    }

    let runtime = create_runtime_with_registry(reg);
    let map = create_map(runtime, &map_options(1.0));
    let style = r#"{
        "version": 8,
        "sources": {},
        "layers": [
            {
                "id": "overlay",
                "type": "test.solid-overlay",
                "paint": {
                    "test-float": 2.5,
                    "test-bool": true,
                    "test-color": "rgb(0, 255, 0)",
                    "test-vec2": [3.0, 4.0],
                    "test-lat-lng": [-122.25, 37.5],
                    "test-rotation": 90.0,
                    "test-string": "hello-plugin",
                    "test-enum": "beta"
                }
            }
        ]
    }"#;
    let styled = Waiter::new();
    // SAFETY: local style view and completion.
    let status = unsafe { mln_map_set_style_json(map, bv(style), &raw const styled.descriptor, NO_DIAG) };
    assert_eq!((status, styled.status()), (MLN_STATUS_OK, MLN_STATUS_OK));

    let session = attach_offscreen(map, 16, 16);
    assert_eq!(demand(session, MLN_FRAME_DEMAND_FORCE, 1), MLN_STATUS_OK);
    assert_eq!(wait_for_result(session).disposition, MLN_RENDER_RESULT_RENDERED);

    assert!(type_state.evaluated_ok.load(Ordering::SeqCst), "all 8 property getters should match style JSON");
    assert_eq!(read_pixel(session), (MLN_STATUS_OK, Some((16, 16, [0, 255, 0, 255]))));

    let hits = query_point(session, 8.0, 8.0);
    assert_eq!(hits.len(), 1, "expected 1 frame-query hit, got {hits:?}");
    assert!(hits[0].contains("overlay-hit"), "unexpected feature JSON: {}", hits[0]);

    release_session(session);
    release_map(map);
    release_runtime(runtime);
    // SAFETY: live handles.
    unsafe {
        mln_registry_release(reg);
        mln_plugin_program_release(program);
    }
    assert!(type_state.destroyed_instances.load(Ordering::SeqCst) >= 1);
}

// ---------------------------------------------------------------------------
// 4. Geometry plugin layer + async plugin source end-to-end render & query
// ---------------------------------------------------------------------------

struct GeomLayerType {
    program: mln_plugin_program,
    built_tile_geometries: AtomicUsize,
    layout_eval_ok: AtomicBool,
    created_tiles: AtomicUsize,
    destroyed_tiles: AtomicUsize,
    destroyed_instances: AtomicUsize,
    hit_calls: AtomicUsize,
}

struct GeomTileResources {
    mesh: *mut mln_plugin_mesh,
    vb: *mut mln_plugin_vertex_buffer,
    ib: *mut mln_plugin_index_buffer,
    paint: *mut mln_plugin_paint_attributes,
}

#[repr(C)]
struct GeomDrawUbo {
    matrix: [f32; 16],
}

#[repr(C)]
struct GeomPropsUbo {
    color: [f32; 4],
}

fn create_geom_layer_program() -> mln_plugin_program {
    let mat_member =
        mln_plugin_block_member { name: bv("matrix"), type_: MLN_PLUGIN_BLOCK_MEMBER_MAT4, offset: 0, array_length: 0 };
    let draw_block = mln_plugin_block_desc {
        size: size_of::<mln_plugin_block_desc>() as u32,
        name: bv("GeomDrawUBO"),
        byte_size: 64,
        members: &raw const mat_member,
        member_count: 1,
    };
    let color_member =
        mln_plugin_block_member { name: bv("color"), type_: MLN_PLUGIN_BLOCK_MEMBER_VEC4, offset: 0, array_length: 0 };
    let props_block = mln_plugin_block_desc {
        size: size_of::<mln_plugin_block_desc>() as u32,
        name: bv("GeomPropsUBO"),
        byte_size: 16,
        members: &raw const color_member,
        member_count: 1,
    };
    let buffers = [
        mln_plugin_buffer_desc {
            size: size_of::<mln_plugin_buffer_desc>() as u32,
            name: bv("drawableVector"),
            kind: MLN_PLUGIN_BUFFER_KIND_STORAGE,
            slot: 0,
            stages: MLN_PLUGIN_SHADER_STAGES_VERTEX,
            variants: MLN_PLUGIN_VARIANTS_ALL,
            variant_define: bv(""),
            block: &raw const draw_block,
            storage_stride: 64,
        },
        mln_plugin_buffer_desc {
            size: size_of::<mln_plugin_buffer_desc>() as u32,
            name: bv("props"),
            kind: MLN_PLUGIN_BUFFER_KIND_UNIFORM,
            slot: 0,
            stages: MLN_PLUGIN_SHADER_STAGES_BOTH,
            variants: MLN_PLUGIN_VARIANTS_ALL,
            variant_define: bv(""),
            block: &raw const props_block,
            storage_stride: 0,
        },
    ];
    let attrs = [
        mln_plugin_attribute_desc {
            size: size_of::<mln_plugin_attribute_desc>() as u32,
            name: bv("pos"),
            format: MLN_PLUGIN_ATTRIBUTE_SHORT2,
            variants: MLN_PLUGIN_VARIANTS_ALL,
            variant_define: bv(""),
        },
        mln_plugin_attribute_desc {
            size: size_of::<mln_plugin_attribute_desc>() as u32,
            name: bv("color"),
            format: MLN_PLUGIN_ATTRIBUTE_FLOAT4,
            variants: MLN_PLUGIN_VARIANTS_ALL,
            variant_define: bv(""),
        },
    ];
    let shader_props = [bv("color")];
    let wgsl = mln_plugin_wgsl_source {
        size: size_of::<mln_plugin_wgsl_source>() as u32,
        vertex: bv("struct VertexOutput { @builtin(position) position: vec4<f32>, };
@vertex fn main(in: VertexInput) -> VertexOutput {
    var out: VertexOutput;
    let drawable = drawableVector[globalIndex.value];
    let p = vec2<f32>(f32(in.pos.x), f32(in.pos.y));
    out.position = drawable.matrix * vec4<f32>(p, 0.0, 1.0);
    return out;
}"),
        fragment: bv("@fragment fn main() -> @location(0) vec4<f32> { return props.color; }"),
        prelude: bv(""),
    };
    let msl = mln_plugin_msl_source {
        size: size_of::<mln_plugin_msl_source>() as u32,
        vertex_main_function: bv("vertexMain"),
        fragment_main_function: bv("fragmentMain"),
        source: bv("struct FragmentStage { float4 position [[position, invariant]]; };
FragmentStage vertex vertexMain(VertexStage in [[stage_in]] MLN_VERTEX_BINDINGS) {
    device const GeomDrawUBO& drawable = drawableVector[uboIndex];
    return { .position = drawable.matrix * float4(float2(in.pos), 0.0, 1.0) };
}
half4 fragment fragmentMain(FragmentStage in [[stage_in]] MLN_FRAGMENT_BINDINGS) {
    return half4(props.color);
}"),
        fast_math: true,
    };
    let glsl = mln_plugin_glsl_source {
        size: size_of::<mln_plugin_glsl_source>() as u32,
        vertex: bv("void main() { gl_Position = MLN_ELEM(drawableVector).matrix * vec4(vec2(a_pos), 0.0, 1.0); }"),
        fragment: bv("void main() { fragColor = props.color; }"),
    };
    let glsl_es = mln_plugin_glsl_es_source {
        size: size_of::<mln_plugin_glsl_es_source>() as u32,
        vertex: glsl.vertex,
        fragment: glsl.fragment,
        member_precisions: core::ptr::null(),
        member_precision_count: 0,
        attribute_precisions: core::ptr::null(),
        attribute_precision_count: 0,
        highp_samplers: core::ptr::null(),
        highp_sampler_count: 0,
    };
    let desc = mln_plugin_program_desc {
        size: size_of::<mln_plugin_program_desc>() as u32,
        name: bv("TestGeomLayerShader"),
        buffers: buffers.as_ptr(),
        buffer_count: buffers.len(),
        has_paint_params: false,
        paint_params_stages: 0,
        projection: MLN_PLUGIN_PROJECTION_MODE_PER_DRAW,
        attributes: attrs.as_ptr(),
        attribute_count: attrs.len(),
        instance_attributes: core::ptr::null(),
        instance_attribute_count: 0,
        textures: core::ptr::null(),
        texture_count: 0,
        properties: shader_props.as_ptr(),
        property_count: shader_props.len(),
        wgsl: &raw const wgsl,
        msl: &raw const msl,
        glsl: &raw const glsl,
        glsl_es: &raw const glsl_es,
    };
    let mut program = handles::NULL;
    // SAFETY: local descriptor and out-handle.
    assert_eq!(unsafe { mln_plugin_program_create(&raw const desc, &raw mut program, NO_DIAG) }, MLN_STATUS_OK);
    program
}

unsafe extern "C" fn geom_create_instance(
    _ud: *mut c_void,
    _layer: *const mln_plugin_evaluated_layer,
    out: *mut *mut c_void,
) -> mln_status {
    // SAFETY: caller provides writable out pointer.
    unsafe { out.write(core::ptr::null_mut()) };
    MLN_STATUS_OK
}

unsafe extern "C" fn geom_destroy_instance(ud: *mut c_void, _inst: *mut c_void) {
    // SAFETY: `ud` is `&GeomLayerType`.
    unsafe {
        (*ud.cast::<GeomLayerType>()).destroyed_instances.fetch_add(1, Ordering::SeqCst);
    }
}

unsafe extern "C" fn geom_evaluate(
    _ud: *mut c_void,
    _inst: *mut c_void,
    _cx: *const mln_plugin_evaluate_cx,
    out: *mut mln_plugin_evaluation_result,
) {
    // SAFETY: host-provided output struct.
    unsafe {
        (*out).passes = MLN_PLUGIN_RENDER_PASS_OPAQUE;
    }
}

unsafe extern "C" fn geom_build_tile_geometry(
    ud: *mut c_void,
    cx: *mut mln_plugin_tile_build_cx,
    builder: *mut mln_plugin_tile_geometry_builder,
) -> mln_status {
    // SAFETY: host-provided context and builder valid for this call.
    unsafe {
        let ty = &*ud.cast::<GeomLayerType>();
        let feature_count = mln_plugin_tile_build_cx_feature_count(cx);
        let zoom = mln_plugin_tile_build_cx_zoom(cx);
        let mut verts: Vec<[i16; 2]> = Vec::new();
        let mut indices: Vec<u16> = Vec::new();

        for idx in 0..feature_count {
            let mut feat_idx = 0usize;
            let mut geom_type = 0u32;
            let mut ring_count = 0usize;
            assert_eq!(
                mln_plugin_tile_build_cx_load_feature(
                    cx,
                    idx,
                    &raw mut feat_idx,
                    &raw mut geom_type,
                    &raw mut ring_count
                ),
                MLN_STATUS_OK
            );
            // Verify layout property evaluation (global-state, per-feature string, enum).
            let mut scale = 0.0f32;
            let mut label = mln_buffer_view { data: core::ptr::null(), size: 0 };
            let mut mode = 0u32;
            assert_eq!(mln_plugin_tile_build_cx_eval_layout_f32(cx, 0, 0, false, &raw mut scale), MLN_STATUS_OK);
            assert_eq!(mln_plugin_tile_build_cx_eval_layout_string(cx, 0, 1, true, &raw mut label), MLN_STATUS_OK);
            assert_eq!(mln_plugin_tile_build_cx_eval_layout_enum(cx, 0, 2, false, &raw mut mode), MLN_STATUS_OK);
            let label_str =
                core::str::from_utf8(core::slice::from_raw_parts(label.data.cast::<u8>(), label.size)).unwrap_or("");
            if zoom >= 0.0 && (scale - 3.5).abs() < 1e-4 && label_str == "from-plugin-source" && mode == 1 {
                ty.layout_eval_ok.store(true, Ordering::SeqCst);
            }

            if ring_count > 0 {
                let mut pts = core::ptr::null();
                let mut pt_count = 0usize;
                assert_eq!(
                    mln_plugin_tile_build_cx_feature_ring(cx, 0, &raw mut pts, &raw mut pt_count),
                    MLN_STATUS_OK
                );
                if pt_count > 0 {
                    // Emit a quad covering the entire tile [0, 8192]^2 for each tile feature.
                    let base = verts.len() as u16;
                    verts.extend_from_slice(&[[0, 0], [8192, 0], [8192, 8192], [0, 8192]]);
                    indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
                    assert_eq!(mln_plugin_tile_build_cx_populate_binders(cx, 4), MLN_STATUS_OK);
                    assert_eq!(mln_plugin_tile_build_cx_index_current_feature(cx), MLN_STATUS_OK);
                }
            }
        }

        if !verts.is_empty() {
            let mut v_stream = 0usize;
            let mut i_stream = 0usize;
            assert_eq!(
                mln_plugin_tile_geometry_builder_add_vertices(
                    builder,
                    bytes_view(&verts),
                    verts.len(),
                    4,
                    &raw mut v_stream
                ),
                MLN_STATUS_OK
            );
            assert_eq!(
                mln_plugin_tile_geometry_builder_add_indexes(
                    builder,
                    indices.as_ptr(),
                    indices.len(),
                    &raw mut i_stream
                ),
                MLN_STATUS_OK
            );
            assert_eq!(
                mln_plugin_tile_geometry_builder_add_draw_range(
                    builder,
                    mln_plugin_draw_range {
                        first_index: 0,
                        index_count: indices.len() as u32,
                        base_vertex: 0,
                        first_instance: 0,
                        instance_count: 1,
                    },
                ),
                MLN_STATUS_OK
            );
            let meta: [u8; 4] = (feature_count as u32).to_le_bytes();
            assert_eq!(mln_plugin_tile_geometry_builder_set_metadata(builder, bytes_view(&meta)), MLN_STATUS_OK);
            ty.built_tile_geometries.fetch_add(1, Ordering::SeqCst);
        }
        MLN_STATUS_OK
    }
}

unsafe extern "C" fn geom_create_tile_resources(
    ud: *mut c_void,
    _inst: *mut c_void,
    cx: *mut mln_plugin_tile_cx,
    _previous: *mut c_void,
    out_resources: *mut *mut c_void,
) -> mln_status {
    // SAFETY: host-provided context valid for this call.
    unsafe {
        let ty = &*ud.cast::<GeomLayerType>();
        let tile = mln_plugin_tile_cx_tile(cx);
        let geom = mln_plugin_tile_geometry_data(tile);
        let res = mln_plugin_tile_cx_resources(cx);
        let proj_variant = mln_plugin_tile_cx_projection_variant(cx);

        let mut meta = mln_buffer_view { data: core::ptr::null(), size: 0 };
        assert_eq!(mln_plugin_tile_geometry_metadata(geom, &raw mut meta), MLN_STATUS_OK);
        assert_eq!(meta.size, 4);

        let v_count = mln_plugin_tile_geometry_vertex_count(geom, 0);
        let mut ranges_ptr = core::ptr::null();
        let mut range_count = 0usize;
        assert_eq!(
            mln_plugin_tile_geometry_draw_ranges(geom, &raw mut ranges_ptr, &raw mut range_count),
            MLN_STATUS_OK
        );
        assert_eq!(range_count, 1);

        let eval = mln_plugin_tile_cx_evaluated(cx);
        let vb = mln_plugin_tile_geometry_vertices(tile, 0);
        assert!(!vb.is_null());
        let ib = mln_plugin_tile_geometry_indexes(tile, 0);
        assert!(!ib.is_null());
        let paint = mln_plugin_tile_paint_attributes(tile, res, eval);
        assert!(!paint.is_null());
        let mut mesh = core::ptr::null_mut();

        let pos_attr = mln_plugin_vertex_attribute { name: bv("pos"), format: MLN_PLUGIN_ATTRIBUTE_SHORT2, offset: 0 };
        let binding = mln_plugin_vertex_binding {
            buffer: vb,
            stride: 4,
            first_vertex: 0,
            attributes: &raw const pos_attr,
            attribute_count: 1,
        };
        let mesh_desc = mln_plugin_mesh_desc {
            size: size_of::<mln_plugin_mesh_desc>() as u32,
            program: ty.program,
            projection_variant: proj_variant,
            extra_defines: core::ptr::null(),
            extra_define_count: 0,
            paint_attributes: paint,
            color_mode: unblended_color_mode(),
            cull_face_mode: mln_plugin_cull_face_mode { enabled: false, ..zeroed() },
            draw_mode_type: MLN_PLUGIN_DRAW_MODE_TRIANGLES,
            draw_mode_size: 0.0,
            vertex_bindings: &raw const binding,
            vertex_binding_count: 1,
            vertex_count: v_count,
            instance_bindings: core::ptr::null(),
            instance_binding_count: 0,
            indexes: ib,
            ranges: ranges_ptr,
            range_count,
            textures: core::ptr::null(),
            texture_count: 0,
        };
        assert_eq!(mln_plugin_resources_create_mesh(res, &raw const mesh_desc, &raw mut mesh), MLN_STATUS_OK);

        let tile_res = Box::new(GeomTileResources { mesh, vb, ib, paint });
        out_resources.write(Box::into_raw(tile_res).cast());
        ty.created_tiles.fetch_add(1, Ordering::SeqCst);
        MLN_STATUS_OK
    }
}

unsafe extern "C" fn geom_destroy_tile_resources(ud: *mut c_void, resources: *mut c_void) {
    // SAFETY: `ud` is `&GeomLayerType`, `resources` is owned `Box<GeomTileResources>`.
    unsafe {
        let ty = &*ud.cast::<GeomLayerType>();
        let tile_res = Box::from_raw(resources.cast::<GeomTileResources>());
        mln_plugin_mesh_release(tile_res.mesh);
        mln_plugin_vertex_buffer_release(tile_res.vb);
        mln_plugin_index_buffer_release(tile_res.ib);
        mln_plugin_paint_attributes_release(tile_res.paint);
        ty.destroyed_tiles.fetch_add(1, Ordering::SeqCst);
    }
}

unsafe extern "C" fn geom_prepare(
    ud: *mut c_void,
    _inst: *mut c_void,
    cx: *mut mln_plugin_prepare_cx,
    draws: *mut mln_plugin_draws,
) {
    // SAFETY: host-provided context valid for this call.
    unsafe {
        let ty = &*ud.cast::<GeomLayerType>();
        let tile_count = mln_plugin_prepare_cx_tile_count(cx);
        if tile_count == 0 {
            return;
        }
        let layer = mln_plugin_prepare_cx_evaluated(cx);
        let frame = mln_plugin_prepare_cx_frame(cx);
        let _proj_variant = mln_plugin_prepare_cx_projection_variant(cx);

        let mut color = mln_plugin_color { r: 0.0, g: 0.0, b: 0.0, a: 1.0 };
        assert_eq!(mln_plugin_evaluated_layer_paint_color(layer, 0, &raw mut color), MLN_STATUS_OK);

        let group = mln_plugin_draws_main(draws);
        let props_ubo = GeomPropsUbo { color: [color.r, color.g, color.b, color.a] };
        assert_eq!(
            mln_plugin_draw_group_set_block(
                group,
                ty.program,
                bv("props"),
                mln_buffer_view { data: (&raw const props_ubo).cast(), size: size_of::<GeomPropsUbo>() },
            ),
            MLN_STATUS_OK
        );

        let draw_opts = mln_plugin_draw_options {
            size: size_of::<mln_plugin_draw_options>() as u32,
            order: 0,
            opaque: true,
            depth_mode: MLN_PLUGIN_DEPTH_MODE_OFF,
            sub_layer: 0,
            depth_write: false,
            clip: false,
        };

        for i in 0..tile_count {
            let tile = mln_plugin_prepare_cx_tile(cx, i);
            let mut tile_id = zeroed::<mln_tile_id>();
            assert_eq!(mln_plugin_tile_id(tile, &raw mut tile_id), MLN_STATUS_OK);
            let tile_res_ptr = mln_plugin_prepare_cx_tile_resources(cx, tile_id);
            if tile_res_ptr.is_null() {
                continue;
            }
            let tile_res = &*tile_res_ptr.cast::<GeomTileResources>();

            let mut tile_proj = zeroed::<mln_plugin_projection_ubo>();
            assert_eq!(
                mln_plugin_frame_tile_projection(frame, tile_id, core::ptr::null(), &raw mut tile_proj),
                MLN_STATUS_OK
            );
            let draw_ubo = GeomDrawUbo { matrix: tile_proj.matrix };
            let block_view = mln_buffer_view { data: (&raw const draw_ubo).cast(), size: size_of::<GeomDrawUbo>() };
            assert_eq!(
                mln_plugin_draw_group_push_at(
                    group,
                    tile_res.mesh,
                    tile_id,
                    &raw const tile_proj,
                    &raw const draw_opts,
                    &raw const block_view,
                    1,
                ),
                MLN_STATUS_OK
            );
        }
    }
}

unsafe extern "C" fn geom_query_radius(
    _ud: *mut c_void,
    _geom: *const mln_plugin_tile_geometry,
    _layer: *const mln_plugin_evaluated_layer,
) -> f32 {
    4.0
}

unsafe extern "C" fn geom_hit(
    ud: *mut c_void,
    _inst: *mut c_void,
    cx: *const mln_plugin_hit_cx,
    _out_distance: *mut f64,
) -> mln_plugin_hit {
    // SAFETY: host-provided context valid for this call.
    unsafe {
        let ty = &*ud.cast::<GeomLayerType>();
        ty.hit_calls.fetch_add(1, Ordering::SeqCst);
        let mut info = mln_plugin_hit_info { size: size_of::<mln_plugin_hit_info>() as u32, ..zeroed() };
        let mut color = mln_plugin_color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
        if mln_plugin_hit_cx_info(cx, &raw mut info) == MLN_STATUS_OK
            && info.feature_ring_count > 0
            && mln_plugin_hit_cx_eval_paint_color(cx, 0, &raw mut color) == MLN_STATUS_OK
            && color.b > 0.5
        {
            return MLN_PLUGIN_HIT_IN_PLACE;
        }
        0
    }
}

// --- Async plugin source ---

struct TestSourceState {
    fetches: AtomicUsize,
    cancels: AtomicUsize,
    releases: Releases,
    saw_color_tag: AtomicBool,
}

unsafe extern "C" fn test_source_fetch(
    ud: *mut c_void,
    info: *const mln_plugin_tile_fetch_info,
    request: mln_tile_request,
) {
    // SAFETY: `ud` is `&TestSourceState`, `info` is valid for this call.
    unsafe {
        let state = &*ud.cast::<TestSourceState>();
        let info = &*info;
        state.fetches.fetch_add(1, Ordering::SeqCst);
        if !info.options_json.data.is_null() && info.options_json.size > 0 {
            let text = core::str::from_utf8(core::slice::from_raw_parts(
                info.options_json.data.cast::<u8>(),
                info.options_json.size,
            ))
            .unwrap_or("");
            if text.contains("\"color_tag\"") {
                state.saw_color_tag.store(true, Ordering::SeqCst);
            }
        }
        std::thread::spawn(move || {
            let geojson = r#"{"type":"FeatureCollection","features":[{"type":"Feature","id":42,"geometry":{"type":"Polygon","coordinates":[[[-180,-85],[180,-85],[180,85],[-180,85],[-180,-85]]]},"properties":{"label":"from-plugin-source"}}]}"#;
            let _ = deliver_response(request, tile_response_geojson(geojson, zeroed()));
        });
    }
}

unsafe extern "C" fn test_source_cancel(ud: *mut c_void, _info: *const mln_plugin_tile_cancel_info) {
    // SAFETY: `ud` is `&TestSourceState`.
    unsafe {
        (*ud.cast::<TestSourceState>()).cancels.fetch_add(1, Ordering::SeqCst);
    }
}

unsafe extern "C" fn test_source_release(ud: *mut c_void) {
    // SAFETY: `ud` is `&TestSourceState`.
    unsafe {
        (*ud.cast::<TestSourceState>()).releases.add();
    }
}

#[test]
fn geometry_plugin_layer_and_plugin_source_render_and_query_end_to_end() {
    let program = create_geom_layer_program();
    let layer_type_state: &'static GeomLayerType = Box::leak(Box::new(GeomLayerType {
        program,
        built_tile_geometries: AtomicUsize::new(0),
        layout_eval_ok: AtomicBool::new(false),
        created_tiles: AtomicUsize::new(0),
        destroyed_tiles: AtomicUsize::new(0),
        destroyed_instances: AtomicUsize::new(0),
        hit_calls: AtomicUsize::new(0),
    }));
    let source_state: &'static TestSourceState = Box::leak(Box::new(TestSourceState {
        fetches: AtomicUsize::new(0),
        cancels: AtomicUsize::new(0),
        releases: Releases::default(),
        saw_color_tag: AtomicBool::new(false),
    }));

    let mode_variants = [bv("off"), bv("on")];
    let props = [
        mln_plugin_property_desc {
            size: size_of::<mln_plugin_property_desc>() as u32,
            name: bv("geom-color"),
            scope: MLN_PLUGIN_PROPERTY_SCOPE_PAINT,
            type_: MLN_PLUGIN_PROPERTY_TYPE_COLOR,
            flags: MLN_PLUGIN_PROPERTY_FLAG_DATA_DRIVEN,
            attribute_name: bv("color"),
            default_value: mln_plugin_property_default {
                color_value: mln_plugin_color { r: 0.0, g: 0.0, b: 1.0, a: 1.0 },
            },
        },
        mln_plugin_property_desc {
            size: size_of::<mln_plugin_property_desc>() as u32,
            name: bv("geom-scale"),
            scope: MLN_PLUGIN_PROPERTY_SCOPE_LAYOUT,
            type_: MLN_PLUGIN_PROPERTY_TYPE_FLOAT,
            flags: 0,
            attribute_name: bv(""),
            default_value: mln_plugin_property_default { float_value: 1.0 },
        },
        mln_plugin_property_desc {
            size: size_of::<mln_plugin_property_desc>() as u32,
            name: bv("geom-label"),
            scope: MLN_PLUGIN_PROPERTY_SCOPE_LAYOUT,
            type_: MLN_PLUGIN_PROPERTY_TYPE_STRING,
            flags: MLN_PLUGIN_PROPERTY_FLAG_DATA_DRIVEN,
            attribute_name: bv(""),
            default_value: mln_plugin_property_default { string_value: bv("none") },
        },
        mln_plugin_property_desc {
            size: size_of::<mln_plugin_property_desc>() as u32,
            name: bv("geom-mode"),
            scope: MLN_PLUGIN_PROPERTY_SCOPE_LAYOUT,
            type_: MLN_PLUGIN_PROPERTY_TYPE_ENUM,
            flags: 0,
            attribute_name: bv(""),
            default_value: mln_plugin_property_default {
                enum_value: mln_plugin_enum_default {
                    variants: mode_variants.as_ptr(),
                    variant_count: mode_variants.len(),
                    default_index: 0,
                },
            },
        },
    ];
    let layer_vtable = mln_plugin_layer_vtable {
        size: size_of::<mln_plugin_layer_vtable>() as u32,
        create_instance: Some(geom_create_instance),
        destroy_instance: Some(geom_destroy_instance),
        evaluate: Some(geom_evaluate),
        build_tile_geometry: Some(geom_build_tile_geometry),
        create_tile_resources: Some(geom_create_tile_resources),
        destroy_tile_resources: Some(geom_destroy_tile_resources),
        prepare: Some(geom_prepare),
        query_radius: Some(geom_query_radius),
        hit: Some(geom_hit),
        ..zeroed()
    };
    let layer_desc = mln_plugin_layer_type_desc {
        size: size_of::<mln_plugin_layer_type_desc>() as u32,
        name: bv("test.geom-layer"),
        input: MLN_PLUGIN_LAYER_INPUT_GEOMETRY_TILES,
        is_volume: false,
        tile_order: MLN_PLUGIN_TILE_ORDER_BY_ID,
        terrain_mode: MLN_PLUGIN_TERRAIN_FLAT,
        properties: props.as_ptr(),
        property_count: props.len(),
        vtable: &raw const layer_vtable,
        user_data: core::ptr::from_ref(layer_type_state).cast_mut().cast(),
        reports_content_elevation: false,
        reads_style_images: false,
        participates_in_placement: false,
    };
    let source_options = mln_plugin_source_type_options {
        size: size_of::<mln_plugin_source_type_options>() as u32,
        fields: MLN_PLUGIN_SOURCE_TYPE_OPTION_MAX_ZOOM | MLN_PLUGIN_SOURCE_TYPE_OPTION_TILE_SIZE,
        name: bv("test.plugin-source"),
        kind: MLN_PLUGIN_SOURCE_KIND_GEOMETRY,
        max_zoom: 4.0,
        tile_size: 512,
        ..zeroed()
    };
    let source_handler = mln_plugin_source_handler {
        size: size_of::<mln_plugin_source_handler>() as u32,
        fetch_tile: Some(test_source_fetch),
        cancel_tile: Some(test_source_cancel),
        user_data: core::ptr::from_ref(source_state).cast_mut().cast(),
        release_user_data: Some(test_source_release),
        queue: handles::NULL,
    };

    let mut builder = handles::NULL;
    let mut reg = handles::NULL;
    // SAFETY: local handles and descriptors.
    unsafe {
        assert_eq!(mln_registry_builder_create(&raw mut builder, NO_DIAG), MLN_STATUS_OK);
        assert_eq!(mln_registry_builder_register_builtins(builder, NO_DIAG), MLN_STATUS_OK);
        assert_eq!(
            mln_registry_builder_register_source_type(
                builder,
                &raw const source_options,
                &raw const source_handler,
                NO_DIAG
            ),
            MLN_STATUS_OK
        );
        assert_eq!(mln_registry_builder_register_layer_type(builder, &raw const layer_desc, NO_DIAG), MLN_STATUS_OK);
        assert_eq!(mln_registry_builder_build(builder, &raw mut reg, NO_DIAG), MLN_STATUS_OK);
        mln_registry_builder_release(builder);
    }

    let runtime = create_runtime_with_registry(reg);
    let map = create_map(runtime, &map_options(1.0));

    // Malformed style-JSON overrides (negative minzoom) are rejected during
    // style parsing, so the source is omitted and never fetches tiles.
    let bad_style = r#"{
        "version": 8,
        "sources": { "ps": { "type": "test.plugin-source", "minzoom": -1 } },
        "layers": [{ "id": "geom", "type": "test.geom-layer", "source": "ps" }]
    }"#;
    let bad_styled = Waiter::new();
    // SAFETY: local style view and completion.
    let status = unsafe { mln_map_set_style_json(map, bv(bad_style), &raw const bad_styled.descriptor, NO_DIAG) };
    assert_eq!((status, bad_styled.status()), (MLN_STATUS_OK, MLN_STATUS_OK));
    let session = attach_offscreen(map, 16, 16);
    assert_eq!(demand(session, MLN_FRAME_DEMAND_FORCE, 1), MLN_STATUS_OK);
    assert_eq!(wait_for_result(session).disposition, MLN_RENDER_RESULT_RENDERED);
    assert_eq!(source_state.fetches.load(Ordering::SeqCst), 0, "rejected source must not fetch tiles");

    // Valid style combining our async plugin source + geometry plugin layer.
    let good_style = r#"{
        "version": 8,
        "state": {
            "scale": { "default": 3.5 }
        },
        "sources": {
            "ps": {
                "type": "test.plugin-source",
                "color_tag": "blue"
            }
        },
        "layers": [
            {
                "id": "geom",
                "type": "test.geom-layer",
                "source": "ps",
                "layout": {
                    "geom-scale": ["global-state", "scale"],
                    "geom-label": ["get", "label"],
                    "geom-mode": "on"
                },
                "paint": {
                    "geom-color": "rgb(0, 0, 255)"
                }
            }
        ]
    }"#;
    let styled = Waiter::new();
    // SAFETY: local style view and completion.
    let status = unsafe { mln_map_set_style_json(map, bv(good_style), &raw const styled.descriptor, NO_DIAG) };
    assert_eq!((status, styled.status()), (MLN_STATUS_OK, MLN_STATUS_OK));

    let mut token = 2u64;
    assert_eq!(demand(session, MLN_FRAME_DEMAND_FORCE, token), MLN_STATUS_OK);
    assert_eq!(wait_for_result(session).disposition, MLN_RENDER_RESULT_RENDERED);

    render_until_pixel(session, &mut token, 16, [0, 0, 255, 255]);

    assert!(layer_type_state.built_tile_geometries.load(Ordering::SeqCst) >= 1);
    assert!(
        layer_type_state.layout_eval_ok.load(Ordering::SeqCst),
        "layout property evaluation (global-state, feature get, enum) should succeed in build_tile_geometry"
    );
    assert!(layer_type_state.created_tiles.load(Ordering::SeqCst) >= 1);
    assert!(source_state.fetches.load(Ordering::SeqCst) >= 1);
    assert!(source_state.saw_color_tag.load(Ordering::SeqCst));

    let hits = query_point(session, 8.0, 8.0);
    assert!(layer_type_state.hit_calls.load(Ordering::SeqCst) >= 1);
    assert_eq!(hits.len(), 1, "expected 1 geometry-layer hit, got {hits:?}");
    assert!(hits[0].contains("from-plugin-source"), "unexpected feature JSON: {}", hits[0]);

    release_session(session);
    release_map(map);
    release_runtime(runtime);
    // SAFETY: live handles.
    unsafe {
        mln_registry_release(reg);
        mln_plugin_program_release(program);
    }

    assert_eq!(
        layer_type_state.created_tiles.load(Ordering::SeqCst),
        layer_type_state.destroyed_tiles.load(Ordering::SeqCst),
        "every created layer tile state must be destroyed"
    );
    assert!(layer_type_state.destroyed_instances.load(Ordering::SeqCst) >= 1);
    assert_eq!(source_state.releases.wait(), 1, "source handler user_data must be released once");
}

#[test]
fn instant_to_ns_handles_instants_before_and_after_origin() {
    use std::time::Duration;

    use mln_style::time::Instant;

    let now = Instant::now();
    let ns_now = crate::plugin_layer::instant_to_ns(now);
    let earlier = now.checked_sub(Duration::from_millis(50));
    if let Some(earlier) = earlier {
        let ns_earlier = crate::plugin_layer::instant_to_ns(earlier);
        assert!(ns_earlier < ns_now, "earlier={ns_earlier} should be < now={ns_now}");
    }
    let later = now + Duration::from_millis(50);
    let ns_later = crate::plugin_layer::instant_to_ns(later);
    assert!(ns_later > ns_now, "later={ns_later} should be > now={ns_now}");
}

unsafe extern "C" fn failing_create_instance(
    _ud: *mut c_void,
    _layer: *const mln_plugin_evaluated_layer,
    _out: *mut *mut c_void,
) -> mln_status {
    MLN_STATUS_INVALID_STATE
}

unsafe extern "C" fn panic_if_called_destroy(_ud: *mut c_void, _ptr: *mut c_void) {
    panic!("destroy callback must not run when create callback failed");
}

#[test]
fn failed_create_instance_falls_back_without_panicking() {
    let layer_vtable = mln_plugin_layer_vtable {
        size: size_of::<mln_plugin_layer_vtable>() as u32,
        create_instance: Some(failing_create_instance),
        destroy_instance: Some(panic_if_called_destroy),
        evaluate: Some(dummy_evaluate),
        prepare: Some(dummy_prepare),
        ..zeroed()
    };
    let layer_desc = mln_plugin_layer_type_desc {
        size: size_of::<mln_plugin_layer_type_desc>() as u32,
        name: bv("test.failing-layer"),
        input: MLN_PLUGIN_LAYER_INPUT_GEOMETRY_TILES,
        is_volume: false,
        tile_order: MLN_PLUGIN_TILE_ORDER_BY_ID,
        terrain_mode: MLN_PLUGIN_TERRAIN_FLAT,
        properties: core::ptr::null(),
        property_count: 0,
        vtable: &raw const layer_vtable,
        user_data: core::ptr::null_mut(),
        reports_content_elevation: false,
        reads_style_images: false,
        participates_in_placement: false,
    };
    let source_options = mln_plugin_source_type_options {
        size: size_of::<mln_plugin_source_type_options>() as u32,
        name: bv("test.noop-source"),
        kind: MLN_PLUGIN_SOURCE_KIND_GEOMETRY,
        ..zeroed()
    };
    let source_handler = mln_plugin_source_handler {
        size: size_of::<mln_plugin_source_handler>() as u32,
        fetch_tile: Some(dummy_source_fetch),
        ..zeroed()
    };

    let mut builder = handles::NULL;
    let mut reg = handles::NULL;
    // SAFETY: local handles and descriptors.
    unsafe {
        assert_eq!(mln_registry_builder_create(&raw mut builder, NO_DIAG), MLN_STATUS_OK);
        assert_eq!(mln_registry_builder_register_builtins(builder, NO_DIAG), MLN_STATUS_OK);
        assert_eq!(
            mln_registry_builder_register_source_type(
                builder,
                &raw const source_options,
                &raw const source_handler,
                NO_DIAG
            ),
            MLN_STATUS_OK
        );
        assert_eq!(mln_registry_builder_register_layer_type(builder, &raw const layer_desc, NO_DIAG), MLN_STATUS_OK);
        assert_eq!(mln_registry_builder_build(builder, &raw mut reg, NO_DIAG), MLN_STATUS_OK);
        mln_registry_builder_release(builder);
    }

    let runtime = create_runtime_with_registry(reg);
    let map = create_map(runtime, &map_options(1.0));
    let style = r#"{
        "version": 8,
        "sources": { "bad": { "type": "test.noop-source" } },
        "layers": [
            { "id": "bg", "type": "background", "paint": { "background-color": "red" } },
            { "id": "bad", "type": "test.failing-layer", "source": "bad" }
        ]
    }"#;
    let styled = Waiter::new();
    // SAFETY: local style view and completion.
    let status = unsafe { mln_map_set_style_json(map, bv(style), &raw const styled.descriptor, NO_DIAG) };
    assert_eq!((status, styled.status()), (MLN_STATUS_OK, MLN_STATUS_OK));

    let session = attach_offscreen(map, 16, 16);
    assert_eq!(demand(session, MLN_FRAME_DEMAND_FORCE, 1), MLN_STATUS_OK);
    assert_eq!(wait_for_result(session).disposition, MLN_RENDER_RESULT_RENDERED);
    assert_eq!(read_pixel(session), (MLN_STATUS_OK, Some((16, 16, [255, 0, 0, 255]))));

    release_session(session);
    release_map(map);
    release_runtime(runtime);
    // SAFETY: live handle.
    unsafe { mln_registry_release(reg) };
}

// ---------------------------------------------------------------------------
// 5. Raw-GPU `Draws::lend` + `AfterGpu` lifecycle (including Metal fields)
// ---------------------------------------------------------------------------

struct LendTypeState {
    events: Mutex<Vec<&'static str>>,
    frame_ok: AtomicBool,
    #[cfg(backend_metal)]
    metal_ok: AtomicBool,
    gpu_end_completed: AtomicUsize,
    gpu_end_lost: AtomicUsize,
    gpu_end_releases: AtomicUsize,
}

struct LendInstance {
    after_gpu: *mut mln_plugin_after_gpu,
}

unsafe extern "C" fn lend_create_instance(
    _ud: *mut c_void,
    _layer: *const mln_plugin_evaluated_layer,
    out: *mut *mut c_void,
) -> mln_status {
    let inst = Box::new(LendInstance { after_gpu: core::ptr::null_mut() });
    // SAFETY: caller provides writable out pointer.
    unsafe { out.write(Box::into_raw(inst).cast()) };
    MLN_STATUS_OK
}

unsafe extern "C" fn on_gpu_end(ud: *mut c_void, end: mln_plugin_gpu_end) {
    // SAFETY: `ud` is `&LendTypeState`.
    unsafe {
        let state = &*ud.cast::<LendTypeState>();
        if end == MLN_PLUGIN_GPU_END_COMPLETED {
            state.gpu_end_completed.fetch_add(1, Ordering::SeqCst);
            state.events.lock().push("completed");
        } else if end == MLN_PLUGIN_GPU_END_CONTEXT_LOST {
            state.gpu_end_lost.fetch_add(1, Ordering::SeqCst);
            state.events.lock().push("lost");
        }
    }
}

unsafe extern "C" fn on_gpu_end_release(ud: *mut c_void) {
    // SAFETY: `ud` is `&LendTypeState`.
    unsafe {
        (*ud.cast::<LendTypeState>()).gpu_end_releases.fetch_add(1, Ordering::SeqCst);
    }
}

unsafe extern "C" fn lend_destroy_instance(ud: *mut c_void, inst: *mut c_void) {
    // SAFETY: `ud` is `&LendTypeState`, `inst` is owned `Box<LendInstance>`.
    unsafe {
        let inst = Box::from_raw(inst.cast::<LendInstance>());
        if !inst.after_gpu.is_null() {
            // Rejected handler must not invoke callback or release_user_data.
            let bad = mln_plugin_gpu_end_handler {
                size: 0,
                callback: Some(on_gpu_end),
                user_data: ud,
                release_user_data: Some(on_gpu_end_release),
            };
            assert_eq!(mln_plugin_after_gpu_push(inst.after_gpu, &raw const bad), MLN_STATUS_INVALID_ARGUMENT);
            let handler = mln_plugin_gpu_end_handler {
                size: size_of::<mln_plugin_gpu_end_handler>() as u32,
                callback: Some(on_gpu_end),
                user_data: ud,
                release_user_data: Some(on_gpu_end_release),
            };
            assert_eq!(mln_plugin_after_gpu_push(inst.after_gpu, &raw const handler), MLN_STATUS_OK);
            mln_plugin_after_gpu_release(inst.after_gpu);
        }
    }
}

unsafe extern "C" fn lend_evaluate(
    _ud: *mut c_void,
    _inst: *mut c_void,
    _cx: *const mln_plugin_evaluate_cx,
    out: *mut mln_plugin_evaluation_result,
) {
    // SAFETY: host-provided output struct.
    unsafe { (*out).passes = MLN_PLUGIN_RENDER_PASS_TRANSLUCENT };
}

unsafe extern "C" fn lend_prepare(
    _ud: *mut c_void,
    _inst: *mut c_void,
    _cx: *mut mln_plugin_prepare_cx,
    draws: *mut mln_plugin_draws,
) {
    // SAFETY: host-provided draws pointer.
    unsafe {
        assert_eq!(mln_plugin_draws_lend(draws, MLN_PLUGIN_LEND_AT_BEFORE_PASSES), MLN_STATUS_OK);
        assert_eq!(mln_plugin_draws_lend(draws, MLN_PLUGIN_LEND_AT_PASS), MLN_STATUS_OK);
    }
}

unsafe extern "C" fn lend_draw(ud: *mut c_void, inst: *mut c_void, params: *const mln_plugin_lend_parameters) {
    // SAFETY: host-provided pointers valid for this call.
    unsafe {
        let state = &*ud.cast::<LendTypeState>();
        let inst = &mut *inst.cast::<LendInstance>();
        let p = &*params;
        assert!(!p.after_gpu.is_null());
        if inst.after_gpu.is_null() {
            inst.after_gpu = mln_plugin_after_gpu_clone(p.after_gpu);
            assert!(!inst.after_gpu.is_null());
        }
        if p.at == MLN_PLUGIN_LEND_AT_BEFORE_PASSES {
            state.events.lock().push("before_passes");
            #[cfg(backend_metal)]
            {
                let stage = p.data.before_passes;
                if stage.backend == crate::generated::types::MLN_RENDER_BACKEND_METAL {
                    let enc = stage.encoder.metal;
                    assert!(!enc.command_buffer.is_null());
                }
            }
        } else if p.at == MLN_PLUGIN_LEND_AT_PASS {
            state.events.lock().push("pass");
            let stage = p.data.pass;
            if p.frame.width == 32
                && p.frame.height == 32
                && p.frame.view.extent.width == 32
                && p.frame.view.extent.height == 32
                && stage.layer_depth > p.frame.frame_projection.far_depth
                && stage.layer_depth <= 1.0
            {
                state.frame_ok.store(true, Ordering::SeqCst);
            }
            #[cfg(backend_metal)]
            if stage.backend == crate::generated::types::MLN_RENDER_BACKEND_METAL {
                let pass = stage.pass.metal;
                if !pass.encoder.is_null() && !pass.command_buffer.is_null() && pass.color_format != 0 {
                    state.metal_ok.store(true, Ordering::SeqCst);
                }
            }
        }
    }
}

#[test]
fn plugin_layer_lend_and_after_gpu_lifecycle() {
    let state: &'static LendTypeState = Box::leak(Box::new(LendTypeState {
        events: Mutex::new(Vec::new()),
        frame_ok: AtomicBool::new(false),
        #[cfg(backend_metal)]
        metal_ok: AtomicBool::new(false),
        gpu_end_completed: AtomicUsize::new(0),
        gpu_end_lost: AtomicUsize::new(0),
        gpu_end_releases: AtomicUsize::new(0),
    }));

    let vtable = mln_plugin_layer_vtable {
        size: size_of::<mln_plugin_layer_vtable>() as u32,
        create_instance: Some(lend_create_instance),
        destroy_instance: Some(lend_destroy_instance),
        evaluate: Some(lend_evaluate),
        prepare: Some(lend_prepare),
        lend: Some(lend_draw),
        ..zeroed()
    };
    let desc = mln_plugin_layer_type_desc {
        size: size_of::<mln_plugin_layer_type_desc>() as u32,
        name: bv("test.lend-layer"),
        input: MLN_PLUGIN_LAYER_INPUT_FRAME,
        is_volume: false,
        tile_order: MLN_PLUGIN_TILE_ORDER_BY_ID,
        terrain_mode: MLN_PLUGIN_TERRAIN_FLAT,
        properties: core::ptr::null(),
        property_count: 0,
        vtable: &raw const vtable,
        user_data: core::ptr::from_ref(state).cast_mut().cast(),
        reports_content_elevation: false,
        reads_style_images: false,
        participates_in_placement: false,
    };

    let (mut builder, mut reg) = (handles::NULL, handles::NULL);
    // SAFETY: local handles and descriptors.
    unsafe {
        assert_eq!(mln_registry_builder_create(&raw mut builder, NO_DIAG), MLN_STATUS_OK);
        assert_eq!(mln_registry_builder_register_builtins(builder, NO_DIAG), MLN_STATUS_OK);
        assert_eq!(mln_registry_builder_register_layer_type(builder, &raw const desc, NO_DIAG), MLN_STATUS_OK);
        assert_eq!(mln_registry_builder_build(builder, &raw mut reg, NO_DIAG), MLN_STATUS_OK);
        mln_registry_builder_release(builder);
    }

    let runtime = create_runtime_with_registry(reg);
    let map = create_map(runtime, &map_options(1.0));
    let style = r#"{
        "version": 8,
        "sources": {},
        "layers": [
            { "id": "bg", "type": "background", "paint": { "background-color": "red" } },
            { "id": "lender", "type": "test.lend-layer" }
        ]
    }"#;
    let styled = Waiter::new();
    // SAFETY: local arguments.
    let status = unsafe { mln_map_set_style_json(map, bv(style), &raw const styled.descriptor, NO_DIAG) };
    assert_eq!((status, styled.status()), (MLN_STATUS_OK, MLN_STATUS_OK));

    // Session 1: render, remove layer -> COMPLETED fires on next frame.
    let session1 = attach_offscreen(map, 32, 32);
    assert_eq!(demand(session1, MLN_FRAME_DEMAND_FORCE, 1), MLN_STATUS_OK);
    assert_eq!(wait_for_result(session1).disposition, MLN_RENDER_RESULT_RENDERED);
    assert!(state.frame_ok.load(Ordering::SeqCst));
    #[cfg(backend_metal)]
    assert!(state.metal_ok.load(Ordering::SeqCst), "Metal lend pass should expose device/cmdbuf/encoder");

    let removed = Waiter::new();
    // SAFETY: local arguments.
    let status = unsafe { mln_map_remove_style_layer(map, bv("lender"), &raw const removed.descriptor, NO_DIAG) };
    assert_eq!((status, removed.status()), (MLN_STATUS_OK, MLN_STATUS_OK));
    assert_eq!(demand(session1, MLN_FRAME_DEMAND_FORCE, 2), MLN_STATUS_OK);
    assert_eq!(wait_for_result(session1).disposition, MLN_RENDER_RESULT_RENDERED);
    release_session(session1);

    assert_eq!(state.gpu_end_completed.load(Ordering::SeqCst), 1);
    assert_eq!(state.gpu_end_lost.load(Ordering::SeqCst), 0);
    assert_eq!(state.gpu_end_releases.load(Ordering::SeqCst), 1);
    {
        let events = state.events.lock();
        assert_eq!(&*events, &["before_passes", "pass", "completed"]);
    }

    // Session 2: restore style, render, abandon -> CONTEXT_LOST fires.
    let restyled = Waiter::new();
    // SAFETY: local arguments.
    let status = unsafe { mln_map_set_style_json(map, bv(style), &raw const restyled.descriptor, NO_DIAG) };
    assert_eq!((status, restyled.status()), (MLN_STATUS_OK, MLN_STATUS_OK));
    let session2 = attach_offscreen(map, 32, 32);
    assert_eq!(demand(session2, MLN_FRAME_DEMAND_FORCE, 1), MLN_STATUS_OK);
    assert_eq!(wait_for_result(session2).disposition, MLN_RENDER_RESULT_RENDERED);
    let mut abandoned = mln_render_abandon_result { size: size_of::<mln_render_abandon_result>() as u32, ..zeroed() };
    // SAFETY: live session and local output struct.
    assert_eq!(unsafe { mln_render_session_abandon(session2, &raw mut abandoned, NO_DIAG) }, MLN_STATUS_OK);
    release_session(session2);

    assert_eq!(state.gpu_end_completed.load(Ordering::SeqCst), 1);
    assert_eq!(state.gpu_end_lost.load(Ordering::SeqCst), 1);
    assert_eq!(state.gpu_end_releases.load(Ordering::SeqCst), 2);

    release_map(map);
    release_runtime(runtime);
    // SAFETY: live handle.
    unsafe { mln_registry_release(reg) };
}

// ---------------------------------------------------------------------------
// 6. Delivery queue + MVT/empty/missing/fail + invalidation commands
// ---------------------------------------------------------------------------

// One MVT tile holding layer "points" with one point feature at the center.
const MVT_POINT_TILE: &[u8] = &[
    0x1a, 0x1a, 0x78, 0x02, 0x0a, 0x06, b'p', b'o', b'i', b'n', b't', b's', 0x12, 0x0b, 0x08, 0x01, 0x18, 0x01, 0x22,
    0x05, 0x09, 0x80, 0x20, 0x80, 0x20, 0x28, 0x80, 0x20,
];

struct QueuedSourceState {
    pending: Mutex<Vec<(mln_canonical_tile_id, mln_tile_request)>>,
    cancels: AtomicUsize,
    releases: AtomicUsize,
}

unsafe extern "C" fn queued_fetch(ud: *mut c_void, info: *const mln_plugin_tile_fetch_info, request: mln_tile_request) {
    // SAFETY: `ud` is `&QueuedSourceState`, `info` is valid for this call.
    unsafe {
        let state = &*ud.cast::<QueuedSourceState>();
        state.pending.lock().push(((*info).tile_id, request));
    }
}

unsafe extern "C" fn queued_cancel(ud: *mut c_void, _info: *const mln_plugin_tile_cancel_info) {
    // SAFETY: `ud` is `&QueuedSourceState`.
    unsafe {
        (*ud.cast::<QueuedSourceState>()).cancels.fetch_add(1, Ordering::SeqCst);
    }
}

unsafe extern "C" fn queued_release(ud: *mut c_void) {
    // SAFETY: `ud` is `&QueuedSourceState`.
    unsafe {
        (*ud.cast::<QueuedSourceState>()).releases.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn plugin_source_delivery_queue_formats_and_invalidation() {
    let state: &'static QueuedSourceState = Box::leak(Box::new(QueuedSourceState {
        pending: Mutex::new(Vec::new()),
        cancels: AtomicUsize::new(0),
        releases: AtomicUsize::new(0),
    }));

    let mut queue = handles::NULL;
    let queue_opts = mln_delivery_queue_options { size: size_of::<mln_delivery_queue_options>() as u32, ..zeroed() };
    let (mut builder, mut reg) = (handles::NULL, handles::NULL);
    // SAFETY: local handles and descriptors.
    unsafe {
        assert_eq!(mln_delivery_queue_create(&raw const queue_opts, &raw mut queue, NO_DIAG), MLN_STATUS_OK);
        assert_eq!(mln_registry_builder_create(&raw mut builder, NO_DIAG), MLN_STATUS_OK);
        assert_eq!(mln_registry_builder_register_builtins(builder, NO_DIAG), MLN_STATUS_OK);
        let opts = mln_plugin_source_type_options {
            size: size_of::<mln_plugin_source_type_options>() as u32,
            name: bv("test.queued-source"),
            kind: MLN_PLUGIN_SOURCE_KIND_GEOMETRY,
            ..zeroed()
        };
        let handler = mln_plugin_source_handler {
            size: size_of::<mln_plugin_source_handler>() as u32,
            fetch_tile: Some(queued_fetch),
            cancel_tile: Some(queued_cancel),
            user_data: core::ptr::from_ref(state).cast_mut().cast(),
            release_user_data: Some(queued_release),
            queue,
        };
        assert_eq!(
            mln_registry_builder_register_source_type(builder, &raw const opts, &raw const handler, NO_DIAG),
            MLN_STATUS_OK
        );
        assert_eq!(mln_registry_builder_build(builder, &raw mut reg, NO_DIAG), MLN_STATUS_OK);
        mln_registry_builder_release(builder);
    }

    let runtime = create_runtime_with_registry(reg);
    let map = create_map(runtime, &map_options(1.0));
    let style = r#"{
        "version": 8,
        "sources": { "qs": { "type": "test.queued-source" } },
        "layers": [
            { "id": "bg", "type": "background", "paint": { "background-color": "black" } },
            { "id": "dots", "type": "circle", "source": "qs", "source-layer": "points", "paint": { "circle-radius": 32, "circle-color": "rgb(0, 255, 0)" } }
        ]
    }"#;
    let styled = Waiter::new();
    // SAFETY: local arguments.
    let status = unsafe { mln_map_set_style_json(map, bv(style), &raw const styled.descriptor, NO_DIAG) };
    assert_eq!((status, styled.status()), (MLN_STATUS_OK, MLN_STATUS_OK));

    let session = attach_offscreen(map, 32, 32);
    let mut token = 1u64;
    assert_eq!(demand(session, MLN_FRAME_DEMAND_FORCE, token), MLN_STATUS_OK);
    assert_eq!(wait_for_result(session).disposition, MLN_RENDER_RESULT_RENDERED);

    // Fetch callback must NOT have run before dispatching the delivery queue!
    assert!(state.pending.lock().is_empty(), "queued fetch must wait for dispatch");
    while state.pending.lock().is_empty() {
        // SAFETY: live queue handle.
        assert_eq!(unsafe { mln_delivery_queue_dispatch(queue, NO_DIAG) }, MLN_STATUS_OK);
        if state.pending.lock().is_empty() {
            std::thread::yield_now();
        }
    }

    // 1. Answer first request with error, then invalidate tile to trigger refetch.
    let (tile_id, req1) = state.pending.lock().remove(0);
    // SAFETY: live request handle.
    assert_eq!(unsafe { deliver_response(req1, tile_response_error("temporary", false)) }, MLN_STATUS_OK);
    // Consumes=always: calling again returns INVALID_STATE.
    // SAFETY: consumed handle.
    assert_eq!(unsafe { deliver_response(req1, tile_response_missing()) }, MLN_STATUS_INVALID_STATE);

    let inv = Waiter::new();
    // SAFETY: local arguments.
    let status = unsafe { mln_map_invalidate_source_tile(map, bv("qs"), tile_id, &raw const inv.descriptor, NO_DIAG) };
    assert_eq!((status, inv.status()), (MLN_STATUS_OK, MLN_STATUS_OK));

    // Pump frame & dispatch until refetch arrives.
    token += 1;
    assert_eq!(demand(session, MLN_FRAME_DEMAND_FORCE, token), MLN_STATUS_OK);
    let _ = wait_for_result(session);
    while state.pending.lock().is_empty() {
        // SAFETY: live queue handle.
        assert_eq!(unsafe { mln_delivery_queue_dispatch(queue, NO_DIAG) }, MLN_STATUS_OK);
        if state.pending.lock().is_empty() {
            std::thread::yield_now();
        }
    }

    // 2. Answer with empty, then invalidate region to trigger refetch.
    let (_, req2) = state.pending.lock().remove(0);
    // SAFETY: live request handle.
    assert_eq!(unsafe { deliver_response(req2, tile_response_empty(zeroed())) }, MLN_STATUS_OK);

    let region = mln_lat_lng_bounds {
        southwest: mln_lat_lng { latitude: -10.0, longitude: -10.0 },
        northeast: mln_lat_lng { latitude: 10.0, longitude: 10.0 },
    };
    let inv_region = Waiter::new();
    // SAFETY: local arguments.
    let status =
        unsafe { mln_map_invalidate_source_region(map, bv("qs"), region, &raw const inv_region.descriptor, NO_DIAG) };
    assert_eq!((status, inv_region.status()), (MLN_STATUS_OK, MLN_STATUS_OK));

    token += 1;
    assert_eq!(demand(session, MLN_FRAME_DEMAND_FORCE, token), MLN_STATUS_OK);
    let _ = wait_for_result(session);
    while state.pending.lock().is_empty() {
        // SAFETY: live queue handle.
        assert_eq!(unsafe { mln_delivery_queue_dispatch(queue, NO_DIAG) }, MLN_STATUS_OK);
        if state.pending.lock().is_empty() {
            std::thread::yield_now();
        }
    }

    // 3. Answer with MVT point tile + tile times; verify circle renders green.
    let (_, req3) = state.pending.lock().remove(0);
    let times = mln_plugin_tile_times {
        fields: MLN_PLUGIN_TILE_TIMES_MODIFIED | MLN_PLUGIN_TILE_TIMES_EXPIRES,
        modified_unix_ms: 1_700_000_000_000,
        expires_unix_ms: 1_800_000_000_000,
    };
    // SAFETY: live request handle and static MVT bytes.
    assert_eq!(unsafe { deliver_response(req3, tile_response_mvt(MVT_POINT_TILE, times)) }, MLN_STATUS_OK);

    render_until_pixel(session, &mut token, 32, [0, 255, 0, 255]);

    // 4. Clear source tiles -> refetches again; exercise MLT delivery with empty bytes.
    let cleared = Waiter::new();
    // SAFETY: local arguments.
    let status = unsafe { mln_map_clear_source_tiles(map, bv("qs"), &raw const cleared.descriptor, NO_DIAG) };
    assert_eq!((status, cleared.status()), (MLN_STATUS_OK, MLN_STATUS_OK));

    token += 1;
    assert_eq!(demand(session, MLN_FRAME_DEMAND_FORCE, token), MLN_STATUS_OK);
    let _ = wait_for_result(session);
    while state.pending.lock().is_empty() {
        // SAFETY: live queue handle.
        assert_eq!(unsafe { mln_delivery_queue_dispatch(queue, NO_DIAG) }, MLN_STATUS_OK);
        if state.pending.lock().is_empty() {
            std::thread::yield_now();
        }
    }
    let (_, req4) = state.pending.lock().remove(0);
    // SAFETY: live request handle.
    assert_eq!(unsafe { deliver_response(req4, tile_response_mlt(b"", zeroed())) }, MLN_STATUS_OK);

    // Tear down everything and dispatch the queue to observe `release_user_data`.
    for (_, leftover) in state.pending.lock().drain(..) {
        mln_tile_request_release(leftover);
    }
    release_session(session);
    release_map(map);
    release_runtime(runtime);
    // SAFETY: live handle.
    unsafe { mln_registry_release(reg) };
    // Drain any queued cancels + release_user_data.
    while state.releases.load(Ordering::SeqCst) == 0 {
        // SAFETY: live queue handle.
        assert_eq!(unsafe { mln_delivery_queue_dispatch(queue, NO_DIAG) }, MLN_STATUS_OK);
        if state.releases.load(Ordering::SeqCst) == 0 {
            std::thread::yield_now();
        }
    }
    assert_eq!(state.releases.load(Ordering::SeqCst), 1, "release_user_data must run once on the delivery queue");
    assert!(state.cancels.load(Ordering::SeqCst) >= 1, "cancel_tile should have fired on invalidation/clear");
    mln_delivery_queue_release(queue);
}

// ---------------------------------------------------------------------------
// 7. Raster plugin source delivering an encoded PNG image
// ---------------------------------------------------------------------------

// Valid 1x1 opaque green RGBA PNG (0, 255, 0, 255).
const GREEN_PNG_1X1: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 31, 21, 196,
    137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 96, 248, 207, 240, 31, 0, 4, 1, 1, 255, 113, 235, 71, 229, 0, 0, 0,
    0, 73, 69, 78, 68, 174, 66, 96, 130,
];

struct RasterSourceState {
    fetches: AtomicUsize,
    releases: Releases,
}

unsafe extern "C" fn raster_source_fetch(
    ud: *mut c_void,
    _info: *const mln_plugin_tile_fetch_info,
    request: mln_tile_request,
) {
    // SAFETY: `ud` is `&RasterSourceState`.
    unsafe {
        (*ud.cast::<RasterSourceState>()).fetches.fetch_add(1, Ordering::SeqCst);
        let _ = deliver_response(request, tile_response_encoded_image(GREEN_PNG_1X1, zeroed()));
    }
}

unsafe extern "C" fn raster_source_release(ud: *mut c_void) {
    // SAFETY: `ud` is `&RasterSourceState`.
    unsafe {
        (*ud.cast::<RasterSourceState>()).releases.add();
    }
}

#[test]
fn plugin_source_raster_delivers_encoded_image() {
    let state: &'static RasterSourceState =
        Box::leak(Box::new(RasterSourceState { fetches: AtomicUsize::new(0), releases: Releases::default() }));

    let (mut builder, mut reg) = (handles::NULL, handles::NULL);
    // SAFETY: local handles and descriptors.
    unsafe {
        assert_eq!(mln_registry_builder_create(&raw mut builder, NO_DIAG), MLN_STATUS_OK);
        assert_eq!(mln_registry_builder_register_builtins(builder, NO_DIAG), MLN_STATUS_OK);
        let opts = mln_plugin_source_type_options {
            size: size_of::<mln_plugin_source_type_options>() as u32,
            fields: MLN_PLUGIN_SOURCE_TYPE_OPTION_TILE_SIZE,
            name: bv("test.raster-plugin"),
            kind: MLN_PLUGIN_SOURCE_KIND_RASTER,
            tile_size: 256,
            ..zeroed()
        };
        let handler = mln_plugin_source_handler {
            size: size_of::<mln_plugin_source_handler>() as u32,
            fetch_tile: Some(raster_source_fetch),
            cancel_tile: None,
            user_data: core::ptr::from_ref(state).cast_mut().cast(),
            release_user_data: Some(raster_source_release),
            queue: handles::NULL,
        };
        assert_eq!(
            mln_registry_builder_register_source_type(builder, &raw const opts, &raw const handler, NO_DIAG),
            MLN_STATUS_OK
        );
        assert_eq!(mln_registry_builder_build(builder, &raw mut reg, NO_DIAG), MLN_STATUS_OK);
        mln_registry_builder_release(builder);
    }

    let runtime = create_runtime_with_registry(reg);
    let map = create_map(runtime, &map_options(1.0));
    let style = r#"{
        "version": 8,
        "sources": { "rs": { "type": "test.raster-plugin" } },
        "layers": [
            { "id": "bg", "type": "background", "paint": { "background-color": "red" } },
            { "id": "ras", "type": "raster", "source": "rs" }
        ]
    }"#;
    let styled = Waiter::new();
    // SAFETY: local arguments.
    let status = unsafe { mln_map_set_style_json(map, bv(style), &raw const styled.descriptor, NO_DIAG) };
    assert_eq!((status, styled.status()), (MLN_STATUS_OK, MLN_STATUS_OK));

    let session = attach_offscreen(map, 16, 16);
    let mut token = 1u64;
    assert_eq!(demand(session, MLN_FRAME_DEMAND_FORCE, token), MLN_STATUS_OK);
    assert_eq!(wait_for_result(session).disposition, MLN_RENDER_RESULT_RENDERED);

    render_until_pixel(session, &mut token, 16, [0, 255, 0, 255]);
    assert!(state.fetches.load(Ordering::SeqCst) >= 1);

    release_session(session);
    release_map(map);
    release_runtime(runtime);
    // SAFETY: live handle.
    unsafe { mln_registry_release(reg) };
    assert_eq!(state.releases.wait(), 1);
}

// ---------------------------------------------------------------------------
// 8. Restyling a plugin source with changed custom JSON properties
// ---------------------------------------------------------------------------

unsafe extern "C" fn custom_json_fetch(
    _ud: *mut c_void,
    info: *const mln_plugin_tile_fetch_info,
    request: mln_tile_request,
) {
    // SAFETY: `info` is valid for this call.
    unsafe {
        let info = &*info;
        let opts = if !info.options_json.data.is_null() && info.options_json.size > 0 {
            core::str::from_utf8(core::slice::from_raw_parts(
                info.options_json.data.cast::<u8>(),
                info.options_json.size,
            ))
            .unwrap_or("")
        } else {
            ""
        };
        let color = if opts.contains("\"green\"") { "green" } else { "blue" };
        let geojson = format!(
            r#"{{"type":"FeatureCollection","features":[{{"type":"Feature","geometry":{{"type":"Point","coordinates":[0,0]}},"properties":{{"color":"{color}"}}}}]}}"#
        );
        let _ = deliver_response(request, tile_response_geojson(&geojson, zeroed()));
    }
}

#[test]
fn plugin_source_restyle_with_changed_custom_json_clears_tiles_and_updates_options() {
    let (mut builder, mut reg) = (handles::NULL, handles::NULL);
    // SAFETY: local handles and descriptors.
    unsafe {
        assert_eq!(mln_registry_builder_create(&raw mut builder, NO_DIAG), MLN_STATUS_OK);
        assert_eq!(mln_registry_builder_register_builtins(builder, NO_DIAG), MLN_STATUS_OK);
        let opts = mln_plugin_source_type_options {
            size: size_of::<mln_plugin_source_type_options>() as u32,
            name: bv("test.custom-json-source"),
            kind: MLN_PLUGIN_SOURCE_KIND_GEOMETRY,
            ..zeroed()
        };
        let handler = mln_plugin_source_handler {
            size: size_of::<mln_plugin_source_handler>() as u32,
            fetch_tile: Some(custom_json_fetch),
            ..zeroed()
        };
        assert_eq!(
            mln_registry_builder_register_source_type(builder, &raw const opts, &raw const handler, NO_DIAG),
            MLN_STATUS_OK
        );
        assert_eq!(mln_registry_builder_build(builder, &raw mut reg, NO_DIAG), MLN_STATUS_OK);
        mln_registry_builder_release(builder);
    }

    let runtime = create_runtime_with_registry(reg);
    let map = create_map(runtime, &map_options(1.0));
    let style_for = |tag: &str| {
        format!(
            r#"{{
                "version": 8,
                "sources": {{ "s": {{ "type": "test.custom-json-source", "color_tag": "{tag}" }} }},
                "layers": [
                    {{ "id": "bg", "type": "background", "paint": {{ "background-color": "black" }} }},
                    {{
                        "id": "dots",
                        "type": "circle",
                        "source": "s",
                        "paint": {{
                            "circle-radius": 32,
                            "circle-color": ["match", ["get", "color"], "green", "rgb(0, 255, 0)", "rgb(0, 0, 255)"]
                        }}
                    }}
                ]
            }}"#
        )
    };

    let styled1 = Waiter::new();
    let s1 = style_for("blue");
    // SAFETY: local arguments.
    let status = unsafe { mln_map_set_style_json(map, bv(&s1), &raw const styled1.descriptor, NO_DIAG) };
    assert_eq!((status, styled1.status()), (MLN_STATUS_OK, MLN_STATUS_OK));

    let session = attach_offscreen(map, 16, 16);
    let mut token = 1u64;
    assert_eq!(demand(session, MLN_FRAME_DEMAND_FORCE, token), MLN_STATUS_OK);
    assert_eq!(wait_for_result(session).disposition, MLN_RENDER_RESULT_RENDERED);
    render_until_pixel(session, &mut token, 16, [0, 0, 255, 255]);

    // Restyle with the exact same source ID and standard options, changing ONLY
    // the custom JSON field `"color_tag"`.
    let styled2 = Waiter::new();
    let s2 = style_for("green");
    // SAFETY: local arguments.
    let status = unsafe { mln_map_set_style_json(map, bv(&s2), &raw const styled2.descriptor, NO_DIAG) };
    assert_eq!((status, styled2.status()), (MLN_STATUS_OK, MLN_STATUS_OK));

    token += 1;
    assert_eq!(demand(session, MLN_FRAME_DEMAND_FORCE, token), MLN_STATUS_OK);
    let _ = wait_for_result(session);
    render_until_pixel(session, &mut token, 16, [0, 255, 0, 255]);

    release_session(session);
    release_map(map);
    release_runtime(runtime);
    // SAFETY: live handle.
    unsafe { mln_registry_release(reg) };
}

#[test]
fn extract_registry_retains_source_callbacks_after_handle_release() {
    let releases = AtomicUsize::new(0);
    let (mut builder, mut reg) = (handles::NULL, handles::NULL);
    // SAFETY: local handles and descriptors.
    unsafe {
        assert_eq!(mln_registry_builder_create(&raw mut builder, NO_DIAG), MLN_STATUS_OK);
        let opts = mln_plugin_source_type_options {
            size: size_of::<mln_plugin_source_type_options>() as u32,
            name: bv("test.extracted-source"),
            kind: MLN_PLUGIN_SOURCE_KIND_GEOMETRY,
            ..zeroed()
        };
        let handler = mln_plugin_source_handler {
            size: size_of::<mln_plugin_source_handler>() as u32,
            fetch_tile: Some(dummy_source_fetch),
            cancel_tile: None,
            user_data: (&raw const releases).cast_mut().cast(),
            release_user_data: Some(count_release_user_data),
            queue: handles::NULL,
        };
        assert_eq!(
            mln_registry_builder_register_source_type(builder, &raw const opts, &raw const handler, NO_DIAG),
            MLN_STATUS_OK
        );
        assert_eq!(mln_registry_builder_build(builder, &raw mut reg, NO_DIAG), MLN_STATUS_OK);
        mln_registry_builder_release(builder);
    }

    let extracted = crate::extract_registry(reg).expect("extract live registry");
    // SAFETY: live handle.
    unsafe { mln_registry_release(reg) };
    assert_eq!(
        releases.load(Ordering::SeqCst),
        0,
        "source callbacks must remain alive while ExtractedRegistry is held"
    );
    let _arc = extracted.registry();
    drop(extracted);
    assert_eq!(releases.load(Ordering::SeqCst), 1, "source callbacks must release once ExtractedRegistry is dropped");
}

#[test]
fn offscreen_draw_group_pointers_stay_stable_when_adding_more_targets() {
    struct MultiTargetLayerState {
        program: mln_plugin_program,
        verified: AtomicBool,
    }

    unsafe extern "C" fn create_instance(
        _ud: *mut c_void,
        _layer: *const mln_plugin_evaluated_layer,
        out: *mut *mut c_void,
    ) -> mln_status {
        // SAFETY: caller provides writable out pointer.
        unsafe { out.write(core::ptr::null_mut()) };
        MLN_STATUS_OK
    }

    unsafe extern "C" fn destroy_instance(_ud: *mut c_void, _inst: *mut c_void) {}

    unsafe extern "C" fn evaluate(
        _ud: *mut c_void,
        _inst: *mut c_void,
        _cx: *const mln_plugin_evaluate_cx,
        out: *mut mln_plugin_evaluation_result,
    ) {
        // SAFETY: caller provides writable out pointer.
        unsafe {
            out.write(mln_plugin_evaluation_result {
                size: size_of::<mln_plugin_evaluation_result>() as u32,
                passes: MLN_PLUGIN_RENDER_PASS_TRANSLUCENT,
                ..zeroed()
            });
        }
    }

    unsafe extern "C" fn prepare(
        ud: *mut c_void,
        _inst: *mut c_void,
        cx: *mut mln_plugin_prepare_cx,
        draws: *mut mln_plugin_draws,
    ) {
        const COUNT: usize = 8;
        // SAFETY: `ud` points to `MultiTargetLayerState` alive for the test.
        let state = unsafe { &*ud.cast::<MultiTargetLayerState>() };
        // SAFETY: valid borrowed pointers for `prepare`.
        unsafe {
            let res = mln_plugin_prepare_cx_resources(cx);
            assert!(!res.is_null());

            let main0 = mln_plugin_draws_main(draws);
            assert!(!main0.is_null());

            let mut targets: [*mut mln_plugin_target; COUNT] = [core::ptr::null_mut(); COUNT];
            let mut groups: [*mut mln_plugin_draw_group; COUNT] = [core::ptr::null_mut(); COUNT];
            let clear = mln_plugin_color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };

            // Obtain all offscreen draw-group pointers before writing to any of them so
            // adding later targets forces `Draws`'s internal target vector to reallocate.
            for i in 0..COUNT {
                assert_eq!(
                    mln_plugin_resources_create_target(
                        res,
                        4,
                        4,
                        MLN_PLUGIN_TEXTURE_CHANNEL_UNSIGNED_BYTE,
                        clear,
                        &raw mut targets[i],
                    ),
                    MLN_STATUS_OK
                );
                groups[i] = mln_plugin_draws_target(draws, targets[i]);
                assert!(!groups[i].is_null());
            }

            assert_eq!(mln_plugin_draws_main(draws), main0);
            assert_eq!(mln_plugin_draws_target(draws, targets[0]), groups[0]);

            // Every earlier pointer must remain valid for the rest of `prepare`.
            for (i, &group) in groups.iter().enumerate() {
                let ubo = SolidOverlayUbo { color: [(i as f32 + 1.0) / (COUNT as f32), 0.25, 0.5, 1.0] };
                assert_eq!(
                    mln_plugin_draw_group_set_block(
                        group,
                        state.program,
                        bv("props"),
                        mln_buffer_view { data: (&raw const ubo).cast(), size: size_of::<SolidOverlayUbo>() },
                    ),
                    MLN_STATUS_OK
                );
            }

            for target in targets {
                mln_plugin_target_release(target);
            }
        }
        state.verified.store(true, Ordering::SeqCst);
    }

    let program = create_solid_overlay_program();
    let state = MultiTargetLayerState { program, verified: AtomicBool::new(false) };
    let vtable = mln_plugin_layer_vtable {
        size: size_of::<mln_plugin_layer_vtable>() as u32,
        create_instance: Some(create_instance),
        destroy_instance: Some(destroy_instance),
        evaluate: Some(evaluate),
        prepare: Some(prepare),
        ..zeroed()
    };
    let layer_desc = mln_plugin_layer_type_desc {
        size: size_of::<mln_plugin_layer_type_desc>() as u32,
        name: bv("test.multi-target"),
        input: MLN_PLUGIN_LAYER_INPUT_FRAME,
        tile_order: MLN_PLUGIN_TILE_ORDER_BY_ID,
        terrain_mode: MLN_PLUGIN_TERRAIN_FLAT,
        vtable: &raw const vtable,
        user_data: (&raw const state).cast_mut().cast(),
        ..zeroed()
    };

    let (mut builder, mut reg) = (handles::NULL, handles::NULL);
    // SAFETY: local descriptors and handles.
    unsafe {
        assert_eq!(mln_registry_builder_create(&raw mut builder, NO_DIAG), MLN_STATUS_OK);
        assert_eq!(mln_registry_builder_register_builtins(builder, NO_DIAG), MLN_STATUS_OK);
        assert_eq!(mln_registry_builder_register_layer_type(builder, &raw const layer_desc, NO_DIAG), MLN_STATUS_OK);
        assert_eq!(mln_registry_builder_build(builder, &raw mut reg, NO_DIAG), MLN_STATUS_OK);
        mln_registry_builder_release(builder);
    }

    let runtime = create_runtime_with_registry(reg);
    let map = create_map(runtime, &map_options(1.0));
    let session = attach_offscreen(map, 16, 16);

    let style = r#"{"version":8,"sources":{},"layers":[{"id":"mt","type":"test.multi-target"}]}"#;
    let styled = Waiter::new();
    // SAFETY: local arguments.
    let status = unsafe { mln_map_set_style_json(map, bv(style), &raw const styled.descriptor, NO_DIAG) };
    assert_eq!((status, styled.status()), (MLN_STATUS_OK, MLN_STATUS_OK));

    assert_eq!(demand(session, MLN_FRAME_DEMAND_FORCE, 1), MLN_STATUS_OK);
    assert_eq!(wait_for_result(session).disposition, MLN_RENDER_RESULT_RENDERED);
    assert!(state.verified.load(Ordering::SeqCst), "prepare callback did not run");

    release_session(session);
    release_map(map);
    release_runtime(runtime);
    // SAFETY: live handles.
    unsafe {
        mln_registry_release(reg);
        mln_plugin_program_release(program);
    }
}
