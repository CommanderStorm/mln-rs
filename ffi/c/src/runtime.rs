//! `runtime.h`: runtimes, their event handlers, and what applies to every
//! runtime in the process, such as the network status.

use std::path::PathBuf;
use std::sync::Arc;

use ::mln_runtime::{
    CacheDatabaseOperation, MapId, NetworkController, NetworkMode, Runtime, RuntimeEvent, RuntimeOptions,
};
use mln_engine::storage::network_status::Status;
use mln_style::hash::HashMap;
use parking_lot::Mutex;

use crate::callback::Registration;
use crate::completion::{self, Generations, PendingCompletion};
use crate::error::Error;
use crate::events::EventBatch;
use crate::generated::types::{
    MLN_CACHE_DATABASE_OPERATION_CLEAR, MLN_CACHE_DATABASE_OPERATION_INVALIDATE, MLN_CACHE_DATABASE_OPERATION_PACK,
    MLN_CACHE_DATABASE_OPERATION_RESET, MLN_NETWORK_MODE_AUTOMATIC, MLN_NETWORK_MODE_OFFLINE, MLN_NETWORK_MODE_ONLINE,
    MLN_NETWORK_STATUS_OFFLINE, MLN_NETWORK_STATUS_ONLINE, mln_cache_database_operation, mln_completion,
    mln_diagnostic, mln_network_mode, mln_network_status, mln_runtime, mln_runtime_event_handler, mln_runtime_options,
    mln_status,
};
use crate::handles::{self, HandleKind, HandleTable};
use crate::{abi, buffer};

/// The handles of a runtime's maps, by the runtime layer's IDs, which its
/// events name. A map's entry goes once its release has delivered the map's
/// last events.
pub(crate) type MapHandles = Mutex<HashMap<MapId, u64>>;

pub(crate) struct RuntimeObject {
    pub(crate) runtime: Runtime,
    pub(crate) maps: Arc<MapHandles>,
    pub(crate) keep_alive: crate::registry::KeepAlive,
}

static RUNTIMES: HandleTable<RuntimeObject> = HandleTable::new(HandleKind::Runtime);

/// The runtime that `runtime` names.
pub(crate) fn resolve(runtime: mln_runtime) -> Result<Arc<RuntimeObject>, Error> {
    RUNTIMES.get(runtime)
}

/// The text that `view` holds, or `None` for an empty one.
///
/// # Safety
///
/// As for [`buffer::text`].
unsafe fn optional_text(view: crate::generated::types::mln_buffer_view, name: &str) -> Result<Option<String>, Error> {
    // SAFETY: the caller's contract.
    let text = unsafe { buffer::text(view, name) }?;
    Ok((!text.is_empty()).then(|| text.to_owned()))
}

/// The path that `view` names, or `None` for an empty one.
///
/// # Safety
///
/// As for [`buffer::text`].
unsafe fn path(view: crate::generated::types::mln_buffer_view, name: &str) -> Result<Option<PathBuf>, Error> {
    // SAFETY: the caller's contract.
    unsafe { optional_text(view, name) }.map(|text| text.map(PathBuf::from))
}

/// `mln_runtime_create()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_runtime_create(
    options: *const mln_runtime_options,
    out_runtime: *mut mln_runtime,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        let (options, registry_handle) = if options.is_null() {
            (RuntimeOptions::default(), handles::NULL)
        } else {
            // SAFETY: the caller's contract.
            let options = unsafe { abi::read_sized(options) }?;
            // SAFETY: the views of the caller's options.
            let runtime_options = unsafe {
                RuntimeOptions {
                    asset_path: path(options.asset_path, "mln_runtime_options.asset_path")?,
                    cache_path: path(options.cache_path, "mln_runtime_options.cache_path")?,
                    network_status: None,
                    user_agent: optional_text(options.user_agent, "mln_runtime_options.user_agent")?,
                    #[cfg(target_family = "wasm")]
                    fetch_preloads: None,
                }
            };
            (runtime_options, options.registry)
        };
        #[cfg(target_family = "wasm")]
        let (registry, keep_alive, web_plan) = if registry_handle == handles::NULL {
            (crate::registry::registry(), crate::registry::empty_keep_alive(), None)
        } else {
            let entry = crate::registry::resolve(registry_handle)?;
            let plan = if entry.has_in_process_plugins {
                ::mln_runtime::web::WebWorkerRegistryPlan::LocalOnly
            } else {
                ::mln_runtime::web::WebWorkerRegistryPlan::ReplaySteps(entry.web_steps.clone_all())
            };
            (Arc::clone(&entry.registry), Arc::clone(&entry.keep_alive), Some(plan))
        };
        #[cfg(not(target_family = "wasm"))]
        let (registry, keep_alive) = if registry_handle == handles::NULL {
            (crate::registry::registry(), crate::registry::empty_keep_alive())
        } else {
            let entry = crate::registry::resolve(registry_handle)?;
            (Arc::clone(&entry.registry), Arc::clone(&entry.keep_alive))
        };
        // SAFETY: the caller's contract.
        let out_runtime = unsafe { handles::out_handle(out_runtime, "out_runtime") }?;
        // Before the runtime's threads can call the host.
        crate::process_exit::watch();
        #[cfg(target_family = "wasm")]
        let runtime = match web_plan {
            Some(plan) => Runtime::with_registry_and_web_worker_plan(&options, registry, plan)?,
            None => Runtime::with_registry(&options, registry)?,
        };
        #[cfg(not(target_family = "wasm"))]
        let runtime = Runtime::with_registry(&options, registry)?;
        *out_runtime = RUNTIMES.insert(Arc::new(RuntimeObject {
            runtime,
            maps: Arc::new(Mutex::new(HashMap::default())),
            keep_alive,
        }))?;
        Ok(())
    })
}

/// `mln_runtime_release()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_runtime_release(
    runtime: mln_runtime,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let pending = unsafe { PendingCompletion::new(completion) }?;
        let object = resolve(runtime)?;
        let released = object.runtime.release()?;
        // Another release can win the race to the table, and then reported
        // the runtime as released already.
        let _ = RUNTIMES.remove(runtime);
        let keep_alive = Arc::clone(&object.keep_alive);
        completion::forward(released, Some(pending.accept()), move |result| {
            let _keep_alive = keep_alive;
            (result.map_err(Error::from), Generations::default())
        });
        Ok(())
    })
}

/// `mln_runtime_dispose()`.
///
/// # Safety
///
/// `out_diagnostic` is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_runtime_dispose(
    runtime: mln_runtime,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, { dispose(runtime) })
}

/// Releases `runtime` without waiting, as `mln_runtime_dispose()` does.
pub(crate) fn dispose(runtime: mln_runtime) -> Result<(), Error> {
    RUNTIMES.remove(runtime)?.runtime.dispose()?;
    Ok(())
}

/// Sends a runtime command's result to its optional completion.
pub(crate) fn complete_command(
    command: Result<::mln_runtime::Completion<()>, mln_style::error::Error>,
    pending: Option<PendingCompletion>,
) -> Result<(), Error> {
    let command = command?;
    completion::forward(command, pending.map(PendingCompletion::accept), |result| {
        (result.map_err(Error::from), Generations::default())
    });
    Ok(())
}

/// `mln_runtime_set_event_handler()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_runtime_set_event_handler(
    runtime: mln_runtime,
    handler: *const mln_runtime_event_handler,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        let object = resolve(runtime)?;
        // SAFETY: the caller's contract.
        let handler = unsafe { abi::read_sized(handler) }?;
        let Some(callback) = handler.callback else {
            return Err(Error::invalid_argument("event handler requires a callback"));
        };
        let registration = Arc::new(Registration::new(
            "event handler",
            true,
            handler.user_data,
            handler.release_user_data,
            handler.queue,
        )?);
        // SAFETY: the caller's contract.
        let pending = unsafe { PendingCompletion::optional(completion) }?;
        let maps = Arc::clone(&object.maps);
        let delivery = Arc::clone(&registration);
        // The registration owns the user data from before the command goes
        // out, since the runtime may replace the handler, and drop it, before
        // this call returns.
        registration.accept();
        let command = object.runtime.set_event_handler(move |events: &[RuntimeEvent]| {
            let batch = {
                let maps = maps.lock();
                EventBatch::new(events, runtime, |id| maps.get(&id).copied().unwrap_or(handles::NULL))
            };
            delivery.deliver(move |user_data| {
                batch.lend(|view| {
                    // SAFETY: the host's event callback, with its user data
                    // and a batch that stays valid until it returns.
                    unsafe { callback(user_data.get(), view) }
                });
            });
        });
        if command.is_err() {
            registration.revoke();
        }
        complete_command(command, pending)
    })
}

/// `mln_runtime_clear_event_handler()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_runtime_clear_event_handler(
    runtime: mln_runtime,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        let object = resolve(runtime)?;
        // SAFETY: the caller's contract.
        let pending = unsafe { PendingCompletion::optional(completion) }?;
        complete_command(object.runtime.clear_event_handler(), pending)
    })
}

/// `mln_runtime_run_cache_database_operation()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_runtime_run_cache_database_operation(
    runtime: mln_runtime,
    operation: mln_cache_database_operation,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        let operation = match abi::enum_value(
            operation,
            MLN_CACHE_DATABASE_OPERATION_CLEAR..=MLN_CACHE_DATABASE_OPERATION_RESET,
            "cache database operation",
        )? {
            MLN_CACHE_DATABASE_OPERATION_CLEAR => CacheDatabaseOperation::Clear,
            MLN_CACHE_DATABASE_OPERATION_INVALIDATE => CacheDatabaseOperation::Invalidate,
            MLN_CACHE_DATABASE_OPERATION_PACK => CacheDatabaseOperation::Pack,
            _ => CacheDatabaseOperation::Reset,
        };
        let object = resolve(runtime)?;
        // SAFETY: the caller's contract.
        let pending = unsafe { PendingCompletion::new(completion) }?;
        complete_command(object.runtime.run_cache_database_operation(operation), Some(pending))
    })
}

/// `mln_runtime_set_maximum_ambient_cache_size()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_runtime_set_maximum_ambient_cache_size(
    runtime: mln_runtime,
    size: u64,
    completion: *const mln_completion,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        let object = resolve(runtime)?;
        // SAFETY: the caller's contract.
        let pending = unsafe { PendingCompletion::new(completion) }?;
        complete_command(object.runtime.set_maximum_ambient_cache_size(size), Some(pending))
    })
}

/// `mln_network_get_status()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_network_get_status(
    out_status: *mut mln_network_status,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, non_null(out_status), {
        let status = match NetworkController::global().effective_status() {
            Status::Online => MLN_NETWORK_STATUS_ONLINE,
            Status::Offline => MLN_NETWORK_STATUS_OFFLINE,
        };
        // SAFETY: non-null, and the caller's contract.
        unsafe { out_status.write(status) };
        Ok(())
    })
}

/// `mln_network_get_mode()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_network_get_mode(
    out_mode: *mut mln_network_mode,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, non_null(out_mode), {
        let mode = match NetworkController::global().mode() {
            NetworkMode::Automatic => MLN_NETWORK_MODE_AUTOMATIC,
            NetworkMode::Online => MLN_NETWORK_MODE_ONLINE,
            NetworkMode::Offline => MLN_NETWORK_MODE_OFFLINE,
        };
        // SAFETY: non-null, and the caller's contract.
        unsafe { out_mode.write(mode) };
        Ok(())
    })
}

/// `mln_network_set_mode()`.
///
/// # Safety
///
/// `out_diagnostic` is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_network_set_mode(
    mode: mln_network_mode,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        NetworkController::global().set_mode(match mode {
            MLN_NETWORK_MODE_AUTOMATIC => NetworkMode::Automatic,
            MLN_NETWORK_MODE_ONLINE => NetworkMode::Online,
            MLN_NETWORK_MODE_OFFLINE => NetworkMode::Offline,
            _ => return Err(Error::invalid_argument(format!("network mode {mode} names no mode"))),
        });
        Ok(())
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use core::ffi::c_void;

    use super::*;
    use crate::generated::types::{MLN_STATUS_OK, mln_completion_result};

    const NO_DIAGNOSTIC: *mut mln_diagnostic = core::ptr::null_mut();

    /// A completion whose status a channel receives.
    pub(crate) struct Waiter {
        receiver: std::sync::mpsc::Receiver<mln_status>,
        pub(crate) descriptor: mln_completion,
    }

    unsafe extern "C" fn send_status(user_data: *mut c_void, result: *const mln_completion_result) {
        // SAFETY: the sender that `channel_completion` boxed, and the
        // library's result.
        let sender = unsafe { &*user_data.cast::<std::sync::mpsc::Sender<mln_status>>() };
        // SAFETY: as above.
        let _ = sender.send(unsafe { (*result).status });
    }

    unsafe extern "C" fn drop_sender<T>(user_data: *mut c_void) {
        // SAFETY: the sender that `channel_completion` boxed, released once.
        drop(unsafe { Box::from_raw(user_data.cast::<std::sync::mpsc::Sender<T>>()) });
    }

    /// A completion whose `callback` sends to the returned channel through a
    /// boxed `Sender<T>`, its user data. The library owns the sender until it
    /// releases the user data after its last call, so the callback's `send`
    /// can't outlive it. A sender on the test's stack could: once the
    /// message is in, the test may return and free the channel while `send`
    /// still wakes its receiver on the library's thread.
    pub(crate) fn channel_completion<T>(
        callback: unsafe extern "C" fn(*mut c_void, *const mln_completion_result),
    ) -> (mln_completion, std::sync::mpsc::Receiver<T>) {
        let (sender, receiver) = std::sync::mpsc::channel::<T>();
        let completion = mln_completion {
            size: size_of::<mln_completion>() as u32,
            callback: Some(callback),
            user_data: Box::into_raw(Box::new(sender)).cast(),
            release_user_data: Some(drop_sender::<T>),
            queue: 0,
        };
        (completion, receiver)
    }

    impl Waiter {
        pub(crate) fn new() -> Self {
            let (descriptor, receiver) = channel_completion(send_status);
            Waiter { receiver, descriptor }
        }

        pub(crate) fn status(self) -> mln_status {
            self.receiver.recv().expect("the completion ran")
        }

        /// Checks that the library neither ran the completion nor released
        /// its user data, which a failed call leaves with the caller, and
        /// frees the user data.
        pub(crate) fn unused(self) {
            assert_eq!(self.receiver.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty));
            // SAFETY: the sender that `new` boxed, which the library didn't
            // release.
            unsafe { drop_sender::<mln_status>(self.descriptor.user_data) };
        }
    }

    pub(crate) fn create() -> mln_runtime {
        let mut runtime = 0;
        // SAFETY: null options, a local out-handle and a null diagnostic.
        assert_eq!(unsafe { mln_runtime_create(core::ptr::null(), &raw mut runtime, NO_DIAGNOSTIC) }, MLN_STATUS_OK);
        runtime
    }

    pub(crate) fn release(runtime: mln_runtime) {
        let waiter = Waiter::new();
        // SAFETY: a local completion and a null diagnostic.
        assert_eq!(unsafe { mln_runtime_release(runtime, &raw const waiter.descriptor, NO_DIAGNOSTIC) }, MLN_STATUS_OK);
        assert_eq!(waiter.status(), MLN_STATUS_OK);
    }

    #[test]
    fn network_mode_defaults_to_automatic_and_switches_cleanly() {
        let mut mode = 0;
        // SAFETY: a local out-parameter and null diagnostic.
        assert_eq!(unsafe { mln_network_get_mode(&raw mut mode, NO_DIAGNOSTIC) }, MLN_STATUS_OK);
        assert_eq!(mode, MLN_NETWORK_MODE_AUTOMATIC);

        let mut status = 0;
        // SAFETY: a local out-parameter and null diagnostic.
        assert_eq!(unsafe { mln_network_get_status(&raw mut status, NO_DIAGNOSTIC) }, MLN_STATUS_OK);
        assert_eq!(status, MLN_NETWORK_STATUS_ONLINE);

        // Creating and releasing a runtime in automatic mode exercises the live
        // OS reachability monitor start/teardown path.
        let runtime = create();
        // SAFETY: a local out-parameter and null diagnostic.
        assert_eq!(unsafe { mln_network_get_status(&raw mut status, NO_DIAGNOSTIC) }, MLN_STATUS_OK);
        assert!(matches!(status, MLN_NETWORK_STATUS_ONLINE | MLN_NETWORK_STATUS_OFFLINE));
        release(runtime);

        // SAFETY: valid enum values and null diagnostic.
        assert_eq!(unsafe { mln_network_set_mode(MLN_NETWORK_MODE_OFFLINE, NO_DIAGNOSTIC) }, MLN_STATUS_OK);
        assert_eq!(unsafe { mln_network_get_mode(&raw mut mode, NO_DIAGNOSTIC) }, MLN_STATUS_OK);
        assert_eq!(mode, MLN_NETWORK_MODE_OFFLINE);
        assert_eq!(unsafe { mln_network_get_status(&raw mut status, NO_DIAGNOSTIC) }, MLN_STATUS_OK);
        assert_eq!(status, MLN_NETWORK_STATUS_OFFLINE);

        assert_eq!(unsafe { mln_network_set_mode(MLN_NETWORK_MODE_ONLINE, NO_DIAGNOSTIC) }, MLN_STATUS_OK);
        assert_eq!(unsafe { mln_network_get_status(&raw mut status, NO_DIAGNOSTIC) }, MLN_STATUS_OK);
        assert_eq!(status, MLN_NETWORK_STATUS_ONLINE);

        assert_eq!(unsafe { mln_network_set_mode(MLN_NETWORK_MODE_AUTOMATIC, NO_DIAGNOSTIC) }, MLN_STATUS_OK);
    }
}
