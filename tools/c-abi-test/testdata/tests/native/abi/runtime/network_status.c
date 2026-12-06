// MapLibre's process-global network mode and effective status, and its effect:
// offline, a runtime answers from its database file. Every case here changes
// the mode, so each runs inside restoring_network_mode(), which sets it back
// to online even when an assertion fails.

#include "support/resources.h"
#include "support/test_support.h"

#if MLN_TEST_PLATFORM_HTTP
#include "support/http_server.h"
#endif

static void restoring_network_mode(void (*body)(void)) {
  if (TEST_PROTECT()) {
    body();
  }
  (void)mln_network_set_mode(MLN_NETWORK_MODE_ONLINE, NULL);
}

#define NETWORK_STATUS_CASE(name)                                 \
  static void name##_body(void);                                  \
  static void name(void) { restoring_network_mode(name##_body); } \
  static void name##_body(void)

static uint32_t current_network_status(void) {
  uint32_t status = 0;
  MLN_TEST_OK(mln_network_get_status(&status, NULL));
  return status;
}

static uint32_t current_network_mode(void) {
  uint32_t mode = 0;
  MLN_TEST_OK(mln_network_get_mode(&mode, NULL));
  return mode;
}

NETWORK_STATUS_CASE(the_network_mode_rejects_a_value_that_names_no_mode) {
  MLN_TEST_OK(mln_network_set_mode(MLN_NETWORK_MODE_OFFLINE, NULL));
  mln_diagnostic diagnostic = {.size = sizeof(diagnostic)};
  MLN_TEST_INVALID(mln_network_set_mode(0, &diagnostic));
  TEST_ASSERT_NOT_NULL(strstr(diagnostic.message, "network mode"));
  TEST_ASSERT_EQUAL_UINT32(MLN_NETWORK_MODE_OFFLINE, current_network_mode());
  TEST_ASSERT_EQUAL_UINT32(
    MLN_NETWORK_STATUS_OFFLINE, current_network_status()
  );

  MLN_TEST_INVALID(mln_network_get_mode(NULL, &diagnostic));
  TEST_ASSERT_NOT_NULL(strstr(diagnostic.message, "out_mode"));

  MLN_TEST_INVALID(mln_network_get_status(NULL, &diagnostic));
  TEST_ASSERT_NOT_NULL(strstr(diagnostic.message, "out_status"));
}

NETWORK_STATUS_CASE(automatic_mode_starts_and_stops_with_a_runtime) {
  MLN_TEST_OK(mln_network_set_mode(MLN_NETWORK_MODE_AUTOMATIC, NULL));
  TEST_ASSERT_EQUAL_UINT32(MLN_NETWORK_MODE_AUTOMATIC, current_network_mode());
  // Without a live runtime, automatic mode assumes online.
  TEST_ASSERT_EQUAL_UINT32(MLN_NETWORK_STATUS_ONLINE, current_network_status());

  mln_runtime runtime = mln_test_create_runtime();
  uint32_t status = current_network_status();
  TEST_ASSERT_TRUE(
    status == MLN_NETWORK_STATUS_ONLINE || status == MLN_NETWORK_STATUS_OFFLINE
  );
  mln_test_destroy_runtime(runtime);
  TEST_ASSERT_EQUAL_UINT32(MLN_NETWORK_STATUS_ONLINE, current_network_status());
}

#if MLN_TEST_PLATFORM_HTTP

static const char cached_style_json[] =
  "{\"version\":8,\"sources\":{},\"layers\":[]}";

static void load_style_with_cache(const char* url, const char* cache_path) {
  mln_runtime_options options = {.size = sizeof(mln_runtime_options)};
  options.cache_path = mln_buffer_view_from_cstr(cache_path);
  mln_runtime runtime = mln_test_create_runtime_with_options(options);
  mln_map map = mln_test_create_map(runtime);
  MLN_TEST_OK(mln_test_map_set_style_url(map, url));
  TEST_ASSERT_TRUE(mln_test_await_style_loaded(runtime, map));
  mln_test_destroy_map(map);
  // The release completes once the runtime has closed its database.
  mln_test_destroy_runtime(runtime);
}

// The server is gone by the offline reload, so only the database can answer.
NETWORK_STATUS_CASE(a_cached_style_reloads_from_the_database_while_offline) {
  static const mln_test_http_route routes[] = {
    {.path = "/cached.json",
     .body = cached_style_json,
     .body_size = sizeof(cached_style_json) - 1},
  };
  char cache_path[1024];
  mln_test_temp_path("offline-reload.db", cache_path, sizeof(cache_path));
  mln_test_http_server* server = mln_test_http_server_start(routes, 1);
  char url[256];
  mln_test_http_server_url(server, "/cached.json", url, sizeof(url));
  load_style_with_cache(url, cache_path);
  TEST_ASSERT_EQUAL_INT(
    1, mln_test_http_server_requests(server, "/cached.json")
  );
  mln_test_http_server_stop(server);

  MLN_TEST_OK(mln_network_set_mode(MLN_NETWORK_MODE_OFFLINE, NULL));
  load_style_with_cache(url, cache_path);
  (void)remove(cache_path);
}

#endif

MLN_TEST_GROUP {
  RUN_TEST(the_network_mode_rejects_a_value_that_names_no_mode);
  RUN_TEST(automatic_mode_starts_and_stops_with_a_runtime);
#if MLN_TEST_PLATFORM_HTTP
  RUN_TEST(a_cached_style_reloads_from_the_database_while_offline);
#endif
}
