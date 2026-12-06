//! Work that waits for the GPU to finish what the renderer gave it.

use std::cell::Cell;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak as SyncWeak};

use mln_gfx::gpu::Gpu;
use parking_lot::Mutex;

use crate::log_target;

/// Where a layer queues work that waits for the GPU: what runs once the GPU
/// finished the work that the renderer gave it so far, or once the
/// renderer's graphics objects are lost, such as the freeing of what a
/// layer made with the commands a frame lent it ([`Lent`](super::Lent)).
///
/// A layer keeps a clone and pushes to it, typically as it drops, which is
/// when it leaves the renderer. The renderer runs what was pushed at the end
/// of its next update, after waiting for the GPU, or as it clears its data,
/// is torn down or loses its graphics objects.
#[derive(Clone)]
pub struct AfterGpu {
    local: Weak<Cell<Vec<(u64, Work)>>>,
    send: SyncWeak<Mutex<SendQueueState>>,
    next_seq: Arc<AtomicU64>,
}

/// Thread-safe counterpart to [`AfterGpu`] for queuing `Send` post-GPU work
/// from any thread.
#[derive(Clone)]
pub struct SendAfterGpu {
    send: SyncWeak<Mutex<SendQueueState>>,
    next_seq: Arc<AtomicU64>,
}

/// How the GPU's work that a piece of work after it waited for ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuEnd {
    /// The GPU finished it: what it used can go.
    Finished,
    /// The renderer's graphics objects are lost, or may be: what the work
    /// used is to be forgotten, not destroyed.
    Lost,
}

/// A piece of work after the GPU.
type Work = Box<dyn FnOnce(GpuEnd)>;
type SendWork = Box<dyn FnOnce(GpuEnd) + Send>;
type SequencedWork = (u64, Work);
type SequencedSendWork = (u64, SendWork);

struct PendingWork {
    local: Vec<SequencedWork>,
    send: Vec<SequencedSendWork>,
}

impl PendingWork {
    fn is_empty(&self) -> bool {
        self.local.is_empty() && self.send.is_empty()
    }
}

#[derive(Default)]
struct SendQueueState {
    work: Vec<SequencedSendWork>,
    closed: bool,
}

impl AfterGpu {
    /// Runs `work` once the GPU finished the renderer's work so far, or its
    /// graphics objects are lost, as its argument says; at once, as lost,
    /// once the renderer went.
    pub fn push(&self, work: impl FnOnce(GpuEnd) + 'static) {
        match self.local.upgrade() {
            Some(queue) => {
                let seq = self.next_seq.fetch_add(1, Ordering::AcqRel);
                let mut waiting = queue.take();
                waiting.push((seq, Box::new(work)));
                queue.set(waiting);
            }
            None => work(GpuEnd::Lost),
        }
    }

    /// Returns a `Send + Sync` handle that pushes to the same renderer queue
    /// from any thread.
    #[must_use]
    pub fn send_handle(&self) -> SendAfterGpu {
        SendAfterGpu { send: SyncWeak::clone(&self.send), next_seq: Arc::clone(&self.next_seq) }
    }
}

impl SendAfterGpu {
    /// Runs `work` once the GPU finished the renderer's work so far, or its
    /// graphics objects are lost, as its argument says; at once, as lost,
    /// once the renderer went.
    pub fn push(&self, work: impl FnOnce(GpuEnd) + Send + 'static) {
        if let Some(queue) = self.send.upgrade() {
            let mut state = queue.lock();
            if !state.closed {
                let seq = self.next_seq.fetch_add(1, Ordering::AcqRel);
                state.work.push((seq, Box::new(work)));
                return;
            }
        }
        work(GpuEnd::Lost);
    }
}

/// The work pushed to the [`AfterGpu`]s of a renderer and not run yet,
/// which runs as [`GpuEnd::Lost`] if the queue drops first.
pub(crate) struct AfterGpuQueue {
    work: Rc<Cell<Vec<(u64, Work)>>>,
    send_work: Arc<Mutex<SendQueueState>>,
    handle: AfterGpu,
}

fn run_merged(pending: PendingWork, end: GpuEnd) {
    let mut local_iter = pending.local.into_iter().peekable();
    let mut send_iter = pending.send.into_iter().peekable();
    loop {
        match (local_iter.peek(), send_iter.peek()) {
            (Some((l_seq, _)), Some((s_seq, _))) => {
                if l_seq <= s_seq {
                    if let Some((_, work)) = local_iter.next() {
                        work(end);
                    }
                } else if let Some((_, work)) = send_iter.next() {
                    work(end);
                }
            }
            (Some(_), None) => {
                for (_, work) in local_iter {
                    work(end);
                }
                break;
            }
            (None, Some(_)) => {
                for (_, work) in send_iter {
                    work(end);
                }
                break;
            }
            (None, None) => break,
        }
    }
}

impl AfterGpuQueue {
    pub(crate) fn new() -> Self {
        let work = Rc::default();
        let send_work = Arc::new(Mutex::new(SendQueueState::default()));
        let next_seq = Arc::new(AtomicU64::new(0));
        let handle = AfterGpu { local: Rc::downgrade(&work), send: Arc::downgrade(&send_work), next_seq };
        AfterGpuQueue { work, send_work, handle }
    }

    /// A handle that pushes to the queue.
    pub(crate) fn handle(&self) -> &AfterGpu {
        &self.handle
    }

    /// Takes the work that waits, in the order it was pushed. Work that it
    /// pushes as it runs waits for the next run.
    fn take(&self) -> PendingWork {
        let local = self.work.take();
        let send = core::mem::take(&mut self.send_work.lock().work);
        PendingWork { local, send }
    }

    /// Runs the work that waits, in the order it was pushed, once `gpu`
    /// finished what the renderer gave it, if any work waits.
    pub(crate) fn finish(&self, gpu: &mut dyn Gpu) {
        let pending = self.take();
        if pending.is_empty() {
            return;
        }
        if let Err(error) = gpu.flush(true) {
            tracing::error!(target: log_target::RENDER, error = %error, "Waiting for the GPU before the work after it failed");
        }
        run_merged(pending, GpuEnd::Finished);
    }

    /// Runs the work that waits, in the order it was pushed, as lost, and
    /// the work that it pushes.
    pub(crate) fn lose(&self) {
        loop {
            let pending = self.take();
            if pending.is_empty() {
                return;
            }
            run_merged(pending, GpuEnd::Lost);
        }
    }
}

impl Drop for AfterGpuQueue {
    fn drop(&mut self) {
        // Mark the cross-thread queue closed before draining so concurrent
        // `SendAfterGpu::push` calls run immediately as `Lost` instead of
        // enqueueing after the final drain.
        self.send_work.lock().closed = true;
        self.lose();
    }
}

#[cfg(test)]
#[expect(clippy::disallowed_types, reason = "single-threaded test harness")]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::Arc;

    use parking_lot::Mutex;

    use super::{AfterGpu, AfterGpuQueue, GpuEnd};

    type Ends = Rc<RefCell<Vec<(&'static str, GpuEnd)>>>;

    /// Pushes to `after` work that records its end as `name`'s in `ends`.
    fn record(after: &AfterGpu, ends: &Ends, name: &'static str) {
        let ends = Rc::clone(ends);
        after.push(move |end| ends.borrow_mut().push((name, end)));
    }

    #[test]
    fn work_runs_once_in_order_and_as_lost_once_the_queue_goes() {
        let ends = Ends::default();
        let queue = AfterGpuQueue::new();
        let after = queue.handle().clone();
        record(&after, &ends, "first");
        record(&after, &ends, "second");
        queue.lose();
        queue.lose();
        assert_eq!(ends.take(), [("first", GpuEnd::Lost), ("second", GpuEnd::Lost)]);

        record(&after, &ends, "waiting");
        drop(queue);
        record(&after, &ends, "late");
        assert_eq!(ends.take(), [("waiting", GpuEnd::Lost), ("late", GpuEnd::Lost)]);
    }

    #[test]
    fn send_and_local_pushes_preserve_single_enqueue_order() {
        let ends = Arc::new(Mutex::new(Vec::<(&'static str, GpuEnd)>::new()));
        let queue = AfterGpuQueue::new();
        let after = queue.handle().clone();
        let send_handle = after.send_handle();

        // 1. Cross-thread push first
        let worker_handle = send_handle.clone();
        let worker_ends = Arc::clone(&ends);
        std::thread::spawn(move || {
            worker_handle.push(move |end| worker_ends.lock().push(("send-1", end)));
        })
        .join()
        .unwrap();

        // 2. Local push second
        let local_ends = Arc::clone(&ends);
        after.push(move |end| local_ends.lock().push(("local-2", end)));

        // 3. Cross-thread push third
        let worker_handle = send_handle.clone();
        let worker_ends = Arc::clone(&ends);
        std::thread::spawn(move || {
            worker_handle.push(move |end| worker_ends.lock().push(("send-3", end)));
        })
        .join()
        .unwrap();

        // 4. Local push fourth
        let local_ends = Arc::clone(&ends);
        after.push(move |end| local_ends.lock().push(("local-4", end)));

        drop(queue);
        let late_ends = Arc::clone(&ends);
        send_handle.push(move |end| late_ends.lock().push(("late-send-5", end)));
        assert_eq!(
            *ends.lock(),
            [
                ("send-1", GpuEnd::Lost),
                ("local-2", GpuEnd::Lost),
                ("send-3", GpuEnd::Lost),
                ("local-4", GpuEnd::Lost),
                ("late-send-5", GpuEnd::Lost),
            ]
        );
    }
}
