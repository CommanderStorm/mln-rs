// Custom planar CRS projections registered over the memory-isolated Plugin ABI
// (`maplibre_plugin_abi.h`): validation, user-data lifecycle, coordinate
// conversion, planar meters-per-unit scaling, and tile fetch projection
// metadata.

#include <maplibre_plugin_abi.h>
#include <math.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>

#include "support/style.h"
#include "support/test_support.h"

typedef struct projection_state {
  atomic_int forward_calls;
  atomic_int inverse_calls;
  atomic_int releases;
} projection_state;

static mln_status planar_projection_invoke(
  void* plugin_data, uint32_t opcode, uint64_t handle, mln_buffer_view request,
  mln_buffer_view payload, const mln_plugin_reply_writer* out_reply,
  mln_diagnostic* out_diagnostic
) {
  (void)handle;
  (void)request;
  (void)out_diagnostic;
  projection_state* state = plugin_data;

  if (
    opcode != MLN_PLUGIN_GUEST_OP_PROJECTION_FORWARD &&
    opcode != MLN_PLUGIN_GUEST_OP_PROJECTION_INVERSE
  ) {
    return MLN_STATUS_UNSUPPORTED;
  }

  const size_t pair_bytes = 2 * sizeof(double);
  if (payload.size % pair_bytes != 0) {
    return MLN_STATUS_INVALID_ARGUMENT;
  }
  const size_t count = payload.size / pair_bytes;
  if (opcode == MLN_PLUGIN_GUEST_OP_PROJECTION_FORWARD) {
    if (state != NULL) atomic_fetch_add(&state->forward_calls, 1);
  } else {
    if (state != NULL) atomic_fetch_add(&state->inverse_calls, 1);
  }

  double stack_out[64 * 2];
  double* out = count <= 64 ? stack_out : malloc(payload.size);
  if (out == NULL) return MLN_STATUS_NATIVE_ERROR;

  for (size_t i = 0; i < count; ++i) {
    double pair[2] = {0.0, 0.0};
    memcpy(pair, payload.data + (i * pair_bytes), pair_bytes);
    // Forward swaps (lat, lng) -> (x=lng, y=lat);
    // Inverse swaps (x, y) -> (lat=y, lng=x).
    out[(i * 2) + 0] = pair[1];
    out[(i * 2) + 1] = pair[0];
  }

  mln_status status = MLN_STATUS_OK;
  if (out_reply != NULL && out_reply->write != NULL) {
    status = out_reply->write(
      out_reply->context, (mln_buffer_view){0},
      (mln_buffer_view){.data = (const char*)out, .size = payload.size}
    );
  }
  if (out != stack_out) free(out);
  return status;
}

static void release_state(void* user_data) {
  projection_state* state = user_data;
  if (state != NULL) atomic_fetch_add(&state->releases, 1);
}

typedef struct projection_register_args {
  const char* desc_json;
  mln_plugin_invoke_fn invoke;
  projection_state* state;
  mln_user_data_release release;
} projection_register_args;

static mln_status register_projection_entry(
  const mln_plugin_host* host, void* user_data, mln_buffer_view config,
  mln_diagnostic* out_diagnostic
) {
  (void)config;
  const projection_register_args* args = user_data;
  const mln_plugin_registration_callbacks callbacks = {
    .size = sizeof(mln_plugin_registration_callbacks),
    .flags = 0,
    .invoke = args->invoke,
    .user_data = args->state,
    .release_user_data = args->release,
  };
  return host->call(
    host->context, MLN_PLUGIN_HOST_OP_REGISTER_PROJECTION, 0,
    mln_buffer_view_from_cstr(args->desc_json),
    (mln_buffer_view){
      .data = (const char*)&callbacks,
      .size = sizeof(callbacks),
    },
    NULL, out_diagnostic
  );
}

static mln_status load_planar_projection(
  mln_registry_builder builder, const char* desc_json,
  mln_plugin_invoke_fn invoke, projection_state* state,
  mln_user_data_release release, mln_diagnostic* out_diagnostic
) {
  projection_register_args args = {
    .desc_json = desc_json,
    .invoke = invoke,
    .state = state,
    .release = release,
  };
  const mln_plugin_module module = {
    .size = sizeof(mln_plugin_module),
    .kind = MLN_PLUGIN_MODULE_KIND_ENTRY_POINT,
    .data.entry_point = {
      .entry = register_projection_entry,
      .user_data = &args,
    },
  };
  return mln_registry_builder_load_plugin(builder, &module, out_diagnostic);
}

static void a_registered_projection_converts_and_releases_user_data(void) {
  projection_state state = {0};
  mln_registry_builder builder = MLN_HANDLE_NULL;
  mln_registry registry = MLN_HANDLE_NULL;
  MLN_TEST_OK(mln_registry_builder_create(&builder, NULL));
  MLN_TEST_OK(mln_registry_builder_register_builtins(builder, NULL));

  static const char desc_json[] =
    "{"
    "\"name\":\"test:planar-half-m\","
    "\"tile_matrix_set\":{\"origin\":{\"x\":-90.0,\"y\":90.0},"
    "\"extent_at_zoom0\":180.0},"
    "\"valid_bounds\":{\"min\":{\"x\":-90.0,\"y\":-90.0},"
    "\"max\":{\"x\":90.0,\"y\":90.0}},"
    "\"latitude_range\":[-90.0,90.0],"
    "\"meters_per_unit\":0.5,"
    "\"distance_metric\":\"planar\""
    "}";
  MLN_TEST_OK_MESSAGE(
    load_planar_projection(
      builder, desc_json, planar_projection_invoke, &state, release_state,
      MLN_TEST_DIAGNOSTIC
    ),
    mln_test_last_error()
  );
  MLN_TEST_OK(mln_registry_builder_build(builder, &registry, NULL));
  mln_registry_builder_release(builder);

  mln_runtime runtime =
    mln_test_create_runtime_with_options((mln_runtime_options){
      .size = sizeof(mln_runtime_options),
      .registry = registry,
    });
  mln_registry_release(registry);

  mln_map map = mln_test_create_map(runtime);
  mln_test_load_style_and_wait(
    map, MLN_BUFFER_LITERAL(
           "{\"version\":8,\"projection\":{\"type\":\"test:planar-half-m\"},"
           "\"center\":[10,20],\"zoom\":0,\"sources\":{},\"layers\":[]}"
         )
  );

  mln_map_projection projection = MLN_HANDLE_NULL;
  MLN_TEST_OK_MESSAGE(
    mln_map_projection_create(map, NULL, &projection, MLN_TEST_DIAGNOSTIC),
    mln_test_last_error()
  );
  mln_screen_point pixel = {0};
  const mln_lat_lng target = {.latitude = 20.0, .longitude = 10.0};
  MLN_TEST_OK(
    mln_map_projection_pixel_for_lat_lng(projection, target, &pixel, NULL)
  );
  mln_lat_lng back = {0};
  MLN_TEST_OK(
    mln_map_projection_lat_lng_for_pixel(projection, pixel, &back, NULL)
  );
  TEST_ASSERT_DOUBLE_WITHIN(1e-4, target.latitude, back.latitude);
  TEST_ASSERT_DOUBLE_WITHIN(1e-4, target.longitude, back.longitude);

  // Planar world extent is 180 * 0.5 = 90 m across a 512 px zoom-0 tile.
  double mpp = 0.0;
  MLN_TEST_OK(mln_map_projection_meters_per_pixel_at_latitude(
    projection, target.latitude, &mpp, NULL
  ));
  TEST_ASSERT_DOUBLE_WITHIN(1e-3, 90.0 / 512.0, mpp);

  mln_map_projection_release(projection);
  mln_test_destroy_map(map);
  mln_test_destroy_runtime(runtime);
  TEST_ASSERT_TRUE(atomic_load(&state.forward_calls) > 0);
  TEST_ASSERT_TRUE(atomic_load(&state.inverse_calls) > 0);
  TEST_ASSERT_EQUAL_INT(1, atomic_load(&state.releases));
}

static void a_rejected_projection_registration_keeps_user_data(void) {
  projection_state state = {0};
  mln_registry_builder builder = MLN_HANDLE_NULL;
  MLN_TEST_OK(mln_registry_builder_create(&builder, NULL));

  // Bare reserved names are rejected without releasing user_data.
  static const char reserved_json[] =
    "{"
    "\"name\":\"identity\","
    "\"tile_matrix_set\":{\"origin\":{\"x\":-90.0,\"y\":90.0},"
    "\"extent_at_zoom0\":180.0},"
    "\"latitude_range\":[-90.0,90.0],"
    "\"meters_per_unit\":0.5,"
    "\"distance_metric\":\"planar\""
    "}";
  TEST_ASSERT_EQUAL_INT(
    MLN_STATUS_INVALID_ARGUMENT,
    load_planar_projection(
      builder, reserved_json, planar_projection_invoke, &state, release_state,
      NULL
    )
  );

  // Missing invoke callback is rejected.
  static const char missing_invoke_json[] =
    "{"
    "\"name\":\"test:missing-invoke\","
    "\"tile_matrix_set\":{\"origin\":{\"x\":-90.0,\"y\":90.0},"
    "\"extent_at_zoom0\":180.0},"
    "\"latitude_range\":[-90.0,90.0],"
    "\"meters_per_unit\":0.5,"
    "\"distance_metric\":\"planar\""
    "}";
  TEST_ASSERT_EQUAL_INT(
    MLN_STATUS_INVALID_ARGUMENT,
    load_planar_projection(
      builder, missing_invoke_json, NULL, &state, release_state, NULL
    )
  );

  // Non-positive extent is rejected.
  static const char bad_extent_json[] =
    "{"
    "\"name\":\"test:bad-extent\","
    "\"tile_matrix_set\":{\"origin\":{\"x\":-90.0,\"y\":90.0},"
    "\"extent_at_zoom0\":0.0},"
    "\"latitude_range\":[-90.0,90.0],"
    "\"meters_per_unit\":0.5,"
    "\"distance_metric\":\"planar\""
    "}";
  TEST_ASSERT_EQUAL_INT(
    MLN_STATUS_INVALID_ARGUMENT,
    load_planar_projection(
      builder, bad_extent_json, planar_projection_invoke, &state, release_state,
      NULL
    )
  );
  TEST_ASSERT_EQUAL_INT(0, atomic_load(&state.releases));

  // Duplicate namespaced registration returns ALREADY_EXISTS without releasing
  // the second descriptor's user_data.
  static const char unique_json[] =
    "{"
    "\"name\":\"test:unique\","
    "\"tile_matrix_set\":{\"origin\":{\"x\":-90.0,\"y\":90.0},"
    "\"extent_at_zoom0\":180.0},"
    "\"latitude_range\":[-90.0,90.0],"
    "\"meters_per_unit\":0.5,"
    "\"distance_metric\":\"planar\""
    "}";
  MLN_TEST_OK(load_planar_projection(
    builder, unique_json, planar_projection_invoke, &state, release_state, NULL
  ));
  projection_state dup_state = {0};
  TEST_ASSERT_EQUAL_INT(
    MLN_STATUS_ALREADY_EXISTS, load_planar_projection(
                                 builder, unique_json, planar_projection_invoke,
                                 &dup_state, release_state, NULL
                               )
  );
  TEST_ASSERT_EQUAL_INT(0, atomic_load(&dup_state.releases));

  mln_registry_builder_release(builder);
  TEST_ASSERT_EQUAL_INT(1, atomic_load(&state.releases));
}

typedef struct fetch_capture {
  atomic_bool captured;
  char projection_name[64];
  mln_crs_bounds tile_bounds;
} fetch_capture;

static void record_tile_fetch(
  void* user_data, const mln_plugin_tile_fetch_info* info,
  mln_tile_request request
) {
  fetch_capture* cap = user_data;
  if (!atomic_load(&cap->captured)) {
    const size_t n =
      info->projection_name.size < sizeof(cap->projection_name) - 1
        ? info->projection_name.size
        : sizeof(cap->projection_name) - 1;
    if (n > 0 && info->projection_name.data != NULL) {
      memcpy(cap->projection_name, info->projection_name.data, n);
    }
    cap->projection_name[n] = '\0';
    cap->tile_bounds = info->tile_bounds;
    atomic_store(&cap->captured, true);
  }
  const mln_plugin_tile_response response = {
    .size = sizeof(mln_plugin_tile_response),
    .kind = MLN_PLUGIN_TILE_RESPONSE_EMPTY,
  };
  mln_tile_request_deliver(request, &response, NULL);
  mln_tile_request_release(request);
}

static bool fetch_was_captured(void* context) {
  const fetch_capture* cap = context;
  return atomic_load(&cap->captured);
}

static void a_plugin_source_receives_projection_name_and_tile_bounds(void) {
  mln_registry_builder builder = MLN_HANDLE_NULL;
  mln_registry registry = MLN_HANDLE_NULL;
  MLN_TEST_OK(mln_registry_builder_create(&builder, NULL));
  MLN_TEST_OK(mln_registry_builder_register_builtins(builder, NULL));

  static const char fetch_grid_json[] =
    "{"
    "\"name\":\"test:fetch-grid\","
    "\"tile_matrix_set\":{\"origin\":{\"x\":-90.0,\"y\":90.0},"
    "\"extent_at_zoom0\":180.0},"
    "\"valid_bounds\":{\"min\":{\"x\":-90.0,\"y\":-90.0},"
    "\"max\":{\"x\":90.0,\"y\":90.0}},"
    "\"latitude_range\":[-90.0,90.0],"
    "\"meters_per_unit\":0.5,"
    "\"distance_metric\":\"planar\""
    "}";
  MLN_TEST_OK(load_planar_projection(
    builder, fetch_grid_json, planar_projection_invoke, NULL, NULL, NULL
  ));

  fetch_capture capture = {0};
  const mln_plugin_source_type_options src_opts = {
    .size = sizeof(mln_plugin_source_type_options),
    .name = MLN_BUFFER_LITERAL("test.fetch-meta"),
    .kind = MLN_PLUGIN_SOURCE_KIND_GEOMETRY,
    .min_zoom = 0,
    .max_zoom = 0,
  };
  const mln_plugin_source_handler src_handler = {
    .size = sizeof(mln_plugin_source_handler),
    .fetch_tile = record_tile_fetch,
    .user_data = &capture,
  };
  MLN_TEST_OK(mln_registry_builder_register_source_type(
    builder, &src_opts, &src_handler, NULL
  ));
  MLN_TEST_OK(mln_registry_builder_build(builder, &registry, NULL));
  mln_registry_builder_release(builder);

  mln_runtime runtime =
    mln_test_create_runtime_with_options((mln_runtime_options){
      .size = sizeof(mln_runtime_options),
      .registry = registry,
    });
  mln_registry_release(registry);

  mln_map map = mln_test_create_map(runtime);
  mln_test_load_style_and_wait(
    map, MLN_BUFFER_LITERAL(
           "{\"version\":8,\"projection\":{\"type\":\"test:fetch-grid\"},"
           "\"center\":[0,0],\"zoom\":0,\"sources\":{},\"layers\":[]}"
         )
  );
  MLN_TEST_AWAIT_OK(mln_map_add_style_source_json(
    map, MLN_BUFFER_LITERAL("meta"),
    MLN_BUFFER_LITERAL("{\"type\":\"test.fetch-meta\"}"),
    &completion.descriptor, NULL
  ));
  MLN_TEST_AWAIT_OK(mln_map_add_style_layer_json(
    map,
    MLN_BUFFER_LITERAL(
      "{\"id\":\"meta-fill\",\"type\":\"fill\",\"source\":\"meta\"}"
    ),
    MLN_BUFFER_LITERAL(""), &completion.descriptor, NULL
  ));

  mln_test_render_fixture fixture = {0};
  TEST_ASSERT_TRUE(mln_test_render_fixture_create_offscreen(map, &fixture));
  TEST_ASSERT_TRUE(mln_test_style_render_until(
    &fixture, fetch_was_captured, &capture, "tile fetch captured"
  ));
  TEST_ASSERT_EQUAL_STRING("test:fetch-grid", capture.projection_name);
  TEST_ASSERT_DOUBLE_WITHIN(1e-6, -90.0, capture.tile_bounds.min.x);
  TEST_ASSERT_DOUBLE_WITHIN(1e-6, -90.0, capture.tile_bounds.min.y);
  TEST_ASSERT_DOUBLE_WITHIN(1e-6, 90.0, capture.tile_bounds.max.x);
  TEST_ASSERT_DOUBLE_WITHIN(1e-6, 90.0, capture.tile_bounds.max.y);

  mln_test_render_fixture_destroy(&fixture);
  mln_test_destroy_map(map);
  mln_test_destroy_runtime(runtime);
}

MLN_TEST_GROUP {
  RUN_TEST(a_registered_projection_converts_and_releases_user_data);
  RUN_TEST(a_rejected_projection_registration_keeps_user_data);
  RUN_TEST(a_plugin_source_receives_projection_name_and_tile_bounds);
}
