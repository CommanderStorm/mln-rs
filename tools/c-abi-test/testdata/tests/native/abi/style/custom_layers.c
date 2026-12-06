// Plugin layers using Draws::lend and AfterGpu over the memory-isolated Plugin
// ABI (`maplibre_plugin_abi.h`): their place in the style, the order of their
// callbacks across a frame, GPU teardown on removal or session abandon, and
// plugin module loading (`ENTRY_POINT` and invalid modules).

#include <maplibre_plugin_abi.h>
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
  mln_plugin_host api;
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
  uint64_t after_gpu;
} recording_instance;

static mln_status capture_u64_reply(
  void* context, mln_buffer_view reply, mln_buffer_view payload
) {
  (void)payload;
  if (reply.size != sizeof(uint64_t) || reply.data == NULL) {
    return MLN_STATUS_INVALID_ARGUMENT;
  }
  memcpy(context, reply.data, sizeof(uint64_t));
  return MLN_STATUS_OK;
}

static void record(recording_host* host, char kind) {
  if (host->log == NULL) return;
  const int index = atomic_fetch_add(&host->log->length, 1);
  if (index < call_capacity) {
    host->log->calls[index][0] = kind;
    host->log->calls[index][1] = host->name;
    host->log->calls[index][2] = '\0';
  }
}

static mln_status on_gpu_end_invoke(
  void* user_data, uint32_t opcode, uint64_t handle, mln_buffer_view request,
  mln_buffer_view payload, const mln_plugin_reply_writer* out_reply,
  mln_diagnostic* out_diagnostic
) {
  (void)handle;
  (void)payload;
  (void)out_reply;
  (void)out_diagnostic;
  if (opcode != MLN_PLUGIN_GUEST_OP_GPU_END) {
    return MLN_STATUS_UNSUPPORTED;
  }
  TEST_ASSERT_EQUAL_size_t(sizeof(mln_plugin_gpu_end), request.size);
  TEST_ASSERT_NOT_NULL(request.data);
  mln_plugin_gpu_end end = 0;
  memcpy(&end, request.data, sizeof(end));
  recording_host* host = user_data;
  if (end == MLN_PLUGIN_GPU_END_COMPLETED) {
    record(host, 'D');
    atomic_fetch_add(&host->deinitializations, 1);
  } else if (end == MLN_PLUGIN_GPU_END_CONTEXT_LOST) {
    record(host, 'L');
    atomic_fetch_add(&host->context_losses, 1);
  }
  return MLN_STATUS_OK;
}

static void on_release(void* user_data) {
  recording_host* host = user_data;
  atomic_fetch_add(&host->releases, 1);
}

static mln_status on_recording_layer_invoke(
  void* plugin_data, uint32_t opcode, uint64_t handle, mln_buffer_view request,
  mln_buffer_view payload, const mln_plugin_reply_writer* out_reply,
  mln_diagnostic* out_diagnostic
) {
  (void)payload;
  (void)out_diagnostic;
  recording_host* host = plugin_data;

  switch (opcode) {
    case MLN_PLUGIN_GUEST_OP_LAYER_CREATE_INSTANCE: {
      recording_instance* instance = calloc(1, sizeof(recording_instance));
      TEST_ASSERT_NOT_NULL(instance);
      const uint64_t instance_handle = (uint64_t)(uintptr_t)instance;
      if (out_reply != NULL && out_reply->write != NULL) {
        return out_reply->write(
          out_reply->context,
          (mln_buffer_view){
            .data = (const char*)&instance_handle,
            .size = sizeof(instance_handle),
          },
          (mln_buffer_view){0}
        );
      }
      return MLN_STATUS_OK;
    }

    case MLN_PLUGIN_GUEST_OP_LAYER_DESTROY_INSTANCE: {
      recording_instance* instance = (recording_instance*)(uintptr_t)handle;
      if (instance == NULL) return MLN_STATUS_OK;
      if (instance->after_gpu != 0) {
        const uint64_t callback_id = 1;
        const mln_plugin_registration_callbacks callbacks = {
          .size = sizeof(mln_plugin_registration_callbacks),
          .flags = 0,
          .invoke = on_gpu_end_invoke,
          .user_data = host,
          .release_user_data = on_release,
        };
        MLN_TEST_OK(host->api.call(
          host->api.context, MLN_PLUGIN_HOST_OP_AFTER_GPU_PUSH,
          instance->after_gpu,
          (mln_buffer_view){
            .data = (const char*)&callback_id,
            .size = sizeof(callback_id),
          },
          (mln_buffer_view){
            .data = (const char*)&callbacks,
            .size = sizeof(callbacks),
          },
          NULL, NULL
        ));
        MLN_TEST_OK(host->api.call(
          host->api.context, MLN_PLUGIN_HOST_OP_AFTER_GPU_RELEASE,
          instance->after_gpu, (mln_buffer_view){0}, (mln_buffer_view){0}, NULL,
          NULL
        ));
      }
      free(instance);
      return MLN_STATUS_OK;
    }

    case MLN_PLUGIN_GUEST_OP_LAYER_EVALUATE: {
      const mln_plugin_evaluation_result result = {
        .size = sizeof(mln_plugin_evaluation_result),
        .passes = MLN_PLUGIN_RENDER_PASS_TRANSLUCENT,
      };
      if (out_reply != NULL && out_reply->write != NULL) {
        return out_reply->write(
          out_reply->context,
          (mln_buffer_view){
            .data = (const char*)&result,
            .size = sizeof(result),
          },
          (mln_buffer_view){0}
        );
      }
      return MLN_STATUS_OK;
    }

    case MLN_PLUGIN_GUEST_OP_LAYER_PREPARE: {
      TEST_ASSERT_GREATER_OR_EQUAL_size_t(
        sizeof(mln_plugin_layer_prepare_req), request.size
      );
      TEST_ASSERT_NOT_NULL(request.data);
      mln_plugin_layer_prepare_req req = {0};
      memcpy(&req, request.data, sizeof(req));
      const mln_plugin_lend_at before_passes = MLN_PLUGIN_LEND_AT_BEFORE_PASSES;
      const mln_plugin_lend_at pass = MLN_PLUGIN_LEND_AT_PASS;
      MLN_TEST_OK(host->api.call(
        host->api.context, MLN_PLUGIN_HOST_OP_DRAWS_LEND, req.draws,
        (mln_buffer_view){
          .data = (const char*)&before_passes,
          .size = sizeof(before_passes),
        },
        (mln_buffer_view){0}, NULL, NULL
      ));
      MLN_TEST_OK(host->api.call(
        host->api.context, MLN_PLUGIN_HOST_OP_DRAWS_LEND, req.draws,
        (mln_buffer_view){
          .data = (const char*)&pass,
          .size = sizeof(pass),
        },
        (mln_buffer_view){0}, NULL, NULL
      ));
      return MLN_STATUS_OK;
    }

    case MLN_PLUGIN_GUEST_OP_LAYER_LEND: {
      TEST_ASSERT_GREATER_OR_EQUAL_size_t(
        sizeof(mln_plugin_lend_parameters), request.size
      );
      TEST_ASSERT_NOT_NULL(request.data);
      mln_plugin_lend_parameters parameters = {0};
      memcpy(&parameters, request.data, sizeof(parameters));
      recording_instance* instance = (recording_instance*)(uintptr_t)handle;
      TEST_ASSERT_NOT_NULL(instance);
      TEST_ASSERT_NOT_EQUAL_UINT64(0, parameters.after_gpu);
      if (instance->after_gpu == 0) {
        uint64_t cloned = 0;
        const mln_plugin_reply_writer writer = {
          .context = &cloned,
          .write = capture_u64_reply,
        };
        MLN_TEST_OK(host->api.call(
          host->api.context, MLN_PLUGIN_HOST_OP_AFTER_GPU_CLONE,
          parameters.after_gpu, (mln_buffer_view){0}, (mln_buffer_view){0},
          &writer, NULL
        ));
        TEST_ASSERT_NOT_EQUAL_UINT64(0, cloned);
        instance->after_gpu = cloned;
      }
      if (parameters.at == MLN_PLUGIN_LEND_AT_BEFORE_PASSES) {
        record(host, 'P');
        atomic_fetch_add(&host->prerenders, 1);
      } else if (parameters.at == MLN_PLUGIN_LEND_AT_PASS) {
        host->render = parameters;
        record(host, 'R');
        atomic_fetch_add(&host->renders, 1);
      }
      return MLN_STATUS_OK;
    }

    default:
      return MLN_STATUS_UNSUPPORTED;
  }
}

typedef struct recording_plugin_args {
  recording_host* host_a;
  recording_host* host_b;
} recording_plugin_args;

static mln_status register_recording_layer(
  const mln_plugin_host* host, const char* desc_json, recording_host* rec,
  mln_diagnostic* out_diagnostic
) {
  rec->api = *host;
  const mln_plugin_registration_callbacks callbacks = {
    .size = sizeof(mln_plugin_registration_callbacks),
    .flags = 0,
    .invoke = on_recording_layer_invoke,
    .user_data = rec,
    .release_user_data = NULL,
  };
  return host->call(
    host->context, MLN_PLUGIN_HOST_OP_REGISTER_LAYER, 0,
    mln_buffer_view_from_cstr(desc_json),
    (mln_buffer_view){
      .data = (const char*)&callbacks,
      .size = sizeof(callbacks),
    },
    NULL, out_diagnostic
  );
}

static mln_status recording_plugin_entry(
  const mln_plugin_host* host, void* user_data, mln_buffer_view config,
  mln_diagnostic* out_diagnostic
) {
  (void)config;
  TEST_ASSERT_NOT_NULL(host);
  TEST_ASSERT_EQUAL_UINT32(MLN_PLUGIN_ABI_VERSION, host->abi_version);
  recording_plugin_args* args = user_data;
  if (args->host_a != NULL) {
    const mln_status status = register_recording_layer(
      host, "{\"name\":\"test.lend-a\",\"input\":\"frame\"}", args->host_a,
      out_diagnostic
    );
    if (status != MLN_STATUS_OK) return status;
  }
  if (args->host_b != NULL) {
    const mln_status status = register_recording_layer(
      host, "{\"name\":\"test.lend-b\",\"input\":\"frame\"}", args->host_b,
      out_diagnostic
    );
    if (status != MLN_STATUS_OK) return status;
  }
  return MLN_STATUS_OK;
}

static mln_runtime create_runtime_with_hosts(
  recording_host* host_a, recording_host* host_b
) {
  mln_registry_builder builder = MLN_HANDLE_NULL;
  mln_registry registry = MLN_HANDLE_NULL;
  MLN_TEST_OK(mln_registry_builder_create(&builder, NULL));
  MLN_TEST_OK(mln_registry_builder_register_builtins(builder, NULL));
  recording_plugin_args args = {.host_a = host_a, .host_b = host_b};
  const mln_plugin_module module = {
    .size = sizeof(mln_plugin_module),
    .kind = MLN_PLUGIN_MODULE_KIND_ENTRY_POINT,
    .data.entry_point = {
      .entry = recording_plugin_entry,
      .user_data = &args,
    },
  };
  MLN_TEST_OK_MESSAGE(
    mln_registry_builder_load_plugin(builder, &module, MLN_TEST_DIAGNOSTIC),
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
  snprintf(
    json, sizeof(json), "{\"id\":\"%s\",\"type\":\"%s\"}", id, type_name
  );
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

static mln_status invalid_registration_entry(
  const mln_plugin_host* host, void* user_data, mln_buffer_view config,
  mln_diagnostic* out_diagnostic
) {
  (void)config;
  atomic_int* releases = user_data;

  // Missing registration callbacks payload -> INVALID_ARGUMENT.
  TEST_ASSERT_EQUAL_INT(
    MLN_STATUS_INVALID_ARGUMENT,
    host->call(
      host->context, MLN_PLUGIN_HOST_OP_REGISTER_LAYER, 0,
      MLN_BUFFER_LITERAL("{\"name\":\"test.bad-empty\",\"input\":\"frame\"}"),
      (mln_buffer_view){0}, NULL, out_diagnostic
    )
  );

  // Zero-sized registration callbacks -> INVALID_ARGUMENT.
  mln_plugin_registration_callbacks callbacks = {
    .size = 0,
    .flags = 0,
    .invoke = on_recording_layer_invoke,
    .user_data = releases,
    .release_user_data = on_release,
  };
  TEST_ASSERT_EQUAL_INT(
    MLN_STATUS_INVALID_ARGUMENT,
    host->call(
      host->context, MLN_PLUGIN_HOST_OP_REGISTER_LAYER, 0,
      MLN_BUFFER_LITERAL("{\"name\":\"test.bad-size\",\"input\":\"frame\"}"),
      (mln_buffer_view){
        .data = (const char*)&callbacks,
        .size = sizeof(callbacks),
      },
      NULL, out_diagnostic
    )
  );

  // Null invoke callback -> INVALID_ARGUMENT.
  callbacks.size = sizeof(mln_plugin_registration_callbacks);
  callbacks.invoke = NULL;
  TEST_ASSERT_EQUAL_INT(
    MLN_STATUS_INVALID_ARGUMENT,
    host->call(
      host->context, MLN_PLUGIN_HOST_OP_REGISTER_LAYER, 0,
      MLN_BUFFER_LITERAL("{\"name\":\"test.bad-invoke\",\"input\":\"frame\"}"),
      (mln_buffer_view){
        .data = (const char*)&callbacks,
        .size = sizeof(callbacks),
      },
      NULL, out_diagnostic
    )
  );

  // Invalid layer descriptor JSON -> INVALID_ARGUMENT.
  callbacks.invoke = on_recording_layer_invoke;
  TEST_ASSERT_EQUAL_INT(
    MLN_STATUS_INVALID_ARGUMENT,
    host->call(
      host->context, MLN_PLUGIN_HOST_OP_REGISTER_LAYER, 0,
      MLN_BUFFER_LITERAL("{\"name\":\"\",\"input\":\"frame\"}"),
      (mln_buffer_view){
        .data = (const char*)&callbacks,
        .size = sizeof(callbacks),
      },
      NULL, out_diagnostic
    )
  );

  return MLN_STATUS_OK;
}

static void a_rejected_registration_validates_descriptor(void) {
  mln_registry_builder builder = MLN_HANDLE_NULL;
  MLN_TEST_OK(mln_registry_builder_create(&builder, NULL));

  // Null plugin module pointer -> INVALID_ARGUMENT.
  TEST_ASSERT_EQUAL_INT(
    MLN_STATUS_INVALID_ARGUMENT,
    mln_registry_builder_load_plugin(builder, NULL, MLN_TEST_DIAGNOSTIC)
  );

  // Zero-sized plugin module -> INVALID_ARGUMENT.
  mln_plugin_module bad = {
    .size = 0,
    .kind = MLN_PLUGIN_MODULE_KIND_ENTRY_POINT,
    .data.entry_point = {.entry = recording_plugin_entry},
  };
  TEST_ASSERT_EQUAL_INT(
    MLN_STATUS_INVALID_ARGUMENT,
    mln_registry_builder_load_plugin(builder, &bad, MLN_TEST_DIAGNOSTIC)
  );

  // Unknown module kind -> INVALID_ARGUMENT.
  bad.size = sizeof(mln_plugin_module);
  bad.kind = (mln_plugin_module_kind)99;
  TEST_ASSERT_EQUAL_INT(
    MLN_STATUS_INVALID_ARGUMENT,
    mln_registry_builder_load_plugin(builder, &bad, MLN_TEST_DIAGNOSTIC)
  );

  // ENTRY_POINT with null entry -> INVALID_ARGUMENT.
  const mln_plugin_module null_entry = {
    .size = sizeof(mln_plugin_module),
    .kind = MLN_PLUGIN_MODULE_KIND_ENTRY_POINT,
    .data.entry_point = {.entry = NULL},
  };
  TEST_ASSERT_EQUAL_INT(
    MLN_STATUS_INVALID_ARGUMENT,
    mln_registry_builder_load_plugin(builder, &null_entry, MLN_TEST_DIAGNOSTIC)
  );

  // LIBRARY_PATH with empty path -> INVALID_ARGUMENT; missing -> NOT_FOUND.
  const mln_plugin_module empty_lib = {
    .size = sizeof(mln_plugin_module),
    .kind = MLN_PLUGIN_MODULE_KIND_LIBRARY_PATH,
    .data.library_path = {.path = MLN_BUFFER_LITERAL("")},
  };
  TEST_ASSERT_EQUAL_INT(
    MLN_STATUS_INVALID_ARGUMENT,
    mln_registry_builder_load_plugin(builder, &empty_lib, MLN_TEST_DIAGNOSTIC)
  );
  const mln_plugin_module missing_lib = {
    .size = sizeof(mln_plugin_module),
    .kind = MLN_PLUGIN_MODULE_KIND_LIBRARY_PATH,
    .data.library_path = {
      .path = MLN_BUFFER_LITERAL("/nonexistent/mln_test_missing_plugin.so")
    },
  };
  TEST_ASSERT_EQUAL_INT(
    MLN_STATUS_NOT_FOUND,
    mln_registry_builder_load_plugin(builder, &missing_lib, MLN_TEST_DIAGNOSTIC)
  );

  // WEB_MODULE on native -> UNSUPPORTED.
  const mln_plugin_module web_mod = {
    .size = sizeof(mln_plugin_module),
    .kind = MLN_PLUGIN_MODULE_KIND_WEB_MODULE,
    .data.web_module = {.module = 1},
  };
  TEST_ASSERT_EQUAL_INT(
    MLN_STATUS_UNSUPPORTED,
    mln_registry_builder_load_plugin(builder, &web_mod, MLN_TEST_DIAGNOSTIC)
  );

  // Invalid layer descriptor / callbacks inside entry point do not release
  // caller user_data.
  recording_host unused_host = {.name = 'x'};
  const mln_plugin_module invalid_regs = {
    .size = sizeof(mln_plugin_module),
    .kind = MLN_PLUGIN_MODULE_KIND_ENTRY_POINT,
    .data.entry_point = {
      .entry = invalid_registration_entry,
      .user_data = &unused_host,
    },
  };
  MLN_TEST_OK(mln_registry_builder_load_plugin(
    builder, &invalid_regs, MLN_TEST_DIAGNOSTIC
  ));
  TEST_ASSERT_EQUAL_INT(0, atomic_load(&unused_host.releases));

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
    render->data.pass.backend <= MLN_RENDER_BACKEND_D3D12
  );
  TEST_ASSERT_EQUAL_UINT32(64, render->frame.width);
  TEST_ASSERT_EQUAL_UINT32(64, render->frame.height);
  TEST_ASSERT_FALSE(render->frame.globe);
  const double far_depth = render->frame.far_depth;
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
