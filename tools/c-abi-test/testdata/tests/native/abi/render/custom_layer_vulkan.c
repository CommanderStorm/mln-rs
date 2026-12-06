// A plugin layer that draws with Vulkan commands in the map's render pass, at
// its place among the map's layers.

#include <maplibre_plugin_abi.h>
#include <stdatomic.h>
#include <string.h>
#include <vulkan/vulkan_core.h>

#include "support/frames.h"
#include "support/style.h"
#include "support/test_support.h"

enum { side = 64, pixel_bytes = side * side * 4 };

// Clears the middle of the color attachment to green from inside the pass, and
// records what the callbacks got.
typedef struct clearing_host {
  mln_plugin_host api;
  atomic_int prerenders;
  atomic_int renders;
  mln_render_backend prerender_backend;
  uint64_t prerender_command_buffer;
  mln_plugin_vulkan_pass pass;
} clearing_host;

static mln_status on_clearing_layer_invoke(
  void* plugin_data, uint32_t opcode, uint64_t handle, mln_buffer_view request,
  mln_buffer_view payload, const mln_plugin_reply_writer* out_reply,
  mln_diagnostic* out_diagnostic
) {
  (void)handle;
  (void)payload;
  (void)out_diagnostic;
  clearing_host* host = plugin_data;

  switch (opcode) {
    case MLN_PLUGIN_GUEST_OP_LAYER_CREATE_INSTANCE:
    case MLN_PLUGIN_GUEST_OP_LAYER_DESTROY_INSTANCE:
      return MLN_STATUS_OK;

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
      if (parameters.at == MLN_PLUGIN_LEND_AT_BEFORE_PASSES) {
        host->prerender_backend = parameters.data.before_passes.backend;
        if (
          parameters.data.before_passes.backend == MLN_RENDER_BACKEND_VULKAN
        ) {
          host->prerender_command_buffer =
            parameters.data.before_passes.encoder.vulkan.command_buffer;
        }
        atomic_fetch_add(&host->prerenders, 1);
        return MLN_STATUS_OK;
      }
      if (
        parameters.at != MLN_PLUGIN_LEND_AT_PASS ||
        parameters.data.pass.backend != MLN_RENDER_BACKEND_VULKAN
      ) {
        return MLN_STATUS_OK;
      }
      const mln_plugin_vulkan_pass* pass = &parameters.data.pass.pass.vulkan;
      host->pass = *pass;
      PFN_vkGetDeviceProcAddr get_device_proc_addr =
        (PFN_vkGetDeviceProcAddr)(uintptr_t)pass->context.get_device_proc_addr;
      PFN_vkCmdClearAttachments clear_attachments =
        (PFN_vkCmdClearAttachments)get_device_proc_addr(
          (VkDevice)(uintptr_t)pass->context.device, "vkCmdClearAttachments"
        );
      const VkClearAttachment attachment = {
        .aspectMask = VK_IMAGE_ASPECT_COLOR_BIT,
        .colorAttachment = 0,
        .clearValue = {.color = {.float32 = {0.0f, 1.0f, 0.0f, 1.0f}}},
      };
      const VkClearRect rect = {
        .rect =
          {
            .offset =
              {(int32_t)parameters.frame.width / 4,
               (int32_t)parameters.frame.height / 4},
            .extent = {parameters.frame.width / 2, parameters.frame.height / 2},
          },
        .baseArrayLayer = 0,
        .layerCount = 1,
      };
      clear_attachments(
        (VkCommandBuffer)(uintptr_t)pass->command_buffer, 1, &attachment, 1,
        &rect
      );
      atomic_fetch_add(&host->renders, 1);
      return MLN_STATUS_OK;
    }

    default:
      return MLN_STATUS_UNSUPPORTED;
  }
}

static mln_status clearing_plugin_entry(
  const mln_plugin_host* host, void* user_data, mln_buffer_view config,
  mln_diagnostic* out_diagnostic
) {
  (void)config;
  TEST_ASSERT_NOT_NULL(host);
  TEST_ASSERT_EQUAL_UINT32(MLN_PLUGIN_ABI_VERSION, host->abi_version);
  clearing_host* clearing = user_data;
  clearing->api = *host;
  const mln_plugin_registration_callbacks callbacks = {
    .size = sizeof(mln_plugin_registration_callbacks),
    .flags = 0,
    .invoke = on_clearing_layer_invoke,
    .user_data = clearing,
    .release_user_data = NULL,
  };
  return host->call(
    host->context, MLN_PLUGIN_HOST_OP_REGISTER_LAYER, 0,
    MLN_BUFFER_LITERAL("{\"name\":\"test.vulkan-clear\",\"input\":\"frame\"}"),
    (mln_buffer_view){
      .data = (const char*)&callbacks,
      .size = sizeof(callbacks),
    },
    NULL, out_diagnostic
  );
}

static void add_layer_json(mln_map map, const char* json, const char* before) {
  MLN_TEST_AWAIT_OK(mln_map_add_style_layer_json(
    map, mln_buffer_view_from_cstr(json),
    before == NULL ? (mln_buffer_view){0} : mln_buffer_view_from_cstr(before),
    &completion.descriptor, NULL
  ));
}

// The pixel at column `x` and row `y` of a readback.
static const uint8_t* pixel(const uint8_t* pixels, int x, int y) {
  return &pixels[(y * side + x) * 4];
}

static void expect_pixel(
  const uint8_t* pixels, int x, int y, int red, int green, int blue
) {
  const uint8_t* actual = pixel(pixels, x, y);
  TEST_ASSERT_UINT8_WITHIN(3, red, actual[0]);
  TEST_ASSERT_UINT8_WITHIN(3, green, actual[1]);
  TEST_ASSERT_UINT8_WITHIN(3, blue, actual[2]);
  TEST_ASSERT_EQUAL_UINT8(255, actual[3]);
}

// Renders a frame over a red background and under a half-transparent blue
// layer, with the plugin layer below the layer named `before`, and reads it
// back.
static void render_between_layers(
  const char* before, clearing_host* host, uint8_t* pixels
) {
  mln_registry_builder builder = MLN_HANDLE_NULL;
  mln_registry registry = MLN_HANDLE_NULL;
  MLN_TEST_OK(mln_registry_builder_create(&builder, NULL));
  MLN_TEST_OK(mln_registry_builder_register_builtins(builder, NULL));
  const mln_plugin_module module = {
    .size = sizeof(mln_plugin_module),
    .kind = MLN_PLUGIN_MODULE_KIND_ENTRY_POINT,
    .data.entry_point = {
      .entry = clearing_plugin_entry,
      .user_data = host,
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
  mln_map map = mln_test_create_styled_map(runtime);
  add_layer_json(
    map,
    "{\"id\":\"red\",\"type\":\"background\","
    "\"paint\":{\"background-color\":\"#ff0000\"}}",
    NULL
  );
  add_layer_json(
    map,
    "{\"id\":\"blue\",\"type\":\"background\","
    "\"paint\":{\"background-color\":\"#0000ff\",\"background-opacity\":0.5}}",
    NULL
  );
  add_layer_json(
    map, "{\"id\":\"clear\",\"type\":\"test.vulkan-clear\"}", before
  );
  mln_gpu_device_options options = {
    .size = sizeof(mln_gpu_device_options),
    .fields = MLN_GPU_DEVICE_OPTION_BACKEND,
    .backend = MLN_RENDER_BACKEND_VULKAN,
  };
  mln_gpu_device device = MLN_HANDLE_NULL;
  MLN_TEST_OK(mln_gpu_device_create(&options, &device, MLN_TEST_DIAGNOSTIC));
  mln_test_render_fixture fixture = {0};
  TEST_ASSERT_TRUE(
    mln_test_render_fixture_create_offscreen_on(map, &fixture, device)
  );

  TEST_ASSERT_EQUAL_UINT32(
    MLN_RENDER_RESULT_RENDERED, mln_test_style_render_frame(&fixture)
  );
  mln_texture_image_info info = {0};
  MLN_TEST_OK(mln_test_render_read_back(&fixture, &info, pixels, pixel_bytes));
  TEST_ASSERT_EQUAL_UINT32(side, info.width);
  TEST_ASSERT_EQUAL_UINT32(side, info.height);

  mln_test_render_fixture_destroy(&fixture);
  mln_gpu_device_release(device);
  mln_test_destroy_map(map);
  mln_test_destroy_runtime(runtime);
}

static void a_layer_below_another_draws_under_it(void) {
  static uint8_t pixels[pixel_bytes];
  clearing_host host = {0};
  render_between_layers("blue", &host, pixels);

  TEST_ASSERT_EQUAL_INT(1, atomic_load(&host.renders));
  expect_pixel(pixels, side / 2, side / 2, 0, 128, 128);
  expect_pixel(pixels, 2, 2, 128, 0, 128);
}

static void a_layer_above_every_layer_draws_over_them(void) {
  static uint8_t pixels[pixel_bytes];
  clearing_host host = {0};
  render_between_layers(NULL, &host, pixels);

  TEST_ASSERT_EQUAL_INT(1, atomic_load(&host.renders));
  expect_pixel(pixels, side / 2, side / 2, 0, 255, 0);
  expect_pixel(pixels, 2, 2, 128, 0, 128);
}

// The callbacks get the frame's command buffers, outside the pass and inside
// it, and the pass's render pass and formats.
static void the_callbacks_get_the_frame_s_vulkan_commands(void) {
  static uint8_t pixels[pixel_bytes];
  clearing_host host = {0};
  render_between_layers(NULL, &host, pixels);

  TEST_ASSERT_EQUAL_INT(1, atomic_load(&host.prerenders));
  TEST_ASSERT_EQUAL_UINT32(MLN_RENDER_BACKEND_VULKAN, host.prerender_backend);
  TEST_ASSERT_NOT_EQUAL_UINT64(0, host.prerender_command_buffer);
  TEST_ASSERT_NOT_EQUAL_UINT64(
    MLN_VULKAN_NON_DISPATCHABLE_HANDLE_NULL, host.pass.render_pass
  );
  TEST_ASSERT_EQUAL_UINT32(0, host.pass.subpass);
  TEST_ASSERT_EQUAL_UINT32(VK_SAMPLE_COUNT_1_BIT, host.pass.sample_count);
  TEST_ASSERT_NOT_EQUAL_UINT32(VK_FORMAT_UNDEFINED, host.pass.color_format);
  TEST_ASSERT_NOT_EQUAL_UINT64(0, host.pass.context.device);
  TEST_ASSERT_NOT_EQUAL_UINT64(0, host.pass.context.get_device_proc_addr);
}

MLN_TEST_GROUP {
  RUN_TEST(a_layer_below_another_draws_under_it);
  RUN_TEST(a_layer_above_every_layer_draws_over_them);
  RUN_TEST(the_callbacks_get_the_frame_s_vulkan_commands);
}
