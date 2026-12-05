//! Global developer tool overlays (`Tile grid` and `Label boxes`) layered on
//! top of whichever style is currently loaded.

use mln_debug_overlays::{COLLISION_BOXES_LAYER_TYPE, TILE_BOUNDARIES_LAYER_TYPE, TILE_DEBUG_COLOR_EXPRESSION};
use mln_runtime::Map;
use mln_style::Edit;

use super::{ToolState, log_sent};

const TOOL_COLLISION_BOXES_ID: &str = "lab-tool-collision-boxes";
const TOOL_TILE_BOUNDARIES_PREFIX: &str = "lab-tool-tile-boundaries-";
const TOOL_TILE_TINT_SOURCE: &str = "lab-tool-tile-tint-source";
const TOOL_TILE_TINT_LAYER: &str = "lab-tool-tile-tint-layer";

/// Returns whether `layer_id` belongs to a synthetic debug overlay added by
/// [`apply_tool_overlays`], so generic feature inspection skips it.
pub(super) fn is_tool_overlay_layer(layer_id: &str) -> bool {
    layer_id == TOOL_COLLISION_BOXES_ID
        || layer_id == TOOL_TILE_TINT_LAYER
        || layer_id.starts_with(TOOL_TILE_BOUNDARIES_PREFIX)
}

/// Applies the developer tool overlays (`org.maplibre.tile-boundaries` +
/// faint `org.maplibre.tile-debug-color` tint, and `org.maplibre.collision-boxes`)
/// on top of the loaded style.
pub fn apply_tool_overlays(map: &Map, tools: ToolState) {
    log_sent(map.with_core(move |core| {
        if !core.style_document_loaded() {
            return;
        }
        let existing_layers: Vec<String> = core
            .style()
            .layers()
            .map(|l| l.id().to_owned())
            .filter(|id| {
                id == TOOL_COLLISION_BOXES_ID
                    || id == TOOL_TILE_TINT_LAYER
                    || id.starts_with(TOOL_TILE_BOUNDARIES_PREFIX)
            })
            .collect();
        let has_tint_source = core.style().source(TOOL_TILE_TINT_SOURCE).is_some();
        let sources: Vec<String> = if tools.tile_grid {
            core.style()
                .sources()
                .iter()
                .filter(|s| {
                    s.info().name != "raster-dem"
                        && s.id() != crate::style::TERRAIN_SOURCE
                        && s.id() != TOOL_TILE_TINT_SOURCE
                })
                .map(|s| s.id().to_owned())
                .collect()
        } else {
            Vec::new()
        };
        let _ = core.edit_loaded_style(|style| {
            for id in &existing_layers {
                let _ = style.apply(Edit::RemoveLayer(id.clone()));
            }
            if has_tint_source {
                let _ = style.apply(Edit::RemoveSource(TOOL_TILE_TINT_SOURCE.to_owned()));
            }
            Ok(())
        });
        if tools.tile_grid {
            let world = serde_json::json!({
                "type": "geojson",
                "data": {
                    "type": "Feature",
                    "geometry": {
                        "type": "Polygon",
                        "coordinates": [[[-179.9, -85.0], [179.9, -85.0], [179.9, 85.0], [-179.9, 85.0], [-179.9, -85.0]]]
                    },
                    "properties": {}
                }
            })
            .to_string();
            let _ = core.add_source_json(TOOL_TILE_TINT_SOURCE, &world);
        }
        let _ = core.edit_loaded_style(|style| {
            if tools.tile_grid {
                let tint = serde_json::json!({
                    "id": TOOL_TILE_TINT_LAYER,
                    "type": "fill",
                    "source": TOOL_TILE_TINT_SOURCE,
                    "paint": { "fill-color": [TILE_DEBUG_COLOR_EXPRESSION, 0.14] }
                })
                .to_string();
                let _ = style.add_layer_json(&tint, None);

                for (index, source_id) in sources.iter().enumerate() {
                    let layer_id = format!("{TOOL_TILE_BOUNDARIES_PREFIX}{index}");
                    let json = serde_json::json!({
                        "id": layer_id,
                        "type": TILE_BOUNDARIES_LAYER_TYPE,
                        "source": source_id,
                        "paint": {
                            "tile-boundaries-color": "#0F5C99",
                            "tile-boundaries-width": 1.25
                        }
                    })
                    .to_string();
                    let _ = style.add_layer_json(&json, None);
                }
            }
            if tools.label_boxes {
                let json = serde_json::json!({
                    "id": TOOL_COLLISION_BOXES_ID,
                    "type": COLLISION_BOXES_LAYER_TYPE,
                })
                .to_string();
                let _ = style.add_layer_json(&json, None);
            }
            Ok(())
        });
    }));
}
