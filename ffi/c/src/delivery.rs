//! `delivery.h`: queues that hold callback calls until the host dispatches
//! them on a thread it chooses.
//!
//! Calls run in push order. A queue wakes its host when it goes from empty to
//! nonempty, and a dispatch takes every call queued by then, so a host that
//! dispatches after each wake misses none. Registrations hold their queue, so
//! a released queue lives on, closed, until the last of them goes; it refuses
//! their calls, and reports the user data that it leaves unreleased to its
//! `release_abandoned_user_data`.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use mln_style::error::ErrorKind;
use mln_style::hash::HashMap;
use parking_lot::Mutex;

use crate::callback::{UserData, Wake};
use crate::error::Error;
use crate::generated::types::{
    mln_delivery_queue, mln_delivery_queue_options, mln_diagnostic, mln_status, mln_user_data_release, mln_wake,
};
use crate::handles::{self, HandleKind, HandleTable};
use crate::{abi, process_exit};

/// One queued call. Dropping it without running it drops what it owns.
pub(crate) struct Call {
    run: Box<dyn FnOnce() + Send>,
    /// For a registration's last call, which owns its user data: what the
    /// queue reports abandoned if the call never runs.
    abandons: Option<UserData>,
}

impl Call {
    pub(crate) fn new(run: impl FnOnce() + Send + 'static) -> Self {
        Self { run: Box::new(run), abandons: None }
    }
}

/// A registration's claim on its queue's abandon hook, from before the
/// registration is accepted until its last call is queued
/// ([`Queue::push_last`]). Dropping it withdraws the claim, as a rejected
/// registration must.
pub(crate) struct Hold {
    queue: Arc<Queue>,
    id: Option<u64>,
}

impl Drop for Hold {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            self.queue.state.lock().held.remove(&id);
        }
    }
}

pub(crate) struct Queue {
    state: Mutex<State>,
    abandon: mln_user_data_release,
    // Set while a dispatch runs calls. A dispatch that finds one running sets
    // `dispatch_requested`, which makes the running one take the calls again.
    dispatching: AtomicBool,
    dispatch_requested: AtomicBool,
}

#[derive(Default)]
struct State {
    pending: VecDeque<Call>,
    /// The calls that the running dispatch took and hasn't run yet, which a
    /// release from inside one of them abandons.
    running: VecDeque<Call>,
    held: HashMap<u64, UserData>,
    next_hold: u64,
    closed: bool,
    wake: Option<Arc<Wake>>,
}

impl Queue {
    fn new(wake: Option<Arc<Wake>>, abandon: mln_user_data_release) -> Self {
        Self {
            state: Mutex::new(State { wake, ..State::default() }),
            abandon,
            dispatching: AtomicBool::new(false),
            dispatch_requested: AtomicBool::new(false),
        }
    }

    /// Holds `user_data` for the abandon hook, if the queue has one. Fails
    /// when the queue was released, which then can't report the user data,
    /// so the call that names the queue fails and leaves it with the caller.
    pub(crate) fn hold(self: &Arc<Self>, user_data: UserData) -> Result<Option<Hold>, Error> {
        let mut state = self.state.lock();
        if state.closed {
            return Err(Error::invalid_state("the delivery queue was released"));
        }
        if self.abandon.is_none() {
            return Ok(None);
        }
        let id = state.next_hold;
        state.next_hold += 1;
        state.held.insert(id, user_data);
        drop(state);
        Ok(Some(Hold { queue: Arc::clone(self), id: Some(id) }))
    }

    /// Queues a call, or gives it back when the queue is released.
    pub(crate) fn push(&self, call: Call) -> Result<(), Call> {
        self.append(call, None)
    }

    /// Queues a registration's last call and settles its hold, as one step
    /// against a release.
    pub(crate) fn push_last(&self, call: Call, hold: Option<Hold>) -> Result<(), Call> {
        let settled = hold.and_then(|mut hold| {
            debug_assert!(core::ptr::eq(&raw const *hold.queue, self), "a hold settles on its own queue");
            hold.id.take()
        });
        self.append(call, settled)
    }

    fn append(&self, mut call: Call, settled: Option<u64>) -> Result<(), Call> {
        let wake = {
            let mut state = self.state.lock();
            // A released queue already reported the settled hold.
            if state.closed {
                return Err(call);
            }
            if let Some(id) = settled {
                call.abandons = state.held.remove(&id);
            }
            let was_empty = state.pending.is_empty();
            state.pending.push_back(call);
            // The clone keeps the wake alive across the call, even when the
            // host releases the queue from inside it.
            if was_empty { state.wake.clone() } else { None }
        };
        if let Some(wake) = wake {
            wake.notify();
        }
        Ok(())
    }

    /// Runs the queued calls on this thread, in push order. Returns false
    /// when another dispatch is running, which then runs them instead.
    pub(crate) fn dispatch(&self) -> bool {
        self.dispatch_requested.store(true, Ordering::Release);
        let mut acquired = false;
        while !self.dispatching.swap(true, Ordering::AcqRel) {
            acquired = true;
            while self.dispatch_requested.swap(false, Ordering::AcqRel) {
                self.run_calls();
            }
            // A swap rather than a store, so that a dispatch that saw this one
            // running has its request visible to the check after it.
            self.dispatching.swap(false, Ordering::AcqRel);
            if !self.dispatch_requested.load(Ordering::Acquire) {
                break;
            }
        }
        acquired
    }

    /// Runs the queued calls, until the process begins to exit.
    fn run_calls(&self) {
        {
            let mut state = self.state.lock();
            if state.closed || process_exit::exiting() {
                return;
            }
            let State { pending, running, .. } = &mut *state;
            running.append(pending);
        }
        loop {
            let call = {
                let mut state = self.state.lock();
                if state.closed || process_exit::exiting() {
                    return;
                }
                match state.running.pop_front() {
                    Some(call) => call,
                    None => return,
                }
            };
            (call.run)();
        }
    }

    /// Refuses later calls, turns the wake off, drops the queued calls, and
    /// reports the user data of the held registrations and of the abandoned
    /// last calls.
    fn close(&self) {
        let (running, pending, held, wake) = {
            let mut state = self.state.lock();
            state.closed = true;
            (
                core::mem::take(&mut state.running),
                core::mem::take(&mut state.pending),
                core::mem::take(&mut state.held),
                state.wake.take(),
            )
        };
        if let Some(wake) = wake {
            wake.close();
            // This releases the wake's user data, or the push whose notify
            // still holds the wake does when it returns.
            drop(wake);
        }
        let mut abandoned: Vec<UserData> = Vec::new();
        for call in running.into_iter().chain(pending) {
            abandoned.extend(call.abandons);
            drop(call.run);
        }
        abandoned.extend(held.into_values());
        if let Some(abandon) = self.abandon
            && !process_exit::exiting()
        {
            for user_data in abandoned {
                // SAFETY: the host's abandon hook, with the user data of a
                // registration whose release will never run.
                unsafe { abandon(user_data.get()) };
            }
        }
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        self.close();
    }
}

static QUEUES: HandleTable<Queue> = HandleTable::new(HandleKind::DeliveryQueue);

/// The queue that a registration's `queue` member names.
pub(crate) fn resolve(queue: mln_delivery_queue) -> Result<Arc<Queue>, Error> {
    QUEUES.get(queue)
}

/// `mln_delivery_queue_create()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_delivery_queue_create(
    options: *const mln_delivery_queue_options,
    out_queue: *mut mln_delivery_queue,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        let options = if options.is_null() {
            mln_delivery_queue_options {
                size: size_of::<mln_delivery_queue_options>() as u32,
                wake: mln_wake {
                    callback: None,
                    user_data: core::ptr::null_mut(),
                    release_user_data: None,
                    queue: handles::NULL,
                },
                release_abandoned_user_data: None,
            }
        } else {
            // SAFETY: the caller's contract.
            unsafe { abi::read_sized(options) }?
        };
        if options.wake.queue != handles::NULL {
            return Err(Error::invalid_argument("a delivery queue's own wake must not name a queue"));
        }
        let wake = Arc::new(Wake::new(&options.wake)?);
        // SAFETY: the caller's contract.
        let out_queue = unsafe { handles::out_handle(out_queue, "out_queue") }?;
        let queue = Arc::new(Queue::new(Some(Arc::clone(&wake)), options.release_abandoned_user_data));
        *out_queue = QUEUES.insert(queue)?;
        wake.accept();
        Ok(())
    })
}

/// `mln_delivery_queue_release()`.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn mln_delivery_queue_release(queue: mln_delivery_queue) {
    crate::export::catch_and_log(|| drop(release(queue)));
}

/// Releases `queue`, as `mln_delivery_queue_release()` does.
pub(crate) fn release(queue: mln_delivery_queue) -> Result<(), Error> {
    QUEUES.remove(queue)?.close();
    Ok(())
}

/// `mln_delivery_queue_dispatch()`.
///
/// # Safety
///
/// `out_diagnostic` is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_delivery_queue_dispatch(
    queue: mln_delivery_queue,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        if QUEUES.get(queue)?.dispatch() {
            Ok(())
        } else {
            Err(Error::new(ErrorKind::Busy, "the delivery queue is already dispatching"))
        }
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use core::ffi::c_void;
    use std::sync::atomic::AtomicUsize;

    use super::*;
    use crate::generated::types::MLN_STATUS_OK;

    /// What a test's callbacks did, as a string of a tag and a kind per call.
    #[derive(Clone)]
    pub(crate) struct Log(Arc<Mutex<String>>);

    struct Entry {
        log: Log,
        tag: char,
    }

    impl Log {
        pub(crate) fn new() -> Self {
            Self(Arc::default())
        }

        /// User data that names this log and `tag`. Leaked, as the calls
        /// that take it may outlive a failing test.
        pub(crate) fn user_data(&self, tag: char) -> UserData {
            UserData::new(self.pointer(tag))
        }

        pub(crate) fn pointer(&self, tag: char) -> *mut c_void {
            Box::into_raw(Box::new(Entry { log: self.clone(), tag })).cast()
        }

        pub(crate) fn take(&self) -> String {
            core::mem::take(&mut *self.0.lock())
        }

        pub(crate) fn record(user_data: UserData, kind: char) {
            // SAFETY: every test's user data is an `Entry` from `pointer`.
            let entry = unsafe { &*user_data.get().cast::<Entry>() };
            let mut log = entry.log.0.lock();
            log.push(entry.tag);
            log.push(kind);
        }

        pub(crate) unsafe extern "C" fn release(user_data: *mut c_void) {
            Self::record(UserData::new(user_data), 'r');
        }

        pub(crate) unsafe extern "C" fn abandon(user_data: *mut c_void) {
            Self::record(UserData::new(user_data), 'a');
        }

        pub(crate) unsafe extern "C" fn wake(user_data: *mut c_void) {
            Self::record(UserData::new(user_data), 'w');
        }
    }

    /// A queue without a wake.
    pub(crate) fn queue() -> mln_delivery_queue {
        let mut queue = 0;
        // SAFETY: null options, a local out-handle and a null diagnostic.
        let status = unsafe { mln_delivery_queue_create(core::ptr::null(), &raw mut queue, core::ptr::null_mut()) };
        assert_eq!(status, MLN_STATUS_OK);
        queue
    }

    /// A queue whose wake counts, with `abandon` as its abandon hook.
    pub(crate) fn queue_with_abandon(abandon: mln_user_data_release) -> (mln_delivery_queue, &'static AtomicUsize) {
        unsafe extern "C" fn count(user_data: *mut c_void) {
            // SAFETY: the counter that `queue_with_abandon` leaked.
            unsafe { &*user_data.cast::<AtomicUsize>() }.fetch_add(1, Ordering::SeqCst);
        }
        let wakes: &'static AtomicUsize = Box::leak(Box::default());
        let options = mln_delivery_queue_options {
            size: size_of::<mln_delivery_queue_options>() as u32,
            wake: mln_wake {
                callback: Some(count),
                user_data: core::ptr::from_ref(wakes).cast_mut().cast(),
                release_user_data: None,
                queue: 0,
            },
            release_abandoned_user_data: abandon,
        };
        let mut queue = 0;
        // SAFETY: local options and out-handle, and a null diagnostic.
        let status = unsafe { mln_delivery_queue_create(&raw const options, &raw mut queue, core::ptr::null_mut()) };
        assert_eq!(status, MLN_STATUS_OK);
        (queue, wakes)
    }

    fn dispatch(queue: mln_delivery_queue) -> mln_status {
        // SAFETY: a null diagnostic.
        unsafe { mln_delivery_queue_dispatch(queue, core::ptr::null_mut()) }
    }

    fn push(queue: mln_delivery_queue, call: impl FnOnce() + Send + 'static) {
        assert!(resolve(queue).unwrap().push(Call::new(call)).is_ok());
    }

    #[test]
    fn callbacks_may_call_the_library_without_deadlocking() {
        let log = Log::new();
        let (queue, _) = queue_with_abandon(Some(Log::abandon));
        let other = tests::queue();
        let tag = log.user_data('c');
        push(queue, move || {
            // Push to, dispatch and release queues from inside a call.
            push(queue, move || Log::record(tag, 'n'));
            push(other, move || Log::record(tag, 'o'));
            assert_eq!(dispatch(other), MLN_STATUS_OK);
            mln_delivery_queue_release(other);
            let _ = tests::queue();
            Log::record(tag, 'c');
        });
        assert_eq!(dispatch(queue), MLN_STATUS_OK);
        assert_eq!(log.take(), "cocc");
        // A call queued during a dispatch waits for the next one.
        assert_eq!(dispatch(queue), MLN_STATUS_OK);
        assert_eq!(log.take(), "cn");
        mln_delivery_queue_release(queue);
    }
}
