// Surface sessions that present to X11 windows: the frames they render,
// releasing the surface, and moving to another window. It needs an X server
// that the GPU can present to, so it is ignored by default: run
// `cargo test -p mln-rs-runtime --test integration surfaces_window:: -- --ignored` in a
// desktop session, or in a headless compositor such as
// `kwin_wayland --virtual --xwayland --exit-with-session <script>`. Xvfb has
// no DRI3, which Mesa's Vulkan drivers need to present.

#![cfg(target_os = "linux")]

use std::sync::Arc;

use mln_engine::map::MapMode;
use mln_runtime::{
    AttachOptions, DemandMode, Driver, DriverWork, FrameDemand, FrameDisposition, FrameResult, Map, MapOptions,
    RenderSession, RenderTarget, Runtime, Surface,
};
use mln_style::size::Size;
use winit::dpi::PhysicalSize;
use winit::event_loop::EventLoop;
use winit::platform::x11::EventLoopBuilderExtX11;
use winit::window::Window;

use crate::support::{Count, runtime, until, wait};

const STYLE: &str =
    r##"{"version":8,"sources":{},"layers":[{"id":"bg","type":"background","paint":{"background-color":"#00ff00"}}]}"##;

fn map(runtime: &Runtime) -> Map {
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
    wait(map.set_style_json(STYLE));
    map
}

/// A session, its driver work when the host drives it, and a count of its
/// frame and driver work wakes and of the completions that the test waits
/// for, which the test waits on.
struct Presenting {
    session: RenderSession,
    driver: Option<DriverWork>,
    wakes: Count,
}

impl Presenting {
    /// Waits until `done` holds, servicing the session meanwhile when the
    /// host drives it.
    fn until(&self, mut done: impl FnMut() -> bool) {
        until(&self.wakes, || {
            if let Some(driver) = &self.driver {
                driver.service().unwrap();
            }
            done()
        });
    }

    /// Demands a forced frame, and takes its result.
    fn frame(&self, token: u64) -> FrameResult {
        self.session.demand_frame(FrameDemand::new(DemandMode::Force, token)).unwrap();
        let mut results = Vec::new();
        self.until(|| {
            results.extend(self.session.drain_frame_results().unwrap());
            !results.is_empty()
        });
        assert_eq!(1, results.len(), "{results:?}");
        assert_eq!(Some(token), results[0].token);
        results.swap_remove(0)
    }

    /// Waits for a completion.
    fn done<T: Send + 'static>(&self, completion: mln_runtime::Completion<T>) -> T {
        let (sender, receiver) = std::sync::mpsc::channel();
        let wakes = self.wakes.clone();
        completion.on_complete(move |result| {
            let _ = sender.send(result);
            wakes.add();
        });
        let mut result = None;
        self.until(|| {
            result = result.take().or_else(|| receiver.try_recv().ok());
            result.is_some()
        });
        result.unwrap().unwrap()
    }
}

/// Renders to `first`, releases the surface, then moves to `second`.
fn present(map: &Map, driver_kind: Driver, first: &Arc<Window>, second: &Arc<Window>) {
    let target =
        RenderTarget::Surface { size: Size::new(64, 48), surface: Surface::window(Arc::clone(first)), device: None };
    let wakes = Count::default();
    let options = AttachOptions {
        driver: driver_kind,
        frame_wake: Some(wakes.wake()),
        driver_work_wake: Some(wakes.wake()),
        ..Default::default()
    };
    let (session, attached) = map.attach(target, options).unwrap();
    let driver = (driver_kind == Driver::CallerThread).then(|| session.take_driver_work().unwrap());
    let host = Presenting { session, driver, wakes };
    let session = &host.session;
    host.done(attached);
    assert!(session.capabilities().unwrap().presentation);
    assert!(session.snapshot().unwrap().has_target);

    let shown = host.frame(1);
    assert_eq!(FrameDisposition::Rendered, shown.disposition);
    assert_eq!(Size::new(64, 48), shown.view.unwrap().extent.size);

    host.done(session.release_target().unwrap());
    assert!(!session.snapshot().unwrap().has_target);
    assert_eq!(FrameDisposition::TargetNotReady, host.frame(2).disposition);

    host.done(session.set_surface(Size::new(80, 40), Surface::window(Arc::clone(second))).unwrap());
    let snapshot = session.snapshot().unwrap();
    assert!(snapshot.has_target);
    assert_eq!(Size::new(80, 40), snapshot.extent.size);
    let moved = host.frame(3);
    assert_eq!(FrameDisposition::Rendered, moved.disposition);
    assert_eq!(Size::new(80, 40), moved.view.unwrap().extent.size);

    host.done(session.release().unwrap());
}

#[test]
#[ignore = "needs an X server"]
fn surface_sessions_present_release_and_move_between_windows() {
    let event_loop = EventLoop::builder().with_x11().with_any_thread(true).build().unwrap();
    let window = |width, height| {
        #[expect(deprecated, reason = "the test runs no event loop to create windows from")]
        let window = event_loop
            .create_window(Window::default_attributes().with_inner_size(PhysicalSize::new(width, height)))
            .unwrap();
        Arc::new(window)
    };
    let first = window(64, 48);
    let second = window(80, 40);
    let runtime = runtime();
    let map = map(&runtime);
    present(&map, Driver::CoreWorker, &first, &second);
    present(&map, Driver::CallerThread, &first, &second);
}
