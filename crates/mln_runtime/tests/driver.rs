// Render sessions that the host's thread drives: the driver work, its wake,
// and the session's lifecycle without a thread of its own. They follow
// the C ABI suite (tools/c-abi-test/testdata/tests/native/abi/render/
// driver.c) where it tests the same rules for a caller driver.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use mln_engine::map::MapMode;
use mln_runtime::{
    AttachOptions, BackendType, Completion, DemandMode, Device, DeviceOptions, Driver, DriverWork, ErrorKind,
    FrameDemand, FrameDisposition, FrameResult, LogicalExtent, Map, MapOptions, RenderSession, RenderSessionState,
    RenderTarget, Runtime, Wake,
};
use mln_style::size::Size;

use crate::support::{Count, runtime, until, wait};

const SIZE: Size = Size { width: 64, height: 64 };

fn style(color: &str) -> String {
    format!(
        r#"{{"version":8,"transition":{{"duration":0,"delay":0}},"sources":{{}},"layers":[{{"id":"bg","type":"background","paint":{{"background-color":"{color}"}}}}]}}"#
    )
}

/// A continuous map with a style of one color.
fn map_of(runtime: &Runtime, color: &str) -> Map {
    let options = MapOptions {
        map: mln_engine::map::MapOptions {
            size: Size::new(256, 256),
            map_mode: MapMode::Continuous,
            ..Default::default()
        },
        ..Default::default()
    };
    let (map, created) = runtime.create_map(options).unwrap();
    created.wait().unwrap();
    wait(map.set_style_json(style(color)));
    map
}

fn offscreen() -> RenderTarget {
    RenderTarget::Offscreen { size: SIZE, device: None }
}

fn caller_options() -> AttachOptions {
    AttachOptions { driver: Driver::CallerThread, ..AttachOptions::default() }
}

/// A caller-driven session's driver work, and a count of the session's
/// driver work wakes and of the completions that the test waits for, which
/// the host waits on between services.
struct Driven {
    driver: DriverWork,
    wakes: Count,
}

impl Driven {
    /// Takes the driver work of `session`, whose driver work wake adds to
    /// `wakes`.
    fn of(session: &RenderSession, wakes: Count) -> Driven {
        Driven { driver: session.take_driver_work().unwrap(), wakes }
    }

    fn service(&self) -> Result<(), mln_runtime::Error> {
        self.driver.service()
    }

    /// Services the session until `done` holds.
    fn service_until(&self, done: impl FnMut() -> bool) {
        crate::support::service_until(&self.driver, &self.wakes, done);
    }

    /// Services the session until `completion` completes, and returns its
    /// result.
    fn serviced<T: Send + 'static>(&self, completion: Completion<T>) -> Result<T, mln_runtime::Error> {
        let (sender, receiver) = std::sync::mpsc::channel();
        let wakes = self.wakes.clone();
        completion.on_complete(move |result| {
            let _ = sender.send(result);
            wakes.add();
        });
        let mut result = None;
        self.service_until(|| {
            result = result.take().or_else(|| receiver.try_recv().ok());
            result.is_some()
        });
        result.unwrap()
    }

    /// Services the session until it has a frame result, and takes it.
    fn take_one(&self, session: &RenderSession) -> FrameResult {
        let mut results = Vec::new();
        self.service_until(|| {
            results.extend(session.drain_frame_results().unwrap());
            !results.is_empty()
        });
        assert_eq!(1, results.len(), "{results:?}");
        results.swap_remove(0)
    }

    fn center_pixel(&self, session: &RenderSession) -> [u8; 4] {
        let image = self.serviced(session.read_texture().unwrap()).unwrap();
        let offset = ((SIZE.height / 2 * SIZE.width + SIZE.width / 2) * 4) as usize;
        image.data[offset..offset + 4].try_into().unwrap()
    }

    /// Releases `session`, servicing it until the release completes.
    fn release(&self, session: &RenderSession) {
        self.serviced(session.release().unwrap()).unwrap();
    }

    /// Services until a service leaves no wake behind, once the runtime's
    /// thread has run what the service sent it: work that comes in during a
    /// service wakes the host again.
    fn settle(&self, map: &Map) {
        loop {
            let seen = self.wakes.get();
            self.service().unwrap();
            wait(map.camera());
            if self.wakes.get() == seen {
                return;
            }
        }
    }
}

/// Starts attaching a caller-driven session to `target`, whose driver work
/// wake adds to `wakes` after it calls the one of `options`.
fn start_attach(
    map: &Map,
    target: RenderTarget,
    mut options: AttachOptions,
    wakes: Count,
) -> (RenderSession, Completion<()>, Driven) {
    options.driver = Driver::CallerThread;
    options.driver_work_wake = Some(wakes.wake_after(options.driver_work_wake.take()));
    let (session, attached) = map.attach(target, options).unwrap();
    let driven = Driven::of(&session, wakes);
    (session, attached, driven)
}

/// A caller-driven offscreen session that has attached, and its driver work.
fn attach(map: &Map, options: AttachOptions) -> (RenderSession, Driven) {
    attach_counting(map, options, Count::default())
}

/// [`attach`], with a driver work wake that adds to `wakes`.
fn attach_counting(map: &Map, options: AttachOptions, wakes: Count) -> (RenderSession, Driven) {
    let (session, attached, driven) = start_attach(map, offscreen(), options, wakes);
    driven.serviced(attached).unwrap();
    (session, driven)
}

#[test]
fn a_demand_made_while_attaching_fails_when_the_map_cant_bind_the_session() {
    let runtime = runtime();
    let options = MapOptions {
        map: mln_engine::map::MapOptions { size: Size::new(256, 256), ..Default::default() },
        fallback_font_faces: Some("not font faces".to_owned()),
        ..Default::default()
    };
    let (map, created) = runtime.create_map(options).unwrap();
    assert!(created.wait().is_err());
    let (session, attached, driven) = start_attach(&map, offscreen(), caller_options(), Count::default());
    // The runtime refused the bind before it ran this command.
    wait(runtime.clear_event_handler());
    session.demand_frame(FrameDemand::new(DemandMode::Force, 3)).unwrap();
    assert!(driven.serviced(attached).is_err());
    let result = driven.take_one(&session);
    assert_eq!((3, FrameDisposition::Failed), (result.token.unwrap(), result.disposition));
}

#[test]
fn a_caller_driven_session_works_only_when_serviced() {
    let runtime = runtime();
    let map = map_of(&runtime, "#ff0000");
    let wakes = Count::default();
    let (session, attached, driven) = start_attach(&map, offscreen(), caller_options(), wakes.clone());
    assert_eq!(Driver::CallerThread, session.capabilities().unwrap().driver);
    // The attach waits for the host's thread, and woke it before it returned.
    assert_eq!(1, wakes.get());
    assert_eq!(RenderSessionState::Attaching, session.snapshot().unwrap().state);
    assert!(!attached.is_complete());

    driven.serviced(attached).unwrap();
    assert_eq!(RenderSessionState::Attached, session.snapshot().unwrap().state);

    session.demand_frame(FrameDemand::new(DemandMode::Force, 3)).unwrap();
    let result = driven.take_one(&session);
    assert_eq!((3, FrameDisposition::Rendered), (result.token.unwrap(), result.disposition));
    assert_eq!([255, 0, 0, 255], driven.center_pixel(&session));

    driven.release(&session);
}

#[test]
fn a_wait_on_the_drivers_thread_fails_instead_of_hanging() {
    let runtime = runtime();
    let map = map_of(&runtime, "#ff0000");
    let (session, attached, driven) = start_attach(&map, offscreen(), caller_options(), Count::default());
    assert_eq!(ErrorKind::InvalidState, attached.wait().unwrap_err().kind);
    // The attach still completes in a service.
    driven.service_until(|| session.snapshot().unwrap().state == RenderSessionState::Attached);
    driven.release(&session);
}

#[test]
fn driver_work_is_taken_once_and_only_from_a_caller_driven_session() {
    let runtime = runtime();
    let map = map_of(&runtime, "#ff0000");
    let (worker_session, attached) = map.attach(offscreen(), AttachOptions::default()).unwrap();
    attached.wait().unwrap();
    assert_eq!(ErrorKind::Unsupported, worker_session.take_driver_work().unwrap_err().kind);
    wait(worker_session.release());

    let (session, driven) = attach(&map, caller_options());
    assert_eq!(ErrorKind::InvalidState, session.take_driver_work().unwrap_err().kind);
    // Another thread can't take it either.
    let other = session.clone();
    let taken = std::thread::spawn(move || other.take_driver_work().map(drop).unwrap_err().kind);
    assert_eq!(ErrorKind::InvalidState, taken.join().unwrap());
    driven.release(&session);
}

#[test]
fn the_driver_wake_runs_once_until_a_service() {
    let runtime = runtime();
    let map = map_of(&runtime, "#ff0000");
    let (session, driven) = attach(&map, caller_options());
    let wakes = driven.wakes.clone();
    driven.settle(&map);

    let before = wakes.get();
    for token in 0..3 {
        session.demand_frame(FrameDemand::new(DemandMode::Force, token)).unwrap();
    }
    assert_eq!(before + 1, wakes.get());
    let mut results = Vec::new();
    driven.service_until(|| {
        results.extend(session.drain_frame_results().unwrap());
        results.len() == 3
    });
    driven.settle(&map);
    let before = wakes.get();
    session.demand_frame(FrameDemand::new(DemandMode::Force, 4)).unwrap();
    assert_eq!(before + 1, wakes.get());
    assert_eq!(4, driven.take_one(&session).token.unwrap());
    driven.release(&session);
}

thread_local! {
    /// The driver work of the session whose wakes service it again.
    static REENTRANT: RefCell<Option<DriverWork>> = const { RefCell::new(None) };
}

#[test]
fn a_service_inside_a_service_is_busy() {
    let runtime = runtime();
    let map = map_of(&runtime, "#ff0000");
    let busy = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&busy);
    let host = std::thread::current().id();
    // The frame wake runs inside the service that publishes the result.
    let frame_wake: Wake = Arc::new(move || {
        if std::thread::current().id() == host {
            let status = REENTRANT.with(|driver| driver.borrow().as_ref().map(DriverWork::service));
            if let Some(Err(error)) = status {
                assert_eq!(ErrorKind::Busy, error.kind);
                counted.fetch_add(1, Ordering::SeqCst);
            }
        }
    });
    let (session, Driven { driver, wakes }) =
        attach(&map, AttachOptions { frame_wake: Some(frame_wake), ..caller_options() });
    REENTRANT.with(|slot| *slot.borrow_mut() = Some(driver));
    session.demand_frame(FrameDemand::new(DemandMode::Force, 1)).unwrap();
    until(&wakes, || {
        REENTRANT.with(|driver| driver.borrow().as_ref().map(DriverWork::service)).unwrap().unwrap();
        busy.load(Ordering::SeqCst) > 0
    });
    assert_eq!(1, session.drain_frame_results().unwrap().len());
    let driver = REENTRANT.with(|slot| slot.borrow_mut().take()).unwrap();
    Driven { driver, wakes }.release(&session);
}

#[test]
fn a_released_session_detaches_at_its_next_service() {
    let runtime = runtime();
    let map = map_of(&runtime, "#ff0000");
    let (session, driven) = attach(&map, caller_options());
    session.demand_frame(FrameDemand::new(DemandMode::Force, 1)).unwrap();
    driven.take_one(&session);

    let released = session.release().unwrap();
    // The runtime's thread runs what it had to before the read.
    wait(map.camera());
    assert!(!released.is_complete(), "the session retired before its detach was serviced");
    assert_eq!(ErrorKind::InvalidState, session.snapshot().unwrap_err().kind);
    driven.serviced(released).unwrap();
    assert!(driven.driver.is_finished());
    assert_eq!(ErrorKind::InvalidState, driven.service().unwrap_err().kind);

    let (other, attached) = map.attach(offscreen(), AttachOptions::default()).unwrap();
    attached.wait().unwrap();
    wait(other.release());
}

#[test]
fn a_session_released_while_attaching_lets_go_of_the_map_without_a_service() {
    let runtime = runtime();
    let map = map_of(&runtime, "#ff0000");
    let (session, attached) = map.attach(offscreen(), caller_options()).unwrap();
    wait(session.release());
    assert_eq!(ErrorKind::TargetLost, attached.wait().unwrap_err().kind);

    let (other, attached) = map.attach(offscreen(), AttachOptions::default()).unwrap();
    attached.wait().unwrap();
    wait(other.release());
    // The driver work that no one took is still there to run the end of the
    // session, which fails once it ran.
    let driver = session.take_driver_work().unwrap();
    assert_eq!(ErrorKind::InvalidState, driver.service().unwrap_err().kind);
    assert!(driver.is_finished());
}

#[test]
fn an_abandon_completes_pending_work_at_once() {
    let runtime = runtime();
    let map = map_of(&runtime, "#ff0000");
    let (session, Driven { driver, .. }) = attach(&map, caller_options());
    let pending = session.reduce_memory_use().unwrap();
    session.demand_frame(FrameDemand::new(DemandMode::Force, 6)).unwrap();
    session.abandon().unwrap();
    assert!(pending.is_complete());
    assert_eq!(ErrorKind::TargetLost, pending.wait().unwrap_err().kind);
    assert_eq!(RenderSessionState::Abandoned, session.snapshot().unwrap().state);

    // The map is free at once, and the next service lets go of the graphics
    // objects, then reports that the session ended.
    let (other, attached) = map.attach(offscreen(), AttachOptions::default()).unwrap();
    attached.wait().unwrap();
    assert_eq!(ErrorKind::InvalidState, driver.service().unwrap_err().kind);
    assert!(driver.is_finished());
    let results = session.drain_frame_results().unwrap();
    assert_eq!(1, results.len(), "{results:?}");
    assert_eq!((6, FrameDisposition::TargetNotReady), (results[0].token.unwrap(), results[0].disposition));
    wait(session.release());
    wait(other.release());
}

/// A release of a session that waits for its first service abandons it at
/// once, and completes the work on its way there, on the releasing thread,
/// inside the release's `send_then`: a `send_then` from one of those
/// callbacks runs at once instead of waiting for the release's.
#[test]
fn a_send_from_a_completion_that_a_release_settles_runs_at_once() {
    let runtime = runtime();
    let map = map_of(&runtime, "#ff0000");
    let (session, attached) = map.attach(offscreen(), caller_options()).unwrap();
    let (sent, received) = std::sync::mpsc::channel();
    let inner = session.clone();
    session
        .send_then(RenderSession::barrier, move |result| {
            let resent = inner.send_then(RenderSession::barrier, |_| panic!("the callback ran"));
            sent.send((result, resent)).unwrap();
        })
        .unwrap();
    session.send_then(RenderSession::release, |result| result.unwrap()).unwrap();
    let (result, resent) = received.recv().unwrap();
    assert_eq!(ErrorKind::TargetLost, result.unwrap_err().kind);
    assert_eq!(ErrorKind::InvalidState, resent.unwrap_err().kind);
    assert_eq!(ErrorKind::TargetLost, attached.wait().unwrap_err().kind);
}

#[test]
fn a_map_release_abandons_a_released_session_that_waits_for_a_service() {
    let runtime = runtime();
    let map = map_of(&runtime, "#ff0000");
    let (session, Driven { driver, .. }) = attach(&map, caller_options());
    assert_eq!(ErrorKind::InvalidState, map.release().unwrap_err().kind);

    let released = session.release().unwrap();
    let map_released = map.release().unwrap();
    released.wait().unwrap();
    map_released.wait().unwrap();
    assert_eq!(ErrorKind::InvalidState, driver.service().unwrap_err().kind);
}

/// A library device of `backend`, or `None` where this build or machine has
/// none.
fn device_of(backend: BackendType) -> Option<Device> {
    match Device::with_backend(backend, DeviceOptions::default()) {
        Ok(device) => Some(device),
        Err(error) if error.kind == ErrorKind::Unsupported => {
            eprintln!("skipped: no {backend:?} device: {error}");
            None
        }
        Err(error) => panic!("a {backend:?} device: {error}"),
    }
}

#[test]
fn an_abandon_on_the_drivers_thread_keeps_only_open_gl_objects() {
    let runtime = runtime();
    let map = map_of(&runtime, "#ff0000");
    // What an abandon keeps before the first frame and after it: an OpenGL
    // session's target, and its renderer's objects once it drew.
    for (backend, kept) in [(BackendType::Vulkan, [0, 0]), (BackendType::D3D12, [0, 0]), (BackendType::OpenGL, [1, 2])]
    {
        let Some(device) = device_of(backend) else { continue };
        for (rendered, kept) in kept.into_iter().enumerate() {
            let target = RenderTarget::Offscreen { size: SIZE, device: Some(device.clone()) };
            let (session, attached, driven) = start_attach(&map, target, caller_options(), Count::default());
            driven.serviced(attached).unwrap();
            if rendered == 1 {
                session.demand_frame(FrameDemand::new(DemandMode::Force, 1)).unwrap();
                driven.take_one(&session);
            }
            assert_eq!(kept, session.abandon().unwrap(), "{backend:?}");
            assert_eq!(ErrorKind::InvalidState, driven.service().unwrap_err().kind);
            wait(session.release());
        }
    }
}

#[test]
fn a_session_released_after_its_map_is_abandoned_without_a_service() {
    let runtime = runtime();
    let map = map_of(&runtime, "#ff0000");
    let (session, Driven { driver, .. }) = attach(&map, caller_options());
    // The disposed map waits for the session, which a release then
    // abandons rather than detach at a service that may never come.
    let map_released = map.dispose().unwrap();
    session.release().unwrap().wait().unwrap();
    map_released.wait().unwrap();
    assert_eq!(ErrorKind::InvalidState, driver.service().unwrap_err().kind);
}

#[test]
fn a_map_command_that_no_work_waits_for_wakes_no_driver() {
    let runtime = runtime();
    let map = map_of(&runtime, "#ff0000");
    let (session, driven) = attach(&map, caller_options());
    driven.settle(&map);
    let before = driven.wakes.get();
    wait(map.style_url());
    assert_eq!(before, driven.wakes.get());
    // A demand waits for the commands sent before it, and wakes the driver.
    session.demand_frame(FrameDemand::new(DemandMode::Force, 1)).unwrap();
    assert_eq!(before + 1, driven.wakes.get());
    assert_eq!(FrameDisposition::Rendered, driven.take_one(&session).disposition);
    driven.release(&session);
}

#[test]
fn a_caller_driven_session_asks_for_a_redraw_before_a_service() {
    let runtime = runtime();
    let map = map_of(&runtime, "#ff0000");
    let redraws = Count::default();
    let (session, driven) = attach(&map, AttachOptions { redraw_wake: Some(redraws.wake()), ..caller_options() });
    session.demand_frame(FrameDemand::new(DemandMode::Force, 1)).unwrap();
    driven.take_one(&session);
    let before = redraws.get();
    // The host hears of the change from the map's thread, and services the
    // session only once it demands the frame.
    wait(map.set_style_json(style("#0000ff")));
    redraws.wait_for(before + 1);
    session.demand_frame(FrameDemand::new(DemandMode::IfChanged, 2)).unwrap();
    assert_eq!(FrameDisposition::Rendered, driven.take_one(&session).disposition);
    driven.release(&session);
}

#[test]
fn dropping_the_driver_work_abandons_the_session() {
    let runtime = runtime();
    let map = map_of(&runtime, "#ff0000");
    let (session, driven) = attach(&map, caller_options());
    let pending = session.reduce_memory_use().unwrap();
    drop(driven);
    assert_eq!(RenderSessionState::Abandoned, session.snapshot().unwrap().state);
    assert_eq!(ErrorKind::TargetLost, pending.wait().unwrap_err().kind);
    let (other, attached) = map.attach(offscreen(), AttachOptions::default()).unwrap();
    attached.wait().unwrap();
    wait(other.release());
    wait(session.release());
}

#[test]
fn one_thread_drives_the_sessions_of_two_maps() {
    let runtime = runtime();
    let red = map_of(&runtime, "#ff0000");
    let blue = map_of(&runtime, "#0000ff");
    // One count of both sessions' wakes, which the thread waits on.
    let wakes = Count::default();
    let (red_session, red_driven) = attach_counting(&red, caller_options(), wakes.clone());
    let (blue_session, blue_driven) = attach_counting(&blue, caller_options(), wakes.clone());
    for (session, token) in [(&red_session, 1), (&blue_session, 2)] {
        session.demand_frame(FrameDemand::new(DemandMode::Force, token)).unwrap();
    }
    let mut red_results = Vec::new();
    let mut blue_results = Vec::new();
    until(&wakes, || {
        red_driven.service().unwrap();
        blue_driven.service().unwrap();
        red_results.extend(red_session.drain_frame_results().unwrap());
        blue_results.extend(blue_session.drain_frame_results().unwrap());
        !red_results.is_empty() && !blue_results.is_empty()
    });
    assert_eq!([255, 0, 0, 255], red_driven.center_pixel(&red_session));
    assert_eq!([0, 0, 255, 255], blue_driven.center_pixel(&blue_session));
    red_driven.release(&red_session);
    blue_driven.release(&blue_session);
}

#[test]
fn a_caller_driven_session_resizes_in_order_with_frames() {
    let runtime = runtime();
    let map = map_of(&runtime, "#ff0000");
    let (session, driven) = attach(&map, caller_options());
    let resized = session.resize(LogicalExtent::new(Size::new(32, 48), 1.0)).unwrap();
    session.demand_frame(FrameDemand::new(DemandMode::Force, 1)).unwrap();
    let applied = driven.serviced(resized).unwrap();
    let result = driven.take_one(&session);
    assert_eq!(FrameDisposition::Rendered, result.disposition);
    assert!(result.map_update_generation >= applied.render_update_generation);
    assert_eq!(Size::new(32, 48), result.view.unwrap().extent.size);
    assert_eq!(2, session.snapshot().unwrap().generation);
    driven.release(&session);
}

#[test]
fn the_driver_wake_runs_with_the_session_unlocked() {
    let runtime = runtime();
    let map = map_of(&runtime, "#ff0000");
    let cell = Arc::new(OnceLock::<RenderSession>::new());
    let reads = Count::default();
    let (reader, counted) = (Arc::clone(&cell), reads.clone());
    // The wake reads the session's state, which a lock held across the wake
    // would deadlock.
    let wake: Wake = Arc::new(move || {
        if let Some(session) = reader.get() {
            session.snapshot().unwrap();
            session.capabilities().unwrap();
            counted.add();
        }
    });
    let (session, driven) = attach(&map, AttachOptions { driver_work_wake: Some(wake), ..caller_options() });
    cell.set(session.clone()).unwrap();
    driven.settle(&map);
    let before = reads.get();
    session.demand_frame(FrameDemand::new(DemandMode::Force, 1)).unwrap();
    assert_eq!(before + 1, reads.get());
    driven.take_one(&session);
    driven.settle(&map);
    let before = reads.get();
    let detached = session.detach().unwrap();
    assert_eq!(before + 1, reads.get());
    driven.serviced(detached).unwrap();
    driven.release(&session);
}

thread_local! {
    /// The driver work that `a_service_from_the_driver_wake_is_never_busy`'s
    /// wake services.
    static FROM_WAKE: RefCell<Option<DriverWork>> = const { RefCell::new(None) };
}

/// Stops the wake and drops the driver work before the thread's locals go,
/// so that a failing test fails with its own message.
struct FromWakeGuard(Arc<AtomicBool>);

impl Drop for FromWakeGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
        drop(FROM_WAKE.try_with(|slot| slot.borrow_mut().take()));
    }
}

#[test]
fn a_service_from_the_driver_wake_is_never_busy() {
    let runtime = runtime();
    let map = map_of(&runtime, "#ff0000");
    let host = std::thread::current().id();
    let busy = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&busy);
    let active = Arc::new(AtomicBool::new(true));
    let live = Arc::clone(&active);
    // The host services from the wake whenever it comes on its own thread,
    // until the test ends.
    let wake: Wake = Arc::new(move || {
        if live.load(Ordering::SeqCst) && std::thread::current().id() == host {
            let status = FROM_WAKE.with(|driver| driver.borrow().as_ref().map(DriverWork::service));
            if let Some(Err(error)) = status
                && error.kind == ErrorKind::Busy
            {
                counted.fetch_add(1, Ordering::SeqCst);
            }
        }
    });
    let cell = Arc::new(OnceLock::<RenderSession>::new());
    let reader = Arc::clone(&cell);
    let demanded = Arc::new(AtomicBool::new(false));
    let once = Arc::clone(&demanded);
    // The first frame demands another from inside the service, which used to
    // wake the driver there.
    let frame_wake: Wake = Arc::new(move || {
        if let Some(session) = reader.get()
            && !once.swap(true, Ordering::SeqCst)
        {
            session.demand_frame(FrameDemand::new(DemandMode::Force, 2)).unwrap();
        }
    });
    let options = AttachOptions { driver_work_wake: Some(wake), frame_wake: Some(frame_wake), ..caller_options() };
    let (session, Driven { driver, wakes }) = attach(&map, options);
    cell.set(session.clone()).unwrap();
    FROM_WAKE.with(|slot| *slot.borrow_mut() = Some(driver));
    let guard = FromWakeGuard(Arc::clone(&active));
    let mut tokens = Vec::new();
    for token in [1, 3, 4, 5] {
        session.demand_frame(FrameDemand::new(DemandMode::Force, token)).unwrap();
        let want = if token == 1 { 2 } else { tokens.len() + 1 };
        until(&wakes, || {
            FROM_WAKE.with(|driver| driver.borrow().as_ref().map(DriverWork::service)).unwrap().unwrap();
            tokens.extend(session.drain_frame_results().unwrap().iter().filter_map(|result| result.token));
            tokens.len() >= want
        });
    }
    assert_eq!(vec![1, 2, 3, 4, 5], tokens);
    assert_eq!(0, busy.load(Ordering::SeqCst), "a service from the wake was busy");
    active.store(false, Ordering::SeqCst);
    let driver = FROM_WAKE.with(|slot| slot.borrow_mut().take()).unwrap();
    Driven { driver, wakes }.release(&session);
    drop(guard);
}

#[test]
fn work_sent_inside_a_service_runs_there_without_a_wake() {
    let runtime = runtime();
    let map = map_of(&runtime, "#ff0000");
    let cell = Arc::new(OnceLock::<RenderSession>::new());
    let reader = Arc::clone(&cell);
    let demanded = Arc::new(AtomicBool::new(false));
    let once = Arc::clone(&demanded);
    // The frame wake runs inside the service, and demands another frame
    // there, once.
    let frame_wake: Wake = Arc::new(move || {
        if let Some(session) = reader.get()
            && !once.swap(true, Ordering::SeqCst)
        {
            session.demand_frame(FrameDemand::new(DemandMode::Force, 2)).unwrap();
        }
    });
    let options = AttachOptions { frame_wake: Some(frame_wake), ..caller_options() };
    let (session, driven) = attach(&map, options);
    let wakes = driven.wakes.clone();
    cell.set(session.clone()).unwrap();
    driven.settle(&map);
    session.demand_frame(FrameDemand::new(DemandMode::Force, 1)).unwrap();
    let before = wakes.get();
    driven.service().unwrap();
    assert!(demanded.load(Ordering::SeqCst));
    let results = session.drain_frame_results().unwrap();
    let tokens: Vec<_> = results.iter().map(|result| result.token.unwrap()).collect();
    assert_eq!(vec![1, 2], tokens);
    // The service ran the demand sent inside it without a wake, and the host
    // gets the wake for work that comes after the service.
    assert_eq!(before, wakes.get(), "a wake inside the service");
    session.demand_frame(FrameDemand::new(DemandMode::Force, 3)).unwrap();
    assert!(wakes.get() > before, "no wake for work after the service");
    assert_eq!(3, driven.take_one(&session).token.unwrap());
    driven.release(&session);
}

#[test]
fn an_abandon_from_a_completion_inside_a_service_is_busy() {
    let runtime = runtime();
    let map = map_of(&runtime, "#ff0000");
    let (session, driven) = attach(&map, caller_options());
    let (sender, receiver) = std::sync::mpsc::channel();
    let abandoned = session.clone();
    session.barrier().unwrap().on_complete(move |result| {
        let _ = sender.send((result, abandoned.abandon().map_err(|error| error.kind)));
    });
    let mut received = None;
    driven.service_until(|| {
        received = received.take().or_else(|| receiver.try_recv().ok());
        received.is_some()
    });
    let (result, abandon) = received.unwrap();
    result.unwrap();
    assert_eq!(Err(ErrorKind::Busy), abandon);
    assert_eq!(RenderSessionState::Attached, session.snapshot().unwrap().state);
    driven.release(&session);
}

#[test]
fn an_abandon_while_another_thread_services_is_busy() {
    let runtime = runtime();
    let map = map_of(&runtime, "#ff0000");
    let cell = Arc::new(OnceLock::<RenderSession>::new());
    let (sender, receiver) = std::sync::mpsc::channel();
    let reader = Arc::clone(&cell);
    let host = std::thread::current().id();
    // The frame wake runs inside the host's service, and has another thread
    // abandon the session meanwhile.
    let frame_wake: Wake = Arc::new(move || {
        if std::thread::current().id() == host
            && let Some(session) = reader.get().cloned()
        {
            let abandon = std::thread::spawn(move || session.abandon().map_err(|error| error.kind));
            let _ = sender.send(abandon.join().unwrap());
        }
    });
    let (session, driven) = attach(&map, AttachOptions { frame_wake: Some(frame_wake), ..caller_options() });
    cell.set(session.clone()).unwrap();
    session.demand_frame(FrameDemand::new(DemandMode::Force, 1)).unwrap();
    driven.take_one(&session);
    assert_eq!(Err(ErrorKind::Busy), receiver.try_recv().unwrap());
    assert_eq!(RenderSessionState::Attached, session.snapshot().unwrap().state);
    driven.release(&session);
}

#[test]
fn an_abandon_off_the_drivers_thread_keeps_the_graphics_objects() {
    let runtime = runtime();
    let map = map_of(&runtime, "#ff0000");
    let (session, driven) = attach(&map, caller_options());
    session.demand_frame(FrameDemand::new(DemandMode::Force, 1)).unwrap();
    driven.take_one(&session);
    let other = session.clone();
    // Only the driver's thread may free them, and the host may destroy what
    // they were made on once the abandon returns.
    let kept = std::thread::spawn(move || other.abandon()).join().unwrap().unwrap();
    assert_eq!(2, kept);
    assert_eq!(RenderSessionState::Abandoned, session.snapshot().unwrap().state);
    assert_eq!(ErrorKind::InvalidState, driven.service().unwrap_err().kind);
    assert!(driven.driver.is_finished());
    wait(session.release());
}

#[test]
fn a_caller_driven_session_renders_the_tiles_that_its_workers_parse() {
    let runtime = runtime();
    let map = map_of(&runtime, "#ff0000");
    let style = r##"{"version":8,"sources":{"points":{"type":"geojson","data":{"type":"Feature","properties":{},
        "geometry":{"type":"Point","coordinates":[0,0]}}}},"layers":[{"id":"bg","type":"background",
        "paint":{"background-color":"#ff0000"}},{"id":"circle","type":"circle","source":"points",
        "paint":{"circle-radius":20,"circle-color":"#0000ff"}}]}"##;
    wait(map.set_style_json(style));
    let (session, driven) = attach(&map, caller_options());
    // The first frame finds the tile still parsing, and a frame after it
    // has parsed draws the circle.
    let mut token = 0;
    while center_pixel_after(&driven, &session, &mut token) != [0, 0, 255, 255] {}
    driven.release(&session);
}

/// Renders a frame, forced the first time and then one that waits for the
/// map's next update, and reads its center pixel.
fn center_pixel_after(driven: &Driven, session: &RenderSession, token: &mut u64) -> [u8; 4] {
    *token += 1;
    let mode = if *token == 1 { DemandMode::Force } else { DemandMode::WaitForUpdate };
    session.demand_frame(FrameDemand::new(mode, *token)).unwrap();
    driven.take_one(session);
    driven.center_pixel(session)
}

// A still image that fails while the next one waits behind it ends its own
// demand, and the next one gets a demand of its own: each image's demand
// finishes with a result.
#[test]
fn each_still_image_ends_its_own_demand() {
    use mln_engine::storage::response::Reason;
    use mln_engine::storage::{ResourceError, Response};
    use mln_runtime::ResourceRequest;

    let runtime = runtime();
    // The first tile fails, and every later one is empty.
    let requests = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&requests);
    wait(runtime.set_resource_provider(move |request: ResourceRequest| {
        let response = if counter.fetch_add(1, Ordering::SeqCst) == 0 {
            let error = ResourceError::new(Reason::Other, "no tile here");
            Response { error: Some(Box::new(error)), ..Response::default() }
        } else {
            Response { no_content: true, ..Response::default() }
        };
        let _ = request.respond(response);
    }));
    let options = MapOptions {
        map: mln_engine::map::MapOptions { size: SIZE, map_mode: MapMode::Static, ..Default::default() },
        ..Default::default()
    };
    let (map, created) = runtime.create_map(options).unwrap();
    created.wait().unwrap();
    wait(map.set_style_json(
        r##"{"version":8,"sources":{"tiles":{"type":"vector","tiles":["custom://tiles/{z}/{x}/{y}.pbf"],"minzoom":0,"maxzoom":0}},"layers":[{"id":"bg","type":"background","paint":{"background-color":"#ff0000"}},{"id":"fill","type":"fill","source":"tiles","source-layer":"any"}]}"##,
    ));
    let (session, driven) = attach(&map, caller_options());

    // The session renders the first image until its tile fails, and the map
    // fails the image on the runtime's thread, then tells the session. The
    // test syncs with the runtime's thread before each service, and stops
    // servicing once the image has failed, so that the session hears of the
    // failure only after the map waits for the second image already. The
    // failure needs no service, so it wakes the loop itself.
    let (sender, failed) = std::sync::mpsc::channel();
    let wakes = driven.wakes.clone();
    map.request_still_image().unwrap().on_complete(move |result| {
        let _ = sender.send(result);
        wakes.add();
    });
    let first = loop {
        let seen = driven.wakes.get();
        // A read behind the task that fails the image completes after it.
        wait(map.camera());
        if let Ok(result) = failed.try_recv() {
            break result;
        }
        driven.service().unwrap();
        driven.wakes.wait_for(seen + 1);
    };
    assert_eq!(ErrorKind::Failed, first.unwrap_err().kind);
    let second = map.request_still_image().unwrap();
    // A read behind the request: the map waits for the second image.
    wait(map.camera());
    driven.serviced(second).unwrap();
    let results = session.drain_frame_results().unwrap();
    let ends: Vec<_> = results.iter().map(|result| (result.token, result.disposition)).collect();
    assert_eq!(vec![(None, FrameDisposition::NoUpdate), (None, FrameDisposition::Rendered)], ends);
    driven.release(&session);
}
