//! Android network reachability via `ConnectivityManager.registerDefaultNetworkCallback`.
//!
//! Loads the prebuilt `android/network_callback_bridge.dex` subclass of
//! `ConnectivityManager.NetworkCallback` (compiled from
//! `android/NetworkCallbackBridge.java` via
//! `mise -E target-android run generate:android-network-dex`) using
//! `dalvik.system.InMemoryDexClassLoader` on API 26+ (zero disk I/O), falling
//! back to `dalvik.system.DexClassLoader` in the app's `codeCacheDir` on API
//! 24–25, and binds its `onAvailable`/`onLost` methods through JNI
//! `RegisterNatives`. No host Java or Kotlin code is required beyond
//! `mln_android_init(jni_env, context)`.

#![expect(unsafe_code, reason = "JNI and RegisterNatives are the FFI here")]

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use jni::errors::Error as JniError;
use jni::objects::{Global, JClass, JObject, JString, JValue};
use jni::sys::{JNIEnv, jobject};
use jni::{Env, EnvUnowned, NativeMethod, jni_sig, jni_str};
use parking_lot::Mutex;

use crate::exec::panic;
use crate::log_target;
use crate::storage::android as android_storage;
use crate::storage::network_monitor::{MonitorCallback, PlatformMonitor};
use crate::storage::network_status::Status;

const BRIDGE_CLASS_NAME: &str = "org.maplibre.mln.NetworkCallbackBridge";
const BRIDGE_DEX: &[u8] = include_bytes!("android/network_callback_bridge.dex");

struct EntryState {
    current_network: Option<i64>,
    has_async_event: bool,
}

struct Entry {
    state: Mutex<EntryState>,
    callback: MonitorCallback,
}

static MONITORS: Mutex<BTreeMap<u64, Arc<Entry>>> = Mutex::new(BTreeMap::new());
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static BRIDGE_CLASS: OnceLock<Option<Global<JClass<'static>>>> = OnceLock::new();

unsafe extern "system" fn native_on_available(raw_env: *mut JNIEnv, raw_this: jobject, raw_network: jobject) {
    let _ = panic::catch(|| {
        handle_network_event(raw_env, raw_this, raw_network, true);
    });
}

unsafe extern "system" fn native_on_lost(raw_env: *mut JNIEnv, raw_this: jobject, raw_network: jobject) {
    let _ = panic::catch(|| {
        handle_network_event(raw_env, raw_this, raw_network, false);
    });
}

fn handle_network_event(raw_env: *mut JNIEnv, raw_this: jobject, raw_network: jobject, available: bool) {
    // SAFETY: `raw_env` is the calling thread's `JNIEnv*` from ART.
    let mut env = unsafe { EnvUnowned::from_raw(raw_env) };
    let parsed = env
        .with_env(|env| -> Result<(u64, Option<i64>), JniError> {
            // SAFETY: `raw_this` is the live `NetworkCallbackBridge` receiver.
            let this = unsafe { JObject::from_raw(env, raw_this) };
            let id = env.get_field(&this, jni_str!("id"), jni_sig!("J"))?.j()? as u64;
            let handle = if raw_network.is_null() {
                None
            } else {
                // SAFETY: `raw_network` is a live `android.net.Network`.
                let network = unsafe { JObject::from_raw(env, raw_network) };
                Some(network_handle(env, &network)?)
            };
            if env.exception_check() {
                env.exception_clear();
            }
            Ok((id, handle))
        })
        .into_outcome();

    let jni::Outcome::Ok((id, handle)) = parsed else {
        return;
    };
    let Some(entry) = MONITORS.lock().get(&id).cloned() else {
        return;
    };

    let mut state = entry.state.lock();
    state.has_async_event = true;
    if available {
        let changed = handle.is_some() && state.current_network != handle;
        if let Some(h) = handle {
            state.current_network = Some(h);
        }
        (entry.callback)(Status::Online, changed);
    } else {
        let lost_current = match (state.current_network, handle) {
            (Some(cur), Some(lost)) if cur != lost => false,
            _ => {
                state.current_network = None;
                true
            }
        };
        if lost_current {
            (entry.callback)(Status::Offline, true);
        }
    }
}

fn network_handle(env: &mut Env<'_>, network: &JObject<'_>) -> Result<i64, JniError> {
    env.call_method(network, jni_str!("getNetworkHandle"), jni_sig!("()J"), &[])?.j()
}

const API_IN_MEMORY_DEX_CLASS_LOADER: i32 = 26;
const BRIDGE_DEX_FILENAME: &str = "mln_network_callback_v1.dex";

fn bridge_class(
    env: &mut Env<'_>,
    context: Option<&JObject<'_>>,
    parent_loader: &JObject<'_>,
) -> Option<&'static Global<JClass<'static>>> {
    BRIDGE_CLASS
        .get_or_init(|| match load_bridge_class(env, context, parent_loader) {
            Ok(class) => Some(class),
            Err(error) => {
                if env.exception_check() {
                    env.exception_clear();
                }
                tracing::warn!(
                    target: log_target::GENERAL,
                    error = %error,
                    "Could not load Android NetworkCallback bridge class"
                );
                None
            }
        })
        .as_ref()
}

fn load_bridge_class(
    env: &mut Env<'_>,
    context: Option<&JObject<'_>>,
    parent_loader: &JObject<'_>,
) -> Result<Global<JClass<'static>>, JniError> {
    let sdk_int =
        env.get_static_field(jni_str!("android/os/Build$VERSION"), jni_str!("SDK_INT"), jni_sig!("I"))?.i()?;
    let loader = if sdk_int >= API_IN_MEMORY_DEX_CLASS_LOADER {
        create_in_memory_dex_loader(env, BRIDGE_DEX, parent_loader)?
    } else {
        let Some(context) = context else {
            return Err(JniError::NullPtr("Context"));
        };
        let cache_dir = code_cache_dir(env, context)?;
        create_file_dex_loader(env, BRIDGE_DEX, &cache_dir, parent_loader)?
    };
    load_and_register_bridge(env, &loader)
}

fn create_in_memory_dex_loader<'local>(
    env: &mut Env<'local>,
    dex_bytes: &[u8],
    parent_loader: &JObject<'_>,
) -> Result<JObject<'local>, JniError> {
    let jbytes = env.byte_array_from_slice(dex_bytes)?;
    let byte_buffer = env
        .call_static_method(
            jni_str!("java/nio/ByteBuffer"),
            jni_str!("wrap"),
            jni_sig!("([B)Ljava/nio/ByteBuffer;"),
            &[JValue::Object(&jbytes.into())],
        )?
        .l()?;
    env.new_object(
        jni_str!("dalvik/system/InMemoryDexClassLoader"),
        jni_sig!("(Ljava/nio/ByteBuffer;Ljava/lang/ClassLoader;)V"),
        &[JValue::Object(&byte_buffer), JValue::Object(parent_loader)],
    )
}

fn code_cache_dir(env: &mut Env<'_>, context: &JObject<'_>) -> Result<PathBuf, JniError> {
    let dir = env.call_method(context, jni_str!("getCodeCacheDir"), jni_sig!("()Ljava/io/File;"), &[])?.l()?;
    if dir.is_null() {
        return Err(JniError::NullPtr("Context.getCodeCacheDir"));
    }
    let path = env.call_method(&dir, jni_str!("getAbsolutePath"), jni_sig!("()Ljava/lang/String;"), &[])?.l()?;
    let path = env.cast_local::<JString<'_>>(path)?.try_to_string(env)?;
    Ok(PathBuf::from(path))
}

/// API 24–25 fallback: writes the embedded DEX into `cache_dir` (read-only) and
/// loads it through `dalvik.system.DexClassLoader`.
fn create_file_dex_loader<'local>(
    env: &mut Env<'local>,
    dex_bytes: &[u8],
    cache_dir: &Path,
    parent_loader: &JObject<'_>,
) -> Result<JObject<'local>, JniError> {
    let dex_path = write_dex_file(cache_dir, dex_bytes).ok_or(JniError::NullPtr("write_dex_file"))?;
    let dex_path_str = env.new_string(dex_path.to_string_lossy().as_ref())?;
    let opt_dir_str = env.new_string(cache_dir.to_string_lossy().as_ref())?;
    let null_lib_path = JObject::null();
    env.new_object(
        jni_str!("dalvik/system/DexClassLoader"),
        jni_sig!("(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/ClassLoader;)V"),
        &[
            JValue::Object(&dex_path_str.into()),
            JValue::Object(&opt_dir_str.into()),
            JValue::Object(&null_lib_path),
            JValue::Object(parent_loader),
        ],
    )
}

fn write_dex_file(cache_dir: &Path, dex_bytes: &[u8]) -> Option<PathBuf> {
    let dex_path = cache_dir.join(BRIDGE_DEX_FILENAME);
    if fs::read(&dex_path).is_ok_and(|existing| existing == dex_bytes) {
        return Some(dex_path);
    }
    let pid = std::process::id();
    let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let tmp_path = cache_dir.join(format!("{BRIDGE_DEX_FILENAME}.{pid}.{seq}.tmp"));
    if fs::write(&tmp_path, dex_bytes).is_err() {
        let _ = fs::remove_file(&tmp_path);
        return None;
    }
    let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o444));
    if fs::rename(&tmp_path, &dex_path).is_err() {
        let _ = fs::remove_file(&tmp_path);
        // Another thread or process may have raced to write the identical file.
        if fs::read(&dex_path).is_ok_and(|existing| existing == dex_bytes) {
            return Some(dex_path);
        }
        return None;
    }
    Some(dex_path)
}

fn load_and_register_bridge(env: &mut Env<'_>, loader: &JObject<'_>) -> Result<Global<JClass<'static>>, JniError> {
    let class_name = env.new_string(BRIDGE_CLASS_NAME)?;
    let loaded = env
        .call_method(
            loader,
            jni_str!("loadClass"),
            jni_sig!("(Ljava/lang/String;)Ljava/lang/Class;"),
            &[JValue::Object(&class_name.into())],
        )?
        .l()?;
    let class = env.cast_local::<JClass<'_>>(loaded)?;
    // SAFETY: `methods` match the exact native declarations in `NetworkCallbackBridge.java`.
    let methods = unsafe {
        [
            NativeMethod::from_raw_parts(
                jni_str!("onAvailable"),
                jni_str!("(Landroid/net/Network;)V"),
                native_on_available as *mut c_void,
            ),
            NativeMethod::from_raw_parts(
                jni_str!("onLost"),
                jni_str!("(Landroid/net/Network;)V"),
                native_on_lost as *mut c_void,
            ),
        ]
    };
    // SAFETY: `methods` are bound to `NetworkCallbackBridge` loaded from `BRIDGE_DEX`.
    unsafe { env.register_native_methods(&class, &methods) }?;
    env.new_global_ref(class)
}

struct AndroidMonitor {
    id: u64,
    manager: Global<JObject<'static>>,
    bridge: Global<JObject<'static>>,
}

impl PlatformMonitor for AndroidMonitor {}

impl Drop for AndroidMonitor {
    fn drop(&mut self) {
        MONITORS.lock().remove(&self.id);
        let Some(vm) = mln_style::android::java_vm() else {
            return;
        };
        let _ = vm.attach_current_thread(|env| -> Result<(), JniError> {
            let result = env.call_method(
                self.manager.as_obj(),
                jni_str!("unregisterNetworkCallback"),
                jni_sig!("(Landroid/net/ConnectivityManager$NetworkCallback;)V"),
                &[JValue::Object(self.bridge.as_obj())],
            );
            if env.exception_check() {
                env.exception_clear();
            }
            let _ = result;
            Ok(())
        });
    }
}

struct RegisteredCallback {
    manager: Global<JObject<'static>>,
    bridge: Global<JObject<'static>>,
    initial_handle: Option<i64>,
}

pub(super) fn start(callback: MonitorCallback) -> Option<Box<dyn PlatformMonitor>> {
    let vm = mln_style::android::java_vm()?;
    let context = android_storage::application_context()?;

    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let entry =
        Arc::new(Entry { state: Mutex::new(EntryState { current_network: None, has_async_event: false }), callback });

    let started = vm.attach_current_thread(|env| -> Result<Option<RegisteredCallback>, JniError> {
        let result = (|| -> Result<Option<RegisteredCallback>, JniError> {
            let parent_loader = env
                .call_method(context.as_obj(), jni_str!("getClassLoader"), jni_sig!("()Ljava/lang/ClassLoader;"), &[])?
                .l()?;
            let Some(class) = bridge_class(env, Some(context.as_obj()), &parent_loader) else {
                return Ok(None);
            };
            let service_name = env.new_string("connectivity")?;
            let manager = env
                .call_method(
                    context.as_obj(),
                    jni_str!("getSystemService"),
                    jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"),
                    &[JValue::Object(&service_name.into())],
                )?
                .l()?;
            if manager.is_null() {
                return Ok(None);
            }
            let bridge = env.new_object(&**class, jni_sig!("(J)V"), &[JValue::Long(id as i64)])?;

            MONITORS.lock().insert(id, Arc::clone(&entry));

            if let Err(error) = env.call_method(
                &manager,
                jni_str!("registerDefaultNetworkCallback"),
                jni_sig!("(Landroid/net/ConnectivityManager$NetworkCallback;)V"),
                &[JValue::Object(&bridge)],
            ) {
                MONITORS.lock().remove(&id);
                return Err(error);
            }

            let active = env
                .call_method(&manager, jni_str!("getActiveNetwork"), jni_sig!("()Landroid/net/Network;"), &[])?
                .l()?;
            let initial_handle = if active.is_null() { None } else { Some(network_handle(env, &active)?) };

            let manager_global = env.new_global_ref(manager)?;
            let bridge_global = env.new_global_ref(bridge)?;
            Ok(Some(RegisteredCallback { manager: manager_global, bridge: bridge_global, initial_handle }))
        })();

        if env.exception_check() {
            env.exception_clear();
        }
        result
    });

    match started {
        Ok(Some(RegisteredCallback { manager, bridge, initial_handle })) => {
            // Serialize the synchronous `getActiveNetwork()` snapshot with
            // async callbacks so a stale snapshot can never overwrite an
            // `onAvailable` / `onLost` observation that already arrived.
            {
                let mut state = entry.state.lock();
                if !state.has_async_event {
                    state.current_network = initial_handle;
                    let status = if initial_handle.is_some() { Status::Online } else { Status::Offline };
                    (entry.callback)(status, false);
                }
            }
            Some(Box::new(AndroidMonitor { id, manager, bridge }))
        }
        Ok(None) => None,
        Err(error) => {
            MONITORS.lock().remove(&id);
            tracing::warn!(
                target: log_target::GENERAL,
                error = %error,
                "Could not register Android default network callback (check ACCESS_NETWORK_STATE permission)"
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    /// Verifies on real Android ART (via `tools/android-test-host`) that our
    /// generated DEX loads cleanly through `InMemoryDexClassLoader`, binds
    /// `RegisterNatives`, and routes `onAvailable`/`onLost` into Rust.
    #[test]
    fn dex_bridge_loads_and_invokes_native_callbacks_on_art() {
        let vm = mln_style::android::java_vm().expect("Android test host provides a JavaVM");
        let events = Arc::new(Mutex::new(Vec::<Status>::new()));
        let count = Arc::new(AtomicUsize::new(0));
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let events_cb = Arc::clone(&events);
        let count_cb = Arc::clone(&count);
        MONITORS.lock().insert(
            id,
            Arc::new(Entry {
                state: Mutex::new(EntryState { current_network: None, has_async_event: false }),
                callback: Arc::new(move |status, _| {
                    events_cb.lock().push(status);
                    count_cb.fetch_add(1, Ordering::SeqCst);
                }),
            }),
        );

        vm.attach_current_thread(|env| -> Result<(), JniError> {
            let parent_loader = env
                .call_static_method(
                    jni_str!("java/lang/ClassLoader"),
                    jni_str!("getSystemClassLoader"),
                    jni_sig!("()Ljava/lang/ClassLoader;"),
                    &[],
                )?
                .l()?;
            let class = bridge_class(env, None, &parent_loader).expect("bridge DEX loads on ART");
            let instance = env.new_object(&**class, jni_sig!("(J)V"), &[JValue::Long(id as i64)])?;
            env.call_method(
                &instance,
                jni_str!("onAvailable"),
                jni_sig!("(Landroid/net/Network;)V"),
                &[JValue::Object(&JObject::null())],
            )?;
            env.call_method(
                &instance,
                jni_str!("onLost"),
                jni_sig!("(Landroid/net/Network;)V"),
                &[JValue::Object(&JObject::null())],
            )?;
            Ok(())
        })
        .expect("JNI invocation succeeds");

        MONITORS.lock().remove(&id);
        assert_eq!(count.load(Ordering::SeqCst), 2);
        assert_eq!(*events.lock(), vec![Status::Online, Status::Offline]);
    }

    #[test]
    fn file_dex_loader_fallback_loads_and_invokes_native_callbacks_on_art() {
        let vm = mln_style::android::java_vm().expect("Android test host provides a JavaVM");
        let dir = tempfile::TempDir::new().expect("temp dir");
        let events = Arc::new(Mutex::new(Vec::<Status>::new()));
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let events_cb = Arc::clone(&events);
        MONITORS.lock().insert(
            id,
            Arc::new(Entry {
                state: Mutex::new(EntryState { current_network: None, has_async_event: false }),
                callback: Arc::new(move |status, _| {
                    events_cb.lock().push(status);
                }),
            }),
        );

        vm.attach_current_thread(|env| -> Result<(), JniError> {
            let parent_loader = env
                .call_static_method(
                    jni_str!("java/lang/ClassLoader"),
                    jni_str!("getSystemClassLoader"),
                    jni_sig!("()Ljava/lang/ClassLoader;"),
                    &[],
                )?
                .l()?;
            let loader = create_file_dex_loader(env, BRIDGE_DEX, dir.path(), &parent_loader)?;
            let class = load_and_register_bridge(env, &loader)?;
            let instance = env.new_object(&*class, jni_sig!("(J)V"), &[JValue::Long(id as i64)])?;
            env.call_method(
                &instance,
                jni_str!("onAvailable"),
                jni_sig!("(Landroid/net/Network;)V"),
                &[JValue::Object(&JObject::null())],
            )?;
            env.call_method(
                &instance,
                jni_str!("onLost"),
                jni_sig!("(Landroid/net/Network;)V"),
                &[JValue::Object(&JObject::null())],
            )?;
            Ok(())
        })
        .expect("file DEX loader invocation succeeds");

        MONITORS.lock().remove(&id);
        assert_eq!(*events.lock(), vec![Status::Online, Status::Offline]);
    }
}
