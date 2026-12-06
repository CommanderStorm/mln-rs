//! Memory-isolated Plugin ABI guest SDK for [`mln_plugin`].
//!
//! Compile any [`mln_plugin::LayerPlugin`], [`mln_plugin::ExpressionPlugin`],
//! [`mln_plugin::ProjectionPlugin`], [`mln_plugin::StyleMember`], or
//! [`mln_plugin::TargetRouter`] into either a native shared library
//! (`.so`/`.dylib`/`.dll`) or a standalone `wasm32-unknown-unknown` `.wasm`
//! plugin module using [`export_plugin!`].
//!
//! This crate has zero normal dependencies on `mln_engine`, `mln_style`,
//! `mln_gfx`, or `mln_c`, and zero link-time imports from
//! `libmaplibre_native_c`.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(not(test), warn(clippy::unreachable, clippy::print_stdout, clippy::print_stderr))]
#![expect(unsafe_code, reason = "FFI transport over the MapLibre Plugin ABI")]
#![expect(
    clippy::disallowed_types,
    reason = "mln-rs-plugin-c intentionally avoids parking_lot and mln-rs-style dependencies"
)]

mod convert;
mod expression;
mod extension;
mod layer;
mod program;
mod projection;
mod transport;

pub use mln_plugin;
use mln_plugin::{
    Error, ExpressionPlugin, LayerPlugin, PluginRegistrar as SdkPluginRegistrar, ProjectionPlugin, Result, StyleMember,
    TargetRouter,
};
pub use mln_plugin_abi as abi;

use crate::transport::HostClient;

/// Registration surface passed to a plugin's entry function (`export_plugin!`).
#[derive(Debug)]
pub struct PluginRegistrar<'a> {
    host: HostClient,
    config: &'a [u8],
}

impl<'a> PluginRegistrar<'a> {
    pub(crate) const fn new(host: HostClient, config: &'a [u8]) -> Self {
        Self { host, config }
    }

    /// Opaque configuration bytes supplied by the host when loading this plugin.
    #[must_use]
    pub const fn config(&self) -> &'a [u8] {
        self.config
    }

    /// Configuration bytes decoded as UTF-8, or an error if not valid UTF-8.
    pub fn config_str(&self) -> Result<&'a str> {
        core::str::from_utf8(self.config).map_err(|_| Error::invalid_argument("plugin config is not valid UTF-8"))
    }

    /// Configuration bytes parsed as JSON, or `Ok(None)` when empty.
    pub fn config_json(&self) -> Result<Option<serde_json::Value>> {
        if self.config.is_empty() {
            return Ok(None);
        }
        serde_json::from_slice(self.config)
            .map(Some)
            .map_err(|err| Error::invalid_argument(format!("invalid plugin config JSON: {err}")))
    }

    /// Registers a custom [`LayerPlugin`] with the host.
    pub fn register_layer<P: LayerPlugin>(&mut self, plugin: P) -> Result<&mut Self> {
        layer::register_layer(self.host, plugin)?;
        Ok(self)
    }

    /// Registers a custom [`ExpressionPlugin`] with the host.
    pub fn register_expression<P: ExpressionPlugin>(&mut self, plugin: P) -> Result<&mut Self> {
        expression::register_expression(self.host, plugin)?;
        Ok(self)
    }

    /// Registers a custom [`ProjectionPlugin`] with the host.
    pub fn register_projection<P: ProjectionPlugin>(&mut self, plugin: P) -> Result<&mut Self> {
        projection::register_projection(self.host, plugin)?;
        Ok(self)
    }

    /// Registers a custom style extension [`StyleMember`] with the host.
    pub fn register_member<M: StyleMember>(&mut self, member: M) -> Result<&mut Self> {
        extension::register_member(self.host, member)?;
        Ok(self)
    }

    /// Registers a custom shared-target [`TargetRouter`] with the host.
    pub fn register_router<R: TargetRouter>(&mut self, router: R) -> Result<&mut Self> {
        extension::register_router(self.host, router)?;
        Ok(self)
    }

    /// Returns the host's current monotonic clock timestamp in nanoseconds on
    /// the same epoch as [`mln_plugin::FrameInfo::time_point_ns`].
    pub fn clock_now_ns(&self) -> Result<i64> {
        self.host.clock_now_ns()
    }
}

impl SdkPluginRegistrar for PluginRegistrar<'_> {
    fn add_layer_plugin<P: LayerPlugin>(&mut self, plugin: P) -> Result<()> {
        self.register_layer(plugin)?;
        Ok(())
    }

    fn add_member_plugin<M: StyleMember>(&mut self, member: M) -> Result<()> {
        self.register_member(member)?;
        Ok(())
    }

    fn add_router_plugin<R: TargetRouter>(&mut self, router: R) -> Result<()> {
        self.register_router(router)?;
        Ok(())
    }
}

/// Returns the host's current monotonic clock timestamp in nanoseconds on the
/// same epoch as [`mln_plugin::FrameInfo::time_point_ns`], using the active
/// plugin host transport.
///
/// Returns `0` if called on a native target outside of an active plugin entry
/// point or callback.
#[must_use]
pub fn clock_now_ns() -> i64 {
    HostClient::current().and_then(|host| host.clock_now_ns().ok()).unwrap_or(0)
}

#[doc(hidden)]
pub mod __private {
    #[cfg(not(target_family = "wasm"))]
    pub use crate::transport::{entry_point_closure_trampoline, run_native_entry};
    #[cfg(target_family = "wasm")]
    pub use crate::transport::{run_wasm_entry, run_wasm_invoke, wasm_alloc, wasm_free};
}

/// Exports the Plugin ABI entry point(s) for a native shared library or a
/// standalone `wasm32-unknown-unknown` `.wasm` plugin module.
///
/// # Forms
///
/// - `mln_plugin_c::export_plugin!(register);` — exports the default native
///   symbol `mln_plugin_entry` and all required WebAssembly plugin exports
///   (`mln_plugin_alloc`, `mln_plugin_free`, `mln_plugin_entry`,
///   `mln_plugin_invoke`).
/// - `mln_plugin_c::export_plugin!(my_custom_entry, register);` — exports
///   `my_custom_entry` on native targets (suitable for
///   `MLN_PLUGIN_MODULE_KIND_ENTRY_POINT` or custom `LIBRARY_PATH` symbol
///   names) and the standard WebAssembly plugin exports on `wasm32`.
///
/// `register` must be callable as
/// `fn(&mut mln_plugin_c::PluginRegistrar<'_>) -> mln_plugin::Result<()>`.
#[macro_export]
macro_rules! export_plugin {
    ($register:expr $(,)?) => {
        $crate::export_plugin!(mln_plugin_entry, $register);
    };
    ($symbol:ident, $register:expr $(,)?) => {
        #[cfg(not(target_family = "wasm"))]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $symbol(
            host: *const $crate::abi::raw::PluginHost,
            user_data: *mut ::core::ffi::c_void,
            config: $crate::abi::raw::BufferView,
            out_diagnostic: *mut $crate::abi::raw::Diagnostic,
        ) -> $crate::abi::raw::Status {
            // SAFETY: Host upholds `mln_plugin_entry_fn` contract from `maplibre_plugin_abi.h`.
            unsafe { $crate::__private::run_native_entry(host, user_data, config, out_diagnostic, $register) }
        }

        #[cfg(target_family = "wasm")]
        #[unsafe(no_mangle)]
        pub extern "C" fn mln_plugin_alloc(size: u32, align: u32) -> u32 {
            $crate::__private::wasm_alloc(size, align)
        }

        #[cfg(target_family = "wasm")]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn mln_plugin_free(ptr: u32, size: u32, align: u32) {
            // SAFETY: Host upholds `mln_plugin_free` contract from `maplibre_plugin_abi.h`.
            unsafe { $crate::__private::wasm_free(ptr, size, align) }
        }

        #[cfg(target_family = "wasm")]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn mln_plugin_entry(
            abi_version: u32,
            config_ptr: u32,
            config_len: u32,
            out_meta_ptr: u32,
        ) -> $crate::abi::raw::Status {
            // SAFETY: Host upholds `mln_plugin_entry` Wasm contract from `maplibre_plugin_abi.h`.
            unsafe { $crate::__private::run_wasm_entry(abi_version, config_ptr, config_len, out_meta_ptr, $register) }
        }

        #[cfg(target_family = "wasm")]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn mln_plugin_invoke(
            opcode: u32,
            handle: u64,
            req_ptr: u32,
            req_len: u32,
            payload_ptr: u32,
            payload_len: u32,
            out_meta_ptr: u32,
        ) -> $crate::abi::raw::Status {
            // SAFETY: Host upholds `mln_plugin_invoke` Wasm contract from `maplibre_plugin_abi.h`.
            unsafe {
                $crate::__private::run_wasm_invoke(
                    opcode,
                    handle,
                    req_ptr,
                    req_len,
                    payload_ptr,
                    payload_len,
                    out_meta_ptr,
                )
            }
        }
    };
}
