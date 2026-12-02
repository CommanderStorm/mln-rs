// Plugin layers using Draws::lend and AfterGpu: their place in the style, the
// order of their callbacks across a frame, and GPU teardown on removal or
// session abandon.

#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>

#include "support/style.h"
#include "support/test_support.h"

enum { call_capacity = 64 };

// The callbacks of every host in a case, in the order they ran.
typedef struct call_log {
  atomic_int length;
  char calls[call_capacity][3];
} call_log;

// A host that records its calls. The callbacks run on the session's thread,
// and the case reads what they wrote once a frame result or completion that
// follows them arrives.
typedef struct recording_host {
  char name;
  call_log* log;
  atomic_int prerenders;
  atomic_int renders;
  atomic_int deinitializations;
  atomic_int context_losses;
  atomic_int releases;
  mln_plugin_lend_parameters render;
} recording_host;

typedef struct recording_instance {
  mln_plugin_after_gpu* after_gpu;
} recording_instance;

static void record(recording_host* host, char kind) {
  if (host->log == NULL) return;
  const int index = atomic_fetch_add(&host->log->length, 1);
  if (index < call_capacity) {
    host->log->calls[index][0] = kind;
    host->log->calls[index][1] = host->name;
    host->log->calls[index][2] = '\0';
  }
}

static void on_gpu_end(void* user_data, mln_plugin_gpu_end end) {
  recording_host* host = user_data;
  if (end == MLN_PLUGIN_GPU_END_COMPLETED) {
    record(host, 'D');
    atomic_fetch_add(&host->deinitializations, 1);
  } else if (end == MLN_PLUGIN_GPU_END_CONTEXT_LOST) {
    record(host, 'L');
    atomic_fetch_add(&host->context_losses, 1);
  }
}

static void on_release(void* user_data) {
  recording_host* host = user_data;
  atomic_fetch_add(&host->releases, 1);
}

static mln_status on_create_instance(
  void* user_data, const mln_plugin_evaluated_layer* layer, void** out_instance
) {
  (void)user_data;
  (void)layer;
  recording_instance* instance = calloc(1, sizeof(recording_instance));
  TEST_ASSERT_NOT_NULL(instance);
  *out_instance = instance;
  return MLN_STATUS_OK;
}

static void on_destroy_instance(void* user_data, void* raw_instance) {
  recording_instance* instance = raw_instance;
  if (instance == NULL) return;
  if (instance->after_gpu != NULL) {
    const mln_plugin_gpu_end_handler handler = {
      .size = sizeof(mln_plugin_gpu_end_handler),
      .callback = on_gpu_end,
      .user_data = user_data,
      .release_user_data = on_release,
    };
    MLN_TEST_OK(mln_plugin_after_gpu_push(instance->after_gpu, &handler));
    mln_plugin_after_gpu_release(instance->after_gpu);
  }
  free(instance);
}

static void on_evaluate(
  void* user_data, void* instance, const mln_plugin_evaluate_cx* cx,
  mln_plugin_evaluation_result* out_result
) {
  (void)user_data;
  (void)instance;
  (void)cx;
  out_result->passes = MLN_PLUGIN_RENDER_PASS_TRANSLUCENT;
}

static void on_prepare(
  void* user_data, void* instance, mln_plugin_prepare_cx* cx,
  mln_plugin_draws* draws
) {
  (void)user_data;
  (void)instance;
  (void)cx;
  MLN_TEST_OK(mln_plugin_draws_lend(draws, MLN_PLUGIN_LEND_AT_BEFORE_PASSES));
  MLN_TEST_OK(mln_plugin_draws_lend(draws, MLN_PLUGIN_LEND_AT_PASS));
}

static void on_lend(
  void* user_data, void* raw_instance,
  const mln_plugin_lend_parameters* parameters
) {
  recording_host* host = user_data;
  recording_instance* instance = raw_instance;
  TEST_ASSERT_NOT_NULL(parameters);
  TEST_ASSERT_NOT_NULL(parameters->after_gpu);
  if (instance->after_gpu == NULL) {
    instance->after_gpu = mln_plugin_after_gpu_clone(parameters->after_gpu);
    TEST_ASSERT_NOT_NULL(instance->after_gpu);
  }
  if (parameters->at == MLN_PLUGIN_LEND_AT_BEFORE_PASSES) {
    record(host, 'P');
    atomic_fetch_add(&host->prerenders, 1);
  } else if (parameters->at == MLN_PLUGIN_LEND_AT_PASS) {
    host->render = *parameters;
    record(host, 'R');
    atomic_fetch_add(&host->renders, 1);
  }
}

static const mln_plugin_layer_vtable recording_vtable = {
  .size = sizeof(mln_plugin_layer_vtable),
  .create_instance = on_create_instance,
  .destroy_instance = on_destroy_instance,
  .evaluate = on_evaluate,
  .prepare = on_prepare,
  .lend = on_lend,
};

static mln_runtime create_runtime_with_hosts(
  recording_host* host_a, recording_host* host_b
) {
  mln_registry_builder builder = MLN_HANDLE_NULL;
  mln_registry registry = MLN_HANDLE_NULL;
  MLN_TEST_OK(mln_registry_builder_create(&builder, NULL));
  MLN_TEST_OK(mln_registry_builder_register_builtins(builder, NULL));
  if (host_a != NULL) {
    const mln_plugin_layer_type_desc desc = {
      .size = sizeof(mln_plugin_layer_type_desc),
      .name = MLN_BUFFER_LITERAL("test.lend-a"),
      .input = MLN_PLUGIN_LAYER_INPUT_FRAME,
      .is_volume = false,
      .tile_order = MLN_PLUGIN_TILE_ORDER_BY_ID,
      .terrain_mode = MLN_PLUGIN_TERRAIN_FLAT,
      .vtable = &recording_vtable,
      .user_data = host_a,
    };
    MLN_TEST_OK(mln_registry_builder_register_layer_type(builder, &desc, NULL));
  }
  if (host_b != NULL) {
    const mln_plugin_layer_type_desc desc = {
      .size = sizeof(mln_plugin_layer_type_desc),
      .name = MLN_BUFFER_LITERAL("test.lend-b"),
      .input = MLN_PLUGIN_LAYER_INPUT_FRAME,
      .is_volume = false,
      .tile_order = MLN_PLUGIN_TILE_ORDER_BY_ID,
      .terrain_mode = MLN_PLUGIN_TERRAIN_FLAT,
      .vtable = &recording_vtable,
      .user_data = host_b,
    };
    MLN_TEST_OK(mln_registry_builder_register_layer_type(builder, &desc, NULL));
  }
  MLN_TEST_OK(mln_registry_builder_build(builder, &registry, NULL));
  mln_registry_builder_release(builder);
  mln_runtime runtime = mln_test_create_runtime_with_options((mln_runtime_options){
    .size = sizeof(mln_runtime_options),
    .registry = registry,
  });
  mln_registry_release(registry);
  return runtime;
}

static void add_background(mln_map map, const char* id, const char* paint) {
  char json[256];
  snprintf(
    json, sizeof(json), "{\"id\":\"%s\",\"type\":\"background\",\"paint\":%s}",
    id, paint
  );
  MLN_TEST_AWAIT_OK(mln_map_add_style_layer_json(
    map, mln_buffer_view_from_cstr(json), (mln_buffer_view){0},
    &completion.descriptor, NULL
  ));
}

static void add_plugin_layer(
  mln_map map, const char* id, const char* type_name, const char* before
) {
  char json[256];
  snprintf(json, sizeof(json), "{\"id\":\"%s\",\"type\":\"%s\"}", id, type_name);
  MLN_TEST_AWAIT_OK(mln_map_add_style_layer_json(
    map, mln_buffer_view_from_cstr(json),
    before == NULL ? (mln_buffer_view){0} : mln_buffer_view_from_cstr(before),
    &completion.descriptor, NULL
  ));
}

static void remove_layer(mln_map map, const char* id) {
  MLN_TEST_AWAIT_OK(mln_map_remove_style_layer(
    map, mln_buffer_view_from_cstr(id), &completion.descriptor, NULL
  ));
}

static void expect_layers(mln_map map, const char* const* ids, size_t count) {
  const mln_test_style_list list = mln_test_style_list_layers(map);
  MLN_TEST_OK(list.status);
  TEST_ASSERT_EQUAL_size_t(count, list.count);
  for (size_t index = 0; index < count; index += 1) {
    TEST_ASSERT_EQUAL_STRING(ids[index], list.entries[index].id);
  }
}

static void expect_calls(const call_log* log, const char* const* calls) {
  size_t count = 0;
  while (calls[count] != NULL) count += 1;
  TEST_ASSERT_EQUAL_INT((int)count, atomic_load(&log->length));
  for (size_t index = 0; index < count; index += 1) {
    TEST_ASSERT_EQUAL_STRING(calls[index], log->calls[index]);
  }
}

static void a_plugin_layer_goes_below_the_layer_that_it_names(void) {
  recording_host below = {.name = 'a'};
  recording_host last = {.name = 'b'};
  mln_runtime runtime = create_runtime_with_hosts(&below, &last);
  mln_map map = mln_test_create_styled_map(runtime);
  add_background(map, "bottom", "{}");
  add_background(map, "top", "{}");

  add_plugin_layer(map, "below-top", "test.lend-a", "top");
  add_plugin_layer(map, "last", "test.lend-b", NULL);

  const char* const ids[] = {"bottom", "below-top", "top", "last"};
  expect_layers(map, ids, 4);
  const mln_test_style_list list = mln_test_style_list_layers(map);
  TEST_ASSERT_EQUAL_STRING("test.lend-a", list.entries[1].type);
  TEST_ASSERT_EQUAL_UINT32(
    MLN_STYLE_LAYER_VISIBILITY_VISIBLE, list.entries[1].visibility
  );

  remove_layer(map, "below-top");
  const char* const remaining[] = {"bottom", "top", "last"};
  expect_layers(map, remaining, 3);

  mln_test_destroy_map(map);
  mln_test_destroy_runtime(runtime);
  TEST_ASSERT_EQUAL_INT(0, atomic_load(&below.prerenders));
  TEST_ASSERT_EQUAL_INT(0, atomic_load(&below.deinitializations));
}

static void a_failed_add_reports_duplicate_and_missing_before(void) {
  recording_host first = {.name = 'a'};
  mln_runtime runtime = create_runtime_with_hosts(&first, NULL);
  mln_map map = mln_test_create_styled_map(runtime);
  add_plugin_layer(map, "plugin", "test.lend-a", NULL);

  MLN_TEST_EXPECT_COMMAND_FAILED(
    MLN_STATUS_ALREADY_EXISTS, "plugin",
    mln_map_add_style_layer_json(
      map, MLN_BUFFER_LITERAL("{\"id\":\"plugin\",\"type\":\"test.lend-a\"}"),
      (mln_buffer_view){0}, &completion.descriptor, NULL
    )
  );
  MLN_TEST_EXPECT_COMMAND_FAILED(
    MLN_STATUS_NOT_FOUND, "missing",
    mln_map_add_style_layer_json(
      map, MLN_BUFFER_LITERAL("{\"id\":\"other\",\"type\":\"test.lend-a\"}"),
      MLN_BUFFER_LITERAL("missing"), &completion.descriptor, NULL
    )
  );

  mln_test_destroy_map(map);
  mln_test_destroy_runtime(runtime);
}

static void a_rejected_registration_validates_descriptor(void) {
  mln_registry_builder builder = MLN_HANDLE_NULL;
  MLN_TEST_OK(mln_registry_builder_create(&builder, NULL));

  mln_plugin_layer_type_desc desc = {
    .size = 0,
    .name = MLN_BUFFER_LITERAL("test.bad"),
    .input = MLN_PLUGIN_LAYER_INPUT_FRAME,
    .is_volume = false,
    .vtable = &recording_vtable,
  };
  TEST_ASSERT_EQUAL_INT(
    MLN_STATUS_INVALID_ARGUMENT,
    mln_registry_builder_register_layer_type(
      builder, &desc, MLN_TEST_DIAGNOSTIC
    )
  );
  desc.size = sizeof(mln_plugin_layer_type_desc);
  desc.vtable = NULL;
  TEST_ASSERT_EQUAL_INT(
    MLN_STATUS_INVALID_ARGUMENT,
    mln_registry_builder_register_layer_type(
      builder, &desc, MLN_TEST_DIAGNOSTIC
    )
  );
  mln_registry_builder_release(builder);
}

static void attach(mln_map map, mln_test_render_fixture* fixture) {
  TEST_ASSERT_TRUE(mln_test_render_fixture_create_offscreen(map, fixture));
}

static void render_frame(const mln_test_render_fixture* fixture) {
  TEST_ASSERT_EQUAL_UINT32(
    MLN_RENDER_RESULT_RENDERED, mln_test_style_render_frame(fixture)
  );
}

// Each frame lends BEFORE_PASSES to every layer, bottom to top, before it
// lends PASS to any of them, in the same order.
static void a_frame_prerenders_every_layer_before_it_renders_one(void) {
  call_log log = {0};
  recording_host below = {.name = 'a', .log = &log};
  recording_host above = {.name = 'b', .log = &log};
  mln_runtime runtime = create_runtime_with_hosts(&below, &above);
  mln_map map = mln_test_create_styled_map(runtime);
  add_background(map, "background", "{\"background-color\":\"#ff0000\"}");
  add_plugin_layer(map, "above", "test.lend-b", NULL);
  add_plugin_layer(map, "below", "test.lend-a", "above");
  mln_test_render_fixture fixture = {0};
  attach(map, &fixture);

  render_frame(&fixture);
  render_frame(&fixture);

  const char* const calls[] = {"Pa", "Pb", "Ra", "Rb", "Pa",
                               "Pb", "Ra", "Rb", NULL};
  expect_calls(&log, calls);
  mln_test_render_fixture_destroy(&fixture);
  mln_test_destroy_map(map);
  mln_test_destroy_runtime(runtime);
}

// Lend gets the frame's size, view, and projection, and the depth of the
// layer's place, which is lower for a higher layer.
static void render_gets_the_frame_and_the_layer_depth(void) {
  recording_host below = {.name = 'a'};
  recording_host above = {.name = 'b'};
  mln_runtime runtime = create_runtime_with_hosts(&below, &above);
  mln_map map = mln_test_create_styled_map(runtime);
  add_background(map, "background", "{\"background-color\":\"#ff0000\"}");
  add_plugin_layer(map, "below", "test.lend-a", NULL);
  add_plugin_layer(map, "above", "test.lend-b", NULL);
  mln_test_render_fixture fixture = {0};
  attach(map, &fixture);

  render_frame(&fixture);

  const mln_plugin_lend_parameters* render = &below.render;
  TEST_ASSERT_GREATER_OR_EQUAL_UINT32(
    sizeof(mln_plugin_lend_parameters), render->size
  );
  TEST_ASSERT_EQUAL_UINT32(MLN_PLUGIN_LEND_AT_PASS, render->at);
  TEST_ASSERT_TRUE(
    render->data.pass.backend >= MLN_RENDER_BACKEND_METAL &&
    render->data.pass.backend <= MLN_RENDER_BACKEND_WEB_GPU
  );
  TEST_ASSERT_EQUAL_UINT32(64, render->frame.width);
  TEST_ASSERT_EQUAL_UINT32(64, render->frame.height);
  TEST_ASSERT_EQUAL_UINT32(64, render->frame.view.extent.width);
  TEST_ASSERT_EQUAL_UINT32(64, render->frame.view.extent.height);
  TEST_ASSERT_EQUAL_DOUBLE(1.0, render->frame.view.extent.scale_factor);
  TEST_ASSERT_FALSE(render->frame.frame_projection.globe);
  const double far_depth = render->frame.frame_projection.far_depth;
  TEST_ASSERT_TRUE(far_depth > 0.0 && far_depth < 1.0);
  TEST_ASSERT_TRUE(render->data.pass.layer_depth > far_depth);
  TEST_ASSERT_TRUE(render->data.pass.layer_depth <= 1.0);
  TEST_ASSERT_TRUE(
    above.render.data.pass.layer_depth < render->data.pass.layer_depth
  );

  mln_test_render_fixture_destroy(&fixture);
  mln_test_destroy_map(map);
  mln_test_destroy_runtime(runtime);
}

// A session that stops drawing a layer runs its AfterGpu callback with
// COMPLETED once: when the layer leaves the style, or when the session
// detaches.
static void a_session_deinitializes_each_layer_that_it_stops_drawing(void) {
  call_log log = {0};
  recording_host removed = {.name = 'a', .log = &log};
  recording_host kept = {.name = 'b', .log = &log};
  mln_runtime runtime = create_runtime_with_hosts(&removed, &kept);
  mln_map map = mln_test_create_styled_map(runtime);
  add_background(map, "background", "{\"background-color\":\"#ff0000\"}");
  add_plugin_layer(map, "removed", "test.lend-a", NULL);
  add_plugin_layer(map, "kept", "test.lend-b", NULL);
  mln_test_render_fixture fixture = {0};
  attach(map, &fixture);
  render_frame(&fixture);

  remove_layer(map, "removed");
  render_frame(&fixture);
  mln_test_render_fixture_destroy(&fixture);

  const char* const calls[] = {"Pa", "Pb", "Ra", "Rb", "Da",
                               "Pb", "Rb", "Db", NULL};
  expect_calls(&log, calls);
  TEST_ASSERT_EQUAL_INT(0, atomic_load(&removed.context_losses));
  TEST_ASSERT_EQUAL_INT(0, atomic_load(&kept.context_losses));
  TEST_ASSERT_EQUAL_INT(1, atomic_load(&removed.releases));
  TEST_ASSERT_EQUAL_INT(1, atomic_load(&kept.releases));

  mln_test_destroy_map(map);
  mln_test_destroy_runtime(runtime);
  TEST_ASSERT_EQUAL_INT(1, atomic_load(&removed.deinitializations));
  TEST_ASSERT_EQUAL_INT(1, atomic_load(&kept.deinitializations));
}

// An abandoned session's graphics objects may be gone, so its layers receive
// CONTEXT_LOST instead of COMPLETED.
static void an_abandoned_session_loses_its_layers_context(void) {
  recording_host host = {.name = 'a'};
  mln_runtime runtime = create_runtime_with_hosts(&host, NULL);
  mln_map map = mln_test_create_styled_map(runtime);
  add_background(map, "background", "{\"background-color\":\"#ff0000\"}");
  add_plugin_layer(map, "plugin", "test.lend-a", NULL);
  mln_test_render_fixture fixture = {0};
  attach(map, &fixture);
  render_frame(&fixture);

  mln_render_abandon_result abandoned = {
    .size = sizeof(mln_render_abandon_result)
  };
  MLN_TEST_OK(mln_render_session_abandon(fixture.session, &abandoned, NULL));
  TEST_ASSERT_EQUAL_INT(1, atomic_load(&host.context_losses));
  TEST_ASSERT_EQUAL_INT(0, atomic_load(&host.deinitializations));
  mln_test_render_fixture_destroy(&fixture);

  mln_test_destroy_map(map);
  mln_test_destroy_runtime(runtime);
  TEST_ASSERT_EQUAL_INT(1, atomic_load(&host.releases));
  TEST_ASSERT_EQUAL_INT(1, atomic_load(&host.context_losses));
  TEST_ASSERT_EQUAL_INT(0, atomic_load(&host.deinitializations));
}

MLN_TEST_GROUP {
  RUN_TEST(a_plugin_layer_goes_below_the_layer_that_it_names);
  RUN_TEST(a_failed_add_reports_duplicate_and_missing_before);
  RUN_TEST(a_rejected_registration_validates_descriptor);
  RUN_TEST(a_frame_prerenders_every_layer_before_it_renders_one);
  RUN_TEST(render_gets_the_frame_and_the_layer_depth);
  RUN_TEST(a_session_deinitializes_each_layer_that_it_stops_drawing);
  RUN_TEST(an_abandoned_session_loses_its_layers_context);
}
