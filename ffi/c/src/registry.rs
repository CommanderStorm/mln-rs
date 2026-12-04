//! `registry.h`: build immutable registries of layer types, source types, and
//! expression functions for runtimes.

use std::any::Any;
use std::sync::{Arc, LazyLock};

use mln_builtins::register_builtins;
use mln_engine::layer::dynamic::DynamicLayerType;
use mln_engine::{Registry, RegistryBuilder};
use mln_style::error::ErrorKind;
use mln_style::expression::functions::RegisterError;
use parking_lot::Mutex;

use crate::error::Error;
use crate::generated::types::{mln_diagnostic, mln_registry, mln_registry_builder, mln_status};
use crate::handles::{self, HandleKind, HandleTable};

/// Type-erased callback registrations held alive by a registry builder,
/// built registry, runtime, or map so `release_user_data` runs once after
/// every owner drops.
pub(crate) type KeepAlive = Arc<Vec<Arc<dyn Any + Send + Sync>>>;

struct BuilderState {
    builder: Option<RegistryBuilder>,
    builtins_registered: bool,
    keep_alive: Vec<Arc<dyn Any + Send + Sync>>,
}

pub(crate) struct RegistryEntry {
    pub(crate) registry: Arc<Registry>,
    pub(crate) keep_alive: KeepAlive,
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

/// Layer plugin type names bundled as built-ins in `libmaplibre_native_c`.
const BUNDLED_PLUGIN_LAYER_NAMES: [&str; 1] = [mln_location_puck::LAYER_TYPE];

/// Built-in style-spec source type names registered by `mln_builtins`.
const BUILTIN_SOURCE_NAMES: [&str; 5] = ["vector", "raster", "raster-dem", "geojson", "image"];

/// Lazily initialized, reusable layer type for the bundled
/// `org.maplibre.location-puck` plugin.
fn location_puck_layer_type() -> Result<&'static DynamicLayerType, Error> {
    static LAYER_TYPE: LazyLock<Result<&'static DynamicLayerType, String>> = LazyLock::new(|| {
        mln_engine::plugin::build_layer_type(mln_location_puck::LocationPuckPlugin::new())
            .map_err(|err| err.to_string())
    });
    match &*LAYER_TYPE {
        Ok(layer_type) => Ok(*layer_type),
        Err(msg) => Err(Error::failed(msg.clone())),
    }
}

/// Registers the style-spec built-ins plus `libmaplibre_native_c`'s bundled
/// layer plugins (`org.maplibre.location-puck`).
fn register_c_builtins(builder: &mut RegistryBuilder) -> Result<(), Error> {
    register_builtins(builder).map_err(map_register_error)?;
    builder.add_dynamic_layer_type(location_puck_layer_type()?).map_err(map_register_error)?;
    Ok(())
}

/// Empty keep-alive list shared by the default registry.
pub(crate) fn empty_keep_alive() -> KeepAlive {
    static EMPTY: LazyLock<KeepAlive> = LazyLock::new(|| Arc::new(Vec::new()));
    Arc::clone(&EMPTY)
}

/// The default registry used when `mln_runtime_options.registry` is
/// `MLN_HANDLE_NULL`: the MapLibre Style Spec built-ins plus bundled layer
/// plugins (`org.maplibre.location-puck`).
pub(crate) fn registry() -> Arc<Registry> {
    static REGISTRY: LazyLock<Arc<Registry>> = LazyLock::new(|| {
        let mut builder = RegistryBuilder::new();
        // Into an empty builder, the built-ins register cleanly.
        let registered = register_c_builtins(&mut builder);
        debug_assert!(registered.is_ok(), "built-in registration failed: {registered:?}");
        builder.build()
    });
    Arc::clone(&REGISTRY)
}

/// Resolves a live `mln_registry` handle to its `RegistryEntry`.
pub(crate) fn resolve(handle: mln_registry) -> Result<Arc<RegistryEntry>, Error> {
    REGISTRIES.get(handle)
}

/// Borrows the mutable `RegistryBuilder` behind `handle`, returning
/// `MLN_STATUS_INVALID_STATE` if the builder has already been built.
pub(crate) fn with_builder<R>(
    handle: mln_registry_builder,
    f: impl FnOnce(&mut RegistryBuilder) -> Result<R, Error>,
) -> Result<R, Error> {
    with_builder_and_keep_alive(handle, |builder, _| f(builder))
}

/// Borrows the mutable `RegistryBuilder` and its callback keep-alive list
/// behind `handle`, returning `MLN_STATUS_INVALID_STATE` if already built.
pub(crate) fn with_builder_and_keep_alive<R>(
    handle: mln_registry_builder,
    f: impl FnOnce(&mut RegistryBuilder, &mut Vec<Arc<dyn Any + Send + Sync>>) -> Result<R, Error>,
) -> Result<R, Error> {
    let entry = BUILDERS.get(handle)?;
    let mut state = entry.lock();
    let BuilderState { builder, keep_alive, .. } = &mut *state;
    let Some(builder) = builder.as_mut() else {
        return Err(Error::invalid_state("mln_registry_builder has already been built"));
    };
    f(builder, keep_alive)
}

fn map_register_error(err: RegisterError) -> Error {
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
        let state =
            BuilderState { builder: Some(RegistryBuilder::new()), builtins_registered: false, keep_alive: Vec::new() };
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

fn register_builtins_on_builder(builder: mln_registry_builder, include_bundled_plugins: bool) -> Result<(), Error> {
    let entry = BUILDERS.get(builder)?;
    let mut state = entry.lock();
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
    if include_bundled_plugins {
        for name in BUNDLED_PLUGIN_LAYER_NAMES {
            if inner.has_layer_type(name) {
                return Err(Error::new(ErrorKind::AlreadyExists, format!("layer type '{name}' is already registered")));
            }
        }
    }
    for name in BUILTIN_SOURCE_NAMES {
        if inner.has_source_type(name) {
            return Err(Error::new(ErrorKind::AlreadyExists, format!("source type '{name}' is already registered")));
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
    if include_bundled_plugins {
        register_c_builtins(inner)?;
    } else {
        register_builtins(inner).map_err(map_register_error)?;
    }
    state.builtins_registered = true;
    Ok(())
}

/// Registers only the MapLibre Style Spec built-ins (`mln_builtins`), without
/// `libmaplibre_native_c`'s bundled layer plugins. Used by in-repo C plugin ABI
/// tests that register a bundled plugin through `plugin_layer.h` instead.
pub(crate) fn register_style_spec_builtins(builder: mln_registry_builder) -> Result<(), Error> {
    register_builtins_on_builder(builder, false)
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
    export!(out_diagnostic, { register_builtins_on_builder(builder, true) })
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
        let Some(inner) = state.builder.take() else {
            return Err(Error::invalid_state("mln_registry_builder has already been built"));
        };
        let keep_alive = Arc::new(core::mem::take(&mut state.keep_alive));
        let built = inner.build();
        *out_registry = REGISTRIES.insert(Arc::new(RegistryEntry { registry: built, keep_alive }))?;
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

        // Built-ins include the style-spec layer and source types and bundled plugins.
        with_builder(builder, |inner| {
            assert!(inner.has_layer_type("fill"));
            assert!(inner.has_layer_type(mln_location_puck::LAYER_TYPE));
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
        assert!(with_builder(builder, |_| Ok(())).is_err());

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

        // register_builtins must reject with ALREADY_EXISTS without adding "fill", "org.maplibre.location-puck", or "geojson".
        // SAFETY: live builder handle.
        assert_eq!(unsafe { mln_registry_builder_register_builtins(builder, NO_DIAG) }, MLN_STATUS_ALREADY_EXISTS);
        with_builder(builder, |inner| {
            assert!(inner.has_source_type("vector"));
            assert!(!inner.has_layer_type("fill"));
            assert!(!inner.has_layer_type(mln_location_puck::LAYER_TYPE));
            assert!(!inner.has_source_type("geojson"));
            Ok(())
        })
        .unwrap();

        // SAFETY: live builder handle.
        unsafe { mln_registry_builder_release(builder) };
    }

    #[test]
    fn default_registry_includes_location_puck() {
        let default_reg = registry();
        assert!(default_reg.style().layer_type(mln_location_puck::LAYER_TYPE).is_some());
    }

    #[test]
    fn register_builtins_rejects_colliding_location_puck_atomically() {
        let mut builder = handles::NULL;
        // SAFETY: valid out-handle initialized to MLN_HANDLE_NULL.
        assert_eq!(unsafe { mln_registry_builder_create(&raw mut builder, NO_DIAG) }, MLN_STATUS_OK);

        with_builder(builder, |inner| {
            inner.add_dynamic_layer_type(location_puck_layer_type()?).map_err(map_register_error)
        })
        .unwrap();

        // SAFETY: live builder handle.
        assert_eq!(unsafe { mln_registry_builder_register_builtins(builder, NO_DIAG) }, MLN_STATUS_ALREADY_EXISTS);
        with_builder(builder, |inner| {
            assert!(inner.has_layer_type(mln_location_puck::LAYER_TYPE));
            assert!(!inner.has_layer_type("fill"));
            assert!(!inner.has_source_type("vector"));
            Ok(())
        })
        .unwrap();

        // SAFETY: live builder handle.
        unsafe { mln_registry_builder_release(builder) };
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
