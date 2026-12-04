//! Safe RAII wrappers for `mln_registry_builder` and `mln_registry` (`registry.h`).

use mln_plugin::{
    ExpressionPlugin, LayerPlugin, PluginRegistrar, ProjectionPlugin, Result, SourcePlugin, StyleMember, TargetRouter,
};

use crate::convert::{check_diagnostic, new_diagnostic};
use crate::expression::register_expression_function;
use crate::extension::{register_member, register_router};
use crate::layer::register_layer_type;
use crate::projection::register_projection;
use crate::source::{register_source_type, register_source_type_with_queue};
use crate::sys;

/// Owned builder for assembling a custom [`Registry`] via `registry.h`.
#[derive(Debug)]
pub struct RegistryBuilder {
    raw: sys::mln_registry_builder,
}

impl RegistryBuilder {
    /// Creates an empty registry builder.
    pub fn new() -> Result<Self> {
        let mut raw = sys::MLN_HANDLE_NULL;
        let mut diag = new_diagnostic();
        // SAFETY: `raw` and `diag` are valid writable pointers.
        let status = unsafe { sys::mln_registry_builder_create(&raw mut raw, &raw mut diag) };
        check_diagnostic(status, &diag)?;
        Ok(Self { raw })
    }

    /// Registers MapLibre's built-in style layer and source types on this builder.
    pub fn register_builtins(&mut self) -> Result<&mut Self> {
        let mut diag = new_diagnostic();
        // SAFETY: `self.raw` is a live builder handle.
        let status = unsafe { sys::mln_registry_builder_register_builtins(self.raw, &raw mut diag) };
        check_diagnostic(status, &diag)?;
        Ok(self)
    }

    /// Registers a custom [`LayerPlugin`] on this builder.
    pub fn register_layer<P: LayerPlugin>(&mut self, plugin: P) -> Result<&mut Self> {
        register_layer_type(self.raw, plugin)?;
        Ok(self)
    }

    /// Registers a custom [`SourcePlugin`] on this builder.
    pub fn register_source<P: SourcePlugin>(&mut self, plugin: P) -> Result<&mut Self> {
        register_source_type(self.raw, plugin)?;
        Ok(self)
    }

    /// Registers a custom [`SourcePlugin`] whose callbacks run on `queue`.
    pub fn register_source_with_queue<P: SourcePlugin>(
        &mut self,
        plugin: P,
        queue: sys::mln_delivery_queue,
    ) -> Result<&mut Self> {
        register_source_type_with_queue(self.raw, plugin, queue)?;
        Ok(self)
    }

    /// Registers a custom [`ExpressionPlugin`] on this builder.
    pub fn register_expression<P: ExpressionPlugin>(&mut self, plugin: P) -> Result<&mut Self> {
        register_expression_function(self.raw, plugin)?;
        Ok(self)
    }

    /// Registers a custom [`ProjectionPlugin`] on this builder.
    pub fn register_projection<P: ProjectionPlugin>(&mut self, plugin: P) -> Result<&mut Self> {
        register_projection(self.raw, plugin)?;
        Ok(self)
    }

    /// Registers a custom style extension [`StyleMember`] on this builder.
    pub fn register_member<M: StyleMember>(&mut self, member: M) -> Result<&mut Self> {
        register_member(self.raw, member)?;
        Ok(self)
    }

    /// Registers a custom shared-target [`TargetRouter`] on this builder.
    pub fn register_router<R: TargetRouter>(&mut self, router: R) -> Result<&mut Self> {
        register_router(self.raw, router)?;
        Ok(self)
    }

    /// Consumes this builder and returns the built immutable [`Registry`].
    pub fn build(self) -> Result<Registry> {
        let mut raw_reg = sys::MLN_HANDLE_NULL;
        let mut diag = new_diagnostic();
        // SAFETY: `self.raw` is a live builder handle; `self`'s `Drop` releases it.
        let status = unsafe { sys::mln_registry_builder_build(self.raw, &raw mut raw_reg, &raw mut diag) };
        check_diagnostic(status, &diag)?;
        Ok(Registry { raw: raw_reg })
    }

    /// Raw C handle value (`mln_registry_builder`).
    #[must_use]
    pub const fn raw(&self) -> sys::mln_registry_builder {
        self.raw
    }
}

impl PluginRegistrar for RegistryBuilder {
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

impl Drop for RegistryBuilder {
    fn drop(&mut self) {
        if self.raw != sys::MLN_HANDLE_NULL {
            // SAFETY: Exclusively owned builder handle.
            unsafe { sys::mln_registry_builder_release(self.raw) };
        }
    }
}

/// Owned immutable plugin registry handle (`mln_registry`).
#[derive(Debug)]
pub struct Registry {
    raw: sys::mln_registry,
}

// `mln_registry` is an immutable handle in the host's synchronized handle table.
unsafe impl Send for Registry {}
unsafe impl Sync for Registry {}

impl Registry {
    /// Raw C handle value (`mln_registry`), suitable for `mln_runtime_options.registry`.
    #[must_use]
    pub const fn raw(&self) -> sys::mln_registry {
        self.raw
    }
}

impl Drop for Registry {
    fn drop(&mut self) {
        if self.raw != sys::MLN_HANDLE_NULL {
            // SAFETY: Exclusively owned registry handle.
            unsafe { sys::mln_registry_release(self.raw) };
        }
    }
}
