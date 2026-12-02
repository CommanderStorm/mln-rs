// Queued callback registrations beyond completions, logs, and providers.

#include "support/delivery.h"
#include "support/style.h"
#include "support/test_support.h"

// The source ID, tile, and request handle of the calls this file's queues
// ran, by call log index.
static char seen_source_ids[mln_test_max_calls][16];
static mln_canonical_tile_id seen_tiles[mln_test_max_calls];
static mln_tile_request held_tile_requests[mln_test_max_calls];
static size_t held_tile_request_count;
static mln_resource_request seen_requests[mln_test_max_calls];

static void record_tile_call(
  char kind, void* user_data, mln_buffer_view source_id,
  mln_canonical_tile_id tile_id
) {
  if (mln_test_calls.count < mln_test_max_calls) {
    snprintf(
      seen_source_ids[mln_test_calls.count], sizeof(seen_source_ids[0]), "%.*s",
      (int)source_id.size, (const char*)source_id.data
    );
    seen_tiles[mln_test_calls.count] = tile_id;
  }
  mln_test_record_call(kind, user_data, MLN_STATUS_OK, 0);
}

static void record_fetch(
  void* user_data, const mln_plugin_tile_fetch_info* info,
  mln_tile_request request
) {
  if (held_tile_request_count < mln_test_max_calls) {
    held_tile_requests[held_tile_request_count++] = request;
  } else {
    mln_tile_request_release(request);
  }
  record_tile_call('f', user_data, info->source_id, info->tile_id);
}

static void record_cancel_tile(
  void* user_data, const mln_plugin_tile_cancel_info* info
) {
  record_tile_call('x', user_data, info->source_id, info->tile_id);
}

static void record_end(void* user_data, const mln_camera_transition_end* end) {
  (void)end;
  mln_test_record_call('e', user_data, MLN_STATUS_OK, 0);
}

static size_t count_kind(char kind) {
  size_t total = 0;
  for (size_t index = 0;
       index < mln_test_calls.count && index < mln_test_max_calls; ++index) {
    total += mln_test_calls.calls[index].kind == kind;
  }
  return total;
}

static mln_camera_update queued_ease(mln_delivery_queue queue, void* token) {
  mln_camera_update update = {
    .size = sizeof(mln_camera_update),
    .camera = {.size = sizeof(mln_camera_options)}
  };
  update.mode = MLN_CAMERA_UPDATE_MODE_EASE;
  update.camera.fields = MLN_CAMERA_OPTION_ZOOM;
  update.camera.zoom = 6;
  update.animation.fields =
    MLN_ANIMATION_OPTION_DURATION | MLN_ANIMATION_OPTION_TRANSITION_ID;
  update.animation.duration_ms = 60000;
  update.animation.transition_id = 7;
  update.animation.end_handler = (mln_camera_transition_handler){
    .callback = record_end,
    .user_data = token,
    .queue = queue,
  };
  return update;
}

static void a_camera_end_handler_needs_a_callback_and_a_live_queue(void) {
  mln_test_delivery_queue queue;
  mln_test_delivery_queue_create(&queue);
  mln_runtime runtime = mln_test_create_runtime();
  mln_map map = mln_test_create_map(runtime);
  int token = 0;

  mln_camera_update update = queued_ease(queue.handle, &token);
  update.animation.end_handler.callback = NULL;
  MLN_TEST_INVALID(mln_map_update_camera(map, &update, NULL, NULL));
  update.animation.end_handler.callback = record_end;

  mln_test_delivery_queue_release(&queue);
  MLN_TEST_INVALID_STATE(mln_map_update_camera(map, &update, NULL, NULL));
  TEST_ASSERT_EQUAL_INT(0, atomic_load(&queue.wakes));

  mln_test_destroy_map(map);
  mln_test_destroy_runtime(runtime);
}

typedef struct queued_source {
  mln_delivery_queue queue;
  size_t fetches;
  size_t cancels;
} queued_source;

static bool source_reached(void* context) {
  queued_source* source = context;
  (void)mln_delivery_queue_dispatch(source->queue, NULL);
  return count_kind('f') >= source->fetches &&
         count_kind('x') >= source->cancels;
}

static const mln_canonical_tile_id root_tile = {.z = 0, .x = 0, .y = 0};

static void a_plugin_source_runs_its_fetches_and_cancels_then_its_release(
  void
) {
  mln_test_calls_reset();
  held_tile_request_count = 0;
  mln_test_delivery_queue queue;
  mln_test_delivery_queue_create(&queue);
  int token = 0;

  mln_registry_builder builder = MLN_HANDLE_NULL;
  mln_registry registry = MLN_HANDLE_NULL;
  MLN_TEST_OK(mln_registry_builder_create(&builder, NULL));
  MLN_TEST_OK(mln_registry_builder_register_builtins(builder, NULL));

  // A queue does not stand in for fetch_tile.
  const mln_plugin_source_type_options refused_options = {
    .size = sizeof(mln_plugin_source_type_options),
    .name = MLN_BUFFER_LITERAL("test.refused-queued"),
    .kind = MLN_PLUGIN_SOURCE_KIND_GEOMETRY,
  };
  const mln_plugin_source_handler refused_handler = {
    .size = sizeof(mln_plugin_source_handler),
    .queue = queue.handle,
  };
  MLN_TEST_INVALID(mln_registry_builder_register_source_type(
    builder, &refused_options, &refused_handler, NULL
  ));

  const mln_plugin_source_type_options source_options = {
    .size = sizeof(mln_plugin_source_type_options),
    .name = MLN_BUFFER_LITERAL("test.queued-source"),
    .kind = MLN_PLUGIN_SOURCE_KIND_GEOMETRY,
  };
  const mln_plugin_source_handler handler = {
    .size = sizeof(mln_plugin_source_handler),
    .fetch_tile = record_fetch,
    .cancel_tile = record_cancel_tile,
    .user_data = &token,
    .release_user_data = mln_test_record_release,
    .queue = queue.handle,
  };
  MLN_TEST_OK(mln_registry_builder_register_source_type(
    builder, &source_options, &handler, NULL
  ));
  MLN_TEST_OK(mln_registry_builder_build(builder, &registry, NULL));
  mln_registry_builder_release(builder);

  mln_runtime runtime = mln_test_create_runtime_with_options((mln_runtime_options){
    .size = sizeof(mln_runtime_options),
    .registry = registry,
  });
  mln_registry_release(registry);
  mln_map map = mln_test_create_map(runtime);
  mln_test_load_style_and_wait(map, mln_test_background_style_json);

  MLN_TEST_AWAIT_OK(mln_map_add_style_source_json(
    map, MLN_BUFFER_LITERAL("queued"),
    MLN_BUFFER_LITERAL("{\"type\":\"test.queued-source\"}"),
    &completion.descriptor, NULL
  ));
  MLN_TEST_AWAIT_OK(mln_map_add_style_layer_json(
    map,
    MLN_BUFFER_LITERAL(
      "{\"id\":\"queued-dots\",\"type\":\"circle\",\"source\":\"queued\"}"
    ),
    MLN_BUFFER_LITERAL(""), &completion.descriptor, NULL
  ));
  mln_test_render_fixture fixture = {0};
  TEST_ASSERT_TRUE(mln_test_render_fixture_create_offscreen(map, &fixture));

  queued_source fetched = {.queue = queue.handle, .fetches = 1};
  TEST_ASSERT_TRUE(mln_test_style_render_until(
    &fixture, source_reached, &fetched, "the queued fetch"
  ));
  TEST_ASSERT_EQUAL_CHAR('f', mln_test_call_at(0)->kind);
  TEST_ASSERT_EQUAL_PTR(&token, mln_test_call_at(0)->user_data);
  TEST_ASSERT_EQUAL_UINT32(root_tile.z, seen_tiles[0].z);

  MLN_TEST_AWAIT_OK(mln_map_invalidate_source_tile(
    map, MLN_BUFFER_LITERAL("queued"), root_tile, &completion.descriptor, NULL
  ));
  queued_source refetched = {.queue = queue.handle, .fetches = 2, .cancels = 1};
  TEST_ASSERT_TRUE(mln_test_style_render_until(
    &fixture, source_reached, &refetched, "the queued cancel and refetch"
  ));

  // The cancel that this invalidation queues runs before the final release.
  MLN_TEST_OK(mln_delivery_queue_dispatch(queue.handle, NULL));
  const int wakes = atomic_load(&queue.wakes);
  MLN_TEST_AWAIT_OK(mln_map_invalidate_source_tile(
    map, MLN_BUFFER_LITERAL("queued"), root_tile, &completion.descriptor, NULL
  ));
  TEST_ASSERT_TRUE(mln_test_wait_for_count(&queue.wakes, wakes + 1));
  mln_test_render_fixture_destroy(&fixture);
  MLN_TEST_AWAIT_OK(mln_map_remove_style_layer(
    map, MLN_BUFFER_LITERAL("queued-dots"), &completion.descriptor, NULL
  ));
  MLN_TEST_AWAIT_OK(mln_map_remove_style_source(
    map, MLN_BUFFER_LITERAL("queued"), &completion.descriptor, NULL
  ));
  for (size_t index = 0; index < held_tile_request_count; index += 1) {
    mln_tile_request_release(held_tile_requests[index]);
  }
  held_tile_request_count = 0;
  mln_test_destroy_map(map);
  mln_test_destroy_runtime(runtime);

  const size_t before_release = mln_test_calls.count;
  mln_test_dispatch_until_calls(queue.handle, before_release + 2);
  TEST_ASSERT_EQUAL_CHAR('x', mln_test_call_at(before_release)->kind);
  TEST_ASSERT_EQUAL_CHAR('r', mln_test_call_at(mln_test_calls.count - 1)->kind);
  TEST_ASSERT_EQUAL_size_t(1, mln_test_count_calls('r', &token));
  // Every queued call named the source's ID.
  for (size_t index = 0; index < mln_test_calls.count; index += 1) {
    if (mln_test_call_at(index)->kind == 'r') continue;
    TEST_ASSERT_EQUAL_STRING("queued", seen_source_ids[index]);
  }

  mln_test_delivery_queue_release(&queue);
}

static void keep_request(
  void* user_data, const mln_resource_request_info* request,
  mln_resource_request handle
) {
  (void)request;
  if (mln_test_calls.count < mln_test_max_calls) {
    seen_requests[mln_test_calls.count] = handle;
  }
  mln_test_record_call('p', user_data, MLN_STATUS_OK, 0);
}

static void record_request_cancel(
  void* user_data, mln_resource_request handle
) {
  if (mln_test_calls.count < mln_test_max_calls) {
    seen_requests[mln_test_calls.count] = handle;
  }
  mln_test_record_call('k', user_data, MLN_STATUS_OK, 0);
}

static void a_request_cancel_handler_runs_its_cancel_then_its_release(void) {
  mln_test_calls_reset();
  mln_test_delivery_queue queue;
  mln_test_delivery_queue_create(&queue);
  const mln_resource_provider provider = {
    .size = sizeof(mln_resource_provider),
    .callback = keep_request,
    .queue = queue.handle,
  };
  mln_runtime runtime = mln_test_create_runtime();
  MLN_TEST_OK(mln_test_set_resource_provider(runtime, &provider));
  mln_map map = mln_test_create_map(runtime);
  MLN_TEST_OK(mln_test_map_set_style_url(map, "custom://cancel-queued.json"));

  mln_test_dispatch_until_calls(queue.handle, 1);
  TEST_ASSERT_EQUAL_CHAR('p', mln_test_call_at(0)->kind);
  const mln_resource_request handle = seen_requests[0];

  int token = 0;
  mln_resource_request_cancel_handler handler = {
    .size = sizeof(mln_resource_request_cancel_handler),
    .user_data = &token,
    .release_user_data = mln_test_record_release,
    .queue = queue.handle,
  };
  bool cancelled = false;
  MLN_TEST_INVALID(
    mln_resource_request_set_cancel_callback(handle, &handler, &cancelled, NULL)
  );
  handler.callback = record_request_cancel;
  MLN_TEST_OK(
    mln_resource_request_set_cancel_callback(handle, &handler, &cancelled, NULL)
  );
  TEST_ASSERT_FALSE(cancelled);

  // A new style discards the pending style request.
  MLN_TEST_OK(mln_test_map_set_style_json(map, mln_test_empty_style_json));
  mln_test_dispatch_until_calls(queue.handle, 3);
  TEST_ASSERT_EQUAL_CHAR('k', mln_test_call_at(1)->kind);
  TEST_ASSERT_EQUAL_PTR(&token, mln_test_call_at(1)->user_data);
  TEST_ASSERT_EQUAL_UINT64(handle, seen_requests[1]);
  TEST_ASSERT_EQUAL_CHAR('r', mln_test_call_at(2)->kind);
  TEST_ASSERT_EQUAL_PTR(&token, mln_test_call_at(2)->user_data);
  mln_resource_request_release(handle);

  MLN_TEST_OK(mln_test_clear_resource_provider(runtime));
  mln_test_destroy_map(map);
  mln_test_destroy_runtime(runtime);
  mln_test_delivery_queue_release(&queue);
}

MLN_TEST_GROUP {
  RUN_TEST(a_camera_end_handler_needs_a_callback_and_a_live_queue);
  RUN_TEST(a_plugin_source_runs_its_fetches_and_cancels_then_its_release);
  RUN_TEST(a_request_cancel_handler_runs_its_cancel_then_its_release);
}
