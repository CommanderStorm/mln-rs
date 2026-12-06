//! Platform-specific OS network reachability monitors.
//!
//! Each target watches the operating system's network path, routing table, or
//! connectivity callbacks and reports [`Status::Online`] or [`Status::Offline`]
//! to [`crate::storage::network_status::NetworkController`].

use std::sync::Arc;

use crate::storage::network_status::Status;

#[cfg(target_os = "android")]
mod android;
#[cfg(target_vendor = "apple")]
mod apple;
#[cfg(target_os = "freebsd")]
mod freebsd;
#[cfg(all(target_os = "linux", not(target_env = "ohos")))]
mod linux;
#[cfg(target_env = "ohos")]
mod ohos;
#[cfg(target_family = "wasm")]
mod web;
#[cfg(target_os = "windows")]
mod windows;

/// A running OS network reachability monitor.
///
/// Dropping it stops monitoring and waits for any in-flight OS callback to
/// return, so no callback executes after drop.
pub(crate) trait PlatformMonitor: Send + Sync {}

/// Called by a platform monitor whenever reachability is observed or changes.
///
/// `path_changed` is `true` when the underlying route or interface changed even
/// if the device remained online (for example, switching between Wi-Fi and
/// cellular), allowing failed connection requests to retry immediately.
pub(crate) type MonitorCallback = Arc<dyn Fn(Status, bool) + Send + Sync>;

/// Starts monitoring OS network reachability for the current platform.
///
/// Returns `None` if the platform cannot monitor reachability (for example,
/// missing permissions or Android initialization not yet completed); callers
/// degrade cleanly to assuming [`Status::Online`].
pub(crate) fn start(callback: MonitorCallback) -> Option<Box<dyn PlatformMonitor>> {
    #[cfg(target_vendor = "apple")]
    {
        apple::start(callback)
    }
    #[cfg(all(target_os = "linux", not(target_env = "ohos")))]
    {
        linux::start(callback)
    }
    #[cfg(target_os = "windows")]
    {
        windows::start(callback)
    }
    #[cfg(target_os = "android")]
    {
        android::start(callback)
    }
    #[cfg(target_env = "ohos")]
    {
        ohos::start(callback)
    }
    #[cfg(target_os = "freebsd")]
    {
        freebsd::start(callback)
    }
    #[cfg(target_family = "wasm")]
    {
        web::start(callback)
    }
    #[cfg(not(any(
        target_vendor = "apple",
        all(target_os = "linux", not(target_env = "ohos")),
        target_os = "windows",
        target_os = "android",
        target_env = "ohos",
        target_os = "freebsd",
        target_family = "wasm",
    )))]
    {
        let _ = callback;
        None
    }
}
