//! Shared helpers for the desktop and web example apps: runtime registry
//! setup and style edits for terrain and projection overrides.

pub mod style;

use std::sync::Arc;

use mln_projections::Epsg3413Plugin;
use mln_runtime::registry::{Registry, RegistryBuilder, register_builtins};

/// The registrations of the example apps' runtimes: the built-ins, and
/// `EPSG:3413`, which the catalog's Arctic style draws in.
#[must_use]
pub fn registry() -> Arc<Registry> {
    let mut builder = RegistryBuilder::new();
    register_builtins(&mut builder).expect("the built-ins register into no registrations");
    builder.add_projection_plugin(Epsg3413Plugin::new()).expect("EPSG:3413 registers once");
    builder.build()
}

#[cfg(test)]
mod tests {
    use mln_projections::EPSG_3413_NAME;

    #[test]
    fn the_arctic_style_draws_in_epsg_3413() {
        let catalog: serde_json::Value = serde_json::from_str(include_str!("../../styles.json")).unwrap();
        let styles = catalog["styles"].as_array().unwrap();
        let arctic = styles.iter().find(|style| style["key"] == "arctic").unwrap();
        assert_eq!(arctic["json"]["projection"]["type"], EPSG_3413_NAME);
    }
}
