//! The debug overlays a test asks for, `debug`'s tile boundaries and
//! `collisionDebug`'s collision boxes, as layers of `mln_debug_overlays` on top
//! of its style.

use mln_debug_overlays::{COLLISION_BOXES_LAYER_TYPE, TILE_BOUNDARIES_LAYER_TYPE};
use serde_json::{Value, json};

/// Adds to `style`'s layers, on top of them, a layer that draws the
/// boundaries of the tiles of one of its sources where `tile_boundaries`
/// ([`tile_source`]), and one that draws the collision boxes of its labels
/// and icons where `collision_boxes`.
pub(crate) fn add(style: &mut Value, tile_boundaries: bool, collision_boxes: bool) {
    let source = tile_boundaries.then(|| tile_source(style)).flatten();
    let Some(layers) = style.get_mut("layers").and_then(Value::as_array_mut) else { return };
    if let Some(source) = source {
        layers.push(json!({"id": "-mln-rs-tile-boundaries", "type": TILE_BOUNDARIES_LAYER_TYPE, "source": source}));
    }
    if collision_boxes {
        layers.push(json!({"id": "-mln-rs-collision-boxes", "type": COLLISION_BOXES_LAYER_TYPE}));
    }
}

/// The source whose tiles show the most detail among those `style`'s shown
/// layers draw: the vector source of the highest `maxzoom`, or without one,
/// the source of any type of the highest. The first of the style's layers
/// to draw it wins a tie.
fn tile_source(style: &Value) -> Option<String> {
    let sources = style.get("sources")?.as_object()?;
    let layers = style.get("layers")?.as_array()?;
    let shown =
        layers.iter().filter(|layer| layer.pointer("/layout/visibility").and_then(Value::as_str) != Some("none"));
    let mut best: Option<(bool, f64, &str)> = None;
    for id in shown.filter_map(|layer| layer.get("source")?.as_str()) {
        let Some(source) = sources.get(id) else { continue };
        let vector = source.get("type").and_then(Value::as_str) == Some("vector");
        let max_zoom = source.get("maxzoom").and_then(Value::as_f64).unwrap_or(22.0);
        if best.is_none_or(|(best_vector, best_zoom, _)| (vector, max_zoom) > (best_vector, best_zoom)) {
            best = Some((vector, max_zoom, id));
        }
    }
    best.map(|(_, _, id)| id.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_source_prefers_vector_then_detail_then_order() {
        let style = |sources: Value, layers: Value| json!({"sources": sources, "layers": layers});
        let raster = |max: f64| json!({"type": "raster", "maxzoom": max});
        let vector = |max: f64| json!({"type": "vector", "maxzoom": max});
        let layer = |source: &str| json!({"id": source, "type": "fill", "source": source});
        let hidden =
            |source: &str| json!({"id": source, "type": "fill", "source": source, "layout": {"visibility": "none"}});
        for (sources, layers, expected) in [
            (json!({"r": raster(19.0), "v": vector(14.0)}), json!([layer("r"), layer("v")]), Some("v")),
            (json!({"a": raster(10.0), "b": raster(12.0)}), json!([layer("a"), layer("b")]), Some("b")),
            (json!({"a": vector(14.0), "b": vector(14.0)}), json!([layer("b"), layer("a")]), Some("b")),
            (json!({"a": vector(14.0), "b": raster(19.0)}), json!([hidden("a"), layer("b")]), Some("b")),
            (json!({"a": vector(14.0)}), json!([{"id": "bg", "type": "background"}]), None),
        ] {
            assert_eq!(tile_source(&style(sources, layers)).as_deref(), expected);
        }
    }
}
