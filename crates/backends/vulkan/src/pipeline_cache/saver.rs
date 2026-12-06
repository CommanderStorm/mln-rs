// A thread that runs each renderer's save of its pipeline cache once the
// renderer has made no new pipeline for a while, whether or not it draws
// again: a map that has settled draws nothing more. The render thread only
// schedules the save, and the thread serializes the cache and writes it.
//
// Each job has an ID: scheduling a job of an ID replaces the pending one and
// postpones it, and cancelling it waits for it if it is running, so that its
// renderer can destroy what the job reads.

use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex, MutexGuard};

use crate::log_target;

/// A save, which may run on the saver's thread.
pub(crate) type Job = Arc<dyn Fn() + Send + Sync>;

struct Entry {
    id: u64,
    job: Job,
    /// When the job runs next, if it is to.
    due: Option<Instant>,
    running: bool,
}

#[derive(Default)]
struct State {
    entries: Vec<Entry>,
    closed: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    /// Notified when an entry is scheduled, finishes running, or the saver
    /// closes.
    changed: Condvar,
}

/// The saver and its thread, which ends when it drops.
pub(crate) struct Saver {
    shared: Arc<Shared>,
}

impl Saver {
    /// A saver with a thread of its own, or `None` where the thread can't
    /// start.
    pub(crate) fn new() -> Option<Saver> {
        let shared = Arc::new(Shared::default());
        let thread_shared = Arc::clone(&shared);
        match std::thread::Builder::new()
            .name("mln-vulkan-pipeline-cache".to_owned())
            .spawn(move || run(&thread_shared))
        {
            Ok(_) => Some(Saver { shared }),
            Err(error) => {
                tracing::warn!(target: log_target::RENDER, %error, "no thread to save pipeline caches on");
                None
            }
        }
    }

    /// Runs `job` once `delay` passes without another schedule of `id`,
    /// in place of the job of `id` that is pending, if one is.
    pub(crate) fn schedule(&self, id: u64, delay: Duration, job: Job) {
        let due = Instant::now() + delay;
        let mut state = self.shared.state.lock();
        if let Some(entry) = state.entries.iter_mut().find(|entry| entry.id == id) {
            entry.job = job;
            entry.due = Some(due);
        } else {
            state.entries.push(Entry { id, job, due: Some(due), running: false });
        }
        self.shared.changed.notify_all();
    }

    /// Drops the job of `id`, after it finishes if it is running. Returns
    /// whether a job was pending, which then never runs.
    pub(crate) fn cancel(&self, id: u64) -> bool {
        let mut state = self.shared.state.lock();
        loop {
            let Some(index) = state.entries.iter().position(|entry| entry.id == id) else { return false };
            if state.entries[index].running {
                self.shared.changed.wait(&mut state);
                continue;
            }
            return state.entries.swap_remove(index).due.is_some();
        }
    }
}

impl Drop for Saver {
    fn drop(&mut self) {
        self.shared.state.lock().closed = true;
        self.shared.changed.notify_all();
    }
}

/// The saver's thread: runs each job that is due, and otherwise waits for
/// the next to be.
fn run(shared: &Shared) {
    let mut state = shared.state.lock();
    while !state.closed {
        let now = Instant::now();
        let due = state.entries.iter_mut().find(|entry| !entry.running && entry.due.is_some_and(|due| due <= now));
        if let Some(entry) = due {
            entry.running = true;
            entry.due = None;
            let (id, job) = (entry.id, Arc::clone(&entry.job));
            run_job(&mut state, &job);
            if let Some(index) = state.entries.iter().position(|entry| entry.id == id) {
                state.entries[index].running = false;
                // Done, unless it was scheduled again while it ran.
                if state.entries[index].due.is_none() {
                    state.entries.swap_remove(index);
                }
            }
            shared.changed.notify_all();
            continue;
        }
        match state.entries.iter().filter(|entry| !entry.running).filter_map(|entry| entry.due).min() {
            Some(next) => {
                shared.changed.wait_until(&mut state, next);
            }
            None => shared.changed.wait(&mut state),
        }
    }
}

/// Runs `job` without the lock. A job that panics is logged, and the saver
/// goes on.
fn run_job(state: &mut MutexGuard<'_, State>, job: &Job) {
    let finished = MutexGuard::unlocked(state, || std::panic::catch_unwind(AssertUnwindSafe(|| job())));
    if finished.is_err() {
        tracing::error!(target: log_target::RENDER, "saving a pipeline cache panicked");
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::mpsc;

    use super::*;

    /// Longer than any test runs: a job scheduled this late never runs in
    /// one.
    const NEVER: Duration = Duration::from_secs(3600);

    fn sender_job(sender: &mpsc::Sender<&'static str>, message: &'static str) -> Job {
        let sender = Mutex::new(sender.clone());
        Arc::new(move || {
            let _ = sender.lock().send(message);
        })
    }

    #[test]
    fn a_job_runs_once_its_delay_passes_without_another_schedule() {
        let saver = Saver::new().unwrap();
        let (sender, receiver) = mpsc::channel();
        saver.schedule(1, Duration::ZERO, sender_job(&sender, "saved"));
        assert_eq!(receiver.recv(), Ok("saved"));
        // It ran, so nothing is pending.
        assert!(!saver.cancel(1));
    }

    #[test]
    fn a_schedule_replaces_the_pending_job_of_its_id() {
        let saver = Saver::new().unwrap();
        let (sender, receiver) = mpsc::channel();
        saver.schedule(1, NEVER, sender_job(&sender, "first"));
        saver.schedule(2, NEVER, sender_job(&sender, "other"));
        saver.schedule(1, Duration::ZERO, sender_job(&sender, "second"));
        assert_eq!(receiver.recv(), Ok("second"));
        assert!(saver.cancel(2), "the other ID's job is still pending");
        drop(saver);
        drop(sender);
        assert_eq!(receiver.recv(), Err(mpsc::RecvError), "no other job ran");
    }

    #[test]
    fn a_cancelled_job_never_runs() {
        let saver = Saver::new().unwrap();
        let runs = Arc::new(AtomicU32::new(0));
        let counted = Arc::clone(&runs);
        saver.schedule(1, NEVER, Arc::new(move || _ = counted.fetch_add(1, Ordering::SeqCst)));
        assert!(saver.cancel(1));
        assert!(!saver.cancel(1));
        drop(saver);
        assert_eq!(runs.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_cancel_returns_once_the_running_job_finishes() {
        let saver = Saver::new().unwrap();
        let (started_sender, started) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let released = Mutex::new(released);
        let finished = Arc::new(AtomicU32::new(0));
        let job_finished = Arc::clone(&finished);
        saver.schedule(
            1,
            Duration::ZERO,
            Arc::new(move || {
                let _ = started_sender.send(());
                let _ = released.lock().recv();
                job_finished.store(1, Ordering::SeqCst);
            }),
        );
        started.recv().unwrap();
        std::thread::scope(|scope| {
            scope.spawn(move || release.send(()).unwrap());
            assert!(!saver.cancel(1), "the job ran rather than staying pending");
            assert_eq!(finished.load(Ordering::SeqCst), 1);
        });
    }

    #[test]
    fn the_saver_goes_on_after_a_job_panics() {
        let saver = Saver::new().unwrap();
        saver.schedule(1, Duration::ZERO, Arc::new(|| panic!("a failing save")));
        let (sender, receiver) = mpsc::channel();
        saver.schedule(2, Duration::ZERO, sender_job(&sender, "saved"));
        assert_eq!(receiver.recv(), Ok("saved"));
    }
}
