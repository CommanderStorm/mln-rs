//! Registers a custom layer plugin, `org.example.dot`, written with
//! `mln_rs::mln_plugin`, beside the built-in types and `mln_ngon`'s
//! `org.maplibre.ngon`, and parses a style that has a layer of each.

use std::sync::Arc;

use mln_rs::mln_engine::{Registry, RegistryBuilder};
use mln_rs::mln_plugin::{
    EvaluateCx, EvaluatedLayer, Evaluation, LayerDesc, LayerInput, LayerInstance, LayerPlugin, PropertyDefault,
    PropertyDesc, RenderPasses, Result as PluginResult, TerrainMode, TileBuildCx, TileGeometryBuilder, TileOrder,
};
use mln_rs::mln_style::Style;

const DOT_PROPERTIES: &[PropertyDesc<'static>] =
    &[PropertyDesc::paint_data_driven("dot-radius", "radius", PropertyDefault::Float(4.0))];

/// Custom layer plugin for `org.example.dot`: a layer of a geometry source
/// with one data-driven paint property.
struct DotPlugin;

/// Render-thread instance for [`DotPlugin`], which draws nothing.
struct DotInstance;

impl LayerPlugin for DotPlugin {
    type Instance = DotInstance;

    fn desc(&self) -> LayerDesc<'_> {
        LayerDesc {
            name: "org.example.dot",
            input: LayerInput::GeometryTiles,
            tile_order: TileOrder::ById,
            terrain_mode: TerrainMode::Flat,
            is_volume: false,
            reports_content_elevation: false,
            reads_style_images: false,
            participates_in_placement: false,
            properties: DOT_PROPERTIES,
        }
    }

    fn create_instance(&self, _evaluated: EvaluatedLayer<'_>) -> PluginResult<Self::Instance> {
        Ok(DotInstance)
    }

    fn build_tile_geometry(&self, cx: &mut TileBuildCx<'_>, out: &mut TileGeometryBuilder<'_>) -> PluginResult<()> {
        let mut points: Vec<[i16; 2]> = Vec::new();
        for i in 0..cx.feature_count() {
            let info = cx.load_feature(i)?;
            for ring_idx in 0..info.ring_count {
                if let Some(ring) = cx.feature_ring(ring_idx) {
                    points.extend(ring.iter().map(|p| [p.x, p.y]));
                }
            }
            cx.populate_binders(points.len())?;
            cx.index_current_feature()?;
        }
        if !points.is_empty() {
            let bytes: Vec<u8> =
                points.iter().flat_map(|p| [p[0].to_ne_bytes(), p[1].to_ne_bytes()]).flatten().collect();
            out.add_vertices(&bytes, points.len(), size_of::<[i16; 2]>() as u32)?;
        }
        Ok(())
    }
}

impl LayerInstance for DotInstance {
    type TileResources = ();

    fn evaluate(&mut self, _cx: EvaluateCx<'_>) -> Evaluation {
        Evaluation::passes(RenderPasses::NONE)
    }
}

/// The built-in types, `org.maplibre.ngon` and `org.example.dot`: the
/// registry that a runtime takes (`mln_rs::Runtime::with_registry`).
fn registry() -> Result<Arc<Registry>, Box<dyn std::error::Error>> {
    let mut builder = RegistryBuilder::new();
    mln_rs::mln_builtins::register_builtins(&mut builder)?;
    builder.add_layer_plugin(mln_ngon::NgonPlugin::new())?;
    builder.add_layer_plugin(DotPlugin)?;
    Ok(builder.build())
}

const STYLE: &str = r#"{
    "version": 8,
    "sources": {"points": {"type": "geojson", "data": {"type": "Point", "coordinates": [0, 0]}}},
    "layers": [
        {"id": "ngons", "type": "org.maplibre.ngon", "source": "points", "paint": {"ngon-corners": 6}},
        {"id": "dots", "type": "org.example.dot", "source": "points", "paint": {"dot-radius": 3}}
    ]
}"#;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let registry = registry()?;
    let style = Style::from_json(registry.style(), STYLE)?;
    for id in ["ngons", "dots"] {
        let layer = style.layer(id).ok_or("a layer is missing")?;
        println!("{id}: {}", layer.info().name);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use mln_rs::mln_style::layer::dynamic::{DynamicLayerStyle, DynamicTransitionable};

    use super::*;

    #[test]
    fn the_style_has_a_layer_of_each_type() {
        let registry = registry().unwrap();
        let style = Style::from_json(registry.style(), STYLE).unwrap();

        let dots_layer = style.layer("dots").unwrap();
        assert_eq!(dots_layer.info().name, "org.example.dot");
        let dots = DynamicLayerStyle::recover(dots_layer.style()).unwrap();
        let DynamicTransitionable::Float(radius) = &dots.paint[0] else {
            panic!("expected float paint property for dot-radius");
        };
        assert_eq!(Some(&3.0), radius.value.as_constant());

        let ngons_layer = style.layer("ngons").unwrap();
        assert_eq!(ngons_layer.info().name, mln_ngon::LAYER_TYPE);
        assert!(DynamicLayerStyle::recover(ngons_layer.style()).is_some());
    }
}
