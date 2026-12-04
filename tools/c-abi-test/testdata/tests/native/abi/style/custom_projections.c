// Custom planar CRS projections registered through `plugin_projection.h`:
// validation, user-data lifecycle, coordinate conversion, planar meters-per-unit
// scaling, and tile fetch projection metadata.

#include <math.h>
#include <stdatomic.h>
#include <string.h>

#include "support/style.h"
#include "support/test_support.h"

typedef struct projection_state {
  atomic_int forward_calls;
  atomic_int inverse_calls;
  atomic_int releases;
} projection_state;

static void planar_forward(
  void* user_data, const mln_lat_lng* coords, mln_crs_point* out_points,
  size_t count
) {
  projection_state* state = user_data;
  if (state != NULL) atomic_fetch_add(&state->forward_calls, 1);
  for (size_t i = 0; i < count; ++i) {
    out_points[i] = (mln_crs_point){
      .x = coords[i].longitude,
      .y = coords[i].latitude,
    };
  }
}

static void planar_inverse(
  void* user_data, const mln_crs_point* points, mln_lat_lng* out_coords,
  size_t count
) {
  projection_state* state = user_data;
  if (state != NULL) atomic_fetch_add(&state->inverse_calls, 1);
  for (size_t i = 0; i < count; ++i) {
    out_coords[i] = (mln_lat_lng){
      .latitude = points[i].y,
      .longitude = points[i].x,
    };
  }
}

static void release_state(void* user_data) {
  projection_state* state = user_data;
  if (state != NULL) atomic_fetch_add(&state->releases, 1);
}

static mln_plugin_projection_desc base_planar_desc(
  mln_buffer_view name, projection_state* state
) {
  return (mln_plugin_projection_desc){
    .size = sizeof(mln_plugin_projection_desc),
    .fields = MLN_PLUGIN_PROJECTION_OPTION_VALID_BOUNDS |
              MLN_PLUGIN_PROJECTION_OPTION_METERS_PER_UNIT |
              MLN_PLUGIN_PROJECTION_OPTION_DISTANCE_METRIC,
    .name = name,
    .tile_matrix_set =
      {
        .origin = {.x = -90.0, .y = 90.0},
        .extent_at_zoom0 = 180.0,
      },
    .south_latitude = -90.0,
    .north_latitude = 90.0,
    .valid_bounds =
      {
        .min = {.x = -90.0, .y = -90.0},
        .max = {.x = 90.0, .y = 90.0},
      },
    .meters_per_unit = 0.5,
    .distance_metric =
      {
        .kind = MLN_PLUGIN_DISTANCE_METRIC_PLANAR,
        .radius_m = 0.0,
      },
    .forward = planar_forward,
    .inverse = planar_inverse,
    .user_data = state,
    .release_user_data = release_state,
  };
}

static void a_registered_projection_converts_and_releases_user_data(void) {
  projection_state state = {0};
  mln_registry_builder builder = MLN_HANDLE_NULL;
  mln_registry registry = MLN_HANDLE_NULL;
  MLN_TEST_OK(mln_registry_builder_create(&builder, NULL));
  MLN_TEST_OK(mln_registry_builder_register_builtins(builder, NULL));

  const mln_plugin_projection_desc desc =
    base_planar_desc(MLN_BUFFER_LITERAL("test:planar-half-m"), &state);
  MLN_TEST_OK_MESSAGE(
    mln_registry_builder_register_projection(
      builder, &desc, MLN_TEST_DIAGNOSTIC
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
  mln_plugin_projection_desc bad =
    base_planar_desc(MLN_BUFFER_LITERAL("identity"), &state);
  TEST_ASSERT_EQUAL_INT(
    MLN_STATUS_INVALID_ARGUMENT,
    mln_registry_builder_register_projection(builder, &bad, NULL)
  );

  // Missing inverse callback is rejected.
  bad = base_planar_desc(MLN_BUFFER_LITERAL("test:missing-inverse"), &state);
  bad.inverse = NULL;
  TEST_ASSERT_EQUAL_INT(
    MLN_STATUS_INVALID_ARGUMENT,
    mln_registry_builder_register_projection(builder, &bad, NULL)
  );

  // Non-positive extent is rejected.
  bad = base_planar_desc(MLN_BUFFER_LITERAL("test:bad-extent"), &state);
  bad.tile_matrix_set.extent_at_zoom0 = 0.0;
  TEST_ASSERT_EQUAL_INT(
    MLN_STATUS_INVALID_ARGUMENT,
    mln_registry_builder_register_projection(builder, &bad, NULL)
  );
  TEST_ASSERT_EQUAL_INT(0, atomic_load(&state.releases));

  // Duplicate namespaced registration returns ALREADY_EXISTS without releasing
  // the second descriptor's user_data.
  const mln_plugin_projection_desc ok =
    base_planar_desc(MLN_BUFFER_LITERAL("test:unique"), &state);
  MLN_TEST_OK(mln_registry_builder_register_projection(builder, &ok, NULL));
  projection_state dup_state = {0};
  const mln_plugin_projection_desc dup =
    base_planar_desc(MLN_BUFFER_LITERAL("test:unique"), &dup_state);
  TEST_ASSERT_EQUAL_INT(
    MLN_STATUS_ALREADY_EXISTS,
    mln_registry_builder_register_projection(builder, &dup, NULL)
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
    const size_t n = info->projection_name.size < sizeof(cap->projection_name) - 1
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

  mln_plugin_projection_desc proj =
    base_planar_desc(MLN_BUFFER_LITERAL("test:fetch-grid"), NULL);
  proj.release_user_data = NULL;
  MLN_TEST_OK(mln_registry_builder_register_projection(builder, &proj, NULL));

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
