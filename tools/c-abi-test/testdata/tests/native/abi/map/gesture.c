// A gesture recognizer's calls and the structs they pass: taps come back as
// events of the input that made them, a box-zoom drag reports its box, a
// drag's camera events report the parts it moves, deltas end with the
// platform's fling or a cancel, and options out of range are rejected.

#include <math.h>

#include "support/test_support.h"

static mln_gesture_input pointer_down(uint32_t id, double x, double y) {
  mln_gesture_input input = {
    .size = sizeof(mln_gesture_input), .type = MLN_GESTURE_INPUT_POINTER_DOWN
  };
  input.data.pointer_down = (mln_gesture_pointer_down){
    .id = id,
    .kind = MLN_POINTER_KIND_MOUSE,
    .position = {.x = x, .y = y},
    .drag_action = MLN_GESTURE_DRAG_PAN,
  };
  return input;
}

static mln_gesture_input pointer(
  mln_gesture_input_type type, uint32_t id, double x, double y
) {
  mln_gesture_input input = {.size = sizeof(mln_gesture_input), .type = type};
  const mln_gesture_pointer moved = {.id = id, .position = {.x = x, .y = y}};
  if (type == MLN_GESTURE_INPUT_POINTER_MOVE) {
    input.data.pointer_move = moved;
  } else {
    input.data.pointer_up = moved;
  }
  return input;
}

static mln_gesture_result handle(
  mln_gesture_recognizer recognizer, mln_gesture_input input, double time_ms
) {
  mln_gesture_result result = {.size = sizeof(mln_gesture_result)};
  MLN_TEST_OK(
    mln_gesture_recognizer_handle(recognizer, &input, time_ms, &result, NULL)
  );
  return result;
}

static void taps_and_box_zooms_come_back_in_results(void) {
  mln_runtime runtime = mln_test_create_runtime();
  mln_map map = mln_test_create_map(runtime);
  mln_gesture_recognizer recognizer = MLN_HANDLE_NULL;
  MLN_TEST_OK(mln_gesture_recognizer_create(map, NULL, &recognizer, NULL));

  mln_gesture_result result = handle(recognizer, pointer_down(1, 20, 20), 0);
  TEST_ASSERT_TRUE(result.handled);
  result = handle(
    recognizer, pointer(MLN_GESTURE_INPUT_POINTER_UP, 1, 20, 20), 50
  );
  TEST_ASSERT_EQUAL_size_t(1, result.event_count);
  TEST_ASSERT_EQUAL_UINT32(MLN_GESTURE_EVENT_TAP, result.events[0].type);
  TEST_ASSERT_EQUAL_UINT32(1, result.events[0].data.tap.id);
  TEST_ASSERT_EQUAL_DOUBLE(20.0, result.events[0].data.tap.position.x);

  handle(recognizer, pointer_down(1, 20, 20), 100);
  result = handle(
    recognizer, pointer(MLN_GESTURE_INPUT_POINTER_UP, 1, 20, 20), 150
  );
  TEST_ASSERT_EQUAL_size_t(2, result.event_count);
  TEST_ASSERT_EQUAL_UINT32(MLN_GESTURE_EVENT_DOUBLE_TAP, result.events[1].type);

  mln_gesture_input box = pointer_down(2, 10, 10);
  box.data.pointer_down.drag_action = MLN_GESTURE_DRAG_BOX_ZOOM;
  handle(recognizer, box, 1000);
  result = handle(
    recognizer, pointer(MLN_GESTURE_INPUT_POINTER_MOVE, 2, 40, 30), 1016
  );
  TEST_ASSERT_TRUE(result.box_zoom_active);
  TEST_ASSERT_EQUAL_DOUBLE(10.0, result.box_zoom.min.x);
  TEST_ASSERT_EQUAL_DOUBLE(40.0, result.box_zoom.max.x);
  mln_gesture_input cancel = {
    .size = sizeof(mln_gesture_input), .type = MLN_GESTURE_INPUT_POINTER_CANCEL
  };
  cancel.data.pointer_cancel.id = 2;
  result = handle(recognizer, cancel, 1032);
  TEST_ASSERT_FALSE(result.box_zoom_active);

  mln_gesture_recognizer_release(recognizer);
  mln_test_destroy_map(map);
  mln_test_destroy_runtime(runtime);
}

static bool is_gesture_change(const mln_runtime_event* event, void* context) {
  mln_runtime_event* out = context;
  if (
    event->type != MLN_RUNTIME_EVENT_MAP_CAMERA_DID_CHANGE ||
    event->payload.camera_change.source != MLN_CAMERA_CHANGE_SOURCE_GESTURE
  ) {
    return false;
  }
  *out = *event;
  return true;
}

static void a_drag_reports_that_it_pans(void) {
  mln_runtime runtime = mln_test_create_runtime();
  mln_map map = mln_test_create_map(runtime);
  mln_gesture_recognizer recognizer = MLN_HANDLE_NULL;
  MLN_TEST_OK(mln_gesture_recognizer_create(map, NULL, &recognizer, NULL));
  mln_test_drain_all(runtime);

  handle(recognizer, pointer_down(1, 20, 20), 0);
  handle(recognizer, pointer(MLN_GESTURE_INPUT_POINTER_MOVE, 1, 60, 20), 16);
  mln_runtime_event change = {0};
  TEST_ASSERT_TRUE(mln_test_await_event_matching(
    runtime, is_gesture_change, &change, mln_test_deadline_default()
  ));
  TEST_ASSERT_EQUAL_UINT32(
    MLN_CAMERA_CHANGE_PART_PAN, change.payload.camera_change.parts
  );

  mln_gesture_recognizer_release(recognizer);
  mln_test_destroy_map(map);
  mln_test_destroy_runtime(runtime);
}

static void deltas_end_with_a_fling_or_a_cancel(void) {
  mln_runtime runtime = mln_test_create_runtime();
  mln_map map = mln_test_create_map(runtime);
  mln_gesture_recognizer recognizer = MLN_HANDLE_NULL;
  MLN_TEST_OK(mln_gesture_recognizer_create(map, NULL, &recognizer, NULL));

  mln_gesture_input delta = {
    .size = sizeof(mln_gesture_input), .type = MLN_GESTURE_INPUT_DELTA
  };
  delta.data.delta.pan = (mln_screen_point){.x = 10.0};
  TEST_ASSERT_TRUE(handle(recognizer, delta, 0).handled);
  mln_gesture_input end = {
    .size = sizeof(mln_gesture_input), .type = MLN_GESTURE_INPUT_DELTA_END
  };
  end.data.delta_end.has_fling = true;
  end.data.delta_end.fling.pan = (mln_screen_point){.x = 1000.0};
  TEST_ASSERT_TRUE(handle(recognizer, end, 16).handled);

  // A cancel carries nothing, and with nothing under way does nothing.
  const mln_gesture_input cancel = {
    .size = sizeof(mln_gesture_input), .type = MLN_GESTURE_INPUT_DELTA_CANCEL
  };
  TEST_ASSERT_FALSE(handle(recognizer, cancel, 32).handled);
  end.data.delta_end.fling.zoom = NAN;
  mln_gesture_result result = {.size = sizeof(mln_gesture_result)};
  MLN_TEST_INVALID(
    mln_gesture_recognizer_handle(recognizer, &end, 48, &result, NULL)
  );

  mln_gesture_recognizer_release(recognizer);
  mln_test_destroy_map(map);
  mln_test_destroy_runtime(runtime);
}

static void options_out_of_range_are_rejected(void) {
  mln_runtime runtime = mln_test_create_runtime();
  mln_map map = mln_test_create_map(runtime);
  mln_gesture_options options = {.size = sizeof(mln_gesture_options)};
  const mln_gesture_notch notch = {.spacing = 0.0};
  options.axes.bearing.fields = MLN_GESTURE_AXIS_OPTION_NOTCHES;
  options.axes.bearing.notches = &notch;
  options.axes.bearing.notch_count = 1;
  mln_gesture_recognizer recognizer = MLN_HANDLE_NULL;
  MLN_TEST_INVALID(
    mln_gesture_recognizer_create(map, &options, &recognizer, NULL)
  );

  MLN_TEST_OK(mln_gesture_recognizer_create(map, NULL, &recognizer, NULL));
  options = (mln_gesture_options){.size = sizeof(mln_gesture_options)};
  options.axes.pan.fields = MLN_GESTURE_PAN_OPTION_MOMENTUM;
  options.axes.pan.momentum.fields =
    MLN_MOMENTUM_DECAY_MODEL | MLN_MOMENTUM_DECAY_HALF_LIFE_MS;
  options.axes.pan.momentum.model = MLN_MOMENTUM_DECAY_MODEL_CURVE;
  options.axes.pan.momentum.half_life_ms = 100.0;
  MLN_TEST_INVALID(
    mln_gesture_recognizer_set_options(recognizer, &options, NULL)
  );
  options.axes.pan.momentum.fields = MLN_MOMENTUM_DECAY_MODEL;
  MLN_TEST_OK(mln_gesture_recognizer_set_options(recognizer, &options, NULL));

  options = (mln_gesture_options){.size = sizeof(mln_gesture_options)};
  options.gestures.tap_drag.fields =
    MLN_GESTURE_TAP_DRAG_OPTION_ZOOM_PER_PX | MLN_GESTURE_TAP_DRAG_OPTION_ANCHOR;
  options.gestures.tap_drag.zoom_per_px = -1.0 / 128.0;
  options.gestures.tap_drag.anchor = (mln_gesture_anchor)2;
  MLN_TEST_INVALID(
    mln_gesture_recognizer_set_options(recognizer, &options, NULL)
  );
  options.gestures.tap_drag.anchor = MLN_GESTURE_ANCHOR_FOCAL_POINT;
  MLN_TEST_OK(mln_gesture_recognizer_set_options(recognizer, &options, NULL));

  options = (mln_gesture_options){.size = sizeof(mln_gesture_options)};
  options.gestures.pinch.fields =
    MLN_GESTURE_PINCH_OPTION_ROTATE_DURING_ZOOM |
    MLN_GESTURE_PINCH_OPTION_ZOOM_ANCHOR;
  options.gestures.pinch.rotate_during_zoom = false;
  options.gestures.pinch.zoom_anchor = MLN_GESTURE_ANCHOR_CAMERA_CENTER;
  options.metrics.fields = MLN_GESTURE_METRIC_TOUCH_SLOP;
  options.metrics.touch_slop = 10.0;
  MLN_TEST_OK(mln_gesture_recognizer_set_options(recognizer, &options, NULL));

  mln_gesture_recognizer_release(recognizer);
  mln_test_destroy_map(map);
  mln_test_destroy_runtime(runtime);
}

static void deferred_drag_waits_for_a_decision(void) {
  mln_runtime runtime = mln_test_create_runtime();
  mln_map map = mln_test_create_map(runtime);
  mln_gesture_recognizer recognizer = MLN_HANDLE_NULL;
  MLN_TEST_OK(mln_gesture_recognizer_create(map, NULL, &recognizer, NULL));
  mln_test_drain_all(runtime);

  mln_gesture_input down = pointer_down(1, 20, 20);
  down.data.pointer_down.drag_action = MLN_GESTURE_DRAG_DEFER;
  TEST_ASSERT_FALSE(handle(recognizer, down, 0).pointer_gesture_active);
  mln_gesture_result pending = handle(
    recognizer, pointer(MLN_GESTURE_INPUT_POINTER_MOVE, 1, 60, 20), 16
  );
  TEST_ASSERT_FALSE(pending.pointer_gesture_active);
  TEST_ASSERT_EQUAL_size_t(1, pending.event_count);
  TEST_ASSERT_EQUAL_UINT32(
    MLN_GESTURE_EVENT_DRAG_PENDING, pending.events[0].type
  );
  TEST_ASSERT_EQUAL_UINT32(1, pending.events[0].data.drag_pending.id);
  TEST_ASSERT_EQUAL_DOUBLE(20.0, pending.events[0].data.drag_pending.origin.x);
  TEST_ASSERT_EQUAL_DOUBLE(
    60.0, pending.events[0].data.drag_pending.position.x
  );

  mln_gesture_input invalid = {
    .size = sizeof(mln_gesture_input),
    .type = MLN_GESTURE_INPUT_DRAG_DECISION,
  };
  invalid.data.drag_decision = (mln_gesture_drag_decision){
    .id = 1,
    .drag_action = MLN_GESTURE_DRAG_DEFER,
  };
  mln_gesture_result result = {.size = sizeof(mln_gesture_result)};
  MLN_TEST_INVALID(
    mln_gesture_recognizer_handle(recognizer, &invalid, 20, &result, NULL)
  );

  mln_gesture_input decide = {
    .size = sizeof(mln_gesture_input),
    .type = MLN_GESTURE_INPUT_DRAG_DECISION,
  };
  decide.data.drag_decision = (mln_gesture_drag_decision){
    .id = 1,
    .drag_action = MLN_GESTURE_DRAG_PAN,
  };
  mln_gesture_result decided = handle(recognizer, decide, 24);
  TEST_ASSERT_TRUE(decided.handled);
  TEST_ASSERT_TRUE(decided.pointer_gesture_active);
  mln_runtime_event change = {0};
  TEST_ASSERT_TRUE(mln_test_await_event_matching(
    runtime, is_gesture_change, &change, mln_test_deadline_default()
  ));
  TEST_ASSERT_EQUAL_UINT32(
    MLN_CAMERA_CHANGE_PART_PAN, change.payload.camera_change.parts
  );
  TEST_ASSERT_FALSE(
    handle(recognizer, pointer(MLN_GESTURE_INPUT_POINTER_UP, 1, 60, 20), 40)
      .pointer_gesture_active
  );

  mln_gesture_recognizer_release(recognizer);
  mln_test_destroy_map(map);
  mln_test_destroy_runtime(runtime);
}

static void confirm_tap_reports_single_tap_immediately(void) {
  mln_runtime runtime = mln_test_create_runtime();
  mln_map map = mln_test_create_map(runtime);
  mln_gesture_options options = {.size = sizeof(mln_gesture_options)};
  options.axes.bearing.fields = MLN_GESTURE_AXIS_OPTION_NOTCHES;
  mln_gesture_recognizer recognizer = MLN_HANDLE_NULL;
  MLN_TEST_OK(mln_gesture_recognizer_create(map, &options, &recognizer, NULL));

  handle(recognizer, pointer_down(1, 20, 20), 0);
  mln_gesture_result lifted = handle(
    recognizer, pointer(MLN_GESTURE_INPUT_POINTER_UP, 1, 20, 20), 50
  );
  TEST_ASSERT_EQUAL_size_t(1, lifted.event_count);
  TEST_ASSERT_EQUAL_UINT32(MLN_GESTURE_EVENT_TAP, lifted.events[0].type);
  TEST_ASSERT_EQUAL_UINT32(MLN_GESTURE_NEXT_TICK_AT, lifted.next_tick);

  mln_gesture_input confirm = {
    .size = sizeof(mln_gesture_input),
    .type = MLN_GESTURE_INPUT_CONFIRM_TAP,
  };
  confirm.data.confirm_tap = (mln_gesture_confirm_tap){.id = 1};
  mln_gesture_result confirmed = handle(recognizer, confirm, 60);
  TEST_ASSERT_TRUE(confirmed.handled);
  TEST_ASSERT_EQUAL_UINT32(MLN_GESTURE_NEXT_TICK_NONE, confirmed.next_tick);
  TEST_ASSERT_EQUAL_size_t(1, confirmed.event_count);
  TEST_ASSERT_EQUAL_UINT32(
    MLN_GESTURE_EVENT_SINGLE_TAP, confirmed.events[0].type
  );
  TEST_ASSERT_EQUAL_UINT32(1, confirmed.events[0].data.single_tap.id);
  TEST_ASSERT_EQUAL_DOUBLE(20.0, confirmed.events[0].data.single_tap.position.x);

  // A quick second tap does not pair with the confirmed tap.
  handle(recognizer, pointer_down(2, 20, 20), 100);
  mln_gesture_result second = handle(
    recognizer, pointer(MLN_GESTURE_INPUT_POINTER_UP, 2, 20, 20), 150
  );
  TEST_ASSERT_EQUAL_size_t(1, second.event_count);
  TEST_ASSERT_EQUAL_UINT32(MLN_GESTURE_EVENT_TAP, second.events[0].type);

  mln_gesture_recognizer_release(recognizer);
  mln_test_destroy_map(map);
  mln_test_destroy_runtime(runtime);
}

MLN_TEST_GROUP {
  RUN_TEST(taps_and_box_zooms_come_back_in_results);
  RUN_TEST(a_drag_reports_that_it_pans);
  RUN_TEST(deltas_end_with_a_fling_or_a_cancel);
  RUN_TEST(options_out_of_range_are_rejected);
  RUN_TEST(deferred_drag_waits_for_a_decision);
  RUN_TEST(confirm_tap_reports_single_tap_immediately);
}
