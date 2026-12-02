// Unified async plugin sources (GeoJSON and MVT delivery, invalidation,
// option validation, projection cutting, and callback lifecycle).

#include "support/delivery.h"
#include "support/style.h"
#include "support/test_support.h"

// Written from MapLibre threads and read from the test thread, so atomic. Each
// callback pulses, so the waits below wake on it.
typedef struct custom_probe {
  const char* source_id;
  atomic_size_t release_count;
  atomic_size_t fetch_count;
  atomic_size_t root_fetches;
  atomic_size_t root_cancels;
  _Atomic mln_tile_request root_request;
  // The tiles at zoom 1, indexed by y * 2 + x.
  atomic_size_t zoom_one_fetches[4];
  atomic_size_t zoom_one_cancels[4];
  _Atomic mln_tile_request zoom_one_requests[4];
  atomic_size_t misnamed;
} custom_probe;

static bool view_equals(mln_buffer_view view, const char* text) {
  return view.size == strlen(text) && memcmp(view.data, text, view.size) == 0;
}

static void probe_check_name(custom_probe* probe, mln_buffer_view source_id) {
  if (!view_equals(source_id, probe->source_id)) {
    atomic_fetch_add(&probe->misnamed, 1);
  }
}

static void probe_store_request(
  _Atomic mln_tile_request* slot, mln_tile_request request
) {
  const mln_tile_request previous = atomic_exchange(slot, request);
  if (previous != MLN_HANDLE_NULL) {
    mln_tile_request_release(previous);
  }
}

static void probe_release_pending(custom_probe* probe) {
  const mln_tile_request root =
    atomic_exchange(&probe->root_request, MLN_HANDLE_NULL);
  if (root != MLN_HANDLE_NULL) {
    mln_tile_request_release(root);
  }
  for (size_t index = 0; index < 4; index += 1) {
    const mln_tile_request req =
      atomic_exchange(&probe->zoom_one_requests[index], MLN_HANDLE_NULL);
    if (req != MLN_HANDLE_NULL) {
      mln_tile_request_release(req);
    }
  }
}

static void probe_fetch_tile(
  void* user_data, const mln_plugin_tile_fetch_info* info,
  mln_tile_request request
) {
  custom_probe* probe = user_data;
  probe_check_name(probe, info->source_id);
  atomic_fetch_add(&probe->fetch_count, 1);
  if (info->tile_id.z == 0) {
    probe_store_request(&probe->root_request, request);
    atomic_fetch_add(&probe->root_fetches, 1);
  } else if (info->tile_id.z == 1) {
    const size_t idx = info->tile_id.y * 2 + info->tile_id.x;
    probe_store_request(&probe->zoom_one_requests[idx], request);
    atomic_fetch_add(&probe->zoom_one_fetches[idx], 1);
  } else {
    mln_tile_request_release(request);
  }
  mln_test_pulse();
}

static void probe_cancel_tile(
  void* user_data, const mln_plugin_tile_cancel_info* info
) {
  custom_probe* probe = user_data;
  probe_check_name(probe, info->source_id);
  if (info->tile_id.z == 0) {
    atomic_fetch_add(&probe->root_cancels, 1);
  } else if (info->tile_id.z == 1) {
    atomic_fetch_add(
      &probe->zoom_one_cancels[info->tile_id.y * 2 + info->tile_id.x], 1
    );
  }
  mln_test_pulse();
}

static void probe_release(void* user_data) {
  atomic_fetch_add(&((custom_probe*)user_data)->release_count, 1);
  mln_test_pulse();
}

static const mln_canonical_tile_id root_tile = {.z = 0, .x = 0, .y = 0};

// Northeast of the origin, so of the tiles at zoom 1 it intersects only 1/1/0.
static const mln_lat_lng_bounds northeast_region = {{10.0, 10.0}, {20.0, 20.0}};
static const size_t northeast_tile = 1;

static mln_status deliver_geojson_point(mln_tile_request request) {
  const mln_plugin_tile_response response = {
    .size = sizeof(mln_plugin_tile_response),
    .kind = MLN_PLUGIN_TILE_RESPONSE_GEOJSON,
    .data.geojson =
      {.json = MLN_BUFFER_LITERAL(
         "{\"type\":\"FeatureCollection\",\"features\":[{\"type\":\"Feature\","
         "\"geometry\":{\"type\":\"Point\",\"coordinates\":[0,0]},"
         "\"properties\":{\"kind\":\"delivered\"}}]}"
       )},
  };
  return mln_tile_request_deliver(request, &response, NULL);
}

// One MVT tile holding layer "points" with one point feature, id 1, at the
// tile's center: a layer (version 2, extent 4096) whose feature is a MoveTo
// of (2048, 2048), zigzag-encoded.
static const uint8_t mvt_point_tile[] = {
  0x1a, 0x1a, 0x78, 0x02, 0x0a, 0x06, 'p',  'o',  'i',  'n',
  't',  's',  0x12, 0x0b, 0x08, 0x01, 0x18, 0x01, 0x22, 0x05,
  0x09, 0x80, 0x20, 0x80, 0x20, 0x28, 0x80, 0x20,
};

static mln_status deliver_mvt_point(mln_tile_request request) {
  const mln_plugin_tile_response response = {
    .size = sizeof(mln_plugin_tile_response),
    .kind = MLN_PLUGIN_TILE_RESPONSE_MVT,
    .data.mvt = {.bytes = {
                   .data = mvt_point_tile, .size = sizeof(mvt_point_tile)
                 }},
  };
  return mln_tile_request_deliver(request, &response, NULL);
}

typedef struct delivery_kind {
  const char* name;
  const char* type_name;
  const char* source_id;
  // The source layer a feature query names, or null when there is none.
  const char* source_layer;
  // A layer that draws the source, so its tiles become required.
  const char* layer_json;
  mln_status (*deliver_point)(mln_tile_request request);
} delivery_kind;

static const delivery_kind kinds[] = {
  {
    .name = "plugin geojson",
    .type_name = "test.plugin-geojson",
    .source_id = "plugin-geometry",
    .source_layer = NULL,
    .layer_json = "{\"id\":\"plugin-dots\",\"type\":\"circle\",\"source\":"
                  "\"plugin-geometry\"}",
    .deliver_point = deliver_geojson_point,
  },
  {
    .name = "plugin mvt",
    .type_name = "test.plugin-mvt",
    .source_id = "plugin-vector",
    .source_layer = "points",
    .layer_json = "{\"id\":\"plugin-dots\",\"type\":\"circle\",\"source\":"
                  "\"plugin-vector\",\"source-layer\":\"points\"}",
    .deliver_point = deliver_mvt_point,
  },
};

#define FOR_EACH_KIND(kind)               \
  for (const delivery_kind* kind = kinds; \
       kind < kinds + sizeof(kinds) / sizeof(kinds[0]); kind += 1)

static void init_probe(custom_probe* probe) {
  probe->source_id = "";
  atomic_init(&probe->release_count, 0);
  atomic_init(&probe->fetch_count, 0);
  atomic_init(&probe->root_fetches, 0);
  atomic_init(&probe->root_cancels, 0);
  atomic_init(&probe->root_request, MLN_HANDLE_NULL);
  for (size_t index = 0; index < 4; index += 1) {
    atomic_init(&probe->zoom_one_fetches[index], 0);
    atomic_init(&probe->zoom_one_cancels[index], 0);
    atomic_init(&probe->zoom_one_requests[index], MLN_HANDLE_NULL);
  }
  atomic_init(&probe->misnamed, 0);
}

static mln_runtime create_runtime_with_source_type(
  const char* type_name, custom_probe* probe
) {
  mln_registry_builder builder = MLN_HANDLE_NULL;
  mln_registry registry = MLN_HANDLE_NULL;
  MLN_TEST_OK(mln_registry_builder_create(&builder, NULL));
  MLN_TEST_OK(mln_registry_builder_register_builtins(builder, NULL));
  const mln_plugin_source_type_options options = {
    .size = sizeof(mln_plugin_source_type_options),
    .name = mln_buffer_view_from_cstr(type_name),
    .kind = MLN_PLUGIN_SOURCE_KIND_GEOMETRY,
  };
  const mln_plugin_source_handler handler = {
    .size = sizeof(mln_plugin_source_handler),
    .fetch_tile = probe_fetch_tile,
    .cancel_tile = probe_cancel_tile,
    .user_data = probe,
    .release_user_data = probe_release,
  };
  MLN_TEST_OK(mln_registry_builder_register_source_type(
    builder, &options, &handler, NULL
  ));
  MLN_TEST_OK(mln_registry_builder_build(builder, &registry, NULL));
  mln_registry_builder_release(builder);
  mln_runtime runtime = mln_test_create_runtime_with_options((mln_runtime_options){
    .size = sizeof(mln_runtime_options),
    .registry = registry,
  });
  mln_registry_release(registry);
  return runtime;
}

static void add_source(
  const delivery_kind* kind, mln_map map, custom_probe* probe
) {
  probe->source_id = kind->source_id;
  char json[128];
  snprintf(json, sizeof(json), "{\"type\":\"%s\"}", kind->type_name);
  MLN_TEST_AWAIT_OK(mln_map_add_style_source_json(
    map, mln_buffer_view_from_cstr(kind->source_id),
    mln_buffer_view_from_cstr(json), &completion.descriptor, NULL
  ));
}

static void draw_source(const delivery_kind* kind, mln_map map) {
  MLN_TEST_AWAIT_OK(mln_map_add_style_layer_json(
    map, mln_buffer_view_from_cstr(kind->layer_json), MLN_BUFFER_LITERAL(""),
    &completion.descriptor, NULL
  ));
}

static void source_type_registration_releases_user_data_once(void) {
  custom_probe probe;
  init_probe(&probe);

  mln_registry_builder builder = MLN_HANDLE_NULL;
  MLN_TEST_OK(mln_registry_builder_create(&builder, NULL));
  MLN_TEST_OK(mln_registry_builder_register_builtins(builder, NULL));

  // Rejected registrations must never call release_user_data.
  mln_plugin_source_type_options options = {
    .size = sizeof(mln_plugin_source_type_options),
    .name = MLN_BUFFER_LITERAL("test.lifecycle"),
    .kind = MLN_PLUGIN_SOURCE_KIND_GEOMETRY,
  };
  mln_plugin_source_handler handler = {
    .size = sizeof(mln_plugin_source_handler),
    .fetch_tile = probe_fetch_tile,
    .cancel_tile = probe_cancel_tile,
    .user_data = &probe,
    .release_user_data = probe_release,
  };

  mln_plugin_source_type_options bad_zoom = options;
  bad_zoom.fields = MLN_PLUGIN_SOURCE_TYPE_OPTION_MIN_ZOOM;
  bad_zoom.min_zoom = -1.0;
  TEST_ASSERT_EQUAL_INT(
    MLN_STATUS_INVALID_ARGUMENT,
    mln_registry_builder_register_source_type(builder, &bad_zoom, &handler, NULL)
  );

  mln_plugin_source_handler no_fetch = handler;
  no_fetch.fetch_tile = NULL;
  TEST_ASSERT_EQUAL_INT(
    MLN_STATUS_INVALID_ARGUMENT,
    mln_registry_builder_register_source_type(builder, &options, &no_fetch, NULL)
  );

  mln_plugin_source_type_options no_name = options;
  no_name.name = MLN_BUFFER_LITERAL("");
  TEST_ASSERT_EQUAL_INT(
    MLN_STATUS_INVALID_ARGUMENT,
    mln_registry_builder_register_source_type(builder, &no_name, &handler, NULL)
  );
  TEST_ASSERT_EQUAL_size_t(0, atomic_load(&probe.release_count));

  MLN_TEST_OK(
    mln_registry_builder_register_source_type(builder, &options, &handler, NULL)
  );
  // Duplicate registration is rejected without calling release_user_data.
  TEST_ASSERT_EQUAL_INT(
    MLN_STATUS_ALREADY_EXISTS,
    mln_registry_builder_register_source_type(builder, &options, &handler, NULL)
  );
  TEST_ASSERT_EQUAL_size_t(0, atomic_load(&probe.release_count));

  mln_registry registry = MLN_HANDLE_NULL;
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
    map, MLN_BUFFER_LITERAL("src"),
    MLN_BUFFER_LITERAL("{\"type\":\"test.lifecycle\"}"),
    &completion.descriptor, NULL
  ));
  TEST_ASSERT_EQUAL_size_t(0, atomic_load(&probe.release_count));

  mln_test_destroy_map(map);
  mln_test_destroy_runtime(runtime);
  TEST_ASSERT_EQUAL_size_t(1, atomic_load(&probe.release_count));

  // Unbuilt builder also releases accepted source callbacks once.
  custom_probe unbuilt_probe;
  init_probe(&unbuilt_probe);
  mln_registry_builder unbuilt = MLN_HANDLE_NULL;
  MLN_TEST_OK(mln_registry_builder_create(&unbuilt, NULL));
  handler.user_data = &unbuilt_probe;
  MLN_TEST_OK(
    mln_registry_builder_register_source_type(unbuilt, &options, &handler, NULL)
  );
  mln_registry_builder_release(unbuilt);
  TEST_ASSERT_EQUAL_size_t(1, atomic_load(&unbuilt_probe.release_count));
}

typedef struct probe_target {
  const custom_probe* probe;
  size_t root_fetches;
  size_t root_cancels;
} probe_target;

static bool probe_reached(void* context) {
  const probe_target* target = context;
  return atomic_load(&target->probe->root_fetches) >= target->root_fetches &&
         atomic_load(&target->probe->root_cancels) >= target->root_cancels;
}

typedef struct feature_target {
  const mln_test_render_fixture* fixture;
  const delivery_kind* kind;
} feature_target;

static bool delivered_feature_found(void* context) {
  const feature_target* target = context;
  const mln_test_feature_list list = mln_test_style_query_source(
    target->fixture, target->kind->source_id, target->kind->source_layer
  );
  return list.status == MLN_STATUS_OK && list.count == 1;
}

// Renders until the root tile is fetched.
static void start_rendering(
  const delivery_kind* kind, mln_map map, custom_probe* probe,
  mln_test_render_fixture* fixture
) {
  mln_test_load_style_and_wait(map, mln_test_background_style_json);
  add_source(kind, map, probe);
  draw_source(kind, map);
  TEST_ASSERT_TRUE_MESSAGE(
    mln_test_render_fixture_create_offscreen(map, fixture), kind->name
  );
  probe_target fetched = {.probe = probe, .root_fetches = 1};
  TEST_ASSERT_TRUE_MESSAGE(
    mln_test_style_render_until(
      fixture, probe_reached, &fetched, "the root tile's fetch"
    ),
    kind->name
  );
}

static void a_delivered_tile_becomes_features_and_invalidation_refetches_it(
  void
) {
  FOR_EACH_KIND(kind) {
    custom_probe probe;
    init_probe(&probe);
    mln_runtime runtime =
      create_runtime_with_source_type(kind->type_name, &probe);
    mln_map map = mln_test_create_map(runtime);
    mln_test_render_fixture fixture = {0};
    start_rendering(kind, map, &probe, &fixture);

    const mln_test_feature_list before = mln_test_style_query_source(
      &fixture, kind->source_id, kind->source_layer
    );
    MLN_TEST_OK_MESSAGE(before.status, kind->name);
    TEST_ASSERT_EQUAL_size_t_MESSAGE(0, before.count, kind->name);

    const mln_tile_request req =
      atomic_exchange(&probe.root_request, MLN_HANDLE_NULL);
    TEST_ASSERT_NOT_EQUAL_UINT64_MESSAGE(MLN_HANDLE_NULL, req, kind->name);
    MLN_TEST_OK_MESSAGE(kind->deliver_point(req), kind->name);
    feature_target features = {.fixture = &fixture, .kind = kind};
    TEST_ASSERT_TRUE_MESSAGE(
      mln_test_style_render_until(
        &fixture, delivered_feature_found, &features, "the delivered feature"
      ),
      kind->name
    );

    const size_t fetches = atomic_load(&probe.root_fetches);
    const size_t cancels = atomic_load(&probe.root_cancels);
    MLN_TEST_AWAIT_OK(mln_map_invalidate_source_tile(
      map, mln_buffer_view_from_cstr(kind->source_id), root_tile,
      &completion.descriptor, NULL
    ));
    probe_target refetched = {
      .probe = &probe,
      .root_fetches = fetches + 1,
      .root_cancels = cancels + 1,
    };
    TEST_ASSERT_TRUE_MESSAGE(
      mln_test_style_render_until(
        &fixture, probe_reached, &refetched, "the invalidated tile's fetch"
      ),
      kind->name
    );
    TEST_ASSERT_EQUAL_size_t_MESSAGE(
      cancels + 1, atomic_load(&probe.root_cancels), kind->name
    );

    // Clearing source tiles also triggers a fresh fetch.
    const size_t fetches_before_clear = atomic_load(&probe.root_fetches);
    MLN_TEST_AWAIT_OK(mln_map_clear_source_tiles(
      map, mln_buffer_view_from_cstr(kind->source_id), &completion.descriptor,
      NULL
    ));
    probe_target cleared = {
      .probe = &probe,
      .root_fetches = fetches_before_clear + 1,
      .root_cancels = cancels + 1,
    };
    TEST_ASSERT_TRUE_MESSAGE(
      mln_test_style_render_until(
        &fixture, probe_reached, &cleared, "the cleared tile's fetch"
      ),
      kind->name
    );

    // Every fetch and cancel named the source's ID.
    TEST_ASSERT_EQUAL_size_t_MESSAGE(
      0, atomic_load(&probe.misnamed), kind->name
    );

    probe_release_pending(&probe);
    mln_test_render_fixture_destroy(&fixture);
    mln_test_destroy_map(map);
    mln_test_destroy_runtime(runtime);
    TEST_ASSERT_EQUAL_size_t_MESSAGE(
      1, atomic_load(&probe.release_count), kind->name
    );
  }
}

typedef struct zoom_one_target {
  const custom_probe* probe;
  size_t fetches[4];
} zoom_one_target;

static bool zoom_one_fetches_reached(void* context) {
  const zoom_one_target* target = context;
  for (size_t index = 0; index < 4; index += 1) {
    if (
      atomic_load(&target->probe->zoom_one_fetches[index]) <
      target->fetches[index]
    ) {
      return false;
    }
  }
  return true;
}

// Centers the map on the origin at zoom 1, where it shows all four tiles of
// that zoom.
static void center_at_zoom_one(mln_map map) {
  mln_camera_update update = {
    .size = sizeof(mln_camera_update),
    .camera = {.size = sizeof(mln_camera_options)}
  };
  update.camera.fields = MLN_CAMERA_OPTION_CENTER | MLN_CAMERA_OPTION_ZOOM;
  update.camera.zoom = 1.0;
  MLN_TEST_AWAIT_OK(
    mln_map_update_camera(map, &update, &completion.descriptor, NULL)
  );
}

static void a_region_invalidation_refetches_the_tiles_it_intersects(void) {
  FOR_EACH_KIND(kind) {
    custom_probe probe;
    init_probe(&probe);
    mln_runtime runtime =
      create_runtime_with_source_type(kind->type_name, &probe);
    mln_map map = mln_test_create_map(runtime);
    mln_test_load_style_and_wait(map, mln_test_background_style_json);
    add_source(kind, map, &probe);
    draw_source(kind, map);
    center_at_zoom_one(map);
    mln_test_render_fixture fixture = {0};
    TEST_ASSERT_TRUE_MESSAGE(
      mln_test_render_fixture_create_offscreen(map, &fixture), kind->name
    );
    zoom_one_target target = {.probe = &probe, .fetches = {1, 1, 1, 1}};
    TEST_ASSERT_TRUE_MESSAGE(
      mln_test_style_render_until(
        &fixture, zoom_one_fetches_reached, &target, "the zoom 1 tiles' fetches"
      ),
      kind->name
    );

    size_t cancels[4];
    for (size_t index = 0; index < 4; index += 1) {
      target.fetches[index] = atomic_load(&probe.zoom_one_fetches[index]);
      cancels[index] = atomic_load(&probe.zoom_one_cancels[index]);
    }
    MLN_TEST_AWAIT_OK(mln_map_invalidate_source_region(
      map, mln_buffer_view_from_cstr(kind->source_id), northeast_region,
      &completion.descriptor, NULL
    ));
    target.fetches[northeast_tile] += 1;
    cancels[northeast_tile] += 1;
    TEST_ASSERT_TRUE_MESSAGE(
      mln_test_style_render_until(
        &fixture, zoom_one_fetches_reached, &target,
        "the invalidated tile's fetch"
      ),
      kind->name
    );
    for (size_t index = 0; index < 4; index += 1) {
      TEST_ASSERT_EQUAL_size_t_MESSAGE(
        target.fetches[index], atomic_load(&probe.zoom_one_fetches[index]),
        kind->name
      );
      TEST_ASSERT_EQUAL_size_t_MESSAGE(
        cancels[index], atomic_load(&probe.zoom_one_cancels[index]), kind->name
      );
    }
    TEST_ASSERT_EQUAL_size_t_MESSAGE(
      0, atomic_load(&probe.misnamed), kind->name
    );

    probe_release_pending(&probe);
    mln_test_render_fixture_destroy(&fixture);
    mln_test_destroy_map(map);
    mln_test_destroy_runtime(runtime);
  }
}

// Answers each fetch with a point whose "source" property is info->source_id.
static void answer_with_source_id(
  void* user_data, const mln_plugin_tile_fetch_info* info,
  mln_tile_request request
) {
  (void)user_data;
  char data[256];
  snprintf(
    data, sizeof(data),
    "{\"type\":\"FeatureCollection\",\"features\":[{\"type\":\"Feature\","
    "\"geometry\":{\"type\":\"Point\",\"coordinates\":[0,0]},"
    "\"properties\":{\"source\":\"%.*s\"}}]}",
    (int)info->source_id.size, (const char*)info->source_id.data
  );
  const mln_plugin_tile_response response = {
    .size = sizeof(mln_plugin_tile_response),
    .kind = MLN_PLUGIN_TILE_RESPONSE_GEOJSON,
    .data.geojson = {.json = mln_buffer_view_from_cstr(data)},
  };
  (void)mln_tile_request_deliver(request, &response, NULL);
}

typedef struct shared_target {
  const mln_test_render_fixture* fixture;
  const char* source_ids[2];
} shared_target;

static bool source_answered(
  const mln_test_render_fixture* fixture, const char* source_id
) {
  const mln_test_feature_list list =
    mln_test_style_query_source(fixture, source_id, NULL);
  char property[64];
  snprintf(property, sizeof(property), "\"source\":\"%s\"", source_id);
  return list.status == MLN_STATUS_OK && list.count == 1 &&
         strstr(list.features[0].feature, property) != NULL;
}

static bool both_sources_answered(void* context) {
  const shared_target* target = context;
  return source_answered(target->fixture, target->source_ids[0]) &&
         source_answered(target->fixture, target->source_ids[1]);
}

static void sources_that_share_a_callback_answer_their_own_tiles(void) {
  mln_registry_builder builder = MLN_HANDLE_NULL;
  mln_registry registry = MLN_HANDLE_NULL;
  MLN_TEST_OK(mln_registry_builder_create(&builder, NULL));
  MLN_TEST_OK(mln_registry_builder_register_builtins(builder, NULL));
  int shared = 0;
  const mln_plugin_source_type_options options = {
    .size = sizeof(mln_plugin_source_type_options),
    .name = MLN_BUFFER_LITERAL("test.shared-source"),
    .kind = MLN_PLUGIN_SOURCE_KIND_GEOMETRY,
  };
  const mln_plugin_source_handler handler = {
    .size = sizeof(mln_plugin_source_handler),
    .fetch_tile = answer_with_source_id,
    .user_data = &shared,
  };
  MLN_TEST_OK(
    mln_registry_builder_register_source_type(builder, &options, &handler, NULL)
  );
  MLN_TEST_OK(mln_registry_builder_build(builder, &registry, NULL));
  mln_registry_builder_release(builder);

  mln_runtime runtime = mln_test_create_runtime_with_options((mln_runtime_options){
    .size = sizeof(mln_runtime_options),
    .registry = registry,
  });
  mln_registry_release(registry);
  mln_map map = mln_test_create_map(runtime);
  mln_test_load_style_and_wait(map, mln_test_background_style_json);
  shared_target target = {.source_ids = {"first", "second"}};
  for (size_t index = 0; index < 2; index += 1) {
    MLN_TEST_AWAIT_OK(mln_map_add_style_source_json(
      map, mln_buffer_view_from_cstr(target.source_ids[index]),
      MLN_BUFFER_LITERAL("{\"type\":\"test.shared-source\"}"),
      &completion.descriptor, NULL
    ));
    char layer[96];
    snprintf(
      layer, sizeof(layer),
      "{\"id\":\"%s-dots\",\"type\":\"circle\",\"source\":\"%s\"}",
      target.source_ids[index], target.source_ids[index]
    );
    MLN_TEST_AWAIT_OK(mln_map_add_style_layer_json(
      map, mln_buffer_view_from_cstr(layer), MLN_BUFFER_LITERAL(""),
      &completion.descriptor, NULL
    ));
  }
  mln_test_render_fixture fixture = {0};
  TEST_ASSERT_TRUE(mln_test_render_fixture_create_offscreen(map, &fixture));
  target.fixture = &fixture;
  TEST_ASSERT_TRUE(mln_test_style_render_until(
    &fixture, both_sources_answered, &target, "each source's own answer"
  ));

  mln_test_render_fixture_destroy(&fixture);
  mln_test_destroy_map(map);
  mln_test_destroy_runtime(runtime);
}

// Set from MapLibre's threads, so it lives in static storage that outlives any
// registration a failing case leaves behind.
static atomic_bool tile_error_logged;
static char tile_error_fragment[64];

static void record_tile_error(
  void* user_data, uint32_t severity, uint32_t event, int64_t code,
  mln_buffer_view message_view
) {
  const char* message = message_view.data;
  (void)user_data;
  (void)event;
  (void)code;
  if (
    severity == MLN_LOG_SEVERITY_ERROR &&
    strstr(message, tile_error_fragment) != NULL
  ) {
    mln_test_flag_set(&tile_error_logged);
  }
}

static bool tile_error_reported(void* context) {
  (void)context;
  return atomic_load(&tile_error_logged);
}

static void fail_and_recover_tile(const delivery_kind* kind) {
  custom_probe probe;
  init_probe(&probe);
  mln_runtime runtime =
    create_runtime_with_source_type(kind->type_name, &probe);
  mln_map map = mln_test_create_map(runtime);
  mln_test_render_fixture fixture = {0};
  start_rendering(kind, map, &probe, &fixture);

  const mln_tile_request req1 =
    atomic_exchange(&probe.root_request, MLN_HANDLE_NULL);
  TEST_ASSERT_NOT_EQUAL_UINT64_MESSAGE(MLN_HANDLE_NULL, req1, kind->name);
  const mln_plugin_tile_response err_response = {
    .size = sizeof(mln_plugin_tile_response),
    .kind = MLN_PLUGIN_TILE_RESPONSE_ERROR,
    .data.error =
      {.message = MLN_BUFFER_LITERAL("provider failed"), .retrying = false},
  };
  MLN_TEST_OK_MESSAGE(
    mln_tile_request_deliver(req1, &err_response, NULL), kind->name
  );
  TEST_ASSERT_TRUE_MESSAGE(
    mln_test_style_render_until(
      &fixture, tile_error_reported, NULL, "the tile's error"
    ),
    kind->name
  );

  const size_t fetches = atomic_load(&probe.root_fetches);
  MLN_TEST_AWAIT_OK(mln_map_invalidate_source_tile(
    map, mln_buffer_view_from_cstr(kind->source_id), root_tile,
    &completion.descriptor, NULL
  ));
  probe_target refetched = {.probe = &probe, .root_fetches = fetches + 1};
  TEST_ASSERT_TRUE_MESSAGE(
    mln_test_style_render_until(
      &fixture, probe_reached, &refetched, "the failed tile's fetch"
    ),
    kind->name
  );

  const mln_tile_request req2 =
    atomic_exchange(&probe.root_request, MLN_HANDLE_NULL);
  TEST_ASSERT_NOT_EQUAL_UINT64_MESSAGE(MLN_HANDLE_NULL, req2, kind->name);
  MLN_TEST_OK_MESSAGE(kind->deliver_point(req2), kind->name);
  feature_target features = {.fixture = &fixture, .kind = kind};
  TEST_ASSERT_TRUE_MESSAGE(
    mln_test_style_render_until(
      &fixture, delivered_feature_found, &features, "the delivered feature"
    ),
    kind->name
  );

  probe_release_pending(&probe);
  mln_test_render_fixture_destroy(&fixture);
  mln_test_destroy_map(map);
  mln_test_destroy_runtime(runtime);
}

static void a_failed_tile_is_reported_and_invalidation_refetches_it(void) {
  FOR_EACH_KIND(kind) {
    atomic_store(&tile_error_logged, false);
    snprintf(
      tile_error_fragment, sizeof(tile_error_fragment),
      "source_id=%s error=provider failed", kind->source_id
    );
    const mln_log_handler handler = {
      .size = sizeof(mln_log_handler),
      .callback = record_tile_error,
    };
    MLN_TEST_OK(mln_log_set_callback(&handler, NULL));
    if (TEST_PROTECT()) {
      fail_and_recover_tile(kind);
    }
    (void)mln_log_clear_callback(NULL);
  }
}

static uint32_t source_type(mln_map map, const char* id) {
  mln_test_completion info =
    mln_test_completion_default(sizeof(mln_style_source_info));
  MLN_TEST_OK(mln_map_get_style_source(
    map, mln_buffer_view_from_cstr(id), &info.descriptor, NULL
  ));
  mln_style_source_info result = {0};
  MLN_TEST_OK(mln_test_completion_finish_value(&info, &result, sizeof(result)));
  return result.type;
}

static void invalidation_checks_source_tile_and_bounds(void) {
  custom_probe probe;
  init_probe(&probe);
  mln_runtime runtime =
    create_runtime_with_source_type("test.plugin-src", &probe);
  mln_map map = mln_test_create_map(runtime);
  mln_test_load_style_and_wait(map, mln_test_background_style_json);
  MLN_TEST_AWAIT_OK(mln_map_add_style_source_json(
    map, MLN_BUFFER_LITERAL("plugin"),
    MLN_BUFFER_LITERAL("{\"type\":\"test.plugin-src\"}"),
    &completion.descriptor, NULL
  ));
  MLN_TEST_AWAIT_OK(mln_map_add_style_source_json(
    map, MLN_BUFFER_LITERAL("builtin-geo"),
    MLN_BUFFER_LITERAL(MLN_TEST_EMPTY_GEOJSON_SOURCE), &completion.descriptor,
    NULL
  ));
  TEST_ASSERT_EQUAL_UINT32(
    MLN_STYLE_SOURCE_TYPE_UNKNOWN, source_type(map, "plugin")
  );

  const mln_buffer_view plugin = MLN_BUFFER_LITERAL("plugin");
  const mln_buffer_view builtin = MLN_BUFFER_LITERAL("builtin-geo");
  const mln_buffer_view missing = MLN_BUFFER_LITERAL("missing");

  MLN_TEST_AWAIT_OK(mln_map_invalidate_source_tile(
    map, plugin, root_tile, &completion.descriptor, NULL
  ));
  MLN_TEST_AWAIT_OK(mln_map_invalidate_source_region(
    map, plugin, northeast_region, &completion.descriptor, NULL
  ));
  MLN_TEST_AWAIT_OK(
    mln_map_clear_source_tiles(map, plugin, &completion.descriptor, NULL)
  );

  MLN_TEST_EXPECT_COMMAND_FAILED(
    MLN_STATUS_INVALID_ARGUMENT, "southwest must be less than or equal",
    mln_map_invalidate_source_region(
      map, plugin, (mln_lat_lng_bounds){{1, 1}, {-1, -1}},
      &completion.descriptor, NULL
    )
  );
  MLN_TEST_EXPECT_COMMAND_FAILED(
    MLN_STATUS_INVALID_ARGUMENT, "within zoom bounds",
    mln_map_invalidate_source_tile(
      map, plugin, (mln_canonical_tile_id){.z = 1, .x = 2, .y = 0},
      &completion.descriptor, NULL
    )
  );
  MLN_TEST_EXPECT_COMMAND_FAILED(
    MLN_STATUS_NOT_FOUND, "does not exist",
    mln_map_invalidate_source_tile(
      map, missing, root_tile, &completion.descriptor, NULL
    )
  );
  MLN_TEST_AWAIT_COMMAND(
    MLN_STATUS_INVALID_ARGUMENT,
    mln_map_invalidate_source_tile(
      map, builtin, root_tile, &completion.descriptor, NULL
    )
  );
  MLN_TEST_AWAIT_COMMAND(
    MLN_STATUS_INVALID_ARGUMENT,
    mln_map_invalidate_source_region(
      map, builtin, (mln_lat_lng_bounds){{-1, -1}, {1, 1}},
      &completion.descriptor, NULL
    )
  );
  MLN_TEST_AWAIT_COMMAND(
    MLN_STATUS_INVALID_ARGUMENT,
    mln_map_clear_source_tiles(map, builtin, &completion.descriptor, NULL)
  );

  mln_test_destroy_map(map);
  mln_test_destroy_runtime(runtime);
  TEST_ASSERT_EQUAL_size_t(1, atomic_load(&probe.release_count));
}

// Every plugin source type option field, each set to a value in range.
static mln_plugin_source_type_options every_source_option(const char* name) {
  mln_plugin_source_type_options options = {
    .size = sizeof(mln_plugin_source_type_options),
    .fields = MLN_PLUGIN_SOURCE_TYPE_OPTION_MIN_ZOOM |
              MLN_PLUGIN_SOURCE_TYPE_OPTION_MAX_ZOOM |
              MLN_PLUGIN_SOURCE_TYPE_OPTION_TILE_SIZE |
              MLN_PLUGIN_SOURCE_TYPE_OPTION_SCHEME,
    .name = mln_buffer_view_from_cstr(name),
    .kind = MLN_PLUGIN_SOURCE_KIND_GEOMETRY,
    .kind_options.geometry =
      {
        .fields = MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_BUFFER |
                  MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_TOLERANCE |
                  MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_CLIP |
                  MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_WRAP,
        .buffer = 64,
        .tolerance = 0.5,
        .clip = true,
        .wrap = true,
      },
    .min_zoom = 1.0,
    .max_zoom = 12.0,
    .tile_size = 256,
    .scheme = MLN_PLUGIN_TILE_SCHEME_XYZ,
  };
  return options;
}

static void fractional_max_zoom(mln_plugin_source_type_options* options) {
  options->max_zoom = 4.5;
}
static void inverted_zoom(mln_plugin_source_type_options* options) {
  options->min_zoom = 10.0;
  options->max_zoom = 4.0;
}
static void negative_tolerance(mln_plugin_source_type_options* options) {
  options->kind_options.geometry.tolerance = -1.0;
}
static void empty_tiles(mln_plugin_source_type_options* options) {
  options->tile_size = 0;
}
static void uneven_tiles(mln_plugin_source_type_options* options) {
  options->tile_size = 300;
}
static void oversized_tiles(mln_plugin_source_type_options* options) {
  options->tile_size = 16384;
}
static void oversized_buffer(mln_plugin_source_type_options* options) {
  options->kind_options.geometry.buffer = 70000;
}

static const struct {
  const char* label;
  void (*mutate)(mln_plugin_source_type_options* options);
  const char* fragment;
} source_option_cases[] = {
  {"fractional max zoom", fractional_max_zoom,
   "max_zoom must be an integer within [0, 32]"},
  {"inverted zoom range", inverted_zoom,
   "min_zoom must be less than or equal to max_zoom"},
  {"negative tolerance", negative_tolerance, "tolerance"},
  {"empty tiles", empty_tiles,
   "tile_size must be a power of two within [1, 8192]"},
  {"uneven tiles", uneven_tiles,
   "tile_size must be a power of two within [1, 8192]"},
  {"oversized tiles", oversized_tiles,
   "tile_size must be a power of two within [1, 8192]"},
  {"oversized buffer", oversized_buffer,
   "buffer must be at most 2047 for a tile_size of 256"},
};

// Tile sizes with the widest buffer each takes.
static const struct {
  uint32_t tile_size;
  uint32_t buffer;
} source_buffer_limits[] = {{8192, 65535}, {16, 127}, {1, 7}};

static void plugin_sources_take_and_validate_every_option(void) {
  custom_probe probe;
  init_probe(&probe);
  const mln_plugin_source_handler handler = {
    .size = sizeof(mln_plugin_source_handler),
    .fetch_tile = probe_fetch_tile,
    .user_data = &probe,
    .release_user_data = probe_release,
  };
  mln_registry_builder builder = MLN_HANDLE_NULL;
  MLN_TEST_OK(mln_registry_builder_create(&builder, NULL));

  mln_plugin_source_type_options options =
    every_source_option("test.every-option");
  MLN_TEST_OK(
    mln_registry_builder_register_source_type(builder, &options, &handler, NULL)
  );

  const size_t limit_count =
    sizeof(source_buffer_limits) / sizeof(source_buffer_limits[0]);
  for (size_t index = 0; index < limit_count; index += 1) {
    char name[32];
    snprintf(name, sizeof(name), "test.accepted-%zu", index);
    options = every_source_option(name);
    options.tile_size = source_buffer_limits[index].tile_size;
    options.kind_options.geometry.buffer = source_buffer_limits[index].buffer;
    MLN_TEST_OK(mln_registry_builder_register_source_type(
      builder, &options, &handler, NULL
    ));

    // One pixel more is too wide.
    options.kind_options.geometry.buffer += 1;
    snprintf(name, sizeof(name), "test.too-wide-%zu", index);
    options.name = mln_buffer_view_from_cstr(name);
    char fragment[64];
    snprintf(
      fragment, sizeof(fragment),
      "buffer must be at most %u for a tile_size of %u",
      (unsigned)source_buffer_limits[index].buffer,
      (unsigned)source_buffer_limits[index].tile_size
    );
    TEST_ASSERT_EQUAL_INT(
      MLN_STATUS_INVALID_ARGUMENT,
      mln_registry_builder_register_source_type(
        builder, &options, &handler, MLN_TEST_DIAGNOSTIC
      )
    );
    TEST_ASSERT_NOT_NULL_MESSAGE(
      strstr(mln_test_last_error(), fragment), mln_test_last_error()
    );
  }

  for (size_t index = 0;
       index < sizeof(source_option_cases) / sizeof(source_option_cases[0]);
       index += 1) {
    char name[32];
    snprintf(name, sizeof(name), "test.invalid-%zu", index);
    options = every_source_option(name);
    source_option_cases[index].mutate(&options);
    TEST_ASSERT_EQUAL_INT_MESSAGE(
      MLN_STATUS_INVALID_ARGUMENT,
      mln_registry_builder_register_source_type(
        builder, &options, &handler, MLN_TEST_DIAGNOSTIC
      ),
      source_option_cases[index].label
    );
    TEST_ASSERT_NOT_NULL_MESSAGE(
      strstr(mln_test_last_error(), source_option_cases[index].fragment),
      source_option_cases[index].label
    );
  }

  mln_registry_builder_release(builder);
  TEST_ASSERT_EQUAL_size_t(1 + limit_count, atomic_load(&probe.release_count));
}

static mln_status deliver_geometry_feature(mln_tile_request request) {
  const mln_plugin_tile_response response = {
    .size = sizeof(mln_plugin_tile_response),
    .kind = MLN_PLUGIN_TILE_RESPONSE_GEOJSON,
    .data.geojson =
      {.json = MLN_BUFFER_LITERAL(
         "{\"type\":\"Feature\",\"geometry\":{\"type\":\"Point\","
         "\"coordinates\":[0,0]},\"properties\":{}}"
       )},
  };
  return mln_tile_request_deliver(request, &response, NULL);
}

static mln_status deliver_bare_geometry(mln_tile_request request) {
  const mln_plugin_tile_response response = {
    .size = sizeof(mln_plugin_tile_response),
    .kind = MLN_PLUGIN_TILE_RESPONSE_GEOJSON,
    .data.geojson =
      {.json = MLN_BUFFER_LITERAL("{\"type\":\"Point\",\"coordinates\":[0,0]}")},
  };
  return mln_tile_request_deliver(request, &response, NULL);
}

static void a_geometry_tile_takes_one_feature_or_a_bare_geometry(void) {
  const delivery_kind* kind = &kinds[0];
  mln_status (*const deliveries[])(mln_tile_request) = {
    deliver_geometry_feature,
    deliver_bare_geometry,
  };
  for (size_t index = 0; index < sizeof(deliveries) / sizeof(deliveries[0]);
       index += 1) {
    custom_probe probe;
    init_probe(&probe);
    mln_runtime runtime =
      create_runtime_with_source_type(kind->type_name, &probe);
    mln_map map = mln_test_create_map(runtime);
    mln_test_render_fixture fixture = {0};
    start_rendering(kind, map, &probe, &fixture);

    const mln_tile_request req =
      atomic_exchange(&probe.root_request, MLN_HANDLE_NULL);
    TEST_ASSERT_NOT_EQUAL_UINT64(MLN_HANDLE_NULL, req);
    MLN_TEST_OK(deliveries[index](req));
    feature_target features = {.fixture = &fixture, .kind = kind};
    TEST_ASSERT_TRUE(mln_test_style_render_until(
      &fixture, delivered_feature_found, &features, "the delivered feature"
    ));

    probe_release_pending(&probe);
    mln_test_render_fixture_destroy(&fixture);
    mln_test_destroy_map(map);
    mln_test_destroy_runtime(runtime);
  }
}

// Answers each fetch with the box from 0 to 20 E and 20 to 40 N, in lng/lat.
static void answer_with_a_box(
  void* user_data, const mln_plugin_tile_fetch_info* info,
  mln_tile_request request
) {
  (void)user_data;
  (void)info;
  const mln_plugin_tile_response response = {
    .size = sizeof(mln_plugin_tile_response),
    .kind = MLN_PLUGIN_TILE_RESPONSE_GEOJSON,
    .data.geojson =
      {.json = MLN_BUFFER_LITERAL(
         "{\"type\":\"FeatureCollection\",\"features\":[{\"type\":\"Feature\","
         "\"geometry\":{\"type\":\"Polygon\",\"coordinates\":[[[0,20],[20,20],"
         "[20,40],[0,40],[0,20]]]},\"properties\":{}}]}"
       )},
  };
  (void)mln_tile_request_deliver(request, &response, NULL);
}

typedef struct point_target {
  const mln_test_render_fixture* fixture;
  mln_screen_point point;
} point_target;

static bool one_feature_at_point(void* context) {
  const point_target* target = context;
  const mln_rendered_query_geometry geometry = {
    .size = sizeof(mln_rendered_query_geometry),
    .type = MLN_RENDERED_QUERY_GEOMETRY_TYPE_POINT,
    .data = {.point = target->point},
  };
  const mln_test_feature_list list =
    mln_test_style_query_rendered_with(target->fixture, &geometry, NULL);
  return list.status == MLN_STATUS_OK && list.count == 1;
}

// On a map drawn in a registered projection, the host's GeoJSON is cut in the
// projection's world square.
static void a_geometry_tile_is_cut_in_the_maps_registered_projection(void) {
  mln_registry_builder builder = MLN_HANDLE_NULL;
  mln_registry registry = MLN_HANDLE_NULL;
  MLN_TEST_OK(mln_registry_builder_create(&builder, NULL));
  MLN_TEST_OK(mln_registry_builder_register_builtins(builder, NULL));
  const mln_plugin_source_type_options options = {
    .size = sizeof(mln_plugin_source_type_options),
    .name = MLN_BUFFER_LITERAL("test.clipped-box"),
    .kind = MLN_PLUGIN_SOURCE_KIND_GEOMETRY,
    .kind_options.geometry =
      {
        .fields = MLN_PLUGIN_GEOMETRY_SOURCE_OPTION_CLIP,
        .clip = true,
      },
  };
  const mln_plugin_source_handler handler = {
    .size = sizeof(mln_plugin_source_handler),
    .fetch_tile = answer_with_a_box,
  };
  MLN_TEST_OK(
    mln_registry_builder_register_source_type(builder, &options, &handler, NULL)
  );
  MLN_TEST_OK(mln_registry_builder_build(builder, &registry, NULL));
  mln_registry_builder_release(builder);

  mln_runtime runtime = mln_test_create_runtime_with_options((mln_runtime_options){
    .size = sizeof(mln_runtime_options),
    .registry = registry,
  });
  mln_registry_release(registry);
  mln_map map = mln_test_create_map(runtime);
  mln_test_load_style_and_wait(
    map, MLN_BUFFER_LITERAL(
           "{\"version\":8,\"projection\":{\"type\":\"identity\"},"
           "\"center\":[10,30],\"zoom\":0,\"sources\":{},\"layers\":[]}"
         )
  );
  MLN_TEST_AWAIT_OK(mln_map_add_style_source_json(
    map, MLN_BUFFER_LITERAL("plugin"),
    MLN_BUFFER_LITERAL("{\"type\":\"test.clipped-box\"}"),
    &completion.descriptor, NULL
  ));
  MLN_TEST_AWAIT_OK(mln_map_add_style_layer_json(
    map,
    MLN_BUFFER_LITERAL(
      "{\"id\":\"box\",\"type\":\"fill\",\"source\":\"plugin\","
      "\"paint\":{\"fill-color\":\"red\"}}"
    ),
    MLN_BUFFER_LITERAL(""), &completion.descriptor, NULL
  ));
  mln_test_render_fixture fixture = {0};
  TEST_ASSERT_TRUE(mln_test_render_fixture_create_offscreen(map, &fixture));

  point_target target = {.fixture = &fixture};
  mln_map_projection projection = MLN_HANDLE_NULL;
  MLN_TEST_OK_MESSAGE(
    mln_map_projection_create(map, NULL, &projection, MLN_TEST_DIAGNOSTIC),
    mln_test_last_error()
  );
  MLN_TEST_OK(mln_map_projection_pixel_for_lat_lng(
    projection, (mln_lat_lng){.latitude = 30.0, .longitude = 10.0},
    &target.point, NULL
  ));
  mln_map_projection_release(projection);
  TEST_ASSERT_TRUE(mln_test_style_render_until(
    &fixture, one_feature_at_point, &target, "the box at 10 E, 30 N"
  ));

  mln_test_render_fixture_destroy(&fixture);
  mln_test_destroy_map(map);
  mln_test_destroy_runtime(runtime);
}

MLN_TEST_GROUP {
  RUN_TEST(source_type_registration_releases_user_data_once);
  RUN_TEST(a_delivered_tile_becomes_features_and_invalidation_refetches_it);
  RUN_TEST(a_region_invalidation_refetches_the_tiles_it_intersects);
  RUN_TEST(sources_that_share_a_callback_answer_their_own_tiles);
  RUN_TEST(a_failed_tile_is_reported_and_invalidation_refetches_it);
  RUN_TEST(invalidation_checks_source_tile_and_bounds);
  RUN_TEST(plugin_sources_take_and_validate_every_option);
  RUN_TEST(a_geometry_tile_takes_one_feature_or_a_bare_geometry);
  RUN_TEST(a_geometry_tile_is_cut_in_the_maps_registered_projection);
}
