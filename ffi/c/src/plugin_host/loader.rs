//! Plugin module loading (`mln_registry_builder_load_plugin`) across all three
//! module kinds: `LIBRARY_PATH`, `ENTRY_POINT`, and `WEB_MODULE`.

use core::ffi::{CStr, c_void};

use mln_plugin_abi::{ABI_VERSION, raw};
use mln_style::error::ErrorKind;

use crate::error::Error;
use crate::generated::types::{
    MLN_PLUGIN_MODULE_KIND_ENTRY_POINT, MLN_PLUGIN_MODULE_KIND_LIBRARY_PATH, MLN_PLUGIN_MODULE_KIND_WEB_MODULE,
    mln_plugin_module, mln_registry_builder,
};
use crate::plugin_host::{CallScope, HandleOwner, HostReply, StagedLoad, dispatch, next_native_owner, status_to_error};
use crate::{abi, buffer, diagnostic, registry};

#[cfg(not(target_family = "wasm"))]
mod native_loader {
    use std::ffi::CString;
    use std::path::{Path, PathBuf};
    use std::sync::LazyLock;

    use libloading::Library;
    use mln_plugin_abi::DEFAULT_SYMBOL;
    use mln_plugin_abi::raw::PluginEntryFn;
    use mln_style::error::ErrorKind;
    use mln_style::hash::HashMap;
    use parking_lot::Mutex;

    use crate::error::Error;

    /// Process-lifetime cache of dynamically opened plugin libraries so
    /// registered layer types and shader programs never reference unloaded code,
    /// and repeated loads of the same path reuse the same library handle.
    static LOADED_LIBRARIES: LazyLock<Mutex<HashMap<PathBuf, &'static Library>>> =
        LazyLock::new(|| Mutex::new(HashMap::default()));

    fn open_library(path: &Path) -> Result<&'static Library, Error> {
        let key = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if let Some(&lib) = LOADED_LIBRARIES.lock().get(&key) {
            return Ok(lib);
        }
        // Open outside `LOADED_LIBRARIES` so a library constructor (`DllMain` /
        // `__attribute__((constructor))`) that loads another plugin cannot
        // deadlock on the cache mutex. Open the exact resolved path used as the
        // cache key so a relative filename cannot canonicalize to CWD while the
        // dynamic loader opens a different library from the system search path.
        // SAFETY: loading a user-specified shared library per `LIBRARY_PATH` contract.
        let lib = unsafe { Library::new(&key) }.map_err(|err| {
            let missing = !key.exists()
                || matches!(err, libloading::Error::DlOpen { .. } | libloading::Error::LoadLibraryExW { .. })
                    && !key.is_file();
            if missing {
                Error::new(ErrorKind::NotFound, format!("plugin library '{}' not found: {err}", path.display()))
            } else {
                Error::failed(format!("failed to load plugin library '{}': {err}", path.display()))
            }
        })?;
        let mut cache = LOADED_LIBRARIES.lock();
        if let Some(&existing) = cache.get(&key) {
            drop(cache);
            drop(lib);
            return Ok(existing);
        }
        let leaked: &'static Library = Box::leak(Box::new(lib));
        cache.insert(key, leaked);
        Ok(leaked)
    }

    pub(super) fn resolve_library_entry(path_str: &str, symbol_str: &str) -> Result<PluginEntryFn, Error> {
        if path_str.is_empty() {
            return Err(Error::invalid_argument("plugin.library_path.path must not be empty"));
        }
        let symbol_name = if symbol_str.is_empty() { DEFAULT_SYMBOL } else { symbol_str };
        let c_symbol = CString::new(symbol_name)
            .map_err(|_| Error::invalid_argument("plugin.library_path.symbol must not contain NUL bytes"))?;
        let lib = open_library(Path::new(path_str))?;
        // SAFETY: `lib` is leaked for process lifetime and `c_symbol` is NUL-terminated.
        let sym = unsafe {
            lib.get::<unsafe extern "C" fn(
                *const mln_plugin_abi::raw::PluginHost,
                *mut core::ffi::c_void,
                mln_plugin_abi::raw::BufferView,
                *mut mln_plugin_abi::raw::Diagnostic,
            ) -> mln_plugin_abi::raw::Status>(c_symbol.as_bytes_with_nul())
        }
        .map_err(|err| {
            Error::new(ErrorKind::NotFound, format!("plugin symbol '{symbol_name}' not found in '{path_str}': {err}"))
        })?;
        Ok(Some(*sym))
    }
}

/// Process-lifetime native `mln_plugin_host_call_fn` trampoline.
unsafe extern "C" fn native_host_call(
    host_context: *mut c_void,
    opcode: u32,
    handle: u64,
    request: raw::BufferView,
    payload: raw::BufferView,
    out_reply: *const raw::ReplyWriter,
    out_diagnostic: *mut raw::Diagnostic,
) -> raw::Status {
    crate::logging::install_logger();
    let outcome = mln_engine::exec::panic::catch(|| -> Result<HostReply, Error> {
        let req_bytes = if request.size == 0 {
            &[]
        } else if request.data.is_null() {
            return Err(Error::invalid_argument("request.data is null with nonzero size"));
        } else {
            // SAFETY: non-null with `request.size` readable bytes.
            unsafe { core::slice::from_raw_parts(request.data.cast::<u8>(), request.size) }
        };
        let payload_bytes = if payload.size == 0 {
            &[]
        } else if payload.data.is_null() {
            return Err(Error::invalid_argument("payload.data is null with nonzero size"));
        } else {
            // SAFETY: non-null with `payload.size` readable bytes.
            unsafe { core::slice::from_raw_parts(payload.data.cast::<u8>(), payload.size) }
        };
        let owner = HandleOwner::Native(host_context.addr());
        dispatch::handle_host_call(owner, opcode, handle, req_bytes, payload_bytes)
    });

    match outcome {
        Ok(Ok(HostReply { reply, payload, on_commit })) => {
            // Clear diagnostic on success.
            // SAFETY: `raw::Diagnostic` has identical layout to `mln_diagnostic`.
            unsafe { diagnostic::write(out_diagnostic.cast(), "") };
            if !out_reply.is_null() {
                // SAFETY: non-null `out_reply` follows caller's contract.
                let writer = unsafe { &*out_reply };
                if let Some(write_fn) = writer.write {
                    // SAFETY: `reply` and `payload` remain valid until `write_fn` returns.
                    let status = unsafe {
                        write_fn(
                            writer.context,
                            raw::BufferView::from_slice(&reply),
                            raw::BufferView::from_slice(&payload),
                        )
                    };
                    if status != raw::STATUS_OK {
                        // Reply delivery failed: drop `on_commit` without accepting
                        // callback ownership or mutating staged/host state.
                        return status;
                    }
                }
            }
            if let Some(commit) = on_commit {
                match mln_engine::exec::panic::catch(commit) {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => {
                        // SAFETY: `raw::Diagnostic` has identical layout to `mln_diagnostic`.
                        unsafe { diagnostic::write(out_diagnostic.cast(), err.message()) };
                        return err.status();
                    }
                    Err(panic_msg) => {
                        let err = crate::export::panicked(&panic_msg);
                        // SAFETY: `raw::Diagnostic` has identical layout to `mln_diagnostic`.
                        unsafe { diagnostic::write(out_diagnostic.cast(), err.message()) };
                        return err.status();
                    }
                }
            }
            raw::STATUS_OK
        }
        Ok(Err(err)) => {
            // SAFETY: `raw::Diagnostic` has identical layout to `mln_diagnostic`.
            unsafe { diagnostic::write(out_diagnostic.cast(), err.message()) };
            err.status()
        }
        Err(panic_msg) => {
            let err = crate::export::panicked(&panic_msg);
            // SAFETY: `raw::Diagnostic` has identical layout to `mln_diagnostic`.
            unsafe { diagnostic::write(out_diagnostic.cast(), err.message()) };
            err.status()
        }
    }
}

fn invoke_native_entry(
    builder: mln_registry_builder,
    entry: raw::PluginEntryFn,
    user_data: *mut c_void,
    config: &[u8],
) -> Result<(), Error> {
    let Some(entry_fn) = entry else {
        return Err(Error::invalid_argument("plugin entry function pointer must not be null"));
    };
    registry::checkout_builder_for_load(builder, |target| {
        let mut staged = StagedLoad::default();
        let owner_id = next_native_owner();
        let status = {
            let _scope = CallScope::enter_registration(target.builder, &mut staged);
            let host = raw::PluginHost {
                size: size_of::<raw::PluginHost>() as u32,
                abi_version: ABI_VERSION,
                // Opaque per-load token identifying this plugin instance on
                // subsequent `native_host_call` invocations (never dereferenced).
                context: core::ptr::without_provenance_mut(owner_id),
                call: Some(native_host_call),
            };
            let mut diag = raw::Diagnostic::new();
            let outcome = mln_engine::exec::panic::catch(|| {
                // SAFETY: `host`, `config`, and `diag` stay valid across the synchronous entry call.
                unsafe { entry_fn(&raw const host, user_data, raw::BufferView::from_slice(config), &raw mut diag) }
            });
            match outcome {
                Ok(raw::STATUS_OK) => Ok(()),
                Ok(status) => {
                    // SAFETY: `diag.message` is zero-initialized and NUL-terminated.
                    let msg = unsafe { CStr::from_ptr(diag.message.as_ptr()) }.to_string_lossy();
                    let msg = if msg.is_empty() {
                        format!("plugin entry failed with status {status}")
                    } else {
                        msg.into_owned()
                    };
                    Err(status_to_error(status, msg))
                }
                Err(panic_msg) => Err(crate::export::panicked(&panic_msg)),
            }
        };
        status?;
        staged.commit(target.builder, target.keep_alive)?;
        #[cfg(target_family = "wasm")]
        {
            *target.has_in_process_plugins = true;
        }
        Ok(())
    })
}

/// Implements `mln_registry_builder_load_plugin()`.
///
/// # Safety
///
/// `plugin_ptr` is non-null and points to a readable sized `mln_plugin_module`.
pub(crate) unsafe fn load_plugin(
    builder: mln_registry_builder,
    plugin_ptr: *const mln_plugin_module,
) -> Result<(), Error> {
    // SAFETY: caller's contract.
    let plugin = unsafe { abi::read_sized(plugin_ptr) }?;
    match plugin.kind {
        MLN_PLUGIN_MODULE_KIND_LIBRARY_PATH => {
            #[cfg(target_family = "wasm")]
            {
                let _ = builder;
                Err(Error::new(
                    ErrorKind::Unsupported,
                    "MLN_PLUGIN_MODULE_KIND_LIBRARY_PATH is not supported on WebAssembly",
                ))
            }
            #[cfg(not(target_family = "wasm"))]
            {
                // SAFETY: `plugin.kind` selects `library_path`.
                let spec = unsafe { plugin.data.library_path };
                // SAFETY: caller's buffer views.
                let path = unsafe { buffer::text(spec.path, "plugin.library_path.path") }?;
                // SAFETY: caller's buffer views.
                let symbol = unsafe { buffer::text(spec.symbol, "plugin.library_path.symbol") }?;
                // SAFETY: caller's buffer views.
                let config = unsafe { buffer::bytes(spec.config, "plugin.library_path.config") }?;
                let entry = native_loader::resolve_library_entry(path, symbol)?;
                invoke_native_entry(builder, entry, core::ptr::null_mut(), config)
            }
        }
        MLN_PLUGIN_MODULE_KIND_ENTRY_POINT => {
            // SAFETY: `plugin.kind` selects `entry_point`.
            let spec = unsafe { plugin.data.entry_point };
            // SAFETY: caller's buffer views.
            let config = unsafe { buffer::bytes(spec.config, "plugin.entry_point.config") }?;
            let Some(entry_fn) = spec.entry else {
                return Err(Error::invalid_argument("plugin.entry_point.entry must not be null"));
            };
            // SAFETY: `mln_plugin_entry_fn` in `registry.h` has identical ABI to `mln_plugin_abi::raw::PluginEntryFn`.
            let raw_entry: raw::PluginEntryFn = Some(unsafe {
                core::mem::transmute::<
                    unsafe extern "C" fn(
                        *const crate::generated::types::mln_plugin_host,
                        *mut c_void,
                        crate::generated::types::mln_buffer_view,
                        *mut crate::generated::types::mln_diagnostic,
                    ) -> crate::generated::types::mln_status,
                    unsafe extern "C" fn(
                        *const raw::PluginHost,
                        *mut c_void,
                        raw::BufferView,
                        *mut raw::Diagnostic,
                    ) -> raw::Status,
                >(entry_fn)
            });
            invoke_native_entry(builder, raw_entry, spec.user_data, config)
        }
        MLN_PLUGIN_MODULE_KIND_WEB_MODULE => {
            #[cfg(not(target_family = "wasm"))]
            {
                let _ = builder;
                Err(Error::new(
                    ErrorKind::Unsupported,
                    "MLN_PLUGIN_MODULE_KIND_WEB_MODULE is only supported on WebAssembly",
                ))
            }
            #[cfg(target_family = "wasm")]
            {
                // SAFETY: `plugin.kind` selects `web_module`.
                let spec = unsafe { plugin.data.web_module };
                let js_module = crate::web::required(spec.module, "plugin.web_module.module")?;
                // SAFETY: caller's buffer view.
                let config = unsafe { buffer::bytes(spec.config, "plugin.web_module.config") }?;
                crate::plugin_host::web::ensure_bridge_installed()?;
                registry::checkout_builder_for_load(builder, |target| {
                    let instance_id = crate::plugin_host::web::allocate_instance_id();
                    let guard = crate::plugin_host::web::WasmInstanceGuard::new(instance_id);
                    let owner_teardown = crate::plugin_host::web::WasmOwnerTeardownGuard::new(instance_id);
                    let mut staged = StagedLoad::default();
                    let result = {
                        let _scope = CallScope::enter_registration(target.builder, &mut staged);
                        let _wasm = crate::plugin_host::ActiveWasmGuard::push(std::sync::Arc::clone(&guard));
                        crate::plugin_host::web::load_module(instance_id, &js_module, config)
                    };
                    if let Err(err) = result {
                        // Roll back staged registrations and drain any handles
                        // created during the failed load while `guard` keeps
                        // the Wasm instance alive for `ReleaseRegistration`.
                        drop(staged);
                        drop(owner_teardown);
                        drop(guard);
                        return Err(err);
                    }
                    if let Err(err) = staged.commit(target.builder, target.keep_alive) {
                        drop(owner_teardown);
                        drop(guard);
                        return Err(err);
                    }
                    // Push `owner_teardown` before `guard` so on registry
                    // teardown: (1) staged `GuestTarget`s drop, (2) any leaked
                    // handles (including compiled expressions referencing this
                    // plugin's own evaluators) are drained and dropped while
                    // `guard` still keeps the JS instance alive for
                    // `ReleaseRegistration`, and (3) `guard` calls `dropInstance`.
                    target.keep_alive.push(owner_teardown);
                    target.keep_alive.push(guard);
                    target.web_steps.push(mln_runtime::web::WebWorkerRegistryStep::Plugin(
                        mln_runtime::web::WebWorkerPlugin { module: js_module, config: config.to_vec() },
                    ));
                    Ok(())
                })
            }
        }
        other => Err(Error::invalid_argument(format!("unknown mln_plugin_module_kind {other}"))),
    }
}
