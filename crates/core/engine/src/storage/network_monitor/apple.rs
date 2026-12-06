//! Apple (`macOS`, `iOS`, `tvOS`, `visionOS`) network reachability via
//! `Network.framework`'s `nw_path_monitor`.

#![expect(unsafe_code, reason = "Network.framework and libdispatch are the FFI here")]

use std::ffi::{c_char, c_int, c_void};
use std::ptr::{NonNull, null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use block2::RcBlock;
use parking_lot::{Condvar, Mutex};

use crate::exec::panic;
use crate::log_target;
use crate::storage::network_monitor::{MonitorCallback, PlatformMonitor};
use crate::storage::network_status::Status;

/// `nw_path_status_unsatisfied` from `<Network/path.h>`.
///
/// `nw_path_status_satisfied` (1) and `nw_path_status_satisfiable` (3) both map
/// to [`Status::Online`]: a satisfiable path can connect on demand (for example,
/// cellular or VPN-on-demand) once a request is issued.
const NW_PATH_STATUS_UNSATISFIED: c_int = 2;

const QUEUE_LABEL: &[u8] = b"org.maplibre.mln-rs.network-monitor\0";

#[link(name = "Network", kind = "framework")]
unsafe extern "C" {
    fn nw_path_monitor_create() -> *mut c_void;
    fn nw_path_monitor_set_queue(monitor: *mut c_void, queue: *mut c_void);
    fn nw_path_monitor_set_update_handler(monitor: *mut c_void, handler: *const c_void);
    fn nw_path_monitor_set_cancel_handler(monitor: *mut c_void, handler: *const c_void);
    fn nw_path_monitor_start(monitor: *mut c_void);
    fn nw_path_monitor_cancel(monitor: *mut c_void);
    fn nw_path_get_status(path: *mut c_void) -> c_int;
    fn nw_release(object: *mut c_void);
}

unsafe extern "C" {
    fn dispatch_queue_create(label: *const c_char, attr: *const c_void) -> *mut c_void;
    fn dispatch_sync_f(queue: *mut c_void, context: *mut c_void, work: unsafe extern "C" fn(*mut c_void));
    fn dispatch_release(object: *mut c_void);
}

unsafe extern "C" fn drain_noop(_context: *mut c_void) {}

struct CancelSignal {
    cancelled: Mutex<bool>,
    condvar: Condvar,
}

impl CancelSignal {
    fn new() -> Self {
        Self { cancelled: Mutex::new(false), condvar: Condvar::new() }
    }

    fn signal(&self) {
        *self.cancelled.lock() = true;
        self.condvar.notify_all();
    }

    fn wait(&self) {
        let mut done = self.cancelled.lock();
        while !*done {
            self.condvar.wait(&mut done);
        }
    }
}

struct AppleMonitor {
    monitor: NonNull<c_void>,
    queue: NonNull<c_void>,
    cancel_signal: Arc<CancelSignal>,
    _update_block: RcBlock<dyn Fn(*mut c_void)>,
    _cancel_block: RcBlock<dyn Fn()>,
}

// SAFETY: `nw_path_monitor_t` and `dispatch_queue_t` are thread-safe Apple OS
// objects, and `Drop` cancels and drains the serial queue before releasing them.
unsafe impl Send for AppleMonitor {}
// SAFETY: `AppleMonitor` exposes no `&self` operations; all interaction happens
// on creation and `Drop` (`&mut self`).
unsafe impl Sync for AppleMonitor {}

impl PlatformMonitor for AppleMonitor {}

impl Drop for AppleMonitor {
    fn drop(&mut self) {
        // SAFETY: `monitor` and `queue` are live objects owned by this monitor.
        // Cancelling triggers the cancel handler after the last update handler
        // has finished, and `dispatch_sync_f` drains the serial queue so the
        // cancel handler itself has returned before releasing anything.
        unsafe {
            nw_path_monitor_cancel(self.monitor.as_ptr());
        }
        self.cancel_signal.wait();
        // SAFETY: `queue` is a live serial dispatch queue not currently executing
        // on this thread (Drop never runs inside an nw_path_monitor callback).
        unsafe {
            dispatch_sync_f(self.queue.as_ptr(), null_mut(), drain_noop);
            nw_release(self.monitor.as_ptr());
            dispatch_release(self.queue.as_ptr());
        }
    }
}

pub(super) fn start(callback: MonitorCallback) -> Option<Box<dyn PlatformMonitor>> {
    // SAFETY: creates a monitor covering all interface types.
    let Some(monitor) = NonNull::new(unsafe { nw_path_monitor_create() }) else {
        tracing::warn!(target: log_target::GENERAL, "Could not create nw_path_monitor");
        return None;
    };
    // SAFETY: `QUEUE_LABEL` is NUL-terminated; null attr selects a serial queue.
    let Some(queue) = NonNull::new(unsafe { dispatch_queue_create(QUEUE_LABEL.as_ptr().cast(), null()) }) else {
        // SAFETY: `monitor` was just created and not started.
        unsafe { nw_release(monitor.as_ptr()) };
        tracing::warn!(target: log_target::GENERAL, "Could not create network monitor dispatch queue");
        return None;
    };

    let cancel_signal = Arc::new(CancelSignal::new());
    let seen_initial = Arc::new(AtomicBool::new(false));
    let update_block = RcBlock::new(move |path: *mut c_void| {
        if let Err(message) = panic::catch(|| {
            if path.is_null() {
                return;
            }
            // SAFETY: `path` is a valid `nw_path_t` borrowed for this callback.
            let raw_status = unsafe { nw_path_get_status(path) };
            let status = if raw_status == NW_PATH_STATUS_UNSATISFIED { Status::Offline } else { Status::Online };
            let path_changed = seen_initial.swap(true, Ordering::AcqRel);
            callback(status, path_changed);
        }) {
            tracing::error!(target: log_target::GENERAL, error = %message, "Network monitor callback panicked");
        }
    });

    let signal_for_cancel = Arc::clone(&cancel_signal);
    let cancel_block = RcBlock::new(move || {
        if let Err(message) = panic::catch(|| {
            signal_for_cancel.signal();
        }) {
            tracing::error!(target: log_target::GENERAL, error = %message, "Network monitor cancel callback panicked");
        }
    });

    // SAFETY: `monitor` and `queue` are valid; `RcBlock::as_ptr` returns valid
    // Objective-C block pointers that `nw_path_monitor` copies internally.
    unsafe {
        nw_path_monitor_set_queue(monitor.as_ptr(), queue.as_ptr());
        nw_path_monitor_set_update_handler(monitor.as_ptr(), RcBlock::as_ptr(&update_block).cast());
        nw_path_monitor_set_cancel_handler(monitor.as_ptr(), RcBlock::as_ptr(&cancel_block).cast());
        nw_path_monitor_start(monitor.as_ptr());
    }

    Some(Box::new(AppleMonitor {
        monitor,
        queue,
        cancel_signal,
        _update_block: update_block,
        _cancel_block: cancel_block,
    }))
}
