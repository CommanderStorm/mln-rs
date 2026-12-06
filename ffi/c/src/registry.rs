//! `registry.h`: build immutable registries of layer types, source types,
//! expression functions, and projections for runtimes, and load compiled plugin
//! modules.

use std::any::Any;
use std::sync::{Arc, LazyLock};

use mln_builtins::register_builtins;
use mln_engine::{Registry, RegistryBuilder};
use mln_style::error::ErrorKind;
use mln_style::expression::functions::RegisterError;
use parking_lot::Mutex;

use crate::error::Error;
use crate::generated::types::{mln_diagnostic, mln_plugin_module, mln_registry, mln_registry_builder, mln_status};
use crate::handles::{self, HandleKind, HandleTable};

/// Type-erased callback registrations held alive by a registry builder,
/// built registry, runtime, or map so `release_user_data` runs once after
/// every owner drops.
pub(crate) type KeepAlive = Arc<Vec<Arc<dyn Any + Send + Sync>>>;

#[cfg(target_family = "wasm")]
pub(crate) mod web_plugins {
    use std::sync::Arc;

    use mln_runtime::web::WebWorkerRegistryStep;
    use mln_style::hash::HashMap;

    #[derive(Default)]
    struct Table {
        next_id: u64,
        entries: HashMap<u64, Vec<WebWorkerRegistryStep>>,
    }

    thread_local! {
        #[expect(clippy::disallowed_types, reason = "thread-local !Send JS WebWorkerRegistryStep table on single-threaded wasm32")]
        static TABLE: std::cell::RefCell<Table> = std::cell::RefCell::default();
    }

    fn with_table<R>(f: impl FnOnce(&mut Table) -> R) -> Option<R> {
        TABLE.try_with(|table| f(&mut table.borrow_mut())).ok()
    }

    struct Slot {
        id: u64,
    }

    impl Drop for Slot {
        fn drop(&mut self) {
            let _ = with_table(|table| table.entries.remove(&self.id));
        }
    }

    /// A `Send + Sync` handle to the ordered [`WebWorkerRegistryStep`]s stored
    /// on this single-threaded wasm32 instance.
    #[derive(Clone, Default)]
    pub(crate) struct WebRegistrySteps {
        slot: Option<Arc<Slot>>,
    }

    impl WebRegistrySteps {
        pub(crate) fn from_vec(steps: Vec<WebWorkerRegistryStep>) -> Self {
            if steps.is_empty() {
                return Self::default();
            }
            let slot = with_table(|table| {
                let id = table.next_id;
                table.next_id += 1;
                table.entries.insert(id, steps);
                Arc::new(Slot { id })
            });
            Self { slot }
        }

        pub(crate) fn push(&mut self, step: WebWorkerRegistryStep) {
            if let Some(slot) = &self.slot {
                let _ = with_table(|table| {
                    if let Some(list) = table.entries.get_mut(&slot.id) {
                        list.push(step);
                    }
                });
            } else {
                *self = Self::from_vec(vec![step]);
            }
        }

        pub(crate) fn clone_all(&self) -> Vec<WebWorkerRegistryStep> {
            let Some(slot) = &self.slot else {
                return Vec::new();
            };
            with_table(|table| table.entries.get(&slot.id).cloned()).flatten().unwrap_or_default()
        }
    }
}

struct BuilderState {
    builder: Option<RegistryBuilder>,
    loading: bool,
    builtins_registered: bool,
    keep_alive: Vec<Arc<dyn Any + Send + Sync>>,
    #[cfg(target_family = "wasm")]
    web_steps: web_plugins::WebRegistrySteps,
    #[cfg(target_family = "wasm")]
    has_in_process_plugins: bool,
}

pub(crate) struct RegistryEntry {
    pub(crate) registry: Arc<Registry>,
    pub(crate) keep_alive: KeepAlive,
    #[cfg(target_family = "wasm")]
    pub(crate) web_steps: web_plugins::WebRegistrySteps,
    #[cfg(target_family = "wasm")]
    pub(crate) has_in_process_plugins: bool,
}

static BUILDERS: HandleTable<Mutex<BuilderState>> = HandleTable::new(HandleKind::RegistryBuilder);
static REGISTRIES: HandleTable<RegistryEntry> = HandleTable::new(HandleKind::Registry);

/// Built-in style-spec layer type names registered by `mln_builtins`.
const STYLE_SPEC_LAYER_NAMES: [&str; 10] = [
    "fill",
    "line",
    "circle",
    "raster",
    "background",
    "hillshade",
    "color-relief",
    "fill-extrusion",
    "heatmap",
    "symbol",
];

/// Built-in style-spec source type names registered by `mln_builtins`.
const BUILTIN_SOURCE_NAMES: [&str; 5] = ["vector", "raster", "raster-dem", "geojson", "image"];

/// Empty keep-alive list shared by the default registry.
pub(crate) fn empty_keep_alive() -> KeepAlive {
    static EMPTY: LazyLock<KeepAlive> = LazyLock::new(|| Arc::new(Vec::new()));
    Arc::clone(&EMPTY)
}

/// The default registry used when `mln_runtime_options.registry` is
/// `MLN_HANDLE_NULL`: the MapLibre Style Spec built-ins.
pub(crate) fn registry() -> Arc<Registry> {
    static REGISTRY: LazyLock<Arc<Registry>> = LazyLock::new(|| {
        let mut builder = RegistryBuilder::new();
        // Into an empty builder, the built-ins register cleanly.
        let registered = register_builtins(&mut builder);
        debug_assert!(registered.is_ok(), "built-in registration failed: {registered:?}");
        builder.build()
    });
    Arc::clone(&REGISTRY)
}

/// Resolves a live `mln_registry` handle to its `RegistryEntry`.
pub(crate) fn resolve(handle: mln_registry) -> Result<Arc<RegistryEntry>, Error> {
    REGISTRIES.get(handle)
}

/// Borrows the mutable `RegistryBuilder` and its callback keep-alive list
/// behind `handle`, returning `MLN_STATUS_INVALID_STATE` if already built or
/// currently loading a plugin.
pub(crate) fn with_builder_and_keep_alive<R>(
    handle: mln_registry_builder,
    f: impl FnOnce(&mut RegistryBuilder, &mut Vec<Arc<dyn Any + Send + Sync>>) -> Result<R, Error>,
) -> Result<R, Error> {
    let entry = BUILDERS.get(handle)?;
    let mut state = entry.lock();
    if state.loading {
        return Err(Error::invalid_state("mln_registry_builder is currently loading a plugin"));
    }
    let BuilderState { builder, keep_alive, .. } = &mut *state;
    let Some(builder) = builder.as_mut() else {
        return Err(Error::invalid_state("mln_registry_builder has already been built"));
    };
    f(builder, keep_alive)
}

/// Mutable builder state temporarily checked out during
/// `mln_registry_builder_load_plugin`.
pub(crate) struct LoadTarget<'a> {
    pub(crate) builder: &'a mut RegistryBuilder,
    pub(crate) keep_alive: &'a mut Vec<Arc<dyn Any + Send + Sync>>,
    #[cfg(target_family = "wasm")]
    pub(crate) web_steps: &'a mut web_plugins::WebRegistrySteps,
    #[cfg(target_family = "wasm")]
    pub(crate) has_in_process_plugins: &'a mut bool,
}

/// Temporarily checks out a builder's mutable state for a synchronous plugin
/// load so the plugin's entry point can register types without holding the
/// builder mutex across foreign code. Restores the builder state on return or
/// unwind.
pub(crate) fn checkout_builder_for_load<R>(
    handle: mln_registry_builder,
    f: impl FnOnce(&mut LoadTarget<'_>) -> Result<R, Error>,
) -> Result<R, Error> {
    struct RestoreGuard {
        entry: Arc<Mutex<BuilderState>>,
        builder: Option<RegistryBuilder>,
        keep_alive: Vec<Arc<dyn Any + Send + Sync>>,
        #[cfg(target_family = "wasm")]
        web_steps: web_plugins::WebRegistrySteps,
        #[cfg(target_family = "wasm")]
        has_in_process_plugins: bool,
    }

    impl Drop for RestoreGuard {
        fn drop(&mut self) {
            let mut state = self.entry.lock();
            state.builder = self.builder.take();
            state.keep_alive = core::mem::take(&mut self.keep_alive);
            #[cfg(target_family = "wasm")]
            {
                state.web_steps = core::mem::take(&mut self.web_steps);
                state.has_in_process_plugins = self.has_in_process_plugins;
            }
            state.loading = false;
        }
    }

    let entry = BUILDERS.get(handle)?;
    let (builder, keep_alive) = {
        let mut state = entry.lock();
        if state.loading {
            return Err(Error::invalid_state("mln_registry_builder is already loading a plugin"));
        }
        let Some(builder) = state.builder.take() else {
            return Err(Error::invalid_state("mln_registry_builder has already been built"));
        };
        state.loading = true;
        let keep_alive = core::mem::take(&mut state.keep_alive);
        (builder, keep_alive)
    };
    #[cfg(target_family = "wasm")]
    let (web_steps, has_in_process_plugins) = {
        let mut state = entry.lock();
        (core::mem::take(&mut state.web_steps), state.has_in_process_plugins)
    };

    let mut guard = RestoreGuard {
        entry,
        builder: Some(builder),
        keep_alive,
        #[cfg(target_family = "wasm")]
        web_steps,
        #[cfg(target_family = "wasm")]
        has_in_process_plugins,
    };
    let Some(builder) = guard.builder.as_mut() else {
        return Err(Error::invalid_state("mln_registry_builder missing during plugin load"));
    };
    let mut target = LoadTarget {
        builder,
        keep_alive: &mut guard.keep_alive,
        #[cfg(target_family = "wasm")]
        web_steps: &mut guard.web_steps,
        #[cfg(target_family = "wasm")]
        has_in_process_plugins: &mut guard.has_in_process_plugins,
    };
    let result = f(&mut target);
    drop(guard);
    result
}

pub(crate) fn map_register_error(err: RegisterError) -> Error {
    match err {
        RegisterError::Duplicate(name) => {
            Error::new(ErrorKind::AlreadyExists, format!("registration '{name}' already exists"))
        }
        other => Error::invalid_argument(other.to_string()),
    }
}

/// `mln_registry_builder_create()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_registry_builder_create(
    out_builder: *mut mln_registry_builder,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // SAFETY: the caller's contract.
        let out_builder = unsafe { handles::out_handle(out_builder, "out_builder") }?;
        let state = BuilderState {
            builder: Some(RegistryBuilder::new()),
            loading: false,
            builtins_registered: false,
            keep_alive: Vec::new(),
            #[cfg(target_family = "wasm")]
            web_steps: web_plugins::WebRegistrySteps::default(),
            #[cfg(target_family = "wasm")]
            has_in_process_plugins: false,
        };
        *out_builder = BUILDERS.insert(Arc::new(Mutex::new(state)))?;
        Ok(())
    })
}

/// `mln_registry_builder_release()`.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_registry_builder_release(builder: mln_registry_builder) {
    crate::export::catch_and_log(|| drop(release_builder(builder)));
}

pub(crate) fn release_builder(builder: mln_registry_builder) -> Result<(), Error> {
    BUILDERS.remove(builder)?;
    Ok(())
}

/// `mln_registry_builder_register_builtins()`.
///
/// # Safety
///
/// `out_diagnostic` is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_registry_builder_register_builtins(
    builder: mln_registry_builder,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        let entry = BUILDERS.get(builder)?;
        let mut state = entry.lock();
        if state.loading {
            return Err(Error::invalid_state("mln_registry_builder is currently loading a plugin"));
        }
        if state.builder.is_none() {
            return Err(Error::invalid_state("mln_registry_builder has already been built"));
        }
        if state.builtins_registered {
            return Err(Error::new(ErrorKind::AlreadyExists, "built-ins have already been registered on this builder"));
        }
        let Some(inner) = state.builder.as_mut() else {
            return Err(Error::invalid_state("mln_registry_builder has already been built"));
        };
        // Pre-check all names so a collision leaves the builder unchanged.
        for name in STYLE_SPEC_LAYER_NAMES {
            if inner.has_layer_type(name) {
                return Err(Error::new(ErrorKind::AlreadyExists, format!("layer type '{name}' is already registered")));
            }
        }
        for name in BUILTIN_SOURCE_NAMES {
            if inner.has_source_type(name) {
                return Err(Error::new(
                    ErrorKind::AlreadyExists,
                    format!("source type '{name}' is already registered"),
                ));
            }
        }
        for name in mln_style::expression::Functions::with_builtins().names() {
            if inner.has_function(name) {
                return Err(Error::new(
                    ErrorKind::AlreadyExists,
                    format!("expression function '{name}' is already registered"),
                ));
            }
        }
        register_builtins(inner).map_err(map_register_error)?;
        state.builtins_registered = true;
        #[cfg(target_family = "wasm")]
        state.web_steps.push(mln_runtime::web::WebWorkerRegistryStep::Builtins);
        Ok(())
    })
}

/// `mln_registry_builder_load_plugin()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_registry_builder_load_plugin(
    builder: mln_registry_builder,
    plugin: *const mln_plugin_module,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, non_null(plugin), {
        // SAFETY: non-null and the caller's contract.
        unsafe { crate::plugin_host::loader::load_plugin(builder, plugin) }
    })
}

/// `mln_registry_builder_build()`.
///
/// # Safety
///
/// Each pointer is null or valid for the header's use of it.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_registry_builder_build(
    builder: mln_registry_builder,
    out_registry: *mut mln_registry,
    out_diagnostic: *mut mln_diagnostic,
) -> mln_status {
    export!(out_diagnostic, {
        // Validate `out_registry` before consuming the inner builder so an
        // invalid out-pointer leaves the builder intact.
        // SAFETY: the caller's contract.
        let out_registry = unsafe { handles::out_handle(out_registry, "out_registry") }?;
        let entry = BUILDERS.get(builder)?;
        let mut state = entry.lock();
        if state.loading {
            return Err(Error::invalid_state("mln_registry_builder is currently loading a plugin"));
        }
        let Some(inner) = state.builder.take() else {
            return Err(Error::invalid_state("mln_registry_builder has already been built"));
        };
        let keep_alive = Arc::new(core::mem::take(&mut state.keep_alive));
        #[cfg(target_family = "wasm")]
        let (web_steps, has_in_process_plugins) = (core::mem::take(&mut state.web_steps), state.has_in_process_plugins);
        let built = inner.build();
        *out_registry = REGISTRIES.insert(Arc::new(RegistryEntry {
            registry: built,
            keep_alive,
            #[cfg(target_family = "wasm")]
            web_steps,
            #[cfg(target_family = "wasm")]
            has_in_process_plugins,
        }))?;
        Ok(())
    })
}

/// `mln_registry_release()`.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn mln_registry_release(registry: mln_registry) {
    crate::export::catch_and_log(|| drop(release(registry)));
}

pub(crate) fn release(registry: mln_registry) -> Result<(), Error> {
    REGISTRIES.remove(registry)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generated::types::{
        MLN_STATUS_ALREADY_EXISTS, MLN_STATUS_INVALID_ARGUMENT, MLN_STATUS_INVALID_STATE, MLN_STATUS_OK,
        mln_buffer_view, mln_runtime, mln_runtime_options,
    };
    use crate::runtime::{mln_runtime_create, tests as runtime_tests};

    const NO_DIAG: *mut mln_diagnostic = core::ptr::null_mut();

    #[test]
    fn builder_lifecycle_and_error_atomicity() {
        let mut builder = handles::NULL;
        // Null out-handle rejected.
        // SAFETY: intentionally passing null out pointer for validation test.
        assert_eq!(unsafe { mln_registry_builder_create(core::ptr::null_mut(), NO_DIAG) }, MLN_STATUS_INVALID_ARGUMENT);

        // Create builder.
        // SAFETY: valid out-handle initialized to MLN_HANDLE_NULL.
        assert_eq!(unsafe { mln_registry_builder_create(&raw mut builder, NO_DIAG) }, MLN_STATUS_OK);
        assert_ne!(builder, handles::NULL);

        // Non-null initial out-handle rejected.
        let mut already_set = builder;
        // SAFETY: valid pointer holding non-null handle.
        assert_eq!(unsafe { mln_registry_builder_create(&raw mut already_set, NO_DIAG) }, MLN_STATUS_INVALID_ARGUMENT);

        // Register built-ins once succeeds; second call fails with ALREADY_EXISTS.
        // SAFETY: live builder handle.
        assert_eq!(unsafe { mln_registry_builder_register_builtins(builder, NO_DIAG) }, MLN_STATUS_OK);
        // SAFETY: live builder handle.
        assert_eq!(unsafe { mln_registry_builder_register_builtins(builder, NO_DIAG) }, MLN_STATUS_ALREADY_EXISTS);

        // Built-ins include strictly the MapLibre Style Spec layer and source types.
        with_builder_and_keep_alive(builder, |inner, _| {
            assert!(inner.has_layer_type("fill"));
            assert!(inner.has_layer_type("symbol"));
            assert!(!inner.has_layer_type("org.maplibre.location-puck"));
            assert!(inner.has_source_type("vector"));
            Ok(())
        })
        .unwrap();

        // Build with null out_registry fails and leaves builder intact.
        // SAFETY: intentionally passing null out pointer for validation test.
        assert_eq!(
            unsafe { mln_registry_builder_build(builder, core::ptr::null_mut(), NO_DIAG) },
            MLN_STATUS_INVALID_ARGUMENT
        );

        // Subsequent build succeeds.
        let mut reg = handles::NULL;
        // SAFETY: valid out-handle initialized to MLN_HANDLE_NULL.
        assert_eq!(unsafe { mln_registry_builder_build(builder, &raw mut reg, NO_DIAG) }, MLN_STATUS_OK);
        assert_ne!(reg, handles::NULL);

        // Builder stays in handle table after build(), returning INVALID_STATE on further operations.
        // SAFETY: live (built) builder handle.
        assert_eq!(unsafe { mln_registry_builder_register_builtins(builder, NO_DIAG) }, MLN_STATUS_INVALID_STATE);
        let mut reg2 = handles::NULL;
        // SAFETY: live (built) builder handle.
        assert_eq!(unsafe { mln_registry_builder_build(builder, &raw mut reg2, NO_DIAG) }, MLN_STATUS_INVALID_STATE);
        assert_eq!(reg2, handles::NULL);
        assert!(with_builder_and_keep_alive(builder, |_, _| Ok(())).is_err());

        // Release both handles; repeated release is harmless.
        // SAFETY: live handles.
        unsafe {
            mln_registry_builder_release(builder);
            mln_registry_builder_release(builder);
            mln_registry_release(reg);
            mln_registry_release(reg);
        }
    }

    #[test]
    fn register_builtins_precheck_leaves_builder_unchanged_on_collision() {
        unsafe extern "C" fn noop_fetch(
            _: *mut core::ffi::c_void,
            _: *const crate::generated::types::mln_plugin_tile_fetch_info,
            req: crate::generated::types::mln_tile_request,
        ) {
            crate::plugin_source::mln_tile_request_release(req);
        }

        let mut builder = handles::NULL;
        // SAFETY: valid out-handle initialized to MLN_HANDLE_NULL.
        assert_eq!(unsafe { mln_registry_builder_create(&raw mut builder, NO_DIAG) }, MLN_STATUS_OK);

        // Register a colliding built-in source ("vector") via the plugin API first.
        // SAFETY: plain-old-data C structs.
        let mut opts: crate::generated::types::mln_plugin_source_type_options = unsafe { core::mem::zeroed() };
        opts.size = size_of::<crate::generated::types::mln_plugin_source_type_options>() as u32;
        opts.name = mln_buffer_view { data: b"vector".as_ptr().cast(), size: 6 };
        opts.kind = crate::generated::types::MLN_PLUGIN_SOURCE_KIND_GEOMETRY;
        // SAFETY: plain-old-data C struct.
        let mut handler: crate::generated::types::mln_plugin_source_handler = unsafe { core::mem::zeroed() };
        handler.size = size_of::<crate::generated::types::mln_plugin_source_handler>() as u32;
        handler.fetch_tile = Some(noop_fetch);
        // SAFETY: local options, handler, and live builder.
        assert_eq!(
            unsafe {
                crate::plugin_source::mln_registry_builder_register_source_type(
                    builder,
                    &raw const opts,
                    &raw const handler,
                    NO_DIAG,
                )
            },
            MLN_STATUS_OK
        );

        // register_builtins must reject with ALREADY_EXISTS without adding "fill" or "geojson".
        // SAFETY: live builder handle.
        assert_eq!(unsafe { mln_registry_builder_register_builtins(builder, NO_DIAG) }, MLN_STATUS_ALREADY_EXISTS);
        with_builder_and_keep_alive(builder, |inner, _| {
            assert!(inner.has_source_type("vector"));
            assert!(!inner.has_layer_type("fill"));
            assert!(!inner.has_source_type("geojson"));
            Ok(())
        })
        .unwrap();

        // SAFETY: live builder handle.
        unsafe { mln_registry_builder_release(builder) };
    }

    #[test]
    fn default_registry_contains_style_spec_builtins_only() {
        let default_reg = registry();
        assert!(default_reg.style().layer_type("fill").is_some());
        assert!(default_reg.style().layer_type("org.maplibre.location-puck").is_none());
    }

    #[test]
    fn runtime_create_accepts_custom_registry_and_survives_registry_release() {
        let mut builder = handles::NULL;
        let mut reg = handles::NULL;
        // SAFETY: valid out-handles initialized to MLN_HANDLE_NULL.
        unsafe {
            assert_eq!(mln_registry_builder_create(&raw mut builder, NO_DIAG), MLN_STATUS_OK);
            assert_eq!(mln_registry_builder_register_builtins(builder, NO_DIAG), MLN_STATUS_OK);
            assert_eq!(mln_registry_builder_build(builder, &raw mut reg, NO_DIAG), MLN_STATUS_OK);
            mln_registry_builder_release(builder);
        }

        let options = mln_runtime_options {
            size: size_of::<mln_runtime_options>() as u32,
            asset_path: mln_buffer_view { data: core::ptr::null(), size: 0 },
            cache_path: mln_buffer_view { data: core::ptr::null(), size: 0 },
            registry: reg,
            user_agent: mln_buffer_view { data: core::ptr::null(), size: 0 },
        };
        let mut runtime: mln_runtime = handles::NULL;
        // SAFETY: valid options and out-handle.
        assert_eq!(unsafe { mln_runtime_create(&raw const options, &raw mut runtime, NO_DIAG) }, MLN_STATUS_OK);
        assert_ne!(runtime, handles::NULL);

        // Releasing the registry handle does not tear down the running runtime.
        // SAFETY: live registry handle.
        unsafe { mln_registry_release(reg) };

        // Creating another runtime with the released registry handle fails.
        let mut runtime2: mln_runtime = handles::NULL;
        // SAFETY: valid options referencing a released registry handle.
        assert_ne!(unsafe { mln_runtime_create(&raw const options, &raw mut runtime2, NO_DIAG) }, MLN_STATUS_OK);
        assert_eq!(runtime2, handles::NULL);

        runtime_tests::release(runtime);
    }
}
