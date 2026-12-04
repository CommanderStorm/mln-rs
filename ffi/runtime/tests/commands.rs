// Command order, completions and the lifecycle of runtimes and maps.

use std::sync::Arc;
use std::sync::mpsc::{Sender, TryRecvError, channel};

use approx::assert_abs_diff_eq;
use mln_engine::camera::{CameraOptions, CameraUpdate};
use mln_runtime::{ErrorKind, LogicalExtent, MapOptions, ResourceRequest, Runtime, RuntimeOptions};
use mln_style::size::Size;
use parking_lot::Mutex;

use crate::support::{EMPTY_STYLE, TempDir, map, map_options, runtime, wait, wait_err};

/// `width` by `height` logical pixels at a scale factor of 1.
fn extent(width: u32, height: u32) -> LogicalExtent {
    LogicalExtent::new(Size::new(width, height), 1.0)
}

#[test]
fn commands_run_in_the_order_each_thread_sent_them() {
    let runtime = runtime();
    let map = map(&runtime);
    // The gate holds the runtime's thread until every command is sent, so
    // each completion's callback runs there, in the order they apply.
    let (open, gate) = channel::<()>();
    drop(map.with_core(move |_| gate.recv()).unwrap());
    let ran = Arc::new(Mutex::new(Vec::new()));
    let applied = Arc::new(Mutex::new(Vec::new()));
    let senders: Vec<_> = (0..4)
        .map(|thread| {
            let (map, ran, applied) = (map.clone(), Arc::clone(&ran), Arc::clone(&applied));
            std::thread::spawn(move || {
                for i in 0..50 {
                    let ran = Arc::clone(&ran);
                    drop(map.with_core(move |_| ran.lock().push((thread, i))).unwrap());
                    let applied = Arc::clone(&applied);
                    map.request_repaint().unwrap().on_complete(move |result| {
                        applied.lock().push((thread, result.unwrap().sequence));
                    });
                }
            })
        })
        .collect();
    for sender in senders {
        sender.join().unwrap();
    }
    open.send(()).unwrap();
    wait(map.request_repaint());

    let applied = applied.lock();
    assert_eq!(200, applied.len());
    assert!(applied.windows(2).all(|pair| pair[0].1 < pair[1].1), "{applied:?}");
    let ran = ran.lock();
    assert_eq!(200, ran.len());
    for thread in 0..4 {
        let order: Vec<_> = ran.iter().filter(|(t, _)| *t == thread).map(|(_, i)| *i).collect();
        assert_eq!((0..50).collect::<Vec<_>>(), order);
    }
    assert_eq!(map.sent_sequence(), map.applied_sequence());
}

#[test]
fn completions_arrive_in_send_order_across_maps_and_the_runtime() {
    let runtime = runtime();
    let (first, second) = (map(&runtime), map(&runtime));
    let order = Arc::new(Mutex::new(Vec::new()));
    let record = |name: &'static str| {
        let order = Arc::clone(&order);
        move |ok: bool| {
            assert!(ok);
            order.lock().push(name);
        }
    };
    let (repainted, cleared) = (record("first"), record("runtime"));
    let (resized, resized_again) = (record("second"), record("first again"));
    first.request_repaint().unwrap().on_complete(move |result| repainted(result.is_ok()));
    runtime.clear_event_handler().unwrap().on_complete(move |result| cleared(result.is_ok()));
    second.resize(extent(100, 100)).unwrap().on_complete(move |result| resized(result.is_ok()));
    first.resize(extent(100, 100)).unwrap().on_complete(move |result| resized_again(result.is_ok()));
    wait(runtime.clear_resource_transform());
    assert_eq!(["first", "runtime", "second", "first again"], order.lock().as_slice());
}

#[test]
fn a_completion_is_a_future() {
    let runtime = runtime();
    let map = map(&runtime);
    let applied = pollster::block_on(map.resize(extent(300, 200)).unwrap()).unwrap();
    assert_eq!(applied.sequence, map.applied_sequence());
    let snapshot = map.snapshot().unwrap();
    assert!(snapshot.generation >= applied.generation);
    assert_eq!(Size::new(300, 200), snapshot.view.extent.size);
}

#[test]
fn waiting_on_the_runtimes_thread_fails_instead_of_hanging() {
    let runtime = runtime();
    let map = map(&runtime);
    // The gate holds the runtime's thread until the callback is registered,
    // so the callback runs there.
    let (open, gate) = channel::<()>();
    drop(map.with_core(move |_| gate.recv()).unwrap());
    let (tx, rx) = channel();
    let inner = map.clone();
    map.request_repaint().unwrap().on_complete(move |_| {
        let _ = tx.send(inner.request_repaint().unwrap().wait());
    });
    open.send(()).unwrap();
    assert_eq!(ErrorKind::InvalidState, rx.recv().unwrap().unwrap_err().kind);
}

#[test]
fn host_code_can_call_back_into_the_library() {
    let runtime = runtime();
    let map = map(&runtime);
    let (tx, rx) = channel();
    let (inner_runtime, inner_map) = (runtime.clone(), map.clone());
    wait(runtime.set_event_handler(move |_| {
        // No library lock is held while the handler runs.
        let _ = inner_map.snapshot();
        let _ = inner_map.request_repaint();
        let _ = inner_runtime.clear_resource_transform();
        let _ = tx.send(());
    }));
    let inner = map.clone();
    let (done, finished) = channel();
    map.set_style_json(EMPTY_STYLE).unwrap().on_complete(move |_| {
        let _ = inner.event_mask();
        let _ = inner.snapshot();
        let _ = done.send(inner.request_repaint().is_ok());
    });
    rx.recv().unwrap();
    assert!(finished.recv().unwrap());
    wait(runtime.clear_event_handler());
    wait(map.release());
}

#[test]
fn commands_sent_before_the_map_is_built_wait_for_it() {
    let runtime = runtime();
    let (map, created) = runtime.create_map(map_options()).unwrap();
    let resized = map.resize(extent(320, 240)).unwrap();
    assert_eq!(1, created.wait().unwrap().sequence);
    assert_eq!(2, resized.wait().unwrap().sequence);
    assert_eq!(Size::new(320, 240), map.snapshot().unwrap().view.extent.size);
}

#[test]
fn a_map_that_fails_to_build_fails_its_commands() {
    let runtime = runtime();
    let (map, created) =
        runtime.create_map(MapOptions { fallback_font_faces: Some("not JSON".to_owned()), ..map_options() }).unwrap();
    let repaint = map.request_repaint().unwrap();
    assert_eq!(ErrorKind::InvalidArgument, created.wait().unwrap_err().kind);
    assert_eq!(ErrorKind::InvalidState, repaint.wait().unwrap_err().kind);
    assert_eq!(ErrorKind::InvalidState, map.snapshot().unwrap_err().kind);
    wait(map.release());
}

#[test]
fn creation_rejects_options_that_no_map_can_have() {
    let runtime = runtime();
    let empty = MapOptions {
        map: mln_engine::map::MapOptions { size: Size::new(0, 10), ..Default::default() },
        ..Default::default()
    };
    assert_eq!(ErrorKind::InvalidArgument, runtime.create_map(empty).unwrap_err().kind);
    let scale = MapOptions {
        map: mln_engine::map::MapOptions { pixel_ratio: f32::INFINITY, ..Default::default() },
        ..Default::default()
    };
    assert_eq!(ErrorKind::InvalidArgument, runtime.create_map(scale).unwrap_err().kind);
}

#[test]
fn a_released_map_rejects_its_commands() {
    let runtime = runtime();
    let map = map(&runtime);
    let clone = map.clone();
    wait(map.release());
    assert_eq!(ErrorKind::InvalidState, clone.request_repaint().unwrap_err().kind);
    assert_eq!(ErrorKind::InvalidState, clone.snapshot().unwrap_err().kind);
    assert_eq!(ErrorKind::InvalidState, clone.release().unwrap_err().kind);
}

#[test]
fn a_runtime_releases_after_its_maps() {
    let runtime = runtime();
    let map = map(&runtime);
    assert_eq!(ErrorKind::InvalidState, runtime.release().unwrap_err().kind);
    wait(runtime.clear_resource_transform());

    wait(map.release());
    let clone = runtime.clone();
    wait(runtime.release());
    assert_eq!(ErrorKind::InvalidState, clone.create_map(map_options()).unwrap_err().kind);
    assert_eq!(ErrorKind::InvalidState, clone.clear_event_handler().unwrap_err().kind);
    assert_eq!(ErrorKind::InvalidState, clone.release().unwrap_err().kind);
    assert_eq!(ErrorKind::InvalidState, clone.dispose().unwrap_err().kind);
}

#[test]
fn a_runtime_and_map_outlive_the_thread_that_made_them() {
    let (runtime, map) = std::thread::spawn(|| {
        let runtime = runtime();
        let map = map(&runtime);
        (runtime, map)
    })
    .join()
    .unwrap();
    wait(map.resize(extent(320, 240)));
    assert_eq!(Size::new(320, 240), map.snapshot().unwrap().view.extent.size);
    wait(map.release());
    wait(runtime.release());
}

/// A provider that holds a sender, whose receiver disconnects once the
/// provider drops.
struct DropSignal(#[expect(dead_code, reason = "held for its drop")] Sender<()>);

impl mln_runtime::ResourceProvider for DropSignal {
    fn request(&self, request: ResourceRequest) {
        let _ = request.pass_through();
    }
}

/// A runtime that is disposed, or whose handles all drop, shuts down once
/// its last map goes, which lets go of its provider.
#[test]
fn a_runtime_disposed_or_dropped_shuts_down_after_its_last_map() {
    for dispose in [true, false] {
        // Not the tests' runtime, whose drop waits for the runtime's maps.
        let runtime = Runtime::new(&RuntimeOptions::default()).unwrap();
        let (held, dropped) = channel();
        wait(runtime.set_resource_provider(DropSignal(held)));
        let map = map(&runtime);
        if dispose {
            runtime.dispose().unwrap();
            assert_eq!(ErrorKind::InvalidState, runtime.clear_resource_provider().unwrap_err().kind);
        } else {
            drop(runtime);
        }
        wait(map.request_repaint());
        assert_eq!(Err(TryRecvError::Empty), dropped.try_recv(), "dispose {dispose}");
        drop(map);
        assert!(dropped.recv().is_err(), "dispose {dispose}: the provider drops");
    }
}

#[test]
fn a_cache_file_that_cant_be_created_fails_the_runtime() {
    let dir = TempDir::new();
    let unwritable = dir.path("missing-directory").join("cache.db");
    let options = RuntimeOptions { cache_path: Some(unwritable.clone()), ..RuntimeOptions::default() };
    let error = Runtime::new(&options).unwrap_err();
    assert_eq!(ErrorKind::InvalidArgument, error.kind);
    assert!(error.message.contains(unwritable.to_str().unwrap()), "{}", error.message);

    let writable = dir.path("cache.db");
    let runtime = Runtime::new(&RuntimeOptions { cache_path: Some(writable.clone()), ..RuntimeOptions::default() });
    assert!(writable.exists());
    wait(runtime.unwrap().release());
}

/// A runtime's maps share its registry, so their styles parse the
/// functions it registers.
#[test]
fn maps_parse_against_the_runtime_registry() {
    use mln_runtime::registry::{RegistryBuilder, register_builtins};
    use mln_style::expression::functions::{DynamicEvaluator, DynamicOverload, Params};
    use mln_style::expression::{Dependency, EvaluationContext, EvaluationResult, Expr, Type, Value};

    #[derive(Debug)]
    struct Seven;
    impl DynamicEvaluator for Seven {
        fn evaluate(&self, _args: &[Expr], _cx: &EvaluationContext<'_>) -> EvaluationResult {
            Ok(Value::Number(7.0))
        }
    }

    let mut builder = RegistryBuilder::new();
    register_builtins(&mut builder).unwrap();
    let seven = DynamicOverload {
        result: Type::Number,
        params: Params::Fixed(Vec::new()),
        dependencies: Dependency::NONE,
        eval: Arc::new(Seven),
    };
    builder.functions_mut().add_dynamic("seven", vec![seven]).unwrap();
    let registry = builder.build();
    let custom =
        crate::support::TestRuntime(Runtime::with_registry(&RuntimeOptions::default(), Arc::clone(&registry)).unwrap());
    assert!(Arc::ptr_eq(custom.registry(), &registry));
    let map = map(&custom);
    assert!(Arc::ptr_eq(map.registry(), &registry));

    let style = r#"{"version":8,"sources":{"points":{"type":"geojson","data":{"type":"FeatureCollection","features":[]}}},
        "layers":[{"id":"sevens","type":"circle","source":"points","filter":["==",["seven"],7]}]}"#;
    wait(map.set_style_json(style));
    let layers = wait(map.style_layers());
    assert_eq!(layers.iter().map(|layer| layer.id.as_str()).collect::<Vec<_>>(), ["sevens"]);

    // A map of a runtime with the built-ins drops the layer it can't parse.
    let builtins = runtime();
    let map = crate::support::map(&builtins);
    wait(map.set_style_json(style));
    let layers = wait(map.style_layers());
    assert!(layers.is_empty(), "{layers:?}");
}

#[test]
fn invalidate_expression_functions_schedules_a_render_update() {
    let runtime = runtime();
    let map = map(&runtime);
    let before = wait(map.invalidate_expression_functions(vec!["font-scale".into()])).render_update_generation;
    let all = wait(map.invalidate_expression_functions(Vec::new())).render_update_generation;
    assert!(all > before, "expected a new render update generation ({all} > {before})");

    wait(map.set_style_json(EMPTY_STYLE));
    let after_style = wait(map.invalidate_expression_functions(vec!["font-scale".into()])).render_update_generation;
    assert!(after_style > all, "expected a new render update generation ({after_style} > {all})");
}

#[test]
fn a_command_group_holds_updates_back_until_it_ends() {
    let runtime = runtime();
    let map = map(&runtime);
    let before = wait(map.request_repaint()).render_update_generation;

    let group = map.command_group().unwrap();
    let nested = map.command_group().unwrap();
    let held = wait(map.update_camera(CameraUpdate {
        camera: CameraOptions { zoom: Some(3.0), ..Default::default() },
        ..CameraUpdate::default()
    }));
    // The held change names the update that the outermost end shows.
    assert_eq!(before + 1, held.render_update_generation);
    assert_eq!(before, map.snapshot().unwrap().update_generation);
    assert_eq!(3.0, map.snapshot().unwrap().view.camera.zoom);
    assert_eq!(before + 1, wait(nested.end()).render_update_generation);

    drop(group);
    assert!(wait(map.request_repaint()).render_update_generation > before);
    assert_eq!(ErrorKind::InvalidState, wait_err(map.end_command_group()).kind);
}

#[test]
fn a_handle_that_discards_results_passes_on_only_failures() {
    static FAILURES: Mutex<Vec<ErrorKind>> = Mutex::new(Vec::new());
    let runtime = runtime();
    let map = map(&runtime);
    let discarding = map.discarding_results(|error| FAILURES.lock().push(error.kind));
    assert!(discarding.request_repaint().unwrap().is_complete());
    assert_eq!(ErrorKind::InvalidState, wait_err(discarding.end_command_group()).kind);
    // Its results went out before the result of a command sent after it.
    wait(map.request_repaint());
    assert_eq!(vec![ErrorKind::InvalidState], *FAILURES.lock());
}

/// The camera query and `with_core` see the commands sent before them.
#[test]
fn reads_see_the_commands_sent_before_them() {
    let runtime = runtime();
    let map = map(&runtime);
    let moved = map.update_camera(CameraUpdate {
        camera: CameraOptions { zoom: Some(5.0), bearing: Some(30.0), ..Default::default() },
        ..CameraUpdate::default()
    });
    drop(map.resize(extent(128, 64)).unwrap());
    let camera = wait(map.camera());
    assert_eq!(5.0, camera.camera.zoom);
    assert_abs_diff_eq!(camera.camera.bearing, 30.0, epsilon = 1e-9);
    assert!(camera.generation >= wait(moved).generation);
    let size = wait(map.with_core(|core| core.transform_state().view().size()));
    assert_eq!(Size::new(128, 64), size);
}

/// A resize sets the map's size and scale factor, and one to the extent
/// that the map has renders nothing new. An empty size or a scale factor
/// that isn't positive is refused, and leaves the map as it was.
#[test]
fn a_resize_sets_the_extent_and_rejects_a_bad_one() {
    let runtime = runtime();
    let map = map(&runtime);
    let resized = wait(map.resize(LogicalExtent::new(Size::new(128, 64), 2.0)));
    let again = wait(map.resize(LogicalExtent::new(Size::new(128, 64), 2.0)));
    assert_eq!(resized.render_update_generation, again.render_update_generation);
    assert_eq!(LogicalExtent::new(Size::new(128, 64), 2.0), map.snapshot().unwrap().view.extent);
    assert_eq!(2.0, map.scale_factor());
    for scale_factor in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        let rejected = map.resize(LogicalExtent::new(Size::new(128, 64), scale_factor));
        assert_eq!(ErrorKind::InvalidArgument, rejected.unwrap_err().kind, "{scale_factor}");
    }
    assert_eq!(ErrorKind::InvalidArgument, map.resize(extent(0, 64)).unwrap_err().kind);
    assert_eq!(LogicalExtent::new(Size::new(128, 64), 2.0), map.snapshot().unwrap().view.extent);
}

#[test]
fn only_a_continuous_map_repaints() {
    let runtime = runtime();
    let options = map_options();
    let still = MapOptions {
        map: mln_engine::map::MapOptions { map_mode: mln_engine::map::MapMode::Static, ..options.map },
        ..options
    };
    let (map, created) = runtime.create_map(still).unwrap();
    created.wait().unwrap();
    assert_eq!(ErrorKind::InvalidState, map.request_repaint().unwrap_err().kind);
}

#[test]
fn a_disposed_map_lets_its_runtime_release() {
    let runtime = runtime();
    let map = map(&runtime);
    let clone = map.clone();
    let disposed = map.dispose().unwrap();
    assert_eq!(ErrorKind::InvalidState, clone.dispose().unwrap_err().kind);
    disposed.wait().unwrap();
    runtime.release().unwrap().wait().unwrap();
}

#[test]
fn a_panic_on_the_runtimes_thread_stops_the_runtime() {
    let runtime = runtime();
    let map = map(&runtime);
    // The gate holds the runtime's thread until the commands after the panic
    // are sent, so they wait behind it.
    let (open, gate) = channel::<()>();
    drop(map.with_core(move |_| gate.recv()).unwrap());
    let panicked = map.with_core(|_| panic!("a bug in the library")).unwrap();
    let waited = map.request_repaint().unwrap();
    open.send(()).unwrap();

    let error = panicked.wait().unwrap_err();
    assert_eq!(ErrorKind::Failed, error.kind, "{error:?}");
    assert_eq!(ErrorKind::Cancelled, waited.wait().unwrap_err().kind);
    let error = map.request_repaint().unwrap_err();
    assert_eq!(ErrorKind::Failed, error.kind);
    assert!(error.message.contains("a bug in the library"), "{error:?}");
    assert_eq!(ErrorKind::Failed, runtime.clear_event_handler().unwrap_err().kind);
    assert_eq!(ErrorKind::Failed, runtime.create_map(map_options()).unwrap_err().kind);
    // The runtime and its maps release as usual.
    wait(map.release());
    wait(runtime.release());
}

#[test]
fn a_panic_in_a_pool_task_stops_the_runtime() {
    let runtime = runtime();
    let map = map(&runtime);
    // The runtime lets go of its event handler as it stops.
    let (held, stopped) = channel::<()>();
    wait(runtime.set_event_handler(move |_| {
        let _ = &held;
    }));
    wait(map.with_core(|core| core.pool().spawn(|| panic!("a bug in the library"))));
    assert!(stopped.recv().is_err(), "the runtime stops");
    let error = map.request_repaint().unwrap_err();
    assert_eq!(ErrorKind::Failed, error.kind);
    assert!(error.message.contains("a bug in the library"), "{error:?}");
    wait(map.release());
    wait(runtime.release());
}
