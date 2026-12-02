//! Shared helpers for the desktop and web example apps: custom projections,
//! runtime registry setup, and style edits for terrain and projection overrides.

pub mod projections;
pub mod style;

use std::sync::Arc;

use mln_runtime::registry::{Registry, RegistryBuilder, register_builtins};

/// The registrations of the example apps' runtimes: the built-ins, and
/// EPSG:3413, which the catalog's Arctic style draws in.
#[must_use]
pub fn registry() -> Arc<Registry> {
    let mut builder = RegistryBuilder::new();
    register_builtins(&mut builder).expect("the built-ins register into no registrations");
    builder.add_projection(projections::epsg3413()).expect("EPSG:3413 registers once, under a name with a colon");
    builder.build()
}
