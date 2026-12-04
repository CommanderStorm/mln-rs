// Render sessions that a frame pacer demands frames of: a fake display that
// the tests refresh, and the platform's display where it has a pacer.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "tvos", target_os = "android"))]
use mln_runtime::frame_pacer::Limit;
use mln_runtime::frame_pacer::{FramePacer, VsyncSource, Vsyncs};
use mln_runtime::{
    AttachOptions, DemandMode, ErrorKind, FrameDemand, FrameDisposition, FrameResult, Map, RenderTarget,
};
use mln_style::size::Size;
use parking_lot::{Condvar, Mutex};

use crate::support::{Count, Session, map, result_of, runtime, solid_style, until, wait};

const SIZE: Size = Size { width: 16, height: 16 };

/// Gives the map a background of `color`, and returns the map update
/// generation of the frames that show it.
fn paint(map: &Map, color: &str) -> u64 {
    wait(map.set_style_json(solid_style(color))).render_update_generation
}

// MARK: - A fake display

/// A display that the test refreshes, at a refresh interval of 16 ms on a
/// clock of its own.
#[derive(Default)]
struct FakeDisplay {
    vsyncs: OnceLock<Vsyncs>,
    /// How many refreshes the test sent.
    refreshes: AtomicU64,
    /// How many refreshes the pacer scheduled that the test hasn't sent.
    scheduled: Mutex<u32>,
    changed: Condvar,
    /// A count that each scheduled refresh adds to, for a test that waits
    /// for a frame or a refresh to send.
    schedules: Mutex<Option<Count>>,
    dropped: Mutex<bool>,
}

struct FakeSource(Arc<FakeDisplay>);

impl VsyncSource for FakeSource {
    fn schedule(&self) {
        *self.0.scheduled.lock() += 1;
        self.0.changed.notify_all();
        if let Some(count) = &*self.0.schedules.lock() {
            count.add();
        }
    }
}

impl Drop for FakeSource {
    fn drop(&mut self) {
        *self.0.dropped.lock() = true;
    }
}

impl FakeDisplay {
    /// A pacer on the display.
    fn pacer(self: &Arc<Self>) -> Arc<FramePacer> {
        FramePacer::with_source(None, |vsyncs, _| {
            let _ = self.vsyncs.set(vsyncs);
            Ok::<_, mln_style::error::Error>(FakeSource(Arc::clone(self)))
        })
        .unwrap()
    }

    /// Sends a refresh now when the pacer scheduled one, and says whether it
    /// did.
    fn refresh(&self) -> bool {
        {
            let mut scheduled = self.scheduled.lock();
            if *scheduled == 0 {
                return false;
            }
            *scheduled -= 1;
        }
        let refresh = self.refreshes.fetch_add(1, Ordering::SeqCst) + 1;
        self.vsyncs.get().unwrap().vsync(Duration::from_secs(1) + Duration::from_millis(16) * refresh as u32);
        true
    }

    /// Waits until the pacer schedules a refresh.
    fn wait_until_scheduled(&self) {
        let mut scheduled = self.scheduled.lock();
        while *scheduled == 0 {
            self.changed.wait(&mut scheduled);
        }
    }

    /// Waits until the pacer schedules a refresh, then sends it.
    fn refresh_when_scheduled(&self) {
        self.wait_until_scheduled();
        assert!(self.refresh());
    }

    /// Adds to `count` at each refresh that the pacer schedules from now on.
    fn count_schedules(&self, count: &Count) {
        *self.schedules.lock() = Some(count.clone());
    }

    fn scheduled(&self) -> u32 {
        *self.scheduled.lock()
    }
}

// MARK: - Sessions

/// An offscreen session without a redraw wake that has drawn its map, with
/// no frame result waiting, so that it has nothing new to draw.
fn settled_session(map: &Map) -> Session {
    let (session, attached) =
        Session::attach(map, RenderTarget::Offscreen { size: SIZE, device: None }, AttachOptions::default()).unwrap();
    result_of(attached).unwrap();
    // The redraw that the new session's map asks for comes before the
    // barrier, so the demand after answers it.
    wait(session.barrier());
    session.demand_frame(FrameDemand::new(DemandMode::Force, 9)).unwrap();
    wait(session.barrier());
    assert_eq!(tokens(&drain(&session)), [Some(9)]);
    session
}

fn drain(session: &Session) -> Vec<FrameResult> {
    session.drain_frame_results().unwrap()
}

fn tokens(results: &[FrameResult]) -> Vec<Option<u64>> {
    results.iter().map(|result| result.token).collect()
}

/// Waits until `session` has a frame that the pacer demanded and that shows
/// the map update `generation`, skipping the pacer's frames before it, and
/// runs `poll` each time it looks.
fn poll_for_paced_frame(session: &Session, generation: u64, mut poll: impl FnMut()) {
    until(&session.frame_wakes, || {
        poll();
        drain(session).iter().any(|result| {
            assert_eq!(result.token, Some(0), "only the pacer demands frames");
            result.disposition == FrameDisposition::Rendered && result.map_update_generation >= generation
        })
    });
}

#[test]
fn a_paced_session_draws_each_change_at_the_next_refresh() {
    let runtime = runtime();
    let map = map(&runtime);
    let display = Arc::new(FakeDisplay::default());
    let session = settled_session(&map);
    session.set_frame_pacer(Some(display.pacer())).unwrap();
    wait(session.barrier());
    assert_eq!(display.scheduled(), 0, "the session had nothing new to draw");

    for color in ["red", "blue"] {
        let generation = paint(&map, color);
        display.refresh_when_scheduled();
        wait(session.barrier());
        let results = drain(&session);
        assert_eq!(results.len(), 1, "{results:?}");
        assert_eq!((results[0].token, results[0].disposition), (Some(0), FrameDisposition::Rendered));
        assert!(results[0].map_update_generation >= generation);
    }
}

#[test]
fn a_new_pacer_draws_what_the_session_had_to_draw() {
    let runtime = runtime();
    let map = map(&runtime);
    let display = Arc::new(FakeDisplay::default());
    let session = settled_session(&map);
    let generation = paint(&map, "red");
    wait(session.barrier());
    session.set_frame_pacer(Some(display.pacer())).unwrap();
    assert_eq!(display.scheduled(), 1);
    assert!(display.refresh());
    poll_for_paced_frame(&session, generation, || {});
}

#[test]
fn a_demand_answers_what_the_session_had_to_draw() {
    let runtime = runtime();
    let map = map(&runtime);
    let display = Arc::new(FakeDisplay::default());
    let session = settled_session(&map);
    session.set_frame_pacer(Some(display.pacer())).unwrap();
    paint(&map, "red");
    display.wait_until_scheduled();
    session.demand_frame(FrameDemand::new(DemandMode::IfChanged, 5)).unwrap();
    wait(session.barrier());
    assert_eq!(tokens(&drain(&session)), [Some(5)]);
    // The host's demand answered the redraw, so the refresh demands nothing.
    assert!(display.refresh());
    wait(session.barrier());
    assert_eq!(tokens(&drain(&session)), []);
}

#[test]
fn a_refresh_that_an_earlier_pacer_asked_for_demands_nothing() {
    let runtime = runtime();
    let map = map(&runtime);
    let (first, second) = (Arc::new(FakeDisplay::default()), Arc::new(FakeDisplay::default()));
    let first_pacer = first.pacer();
    let session = settled_session(&map);
    session.set_frame_pacer(Some(Arc::clone(&first_pacer))).unwrap();
    let generation = paint(&map, "red");
    first.wait_until_scheduled();
    // The new pacer asks at once for what the session has to draw.
    session.set_frame_pacer(Some(second.pacer())).unwrap();
    assert_eq!(second.scheduled(), 1);
    assert!(first.refresh());
    wait(session.barrier());
    assert_eq!(tokens(&drain(&session)), []);
    assert!(second.refresh());
    poll_for_paced_frame(&session, generation, || {});
}

#[test]
fn one_pacer_serves_many_sessions_and_none_stops_one() {
    let runtime = runtime();
    let (stopped_map, paced_map) = (map(&runtime), map(&runtime));
    let display = Arc::new(FakeDisplay::default());
    let pacer = display.pacer();
    let (stopped, paced) = (settled_session(&stopped_map), settled_session(&paced_map));
    stopped.set_frame_pacer(Some(Arc::clone(&pacer))).unwrap();
    paced.set_frame_pacer(Some(Arc::clone(&pacer))).unwrap();
    let generations = [paint(&stopped_map, "red"), paint(&paced_map, "red")];
    wait(stopped.barrier());
    wait(paced.barrier());
    assert_eq!(display.scheduled(), 1);
    assert!(display.refresh());
    poll_for_paced_frame(&stopped, generations[0], || {});
    poll_for_paced_frame(&paced, generations[1], || {});

    stopped.set_frame_pacer(None).unwrap();
    wait(stopped.barrier());
    drain(&stopped);
    paint(&stopped_map, "blue");
    let generation = paint(&paced_map, "blue");
    // The first frames can leave a refresh scheduled, which goes out before
    // the paced session's next redraw reaches the pacer. That redraw then
    // schedules one of its own, which the test sends once it is scheduled.
    display.count_schedules(&paced.frame_wakes);
    poll_for_paced_frame(&paced, generation, || {
        display.refresh();
    });
    wait(stopped.barrier());
    assert_eq!(tokens(&drain(&stopped)), []);
}

#[test]
fn a_released_session_lets_go_of_its_pacer() {
    let runtime = runtime();
    let map = map(&runtime);
    let display = Arc::new(FakeDisplay::default());
    let session = settled_session(&map);
    session.set_frame_pacer(Some(display.pacer())).unwrap();
    assert!(!*display.dropped.lock());
    let copy = session.clone();
    wait(session.release());
    assert!(*display.dropped.lock());
    assert_eq!(copy.set_frame_pacer(None).unwrap_err().kind, ErrorKind::InvalidState);
}

#[test]
fn a_session_with_a_redraw_wake_takes_no_pacer() {
    let runtime = runtime();
    let map = map(&runtime);
    let options = AttachOptions { redraw_wake: Some(Arc::new(|| {})), ..AttachOptions::default() };
    let (session, attached) = map.attach(RenderTarget::Offscreen { size: SIZE, device: None }, options).unwrap();
    result_of(attached).unwrap();
    let pacer = Arc::new(FakeDisplay::default()).pacer();
    assert_eq!(session.set_frame_pacer(Some(pacer)).unwrap_err().kind, ErrorKind::InvalidState);
    assert_eq!(session.set_frame_pacer(None).unwrap_err().kind, ErrorKind::InvalidState);
}

/// The platform's display paces a session, where it has a pacer.
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "tvos", target_os = "android"))]
#[test]
fn the_platforms_display_paces_a_session() {
    if mln_runtime::testing::display_asleep() {
        eprintln!("skipped: the display is asleep, so it paces no frames");
        return;
    }
    let runtime = runtime();
    let map = map(&runtime);
    let session = settled_session(&map);
    session.set_frame_pacer(Some(FramePacer::new(Limit::new(30)).unwrap())).unwrap();
    poll_for_paced_frame(&session, paint(&map, "red"), || {});
    poll_for_paced_frame(&session, paint(&map, "blue"), || {});
}
