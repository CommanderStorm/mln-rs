//! `OpenHarmony` (`target_env = "ohos"`) network reachability via the NDK
//! `NetConnection` API (`libnet_connection.so`).
//!
//! `OH_NetConn_RegisterDefaultNetConnCallback` rejects duplicate registrations
//! of the same callback functions (`2101008`) and carries no user-data pointer,
//! so this module keeps a single shared NDK registration multiplexed across all
//! active [`OhosMonitor`] instances.

#![expect(unsafe_code, reason = "OpenHarmony NetConnection NDK is the FFI here")]

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::Mutex;

use crate::exec::panic;
use crate::log_target;
use crate::storage::network_monitor::{MonitorCallback, PlatformMonitor};
use crate::storage::network_status::Status;

const NETCONN_SUCCESS: i32 = 0;

#[repr(C)]
struct NetConnNetHandle {
    net_id: i32,
}

#[repr(C)]
struct NetConnNetConnCallback {
    on_network_available: Option<unsafe extern "C" fn(*mut NetConnNetHandle)>,
    on_net_capabilities_change: Option<unsafe extern "C" fn(*mut NetConnNetHandle, *mut c_void)>,
    on_connection_properties: Option<unsafe extern "C" fn(*mut NetConnNetHandle, *mut c_void)>,
    on_net_lost: Option<unsafe extern "C" fn(*mut NetConnNetHandle)>,
    on_net_unavailable: Option<unsafe extern "C" fn()>,
    on_net_block_status_change: Option<unsafe extern "C" fn(*mut NetConnNetHandle, bool)>,
}

#[link(name = "net_connection")]
unsafe extern "C" {
    fn OH_NetConn_HasDefaultNet(has_default_net: *mut i32) -> i32;
    fn OH_NetConn_GetDefaultNet(net_handle: *mut NetConnNetHandle) -> i32;
    fn OH_NetConn_RegisterDefaultNetConnCallback(callback: *mut NetConnNetConnCallback, callback_id: *mut u32) -> i32;
    fn OH_NetConn_UnregisterNetConnCallback(callback_id: u32) -> i32;
}

struct Listener {
    has_async_event: Mutex<bool>,
    callback: MonitorCallback,
}

struct SharedState {
    callback_id: Option<u32>,
    current_net_id: Option<i32>,
    listeners: BTreeMap<u64, Arc<Listener>>,
}

static LIFECYCLE: Mutex<()> = Mutex::new(());
static SHARED: Mutex<SharedState> =
    Mutex::new(SharedState { callback_id: None, current_net_id: None, listeners: BTreeMap::new() });
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

unsafe extern "C" fn on_network_available(net_handle: *mut NetConnNetHandle) {
    if let Err(message) = panic::catch(|| {
        // SAFETY: `net_handle` is a borrowed pointer from NetConnection if non-null.
        let net_id = if net_handle.is_null() { None } else { Some(unsafe { (*net_handle).net_id }) };
        let (listeners, changed) = {
            let mut shared = SHARED.lock();
            let changed = net_id.is_some() && shared.current_net_id != net_id;
            shared.current_net_id = net_id.or(shared.current_net_id);
            (shared.listeners.values().cloned().collect::<Vec<_>>(), changed)
        };
        for listener in listeners {
            let mut has_async = listener.has_async_event.lock();
            *has_async = true;
            (listener.callback)(Status::Online, changed);
        }
    }) {
        tracing::error!(target: log_target::GENERAL, error = %message, "OHOS onNetworkAvailable callback panicked");
    }
}

unsafe extern "C" fn on_net_lost(net_handle: *mut NetConnNetHandle) {
    if let Err(message) = panic::catch(|| {
        // SAFETY: `net_handle` is a borrowed pointer from NetConnection if non-null.
        let lost_id = if net_handle.is_null() { None } else { Some(unsafe { (*net_handle).net_id }) };
        let listeners = {
            let mut shared = SHARED.lock();
            if let (Some(current), Some(lost)) = (shared.current_net_id, lost_id)
                && current != lost
            {
                return;
            }
            shared.current_net_id = None;
            shared.listeners.values().cloned().collect::<Vec<_>>()
        };
        for listener in listeners {
            let mut has_async = listener.has_async_event.lock();
            *has_async = true;
            (listener.callback)(Status::Offline, true);
        }
    }) {
        tracing::error!(target: log_target::GENERAL, error = %message, "OHOS onNetLost callback panicked");
    }
}

unsafe extern "C" fn noop_capabilities(_net: *mut NetConnNetHandle, _caps: *mut c_void) {}
unsafe extern "C" fn noop_properties(_net: *mut NetConnNetHandle, _props: *mut c_void) {}
unsafe extern "C" fn noop_unavailable() {}
unsafe extern "C" fn noop_block_status(_net: *mut NetConnNetHandle, _blocked: bool) {}

struct OhosMonitor {
    id: u64,
}

impl PlatformMonitor for OhosMonitor {}

impl Drop for OhosMonitor {
    fn drop(&mut self) {
        let _lifecycle = LIFECYCLE.lock();
        let unregister_id = {
            let mut shared = SHARED.lock();
            shared.listeners.remove(&self.id);
            if shared.listeners.is_empty() {
                shared.current_net_id = None;
                shared.callback_id.take()
            } else {
                None
            }
        };
        if let Some(callback_id) = unregister_id {
            // SAFETY: `callback_id` was returned by `OH_NetConn_RegisterDefaultNetConnCallback`.
            let _ = unsafe { OH_NetConn_UnregisterNetConnCallback(callback_id) };
        }
    }
}

pub(super) fn start(callback: MonitorCallback) -> Option<Box<dyn PlatformMonitor>> {
    let _lifecycle = LIFECYCLE.lock();
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);

    if SHARED.lock().callback_id.is_none() {
        let mut cb = NetConnNetConnCallback {
            on_network_available: Some(on_network_available),
            on_net_capabilities_change: Some(noop_capabilities),
            on_connection_properties: Some(noop_properties),
            on_net_lost: Some(on_net_lost),
            on_net_unavailable: Some(noop_unavailable),
            on_net_block_status_change: Some(noop_block_status),
        };
        let mut callback_id: u32 = 0;
        // SAFETY: `cb` and `callback_id` are valid pointers; the NDK copies
        // the function pointers in `cb`. Held under `LIFECYCLE` (not `SHARED`)
        // so registration is serialized with `Drop` unregistration without
        // blocking callbacks.
        let rc = unsafe { OH_NetConn_RegisterDefaultNetConnCallback(&raw mut cb, &raw mut callback_id) };
        if rc != NETCONN_SUCCESS {
            tracing::warn!(
                target: log_target::GENERAL,
                code = rc,
                "OH_NetConn_RegisterDefaultNetConnCallback failed"
            );
            return None;
        }
        SHARED.lock().callback_id = Some(callback_id);
    }

    let listener = Arc::new(Listener { has_async_event: Mutex::new(false), callback });
    let initial_status = {
        let mut shared = SHARED.lock();
        let initial = query_initial_net();
        if let Some((online, net_id)) = initial {
            shared.current_net_id = if online { net_id } else { None };
        }
        shared.listeners.insert(id, Arc::clone(&listener));
        initial.map(|(online, _)| if online { Status::Online } else { Status::Offline })
    };

    if let Some(status) = initial_status {
        // Serialize initial publication with async callbacks so a stale
        // snapshot cannot overwrite an `on_network_available` / `on_net_lost`
        // observation that already arrived.
        let has_async = listener.has_async_event.lock();
        if !*has_async {
            (listener.callback)(status, false);
        }
    }

    Some(Box::new(OhosMonitor { id }))
}

fn query_initial_net() -> Option<(bool, Option<i32>)> {
    let mut has_default: i32 = 0;
    // SAFETY: `has_default` is a valid out pointer.
    if unsafe { OH_NetConn_HasDefaultNet(&raw mut has_default) } != NETCONN_SUCCESS {
        return None;
    }
    if has_default == 0 {
        return Some((false, None));
    }
    let mut handle = NetConnNetHandle { net_id: 0 };
    // SAFETY: `handle` is a valid out pointer.
    let net_id = if unsafe { OH_NetConn_GetDefaultNet(&raw mut handle) } == NETCONN_SUCCESS {
        Some(handle.net_id)
    } else {
        None
    };
    Some((true, net_id))
}
