//! Shared Lab core, plugin registry, style catalog, and runtime style edits for
//! the desktop and web example apps.

pub mod catalog;
pub mod lab;
pub mod style;
pub mod theme;

use std::sync::Arc;

use mln_camera_scale::CameraScalePlugin;
use mln_debug_overlays::{CollisionBoxesPlugin, TileBoundariesPlugin, TileDebugColorPlugin};
use mln_location_puck::LocationPuckPlugin;
use mln_opening_hours::IsOpenNowPlugin;
pub use mln_opening_hours::{IS_OPEN_NOW_EXPRESSION, OpeningHoursClock};
use mln_projections::{Epsg3413Plugin, Epsg4326Plugin, PlanarPlugin};
use mln_regex::{RegexCache, RegexMatchPlugin, RegexReplacePlugin};
use mln_runtime::registry::{Registry, RegistryBuilder, register_builtins};

/// Default simulated local timestamp for `org.maplibre.is-open-now`:
/// Wednesday, 2024-01-10 14:30:00 (a normal non-holiday weekday afternoon).
pub const DEFAULT_OPENING_HOURS_UNIX_SECONDS: i64 = 1_704_897_000;

/// Dimensions (in meters) of the registered `org.maplibre.planar` floor plan.
pub const PLANAR_WIDTH_METERS: f64 = 200.0;
pub const PLANAR_HEIGHT_METERS: f64 = 100.0;

/// Host handles shared with stateful plugins registered in [`registry_with_handles`].
#[derive(Clone, Debug)]
pub struct PluginHandles {
    /// Clock read by `org.maplibre.is-open-now`.
    pub opening_hours_clock: OpeningHoursClock,
}

impl PluginHandles {
    /// Updates the opening-hours clock read by `org.maplibre.is-open-now`.
    pub fn set_opening_hours_unix_seconds(&self, unix_seconds: i64) {
        self.opening_hours_clock.set_unix_seconds(unix_seconds);
    }
}

/// Builds the Lab's runtime registry — all built-ins plus every first-party
/// layer, expression, and projection plugin — along with its shared host
/// handles.
#[must_use]
pub fn registry_with_handles() -> (Arc<Registry>, PluginHandles) {
    let clock = OpeningHoursClock::new(DEFAULT_OPENING_HOURS_UNIX_SECONDS);
    let registry = registry_with_clock(clock.clone());
    (registry, PluginHandles { opening_hours_clock: clock })
}

/// Builds the Lab's runtime registry with a caller-supplied [`OpeningHoursClock`].
#[must_use]
pub fn registry_with_clock(clock: OpeningHoursClock) -> Arc<Registry> {
    let mut builder = RegistryBuilder::new();
    register_builtins(&mut builder).expect("built-ins register into an empty builder");

    // Layer plugins
    builder.add_layer_plugin(CollisionBoxesPlugin::new()).expect("collision-boxes registers once");
    builder.add_layer_plugin(TileBoundariesPlugin::new()).expect("tile-boundaries registers once");
    builder.add_layer_plugin(LocationPuckPlugin::new()).expect("location-puck registers once");
    mln_image_process::register(&mut builder).expect("image-process registers once");

    // Expression plugins
    builder.add_expression_plugin(CameraScalePlugin::new()).expect("camera-scale registers once");
    builder.add_expression_plugin(TileDebugColorPlugin::new()).expect("tile-debug-color registers once");
    let regex_cache = RegexCache::new();
    builder
        .add_expression_plugin(RegexMatchPlugin::with_cache(regex_cache.clone()))
        .expect("regex-match registers once");
    builder.add_expression_plugin(RegexReplacePlugin::with_cache(regex_cache)).expect("regex-replace registers once");
    builder.add_expression_plugin(IsOpenNowPlugin::new(clock)).expect("is-open-now registers once");

    // Projection plugins
    builder.add_projection_plugin(Epsg3413Plugin::new()).expect("EPSG:3413 registers once");
    builder.add_projection_plugin(Epsg4326Plugin::new()).expect("EPSG:4326 registers once");
    builder
        .add_projection_plugin(PlanarPlugin::new(PLANAR_WIDTH_METERS, PLANAR_HEIGHT_METERS))
        .expect("org.maplibre.planar registers once");

    builder.build()
}

/// Convenience helper returning just the Lab's [`Registry`].
#[must_use]
pub fn registry() -> Arc<Registry> {
    registry_with_handles().0
}

#[cfg(test)]
mod tests {
    use mln_projections::EPSG_3413_NAME;

    use super::*;

    #[test]
    fn the_arctic_style_draws_in_epsg_3413() {
        let catalog: serde_json::Value = serde_json::from_str(include_str!("../../styles.json")).unwrap();
        let styles = catalog["styles"].as_array().unwrap();
        let arctic = styles.iter().find(|style| style["key"] == "arctic").unwrap();
        assert_eq!(arctic["json"]["projection"]["type"], EPSG_3413_NAME);
    }

    #[test]
    fn registry_registers_all_lab_plugins() {
        let (registry, handles) = registry_with_handles();
        let style = registry.style();
        assert!(style.layer_type(mln_debug_overlays::COLLISION_BOXES_LAYER_TYPE).is_some());
        assert!(style.layer_type(mln_debug_overlays::TILE_BOUNDARIES_LAYER_TYPE).is_some());
        assert!(style.layer_type(mln_location_puck::LAYER_TYPE).is_some());
        assert!(style.layer_type(mln_image_process::LAYER_TYPE).is_some());
        assert!(style.functions().get(mln_camera_scale::CAMERA_SCALE_EXPRESSION).is_some());
        assert!(style.functions().get(mln_debug_overlays::TILE_DEBUG_COLOR_EXPRESSION).is_some());
        assert!(style.functions().get(mln_regex::REGEX_MATCH_EXPRESSION).is_some());
        assert!(style.functions().get(mln_regex::REGEX_REPLACE_EXPRESSION).is_some());
        assert!(style.functions().get(IS_OPEN_NOW_EXPRESSION).is_some());
        assert_eq!(handles.opening_hours_clock.unix_seconds(), DEFAULT_OPENING_HOURS_UNIX_SECONDS);
        assert!(style.projection(EPSG_3413_NAME).is_some());
        assert!(style.projection(mln_projections::EPSG_4326_NAME).is_some());
        assert!(style.projection(mln_projections::PLANAR_NAME).is_some());
    }
}
