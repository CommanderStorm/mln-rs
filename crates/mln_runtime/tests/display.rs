//! A continuous map that a test draws as a display does: a frame each time
//! the map has something new to draw, on a frame clock that the test holds
//! from the map's first frame on.
//! The clock moves on by one frame's time after each frame that animates,
//! so fades and transitions take as many frames on every machine, and the
//! test waits only on the map's wakes and events.

use std::cell::Cell;

use mln_engine::map::{MapEvent, MapMode, RenderFrameStatus};
use mln_runtime::{DemandMode, FrameDisposition, FrameResult, RuntimeEvent, RuntimeEventKind};

use crate::support::still::{FRAME, StillMap, StillOptions};
use crate::support::until;

/// Whether `event` reports that the map went idle.
pub(crate) fn is_idle(event: &RuntimeEvent) -> bool {
    matches!(event.kind, RuntimeEventKind::Map(MapEvent::Idle))
}

/// A [`StillMap`] of a continuous map whose frame clock is held.
pub(crate) struct Display {
    still: StillMap,
    /// The calls of the redraw wake that a frame demanded since drew.
    redraws_drawn: Cell<usize>,
}

impl std::ops::Deref for Display {
    type Target = StillMap;

    fn deref(&self) -> &StillMap {
        &self.still
    }
}

impl Display {
    /// A continuous map as `options` say, whatever their mode.
    pub(crate) fn new(options: StillOptions) -> Display {
        Display::held(StillMap::new(StillOptions { mode: MapMode::Continuous, ..options }))
    }

    /// `map`, a continuous map of `runtime`, drawn into `target`, with the
    /// runtime's events from now on recorded.
    #[cfg(all(feature = "webgpu", not(target_family = "wasm")))]
    pub(crate) fn of(
        runtime: crate::support::TestRuntime,
        map: mln_runtime::Map,
        target: mln_runtime::RenderTarget,
    ) -> Display {
        Display::held(StillMap::of(runtime, map, target))
    }

    /// Draws the map's first frame on its held clock.
    fn held(still: StillMap) -> Display {
        let display = Display { still, redraws_drawn: Cell::new(0) };
        display.frame(DemandMode::Force);
        display
    }

    /// Demands a frame in `mode`, and waits for its result. For a frame
    /// that rendered, also waits for the status that the map reported for
    /// it.
    pub(crate) fn frame(&self, mode: DemandMode) -> (FrameResult, Option<RenderFrameStatus>) {
        // The demand draws what the redraw wakes before it told of.
        self.redraws_drawn.set(self.redraws.get());
        let result = self.frame_with(mode);
        let status = (result.disposition == FrameDisposition::Rendered).then(|| self.frame_status(&result));
        (result, status)
    }

    /// Waits for an event from the `since`th on that `wanted` takes.
    pub(crate) fn wait_for_event<T>(&self, since: usize, mut wanted: impl FnMut(&RuntimeEvent) -> Option<T>) -> T {
        let mut found = None;
        self.events.wait_until(|events| {
            found = events.get(since..).and_then(|events| events.iter().find_map(&mut wanted));
            found.is_some()
        });
        found.expect("the wait ends with the event")
    }

    /// Draws each frame that the map asks for, as a display does, until
    /// `done` accepts the status of one, or `stop` accepts the events from
    /// the `since`th on while the map asks for no frame. Returns the statuses
    /// of the frames that rendered.
    #[track_caller]
    pub(crate) fn frames_until(
        &self,
        since: usize,
        mut stop: impl FnMut(&[RuntimeEvent]) -> bool,
        mut done: impl FnMut(&RenderFrameStatus) -> bool,
    ) -> Vec<RenderFrameStatus> {
        let mut statuses = Vec::new();
        loop {
            let mut redraw = false;
            until(&self.signals, || {
                redraw = self.redraws.get() > self.redraws_drawn.get();
                redraw || stop(&self.events.events()[since..])
            });
            if !redraw {
                return statuses;
            }
            let Some(status) = self.frame(DemandMode::IfChanged).1 else { continue };
            let (finished, animating) = (done(&status), status.needs_repaint);
            statuses.push(status);
            if finished {
                return statuses;
            }
            if animating {
                self.advance(FRAME);
            }
        }
    }

    /// Draws the frames that the map asks for until it goes idle. Returns
    /// the statuses of the frames that rendered.
    ///
    /// A frame can show everything loaded with nothing left to animate
    /// while the map still works on a change in the background, such as
    /// new GeoJSON data: only the map's `Idle` says that no frame follows.
    #[track_caller]
    pub(crate) fn settle(&self) -> Vec<RenderFrameStatus> {
        self.settle_since(self.event_count())
    }

    /// [`settle`](Self::settle), once the map went idle after its `since`th
    /// event.
    #[track_caller]
    pub(crate) fn settle_since(&self, since: usize) -> Vec<RenderFrameStatus> {
        self.frames_until(since, |events| events.iter().any(is_idle), |_| false)
    }

    /// The number of events so far.
    pub(crate) fn event_count(&self) -> usize {
        self.events.events().len()
    }
}
